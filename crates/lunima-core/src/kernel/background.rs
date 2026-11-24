use super::{Db, Kernel, event, storage::params};
use crate::{Finding, Observation, Result, Snapshot};
use sha2::{Digest, Sha256};

impl Kernel {
    pub(super) fn conclude_check(
        &mut self,
        task: &Snapshot,
        finding: Option<Finding>,
    ) -> Result<()> {
        let ctx = task
            .context
            .as_ref()
            .filter(|_| task.background_check)
            .ok_or("not a background check")?;
        super::plan::check_finished(task)?;
        let subscription = self.db.optional(
            "SELECT i.scope FROM interest_checks i JOIN background_checks b USING(event_key)
            WHERE b.task=?1",
            params![task.id],
            |r| r.get::<String>(0),
        )?;
        // Policy edits, cancellation and publications for the same topic share this lock.
        let tx = self.db.write(Some(&task.id), subscription.as_deref())?;
        if !tx.exists(
            "SELECT 1 FROM tasks WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![task.id, task.version],
        )? {
            return Ok(());
        }
        finish_check(
            &tx,
            &task.id,
            task.version,
            &task.observations,
            task.grants.contains(&ctx.notification_grant()),
            subscription.as_deref(),
            finding,
        )?;
        tx.commit()
    }
}

/// Complete either a scheduled check or an authenticated observation supplied by a host.
/// Its task, policy decision and inbox entry share the caller's transaction.
pub(super) fn finish_check(
    tx: &Db,
    id: &str,
    version: i64,
    observations: &[Observation],
    may_notify: bool,
    subscription: Option<&str>,
    finding: Option<Finding>,
) -> Result<()> {
    let mut message = None;
    let mut evidence = None;
    let mut digest = None;
    let mut index = None;
    let mut reason = "no_finding";
    let now = tx.unix_time_ms()?;
    if let Some(finding) = finding {
        if !may_notify {
            return Err("no notification grant for this conversation".into());
        }
        if !crate::memory::valid_key(&finding.key)
            || finding.message.trim().is_empty()
            || finding.message.len() > 16000
            || finding.message.contains('\0')
        {
            return Err("invalid finding key or message".into());
        }
        let observation = observations
            .get(finding.observation)
            .ok_or("finding needs evidence from this task version")?;
        let key: String = tx.one(
            "SELECT event_key FROM background_checks WHERE task=?1",
            params![id],
            |r| r.get(0),
        )?;
        let [tenant, subject, conversation, agent, source, _]: [String; 6] =
            serde_json::from_str(&key)?;
        let scope = serde_json::to_string(&[tenant, subject, conversation, agent, source])?;
        let mut suppressed = None;
        if let Some(subscription) = subscription {
            index = Some(finding.observation as i64);
            let hash = format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&(
                    &observation.action.tool,
                    &observation.action.resource,
                    &observation.output,
                ))?)
            );
            let (settings, last): (Option<String>, Option<i64>) = tx.one(
                "SELECT s.settings,s.last_contact_ms FROM interests s JOIN interest_checks i
                 ON i.scope=s.scope AND i.revision=s.revision WHERE i.event_key=?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let interest: crate::Interest =
                serde_json::from_str(&settings.ok_or("interest was revoked")?)?;
            suppressed = if tx.exists(
                "SELECT 1 FROM interest_checks WHERE scope=?1 AND evidence=?2 AND decision='published'",
                params![subscription,hash],
            )? {
                Some("duplicate_evidence")
            } else {
                super::initiative::suppression(&interest.contact,now,last)
            };
            digest = Some(hash);
        }
        if let Some(block) = suppressed {
            reason = block;
        } else if tx.execute(
            "INSERT INTO published_findings(scope,finding,task) VALUES(?1,?2,?3)
             ON CONFLICT(scope,finding) DO NOTHING",
            params![scope, finding.key, id],
        )? == 1
        {
            reason = "published";
            tx.execute(
                "UPDATE background_checks SET published=1 WHERE task=?1",
                params![id],
            )?;
            evidence = Some(serde_json::json!({
                "key":finding.key,"version":version,"observation":finding.observation,
                "tool":observation.action.tool,"resource":observation.action.resource
            }));
            message = Some(finding.message);
        } else {
            reason = "duplicate_finding";
        }
    }
    if let Some(subscription) = subscription {
        tx.execute("UPDATE interest_checks SET decision=?2,decided_at_ms=?3,evidence=?4,observation_index=CAST(?5 AS BIGINT)
                WHERE event_key=(SELECT event_key FROM background_checks WHERE task=?1)",
                params![id,reason,now,digest,index])?;
        if reason == "published" {
            tx.execute(
                "UPDATE interests SET last_contact_ms=?2 WHERE scope=?1",
                params![subscription, now],
            )?;
        }
        event(tx, id, "contact_decided", reason)?;
    }
    tx.execute(
        "UPDATE tasks SET state='completed',artifact=?2,problem=NULL WHERE id=?1",
        params![id, message],
    )?;
    if let Some(evidence) = evidence {
        event(tx, id, "finding_published", &evidence.to_string())?;
    }
    event(tx, id, "background_check_completed", &version.to_string())?;
    Ok(())
}
