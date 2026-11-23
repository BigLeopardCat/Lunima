//! Local protocol and document-comparison host shared by the CLI and desktop app.
mod attachment_reader;
pub mod chat;
mod chat_attachments;
mod chat_history;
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
