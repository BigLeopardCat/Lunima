use super::Conversations;
use crate::{chat, plugins, team};
use lunima_core::{Action, CommandError, Kernel, Result, Snapshot, TaskContext, WaitReason};
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use serde::Serialize;
use serde_json::json;

#[derive(Serialize)]
pub(crate) struct StatusExchange {
    sequence: i64,
    version: i64,
    at_ms: i64,
    question: String,
    reply: String,
}

impl StatusExchange {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            sequence: row.get(0)?,
            version: row.get(1)?,
            at_ms: row.get(2)?,
            question: row.get(3)?,
            reply: row.get(4)?,
        })
    }
}

#[derive(Serialize)]
pub(crate) struct StatusPage {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    status_exchanges: Vec<StatusExchange>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    earlier_statuses_omitted: bool,
}

const COLUMNS: &str = "e.sequence,e.goal_version,e.occurred_at_ms,json_extract(e.detail,'$.question'),json_extract(e.detail,'$.reply')";

impl Conversations {
    pub(crate) fn status_history(&self, ctx: &TaskContext, task: &str) -> Result<StatusPage> {
        let mut query = self.db.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM events e JOIN task_context c ON c.task=e.task
             WHERE e.task=?1 AND e.kind='desktop_status' AND c.tenant=?2 AND c.subject=?3
             AND c.conversation=?4 AND c.agent=?5 ORDER BY e.sequence DESC LIMIT 33"
        ))?;
        let mut entries = query
            .query_map(
                params![task, ctx.tenant, ctx.subject, ctx.conversation, ctx.agent],
                StatusExchange::from_row,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let earlier_statuses_omitted = entries.len() > 32;
        entries.truncate(32);
        entries.reverse();
        Ok(StatusPage {
            status_exchanges: entries,
            earlier_statuses_omitted,
        })
    }

    pub(crate) fn report_status(
        &mut self,
        kernel: &mut Kernel,
        task: &str,
        room: &str,
        command: &str,
        question: &str,
    ) -> Result<StatusExchange> {
        if command.trim().is_empty()
            || command.len() > 256
            || question.trim().is_empty()
            || question.len() > 1024
        {
            return Err("进度查询需要有效的命令编号和简短的问题。".into());
        }
        // Core and this host both take the SQLite write lock before extending the event
        // sequence. The separate read-only snapshot therefore sees exactly this position.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let agent: String = tx
            .query_row(
                "SELECT c.agent FROM task_context c WHERE c.task=?1 AND c.conversation=?2
             AND c.tenant=?3 AND c.subject=?4
             AND NOT EXISTS (SELECT 1 FROM background_checks b WHERE b.task=c.task)",
                params![task, room, chat::TENANT, chat::SUBJECT],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(CommandError::NotFound)?;
        let saved = tx
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM events e WHERE e.task=?1 AND e.kind='desktop_status'
             AND json_extract(e.detail,'$.command_id')=?2"
                ),
                params![task, command],
                StatusExchange::from_row,
            )
            .optional()?;
        if let Some(saved) = saved {
            if saved.question != question {
                return Err(CommandError::Conflict("这个编号已用于另一条进度查询。".into()).into());
            }
            return Ok(saved);
        }
        let ctx = TaskContext {
            tenant: chat::TENANT.into(),
            subject: chat::SUBJECT.into(),
            conversation: room.into(),
            agent,
        };
        let snapshot = kernel.snapshot_in_context(&ctx, task)?;
        if !chat::has_api_model(&snapshot) {
            return Err(CommandError::NotFound.into());
        }
        let at_ms: i64 = tx.query_row(
            "SELECT CAST(unixepoch('subsec')*1000 AS INTEGER)",
            [],
            |r| r.get(0),
        )?;
        let timing = kernel.first_dispatch_timing_in_context(&ctx, task, Some(snapshot.version))?;
        let pending = snapshot.pending_receipts.iter().find(|p| {
            snapshot.state == "running" && p.version == snapshot.version && p.evidence.is_none()
        });
        let streaming = if let Some(pending) = pending
            && matches!(pending.action.tool.as_str(), chat::TOOL | team::PLAN)
            && snapshot
                .progress
                .as_ref()
                .is_some_and(|text| !text.is_empty())
        {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE task=?1 AND goal_version=?2
                AND operation=?3 AND kind='progress')",
                params![task, snapshot.version, pending.operation],
                |r| r.get(0),
            )?
        } else {
            false
        };
        let mut reply = describe(&snapshot, at_ms, streaming);
        if let Some(pending) = pending {
            let sent: Option<i64> = tx
                .query_row(
                    "SELECT occurred_at_ms FROM events WHERE task=?1 AND operation=?2
                AND kind='dispatched' ORDER BY sequence DESC LIMIT 1",
                    params![task, pending.operation],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if let Some(sent) = sent {
                reply.push_str(&format!(
                    " 此次请求已等待 {} 秒。",
                    at_ms.saturating_sub(sent).max(0) / 1000
                ));
            }
        }
        let terminal = matches!(
            snapshot.state.as_str(),
            "failed" | "cancelled" | "completed"
        );
        let end = if terminal {
            tx.query_row(
                "SELECT occurred_at_ms FROM events WHERE task=?1 AND goal_version=?2 AND kind=?3
                ORDER BY sequence DESC LIMIT 1",
                params![task, snapshot.version, snapshot.state],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten()
        } else {
            Some(at_ms)
        };
        if let (Some(start), Some(end)) = (timing.admitted_at_ms, end) {
            reply.push_str(&format!(
                " 本版目标已用时 {} 秒。",
                end.saturating_sub(start).max(0) / 1000
            ));
        }
        let exchange = StatusExchange {
            sequence: snapshot.cursor + 1,
            version: snapshot.version,
            at_ms,
            question: question.into(),
            reply,
        };
        let detail = json!({"command_id":command,"question":question,"reply":exchange.reply});
        tx.execute(
            "INSERT INTO events(task,sequence,kind,detail,occurred_at_ms,goal_version)
            VALUES(?1,?2,'desktop_status',?3,?4,?5)",
            params![
                task,
                exchange.sequence,
                detail.to_string(),
                at_ms,
                exchange.version
            ],
        )?;
        tx.commit()?;
        Ok(exchange)
    }
}

fn action_name(action: &Action) -> String {
    let tool = action.tool.as_str();
    let label = match tool {
        chat::TOOL => "模型回复",
        team::PLAN => "模型规划",
        team::PUBLISH => "对话交付",
        team::FOLLOW => "安排跟进",
        plugins::READ => "插件读取",
        plugins::WRITE | plugins::PREAUTHORIZED_WRITE => "插件写入",
        _ => "工具调用",
    };
    if plugins::is_plugin_tool(tool) {
        #[derive(serde::Deserialize)]
        struct Operation {
            operation: String,
        }
        if let Ok(call) = serde_json::from_str::<Operation>(&action.input)
            && !call.operation.is_empty()
            && call.operation.len() <= 96
            && call
                .operation
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return format!("{label}（{}）", call.operation);
        }
    }
    label.into()
}

fn describe(task: &Snapshot, now: i64, streaming: bool) -> String {
    let mut parts = Vec::new();
    match task.state.as_str() {
        "completed" => parts.push("本轮已完成，回复已保存在这场对话。".into()),
        "failed" => parts.push("本轮执行失败。".into()),
        "cancelled" => parts.push("本轮已取消。".into()),
        "accepted" => parts.push("这项任务已入队，正在等待执行。".into()),
        "running" if streaming => parts.push("已经开始接收模型回复正文，尚未收齐。".into()),
        "waiting" => {
            for reason in &task.waiting_on {
                let message = match reason {
                    WaitReason::UserInput { .. } => "正在等你回答本轮的澄清问题。".into(),
                    WaitReason::ActionApproval { .. } | WaitReason::DeliveryApproval { .. } => {
                        "正在等你确认待审批的操作。".into()
                    }
                    WaitReason::ActionDeclined { .. } | WaitReason::DeliveryDeclined { .. } => {
                        "操作已被拒绝，正在等待新的决定。".into()
                    }
                    WaitReason::Timer { due_at_ms, .. } => format!(
                        "正在等待定时步骤，距到期还有 {} 秒。",
                        due_at_ms.saturating_sub(now).max(0).saturating_add(999) / 1000
                    ),
                    WaitReason::PeerReplies { tasks } => {
                        format!("正在等待 {} 项协作答复。", tasks.len())
                    }
                    WaitReason::PriorOperation { .. } => "正在等待上一版操作的回执。".into(),
                    WaitReason::BeforeDispatch { .. } => "正在等待放行已准备的操作。".into(),
                    WaitReason::ExecutionLimit { .. } => {
                        "执行已暂停，正在等待调整执行限额。".into()
                    }
                    WaitReason::ReceiptReview { .. } => continue,
                };
                if !parts.contains(&message) {
                    parts.push(message);
                }
            }
        }
        _ => {
            if let Some(pending) = task
                .pending_receipts
                .iter()
                .find(|r| r.version == task.version && r.evidence.is_none())
            {
                parts.push(format!(
                    "{}请求已发出，正在等待回执。",
                    action_name(&pending.action)
                ));
            } else {
                parts.push("本轮正在执行，尚未交付最终回复。".into());
            }
        }
    }
    for pending in task
        .pending_receipts
        .iter()
        .filter(|r| r.evidence.is_some())
    {
        let message = format!(
            "第 {} 版的{}结果待核实。",
            pending.version,
            action_name(&pending.action)
        );
        if !parts.contains(&message) {
            parts.push(message);
        }
    }
    if parts.is_empty() {
        parts.push("本轮正在等待恢复执行。".into());
    }
    if let Some(last) = task.observations.last() {
        parts.push(format!(
            "本版最近收到的是{}回执。",
            action_name(&last.action)
        ));
    }
    if task.input_requests.iter().any(|q| q.state == "answered") {
        parts.push("已收到你对本版澄清问题的答复。".into());
    }
    if let Some(plan) = &task.plan {
        let completed = plan.steps.iter().filter(|s| s.evidence.is_some()).count();
        parts.push(format!(
            "计划中已有 {completed}/{} 步取得完成依据。",
            plan.steps.len()
        ));
    }
    parts.join(" ")
}
