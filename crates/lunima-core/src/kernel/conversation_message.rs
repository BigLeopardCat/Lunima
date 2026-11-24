use super::{Kernel, context, event, insert_task, storage::params};
use crate::{Action, CommandError, Result, TaskContext, TaskOptions};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    destination: String,
    text: String,
}

impl Kernel {
    /// Commit one visible inbound turn for the exact operation approved by the sending host.
    /// The recipient never schedules a model call for this turn.
    pub fn send_conversation_message(
        &mut self,
        ctx: &TaskContext,
        task: &str,
        version: i64,
        operation: &str,
        destination: &str,
        text: &str,
    ) -> Result<String> {
        if destination.trim().is_empty()
            || destination == ctx.conversation
            || text.trim().is_empty()
            || text.len() > 32768
            || text.contains('\0')
        {
            return Err("invalid conversation message".into());
        }
        let tx = self.db.write(Some(task), None)?;
        if context::get(&tx, task)?.as_ref() != Some(ctx) {
            return Err(CommandError::NotFound.into());
        }
        let (raw, active): (String, i64) = tx.optional(
            "SELECT a.action,CASE WHEN a.output IS NULL AND t.version=a.version AND t.state='running'
             THEN 1 ELSE 0 END FROM actions a JOIN tasks t ON t.id=a.task
             WHERE a.operation=?1 AND a.task=?2 AND a.version=?3",
            params![operation, task, version], |r| Ok((r.get(0)?,r.get(1)?))
        )?.ok_or(CommandError::NotFound)?;
        let action: Action = serde_json::from_str(&raw)?;
        if action.tool != "conversation.send" || action.resource != "owner-directed" {
            return Err(CommandError::NotFound.into());
        }
        let message: Message = serde_json::from_str(&action.input)?;
        if message.destination != destination || message.text != text {
            return Err(
                CommandError::Conflict("message differs from dispatched action".into()).into(),
            );
        }
        if let Some(id) = tx.optional(
            "SELECT turn FROM conversation_messages WHERE operation=?1 AND source_task=?2",
            params![operation, task],
            |r| r.get(0),
        )? {
            return Ok(id);
        }
        if active == 0 {
            return Err(
                CommandError::Conflict("message operation is no longer current".into()).into(),
            );
        }
        if tx.exists("SELECT 1 FROM agent_requests WHERE child=?1 UNION ALL SELECT 1 FROM follow_ups WHERE task=?1
             UNION ALL SELECT 1 FROM conversation_messages WHERE turn=?1
             UNION ALL SELECT 1 FROM deliveries WHERE executor=?1 AND task<>?1", params![task])?
            || !tx.exists("SELECT 1 FROM task_context c LEFT JOIN background_checks b ON b.task=c.task
             WHERE c.tenant=?1 AND c.subject=?2 AND c.agent=?3 AND c.conversation=?4 AND (b.task IS NULL OR b.published=1)",
                params![ctx.tenant,ctx.subject,ctx.agent,destination])? {
            return Err(CommandError::NotFound.into());
        }
        let target = TaskContext {
            conversation: destination.to_owned(),
            ..ctx.clone()
        };
        let id = insert_task(
            &tx,
            &format!("conversation-message/{operation}"),
            text,
            &[],
            Some(&target),
            TaskOptions::default(),
        )?;
        tx.execute(
            "UPDATE tasks SET state='completed' WHERE id=?1",
            params![id],
        )?;
        tx.execute(
            &format!(
                "INSERT INTO conversation_messages(turn,source_task,operation,received_at_ms)
                VALUES(?1,?2,?3,{})",
                tx.clock_ms_sql()
            ),
            params![id, task, operation],
        )?;
        event(&tx, &id, "conversation_message_received", task)?;
        event(&tx, task, "conversation_message_sent", &id)?;
        tx.commit()?;
        Ok(id)
    }

    /// Look up a committed delivery without sending it again during recovery.
    pub fn conversation_message_receipt(
        &self,
        ctx: &TaskContext,
        task: &str,
        operation: &str,
    ) -> Result<Option<String>> {
        self.db.one(
            "SELECT m.turn FROM task_context c LEFT JOIN conversation_messages m
             ON m.source_task=c.task AND m.operation=?2 WHERE c.task=?1 AND c.tenant=?3
             AND c.subject=?4 AND c.conversation=?5 AND c.agent=?6",
            params![
                task,
                operation,
                ctx.tenant,
                ctx.subject,
                ctx.conversation,
                ctx.agent
            ],
            |r| r.get(0),
        )
    }
}
