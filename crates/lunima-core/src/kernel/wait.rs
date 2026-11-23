use super::storage::{Db, params};
use crate::{Result, Snapshot, WaitReason};

pub(super) fn reasons(db: &Db, task: &Snapshot) -> Result<Vec<WaitReason>> {
    let mut reasons = Vec::new();
    if task.limits.is_some()
        && let Some(reason) = db.optional(
            "SELECT held FROM task_limits WHERE task=?1 AND held IS NOT NULL",
            params![task.id],
            |r| r.get(0),
        )?
    {
        reasons.push(WaitReason::ExecutionLimit { reason });
    }
    for timer in &task.timers {
        if timer.elapsed_at_ms.is_none() {
            reasons.push(WaitReason::Timer {
                key: timer.key.clone(),
                due_at_ms: timer.due_at_ms,
            });
        }
    }
    if let Some(approval) = super::approval::wait_reason(db, task)? {
        reasons.push(approval);
    }
    reasons.extend(db.all(
        "SELECT operation FROM steering_barriers WHERE task=?1 ORDER BY operation",
        params![task.id],
        |r| {
            Ok(WaitReason::PriorOperation {
                operation: r.get(0)?,
            })
        },
    )?);
    for receipt in &task.pending_receipts {
        if receipt.evidence.is_some() {
            reasons.push(WaitReason::ReceiptReview {
                operation: receipt.operation.clone(),
            });
        }
    }
    for input in &task.input_requests {
        if input.state == "pending" {
            reasons.push(WaitReason::UserInput {
                request: input.id.clone(),
            });
        }
    }
    if let Some(d) = task.delivery.as_ref().filter(|d| d.required) {
        match d.state.as_str() {
            "pending" => reasons.push(WaitReason::DeliveryApproval {
                request: d.id.clone(),
            }),
            "declined" => reasons.push(WaitReason::DeliveryDeclined {
                request: d.id.clone(),
            }),
            _ => {}
        }
    }
    let peers = db.all("SELECT child FROM agent_requests WHERE parent=?1 AND version=?2 AND pending=1 ORDER BY child",
        params![task.id,task.version], |row| row.get(0))?;
    if !peers.is_empty() {
        reasons.push(WaitReason::PeerReplies { tasks: peers });
    }
    if let Some(checkpoint) = db.optional(
        "SELECT tool,proposed_version FROM checkpoints
        WHERE task=?1 AND released=0 AND proposed_version IS NOT NULL",
        params![task.id],
        |r| {
            Ok(WaitReason::BeforeDispatch {
                tool: r.get(0)?,
                proposed_version: r.get(1)?,
            })
        },
    )? {
        reasons.push(checkpoint);
    }
    Ok(reasons)
}
