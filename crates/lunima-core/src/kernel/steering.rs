use super::{
    Kernel, agents, approval, delivery, input,
    storage::{Db, Transaction, params},
};
use crate::{CommandError, Result, SteeringMessage, SteeringMode};

impl Kernel {
    pub(super) fn can_overlap_version(&self, task: &str, version: i64) -> Result<bool> {
        self.db.exists(
            "SELECT 1 FROM task_steering s WHERE s.task=?1 AND s.version=?2
            AND NOT EXISTS (SELECT 1 FROM steering_barriers WHERE task=s.task)",
            params![task, version],
        )
    }
}

pub(super) fn apply(
    tx: &Transaction<'_>,
    task: &str,
    version: i64,
    mode: SteeringMode,
    text: &str,
) -> Result<(SteeringMessage, String)> {
    if text.trim().is_empty() || text.len() > 16000 || text.contains('\0') {
        return Err("invalid steering instruction".into());
    }
    let previous: String = tx.one("SELECT goal FROM tasks WHERE id=?1", params![task], |r| {
        r.get(0)
    })?;
    let goal = match mode {
        SteeringMode::Append => format!("{previous}\n\n{text}"),
        SteeringMode::Replace => text.to_owned(),
    };
    if goal.len() > 64000 {
        return Err(CommandError::Conflict(
            "combined goal exceeds 64000 bytes; replace or shorten it".into(),
        )
        .into());
    }
    let next = version.checked_add(1).ok_or("goal revision exhausted")?;
    let peers=tx.one("SELECT COUNT(*) FROM agent_requests a JOIN tasks t ON t.id=a.child WHERE a.parent=?1 AND a.version=?2
        AND a.pending=1 AND t.state IN ('accepted','running','waiting')",params![task,version],|r|r.get::<i64>(0))?;
    let in_flight = tx.one(
        "SELECT COUNT(*) FROM actions WHERE task=?1 AND version=?2 AND output IS NULL",
        params![task, version],
        |r| r.get(0),
    )?;
    let (retained_peers, withdrawn_peers) = match mode {
        SteeringMode::Append => {
            // Child IDs, their receipts and the original dispatch events stay stable.
            tx.execute(
                "UPDATE agent_requests SET version=?3 WHERE parent=?1 AND version=?2",
                params![task, version, next],
            )?;
            (peers, 0)
        }
        SteeringMode::Replace => {
            agents::withdraw(tx, task, version)?;
            (0, peers)
        }
    };
    input::withdraw(tx, task, version)?;
    super::limits::withdraw_hold(tx, task)?;
    super::task_timer::withdraw(tx, task, version)?;
    approval::withdraw(tx, task, version)?;
    let required = delivery::requirement(tx, task, version)?;
    delivery::invalidate(tx, task, version)?;
    delivery::set_requirement(tx, task, next, required.as_ref())?;
    // Commands are acknowledged even when an earlier physical side effect must first settle.
    tx.execute("INSERT INTO steering_barriers(operation,task)
        SELECT a.operation,a.task FROM actions a LEFT JOIN overlap_actions o ON o.operation=a.operation
        WHERE a.task=?1 AND a.output IS NULL AND o.operation IS NULL ON CONFLICT(operation) DO NOTHING",params![task])?;
    let held=tx.exists("SELECT 1 FROM steering_barriers WHERE task=?1 UNION ALL
        SELECT 1 FROM checkpoints WHERE task=?1 AND released=0 AND proposed_version IS NOT NULL LIMIT 1",params![task])?;
    let state = if held { "waiting" } else { "running" }.to_owned();
    if retained_peers == 0 {
        tx.execute(
            "UPDATE agent_requests SET pending=0 WHERE parent=?1 AND version=?2 AND pending=1",
            params![task, next],
        )?;
    }
    tx.execute("UPDATE tasks SET version=?2,goal=?3,observations='[]',artifact=NULL,problem=NULL,state=?4 WHERE id=?1",params![task,next,goal,state])?;
    let feedback = SteeringMessage {
        version: next,
        mode,
        text: text.into(),
        in_flight,
        retained_peers,
        withdrawn_peers,
    };
    tx.execute(
        "INSERT INTO task_steering(task,version,feedback) VALUES(?1,?2,?3)",
        params![task, next, serde_json::to_string(&feedback)?],
    )?;
    Ok((feedback, state))
}

pub(super) fn history(db: &Db, task: &str, version: i64) -> Result<Vec<SteeringMessage>> {
    let rows=db.all("SELECT feedback FROM task_steering WHERE task=?1 AND version<=?2 ORDER BY version DESC LIMIT 32",
        params![task,version], |r|r.get::<String>(0))?;
    let mut result = Vec::new();
    let mut size = 0;
    for row in rows {
        size += row.len();
        if size > 96_000 {
            break;
        }
        result.push(serde_json::from_str(&row)?);
    }
    result.reverse();
    Ok(result)
}
