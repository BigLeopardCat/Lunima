//! The official QQ Bot protocol. The embedding host owns credential storage,
//! authorization, event persistence, and operation receipts.

/// Version of the QQ protocol adapter compiled into this process.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

mod api;
mod event;
mod gateway;
mod media;
mod operations;
mod webhook;

pub use api::{MAX_TEXT_CHARS, QqClient, QqError, QqReceipt, QqReply, QqTarget};
pub use event::{Attachment, Event, InboundMessage};
pub use gateway::{
    GatewayOptions, GatewaySession, GatewayStatus, INTENT_AUDIO, INTENT_FORUMS,
    INTENT_GROUP_AND_C2C, INTENT_GUILD_DIRECT_MESSAGES, INTENT_GUILD_MEMBERS,
    INTENT_GUILD_MESSAGES, INTENT_GUILD_REACTIONS, INTENT_GUILDS, INTENT_INTERACTION,
    INTENT_MESSAGE_AUDIT, INTENT_PUBLIC_GUILD_MESSAGES, KNOWN_INTENTS,
};
pub use media::MediaFileType;
pub use operations::{Operation, operation, operations};
pub use webhook::WebhookRequest;
