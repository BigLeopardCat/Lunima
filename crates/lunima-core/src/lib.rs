//! Contracts for embedding Lunima in a host.
//! Enable `sqlite` or `postgres-store` to run a persistent kernel and scheduler.

/// Version of the Core crate compiled into this process.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(any(feature = "sqlite", feature = "postgres-store"))]
mod kernel;
#[cfg(any(feature = "sqlite", feature = "postgres-store"))]
pub use kernel::{Database, Kernel, Runtime, Scheduler};

use serde::{Deserialize, Serialize};
mod registry;
pub use registry::ToolRegistry;
mod tool_contract;
#[cfg(feature = "structured-tools")]
pub use tool_contract::CompiledTool;
pub use tool_contract::{FieldIssue, GrantedTool, ToolDefinition, ToolEffect, ToolFeedback};
mod memory;
pub use memory::{MemoryChange, MemoryEntry, MemoryScope};
mod initiative;
pub use initiative::{ContactPolicy, ContactReceipt, Interest, InterestState, QuietHours};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepEvidence {
    Observation { index: usize },
    Peer { task: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub after: Vec<String>,
    /// Filled when a current-version observation or a completed delegated task supports this step.
    pub evidence: Option<StepEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPlan {
    pub revision: i64,
    pub reason: String,
    pub steps: Vec<PlanStep>,
}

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

/// Additional human confirmation for a tool, optionally limited to one exact resource.
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ApprovalRule {
    pub tool: String,
    pub resource: Option<String>,
}

/// Persisted rules shared by a principal's conversations and agents.
#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApprovalPolicy {
    pub revision: i64,
    pub rules: Vec<ApprovalRule>,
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

/// A finding from a private background check. The observation index identifies its evidence
/// in the current goal revision. A source-specific key prevents duplicate messages.
#[derive(Debug, Serialize, Deserialize)]
pub struct Finding {
    pub key: String,
    pub message: String,
    pub observation: usize,
}

impl TaskContext {
    pub fn notification_grant(&self) -> Grant {
        Grant {
            tool: "conversation.notify".into(),
            resource: self.conversation.clone(),
        }
    }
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

/// Durable reasons for suspending a task. IDs refer to its requests, operations or child tasks.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitReason {
    ExecutionLimit {
        reason: String,
    },
    Timer {
        key: String,
        due_at_ms: i64,
    },
    PriorOperation {
        operation: String,
    },
    UserInput {
        request: String,
    },
    DeliveryApproval {
        request: String,
    },
    DeliveryDeclined {
        request: String,
    },
    PeerReplies {
        tasks: Vec<String>,
    },
    ReceiptReview {
        operation: String,
    },
    BeforeDispatch {
        tool: String,
        proposed_version: i64,
    },
    ActionApproval {
        request: String,
        policy_revision: i64,
        action: Action,
    },
    ActionDeclined {
        request: String,
        policy_revision: i64,
        action: Action,
    },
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
    /// Resolved by the host for the current model invocation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<GrantedTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_feedback: Option<ToolFeedback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<ExecutionLimits>,
    #[serde(default)]
    pub background_check: bool,
    /// User-confirmed memories explicitly authorized for this task, refreshed on every snapshot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memories: Vec<MemoryEntry>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting_on: Vec<WaitReason>,
    /// Timed steps in the current goal version, including the time each resumed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timers: Vec<TaskTimer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<TaskPlan>,
    /// Previous plan offered as a reference after the user adds to the goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_plan: Option<TaskPlan>,
    #[serde(default)]
    pub urgent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskTimer {
    pub key: String,
    pub due_at_ms: i64,
    pub elapsed_at_ms: Option<i64>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_conversation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_goal: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steering: Vec<SteeringMessage>,
}

/// A visible turn suitable for restoring a host's conversation view.
#[derive(Debug, Serialize, Deserialize)]
pub struct ConversationTurn {
    pub id: String,
    pub version: i64,
    pub state: String,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_conversation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at_ms: Option<i64>,
    /// Background findings expose only their published message.
    pub goal: Option<String>,
    pub artifact: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ConversationPage {
    /// Chronological order within the page. Prepend older pages when loading more.
    pub turns: Vec<ConversationTurn>,
    pub next_before: Option<String>,
}

/// Metadata for one visible conversation of the authenticated subject and agent.
#[derive(Debug, Serialize, Deserialize)]
pub struct ConversationSummary {
    pub conversation: String,
    pub title: String,
    pub state: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ConversationDirectory {
    pub conversations: Vec<ConversationSummary>,
    /// Creation-order boundary for the next page. Later turns do not reorder a room.
    pub next_before: Option<String>,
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

/// Payload-free event metadata for a scoped task. Older stores can contain events
/// recorded before timestamps, operation identifiers and goal versions were captured.
#[derive(Debug, Serialize, Deserialize)]
pub struct TraceEvent {
    pub task: String,
    pub sequence: i64,
    pub kind: String,
    pub occurred_at_ms: Option<i64>,
    pub version: Option<i64>,
    pub operation: Option<String>,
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

#[derive(Debug, Serialize, Deserialize)]
pub enum Decision {
    Act(Action),
    Complete(String),
    RequestDelivery(DeliveryRequest),
    /// Ask the participant in the task's own conversation and release the worker.
    RequestInput(String),
    /// Issue a batch of independent questions and resume once each peer has settled.
    Delegate(Vec<AgentQuestion>),
    /// Suspend until the current group of delegated tasks settles, freeing the worker.
    AwaitPeers,
    /// Resume this goal version at an absolute UTC deadline, releasing its worker while parked.
    WaitUntil {
        key: String,
        due_at_ms: i64,
    },
    /// Finish private research. Only a supported, authorized, new finding enters the inbox.
    ConcludeCheck(Option<Finding>),
    /// Publish the next revision of this goal's working plan. Execution still uses Act or Delegate.
    UpdatePlan(TaskPlan),
}

pub trait Model {
    fn next(&self, task: &Snapshot) -> Result<Decision>;
}

/// The host's model provider explicitly rejected the call due to a rate limit.
/// Returning this error records `rate_limited` in first-call timing. A host can
/// choose a bounded `Decision::WaitUntil` when it intends to retry instead.
#[derive(Debug)]
pub struct ModelRateLimited(pub String);

impl std::fmt::Display for ModelRateLimited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ModelRateLimited {}

/// Judge a proposed artifact against a snapshot of the current goal. Validation may run again
/// after recovery. It runs outside storage transactions and must have no external side effects.
/// A rejection fails only the proposing goal version.
pub trait CompletionPolicy: Send + Sync {
    fn validate(&self, task: &Snapshot, candidate: &str) -> Result<()>;
}

impl<F: Fn(&Snapshot, &str) -> Result<()> + Send + Sync> CompletionPolicy for F {
    fn validate(&self, task: &Snapshot, candidate: &str) -> Result<()> {
        self(task, candidate)
    }
}

/// Deliver a tool result or a completed delegate's reply verbatim from this goal version.
#[derive(Debug, Default)]
pub struct ObservedOutput;

impl CompletionPolicy for ObservedOutput {
    fn validate(&self, task: &Snapshot, candidate: &str) -> Result<()> {
        let matching_reply = task
            .delegates
            .iter()
            .any(|peer| peer.state == "completed" && peer.reply.as_deref() == Some(candidate));
        if matching_reply || task.observations.iter().any(|o| o.output == candidate) {
            Ok(())
        } else {
            Err(
                "completion requires an observed tool receipt or a completed delegate's reply"
                    .into(),
            )
        }
    }
}

/// Stable identity supplied to the host when executing or reconciling an action.
pub struct ToolCall<'a> {
    pub operation: &'a str,
    pub task: &'a str,
    pub version: i64,
    pub context: Option<&'a TaskContext>,
}
pub trait Host {
    /// Advertise a registered tool in the granted resource before the model supplies arguments.
    /// Override this when dispatch support also depends on the proposed input.
    fn supports_grant(&self, grant: &Grant) -> bool {
        self.supports(&Action {
            tool: grant.tool.clone(),
            resource: grant.resource.clone(),
            input: String::new(),
        })
    }

    fn tool_definition(&self, _grant: &Grant) -> Option<&ToolDefinition> {
        None
    }

    /// Pure pre-dispatch validation. Invalid proposals never consume an external operation ID.
    fn validate_input(&self, _action: &Action) -> Vec<FieldIssue> {
        Vec::new()
    }

    /// Inspect local capability metadata before dispatch. Hosts with dynamic routing may accept
    /// all names. Resource authorization remains a separate kernel check.
    fn supports(&self, _action: &Action) -> bool {
        true
    }
    /// A newer goal may advance while this operation is still in flight. Opt in for independent
    /// reads or model inference. External writes use the conservative default.
    fn can_overlap_revision(&self, _action: &Action) -> bool {
        false
    }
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

/// Host-selected limits on new dispatches. Reconciliation keeps the original operation ID.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionLimits {
    /// Distinct operation IDs, including in-flight operations, across this task's goal versions.
    pub max_tool_calls: Option<i64>,
    /// Absolute Unix milliseconds on the database clock. Already admitted calls can return.
    pub deadline_ms: Option<i64>,
}

/// Aggregate gauges and cumulative callback counters for one live scheduler owner.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeMetrics {
    pub workers: usize,
    pub occupied_slots: usize,
    /// Runnable goal versions without an active worker claim at sampling time.
    pub queued: i64,
    pub model_slots: usize,
    pub tool_slots: usize,
    pub model_calls: u64,
    pub tool_calls: u64,
    pub model_time_ms: u64,
    pub tool_time_ms: u64,
}

/// First-dispatch milestones scoped to one goal version. Times ending in `_at_ms` use
/// the database clock. A missing milestone may be pending, interrupted, or unmeasured.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FirstDispatchTiming {
    pub version: i64,
    pub admitted_at_ms: Option<i64>,
    /// First read of this version by a worker, before loading the rest of its task snapshot.
    pub worker_started_at_ms: Option<i64>,
    pub model_started_at_ms: Option<i64>,
    pub model_finished_at_ms: Option<i64>,
    pub model_elapsed_ms: Option<i64>,
    /// `returned`, `rate_limited`, `timeout`, or `error` when the first callback returned.
    pub model_outcome: Option<String>,
    pub dispatched_at_ms: Option<i64>,
    pub observed_at_ms: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Control {
    SetLimits(ExecutionLimits),
    Steer {
        mode: SteeringMode,
        text: String,
    },
    Revise {
        goal: String,
    },
    Cancel,
    SetPriority {
        urgent: bool,
    },
    /// Release the optional pre-dispatch checkpoint for this task.
    Release,
    /// Decide one proposed tool call. The task, goal version and complete action stay bound.
    ReviewAction {
        request: String,
        allow: bool,
    },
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steering: Option<SteeringMessage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteeringMode {
    Append,
    Replace,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteeringMessage {
    pub version: i64,
    pub mode: SteeringMode,
    pub text: String,
    pub in_flight: i64,
    pub withdrawn_peers: i64,
    pub retained_peers: i64,
}

/// The model may propose an exact action against a previously observed artifact.
#[derive(Debug, Serialize, Deserialize)]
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

#[derive(Debug, Serialize, Deserialize)]
pub enum Reconciliation {
    /// The host verified this output against the original operation and inputs.
    Applied(String),
    /// The host guarantees no duplicate effect when the original ID is reused.
    SafeToRetry,
    /// There is insufficient evidence to execute again or report completion.
    Unknown(String),
}
