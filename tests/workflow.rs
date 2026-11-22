use lunima::{
    Action, Decision, Host, Kernel, Model, Result, Snapshot,
    sample::{self, FixedModel, SampleHost},
};
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn verify_draft(path: &Path) {
    let body = fs::read_to_string(path).unwrap();
    // A price or claim is only correct when it belongs to the right plan.
    let row = |name: &str| {
        body.lines()
            .find_map(|line| {
                let mut cells = line.strip_prefix('|')?.split('|').map(str::trim);
                if cells.next()? != name {
                    return None;
                }
                Some((cells.next()?, cells.next()?))
            })
            .unwrap_or_else(|| panic!("missing {name} in {body}"))
    };
    assert_eq!(row("项目"), ("甲方案", "乙方案"));
    let (a_price, b_price) = row("费用");
    let (a_offline, b_offline) = row("离线可用性");
    for (cell, expected) in [
        (a_price, "每席每月 30 元"),
        (a_price, "A#price"),
        (b_price, "每席每月 50 元"),
        (b_price, "B#price"),
        (a_offline, "断网后可编辑，重新联网后同步"),
        (a_offline, "A#offline"),
        (b_offline, "首次登录需要联网"),
        (b_offline, "B#login"),
        (b_offline, "日常离线能力仍待确认"),
    ] {
        assert!(cell.contains(expected), "missing {expected} in {cell}");
    }
    let drafts = path.parent().unwrap();
    let materials = drafts.parent().unwrap().join("materials");
    for (id, file, heading, quote) in [
        (
            "A#offline",
            "A.md",
            "离线",
            "断网后可编辑，重新联网后同步。",
        ),
        ("A#price", "A.md", "费用", "每席每月 30 元。"),
        ("B#login", "B.md", "登录", "首次登录需要联网。"),
        ("B#price", "B.md", "费用", "每席每月 50 元。"),
    ] {
        let label = format!("[{id} ");
        let citation = body
            .lines()
            .find(|line| line.contains(&label))
            .unwrap_or_else(|| panic!("missing link for {id}"));
        let (_, destination) = citation.split_once("](").unwrap();
        let (href, _) = destination.split_once(')').unwrap();
        let (target, anchor) = href.split_once('#').unwrap();
        assert!(Path::new(target).is_relative(), "non-portable link: {href}");
        assert_eq!(anchor, heading, "{id}");
        let source = drafts.join(target).canonicalize().unwrap();
        assert_eq!(source, materials.join(file).canonicalize().unwrap(), "{id}");
        let content = fs::read_to_string(source).unwrap();
        let mut lines = content.lines();
        let section = format!("## {heading}");
        assert!(lines.any(|line| line == section), "missing {href}");
        assert!(
            lines
                .take_while(|line| !line.starts_with('#'))
                .any(|line| line == quote),
            "wrong evidence for {id}"
        );
    }
}

#[test]
fn submission_retry_and_event_cursor_survive_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("state.sqlite");
    let mut kernel = Kernel::open(&db)?;
    let id = kernel.submit("retry", sample::GOAL, &sample::grants())?;
    let before = kernel.snapshot(&id)?;
    assert_eq!(before.state, "accepted");
    drop(kernel);
    let mut kernel = Kernel::open(&db)?;
    assert_eq!(kernel.submit("retry", sample::GOAL, &sample::grants())?, id);
    assert!(
        kernel
            .submit("retry", "changed", &sample::grants())
            .is_err()
    );
    let host = SampleHost::initialize(dir.path())?;
    while kernel.tick(&FixedModel, &host)? {}
    let task = kernel.snapshot(&id)?;
    assert_eq!(task.state, "completed");
    verify_draft(Path::new(task.artifact.as_ref().unwrap()));
    let events = kernel.events(&id, before.cursor)?;
    assert_eq!(events.len(), 7);
    assert_eq!(events.last().unwrap().sequence, task.cursor);
    assert!(kernel.events(&id, task.cursor)?.is_empty());
    assert_eq!(fs::read_dir(dir.path().join("drafts"))?.count(), 1);
    Ok(())
}

#[test]
fn denied_action_never_reaches_host() -> Result<()> {
    struct Forbidden;
    impl Model for Forbidden {
        fn next(&self, _: &Snapshot) -> Result<Decision> {
            Ok(Decision::Act(Action {
                tool: "draft.save".into(),
                resource: "shared".into(),
                input: "no".into(),
            }))
        }
    }
    struct Never;
    impl Host for Never {
        fn execute(&self, _: &str, _: &Action) -> Result<String> {
            panic!("unauthorized dispatch");
        }
    }
    let dir = tempfile::tempdir()?;
    let mut kernel = Kernel::open(&dir.path().join("state.sqlite"))?;
    let id = kernel.submit("denied", sample::GOAL, &sample::grants())?;
    kernel.tick(&Forbidden, &Never)?;
    let task = kernel.snapshot(&id)?;
    assert_eq!(task.state, "failed");
    assert!(task.problem.unwrap().contains("grant"));
    Ok(())
}

#[test]
fn written_draft_is_reconciled_after_lost_result() -> Result<()> {
    struct CrashAfterSave(SampleHost);
    impl Host for CrashAfterSave {
        fn execute(&self, operation: &str, action: &Action) -> Result<String> {
            let result = self.0.execute(operation, action)?;
            if action.tool == "draft.save" {
                panic!("simulate process interruption after durable write");
            }
            Ok(result)
        }
    }
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("state.sqlite");
    let mut kernel = Kernel::open(&db)?;
    let host = CrashAfterSave(SampleHost::initialize(dir.path())?);
    let id = kernel.submit("crash", sample::GOAL, &sample::grants())?;
    kernel.tick(&FixedModel, &host)?;
    kernel.tick(&FixedModel, &host)?;
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || kernel.tick(&FixedModel, &host)
        ))
        .is_err()
    );
    drop(kernel);
    let files: Vec<_> = fs::read_dir(dir.path().join("drafts"))?.collect();
    assert_eq!(files.len(), 1);
    let mut kernel = Kernel::open(&db)?;
    let host = SampleHost::initialize(dir.path())?;
    while kernel.tick(&FixedModel, &host)? {}
    let task = kernel.snapshot(&id)?;
    assert_eq!(task.state, "completed");
    assert_eq!(fs::read_dir(dir.path().join("drafts"))?.count(), 1);
    verify_draft(Path::new(task.artifact.as_ref().unwrap()));
    Ok(())
}

#[test]
fn changed_evidence_cannot_use_fixed_response() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let host = SampleHost::initialize(dir.path())?;
    fs::write(dir.path().join("materials/A.md"), "unrecognized evidence")?;
    let mut kernel = Kernel::open(&dir.path().join("state.sqlite"))?;
    let id = kernel.submit("changed", sample::GOAL, &sample::grants())?;
    while kernel.tick(&FixedModel, &host)? {}
    assert_eq!(kernel.snapshot(&id)?.state, "failed");
    assert_eq!(fs::read_dir(dir.path().join("drafts"))?.count(), 0);
    Ok(())
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn client(root: &Path, arguments: &[&str]) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_lunima"))
        .arg("--workspace")
        .arg(root)
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn separate_clients_exit_and_executor_delivers_then_restarts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let spawn = || -> Result<Server> {
        Ok(Server(
            Command::new(env!("CARGO_BIN_EXE_lunima"))
                .arg("--workspace")
                .arg(dir.path())
                .arg("serve")
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()?,
        ))
    };
    let server = spawn()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !dir.path().join("endpoint.json").exists() {
        assert!(Instant::now() < deadline, "server startup timeout");
        thread::sleep(Duration::from_millis(20));
    }
    let receipt = client(dir.path(), &["submit", "--command-id", "e2e"]);
    let id = receipt["task"].as_str().unwrap();
    // The submit command has exited. No client is connected while work proceeds.
    let task = loop {
        thread::sleep(Duration::from_millis(50));
        let task = client(dir.path(), &["show", id]);
        if task["state"] == "completed" {
            break task;
        }
        assert_ne!(task["state"], "failed", "{task}");
        assert!(Instant::now() < deadline, "completion timeout: {task}");
    };
    verify_draft(Path::new(task["artifact"].as_str().unwrap()));
    assert_eq!(
        client(dir.path(), &["submit", "--command-id", "e2e"]),
        receipt
    );
    let duplicate = Command::new(env!("CARGO_BIN_EXE_lunima"))
        .arg("--workspace")
        .arg(dir.path())
        .arg("serve")
        .output()?;
    assert!(!duplicate.status.success());
    let previous_endpoint = fs::read(dir.path().join("endpoint.json"))?;
    drop(server);
    let _restarted = spawn()?;
    while fs::read(dir.path().join("endpoint.json"))? == previous_endpoint {
        assert!(Instant::now() < deadline, "restart timeout");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(client(dir.path(), &["show", id]), task);
    let cursor = task["cursor"].to_string();
    assert_eq!(
        client(dir.path(), &["events", id, "--after", &cursor]),
        serde_json::json!([])
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_powershell_demo_preserves_utf8_in_console_and_exports() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("lunima 中文 #").tempdir()?;
    // Start with a legacy code page, then return the captured display lines as
    // UTF-8 so this test can compare them with the actual Markdown file.
    let command = r#"
        $ErrorActionPreference = 'Stop'
        [Console]::OutputEncoding = [Text.Encoding]::GetEncoding(936)
        $lines = & ./scripts/demo.ps1 -ExecutablePath $env:LUNIMA_TEST_BINARY
        if ([Console]::OutputEncoding.CodePage -ne 936) { throw 'console encoding was not restored' }
        [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
        $lines
    "#;
    let output = Command::new("powershell.exe")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-NoProfile", "-NonInteractive", "-Command", command])
        .env("LUNIMA_TEST_BINARY", env!("CARGO_BIN_EXE_lunima"))
        .env("TMP", temp.path())
        .env("TEMP", temp.path())
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = std::str::from_utf8(&output.stdout)?.replace("\r\n", "\n");
    let field = |prefix: &str| {
        stdout
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .unwrap()
    };
    let root = Path::new(field("Workspace: "));
    assert_eq!(
        root.parent().unwrap().canonicalize()?,
        temp.path().canonicalize()?
    );
    let snapshot: Snapshot = serde_json::from_slice(&fs::read(root.join("snapshot.json"))?)?;
    let events: Vec<lunima::Event> = serde_json::from_slice(&fs::read(root.join("events.json"))?)?;
    assert_eq!(snapshot.id, field("Task: "));
    assert_eq!(snapshot.state, "completed");
    assert_eq!(snapshot.goal, sample::GOAL);
    assert_eq!(
        field("Status: "),
        format!(
            "completed ({} events, cursor {})",
            events.len(),
            snapshot.cursor
        )
    );
    assert_eq!(events.first().unwrap().detail, sample::GOAL);
    let completed = events.last().unwrap();
    assert_eq!(completed.kind, "completed");
    assert_eq!(completed.sequence, snapshot.cursor);
    let artifact = field("Draft: ");
    assert_eq!(snapshot.artifact.as_deref(), Some(artifact));
    assert_eq!(completed.detail, artifact);
    let body = fs::read_to_string(artifact)?;
    assert!(
        stdout.ends_with(&body),
        "console draft differs from the file"
    );
    verify_draft(Path::new(artifact));
    Ok(())
}
