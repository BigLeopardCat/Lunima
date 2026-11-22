//! Persistent task execution. Domain-specific decisions belong to the model/host.
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

mod control;
pub use control::{Control, ControlReceipt};
mod recovery;
pub use recovery::Reconciliation;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Grant {
    pub tool: String,
    pub resource: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Action {
    pub tool: String,
    pub resource: String,
    pub input: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Observation {
    pub action: Action,
    pub output: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: String,
    pub goal: String,
    pub version: i64,
    pub state: String,
    pub observations: Vec<Observation>,
    pub artifact: Option<String>,
    pub problem: Option<String>,
    pub cursor: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_receipts: Vec<PendingReceipt>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PendingReceipt {
    pub operation: String,
    pub version: i64,
    pub action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Event {
    pub sequence: i64,
    pub kind: String,
    pub detail: String,
}

pub enum Decision {
    Act(Action),
    Complete(String),
}

pub trait Model {
    fn next(&self, task: &Snapshot) -> Result<Decision>;
}

pub trait Host {
    /// An indeterminate timeout may be returned as an io::ErrorKind::TimedOut.
    fn execute(&self, operation: &str, action: &Action) -> Result<String>;

    /// Inspect the original operation without running it. Only explicitly safe
    /// operations may be executed again after a lost result.
    fn reconcile(&self, _operation: &str, _action: &Action) -> Result<Reconciliation> {
        Ok(Reconciliation::Unknown(
            "host cannot verify the result or guarantee a safe retry".into(),
        ))
    }
}

pub struct Kernel {
    db: Connection,
}

impl Kernel {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY, command TEXT UNIQUE NOT NULL,
                submission TEXT NOT NULL, goal TEXT NOT NULL, grants TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1, state TEXT NOT NULL,
                observations TEXT NOT NULL DEFAULT '[]', artifact TEXT, problem TEXT);
             CREATE TABLE IF NOT EXISTS events (
                task TEXT NOT NULL REFERENCES tasks(id), sequence INTEGER NOT NULL,
                kind TEXT NOT NULL, detail TEXT NOT NULL, PRIMARY KEY(task,sequence));
             CREATE TABLE IF NOT EXISTS actions (
                operation TEXT PRIMARY KEY, task TEXT NOT NULL REFERENCES tasks(id),
                version INTEGER NOT NULL, action TEXT NOT NULL, output TEXT);
             CREATE TABLE IF NOT EXISTS checkpoints (
                task TEXT PRIMARY KEY REFERENCES tasks(id), tool TEXT NOT NULL,
                proposed_version INTEGER, proposal TEXT, released INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS controls (
                command TEXT PRIMARY KEY, task TEXT NOT NULL REFERENCES tasks(id),
                request TEXT NOT NULL, receipt TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS receipt_reviews (
                operation TEXT PRIMARY KEY REFERENCES actions(operation), evidence TEXT NOT NULL);",
        )?;
        Ok(Self { db })
    }

    pub fn submit(&mut self, command: &str, goal: &str, grants: &[Grant]) -> Result<String> {
        self.submit_with_checkpoint(command, goal, grants, None)
    }

    /// Optionally hold the first proposed call to the named tool before dispatch.
    pub fn submit_with_checkpoint(
        &mut self,
        command: &str,
        goal: &str,
        grants: &[Grant],
        pause_before: Option<&str>,
    ) -> Result<String> {
        if command.trim().is_empty() || goal.trim().is_empty() {
            return Err("command and goal must not be empty".into());
        }
        let submission = serde_json::to_string(&(goal, grants))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT t.id,t.submission,c.tool FROM tasks t LEFT JOIN checkpoints c ON c.task=t.id
                 WHERE t.command=?1",
                [command],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((id, original, original_tool)) = previous {
            if original != submission || original_tool.as_deref() != pause_before {
                return Err("command ID conflict: original submission preserved".into());
            }
            return Ok(id);
        }
        if tx
            .prepare("SELECT 1 FROM controls WHERE command=?1")?
            .exists([command])?
        {
            return Err("command ID conflict".into());
        }
        let id = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO tasks(id,command,submission,goal,grants,state) VALUES(?1,?2,?3,?4,?5,'accepted')",
            params![id, command, submission, goal, serde_json::to_string(grants)?])?;
        if let Some(tool) = pause_before {
            if !grants.iter().any(|grant| grant.tool == tool) {
                return Err("checkpoint tool must be in the task grant".into());
            }
            tx.execute(
                "INSERT INTO checkpoints(task,tool) VALUES(?1,?2)",
                params![id, tool],
            )?;
        }
        event(&tx, &id, "accepted", goal)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn snapshot(&mut self, id: &str) -> Result<Snapshot> {
        // One read transaction keeps the event cursor aligned with the snapshot.
        let tx = self.db.transaction()?;
        let mut task = tx.query_row(
            "SELECT id,goal,version,state,observations,artifact,problem FROM tasks WHERE id=?1",
            [id],
            |r| {
                Ok(Snapshot {
                    id: r.get(0)?,
                    goal: r.get(1)?,
                    version: r.get(2)?,
                    state: r.get(3)?,
                    observations: Vec::new(),
                    artifact: r.get(5)?,
                    problem: r.get(6)?,
                    cursor: 0,
                    pending_receipts: Vec::new(),
                })
            },
        )?;
        let observations: String =
            tx.query_row("SELECT observations FROM tasks WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        task.observations = serde_json::from_str(&observations)?;
        {
            let mut query = tx.prepare(
                "SELECT a.operation,a.version,a.action,r.evidence FROM actions a
                 LEFT JOIN receipt_reviews r ON r.operation=a.operation
                 WHERE a.task=?1 AND a.output IS NULL ORDER BY a.rowid",
            )?;
            let mut rows = query.query([id])?;
            while let Some(row) = rows.next()? {
                let json: String = row.get(2)?;
                task.pending_receipts.push(PendingReceipt {
                    operation: row.get(0)?,
                    version: row.get(1)?,
                    action: serde_json::from_str(&json)?,
                    evidence: row.get(3)?,
                });
            }
        }
        task.cursor = tx.query_row(
            "SELECT COALESCE(MAX(sequence),0) FROM events WHERE task=?1",
            [id],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(task)
    }

    pub fn events(&self, id: &str, after: i64) -> Result<Vec<Event>> {
        let mut query = self.db.prepare("SELECT sequence,kind,detail FROM events WHERE task=?1 AND sequence>?2 ORDER BY sequence")?;
        let rows = query.query_map(params![id, after], |r| {
            Ok(Event {
                sequence: r.get(0)?,
                kind: r.get(1)?,
                detail: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn tick(&mut self, model: &impl Model, host: &impl Host) -> Result<bool> {
        let id: Option<String> = self
            .db
            .query_row(
                "SELECT id FROM tasks WHERE state IN ('accepted','running') ORDER BY rowid LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(false);
        };
        let task = self.snapshot(&id)?;
        let version = task.version;
        if let Err(error) = self.advance(task, model, host) {
            // A storage failure after tool execution must leave the durable
            // dispatch recoverable when the executor is restarted.
            if error.downcast_ref::<rusqlite::Error>().is_some() {
                return Err(error);
            }
            let tx = self.db.transaction()?;
            if tx.execute(
                "UPDATE tasks SET state='failed',problem=?2 WHERE id=?1 AND version=?3
                 AND state IN ('accepted','running')",
                params![id, error.to_string(), version],
            )? == 1
            {
                event(&tx, &id, "failed", &error.to_string())?;
            }
            tx.commit()?;
        }
        Ok(true)
    }

    fn advance(&mut self, task: Snapshot, model: &impl Model, host: &impl Host) -> Result<()> {
        let pending = task
            .pending_receipts
            .iter()
            .find(|p| p.version == task.version);
        let (action, retry) = if let Some(pending) = pending {
            match Self::lookup(host, &pending.operation, &pending.action) {
                Reconciliation::Applied(output) => {
                    return self.record_output(&task.id, pending, &output, true);
                }
                Reconciliation::Unknown(reason) => {
                    return self.hold_for_review(&task.id, pending, &reason);
                }
                Reconciliation::SafeToRetry => {}
            }
            (pending.action.clone(), Some(pending.operation.as_str()))
        } else {
            let proposal: Option<String> = self
                .db
                .query_row(
                    "SELECT proposal FROM checkpoints WHERE task=?1 AND released=1
                 AND proposed_version=?2 AND proposal IS NOT NULL",
                    params![task.id, task.version],
                    |r| r.get(0),
                )
                .optional()?;
            let decision = match proposal {
                Some(json) => Decision::Act(serde_json::from_str(&json)?),
                None => model.next(&task)?,
            };
            match decision {
                Decision::Complete(artifact) => return self.complete(&task, &artifact),
                Decision::Act(action) => (action, None),
            }
        };
        let Some(operation) = self.dispatch(&task, &action, retry)? else {
            return Ok(());
        };
        // Outside the transaction. A crash leaves the original operation ID
        // available for reconciliation. A revised goal cannot reuse its output.
        let pending = PendingReceipt {
            operation,
            version: task.version,
            action,
            evidence: None,
        };
        match host.execute(&pending.operation, &pending.action) {
            Ok(output) => self.record_output(&task.id, &pending, &output, false),
            Err(error) => match Self::lookup(host, &pending.operation, &pending.action) {
                Reconciliation::Applied(output) => {
                    self.record_output(&task.id, &pending, &output, true)
                }
                Reconciliation::Unknown(reason) => {
                    self.hold_for_review(&task.id, &pending, &format!("{error}: {reason}"))
                }
                Reconciliation::SafeToRetry
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut) =>
                {
                    self.hold_for_review(
                        &task.id,
                        &pending,
                        &format!("{error}; recheck before retrying"),
                    )
                }
                Reconciliation::SafeToRetry => {
                    Err(format!("{} failed: {error}", pending.action.tool).into())
                }
            },
        }
    }

    fn dispatch(
        &mut self,
        task: &Snapshot,
        action: &Action,
        retry: Option<&str>,
    ) -> Result<Option<String>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (version, state, json): (i64, String, String) = tx.query_row(
            "SELECT version,state,grants FROM tasks WHERE id=?1",
            [&task.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if version != task.version || !matches!(state.as_str(), "accepted" | "running") {
            return Ok(None);
        }
        let grants: Vec<Grant> = serde_json::from_str(&json)?;
        if !grants
            .iter()
            .any(|g| g.tool == action.tool && g.resource == action.resource)
        {
            return Err("action outside host grant".into());
        }
        if let Some(operation) = retry {
            tx.commit()?;
            return Ok(Some(operation.to_owned()));
        }
        let proposal = serde_json::to_string(action)?;
        if tx.execute(
            "UPDATE checkpoints SET proposed_version=?2,proposal=?3
             WHERE task=?1 AND tool=?4 AND released=0",
            params![task.id, version, proposal, action.tool],
        )? == 1
        {
            let reason = format!(
                "paused before dispatch of {}; release the checkpoint to continue",
                action.tool
            );
            tx.execute(
                "UPDATE tasks SET state='waiting',problem=?2 WHERE id=?1",
                params![task.id, reason],
            )?;
            let detail = serde_json::json!({"version": version, "action": action});
            event(&tx, &task.id, "before_dispatch", &detail.to_string())?;
            tx.commit()?;
            return Ok(None);
        }
        let operation = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO actions(operation,task,version,action) VALUES(?1,?2,?3,?4)",
            params![operation, task.id, version, proposal],
        )?;
        tx.execute("UPDATE checkpoints SET proposal=NULL WHERE task=?1 AND released=1 AND proposal IS NOT NULL", [&task.id])?;
        tx.execute("UPDATE tasks SET state='running' WHERE id=?1", [&task.id])?;
        event(
            &tx,
            &task.id,
            "dispatched",
            &serde_json::to_string(&(&operation, action))?,
        )?;
        tx.commit()?;
        Ok(Some(operation))
    }

    fn complete(&mut self, task: &Snapshot, artifact: &str) -> Result<()> {
        if !task.observations.iter().any(|o| o.output == artifact) {
            return Err("completion requires an observed tool receipt".into());
        }
        let tx = self.db.transaction()?;
        if tx.execute(
            "UPDATE tasks SET state='completed',artifact=?2 WHERE id=?1 AND version=?3
                       AND state IN ('accepted','running')",
            params![task.id, artifact, task.version],
        )? == 1
        {
            event(&tx, &task.id, "completed", artifact)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn event(db: &Connection, task: &str, kind: &str, detail: &str) -> Result<()> {
    db.execute("INSERT INTO events(task,sequence,kind,detail) SELECT ?1,COALESCE(MAX(sequence),0)+1,?2,?3 FROM events WHERE task=?1",
        params![task, kind, detail])?;
    Ok(())
}

pub mod sample;
