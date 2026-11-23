use crate::Grant;
use serde::{Deserialize, Serialize};

/// Daily wall-clock interval at the chosen offset from UTC, including intervals across midnight.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub start_minute: i64,
    pub end_minute: i64,
    pub utc_offset_minutes: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactPolicy {
    #[serde(default)]
    pub minimum_interval_ms: i64,
    pub quiet_hours: Option<QuietHours>,
}

/// A host-authorized research topic and permission to notify this conversation about new findings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interest {
    pub goal: String,
    pub grants: Vec<Grant>,
    pub contact: ContactPolicy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestState {
    pub revision: i64,
    pub interest: Option<Interest>,
}

/// Audit record for one private check, visible within its original topic and conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactReceipt {
    pub topic: String,
    pub event_id: String,
    pub revision: i64,
    pub task: Option<String>,
    pub decision: String,
    pub decided_at_ms: Option<i64>,
    pub observation: Option<i64>,
}
