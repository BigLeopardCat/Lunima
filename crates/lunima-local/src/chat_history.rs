use crate::team;
use lunima_core::{ContextEntry, InputRequest, Kernel, Observation, Result, TaskContext};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Serialize)]
pub(crate) struct Clarification {
    pub version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    question_sequence: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_sequence: Option<i64>,
    #[serde(flatten)]
    pub request: InputRequest,
}

pub(crate) struct Transcript(Connection);

#[derive(Default, Serialize)]
pub(crate) struct TurnActivity {
    #[serde(skip_serializing_if = "Option::is_none")]
    sent_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answered_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    input_times: HashMap<i64, i64>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    steering_times: HashMap<i64, i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    activity: Vec<TranscriptAction>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sent_messages: Vec<SentMessage>,
}

#[derive(Serialize)]
struct TranscriptAction {
    tool: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<u32>,
    count: usize,
}

// Use fixed descriptions from the action kind and never return its arguments or provider data.
fn action_label(tool: &str, binding: Option<&str>, input: Option<&str>) -> Option<&'static str> {
    use serde::de::IgnoredAny;

    if tool == crate::chat_memory::TOOL {
        #[derive(serde::Deserialize)]
        enum Operation {
            Change { value: Option<IgnoredAny> },
            Report(IgnoredAny),
        }
        return Some(match serde_json::from_str(input?).ok()? {
            Operation::Change { value: Some(_) } => "保存记忆",
            Operation::Change { value: None } => "删除记忆",
            Operation::Report(_) => "整理记忆操作结果",
        });
    }
    if tool == crate::chat_send::LOOKUP {
        #[derive(serde::Deserialize)]
        enum Reference {
            Locate(IgnoredAny),
            Notice(IgnoredAny),
        }
        return Some(match serde_json::from_str(input?).ok()? {
            Reference::Locate(_) => "查找引用的会话",
            Reference::Notice(_) => "整理跨会话消息状态",
        });
    }
    #[derive(serde::Deserialize)]
    struct Binding<'a> {
        plugin: &'a str,
    }
    #[derive(serde::Deserialize)]
    struct Invocation<'a> {
        operation: &'a str,
        arguments: Option<IgnoredAny>,
    }
    let binding: Binding<'_> = serde_json::from_str(binding?).ok()?;
    let input: Invocation<'_> = serde_json::from_str(input?).ok()?;
    if input.arguments.is_none() {
        return Some("查看工具用法");
    }
    Some(match (binding.plugin, input.operation) {
        ("workspace_files", "list") => "查看工作目录",
        ("workspace_files", "read") => "读取工作区文件",
        ("workspace_files", "create_document") => "创建工作区文档",
        ("workspace_files", "run_command") => POWERSHELL,
        ("browser", "navigate") => "在浏览器中读取网页",
        ("browser", "prepare_form") => "准备网页表单",
        ("browser", "submit_form") => "提交网页表单",
        ("deepseek_web", "search") => "搜索公开网页",
        ("deepseek_web", "fetch") => "读取公开网页",
        ("qq", "inbox.recent") => "读取 QQ 收件箱",
        ("qq", "inbox.status") => "查看 QQ 收件状态",
        ("qq", "groups.observed") => "查看本地 QQ 群列表",
        ("qq", "message.compose") => "起草 QQ 消息",
        ("qq", "c2c.send") => "发送 QQ 私聊消息",
        ("qq", "group.send") => "发送 QQ 群消息",
        ("qq", "channel.send") => "发送 QQ 频道消息",
        ("qq", "guild_dm.send") => "发送 QQ 频道私信",
        ("qq", "channel.edit_message") => "编辑 QQ 频道消息",
        ("qq", "channel.delete_message") => "删除 QQ 频道消息",
        ("qq", "group.members" | "group.member" | "guild.members" | "guild.member") => {
            "查看 QQ 成员资料"
        }
        ("qq", "channel.messages" | "channel.message") => "读取 QQ 频道消息",
        ("qq", "media.staged") => "查看待发送的 QQ 附件",
        ("qq", "media.upload_file" | "media.upload_markdown_image") => "上传 QQ 附件",
        ("qq", "media.send_channel_image") => "发送 QQ 频道图片",
        ("qq", _) if tool == crate::plugins::READ => "读取 QQ 数据",
        ("qq", _) => "执行 QQ 操作",
        _ => return None,
    })
}

const POWERSHELL: &str = "运行 PowerShell 命令";

#[derive(Serialize)]
struct SentMessage {
    id: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    destination_conversation: Option<String>,
    sent_at_ms: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    replaces_artifact: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    delivery_note: Option<&'static str>,
}

#[derive(Serialize)]
pub(crate) struct TranscriptPage {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    input_requests: Vec<Clarification>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    earlier_questions_omitted: bool,
}

impl Transcript {
    /// Read display metadata and committed messages for the already-authorized page.
    pub fn activity(
        &self,
        ctx: &TaskContext,
        turns: &[ContextEntry],
    ) -> Result<HashMap<String, TurnActivity>> {
        let ids = serde_json::to_string(&turns.iter().map(|t| &t.id).collect::<Vec<_>>())?;
        let mut result = HashMap::<String, TurnActivity>::new();
        let mut times = self.0.prepare_cached(
            "SELECT task,kind,sequence,goal_version,occurred_at_ms FROM events
             WHERE task IN (SELECT value FROM json_each(?1)) AND occurred_at_ms IS NOT NULL
             AND kind IN ('accepted','completed','finding_published','input_requested','input_replied','steered')
             ORDER BY task,sequence",
        )?;
        let mut rows = times.query([&ids])?;
        while let Some(r) = rows.next()? {
            let turn = result.entry(r.get(0)?).or_default();
            let time = r.get(4)?;
            match r.get::<_, String>(1)?.as_str() {
                "accepted" => turn.sent_at_ms = Some(time),
                "completed" | "finding_published" => turn.answered_at_ms = Some(time),
                "steered" => {
                    if let Some(v) = r.get::<_, Option<i64>>(3)? {
                        turn.steering_times.insert(v, time);
                    }
                }
                _ => {
                    turn.input_times.insert(r.get(2)?, time);
                }
            }
        }
        let mut actions = self.0.prepare_cached(
            "WITH selected AS (
                SELECT a.task,a.rowid,a.output,json_extract(a.action,'$.tool') AS tool,
                       a.action,
                       CASE WHEN a.output IS NOT NULL THEN 'observed'
                            WHEN EXISTS(SELECT 1 FROM receipt_reviews r WHERE r.operation=a.operation) THEN 'unconfirmed'
                            WHEN t.state='waiting' AND EXISTS(SELECT 1 FROM steering_barriers s WHERE s.operation=a.operation) THEN 'recovering'
                            WHEN a.version<>t.version OR t.state IN ('cancelled','completed') THEN 'ended'
                            WHEN t.state='failed' THEN 'failed'
                            ELSE 'running' END AS status
                FROM actions a JOIN tasks t ON t.id=a.task
                WHERE a.task IN (SELECT value FROM json_each(?1))
             )
             SELECT task,tool,status,
                    CASE WHEN tool IN (?2,?3,?4) THEN json_extract(action,'$.resource') END,
                    CASE WHEN tool IN (?2,?3,?4,?5,?6) THEN json_extract(action,'$.input') END,
                    CASE WHEN tool=?3 THEN output END
             FROM selected ORDER BY task,rowid",
        )?;
        let mut rows = actions.query(params![
            ids,
            crate::plugins::READ,
            crate::plugins::WRITE,
            crate::plugins::PREAUTHORIZED_WRITE,
            crate::chat_memory::TOOL,
            crate::chat_send::LOOKUP,
        ])?;
        while let Some(r) = rows.next()? {
            let turn = result.entry(r.get(0)?).or_default();
            let tool: String = r.get(1)?;
            let label = action_label(
                &tool,
                r.get_ref(3)?.as_str_or_null()?,
                r.get_ref(4)?.as_str_or_null()?,
            );
            let mut status: String = r.get(2)?;
            let mut exit_code = None;
            if label == Some(POWERSHELL) {
                #[derive(serde::Deserialize)]
                struct ProcessReceipt {
                    exit_code: Option<u32>,
                    timed_out: bool,
                }
                if let Some(output) = r.get_ref(5)?.as_str_or_null()?
                    && let Ok(receipt) = serde_json::from_str::<ProcessReceipt>(output)
                {
                    exit_code = receipt.exit_code;
                    if receipt.timed_out {
                        status = "timed_out".into();
                    }
                }
            }
            if let Some(last) = turn.activity.last_mut()
                && last.tool == tool
                && last.status == status
                && last.label == label
                && last.exit_code == exit_code
            {
                last.count += 1;
            } else {
                turn.activity.push(TranscriptAction {
                    tool,
                    status,
                    label,
                    exit_code,
                    count: 1,
                });
            }
        }
        let mut sent = self.0.prepare_cached(
            "SELECT m.source_task,m.turn,json_extract(json_extract(a.action,'$.input'),'$.text'),
                    target.conversation,m.received_at_ms,
                    CASE WHEN a.version=t.version AND a.output=t.artifact THEN a.output END,
                    CASE WHEN target.task IS NOT NULL AND recipient.state IN ('failed','cancelled') AND EXISTS (
                        SELECT 1 FROM json_each(recipient.grants) grant
                        WHERE json_extract(grant.value,'$.tool')=?6
                    ) THEN recipient.state END
             FROM conversation_messages m JOIN tasks t ON t.id=m.source_task
             JOIN actions a ON a.task=t.id AND a.operation=m.operation
             JOIN task_context source ON source.task=t.id
             LEFT JOIN task_context target ON target.task=m.turn AND target.tenant=source.tenant
                 AND target.subject=source.subject AND target.agent=source.agent
             JOIN tasks recipient ON recipient.id=m.turn
             WHERE source.tenant=?1 AND source.subject=?2 AND source.conversation=?3 AND source.agent=?4
               AND m.source_task IN (SELECT value FROM json_each(?5))
             ORDER BY m.received_at_ms,recipient.rowid",
        )?;
        let mut rows = sent.query(params![
            ctx.tenant,
            ctx.subject,
            ctx.conversation,
            ctx.agent,
            ids,
            crate::chat_send::REPLY,
        ])?;
        while let Some(r) = rows.next()? {
            let text: String = r.get(2)?;
            let receipt: Option<String> = r.get(5)?;
            let reply_state: Option<String> = r.get(6)?;
            let note = crate::chat_send::NO_RECIPIENT_MODEL;
            let delivery_note = match reply_state.as_deref() {
                Some("failed") => Some("收件会话未能回复。"),
                Some("cancelled") => Some("收件会话已取消自动回复。"),
                _ => receipt
                    .as_deref()
                    .and_then(|receipt| receipt.strip_suffix(note)?.strip_suffix('\n'))
                    .is_some_and(|receipt| {
                        receipt.starts_with("已送达「") && receipt.ends_with(&format!("」：{text}"))
                    })
                    .then_some(note),
            };
            result
                .entry(r.get(0)?)
                .or_default()
                .sent_messages
                .push(SentMessage {
                    id: r.get(1)?,
                    text,
                    destination_conversation: r.get(3)?,
                    sent_at_ms: r.get(4)?,
                    replaces_artifact: receipt.is_some(),
                    delivery_note,
                });
        }
        Ok(result)
    }
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self(Connection::open_with_flags(
            root.join("state.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?))
    }

    pub fn visible_questions(&self, ctx: &TaskContext, task: &str) -> Result<TranscriptPage> {
        self.questions(ctx, task, None, false)
    }

    pub fn answered(&self, ctx: &TaskContext, task: &str) -> Result<Vec<Clarification>> {
        Ok(self.questions(ctx, task, None, true)?.input_requests)
    }

    /// Only the first call of an unchanged user turn can be returned to the composer.
    pub fn sole_failed_model_operation(
        &self,
        ctx: &TaskContext,
        task: &str,
    ) -> Result<Option<String>> {
        Ok(self.0.query_row(
            "SELECT a.operation FROM tasks t
             JOIN task_context c ON c.task=t.id JOIN actions a ON a.task=t.id AND a.version=1
             WHERE t.id=?1 AND c.tenant=?2 AND c.subject=?3 AND c.conversation=?4 AND c.agent=?5
             AND t.version=1 AND t.state='failed' AND t.artifact IS NULL AND t.observations='[]'
             AND a.output IS NULL AND json_extract(a.action,'$.tool') IN (?6,?7)
             AND NOT EXISTS(SELECT 1 FROM actions other WHERE other.task=t.id AND other.operation<>a.operation)
             AND NOT EXISTS(SELECT 1 FROM input_requests WHERE task=t.id)
             AND NOT EXISTS(SELECT 1 FROM action_approvals WHERE task=t.id)
             AND NOT EXISTS(SELECT 1 FROM agent_requests WHERE parent=t.id)
             AND NOT EXISTS(SELECT 1 FROM deliveries WHERE task=t.id)
             AND NOT EXISTS(SELECT 1 FROM task_timers WHERE task=t.id)",
            params![task, ctx.tenant, ctx.subject, ctx.conversation, ctx.agent, crate::chat::TOOL, team::PLAN],
            |row| row.get(0),
        ).optional()?)
    }

    /// An interrupted task that reached an external write, approval or collaborator
    /// keeps its own recovery path. Its request must not seed a second planner.
    pub fn can_include_unanswered(&self, ctx: &TaskContext, task: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks t JOIN task_context c ON c.task=t.id
             WHERE t.id=?1 AND c.tenant=?2 AND c.subject=?3 AND c.conversation=?4 AND c.agent=?5
             AND t.state IN ('waiting','failed','cancelled')
             AND NOT EXISTS(SELECT 1 FROM action_approvals p WHERE p.task=t.id)
             AND NOT EXISTS(SELECT 1 FROM agent_requests r WHERE r.parent=t.id)
             AND NOT EXISTS(SELECT 1 FROM actions a WHERE a.task=t.id
                AND NOT (json_extract(a.action,'$.tool') IN (?6,?7)
                     OR (json_extract(a.action,'$.tool')=?8 AND a.output IS NOT NULL))))",
            params![
                task,
                ctx.tenant,
                ctx.subject,
                ctx.conversation,
                ctx.agent,
                crate::chat::TOOL,
                team::PLAN,
                crate::plugins::READ
            ],
            |row| row.get(0),
        )?)
    }

    /// Enrich only the outbound planner view. Persisted actions still match their original
    /// inputs when resuming after an upgrade. Current-version requests already appear there.
    pub fn planner_input(
        &self,
        ctx: &TaskContext,
        task: &str,
        version: i64,
        input: &str,
    ) -> Result<String> {
        let previous: Vec<_> = self
            .questions(ctx, task, Some(version), true)?
            .input_requests
            .into_iter()
            .filter(|entry| entry.version < version)
            .collect();
        if previous.is_empty() {
            return Ok(input.into());
        }
        let mut state: serde_json::Value = serde_json::from_str(input)?;
        let current = state["user_replies"]
            .as_array_mut()
            .ok_or("缺少本轮澄清记录。")?;
        let mut combined = previous
            .into_iter()
            .map(serde_json::to_value)
            .collect::<serde_json::Result<Vec<_>>>()?;
        combined.append(current);
        *current = combined;
        Ok(serde_json::to_string(&state)?)
    }

    /// A replace or a non-steering revision cuts the model's lineage. The owner can still
    /// read earlier exchanges in the transcript. A late dispatch uses its own goal version.
    fn questions(
        &self,
        ctx: &TaskContext,
        task: &str,
        through_version: Option<i64>,
        for_model: bool,
    ) -> Result<TranscriptPage> {
        let mut stmt = self.0.prepare_cached(
            "WITH RECURSIVE visible(task,version) AS (
                SELECT t.id,MIN(t.version,COALESCE(?6,t.version)) FROM tasks t
                JOIN task_context c ON c.task=t.id WHERE t.id=?1
                AND c.tenant=?2 AND c.subject=?3 AND c.conversation=?4 AND c.agent=?5
                AND NOT EXISTS (SELECT 1 FROM background_checks b WHERE b.task=t.id)
            ), lineage(version) AS (
                SELECT version FROM visible UNION ALL
                SELECT l.version-1 FROM lineage l JOIN task_steering s
                ON s.task=?1 AND s.version=l.version WHERE json_extract(s.feedback,'$.mode')='append'
            )
            SELECT i.version,i.id,i.question,i.state,i.reply,
                CASE WHEN NOT ?7 THEN (SELECT e.sequence FROM events e WHERE e.task=i.task
                    AND e.kind='input_requested' AND json_valid(e.detail)
                    AND json_extract(e.detail,'$.request')=i.id LIMIT 1) END,
                CASE WHEN NOT ?7 THEN (SELECT e.sequence FROM events e WHERE e.task=i.task
                    AND e.kind='input_replied' AND json_valid(e.detail)
                    AND json_extract(e.detail,'$.change.Reply.request')=i.id LIMIT 1) END
            FROM input_requests i JOIN visible v ON v.task=i.task AND i.version<=v.version
            WHERE NOT ?7 OR (i.state='answered' AND i.reply IS NOT NULL
                AND i.version >= (SELECT MIN(version) FROM lineage))
            ORDER BY i.rowid DESC LIMIT 33",
        )?;
        let mut questions = Vec::new();
        let mut bytes = 0;
        let mut earlier_questions_omitted = false;
        let mut rows = stmt.query(params![
            task,
            ctx.tenant,
            ctx.subject,
            ctx.conversation,
            ctx.agent,
            through_version,
            for_model
        ])?;
        while let Some(row) = rows.next()? {
            let request = InputRequest {
                id: row.get(1)?,
                question: row.get(2)?,
                state: row.get(3)?,
                reply: row.get(4)?,
            };
            bytes += request.question.len() + request.reply.as_ref().map_or(0, String::len);
            if bytes > 96_000 || questions.len() == 32 {
                earlier_questions_omitted = true;
                break;
            }
            questions.push(Clarification {
                version: row.get(0)?,
                question_sequence: row.get(5)?,
                reply_sequence: row.get(6)?,
                request,
            });
        }
        questions.reverse();
        Ok(TranscriptPage {
            input_requests: questions,
            earlier_questions_omitted,
        })
    }
}

const UNEXECUTED: &str = "上一版把一条未执行的工具指令显示成了回复。可以重新发送查询。";

fn looks_like_legacy_command(text: &str) -> bool {
    let text = text.trim();
    text.starts_with('<') && text.ends_with('>') && team::is_plugin_decision(text)
}

fn echoed_by_planner(artifact: &str, observations: &[Observation]) -> bool {
    let [.., plan, delivery] = observations else {
        return false;
    };
    plan.action.tool == team::PLAN
        && plan.output.trim() == artifact.trim()
        && delivery.action.tool == team::PUBLISH
        && delivery.output.trim() == artifact.trim()
}

/// Version 0.6.1 could publish a planner envelope as ordinary text. Only replace
/// a verbatim echo proven by its receipts. Loading history never dispatches work.
pub(crate) fn turns(
    kernel: &mut Kernel,
    ctx: &TaskContext,
    through: &str,
    limit: i64,
) -> Result<Vec<ContextEntry>> {
    let mut turns = kernel.history_in_context(ctx, through, limit)?;
    for turn in &mut turns {
        if let Some(text) = turn.artifact.as_deref()
            && turn.grants.iter().any(|grant| grant.tool == team::PLAN)
            && looks_like_legacy_command(text)
        {
            let source = kernel.snapshot_in_context(ctx, &turn.id)?;
            if echoed_by_planner(text, &source.observations) {
                turn.artifact = Some(UNEXECUTED.into());
            }
        }
    }
    Ok(turns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunima_core::{Action, Grant};

    fn receipt(tool: &str, value: &str) -> Observation {
        Observation {
            action: Action {
                tool: tool.into(),
                resource: String::new(),
                input: String::new(),
            },
            output: value.into(),
        }
    }

    #[test]
    fn transcript_reports_operations_and_process_outcomes_without_their_inputs() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let path = workspace.path().join("state.sqlite");
        let mut kernel = Kernel::open(&path)?;
        let ctx = crate::chat::context(&uuid::Uuid::new_v4().to_string())?;
        let task = kernel.submit_in_context(&ctx, "fixture", "fixture message", &[])?;
        let db = Connection::open(path)?;
        let transcript = Transcript::open(workspace.path())?;
        let add = |id: &str,
                   version: i64,
                   tool: &str,
                   plugin: &str,
                   operation: &str,
                   output: Option<&str>|
         -> Result<()> {
            let action = Action {
                tool: tool.into(),
                resource: serde_json::json!({"plugin": plugin, "revision": "private-revision"})
                    .to_string(),
                input: serde_json::json!({"operation": operation, "arguments": {"private": "private-input"}})
                    .to_string(),
            };
            db.execute(
                "INSERT INTO actions(operation,task,version,action,output) VALUES(?1,?2,?3,?4,?5)",
                params![id, task, version, serde_json::to_string(&action)?, output],
            )?;
            Ok(())
        };
        let read = crate::plugins::READ;
        let write = crate::plugins::WRITE;
        add("directory", 1, read, "workspace_files", "list", Some("{}"))?;
        add("file", 1, read, "workspace_files", "read", Some("{}"))?;
        add("qq", 1, read, "qq", "inbox.recent", Some("{}"))?;
        add("legacy", 1, read, "unknown", "private-input", Some("{}"))?;
        add("ended", 0, read, "workspace_files", "read", None)?;
        add(
            "timeout",
            1,
            write,
            "workspace_files",
            "run_command",
            Some(r#"{"exit_code":null,"timed_out":true,"stdout":"private-output"}"#),
        )?;
        add(
            "nonzero",
            1,
            write,
            "workspace_files",
            "run_command",
            Some(r#"{"exit_code":7,"timed_out":false}"#),
        )?;
        add("running", 1, write, "workspace_files", "run_command", None)?;
        db.execute("UPDATE tasks SET state='running' WHERE id=?1", [&task])?;
        let view = turns(&mut kernel, &ctx, &task, 32)?;
        let read_activity = || -> Result<serde_json::Value> {
            let mut activity = transcript.activity(&ctx, &view)?;
            let activity = serde_json::to_value(activity.remove(&task).unwrap())?;
            assert!(!activity.to_string().contains("private-"));
            Ok(activity["activity"].clone())
        };
        let activity = read_activity()?;
        assert_eq!(activity[0]["label"], "查看工作目录");
        assert_eq!(activity[1]["label"], "读取工作区文件");
        assert_eq!(activity[2]["label"], "读取 QQ 收件箱");
        assert!(activity[3].get("label").is_none());
        assert_eq!(activity[4]["status"], "ended");
        assert_eq!(activity[5]["status"], "timed_out");
        assert_eq!(activity[6]["exit_code"], 7);
        assert_eq!(activity[7]["status"], "running");
        db.execute("UPDATE tasks SET state='failed' WHERE id=?1", [&task])?;
        let activity = read_activity()?;
        assert_eq!(activity[4]["status"], "ended");
        assert_eq!(activity[7]["status"], "failed");
        db.execute(
            "INSERT INTO steering_barriers(operation,task) VALUES('ended',?1)",
            [&task],
        )?;
        assert_eq!(read_activity()?[4]["status"], "ended");
        db.execute("UPDATE tasks SET state='waiting' WHERE id=?1", [&task])?;
        assert_eq!(read_activity()?[4]["status"], "recovering");
        db.execute(
            "INSERT INTO receipt_reviews(operation,evidence) VALUES('ended','private-evidence')",
            [],
        )?;
        assert_eq!(read_activity()?[4]["status"], "unconfirmed");
        Ok(())
    }

    #[test]
    fn status_only_actions_have_labels_that_do_not_claim_a_write() {
        let memory = crate::chat_memory::TOOL;
        let reference = crate::chat_send::LOOKUP;
        assert_eq!(
            action_label(memory, None, Some(r#"{"Change":{"value":"private"}}"#)),
            Some("保存记忆")
        );
        assert_eq!(
            action_label(memory, None, Some(r#"{"Change":{"value":null}}"#)),
            Some("删除记忆")
        );
        assert_eq!(
            action_label(memory, None, Some(r#"{"Report":"未更改记忆"}"#)),
            Some("整理记忆操作结果")
        );
        assert_eq!(
            action_label(reference, None, Some(r#"{"Notice":"已取消发送"}"#)),
            Some("整理跨会话消息状态")
        );
    }

    #[test]
    fn only_a_proven_planner_echo_is_treated_as_an_unexecuted_command() {
        let leaked =
            r#"<{"action":"use_plugin","plugin":"qq","operation":"inbox.recent","arguments":{}}>"#;
        assert!(looks_like_legacy_command(leaked));
        assert!(!looks_like_legacy_command(&format!("示例：{leaked}")));
        assert!(!looks_like_legacy_command(r#"<{"name":"example"}>"#));
        let output = receipt(team::PUBLISH, leaked);
        assert!(echoed_by_planner(
            leaked,
            &[
                receipt(team::PLAN, &format!("\n{leaked}\n")),
                output.clone()
            ]
        ));
        let example = serde_json::json!({"action":"answer","text":leaked}).to_string();
        assert!(!echoed_by_planner(
            leaked,
            &[receipt(team::PLAN, &example), output.clone()]
        ));
        assert!(!echoed_by_planner(
            leaked,
            &[receipt("plugin.read", leaked), output]
        ));
    }

    #[test]
    fn only_the_owner_reads_recent_clarifications_and_knows_when_older_rows_were_omitted()
    -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let path = workspace.path().join("state.sqlite");
        let mut kernel = Kernel::open(&path)?;
        let ctx = crate::chat::context(&uuid::Uuid::new_v4().to_string())?;
        let task = kernel.submit_in_context(&ctx, "fixture", "question", &[])?;
        let db = Connection::open(path)?;
        for index in 0..33 {
            db.execute(
                "INSERT INTO input_requests(id,task,version,question,state,reply)
                VALUES(?1,?2,1,'question','answered','answer')",
                params![index.to_string(), task],
            )?;
        }
        let transcript = Transcript::open(workspace.path())?;
        let page = transcript.visible_questions(&ctx, &task)?;
        assert!(page.earlier_questions_omitted);
        assert_eq!(page.input_requests.len(), 32);
        assert_eq!(page.input_requests.first().unwrap().request.id, "1");
        assert_eq!(page.input_requests.last().unwrap().request.id, "32");
        for other in [
            TaskContext {
                tenant: "other".into(),
                ..ctx.clone()
            },
            TaskContext {
                subject: "other".into(),
                ..ctx.clone()
            },
            TaskContext {
                conversation: "other".into(),
                ..ctx.clone()
            },
            TaskContext {
                agent: "other".into(),
                ..ctx.clone()
            },
        ] {
            assert!(
                transcript
                    .visible_questions(&other, &task)?
                    .input_requests
                    .is_empty()
            );
        }
        Ok(())
    }

    #[test]
    fn restored_history_explains_a_legacy_echo_without_rewriting_the_receipt() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let path = workspace.path().join("state.sqlite");
        let mut kernel = Kernel::open(&path)?;
        let ctx = crate::chat::context(&uuid::Uuid::new_v4().to_string())?;
        let grant = Grant {
            tool: team::PLAN.into(),
            resource: "fixture".into(),
        };
        let id = kernel.submit_in_context(&ctx, "legacy", "请查看收件箱", &[grant])?;
        let legacy =
            r#"<{"action":"use_plugin","plugin":"qq","operation":"inbox.recent","arguments":{}}>"#;
        let saved = [
            receipt(team::PLAN, &format!("\n{legacy}")),
            receipt(team::PUBLISH, legacy),
        ];
        rusqlite::Connection::open(&path)?.execute(
            "UPDATE tasks SET state='completed',artifact=?2,observations=?3 WHERE id=?1",
            rusqlite::params![id, legacy, serde_json::to_string(&saved)?],
        )?;
        let view = turns(&mut kernel, &ctx, &id, 32)?;
        assert_eq!(view[0].artifact.as_deref(), Some(UNEXECUTED));
        assert_eq!(
            kernel.snapshot_in_context(&ctx, &id)?.artifact.as_deref(),
            Some(legacy)
        );
        Ok(())
    }

    #[test]
    fn draft_recovery_requires_a_proven_failure_of_the_only_operation_in_the_owned_turn()
    -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path();
        let path = root.join("state.sqlite");
        let mut kernel = Kernel::open(&path)?;
        let ctx = crate::chat::context(&uuid::Uuid::new_v4().to_string())?;
        let task = kernel.submit_in_context(&ctx, "fixture", "fixture message", &[])?;
        let db = Connection::open(path)?;
        db.execute("UPDATE tasks SET state='failed' WHERE id=?1", [&task])?;
        db.execute(
            "INSERT INTO actions(operation,task,version,action) VALUES('model-op',?1,1,?2)",
            params![
                task,
                serde_json::to_string(&receipt(team::PLAN, "").action)?
            ],
        )?;
        let transcript = Transcript::open(root)?;
        let failure = || crate::chat::model_failure(root, &transcript, &ctx, &task);
        let receipts = Connection::open(root.join(crate::chat::MODEL_RECEIPTS))?;
        receipts.execute_batch(
            "CREATE TABLE replies (operation TEXT PRIMARY KEY, success INTEGER NOT NULL, value TEXT NOT NULL);
             INSERT INTO replies VALUES('model-op',0,'failed');",
        )?;
        assert_eq!(failure()?, Some(crate::chat::ModelFailure::Rejected));
        receipts.execute_batch(
            "CREATE TABLE undelivered_models (operation TEXT PRIMARY KEY REFERENCES replies(operation));
             INSERT INTO undelivered_models VALUES('model-op');",
        )?;
        assert_eq!(failure()?, Some(crate::chat::ModelFailure::Undelivered));
        let other = crate::chat::context(&uuid::Uuid::new_v4().to_string())?;
        assert_eq!(
            crate::chat::model_failure(root, &transcript, &other, &task)?,
            None
        );
        db.execute(
            "INSERT INTO actions(operation,task,version,action) VALUES('external-op',?1,1,?2)",
            params![
                task,
                serde_json::to_string(&receipt(crate::plugins::WRITE, "").action)?
            ],
        )?;
        assert_eq!(failure()?, None);
        db.execute("DELETE FROM actions WHERE operation='external-op'", [])?;
        db.execute("UPDATE tasks SET version=2 WHERE id=?1", [&task])?;
        assert_eq!(failure()?, None);
        Ok(())
    }
}
