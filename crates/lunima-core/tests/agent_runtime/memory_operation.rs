use super::{Database, Kernel, Result, TaskContext, act, read};
use lunima_core::{
    Action, Control, Decision, Host, MemoryChange, MemoryScope, Model, Snapshot, ToolCall,
};

struct Writer<'a>(&'a Database);

impl Model for Writer<'_> {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        Ok(act(&task.goal))
    }
}

impl Host for Writer<'_> {
    fn execute(&self, _: &str, _: &Action) -> Result<String> {
        unreachable!("requires the dispatched operation")
    }

    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        let mut kernel = Kernel::session(self.0)?;
        let ctx = call.context.unwrap();
        let scope = MemoryScope::Conversation;
        let change = MemoryChange {
            source_task: call.task.into(),
            topic: "receipt".into(),
            key: action.input.clone(),
            expected_revision: 0,
            value: Some("confirmed".into()),
        };
        let apply = |kernel: &mut Kernel| {
            kernel.change_memory_for_operation(ctx, scope, call.operation, call.version, &change)
        };
        assert!(
            kernel
                .memory_change_receipt(ctx, scope, call.operation, &change)?
                .is_none()
        );
        let applied = action.input == "write-first";
        if applied {
            assert_eq!(apply(&mut kernel)?, 1);
        }
        kernel.control_in_context(
            ctx,
            call.task,
            &format!("cancel-{}", action.input),
            call.version,
            Control::Cancel,
        )?;
        let replay = apply(&mut kernel);
        if applied {
            assert_eq!(replay?, 1);
        } else {
            assert!(replay.is_err());
        }
        assert_eq!(
            kernel.memory_change_receipt(ctx, scope, call.operation, &change)?,
            applied.then_some(1)
        );
        assert_eq!(
            kernel.memory_revision_scoped(ctx, scope, "receipt", &action.input)?,
            i64::from(applied)
        );
        Ok("inspect persisted memory".into())
    }
}

pub(super) fn contract(db: &Database, original: &TaskContext) -> Result<()> {
    let mut kernel = Kernel::open_database(db)?;
    let writer = Writer(db);
    for order in ["write-first", "cancel-first"] {
        let ctx = TaskContext {
            conversation: order.into(),
            ..original.clone()
        };
        let id = kernel.submit_in_context(&ctx, order, order, &[read()])?;
        assert!(kernel.tick(&writer, &writer)?);
        assert_eq!(kernel.snapshot(&id)?.state, "cancelled");
    }
    Ok(())
}
