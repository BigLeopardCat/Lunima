use super::{
    Kernel,
    storage::{Db, params},
};
use crate::{
    Control, ControlReceipt, ConversationPage, ConversationTurn, Event, Grant, Result, Snapshot,
    TaskContext, TaskOptions,
};

// Both host history APIs use the same visibility rules for private research and published findings.
const VISIBLE_TURNS: &str = "FROM task_context c JOIN tasks t ON t.id=c.task
    LEFT JOIN follow_ups f ON f.task=t.id LEFT JOIN agent_requests a ON a.child=t.id
    LEFT JOIN background_checks b ON b.task=t.id
    LEFT JOIN conversation_messages m ON m.turn=t.id
    LEFT JOIN task_context sender ON sender.task=m.source_task AND sender.tenant=c.tenant
        AND sender.subject=c.subject AND sender.agent=c.agent
    WHERE c.tenant=?1 AND c.subject=?2 AND c.conversation=?3 AND c.agent=?4
    AND (b.task IS NULL OR b.published=1)";
const TURN_ORIGIN: &str = "CASE WHEN b.published=1 THEN 'finding'
    WHEN m.turn IS NOT NULL THEN 'message'
    WHEN f.task IS NOT NULL THEN 'follow_up' WHEN a.child IS NOT NULL THEN 'agent' ELSE 'user' END";

fn opening_title(title: String, original: Option<String>) -> Result<String> {
    if let Some(submission) = original {
        let (goal, _): (String, serde::de::IgnoredAny) = serde_json::from_str(&submission)?;
        return Ok(goal.chars().take(80).collect());
    }
    Ok(title)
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
    /// List conversation metadata for a trusted host. A host controls which entries
    /// reach a model. Listing never grants history access or authorizes delegation.
    pub fn conversation_directory(
        &self,
        ctx: &TaskContext,
        before: Option<&str>,
        limit: usize,
    ) -> Result<crate::ConversationDirectory> {
        if !(1..=100).contains(&limit) || before == Some("") {
            return Err("invalid conversation directory bounds".into());
        }
        let mut rows = self.db.all(
            "WITH rooms AS (
               SELECT c.conversation, MIN(t.rowid) AS created,
                 MIN(CASE WHEN b.task IS NULL OR b.published=1 THEN t.rowid END) AS opening,
                 MAX(CASE WHEN b.task IS NULL OR b.published=1 THEN t.rowid END) AS latest
               FROM task_context c JOIN tasks t ON t.id=c.task
               LEFT JOIN background_checks b ON b.task=t.id
               WHERE c.tenant=?1 AND c.subject=?2 AND c.agent=?3 GROUP BY c.conversation
             ), page AS (SELECT * FROM rooms WHERE opening IS NOT NULL AND
               (?4='' OR created < (SELECT created FROM rooms WHERE conversation=?4 AND opening IS NOT NULL))
               ORDER BY created DESC LIMIT ?5) SELECT page.conversation,
               SUBSTR(CASE WHEN b.published=1 THEN first.artifact ELSE first.goal END,1,80),last.state,
               CASE WHEN b.task IS NULL AND EXISTS(SELECT 1 FROM task_steering s WHERE s.task=first.id) THEN first.submission END
               FROM page JOIN tasks first ON first.rowid=page.opening JOIN tasks last ON last.rowid=page.latest
               LEFT JOIN background_checks b ON b.task=first.id ORDER BY page.created DESC",
            params![ctx.tenant, ctx.subject, ctx.agent, before.unwrap_or_default(), limit as i64 + 1],
            |r| Ok(crate::ConversationSummary {
                conversation: r.get(0)?, title: opening_title(r.get(1)?, r.get(3)?)?, state: r.get(2)?,
            }),
        )?;
        let next_before = (rows.len() > limit).then(|| rows[limit - 1].conversation.clone());
        rows.truncate(limit);
        Ok(crate::ConversationDirectory {
            conversations: rows,
            next_before,
        })
    }

    /// Publish a partial response for the current dispatched action. Partial text is never a completion receipt.
    pub fn report_progress(
        &mut self,
        ctx: &TaskContext,
        task: &str,
        version: i64,
        operation: &str,
        text: &str,
    ) -> Result<bool> {
        self.authorize(ctx, task)?;
        if text.len() > 64_000 {
            return Err("progress exceeds 64,000 bytes".into());
        }
        let tx = self.db.write(Some(task), None)?;
        if !tx.exists("SELECT 1 FROM tasks t JOIN actions a ON a.task=t.id AND a.version=t.version
            WHERE t.id=?1 AND t.version=?2 AND t.state='running' AND a.operation=?3 AND a.output IS NULL",params![task,version,operation])? {return Ok(false);}
        tx.execute(
            "INSERT INTO task_progress(task,version,text) VALUES(?1,?2,?3)
            ON CONFLICT(task) DO UPDATE SET version=excluded.version,text=excluded.text",
            params![task, version, text],
        )?;
        super::operation_event(&tx, task, "progress", &text.len().to_string(), operation)?;
        tx.commit()?;
        Ok(true)
    }
    /// Host-facing inbox for an authenticated principal across their conversations.
    pub fn inbox_for_subject(
        &self,
        tenant: &str,
        subject: &str,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<crate::InboxEvent>> {
        self.db.all("SELECT i.rowid,i.task,i.sequence,c.conversation,c.agent,e.kind,CASE WHEN e.kind='finding_published' THEN t.artifact ELSE t.goal END,i.seen
          FROM inbox_events i JOIN task_context c ON c.task=i.task JOIN events e ON e.task=i.task AND e.sequence=i.sequence
          JOIN tasks t ON t.id=i.task WHERE c.tenant=?1 AND c.subject=?2 AND i.rowid<?3 ORDER BY i.rowid DESC LIMIT ?4",
          params![tenant,subject,before.unwrap_or(i64::MAX),limit.clamp(1,200)], |r|Ok(crate::InboxEvent{cursor:r.get(0)?,task:r.get(1)?,sequence:r.get(2)?,
          conversation:r.get(3)?,agent:r.get(4)?,kind:r.get(5)?,subject:r.get(6)?,read:r.get::<i64>(7)?!=0}))
    }
    pub fn read_notification(&mut self, ctx: &TaskContext, id: &str, sequence: i64) -> Result<()> {
        self.authorize(ctx, id)?;
        let tx = self.db.write(Some(id), None)?;
        if tx.execute(
            "UPDATE inbox_events SET seen=1 WHERE task=?1 AND sequence=?2 AND seen=0",
            params![id, sequence],
        )? != 0
        {
            super::event(&tx, id, "notification_read", &sequence.to_string())?;
        }
        tx.commit()
    }

    pub fn submit_in_context(
        &mut self,
        context: &TaskContext,
        command: &str,
        goal: &str,
        grants: &[Grant],
    ) -> Result<String> {
        self.submit_with_options_in_context(context, command, goal, grants, TaskOptions::default())
    }

    /// Recover the ID of a previously committed submission without admitting new work.
    pub fn submitted_task_in_context(
        &self,
        context: &TaskContext,
        command: &str,
    ) -> Result<Option<String>> {
        self.db.optional(
            "SELECT t.id FROM tasks t JOIN task_context c ON c.task=t.id WHERE t.command=?1
             AND c.tenant=?2 AND c.subject=?3 AND c.conversation=?4 AND c.agent=?5",
            params![
                context.command(command)?,
                context.tenant,
                context.subject,
                context.conversation,
                context.agent
            ],
            |row| row.get(0),
        )
    }

    pub fn submit_with_options_in_context(
        &mut self,
        context: &TaskContext,
        command: &str,
        goal: &str,
        grants: &[Grant],
        options: TaskOptions<'_>,
    ) -> Result<String> {
        self.submit_limited_in_context(
            context,
            command,
            goal,
            grants,
            options,
            &crate::ExecutionLimits::default(),
        )
    }

    pub fn submit_limited_in_context(
        &mut self,
        context: &TaskContext,
        command: &str,
        goal: &str,
        grants: &[Grant],
        options: TaskOptions<'_>,
        limits: &crate::ExecutionLimits,
    ) -> Result<String> {
        self.submit_task(
            &context.command(command)?,
            goal,
            grants,
            Some(context),
            options,
            limits,
        )
    }

    pub(super) fn authorize(&self, context: &TaskContext, id: &str) -> Result<()> {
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
    /// The same opening subject a host can present in a conversation picker.
    pub fn conversation_subject(&self, ctx: &TaskContext) -> Result<Option<String>> {
        self.db.optional("SELECT SUBSTR(CASE WHEN b.published=1 THEN t.artifact ELSE t.goal END,1,80),
            CASE WHEN b.task IS NULL AND EXISTS (SELECT 1 FROM task_steering s WHERE s.task=t.id) THEN t.submission END FROM tasks t
            JOIN task_context c ON c.task=t.id LEFT JOIN background_checks b ON b.task=t.id
            WHERE c.tenant=?1 AND c.subject=?2 AND c.conversation=?3 AND c.agent=?4
            AND (b.task IS NULL OR b.published=1) ORDER BY t.rowid LIMIT 1",
            params![ctx.tenant,ctx.subject,ctx.conversation,ctx.agent], |r| opening_title(r.get(0)?, r.get(1)?))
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
            &format!("SELECT t.id,CASE WHEN b.published=1 THEN '' ELSE t.goal END,t.state,t.artifact,t.problem,t.grants,
               {TURN_ORIGIN}, CASE WHEN b.task IS NULL AND EXISTS (SELECT 1 FROM task_steering s WHERE s.task=t.id)
               THEN t.submission END,t.version,sender.conversation,m.received_at_ms {VISIBLE_TURNS}
               AND t.rowid<=(SELECT rowid FROM tasks WHERE id=?5) ORDER BY t.rowid DESC LIMIT ?6"),
            params![ctx.tenant, ctx.subject, ctx.conversation, ctx.agent, through, limit.clamp(1,100)],
            |r| {
                let id:String=r.get(0)?;
                let (original_goal,steering)=match r.get::<Option<String>>(7)? {
                    Some(value) => {
                        let (goal,_):(String,serde::de::IgnoredAny)=serde_json::from_str(&value)?;
                        (Some(goal),super::steering::history(&self.db,&id,r.get(8)?)?)
                    }
                    None => (None,Vec::new()),
                };
                Ok(crate::ContextEntry { id, goal:r.get(1)?, state:r.get(2)?, artifact:r.get(3)?,
                    problem:r.get(4)?, grants:serde_json::from_str(&r.get::<String>(5)?)?, origin:r.get(6)?,original_goal,steering,
                    source_conversation:r.get(9)?,received_at_ms:r.get(10)? })
            },
        )?;
        rows.reverse();
        Ok(rows)
    }

    /// Restore visible turns for an authenticated host. A cursor belongs to this exact context.
    pub fn conversation_history(
        &mut self,
        ctx: &TaskContext,
        before: Option<&str>,
        limit: usize,
    ) -> Result<ConversationPage> {
        if !(1..=100).contains(&limit) {
            return Err("history limit must be between 1 and 100".into());
        }
        let tx = self.db.read()?;
        let upper = match before {
            Some(id) => tx.one(
                &format!("SELECT t.rowid {VISIBLE_TURNS} AND t.id=?5"),
                params![ctx.tenant, ctx.subject, ctx.conversation, ctx.agent, id],
                |row| row.get::<i64>(0),
            )?,
            None => i64::MAX,
        };
        let mut turns = tx.all(
            &format!(
                "SELECT t.id,t.version,t.state,{TURN_ORIGIN},
                CASE WHEN b.task IS NULL THEN t.goal END,t.artifact,sender.conversation,m.received_at_ms {VISIBLE_TURNS}
                AND t.rowid<?5 ORDER BY t.rowid DESC LIMIT ?6"
            ),
            params![
                ctx.tenant,
                ctx.subject,
                ctx.conversation,
                ctx.agent,
                upper,
                limit as i64 + 1
            ],
            |row| {
                Ok(ConversationTurn {
                    id: row.get(0)?,
                    version: row.get(1)?,
                    state: row.get(2)?,
                    origin: row.get(3)?,
                    goal: row.get(4)?,
                    artifact: row.get(5)?,
                    source_conversation: row.get(6)?,
                    received_at_ms: row.get(7)?,
                })
            },
        )?;
        tx.commit()?;
        let next_before = if turns.len() > limit {
            turns.truncate(limit);
            turns.last().map(|turn| turn.id.clone())
        } else {
            None
        };
        turns.reverse();
        Ok(ConversationPage { turns, next_before })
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
        self.apply_control(
            id,
            &context.command(command)?,
            command,
            version,
            change,
            Some(&context.subject),
        )
    }
}
