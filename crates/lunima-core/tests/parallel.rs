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

struct AskForInput;
impl Model for AskForInput {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if let Some(result) = task.observations.last() {
            return Ok(Decision::Complete(result.output.clone()));
        }
        let value = match task.input_requests.last().and_then(|r| r.reply.as_ref()) {
            Some(text) => text,
            None if task.goal == "ready" => &task.goal,
            None => {
                return Ok(Decision::RequestInput(format!(
                    "Details for {}?",
                    task.goal
                )));
            }
        };
        Ok(Decision::Act(Action {
            tool: "echo".into(),
            resource: "fixture".into(),
            input: value.clone(),
        }))
    }
}

fn input_contract(db: &Database) -> Result<()> {
    let start = || Runtime::start(db, Arc::new(AskForInput), Arc::new(Documents), 1);
    let runtime = start()?;
    let mut k = Kernel::session(db)?;
    let first = TaskContext {
        tenant: "support".into(),
        subject: "customer".into(),
        agent: "triage".into(),
        conversation: uuid::Uuid::new_v4().to_string(),
    };
    let second = TaskContext {
        conversation: uuid::Uuid::new_v4().to_string(),
        ..first.clone()
    };
    let grants = [Grant {
        tool: "echo".into(),
        resource: "fixture".into(),
    }];
    let a = k.submit_in_context(&first, "open", "order A", &grants)?;
    let b = k.submit_in_context(&second, "open", "order B", &grants)?;
    runtime.handle().wake();
    let qa = wait(&mut k, &a, "waiting")?.input_requests.remove(0);
    let qb = wait(&mut k, &b, "waiting")?.input_requests.remove(0);
    assert_ne!(qa.id, qb.id);
    assert_eq!(qa.question, "Details for order A?");
    drop(runtime);
    let runtime = start()?;
    assert_eq!(
        k.snapshot_in_context(&first, &a)?.input_requests[0].id,
        qa.id
    );
    let ready = k.submit_in_context(&second, "independent", "ready", &grants)?;
    runtime.handle().wake();
    assert_eq!(
        wait(&mut k, &ready, "completed")?.artifact.as_deref(),
        Some("fixture/ready")
    );

    let reply = |request: &str, text: &str| Control::Reply {
        request: request.into(),
        text: text.into(),
    };
    // An authenticated session cannot read or answer a question owned by the other conversation.
    assert!(k.history_in_context(&second, &a, 10).is_err());
    let history = k.history_in_context(&second, &ready, 10)?;
    assert_eq!(
        history.iter().map(|t| &t.id).collect::<Vec<_>>(),
        [&b, &ready]
    );
    assert_eq!(k.history_in_context(&second, &b, 10)?.len(), 1);
    assert_eq!(k.history_in_context(&second, &ready, 1)?[0].id, ready);
    for other in [
        TaskContext {
            tenant: "different".into(),
            ..second.clone()
        },
        TaskContext {
            subject: "different".into(),
            ..second.clone()
        },
        TaskContext {
            agent: "different".into(),
            ..second.clone()
        },
    ] {
        assert!(k.history_in_context(&other, &ready, 10).is_err());
    }
    assert!(k.snapshot_in_context(&second, &a).is_err());
    assert!(
        k.control_in_context(&second, &a, "reply", 1, reply(&qa.id, "other"))
            .is_err()
    );
    assert!(
        k.control_in_context(&first, &a, "reply", 1, reply(&qb.id, "wrong question"))
            .is_err()
    );
    assert!(
        k.control_in_context(&first, &a, "reply", 1, reply(&qa.id, "  "))
            .is_err()
    );
    let (receipt, replay) = race(db, |session| {
        session.control_in_context(&second, &b, "reply", 1, reply(&qb.id, "B only"))
    })?;
    assert_eq!(receipt, replay);
    runtime.handle().wake();
    let finished = wait(&mut k, &b, "completed")?;
    assert_eq!(finished.artifact.as_deref(), Some("fixture/B only"));
    assert_eq!(finished.input_requests.len(), 1);
    assert_eq!(finished.input_requests[0].reply.as_deref(), Some("B only"));
    assert_eq!(
        k.events(&b, 0)?
            .iter()
            .filter(|e| e.kind == "input_replied")
            .count(),
        1
    );
    assert!(
        k.control_in_context(&second, &b, "reply", 1, reply(&qb.id, "changed"))
            .is_err()
    );
    let still_waiting = k.snapshot_in_context(&first, &a)?;
    assert_eq!(still_waiting.state, "waiting");
    assert!(
        still_waiting.observations.is_empty() && still_waiting.input_requests[0].reply.is_none()
    );

    // Replacing the goal closes its question. Even a client using the latest version
    // cannot apply that old question's reply to the replacement.
    k.control_in_context(
        &first,
        &a,
        "revise",
        1,
        Control::Revise {
            goal: "amended order A".into(),
        },
    )?;
    runtime.handle().wake();
    let revised = wait(&mut k, &a, "waiting")?;
    assert_eq!(revised.version, 2);
    assert_eq!(revised.input_requests.len(), 1);
    let current = &revised.input_requests[0];
    assert_ne!(current.id, qa.id);
    for version in [1, 2] {
        assert!(
            k.control_in_context(&first, &a, "late", version, reply(&qa.id, "out of date"))
                .is_err()
        );
    }
    k.control_in_context(&first, &a, "stop", 2, Control::Cancel)?;
    assert!(
        k.control_in_context(&first, &a, "late", 2, reply(&current.id, "too late"))
            .is_err()
    );
    let cancelled = k.snapshot_in_context(&first, &a)?;
    assert_eq!(cancelled.state, "cancelled");
    assert_eq!(cancelled.input_requests[0].state, "withdrawn");
    assert!(cancelled.artifact.is_none());
    Ok(())
}

#[cfg(feature = "sqlite")]
#[test]
fn input_waits_survive_restart_and_only_a_matching_reply_resumes_work() -> Result<()> {
    let dir = tempfile::tempdir()?;
    input_contract(&Database::sqlite(dir.path().join("tasks.db")))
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
    deliveries(&db)?;
    input_contract(&db)
}
