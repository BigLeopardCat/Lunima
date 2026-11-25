use super::{
    Action, AgentQuestion, AgentRoute, Database, Decision, Grant, Host, Kernel, Model, Result,
    Snapshot, TaskContext,
};
use lunima_core::{CompletionPolicy, ObservedOutput, ToolCall};
use std::cell::RefCell;

const RECIPIENT: &str = "operations-room";

struct StatusModel;
impl Model for StatusModel {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if task.requested_by.is_some() {
            return Ok(match task.observations.last() {
                Some(receipt) => Decision::Complete(receipt.output.clone()),
                None => Decision::Act(Action {
                    tool: "status.read".into(),
                    resource: "gateway".into(),
                    input: "{}".into(),
                }),
            });
        }
        Ok(match task.delegates.first() {
            None => Decision::Delegate(vec![AgentQuestion {
                agent: "operator".into(),
                conversation: RECIPIENT.into(),
                question: "Read the current gateway status".into(),
            }]),
            Some(peer) => match &peer.reply {
                Some(reply) => Decision::Complete(reply.clone()),
                None => Decision::AwaitPeers,
            },
        })
    }
}

struct StatusHost {
    recipient: TaskContext,
    calls: RefCell<Vec<String>>,
}
impl Host for StatusHost {
    fn execute(&self, _: &str, _: &Action) -> Result<String> {
        unreachable!("a delegated read has a task context")
    }

    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        assert_eq!(call.context, Some(&self.recipient));
        assert_eq!(
            (&*action.tool, &*action.resource),
            ("status.read", "gateway")
        );
        self.calls.borrow_mut().push(call.task.into());
        Ok(format!("online, sample {}", uuid::Uuid::new_v4()))
    }
}

pub(super) fn contract(mut kernel: Kernel, db: &Database, owner: &TaskContext) -> Result<()> {
    let recipient = TaskContext {
        agent: "operator".into(),
        conversation: RECIPIENT.into(),
        ..owner.clone()
    };
    let route = AgentRoute {
        agent: recipient.agent.clone(),
        conversation: recipient.conversation.clone(),
        label: Some("Operator".into()),
        grants: vec![Grant {
            tool: "status.read".into(),
            resource: "gateway".into(),
        }],
    };
    let host = StatusHost {
        recipient,
        calls: RefCell::default(),
    };
    let parent = kernel.submit_in_context(
        owner,
        "ask-operator",
        "Ask the operator for status",
        &[route.grant()?],
    )?;
    assert!(kernel.tick(&StatusModel, &host)?);
    let pending = kernel.snapshot_in_context(owner, &parent)?;
    assert_eq!(pending.state, "waiting");
    let child_id = &pending.delegates[0].task;
    assert!(kernel.snapshot_in_context(owner, child_id).is_err());
    drop(kernel);

    let mut kernel = Kernel::open_database(db)?;
    for _ in 0..12 {
        if !kernel.tick(&StatusModel, &host)? {
            break;
        }
    }
    let child = kernel.snapshot_in_context(&host.recipient, child_id)?;
    assert_eq!(child.requested_by.as_ref(), Some(&parent));
    assert_eq!(&*host.calls.borrow(), std::slice::from_ref(child_id));
    assert_eq!(child.observations.len(), 1);
    let status = child.observations[0].output.as_str();
    let parent = kernel.snapshot_in_context(owner, &parent)?;
    assert_eq!(parent.delegates.len(), 1);
    assert_eq!(parent.delegates[0].task, *child_id);
    assert_eq!(parent.delegates[0].reply.as_deref(), Some(status));
    assert!(parent.observations.is_empty());
    assert!(ObservedOutput.validate(&parent, "online").is_err());
    assert_eq!(
        parent.artifact.as_deref(),
        Some(status),
        "{:?}",
        parent.problem
    );
    Ok(())
}
