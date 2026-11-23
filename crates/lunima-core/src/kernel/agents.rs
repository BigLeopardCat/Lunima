use super::{
    Kernel, approval, delivery, event, input, insert_task,
    storage::{Db, Transaction, params},
};
use crate::{
    AgentQuestion, AgentReply, AgentRoute, Grant, Result, Snapshot, TaskContext, TaskOptions,
};
use std::sync::LazyLock;
use uuid::Uuid;

impl AgentRoute {
    pub fn grant(&self) -> Result<Grant> {
        if self.agent.trim().is_empty() || self.conversation.trim().is_empty() {
            return Err("peer inbox needs a conversation and an agent".into());
        }
        Ok(Grant {
            tool: "agent.delegate".into(),
            resource: serde_json::to_string(self)?,
        })
    }
}

pub(super) const RUNNABLE: &str = "
            SELECT id,rowid AS seq,version FROM tasks WHERE state IN ('accepted','running')
            UNION ALL SELECT t.id,t.rowid,t.version FROM tasks t WHERE t.state='waiting' AND EXISTS (
                SELECT 1 FROM steering_barriers b WHERE b.task=t.id
                AND NOT EXISTS (SELECT 1 FROM receipt_reviews r WHERE r.operation=b.operation))
            UNION ALL SELECT t.id,t.rowid,t.version FROM (
                SELECT DISTINCT parent,version FROM agent_requests WHERE pending=1
            ) w JOIN tasks t ON t.id=w.parent AND t.version=w.version AND t.state='waiting'
            WHERE NOT EXISTS (SELECT 1 FROM steering_barriers WHERE task=t.id)
            AND NOT EXISTS (SELECT 1 FROM actions a JOIN receipt_reviews r USING(operation) WHERE a.task=t.id AND a.version=t.version)
            AND NOT EXISTS (SELECT 1 FROM input_requests i WHERE i.task=t.id AND i.state='pending')
            AND NOT EXISTS (SELECT 1 FROM task_timers w WHERE w.task=t.id AND w.version=t.version AND w.elapsed_at_ms IS NULL)
            AND NOT EXISTS (SELECT 1 FROM task_limits l WHERE l.task=t.id AND l.held IS NOT NULL)
            AND NOT EXISTS (SELECT 1 FROM action_approvals a WHERE a.task=t.id AND a.version=t.version AND a.state IN ('pending','declined'))
            AND NOT EXISTS (SELECT 1 FROM deliveries d WHERE d.task=t.id AND d.version=t.version AND d.required=1 AND d.state IN ('pending','declined'))
            AND NOT EXISTS (SELECT 1 FROM checkpoints p WHERE p.task=t.id AND p.released=0 AND p.proposed_version IS NOT NULL)
            AND NOT EXISTS (SELECT 1 FROM agent_requests a JOIN tasks c ON c.id=a.child
                WHERE a.parent=w.parent AND a.version=w.version AND a.pending=1 AND c.state NOT IN ('completed','failed','cancelled'))
        ";

impl Kernel {
    pub(super) fn ordinary_queue(&self) -> Result<bool> {
        Ok(!self.db.exists("SELECT 1 FROM agent_requests WHERE pending=1 UNION ALL
            SELECT 1 FROM steering_barriers UNION ALL
            SELECT 1 FROM urgent_tasks u JOIN tasks t ON t.id=u.task WHERE t.state IN ('accepted','running','waiting') LIMIT 1", params![])?)
    }

    /// Waiting parents become runnable from persisted child states, including after a crash.
    pub(super) fn ready(&self, cursor: i64, limit: i64) -> Result<Vec<(i64, String, i64)>> {
        // A host running ordinary conversations can page directly through its ready index.
        // Use the merged query for priorities, peer waits and interrupted superseded writes.
        if self.ordinary_queue()? {
            let read = |sql: &str, count: i64| {
                self.db.all(sql, params![cursor, count], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
            };
            let mut rows = read(
                "SELECT rowid,id,version FROM tasks WHERE state IN ('accepted','running') AND rowid>?1 ORDER BY rowid LIMIT ?2",
                limit,
            )?;
            let remaining = limit - rows.len() as i64;
            if cursor > 0 && remaining > 0 {
                rows.extend(read("SELECT rowid,id,version FROM tasks WHERE state IN ('accepted','running') AND rowid<=?1 ORDER BY rowid LIMIT ?2", remaining)?);
            }
            return Ok(rows);
        }
        static PRIORITIZED: LazyLock<String> = LazyLock::new(|| {
            format!(
            "WITH runnable AS ({RUNNABLE}) SELECT r.seq,r.id,r.version FROM runnable r LEFT JOIN urgent_tasks u ON u.task=r.id
             ORDER BY CASE WHEN u.task IS NULL THEN 1 ELSE 0 END, CASE WHEN r.seq>?1 THEN 0 ELSE 1 END, r.seq LIMIT ?2"
        )
        });
        self.db.all(&PRIORITIZED, params![cursor, limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
    }

    pub(super) fn delegate(&mut self, task: &Snapshot, questions: &[AgentQuestion]) -> Result<()> {
        let source = task
            .context
            .as_ref()
            .ok_or("delegation needs an authenticated context")?;
        if questions.is_empty()
            || questions.len() > 8
            || task.delegates.len() + questions.len() > 32
        {
            return Err("delegation exceeds the per-task request limit".into());
        }
        let routes = task
            .grants
            .iter()
            .filter(|g| g.tool == "agent.delegate")
            .map(|g| serde_json::from_str::<AgentRoute>(&g.resource))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let tx = self.db.write(Some(&task.id), None)?;
        if tx.execute("UPDATE tasks SET state='waiting',problem=NULL WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![task.id,task.version])? == 0 { return Ok(()); }
        for q in questions {
            if q.question.trim().is_empty() || q.question.len() > 32_768 {
                return Err("invalid peer question".into());
            }
            let route = routes
                .iter()
                .find(|r| r.agent == q.agent && r.conversation == q.conversation)
                .ok_or("peer inbox outside host grant")?;
            let dest = TaskContext {
                conversation: route.conversation.clone(),
                agent: route.agent.clone(),
                ..source.clone()
            };
            let child = insert_task(
                &tx,
                &format!("agent/{}", Uuid::new_v4()),
                &q.question,
                &route.grants,
                Some(&dest),
                TaskOptions::default(),
            )?;
            tx.execute("INSERT INTO agent_requests(child,parent,version,pending,question) VALUES(?1,?2,?3,1,?4)",
                params![child,task.id,task.version,q.question])?;
            event(
                &tx,
                &task.id,
                "agent_requested",
                &serde_json::json!({"task":child,"agent":q.agent,"question":q.question})
                    .to_string(),
            )?;
            event(&tx, &child, "agent_received", &task.id)?;
        }
        tx.commit()
    }

    pub(super) fn await_peers(&mut self, task: &Snapshot) -> Result<()> {
        let tx = self.db.write(Some(&task.id), None)?;
        if !tx.exists(
            "SELECT 1 FROM agent_requests WHERE parent=?1 AND version=?2 AND pending=1",
            params![task.id, task.version],
        )? {
            return Err("no pending peer group for this version".into());
        }
        if tx.execute("UPDATE tasks SET state='waiting' WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",params![task.id,task.version])?==1 {
            event(&tx,&task.id,"waiting_for_peers",&task.version.to_string())?;
        }
        tx.commit()
    }

    pub(super) fn resume_agents(&mut self, task: &Snapshot) -> Result<bool> {
        let tx = self.db.write(Some(&task.id), None)?;
        if tx.execute("UPDATE tasks SET state='running',problem=NULL WHERE id=?1 AND version=?2 AND state IN ('waiting','running')
            AND NOT EXISTS (SELECT 1 FROM steering_barriers WHERE task=?1)
            AND NOT EXISTS (SELECT 1 FROM actions a JOIN receipt_reviews r USING(operation) WHERE a.task=?1 AND a.version=?2)
            AND NOT EXISTS (SELECT 1 FROM input_requests WHERE task=?1 AND state='pending')
            AND NOT EXISTS (SELECT 1 FROM task_timers WHERE task=?1 AND version=?2 AND elapsed_at_ms IS NULL)
            AND NOT EXISTS (SELECT 1 FROM task_limits WHERE task=?1 AND held IS NOT NULL)
            AND NOT EXISTS (SELECT 1 FROM action_approvals WHERE task=?1 AND version=?2 AND state IN ('pending','declined'))
            AND NOT EXISTS (SELECT 1 FROM deliveries WHERE task=?1 AND version=?2 AND required=1 AND state IN ('pending','declined'))
            AND NOT EXISTS (SELECT 1 FROM checkpoints WHERE task=?1 AND released=0 AND proposed_version IS NOT NULL)
            AND EXISTS (SELECT 1 FROM agent_requests WHERE parent=?1 AND version=?2 AND pending=1)
            AND NOT EXISTS (SELECT 1 FROM agent_requests a JOIN tasks c ON c.id=a.child WHERE a.parent=?1 AND a.version=?2
                AND a.pending=1 AND c.state NOT IN ('completed','failed','cancelled'))",params![task.id,task.version])? == 0 { return Ok(false); }
        tx.execute(
            "UPDATE agent_requests SET pending=0 WHERE parent=?1 AND version=?2 AND pending=1",
            params![task.id, task.version],
        )?;
        event(
            &tx,
            &task.id,
            "agent_replies_received",
            &task.version.to_string(),
        )?;
        tx.commit()?;
        Ok(true)
    }
}

pub(super) fn replies(db: &Db, parent: &str, version: i64) -> Result<Vec<AgentReply>> {
    db.all("SELECT a.child,c.agent,c.conversation,a.question,t.state,t.artifact FROM agent_requests a
        JOIN tasks t ON t.id=a.child JOIN task_context c ON c.task=a.child WHERE a.parent=?1 AND a.version=?2 ORDER BY t.rowid",
        params![parent,version], |r|Ok(AgentReply{task:r.get(0)?,agent:r.get(1)?,conversation:r.get(2)?,question:r.get(3)?,state:r.get(4)?,reply:r.get(5)?}))
}

pub(super) fn withdraw(tx: &Transaction<'_>, parent: &str, version: i64) -> Result<bool> {
    let children=tx.all("SELECT child FROM agent_requests WHERE parent=?1 AND version=?2 AND pending=1 ORDER BY child",
        params![parent,version],|r|r.get::<String>(0))?;
    if children.is_empty() {
        return Ok(false);
    }
    tx.execute(
        "UPDATE agent_requests SET pending=0 WHERE parent=?1 AND version=?2 AND pending=1",
        params![parent, version],
    )?;
    for child in children {
        if tx.execute("UPDATE tasks SET state='cancelled',problem=NULL WHERE id=?1 AND state IN ('accepted','running','waiting')",params![child])? == 1 {
            let child_version=tx.one("SELECT version FROM tasks WHERE id=?1",params![child],|r|r.get(0))?;
            input::withdraw(tx,&child,child_version)?;
            super::task_timer::withdraw(tx,&child,child_version)?;
            approval::withdraw(tx,&child,child_version)?;
            delivery::invalidate(tx,&child,child_version)?;
            withdraw(tx,&child,child_version)?;
            event(tx,&child,"delegation_withdrawn",parent)?;
        }
    }
    Ok(true)
}
