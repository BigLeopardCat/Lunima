use super::{Worker, call, wait};
use lunima_core::{Database, Kernel, Result};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "fixture did not reach the expected stage"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

pub(super) fn model_response(text: &str) -> Result<Option<String>> {
    let plan = serde_json::from_str::<Value>(text).unwrap_or_default();
    let name = match plan["goal"].as_str().unwrap_or(text) {
        "handle the first request" => "first",
        "handle the second request" => "second",
        _ => return Ok(None),
    };
    let root = PathBuf::from(std::env::var_os("LUNIMA_API_TEST_ROOT").unwrap());
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(root.join(name))?
        .write_all(b"call\n")?;
    until(|| root.join("release-requests").is_file());
    let answer = format!("finished {name}");
    Ok(Some(if plan.is_null() {
        answer
    } else {
        json!({"action":"answer","text":answer}).to_string()
    }))
}

fn status(root: &Path, task: &str, room: &str, id: &str, text: &str) -> Result<Value> {
    call(
        root,
        json!({"TaskStatus":{"task":task,"conversation":room,"command_id":id,"text":text}}),
    )
}

#[test]
fn status_replies_before_busy_models_return_and_replays_its_original_snapshot() -> Result<()> {
    for (workers, planned) in [(1, false), (2, false), (2, true)] {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path();
        if workers == 1 {
            fs::write(root.join("single-worker"), "")?;
        }
        let worker = Worker::start(root, true)?;
        let database = Database::sqlite(root.join("state.sqlite"));
        let mut kernel = Kernel::session(&database)?;
        let first_room = Uuid::new_v4().to_string();
        let second_room = Uuid::new_v4().to_string();
        let profile = Uuid::new_v4().to_string();
        let submit = |room: &str, goal: &str| -> Result<String> {
            let response = call(
                root,
                json!({"Chat":{"command_id":Uuid::new_v4().to_string(),
                "conversation":room,"profile":profile,"model":"api-fixture","text":goal,"coordinated":planned && goal=="handle the second request"}}),
            )?;
            Ok(response["task"].as_str().unwrap().into())
        };
        let first = submit(&first_room, "handle the first request")?;
        until(|| root.join("first").is_file());
        let second = submit(&second_room, "handle the second request")?;
        if workers == 2 {
            until(|| root.join("second").is_file());
        }
        let ask = || status(root, &first, &first_room, "question", "？");
        let started = Instant::now();
        let (receipt, replay) = thread::scope(|scope| {
            let left = scope.spawn(ask);
            (ask(), left.join().unwrap())
        });
        let receipt = receipt?;
        assert_eq!(receipt, replay?);
        println!(
            "{}",
            json!({"workers":workers,"plannedSibling":planned,"simultaneousStatusRoundTripsMs":started.elapsed().as_millis(),"version":receipt["version"]})
        );
        assert!(
            receipt["reply"]
                .as_str()
                .unwrap()
                .contains("模型回复请求已发出")
        );
        assert!(
            receipt["reply"]
                .as_str()
                .unwrap()
                .contains("此次请求已等待")
        );
        assert!(receipt["at_ms"].as_i64().unwrap() > 0);
        assert_eq!(receipt["version"], 1);
        assert!(status(root, &first, &first_room, "question", "换一个问题").is_err());
        assert!(status(root, &first, &second_room, "unauthorized", "？").is_err());
        let other = status(root, &second, &second_room, "question", "现在到哪一步了？")?;
        assert!(other["reply"].as_str().unwrap().contains(if workers == 2 {
            "已经开始接收模型回复正文"
        } else {
            "入队"
        }));
        assert!(
            !other["reply"]
                .as_str()
                .unwrap()
                .contains("private partial model output")
        );
        assert_eq!(root.join("second").is_file(), workers == 2);
        assert_eq!(kernel.snapshot(&first)?.version, 1);
        assert_eq!(kernel.list()?.len(), 2);
        assert!(!root.join("release-requests").exists());
        fs::write(root.join("release-requests"), "")?;
        wait(&mut kernel, &first, "completed")?;
        wait(&mut kernel, &second, "completed")?;
        assert_eq!(fs::read_to_string(root.join("first"))?, "call\n");
        assert_eq!(fs::read_to_string(root.join("second"))?, "call\n");
        drop(worker);
        let _restarted = Worker::start(root, true)?;
        assert_eq!(ask()?, receipt);
        let finished = status(root, &first, &first_room, "after", "完成了吗？")?;
        assert!(finished["reply"].as_str().unwrap().contains("已完成"));
        assert!(finished["sequence"].as_i64().unwrap() > receipt["sequence"].as_i64().unwrap());
        let restored = call(root, json!({"Refresh":{"task":first}}))?;
        assert_eq!(
            restored["turns"][0]["status_exchanges"],
            json!([receipt, finished])
        );
        assert_eq!(kernel.snapshot(&first)?.version, 1);
        let follow = submit(&first_room, "?")?;
        wait(&mut kernel, &follow, "completed")?;
        let model_input = fs::read_to_string(root.join("unanswered.jsonl"))?;
        assert!(!model_input.contains("？") && !model_input.contains("此次请求已等待"));
        call(
            root,
            json!({"ManageConversation":{"task":first,"action":"delete"}}),
        )?;
        assert!(ask().is_err());
        let db = Connection::open(root.join("state.sqlite"))?;
        let count = |task: &str| {
            db.query_row(
                "SELECT COUNT(*) FROM events WHERE task=?1 AND kind='desktop_status'",
                [task],
                |r| r.get::<_, i64>(0),
            )
        };
        assert_eq!(count(&first)?, 0);
        assert_eq!(count(&second)?, 1);
    }
    Ok(())
}
