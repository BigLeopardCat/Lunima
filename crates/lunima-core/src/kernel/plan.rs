use super::{
    Kernel, event,
    storage::{Db, params},
};
use crate::{Result, Snapshot, StepEvidence, TaskContext, TaskPlan, memory::valid_key};
use std::collections::{HashMap, HashSet};

pub(super) fn latest(db: &Db, id: &str, version: i64) -> Result<Option<TaskPlan>> {
    db.optional(
        "SELECT plan FROM task_plans WHERE task=?1 AND version=?2 ORDER BY revision DESC LIMIT 1",
        params![id, version],
        |r| Ok(serde_json::from_str(&r.get::<String>(0)?)?),
    )
}

pub(super) fn check_finished(task: &Snapshot) -> Result<()> {
    if task
        .plan
        .as_ref()
        .is_some_and(|p| p.steps.iter().any(|s| s.evidence.is_none()))
    {
        return Err("plan has unfinished steps".into());
    }
    Ok(())
}

fn validate(task: &Snapshot, plan: &TaskPlan) -> Result<()> {
    if plan.revision != task.plan.as_ref().map_or(1, |p| p.revision + 1)
        || plan.revision > 128
        || plan.reason.trim().is_empty()
        || plan.reason.len() > 2048
        || plan.steps.is_empty()
        || plan.steps.len() > 32
    {
        return Err("invalid plan revision, reason or step count".into());
    }
    let mut nodes = HashMap::new();
    for step in &plan.steps {
        if !valid_key(&step.id)
            || step.title.trim().is_empty()
            || step.title.len() > 512
            || step.after.len() >= plan.steps.len()
            || nodes.insert(&step.id, step).is_some()
        {
            return Err("invalid or duplicate plan step".into());
        }
        let supported = match &step.evidence {
            None => true,
            Some(StepEvidence::Observation { index }) => task.observations.get(*index).is_some(),
            Some(StepEvidence::Peer { task: child }) => task
                .delegates
                .iter()
                .any(|d| &d.task == child && d.state == "completed" && d.reply.is_some()),
        };
        if !supported {
            return Err("plan step needs evidence from this goal version".into());
        }
    }
    let mut visited = HashSet::new();
    while visited.len() < nodes.len() {
        let before = visited.len();
        for (id, step) in &nodes {
            if step.after.iter().all(|p| visited.contains(p)) {
                if step.evidence.is_some() && step.after.iter().any(|p| nodes[p].evidence.is_none())
                {
                    return Err("completed plan step has an unfinished dependency".into());
                }
                visited.insert(*id);
            }
        }
        if visited.len() == before {
            return Err("plan contains a missing dependency or a cycle".into());
        }
    }
    Ok(())
}

impl Kernel {
    pub(super) fn update_plan(&mut self, task: &Snapshot, plan: TaskPlan) -> Result<()> {
        validate(task, &plan)?;
        if task.plan.as_ref().is_some_and(|p| p.steps == plan.steps) {
            return Err("plan revision must change at least one step".into());
        }
        let tx = self.db.write(Some(&task.id), None)?;
        if !tx.exists(
            "SELECT 1 FROM tasks WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![task.id, task.version],
        )? {
            return Ok(());
        }
        if latest(&tx, &task.id, task.version)?
            .as_ref()
            .map(|p| p.revision)
            != task.plan.as_ref().map(|p| p.revision)
        {
            return Ok(());
        }
        tx.execute(
            "INSERT INTO task_plans(task,version,revision,plan) VALUES(?1,?2,?3,?4)",
            params![
                task.id,
                task.version,
                plan.revision,
                serde_json::to_string(&plan)?
            ],
        )?;
        tx.execute(
            "UPDATE tasks SET state='running' WHERE id=?1",
            params![task.id],
        )?;
        event(
            &tx,
            &task.id,
            "plan_updated",
            &serde_json::json!({"version":task.version,"revision":plan.revision}).to_string(),
        )?;
        tx.commit()
    }

    /// Replay plan changes for one goal version through the authenticated conversation.
    pub fn plan_history_in_context(
        &self,
        ctx: &TaskContext,
        id: &str,
        version: i64,
        after: i64,
        limit: i64,
    ) -> Result<Vec<TaskPlan>> {
        self.authorize(ctx, id)?;
        self.db.all("SELECT plan FROM task_plans WHERE task=?1 AND version=?2 AND revision>?3 ORDER BY revision LIMIT ?4",
            params![id,version,after,limit.clamp(1,128)],|r| Ok(serde_json::from_str(&r.get::<String>(0)?)?))
    }
}
