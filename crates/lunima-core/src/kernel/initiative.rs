use super::{
    Kernel, event,
    follow_up::event_key,
    storage::{Db, params},
};
use crate::{
    CommandError, ContactPolicy, ContactReceipt, FollowUp, FollowUpState, Interest, InterestState,
    Result, TaskContext,
};

fn scope(ctx: &TaskContext, topic: &str) -> Result<String> {
    let parts = [
        ctx.tenant.as_str(),
        &ctx.subject,
        &ctx.conversation,
        &ctx.agent,
        topic,
    ];
    if !crate::memory::valid_key(topic)
        || parts
            .iter()
            .any(|s| s.trim().is_empty() || s.contains('\0'))
    {
        return Err("invalid interest topic".into());
    }
    Ok(serde_json::to_string(&parts)?)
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

pub(super) fn scope_for_source(ctx: &TaskContext, source: &str) -> Result<Option<String>> {
    source
        .strip_prefix("interest/")
        .filter(|topic| crate::memory::valid_key(topic))
        .map(|topic| scope(ctx, topic))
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
        tx.execute(
            "UPDATE interest_checks SET decided_at_ms=?2,decision=?3
             WHERE scope=?1 AND revision=?4 AND decision IS NULL AND EXISTS (
               SELECT 1 FROM follow_ups f LEFT JOIN tasks t ON t.id=f.task
               WHERE f.event_key=interest_checks.event_key AND
                 (f.state='scheduled' OR t.state IN ('accepted','running','waiting')))",
            params![scope, tx.unix_time_ms()?, reason, expected],
        )?;
        let stopped = tx.all(
            "UPDATE tasks SET state='cancelled',problem=NULL WHERE state IN ('accepted','running','waiting') AND id IN (
            SELECT f.task FROM follow_ups f JOIN interest_checks i ON i.event_key=f.event_key
            WHERE i.scope=?1 AND i.revision=?2 AND i.decision=?3 AND f.state='fired') RETURNING id",
            params![scope, expected, reason], |r| r.get::<String>(0),
        )?;
        for id in stopped {
            event(&tx, &id, "cancelled", reason)?;
        }
        tx.execute(
            "UPDATE follow_ups SET state='cancelled' WHERE state='scheduled' AND event_key IN (
            SELECT event_key FROM interest_checks WHERE scope=?1 AND revision=?2 AND decision=?3)",
            params![scope, expected, reason],
        )?;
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
        let original = tx.optional(
            "SELECT i.revision,f.due_at_ms FROM interest_checks i JOIN follow_ups f USING(event_key)
             WHERE i.scope=?1 AND i.event_key=?2",
            params![scope,key], |r| Ok((r.get::<i64>(0)?, r.get::<i64>(1)?)),
        )?;
        if let Some(original) = original {
            if original != (revision, due_at_ms) {
                return Err(CommandError::Conflict("interest occurrence changed".into()).into());
            }
            return super::follow_up::receipt(&tx, &key);
        }
        let check = Self::interest_check(&tx, ctx, &scope, revision, source, event_id, due_at_ms)?;
        let result = Self::register_interest(&tx, &scope, revision, &key, &check)?;
        tx.commit()?;
        Ok(result)
    }

    fn interest_check(
        tx: &Db,
        ctx: &TaskContext,
        scope: &str,
        revision: i64,
        source: String,
        event_id: &str,
        due_at_ms: i64,
    ) -> Result<FollowUp> {
        let current = state(tx, scope)?;
        if current.revision != revision {
            return Err(CommandError::Conflict("interest revision changed".into()).into());
        }
        let interest = current.interest.ok_or(CommandError::NotFound)?;
        let mut grants = interest.grants;
        grants.push(ctx.notification_grant());
        Ok(FollowUp {
            source,
            event_id: event_id.into(),
            due_at_ms,
            goal: interest.goal,
            grants,
        })
    }

    fn register_interest(
        tx: &Db,
        scope: &str,
        revision: i64,
        key: &str,
        check: &FollowUp,
    ) -> Result<FollowUpState> {
        if tx.exists("SELECT 1 FROM follow_ups WHERE event_key=?1", params![key])? {
            return Err(CommandError::Conflict(
                "occurrence already registered independently".into(),
            )
            .into());
        }
        let result = Self::register_occurrence(tx, key, check, true)?;
        tx.execute(
            "INSERT INTO interest_checks(event_key,scope,revision) VALUES(?1,?2,?3)",
            params![key, scope, revision],
        )?;
        Ok(result)
    }

    /// Record one authenticated host observation and its proposed finding. The host
    /// owns the evidence acquisition; this operation performs no external dispatch.
    /// The saved interest must cover the observed resource. Publication, policy
    /// checks, the receipt and replay fingerprint commit atomically.
    pub fn record_interest_observation(
        &mut self,
        ctx: &TaskContext,
        topic: &str,
        revision: i64,
        event_id: &str,
        observation: crate::Observation,
        finding: Option<crate::Finding>,
    ) -> Result<ContactReceipt> {
        use sha2::{Digest, Sha256};
        let scope = scope(ctx, topic)?;
        let source = format!("interest/{topic}");
        let key = event_key(ctx, &source, event_id)?;
        let fingerprint = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(revision, &observation, &finding))?)
        );
        let tx = self.db.write(None, Some(&scope))?;
        if let Some(original) = tx.optional(
            "SELECT e.detail FROM follow_ups f JOIN events e ON e.task=f.task
            WHERE f.event_key=?1 AND e.kind='host_observation_received'",
            params![key],
            |r| r.get::<String>(0),
        )? {
            if original != fingerprint {
                return Err(CommandError::Conflict("host observation changed".into()).into());
            }
        } else {
            let check = Self::interest_check(&tx, ctx, &scope, revision, source, event_id, 0)?;
            if observation.action.tool == "conversation.notify"
                || !check.grants.iter().any(|g| {
                    g.tool == observation.action.tool && g.resource == observation.action.resource
                })
            {
                return Err("host observation is outside the interest grants".into());
            }
            Self::register_interest(&tx, &scope, revision, &key, &check)?;
            let FollowUpState::Fired { task } =
                Self::fire_occurrence(&tx, &key, ctx, &check.source, event_id)?
            else {
                return Err("host observation did not create a check".into());
            };
            let observations = [observation];
            tx.execute(
                "UPDATE tasks SET observations=?2 WHERE id=?1",
                params![task, serde_json::to_string(&observations)?],
            )?;
            event(&tx, &task, "host_observation_received", &fingerprint)?;
            super::background::finish_check(
                &tx,
                &task,
                1,
                &observations,
                true,
                Some(&scope),
                finding,
            )?;
        }
        tx.commit()?;
        self.contact_receipt(ctx, topic, event_id)
    }

    pub fn contact_receipt(
        &self,
        ctx: &TaskContext,
        topic: &str,
        event_id: &str,
    ) -> Result<ContactReceipt> {
        let scope = scope(ctx, topic)?;
        let key = event_key(ctx, &format!("interest/{topic}"), event_id)?;
        self.db.optional(
            "SELECT i.revision,COALESCE(i.decision,t.state,f.state),
             COALESCE(i.decided_at_ms,CASE WHEN t.state IN ('failed','cancelled','completed') THEN
               (SELECT e.occurred_at_ms FROM events e WHERE e.task=t.id ORDER BY e.sequence DESC LIMIT 1) END),
             i.observation_index,f.task
            FROM interest_checks i JOIN follow_ups f USING(event_key) LEFT JOIN tasks t ON t.id=f.task
            WHERE i.scope=?1 AND i.event_key=?2",
            params![scope,key],
            |r| Ok(ContactReceipt {
                topic:topic.to_owned(), event_id:event_id.to_owned(),
                revision:r.get(0)?,decision:r.get(1)?,decided_at_ms:r.get(2)?,
                observation:r.get(3)?,task:r.get(4)?,
            }),
        )?.ok_or_else(|| CommandError::NotFound.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QuietHours;

    #[test]
    fn quiet_hours_cross_midnight_in_the_configured_offset() {
        let policy = ContactPolicy {
            minimum_interval_ms: 5,
            quiet_hours: Some(QuietHours {
                start_minute: 22 * 60,
                end_minute: 7 * 60,
                utc_offset_minutes: 120,
            }),
        };
        let ms = 60_000;
        assert_eq!(suppression(&policy, (20 * 60 - 1) * ms, None), None);
        assert_eq!(
            suppression(&policy, 20 * 60 * ms, None),
            Some("quiet_hours")
        );
        assert_eq!(
            suppression(&policy, (5 * 60 - 1) * ms, None),
            Some("quiet_hours")
        );
        let end = 5 * 60 * ms;
        assert_eq!(
            suppression(&policy, end, Some(end - 4)),
            Some("minimum_interval")
        );
        assert_eq!(suppression(&policy, end, Some(end - 5)), None);
    }
}
