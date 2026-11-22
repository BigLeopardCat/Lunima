#![cfg(any(feature = "sqlite", feature = "postgres-store"))]

use lunima_core::{
    Action, Control, Database, Decision, DeliveryRequest, Grant, Host, Kernel, Model, Result,
    Runtime, Snapshot, TaskContext, TaskOptions,
};
use std::{
    collections::HashSet,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

struct Echo;
impl Model for Echo {
    fn next(&self, s: &Snapshot) -> Result<Decision> {
        if let Some(receipt) = s.observations.last() {
            return Ok(Decision::Complete(receipt.output.clone()));
        }
        Ok(Decision::Act(Action {
            tool: "echo".into(),
            resource: "fixture".into(),
            input: s.id.clone(),
        }))
    }
}
struct Gate {
    entered: mpsc::Sender<String>,
    released: Mutex<HashSet<String>>,
    ready: Condvar,
}
impl Gate {
    fn release(&self, id: &str) {
        self.released.lock().unwrap().insert(id.to_owned());
        self.ready.notify_all();
    }
}
impl Host for Gate {
    fn execute(&self, _: &str, a: &Action) -> Result<String> {
        self.entered.send(a.input.clone())?;
        let (_guard, timeout) = self
            .ready
            .wait_timeout_while(
                self.released.lock().unwrap(),
                Duration::from_secs(5),
                |ready| !ready.contains(&a.input),
            )
            .unwrap();
        if timeout.timed_out() {
            return Err("test gate timed out".into());
        }
        Ok(a.input.clone())
    }
}
fn wait(k: &mut Kernel, id: &str, state: &str) -> Result<Snapshot> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = k.snapshot(id)?;
        if snapshot.state == state && snapshot.pending_receipts.is_empty() {
            return Ok(snapshot);
        }
        assert!(Instant::now() < end, "timed out: {snapshot:?}");
        thread::sleep(Duration::from_millis(10));
    }
}
fn bounded(db: &Database, slots: usize) -> Result<()> {
    let mut k = Kernel::open_database(db)?;
    let grant = [Grant {
        tool: "echo".into(),
        resource: "fixture".into(),
    }];
    let command = uuid::Uuid::new_v4().to_string();
    let a = k.submit(&format!("{command}-a"), "first", &grant)?;
    let b = k.submit(&format!("{command}-b"), "second", &grant)?;
    let (entered, rx) = mpsc::channel();
    let host = Arc::new(Gate {
        entered,
        released: Mutex::default(),
        ready: Condvar::new(),
    });
    let runtime = Runtime::start(db, Arc::new(Echo), host.clone(), slots)?;
    let scheduler = runtime.handle();
    assert!(Runtime::start(db, Arc::new(Echo), host.clone(), 1).is_err());
    let first = rx.recv_timeout(Duration::from_secs(3))?;
    let second = if first == a { &b } else { &a };
    if slots == 2 {
        assert_eq!(&rx.recv_timeout(Duration::from_secs(3))?, second);
    } else {
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(120)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
    }
    let op = k.snapshot(&first)?.pending_receipts.remove(0).operation;
    assert_eq!(
        scheduler.recheck(&mut k, &first, &op, &*host)?.state,
        "running"
    );
    assert_eq!(
        k.control(&first, &format!("{command}-stop"), 1, Control::Cancel)?
            .state,
        "cancelled"
    );
    scheduler.wake();
    host.release(&first);
    if slots == 1 {
        assert_eq!(&rx.recv_timeout(Duration::from_secs(3))?, second);
    }
    host.release(second);
    assert_eq!(
        wait(&mut k, second, "completed")?.artifact.as_deref(),
        Some(second.as_str())
    );
    assert!(wait(&mut k, &first, "cancelled")?.observations.is_empty());
    assert_eq!(
        k.events(&first, 0)?
            .into_iter()
            .map(|e| e.kind)
            .collect::<Vec<_>>(),
        ["accepted", "dispatched", "cancelled", "observed"]
    );
    drop(runtime);
    // A cached handle can outlive the runtime without retaining database ownership.
    assert!(scheduler.health().is_err());
    let _replacement = Runtime::start(db, Arc::new(Echo), host, 1)?;
    Ok(())
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_workers_overlap_only_with_two_slots() -> Result<()> {
    for slots in [1, 2] {
        let dir = tempfile::tempdir()?;
        bounded(&Database::sqlite(dir.path().join("tasks.db")), slots)?;
    }
    Ok(())
}

struct DeliveryModel;
impl Model for DeliveryModel {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        match task.observations.last() {
            None => Ok(Decision::Act(Action {
                tool: "draft".into(),
                resource: "private".into(),
                input: task.goal.clone(),
            })),
            Some(o) => Ok(Decision::RequestDelivery(DeliveryRequest {
                artifact: o.output.clone(),
                action: Action {
                    tool: "publish".into(),
                    resource: "team".into(),
                    input: o.output.clone(),
                },
                purpose: "Share the reviewed draft".into(),
            })),
        }
    }
}
struct Documents;
impl Host for Documents {
    fn execute(&self, _: &str, a: &Action) -> Result<String> {
        Ok(format!("{}/{}", a.resource, a.input))
    }
}
fn race<T: Send>(
    db: &Database,
    command: impl Fn(&mut Kernel) -> Result<T> + Sync,
) -> Result<(T, T)> {
    let mut first = Kernel::session(db)?;
    let mut second = Kernel::session(db)?;
    let gate = std::sync::Barrier::new(2);
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            gate.wait();
            command(&mut first)
        });
        gate.wait();
        let second = command(&mut second);
        Ok((worker.join().unwrap()?, second?))
    })
}

fn concurrent_commands(db: &Database) -> Result<()> {
    let mut session = Kernel::open_database(db)?;
    let ctx = TaskContext {
        tenant: "host".into(),
        subject: "user".into(),
        agent: "assistant".into(),
        conversation: uuid::Uuid::new_v4().to_string(),
    };
    let (id, replay) = race(db, |k| k.submit_in_context(&ctx, "send", "first", &[]))?;
    assert_eq!(id, replay);
    let other = TaskContext {
        agent: "another-agent".into(),
        ..ctx.clone()
    };
    assert!(session.snapshot_in_context(&other, &id).is_err());
    assert!(session.event_page_in_context(&other, &id, 0, 10).is_err());
    assert!(
        session
            .control_in_context(&other, &id, "stop", 1, Control::Cancel)
            .is_err()
    );
    let another = session.submit_in_context(&other, "send", "second", &[])?;
    assert_ne!(id, another);
    let (stopped, replayed) = race(db, |k| {
        k.control_in_context(&ctx, &id, "stop", 1, Control::Cancel)
    })?;
    assert_eq!(stopped, replayed);
    assert_eq!(stopped.command_id, "stop");
    let events = session.event_page_in_context(&ctx, &id, 0, 10)?;
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].kind, "cancelled");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&events[1].detail)?["command_id"],
        "stop"
    );
    assert_eq!(
        session.snapshot_in_context(&other, &another)?.state,
        "accepted"
    );
    session.control_in_context(&other, &another, "stop", 1, Control::Cancel)?;
    Ok(())
}

fn deliveries(db: &Database) -> Result<()> {
    let mut k = Kernel::open_database(db)?;
    let c = TaskContext {
        tenant: "fixture".into(),
        subject: "operator".into(),
        conversation: uuid::Uuid::new_v4().to_string(),
        agent: "docs".into(),
    };
    let grants = [Grant {
        tool: "draft".into(),
        resource: "private".into(),
    }];
    let dest = Grant {
        tool: "publish".into(),
        resource: "team".into(),
    };
    for required in [false, true] {
        let options = TaskOptions {
            required_delivery: required.then_some(&dest),
            ..Default::default()
        };
        let id = k.submit_with_options_in_context(
            &c,
            &required.to_string(),
            "original",
            &grants,
            options,
        )?;
        while k.tick(&DeliveryModel, &Documents)? {}
        let proposal = k.snapshot_in_context(&c, &id)?.delivery.unwrap();
        assert_eq!(proposal.required, required);
        let decision = "approved-".to_owned() + &id;
        k.control_in_context(
            &c,
            &id,
            &decision,
            1,
            Control::Decide {
                request: proposal.id,
                allow: true,
            },
        )?;
        while k.tick(&DeliveryModel, &Documents)? {}
        let parent = k.snapshot_in_context(&c, &id)?;
        let delivery = parent.delivery.unwrap();
        let executor = delivery.executor.unwrap();
        assert_eq!(executor == id, required);
        let result = k.snapshot_in_context(&c, &executor)?;
        assert_eq!(result.state, "completed");
        assert_eq!(result.artifact.as_deref(), Some("team/private/original"));
        k.control_in_context(
            &c,
            &id,
            &("answer-".to_owned() + &id),
            1,
            Control::RecordAnswer {
                question: "where?".into(),
                text: "team".into(),
            },
        )?;
        assert_eq!(k.snapshot(&id)?.answers[0].text, "team");
    }
    Ok(())
}
#[cfg(feature = "sqlite")]
#[test]
fn scoped_deliveries_stay_with_the_owner() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::sqlite(dir.path().join("tasks.db"));
    concurrent_commands(&db)?;
    deliveries(&db)
}

#[cfg(feature = "postgres-store")]
#[test]
#[ignore = "requires a dedicated PostgreSQL test database"]
fn postgres_worker_and_delivery_contracts() -> Result<()> {
    let db = Database::postgres(&std::env::var("LUNIMA_TEST_DATABASE_URL")?)?;
    for slots in [1, 2] {
        bounded(&db, slots)?;
    }
    concurrent_commands(&db)?;
    deliveries(&db)
}
