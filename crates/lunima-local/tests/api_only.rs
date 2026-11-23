use lunima_core::{
    Action, Database, Decision, FollowUp, FollowUpState, Host, Kernel, Model, Result, Snapshot,
};
use lunima_local::{
    chat::{self, ChatProvider, Message, Selection},
    executor::serve_desktop,
    protocol::{self, ClientCommand},
    sample::{self, FixedModel, SampleHost},
    team,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct EchoApi;
impl ChatProvider for EchoApi {
    fn complete(&self, selection: &Selection, messages: &[Message]) -> Result<String> {
        assert_eq!(selection.model, "api-fixture");
        assert!(
            messages
                .iter()
                .all(|message| !message.content.contains("must-stay-local"))
        );
        Ok(format!(
            "provider returned {}",
            messages.last().unwrap().content
        ))
    }
}

// Reconstruct an old successful model-free reminder through the normal Core interfaces.
struct OldReminder;
impl Model for OldReminder {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        Ok(match task.observations.last() {
            Some(receipt) => Decision::Complete(receipt.output.clone()),
            None => Decision::Act(Action {
                tool: team::PUBLISH.into(),
                resource: "conversation".into(),
                input: task.goal.clone(),
            }),
        })
    }
}
impl Host for OldReminder {
    fn execute(&self, _: &str, action: &Action) -> Result<String> {
        Ok(action.input.clone())
    }
}

#[test]
#[ignore = "spawned as an independent API worker by the transport test"]
fn api_worker() -> Result<()> {
    serve_desktop(
        Path::new(&std::env::var_os("LUNIMA_API_TEST_ROOT").unwrap()),
        2,
        Arc::new(EchoApi),
    )
}

struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Worker {
    fn start(root: &Path, api: bool) -> Result<Self> {
        let mut cmd = if api {
            let mut cmd = Command::new(std::env::current_exe()?);
            cmd.args(["--ignored", "--exact", "api_worker"])
                .env("LUNIMA_API_TEST_ROOT", root);
            cmd
        } else {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_lunima"));
            cmd.arg("--workspace").arg(root).arg("demo-serve");
            cmd
        };
        let mut process = Self(cmd.stdout(Stdio::null()).stderr(Stdio::inherit()).spawn()?);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if process.0.try_wait()?.is_some() {
                return Err("worker exited before readiness".into());
            }
            if protocol::endpoint(root)
                .is_ok_and(|end| end.pid == process.0.id() && end.api_models_only == api)
                && protocol::desktop_call(root, ClientCommand::Ping).is_ok()
            {
                return Ok(process);
            }
            if Instant::now() >= deadline {
                return Err("worker did not start".into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn call(root: &Path, command: Value) -> Result<Value> {
    protocol::desktop_call(root, serde_json::from_value(command)?)
}
fn wait(kernel: &mut Kernel, task: &str, state: &str) -> Result<lunima_core::Snapshot> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let current = kernel.snapshot(task)?;
        if current.state == state {
            return Ok(current);
        }
        if Instant::now() >= until {
            return Err(format!("wanted {state}, saw {:?}", current.state).into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn fresh_desktop_uses_only_its_api_and_rejects_old_clients() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let _worker = Worker::start(root, true)?;
    let submit = json!({"Submit":{"goal":"Full","command_id":"old-client"}});
    assert!(protocol::call(root, serde_json::from_value(submit)?).is_err());
    assert!(
        call(
            root,
            json!({"Collaborate":{"command_id":Uuid::new_v4().to_string()}})
        )
        .is_err()
    );
    assert!(call(root,json!({"ScheduleFollowUp":{"id":Uuid::new_v4().to_string(),"due_at_ms":1,"text":"no model"}})).is_err());
    assert_eq!(call(root, json!("List"))?, json!([]));
    let accepted = call(
        root,
        json!({"Chat":{"command_id":"turn","conversation":Uuid::new_v4().to_string(),
        "profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":"original input"}}),
    )?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    assert_eq!(
        wait(&mut kernel, accepted["task"].as_str().unwrap(), "completed")?
            .artifact
            .as_deref(),
        Some("provider returned original input")
    );
    for file in [
        "sample-draft-mode",
        "sample-draft-service",
        "materials",
        "drafts",
        "shared",
    ] {
        assert!(!root.join(file).exists(), "unexpected sample path {file}");
    }
    Ok(())
}

#[test]
fn upgraded_workspace_preserves_real_timers_history_and_cancellation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let demo = SampleHost::initialize(root)?;
    let db = Database::sqlite(root.join("state.sqlite"));
    let mut kernel = Kernel::open_database(&db)?;
    let old = kernel.submit("old", sample::OFFLINE_GOAL, &sample::grants())?;
    while kernel.tick(&FixedModel, &demo)? {}
    let draft = sample::read_artifact(root, &kernel.snapshot(&old)?, false)?;
    let hold = kernel.submit_with_checkpoint(
        "held",
        sample::GOAL,
        &sample::grants(),
        Some("draft.save"),
    )?;
    while kernel.tick(&FixedModel, &demo)? {}
    assert_eq!(kernel.snapshot(&hold)?.state, "waiting");
    let ctx = chat::context(&Uuid::new_v4().to_string())?;
    let legacy_turn = kernel.submit_in_context(
        &ctx,
        "previous",
        "must-stay-local",
        &[team::publish_grant()],
    )?;
    while kernel.tick(&OldReminder, &OldReminder)? {}
    assert_eq!(
        kernel.snapshot(&legacy_turn)?.artifact.as_deref(),
        Some("must-stay-local")
    );
    let mut follow = FollowUp {
        source: "desktop".into(),
        event_id: "unbound".into(),
        due_at_ms: 1,
        goal: "do not publish this".into(),
        grants: vec![team::publish_grant()],
    };
    kernel.schedule_follow_up(&ctx, &follow)?;
    follow.event_id = "already-fired".into();
    kernel.schedule_follow_up(&ctx, &follow)?;
    let FollowUpState::Fired {
        task: formerly_queued,
    } = kernel.deliver_follow_up(&ctx, "desktop", "already-fired")?
    else {
        panic!("overdue reminder was not materialized");
    };
    follow.event_id = "bound".into();
    follow.goal = "original follow-up".into();
    follow.grants = vec![
        Selection {
            profile: Uuid::new_v4().to_string(),
            model: "api-fixture".into(),
        }
        .grant()?,
    ];
    kernel.schedule_follow_up(&ctx, &follow)?;
    let sample_count = fs::read_dir(root.join("drafts"))?.count();
    let _worker = Worker::start(root, true)?;
    let rejected = wait(&mut kernel, &formerly_queued, "failed")?;
    assert!(rejected.artifact.is_none());
    assert!(rejected.problem.unwrap().contains("旧版演示"));
    let mut new_turn = json!({"Chat":{"command_id":"new-api","conversation":ctx.conversation,"anchor":legacy_turn,
        "profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":"new input"}});
    assert!(call(root, new_turn.clone()).is_err());
    new_turn["Chat"].as_object_mut().unwrap().remove("anchor");
    let new = call(root, new_turn)?;
    assert_eq!(
        wait(&mut kernel, new["task"].as_str().unwrap(), "completed")?
            .artifact
            .as_deref(),
        Some("provider returned new input")
    );
    assert_eq!(
        call(root, json!({"ReadDraft":{"task":old,"shared":false}}))?,
        draft
    );
    assert!(
        call(
            root,
            json!({"Release":{"task":hold,"version":1,"command_id":"legacy-release"}})
        )
        .is_err()
    );
    assert_eq!(
        call(
            root,
            json!({"Cancel":{"task":hold,"version":1,"command_id":"cancel"}})
        )?["state"],
        "cancelled"
    );
    assert!(matches!(
        kernel.follow_up_status(&ctx, "desktop", "unbound")?,
        FollowUpState::Cancelled
    ));
    let until = Instant::now() + Duration::from_secs(10);
    let fired = loop {
        if let FollowUpState::Fired { task } = kernel.follow_up_status(&ctx, "desktop", "bound")? {
            break task;
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        wait(&mut kernel, &fired, "completed")?.artifact.as_deref(),
        Some("provider returned original follow-up")
    );
    assert_eq!(fs::read_dir(root.join("drafts"))?.count(), sample_count);
    Ok(())
}

#[test]
fn desktop_cannot_submit_to_an_already_running_demo_worker() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let _worker = Worker::start(root, false)?;
    assert_eq!(call(root, json!("List"))?, json!([]));
    assert!(
        call(root, json!({"Submit":{"command_id":"forbidden"}}))
            .unwrap_err()
            .to_string()
            .contains("只能查看记录或取消任务")
    );
    let task = protocol::call(
        root,
        serde_json::from_value(
            json!({"Submit":{"command_id":"explicit-demo","pause_before_write":true}}),
        )?,
    )?;
    assert_eq!(
        call(
            root,
            json!({"Cancel":{"task":task["task"],"version":1,"command_id":"stop"}})
        )?["state"],
        "cancelled"
    );
    Ok(())
}
