use super::{Agent, Echo, read};
use lunima_core::{
    Control, Database, ExecutionLimits, Kernel, Result, TaskContext, TaskOptions, WaitReason,
};

pub(super) fn contract(db: &Database, ctx: &TaskContext) -> Result<()> {
    let mut kernel = Kernel::open_database(db)?;
    let command = "limited-read";
    let goal = "Read one record";
    let invalid = ExecutionLimits {
        max_tool_calls: Some(-1),
        deadline_ms: None,
    };
    let expired = ExecutionLimits {
        max_tool_calls: Some(1),
        deadline_ms: Some(0),
    };
    assert!(
        kernel
            .submit_limited_in_context(
                ctx,
                command,
                goal,
                &[read()],
                TaskOptions::default(),
                &invalid
            )
            .is_err()
    );
    assert!(kernel.submitted_task_in_context(ctx, command)?.is_none());

    let id = kernel.submit_limited_in_context(
        ctx,
        command,
        goal,
        &[read()],
        TaskOptions::default(),
        &expired,
    )?;
    kernel.tick(&Agent, &Echo)?;
    let held = kernel.snapshot_in_context(ctx, &id)?;
    assert!(
        matches!(held.waiting_on.as_slice(), [WaitReason::ExecutionLimit { reason }] if reason == "deadline")
    );
    let timing = kernel.first_dispatch_timing_in_context(ctx, &id, None)?;
    assert!(timing.admitted_at_ms.is_some());
    assert!(timing.worker_started_at_ms.is_some());
    assert!(timing.model_started_at_ms.is_none());
    drop(kernel);

    let mut kernel = Kernel::open_database(db)?;
    let raised = ExecutionLimits {
        max_tool_calls: Some(1),
        deadline_ms: None,
    };
    kernel.control_in_context(ctx, &id, "allow-one", 1, Control::SetLimits(raised))?;
    kernel.tick(&Agent, &Echo)?;
    kernel.tick(&Agent, &Echo)?;
    assert_eq!(kernel.snapshot_in_context(ctx, &id)?.state, "completed");
    let timing = kernel.first_dispatch_timing_in_context(ctx, &id, Some(1))?;
    assert_eq!(timing.model_outcome.as_deref(), Some("returned"));
    assert!(timing.dispatched_at_ms.is_some() && timing.observed_at_ms.is_some());
    let replay = kernel.submit_limited_in_context(
        ctx,
        command,
        goal,
        &[read()],
        TaskOptions::default(),
        &expired,
    )?;
    assert_eq!(id, replay);
    Ok(())
}
