use crate::{Grant, Result};
use serde::{Deserialize, Serialize};

/// An explicit user decision recorded by the authenticated host. A missing value forgets the entry.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryChange {
    pub source_task: String,
    pub topic: String,
    pub key: String,
    /// Zero creates a first entry. Corrections and deletions use the last seen revision.
    pub expected_revision: i64,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub topic: String,
    pub key: String,
    pub value: String,
    pub revision: i64,
    pub source_conversation: String,
    pub source_task: String,
}

impl Grant {
    /// Allow this task to recall one topic from its own subject and agent.
    pub fn memory_topic(topic: &str) -> Result<Self> {
        if !valid_key(topic) {
            return Err("invalid memory topic".into());
        }
        Ok(Self {
            tool: "memory.recall".into(),
            resource: topic.into(),
        })
    }
}

pub(crate) fn valid_key(key: &str) -> bool {
    !key.is_empty() && key == key.trim() && key.len() <= 128 && !key.chars().any(char::is_control)
}
