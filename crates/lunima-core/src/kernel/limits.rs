//! Limits authorize admission of work at the next model or tool boundary.
use super::{
    Kernel, event,
    storage::{Db, Transaction, params},
};
use crate::{ExecutionLimits, Result, Snapshot};

pub(super) fn validate(limits: &ExecutionLimits) -> Result<()> {
    if limits.max_tool_calls.is_some_and(|n| n < 0) || limits.deadline_ms.is_some_and(|n| n < 0) {
        return Err("execution limits must be nonnegative".into());
    }
    Ok(())
}

pub(super) fn original(db: &Db, task: &str) -> Result<ExecutionLimits> {
    let policy = db.optional(
        "SELECT original FROM task_limits WHERE task=?1",
        params![task],
        |row| Ok(serde_json::from_str(&row.get::<String>(0)?)?),
    )?;
    Ok(policy.unwrap_or_default())
}

fn exhausted(
    db: &Db,
    task: &str,
    policy: &ExecutionLimits,
    new_dispatch: bool,
) -> Result<Option<&'static str>> {
    if let Some(deadline) = policy.deadline_ms
        && db.unix_time_ms()? >= deadline
    {
        return Ok(Some("deadline"));
    }
    if new_dispatch && let Some(max_calls) = policy.max_tool_calls {
        let used: i64 = db.one(
            "SELECT COUNT(*) FROM actions WHERE task=?1",
            params![task],
            |r| r.get(0),
        )?;
        if used >= max_calls {
            return Ok(Some("max_tool_calls"));
        }
    }
    Ok(None)
}

pub(super) fn hold_if_exhausted(
    tx: &Transaction<'_>,
    task: &str,
    policy: &ExecutionLimits,
    new_dispatch: bool,
) -> Result<bool> {
    let Some(reason) = exhausted(tx, task, policy, new_dispatch)? else {
        return Ok(false);
    };
    tx.execute(
        "UPDATE task_limits SET held=?2 WHERE task=?1",
        params![task, reason],
    )?;
    tx.execute(
        "UPDATE tasks SET state='waiting',problem=NULL WHERE id=?1",
        params![task],
    )?;
    event(tx, task, "execution_limit_reached", reason)?;
    Ok(true)
}

pub(super) fn withdraw_hold(tx: &Transaction<'_>, task: &str) -> Result<bool> {
    Ok(tx.execute(
        "UPDATE task_limits SET held=NULL WHERE task=?1 AND held IS NOT NULL",
        params![task],
    )? == 1)
}

pub(super) fn change(tx: &Transaction<'_>, task: &str, limits: &ExecutionLimits) -> Result<bool> {
    validate(limits)?;
    let previous: Option<String> = tx.optional(
        "SELECT held FROM task_limits WHERE task=?1 AND held IS NOT NULL",
        params![task],
        |r| r.get(0),
    )?;
    let reason = match &previous {
        Some(reason) => exhausted(tx, task, limits, reason == "max_tool_calls")?,
        None => None,
    };
    tx.execute(
        "INSERT INTO task_limits(task,original,policy,held) VALUES(?1,?2,?3,?4)
        ON CONFLICT(task) DO UPDATE SET policy=excluded.policy,held=excluded.held",
        params![
            task,
            serde_json::to_string(&ExecutionLimits::default())?,
            serde_json::to_string(limits)?,
            reason
        ],
    )?;
    if previous.is_some() && reason.is_none() {
        super::recovery::resume_after_review(tx, task)?;
        return tx.exists(
            "SELECT 1 FROM tasks WHERE id=?1 AND state='running'",
            params![task],
        );
    }
    Ok(false)
}

impl Kernel {
    pub(super) fn hold_expired_deadline(&mut self, task: &Snapshot) -> Result<bool> {
        let tx = self.db.write(Some(&task.id), None)?;
        let row = tx.optional(
            "SELECT l.policy FROM tasks t LEFT JOIN task_limits l ON l.task=t.id
             WHERE t.id=?1 AND t.version=?2 AND t.state IN ('accepted','running')",
            params![task.id, task.version],
            |r| r.get::<Option<String>>(0),
        )?;
        let Some(json) = row else {
            return Ok(true);
        };
        let held = if let Some(json) = json {
            hold_if_exhausted(&tx, &task.id, &serde_json::from_str(&json)?, false)?
        } else {
            false
        };
        tx.commit()?;
        Ok(held)
    }
}
