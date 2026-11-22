mod common;

use common::{Server, client, run_client, wait_for_state};
use lunima_core::{Action, Control, Event, Host, Kernel, Result};
use lunima_local::sample::{self, FixedModel, SampleHost};
use rusqlite::{Connection, OpenFlags, params};
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

struct Interrupted {
    task: String,
    operation: String,
    draft: PathBuf,
    content: String,
}

fn drafts(root: &Path) -> Result<Vec<PathBuf>> {
    Ok(fs::read_dir(root.join("drafts"))?
        .map(|entry| entry.map(|file| file.path()))
        .collect::<std::io::Result<_>>()?)
}

fn interrupt_after_save(root: &Path) -> Result<Interrupted> {
    let server = Server::with_args(
        root,
        &["--sample-append-only", "--sample-fault", "pause-after-save"],
    )?;
    let receipt = client(root, &["submit", "--command-id", "compare"]);
    let task = receipt["task"].as_str().unwrap().to_owned();
    let signal = root.join("after-save.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !signal.try_exists()? {
        assert!(
            Instant::now() < deadline,
            "host did not reach the post-save checkpoint"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let marker: serde_json::Value = serde_json::from_slice(&fs::read(signal)?)?;
    let operation = marker["operation"].as_str().unwrap().to_owned();
    let files = drafts(root)?;
    assert_eq!(files.len(), 1);
    let draft = files.into_iter().next().unwrap();
    assert_ne!(draft.file_stem().unwrap().to_str().unwrap(), operation);
    let db =
        Connection::open_with_flags(root.join("state.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (action, output): (String, Option<String>) = db.query_row(
        "SELECT action,output FROM actions WHERE task=?1 AND operation=?2",
        params![task, operation],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(output, None, "the executor already received the result");
    let content = fs::read_to_string(&draft)?;
    assert_eq!(serde_json::from_str::<Action>(&action)?.input, content);
    // The tool is waiting outside SQLite. Drop kills and joins the actual
    // executor process while its result is still unacknowledged.
    drop(server);
    Ok(Interrupted {
        task,
        operation,
        draft,
        content,
    })
}

fn verify_restored(root: &Path, cut: &Interrupted) -> Result<()> {
    let completed = wait_for_state(root, &cut.task, "completed");
    let artifact = Path::new(completed["artifact"].as_str().unwrap()).canonicalize()?;
    assert_eq!(artifact, cut.draft.canonicalize()?);
    assert_eq!(fs::read_to_string(artifact)?, cut.content);
    // The append-only host would allocate a different file for every execution.
    assert_eq!(drafts(root)?, vec![cut.draft.clone()]);
    let events: Vec<Event> = serde_json::from_value(client(root, &["events", &cut.task]))?;
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == "reconciled" && e.detail == cut.operation)
            .count(),
        1
    );
    assert_eq!(events.iter().filter(|e| e.kind == "completed").count(), 1);
    Ok(())
}

#[test]
fn restart_recovers_the_original_draft_without_running_the_tool_again() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cut = interrupt_after_save(dir.path())?;
    let _server = Server::start(dir.path())?;
    verify_restored(dir.path(), &cut)
}

#[test]
fn uncertain_write_survives_restart_and_read_only_rechecks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let cut = interrupt_after_save(root)?;
    let server = Server::with_args(root, &["--sample-fault", "receipt-timeout"])?;
    let held = wait_for_state(root, &cut.task, "waiting");
    assert!(held["problem"].as_str().unwrap().contains("结果待核实"));
    assert!(held["problem"].as_str().unwrap().contains(&format!(
        "lunima recheck {} --operation {}",
        cut.task, cut.operation
    )));
    assert_eq!(held["pending_receipts"][0]["operation"], cut.operation);
    assert_eq!(held["pending_receipts"][0]["version"], 1);
    assert!(
        held["pending_receipts"][0]["evidence"]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
    assert!(held["artifact"].is_null());
    let recheck = ["recheck", &cut.task, "--operation", &cut.operation];
    assert_eq!(client(root, &recheck), held);
    assert!(
        !run_client(
            root,
            &[
                "release",
                &cut.task,
                "--version",
                "1",
                "--command-id",
                "try-release"
            ]
        )
        .status
        .success()
    );
    let other = client(
        root,
        &[
            "submit",
            "--command-id",
            "independent",
            "--pause-before-write",
        ],
    );
    let other_id = other["task"].as_str().unwrap();
    wait_for_state(root, other_id, "waiting");
    assert!(
        !run_client(root, &["recheck", other_id, "--operation", &cut.operation])
            .status
            .success()
    );
    assert_eq!(drafts(root)?, vec![cut.draft.clone()]);
    drop(server);

    let _restarted = Server::start(root)?;
    assert_eq!(client(root, &["show", &cut.task]), held);
    client(root, &recheck);
    verify_restored(root, &cut)?;
    let final_snapshot = client(root, &["show", &cut.task]);
    assert_eq!(client(root, &recheck), final_snapshot);
    Ok(())
}

#[test]
fn a_live_timeout_keeps_evidence_even_if_the_user_cancels() -> Result<()> {
    struct LostReply<'a>(&'a SampleHost);
    impl Host for LostReply<'_> {
        fn execute(&self, operation: &str, action: &Action) -> Result<String> {
            let result = self.0.execute(operation, action)?;
            if action.tool == "draft.save" {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "write reply timed out",
                )
                .into());
            }
            Ok(result)
        }
    }
    let dir = tempfile::tempdir()?;
    let host = SampleHost::with_options(dir.path(), true, None)?;
    let mut kernel = Kernel::open(&dir.path().join("state.sqlite"))?;
    let task = kernel.submit("submit", sample::GOAL, &sample::grants())?;
    while kernel.tick(&FixedModel, &LostReply(&host))? {}
    let held = kernel.snapshot(&task)?;
    assert_eq!(held.state, "waiting");
    assert!(held.problem.unwrap().contains("write reply timed out"));
    assert_eq!(held.pending_receipts.len(), 1);
    kernel.control(&task, "stop", 1, Control::Cancel)?;
    let resolved = kernel.recheck(&task, &held.pending_receipts[0].operation, &host)?;
    assert_eq!(resolved.state, "cancelled");
    assert!(resolved.artifact.is_none() && resolved.pending_receipts.is_empty());
    assert!(!kernel.tick(&FixedModel, &host)?);
    assert_eq!(drafts(dir.path())?.len(), 1);
    Ok(())
}

#[test]
fn losing_the_receipt_store_does_not_change_the_tool_contract() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let cut = interrupt_after_save(root)?;
    let receipts = root.join("sample-draft-service");
    fs::remove_file(receipts.join(&cut.operation))?;
    fs::remove_dir(receipts)?;
    let _server = Server::start(root)?;
    let task = wait_for_state(root, &cut.task, "waiting");
    assert_eq!(task["pending_receipts"][0]["operation"], cut.operation);
    assert!(
        task["pending_receipts"][0]["evidence"]
            .as_str()
            .unwrap()
            .contains("no receipt")
    );
    assert_eq!(drafts(root)?, vec![cut.draft]);
    Ok(())
}

#[test]
fn verified_safe_retry_uses_the_original_operation() -> Result<()> {
    struct TimeoutBeforeSave<'a>(&'a SampleHost);
    impl Host for TimeoutBeforeSave<'_> {
        fn execute(&self, op: &str, action: &Action) -> Result<String> {
            if action.tool == "draft.save" {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "no reply").into());
            }
            self.0.execute(op, action)
        }
    }
    let dir = tempfile::tempdir()?;
    let host = SampleHost::initialize(dir.path())?;
    let mut kernel = Kernel::open(&dir.path().join("state.sqlite"))?;
    let id = kernel.submit("submit", sample::GOAL, &sample::grants())?;
    while kernel.tick(&FixedModel, &TimeoutBeforeSave(&host))? {}
    let held = kernel.snapshot(&id)?;
    let op = &held.pending_receipts[0].operation;
    assert_eq!(kernel.recheck(&id, op, &host)?.state, "running");
    assert!(
        drafts(dir.path())?.is_empty(),
        "recheck must not execute the tool"
    );
    while kernel.tick(&FixedModel, &host)? {}
    let completed = kernel.snapshot(&id)?;
    assert_eq!(completed.state, "completed");
    assert_eq!(
        Path::new(completed.artifact.as_ref().unwrap())
            .file_stem()
            .unwrap(),
        op.as_str()
    );
    assert_eq!(drafts(dir.path())?.len(), 1);
    Ok(())
}
