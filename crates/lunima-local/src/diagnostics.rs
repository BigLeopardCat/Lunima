//! Privacy-bounded diagnostics for local hosts. Only the finite categories,
//! registered action names, and opaque identifiers below can be written.
use crate::{Result, display_path};
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub const FILE_NAME: &str = "diagnostics.sqlite";
const DAYS: u64 = 7;
const MAX_ENTRIES: i64 = 2_000;
const MAX_PAGE: u16 = 200;
const DEFAULT_PAGE: u16 = 100;
const MAX_AGE: u64 = DAYS * 24 * 60 * 60 * 1_000;
const QUEUE: usize = 256;
const BATCH: usize = 32;

macro_rules! codes {
    ($name:ident { $($variant:ident => $key:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Deserialize)]
        pub enum $name { $(#[serde(rename = $key)] $variant),+ }
        impl $name {
            pub fn key(self) -> &'static str { match self { $(Self::$variant => $key),+ } }
        }
    };
}

codes!(Domain {
    Desktop => "desktop", Executor => "executor", Task => "task", Model => "model",
    Qq => "qq", Plugin => "plugin", Gmail => "gmail", Files => "files", Notifications => "notifications",
});
codes!(Level { Debug => "debug", Info => "info", Warn => "warn", Error => "error" });
codes!(Event {
    DesktopStarted => "desktop_started", DesktopConnect => "desktop_connect",
    ExecutorSpawn => "executor_spawn", ExecutorStarted => "executor_started",
    ExecutorReady => "executor_ready", ExecutorStopped => "executor_stopped",
    TaskCommand => "task_command", TaskSubmitted => "task_submitted", TaskControl => "task_control",
    ModelRequest => "model_request", ModelResult => "model_result", ModelTransport => "model_transport",
    PluginPlan => "plugin_plan", PlannerRepair => "planner_repair", PluginDispatch => "plugin_dispatch",
    PluginReceipt => "plugin_receipt", PluginReconcile => "plugin_reconcile",
    QqGateway => "qq_gateway", QqInbound => "qq_inbound", QqInboxQuery => "qq_inbox_query", QqDelivery => "qq_delivery",
    QqConfiguration => "qq_configuration", SettingsChanged => "settings_changed",
    GmailRequest => "gmail_request", GmailResult => "gmail_result", FileAccess => "file_access",
    NotificationDelivery => "notification_delivery",
});
codes!(Status {
    Started => "started", Ready => "ready", Reused => "reused", Stopped => "stopped",
    Succeeded => "succeeded", Failed => "failed", Rejected => "rejected", InvalidInput => "invalid_input",
    AwaitingApproval => "awaiting_approval", Approved => "approved", NotAuthorized => "not_authorized",
    Ignored => "ignored", Unavailable => "unavailable", UnknownOutcome => "unknown_outcome", ParseError => "parse_error",
    Connecting => "connecting", Connected => "connected", Resumed => "resumed", Reconnecting => "reconnecting",
    Queued => "queued", Duplicate => "duplicate", ModelRequired => "model_required", ModelUnavailable => "model_unavailable",
    Malformed => "malformed", QueueFull => "queue_full", Timeout => "timeout", TransportError => "transport_error",
    DnsError => "dns_error", TlsError => "tls_error", TlsInterrupted => "tls_interrupted", ProxyError => "proxy_error",
    ConnectError => "connect_error", ConnectTimeout => "connect_timeout", BodyError => "body_error",
    ClientError => "client_error", ServerError => "server_error", RateLimited => "rate_limited", Cancelled => "cancelled",
    NotFound => "not_found", Conflict => "conflict", PermissionDenied => "permission_denied",
    Empty => "empty", Expired => "expired", Partial => "partial", Waiting => "waiting",
});

pub fn http_status(code: u16) -> Status {
    match code {
        200..=299 => Status::Succeeded,
        401 | 403 => Status::PermissionDenied,
        408 | 504 => Status::Timeout,
        429 => Status::RateLimited,
        400..=499 => Status::ClientError,
        500..=599 => Status::ServerError,
        _ => Status::Rejected,
    }
}

#[derive(Default)]
struct Trace {
    task: Option<String>,
    operation: Option<String>,
}

thread_local! { static TRACE: RefCell<Trace> = const { RefCell::new(Trace { task: None, operation: None }) }; }

/// Associate synchronous host or provider work with its admitted Core action.
pub fn with_context<T>(task: &str, operation: Option<&str>, work: impl FnOnce() -> T) -> T {
    struct Restore(Trace);
    impl Drop for Restore {
        fn drop(&mut self) {
            TRACE.replace(std::mem::take(&mut self.0));
        }
    }
    let _restore = Restore(TRACE.replace(Trace {
        task: uuid(task),
        operation: operation.and_then(uuid),
    }));
    work()
}

fn uuid(value: &str) -> Option<String> {
    Uuid::parse_str(value).ok().map(|id| id.to_string())
}

pub struct Record {
    domain: Domain,
    level: Level,
    event: Event,
    task: Option<String>,
    operation: Option<String>,
    correlation: Option<String>,
    status: Option<Status>,
    action: Option<&'static str>,
    http_status: Option<u16>,
    elapsed_ms: Option<u64>,
    count: Option<u32>,
}

impl Record {
    pub fn new(domain: Domain, level: Level, event: Event) -> Self {
        Self {
            domain,
            level,
            event,
            task: None,
            operation: None,
            correlation: None,
            status: None,
            action: None,
            http_status: None,
            elapsed_ms: None,
            count: None,
        }
    }

    pub fn task(mut self, value: &str) -> Self {
        self.task = uuid(value);
        self
    }
    pub fn operation(mut self, value: &str) -> Self {
        self.operation = uuid(value);
        self
    }
    pub fn correlation(mut self, value: Uuid) -> Self {
        self.correlation = Some(value.to_string());
        self
    }
    pub fn qq_job(mut self, number: i64) -> Self {
        self.correlation = (number > 0).then(|| format!("qq:{number}"));
        self
    }
    pub fn status(mut self, value: Status) -> Self {
        self.status = Some(value);
        self
    }

    /// Pass a compile-time action name or a static name from a host-owned catalogue.
    pub fn action(mut self, value: &'static str) -> Self {
        self.action = (!value.is_empty()
            && value.len() <= 64
            && value
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b)))
        .then_some(value);
        self
    }

    pub fn http(mut self, status: u16) -> Self {
        self.http_status = (100..=599).contains(&status).then_some(status);
        self
    }

    pub fn elapsed(mut self, elapsed: Duration) -> Self {
        self.elapsed_ms = Some(elapsed.as_millis().min(u64::MAX.into()) as u64);
        self
    }

    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(u32::try_from(count).unwrap_or(u32::MAX));
        self
    }
}

struct Pending {
    root: PathBuf,
    timestamp_ms: u64,
    record: Record,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Never blocks the work on disk or waits for the writer. A full queue, denied
/// writes, or a failed diagnostics database can drop entries without affecting work.
pub fn record(root: &Path, mut record: Record) {
    static WRITER: OnceLock<Option<mpsc::SyncSender<Pending>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel(QUEUE);
        std::thread::Builder::new()
            .name("lunima-diagnostics".into())
            .spawn(move || write_batches(&receiver))
            .ok()
            .map(|_| sender)
    });
    if let Some(writer) = writer {
        TRACE.with_borrow(|trace| {
            if record.task.is_none() {
                record.task.clone_from(&trace.task);
            }
            if record.operation.is_none() {
                record.operation.clone_from(&trace.operation);
            }
        });
        let _ = writer.try_send(Pending {
            root: root.to_path_buf(),
            timestamp_ms: now(),
            record,
        });
    }
}

fn write_batches(receiver: &mpsc::Receiver<Pending>) {
    while let Ok(first) = receiver.recv() {
        let mut batch = vec![first];
        batch.extend(receiver.try_iter().take(BATCH - 1));
        let mut grouped = std::collections::BTreeMap::<&Path, Vec<&Pending>>::new();
        for entry in &batch {
            grouped.entry(&entry.root).or_default().push(entry);
        }
        for (root, batch) in grouped {
            let _ = append(root, &batch);
        }
    }
}

fn append(root: &Path, entries: &[&Pending]) -> Result<()> {
    let mut db = Connection::open(root.join(FILE_NAME))?;
    // Only the background writer waits. Another process can be creating the first
    // table or committing a batch when the desktop and its executor start together.
    db.busy_timeout(Duration::from_secs(5))?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "PRAGMA max_page_count=1024;
      CREATE TABLE IF NOT EXISTS diagnostic_log (
        id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp_ms INTEGER NOT NULL,
        domain TEXT NOT NULL, level TEXT NOT NULL, event TEXT NOT NULL, process_id INTEGER NOT NULL,
        task_id TEXT, operation_id TEXT, correlation_id TEXT, status TEXT, action TEXT,
        http_status INTEGER, elapsed_ms INTEGER, count INTEGER
      );",
    )?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO diagnostic_log (timestamp_ms,domain,level,event,process_id,
          task_id,operation_id,correlation_id,status,action,http_status,elapsed_ms,count)
          VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        )?;
        for entry in entries {
            let row = &entry.record;
            insert.execute(params![
                entry.timestamp_ms,
                row.domain.key(),
                row.level.key(),
                row.event.key(),
                std::process::id(),
                row.task,
                row.operation,
                row.correlation,
                row.status.map(Status::key),
                row.action,
                row.http_status,
                row.elapsed_ms,
                row.count
            ])?;
        }
    }
    tx.execute(
        "DELETE FROM diagnostic_log WHERE timestamp_ms<?1",
        [now().saturating_sub(MAX_AGE)],
    )?;
    tx.execute(
        "DELETE FROM diagnostic_log WHERE id<COALESCE((
      SELECT id FROM diagnostic_log ORDER BY id DESC LIMIT 1 OFFSET ?1),0)",
        [MAX_ENTRIES - 1],
    )?;
    tx.commit()?;
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Query {
    domain: Option<Domain>,
    level: Option<Level>,
    status: Option<Status>,
    before: Option<i64>,
    limit: Option<u16>,
    identifier: Option<String>,
}

fn query_identifier(input: &str) -> Option<String> {
    if input.len() > 64 {
        return None;
    }
    uuid(input)
        .or_else(|| (input.strip_prefix("qq:")?.parse::<i64>().ok()? > 0).then(|| input.to_owned()))
}

#[derive(Serialize)]
pub struct Page {
    entries: Vec<Entry>,
    next_before: Option<i64>,
    file_path: String,
    max_entries: i64,
    retention_days: u64,
}

#[derive(Serialize)]
struct Entry {
    id: i64,
    timestamp_ms: u64,
    domain: String,
    level: String,
    event: String,
    process_id: u32,
    task_id: Option<String>,
    operation_id: Option<String>,
    correlation_id: Option<String>,
    status: Option<String>,
    action: Option<String>,
    http_status: Option<u16>,
    elapsed_ms: Option<u64>,
    count: Option<u32>,
}

pub fn read(root: &Path, query: Query) -> Result<Page> {
    let path = root.join(FILE_NAME);
    let mut page = Page {
        entries: Vec::new(),
        next_before: None,
        file_path: display_path(&path),
        max_entries: MAX_ENTRIES,
        retention_days: DAYS,
    };
    let id = query
        .identifier
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| query_identifier(value).ok_or("诊断编号格式无效。"))
        .transpose()?;
    if !path.try_exists()? {
        return Ok(page);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(100))?;
    if !db.table_exists(None, "diagnostic_log")? {
        return Ok(page);
    }
    let limit = query.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    let mut statement = db.prepare("SELECT id,timestamp_ms,domain,level,event,process_id,
      task_id,operation_id,correlation_id,status,action,http_status,elapsed_ms,count FROM diagnostic_log
      WHERE timestamp_ms>=?1 AND (?2 IS NULL OR id<?2) AND (?3 IS NULL OR domain=?3)
      AND (?4 IS NULL OR level=?4) AND (?5 IS NULL OR status=?5)
      AND (?6 IS NULL OR task_id=?6 OR operation_id=?6 OR correlation_id=?6) ORDER BY id DESC LIMIT ?7")?;
    page.entries = statement
        .query_map(
            params![
                now().saturating_sub(MAX_AGE),
                query.before,
                query.domain.map(Domain::key),
                query.level.map(Level::key),
                query.status.map(Status::key),
                id,
                u32::from(limit) + 1
            ],
            |r| {
                Ok(Entry {
                    id: r.get(0)?,
                    timestamp_ms: r.get(1)?,
                    domain: r.get(2)?,
                    level: r.get(3)?,
                    event: r.get(4)?,
                    process_id: r.get(5)?,
                    task_id: r.get(6)?,
                    operation_id: r.get(7)?,
                    correlation_id: r.get(8)?,
                    status: r.get(9)?,
                    action: r.get(10)?,
                    http_status: r.get(11)?,
                    elapsed_ms: r.get(12)?,
                    count: r.get(13)?,
                })
            },
        )?
        .collect::<rusqlite::Result<_>>()?;
    if page.entries.len() > usize::from(limit) {
        page.entries.pop();
        page.next_before = page.entries.last().map(|entry| entry.id);
    }
    Ok(page)
}

#[cfg(test)]
mod tests;
