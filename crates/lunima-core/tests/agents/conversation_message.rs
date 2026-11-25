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
    round_trip(k, db, owner, &recipient)?;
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

struct RoundTrip<'a>(&'a Database);
const REPLY: &str = "conversation.reply";
const ANSWER: &str = "Thanks for the greeting.";

impl Model for RoundTrip<'_> {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if let Some(observation) = task.observations.last() {
            return Ok(Decision::Complete(observation.output.clone()));
        }
        let route = &task.grants[0];
        let (destination, text) = if route.tool == SENDER {
            (&task.goal, TEXT)
        } else {
            (&route.resource, ANSWER)
        };
        Ok(Decision::Act(Action {
            tool: route.tool.clone(),
            resource: route.resource.clone(),
            input: serde_json::json!({"destination":destination,"text":text}).to_string(),
        }))
    }
}

impl Host for RoundTrip<'_> {
    fn execute(&self, _: &str, _: &Action) -> Result<String> {
        unreachable!()
    }

    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        let mut k = Kernel::session(self.0)?;
        let ctx = call.context.unwrap();
        let args: serde_json::Value = serde_json::from_str(&action.input)?;
        let dest = args["destination"].as_str().unwrap();
        if action.tool == SENDER {
            let grant = Grant {
                tool: REPLY.into(),
                resource: ctx.conversation.clone(),
            };
            return k.admit_conversation_message(call, dest, TEXT, &[grant]);
        }
        if k.history_in_context(ctx, call.task, 1)?[0].origin != "message" {
            assert!(k.return_conversation_reply(call, dest, ANSWER).is_err());
            return Ok("denied".into());
        }
        assert!(
            k.return_conversation_reply(call, "third-party", ANSWER)
                .is_err()
        );
        assert!(
            k.return_conversation_reply(call, dest, "substituted")
                .is_err()
        );
        let outsider = TaskContext {
            subject: "stranger".into(),
            ..ctx.clone()
        };
        assert!(
            k.return_conversation_reply(
                &ToolCall {
                    context: Some(&outsider),
                    ..*call
                },
                dest,
                ANSWER
            )
            .is_err()
        );
        if ctx.conversation == "cancel-source" {
            assert!(!k.conversation_reply_authorized(ctx, call.task, dest)?);
            assert!(k.return_conversation_reply(call, dest, ANSWER).is_err());
            return Ok("source cancelled".into());
        }
        assert!(k.conversation_reply_authorized(ctx, call.task, dest)?);
        if ctx.conversation == "cancel-return" {
            k.control_in_context(
                ctx,
                call.task,
                "withdraw-reply",
                call.version,
                Control::Cancel,
            )?;
            assert!(k.return_conversation_reply(call, dest, ANSWER).is_err());
            return Ok("cancelled".into());
        }
        let id = k.return_conversation_reply(call, dest, ANSWER)?;
        assert_eq!(k.return_conversation_reply(call, dest, ANSWER)?, id);
        assert_eq!(
            k.conversation_message_receipt(ctx, call.task, call.operation)?,
            Some(id)
        );
        Ok(ANSWER.into())
    }
}

fn round_trip(
    k: &mut Kernel,
    db: &Database,
    owner: &TaskContext,
    recipient: &TaskContext,
) -> Result<()> {
    let runner = RoundTrip(db);
    let route = [Grant {
        tool: SENDER.into(),
        resource: "owner-directed".into(),
    }];
    let cancelled = TaskContext {
        conversation: "cancel-return".into(),
        ..owner.clone()
    };
    let withdrawn = TaskContext {
        conversation: "cancel-source".into(),
        ..owner.clone()
    };
    for dest in [&cancelled, &withdrawn] {
        k.submit_in_context(dest, "open", "open", &[evidence()])?;
    }
    drain(k)?;
    for dest in [recipient, &cancelled, &withdrawn] {
        let source = k.submit_in_context(
            owner,
            &format!("reply-{}", dest.conversation),
            &dest.conversation,
            &route,
        )?;
        assert!(k.tick(&runner, &runner)?);
        let incoming = k.conversation_history(dest, None, 1)?.turns.pop().unwrap();
        assert_eq!(incoming.origin, "message");
        if dest == &withdrawn {
            k.control_in_context(owner, &source, "withdraw-source", 1, Control::Cancel)?;
        }
        // Another session takes over between admission and recipient execution.
        let mut restarted = Kernel::session(db)?;
        for _ in 0..6 {
            if !restarted.tick(&runner, &runner)? {
                break;
            }
        }
        let target = restarted.snapshot_in_context(dest, &incoming.id)?;
        if dest == recipient {
            assert_eq!(target.artifact.as_deref(), Some(ANSWER));
        } else if dest == &withdrawn {
            assert_eq!(target.artifact.as_deref(), Some("source cancelled"));
        } else {
            assert_eq!(target.state, "cancelled");
        }
    }
    // A route-shaped grant alone has no correlated inbound message to answer.
    let forged = k.submit_in_context(
        recipient,
        "forged",
        "fabricated",
        &[Grant {
            tool: REPLY.into(),
            resource: owner.conversation.clone(),
        }],
    )?;
    for _ in 0..2 {
        assert!(k.tick(&runner, &runner)?);
    }
    assert_eq!(
        k.snapshot_in_context(recipient, &forged)?
            .artifact
            .as_deref(),
        Some("denied")
    );
    let returned: Vec<_> = k
        .conversation_history(owner, None, 100)?
        .turns
        .into_iter()
        .filter(|t| t.origin == "message" && t.goal.as_deref() == Some(ANSWER))
        .collect();
    assert_eq!(returned.len(), 1);
    assert_eq!(
        returned[0].source_conversation.as_ref(),
        Some(&recipient.conversation)
    );
    let passive = k.snapshot_in_context(owner, &returned[0].id)?;
    assert_eq!(passive.state, "completed");
    assert!(passive.grants.is_empty() && passive.observations.is_empty());
    Ok(())
}
