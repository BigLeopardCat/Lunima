use super::*;
use serde_json::json;
use std::{
    env,
    process::{Command, Stdio},
    time::Instant,
};

fn pending(root: &Path, timestamp_ms: u64, record: Record) -> Pending {
    Pending {
        root: root.into(),
        timestamp_ms,
        record,
    }
}

#[test]
fn diagnostics_filter_page_and_exclude_arbitrary_data() -> Result<()> {
    let root = tempfile::tempdir()?;
    let task = Uuid::new_v4().to_string();
    let operation = Uuid::new_v4().to_string();
    const UNSAFE: &str = "https://example.test/private?API_KEY=alpha&to=qq_contact";
    let written = [
        pending(
            root.path(),
            now(),
            Record::new(Domain::Plugin, Level::Info, Event::PluginDispatch)
                .task(&task)
                .operation(&operation)
                .action("inbox.recent")
                .status(Status::Started),
        ),
        pending(
            root.path(),
            now(),
            Record::new(Domain::Plugin, Level::Warn, Event::PluginReceipt)
                .task(&task)
                .operation(&operation)
                .action("inbox.recent")
                .status(Status::Rejected)
                .http(403),
        ),
        pending(
            root.path(),
            now(),
            Record::new(Domain::Qq, Level::Warn, Event::QqInbound)
                .qq_job(8)
                .task(UNSAFE)
                .operation("chat content abc@private.test")
                .action(UNSAFE)
                .http(650)
                .status(Status::ModelUnavailable),
        ),
    ];
    append(root.path(), &written.iter().collect::<Vec<_>>())?;
    let first = read(
        root.path(),
        serde_json::from_value(json!({"domain":"plugin","limit":1,"identifier":task}))?,
    )?;
    assert_eq!(first.entries[0].status.as_deref(), Some("rejected"));
    assert_eq!(
        first.entries[0].operation_id.as_deref(),
        Some(operation.as_str())
    );
    assert!(first.next_before.is_some());
    let second = read(
        root.path(),
        serde_json::from_value(
            json!({"domain":"plugin","limit":1,"identifier":operation,"before":first.next_before}),
        )?,
    )?;
    assert_eq!(second.entries[0].status.as_deref(), Some("started"));
    assert!(second.next_before.is_none());
    let qq = read(
        root.path(),
        serde_json::from_value(
            json!({"identifier":"qq:8","level":"warn","status":"model_unavailable"}),
        )?,
    )?;
    assert_eq!(qq.entries.len(), 1);
    assert!(
        qq.entries[0].task_id.is_none()
            && qq.entries[0].operation_id.is_none()
            && qq.entries[0].action.is_none()
    );
    assert!(qq.entries[0].http_status.is_none());
    let disk = std::fs::read(root.path().join(FILE_NAME))?;
    for text in [UNSAFE, "alpha", "qq_contact", "abc@private.test"] {
        assert!(
            !disk
                .windows(text.len())
                .any(|window| window == text.as_bytes())
        );
    }
    let other = tempfile::tempdir()?;
    assert!(read(other.path(), Query::default())?.entries.is_empty());
    Ok(())
}

#[test]
fn diagnostics_rotate_by_age_and_entry_count() -> Result<()> {
    let root = tempfile::tempdir()?;
    let timestamp = now();
    let entries: Vec<_> = (0..MAX_ENTRIES + 5)
        .map(|i| {
            pending(
                root.path(),
                timestamp,
                Record::new(Domain::Model, Level::Debug, Event::ModelRequest).qq_job(i + 1),
            )
        })
        .collect();
    let stale = pending(
        root.path(),
        timestamp.saturating_sub(MAX_AGE + 1000),
        Record::new(Domain::Model, Level::Debug, Event::ModelResult),
    );
    let mut entries = entries.iter().collect::<Vec<_>>();
    entries.push(&stale);
    append(root.path(), &entries)?;
    let newest = read(root.path(), Query::default())?;
    assert_eq!(newest.entries[0].correlation_id.as_deref(), Some("qq:2005"));
    assert_eq!(newest.entries.len(), usize::from(DEFAULT_PAGE));
    let db = Connection::open(root.path().join(FILE_NAME))?;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM diagnostic_log", [], |r| r
            .get::<_, i64>(0))?,
        MAX_ENTRIES
    );
    assert_eq!(
        db.query_row("SELECT MIN(id) FROM diagnostic_log", [], |r| r
            .get::<_, i64>(0))?,
        6
    );
    Ok(())
}

#[test]
#[ignore = "subprocess of the shared diagnostics test"]
fn writer_fixture() -> Result<()> {
    let root = PathBuf::from(
        env::var_os("LUNIMA_DIAGNOSTICS_WRITER_ROOT").ok_or("missing diagnostics fixture root")?,
    );
    let batch: Vec<_> = (0..20)
        .map(|_| {
            pending(
                &root,
                now(),
                Record::new(Domain::Executor, Level::Debug, Event::ExecutorReady),
            )
        })
        .collect();
    std::fs::write(root.join(format!("writer-{}", std::process::id())), [])?;
    append(&root, &batch.iter().collect::<Vec<_>>())
}

#[test]
fn diagnostics_serialize_independent_processes_and_keep_running_after_a_write_failure() -> Result<()>
{
    let root = tempfile::tempdir()?;
    let mut db = Connection::open(root.path().join(FILE_NAME))?;
    let owner = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let fixture = || {
        Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "diagnostics::tests::writer_fixture"])
            .env("LUNIMA_DIAGNOSTICS_WRITER_ROOT", root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    let writers = [fixture()?, fixture()?];
    let markers = writers
        .each_ref()
        .map(|child| root.path().join(format!("writer-{}", child.id())));
    let start = Instant::now();
    while !markers.iter().all(|path| path.exists()) {
        if start.elapsed() > Duration::from_secs(10) {
            return Err("diagnostics fixture writers did not start".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(read(root.path(), Query::default())?.entries.is_empty());
    std::thread::sleep(Duration::from_millis(300));
    owner.commit()?;
    drop(db);
    let results = writers.map(|child| child.wait_with_output());
    for output in results {
        let result = output?;
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let page = read(root.path(), Query::default())?;
    assert_eq!(page.entries.len(), 40);
    assert_eq!(
        page.entries
            .iter()
            .map(|entry| entry.process_id)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        2
    );

    let unavailable = tempfile::tempdir()?;
    std::fs::create_dir(unavailable.path().join(FILE_NAME))?;
    record(
        unavailable.path(),
        Record::new(Domain::Desktop, Level::Info, Event::DesktopStarted),
    );
    let task = Uuid::new_v4().to_string();
    let operation = Uuid::new_v4().to_string();
    with_context(&task, Some(&operation), || {
        record(
            root.path(),
            Record::new(Domain::Model, Level::Info, Event::ModelResult).status(Status::Succeeded),
        );
    });
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(page) = read(root.path(), Query::default())
            && page.entries.len() == 41
        {
            assert_eq!(page.entries[0].task_id.as_deref(), Some(task.as_str()));
            assert_eq!(
                page.entries[0].operation_id.as_deref(),
                Some(operation.as_str())
            );
            return Ok(());
        }
        if Instant::now() >= until {
            return Err("diagnostics writer did not recover".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
