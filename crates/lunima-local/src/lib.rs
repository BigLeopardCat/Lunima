//! Local protocol and document-comparison host shared by the CLI and desktop app.
mod attachment_reader;
pub mod chat;
mod chat_attachments;
pub mod executor;
pub mod protocol;
pub mod sample;
pub mod team;

pub use lunima_core::{InboxEvent, Result};
