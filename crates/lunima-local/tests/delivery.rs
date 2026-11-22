mod common;

use common::{Server, client, run_client, wait_for_state};
use lunima_core::Result;
use serde_json::Value;
use std::{fs, path::Path};
use tempfile::tempdir;

#[test]
fn a_model_cannot_change_the_commission_or_finish_required_delivery_with_a_private_receipt()
-> Result<()> {
    use lunima_core::{Decision, DeliveryRequest, Grant, Kernel, Model, Snapshot};
    use lunima_local::sample::{self, FixedModel, SampleHost};
    struct WrongDelivery {
        change_destination: bool,
    }
    impl Model for WrongDelivery {
        fn next(&self, task: &Snapshot) -> Result<Decision> {
            match FixedModel.next(task)? {
                Decision::RequestDelivery(mut request) if self.change_destination => {
                    request.action.resource = "another destination".into();
                    Ok(Decision::RequestDelivery(request))
                }
                Decision::RequestDelivery(DeliveryRequest { artifact, .. }) => {
                    Ok(Decision::Complete(artifact))
                }
                other => Ok(other),
            }
        }
    }
    let dir = tempdir()?;
    let mut kernel = Kernel::open(&dir.path().join("state.sqlite"))?;
    let host = SampleHost::initialize(dir.path())?;
    let scope = Grant {
        tool: "draft.share".into(),
        resource: "shared".into(),
    };
    for (command, change_destination) in [("private-only", false), ("other-target", true)] {
        let task = kernel.submit_scoped(
            command,
            sample::SHARE_GOAL,
            &sample::grants(),
            None,
            Some(&scope),
        )?;
        assert!(
            kernel
                .submit(command, sample::SHARE_GOAL, &sample::grants())
                .is_err()
        );
        while kernel.tick(&WrongDelivery { change_destination }, &host)? {}
        assert_eq!(kernel.snapshot(&task)?.state, "failed");
        assert!(!dir.path().join("shared").exists());
    }
    Ok(())
}

fn submit(root: &Path, goal: &str, command: &str) -> String {
    client(root, &["submit", "--goal", goal, "--command-id", command])["task"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn decide(root: &Path, snapshot: &Value, command: &str, choice: &str) -> std::process::Output {
    run_client(
        root,
        &[
            "decide",
            snapshot["id"].as_str().unwrap(),
            "--version",
            &snapshot["version"].to_string(),
            "--command-id",
            command,
            "--request",
            snapshot["delivery"]["id"].as_str().unwrap(),
            choice,
        ],
    )
}

#[test]
fn optional_refusal_preserves_private_completion_and_replays_the_decision() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let _server = Server::start(root)?;
    let id = submit(root, "private", "original");
    let draft = wait_for_state(root, &id, "completed");
    assert_eq!(draft["delivery"]["required"], false);
    assert!(Path::new(draft["artifact"].as_str().unwrap()).is_file());
    let refusal = decide(root, &draft, "decision", "decline");
    assert!(refusal.status.success());
    assert_eq!(
        refusal.stdout,
        decide(root, &draft, "decision", "decline").stdout
    );
    assert!(!decide(root, &draft, "reversal", "approve").status.success());
    let after = client(root, &["show", &id]);
    assert_eq!(after["state"], "completed");
    assert_eq!(after["delivery"]["state"], "declined");
    assert_eq!(after["artifact"], draft["artifact"]);
    assert!(!root.join("shared").exists());
    Ok(())
}

#[test]
fn required_refusal_waits_for_a_new_goal_and_old_approval_cannot_write() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let _server = Server::start(root)?;
    let id = submit(root, "share", "initial");
    let first = wait_for_state(root, &id, "waiting");
    let other = submit(root, "private", "independent");
    wait_for_state(root, &other, "completed");
    assert!(
        !run_client(
            root,
            &["release", &id, "--version", "1", "--command-id", "release"]
        )
        .status
        .success()
    );
    assert!(decide(root, &first, "refuse", "decline").status.success());
    let waiting = client(root, &["show", &id]);
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(waiting["artifact"], first["artifact"]);
    client(
        root,
        &[
            "revise",
            &id,
            "--version",
            "1",
            "--command-id",
            "new-scope",
            "--goal",
            "offline-private",
        ],
    );
    let revised = wait_for_state(root, &id, "completed");
    assert_eq!(revised["version"], 2);
    assert_ne!(revised["delivery"]["id"], first["delivery"]["id"]);
    assert!(!decide(root, &first, "stale", "approve").status.success());
    assert!(
        !revised["delivery"]["action"]["input"]
            .as_str()
            .unwrap()
            .contains("每席每月")
    );
    assert!(!root.join("shared").exists());
    Ok(())
}

#[test]
fn required_approval_after_restart_delivers_only_the_previewed_bytes() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let server = Server::start(root)?;
    let id = submit(root, "share", "required");
    let before = wait_for_state(root, &id, "waiting");
    drop(server);
    let _server = Server::start(root)?;
    let decision = decide(root, &before, "owner", "approve");
    assert!(decision.status.success());
    let after = wait_for_state(root, &id, "completed");
    let path = root
        .join("shared")
        .join(format!("{}.md", before["delivery"]["id"].as_str().unwrap()));
    let content = client(root, &["read-draft", &id, "--shared"]);
    assert_eq!(content, before["delivery"]["action"]["input"]);
    assert_eq!(fs::read_to_string(path)?, content.as_str().unwrap());
    assert_eq!(after["artifact"], after["delivery"]["result"]);
    assert_eq!(
        decision.stdout,
        decide(root, &before, "owner", "approve").stdout
    );
    assert_eq!(fs::read_dir(root.join("shared"))?.count(), 1);
    Ok(())
}

#[test]
fn optional_approval_creates_one_linked_commission_without_reopening_the_private_one() -> Result<()>
{
    let dir = tempdir()?;
    let root = dir.path();
    let _server = Server::start(root)?;
    let id = submit(root, "private", "private");
    let parent = wait_for_state(root, &id, "completed");
    assert!(
        decide(root, &parent, "share-copy", "approve")
            .status
            .success()
    );
    assert!(
        decide(root, &parent, "share-copy", "approve")
            .status
            .success()
    );
    let after = client(root, &["show", &id]);
    let child = after["delivery"]["executor"].as_str().unwrap();
    assert_ne!(child, id);
    let shared = wait_for_state(root, child, "completed");
    assert_eq!(shared["delivery"]["task"], id);
    assert_eq!(after["artifact"], parent["artifact"]);
    assert_eq!(after["state"], "completed");
    assert_eq!(client(root, &["list"]).as_array().unwrap().len(), 2);
    assert_eq!(fs::read_dir(root.join("shared"))?.count(), 1);
    Ok(())
}

#[test]
fn a_crash_after_sharing_reconciles_the_approved_operation_once() -> Result<()> {
    use std::time::{Duration, Instant};
    let dir = tempdir()?;
    let root = dir.path();
    let server = Server::with_args(root, &["--sample-fault", "pause-after-share"])?;
    let id = submit(root, "share", "required");
    let pending = wait_for_state(root, &id, "waiting");
    assert!(
        decide(root, &pending, "approve", "approve")
            .status
            .success()
    );
    let marker = root.join("after-share.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !marker.try_exists()? {
        assert!(
            Instant::now() < deadline,
            "share did not reach the receipt boundary"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    let operation = pending["delivery"]["id"].as_str().unwrap();
    let db = rusqlite::Connection::open(root.join("state.sqlite"))?;
    let missing: bool = db.query_row(
        "SELECT output IS NULL FROM actions WHERE operation=?1",
        [operation],
        |r| r.get(0),
    )?;
    assert!(missing);
    drop(server);
    let _server = Server::start(root)?;
    let done = wait_for_state(root, &id, "completed");
    assert_eq!(done["artifact"], done["delivery"]["result"]);
    assert_eq!(fs::read_dir(root.join("shared"))?.count(), 1);
    assert!(
        client(root, &["events", &id])
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "reconciled" && e["detail"] == operation)
    );
    Ok(())
}
