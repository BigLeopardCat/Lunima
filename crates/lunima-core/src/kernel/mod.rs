//! Persistent execution shared by all hosts and storage backends.
use crate::{
    Action, Answer, CommandError, CompletionPolicy, Control, Decision, Event, Grant, Host, Model,
    ObservedOutput, PendingReceipt, Reconciliation, Result, Snapshot, TaskContext, TaskOptions,
    TaskSummary, ToolCall,
};
use serde::Deserialize;
#[cfg(feature = "sqlite")]
use std::path::Path;
use uuid::Uuid;

mod agents;
mod approval;
mod background;
mod context;
mod control;
mod conversation_message;
mod delivery;
mod follow_up;
mod initiative;
mod input;
mod limits;
mod memory;
mod metrics;
mod plan;
mod recovery;
mod runtime;
mod steering;
mod storage;
mod task_timer;
mod trace;
use trace::{event, operation_event};
mod wait;
pub use runtime::{Runtime, Scheduler};
pub use storage::Database;
use storage::{Db, StorageError, Transaction, params};

impl Event {
    fn from_row(row: &storage::Row) -> Result<Self> {
        Ok(Self {
            sequence: row.get(0)?,
            kind: row.get(1)?,
            detail: row.get(2)?,
        })
    }
}

impl<'a> ToolCall<'a> {
    fn new(task: &'a Snapshot, pending: &'a PendingReceipt) -> Self {
        Self {
            operation: &pending.operation,
            task: &task.id,
            version: pending.version,
            context: task.context.as_ref(),
        }
    }
}

pub struct Kernel {
    db: Db,
}

enum StepNotice {
    ModelStarted,
    ModelReturned(std::time::Duration),
    Dispatched,
    ToolReturned(std::time::Duration),
    TimerScheduled,
}

impl Kernel {
    #[cfg(feature = "sqlite")]
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_database(&Database::sqlite(path))
    }

    pub fn open_database(database: &Database) -> Result<Self> {
        let mut session = Self::session(database)?;
        session.db.migrate()?;
        Ok(session)
    }

    /// Open an independent connection to an initialized database.
    pub fn session(database: &Database) -> Result<Self> {
        Ok(Self {
            db: database.connect()?,
        })
    }

    pub fn submit(&mut self, command: &str, goal: &str, grants: &[Grant]) -> Result<String> {
        self.submit_with_checkpoint(command, goal, grants, None)
    }

    /// Optionally hold the first proposed call to the named tool before dispatch.
    pub fn submit_with_checkpoint(
        &mut self,
        command: &str,
        goal: &str,
        grants: &[Grant],
        pause_before: Option<&str>,
    ) -> Result<String> {
        self.submit_scoped(command, goal, grants, pause_before, None)
    }

    pub fn submit_scoped(
        &mut self,
        command: &str,
        goal: &str,
        grants: &[Grant],
        pause_before: Option<&str>,
        required_delivery: Option<&Grant>,
    ) -> Result<String> {
        self.submit_task(
            command,
            goal,
            grants,
            None,
            TaskOptions {
                pause_before,
                required_delivery,
            },
            &crate::ExecutionLimits::default(),
        )
    }

    fn submit_task(
        &mut self,
        command: &str,
        goal: &str,
        grants: &[Grant],
        context: Option<&TaskContext>,
        options: TaskOptions<'_>,
        limits: &crate::ExecutionLimits,
    ) -> Result<String> {
        limits::validate(limits)?;
        if command.trim().is_empty() || goal.trim().is_empty() {
            return Err("command and goal must not be empty".into());
        }
        let tx = self.db.write(None, Some(command))?;
        let previous: Option<(String, String, Option<String>)> = tx.optional(
            "SELECT t.id,t.submission,c.tool FROM tasks t LEFT JOIN checkpoints c ON c.task=t.id
                 WHERE t.command=?1",
            params![command],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if let Some((id, original, original_tool)) = previous {
            if original != serde_json::to_string(&(goal, grants))?
                || context::get(&tx, &id)?.as_ref() != context
                || original_tool.as_deref() != options.pause_before
                || delivery::requirement(&tx, &id, 1)?.as_ref() != options.required_delivery
                || limits::original(&tx, &id)? != *limits
            {
                return Err(CommandError::Conflict(
                    "command ID conflict: original submission preserved".into(),
                )
                .into());
            }
            return Ok(id);
        }
        if tx.exists("SELECT 1 FROM controls WHERE command=?1", params![command])? {
            return Err(CommandError::Conflict("command ID conflict".into()).into());
        }
        let id = insert_task(&tx, command, goal, grants, context, options)?;
        if *limits != crate::ExecutionLimits::default() {
            let policy = serde_json::to_string(limits)?;
            tx.execute(
                "INSERT INTO task_limits(task,original,policy) VALUES(?1,?2,?2)",
                params![id, policy],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn change_cursor(&self) -> Result<i64> {
        let sql = match &self.db {
            #[cfg(feature = "sqlite")]
            Db::Sqlite(_) => "SELECT COALESCE(MAX(rowid),0) FROM events",
            // Independent PostgreSQL transactions may commit out of identity order.
            #[cfg(feature = "postgres-store")]
            Db::Postgres(_) => "SELECT COUNT(*) FROM events",
        };
        self.db.one(sql, params![], |r| r.get(0))
    }

    pub fn list(&self) -> Result<Vec<TaskSummary>> {
        self.list_tasks(false)
    }

    /// Desktop conversation list. Hosts serving multiple users must also scope listing to the caller.
    pub fn visible_tasks(&self) -> Result<Vec<TaskSummary>> {
        self.list_tasks(true)
    }

    fn list_tasks(&self, visible_only: bool) -> Result<Vec<TaskSummary>> {
        self.db.all(
            "SELECT t.id,CASE WHEN ?1=1 AND b.published=1 THEN t.artifact ELSE t.goal END,t.state,t.version,c.tenant,c.subject,c.conversation,c.agent FROM tasks t
             LEFT JOIN task_context c ON c.task=t.id LEFT JOIN background_checks b ON b.task=t.id
             WHERE (?1=0 OR b.task IS NULL OR b.published=1) ORDER BY t.rowid DESC",
            params![visible_only],
            |r| {
                Ok(TaskSummary {
                    id: r.get(0)?,
                    goal: r.get(1)?,
                    state: r.get(2)?,
                    version: r.get(3)?,
                    context: match r.get::<Option<String>>(4)? {
                        Some(tenant) => Some(TaskContext { tenant, subject:r.get(5)?, conversation:r.get(6)?, agent:r.get(7)? }),
                        None => None,
                    },
                })
            },
        )
    }

    pub fn snapshot(&mut self, id: &str) -> Result<Snapshot> {
        self.snapshot_for_step(id, None).map(|(task, _)| task)
    }

    fn snapshot_for_step(&mut self, id: &str, claimed: Option<i64>) -> Result<(Snapshot, bool)> {
        let tx = self.db.read()?;
        let (mut task, has_timers, first_model_pending, worker_started) = tx.one(
            &format!("SELECT t.id,t.goal,t.version,t.state,t.observations,t.artifact,t.problem,t.grants,u.task,b.task,
             CASE WHEN EXISTS (SELECT 1 FROM task_timers w WHERE w.task=t.id AND w.version=t.version) THEN 1 ELSE 0 END,
             (SELECT feedback FROM tool_feedback f WHERE f.task=t.id AND f.version=t.version),
             (SELECT policy FROM task_limits WHERE task=t.id),
             CASE WHEN m.task IS NOT NULL AND m.started_at_ms IS NULL THEN 1 ELSE 0 END,
             CASE WHEN m.version=?2 AND m.worker_started_at_ms IS NULL THEN {} END
             FROM tasks t LEFT JOIN urgent_tasks u ON u.task=t.id LEFT JOIN background_checks b ON b.task=t.id
             LEFT JOIN first_model_calls m ON m.task=t.id AND m.version=t.version WHERE t.id=?1", tx.clock_ms_sql()),
            params![id,claimed.unwrap_or_default()],
            |r| {
                Ok((Snapshot {
                    id: r.get(0)?,
                    goal: r.get(1)?,
                    version: r.get(2)?,
                    state: r.get(3)?,
                    observations: serde_json::from_str(&r.get::<String>(4)?)?,
                    tools: Vec::new(),
                    limits: r.get::<Option<String>>(12)?.map(|s| serde_json::from_str(&s)).transpose()?,
                    tool_feedback: r.get::<Option<String>>(11)?.map(|json| serde_json::from_str(&json)).transpose()?,
                    background_check: r.get::<Option<String>>(9)?.is_some(),
                    memories: Vec::new(),
                    artifact: r.get(5)?,
                    problem: r.get(6)?,
                    grants: serde_json::from_str(&r.get::<String>(7)?)?,
                    urgent: r.get::<Option<String>>(8)?.is_some(),
                    context: None,
                    cursor: 0,
                    pending_receipts: Vec::new(),
                    delivery: None,
                    answers: Vec::new(),
                    input_requests: Vec::new(),
                    delegates: Vec::new(),
                    requested_by: None,
                    progress: None,
                    waiting_on: Vec::new(),
                    timers: Vec::new(),
                    plan: None,
                    prior_plan: None,
                }, r.get::<bool>(10)?,r.get::<bool>(13)?,r.get::<Option<i64>>(14)?))
            },
        )?;
        if has_timers {
            task.timers = task_timer::list(&tx, id, task.version)?;
        }
        task.context = context::get(&tx, id)?;
        task.plan = plan::latest(&tx, id, task.version)?;
        if task.version > 1 && task.plan.is_none() {
            let latest = tx.optional(
                "SELECT feedback FROM task_steering WHERE task=?1 AND version=?2",
                params![id, task.version],
                |r| r.get::<String>(0),
            )?;
            if let Some(json) = latest
                && serde_json::from_str::<crate::SteeringMessage>(&json)?.mode
                    == crate::SteeringMode::Append
            {
                task.prior_plan = plan::latest(&tx, id, task.version - 1)?;
            }
        }
        if let Some(ctx) = &task.context {
            task.memories = memory::for_task(&tx, ctx, &task.grants)?;
        }
        task.pending_receipts = tx.all(
            "SELECT a.operation,a.version,a.action,r.evidence FROM actions a
            LEFT JOIN receipt_reviews r ON r.operation=a.operation
            WHERE a.task=?1 AND a.output IS NULL ORDER BY a.rowid",
            params![id],
            |r| {
                Ok(PendingReceipt {
                    operation: r.get(0)?,
                    version: r.get(1)?,
                    action: serde_json::from_str(&r.get::<String>(2)?)?,
                    evidence: r.get(3)?,
                })
            },
        )?;
        task.delivery = delivery::get(&tx, id, task.version)?;
        task.input_requests = input::list(&tx, id, task.version)?;
        task.delegates = agents::replies(&tx, id, task.version)?;
        if task.state == "waiting" {
            task.waiting_on = wait::reasons(&tx, &task)?;
        }
        task.requested_by = tx.optional(
            "SELECT parent FROM agent_requests WHERE child=?1",
            params![id],
            |r| r.get(0),
        )?;
        if task.state == "running" {
            task.progress = tx.optional(
                "SELECT text FROM task_progress WHERE task=?1 AND version=?2",
                params![id, task.version],
                |r| r.get(0),
            )?;
        }
        task.answers = tx.all(
            "SELECT detail FROM events WHERE task=?1 AND kind='answered' ORDER BY sequence",
            params![id],
            |r| {
                #[derive(Deserialize)]
                struct AnswerEvent {
                    version: i64,
                    change: Control,
                }
                let e: AnswerEvent = serde_json::from_str(&r.get::<String>(0)?)?;
                match e.change {
                    Control::RecordAnswer { question, text } => Ok(Answer {
                        version: e.version,
                        question,
                        text,
                    }),
                    _ => Err("invalid answer event".into()),
                }
            },
        )?;
        task.cursor = tx.one(
            "SELECT COALESCE(MAX(sequence),0) FROM events WHERE task=?1",
            params![id],
            |r| r.get(0),
        )?;
        tx.commit()?;
        if let Some(start) = worker_started {
            // The claim timestamp comes from the first DB read, before loading this goal's context.
            self.db.execute("UPDATE first_model_calls SET worker_started_at_ms=?3 WHERE task=?1 AND version=?2 AND worker_started_at_ms IS NULL",
                            params![id,task.version,start])?;
        }
        Ok((task, first_model_pending))
    }

    pub fn events(&self, id: &str, after: i64) -> Result<Vec<Event>> {
        self.db.all(
            "SELECT sequence,kind,detail FROM events WHERE task=?1 AND sequence>?2 ORDER BY sequence",
            params![id,after],Event::from_row,
        )
    }

    /// Advance a manually driven, single-owner kernel by one step. Use Runtime for concurrent hosting.
    pub fn tick(&mut self, model: &impl Model, host: &impl Host) -> Result<bool> {
        self.tick_with_completion(model, host, &ObservedOutput)
    }

    /// Advance one step with the same artifact policy used by a concurrent runtime.
    pub fn tick_with_completion(
        &mut self,
        model: &impl Model,
        host: &impl Host,
        completion: &dyn CompletionPolicy,
    ) -> Result<bool> {
        if let Some((task, due)) = self.next_task_timer()?
            && due <= self.db.unix_time_ms()?
        {
            self.resume_due_timer(&task)?;
        }
        let Some((_, id, version)) = self.ready(0, 1)?.into_iter().next() else {
            return Ok(false);
        };
        self.step(&id, version, model, host, completion, &|_| {})?;
        Ok(true)
    }

    fn step(
        &mut self,
        id: &str,
        claimed_version: i64,
        model: &impl Model,
        host: &impl Host,
        completion: &dyn CompletionPolicy,
        notify: &impl Fn(StepNotice),
    ) -> Result<()> {
        let (mut task, mut first_model_pending) =
            self.snapshot_for_step(id, Some(claimed_version))?;
        if task.version != claimed_version {
            return Ok(());
        }
        if task.state == "waiting" && self.reconcile_prior_operation(&task, host)? {
            return Ok(());
        }
        if (task.state == "waiting" || (task.state == "running" && !task.delegates.is_empty()))
            && self.resume_agents(&task)?
        {
            (task, first_model_pending) = self.snapshot_for_step(id, Some(claimed_version))?;
        }
        if task.version != claimed_version || !matches!(task.state.as_str(), "accepted" | "running")
        {
            return Ok(());
        }
        let version = task.version;
        if let Err(error) = self.advance(task, model, host, completion, notify, first_model_pending)
        {
            // A storage failure after tool execution must leave the durable
            // dispatch recoverable when the executor is restarted.
            if error.downcast_ref::<StorageError>().is_some() {
                return Err(error);
            }
            let tx = self.db.write(Some(id), None)?;
            if tx.execute(
                "UPDATE tasks SET state='failed',problem=?2 WHERE id=?1 AND version=?3
                 AND state IN ('accepted','running')",
                params![id, error.to_string(), version],
            )? == 1
            {
                event(&tx, id, "failed", &error.to_string())?;
            }
            tx.commit()?;
        }
        Ok(())
    }

    fn advance(
        &mut self,
        mut task: Snapshot,
        model: &impl Model,
        host: &impl Host,
        completion: &dyn CompletionPolicy,
        notify: &impl Fn(StepNotice),
        first_model_pending: bool,
    ) -> Result<()> {
        let pending = task
            .pending_receipts
            .iter()
            .find(|p| p.version == task.version);
        let (action, retry) = if let Some(pending) = pending {
            match Self::lookup(host, &task, pending) {
                Reconciliation::Applied(output) => {
                    return self.record_output(&task.id, pending, &output, true);
                }
                Reconciliation::Unknown(reason) => {
                    return self.hold_for_review(&task.id, pending, &reason);
                }
                Reconciliation::SafeToRetry => {}
            }
            (pending.action.clone(), Some(pending.operation.as_str()))
        } else if let Some(delivery) = task.delivery.as_ref().filter(|d| d.authorizes(&task.id)) {
            if let Some(output) = &delivery.result {
                // The proposed content already passed the host policy. The final artifact here
                // is the receipt of the approved external operation.
                return self.complete(&task, output, &ObservedOutput);
            }
            (delivery.action.clone(), None)
        } else {
            let proposal: Option<String> = self.db.one(
                "SELECT COALESCE(
                   (SELECT action FROM action_approvals WHERE task=?1 AND version=?2 AND state='approved'),
                   (SELECT proposal FROM checkpoints WHERE task=?1 AND released=1 AND proposed_version=?2))",
                params![task.id, task.version],
                |r| r.get(0),
            )?;
            let decision = match proposal {
                Some(json) => Decision::Act(serde_json::from_str(&json)?),
                None => {
                    if let Some(deadline) = task.limits.as_ref().and_then(|l| l.deadline_ms)
                        && self.db.unix_time_ms()? >= deadline
                        && self.hold_expired_deadline(&task)?
                    {
                        return Ok(());
                    }
                    task.tools = task
                        .grants
                        .iter()
                        .filter_map(|grant| {
                            host.tool_definition(grant)
                                .map(|definition| crate::GrantedTool {
                                    grant: grant.clone(),
                                    definition: definition.clone(),
                                })
                        })
                        .collect();
                    self.model_decision(&task, model, first_model_pending, notify)?
                }
            };
            let pending_peers = task
                .delegates
                .iter()
                .any(|peer| matches!(peer.state.as_str(), "accepted" | "running" | "waiting"));
            match decision {
                Decision::Complete(_)
                | Decision::RequestInput(_)
                | Decision::Delegate(_)
                | Decision::RequestDelivery(_)
                | Decision::AwaitPeers
                | Decision::WaitUntil { .. }
                    if task.background_check =>
                {
                    return Err("background checks can only dispatch granted tools or conclude their research".into());
                }
                Decision::AwaitPeers => return self.await_peers(&task),
                Decision::WaitUntil { key, due_at_ms } => {
                    if self.wait_until(&task, &key, due_at_ms)? {
                        notify(StepNotice::TimerScheduled);
                    }
                    return Ok(());
                }
                Decision::Complete(_) | Decision::RequestDelivery(_) if pending_peers => {
                    return self.await_peers(&task);
                }
                Decision::UpdatePlan(plan) => return self.update_plan(&task, plan),
                Decision::ConcludeCheck(finding) => return self.conclude_check(&task, finding),
                Decision::Act(ref action)
                    if matches!(
                        action.tool.as_str(),
                        "conversation.notify" | "memory.recall" | "memory.recall_conversation"
                    ) =>
                {
                    return Err("this capability is interpreted by the kernel".into());
                }
                Decision::Complete(artifact) => return self.complete(&task, &artifact, completion),
                Decision::Act(action) => (action, None),
                Decision::RequestDelivery(request) => {
                    let scoped = task.grants.iter().any(|grant| {
                        grant.tool == request.action.tool
                            && grant.resource == request.action.resource
                    }) || self.required_delivery(&task.id, task.version)?.is_some_and(
                        |grant| {
                            grant.tool == request.action.tool
                                && grant.resource == request.action.resource
                        },
                    );
                    if scoped && host.supports(&request.action) {
                        let issues = host.validate_input(&request.action);
                        if !issues.is_empty() {
                            return self.reject_tool_input(&task, &request.action, issues);
                        }
                    }
                    return self.request_delivery(&task, request, completion);
                }
                Decision::RequestInput(question) => return self.request_input(&task, &question),
                Decision::Delegate(questions) => return self.delegate(&task, &questions),
            }
        };
        if task.background_check
            && (action.tool == "conversation.notify"
                || task
                    .grants
                    .iter()
                    .find(|g| g.tool == action.tool && g.resource == action.resource)
                    .and_then(|g| host.tool_definition(g))
                    .is_some_and(|d| d.effect == crate::ToolEffect::Write))
        {
            return Err(
                "private research cannot dispatch a write or contact the user directly".into(),
            );
        }
        // Read provider metadata outside the transaction. None means no installed capability.
        let overlap = host
            .supports(&action)
            .then(|| host.can_overlap_revision(&action));
        if retry.is_none()
            && overlap.is_some()
            && (task
                .grants
                .iter()
                .any(|g| g.tool == action.tool && g.resource == action.resource)
                || task
                    .delivery
                    .as_ref()
                    .is_some_and(|d| d.authorizes(&task.id) && d.action == action))
        {
            let issues = host.validate_input(&action);
            if !issues.is_empty() {
                return self.reject_tool_input(&task, &action, issues);
            }
        }
        let Some(operation) = self.dispatch(&task, &action, retry, overlap)? else {
            return Ok(());
        };
        notify(StepNotice::Dispatched);
        // Outside the transaction. A crash leaves the original operation ID
        // available for reconciliation. A revised goal cannot reuse its output.
        let pending = PendingReceipt {
            operation,
            version: task.version,
            action,
            evidence: None,
        };
        let started = std::time::Instant::now();
        let output = host.execute_for(&ToolCall::new(&task, &pending), &pending.action);
        notify(StepNotice::ToolReturned(started.elapsed()));
        match output {
            Ok(output) => self.record_output(&task.id, &pending, &output, false),
            Err(error) => match Self::lookup(host, &task, &pending) {
                Reconciliation::Applied(output) => {
                    self.record_output(&task.id, &pending, &output, true)
                }
                Reconciliation::Unknown(reason) => {
                    self.hold_for_review(&task.id, &pending, &format!("{error}: {reason}"))
                }
                Reconciliation::SafeToRetry
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut) =>
                {
                    self.hold_for_review(
                        &task.id,
                        &pending,
                        &format!("{error}; recheck before retrying"),
                    )
                }
                Reconciliation::SafeToRetry => {
                    Err(format!("{} failed: {error}", pending.action.tool).into())
                }
            },
        }
    }

    fn reject_tool_input(
        &mut self,
        task: &Snapshot,
        action: &Action,
        issues: Vec<crate::FieldIssue>,
    ) -> Result<()> {
        let tx = self.db.write(Some(&task.id), None)?;
        if !tx.exists(
            "SELECT 1 FROM tasks WHERE id=?1 AND version=?2 AND state IN ('accepted','running')",
            params![task.id, task.version],
        )? {
            return Ok(());
        }
        let attempt = task.tool_feedback.as_ref().map_or(1, |f| f.attempt + 1);
        let feedback = crate::ToolFeedback {
            attempt,
            issues,
            tool: action.tool.clone(),
            resource: action.resource.clone(),
        };
        let json = serde_json::to_string(&feedback)?;
        tx.execute(
            "INSERT INTO tool_feedback(task,version,feedback) VALUES(?1,?2,?3)
            ON CONFLICT(task,version) DO UPDATE SET feedback=excluded.feedback",
            params![task.id, task.version, json],
        )?;
        event(&tx, &task.id, "tool_input_rejected", &json)?;
        if attempt >= 3 {
            let reason = "structured arguments failed validation three times";
            tx.execute(
                "UPDATE tasks SET state='failed',problem=?2 WHERE id=?1",
                params![task.id, reason],
            )?;
            event(&tx, &task.id, "failed", reason)?;
        }
        tx.commit()
    }

    fn dispatch(
        &mut self,
        task: &Snapshot,
        action: &Action,
        retry: Option<&str>,
        overlap: Option<bool>,
    ) -> Result<Option<String>> {
        let tx = self.db.write(Some(&task.id), None)?;
        let (version, state, json, limits): (i64, String, String, Option<String>) = tx.one(
            "SELECT t.version,t.state,t.grants,l.policy FROM tasks t LEFT JOIN task_limits l ON l.task=t.id WHERE t.id=?1",
            params![&task.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if version != task.version || !matches!(state.as_str(), "accepted" | "running") {
            return Ok(None);
        }
        let grants: Vec<Grant> = serde_json::from_str(&json)?;
        let delivery = delivery::get(&tx, &task.id, version)?
            .filter(|d| d.authorizes(&task.id) && d.action == *action && d.result.is_none());
        if delivery.is_none()
            && !grants
                .iter()
                .any(|g| g.tool == action.tool && g.resource == action.resource)
        {
            return Err("action outside host grant".into());
        }
        let overlap = overlap.ok_or_else(|| format!("tool is unavailable: {}", action.tool))?;
        if let Some(policy) = limits
            && limits::hold_if_exhausted(
                &tx,
                &task.id,
                &serde_json::from_str(&policy)?,
                retry.is_none(),
            )?
        {
            tx.commit()?;
            return Ok(None);
        }
        if task.tool_feedback.is_some() {
            tx.execute(
                "DELETE FROM tool_feedback WHERE task=?1 AND version=?2",
                params![task.id, version],
            )?;
        }
        if let Some(operation) = retry {
            if delivery.as_ref().is_some_and(|d| d.id != operation) {
                return Err("delivery operation does not match the approved request".into());
            }
            tx.commit()?;
            return Ok(Some(operation.to_owned()));
        }
        let proposal = serde_json::to_string(action)?;
        if tx.execute(
            "UPDATE checkpoints SET proposed_version=?2,proposal=?3
             WHERE task=?1 AND tool=?4 AND released=0",
            params![task.id, version, proposal, action.tool],
        )? == 1
        {
            let reason = format!(
                "paused before dispatch of {}; release the checkpoint to continue",
                action.tool
            );
            tx.execute(
                "UPDATE tasks SET state='waiting',problem=?2 WHERE id=?1",
                params![task.id, reason],
            )?;
            let detail = serde_json::json!({"version": version, "action": action});
            event(&tx, &task.id, "before_dispatch", &detail.to_string())?;
            tx.commit()?;
            return Ok(None);
        }
        let operation = match delivery {
            Some(delivery) => delivery.id,
            None => match approval::operation(&tx, task, action, &proposal)? {
                Some(operation) => operation,
                None => {
                    tx.commit()?;
                    return Ok(None);
                }
            },
        };
        tx.execute(
            "INSERT INTO actions(operation,task,version,action) VALUES(?1,?2,?3,?4)",
            params![operation, task.id, version, proposal],
        )?;
        if overlap {
            tx.execute(
                "INSERT INTO overlap_actions(operation) VALUES(?1)",
                params![operation],
            )?;
        }
        tx.execute("UPDATE checkpoints SET proposal=NULL WHERE task=?1 AND released=1 AND proposal IS NOT NULL", params![&task.id])?;
        tx.execute(
            "UPDATE tasks SET state='running' WHERE id=?1",
            params![&task.id],
        )?;
        operation_event(
            &tx,
            &task.id,
            "dispatched",
            &serde_json::to_string(&(&operation, action))?,
            &operation,
        )?;
        tx.commit()?;
        Ok(Some(operation))
    }

    fn complete(
        &mut self,
        task: &Snapshot,
        artifact: &str,
        completion: &dyn CompletionPolicy,
    ) -> Result<()> {
        plan::check_finished(task)?;
        completion.validate(task, artifact)?;
        let tx = self.db.write(Some(&task.id), None)?;
        if delivery::requirement(&tx, &task.id, task.version)?.is_some()
            && !delivery::get(&tx, &task.id, task.version)?
                .is_some_and(|d| d.authorizes(&task.id) && d.result.as_deref() == Some(artifact))
        {
            return Err("completion requires the approved delivery receipt".into());
        }
        if tx.execute(
            "UPDATE tasks SET state='completed',artifact=?2 WHERE id=?1 AND version=?3
                       AND state IN ('accepted','running')",
            params![task.id, artifact, task.version],
        )? == 1
        {
            event(&tx, &task.id, "completed", artifact)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn insert_task(
    tx: &Transaction<'_>,
    command: &str,
    goal: &str,
    grants: &[Grant],
    context: Option<&TaskContext>,
    options: TaskOptions<'_>,
) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    let submission = serde_json::to_string(&(goal, grants))?;
    tx.execute(
        "INSERT INTO tasks(id,command,submission,goal,grants,state) VALUES(?1,?2,?3,?4,?5,'accepted')",
        params![id, command, submission, goal, serde_json::to_string(grants)?],
    )?;
    if let Some(ctx) = context {
        tx.execute(
            "INSERT INTO task_context(task,tenant,subject,conversation,agent) VALUES(?1,?2,?3,?4,?5)",
            params![id, ctx.tenant, ctx.subject, ctx.conversation, ctx.agent],
        )?;
    }
    if let Some(tool) = options.pause_before {
        if !grants.iter().any(|grant| grant.tool == tool) {
            return Err("checkpoint tool must be in the task grant".into());
        }
        tx.execute(
            "INSERT INTO checkpoints(task,tool) VALUES(?1,?2)",
            params![id, tool],
        )?;
    }
    event(tx, &id, "accepted", goal)?;
    delivery::set_requirement(tx, &id, 1, options.required_delivery)?;
    Ok(id)
}
