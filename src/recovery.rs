use crate::{Action, Host, Kernel, Observation, PendingReceipt, Result, Snapshot, event};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

pub enum Reconciliation {
    /// The host verified this output against the original operation and inputs.
    Applied(String),
    /// The host guarantees no duplicate effect when the original ID is reused.
    SafeToRetry,
    /// There is insufficient evidence to execute again or report completion.
    Unknown(String),
}

impl Kernel {
    pub(super) fn lookup(host: &impl Host, operation: &str, action: &Action) -> Reconciliation {
        host.reconcile(operation, action).unwrap_or_else(|error| {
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
            if self
                .db
                .prepare(
                    "SELECT 1 FROM actions WHERE task=?1 AND operation=?2 AND output IS NOT NULL",
                )?
                .exists(params![id, operation])?
            {
                return Ok(task);
            }
            return Err("no such operation for this task".into());
        };
        match Self::lookup(host, operation, &pending.action) {
            Reconciliation::Applied(output) => self.record_output(id, pending, &output, true)?,
            Reconciliation::Unknown(reason) => self.hold_for_review(id, pending, &reason)?,
            Reconciliation::SafeToRetry
                if pending.version == task.version && task.state == "waiting" =>
            {
                let tx = self
                    .db
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                if tx.execute(
                    "DELETE FROM receipt_reviews WHERE operation=?1 AND EXISTS
                    (SELECT 1 FROM tasks WHERE id=?2 AND state='waiting' AND version=?3)",
                    params![operation, id, pending.version],
                )? == 1
                {
                    event(&tx, id, "retry_verified", operation)?;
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
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "INSERT INTO receipt_reviews(operation,evidence)
             SELECT operation,?2 FROM actions WHERE task=?3 AND operation=?1 AND output IS NULL
             ON CONFLICT(operation) DO UPDATE SET evidence=excluded.evidence
             WHERE evidence<>excluded.evidence",
            params![pending.operation, reason, id],
        )?;
        if changed == 1 {
            let message = format!(
                "结果待核实。{reason}\n可用命令 lunima recheck {id} --operation {} 核对原操作。",
                pending.operation
            );
            tx.execute(
                "UPDATE tasks SET state='waiting',problem=?2 WHERE id=?1 AND version=?3
                         AND state IN ('accepted','running','waiting')",
                params![id, message, pending.version],
            )?;
            let detail = serde_json::json!({"operation": pending.operation, "version": pending.version, "evidence": reason});
            event(&tx, id, "verification_required", &detail.to_string())?;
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
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute("UPDATE actions SET output=?2 WHERE operation=?1 AND task=?3 AND version=?4 AND output IS NULL",
            params![pending.operation, output, id, pending.version])? == 0 {
            return Ok(());
        }
        if tx.execute(
            "DELETE FROM receipt_reviews WHERE operation=?1",
            [&pending.operation],
        )? == 1
        {
            resume_after_review(&tx, id)?;
        }
        let current: Option<String> = tx.query_row(
            "SELECT observations FROM tasks WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![id, pending.version], |r| r.get(0)).optional()?;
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
            event(&tx, id, "reconciled", &pending.operation)?;
        }
        event(
            &tx,
            id,
            "observed",
            &serde_json::to_string(&(&pending.operation, output))?,
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn resume_after_review(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute("UPDATE tasks SET state='running',problem=NULL WHERE id=?1 AND state='waiting'
        AND NOT EXISTS (SELECT 1 FROM deliveries d WHERE d.task=?1 AND d.version=tasks.version
                        AND d.required=1 AND d.state IN ('pending','declined'))
        AND NOT EXISTS (SELECT 1 FROM checkpoints WHERE task=?1 AND released=0 AND proposed_version IS NOT NULL)
        AND NOT EXISTS (SELECT 1 FROM actions a JOIN receipt_reviews r USING(operation) WHERE a.task=?1)", [id])?;
    Ok(())
}
