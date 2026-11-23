#![cfg(any(feature = "sqlite", feature = "postgres-store"))]

use lunima_core::{
    Action, CommandError, Database, Decision, FollowUp, FollowUpState, Grant, Host, Kernel, Model,
    Result, Runtime, Snapshot, TaskContext, ToolCall,
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const CHILD_DIR: &str = "LUNIMA_TEST_FOLLOW_UP_CHILD_DIR";
const HOLD_SLOT: &str = "hold the only tool slot";

#[path = "follow_ups/task_timer.rs"]
mod task_timer;

struct JobCheck;
impl Model for JobCheck {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        Ok(match task.observations.last() {
            Some(receipt) => Decision::Complete(receipt.output.clone()),
            None => Decision::Act(Action {
                tool: "jobs.read".into(),
                resource: "public-fixture".into(),
                input: task.goal.clone(),
            }),
        })
    }
}

struct FixtureHost(PathBuf);
impl Host for FixtureHost {
    fn execute(&self, _: &str, _: &Action) -> Result<String> {
        Err("fixture requires a scoped call".into())
    }
    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        let record = serde_json::to_string(&(
            call.operation,
            call.context.ok_or("missing conversation")?,
            action,
        ))? + "\n";
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join(format!("{}.calls", call.task)))?
            .write_all(record.as_bytes())?;
        if action.input == HOLD_SLOT {
            until("busy tool release", || {
                Ok(self.0.join("release-slot").exists().then_some(()))
            })?;
        }
        Ok(format!("checked {}", action.resource))
    }
}

fn until<T>(description: &str, mut probe: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let end = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(value) = probe()? {
            return Ok(value);
        }
        if Instant::now() >= end {
            return Err(format!("timed out waiting for {description}").into());
        }
        thread::sleep(Duration::from_millis(15));
    }
}

fn now_ms() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn start(db: &Database, root: &Path) -> Result<Runtime> {
    Runtime::start(
        db,
        Arc::new(JobCheck),
        Arc::new(FixtureHost(root.into())),
        1,
    )
}

struct Owner(Child);
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_child(test_name: &str, root: &Path) -> Result<Owner> {
    let mut owner = Owner(
        Command::new(std::env::current_exe()?)
            .args(["--exact", test_name, "--include-ignored", "--nocapture"])
            .env(CHILD_DIR, root)
            .stdout(Stdio::null())
            .spawn()?,
    );
    until("child runtime startup", || {
        if let Some(status) = owner.0.try_wait()? {
            return Err(format!("child exited: {status}").into());
        }
        Ok(root.join("ready").exists().then_some(()))
    })?;
    Ok(owner)
}

fn race(
    db: &Database,
    a: impl FnOnce(&mut Kernel) -> Result<FollowUpState> + Send,
    b: impl FnOnce(&mut Kernel) -> Result<FollowUpState>,
) -> Result<(FollowUpState, FollowUpState)> {
    let (mut first, mut second) = (Kernel::session(db)?, Kernel::session(db)?);
    let barrier = Barrier::new(2);
    thread::scope(|s| {
        let worker = s.spawn(|| {
            barrier.wait();
            a(&mut first)
        });
        barrier.wait();
        let other = b(&mut second);
        Ok((worker.join().unwrap()?, other?))
    })
}

fn fired(kernel: &Kernel, ctx: &TaskContext, spec: &FollowUp) -> Result<String> {
    until("fired receipt", || {
        match kernel.follow_up_status(ctx, &spec.source, &spec.event_id)? {
            FollowUpState::Fired { task } => Ok(Some(task)),
            FollowUpState::Scheduled => Ok(None),
            FollowUpState::Cancelled => Err("follow-up was cancelled".into()),
        }
    })
}

fn verify_delivery(
    kernel: &mut Kernel,
    root: &Path,
    ctx: &TaskContext,
    spec: &FollowUp,
    task: &str,
) -> Result<()> {
    let snapshot = until("completed follow-up task", || {
        let view = kernel.snapshot_in_context(ctx, task)?;
        match view.state.as_str() {
            "completed" => Ok(Some(view)),
            "accepted" | "running" => Ok(None),
            _ => Err(format!("unexpected task state: {view:?}").into()),
        }
    })?;
    assert_eq!(snapshot.goal, spec.goal);
    assert_eq!(snapshot.grants, spec.grants);
    assert_eq!(snapshot.artifact.as_deref(), Some("checked public-fixture"));
    let events = kernel.event_page_in_context(ctx, task, 0, 20)?;
    assert_eq!(
        events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        [
            "accepted",
            "follow_up_fired",
            "dispatched",
            "observed",
            "completed"
        ]
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&events[1].detail)?,
        serde_json::json!({"source":spec.source,"event_id":spec.event_id,"due_at_ms":spec.due_at_ms})
    );
    let calls = fs::read_to_string(root.join(format!("{task}.calls")))?;
    assert_eq!(calls.lines().count(), 1);
    let (_, actual_ctx, action): (String, TaskContext, Action) = serde_json::from_str(&calls)?;
    assert_eq!(&actual_ctx, ctx);
    assert_eq!(action.input, spec.goal);
    assert_eq!(action.resource, spec.grants[0].resource);
    Ok(())
}

fn contract(test_name: &str, database: impl Fn(&Path) -> Result<Database>) -> Result<()> {
    if let Some(path) = std::env::var_os(CHILD_DIR) {
        let root = PathBuf::from(path);
        let db = database(&root)?;
        let _runtime = if root.join("task-timer-fixture").exists() {
            task_timer::start_timer(&db, &root)?
        } else {
            start(&db, &root)?
        };
        fs::write(root.join("ready"), "ready")?;
        thread::sleep(Duration::from_secs(40));
        return Err("child runtime was not stopped by its parent".into());
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let db = database(root)?;
    let owner = start_child(test_name, root)?;
    let ctx = TaskContext {
        tenant: "test-tenant".into(),
        subject: "owner".into(),
        conversation: uuid::Uuid::new_v4().to_string(),
        agent: "Lunima".into(),
    };
    let due_at_ms = now_ms()? + 2500;
    let follow_up = FollowUp {
        source: "calendar".into(),
        event_id: "one/job:check".into(),
        due_at_ms,
        goal: "check public Web3 roles for the original conversation".into(),
        grants: vec![Grant {
            tool: "jobs.read".into(),
            resource: "public-fixture".into(),
        }],
    };
    let task = catch_up_after_restart(&db, root, &ctx, &follow_up, owner)?;
    concurrent_redelivery(&db, root, &ctx, &follow_up)?;
    live_deadline_while_busy(&db, root, &ctx, &follow_up)?;
    let mut kernel = Kernel::session(&db)?;
    assert_eq!(
        kernel.deliver_follow_up(&ctx, &follow_up.source, &follow_up.event_id)?,
        FollowUpState::Fired { task: task.clone() },
    );
    verify_delivery(&mut kernel, root, &ctx, &follow_up, &task)?;
    task_timer::contract(test_name, &database)
}

fn count_tasks(kernel: &Kernel, ctx: &TaskContext) -> Result<usize> {
    Ok(kernel
        .list()?
        .into_iter()
        .filter(|t| t.context.as_ref() == Some(ctx))
        .count())
}

fn catch_up_after_restart(
    db: &Database,
    root: &Path,
    ctx: &TaskContext,
    follow_up: &FollowUp,
    owner: Owner,
) -> Result<String> {
    let mut kernel = Kernel::session(db)?;
    let withdrawn = FollowUp {
        event_id: "withdrawn".into(),
        ..follow_up.clone()
    };
    assert_eq!(
        kernel.schedule_follow_up(ctx, follow_up)?,
        FollowUpState::Scheduled
    );
    assert_eq!(
        kernel.deliver_follow_up(ctx, &follow_up.source, &follow_up.event_id)?,
        FollowUpState::Scheduled
    );
    assert_eq!(
        kernel.schedule_follow_up(ctx, &withdrawn)?,
        FollowUpState::Scheduled
    );
    assert_eq!(
        kernel.cancel_follow_up(ctx, &withdrawn.source, &withdrawn.event_id)?,
        FollowUpState::Cancelled
    );
    drop(kernel);
    drop(owner); // Kill and reap the process that holds the actual scheduler lock.
    let remaining = follow_up.due_at_ms - now_ms()?;
    assert!(
        remaining > 0,
        "executor must be offline before the deadline"
    );
    thread::sleep(Duration::from_millis(remaining as u64 + 20));

    let mut kernel = Kernel::session(db)?;
    assert_eq!(
        kernel.follow_up_status(ctx, &follow_up.source, &follow_up.event_id)?,
        FollowUpState::Scheduled
    );
    assert!(
        !kernel
            .list()?
            .iter()
            .any(|t| t.context.as_ref() == Some(ctx))
    );
    let runtime = start(db, root)?;
    let first = fired(&kernel, ctx, follow_up)?;
    verify_delivery(&mut kernel, root, ctx, follow_up, &first)?;
    assert_eq!(
        kernel.schedule_follow_up(ctx, &withdrawn)?,
        FollowUpState::Cancelled
    );
    assert_eq!(
        kernel.deliver_follow_up(ctx, &withdrawn.source, &withdrawn.event_id)?,
        FollowUpState::Cancelled
    );
    assert_eq!(
        kernel.schedule_follow_up(ctx, follow_up)?,
        FollowUpState::Fired {
            task: first.clone()
        }
    );
    assert_eq!(count_tasks(&kernel, ctx)?, 1);
    drop(runtime);
    Ok(first)
}

fn concurrent_redelivery(
    db: &Database,
    root: &Path,
    ctx: &TaskContext,
    follow_up: &FollowUp,
) -> Result<()> {
    let mut kernel = Kernel::session(db)?;
    let before = count_tasks(&kernel, ctx)?;
    let duplicate = FollowUp {
        event_id: "duplicate".into(),
        due_at_ms: 0,
        ..follow_up.clone()
    };
    let invalid_context = TaskContext {
        subject: "invalid\0subject".into(),
        ..ctx.clone()
    };
    assert!(
        kernel
            .schedule_follow_up(&invalid_context, &duplicate)
            .is_err()
    );
    let register = |k: &mut Kernel| k.schedule_follow_up(ctx, &duplicate);
    assert_eq!(
        race(db, register, register)?,
        (FollowUpState::Scheduled, FollowUpState::Scheduled)
    );
    for changed in [
        FollowUp {
            goal: "changed request".into(),
            ..duplicate.clone()
        },
        FollowUp {
            due_at_ms: 1,
            ..duplicate.clone()
        },
        FollowUp {
            grants: vec![],
            ..duplicate.clone()
        },
    ] {
        let err = kernel.schedule_follow_up(ctx, &changed).unwrap_err();
        assert!(matches!(
            err.downcast_ref::<CommandError>(),
            Some(CommandError::Conflict(_))
        ));
    }
    let deliver = |k: &mut Kernel| k.deliver_follow_up(ctx, &duplicate.source, &duplicate.event_id);
    let (sent, replayed) = race(db, deliver, deliver)?;
    assert_eq!(sent, replayed);
    let FollowUpState::Fired { task: second } = sent else {
        panic!("due event should fire")
    };
    assert_eq!(
        kernel.cancel_follow_up(ctx, &duplicate.source, &duplicate.event_id)?,
        replayed
    );
    let other = TaskContext {
        subject: "other user".into(),
        ..ctx.clone()
    };
    for result in [
        kernel.follow_up_status(&other, &duplicate.source, &duplicate.event_id),
        kernel.cancel_follow_up(&other, &duplicate.source, &duplicate.event_id),
        kernel.deliver_follow_up(&other, &duplicate.source, &duplicate.event_id),
    ] {
        assert!(matches!(
            result.unwrap_err().downcast_ref::<CommandError>(),
            Some(CommandError::NotFound)
        ));
    }
    assert_eq!(
        kernel.schedule_follow_up(&other, &duplicate)?,
        FollowUpState::Scheduled
    );
    assert_eq!(
        kernel.cancel_follow_up(&other, &duplicate.source, &duplicate.event_id)?,
        FollowUpState::Cancelled
    );
    let racing = FollowUp {
        source: "another source".into(),
        ..duplicate.clone()
    };
    assert_eq!(
        kernel.schedule_follow_up(ctx, &racing)?,
        FollowUpState::Scheduled
    );
    let (delivered, revoked) = race(
        db,
        |k| k.deliver_follow_up(ctx, &racing.source, &racing.event_id),
        |k| k.cancel_follow_up(ctx, &racing.source, &racing.event_id),
    )?;
    assert_eq!(delivered, revoked);

    let _runtime = start(db, root)?;
    verify_delivery(&mut kernel, root, ctx, &duplicate, &second)?;
    let mut expected_tasks = before + 1;
    match delivered {
        FollowUpState::Fired { task } => {
            verify_delivery(&mut kernel, root, ctx, &racing, &task)?;
            expected_tasks += 1;
        }
        FollowUpState::Cancelled => {}
        FollowUpState::Scheduled => panic!("both operations returned without settling the race"),
    }
    assert_eq!(count_tasks(&kernel, ctx)?, expected_tasks);
    Ok(())
}

fn live_deadline_while_busy(
    db: &Database,
    root: &Path,
    ctx: &TaskContext,
    follow_up: &FollowUp,
) -> Result<()> {
    let mut kernel = Kernel::session(db)?;
    let runtime = start(db, root)?;
    // A live deadline can admit a task while the model/tool slot is occupied.
    let busy = kernel.submit_in_context(ctx, "hold", HOLD_SLOT, &follow_up.grants)?;
    runtime.handle().wake();
    until("busy tool start", || {
        Ok(root.join(format!("{busy}.calls")).exists().then_some(()))
    })?;
    let live = FollowUp {
        event_id: "live deadline".into(),
        due_at_ms: now_ms()? + 350,
        ..follow_up.clone()
    };
    kernel.schedule_follow_up(ctx, &live)?;
    runtime.handle().wake_follow_ups();
    let live_id = fired(&kernel, ctx, &live)?;
    assert_eq!(kernel.snapshot_in_context(ctx, &live_id)?.state, "accepted");
    assert!(!root.join(format!("{live_id}.calls")).exists());
    let external = FollowUp {
        event_id: "different host process".into(),
        due_at_ms: 0,
        ..follow_up.clone()
    };
    // A session without the scheduler handle still has its commit discovered automatically.
    Kernel::session(db)?.schedule_follow_up(ctx, &external)?;
    let external_id = fired(&kernel, ctx, &external)?;
    assert_eq!(
        kernel.snapshot_in_context(ctx, &external_id)?.state,
        "accepted"
    );
    fs::write(root.join("release-slot"), "released")?;
    verify_delivery(&mut kernel, root, ctx, &live, &live_id)?;
    verify_delivery(&mut kernel, root, ctx, &external, &external_id)
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_one_shot_follow_ups() -> Result<()> {
    contract("sqlite_one_shot_follow_ups", |root| {
        Ok(Database::sqlite(root.join("tasks.db")))
    })
}

#[cfg(feature = "postgres-store")]
#[test]
#[ignore = "requires a dedicated PostgreSQL test database"]
fn postgres_one_shot_follow_ups() -> Result<()> {
    contract("postgres_one_shot_follow_ups", |_| {
        Database::postgres(&std::env::var("LUNIMA_TEST_DATABASE_URL")?)
    })
}
