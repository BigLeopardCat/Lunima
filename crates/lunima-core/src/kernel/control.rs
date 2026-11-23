use super::{Kernel, agents, approval, delivery, input, storage::params};
use crate::{Control, ControlReceipt, Result};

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
        self.apply_control(task, command_id, command_id, expected_version, change, None)
    }

    pub(super) fn apply_control(
        &mut self,
        task: &str,
        key: &str,
        command_id: &str,
        expected_version: i64,
        change: Control,
        actor: Option<&str>,
    ) -> Result<ControlReceipt> {
        if command_id.trim().is_empty() {
            return Err("command ID must not be empty".into());
        }
        if matches!(change, Control::ReviewAction { .. }) && actor.is_none() {
            return Err("tool approval requires an authenticated task context".into());
        }
        let request = serde_json::to_string(&(task, expected_version, &change))?;
        let tx = self.db.write(Some(task), Some(key))?;
        let previous: Option<(String, String)> = tx.optional(
            "SELECT request,receipt FROM controls WHERE command=?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if let Some((original, receipt)) = previous {
            if original != request {
                return Err(crate::CommandError::Conflict("command ID conflict".into()).into());
            }
            return Ok(serde_json::from_str(&receipt)?);
        }
        if tx.exists("SELECT 1 FROM tasks WHERE command=?1", params![key])? {
            return Err(crate::CommandError::Conflict("command ID conflict".into()).into());
        }
        let (mut version, mut state): (i64, String) = tx.one(
            "SELECT version,state FROM tasks WHERE id=?1",
            params![task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if version != expected_version {
            return Err(crate::CommandError::Conflict(format!(
                "version conflict: expected {expected_version}, current {version}"
            ))
            .into());
        }
        let active = matches!(state.as_str(), "accepted" | "running" | "waiting");
        let mut steering = None;
        let kind = match &change {
            Control::SetLimits(limits) => {
                if !active {
                    return Err(crate::CommandError::Conflict(
                        "limits require an active task".into(),
                    )
                    .into());
                }
                if super::limits::change(&tx, task, limits)? {
                    state = "running".into();
                }
                "execution_limits_changed"
            }
            Control::Steer { mode, text } => {
                if !active {
                    return Err(crate::CommandError::Conflict(format!(
                        "cannot steer a {state} task"
                    ))
                    .into());
                }
                let (message, new_state) = super::steering::apply(&tx, task, version, *mode, text)?;
                version = message.version;
                steering = Some(message);
                state = new_state;
                "steered"
            }
            Control::SetPriority { urgent } => {
                if !active {
                    return Err("only active tasks can be reprioritized".into());
                }
                if *urgent {
                    tx.execute(
                        "INSERT INTO urgent_tasks(task) VALUES(?1) ON CONFLICT(task) DO NOTHING",
                        params![task],
                    )?;
                } else {
                    tx.execute("DELETE FROM urgent_tasks WHERE task=?1", params![task])?;
                }
                "priority_changed"
            }
            Control::Revise { goal } | Control::ReviseDelivery { goal, .. } => {
                if !active {
                    return Err(format!("cannot revise a {state} task").into());
                }
                if goal.trim().is_empty() {
                    return Err("goal must not be empty".into());
                }
                let withdrew_question = input::withdraw(&tx, task, version)?;
                let withdrew_limit = super::limits::withdraw_hold(&tx, task)?;
                let withdrew_timer = super::task_timer::withdraw(&tx, task, version)?;
                let withdrew_peers = agents::withdraw(&tx, task, version)?;
                let withdrew_approval = approval::withdraw(&tx, task, version)?;
                if (delivery::invalidate(&tx, task, version)?
                    || withdrew_question
                    || withdrew_limit
                    || withdrew_timer
                    || withdrew_peers
                    || withdrew_approval)
                    && state == "waiting"
                {
                    state = "running".into();
                    tx.execute(
                        "UPDATE tasks SET state='running',problem=NULL WHERE id=?1",
                        params![task],
                    )?;
                }
                let required = match &change {
                    Control::ReviseDelivery { required, .. } => required.clone(),
                    _ => delivery::requirement(&tx, task, version)?,
                };
                version += 1;
                delivery::set_requirement(&tx, task, version, required.as_ref())?;
                // Prior operations and their receipts stay in the history. The
                // new version starts with no observations eligible for delivery.
                tx.execute("UPDATE tasks SET version=?2,goal=?3,observations='[]',artifact=NULL WHERE id=?1",
                    params![task, version, goal])?;
                "revised"
            }
            Control::Cancel => {
                if !active {
                    return Err(crate::CommandError::Conflict(format!(
                        "cannot cancel a {state} task"
                    ))
                    .into());
                }
                state = "cancelled".into();
                super::limits::withdraw_hold(&tx, task)?;
                super::task_timer::withdraw(&tx, task, version)?;
                approval::withdraw(&tx, task, version)?;
                delivery::invalidate(&tx, task, version)?;
                input::withdraw(&tx, task, version)?;
                agents::withdraw(&tx, task, version)?;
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
            Control::ReviewAction { request, allow } => {
                if state != "waiting" {
                    return Err(crate::CommandError::Conflict(
                        "task is not waiting for tool approval".into(),
                    )
                    .into());
                }
                state = approval::review(&tx, task, version, request, *allow)?.into();
                if *allow {
                    "action_approved"
                } else {
                    "action_declined"
                }
            }
            Control::Decide { request, allow } => {
                state = delivery::decide(&tx, task, version, request, *allow)?;
                if *allow {
                    "delivery_approved"
                } else {
                    "delivery_declined"
                }
            }
            Control::RecordAnswer { .. } => "answered",
            Control::Reply { request, text } => {
                if state != "waiting" {
                    return Err(crate::CommandError::Conflict(
                        "task is not waiting for input".into(),
                    )
                    .into());
                }
                input::reply(&tx, task, version, request, text)?;
                state = "running".into();
                "input_replied"
            }
        };
        let mut detail = serde_json::json!({
            "command_id": command_id, "expected_version": expected_version,
            "version": version, "state": state, "change": change,
        });
        if let Control::ReviewAction { request, .. } = &change {
            detail["reviewed_by"] = serde_json::json!(actor);
            super::operation_event(&tx, task, kind, &detail.to_string(), request)?;
        } else {
            super::event(&tx, task, kind, &detail.to_string())?;
        }
        let cursor = tx.one(
            "SELECT MAX(sequence) FROM events WHERE task=?1",
            params![task],
            |r| r.get(0),
        )?;
        let receipt = ControlReceipt {
            steering,
            command_id: command_id.into(),
            task: task.into(),
            version,
            state,
            cursor,
        };
        tx.execute(
            "INSERT INTO controls(command,task,request,receipt) VALUES(?1,?2,?3,?4)",
            params![key, task, request, serde_json::to_string(&receipt)?],
        )?;
        tx.commit()?;
        Ok(receipt)
    }
}
