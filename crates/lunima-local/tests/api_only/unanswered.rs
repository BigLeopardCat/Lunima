use super::{Worker, call, wait};
use lunima_core::{Database, Kernel, Result};
use lunima_local::chat::{Message, Rejected};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const ORIGINAL: &str = "请解释蓝色班次的换班规则。";
const DIAGNOSTIC: &str = "fixture transport timeout after dispatch";
const GOAL: &str = "请安排一次验证。";
const QUESTION: &str = "你想验证什么？";
const REQUIREMENT: &str = "请核对蓝色班次的交接时间。";
const REPLACEMENT: &str = "改为核对题目编号。";

pub(super) fn model_response(messages: &[Message]) -> Result<Option<String>> {
    let last = &messages.last().unwrap().content;
    let plan = serde_json::from_str::<Value>(last).unwrap_or_default();
    let goal = plan["goal"].as_str().unwrap_or(last);
    if !matches!(goal, ORIGINAL | "?") && !goal.starts_with(GOAL) && goal != REPLACEMENT {
        return Ok(None);
    }
    let root = PathBuf::from(std::env::var_os("LUNIMA_API_TEST_ROOT").unwrap());
    let mut calls = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(root.join("unanswered.jsonl"))?;
    writeln!(calls, "{}", serde_json::to_string(messages)?)?;
    if goal == GOAL {
        if plan["user_replies"].as_array().unwrap().is_empty() {
            return Ok(Some(json!({"action":"ask","text":QUESTION}).to_string()));
        }
        fs::write(root.join("clarified-model-entered"), "")?;
        let deadline = Instant::now() + Duration::from_secs(12);
        while !root.join("release-clarified-model").is_file() {
            assert!(Instant::now() < deadline, "late timeout was never released");
            thread::sleep(Duration::from_millis(15));
        }
        return Err(DIAGNOSTIC.into());
    }
    if goal.starts_with(GOAL) {
        return Ok(Some(
            json!({"action":"ask","text":"还需要核对哪个部分？"}).to_string(),
        ));
    }
    if goal == REPLACEMENT {
        return Ok(Some(
            json!({"action":"answer","text":"题目编号已记录。"}).to_string(),
        ));
    }
    if goal == ORIGINAL {
        if plan.is_null() {
            return Err(Rejected(DIAGNOSTIC.into()).into());
        }
        return Err(DIAGNOSTIC.into());
    }
    Ok(Some(if plan.is_null() {
        "收到".into()
    } else {
        json!({"action":"answer","text":"收到"}).to_string()
    }))
}

#[test]
fn interrupted_user_text_survives_restart_in_direct_and_planned_chat() -> Result<()> {
    for (coordinated, cancel) in [(false, false), (true, false), (true, true)] {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path();
        let room = Uuid::new_v4();
        let profile = Uuid::new_v4();
        let submit = |room: Uuid, profile: Uuid, goal: &str, coordinated| -> Result<String> {
            let response = call(
                root,
                json!({"Chat":{
                    "command_id":Uuid::new_v4().to_string(), "conversation":room.to_string(), "profile":profile.to_string(),
                    "model":"api-fixture", "text":goal, "coordinated":coordinated
                }}),
            )?;
            Ok(response["task"].as_str().unwrap().into())
        };
        let worker = Worker::start(root, true)?;
        let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
        let original = submit(room, profile, ORIGINAL, coordinated)?;
        let state = if coordinated { "waiting" } else { "failed" };
        let interrupted = wait(&mut kernel, &original, state)?;
        assert!(interrupted.problem.as_deref().unwrap().contains(DIAGNOSTIC));
        let state = if cancel {
            call(
                root,
                json!({"Cancel":{"command_id":"cancel-timeout","version":1,"task":original}}),
            )?;
            "cancelled"
        } else {
            state
        };
        drop(worker);
        let _restarted = Worker::start(root, true)?;
        for (target, selected) in [
            (Uuid::new_v4(), profile),
            (room, Uuid::new_v4()),
            (room, profile),
        ] {
            let follow = submit(target, selected, "?", !coordinated)?;
            let done = wait(&mut kernel, &follow, "completed")?;
            assert_eq!(done.artifact.as_deref(), Some("收到"));
            let calls = fs::read_to_string(root.join("unanswered.jsonl"))?;
            let messages: Vec<Value> = serde_json::from_str(calls.lines().last().unwrap())?;
            let count = messages
                .iter()
                .filter(|message| **message == json!({"role":"user","content":ORIGINAL}))
                .count();
            assert_eq!(
                count,
                usize::from(target == room && selected == profile),
                "{messages:?}"
            );
            assert!(
                !messages
                    .iter()
                    .any(|m| m["content"].as_str().unwrap().contains(DIAGNOSTIC))
            );
            assert!(done.observations.iter().all(|o| matches!(
                o.action.tool.as_str(),
                "model.reply" | "model.plan" | "conversation.publish"
            )));
        }
        assert_eq!(
            fs::read_to_string(root.join("unanswered.jsonl"))?
                .lines()
                .count(),
            4
        );
        assert_eq!(kernel.snapshot(&original)?.state, state);
    }
    Ok(())
}

#[test]
fn appended_question_keeps_answered_clarification_across_late_timeout_and_restart() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let room = Uuid::new_v4().to_string();
    let profile = Uuid::new_v4().to_string();
    let result = call(
        root,
        json!({"Chat":{
            "command_id":"original", "conversation":room, "profile":profile,
            "model":"api-fixture","text":GOAL,"coordinated":true
        }}),
    )?;
    let task = result["task"].as_str().unwrap();
    let asked = wait(&mut kernel, task, "waiting")?;
    let request = &asked.input_requests[0].id;
    let status = |id| {
        call(
            root,
            json!({"TaskStatus":{"task":task,"conversation":room,"command_id":id,"text":"进度如何？"}}),
        )
    };
    let before_reply = status("before-reply")?;
    assert!(
        before_reply["reply"]
            .as_str()
            .unwrap()
            .contains("正在等你回答")
    );
    call(
        root,
        json!({"Reply":{"target":{"command_id":"reply","version":1,"task":task},"request":request,"text":REQUIREMENT}}),
    )?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("clarified-model-entered").exists() {
        assert!(
            Instant::now() < deadline,
            "model never entered after clarification"
        );
        thread::sleep(Duration::from_millis(15));
    }
    let after_reply = status("after-reply")?;
    assert!(
        after_reply["reply"]
            .as_str()
            .unwrap()
            .contains("已收到你对本版澄清问题的答复")
    );
    let steer = |version, mode: &str, text: &str| {
        call(
            root,
            json!({"Steer":{"target":{"command_id":format!("steer-{version}"),"version":version,"task":task},"mode":mode,"text":text}}),
        )
    };
    let last_plan = || -> Result<Value> {
        let log = fs::read_to_string(root.join("unanswered.jsonl"))?;
        let messages: Vec<Value> = serde_json::from_str(log.lines().last().unwrap())?;
        Ok(serde_json::from_str(
            messages.last().unwrap()["content"].as_str().unwrap(),
        )?)
    };
    steer(1, "append", "？")?;
    let continued = wait(&mut kernel, task, "waiting")?;
    assert_eq!(continued.version, 2);
    assert_eq!(continued.input_requests.len(), 1);
    assert_ne!(continued.input_requests[0].id, *request);
    let expected = json!([{"id":request,"version":1,"question":QUESTION,"state":"answered","reply":REQUIREMENT}]);
    assert_eq!(last_plan()?["user_replies"], expected);
    fs::write(root.join("release-clarified-model"), "")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !kernel
        .snapshot(task)?
        .pending_receipts
        .iter()
        .any(|p| p.version == 1 && p.evidence.is_some())
    {
        assert!(Instant::now() < deadline, "missing late timeout receipt");
        thread::sleep(Duration::from_millis(15));
    }
    drop(worker);
    let _restarted = Worker::start(root, true)?;
    let follow = call(
        root,
        json!({"Chat":{"command_id":"follow","conversation":room,
        "anchor":task, "profile":profile,"model":"api-fixture","text":"?"}}),
    )?;
    wait(&mut kernel, follow["task"].as_str().unwrap(), "completed")?;
    let calls = fs::read_to_string(root.join("unanswered.jsonl"))?;
    let messages: Vec<Value> = serde_json::from_str(calls.lines().last().unwrap())?;
    assert_eq!(
        &messages[1..],
        [
            json!({"role":"user","content":format!("{GOAL}\n\n？")}),
            json!({"role":"assistant","content":QUESTION}),
            json!({"role":"user","content":REQUIREMENT}),
            json!({"role":"user","content":"?"})
        ]
    );
    steer(2, "append", "补充核对。")?;
    assert_eq!(wait(&mut kernel, task, "waiting")?.version, 3);
    assert_eq!(last_plan()?["user_replies"], expected);
    steer(3, "replace", REPLACEMENT)?;
    let done = wait(&mut kernel, task, "completed")?;
    assert_eq!(done.artifact.as_deref(), Some("题目编号已记录。"));
    assert_eq!(last_plan()?["user_replies"], json!([]));
    let refresh = call(root, json!({"Refresh":{"task":task}}))?;
    let questions = refresh["turns"][0]["input_requests"].as_array().unwrap();
    assert_eq!(questions[0]["reply"], expected[0]["reply"]);
    assert!(
        questions[0]["question_sequence"].as_i64().unwrap()
            < before_reply["sequence"].as_i64().unwrap()
    );
    assert!(
        before_reply["sequence"].as_i64().unwrap()
            < questions[0]["reply_sequence"].as_i64().unwrap()
    );
    assert!(
        questions[0]["reply_sequence"].as_i64().unwrap()
            < after_reply["sequence"].as_i64().unwrap()
    );
    assert_eq!(questions.len(), 3);
    assert_eq!(questions[1]["state"], "withdrawn");
    assert_eq!(questions[2]["state"], "withdrawn");
    assert_eq!(
        fs::read_to_string(root.join("unanswered.jsonl"))?
            .lines()
            .count(),
        6
    );
    Ok(())
}

#[test]
fn unknown_plugin_write_stays_with_its_original_task() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    fs::write(root.join("plugin.fixture"), "fixture authorized")?;
    let _worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let room = Uuid::new_v4().to_string();
    let profile = Uuid::new_v4().to_string();
    let submit = |command, text| -> Result<String> {
        let result = call(
            root,
            json!({"Chat":{"command_id":command, "conversation":room, "profile":profile,
            "model":"api-fixture","text":text}}),
        )?;
        Ok(result["task"].as_str().unwrap().into())
    };
    let goal = "reply to an authorized contact";
    let prior = submit("write", goal)?;
    let interrupted = wait(&mut kernel, &prior, "waiting")?;
    let receipt = &interrupted.pending_receipts[0];
    assert_eq!(receipt.action.tool, "plugin.write.preauthorized");
    let status = call(
        root,
        json!({"TaskStatus":{"task":prior,"conversation":room,"command_id":"verify","text":"发出去了吗？"}}),
    )?;
    assert!(
        status["reply"]
            .as_str()
            .unwrap()
            .contains("插件写入（send）结果待核实")
    );
    assert!(!status["reply"].as_str().unwrap().contains(goal));
    let follow = submit("more", "?")?;
    wait(&mut kernel, &follow, "completed")?;
    let calls = fs::read_to_string(root.join("unanswered.jsonl"))?;
    assert!(!calls.contains(goal));
    assert_eq!(
        fs::read_to_string(root.join("sent"))?,
        format!("{} {goal}\n", receipt.operation)
    );
    assert_eq!(kernel.snapshot(&prior)?.state, "waiting");
    Ok(())
}
