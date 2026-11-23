use lunima_core::{Action, Host, Reconciliation, Result, TaskContext, ToolCall, ToolRegistry};
use std::sync::Arc;

struct Provider(&'static str);
impl Host for Provider {
    fn supports(&self, action: &Action) -> bool {
        action.resource == "document"
    }
    fn can_overlap_revision(&self, _: &Action) -> bool {
        self.0 == "read"
    }
    fn execute(&self, operation: &str, _: &Action) -> Result<String> {
        Ok(format!("{}:{operation}", self.0))
    }
    fn execute_for(&self, call: &ToolCall<'_>, _: &Action) -> Result<String> {
        Ok(format!(
            "{}:{}:{}:{}",
            self.0,
            call.context.unwrap().agent,
            call.operation,
            call.version
        ))
    }
    fn reconcile_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<Reconciliation> {
        Ok(Reconciliation::Applied(self.execute_for(call, action)?))
    }
}

#[test]
fn independent_providers_keep_their_identity_policy_and_receipt_lookup() -> Result<()> {
    let mut registry = ToolRegistry::new();
    registry.register("inspect", Arc::new(Provider("read")))?;
    registry.register("publish", Arc::new(Provider("write")))?;
    assert!(
        registry
            .register("inspect", Arc::new(Provider("wrong")))
            .is_err()
    );
    assert_eq!(registry.names().collect::<Vec<_>>(), ["inspect", "publish"]);
    let ctx = TaskContext {
        tenant: "t".into(),
        subject: "s".into(),
        conversation: "c".into(),
        agent: "editor".into(),
    };
    let call = ToolCall {
        operation: "op",
        version: 3,
        task: "task",
        context: Some(&ctx),
    };
    let mut action = Action {
        tool: "inspect".into(),
        resource: "document".into(),
        input: "source".into(),
    };
    assert!(registry.supports(&action) && registry.can_overlap_revision(&action));
    assert_eq!(registry.execute("op", &action)?, "read:op");
    action.tool = "publish".into();
    assert!(!registry.can_overlap_revision(&action));
    assert_eq!(registry.execute_for(&call, &action)?, "write:editor:op:3");
    assert!(
        matches!(registry.reconcile_for(&call, &action)?, Reconciliation::Applied(v) if v=="write:editor:op:3")
    );
    action.resource = "other".into();
    assert!(!registry.supports(&action));
    assert!(registry.execute("op", &action).is_err());
    action.tool = "removed".into();
    assert!(matches!(
        registry.reconcile_for(&call, &action)?,
        Reconciliation::Unknown(_)
    ));
    Ok(())
}

#[cfg(feature = "sqlite")]
#[test]
fn manual_host_validates_artifacts_without_manufacturing_a_tool_call() -> Result<()> {
    use lunima_core::{Decision, Kernel, Model, Snapshot};

    struct Echo;
    impl Model for Echo {
        fn next(&self, task: &Snapshot) -> Result<Decision> {
            Ok(Decision::Complete(task.goal.to_uppercase()))
        }
    }

    let directory = tempfile::tempdir()?;
    let mut kernel = Kernel::open(&directory.path().join("tasks.db"))?;
    let host = ToolRegistry::new();
    let default = kernel.submit("default", "hello", &[])?;
    kernel.tick(&Echo, &host)?;
    assert_eq!(kernel.snapshot(&default)?.state, "failed");
    let custom = kernel.submit("custom", "hello", &[])?;
    let validate = |task: &Snapshot, candidate: &str| -> Result<()> {
        assert!(task.observations.is_empty());
        assert_eq!(candidate, task.goal.to_uppercase());
        Ok(())
    };
    kernel.tick_with_completion(&Echo, &host, &validate)?;
    assert_eq!(kernel.snapshot(&custom)?.artifact.as_deref(), Some("HELLO"));
    Ok(())
}
