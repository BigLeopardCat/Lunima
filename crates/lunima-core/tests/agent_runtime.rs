#![cfg(any(feature = "sqlite", feature = "postgres-store"))]

#[path = "agent_runtime/approval.rs"]
mod approval;
#[path = "agent_runtime/limits.rs"]
mod limits;
#[path = "agent_runtime/memory_operation.rs"]
mod memory_operation;

use lunima_core::{
    Action, Control, Database, Decision, Finding, FollowUp, FollowUpState, Grant, Host, Kernel,
    MemoryChange, MemoryScope, Model, PlanStep, Result, Snapshot, StepEvidence, TaskContext,
    TaskPlan, WaitReason,
};
use std::sync::{Arc, Barrier};

struct Agent;
struct Echo;
impl Host for Echo {
    fn execute(&self, _: &str, action: &Action) -> Result<String> {
        Ok(action.input.clone())
    }
}
fn read() -> Grant {
    Grant {
        tool: "source.read".into(),
        resource: "fixture".into(),
    }
}
fn act(text: &str) -> Decision {
    Decision::Act(Action {
        tool: read().tool,
        resource: read().resource,
        input: text.into(),
    })
}
impl Model for Agent {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if task.background_check {
            if task.observations.is_empty() {
                return Ok(act(&task.goal));
            }
            return Ok(Decision::ConcludeCheck((task.goal != "unrelated").then(
                || Finding {
                    key: "release-42".into(),
                    message: "Windows installer change in release 42".into(),
                    observation: usize::from(task.goal == "unsupported evidence"),
                },
            )));
        }
        if task.goal == "plan" || task.goal == "cycle" {
            if task.plan.is_none() {
                let mut steps = vec![
                    PlanStep {
                        id: "read".into(),
                        title: "Read published release".into(),
                        after: vec![],
                        evidence: None,
                    },
                    PlanStep {
                        id: "compare".into(),
                        title: "Compare to host configuration".into(),
                        after: vec!["read".into()],
                        evidence: None,
                    },
                ];
                if task.goal == "cycle" {
                    steps[0].after.push("compare".into());
                }
                return Ok(Decision::UpdatePlan(TaskPlan {
                    revision: 1,
                    reason: "Need a source and an applicability check".into(),
                    steps,
                }));
            }
            let plan = task.plan.as_ref().unwrap();
            if let Some(step) = plan.steps.iter().position(|s| s.evidence.is_none()) {
                if task.observations.len() == step {
                    return Ok(act(&plan.steps[step].title));
                }
                let mut next = plan.clone();
                next.revision += 1;
                next.reason = "Received a source receipt".into();
                next.steps[step].evidence = Some(StepEvidence::Observation { index: step });
                return Ok(Decision::UpdatePlan(next));
            }
        }
        if task.goal == "ask" && task.input_requests.is_empty() {
            return Ok(Decision::RequestInput("Which repo?".into()));
        }
        Ok(match task.observations.last() {
            Some(o) => Decision::Complete(o.output.clone()),
            None => act(task
                .memories
                .first()
                .map_or("no preference", |v| v.value.as_str())),
        })
    }
}

fn drain(k: &mut Kernel) -> Result<()> {
    for _ in 0..160 {
        if !k.tick(&Agent, &Echo)? {
            return Ok(());
        }
    }
    Err("runtime did not quiesce".into())
}

fn memory(db: &Database, ctx: &TaskContext) -> Result<()> {
    let mut k = Kernel::open_database(db)?;
    let source = k.submit_in_context(
        ctx,
        "preference",
        "Remember Asia for remote work",
        &[read()],
    )?;
    let change = MemoryChange {
        source_task: source.clone(),
        topic: "jobs".into(),
        key: "timezone".into(),
        expected_revision: 0,
        value: Some("Asia".into()),
    };
    assert_eq!(k.change_memory(ctx, "first", &change)?, 1);
    assert_eq!(k.change_memory(ctx, "first", &change)?, 1);
    let private = MemoryChange {
        value: Some("only this conversation".into()),
        ..change.clone()
    };
    let scope = MemoryScope::Conversation;
    // Reusing the same command ID and topic/key in two scopes creates independent entries.
    assert_eq!(k.change_memory_scoped(ctx, scope, "first", &private)?, 1);
    let other = TaskContext {
        conversation: "next day".into(),
        ..ctx.clone()
    };
    let scoped = Grant::memory_topic("jobs")?;
    let mut k = Kernel::session(db)?;
    let local = Grant::conversation_memory_topic("jobs")?;
    for (context, mut grants, values) in [
        (ctx, vec![local.clone()], vec!["only this conversation"]),
        (ctx, vec![scoped.clone()], vec!["Asia"]),
        (
            ctx,
            vec![local.clone(), scoped.clone()],
            vec!["Asia", "only this conversation"],
        ),
        (&other, vec![local.clone()], vec![]),
        (&other, vec![local, scoped.clone()], vec!["Asia"]),
    ] {
        grants.push(read());
        let task = k.submit_in_context(
            context,
            &uuid::Uuid::new_v4().to_string(),
            "recall",
            &grants,
        )?;
        let snapshot = k.snapshot_in_context(context, &task)?;
        let mut visible: Vec<_> = snapshot.memories.iter().map(|m| m.value.as_str()).collect();
        visible.sort();
        assert_eq!(visible, values);
        for item in snapshot.memories {
            assert_eq!(item.source_task, source);
            assert_eq!(item.source_conversation, ctx.conversation);
            assert_eq!(item.scope == scope, item.value == "only this conversation");
        }
    }
    assert!(
        k.change_memory_scoped(&other, scope, "forged", &private)
            .is_err()
    );
    assert!(
        k.memories_in_topic_scoped(&other, scope, "jobs", None, 10)?
            .is_empty()
    );
    let remove = MemoryChange {
        value: None,
        expected_revision: 1,
        ..private.clone()
    };
    assert_eq!(
        k.change_memory_scoped(ctx, scope, "forget-local", &remove)?,
        2
    );
    assert_eq!(k.change_memory_scoped(ctx, scope, "first", &private)?, 1);
    assert!(
        k.change_memory_scoped(ctx, scope, "stale", &private)
            .is_err()
    );
    assert_eq!(k.memory_revision_scoped(ctx, scope, "jobs", "timezone")?, 2);
    assert_eq!(
        k.memory_revision_scoped(&other, scope, "jobs", "timezone")?,
        0
    );
    assert_eq!(k.memory_revision(ctx, "jobs", "timezone")?, 1);
    let first = k.submit_in_context(
        &other,
        "first recall",
        "Choose a role",
        &[read(), scoped.clone()],
    )?;
    drain(&mut k)?;
    let view = k.snapshot_in_context(&other, &first)?;
    assert_eq!(view.artifact.as_deref(), Some("Asia"));
    assert_eq!(view.memories[0].source_task, source);
    assert!(k.change_memory(&other, "wrong source", &change).is_err());
    for isolated in [
        TaskContext {
            tenant: "other tenant".into(),
            ..other.clone()
        },
        TaskContext {
            subject: "other user".into(),
            ..other.clone()
        },
        TaskContext {
            agent: "peer".into(),
            ..other.clone()
        },
    ] {
        assert!(
            k.memories_in_topic(&isolated, "jobs", None, 100)?
                .is_empty()
        );
    }
    let irrelevant = k.submit_in_context(
        &other,
        "different topic",
        "Personal project",
        &[read(), Grant::memory_topic("coding")?],
    )?;
    assert!(k.snapshot(&irrelevant)?.memories.is_empty());
    let correction = MemoryChange {
        source_task: first.clone(),
        expected_revision: 1,
        value: Some("Europe".into()),
        ..change.clone()
    };
    assert_eq!(k.change_memory(&other, "correction", &correction)?, 2);
    let corrected = k.submit_in_context(
        &other,
        "corrected",
        "Choose a role again",
        &[read(), scoped.clone()],
    )?;
    drain(&mut k)?;
    assert_eq!(k.snapshot(&corrected)?.artifact.as_deref(), Some("Europe"));
    let stale = MemoryChange {
        value: Some("Pacific".into()),
        ..correction.clone()
    };
    assert!(k.change_memory(&other, "stale", &stale).is_err());
    let forget = MemoryChange {
        expected_revision: 2,
        value: None,
        ..correction.clone()
    };
    assert_eq!(k.change_memory(&other, "forget", &forget)?, 3);
    drop(k);
    let mut k = Kernel::session(db)?;
    assert_eq!(k.change_memory(ctx, "first", &change)?, 1);
    assert_eq!(k.change_memory(&other, "forget", &forget)?, 3);
    assert!(k.change_memory(&other, "forget", &correction).is_err());
    assert_eq!(k.memory_revision(ctx, "jobs", "timezone")?, 3);
    let forgotten = k.submit_in_context(
        &other,
        "after deletion",
        "Choose after forgetting",
        &[read(), scoped],
    )?;
    drain(&mut k)?;
    assert_eq!(
        k.snapshot(&forgotten)?.artifact.as_deref(),
        Some("no preference")
    );
    for (scope, context, deleted, revision) in [
        (MemoryScope::Subject, &other, &forget, 3),
        (MemoryScope::Conversation, ctx, &remove, 2),
    ] {
        let barrier = Arc::new(Barrier::new(2));
        let results = std::thread::scope(|s| {
            [("east", "East"), ("west", "West")]
                .map(|(key, value)| {
                    let gate = barrier.clone();
                    let mut edit = deleted.clone();
                    edit.expected_revision = revision;
                    edit.value = Some(value.into());
                    s.spawn(move || {
                        let mut writer = Kernel::session(db).unwrap();
                        gate.wait();
                        writer.change_memory_scoped(context, scope, key, &edit)
                    })
                })
                .map(|thread| thread.join().unwrap())
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            k.memory_revision_scoped(context, scope, "jobs", "timezone")?,
            revision + 1
        );
    }
    Ok(())
}

fn plans(db: &Database, ctx: &TaskContext) -> Result<()> {
    let mut k = Kernel::session(db)?;
    let id = k.submit_in_context(ctx, "plan", "plan", &[read()])?;
    k.tick(&Agent, &Echo)?;
    assert_eq!(k.snapshot(&id)?.plan.unwrap().revision, 1);
    drop(k);
    let mut k = Kernel::session(db)?;
    drain(&mut k)?;
    assert_eq!(
        k.snapshot(&id)?.artifact.as_deref(),
        Some("Compare to host configuration")
    );
    let history = k.plan_history_in_context(ctx, &id, 1, 0, 10)?;
    assert_eq!(history.len(), 3);
    assert_eq!(
        history[2].steps[1].evidence,
        Some(StepEvidence::Observation { index: 1 })
    );
    let revised = k.submit_in_context(ctx, "replan", "plan", &[read()])?;
    k.tick(&Agent, &Echo)?;
    k.control_in_context(
        ctx,
        &revised,
        "change goal",
        1,
        Control::Revise {
            goal: "new direction".into(),
        },
    )?;
    assert!(k.snapshot(&revised)?.plan.is_none());
    assert_eq!(k.plan_history_in_context(ctx, &revised, 1, 0, 10)?.len(), 1);
    let cycle = k.submit_in_context(ctx, "bad plan", "cycle", &[read()])?;
    let ask = k.submit_in_context(ctx, "ask", "ask", &[read()])?;
    drain(&mut k)?;
    assert_eq!(k.snapshot(&cycle)?.state, "failed");
    let step = k.snapshot(&ask)?;
    assert_eq!(
        step.waiting_on,
        vec![WaitReason::UserInput {
            request: step.input_requests[0].id.clone()
        }]
    );
    k.control_in_context(
        ctx,
        &ask,
        "reply",
        1,
        Control::Reply {
            request: step.input_requests[0].id.clone(),
            text: "tauri".into(),
        },
    )?;
    drain(&mut k)?;
    assert!(k.snapshot(&ask)?.waiting_on.is_empty());
    Ok(())
}

fn checks(db: &Database, ctx: &TaskContext) -> Result<()> {
    let mut k = Kernel::session(db)?;
    let make = |id: &str, goal: &str| FollowUp {
        source: "repo-follow".into(),
        event_id: id.into(),
        due_at_ms: 0,
        goal: goal.into(),
        grants: vec![read(), ctx.notification_grant()],
    };
    let fire = |k: &mut Kernel, check: &FollowUp| -> Result<String> {
        k.schedule_background_check(ctx, check)?;
        let FollowUpState::Fired { task } =
            k.deliver_follow_up(ctx, &check.source, &check.event_id)?
        else {
            return Err("check did not fire".into());
        };
        Ok(task)
    };
    let initial = k
        .inbox_for_subject(&ctx.tenant, &ctx.subject, None, 100)?
        .len();
    let quiet = fire(&mut k, &make("quiet", "unrelated"))?;
    assert!(!k.visible_tasks()?.iter().any(|t| t.id == quiet));
    drain(&mut k)?;
    assert!(k.snapshot(&quiet)?.background_check);
    assert!(
        k.history_in_context(ctx, &quiet, 100)?
            .iter()
            .all(|t| t.id != quiet)
    );
    assert_eq!(
        k.inbox_for_subject(&ctx.tenant, &ctx.subject, None, 100)?
            .len(),
        initial
    );
    let revoked = make("revoked", "relevant");
    let cancelled = fire(&mut k, &revoked)?;
    k.tick(&Agent, &Echo)?;
    k.cancel_follow_up(ctx, &revoked.source, &revoked.event_id)?;
    assert_eq!(k.snapshot(&cancelled)?.state, "cancelled");
    let one = make("one", "relevant");
    let active = fire(&mut k, &one)?;
    assert!(k.schedule_follow_up(ctx, &one).is_err());
    let duplicate = fire(&mut k, &make("two", "relevant"))?;
    let mut forbidden = make("forbidden", "relevant");
    forbidden.grants = vec![read()];
    let denied = fire(&mut k, &forbidden)?;
    let bad = fire(&mut k, &make("bad-evidence", "unsupported evidence"))?;
    drop(k);
    let mut k = Kernel::session(db)?;
    drain(&mut k)?;
    let inbox = k.inbox_for_subject(&ctx.tenant, &ctx.subject, None, 100)?;
    assert_eq!(inbox.len(), initial + 1);
    assert_eq!(inbox[0].kind, "finding_published");
    assert_eq!(inbox[0].subject, "Windows installer change in release 42");
    assert!(inbox[0].task == active || inbox[0].task == duplicate);
    assert_eq!(k.snapshot(&denied)?.state, "failed");
    assert_eq!(k.snapshot(&bad)?.state, "failed");
    assert_eq!(
        k.visible_tasks()?
            .iter()
            .filter(|t| t.id == active || t.id == duplicate)
            .count(),
        1
    );
    assert_eq!(
        k.deliver_follow_up(ctx, &one.source, &one.event_id)?,
        FollowUpState::Fired { task: active }
    );
    Ok(())
}

fn live_check(db: &Database, ctx: &TaskContext) -> Result<()> {
    use lunima_core::Runtime;
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    struct SlowRead {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl Host for SlowRead {
        fn execute(&self, _: &str, action: &Action) -> Result<String> {
            if action.input == "slow release check" {
                self.entered.send(())?;
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(12))?;
            }
            Ok(action.input.clone())
        }
    }
    let mut session = Kernel::session(db)?;
    let ctx = TaskContext {
        conversation: "background investigation".into(),
        ..ctx.clone()
    };
    let check = FollowUp {
        source: "release-check".into(),
        event_id: "live".into(),
        due_at_ms: 0,
        goal: "slow release check".into(),
        grants: vec![read(), ctx.notification_grant()],
    };
    session.schedule_background_check(&ctx, &check)?;
    let FollowUpState::Fired { task } =
        session.deliver_follow_up(&ctx, &check.source, &check.event_id)?
    else {
        return Err("missing fired check".into());
    };
    let before = session.snapshot(&task)?.cursor;
    let (entered, started) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let runtime = Runtime::start(
        db,
        Arc::new(Agent),
        Arc::new(SlowRead {
            entered,
            release: Mutex::new(gate),
        }),
        2,
    )?;
    let scheduler = runtime.handle();
    let timeout = Duration::from_secs(6);
    let dispatch = scheduler.wait_for_task_events(&session, &ctx, &task, before, 10, timeout)?;
    assert!(dispatch.iter().any(|e| e.kind == "dispatched"));
    started.recv_timeout(timeout)?;
    let cursor = dispatch.last().unwrap().sequence;
    let other = TaskContext {
        conversation: "foreground".into(),
        ..ctx.clone()
    };
    assert!(
        scheduler
            .wait_for_task_events(&session, &other, &task, 0, 10, Duration::ZERO)
            .is_err()
    );
    let fast =
        session.submit_in_context(&other, "unrelated chat", "Can you still answer?", &[read()])?;
    scheduler.wake();
    let mut events = Vec::new();
    while !events
        .iter()
        .any(|e: &lunima_core::Event| e.kind == "completed")
    {
        let after = events.last().map_or(0, |e| e.sequence);
        let page = scheduler.wait_for_task_events(&session, &other, &fast, after, 20, timeout)?;
        assert!(
            !page.is_empty(),
            "unrelated chat stalled behind the background read"
        );
        events.extend(page);
    }
    assert!(
        scheduler
            .wait_for_task_events(&session, &ctx, &task, cursor, 10, Duration::from_millis(30))?
            .is_empty()
    );
    session.cancel_follow_up(&ctx, &check.source, &check.event_id)?;
    release.send(())?;
    let mut after = cursor;
    loop {
        let page = scheduler.wait_for_task_events(&session, &ctx, &task, after, 10, timeout)?;
        assert!(!page.is_empty(), "missing late tool receipt");
        if page.iter().any(|e| e.kind == "observed") {
            break;
        }
        after = page.last().unwrap().sequence;
    }
    let view = session.snapshot(&task)?;
    assert_eq!(view.state, "cancelled");
    assert!(view.observations.is_empty());
    assert!(
        !session
            .inbox_for_subject(&ctx.tenant, &ctx.subject, None, 200)?
            .iter()
            .any(|e| e.task == task)
    );
    Ok(())
}

fn live_steering(db: &Database, ctx: &TaskContext, overlap: bool, slots: usize) -> Result<()> {
    use lunima_core::{Runtime, SteeringMode};
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    struct Chat;
    impl Model for Chat {
        fn next(&self, task: &Snapshot) -> Result<Decision> {
            Ok(match task.observations.last() {
                Some(o) => Decision::Complete(o.output.clone()),
                None => act(&task.goal),
            })
        }
    }
    struct Gate {
        overlap: bool,
        started: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl Host for Gate {
        fn can_overlap_revision(&self, _: &Action) -> bool {
            self.overlap
        }
        fn execute(&self, _: &str, a: &Action) -> Result<String> {
            if a.input == "original request" {
                self.started.send(())?;
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(15))?;
            }
            Ok(a.input.clone())
        }
    }
    let ctx = TaskContext {
        conversation: format!("live steering {overlap} {slots}"),
        ..ctx.clone()
    };
    let mut k = Kernel::session(db)?;
    let (entered, started) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let rt = Runtime::start(
        db,
        Arc::new(Chat),
        Arc::new(Gate {
            overlap,
            started: entered,
            release: Mutex::new(gate),
        }),
        slots,
    )?;
    let scheduler = rt.handle();
    let task = k.submit_in_context(&ctx, "turn", "original request", &[read()])?;
    scheduler.wake();
    let timeout = Duration::from_secs(8);
    started.recv_timeout(timeout)?;
    let edit = || Control::Steer {
        mode: SteeringMode::Append,
        text: "also compare versions".into(),
    };
    let receipt = k.control_in_context(&ctx, &task, "append", 1, edit())?;
    assert_eq!(
        receipt,
        k.control_in_context(&ctx, &task, "append", 1, edit())?
    );
    assert!(
        k.control_in_context(&ctx, &task, "stale", 1, edit())
            .is_err()
    );
    let ack = receipt.steering.as_ref().unwrap();
    assert_eq!(ack.in_flight, 1);
    assert_eq!(ack.version, 2);
    assert_eq!(
        k.history_in_context(&ctx, &task, 1)?[0].steering,
        vec![ack.clone()]
    );
    scheduler.wake();
    if !overlap {
        let waiting = k.snapshot(&task)?;
        assert_eq!(waiting.state, "waiting");
        assert!(
            waiting
                .waiting_on
                .iter()
                .any(|r| matches!(r, WaitReason::PriorOperation { .. }))
        );
    }
    if !overlap || slots == 1 {
        release.send(())?;
    }
    let mut cursor = receipt.cursor;
    loop {
        let page = scheduler.wait_for_task_events(&k, &ctx, &task, cursor, 20, timeout)?;
        assert!(!page.is_empty(), "steered goal did not advance");
        if page.iter().any(|e| e.kind == "completed") {
            break;
        }
        cursor = page.last().unwrap().sequence;
    }
    let final_view = k.snapshot(&task)?;
    assert_eq!(
        final_view.artifact.as_deref(),
        Some("original request\n\nalso compare versions")
    );
    if overlap && slots > 1 {
        assert!(final_view.pending_receipts.iter().any(|r| r.version == 1));
        release.send(())?;
    }
    drop(rt);
    let restored = Kernel::session(db)?.snapshot(&task)?;
    assert_eq!(restored.artifact, final_view.artifact);
    assert!(restored.pending_receipts.is_empty());
    assert_eq!(restored.observations.len(), 1);
    Ok(())
}

fn steer_peers(db: &Database, ctx: &TaskContext) -> Result<()> {
    use lunima_core::{AgentQuestion, AgentRoute, SteeringMode};
    struct Coordinator;
    impl Model for Coordinator {
        fn next(&self, _: &Snapshot) -> Result<Decision> {
            Ok(Decision::Delegate(
                ["research", "review"]
                    .map(|peer| AgentQuestion {
                        conversation: peer.into(),
                        agent: peer.into(),
                        question: "Independent check".into(),
                    })
                    .to_vec(),
            ))
        }
    }
    let ctx = TaskContext {
        conversation: "delegation while steering".into(),
        ..ctx.clone()
    };
    let mut k = Kernel::session(db)?;
    let mut grants = vec![read()];
    for peer in ["research", "review"] {
        grants.push(
            AgentRoute {
                conversation: peer.into(),
                agent: peer.into(),
                label: None,
                grants: vec![read()],
            }
            .grant()?,
        );
    }
    let root = k.submit_in_context(&ctx, "coordinator", "Check two sources", &grants)?;
    k.tick(&Coordinator, &Echo)?;
    let before = k.snapshot(&root)?;
    assert_eq!(before.delegates.len(), 2);
    let add = k.control_in_context(
        &ctx,
        &root,
        "extend",
        1,
        Control::Steer {
            mode: SteeringMode::Append,
            text: "Include dates".into(),
        },
    )?;
    assert_eq!(add.steering.unwrap().retained_peers, 2);
    assert_eq!(k.snapshot(&root)?.delegates.len(), 2);
    let replace = k.control_in_context(
        &ctx,
        &root,
        "replace",
        2,
        Control::Steer {
            mode: SteeringMode::Replace,
            text: "New task".into(),
        },
    )?;
    assert_eq!(replace.steering.unwrap().withdrawn_peers, 2);
    assert!(k.snapshot(&root)?.delegates.is_empty());
    for child in before.delegates {
        assert_eq!(k.snapshot(&child.task)?.state, "cancelled");
    }
    drain(&mut k)?;
    Ok(())
}

fn contract(db: &Database) -> Result<()> {
    let ctx = TaskContext {
        tenant: uuid::Uuid::new_v4().to_string(),
        subject: "owner".into(),
        agent: "Lunima".into(),
        conversation: "original".into(),
    };
    memory_operation::contract(db, &ctx)?;
    limits::contract(db, &ctx)?;
    memory(db, &ctx)?;
    plans(db, &ctx)?;
    checks(db, &ctx)?;
    host_observation_contract(db, &ctx)?;
    live_check(db, &ctx)?;
    live_steering(db, &ctx, true, 2)?;
    live_steering(db, &ctx, true, 1)?;
    live_steering(db, &ctx, false, 2)?;
    steer_peers(db, &ctx)?;
    approval::contract(db, &ctx)
}

fn host_observation_contract(db: &Database, original: &TaskContext) -> Result<()> {
    use lunima_core::{ContactPolicy, Interest, Observation};
    let ctx = TaskContext {
        conversation: "host-reports".into(),
        ..original.clone()
    };
    let mut kernel = Kernel::session(db)?;
    let topic = "platform-events";
    let setting = Interest {
        goal: "Evaluate host evidence".into(),
        grants: vec![read()],
        contact: ContactPolicy::default(),
    };
    let revision = kernel
        .set_interest(&ctx, topic, 0, Some(&setting))?
        .revision;
    let observed = |resource: &str| Observation {
        action: Action {
            tool: read().tool,
            resource: resource.into(),
            input: "platform event".into(),
        },
        output: "original evidence".into(),
    };
    let finding = |message: &str| {
        Some(Finding {
            key: "observation-1".into(),
            observation: 0,
            message: message.into(),
        })
    };
    assert!(
        kernel
            .record_interest_observation(
                &ctx,
                topic,
                revision,
                "1",
                observed("other"),
                finding("hello")
            )
            .is_err()
    );
    assert!(kernel.contact_receipt(&ctx, topic, "1").is_err());
    let record = |kernel: &mut Kernel| {
        kernel.record_interest_observation(
            &ctx,
            topic,
            revision,
            "1",
            observed("fixture"),
            finding("hello"),
        )
    };
    let start = Barrier::new(2);
    let (first, second) = std::thread::scope(|scope| -> Result<_> {
        let other = scope.spawn(|| -> Result<_> {
            let mut k = Kernel::session(db)?;
            start.wait();
            record(&mut k)
        });
        start.wait();
        let first = record(&mut kernel)?;
        Ok((first, other.join().unwrap()?))
    })?;
    assert_eq!(first, second);
    assert_eq!(first.decision, "published");
    assert!(
        kernel
            .record_interest_observation(
                &ctx,
                topic,
                revision,
                "1",
                observed("fixture"),
                finding("changed")
            )
            .is_err()
    );
    let duplicate = kernel.record_interest_observation(
        &ctx,
        topic,
        revision,
        "2",
        observed("fixture"),
        finding("another draft"),
    )?;
    assert_eq!(duplicate.decision, "duplicate_evidence");
    let unseen = TaskContext {
        subject: "other-owner".into(),
        ..ctx.clone()
    };
    assert!(kernel.contact_receipt(&unseen, topic, "1").is_err());
    let racing = std::thread::scope(|scope| -> Result<_> {
        let revoke = scope.spawn(|| -> Result<_> {
            let mut k = Kernel::session(db)?;
            start.wait();
            k.set_interest(&ctx, topic, revision, None)
        });
        start.wait();
        let mut different = observed("fixture");
        different.output = "another source observation".into();
        let proposal = Some(Finding {
            key: "next-finding".into(),
            observation: 0,
            message: "second finding".into(),
        });
        let result =
            kernel.record_interest_observation(&ctx, topic, revision, "race", different, proposal);
        revoke.join().unwrap()?;
        Ok(result)
    })?;
    match racing {
        Ok(receipt) => {
            assert_eq!(receipt.decision, "published");
            assert_eq!(kernel.contact_receipt(&ctx, topic, "race")?, receipt);
        }
        Err(error) => {
            assert!(matches!(
                error.downcast_ref::<lunima_core::CommandError>(),
                Some(lunima_core::CommandError::Conflict(_))
            ));
            assert!(kernel.contact_receipt(&ctx, topic, "race").is_err());
        }
    }
    assert!(
        kernel
            .record_interest_observation(&ctx, topic, revision, "3", observed("fixture"), None)
            .is_err()
    );
    assert_eq!(record(&mut kernel)?, first);
    Ok(())
}
#[cfg(feature = "sqlite")]
#[test]
fn sqlite_agent_runtime() -> Result<()> {
    let temp = tempfile::tempdir()?;
    contract(&Database::sqlite(temp.path().join("agent.sqlite")))
}
#[cfg(feature = "postgres-store")]
#[test]
#[ignore = "requires a dedicated PostgreSQL test database"]
fn postgres_agent_runtime() -> Result<()> {
    contract(&Database::postgres(&std::env::var(
        "LUNIMA_TEST_DATABASE_URL",
    )?)?)
}
