use crate::{Kernel, Result, event};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub enum Control {
    Revise {
        goal: String,
    },
    Cancel,
    /// Release the optional pre-dispatch checkpoint for this task.
    Release,
    ReviseDelivery {
        goal: String,
        required: Option<crate::Grant>,
    },
    Decide {
        request: String,
        allow: bool,
    },
    RecordAnswer {
        question: String,
        text: String,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControlReceipt {
    pub command_id: String,
    pub task: String,
    pub version: i64,
    pub state: String,
    pub cursor: i64,
}

impl Kernel {
    /// The receipt and the change it describes commit together. Look up a retry
    /// before checking the current version: later commands may have advanced it.
    pub fn control(
        &mut self,
        task: &str,
        command_id: &str,
        expected_version: i64,
        change: Control,
    ) -> Result<ControlReceipt> {
        if command_id.trim().is_empty() {
            return Err("command ID must not be empty".into());
        }
        let request = serde_json::to_string(&(task, expected_version, &change))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: Option<(String, String)> = tx
            .query_row(
                "SELECT request,receipt FROM controls WHERE command=?1",
                [command_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((original, receipt)) = previous {
            if original != request {
                return Err("command ID conflict".into());
            }
            return Ok(serde_json::from_str(&receipt)?);
        }
        if tx
            .prepare("SELECT 1 FROM tasks WHERE command=?1")?
            .exists([command_id])?
        {
            return Err("command ID conflict".into());
        }
        let (mut version, mut state): (i64, String) =
            tx.query_row("SELECT version,state FROM tasks WHERE id=?1", [task], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        if version != expected_version {
            return Err(format!(
                "version conflict: expected {expected_version}, current {version}"
            )
            .into());
        }
        let active = matches!(state.as_str(), "accepted" | "running" | "waiting");
        let kind = match &change {
            Control::Revise { goal } | Control::ReviseDelivery { goal, .. } => {
                if !active {
                    return Err(format!("cannot revise a {state} task").into());
                }
                if goal.trim().is_empty() {
                    return Err("goal must not be empty".into());
                }
                if crate::delivery::invalidate(&tx, task, version)? && state == "waiting" {
                    state = "running".into();
                    tx.execute(
                        "UPDATE tasks SET state='running',problem=NULL WHERE id=?1",
                        [task],
                    )?;
                }
                let required = match &change {
                    Control::ReviseDelivery { required, .. } => required.clone(),
                    _ => crate::delivery::requirement(&tx, task, version)?,
                };
                version += 1;
                crate::delivery::set_requirement(&tx, task, version, required.as_ref())?;
                // Prior operations and their receipts stay in the history. The
                // new version starts with no observations eligible for delivery.
                tx.execute("UPDATE tasks SET version=?2,goal=?3,observations='[]',artifact=NULL WHERE id=?1",
                    params![task, version, goal])?;
                "revised"
            }
            Control::Cancel => {
                if !active {
                    return Err(format!("cannot cancel a {state} task").into());
                }
                state = "cancelled".into();
                crate::delivery::invalidate(&tx, task, version)?;
                tx.execute(
                    "UPDATE tasks SET state=?2,problem=NULL WHERE id=?1",
                    params![task, state],
                )?;
                "cancelled"
            }
            Control::Release => {
                // A checkpoint controls scheduling, never grants permission.
                // Only a proposal for the still-active version can be reused.
                let updated = tx.execute(
                    "UPDATE checkpoints SET released=1,
                     proposal=CASE WHEN proposed_version=?2 AND ?3='waiting' THEN proposal END
                     WHERE task=?1 AND released=0 AND proposed_version IS NOT NULL",
                    params![task, version, state],
                )?;
                if updated == 0 {
                    return Err("task has no held checkpoint".into());
                }
                if state == "waiting" {
                    state = "running".into();
                    tx.execute(
                        "UPDATE tasks SET state=?2,problem=NULL WHERE id=?1",
                        params![task, state],
                    )?;
                }
                "released"
            }
            Control::Decide { request, allow } => {
                state = crate::delivery::decide(&tx, task, version, request, *allow)?;
                if *allow {
                    "delivery_approved"
                } else {
                    "delivery_declined"
                }
            }
            Control::RecordAnswer { .. } => "answered",
        };
        let detail = serde_json::json!({
            "command_id": command_id, "expected_version": expected_version,
            "version": version, "state": state, "change": change,
        });
        event(&tx, task, kind, &detail.to_string())?;
        let cursor = tx.query_row(
            "SELECT MAX(sequence) FROM events WHERE task=?1",
            [task],
            |r| r.get(0),
        )?;
        let receipt = ControlReceipt {
            command_id: command_id.into(),
            task: task.into(),
            version,
            state,
            cursor,
        };
        tx.execute(
            "INSERT INTO controls(command,task,request,receipt) VALUES(?1,?2,?3,?4)",
            params![command_id, task, request, serde_json::to_string(&receipt)?],
        )?;
        tx.commit()?;
        Ok(receipt)
    }
}
