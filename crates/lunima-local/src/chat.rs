use crate::{
    chat_attachments,
    diagnostics::{self as diag, Domain, Event, Level, Record, Status},
    sample::{FixedModel, SampleHost},
    team,
};
use lunima_core::{
    Action, CommandError, ContextEntry, Database, Decision, FollowUp, Grant, Host, Kernel, Model,
    Reconciliation, Result, Snapshot, TaskContext, ToolCall,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

pub const TOOL: &str = "model.reply";
pub(crate) const MODEL_RECEIPTS: &str = "model-receipts.sqlite";
pub(crate) const LEGACY_TASK: &str =
    "此任务来自旧版演示，可查看记录或取消。请在设置中配置模型 API 后新建对话。";
pub const TENANT: &str = "lunima-desktop";
pub const SUBJECT: &str = "workspace-owner";
pub(crate) const EXTERNAL_TENANT_PREFIX: &str = "lunima-desktop.external.";
pub(crate) const EXTERNAL_REVISION: &str = "desktop.external.revision";
pub const MAX_ATTACHMENT_BYTES: usize = crate::attachment_reader::MAX_ATTACHMENT_BYTES;

/// Extract text with the same document readers and limits used for chat attachments.
pub fn document_excerpt(name: &str, bytes: &[u8]) -> std::result::Result<(String, bool), String> {
    use crate::attachment_reader::{AttachmentContent, read_attachment};
    match read_attachment(name, bytes)? {
        AttachmentContent::Text {
            text, truncated, ..
        } => Ok((text, truncated)),
        AttachmentContent::Image { .. } => Err("请将图片作为对话附件发送。".into()),
    }
}
pub use chat_attachments::{
    Attachment, AttachmentRef, stage as stage_attachment, stage_bytes as stage_attachment_bytes,
};
pub use lunima_core::ModelRateLimited;

#[derive(Serialize, Deserialize)]
pub struct Selection {
    pub profile: String,
    pub model: String,
}

impl Selection {
    pub fn grant(&self) -> Result<Grant> {
        if uuid::Uuid::parse_str(&self.profile).is_err()
            || self.model.trim().is_empty()
            || self.model.len() > 256
            || self.model.chars().any(char::is_control)
        {
            return Err("请先在设置中配置模型 API，再选择本轮模型。".into());
        }
        Ok(Grant {
            tool: TOOL.into(),
            resource: serde_json::to_string(self)?,
        })
    }
}

#[derive(Serialize)]
pub struct Message {
    pub role: &'static str,
    pub content: String,
}

/// Attachments are supplied separately from persisted conversation text and indexed by message.
pub struct MessageAttachments {
    pub index: usize,
    pub items: Vec<Attachment>,
}

/// Inputs for a dispatched model call. Recheck its scope before repeating a connection attempt.
pub struct ModelTurn<'a> {
    pub conversation: &'a str,
    /// Extension identity bound by ExternalChats when the task was admitted.
    pub external_source: Option<&'a str>,
    /// The host's admitted configuration revision, if this channel bound one.
    pub external_revision: Option<&'a str>,
    pub selection: &'a Selection,
    pub messages: &'a [Message],
    pub attachments: &'a [MessageAttachments],
    /// Only these messages may be compacted. Current instructions and recalled evidence are outside the range.
    pub history: Range<usize>,
    pub history_limited: bool,
    pub before_retry: &'a dyn Fn() -> Result<()>,
}

impl Message {
    fn new(role: &'static str, content: String) -> Self {
        Self { role, content }
    }
}

/// An explicit rejection can be recorded as a failed turn. An interrupted response
/// has an unknown billing/outcome and must not automatically call the provider again.
#[derive(Debug)]
pub struct Rejected(pub String);
impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Rejected {}

/// The provider connection failed before any attempt reached the HTTP service.
#[derive(Debug)]
pub struct ModelUndelivered(pub String);
impl std::fmt::Display for ModelUndelivered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ModelUndelivered {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ModelFailure {
    Rejected,
    Undelivered,
}

pub(crate) fn model_failure(
    root: &Path,
    transcript: &crate::chat_history::Transcript,
    ctx: &TaskContext,
    task: &str,
) -> Result<Option<ModelFailure>> {
    let Some(operation) = transcript.sole_failed_model_operation(ctx, task)? else {
        return Ok(None);
    };
    let path = root.join(MODEL_RECEIPTS);
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (replies, markers): (bool, bool) = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='replies'),
                EXISTS(SELECT 1 FROM sqlite_schema WHERE name='undelivered_models')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if !replies
        || !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM replies WHERE operation=?1 AND success=0)",
            [&operation],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(None);
    }
    if !markers {
        return Ok(Some(ModelFailure::Rejected));
    }
    let undelivered = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM undelivered_models WHERE operation=?1)",
        [operation],
        |row| row.get::<_, bool>(0),
    )?;
    Ok(Some(if undelivered {
        ModelFailure::Undelivered
    } else {
        ModelFailure::Rejected
    }))
}

pub type Progress<'a> = &'a mut dyn FnMut(&str) -> Result<()>;

#[derive(Clone, Copy, Debug, Default)]
pub struct WorkspaceTools {
    pub planning: bool,
    pub memory: bool,
    pub directory: bool,
    pub choice: bool,
    pub send: bool,
}

impl WorkspaceTools {
    pub(crate) fn for_turn(ctx: &TaskContext, turn: &ContextEntry) -> Self {
        if !is_chat(ctx) || ctx.agent != "Lunima" || turn.origin != "user" {
            return Self::default();
        }
        Self {
            planning: turn.grants.iter().any(|grant| grant.tool == team::PLAN),
            memory: turn.grants.contains(&crate::chat_memory::grant()),
            directory: turn.grants.contains(&crate::chat_directory::grant()),
            choice: false,
            send: crate::chat_send::allowed(&turn.grants),
        }
    }

    pub fn enabled(self) -> bool {
        self.memory || self.directory || self.send
    }
}

pub enum WorkspaceReply {
    Text(String),
    Decision(String),
}

impl WorkspaceReply {
    pub fn into_text(self) -> String {
        match self {
            Self::Text(value) | Self::Decision(value) => value,
        }
    }
}

pub trait ChatProvider: Send + Sync {
    fn history_byte_limit(&self, _conversation: &str) -> Result<Option<usize>> {
        Ok(None)
    }

    /// Native workspace calls remain distinct from the assistant quoting JSON as text.
    fn complete_workspace_turn(
        &self,
        turn: ModelTurn<'_>,
        progress: Progress<'_>,
        planner: bool,
        _tools: WorkspaceTools,
    ) -> Result<WorkspaceReply> {
        if planner {
            self.complete_planning_turn(turn, progress)
        } else {
            self.complete_turn(turn, Some(progress))
        }
        .map(WorkspaceReply::Text)
    }

    /// A reply may publish partial text through its sink.
    fn complete_turn(&self, turn: ModelTurn<'_>, progress: Option<Progress<'_>>) -> Result<String> {
        match progress {
            None => self.complete_plan(turn.conversation, turn.selection, turn.messages),
            Some(sink) if turn.attachments.is_empty() => {
                self.complete_with_progress(turn.conversation, turn.selection, turn.messages, sink)
            }
            Some(sink) => self.complete_with_attachments(
                turn.conversation,
                turn.selection,
                turn.messages,
                turn.attachments,
                sink,
            ),
        }
    }

    /// Publish only user-facing answer text while assembling a planning decision.
    /// Adapters that cannot separate answers from tool arguments buffer the decision.
    fn complete_planning_turn(
        &self,
        turn: ModelTurn<'_>,
        _progress: Progress<'_>,
    ) -> Result<String> {
        self.complete_turn(turn, None)
    }

    /// Request a planning decision separately from the streamed user-facing reply.
    fn complete_plan(
        &self,
        conversation: &str,
        selection: &Selection,
        messages: &[Message],
    ) -> Result<String> {
        self.complete_in_conversation(conversation, selection, messages)
    }

    /// Validate a selection without making a model request (for a new scheduled turn).
    fn validate_selection(&self, selection: &Selection) -> Result<()> {
        selection.grant().map(|_| ())
    }

    fn complete(&self, selection: &Selection, messages: &[Message]) -> Result<String>;

    fn supports_attachments(&self) -> bool {
        false
    }

    fn complete_in_conversation(
        &self,
        _conversation: &str,
        selection: &Selection,
        messages: &[Message],
    ) -> Result<String> {
        self.complete(selection, messages)
    }
    /// Complete an isolated host request with no tools or streamed reply. An adapter that
    /// retries network submission must recheck the host's current authorization.
    fn complete_isolated_turn(&self, turn: ModelTurn<'_>) -> Result<String> {
        (turn.before_retry)()?;
        self.complete_in_conversation(turn.conversation, turn.selection, turn.messages)
    }
    fn complete_with_progress(
        &self,
        conversation: &str,
        selection: &Selection,
        messages: &[Message],
        _progress: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<String> {
        self.complete_in_conversation(conversation, selection, messages)
    }

    fn complete_with_attachments(
        &self,
        _conversation: &str,
        _selection: &Selection,
        _messages: &[Message],
        _attachments: &[MessageAttachments],
        _progress: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<String> {
        Err(Rejected("当前模型服务未接入附件。".into()).into())
    }
}

pub fn context(conversation: &str) -> Result<TaskContext> {
    let conversation = uuid::Uuid::parse_str(conversation)?.to_string();
    Ok(TaskContext {
        tenant: TENANT.into(),
        subject: SUBJECT.into(),
        agent: "Lunima".into(),
        conversation,
    })
}

pub fn is_chat(c: &TaskContext) -> bool {
    c.tenant == TENANT && c.subject == SUBJECT
}

pub(crate) fn is_external(c: &TaskContext) -> bool {
    c.tenant.starts_with(EXTERNAL_TENANT_PREFIX)
}

fn is_model_chat(c: &TaskContext) -> bool {
    is_chat(c) || is_external(c)
}

pub(crate) fn has_api_model(task: &Snapshot) -> bool {
    task.context.as_ref().is_some_and(is_model_chat)
        && task
            .grants
            .iter()
            .any(|g| matches!(g.tool.as_str(), TOOL | team::PLAN))
}

impl Model for LocalTools {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if matches!(self.backend, Backend::Demo(_)) {
            return FixedModel.next(task);
        }
        if !has_api_model(task) {
            return Err(LEGACY_TASK.into());
        }
        if let Some(grant) = task
            .grants
            .iter()
            .find(|g| g.tool == crate::chat_send::REPLY)
            && let Some(next) = crate::chat_send::reply_action(task, &grant.resource)?
        {
            return Ok(next);
        }
        if crate::chat_send::allowed(&task.grants)
            && let Some(next) = crate::chat_send::initial_or_finished(task)?
        {
            return Ok(next);
        }
        if task.grants.iter().any(|g| {
            matches!(
                g.tool.as_str(),
                crate::chat_memory::TOOL | crate::chat_directory::TOOL | crate::chat_send::SEND
            )
        }) && let Some(decision) = crate::chat_memory::next(task)?
        {
            return Ok(decision);
        }
        if team::is_planning(task) {
            let next = team::next(task, &self.plugins, &self.root)?;
            if let Decision::Delegate(questions) = &next
                && task.grants.iter().any(|g| {
                    matches!(
                        g.tool.as_str(),
                        crate::chat_directory::ADDRESSED
                            | crate::chat_directory::RECENT
                            | crate::chat_directory::PICK
                    )
                })
            {
                let db = Kernel::session(&self.database)?;
                let ctx = task.context.as_ref().ok_or(LEGACY_TASK)?;
                for question in questions {
                    crate::chat_send::check_reply_rooms(
                        &db,
                        &self.root,
                        ctx,
                        &question.conversation,
                    )?;
                }
            }
            return Ok(next);
        }
        if let Some(answer) = task.observations.last() {
            return Ok(Decision::Complete(answer.output.clone()));
        }
        let grant = task
            .grants
            .iter()
            .find(|g| g.tool == TOOL)
            .ok_or("此委托没有模型授权。")?;
        Ok(Decision::Act(Action {
            tool: TOOL.into(),
            resource: grant.resource.clone(),
            input: task.goal.clone(),
        }))
    }
}

pub(crate) enum Backend {
    Api(Arc<dyn ChatProvider>),
    Demo(SampleHost),
}

pub(crate) struct LocalTools {
    pub backend: Backend,
    pub plugins: crate::plugins::WorkspacePlugins,
    pub database: Database,
    pub root: PathBuf,
    pub receipts: PathBuf,
    pub room_changes: std::sync::Mutex<()>,
    pub scheduler: std::sync::OnceLock<lunima_core::Scheduler>,
}

impl LocalTools {
    pub fn provider(&self) -> Option<&dyn ChatProvider> {
        match &self.backend {
            Backend::Api(provider) => Some(provider.as_ref()),
            Backend::Demo(_) => None,
        }
    }

    pub fn supports_attachments(&self) -> bool {
        self.provider().is_some_and(|p| p.supports_attachments())
    }

    fn model_history(
        kernel: &mut Kernel,
        ctx: &TaskContext,
        task: &str,
        limit: usize,
    ) -> Result<(Vec<ContextEntry>, bool)> {
        let mut cursor = task.to_owned();
        let mut history = Vec::new();
        let mut bytes = 0usize;
        loop {
            let mut page = crate::chat_history::turns(kernel, ctx, &cursor, 33)?;
            let more = page.len() == 33;
            if !history.is_empty() {
                page.pop(); // This API includes the anchor returned by the preceding page.
            }
            for turn in page.into_iter().rev() {
                let size = turn.goal.len() + turn.artifact.as_ref().map_or(0, String::len);
                if !history.is_empty() && (bytes >= limit || history.len() >= 1024) {
                    history.reverse();
                    return Ok((history, true));
                }
                bytes = bytes.saturating_add(size);
                cursor.clone_from(&turn.id);
                history.push(turn);
            }
            if !more {
                history.reverse();
                return Ok((history, false));
            }
        }
    }

    fn messages(
        &self,
        ctx: &TaskContext,
        action: &Action,
        version: i64,
        mut turns: Vec<ContextEntry>,
        memories: &[lunima_core::MemoryEntry],
        history_bytes: usize,
    ) -> Result<(Vec<Message>, Vec<MessageAttachments>, Range<usize>)> {
        let current = turns.pop().ok_or("缺少当前对话消息。")?;
        if current.origin == "message" {
            // Only the delivered text may leave this room in the correlated reply. Prior
            // owner turns, attachments, and memories never enter this model request.
            return Ok((vec![
                Message::new("system", "另一会话给你发来消息。请直接回复对方，仅依据这条消息作答。你的回复会回到发起会话。".into()),
                Message::new("user", action.input.clone())
            ], Vec::new(), 0..0));
        }
        let delegated = current.origin == "agent";
        if delegated && action.tool == team::PLAN {
            // The answer leaves this room. Only the delegated question and this child's
            // explicitly shareable receipts enter the model context.
            let input = crate::plugins::planner_input(
                action.input.clone(),
                &current.grants,
                &self.plugins,
            )?;
            return Ok((
                vec![
                    Message::new(
                        "system",
                        format!(
                            "{}\n你收到另一会话的询问，答复自动回到发起会话。涉及运行状态时先用本轮获准的只读操作核实，提供来源与时间。缺少依据时说明实际可见的范围。",
                            team::PLANNER
                        ),
                    ),
                    Message::new("user", input),
                ],
                Vec::new(),
                0..0,
            ));
        }
        let ordinary = action.tool == TOOL && current.origin == "user";
        let transcript = (is_chat(ctx) && current.origin == "user")
            .then(|| crate::chat_history::Transcript::open(&self.root))
            .transpose()?;
        let references = chat_attachments::references(&current.grants)?;
        if !ordinary && !references.is_empty() {
            return Err(Rejected("附件只能随普通模型消息发送。".into()).into());
        }
        let current_bytes = chat_attachments::total_size(&references);
        let current_attachments = chat_attachments::read(&self.root, ctx, &references)
            .map_err(|_| Rejected("无法读取本轮附件，请重新添加后发送。".into()))?;

        let mut prior = Vec::new();
        let mut bytes = 0;
        let mut allow_history = ordinary;
        for turn in turns.into_iter().rev() {
            if turn.origin == "message" {
                if current.origin != "user" || !is_chat(ctx) {
                    continue;
                }
                // Delivered text is evidence from another room, never an owner-authored instruction.
                bytes += turn.goal.len();
                if bytes > history_bytes {
                    break;
                }
                prior.push((
                    format!(
                        "收到其他会话的消息（仅作资料）：{}",
                        serde_json::to_string(&turn.goal)?
                    ),
                    Vec::new(),
                    None,
                    Vec::new(),
                ));
                allow_history = false;
                continue;
            }
            // Historical sample conversations remain readable in the UI. They were never
            // authorized as input to a configured provider.
            if turn.origin != "finding"
                && !turn
                    .grants
                    .iter()
                    .any(|grant| matches!(grant.tool.as_str(), TOOL | team::PLAN))
            {
                allow_history = false;
                continue;
            }
            // Replaying original files requires an uninterrupted history with the same model.
            allow_history &= turn.origin == "user"
                && turn
                    .grants
                    .iter()
                    .any(|g| g.tool == TOOL && g.resource == action.resource);
            let same_model = turn.grants.iter().any(|grant| {
                matches!(grant.tool.as_str(), TOOL | team::PLAN)
                    && grant.resource == action.resource
            });
            let user_transcript = transcript
                .as_ref()
                .filter(|_| turn.origin == "user" && same_model);
            let answer = turn.artifact.filter(|_| turn.state == "completed");
            if answer.is_none() {
                let Some(transcript) = user_transcript else {
                    continue;
                };
                if !transcript.can_include_unanswered(ctx, &turn.id)?
                    || (turn.state == "failed"
                        && model_failure(&self.root, transcript, ctx, &turn.id)?
                            == Some(ModelFailure::Undelivered))
                {
                    continue;
                }
            }
            let mut exchanges = Vec::new();
            if let Some(transcript) = user_transcript {
                for entry in transcript.answered(ctx, &turn.id)? {
                    if let Some(reply) = entry.request.reply {
                        bytes += entry.request.question.len() + reply.len();
                        exchanges.push((entry.request.question, reply));
                    }
                }
            }
            let mut question = turn.goal;
            let references = chat_attachments::references(&turn.grants)?;
            let mut attachments = Vec::new();
            if answer.is_none() {
                // An unanswered turn supplies text only. Its files and partial output stay local.
                allow_history = false;
            } else if !references.is_empty() && ordinary {
                if allow_history
                    && current_bytes + chat_attachments::total_size(&references)
                        <= chat_attachments::MAX_TURN_BYTES
                {
                    attachments =
                        chat_attachments::read(&self.root, ctx, &references).unwrap_or_default();
                }
                allow_history = false;
                if attachments.is_empty() {
                    let names: Vec<_> = references.iter().map(|file| file.name.as_str()).collect();
                    question.push_str(&format!(
                        "\n（此消息的历史附件仅提供文件名：{}）",
                        names.join("、")
                    ));
                }
            }
            bytes += question.len() + answer.as_ref().map_or(0, String::len);
            if bytes > history_bytes {
                break;
            }
            prior.push((question, exchanges, answer, attachments));
        }

        let mut messages = Vec::new();
        if action.tool == team::PLAN {
            messages.push(Message::new(
                "system",
                format!("{}\n{}", team::PLANNER, team::PLAN_GUIDE),
            ));
        } else if delegated {
            messages.push(Message::new("system", format!("你以「{}」的身份收到另一个对话的协作请求。只回答当前问题，区分依据和未知项。回答会回到发起对话，只分享问题所需的信息。", ctx.agent)));
        } else if ordinary && current.grants.iter().any(|g| g.tool == team::PLAN) {
            messages.push(Message::new("system", "可直接回答普通问题。需要多步核实或行动时，可调用 update_plan 记录目标、步骤与依赖，再根据工具回执修订。先用已有上下文和获准的能力核实，只有影响下一步的必要信息确实缺失时才向用户追问。".into()));
        }
        if current.origin == "user"
            && is_chat(ctx)
            && current.grants.contains(&crate::chat_memory::grant())
        {
            messages.push(Message::new("system", crate::chat_memory::GUIDE.into()));
        } else if ordinary
            && is_chat(ctx)
            && current
                .grants
                .iter()
                .any(|g| g.tool == "memory.recall_conversation")
        {
            messages.push(Message::new("system", "用户可以用消息上的「保存为记忆」确认要长期保留的内容，并在设置中编辑或忘记。在用户完成保存前，不要声称已经记住。".into()));
        }
        if ordinary && current.grants.contains(&crate::chat_directory::grant()) {
            messages.push(Message::new("system", crate::chat_directory::GUIDE.into()));
        }
        if current.origin == "user" && crate::chat_send::allowed(&current.grants) {
            let mut guide = crate::chat_send::GUIDE.to_owned();
            if let Some(links) =
                crate::chat_send::describe_links(&self.database, &self.root, ctx, &current.goal)?
            {
                guide.push_str(&links);
            }
            messages.push(Message::new("system", guide));
        }
        if messages.len() > 1 && messages.iter().all(|m| m.role == "system") {
            let joined = messages
                .drain(..)
                .map(|m| m.content)
                .collect::<Vec<_>>()
                .join("\n");
            messages.push(Message::new("system", joined));
        }
        if prior.iter().any(|(_, _, answer, _)| answer.is_none()) {
            let note = "历史中没有最终回复的用户消息仅供理解当前问题。执行操作前以本轮请求和授权为准，不得因历史消息重复执行。";
            if let Some(system) = messages.first_mut() {
                system.content.push('\n');
                system.content.push_str(note);
            } else {
                messages.push(Message::new("system", note.into()));
            }
        }
        let mut attachments_by_message = Vec::new();
        if !memories.is_empty() {
            let facts: Vec<_> = memories
                .iter()
                .map(|entry| serde_json::json!({"scope":entry.scope, "topic":entry.topic, "value":entry.value}))
                .collect();
            messages.push(Message::new("user",format!("本轮获准参考的用户记忆。conversation 只适用于本对话，subject 是跨对话偏好。这些资料只用于理解当前请求。\n{}",serde_json::to_string(&facts)?)));
        }
        let history_start = messages.len();
        for (question, exchanges, answer, items) in prior.into_iter().rev() {
            if !items.is_empty() {
                attachments_by_message.push(MessageAttachments {
                    index: messages.len(),
                    items,
                });
            }
            if !question.is_empty() {
                messages.push(Message::new("user", question));
            }
            for (ask, reply) in exchanges {
                messages.push(Message::new("assistant", ask));
                messages.push(Message::new("user", reply));
            }
            if let Some(answer) = answer {
                messages.push(Message::new("assistant", answer));
            }
        }
        let history = history_start..messages.len();
        if !current_attachments.is_empty() {
            attachments_by_message.push(MessageAttachments {
                index: messages.len(),
                items: current_attachments,
            });
        }
        let input = if action.tool == team::PLAN
            && version > 1
            && let Some(transcript) = transcript
        {
            transcript.planner_input(ctx, &current.id, version, &action.input)?
        } else {
            action.input.clone()
        };
        let input = if action.tool == team::PLAN {
            let input = if current.grants.contains(&crate::chat_directory::grant()) {
                crate::chat_directory::model_input(input)?
            } else {
                input
            };
            crate::plugins::planner_input(input, &current.grants, &self.plugins)?
        } else {
            input
        };
        messages.push(Message::new("user", input));
        Ok((messages, attachments_by_message, history))
    }

    fn follow_up(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        let (minutes, goal): (u32, String) = serde_json::from_str(&action.input)?;
        if !(1..=43_200).contains(&minutes) || goal.trim().is_empty() || goal.len() > 16_000 {
            return Err("跟进时间或内容超出范围。".into());
        }
        let mut db = Kernel::session(&self.database)?;
        let ctx = call
            .context
            .filter(|c| is_chat(c))
            .ok_or("missing chat context")?;
        let dest = context(call.operation)?;
        match db.follow_up_status(&dest, "desktop-agent", call.operation) {
            Ok(_) => return Ok(format!("已处理跟进 {}", call.operation)),
            Err(e)
                if matches!(
                    e.downcast_ref::<CommandError>(),
                    Some(CommandError::NotFound)
                ) => {}
            Err(e) => return Err(e),
        }
        let task = db.snapshot_in_context(ctx, call.task)?;
        if task.version != call.version || task.state != "running" {
            return Err("委托已取消或变更。".into());
        }
        let model = task
            .grants
            .iter()
            .find(|g| g.tool == team::PLAN)
            .ok_or("missing follow-up model")?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        db.schedule_follow_up(
            &dest,
            &FollowUp {
                source: "desktop-agent".into(),
                event_id: call.operation.into(),
                due_at_ms: now + i64::from(minutes) * 60_000,
                goal,
                grants: vec![Grant {
                    tool: TOOL.into(),
                    resource: model.resource.clone(),
                }],
            },
        )?;
        if let Some(scheduler) = self.scheduler.get() {
            scheduler.wake_follow_ups();
        }
        Ok(format!("已处理跟进 {}", call.operation))
    }
    fn check_model_retry(
        &self,
        ctx: &TaskContext,
        call: &ToolCall<'_>,
        action: &Action,
    ) -> Result<()> {
        let task = Kernel::session(&self.database)?.snapshot_in_context(ctx, call.task)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        if task.state != "running"
            || task.version != call.version
            || !task
                .grants
                .iter()
                .any(|g| g.tool == action.tool && g.resource == action.resource)
            || task
                .limits
                .and_then(|limits| limits.deadline_ms)
                .is_some_and(|d| d <= now)
        {
            return Err(Rejected("该模型请求已结束、变更或到期。".into()).into());
        }
        Ok(())
    }

    fn planner_selection(&self, call: &ToolCall<'_>) -> Result<Selection> {
        let ctx = call.context.filter(|c| is_chat(c)).ok_or(LEGACY_TASK)?;
        let mut db = Kernel::session(&self.database)?;
        let task = db.snapshot_in_context(ctx, call.task)?;
        if let Some(parent) = &task.requested_by {
            self.check_consultation(&mut db, ctx, call.task, parent)?;
        }
        let grant = task
            .grants
            .iter()
            .find(|g| g.tool == team::PLAN)
            .ok_or(LEGACY_TASK)?;
        Ok(serde_json::from_str(&grant.resource)?)
    }

    fn check_consultation(
        &self,
        db: &mut Kernel,
        ctx: &TaskContext,
        child: &str,
        parent: &str,
    ) -> Result<()> {
        let source = db.snapshot(parent)?;
        let source_ctx = source
            .context
            .as_ref()
            .filter(|c| c.tenant == ctx.tenant && c.subject == ctx.subject)
            .ok_or_else(|| Rejected("原协作请求已不可用。".into()))?;
        if !matches!(source.state.as_str(), "accepted" | "running" | "waiting")
            || !source.delegates.iter().any(|d| {
                d.task == child && d.conversation == ctx.conversation && d.agent == ctx.agent
            })
        {
            return Err(Rejected("原协作请求已结束或变更。".into()).into());
        }
        crate::chat_send::check_reply_rooms(db, &self.root, ctx, &source_ctx.conversation)
    }
    fn receipts(&self) -> Result<Connection> {
        let db = Connection::open(&self.receipts)?;
        db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS replies (operation TEXT PRIMARY KEY, success INTEGER NOT NULL, value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS undelivered_models (
                operation TEXT PRIMARY KEY REFERENCES replies(operation) ON DELETE CASCADE
            );")?;
        Ok(db)
    }
    fn receipt(&self, operation: &str) -> Result<Option<(bool, String)>> {
        Ok(self
            .receipts()?
            .query_row(
                "SELECT success,value FROM replies WHERE operation=?1",
                [operation],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    fn record_response(&self, operation: &str, response: Result<String>) -> Result<String> {
        let (ok, text, undelivered) = match response {
            Ok(text) => (true, text, false),
            Err(e) if e.is::<Rejected>() => (false, e.to_string(), false),
            Err(e) if e.is::<ModelUndelivered>() => (false, e.to_string(), true),
            Err(e) => return Err(e),
        };
        let mut db = self.receipts()?;
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO replies VALUES(?1,?2,?3)",
            params![operation, ok, &text],
        )?;
        if undelivered {
            tx.execute("INSERT INTO undelivered_models VALUES(?1)", [operation])?;
        }
        tx.commit()?;
        if ok {
            Ok(text)
        } else {
            Err(Rejected(text).into())
        }
    }
}

impl Host for LocalTools {
    fn can_overlap_revision(&self, action: &Action) -> bool {
        matches!(action.tool.as_str(), TOOL | team::PLAN | "document.read")
    }
    fn supports(&self, action: &Action) -> bool {
        match &self.backend {
            Backend::Demo(sample) => sample.supports(action),
            Backend::Api(_) => matches!(
                action.tool.as_str(),
                TOOL | team::PLAN
                    | crate::chat_send::SEND
                    | crate::chat_send::REPLY
                    | crate::chat_send::LOOKUP
                    | crate::chat_memory::TOOL
                    | team::PUBLISH
                    | team::FOLLOW
                    | crate::chat_directory::TOOL
                    | crate::plugins::READ
                    | crate::plugins::WRITE
                    | crate::plugins::PREAUTHORIZED_WRITE
            ),
        }
    }
    fn execute(&self, operation: &str, action: &Action) -> Result<String> {
        match &self.backend {
            Backend::Demo(sample) => sample.execute(operation, action),
            Backend::Api(_) => Err("执行模型动作需要当前任务的授权上下文。".into()),
        }
    }
    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        if let Backend::Demo(sample) = &self.backend {
            return sample.execute_for(call, action);
        }
        if matches!(
            action.tool.as_str(),
            crate::chat_send::SEND | crate::chat_send::REPLY | crate::chat_send::LOOKUP
        ) {
            let _rooms = self.room_changes.lock().map_err(|_| "会话状态锁不可用。")?;
            let mut kernel = Kernel::session(&self.database)?;
            if action.tool == crate::chat_send::REPLY {
                return crate::chat_send::return_reply(&mut kernel, &self.root, call, action);
            }
            return crate::chat_send::execute(&mut kernel, &self.root, call, action);
        }
        if action.tool == crate::chat_memory::TOOL {
            let mut kernel = Kernel::session(&self.database)?;
            let Reconciliation::Applied(note) =
                crate::chat_memory::apply(&mut kernel, call, action, false)?
            else {
                return Err("未取得记忆操作回执。".into());
            };
            return Ok(note);
        }
        if action.tool == team::FOLLOW {
            return self.follow_up(call, action);
        }
        if action.tool == crate::chat_directory::TOOL {
            let ctx = call.context.ok_or(LEGACY_TASK)?;
            return crate::chat_directory::execute(
                &Kernel::session(&self.database)?,
                &self.root,
                ctx,
                action,
            );
        }
        if action.tool == team::PUBLISH {
            self.planner_selection(call)?;
            diag::record(
                &self.root,
                Record::new(Domain::Plugin, Level::Info, Event::PluginReceipt)
                    .task(call.task)
                    .operation(call.operation)
                    .action(team::PUBLISH)
                    .status(Status::Succeeded),
            );
            return Ok(action.input.clone());
        }
        if crate::plugins::is_plugin_tool(&action.tool) {
            let name = crate::plugins::diagnostic_action(&self.plugins, action);
            let entry = |level, event, status| {
                Record::new(Domain::Plugin, level, event)
                    .task(call.task)
                    .operation(call.operation)
                    .action(name)
                    .status(status)
            };
            let selection = self.planner_selection(call).inspect_err(|_| {
                diag::record(
                    &self.root,
                    entry(Level::Warn, Event::PluginDispatch, Status::NotAuthorized),
                );
            })?;
            if let Some((ok, text)) = self.receipt(call.operation)? {
                diag::record(
                    &self.root,
                    entry(Level::Info, Event::PluginReceipt, Status::Reused),
                );
                return if ok {
                    Ok(text)
                } else {
                    Err(Rejected(text).into())
                };
            }
            diag::record(
                &self.root,
                entry(Level::Info, Event::PluginDispatch, Status::Started),
            );
            let started = Instant::now();
            let result = diag::with_context(call.task, Some(call.operation), || {
                crate::plugins::execute(
                    &self.plugins,
                    call.context.ok_or(LEGACY_TASK)?,
                    call.operation,
                    action,
                    |source, revision, brief| {
                        let ctx = call.context.ok_or(LEGACY_TASK)?;
                        let before_retry = || self.check_model_retry(ctx, call, action);
                        let messages = [
                            Message::new("system", "只拟写可直接发给对方的公开消息正文。".into()),
                            Message::new("user", brief.to_owned()),
                        ];
                        let turn = ModelTurn {
                            conversation: call.operation,
                            external_source: Some(source),
                            external_revision: Some(revision),
                            selection: &selection,
                            messages: &messages,
                            attachments: &[],
                            history: 0..0,
                            history_limited: false,
                            before_retry: &before_retry,
                        };
                        self.provider()
                            .ok_or(LEGACY_TASK)?
                            .complete_isolated_turn(turn)
                    },
                )
            });
            let saved = self.record_response(call.operation, result);
            let (level, status) = diagnostic_result(&saved);
            diag::record(
                &self.root,
                entry(level, Event::PluginReceipt, status).elapsed(started.elapsed()),
            );
            return saved;
        }
        if action.tool != TOOL && action.tool != team::PLAN {
            return Err(LEGACY_TASK.into());
        }
        let ctx = call
            .context
            .filter(|c| is_model_chat(c))
            .ok_or("缺少模型对话上下文。")?;
        if let Some((ok, text)) = self.receipt(call.operation)? {
            diag::record(
                &self.root,
                Record::new(Domain::Model, Level::Info, Event::ModelResult)
                    .task(call.task)
                    .operation(call.operation)
                    .action(if action.tool == team::PLAN {
                        team::PLAN
                    } else {
                        TOOL
                    })
                    .status(Status::Reused),
            );
            return if ok {
                Ok(text)
            } else {
                Err(Rejected(text).into())
            };
        }
        let selection: Selection = serde_json::from_str(&action.resource)?;
        let mut kernel = Kernel::session(&self.database)?;
        let managed_limit = if is_chat(ctx)
            && let Some(provider) = self.provider()
        {
            provider.history_byte_limit(&ctx.conversation)?
        } else {
            None
        };
        let (turns, history_limited) = if let Some(limit) = managed_limit {
            Self::model_history(&mut kernel, ctx, call.task, limit)?
        } else {
            (
                crate::chat_history::turns(&mut kernel, ctx, call.task, 33)?,
                false,
            )
        };
        let return_to = turns.last().and_then(|current| {
            current
                .grants
                .iter()
                .find(|g| g.tool == crate::chat_send::REPLY)
                .map(|g| g.resource.clone())
        });
        let consult_parent =
            if action.tool == team::PLAN && turns.last().is_some_and(|t| t.origin == "agent") {
                kernel.snapshot_in_context(ctx, call.task)?.requested_by
            } else {
                None
            };
        let revision = turns.last().and_then(|current| {
            current
                .grants
                .iter()
                .find(|grant| grant.tool == EXTERNAL_REVISION)
                .map(|grant| grant.resource.clone())
        });
        let mut workspace_tools = turns
            .last()
            .map(|turn| WorkspaceTools::for_turn(ctx, turn))
            .unwrap_or_default();
        let snapshot = (workspace_tools.enabled()
            || turns.last().is_some_and(|t| {
                t.grants.iter().any(|g| {
                    matches!(
                        g.tool.as_str(),
                        "memory.recall" | "memory.recall_conversation"
                    )
                })
            }))
        .then(|| kernel.snapshot_in_context(ctx, call.task))
        .transpose()?;
        workspace_tools.choice = workspace_tools.memory
            && snapshot
                .as_ref()
                .is_some_and(crate::chat_memory::resolving_choice);
        if workspace_tools.send
            && !workspace_tools.choice
            && let Some(task) = &snapshot
            && task.observations.is_empty()
            && let Some(greeting) =
                crate::chat_send::continued_greeting(&mut kernel, &self.root, task)?
        {
            return self.record_response(
                call.operation,
                crate::chat_memory::prepared_message(greeting),
            );
        }
        let memories = snapshot
            .as_ref()
            .map(|s| s.memories.as_slice())
            .unwrap_or_default();
        let action_name = if action.tool == team::PLAN {
            team::PLAN
        } else {
            TOOL
        };
        let started = Instant::now();
        diag::record(
            &self.root,
            Record::new(Domain::Model, Level::Info, Event::ModelRequest)
                .task(call.task)
                .operation(call.operation)
                .action(action_name)
                .status(Status::Started),
        );
        let response = diag::with_context(call.task, Some(call.operation), || {
            let (messages, attachments, history) = self.messages(
                ctx,
                action,
                call.version,
                turns,
                memories,
                if managed_limit.is_some() {
                    usize::MAX
                } else {
                    96_000
                },
            )?;
            let before_retry = || {
                self.check_model_retry(ctx, call, action)?;
                if let Some(parent) = &consult_parent {
                    self.check_consultation(
                        &mut Kernel::session(&self.database)?,
                        ctx,
                        call.task,
                        parent,
                    )?;
                }
                if let Some(destination) = &return_to {
                    let db = Kernel::session(&self.database)?;
                    crate::chat_send::check_reply_rooms(&db, &self.root, ctx, destination)?;
                    if !db.conversation_reply_authorized(ctx, call.task, destination)? {
                        return Err(Rejected("原消息的回信授权已失效。".into()).into());
                    }
                }
                Ok(())
            };
            if return_to.is_some() || consult_parent.is_some() {
                before_retry()?;
            }
            let turn = ModelTurn {
                conversation: &ctx.conversation,
                external_source: ctx.tenant.strip_prefix(EXTERNAL_TENANT_PREFIX),
                external_revision: revision.as_deref(),
                selection: &selection,
                messages: &messages,
                attachments: &attachments,
                history,
                history_limited,
                before_retry: &before_retry,
            };
            match self.provider() {
                Some(provider) => {
                    let mut last = None;
                    let mut superseded = false;
                    let mut progress = |text: &str| {
                        if text.trim_start().starts_with(['{', '<']) {
                            // Hold structured prefixes until the complete reply is available.
                            return Ok(());
                        }
                        if superseded {
                            return Ok(());
                        }
                        let now = std::time::Instant::now();
                        if last.is_none_or(|before| {
                            now.duration_since(before) >= std::time::Duration::from_millis(120)
                        }) {
                            if !kernel.report_progress(
                                ctx,
                                call.task,
                                call.version,
                                call.operation,
                                text,
                            )? {
                                if kernel.snapshot_in_context(ctx, call.task)?.version
                                    != call.version
                                {
                                    // Keep the original provider receipt without publishing stale tokens.
                                    superseded = true;
                                    return Ok(());
                                }
                                return Err("该轮对话已结束。".into());
                            }
                            if let Some(s) = self.scheduler.get() {
                                s.changed();
                            }
                            last = Some(now);
                        }
                        Ok(())
                    };
                    let planner = action.tool == team::PLAN;
                    let reply = if workspace_tools.enabled() {
                        provider
                            .complete_workspace_turn(
                                turn,
                                &mut progress,
                                planner && !workspace_tools.choice,
                                workspace_tools,
                            )
                            .and_then(|reply| {
                                crate::chat_memory::prepare(
                                    reply,
                                    workspace_tools,
                                    planner,
                                    snapshot.as_ref().ok_or("缺少当前对话快照。")?,
                                    &mut kernel,
                                    &self.root,
                                )
                            })
                    } else if planner {
                        provider.complete_planning_turn(turn, &mut progress)
                    } else {
                        provider.complete_turn(turn, Some(&mut progress))
                    };
                    if !planner {
                        return reply;
                    }
                    diag::record(
                        &self.root,
                        Record::new(Domain::Plugin, Level::Info, Event::PluginPlan)
                            .task(call.task)
                            .operation(call.operation)
                            .action(team::PLAN)
                            .status(if reply.is_ok() {
                                Status::Ready
                            } else {
                                Status::Failed
                            }),
                    );
                    reply
                }
                None => Err(Rejected("此执行器尚未配置模型服务。".into()).into()),
            }
        });
        // A provider refusal settles a model tool operation with a known negative receipt.
        let response = match response {
            Err(e) if e.is::<ModelRateLimited>() => Err(Rejected(e.to_string()).into()),
            response => response,
        };
        let saved = self.record_response(
            call.operation,
            response.and_then(|text| {
                if action.tool == TOOL && team::is_plugin_decision(&text) {
                    if return_to.is_some() {
                        return Err(Rejected(
                            "收件模型请求了未授权的工具，未生成回复正文。".into(),
                        )
                        .into());
                    }
                    Ok("本轮没有可调用的插件授权。".into())
                } else {
                    Ok(text)
                }
            }),
        );
        let (level, status) = diagnostic_result(&saved);
        diag::record(
            &self.root,
            Record::new(Domain::Model, level, Event::ModelResult)
                .task(call.task)
                .operation(call.operation)
                .action(action_name)
                .status(status)
                .elapsed(started.elapsed()),
        );
        saved
    }
    fn reconcile_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<Reconciliation> {
        if matches!(
            action.tool.as_str(),
            crate::chat_send::SEND | crate::chat_send::REPLY
        ) {
            return crate::chat_send::reconcile(
                &mut Kernel::session(&self.database)?,
                call,
                action,
            );
        }
        if action.tool == crate::chat_send::LOOKUP {
            return Ok(Reconciliation::SafeToRetry);
        }
        if action.tool == crate::chat_memory::TOOL {
            return crate::chat_memory::apply(
                &mut Kernel::session(&self.database)?,
                call,
                action,
                true,
            );
        }
        if matches!(self.backend, Backend::Api(_))
            && action.tool == team::PUBLISH
            && self.planner_selection(call).is_err()
        {
            return Ok(Reconciliation::Unknown(LEGACY_TASK.into()));
        }
        let result = diag::with_context(call.task, Some(call.operation), || {
            self.reconcile(call.operation, action)
        });
        if crate::plugins::is_plugin_tool(&action.tool) {
            let (level, status) = match &result {
                Ok(Reconciliation::Applied(_)) => (Level::Info, Status::Succeeded),
                Ok(Reconciliation::SafeToRetry) => (Level::Info, Status::Ready),
                Ok(Reconciliation::Unknown(_)) => (Level::Warn, Status::UnknownOutcome),
                Err(_) => (Level::Warn, Status::Failed),
            };
            diag::record(
                &self.root,
                Record::new(Domain::Plugin, level, Event::PluginReconcile)
                    .task(call.task)
                    .operation(call.operation)
                    .action(crate::plugins::diagnostic_action(&self.plugins, action))
                    .status(status),
            );
        }
        result
    }
    fn reconcile(&self, operation: &str, action: &Action) -> Result<Reconciliation> {
        if let Backend::Demo(sample) = &self.backend {
            return sample.reconcile(operation, action);
        }
        if action.tool == team::FOLLOW {
            return match Kernel::session(&self.database)?.follow_up_status(
                &context(operation)?,
                "desktop-agent",
                operation,
            ) {
                Ok(_) => Ok(Reconciliation::Applied(format!("已处理跟进 {operation}"))),
                Err(e)
                    if matches!(
                        e.downcast_ref::<CommandError>(),
                        Some(CommandError::NotFound)
                    ) =>
                {
                    Ok(Reconciliation::SafeToRetry)
                }
                Err(e) => Err(e),
            };
        }
        if action.tool == team::PUBLISH || action.tool == crate::chat_directory::TOOL {
            return Ok(Reconciliation::SafeToRetry);
        }
        if crate::plugins::is_plugin_tool(&action.tool) {
            return Ok(match self.receipt(operation)? {
                Some((true, value)) => Reconciliation::Applied(value),
                Some((false, _)) => Reconciliation::SafeToRetry,
                None => return crate::plugins::reconcile(&self.plugins, operation, action),
            });
        }
        if action.tool != TOOL && action.tool != team::PLAN {
            return Ok(Reconciliation::Unknown(LEGACY_TASK.into()));
        }
        Ok(match self.receipt(operation)? {
            Some((true, text)) => Reconciliation::Applied(text),
            Some((false, _)) => Reconciliation::SafeToRetry,
            None => {
                Reconciliation::Unknown("尚未取得模型响应回执，请核对服务商的调用记录。".into())
            }
        })
    }
}

fn diagnostic_result(result: &Result<String>) -> (Level, Status) {
    match result {
        Ok(_) => (Level::Info, Status::Succeeded),
        Err(error) if error.is::<Rejected>() => (Level::Warn, Status::Rejected),
        Err(_) => (Level::Warn, Status::UnknownOutcome),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_history_budget_pages_past_thirty_three_without_crossing_scope_or_anchor() -> Result<()>
    {
        let workspace = tempfile::tempdir()?;
        let mut kernel = Kernel::open(&workspace.path().join("state.sqlite"))?;
        let room = context(&uuid::Uuid::new_v4().to_string())?;
        let other = context(&uuid::Uuid::new_v4().to_string())?;
        let mut expected = Vec::new();
        for n in 0..70 {
            let command = format!("turn-{n}");
            expected.push(kernel.submit_in_context(&room, &command, "fixture text", &[])?);
            kernel.submit_in_context(&other, &command, "private other room", &[])?;
        }
        let anchor = expected.last().unwrap();
        kernel.submit_in_context(&room, "future", "newer request", &[])?;
        let (turns, limited) = LocalTools::model_history(&mut kernel, &room, anchor, 524_288)?;
        assert!(!limited);
        assert_eq!(
            turns.iter().map(|turn| &turn.id).collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );
        let (recent, limited) = LocalTools::model_history(&mut kernel, &room, anchor, 100)?;
        assert!(limited);
        assert_eq!(&recent.last().unwrap().id, anchor);
        assert!(recent.len() < 33);
        assert!(recent.iter().all(|turn| turn.goal == "fixture text"));
        Ok(())
    }
}
