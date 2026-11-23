use super::*;
use lunima_core::{Control, PlanStep, StepEvidence, TaskPlan, WaitReason};

struct Park;
impl Model for Park {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        let Some(receipt) = task.observations.first() else {
            return JobCheck.next(task);
        };
        let Some(due) = task.goal.strip_prefix("wait/") else {
            return Ok(Decision::Complete(receipt.output.clone()));
        };
        let due_at_ms = due.parse()?;
        if task.plan.is_none() {
            return Ok(Decision::UpdatePlan(TaskPlan {
                revision: 1,
                reason: "Keep the first reading".into(),
                steps: vec![PlanStep {
                    id: "check".into(),
                    title: "Read the fixture".into(),
                    after: vec![],
                    evidence: Some(StepEvidence::Observation { index: 0 }),
                }],
            }));
        }
        if task.timers.is_empty() {
            return Ok(Decision::WaitUntil {
                key: "resume".into(),
                due_at_ms,
            });
        }
        assert!(
            task.timers[0]
                .elapsed_at_ms
                .is_some_and(|now| now >= due_at_ms)
        );
        Ok(Decision::Complete(receipt.output.clone()))
    }
}

pub(super) fn start_timer(db: &Database, root: &Path) -> Result<Runtime> {
    Runtime::start(
        db,
        Arc::new(Park),
        Arc::new(FixtureHost(root.to_owned())),
        1,
    )
}

pub(super) fn contract(
    test_name: &str,
    database: &impl Fn(&Path) -> Result<Database>,
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join("task-timer-fixture"), "")?;
    let db = database(root)?;
    let owner = start_child(test_name, root)?;
    let ctx = TaskContext {
        tenant: "timers".into(),
        subject: uuid::Uuid::new_v4().to_string(),
        conversation: "room".into(),
        agent: "clock".into(),
    };
    let mut kernel = Kernel::session(&db)?;
    let grants = [Grant {
        tool: "jobs.read".into(),
        resource: "public-fixture".into(),
    }];
    let due = now_ms()? + 6500;
    let goal = format!("wait/{due}");
    let held = kernel.submit_in_context(&ctx, "held", &goal, &grants)?;
    let revoked = kernel.submit_in_context(&ctx, "withdrawn", &goal, &grants)?;
    let revised = kernel.submit_in_context(&ctx, "revised", &goal, &grants)?;
    let sibling = kernel.submit_in_context(&ctx, "other", "independent", &grants)?;
    for task in [&held, &revoked, &revised] {
        until("durable timer", || {
            Ok(kernel
                .snapshot(task)?
                .waiting_on
                .contains(&WaitReason::Timer {
                    key: "resume".into(),
                    due_at_ms: due,
                })
                .then_some(()))
        })?;
    }
    until("single-slot sibling delivery", || {
        Ok((kernel.snapshot(&sibling)?.state == "completed").then_some(()))
    })?;
    kernel.control_in_context(&ctx, &revoked, "cancel", 1, Control::Cancel)?;
    kernel.control_in_context(
        &ctx,
        &revised,
        "revise",
        1,
        Control::Revise {
            goal: "revised".into(),
        },
    )?;
    let before = kernel.snapshot(&held)?;
    assert_eq!(before.state, "waiting");
    drop(owner); // Kill the process owning the scheduler after it committed the wait.
    thread::sleep(Duration::from_millis((due - now_ms()?).max(0) as u64 + 20));
    let runtime = start_timer(&db, root)?;
    until("original task after restart", || {
        Ok((kernel.snapshot(&held)?.state == "completed").then_some(()))
    })?;
    until("revised task after restart", || {
        Ok((kernel.snapshot(&revised)?.state == "completed").then_some(()))
    })?;
    let restored = kernel.snapshot_in_context(&ctx, &held)?;
    assert_eq!(restored.version, before.version);
    assert_eq!(restored.plan, before.plan);
    assert_eq!(
        restored.observations[0].output,
        before.observations[0].output
    );
    assert_eq!(restored.artifact.as_deref(), Some("checked public-fixture"));
    assert_eq!(
        fs::read_to_string(root.join(format!("{held}.calls")))?
            .lines()
            .count(),
        1
    );
    assert_eq!(count_tasks(&kernel, &ctx)?, 4);
    assert_eq!(kernel.snapshot(&revoked)?.state, "cancelled");
    for (id, elapsed) in [(&held, 1), (&revoked, 0), (&revised, 0)] {
        let events = kernel.events(id, 0)?;
        assert_eq!(
            events.iter().filter(|e| e.kind == "timer_elapsed").count(),
            elapsed
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| e.kind == "timer_withdrawn")
                .count(),
            1 - elapsed
        );
    }
    runtime.handle().health()
}
