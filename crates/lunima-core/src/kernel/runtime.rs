//! A single scheduler per database with independent, bounded model/tool workers.
use super::{
    Database, Kernel,
    storage::{OwnerLock, params},
};
use crate::{Host, Model, Result};
use std::{
    collections::HashSet,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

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
        for sql in [
            "SELECT rowid,id FROM tasks WHERE state IN ('accepted','running') AND rowid>?1 ORDER BY rowid LIMIT ?2",
            "SELECT rowid,id FROM tasks WHERE state IN ('accepted','running') AND rowid<=?1 ORDER BY rowid LIMIT ?2",
        ] {
            let rows = owner
                .db
                .all(sql, params![self.cursor, self.slots + 1], |r| {
                    Ok((r.get::<i64>(0)?, r.get::<String>(1)?))
                })?;
            for (cursor, id) in rows {
                if self.active.insert(id.clone()) {
                    self.cursor = cursor;
                    return Ok(Some(id));
                }
            }
        }
        Ok(None)
    }
}

struct Inner {
    queue: Mutex<Queue>,
    ready: Condvar,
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
    pub fn wake(&self) {
        // Pair the notification with the claim/wait transition to avoid lost wakeups.
        let _guard = self.0.queue.lock().unwrap();
        self.0.ready.notify_one();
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
                    q = self
                        .0
                        .ready
                        .wait_timeout(q, Duration::from_secs(2))
                        .unwrap()
                        .0;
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
            result?;
        }
    }
}
pub struct Runtime {
    scheduler: Scheduler,
    workers: Vec<JoinHandle<()>>,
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
        }));
        let mut runtime = Self {
            scheduler,
            workers: Vec::new(),
        };
        for i in 0..slots {
            let session = Kernel::session(database)?;
            let (runner, m, h) = (runtime.handle(), model.clone(), host.clone());
            runtime.workers.push(
                thread::Builder::new()
                    .name(format!("lunima-worker-{i}"))
                    .spawn(move || {
                        if let Err(e) = runner.run(session, &*m, &*h) {
                            let mut q = runner.0.queue.lock().unwrap();
                            q.failure = Some(e.to_string());
                            q.stopped = true;
                            runner.0.ready.notify_all();
                        }
                    })?,
            );
        }
        Ok(runtime)
    }
    pub fn handle(&self) -> Scheduler {
        self.scheduler.clone()
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        {
            let mut q = self.scheduler.0.queue.lock().unwrap();
            q.stopped = true;
            self.scheduler.0.ready.notify_all();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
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
