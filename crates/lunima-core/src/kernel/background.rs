use super::{Kernel, event, storage::params};
use crate::{Finding, Result, Snapshot};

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
        let tx = self.db.write(Some(&task.id), None)?;
        if !tx.exists(
            "SELECT 1 FROM tasks WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![task.id, task.version],
        )? {
            return Ok(());
        }
        let mut message = None;
        let mut evidence = None;
        if let Some(finding) = finding {
            if !task.grants.contains(&ctx.notification_grant()) {
                return Err("no notification grant for this conversation".into());
            }
            if !crate::memory::valid_key(&finding.key)
                || finding.message.trim().is_empty()
                || finding.message.len() > 16000
                || finding.message.contains('\0')
            {
                return Err("invalid finding key or message".into());
            }
            let observation = task
                .observations
                .get(finding.observation)
                .ok_or("finding needs evidence from this task version")?;
            let key: String = tx.one(
                "SELECT event_key FROM background_checks WHERE task=?1",
                params![task.id],
                |r| r.get(0),
            )?;
            let [tenant, subject, conversation, agent, source, _]: [String; 6] =
                serde_json::from_str(&key)?;
            let scope = serde_json::to_string(&[tenant, subject, conversation, agent, source])?;
            if tx.execute("INSERT INTO published_findings(scope,finding,task) VALUES(?1,?2,?3) ON CONFLICT(scope,finding) DO NOTHING",
                params![scope,finding.key,task.id])? == 1 {
                tx.execute("UPDATE background_checks SET published=1 WHERE task=?1", params![task.id])?;
                evidence = Some(serde_json::json!({"key":finding.key,"version":task.version,"observation":finding.observation,
                    "tool":observation.action.tool,"resource":observation.action.resource}));
                message = Some(finding.message);
            }
        }
        tx.execute(
            "UPDATE tasks SET state='completed',artifact=?2,problem=NULL WHERE id=?1",
            params![task.id, message],
        )?;
        if let Some(evidence) = evidence {
            event(&tx, &task.id, "finding_published", &evidence.to_string())?;
        }
        event(
            &tx,
            &task.id,
            "background_check_completed",
            &task.version.to_string(),
        )?;
        tx.commit()
    }
}
