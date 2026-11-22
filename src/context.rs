use crate::{
    Control, ControlReceipt, Event, Grant, Kernel, Result, Snapshot, TaskOptions,
    storage::{Db, params},
};
use serde::{Deserialize, Serialize};

/// Identity and routing supplied by the embedding host after authentication.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskContext {
    pub tenant: String,
    pub subject: String,
    pub conversation: String,
    pub agent: String,
}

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
