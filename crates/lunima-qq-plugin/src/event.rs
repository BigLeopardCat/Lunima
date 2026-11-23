use crate::{QqError, QqTarget, operations::valid_path_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: Option<String>,
    pub kind: String,
    pub sequence: Option<u64>,
    pub data: Value,
}

impl Event {
    pub(crate) fn parse(frame: &Value) -> Result<Self, QqError> {
        let kind = frame["t"]
            .as_str()
            .filter(|value| !value.is_empty() && value.len() <= 128)
            .ok_or(QqError::Unavailable("QQ sent an invalid event type"))?;
        Ok(Self {
            id: optional_text(&frame["id"]),
            kind: kind.into(),
            sequence: frame["s"].as_u64(),
            data: frame["d"].clone(),
        })
    }

    pub fn message(&self) -> Option<InboundMessage> {
        let author = &self.data["author"];
        let id = |part: &Value| {
            part.as_str()
                .filter(|id| valid_path_id(id))
                .map(ToOwned::to_owned)
        };
        let (target, sender_id) = match self.kind.as_str() {
            "C2C_MESSAGE_CREATE" => {
                let sender = id(&author["user_openid"])?;
                (QqTarget::C2c(sender.clone()), sender)
            }
            "GROUP_AT_MESSAGE_CREATE" | "GROUP_MESSAGE_CREATE" => (
                QqTarget::Group(id(&self.data["group_openid"])?),
                id(&author["member_openid"])?,
            ),
            "AT_MESSAGE_CREATE" | "MESSAGE_CREATE" => (
                QqTarget::Channel(id(&self.data["channel_id"])?),
                id(&author["id"])?,
            ),
            "DIRECT_MESSAGE_CREATE" => (
                QqTarget::GuildDirect(id(&self.data["guild_id"])?),
                id(&author["id"])?,
            ),
            _ => return None,
        };
        let message_id = optional_text(&self.data["id"])?;
        let attachments = self.data["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Attachment::from_event)
            .collect();
        Some(InboundMessage {
            target,
            sender_id,
            message_id,
            attachments,
            sender_is_bot: author["bot"].as_bool() == Some(true),
            sender_name: optional_text(&author["username"])
                .or_else(|| optional_text(&self.data["sender"]["member_nickname"])),
            content: self.data["content"].as_str().unwrap_or_default().to_owned(),
            timestamp: optional_text(&self.data["timestamp"]),
            source_guild_id: id(&self.data["src_guild_id"]),
        })
    }
}

fn optional_text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|value| {
            !value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
        })
        .map(ToOwned::to_owned)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundMessage {
    pub target: QqTarget,
    pub sender_id: String,
    pub sender_is_bot: bool,
    pub sender_name: Option<String>,
    pub message_id: String,
    pub content: String,
    pub timestamp: Option<String>,
    pub source_guild_id: Option<String>,
    pub attachments: Vec<Attachment>,
}

/// These URLs are event data. Fetching an attachment is a host decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub url: String,
    pub content_type: Option<String>,
    pub filename: Option<String>,
    pub size: Option<u64>,
}

impl Attachment {
    fn from_event(attachment: &Value) -> Option<Self> {
        let url = attachment["url"]
            .as_str()
            .filter(|value| !value.is_empty() && value.len() <= 4096)?;
        Some(Self {
            url: url.to_owned(),
            content_type: optional_text(&attachment["content_type"]),
            filename: optional_text(&attachment["filename"])
                .or_else(|| optional_text(&attachment["file_name"])),
            size: attachment["size"].as_u64(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn derives_scope_specific_destinations_and_preserves_other_events() {
        let shared = json!({"id":"message", "content":"hello", "channel_id":"channel", "guild_id":"dm-session",
            "group_openid":"group", "author":{"user_openid":"direct-sender", "member_openid":"group-sender", "id":"guild-sender", "bot":true},
            "attachments":[{"url":"//multimedia.nt.qq.com/file", "filename":"file.jpg", "size":1} ]});
        for (kind, target, sender) in [
            (
                "C2C_MESSAGE_CREATE",
                QqTarget::C2c("direct-sender".into()),
                "direct-sender",
            ),
            (
                "GROUP_AT_MESSAGE_CREATE",
                QqTarget::Group("group".into()),
                "group-sender",
            ),
            (
                "GROUP_MESSAGE_CREATE",
                QqTarget::Group("group".into()),
                "group-sender",
            ),
            (
                "AT_MESSAGE_CREATE",
                QqTarget::Channel("channel".into()),
                "guild-sender",
            ),
            (
                "MESSAGE_CREATE",
                QqTarget::Channel("channel".into()),
                "guild-sender",
            ),
            (
                "DIRECT_MESSAGE_CREATE",
                QqTarget::GuildDirect("dm-session".into()),
                "guild-sender",
            ),
        ] {
            let event = Event::parse(&json!({"id":"event", "t":kind, "s":12, "d":shared})).unwrap();
            let message = event.message().unwrap();
            assert_eq!(
                (&message.target, message.sender_id.as_str()),
                (&target, sender)
            );
            assert!(message.sender_is_bot);
            assert_eq!(message.attachments[0].filename.as_deref(), Some("file.jpg"));
        }
        let event = Event::parse(&json!({"t":"FUTURE_EVENT", "d":shared})).unwrap();
        assert!(event.message().is_none());
        assert_eq!(event.data, shared);
    }
}
