//! Local protocol and document-comparison host shared by the CLI and desktop app.
pub mod chat;
pub mod executor;
pub mod protocol;
pub mod sample;
pub mod team;

pub use lunima_core::{InboxEvent, Result};
