//! SQLite bookkeeping for the desktop owner's conversations. Core tasks, flags and the
//! cleanup journal commit together. Secondary databases are cleaned before acknowledging
//! deletion, and replayed on startup if the executor stopped between commits.
use crate::{chat, chat_attachments, protocol::ConversationAction};
use lunima_core::{CommandError, Result, Scheduler, TaskSummary};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    time::Duration,
};

pub(super) struct Conversations {
    db: Connection,
}
mod status;
pub(super) use status::StatusPage;

#[derive(Default, Serialize)]
pub(super) struct RoomFlags {
    pinned: bool,
    archived: bool,
}

impl Conversations {
    pub(super) fn connect(root: &Path) -> Result<Self> {
        let db = Connection::open(root.join("state.sqlite"))?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        Ok(Self { db })
    }

    pub(super) fn start(root: &Path) -> Result<Self> {
        let mut store = Self::connect(root)?;
        store.db.execute_batch(include_str!("conversations.sql"))?;
        store.finish_cleanup(root)?;
        Ok(store)
    }

    pub(super) fn cursor(&self) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT offset+(SELECT COALESCE(MAX(rowid),0) FROM events) FROM desktop_history_revision",
            [], |r| r.get(0),
        )?)
    }

    pub(super) fn require_editable_room(&self, room: &str) -> Result<()> {
        let read_only = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_rooms WHERE room=?1 AND scoped=1 AND (archived=1 OR deleted=1))",
            [room], |row| row.get::<_, bool>(0),
        )?;
        if read_only {
            return Err("请先打开一个可编辑的对话。".into());
        }
        Ok(())
    }

    pub(super) fn watch(&self, scheduler: &Scheduler, after: Option<i64>) -> Result<i64> {
        let start = std::time::Instant::now();
        loop {
            let generation = scheduler.wait_for_activity(u64::MAX, Duration::ZERO);
            let current = self.cursor()?;
            let left = Duration::from_secs(3).saturating_sub(start.elapsed());
            if after != Some(current) || left.is_zero() {
                return Ok(current);
            }
            scheduler.wait_for_activity(generation, left);
        }
    }

    pub(super) fn display_goals(&self, tasks: &mut [TaskSummary]) -> Result<()> {
        let mut openings = HashSet::new();
        let mut original = self.db.prepare_cached(
            "SELECT submission FROM tasks WHERE id=?1
            AND EXISTS (SELECT 1 FROM task_steering WHERE task=?1)
            AND NOT EXISTS (SELECT 1 FROM background_checks WHERE task=?1)",
        )?;
        // The sidebar uses the first visible turn of each room as its title.
        for task in tasks.iter_mut().rev() {
            let Some(context) = task.context.as_ref().filter(|c| chat::is_chat(c)) else {
                continue;
            };
            if openings.insert(context.conversation.as_str())
                && task.version > 1
                && let Some(submission) = original
                    .query_row([&task.id], |r| r.get::<_, String>(0))
                    .optional()?
            {
                let (goal, _): (String, serde::de::IgnoredAny) = serde_json::from_str(&submission)?;
                task.goal = goal;
            }
            task.goal = task.goal.chars().take(80).collect();
        }
        Ok(())
    }

    pub(super) fn flags<'a>(
        &self,
        tasks: &'a [TaskSummary],
    ) -> Result<BTreeMap<&'a str, RoomFlags>> {
        let mut rooms = BTreeMap::new();
        for task in tasks {
            let room = task
                .context
                .as_ref()
                .filter(|c| chat::is_chat(c))
                .map_or(&task.id, |c| &c.conversation);
            rooms.entry(room.as_str()).or_default();
        }
        let mut query = self.db.prepare(
            "SELECT room,pinned,archived FROM desktop_rooms
            WHERE deleted=0 AND (pinned=1 OR archived=1)",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(flags) = rooms.get_mut(row.get::<_, String>(0)?.as_str()) {
                *flags = RoomFlags {
                    pinned: row.get(1)?,
                    archived: row.get(2)?,
                };
            }
        }
        Ok(rooms)
    }

    pub(super) fn manage(
        &mut self,
        root: &Path,
        scheduler: &Scheduler,
        task: &str,
        action: ConversationAction,
    ) -> Result<Value> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let room = tx
            .query_row(
                "SELECT COALESCE(c.conversation,t.id),c.task IS NOT NULL
             FROM tasks t LEFT JOIN task_context c ON c.task=t.id WHERE t.id=?1
             AND (c.task IS NULL OR (c.tenant=?2 AND c.subject=?3))",
                params![task, chat::TENANT, chat::SUBJECT],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()?;
        let Some((room, scoped)) = room else {
            let erased: Option<String> = tx
                .query_row(
                    "SELECT room FROM desktop_erased_tasks WHERE task=?1",
                    [task],
                    |r| r.get(0),
                )
                .optional()?;
            if let (ConversationAction::Delete, Some(room)) = (action, erased) {
                tx.commit()?;
                self.finish_cleanup(root)?;
                return Ok(json!({"room":room,"pinned":false,"archived":false,"deleted":true}));
            }
            return Err(CommandError::NotFound.into());
        };
        tx.execute(
            "INSERT OR IGNORE INTO desktop_rooms(room,scoped) VALUES(?1,?2)",
            params![room, scoped],
        )?;
        let (pinned, archived): (bool, bool) = tx.query_row(
            "SELECT pinned,archived FROM desktop_rooms WHERE room=?1 AND scoped=?2",
            params![room, scoped],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (next_pin, next_archive) = match action {
            ConversationAction::Pin => (true, archived),
            ConversationAction::Unpin => (false, archived),
            ConversationAction::Archive => (pinned, true),
            ConversationAction::Restore => (pinned, false),
            ConversationAction::Delete => (false, false),
        };
        let deleted = action == ConversationAction::Delete;
        if deleted || (next_pin, next_archive) != (pinned, archived) {
            let before: i64 =
                tx.query_row("SELECT COALESCE(MAX(rowid),0) FROM events", [], |r| {
                    r.get(0)
                })?;
            if deleted {
                erase(&tx, scheduler, &room, scoped, task)?;
            }
            tx.execute("UPDATE desktop_rooms SET pinned=?3,archived=?4,deleted=?5,cleanup=?5 WHERE room=?1 AND scoped=?2",
                params![room,scoped,next_pin,next_archive,deleted])?;
            // Removing the newest event can lower SQLite's MAX(rowid). Preserve the
            // ordering observed by Refresh/Watch, including when multiple clients are open.
            tx.execute("UPDATE desktop_history_revision SET offset=offset+1+?1-(SELECT COALESCE(MAX(rowid),0) FROM events)",[before])?;
        }
        tx.commit()?;
        scheduler.changed();
        if deleted {
            scheduler.wake_follow_ups();
            self.finish_cleanup(root)?;
        }
        Ok(json!({"room":room,"pinned":next_pin,"archived":next_archive,"deleted":deleted}))
    }

    fn finish_cleanup(&mut self, root: &Path) -> Result<()> {
        let state = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rooms = {
            let mut q =
                state.prepare("SELECT room FROM desktop_rooms WHERE cleanup=1 AND scoped=1")?;
            q.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for room in rooms {
            chat_attachments::erase_conversation(root, &room)?;
        }
        let operations = {
            let mut q = state.prepare("SELECT operation FROM desktop_receipts_to_erase")?;
            q.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let receipts = root.join(chat::MODEL_RECEIPTS);
        if !operations.is_empty() && receipts.try_exists()? {
            let mut db = Connection::open(receipts)?;
            db.pragma_update(None, "foreign_keys", true)?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='replies')",
                [],
                |r| r.get::<_, bool>(0),
            )? {
                let mut query = tx.prepare("DELETE FROM replies WHERE operation=?1")?;
                for id in operations {
                    query.execute([id])?;
                }
            }
            tx.commit()?;
        }
        state.execute("DELETE FROM desktop_receipts_to_erase", [])?;
        state.execute("UPDATE desktop_rooms SET cleanup=0 WHERE cleanup=1", [])?;
        state.commit()?;
        Ok(())
    }
}

fn erase(
    tx: &Transaction<'_>,
    scheduler: &Scheduler,
    room: &str,
    scoped: bool,
    anchor: &str,
) -> Result<()> {
    tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS erasing(task TEXT PRIMARY KEY);
        DELETE FROM erasing; CREATE TEMP TABLE IF NOT EXISTS erasing_events(key TEXT PRIMARY KEY); DELETE FROM erasing_events;")?;
    if scoped {
        tx.execute("INSERT INTO erasing SELECT task FROM task_context WHERE tenant=?1 AND subject=?2 AND conversation=?3",
            params![chat::TENANT,chat::SUBJECT,room])?;
    } else {
        tx.execute("INSERT INTO erasing VALUES(?1)", [anchor])?;
    }
    let mut tasks =
        tx.prepare("SELECT id,state FROM tasks JOIN erasing ON erasing.task=tasks.id")?;
    let mut rows = tasks.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let state: String = row.get(1)?;
        if !matches!(state.as_str(), "completed" | "failed" | "cancelled") {
            return Err("这场对话还有运行或等待中的任务。请先停止或完成任务，再删除对话。".into());
        }
        if scheduler.is_processing(&id) {
            return Err("这场对话仍在接收在途操作的回执。请稍后再删除。".into());
        }
    }
    drop(rows);
    drop(tasks);
    let linked: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks t WHERE t.state IN ('accepted','running','waiting')
        AND (t.id IN (SELECT parent FROM agent_requests WHERE child IN erasing UNION ALL SELECT child FROM agent_requests WHERE parent IN erasing)
          OR t.id IN (SELECT task FROM deliveries WHERE executor IN erasing UNION ALL SELECT executor FROM deliveries WHERE task IN erasing)
          OR (?1 AND EXISTS(SELECT 1 FROM task_context c,json_each(t.grants) g
            WHERE c.task=t.id AND c.tenant=?2 AND c.subject=?3 AND json_extract(g.value,'$.tool')='agent.delegate'
              AND json_extract(CASE WHEN json_valid(json_extract(g.value,'$.resource'))
                  THEN json_extract(g.value,'$.resource') END,'$.conversation')=?4))))",
        params![scoped,chat::TENANT,chat::SUBJECT,room], |r| r.get(0))?;
    if linked {
        return Err(
            "另一场对话仍在使用这场对话的协作或交付。请等待相关任务完成，或先停止该任务。".into(),
        );
    }
    tx.execute(
        "INSERT OR IGNORE INTO desktop_erased_tasks SELECT task,?1 FROM erasing",
        [room],
    )?;
    tx.execute("INSERT INTO erasing_events SELECT event_key FROM follow_ups WHERE task IN erasing OR
        (json_extract(event_key,'$[0]')=?1 AND json_extract(event_key,'$[1]')=?2 AND
        ((?3 AND json_extract(event_key,'$[2]')=?4) OR
         (state<>'fired' AND json_extract(event_key,'$[4]')='desktop-agent' AND
          json_extract(event_key,'$[5]') IN (SELECT operation FROM actions WHERE task IN erasing))))",
        params![chat::TENANT,chat::SUBJECT,scoped,room])?;
    tx.execute_batch(include_str!("erase_conversation.sql"))?;
    if scoped {
        tx.execute("DELETE FROM interests WHERE json_extract(scope,'$[0]')=?1 AND json_extract(scope,'$[1]')=?2
            AND json_extract(scope,'$[2]')=?3",params![chat::TENANT,chat::SUBJECT,room])?;
    }
    Ok(())
}
