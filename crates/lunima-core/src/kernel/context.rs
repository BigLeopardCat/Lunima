use super::{
    Kernel,
    storage::{Db, params},
};
use crate::{Control, ControlReceipt, Event, Grant, Result, Snapshot, TaskContext, TaskOptions};

pub(super) fn get(db: &Db, id: &str) -> Result<Option<TaskContext>> {
    db.optional(
        "SELECT tenant,subject,conversation,agent FROM task_context WHERE task=?1",
        params![id],
        |r| {
            Ok(TaskContext {
                tenant: r.get(0)?,
                subject: r.get(1)?,
                conversation: r.get(2)?,
                agent: r.get(3)?,
            })
        },
    )
}

impl TaskContext {
    fn command(&self, id: &str) -> Result<String> {
        if [
            self.tenant.as_str(),
            &self.subject,
            &self.conversation,
            &self.agent,
            id,
        ]
        .iter()
        .any(|v| v.trim().is_empty())
        {
            return Err("context and command must not be empty".into());
        }
        Ok(serde_json::to_string(&(self, id))?)
    }
}

impl Kernel {
    pub fn submit_in_context(
        &mut self,
        context: &TaskContext,
        command: &str,
        goal: &str,
        grants: &[Grant],
    ) -> Result<String> {
        self.submit_with_options_in_context(context, command, goal, grants, TaskOptions::default())
    }

    pub fn submit_with_options_in_context(
        &mut self,
        context: &TaskContext,
        command: &str,
        goal: &str,
        grants: &[Grant],
        options: TaskOptions<'_>,
    ) -> Result<String> {
        self.submit_task(
            &context.command(command)?,
            goal,
            grants,
            Some(context),
            options,
        )
    }

    fn authorize(&self, context: &TaskContext, id: &str) -> Result<()> {
        if get(&self.db, id)?.as_ref() == Some(context) {
            Ok(())
        } else {
            Err(crate::CommandError::NotFound.into())
        }
    }

    pub fn snapshot_in_context(&mut self, context: &TaskContext, id: &str) -> Result<Snapshot> {
        self.authorize(context, id)?;
        self.snapshot(id)
    }
    /// Read a bounded history through an authorized task, oldest first.
    pub fn history_in_context(
        &self,
        ctx: &TaskContext,
        through: &str,
        limit: i64,
    ) -> Result<Vec<crate::ContextEntry>> {
        self.authorize(ctx, through)?;
        let mut rows = self.db.all(
            "SELECT t.id,t.goal,t.state,t.artifact,t.problem,t.grants FROM task_context c JOIN tasks t ON t.id=c.task
             WHERE c.tenant=?1 AND c.subject=?2 AND c.conversation=?3 AND c.agent=?4
               AND t.rowid<=(SELECT rowid FROM tasks WHERE id=?5) ORDER BY t.rowid DESC LIMIT ?6",
            params![ctx.tenant, ctx.subject, ctx.conversation, ctx.agent, through, limit.clamp(1,100)],
            |r| Ok(crate::ContextEntry { id:r.get(0)?, goal:r.get(1)?, state:r.get(2)?, artifact:r.get(3)?,
                problem:r.get(4)?, grants:serde_json::from_str(&r.get::<String>(5)?)? }),
        )?;
        rows.reverse();
        Ok(rows)
    }
    pub fn event_page_in_context(
        &self,
        context: &TaskContext,
        id: &str,
        after: i64,
        limit: i64,
    ) -> Result<Vec<Event>> {
        self.authorize(context, id)?;
        self.db.all(
            "SELECT sequence,kind,detail FROM events WHERE task=?1 AND sequence>?2 ORDER BY sequence LIMIT ?3",
            params![id, after, limit.clamp(1,200)], Event::from_row,
        )
    }

    pub fn control_in_context(
        &mut self,
        context: &TaskContext,
        id: &str,
        command: &str,
        version: i64,
        change: Control,
    ) -> Result<ControlReceipt> {
        self.authorize(context, id)?;
        self.apply_control(id, &context.command(command)?, command, version, change)
    }
}
