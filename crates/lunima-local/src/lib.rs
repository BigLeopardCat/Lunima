//! Local protocol and document-comparison host shared by the CLI and desktop app.

/// Version of the local host crate compiled into this process.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

mod attachment_reader;
pub mod chat;
mod chat_attachments;
mod chat_directory;
mod chat_history;
mod chat_memory;
mod chat_send;
pub mod diagnostics;
pub mod executor;
mod legacy;
pub mod plugins;
pub mod protocol;
pub mod sample;
pub mod team;

pub use lunima_core::{InboxEvent, Result};

pub fn display_path(path: &std::path::Path) -> String {
    path.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/")
}
