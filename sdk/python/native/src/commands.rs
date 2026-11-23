use lunima_core::{
    AgentRoute, ApprovalRule, Control, FollowUp, Grant, Kernel, MemoryChange, Result, Scheduler,
    TaskContext, TaskOptions,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Command {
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
    History {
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
        command: String,
        change: MemoryChange,
    },
    MemoryRevision {
        topic: String,
        key: String,
    },
    Memories {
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
}

pub fn run(
    k: &mut Kernel,
    scheduler: &Scheduler,
    ctx: &TaskContext,
    cmd: Command,
) -> Result<Value> {
    let value = match cmd {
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
        } => {
            for peer in peers {
                grants.push(peer.grant()?);
            }
            let options = TaskOptions {
                pause_before: pause_before.as_deref(),
                required_delivery: required_delivery.as_ref(),
            };
            let task = k.submit_with_options_in_context(ctx, &command, &goal, &grants, options)?;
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
        Command::History { before, limit } => {
            json!(k.conversation_history(ctx, before.as_deref(), limit)?)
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
        Command::Memory { command, change } => json!(k.change_memory(ctx, &command, &change)?),
        Command::MemoryRevision { topic, key } => json!(k.memory_revision(ctx, &topic, &key)?),
        Command::Memories {
            topic,
            after,
            limit,
        } => json!(k.memories_in_topic(ctx, &topic, after.as_deref(), limit)?),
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
    };
    Ok(value)
}
