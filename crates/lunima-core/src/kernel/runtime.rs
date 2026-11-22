//! A single scheduler per database with independent, bounded model/tool workers.
use super::{
    Database, Kernel,
    storage::{OwnerLock, params},
};
use crate::{Host, Model, Result};
use std::{
    collections::HashSet,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

// Also discover commits made by a host that has no in-process scheduler handle.
const RESCAN_INTERVAL: Duration = Duration::from_secs(2);

struct Queue {
    // This connection also holds the PostgreSQL session lock. Losing it stops admission.
    owner: Option<(Kernel, OwnerLock)>,
    active: HashSet<String>,
    cursor: i64,
    slots: i64,
    stopped: bool,
    failure: Option<String>,
}
impl Queue {
    fn claim(&mut self) -> Result<Option<String>> {
        let (owner, _lock) = self.owner.as_ref().ok_or("scheduler stopped")?;
        for (cursor, id) in owner.ready(self.cursor, self.slots + 1)? {
            if self.active.insert(id.clone()) {
                self.cursor = cursor;
                return Ok(Some(id));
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
}
struct Review<'a> {
    scheduler: &'a Scheduler,
    task: &'a str,
}
impl Drop for Review<'_> {
    fn drop(&mut self) {
        let mut queue = self.scheduler.0.queue.lock().unwrap();
        queue.active.remove(self.task);
        self.scheduler.0.ready.notify_all();
    }
}
#[derive(Clone)]
pub struct Scheduler(Arc<Inner>);
impl Scheduler {
    /// Wake event subscribers after the host commits a partial result.
    pub fn changed(&self) {
        let (generation, signal) = &self.0.changes;
        let mut generation = generation.lock().unwrap();
        *generation = generation.wrapping_add(1);
        signal.notify_all();
    }

    /// Long-poll a persisted event cursor without occupying a model/tool worker.
    pub fn wait_for_change(&self, session: &Kernel, after: i64, timeout: Duration) -> Result<i64> {
        let (generation, signal) = &self.0.changes;
        let before = *generation.lock().unwrap();
        let current = session.change_cursor()?;
        if current != after {
            return Ok(current);
        }
        let guard = generation.lock().unwrap();
        drop(
            signal
                .wait_timeout_while(guard, timeout, |g| *g == before)
                .unwrap(),
        );
        session.change_cursor()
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

    fn run_follow_ups(&self, mut session: Kernel, changed: Receiver<()>) -> Result<()> {
        loop {
            if self.0.queue.lock().unwrap().stopped {
                return Ok(());
            }
            let delay = match session.next_follow_up()? {
                Some((key, remaining)) if remaining.is_zero() => {
                    session.fire_follow_up(&key)?;
                    self.wake();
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
            queue.active.insert(id.to_owned())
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
    fn run(&self, mut session: Kernel, model: &impl Model, host: &impl Host) -> Result<()> {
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
                session.step(&id, model, host)
            }))
            .unwrap_or_else(|_| Err("worker panicked; restart to reconcile its operation".into()));
            let mut q = self.0.queue.lock().unwrap();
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
                cursor: 0,
                slots: slots as i64,
                stopped: false,
                failure: None,
            }),
            ready: Condvar::new(),
            timer_changed,
            changes: (Mutex::new(0), Condvar::new()),
        }));
        let mut runtime = Self {
            scheduler,
            threads: Vec::new(),
        };
        let timer_session = Kernel::session(database)?;
        runtime.spawn("lunima-follow-ups".into(), move |runner| {
            runner.run_follow_ups(timer_session, changes)
        })?;
        for i in 0..slots {
            let session = Kernel::session(database)?;
            let (m, h) = (model.clone(), host.clone());
            runtime.spawn(format!("lunima-worker-{i}"), move |runner| {
                runner.run(session, &*m, &*h)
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
            .wait_while(queue, |q| !q.active.is_empty())
            .unwrap();
        idle.owner.take();
    }
}
