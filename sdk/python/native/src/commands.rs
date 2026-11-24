use lunima_core::{
    AgentRoute, ApprovalRule, Control, ExecutionLimits, Finding, FollowUp, Grant, Kernel,
    MemoryChange, MemoryScope, Observation, Result, Scheduler, TaskContext, TaskOptions,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Command {
    SendConversationMessage {
        task: String,
        version: i64,
        operation: String,
        destination: String,
        text: String,
    },
    ConversationMessageReceipt {
        task: String,
        operation: String,
    },
    ApprovalPolicy,
    SetApprovalPolicy {
        rules: Vec<ApprovalRule>,
        expected_revision: i64,
    },
    Submit {
        command: String,
        goal: String,
        grants: Vec<Grant>,
        peers: Vec<AgentRoute>,
        pause_before: Option<String>,
        required_delivery: Option<Grant>,
        #[serde(default)]
        limits: ExecutionLimits,
    },
    Control {
        task: String,
        command: String,
        version: i64,
        change: Control,
    },
    Snapshot {
        task: String,
    },
    Timing {
        task: String,
        version: Option<i64>,
    },
    History {
        before: Option<String>,
        limit: usize,
    },
    Conversations {
        before: Option<String>,
        limit: usize,
    },
    Events {
        task: String,
        after: i64,
        limit: i64,
    },
    Trace {
        task: String,
        after: i64,
        limit: i64,
    },
    PlanHistory {
        task: String,
        version: i64,
        after: i64,
        limit: i64,
    },
    Progress {
        task: String,
        version: i64,
        operation: String,
        text: String,
    },
    Memory {
        #[serde(default)]
        scope: MemoryScope,
        command: String,
        change: MemoryChange,
    },
    MemoryRevision {
        #[serde(default)]
        scope: MemoryScope,
        topic: String,
        key: String,
    },
    Memories {
        #[serde(default)]
        scope: MemoryScope,
        topic: String,
        after: Option<String>,
        limit: i64,
    },
    Schedule {
        occurrence: FollowUp,
        background: bool,
    },
    Revoke {
        source: String,
        event_id: String,
    },
    Occurrence {
        source: String,
        event_id: String,
    },
    Inbox {
        before: Option<i64>,
        limit: i64,
    },
    Interest {
        topic: String,
    },
    SetInterest {
        topic: String,
        expected_revision: i64,
        interest: Option<lunima_core::Interest>,
    },
    ScheduleInterest {
        topic: String,
        revision: i64,
        event_id: String,
        due_at_ms: i64,
    },
    RecordInterestObservation {
        topic: String,
        revision: i64,
        event_id: String,
        observation: Observation,
        finding: Option<Finding>,
    },
    ContactReceipt {
        topic: String,
        event_id: String,
    },
}

pub fn run(
    k: &mut Kernel,
    scheduler: &Scheduler,
    ctx: &TaskContext,
    cmd: Command,
) -> Result<Value> {
    let value = match cmd {
        Command::SendConversationMessage {
            task,
            version,
            operation,
            destination,
            text,
        } => {
            let turn =
                k.send_conversation_message(ctx, &task, version, &operation, &destination, &text)?;
            scheduler.changed();
            json!(turn)
        }
        Command::ConversationMessageReceipt { task, operation } => {
            json!(k.conversation_message_receipt(ctx, &task, &operation)?)
        }
        Command::ApprovalPolicy => json!(k.approval_policy(ctx)?),
        Command::SetApprovalPolicy {
            rules,
            expected_revision,
        } => {
            json!(k.set_approval_policy(ctx, &rules, expected_revision)?)
        }
        Command::Submit {
            command,
            goal,
            mut grants,
            peers,
            pause_before,
            required_delivery,
            limits,
        } => {
            for peer in peers {
                grants.push(peer.grant()?);
            }
            let options = TaskOptions {
                pause_before: pause_before.as_deref(),
                required_delivery: required_delivery.as_ref(),
            };
            let task =
                k.submit_limited_in_context(ctx, &command, &goal, &grants, options, &limits)?;
            scheduler.wake();
            json!(task)
        }
        Command::Control {
            task,
            command,
            version,
            change,
        } => {
            let receipt = k.control_in_context(ctx, &task, &command, version, change)?;
            scheduler.wake();
            json!(receipt)
        }
        Command::Snapshot { task } => json!(k.snapshot_in_context(ctx, &task)?),
        Command::Timing { task, version } => {
            json!(k.first_dispatch_timing_in_context(ctx, &task, version)?)
        }
        Command::History { before, limit } => {
            json!(k.conversation_history(ctx, before.as_deref(), limit)?)
        }
        Command::Conversations { before, limit } => {
            json!(k.conversation_directory(ctx, before.as_deref(), limit)?)
        }
        Command::Events { task, after, limit } => {
            json!(k.event_page_in_context(ctx, &task, after, limit)?)
        }
        Command::Trace { task, after, limit } => {
            json!(k.trace_in_context(ctx, &task, after, limit)?)
        }
        Command::PlanHistory {
            task,
            version,
            after,
            limit,
        } => json!(k.plan_history_in_context(ctx, &task, version, after, limit)?),
        Command::Progress {
            task,
            version,
            operation,
            text,
        } => {
            let accepted = k.report_progress(ctx, &task, version, &operation, &text)?;
            if accepted {
                scheduler.changed();
            }
            json!(accepted)
        }
        Command::Memory {
            scope,
            command,
            change,
        } => json!(k.change_memory_scoped(ctx, scope, &command, &change)?),
        Command::MemoryRevision { scope, topic, key } => {
            json!(k.memory_revision_scoped(ctx, scope, &topic, &key)?)
        }
        Command::Memories {
            scope,
            topic,
            after,
            limit,
        } => json!(k.memories_in_topic_scoped(ctx, scope, &topic, after.as_deref(), limit)?),
        Command::Schedule {
            occurrence,
            background,
        } => {
            let state = if background {
                k.schedule_background_check(ctx, &occurrence)?
            } else {
                k.schedule_follow_up(ctx, &occurrence)?
            };
            scheduler.wake_follow_ups();
            json!(state)
        }
        Command::Revoke { source, event_id } => {
            let state = k.cancel_follow_up(ctx, &source, &event_id)?;
            scheduler.wake_follow_ups();
            scheduler.wake();
            json!(state)
        }
        Command::Occurrence { source, event_id } => {
            json!(k.follow_up_status(ctx, &source, &event_id)?)
        }
        Command::Inbox { before, limit } => {
            json!(k.inbox_for_subject(&ctx.tenant, &ctx.subject, before, limit)?)
        }
        Command::Interest { topic } => json!(k.interest(ctx, &topic)?),
        Command::SetInterest {
            topic,
            expected_revision,
            interest,
        } => {
            let state = k.set_interest(ctx, &topic, expected_revision, interest.as_ref())?;
            scheduler.wake_follow_ups();
            scheduler.wake();
            json!(state)
        }
        Command::ScheduleInterest {
            topic,
            revision,
            event_id,
            due_at_ms,
        } => {
            let state = k.schedule_interest(ctx, &topic, revision, &event_id, due_at_ms)?;
            scheduler.wake_follow_ups();
            json!(state)
        }
        Command::RecordInterestObservation {
            topic,
            revision,
            event_id,
            observation,
            finding,
        } => {
            let receipt = k.record_interest_observation(
                ctx,
                &topic,
                revision,
                &event_id,
                observation,
                finding,
            )?;
            scheduler.changed();
            json!(receipt)
        }
        Command::ContactReceipt { topic, event_id } => {
            json!(k.contact_receipt(ctx, &topic, &event_id)?)
        }
    };
    Ok(value)
}
