use super::{
    Kernel, operation_event,
    storage::{Transaction, params},
};
use crate::{Host, Observation, PendingReceipt, Reconciliation, Result, Snapshot, ToolCall};

impl Kernel {
    /// A superseded external write can outlive the process that owned it. The scheduler only
    /// claims this wait when the original worker is gone. Inspect the original ID once.
    pub(super) fn reconcile_prior_operation(
        &mut self,
        task: &Snapshot,
        host: &impl Host,
    ) -> Result<bool> {
        let pending = task.pending_receipts.iter().find(|receipt| {
            receipt.evidence.is_none() && task.waiting_on.iter().any(|reason| {
                matches!(reason, crate::WaitReason::PriorOperation { operation } if operation == &receipt.operation)
            })
        });
        let Some(pending) = pending else {
            return Ok(false);
        };
        match Self::lookup(host, task, pending) {
            Reconciliation::Applied(output) => {
                self.record_output(&task.id, pending, &output, true)?
            }
            Reconciliation::Unknown(reason) => self.hold_for_review(&task.id, pending, &reason)?,
            Reconciliation::SafeToRetry => self.hold_for_review(
                &task.id,
                pending,
                "the goal changed; verify the original outcome before continuing",
            )?,
        }
        Ok(true)
    }
    pub(super) fn lookup(
        host: &impl Host,
        task: &Snapshot,
        pending: &PendingReceipt,
    ) -> Reconciliation {
        host.reconcile_for(&ToolCall::new(task, pending), &pending.action)
            .unwrap_or_else(|error| {
                Reconciliation::Unknown(format!("receipt lookup failed: {error}"))
            })
    }

    /// Inspect an operation for the local operator. Only the scheduler can
    /// dispatch a business action, after checking the current version and grant.
    pub fn recheck(&mut self, id: &str, operation: &str, host: &impl Host) -> Result<Snapshot> {
        let task = self.snapshot(id)?;
        let Some(pending) = task
            .pending_receipts
            .iter()
            .find(|p| p.operation == operation)
        else {
            if self.db.exists(
                "SELECT 1 FROM actions WHERE task=?1 AND operation=?2 AND output IS NOT NULL",
                params![id, operation],
            )? {
                return Ok(task);
            }
            return Err("no such operation for this task".into());
        };
        match Self::lookup(host, &task, pending) {
            Reconciliation::Applied(output) => self.record_output(id, pending, &output, true)?,
            Reconciliation::Unknown(reason) => self.hold_for_review(id, pending, &reason)?,
            Reconciliation::SafeToRetry
                if pending.version == task.version && task.state == "waiting" =>
            {
                let tx = self.db.write(Some(id), None)?;
                if tx.execute(
                    "DELETE FROM receipt_reviews WHERE operation=?1 AND EXISTS
                    (SELECT 1 FROM tasks WHERE id=?2 AND state='waiting' AND version=?3)",
                    params![operation, id, pending.version],
                )? == 1
                {
                    operation_event(&tx, id, "retry_verified", operation, operation)?;
                    resume_after_review(&tx, id)?;
                }
                tx.commit()?;
            }
            Reconciliation::SafeToRetry => {}
        }
        self.snapshot(id)
    }

    pub(super) fn hold_for_review(
        &mut self,
        id: &str,
        pending: &PendingReceipt,
        reason: &str,
    ) -> Result<()> {
        let tx = self.db.write(Some(id), None)?;
        let changed = tx.execute(
            "INSERT INTO receipt_reviews(operation,evidence)
             SELECT operation,?2 FROM actions WHERE task=?3 AND operation=?1 AND output IS NULL
             ON CONFLICT(operation) DO UPDATE SET evidence=excluded.evidence
             WHERE receipt_reviews.evidence<>excluded.evidence",
            params![pending.operation, reason, id],
        )?;
        if changed == 1 {
            let message = format!("结果待核实。{reason}");
            tx.execute(
                "UPDATE tasks SET state='waiting',problem=?2 WHERE id=?1 AND version=?3
                         AND state IN ('accepted','running','waiting')",
                params![id, message, pending.version],
            )?;
            let detail = serde_json::json!({"operation": pending.operation, "version": pending.version, "evidence": reason});
            operation_event(
                &tx,
                id,
                "verification_required",
                &detail.to_string(),
                &pending.operation,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn record_output(
        &mut self,
        id: &str,
        pending: &PendingReceipt,
        output: &str,
        recovered: bool,
    ) -> Result<()> {
        let tx = self.db.write(Some(id), None)?;
        if tx.execute("UPDATE actions SET output=?2 WHERE operation=?1 AND task=?3 AND version=?4 AND output IS NULL",
            params![pending.operation, output, id, pending.version])? == 0 {
            return Ok(());
        }
        tx.execute(
            "DELETE FROM task_progress WHERE task=?1 AND version=?2",
            params![id, pending.version],
        )?;
        let cleared_barrier = tx.execute(
            "DELETE FROM steering_barriers WHERE operation=?1",
            params![pending.operation],
        )? != 0;
        if tx.execute(
            "DELETE FROM receipt_reviews WHERE operation=?1",
            params![&pending.operation],
        )? == 1
            || cleared_barrier
        {
            resume_after_review(&tx, id)?;
        }
        let current: Option<String> = tx.optional(
            "SELECT observations FROM tasks WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![id, pending.version], |r| r.get(0))?;
        if let Some(json) = current {
            let mut observations: Vec<Observation> = serde_json::from_str(&json)?;
            observations.push(Observation {
                action: pending.action.clone(),
                output: output.into(),
            });
            tx.execute(
                "UPDATE tasks SET observations=?2 WHERE id=?1",
                params![id, serde_json::to_string(&observations)?],
            )?;
        }
        if recovered {
            operation_event(
                &tx,
                id,
                "reconciled",
                &pending.operation,
                &pending.operation,
            )?;
        }
        operation_event(
            &tx,
            id,
            "observed",
            &serde_json::to_string(&(&pending.operation, output))?,
            &pending.operation,
        )?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn resume_after_review(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute("UPDATE tasks SET state='running',problem=NULL WHERE id=?1 AND state='waiting'
        AND NOT EXISTS (SELECT 1 FROM steering_barriers WHERE task=?1)
        AND NOT EXISTS (SELECT 1 FROM task_limits WHERE task=?1 AND held IS NOT NULL)
        AND NOT EXISTS (SELECT 1 FROM task_timers WHERE task=?1 AND version=tasks.version AND elapsed_at_ms IS NULL)
        AND NOT EXISTS (SELECT 1 FROM agent_requests WHERE parent=?1 AND version=tasks.version AND pending=1)
        AND NOT EXISTS (SELECT 1 FROM deliveries d WHERE d.task=?1 AND d.version=tasks.version
                        AND d.required=1 AND d.state IN ('pending','declined'))
        AND NOT EXISTS (SELECT 1 FROM checkpoints WHERE task=?1 AND released=0 AND proposed_version IS NOT NULL)
        AND NOT EXISTS (SELECT 1 FROM input_requests WHERE task=?1 AND state='pending')
        AND NOT EXISTS (SELECT 1 FROM action_approvals a WHERE a.task=?1 AND a.version=tasks.version AND a.state IN ('pending','declined'))
        AND NOT EXISTS (SELECT 1 FROM actions a JOIN receipt_reviews r USING(operation)
                        WHERE a.task=?1 AND a.version=tasks.version)", params![id])?;
    Ok(())
}
