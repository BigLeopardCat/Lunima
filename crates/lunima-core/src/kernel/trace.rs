//! Persist the authorized event and expose its content-free diagnostic projection.
use super::{
    Kernel,
    storage::{Db, params},
};
use crate::{Result, TaskContext, TraceEvent};

pub(super) fn event(db: &Db, task: &str, kind: &str, detail: &str) -> Result<()> {
    record(db, task, kind, detail, None)
}

pub(super) fn operation_event(
    db: &Db,
    task: &str,
    kind: &str,
    detail: &str,
    operation: &str,
) -> Result<()> {
    record(db, task, kind, detail, Some(operation))
}

fn record(db: &Db, task: &str, kind: &str, detail: &str, operation: Option<&str>) -> Result<()> {
    // Late receipts keep the original operation's goal version. All event writers
    // hold the task write lock, so sequence and metadata commit with the transition.
    db.execute(
        &format!(
            "INSERT INTO events(task,sequence,kind,detail,occurred_at_ms,goal_version,operation)
         SELECT ?1,COALESCE(MAX(sequence),0)+1,?2,?3,{},COALESCE(
           (SELECT version FROM actions WHERE task=?1 AND operation=?4),
           (SELECT version FROM tasks WHERE id=?1)),?4 FROM events WHERE task=?1",
            db.clock_ms_sql()
        ),
        params![task, kind, detail, operation],
    )?;
    if matches!(kind, "accepted" | "steered" | "revised") {
        db.execute(
            "INSERT INTO first_model_calls(task,version) SELECT id,version FROM tasks WHERE id=?1
                    ON CONFLICT(task,version) DO NOTHING",
            params![task],
        )?;
    }
    if matches!(
        kind,
        "agent_received"
            | "conversation_message_received"
            | "agent_replies_received"
            | "follow_up_fired"
            | "input_requested"
            | "action_approval_requested"
            | "finding_published"
    ) {
        db.execute(
            "INSERT INTO inbox_events(task,sequence) SELECT e.task,MAX(e.sequence) FROM events e
             JOIN task_context c ON c.task=e.task WHERE e.task=?1 GROUP BY e.task",
            params![task],
        )?;
    }
    Ok(())
}

impl Kernel {
    /// Read diagnostic metadata by task-local sequence without exporting messages or tool content.
    pub fn trace_in_context(
        &self,
        context: &TaskContext,
        task: &str,
        after: i64,
        limit: i64,
    ) -> Result<Vec<TraceEvent>> {
        self.authorize(context, task)?;
        if after < 0 || !(1..=200).contains(&limit) {
            return Err("trace requires a nonnegative cursor and a limit between 1 and 200".into());
        }
        self.db.all(
            "SELECT task,sequence,kind,occurred_at_ms,goal_version,operation FROM events
                     WHERE task=?1 AND sequence>?2 ORDER BY sequence LIMIT ?3",
            params![task, after, limit],
            |row| {
                Ok(TraceEvent {
                    task: row.get(0)?,
                    sequence: row.get(1)?,
                    kind: row.get(2)?,
                    occurred_at_ms: row.get(3)?,
                    version: row.get(4)?,
                    operation: row.get(5)?,
                })
            },
        )
    }
}
