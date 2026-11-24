use super::{Database, Kernel, TaskContext, drain, evidence};
use lunima_core::{Action, Control, Decision, Grant, Host, Model, Result, Snapshot, ToolCall};
use std::sync::Barrier;

const TEXT: &str = "你好！";
const SENDER: &str = "conversation.send";

struct Send;
impl Model for Send {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if let Some(observation) = task.observations.last() {
            return Ok(Decision::Complete(observation.output.clone()));
        }
        let input = serde_json::json!({"destination":task.goal,"text":TEXT});
        Ok(Decision::Act(Action {
            tool: SENDER.into(),
            resource: "owner-directed".into(),
            input: input.to_string(),
        }))
    }
}

struct Deliver<'a>(&'a Database);
impl Host for Deliver<'_> {
    fn execute(&self, _: &str, _: &Action) -> Result<String> {
        unreachable!()
    }

    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        let destination: String =
            serde_json::from_str::<serde_json::Value>(&action.input)?["destination"]
                .as_str()
                .unwrap()
                .into();
        let ctx = call.context.unwrap();
        let send = |k: &mut Kernel, who, text| {
            k.send_conversation_message(
                who,
                call.task,
                call.version,
                call.operation,
                &destination,
                text,
            )
        };
        let mut k = Kernel::session(self.0)?;
        assert!(
            k.conversation_message_receipt(ctx, call.task, call.operation)?
                .is_none()
        );
        let outsider = TaskContext {
            subject: "other".into(),
            ..ctx.clone()
        };
        assert!(send(&mut k, &outsider, TEXT).is_err());
        assert!(send(&mut k, ctx, "rewritten message").is_err());
        if destination == "other-only" {
            assert!(send(&mut k, ctx, TEXT).is_err());
            return Ok("denied".into());
        }
        if destination == "cancel-first" {
            k.control_in_context(ctx, call.task, "cancel", call.version, Control::Cancel)?;
            assert!(send(&mut k, ctx, TEXT).is_err());
            return Ok("cancelled".into());
        }
        let barrier = Barrier::new(2);
        let mut session = Kernel::session(self.0)?;
        let raced = std::thread::scope(|scope| -> Result<String> {
            let other = scope.spawn(|| -> Result<String> {
                barrier.wait();
                send(&mut session, ctx, TEXT)
            });
            barrier.wait();
            let turn = send(&mut k, ctx, TEXT)?;
            assert_eq!(other.join().unwrap()?, turn);
            Ok(turn)
        })?;
        assert_eq!(
            k.conversation_message_receipt(ctx, call.task, call.operation)?,
            Some(raced.clone())
        );
        assert!(
            k.conversation_message_receipt(&outsider, call.task, call.operation)
                .is_err()
        );
        Ok(raced)
    }
}

pub(super) fn contract(k: &mut Kernel, db: &Database, owner: &TaskContext) -> Result<()> {
    let room = |id: &str| TaskContext {
        conversation: id.into(),
        ..owner.clone()
    };
    let recipient = room("receive");
    let foreign = TaskContext {
        subject: "other".into(),
        ..room("other-only")
    };
    for ctx in [&recipient, &foreign, &room("cancel-first")] {
        k.submit_in_context(ctx, "open", "open", &[evidence()])?;
    }
    drain(k)?;
    let grants = [Grant {
        tool: SENDER.into(),
        resource: "owner-directed".into(),
    }];
    let source = k.submit_in_context(owner, "greet", &recipient.conversation, &grants)?;
    for _ in 0..2 {
        assert!(k.tick(&Send, &Deliver(db))?);
    }
    let turn = k.snapshot_in_context(owner, &source)?.artifact.unwrap();
    assert_eq!(
        k.submit_in_context(owner, "greet", "receive", &grants)?,
        source
    );
    let mut check = Kernel::session(db)?;
    let history = check.conversation_history(&recipient, None, 10)?;
    let [_, message] = history.turns.as_slice() else {
        panic!("expected one new turn")
    };
    assert_eq!(
        (
            &message.id,
            message.origin.as_str(),
            message.goal.as_deref()
        ),
        (&turn, "message", Some(TEXT))
    );
    assert_eq!(
        message.source_conversation.as_ref(),
        Some(&owner.conversation)
    );
    assert!(message.received_at_ms.is_some_and(|ms| ms > 0));
    assert_eq!(message.state, "completed");
    assert!(message.artifact.is_none());
    assert!(
        check
            .snapshot_in_context(&recipient, &turn)?
            .grants
            .is_empty()
    );
    assert!(check.snapshot_in_context(owner, &turn).is_err());
    assert_eq!(
        check
            .inbox_for_subject(&owner.tenant, &owner.subject, None, 100)?
            .iter()
            .filter(|event| event.kind == "conversation_message_received" && event.task == turn)
            .count(),
        1
    );
    for target in ["other-only", "cancel-first"] {
        k.submit_in_context(owner, target, target, &grants)?;
        for _ in 0..2 {
            k.tick(&Send, &Deliver(db))?;
        }
    }
    assert_eq!(
        check.conversation_history(&foreign, None, 10)?.turns.len(),
        1
    );
    assert_eq!(
        check
            .conversation_history(&room("cancel-first"), None, 10)?
            .turns
            .len(),
        1
    );
    Ok(())
}
