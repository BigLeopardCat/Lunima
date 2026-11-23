use super::{
    Kernel, event,
    storage::{Db, Transaction, params},
};
use crate::{Result, Snapshot, TaskTimer};

pub(super) fn list(db: &Db, task: &str, version: i64) -> Result<Vec<TaskTimer>> {
    db.all(
        "SELECT timer_key,due_at_ms,elapsed_at_ms FROM task_timers
         WHERE task=?1 AND version=?2 ORDER BY due_at_ms,timer_key",
        params![task, version],
        |r| {
            Ok(TaskTimer {
                key: r.get(0)?,
                due_at_ms: r.get(1)?,
                elapsed_at_ms: r.get(2)?,
            })
        },
    )
}

pub(super) fn withdraw(tx: &Transaction<'_>, task: &str, version: i64) -> Result<bool> {
    let timer = tx.optional(
        "DELETE FROM task_timers WHERE task=?1 AND version=?2 AND elapsed_at_ms IS NULL
         RETURNING timer_key,due_at_ms",
        params![task, version],
        |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
    )?;
    if let Some((key, due_at_ms)) = timer {
        let detail = serde_json::json!({ "key": key, "due_at_ms": due_at_ms, "version": version });
        event(tx, task, "timer_withdrawn", &detail.to_string())?;
        return Ok(true);
    }
    Ok(false)
}

impl Kernel {
    pub(super) fn wait_until(
        &mut self,
        task: &Snapshot,
        key: &str,
        due_at_ms: i64,
    ) -> Result<bool> {
        if key.trim().is_empty() || key.len() > 128 || key.contains('\0') || due_at_ms < 0 {
            return Err(
                "wait requires a key of 1–128 bytes without NUL and a nonnegative UTC deadline"
                    .into(),
            );
        }
        let tx = self.db.write(Some(&task.id), None)?;
        if tx.execute(
            "UPDATE tasks SET state='waiting',problem=NULL WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![task.id, task.version],
        )? == 0 {
            return Ok(false);
        }
        if tx.execute(
            "INSERT INTO task_timers(task,version,timer_key,due_at_ms) VALUES(?1,?2,?3,?4)
             ON CONFLICT(task,version,timer_key) DO NOTHING",
            params![task.id, task.version, key, due_at_ms],
        )? == 0
        {
            return Err("timer key already elapsed in this goal version".into());
        }
        let detail =
            serde_json::json!({ "key": key, "due_at_ms": due_at_ms, "version": task.version });
        event(&tx, &task.id, "timer_scheduled", &detail.to_string())?;
        tx.commit()?;
        Ok(true)
    }

    pub(super) fn next_task_timer(&self) -> Result<Option<(String, i64)>> {
        self.db.optional(
            "SELECT w.task,w.due_at_ms FROM task_timers w JOIN tasks t ON t.id=w.task AND t.version=w.version
             WHERE w.elapsed_at_ms IS NULL AND t.state='waiting' ORDER BY w.due_at_ms LIMIT 1",
            params![],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    pub(super) fn resume_due_timer(&mut self, task: &str) -> Result<bool> {
        let tx = self.db.write(Some(task), None)?;
        let now = tx.unix_time_ms()?;
        // A deadline scan is only a hint. Recheck the current version and the database clock
        // under the same task lock as cancellation and steering.
        if tx.execute(
            "UPDATE tasks SET state='running',problem=NULL WHERE id=?1 AND state='waiting' AND EXISTS (
               SELECT 1 FROM task_timers w WHERE w.task=tasks.id AND w.version=tasks.version
               AND w.elapsed_at_ms IS NULL AND w.due_at_ms<=?2)",
            params![task, now],
        )? == 0 {
            return Ok(false);
        }
        let detail = tx.one(
            "UPDATE task_timers SET elapsed_at_ms=?2 WHERE task=?1 AND version=(SELECT version FROM tasks WHERE id=?1)
             AND elapsed_at_ms IS NULL RETURNING timer_key,due_at_ms,version",
            params![task, now],
            |r| Ok(serde_json::json!({
                "key": r.get::<String>(0)?, "due_at_ms": r.get::<i64>(1)?,
                "version": r.get::<i64>(2)?, "elapsed_at_ms": now,
            })),
        )?;
        event(&tx, task, "timer_elapsed", &detail.to_string())?;
        tx.commit()?;
        Ok(true)
    }
}
