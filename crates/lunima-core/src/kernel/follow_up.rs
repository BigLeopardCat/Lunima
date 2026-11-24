use super::{
    Kernel, event, insert_task,
    storage::{Db, Row, params},
};
use crate::{CommandError, FollowUp, FollowUpState, Grant, Result, TaskContext, TaskOptions};
use uuid::Uuid;

// A fixed tuple encoding keeps the persisted identity unambiguous, even when a host
// uses punctuation inside an ID or TaskContext gains unrelated fields in the future.
pub(super) fn event_key(ctx: &TaskContext, source: &str, event_id: &str) -> Result<String> {
    let parts = [
        ctx.tenant.as_str(),
        &ctx.subject,
        &ctx.conversation,
        &ctx.agent,
        source,
        event_id,
    ];
    // The context will also be inserted into SQL TEXT columns when the timer fires.
    if parts
        .iter()
        .any(|part| part.trim().is_empty() || part.contains('\0'))
    {
        return Err("follow-up identity components must be nonempty text without NUL".into());
    }
    Ok(serde_json::to_string(&parts)?)
}

fn state(row: &Row) -> Result<FollowUpState> {
    match row.get::<String>(0)?.as_str() {
        "scheduled" => Ok(FollowUpState::Scheduled),
        "cancelled" => Ok(FollowUpState::Cancelled),
        "fired" => Ok(FollowUpState::Fired { task: row.get(1)? }),
        _ => Err("invalid stored follow-up state".into()),
    }
}

struct Stored {
    state: FollowUpState,
    due_at_ms: i64,
    goal: String,
    grants: Vec<Grant>,
}

fn load(db: &Db, key: &str) -> Result<Option<Stored>> {
    db.optional(
        "SELECT state,task,due_at_ms,goal,grants FROM follow_ups WHERE event_key=?1",
        params![key],
        |row| {
            Ok(Stored {
                state: state(row)?,
                due_at_ms: row.get(2)?,
                goal: row.get(3)?,
                grants: serde_json::from_str(&row.get::<String>(4)?)?,
            })
        },
    )
}

pub(super) fn receipt(db: &Db, key: &str) -> Result<FollowUpState> {
    db.one(
        "SELECT state,task FROM follow_ups WHERE event_key=?1",
        params![key],
        state,
    )
}

impl Kernel {
    pub fn pending_follow_ups_for_subject(
        &self,
        tenant: &str,
        subject: &str,
        limit: i64,
    ) -> Result<Vec<crate::ScheduledFollowUp>> {
        let members = serde_json::to_string(&[tenant, subject])?;
        let prefix = format!("{},", &members[..members.len() - 1]);
        self.db.all("SELECT event_key,due_at_ms,goal FROM follow_ups WHERE state='scheduled'
            AND NOT EXISTS (SELECT 1 FROM background_checks b WHERE b.event_key=follow_ups.event_key)
            AND substr(event_key,1,length(CAST(?1 AS TEXT)))=?1 ORDER BY due_at_ms,event_key LIMIT ?2",params![prefix,limit.clamp(1,200)],|row|{
            let key:String=row.get(0)?;
            let [_,_,conversation,agent,source,event_id]:[String;6]=serde_json::from_str(&key)?;
            Ok(crate::ScheduledFollowUp{conversation,agent,source,event_id,due_at_ms:row.get(1)?,goal:row.get(2)?})
        })
    }

    /// Persist a one-shot trigger in its authenticated context without creating a task yet.
    /// Replaying the same definition returns its current receipt, including cancellation.
    pub fn schedule_follow_up(
        &mut self,
        ctx: &TaskContext,
        follow_up: &FollowUp,
    ) -> Result<FollowUpState> {
        self.schedule_occurrence(ctx, follow_up, false)
    }

    /// Schedule a private evaluation. The host supplies read capabilities and may separately
    /// grant notification of this conversation. A wake-up alone is never a message.
    pub fn schedule_background_check(
        &mut self,
        ctx: &TaskContext,
        check: &FollowUp,
    ) -> Result<FollowUpState> {
        self.schedule_occurrence(ctx, check, true)
    }

    fn schedule_occurrence(
        &mut self,
        ctx: &TaskContext,
        follow_up: &FollowUp,
        background: bool,
    ) -> Result<FollowUpState> {
        let key = event_key(ctx, &follow_up.source, &follow_up.event_id)?;
        if follow_up.goal.trim().is_empty() {
            return Err("follow-up goal must not be empty".into());
        }
        let scope = super::initiative::scope_for_source(ctx, &follow_up.source)?;
        let tx = self
            .db
            .write(None, Some(scope.as_deref().unwrap_or(&key)))?;
        if scope.is_some()
            && tx.exists(
                "SELECT 1 FROM interest_checks WHERE event_key=?1",
                params![key],
            )?
        {
            return Err(CommandError::Conflict(
                "occurrence is registered under an interest".into(),
            )
            .into());
        }
        let state = Self::register_occurrence(&tx, &key, follow_up, background)?;
        tx.commit()?;
        Ok(state)
    }

    pub(super) fn register_occurrence(
        tx: &Db,
        key: &str,
        follow_up: &FollowUp,
        background: bool,
    ) -> Result<FollowUpState> {
        if let Some(previous) = load(tx, key)? {
            let was_background = tx.exists(
                "SELECT 1 FROM background_checks WHERE event_key=?1",
                params![key],
            )?;
            if was_background != background
                || previous.due_at_ms != follow_up.due_at_ms
                || previous.goal != follow_up.goal
                || previous.grants != follow_up.grants
            {
                return Err(CommandError::Conflict(
                    "event ID conflict: original follow-up preserved".into(),
                )
                .into());
            }
            return Ok(previous.state);
        }
        tx.execute(
            "INSERT INTO follow_ups(event_key,due_at_ms,goal,grants,state)
             VALUES(?1,?2,?3,?4,'scheduled')",
            params![
                key,
                follow_up.due_at_ms,
                follow_up.goal,
                serde_json::to_string(&follow_up.grants)?
            ],
        )?;
        if background {
            tx.execute(
                "INSERT INTO background_checks(event_key) VALUES(?1)",
                params![key],
            )?;
        }
        Ok(FollowUpState::Scheduled)
    }

    pub fn follow_up_status(
        &self,
        ctx: &TaskContext,
        source: &str,
        event_id: &str,
    ) -> Result<FollowUpState> {
        receipt(&self.db, &event_key(ctx, source, event_id)?)
    }

    /// Revoke a pending occurrence. When firing won the race, return the original task.
    pub fn cancel_follow_up(
        &mut self,
        ctx: &TaskContext,
        source: &str,
        event_id: &str,
    ) -> Result<FollowUpState> {
        let key = event_key(ctx, source, event_id)?;
        let scope = super::initiative::scope_for_source(ctx, source)?;
        let tx = self
            .db
            .write(None, Some(scope.as_deref().unwrap_or(&key)))?;
        tx.execute(
            "UPDATE follow_ups SET state='cancelled' WHERE event_key=?1 AND state='scheduled'",
            params![key],
        )?;
        let result = receipt(&tx, &key)?;
        if scope.is_some() {
            tx.execute(
                "UPDATE interest_checks SET decision='cancelled',decided_at_ms=?2
                 WHERE event_key=?1 AND decision IS NULL AND EXISTS (
                   SELECT 1 FROM follow_ups f LEFT JOIN tasks t ON t.id=f.task WHERE f.event_key=?1
                     AND (f.state='cancelled' OR t.state IN ('accepted','running','waiting')))",
                params![key, tx.unix_time_ms()?],
            )?;
        }
        if let FollowUpState::Fired { task } = &result
            && tx.exists("SELECT 1 FROM background_checks WHERE event_key=?1", params![key])?
            && tx.execute("UPDATE tasks SET state='cancelled',problem=NULL WHERE id=?1 AND state IN ('accepted','running','waiting')", params![task])? == 1
        {
            event(&tx, task, "cancelled", "background check revoked")?;
        }
        tx.commit()?;
        Ok(result)
    }

    /// Deliver an occurrence by its stable identity. Early deliveries leave it scheduled.
    /// The runtime uses the same transaction for live deadlines and restart catch-up.
    pub fn deliver_follow_up(
        &mut self,
        ctx: &TaskContext,
        source: &str,
        event_id: &str,
    ) -> Result<FollowUpState> {
        self.fire_follow_up(&event_key(ctx, source, event_id)?)
    }

    pub(super) fn fire_follow_up(&mut self, key: &str) -> Result<FollowUpState> {
        let [tenant, subject, conversation, agent, source, event_id]: [String; 6] =
            serde_json::from_str(key)?;
        let ctx = TaskContext {
            tenant,
            subject,
            conversation,
            agent,
        };
        let scope = super::initiative::scope_for_source(&ctx, &source)?;
        let tx = self.db.write(None, Some(scope.as_deref().unwrap_or(key)))?;
        let state = Self::fire_occurrence(&tx, key, &ctx, &source, &event_id)?;
        tx.commit()?;
        Ok(state)
    }

    pub(super) fn fire_occurrence(
        tx: &super::Transaction<'_>,
        key: &str,
        ctx: &TaskContext,
        source: &str,
        event_id: &str,
    ) -> Result<FollowUpState> {
        let pending = load(tx, key)?.ok_or(CommandError::NotFound)?;
        if pending.state != FollowUpState::Scheduled || pending.due_at_ms > tx.unix_time_ms()? {
            return Ok(pending.state);
        }
        let command = format!("follow-up/{}", Uuid::new_v4());
        let task = insert_task(
            tx,
            &command,
            &pending.goal,
            &pending.grants,
            Some(ctx),
            TaskOptions::default(),
        )?;
        tx.execute(
            "UPDATE follow_ups SET state='fired',task=?2 WHERE event_key=?1",
            params![key, task],
        )?;
        let cause = serde_json::json!({
            "source": source, "event_id": event_id, "due_at_ms": pending.due_at_ms,
        });
        let internal = tx.execute(
            "UPDATE background_checks SET task=?2 WHERE event_key=?1",
            params![key, task],
        )? == 1;
        let kind = if internal {
            "background_check_started"
        } else {
            "follow_up_fired"
        };
        event(tx, &task, kind, &cause.to_string())?;
        Ok(FollowUpState::Fired { task })
    }

    pub(super) fn next_follow_up(&self) -> Result<Option<(String, i64)>> {
        self.db.optional(
            "SELECT event_key,due_at_ms FROM follow_ups WHERE state='scheduled' ORDER BY due_at_ms LIMIT 1",
            params![],
            |row| Ok((row.get::<String>(0)?, row.get::<i64>(1)?)),
        )
    }
}
