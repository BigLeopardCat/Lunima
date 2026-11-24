use lunima_local::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;
use std::{path::Path, time::Duration};
use uuid::Uuid;

const WINDOWS: [usize; 7] = [8192, 16384, 32768, 65536, 131072, 262144, 524288];
const DEFAULT: usize = 524288;

#[derive(Default)]
pub(crate) struct Usage {
    pub input: Option<u64>,
    pub output: Option<u64>,
}

impl Usage {
    pub(crate) fn observe(&mut self, response: &Value) {
        let usage = &response["usage"];
        self.input = usage["prompt_tokens"]
            .as_u64()
            .or_else(|| usage["input_tokens"].as_u64())
            .filter(|n| i64::try_from(*n).is_ok())
            .or(self.input);
        self.output = usage["completion_tokens"]
            .as_u64()
            .or_else(|| usage["output_tokens"].as_u64())
            .filter(|n| i64::try_from(*n).is_ok())
            .or(self.output);
    }
}

#[derive(Serialize)]
pub(crate) struct Context {
    pub window_tokens: usize,
    pub default_window_tokens: usize,
    pub reserve_tokens: usize,
    pub estimated_input_tokens: Option<usize>,
    pub provider_input_tokens: Option<u64>,
    pub provider_output_tokens: Option<u64>,
    pub sent_window_tokens: Option<usize>,
    pub compressed_messages: usize,
    pub history_limited: bool,
}

fn open(root: &Path) -> Result<Connection> {
    std::fs::create_dir_all(root)?;
    let db = Connection::open(root.join("model-context.sqlite"))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS context_windows (
            room TEXT PRIMARY KEY, tokens INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS context_usage (
            room TEXT PRIMARY KEY, request TEXT NOT NULL, window_tokens INTEGER NOT NULL,
            input_estimate INTEGER NOT NULL, compressed_messages INTEGER NOT NULL,
            history_limited INTEGER NOT NULL, actual_input INTEGER, actual_output INTEGER
        );",
    )?;
    Ok(db)
}

fn room_key(conversation: Option<&str>) -> Result<&str> {
    match conversation {
        None => Ok(""),
        Some(id) if !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control) => {
            Ok(id)
        }
        _ => Err("无法读取该会话的上下文窗口。".into()),
    }
}

fn stored_window(db: &Connection, room: &str) -> Result<Option<usize>> {
    Ok(db
        .query_row(
            "SELECT tokens FROM context_windows WHERE room=?1",
            [room],
            |row| row.get::<_, usize>(0),
        )
        .optional()?
        .filter(|tokens| WINDOWS.contains(tokens)))
}

pub(crate) fn reserve(window: usize) -> usize {
    (window / 8).min(8192)
}

pub(crate) fn window(root: &Path, conversation: &str) -> Result<usize> {
    let db = open(root)?;
    Ok(stored_window(&db, room_key(Some(conversation))?)?
        .or(stored_window(&db, "")?)
        .unwrap_or(DEFAULT))
}

pub(crate) fn context(
    root: &Path,
    conversation: Option<&str>,
    choice: Option<usize>,
) -> Result<Context> {
    let room = room_key(conversation)?;
    let db = open(root)?;
    if let Some(size) = choice {
        if !WINDOWS.contains(&size) {
            return Err("请选择受支持的上下文窗口大小。".into());
        }
        db.execute(
            "INSERT INTO context_windows(room,tokens) VALUES(?1,?2)
             ON CONFLICT(room) DO UPDATE SET tokens=excluded.tokens",
            params![room, size],
        )?;
    }
    let default_window_tokens = stored_window(&db, "")?.unwrap_or(DEFAULT);
    let window_tokens = stored_window(&db, room)?.unwrap_or(default_window_tokens);
    let mut info = Context {
        window_tokens,
        default_window_tokens,
        reserve_tokens: reserve(window_tokens),
        estimated_input_tokens: None,
        provider_input_tokens: None,
        provider_output_tokens: None,
        sent_window_tokens: None,
        compressed_messages: 0,
        history_limited: false,
    };
    db.query_row(
        "SELECT window_tokens,input_estimate,compressed_messages,history_limited,actual_input,actual_output
         FROM context_usage WHERE room=?1",
        [room],
        |row| {
            info.sent_window_tokens = row.get(0)?;
            info.estimated_input_tokens = row.get(1)?;
            info.compressed_messages = row.get(2)?;
            info.history_limited = row.get(3)?;
            info.provider_input_tokens = row.get(4)?;
            info.provider_output_tokens = row.get(5)?;
            Ok(())
        },
    )
    .optional()?;
    Ok(info)
}

pub(crate) fn begin(
    root: &Path,
    room: &str,
    window: usize,
    estimate: usize,
    compressed: usize,
    limited: bool,
) -> Result<String> {
    let request = Uuid::new_v4().to_string();
    let db = open(root)?;
    db.execute(
        "INSERT INTO context_usage(room,request,window_tokens,input_estimate,compressed_messages,history_limited)
         VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(room) DO UPDATE SET request=excluded.request,window_tokens=excluded.window_tokens,
         input_estimate=excluded.input_estimate,compressed_messages=excluded.compressed_messages,
         history_limited=excluded.history_limited,actual_input=NULL,actual_output=NULL",
        params![room, request, window, estimate, compressed, limited],
    )?;
    Ok(request)
}

pub(crate) fn finish(root: &Path, room: &str, request: &str, usage: &Usage) -> Result<()> {
    open(root)?.execute(
        "UPDATE context_usage SET actual_input=?1,actual_output=?2 WHERE room=?3 AND request=?4",
        params![usage.input, usage.output, room, request],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_last_request_persist_without_late_receipts_overwriting_usage() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path();
        assert_eq!(context(root, Some("one"), None)?.window_tokens, DEFAULT);
        context(root, Some("one"), Some(8192))?;
        context(root, None, Some(32768))?;
        assert_eq!(context(root, Some("one"), None)?.window_tokens, 8192);
        assert_eq!(context(root, Some("two"), None)?.window_tokens, 32768);
        assert!(context(root, Some("one"), Some(8193)).is_err());
        let old = begin(root, "one", 8192, 800, 2, false)?;
        let new = begin(root, "one", 8192, 900, 3, true)?;
        finish(
            root,
            "one",
            &old,
            &Usage {
                input: Some(123),
                output: None,
            },
        )?;
        assert_eq!(
            context(root, Some("one"), None)?.provider_input_tokens,
            None
        );
        finish(
            root,
            "one",
            &new,
            &Usage {
                input: Some(654),
                output: Some(20),
            },
        )?;
        let saved = context(root, Some("one"), None)?;
        assert_eq!(saved.estimated_input_tokens, Some(900));
        assert_eq!(saved.provider_input_tokens, Some(654));
        assert_eq!(saved.provider_output_tokens, Some(20));
        assert_eq!(saved.compressed_messages, 3);
        assert!(saved.history_limited);
        Ok(())
    }
}
