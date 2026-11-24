//! Authenticated loopback protocol shared by the CLI and desktop host.
use crate::sample;
use clap::{Args, Subcommand, ValueEnum};
use lunima_core::{Grant, MemoryScope, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    time::Duration,
};

#[derive(Args, Serialize, Deserialize)]
pub struct TaskControl {
    pub task: String,
    /// Goal version observed by this client.
    #[arg(long)]
    pub version: i64,
    /// Stable ID for this command, including retries.
    #[arg(long)]
    pub command_id: String,
}

#[derive(Clone, ValueEnum, Serialize, Deserialize)]
pub enum Comparison {
    Full,
    OfflineOnly,
    Private,
    Share,
    OfflinePrivate,
    SlowComparison,
    SlowOffline,
    VerifyOffline,
}

impl Comparison {
    pub fn required_delivery(&self) -> Option<Grant> {
        matches!(self, Self::Share).then(|| Grant {
            tool: "draft.share".into(),
            resource: "shared".into(),
        })
    }
    pub fn goal(&self) -> &'static str {
        match self {
            Self::SlowComparison => sample::SLOW_GOAL,
            Self::SlowOffline => sample::SLOW_OFFLINE_GOAL,
            Self::VerifyOffline => sample::VERIFY_OFFLINE_GOAL,
            Self::Full => sample::GOAL,
            Self::OfflineOnly => sample::OFFLINE_GOAL,
            Self::Private => sample::PRIVATE_GOAL,
            Self::Share => sample::SHARE_GOAL,
            Self::OfflinePrivate => sample::OFFLINE_PRIVATE_GOAL,
        }
    }
}

#[derive(Clone, ValueEnum, Serialize, Deserialize)]
pub enum Choice {
    Approve,
    Decline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConversationAction {
    Pin,
    Unpin,
    Archive,
    Restore,
    Delete,
}

#[derive(Subcommand, Serialize, Deserialize)]
pub enum ClientCommand {
    /// Organize or permanently erase the entire desktop conversation containing this task.
    ManageConversation {
        task: String,
        #[arg(value_enum)]
        action: ConversationAction,
    },
    /// Send a turn using a model configured in the desktop host.
    Chat {
        #[arg(long)]
        command_id: String,
        #[arg(long)]
        conversation: String,
        #[arg(long)]
        profile: String,
        #[arg(long)]
        model: String,
        #[arg(long)]
        anchor: Option<String>,
        #[arg(long)]
        #[serde(default)]
        coordinated: bool,
        /// Existing task IDs whose conversations may receive a question.
        #[arg(long)]
        #[serde(default)]
        peer: Vec<String>,
        #[arg(long)]
        #[serde(default)]
        allow_follow_up: bool,
        #[arg(skip)]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_ids: Vec<String>,
        /// Explicit topics to recall for this turn of this agent.
        #[arg(long)]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        memory_topic: Vec<String>,
        /// Recall a topic private to this conversation.
        #[arg(long)]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        session_memory_topic: Vec<String>,
        /// Enable owner-authorized conversational workspace functions on this turn.
        #[arg(long)]
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        workspace_actions: bool,
        /// Let the owner direct a message to another visible workspace conversation.
        #[arg(long)]
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_conversation_messages: bool,
        text: String,
    },
    /// Save or correct a user-confirmed preference with its source message.
    Remember {
        #[command(flatten)]
        target: MemoryTarget,
        value: String,
    },
    /// Remove a preference at the revision the user reviewed.
    Forget {
        #[command(flatten)]
        target: MemoryTarget,
    },
    /// Read current preferences in a topic using an authorized chat task.
    Memories {
        task: String,
        topic: String,
        #[arg(long, default_value = "subject", value_parser = parse_memory_scope)]
        #[serde(default)]
        scope: MemoryScope,
        #[arg(long)]
        after: Option<String>,
    },
    /// Submit the fixed comparison sample. Reuse the command ID for retries.
    Submit {
        #[arg(long, value_enum, default_value = "full")]
        #[serde(default = "full")]
        goal: Comparison,
        #[arg(long)]
        command_id: String,
        /// Hold this task once the model proposes its first draft.
        #[arg(long)]
        #[serde(default)]
        pause_before_write: bool,
    },
    List,
    Explain(TaskControl),
    /// Answer a pending question in this task.
    Reply {
        #[command(flatten)]
        target: TaskControl,
        #[arg(long)]
        request: String,
        text: String,
    },
    Ping,
    /// Review the exact workspace plugin call shown by a coordinated chat.
    ReviewAction {
        #[command(flatten)]
        target: TaskControl,
        #[arg(long)]
        request: String,
        #[arg(value_enum)]
        choice: Choice,
    },
    Watch {
        #[arg(long)]
        after: Option<i64>,
    },
    Collaborate {
        #[arg(long)]
        command_id: String,
    },
    ScheduleFollowUp {
        #[arg(long)]
        id: String,
        #[arg(long)]
        due_at_ms: i64,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        model: Option<String>,
        text: String,
    },
    CancelFollowUp {
        #[arg(long)]
        conversation: String,
        #[arg(long)]
        source: String,
        #[arg(long)]
        event_id: String,
    },
    FollowUps,
    Inbox {
        #[arg(long)]
        before: Option<i64>,
    },
    MarkRead {
        #[arg(long)]
        task: String,
        #[arg(long)]
        sequence: i64,
    },
    Prioritize {
        #[command(flatten)]
        target: TaskControl,
        #[arg(long)]
        urgent: bool,
    },
    ChangePlan {
        #[command(flatten)]
        target: TaskControl,
        text: String,
    },
    /// Add to or replace the goal of an active turn while the executor is busy.
    Steer {
        #[command(flatten)]
        target: TaskControl,
        #[arg(long, value_parser = parse_steering)]
        mode: lunima_core::SteeringMode,
        text: String,
    },
    /// Record an immediate progress answer in the original desktop chat.
    TaskStatus {
        task: String,
        #[arg(long)]
        conversation: String,
        #[arg(long)]
        command_id: String,
        text: String,
    },
    Refresh {
        #[arg(long)]
        after: Option<i64>,
        #[arg(long)]
        task: Option<String>,
    },
    /// Read the file identified by this task's private or shared receipt.
    ReadDraft {
        task: String,
        #[arg(long)]
        #[serde(default)]
        shared: bool,
    },
    Decide {
        #[command(flatten)]
        target: TaskControl,
        #[arg(long)]
        request: String,
        #[arg(value_enum)]
        choice: Choice,
    },
    Show {
        task: String,
    },
    Events {
        task: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Replace the goal of an active sample task.
    Revise {
        #[command(flatten)]
        target: TaskControl,
        #[arg(long, value_enum)]
        goal: Comparison,
    },
    /// Stop new actions for this task.
    Cancel(TaskControl),
    /// Release a held pre-write checkpoint.
    Release(TaskControl),
    /// Ask the host to verify an original operation by its ID.
    Recheck {
        task: String,
        #[arg(long)]
        operation: String,
    },
}

fn full() -> Comparison {
    Comparison::Full
}

fn parse_steering(mode: &str) -> std::result::Result<lunima_core::SteeringMode, String> {
    match mode {
        "append" => Ok(lunima_core::SteeringMode::Append),
        "replace" => Ok(lunima_core::SteeringMode::Replace),
        _ => Err("expected append or replace".into()),
    }
}

#[derive(Args, Serialize, Deserialize)]
pub struct MemoryTarget {
    pub task: String,
    #[arg(long, default_value = "subject", value_parser = parse_memory_scope)]
    #[serde(default)]
    pub scope: MemoryScope,
    #[arg(long)]
    pub topic: String,
    #[arg(long)]
    pub key: String,
    #[arg(long)]
    pub revision: i64,
    #[arg(long)]
    pub command_id: String,
}

fn parse_memory_scope(value: &str) -> std::result::Result<MemoryScope, String> {
    match value {
        "subject" => Ok(MemoryScope::Subject),
        "conversation" => Ok(MemoryScope::Conversation),
        _ => Err("expected subject or conversation".into()),
    }
}

#[derive(Serialize, Deserialize)]
pub struct Endpoint {
    #[serde(default)]
    pub supports_task_status: bool,
    #[serde(default)]
    pub supports_conversation_management: bool,
    #[serde(default)]
    pub api_models_only: bool,
    pub address: String,
    pub token: String,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub workers: usize,
    #[serde(default)]
    pub supports_input: bool,
    #[serde(default)]
    pub supports_chat: bool,
    #[serde(default)]
    pub supports_collaboration: bool,
    #[serde(default)]
    pub supports_attachments: bool,
    #[serde(default)]
    pub supports_memory: bool,
    #[serde(default)]
    pub supports_scoped_memory: bool,
    #[serde(default)]
    pub supports_workspace_actions: bool,
    #[serde(default)]
    pub supports_conversation_messages: bool,
    #[serde(default)]
    pub supports_steering: bool,
}
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub token: String,
    pub command: ClientCommand,
}
#[derive(Serialize, Deserialize)]
pub struct Response {
    pub result: Option<serde_json::Value>,
    pub error: Option<String>,
}

pub fn endpoint(root: &Path) -> Result<Endpoint> {
    Ok(serde_json::from_slice(
        &fs::read(root.join("endpoint.json")).map_err(|e| {
            format!("cannot read endpoint; start the desktop or `lunima demo-serve` first: {e}")
        })?,
    )?)
}

pub const OLD_EXECUTOR: &str = "此工作区由旧版或示例执行进程占用，当前只能查看记录或取消任务。请停止该进程后重新打开 Lunima，以使用模型 API。";

pub fn desktop_call(root: &Path, command: ClientCommand) -> Result<serde_json::Value> {
    let endpoint = endpoint(root)?;
    if matches!(command, ClientCommand::ManageConversation { .. })
        && (!endpoint.api_models_only || !endpoint.supports_conversation_management)
    {
        return Err("请在现有任务结束后重启新版 Lunima 后台执行器，再管理会话。".into());
    }
    if !endpoint.api_models_only
        && !matches!(
            &command,
            ClientCommand::Ping
                | ClientCommand::List
                | ClientCommand::Show { .. }
                | ClientCommand::Refresh { .. }
                | ClientCommand::Watch { .. }
                | ClientCommand::Events { .. }
                | ClientCommand::ReadDraft { .. }
                | ClientCommand::FollowUps
                | ClientCommand::Inbox { .. }
                | ClientCommand::Memories { .. }
                | ClientCommand::Cancel(_)
                | ClientCommand::CancelFollowUp { .. }
        )
    {
        return Err(OLD_EXECUTOR.into());
    }
    call_endpoint(endpoint, command)
}

pub fn call(root: &Path, command: ClientCommand) -> Result<serde_json::Value> {
    call_endpoint(endpoint(root)?, command)
}

fn call_endpoint(endpoint: Endpoint, command: ClientCommand) -> Result<serde_json::Value> {
    if !endpoint.supports_conversation_messages
        && matches!(
            &command,
            ClientCommand::Chat {
                allow_conversation_messages: true,
                ..
            }
        )
    {
        return Err("请重启新版 Lunima 执行器，再发送会话消息。".into());
    }
    if !endpoint.supports_workspace_actions
        && matches!(
            &command,
            ClientCommand::Chat {
                workspace_actions: true,
                ..
            }
        )
    {
        return Err("请重启新版桌面执行器，再使用对话中的工作区工具。".into());
    }
    if !endpoint.supports_scoped_memory
        && match &command {
            ClientCommand::Chat {
                session_memory_topic,
                ..
            } => !session_memory_topic.is_empty(),
            ClientCommand::Remember { target, .. } | ClientCommand::Forget { target } => {
                target.scope == MemoryScope::Conversation
            }
            ClientCommand::Memories { scope, .. } => *scope == MemoryScope::Conversation,
            _ => false,
        }
    {
        return Err("当前执行器不支持会话私有记忆。请重启新版 Lunima 后重试。".into());
    }
    if matches!(&command, ClientCommand::TaskStatus { .. }) && !endpoint.supports_task_status {
        return Err("请重启新版 Lunima 后台执行器，再查询本轮进度。".into());
    }
    if !endpoint.supports_memory
        && matches!(&command, ClientCommand::Chat { memory_topic, .. } if !memory_topic.is_empty())
    {
        return Err("当前执行器尚未接入跨对话记忆，请更新并重新启动 Lunima。".into());
    }
    if !endpoint.supports_attachments
        && matches!(&command, ClientCommand::Chat { attachment_ids, .. } if !attachment_ids.is_empty())
    {
        return Err("当前执行器未接入聊天附件，请更新并重新启动 Lunima。".into());
    }
    let address: SocketAddr = endpoint.address.parse()?;
    if !address.ip().is_loopback() {
        return Err("executor address must be loopback".into());
    }
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    serde_json::to_writer(
        &mut stream,
        &Request {
            token: endpoint.token,
            command,
        },
    )?;
    stream.write_all(b"\n")?;
    let mut line = String::new();
    BufReader::new(stream)
        .take(1_048_576)
        .read_line(&mut line)?;
    let response: Response = serde_json::from_str(&line)?;
    if let Some(error) = response.error {
        return Err(error.into());
    }
    response.result.ok_or_else(|| "missing response".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_api_executor_requires_restart_for_conversation_management() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(
            root.path().join("endpoint.json"),
            br#"{"address":"unused","token":"test","api_models_only":true}"#,
        )?;
        let command = ClientCommand::ManageConversation {
            task: "original".into(),
            action: ConversationAction::Delete,
        };
        assert!(
            desktop_call(root.path(), command)
                .unwrap_err()
                .to_string()
                .contains("重启")
        );
        Ok(())
    }

    #[test]
    fn older_executor_cannot_widen_conversation_memory_scope() -> Result<()> {
        use serde_json::json;
        let root = tempfile::tempdir()?;
        fs::write(
            root.path().join("endpoint.json"),
            br#"{"address":"unused","token":"test","supports_memory":true}"#,
        )?;
        let target = json!({"task":"task","topic":"prefs","key":"unit","scope":"conversation",
            "revision":0,"command_id":"private-change"});
        for command in [
            json!({"Chat":{"conversation":"room","profile":"p","model":"m","text":"hello",
                "command_id":"chat","session_memory_topic":["prefs"]}}),
            json!({"Memories":{"task":"task","topic":"prefs","scope":"conversation"}}),
            json!({"Remember":{"target":target,"value":"km"}}),
            json!({"Forget":{"target":target}}),
        ] {
            let error = call(root.path(), serde_json::from_value(command)?).unwrap_err();
            assert!(error.to_string().contains("不支持会话私有记忆"));
        }
        Ok(())
    }

    #[test]
    fn older_executor_cannot_silently_drop_attachment_ids() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(
            root.path().join("endpoint.json"),
            br#"{"address":"unused","token":"test","supports_chat":true}"#,
        )?;
        let mut command = serde_json::json!({"Chat": {
            "command_id": "test", "conversation": "room", "profile": "profile",
            "model": "model", "text": "plain older message"
        }});
        let parsed: ClientCommand = serde_json::from_value(command.clone())?;
        assert!(
            serde_json::to_value(parsed)?["Chat"]
                .get("attachment_ids")
                .is_none()
        );
        command["Chat"]["attachment_ids"] = serde_json::json!(["opaque-id"]);
        let error = call(root.path(), serde_json::from_value(command)?).unwrap_err();
        assert!(error.to_string().contains("当前执行器未接入聊天附件"));
        Ok(())
    }
}
