use super::{
    Kernel, StepNotice,
    storage::{Value, params},
};
use crate::{
    CommandError, Decision, FirstDispatchTiming, Model, ModelRateLimited, Result, Snapshot,
    TaskContext,
};
use std::{collections::HashSet, time::Instant};

impl Kernel {
    pub(super) fn model_decision(
        &self,
        task: &Snapshot,
        model: &impl Model,
        first: bool,
        notify: &impl Fn(StepNotice),
    ) -> Result<Decision> {
        // The row is created on admission. Older databases may contain tasks with no recorded
        // first callback. Leave those times unknown instead of timing a later call as the first.
        let recorded = first && self.db.execute(&format!(
            "UPDATE first_model_calls SET started_at_ms={} WHERE task=?1 AND version=?2 AND started_at_ms IS NULL",
            self.db.clock_ms_sql()),params![task.id,task.version])? == 1;
        let started = Instant::now();
        notify(StepNotice::ModelStarted);
        let decision = model.next(task);
        let elapsed = started.elapsed();
        notify(StepNotice::ModelReturned(elapsed));
        if recorded {
            let outcome = match &decision {
                Ok(_) => "returned",
                Err(error) if error.is::<ModelRateLimited>() => "rate_limited",
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut) =>
                {
                    "timeout"
                }
                Err(_) => "error",
            };
            self.db.execute(
                &format!(
                    "UPDATE first_model_calls SET finished_at_ms={},elapsed_ms=?3,outcome=?4
                WHERE task=?1 AND version=?2",
                    self.db.clock_ms_sql()
                ),
                params![
                    task.id,
                    task.version,
                    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
                    outcome
                ],
            )?;
        }
        decision
    }

    pub fn first_dispatch_timing_in_context(
        &self,
        ctx: &TaskContext,
        task: &str,
        version: Option<i64>,
    ) -> Result<FirstDispatchTiming> {
        if version.is_some_and(|n| n < 1) {
            return Err("goal version must be positive".into());
        }
        self.db.optional(
            "WITH goal AS (
                SELECT t.id,CASE WHEN ?6=0 THEN t.version ELSE ?6 END AS v FROM tasks t JOIN task_context c ON c.task=t.id
                WHERE t.id=?1 AND c.tenant=?2 AND c.subject=?3 AND c.conversation=?4 AND c.agent=?5 AND t.version>=?6
             ), first_dispatch AS (
                SELECT e.occurred_at_ms,e.operation FROM events e JOIN goal g ON e.task=g.id AND e.goal_version=g.v
                WHERE e.kind='dispatched' ORDER BY e.sequence LIMIT 1)
             SELECT g.v,
                (SELECT e.occurred_at_ms FROM events e WHERE e.task=g.id AND e.goal_version=g.v
                 AND e.kind IN ('accepted','revised','steered') ORDER BY e.sequence LIMIT 1),
                m.worker_started_at_ms,m.started_at_ms,m.finished_at_ms,m.elapsed_ms,m.outcome,d.occurred_at_ms,
                (SELECT e.occurred_at_ms FROM events e WHERE e.task=g.id AND e.operation=d.operation
                 AND e.kind='observed' ORDER BY e.sequence LIMIT 1)
             FROM goal g LEFT JOIN first_model_calls m ON m.task=g.id AND m.version=g.v LEFT JOIN first_dispatch d ON 1=1",
            params![task,ctx.tenant,ctx.subject,ctx.conversation,ctx.agent,version.unwrap_or_default()],
            |r| Ok(FirstDispatchTiming {
                version:r.get(0)?, admitted_at_ms:r.get(1)?, worker_started_at_ms:r.get(2)?, model_started_at_ms:r.get(3)?,
                model_finished_at_ms:r.get(4)?, model_elapsed_ms:r.get(5)?, model_outcome:r.get(6)?,
                dispatched_at_ms:r.get(7)?, observed_at_ms:r.get(8)?,
            }),
        )?.ok_or_else(|| CommandError::NotFound.into())
    }

    pub(super) fn queued(&self, active: HashSet<(String, i64)>) -> Result<i64> {
        let runnable = if self.ordinary_queue()? {
            "SELECT id,version FROM tasks WHERE state IN ('accepted','running')"
        } else {
            super::agents::RUNNABLE
        };
        if active.is_empty() {
            return self.db.one(
                &format!("SELECT COUNT(*) FROM ({runnable}) r"),
                params![],
                |r| r.get(0),
            );
        }
        // The subtracted set is bounded by the number of workers, even with a large backlog.
        let mut values = Vec::with_capacity(active.len());
        let mut args = Vec::with_capacity(active.len() * 2);
        for (task, version) in active {
            values.push(format!("(?{},?{})", args.len() + 1, args.len() + 2));
            args.push(Value::Text(task));
            args.push(Value::Number(version));
        }
        self.db.one(
            &format!(
                "WITH active(id,version) AS (VALUES {}) SELECT COUNT(*) FROM ({runnable}) r
            WHERE (r.id,r.version) NOT IN (SELECT id,version FROM active)",
                values.join(",")
            ),
            &args,
            |r| r.get(0),
        )
    }
}
