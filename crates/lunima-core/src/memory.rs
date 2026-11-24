use crate::{Grant, Result};
use serde::{Deserialize, Serialize};

/// The host chooses where a confirmed fact belongs. Both scopes are private to one
/// tenant, subject and agent. Conversation also binds it to the current conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    #[default]
    Subject,
    Conversation,
}

impl MemoryScope {
    fn is_subject(&self) -> bool {
        *self == Self::Subject
    }

    pub(crate) fn recall_tool(self) -> &'static str {
        match self {
            Self::Subject => "memory.recall",
            Self::Conversation => "memory.recall_conversation",
        }
    }
}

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
    #[serde(default, skip_serializing_if = "MemoryScope::is_subject")]
    pub scope: MemoryScope,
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
        Self::scoped_memory_topic(MemoryScope::Subject, topic)
    }

    /// Allow this task to recall one topic only in its own conversation.
    pub fn conversation_memory_topic(topic: &str) -> Result<Self> {
        Self::scoped_memory_topic(MemoryScope::Conversation, topic)
    }

    fn scoped_memory_topic(scope: MemoryScope, topic: &str) -> Result<Self> {
        if !valid_key(topic) {
            return Err("invalid memory topic".into());
        }
        Ok(Self {
            tool: scope.recall_tool().into(),
            resource: topic.into(),
        })
    }
}

pub(crate) fn valid_key(key: &str) -> bool {
    !key.is_empty() && key == key.trim() && key.len() <= 128 && !key.chars().any(char::is_control)
}
