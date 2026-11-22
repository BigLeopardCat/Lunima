//! Contracts for embedding Lunima in a host.
//! Enable `sqlite` or `postgres-store` to run a persistent kernel and scheduler.

#[cfg(any(feature = "sqlite", feature = "postgres-store"))]
mod kernel;
#[cfg(any(feature = "sqlite", feature = "postgres-store"))]
pub use kernel::{Database, Kernel, Runtime, Scheduler};

use serde::{Deserialize, Serialize};

#[derive(Debug)]
pub enum CommandError {
    NotFound,
    Conflict(String),
}
impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("record not found"),
            Self::Conflict(reason) => f.write_str(reason),
        }
    }
}
impl std::error::Error for CommandError {}
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Identity and routing supplied by the embedding host after authentication.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskContext {
    pub tenant: String,
    pub subject: String,
    pub conversation: String,
    pub agent: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Grant {
    pub tool: String,
    pub resource: String,
}

/// A host-approved peer inbox and the tool grants available in that conversation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentRoute {
    pub conversation: String,
    pub agent: String,
    /// Display name the host permits a coordinator to see when choosing a recipient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub grants: Vec<Grant>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQuestion {
    pub conversation: String,
    pub agent: String,
    pub question: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AgentReply {
    pub task: String,
    pub agent: String,
    pub conversation: String,
    pub question: String,
    pub state: String,
    pub reply: Option<String>,
}

/// One host-authorized occurrence. Retries reuse its source, event ID and definition.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FollowUp {
    pub source: String,
    pub event_id: String,
    /// Absolute deadline in Unix milliseconds (UTC).
    pub due_at_ms: i64,
    pub goal: String,
    pub grants: Vec<Grant>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FollowUpState {
    Scheduled,
    Cancelled,
    Fired { task: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub tool: String,
    pub resource: String,
    pub input: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Observation {
    pub action: Action,
    pub output: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<TaskContext>,
    pub id: String,
    pub goal: String,
    pub version: i64,
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<Grant>,
    pub observations: Vec<Observation>,
    pub artifact: Option<String>,
    pub problem: Option<String>,
    pub cursor: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_receipts: Vec<PendingReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<Answer>,
    /// Questions and human replies for this version, in the order asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_requests: Vec<InputRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delegates: Vec<AgentReply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    #[serde(default)]
    pub urgent: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InputRequest {
    pub id: String,
    pub question: String,
    pub state: String,
    pub reply: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Answer {
    pub version: i64,
    pub question: String,
    pub text: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TaskSummary {
    pub id: String,
    pub goal: String,
    pub state: String,
    pub version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<TaskContext>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ContextEntry {
    pub id: String,
    pub goal: String,
    pub state: String,
    pub artifact: Option<String>,
    pub problem: Option<String>,
    pub grants: Vec<Grant>,
    #[serde(default)]
    pub origin: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PendingReceipt {
    pub operation: String,
    pub version: i64,
    pub action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Event {
    pub sequence: i64,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InboxEvent {
    pub cursor: i64,
    pub task: String,
    pub sequence: i64,
    pub conversation: String,
    pub agent: String,
    pub kind: String,
    pub subject: String,
    pub read: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ScheduledFollowUp {
    pub conversation: String,
    pub agent: String,
    pub source: String,
    pub event_id: String,
    pub due_at_ms: i64,
    pub goal: String,
}

pub enum Decision {
    Act(Action),
    Complete(String),
    RequestDelivery(DeliveryRequest),
    /// Ask the participant in the task's own conversation and release the worker.
    RequestInput(String),
    /// Issue a batch of independent questions and resume once each peer has settled.
    Delegate(Vec<AgentQuestion>),
}

pub trait Model {
    fn next(&self, task: &Snapshot) -> Result<Decision>;
}

/// Stable identity supplied to the host when executing or reconciling an action.
pub struct ToolCall<'a> {
    pub operation: &'a str,
    pub task: &'a str,
    pub version: i64,
    pub context: Option<&'a TaskContext>,
}
pub trait Host {
    /// An indeterminate timeout may be returned as an io::ErrorKind::TimedOut.
    fn execute(&self, operation: &str, action: &Action) -> Result<String>;

    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        self.execute(call.operation, action)
    }
    fn reconcile_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<Reconciliation> {
        self.reconcile(call.operation, action)
    }

    /// Inspect the original operation without running it. Only explicitly safe
    /// operations may be executed again after a lost result.
    fn reconcile(&self, _operation: &str, _action: &Action) -> Result<Reconciliation> {
        Ok(Reconciliation::Unknown(
            "host cannot verify the result or guarantee a safe retry".into(),
        ))
    }
}

#[derive(Default)]
pub struct TaskOptions<'a> {
    pub pause_before: Option<&'a str>,
    pub required_delivery: Option<&'a Grant>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Control {
    Revise {
        goal: String,
    },
    Cancel,
    SetPriority {
        urgent: bool,
    },
    /// Release the optional pre-dispatch checkpoint for this task.
    Release,
    ReviseDelivery {
        goal: String,
        required: Option<crate::Grant>,
    },
    Decide {
        request: String,
        allow: bool,
    },
    RecordAnswer {
        question: String,
        text: String,
    },
    /// Supply information for one open question in the current goal version.
    Reply {
        request: String,
        text: String,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControlReceipt {
    pub command_id: String,
    pub task: String,
    pub version: i64,
    pub state: String,
    pub cursor: i64,
}

/// The model may propose an exact action against a previously observed artifact.
pub struct DeliveryRequest {
    pub artifact: String,
    pub action: Action,
    pub purpose: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    pub task: String,
    pub version: i64,
    pub artifact: String,
    pub action: Action,
    pub purpose: String,
    pub required: bool,
    pub state: String,
    pub executor: Option<String>,
    pub result: Option<String>,
}

pub enum Reconciliation {
    /// The host verified this output against the original operation and inputs.
    Applied(String),
    /// The host guarantees no duplicate effect when the original ID is reused.
    SafeToRetry,
    /// There is insufficient evidence to execute again or report completion.
    Unknown(String),
}
