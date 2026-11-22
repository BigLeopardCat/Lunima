//! Authenticated loopback protocol shared by the CLI and desktop host.
use crate::sample;
use clap::{Args, Subcommand, ValueEnum};
use lunima_core::{Grant, Result};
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

#[derive(Subcommand, Serialize, Deserialize)]
pub enum ClientCommand {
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
        text: String,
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

#[derive(Serialize, Deserialize)]
pub struct Endpoint {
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

pub fn call(root: &Path, command: ClientCommand) -> Result<serde_json::Value> {
    let endpoint: Endpoint = serde_json::from_slice(
        &fs::read(root.join("endpoint.json"))
            .map_err(|e| format!("cannot read endpoint; start `lunima serve` first: {e}"))?,
    )?;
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
