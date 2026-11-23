//! Desktop upgrade for the old, model-free reminder. The persisted event key is Core's
//! six-part identity. Core still owns cancellation, idempotency and fired-event handling.
use crate::{chat, team};
use lunima_core::{Database, Kernel, Result, TaskContext};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

pub(crate) fn retire_scheduled_samples(root: &Path, database: &Database) -> Result<()> {
    let file = root.join("state.sqlite");
    if !file.try_exists()? {
        return Ok(());
    }
    let records = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let has_timers: bool = records.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='follow_ups')",
        [],
        |row| row.get(0),
    )?;
    if !has_timers {
        return Ok(());
    }
    // Only this precise grant set was issued by the old desktop reminder without a model.
    let grants = serde_json::to_string(&[team::publish_grant()])?;
    let mut query = records
        .prepare("SELECT event_key FROM follow_ups WHERE state='scheduled' AND grants=?1")?;
    let keys = query
        .query_map([grants], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut kernel = Kernel::session(database)?;
    for key in keys {
        let [tenant, subject, conversation, agent, source, event]: [String; 6] =
            serde_json::from_str(&key)?;
        let ctx = TaskContext {
            tenant,
            subject,
            conversation,
            agent,
        };
        if chat::is_chat(&ctx) && source == "desktop" {
            kernel.cancel_follow_up(&ctx, &source, &event)?;
        }
    }
    Ok(())
}
