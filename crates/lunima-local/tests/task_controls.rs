mod common;
use common::{Server, client, run_client, wait_for_state};
use lunima_core::{Action, Control, Decision, Event, Host, Kernel, Model, Result, Snapshot};
use lunima_local::sample::{self, FixedModel, SampleHost};
use std::{fs, path::Path};

fn paused_task(root: &Path) -> Result<String> {
    let receipt = client(
        root,
        &["submit", "--command-id", "submit", "--pause-before-write"],
    );
    let id = receipt["task"].as_str().unwrap();
    let held = wait_for_state(root, id, "waiting");
    assert_eq!(held["version"], 1);
    let events: Vec<Event> = serde_json::from_value(client(root, &["events", id]))?;
    let last = events.last().unwrap();
    assert_eq!(last.kind, "before_dispatch");
    let proposal: serde_json::Value = serde_json::from_str(&last.detail)?;
    assert_eq!(proposal["version"], 1);
    assert_eq!(proposal["action"]["tool"], "draft.save");
    assert!(
        proposal["action"]["input"]
            .as_str()
            .unwrap()
            .contains("每席每月 30 元")
    );
    assert_eq!(fs::read_dir(root.join("drafts"))?.count(), 0);
    Ok(id.into())
}

fn dispatched_drafts(root: &Path, id: &str) -> Result<Vec<Action>> {
    let events: Vec<Event> = serde_json::from_value(client(root, &["events", id]))?;
    let mut drafts = Vec::new();
    for event in events.iter().filter(|e| e.kind == "dispatched") {
        let (_, action): (String, Action) = serde_json::from_str(&event.detail)?;
        if action.tool == "draft.save" {
            drafts.push(action);
        }
    }
    Ok(drafts)
}

#[test]
fn revised_goal_survives_restart_and_only_its_draft_is_dispatched() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let server = Server::start(root)?;
    let id = paused_task(root)?;
    let revise = [
        "revise",
        &id,
        "--goal",
        "offline-only",
        "--version",
        "1",
        "--command-id",
        "edit",
    ];
    let receipt = client(root, &revise);
    assert_eq!(receipt["version"], 2);
    assert_eq!(receipt["state"], "waiting");
    let stale = run_client(
        root,
        &[
            "cancel",
            &id,
            "--version",
            "1",
            "--command-id",
            "other-client",
        ],
    );
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("current 2"));
    let reused = run_client(
        root,
        &[
            "revise",
            &id,
            "--goal",
            "full",
            "--version",
            "1",
            "--command-id",
            "edit",
        ],
    );
    assert!(!reused.status.success());
    assert!(String::from_utf8_lossy(&reused.stderr).contains("command ID conflict"));
    let unchanged = client(root, &["show", &id]);
    assert_eq!(unchanged["cursor"], receipt["cursor"]);
    assert_eq!(unchanged["goal"], sample::OFFLINE_GOAL);

    drop(server);
    let _restarted = Server::start(root)?;
    assert_eq!(client(root, &["show", &id]), unchanged);
    assert!(dispatched_drafts(root, &id)?.is_empty());
    let release = ["release", &id, "--version", "2", "--command-id", "resume"];
    let released = client(root, &release);
    let task = wait_for_state(root, &id, "completed");
    let body = fs::read_to_string(task["artifact"].as_str().unwrap())?;
    for expected in [
        "断网后可编辑，重新联网后同步",
        "首次登录需要联网",
        "日常离线能力仍待确认",
        "A#offline",
        "B#login",
        "../materials/A.md#离线",
        "../materials/B.md#登录",
    ] {
        assert!(body.contains(expected), "missing {expected}");
    }
    for stale in ["费用", "价格", "30", "50", "#price"] {
        assert!(
            !body.contains(stale),
            "stale content in revised draft: {stale}"
        );
    }
    assert_eq!(fs::read_dir(root.join("drafts"))?.count(), 1);
    let writes = dispatched_drafts(root, &id)?;
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].input, body);
    assert_eq!(client(root, &revise), receipt);
    assert_eq!(client(root, &release), released);
    assert_eq!(client(root, &["show", &id])["cursor"], task["cursor"]);
    Ok(())
}

#[test]
fn cancel_before_dispatch_survives_release_and_restart_without_a_draft() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let server = Server::start(root)?;
    let id = paused_task(root)?;
    let cancel = ["cancel", &id, "--version", "1", "--command-id", "stop"];
    let cancelled = client(root, &cancel);
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(
        client(
            root,
            &["release", &id, "--version", "1", "--command-id", "resume"]
        )["state"],
        "cancelled"
    );
    drop(server);
    let _restarted = Server::start(root)?;
    assert_eq!(client(root, &cancel), cancelled);
    assert_eq!(client(root, &["show", &id])["state"], "cancelled");
    assert_eq!(fs::read_dir(root.join("drafts"))?.count(), 0);
    assert!(dispatched_drafts(root, &id)?.is_empty());
    Ok(())
}

#[test]
fn late_tool_receipt_is_kept_out_of_the_revised_goal() -> Result<()> {
    struct ReviseDuringSave<'a> {
        host: &'a SampleHost,
        db: &'a Path,
        id: &'a str,
    }
    impl Host for ReviseDuringSave<'_> {
        fn execute(&self, operation: &str, action: &Action) -> Result<String> {
            let file = self.host.execute(operation, action)?;
            if action.tool == "draft.save" {
                let mut controller = Kernel::open(self.db)?;
                controller.control(
                    self.id,
                    "edit",
                    1,
                    Control::Revise {
                        goal: sample::OFFLINE_GOAL.into(),
                    },
                )?;
                let waiting = controller.snapshot(self.id)?;
                assert_eq!(waiting.pending_receipts[0].operation, operation);
                assert_eq!(waiting.pending_receipts[0].version, 1);
            }
            Ok(file)
        }
    }
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("state.sqlite");
    let mut kernel = Kernel::open(&db)?;
    let host = SampleHost::initialize(dir.path())?;
    let id = kernel.submit("submit", sample::GOAL, &sample::grants())?;
    kernel.tick(&FixedModel, &host)?;
    kernel.tick(&FixedModel, &host)?;
    kernel.tick(
        &FixedModel,
        &ReviseDuringSave {
            host: &host,
            db: &db,
            id: &id,
        },
    )?;
    let revised = kernel.snapshot(&id)?;
    assert!(
        revised.artifact.is_none()
            && revised.observations.is_empty()
            && revised.pending_receipts.is_empty()
    );
    assert_eq!(revised.version, 2);
    let observed = kernel.events(&id, revised.cursor - 1)?;
    assert_eq!(observed[0].kind, "observed");
    let (_, old_file): (String, String) = serde_json::from_str(&observed[0].detail)?;
    assert!(fs::read_to_string(old_file)?.contains("每席每月 30 元"));
    while kernel.tick(&FixedModel, &host)? {}
    let delivered = kernel.snapshot(&id)?;
    assert_eq!(delivered.state, "completed");
    assert!(!fs::read_to_string(delivered.artifact.unwrap())?.contains("#price"));
    assert_eq!(fs::read_dir(dir.path().join("drafts"))?.count(), 2);
    Ok(())
}

#[test]
fn releasing_an_unchanged_goal_dispatches_the_held_proposal() -> Result<()> {
    struct NoReplan;
    impl Model for NoReplan {
        fn next(&self, _: &Snapshot) -> Result<Decision> {
            panic!("the proposal is already recorded");
        }
    }
    let dir = tempfile::tempdir()?;
    let host = SampleHost::initialize(dir.path())?;
    let mut kernel = Kernel::open(&dir.path().join("state.sqlite"))?;
    let id = kernel.submit_with_checkpoint(
        "submit",
        sample::GOAL,
        &sample::grants(),
        Some("draft.save"),
    )?;
    while kernel.tick(&FixedModel, &host)? {}
    assert_eq!(kernel.snapshot(&id)?.state, "waiting");
    kernel.control(&id, "release", 1, Control::Release)?;
    kernel.tick(&NoReplan, &host)?;
    while kernel.tick(&FixedModel, &host)? {}
    assert_eq!(kernel.snapshot(&id)?.state, "completed");
    assert_eq!(fs::read_dir(dir.path().join("drafts"))?.count(), 1);
    Ok(())
}
