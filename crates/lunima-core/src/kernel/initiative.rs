use super::{
    Kernel, event,
    follow_up::event_key,
    storage::{Db, params},
};
use crate::{
    CommandError, ContactPolicy, FollowUp, FollowUpState, Interest, InterestState, Result,
    TaskContext,
};
use serde_json::{Value, json};

fn scope(ctx: &TaskContext, topic: &str) -> Result<String> {
    if !crate::memory::valid_key(topic) {
        return Err("invalid interest topic".into());
    }
    event_key(ctx, topic, "validate")?;
    Ok(serde_json::to_string(&[
        &ctx.tenant,
        &ctx.subject,
        &ctx.conversation,
        &ctx.agent,
        topic,
    ])?)
}

fn state(db: &Db, scope: &str) -> Result<InterestState> {
    Ok(db
        .optional(
            "SELECT revision,settings FROM interests WHERE scope=?1",
            params![scope],
            |row| {
                Ok(InterestState {
                    revision: row.get(0)?,
                    interest: row
                        .get::<Option<String>>(1)?
                        .map(|s| serde_json::from_str(&s))
                        .transpose()?,
                })
            },
        )?
        .unwrap_or_default())
}

pub(super) fn scope_for_event(key: &str) -> Result<Option<String>> {
    let [tenant, subject, conversation, agent, source, _]: [String; 6] = serde_json::from_str(key)?;
    source
        .strip_prefix("interest/")
        .map(|topic| {
            serde_json::to_string(&[tenant.as_str(), &subject, &conversation, &agent, topic])
                .map_err(Into::into)
        })
        .transpose()
}

fn validate(interest: &Interest) -> Result<()> {
    if interest.goal.trim().is_empty()
        || interest.goal.len() > 16000
        || interest.goal.contains('\0')
        || interest.contact.minimum_interval_ms < 0
        || interest.grants.len() > 64
        || interest.grants.iter().any(|g| {
            g.tool.trim().is_empty()
                || g.resource.trim().is_empty()
                || g.tool.contains('\0')
                || g.resource.contains('\0')
                || g.tool == "conversation.notify"
        })
    {
        return Err("invalid research goal, grants or contact interval".into());
    }
    if let Some(q) = &interest.contact.quiet_hours
        && (!(0..1440).contains(&q.start_minute)
            || !(0..1440).contains(&q.end_minute)
            || q.start_minute == q.end_minute
            || !(-840..=840).contains(&q.utc_offset_minutes))
    {
        return Err("invalid quiet hours or UTC offset".into());
    }
    Ok(())
}

pub(super) fn suppression(
    policy: &ContactPolicy,
    now: i64,
    last: Option<i64>,
) -> Option<&'static str> {
    if let Some(q) = &policy.quiet_hours {
        let minute = (now.div_euclid(60_000) + q.utc_offset_minutes).rem_euclid(1440);
        let quiet = if q.start_minute < q.end_minute {
            (q.start_minute..q.end_minute).contains(&minute)
        } else {
            minute >= q.start_minute || minute < q.end_minute
        };
        if quiet {
            return Some("quiet_hours");
        }
    }
    if last.is_some_and(|t| now.saturating_sub(t) < policy.minimum_interval_ms) {
        return Some("minimum_interval");
    }
    None
}

impl Kernel {
    pub fn interest(&self, ctx: &TaskContext, topic: &str) -> Result<InterestState> {
        state(&self.db, &scope(ctx, topic)?)
    }

    /// Change the consent for this conversation and cancel outstanding work under its old revision.
    pub fn set_interest(
        &mut self,
        ctx: &TaskContext,
        topic: &str,
        expected: i64,
        interest: Option<&Interest>,
    ) -> Result<InterestState> {
        let scope = scope(ctx, topic)?;
        if let Some(i) = interest {
            validate(i)?;
        }
        let tx = self.db.write(None, Some(&scope))?;
        let current = state(&tx, &scope)?;
        if current.revision != expected {
            return Err(CommandError::Conflict("interest revision changed".into()).into());
        }
        if current.interest.as_ref() == interest {
            return Ok(current);
        }
        let revision = expected
            .checked_add(1)
            .ok_or("interest revision exhausted")?;
        let settings = interest.map(serde_json::to_string).transpose()?;
        tx.execute(
            "INSERT INTO interests(scope,revision,settings) VALUES(?1,?2,?3)
            ON CONFLICT(scope) DO UPDATE SET revision=excluded.revision,settings=excluded.settings",
            params![scope, revision, settings],
        )?;
        let reason = if interest.is_none() {
            "revoked"
        } else {
            "policy_changed"
        };
        let stopped=tx.all("UPDATE tasks SET state='cancelled',problem=NULL WHERE state IN ('accepted','running','waiting') AND id IN (
            SELECT f.task FROM follow_ups f JOIN interest_checks i ON i.event_key=f.event_key
            WHERE i.scope=?1 AND i.decision IS NULL AND f.state='fired') RETURNING id",params![scope],|r|r.get::<String>(0))?;
        for id in stopped {
            event(&tx, &id, "cancelled", reason)?;
        }
        tx.execute(
            "UPDATE follow_ups SET state='cancelled' WHERE state='scheduled' AND event_key IN (
            SELECT event_key FROM interest_checks WHERE scope=?1 AND decision IS NULL)",
            params![scope],
        )?;
        tx.execute("UPDATE interest_checks SET decided_at_ms=?2,decision=?3 WHERE scope=?1 AND decision IS NULL",
            params![scope,tx.unix_time_ms()?,reason])?;
        tx.commit()?;
        Ok(InterestState {
            revision,
            interest: interest.cloned(),
        })
    }

    /// Admit a private check with exactly the topic's saved goal and tool grants.
    pub fn schedule_interest(
        &mut self,
        ctx: &TaskContext,
        topic: &str,
        revision: i64,
        event_id: &str,
        due_at_ms: i64,
    ) -> Result<FollowUpState> {
        let scope = scope(ctx, topic)?;
        let source = format!("interest/{topic}");
        let key = event_key(ctx, &source, event_id)?;
        let tx = self.db.write(None, Some(&scope))?;
        if let Some((original,due)) = tx.optional("SELECT i.revision,f.due_at_ms FROM interest_checks i JOIN follow_ups f USING(event_key)
            WHERE i.scope=?1 AND i.event_key=?2",params![scope,key],|r|Ok((r.get::<i64>(0)?,r.get::<i64>(1)?)))? {
            if original!=revision || due!=due_at_ms { return Err(CommandError::Conflict("interest occurrence changed".into()).into()); }
            return super::follow_up::receipt(&tx,&key);
        }
        let current = state(&tx, &scope)?;
        if current.revision != revision {
            return Err(CommandError::Conflict("interest revision changed".into()).into());
        }
        let interest = current.interest.ok_or(CommandError::NotFound)?;
        if tx.exists("SELECT 1 FROM follow_ups WHERE event_key=?1", params![key])? {
            return Err(CommandError::Conflict(
                "occurrence already registered independently".into(),
            )
            .into());
        }
        let mut grants = interest.grants;
        grants.push(ctx.notification_grant());
        let check = FollowUp {
            source,
            event_id: event_id.into(),
            due_at_ms,
            goal: interest.goal,
            grants,
        };
        let result = Self::register_occurrence(&tx, &key, &check, true)?;
        tx.execute(
            "INSERT INTO interest_checks(event_key,scope,revision) VALUES(?1,?2,?3)",
            params![key, scope, revision],
        )?;
        tx.commit()?;
        Ok(result)
    }

    pub fn contact_receipt(&self, ctx: &TaskContext, topic: &str, event_id: &str) -> Result<Value> {
        let scope = scope(ctx, topic)?;
        let key = event_key(ctx, &format!("interest/{topic}"), event_id)?;
        self.db.optional("SELECT i.revision,i.decision,i.decided_at_ms,i.observation_index,f.task,f.state,t.state
            FROM interest_checks i JOIN follow_ups f USING(event_key) LEFT JOIN tasks t ON t.id=f.task
            WHERE i.scope=?1 AND i.event_key=?2",params![scope,key],|r| {
            let decision:Option<String>=r.get(1)?;
            let state:Option<String>=r.get(6)?;
            Ok(json!({"topic":topic,"event_id":event_id,"revision":r.get::<i64>(0)?,
                "decision":decision.or(state).unwrap_or(r.get(5)?),"decided_at_ms":r.get::<Option<i64>>(2)?,
                "observation":r.get::<Option<i64>>(3)?,"task":r.get::<Option<String>>(4)?}))
        })?.ok_or_else(|| CommandError::NotFound.into())
    }
}
