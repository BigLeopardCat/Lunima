use super::{
    Kernel, context, event, insert_task,
    storage::{Db, params},
};
use crate::{Action, CommandError, Grant, Result, TaskContext, TaskOptions, ToolCall};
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
        let call = ToolCall {
            context: Some(ctx),
            task,
            version,
            operation,
        };
        self.deliver_message(&call, destination, text, &[], false)
    }

    /// Deliver the dispatched message and admit a recipient turn with the host's scoped grants.
    /// A return is a separate dispatched operation tied to the original sender.
    pub fn admit_conversation_message(
        &mut self,
        call: &ToolCall<'_>,
        destination: &str,
        text: &str,
        recipient_grants: &[Grant],
    ) -> Result<String> {
        self.deliver_message(call, destination, text, recipient_grants, false)
    }

    /// Deliver a response to its original sending conversation. The return turn is passive.
    pub fn return_conversation_reply(
        &mut self,
        call: &ToolCall<'_>,
        destination: &str,
        text: &str,
    ) -> Result<String> {
        self.deliver_message(call, destination, text, &[], true)
    }

    fn deliver_message(
        &mut self,
        call: &ToolCall<'_>,
        destination: &str,
        text: &str,
        grants: &[Grant],
        returning: bool,
    ) -> Result<String> {
        let ctx = call.context.ok_or(CommandError::NotFound)?;
        let (task, version, operation) = (call.task, call.version, call.operation);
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
        let (tool, resource) = if returning {
            ("conversation.reply", destination)
        } else {
            ("conversation.send", "owner-directed")
        };
        if action.tool != tool || action.resource != resource {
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
        if returning {
            let sender: String = tx.one(
                "SELECT source_task FROM conversation_messages WHERE turn=?1",
                params![task],
                |r| r.get(0),
            )?;
            tx.lock_task(&sender)?;
        }
        if returning && (version != 1 || !reply_route(&tx, ctx, task, destination)?) {
            return Err(CommandError::Conflict(
                "conversation reply is no longer authorized".into(),
            )
            .into());
        }
        if (!returning && tx.exists("SELECT 1 FROM agent_requests WHERE child=?1 UNION ALL SELECT 1 FROM follow_ups WHERE task=?1
             UNION ALL SELECT 1 FROM background_checks WHERE task=?1
             UNION ALL SELECT 1 FROM conversation_messages WHERE turn=?1
             UNION ALL SELECT 1 FROM deliveries WHERE executor=?1 AND task<>?1", params![task])?)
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
            grants,
            Some(&target),
            TaskOptions::default(),
        )?;
        if grants.is_empty() {
            tx.execute(
                "UPDATE tasks SET state='completed' WHERE id=?1",
                params![id],
            )?;
        }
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

    /// Check the correlated route before requesting a response from the recipient.
    /// Delivery checks the same route again under the participating tasks' locks.
    pub fn conversation_reply_authorized(
        &self,
        ctx: &TaskContext,
        task: &str,
        destination: &str,
    ) -> Result<bool> {
        self.authorize(ctx, task)?;
        reply_route(&self.db, ctx, task, destination)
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

fn reply_route(db: &Db, ctx: &TaskContext, task: &str, destination: &str) -> Result<bool> {
    db.exists(
        "SELECT 1 FROM conversation_messages m JOIN tasks recipient ON recipient.id=m.turn
         JOIN task_context sender ON sender.task=m.source_task
         JOIN tasks s ON s.id=sender.task JOIN actions original ON original.operation=m.operation AND original.task=s.id
         WHERE m.turn=?1 AND sender.tenant=?2 AND sender.subject=?3 AND sender.agent=?4 AND sender.conversation=?5
         AND recipient.version=1 AND recipient.state IN ('accepted','running')
         AND s.version=original.version AND s.state IN ('accepted','running','completed')
         AND NOT EXISTS(SELECT 1 FROM conversation_messages earlier WHERE earlier.turn=m.source_task)
         AND NOT EXISTS(SELECT 1 FROM conversation_messages sent WHERE sent.source_task=m.turn)",
        params![task,ctx.tenant,ctx.subject,ctx.agent,destination])
}
