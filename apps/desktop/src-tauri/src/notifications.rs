use fs2::FileExt;
use lunima_local::{
    InboxEvent, Result,
    diagnostics::{self as diag, Domain, Event, Level, Record, Status},
    protocol::{self, ClientCommand},
};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};
use tauri::{Emitter, Manager};

#[derive(Clone, Serialize, Deserialize)]
pub struct Target {
    task: String,
    sequence: i64,
}

const PREFERENCES: &str = "desktop-notifications.sqlite";
const ACTIVATION: &str = "notification-open.json";
const PRESENT: &str = "desktop-window.lock";
const FOCUSED: &str = "desktop-focus.lock";
#[cfg(windows)]
const APP_ID: &str = "dev.lunima.desktop";

fn open_lock(root: &Path, name: &str) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(name))
}

/// Windows releases the locks even if a desktop window crashes.
pub struct WindowPresence {
    _present: File,
    focus: File,
    foreground: std::sync::Mutex<bool>,
}

impl WindowPresence {
    pub fn new(root: &Path) -> std::io::Result<Self> {
        fs::create_dir_all(root)?;
        let present = open_lock(root, PRESENT)?;
        FileExt::lock_shared(&present)?;
        Ok(Self {
            _present: present,
            focus: open_lock(root, FOCUSED)?,
            foreground: Default::default(),
        })
    }

    pub fn focused(&self, focused: bool) {
        let mut previous = self.foreground.lock().unwrap();
        if *previous == focused {
            return;
        }
        let result = if focused {
            FileExt::try_lock_shared(&self.focus)
        } else {
            FileExt::unlock(&self.focus)
        };
        if result.is_ok() {
            *previous = focused;
        }
    }
}

fn occupied(root: &Path, name: &str) -> Result<bool> {
    let file = open_lock(root, name)?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(false),
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            Ok(true)
        }
        Err(error) => Err(error.into()),
    }
}

fn store(root: &Path) -> Result<Connection> {
    let db = Connection::open(root.join(PREFERENCES))?;
    db.busy_timeout(Duration::from_secs(2))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS preference (id INTEGER PRIMARY KEY, enabled INTEGER NOT NULL, cursor INTEGER NOT NULL);
        INSERT OR IGNORE INTO preference VALUES (1,0,0);")?;
    Ok(db)
}

fn preference(db: &Connection) -> Result<(bool, i64)> {
    Ok(db.query_row(
        "SELECT enabled,cursor FROM preference WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

#[tauri::command]
pub async fn notification_settings(
    desktop: tauri::State<'_, super::Desktop>,
    enabled: Option<bool>,
) -> std::result::Result<bool, String> {
    let root = desktop.root.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<bool> {
        if enabled.is_none() && !root.join(PREFERENCES).exists() {
            return Ok(false);
        }
        let mut db = store(&root)?;
        if let Some(enabled) = enabled {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if enabled != preference(&tx)?.0 {
                // Opting in starts at the current inbox so earlier activity stays in the app.
                let latest = if enabled {
                    let events = protocol::call(&root, ClientCommand::Inbox { before: None })?;
                    events
                        .get(0)
                        .and_then(|event| event["cursor"].as_i64())
                        .unwrap_or(0)
                } else {
                    0
                };
                tx.execute(
                    "UPDATE preference SET enabled=?1,cursor=?2 WHERE id=1",
                    params![enabled, latest],
                )?;
            }
            tx.commit()?;
            diag::record(
                &root,
                Record::new(Domain::Notifications, Level::Info, Event::SettingsChanged)
                    .action("notifications.preference")
                    .status(if enabled {
                        Status::Ready
                    } else {
                        Status::Stopped
                    }),
            );
        }
        Ok(preference(&db)?.0)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

fn pending(root: &Path, after: i64) -> Result<Vec<InboxEvent>> {
    let mut rows = Vec::new();
    let mut before = None;
    loop {
        let page: Vec<InboxEvent> =
            serde_json::from_value(protocol::call(root, ClientCommand::Inbox { before })?)?;
        before = page.last().map(|e| e.cursor);
        let end = page.len() < 100 || before.is_some_and(|n| n <= after);
        rows.extend(page.into_iter().take_while(|e| e.cursor > after));
        if end {
            break;
        }
    }
    rows.reverse();
    Ok(rows)
}

fn deliver(
    db: &mut Connection,
    event: &InboxEvent,
    foreground: bool,
    show: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (enabled, cursor) = preference(&tx)?;
    if enabled && event.cursor > cursor {
        if !event.read && !foreground {
            show()?;
        }
        tx.execute("UPDATE preference SET cursor=?1 WHERE id=1", [event.cursor])?;
    }
    tx.commit()?;
    Ok(())
}

pub fn start_worker(root: PathBuf) {
    thread::spawn(move || {
        let mut observed = None;
        loop {
            let mut step = || -> Result<bool> {
                if !root.join(PREFERENCES).exists() {
                    return Ok(false);
                }
                let mut db = store(&root)?;
                let (enabled, after) = preference(&db)?;
                if !enabled {
                    return Ok(false);
                }
                let cursor = protocol::call(&root, ClientCommand::Watch { after: observed })?
                    .as_i64()
                    .ok_or("invalid event cursor")?;
                if Some(cursor) != observed {
                    for event in pending(&root, after)? {
                        deliver(&mut db, &event, occupied(&root, FOCUSED)?, || {
                            let target = Target {
                                task: event.task.clone(),
                                sequence: event.sequence,
                            };
                            let open = target.clone();
                            let workspace = root.clone();
                            let result = show(&target, &event.kind, false, move || {
                                let _ = activate(&workspace, open.clone());
                            });
                            let (level, status) = if result.is_ok() {
                                (Level::Info, Status::Succeeded)
                            } else {
                                (Level::Warn, Status::Failed)
                            };
                            diag::record(
                                &root,
                                Record::new(
                                    Domain::Notifications,
                                    level,
                                    Event::NotificationDelivery,
                                )
                                .task(&event.task)
                                .status(status),
                            );
                            result
                        })?;
                    }
                }
                observed = Some(cursor);
                Ok(true)
            };
            if !matches!(step(), Ok(true)) {
                observed = None;
                thread::sleep(Duration::from_secs(2));
            }
        }
    });
}

fn activate(root: &Path, target: Target) -> Result<()> {
    let staging = root.join(format!("notification-{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&staging, serde_json::to_vec(&target)?)?;
    fs::rename(staging, root.join(ACTIVATION))?;
    if !occupied(root, PRESENT)? {
        std::process::Command::new(std::env::current_exe()?)
            .arg("--workspace")
            .arg(root)
            .spawn()?;
    }
    Ok(())
}

pub fn take_activation(root: &Path) -> Result<Option<Target>> {
    let path = root.join(ACTIVATION);
    if !path.is_file() {
        return Ok(None);
    }
    let claimed = root.join(format!("notification-{}.tmp", uuid::Uuid::new_v4()));
    match fs::rename(path, &claimed) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let result = serde_json::from_slice(&fs::read(&claimed)?);
    fs::remove_file(claimed)?;
    Ok(Some(result?))
}

pub fn open(window: &tauri::WebviewWindow, target: &Target) {
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    let _ = window.emit("lunima-open-task", target);
}

pub fn show_pending(app: &tauri::AppHandle, root: &Path) {
    if let Some(window) = app.get_webview_window("main")
        && let Ok(Some(target)) = take_activation(root)
    {
        open(&window, &target);
    }
}

#[cfg(windows)]
fn show(
    target: &Target,
    kind: &str,
    silent_test: bool,
    clicked: impl Fn() + Send + Sync + 'static,
) -> Result<()> {
    use windows::{
        Data::Xml::Dom::XmlDocument,
        Foundation::TypedEventHandler,
        UI::Notifications::{ToastNotification, ToastNotificationManager},
        core::HSTRING,
    };
    let message = match kind {
        "finding_published" => "Lunima 有一条新发现。",
        "follow_up_fired" => "有一条新的主动跟进。",
        "agent_received" => "有新的协作请求。",
        "agent_replies_received" => "协作者已经回复。",
        "input_requested" => "有一项任务需要你补充信息。",
        _ => return Ok(()),
    };
    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(format!("<toast><visual><binding template=\"ToastGeneric\"><text>Lunima</text><text>{message}</text></binding></visual><audio silent=\"true\"/></toast>")))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    let id = uuid::Uuid::parse_str(&target.task)?.simple().to_string();
    toast.SetGroup(&HSTRING::from(&id[..16]))?;
    toast.SetTag(&HSTRING::from(target.sequence.to_string()))?;
    toast.SetSuppressPopup(silent_test)?;
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        clicked();
        Ok(())
    }))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)?;
    Ok(())
}

#[cfg(not(windows))]
fn show(_: &Target, _: &str, _: bool, _: impl Fn() + Send + Sync + 'static) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the installed Lunima AppUserModelID and a Windows notification session"]
    fn windows_accepts_a_suppressed_toast() -> Result<()> {
        use windows::{UI::Notifications::ToastNotificationManager, core::HSTRING};
        let task = uuid::Uuid::new_v4();
        let target = Target {
            task: task.to_string(),
            sequence: 1,
        };
        show(&target, "follow_up_fired", true, || {})?;
        let group = HSTRING::from(&task.simple().to_string()[..16]);
        let tag = HSTRING::from("1");
        let app = HSTRING::from(APP_ID);
        let history = ToastNotificationManager::History()?;
        let mut found = false;
        for _ in 0..20 {
            for toast in history.GetHistoryWithId(&app)? {
                if toast.Group()? == group && toast.Tag()? == tag {
                    found = true;
                    break;
                }
            }
            if found {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        history.RemoveGroupedTagWithId(&tag, &group, &app)?;
        assert!(
            found,
            "native notification was not present in Windows history"
        );
        Ok(())
    }

    #[test]
    fn resident_delivery_respects_focus_deduplication_and_opt_out() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let window = WindowPresence::new(root)?;
        window.focused(true);
        assert!(occupied(root, PRESENT)? && occupied(root, FOCUSED)?);
        let mut db = store(root)?;
        db.execute("UPDATE preference SET enabled=1 WHERE id=1", [])?;
        let mut row = InboxEvent {
            cursor: 1,
            task: uuid::Uuid::new_v4().to_string(),
            sequence: 4,
            conversation: "room".into(),
            agent: "assistant".into(),
            kind: "follow_up_fired".into(),
            subject: "reminder".into(),
            read: false,
        };
        deliver(&mut db, &row, occupied(root, FOCUSED)?, || {
            panic!("foreground toast")
        })?;
        drop(window);
        assert!(!occupied(root, PRESENT)? && !occupied(root, FOCUSED)?);
        row.cursor += 1;
        let mut sent = 0;
        deliver(&mut db, &row, false, || {
            sent += 1;
            Ok(())
        })?;
        deliver(&mut db, &row, false, || panic!("duplicate toast"))?;
        assert_eq!(sent, 1);
        db.execute("UPDATE preference SET enabled=0 WHERE id=1", [])?;
        row.cursor += 1;
        deliver(&mut db, &row, false, || panic!("disabled toast"))?;
        Ok(())
    }
}
