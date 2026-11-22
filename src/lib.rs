//! Persistent task execution. Domain-specific decisions belong to the model/host.
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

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

/// A host must reconcile retries by operation ID; this prototype only supports
/// hosts for which re-executing the identical operation is safe.
pub trait Host {
    fn execute(&self, operation: &str, action: &Action) -> Result<String>;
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
                version INTEGER NOT NULL, action TEXT NOT NULL, output TEXT);",
        )?;
        Ok(Self { db })
    }

    pub fn submit(&mut self, command: &str, goal: &str, grants: &[Grant]) -> Result<String> {
        if command.is_empty() || goal.is_empty() {
            return Err("command and goal must not be empty".into());
        }
        let submission = serde_json::to_string(&(goal, grants))?;
        let tx = self.db.transaction()?;
        let previous: Option<(String, String)> = tx
            .query_row(
                "SELECT id,submission FROM tasks WHERE command=?1",
                [command],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((id, original)) = previous {
            if original != submission {
                return Err("command ID conflict: original submission preserved".into());
            }
            return Ok(id);
        }
        let id = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO tasks(id,command,submission,goal,grants,state) VALUES(?1,?2,?3,?4,?5,'accepted')",
            params![id, command, submission, goal, serde_json::to_string(grants)?])?;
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
                })
            },
        )?;
        let observations: String =
            tx.query_row("SELECT observations FROM tasks WHERE id=?1", [id], |r| {
                r.get(0)
            })?;
        task.observations = serde_json::from_str(&observations)?;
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
        if let Err(error) = self.advance(&id, model, host) {
            let tx = self.db.transaction()?;
            tx.execute(
                "UPDATE tasks SET state='failed',problem=?2 WHERE id=?1",
                params![id, error.to_string()],
            )?;
            event(&tx, &id, "failed", &error.to_string())?;
            tx.commit()?;
        }
        Ok(true)
    }

    fn advance(&mut self, id: &str, model: &impl Model, host: &impl Host) -> Result<()> {
        let mut task = self.snapshot(id)?;
        let pending: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT operation,action FROM actions WHERE task=?1 AND output IS NULL",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (operation, action) = if let Some((operation, json)) = pending {
            (operation, serde_json::from_str::<Action>(&json)?)
        } else {
            match model.next(&task)? {
                Decision::Complete(artifact) => {
                    if !task.observations.iter().any(|o| o.output == artifact) {
                        return Err("completion requires an observed tool receipt".into());
                    }
                    let tx = self.db.transaction()?;
                    tx.execute(
                        "UPDATE tasks SET state='completed',artifact=?2 WHERE id=?1",
                        params![id, artifact],
                    )?;
                    event(&tx, id, "completed", &artifact)?;
                    tx.commit()?;
                    return Ok(());
                }
                Decision::Act(action) => {
                    let operation = Uuid::new_v4().to_string();
                    let tx = self.db.transaction()?;
                    let (version, state, json): (i64, String, String) = tx.query_row(
                        "SELECT version,state,grants FROM tasks WHERE id=?1",
                        [id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )?;
                    let grants: Vec<Grant> = serde_json::from_str(&json)?;
                    if version != task.version || !["accepted", "running"].contains(&state.as_str())
                    {
                        return Err("stale action".into());
                    }
                    if !grants
                        .iter()
                        .any(|g| g.tool == action.tool && g.resource == action.resource)
                    {
                        return Err("action outside host grant".into());
                    }
                    tx.execute(
                        "INSERT INTO actions(operation,task,version,action) VALUES(?1,?2,?3,?4)",
                        params![operation, id, version, serde_json::to_string(&action)?],
                    )?;
                    tx.execute("UPDATE tasks SET state='running' WHERE id=?1", [id])?;
                    event(
                        &tx,
                        id,
                        "dispatched",
                        &serde_json::to_string(&(operation.clone(), &action))?,
                    )?;
                    tx.commit()?;
                    (operation, action)
                }
            }
        };
        // External execution is outside the transaction. A crash here leaves a
        // durable operation ID that the idempotent sample host can reconcile.
        let output = host.execute(&operation, &action)?;
        task.observations.push(Observation {
            action,
            output: output.clone(),
        });
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE actions SET output=?2 WHERE operation=?1",
            params![operation, output],
        )?;
        tx.execute(
            "UPDATE tasks SET observations=?2 WHERE id=?1",
            params![id, serde_json::to_string(&task.observations)?],
        )?;
        event(
            &tx,
            id,
            "observed",
            &serde_json::to_string(&(operation, output))?,
        )?;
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
