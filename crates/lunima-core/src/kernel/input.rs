use super::{
    Kernel, event,
    storage::{Db, Transaction, params},
};
use crate::{CommandError, InputRequest, Result, Snapshot};
use uuid::Uuid;

pub(super) fn list(db: &Db, task: &str, version: i64) -> Result<Vec<InputRequest>> {
    db.all(
        "SELECT id,question,state,reply FROM input_requests WHERE task=?1 AND version=?2 ORDER BY rowid",
        params![task, version],
        |row| Ok(InputRequest {
            id: row.get(0)?,
            question: row.get(1)?,
            state: row.get(2)?,
            reply: row.get(3)?,
        }),
    )
}

impl Kernel {
    pub(super) fn request_input(&mut self, task: &Snapshot, question: &str) -> Result<()> {
        if question.trim().is_empty() {
            return Err("input request needs a question".into());
        }
        let tx = self.db.write(Some(&task.id), None)?;
        if tx.execute(
            "UPDATE tasks SET state='waiting',problem=?3
             WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![task.id, task.version, question],
        )? == 0
        {
            return Ok(());
        }
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO input_requests(id,task,version,question,state) VALUES(?1,?2,?3,?4,'pending')",
            params![id, task.id, task.version, question],
        )?;
        let detail =
            serde_json::json!({"request": id, "version": task.version, "question": question});
        event(&tx, &task.id, "input_requested", &detail.to_string())?;
        tx.commit()
    }
}

pub(super) fn reply(
    tx: &Transaction<'_>,
    task: &str,
    version: i64,
    request: &str,
    text: &str,
) -> Result<()> {
    if text.trim().is_empty() {
        return Err("reply must not be empty".into());
    }
    if tx.execute(
        "UPDATE input_requests SET state='answered',reply=?4
         WHERE id=?1 AND task=?2 AND version=?3 AND state='pending'",
        params![request, task, version, text],
    )? != 1
    {
        return Err(CommandError::Conflict("no matching open input request".into()).into());
    }
    tx.execute(
        "UPDATE tasks SET state='running',problem=NULL WHERE id=?1",
        params![task],
    )?;
    Ok(())
}

pub(super) fn withdraw(tx: &Transaction<'_>, task: &str, version: i64) -> Result<bool> {
    Ok(tx.execute(
        "UPDATE input_requests SET state='withdrawn' WHERE task=?1 AND version=?2 AND state='pending'",
        params![task, version],
    )? != 0)
}
