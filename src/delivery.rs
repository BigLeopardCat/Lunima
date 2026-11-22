use crate::{Action, Grant, Kernel, Result, Snapshot, event};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The model may propose an exact action against a previously observed artifact.
pub struct DeliveryRequest {
    pub artifact: String,
    pub action: Action,
    pub purpose: String,
}

pub(super) fn requirement(db: &Connection, task: &str, version: i64) -> Result<Option<Grant>> {
    Ok(db
        .query_row(
            "SELECT tool,resource FROM delivery_requirements WHERE task=?1 AND version=?2",
            params![task, version],
            |r| {
                Ok(Grant {
                    tool: r.get(0)?,
                    resource: r.get(1)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn set_requirement(
    db: &Connection,
    task: &str,
    version: i64,
    required: Option<&Grant>,
) -> Result<()> {
    if let Some(grant) = required {
        db.execute(
            "INSERT INTO delivery_requirements(task,version,tool,resource) VALUES(?1,?2,?3,?4)",
            params![task, version, grant.tool, grant.resource],
        )?;
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    pub task: String,
    pub version: i64,
    pub artifact: String,
    pub action: Action,
    pub purpose: String,
    pub required: bool,
    pub state: String,
    pub executor: Option<String>,
    pub result: Option<String>,
}

impl Delivery {
    pub(super) fn authorizes(&self, task: &str) -> bool {
        self.state == "approved" && self.executor.as_deref() == Some(task)
    }
}

pub(super) fn get(db: &Connection, task: &str, version: i64) -> Result<Option<Delivery>> {
    let mut query = db.prepare(
        "SELECT d.id,d.task,d.version,d.artifact,d.action,d.purpose,d.required,d.state,d.executor,a.output
         FROM deliveries d LEFT JOIN actions a ON a.operation=d.id
         WHERE (d.task=?1 AND d.version=?2) OR (d.executor=?1 AND d.task<>?1 AND ?2=1)",
    )?;
    let mut rows = query.query(params![task, version])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    Ok(Some(Delivery {
        id: row.get(0)?,
        task: row.get(1)?,
        version: row.get(2)?,
        artifact: row.get(3)?,
        action: serde_json::from_str(&row.get::<_, String>(4)?)?,
        purpose: row.get(5)?,
        required: row.get(6)?,
        state: row.get(7)?,
        executor: row.get(8)?,
        result: row.get(9)?,
    }))
}

impl Kernel {
    pub(super) fn request_delivery(
        &mut self,
        task: &Snapshot,
        request: DeliveryRequest,
    ) -> Result<()> {
        if !task
            .observations
            .iter()
            .any(|o| o.output == request.artifact)
        {
            return Err("delivery requires an observed artifact".into());
        }
        if request.purpose.trim().is_empty() || request.action.resource.trim().is_empty() {
            return Err("delivery requires a purpose and destination".into());
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let required = requirement(&tx, &task.id, task.version)?;
        if required
            .as_ref()
            .is_some_and(|g| g.tool != request.action.tool || g.resource != request.action.resource)
        {
            return Err("delivery does not match the destination in the commission".into());
        }
        let (state, problem) = if required.is_some() {
            ("waiting", Some("请核对内容和目的地，再决定是否交付。"))
        } else {
            ("completed", None)
        };
        if tx.execute(
            "UPDATE tasks SET state=?3,artifact=?4,problem=?5 WHERE id=?1 AND version=?2
                       AND state IN ('accepted','running')",
            params![task.id, task.version, state, request.artifact, problem],
        )? == 0
        {
            return Ok(());
        }
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO deliveries(id,task,version,artifact,action,purpose,required,state)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,'pending')",
            params![
                id,
                task.id,
                task.version,
                request.artifact,
                serde_json::to_string(&request.action)?,
                request.purpose,
                required.is_some()
            ],
        )?;
        if required.is_none() {
            event(&tx, &task.id, "completed", &request.artifact)?;
        }
        event(&tx, &task.id, "delivery_requested", &id)?;
        tx.commit()?;
        Ok(())
    }
}

/// The workspace session authenticates a single local owner. The caller can
/// name a request, but cannot replace any of its parameters when deciding.
pub(super) fn decide(
    tx: &Transaction<'_>,
    task: &str,
    version: i64,
    id: &str,
    allow: bool,
) -> Result<String> {
    let proposal = get(tx, task, version)?
        .filter(|d| d.id == id && d.task == task && d.state == "pending")
        .ok_or("no matching pending delivery request")?;
    let state: String =
        tx.query_row("SELECT state FROM tasks WHERE id=?1", [task], |r| r.get(0))?;
    let expected = if proposal.required {
        "waiting"
    } else {
        "completed"
    };
    if state != expected {
        return Err("task can no longer accept this delivery decision".into());
    }
    let mut owner_state = state;
    let mut executor = None;
    if allow && proposal.required {
        owner_state = "running".into();
        tx.execute(
            "UPDATE tasks SET state='running',problem=NULL WHERE id=?1",
            [task],
        )?;
        executor = Some(task.to_owned());
    } else if allow {
        // The private commission already succeeded. Its optional follow-up gets
        // its own lifecycle and never changes the original completion receipt.
        let child = Uuid::new_v4().to_string();
        let command = Uuid::new_v4().to_string();
        let submission = serde_json::to_string(&(&proposal.purpose, Vec::<crate::Grant>::new()))?;
        tx.execute(
            "INSERT INTO tasks(id,command,submission,goal,grants,state)
                    VALUES(?1,?2,?3,?4,'[]','accepted')",
            params![child, command, submission, proposal.purpose],
        )?;
        event(tx, &child, "accepted", &proposal.purpose)?;
        event(tx, &child, "delivery_parent", task)?;
        executor = Some(child);
    } else if proposal.required {
        tx.execute(
            "UPDATE tasks SET problem='已保留私稿。请修改交付要求，或取消这项委托。' WHERE id=?1",
            [task],
        )?;
    }
    tx.execute(
        "UPDATE deliveries SET state=?2,actor='workspace-owner',executor=?3 WHERE id=?1",
        params![id, if allow { "approved" } else { "declined" }, executor],
    )?;
    Ok(owner_state)
}

pub(super) fn invalidate(tx: &Transaction<'_>, task: &str, version: i64) -> Result<bool> {
    let old = get(tx, task, version)?;
    if let Some(d) = old {
        tx.execute(
            "UPDATE deliveries SET state='withdrawn' WHERE id=?1",
            [&d.id],
        )?;
        return Ok(d.required && matches!(d.state.as_str(), "pending" | "declined"));
    }
    Ok(false)
}
