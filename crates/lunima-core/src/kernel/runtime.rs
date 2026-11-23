//! A single scheduler per database with independent, bounded model/tool workers.
use super::{
    Database, Kernel, StepNotice,
    storage::{OwnerLock, params},
};
use crate::{CompletionPolicy, Event, Host, Model, ObservedOutput, Result, TaskContext};
use std::{
    collections::HashSet,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

// Also discover commits made by a host that has no in-process scheduler handle.
const RESCAN_INTERVAL: Duration = Duration::from_secs(2);

enum Deadline {
    FollowUp(String),
    TaskTimer(String),
}

impl Deadline {
    fn next(session: &Kernel) -> Result<Option<(Self, Duration)>> {
        let follow_up = session
            .next_follow_up()?
            .map(|(key, due)| (Self::FollowUp(key), due));
        let timer = session
            .next_task_timer()?
            .map(|(task, due)| (Self::TaskTimer(task), due));
        let Some((deadline, due)) = follow_up
            .into_iter()
            .chain(timer)
            .min_by_key(|(_, due)| *due)
        else {
            return Ok(None);
        };
        let delay = due.saturating_sub(session.db.unix_time_ms()?).max(0);
        Ok(Some((deadline, Duration::from_millis(delay as u64))))
    }

    fn fire(self, session: &mut Kernel) -> Result<bool> {
        match self {
            Self::TaskTimer(task) => session.resume_due_timer(&task),
            Self::FollowUp(key) => match session.fire_follow_up(&key) {
                Ok(crate::FollowUpState::Fired { .. }) => Ok(true),
                Ok(_) => Ok(false),
                // The host may erase the conversation between the scan and this transaction.
                Err(e)
                    if matches!(
                        e.downcast_ref::<crate::CommandError>(),
                        Some(crate::CommandError::NotFound)
                    ) =>
                {
                    Ok(false)
                }
                Err(e) => Err(e),
            },
        }
    }
}

struct Queue {
    // This connection also holds the PostgreSQL session lock. Losing it stops admission.
    owner: Option<(Kernel, OwnerLock)>,
    active: HashSet<(String, i64)>,
    reviews: HashSet<String>,
    cursor: i64,
    slots: i64,
    stopped: bool,
    failure: Option<String>,
}
impl Queue {
    fn claim(&mut self) -> Result<Option<(String, i64)>> {
        let (owner, _lock) = self.owner.as_ref().ok_or("scheduler stopped")?;
        for (cursor, id, version) in
            owner.ready(self.cursor, self.slots + 1 + self.reviews.len() as i64)?
        {
            let key = (id.clone(), version);
            if self.reviews.contains(&id) || self.active.contains(&key) {
                continue;
            }
            if self.active.iter().any(|(task, _)| task == &id)
                && !owner.can_overlap_version(&id, version)?
            {
                continue;
            }
            if self.active.insert(key.clone()) {
                self.cursor = cursor;
                return Ok(Some(key));
            }
        }
        Ok(None)
    }
}

struct Inner {
    queue: Mutex<Queue>,
    ready: Condvar,
    timer_changed: SyncSender<()>,
    changes: (Mutex<u64>, Condvar),
    // Each worker changes its callback phase with no database or scheduler lock.
    phases: Vec<AtomicU8>,
    model_calls: AtomicU64,
    tool_calls: AtomicU64,
    model_micros: AtomicU64,
    tool_micros: AtomicU64,
}

const KERNEL: u8 = 0;
const MODEL: u8 = 1;
const TOOL: u8 = 2;
struct Review<'a> {
    scheduler: &'a Scheduler,
    task: &'a str,
}
impl Drop for Review<'_> {
    fn drop(&mut self) {
        let mut queue = self.scheduler.0.queue.lock().unwrap();
        queue.reviews.remove(self.task);
        self.scheduler.0.ready.notify_all();
    }
}
#[derive(Clone)]
pub struct Scheduler(Arc<Inner>);
impl Scheduler {
    /// Aggregate capacity for the trusted runtime owner. Uses the caller's DB connection
    /// outside the claim lock. Counts and callback totals are sampled while workers continue.
    pub fn metrics(&self, session: &Kernel) -> Result<crate::RuntimeMetrics> {
        let (active, model_slots, tool_slots) = {
            let q = self.0.queue.lock().unwrap();
            let (mut models, mut tools) = (0, 0);
            for phase in &self.0.phases {
                match phase.load(Ordering::Relaxed) {
                    MODEL => models += 1,
                    TOOL => tools += 1,
                    _ => {}
                }
            }
            (q.active.clone(), models, tools)
        };
        Ok(crate::RuntimeMetrics {
            workers: self.0.phases.len(),
            occupied_slots: active.len(),
            queued: session.queued(active)?,
            model_slots,
            tool_slots,
            model_calls: self.0.model_calls.load(Ordering::Relaxed),
            tool_calls: self.0.tool_calls.load(Ordering::Relaxed),
            model_time_ms: self.0.model_micros.load(Ordering::Relaxed) / 1000,
            tool_time_ms: self.0.tool_micros.load(Ordering::Relaxed) / 1000,
        })
    }

    fn record_notice(&self, slot: usize, notice: StepNotice) {
        let phase = &self.0.phases[slot];
        match notice {
            StepNotice::ModelStarted => phase.store(MODEL, Ordering::Relaxed),
            StepNotice::Dispatched => {
                phase.store(TOOL, Ordering::Relaxed);
                self.changed();
            }
            StepNotice::ModelReturned(elapsed) => {
                phase.store(KERNEL, Ordering::Relaxed);
                self.0.model_calls.fetch_add(1, Ordering::Relaxed);
                self.0.model_micros.fetch_add(
                    u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
                    Ordering::Relaxed,
                );
            }
            StepNotice::ToolReturned(elapsed) => {
                phase.store(KERNEL, Ordering::Relaxed);
                self.0.tool_calls.fetch_add(1, Ordering::Relaxed);
                self.0.tool_micros.fetch_add(
                    u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
                    Ordering::Relaxed,
                );
            }
            StepNotice::TimerScheduled => self.wake_follow_ups(),
        }
    }
    /// A completed or cancelled task can still have a worker reconciling its last operation.
    pub fn is_processing(&self, task: &str) -> bool {
        let queue = self.0.queue.lock().unwrap();
        queue.reviews.contains(task) || queue.active.iter().any(|(id, _)| id == task)
    }

    /// Wake event subscribers after the host commits a partial result.
    pub fn changed(&self) {
        let (generation, signal) = &self.0.changes;
        let mut generation = generation.lock().unwrap();
        *generation = generation.wrapping_add(1);
        signal.notify_all();
    }

    /// Wait for a local activity hint without querying the event table. A host may share this
    /// wait across subscribers, then read their authorized, durable task cursors separately.
    /// The generation is local to this runtime and can wrap or restart at zero.
    pub fn wait_for_activity(&self, after: u64, timeout: Duration) -> u64 {
        let (generation, signal) = &self.0.changes;
        let (current, _) = signal
            .wait_timeout_while(generation.lock().unwrap(), timeout, |g| *g == after)
            .unwrap();
        *current
    }

    /// Long-poll a persisted event cursor without occupying a model/tool worker.
    pub fn wait_for_change(&self, session: &Kernel, after: i64, timeout: Duration) -> Result<i64> {
        Ok(self
            .wait_until(timeout, || {
                let cursor = session.change_cursor()?;
                Ok((cursor != after).then_some(cursor))
            })?
            .unwrap_or(after))
    }

    /// Return at most one page of durable events for this authorized task.
    /// An unrelated chat can wake the condition variable without leaking its events or ending the wait.
    pub fn wait_for_task_events(
        &self,
        session: &Kernel,
        ctx: &TaskContext,
        task: &str,
        after: i64,
        limit: i64,
        timeout: Duration,
    ) -> Result<Vec<Event>> {
        Ok(self
            .wait_until(timeout, || {
                let page = session.event_page_in_context(ctx, task, after, limit)?;
                Ok((!page.is_empty()).then_some(page))
            })?
            .unwrap_or_default())
    }

    fn wait_until<T>(
        &self,
        timeout: Duration,
        mut read: impl FnMut() -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        let (generation, signal) = &self.0.changes;
        let start = Instant::now();
        loop {
            let before = *generation.lock().unwrap();
            if let Some(value) = read()? {
                return Ok(Some(value));
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Ok(None);
            }
            let guard = generation.lock().unwrap();
            drop(
                signal
                    .wait_timeout_while(guard, remaining.min(RESCAN_INTERVAL), |g| *g == before)
                    .unwrap(),
            );
        }
    }
    /// Prompt a worker to discover newly runnable tasks.
    pub fn wake(&self) {
        // Pair the notification with the claim/wait transition to avoid lost wakeups.
        let _guard = self.0.queue.lock().unwrap();
        self.0.ready.notify_one();
        self.changed();
    }

    /// Prompt the timer to reload its earliest deadline after scheduling or revocation.
    pub fn wake_follow_ups(&self) {
        let _ = self.0.timer_changed.try_send(());
    }

    fn stop(&self, failure: Option<String>) {
        let mut queue = self.0.queue.lock().unwrap();
        if let Some(error) = failure {
            queue.failure.get_or_insert(error);
        }
        queue.stopped = true;
        self.0.ready.notify_all();
        self.changed();
        self.wake_follow_ups();
    }

    fn run_deadlines(&self, mut session: Kernel, changed: Receiver<()>) -> Result<()> {
        loop {
            if self.0.queue.lock().unwrap().stopped {
                return Ok(());
            }
            let delay = match Deadline::next(&session)? {
                Some((deadline, remaining)) if remaining.is_zero() => {
                    if deadline.fire(&mut session)? {
                        self.wake();
                    }
                    continue;
                }
                Some((_, remaining)) => remaining.min(RESCAN_INTERVAL),
                None => RESCAN_INTERVAL,
            };
            // A buffered notification survives the interval between the DB read and this wait.
            if changed.recv_timeout(delay) == Err(RecvTimeoutError::Disconnected) {
                return Ok(());
            }
        }
    }
    pub fn health(&self) -> Result<()> {
        let q = self.0.queue.lock().unwrap();
        if let Some(error) = &q.failure {
            return Err(error.clone().into());
        }
        if q.stopped {
            return Err("scheduler stopped".into());
        }
        Ok(())
    }
    /// Serialize operator reconciliation with the worker that owns this task.
    pub fn recheck(
        &self,
        session: &mut Kernel,
        id: &str,
        operation: &str,
        host: &impl Host,
    ) -> Result<crate::Snapshot> {
        let claimed = {
            let mut queue = self.0.queue.lock().unwrap();
            if queue.stopped {
                return Err("scheduler stopped".into());
            }
            !queue.active.iter().any(|(task, _)| task == id) && queue.reviews.insert(id.to_owned())
        };
        if !claimed {
            if !session.db.exists(
                "SELECT 1 FROM actions WHERE task=?1 AND operation=?2",
                params![id, operation],
            )? {
                return Err("no such operation for this task".into());
            }
            return session.snapshot(id);
        }
        let _review = Review {
            scheduler: self,
            task: id,
        };
        session.recheck(id, operation, host)
    }
    fn run(
        &self,
        slot: usize,
        mut session: Kernel,
        model: &impl Model,
        host: &impl Host,
        completion: &dyn CompletionPolicy,
    ) -> Result<()> {
        loop {
            let id = {
                let mut q = self.0.queue.lock().unwrap();
                loop {
                    if q.stopped {
                        return Ok(());
                    }
                    if let Some(id) = q.claim()? {
                        // Let another free slot inspect a backlog, without waking the whole pool.
                        self.0.ready.notify_one();
                        break id;
                    }
                    q = self.0.ready.wait_timeout(q, RESCAN_INTERVAL).unwrap().0;
                }
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                session.step(&id.0, id.1, model, host, completion, &|notice| {
                    self.record_notice(slot, notice)
                })
            }))
            .unwrap_or_else(|_| Err("worker panicked; restart to reconcile its operation".into()));
            let mut q = self.0.queue.lock().unwrap();
            self.0.phases[slot].store(KERNEL, Ordering::Relaxed);
            if result.is_err() {
                q.stopped = true;
            }
            q.active.remove(&id);
            self.0.ready.notify_one();
            self.changed();
            result?;
        }
    }
}
pub struct Runtime {
    scheduler: Scheduler,
    threads: Vec<JoinHandle<()>>,
}
impl Runtime {
    pub fn start<M: Model + Send + Sync + 'static, H: Host + Send + Sync + 'static>(
        database: &Database,
        model: Arc<M>,
        host: Arc<H>,
        slots: usize,
    ) -> Result<Self> {
        Self::start_with_completion(database, model, host, slots, Arc::new(ObservedOutput))
    }

    /// Start bounded workers with a host-selected validator for proposed artifacts.
    pub fn start_with_completion<
        M: Model + Send + Sync + 'static,
        H: Host + Send + Sync + 'static,
    >(
        database: &Database,
        model: Arc<M>,
        host: Arc<H>,
        slots: usize,
        completion: Arc<dyn CompletionPolicy>,
    ) -> Result<Self> {
        if !(1..=256).contains(&slots) {
            return Err("worker count must be between 1 and 256".into());
        }
        let mut owner = Kernel::session(database)?;
        let lock = owner.db.scheduler_lock(database)?;
        owner.db.migrate()?;
        let (timer_changed, changes) = mpsc::sync_channel(1);
        let scheduler = Scheduler(Arc::new(Inner {
            queue: Mutex::new(Queue {
                owner: Some((owner, lock)),
                active: HashSet::new(),
                reviews: HashSet::new(),
                cursor: 0,
                slots: slots as i64,
                stopped: false,
                failure: None,
            }),
            ready: Condvar::new(),
            timer_changed,
            changes: (Mutex::new(0), Condvar::new()),
            phases: (0..slots).map(|_| AtomicU8::new(KERNEL)).collect(),
            model_calls: AtomicU64::new(0),
            tool_calls: AtomicU64::new(0),
            model_micros: AtomicU64::new(0),
            tool_micros: AtomicU64::new(0),
        }));
        let mut runtime = Self {
            scheduler,
            threads: Vec::new(),
        };
        // Acquire every connection before any recovered task can reach host code.
        // A partially configured deployment can then release ownership on startup failure.
        let timer_session = Kernel::session(database)?;
        let sessions = (0..slots)
            .map(|_| Kernel::session(database))
            .collect::<Result<Vec<_>>>()?;
        runtime.spawn("lunima-deadlines".into(), move |runner| {
            runner.run_deadlines(timer_session, changes)
        })?;
        for (i, session) in sessions.into_iter().enumerate() {
            let (m, h, policy) = (model.clone(), host.clone(), completion.clone());
            runtime.spawn(format!("lunima-worker-{i}"), move |runner| {
                runner.run(i, session, &*m, &*h, &*policy)
            })?;
        }
        Ok(runtime)
    }
    pub fn handle(&self) -> Scheduler {
        self.scheduler.clone()
    }
    fn spawn(
        &mut self,
        name: String,
        run: impl FnOnce(&Scheduler) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let scheduler = self.handle();
        self.threads
            .push(thread::Builder::new().name(name).spawn(move || {
                if let Err(error) = run(&scheduler) {
                    scheduler.stop(Some(error.to_string()));
                }
            })?);
        Ok(())
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.scheduler.stop(None);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        let queue = self.scheduler.0.queue.lock().unwrap();
        let mut idle = self
            .scheduler
            .0
            .ready
            .wait_while(queue, |q| !q.active.is_empty() || !q.reviews.is_empty())
            .unwrap();
        idle.owner.take();
    }
}
