use super::native_epoch;
use crate::integrations::{
    Vault, now,
    vault::{protect_bytes, read_protected_bytes},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use lunima_local::Result;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;
use std::{path::Path, time::Duration};
use uuid::Uuid;

const DATABASE: &str = "qq-uploads.sqlite";
const MAX_FILE: usize = 32 * 1024 * 1024;
const MAX_TOTAL: usize = 64 * 1024 * 1024;
const MAX_FILES: usize = 8;
const TTL: u64 = 60 * 60;
const MISSING: &str = "找不到 QQ 暂存素材，或素材已失效。";

#[derive(Serialize)]
pub(super) struct Upload {
    id: String,
    name: String,
    size_bytes: usize,
    expires_at: u64,
}

fn open_existing(root: &Path, flags: OpenFlags) -> Result<Option<Connection>> {
    // A workspace that never supplied media does not need an upload database.
    let path = root.join(DATABASE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(3))?;
    Ok(Some(db))
}

fn writable(db: &Connection) -> Result<()> {
    // Overwrite discarded records, including bytes on SQLite overflow pages.
    db.pragma_update(None, "secure_delete", true)?;
    Ok(())
}

pub(super) fn ensure_epoch(vault: &Vault, epoch: &str) -> Result<()> {
    if native_epoch(vault)?.as_deref() != Some(epoch) {
        return Err("QQ 连接或授权已更改，请重新选择素材。".into());
    }
    Ok(())
}

/// Called while the QQ permission lock is shared with the upload operation.
pub(crate) fn read_upload(root: &Path, epoch: &str, id: &str) -> Result<(String, Vec<u8>)> {
    ensure_epoch(&Vault::open(root)?, epoch)?;
    let id = Uuid::parse_str(id).map_err(|_| MISSING)?.to_string();
    let db = open_existing(root, OpenFlags::SQLITE_OPEN_READ_ONLY)?.ok_or(MISSING)?;
    let (name, size, payload) = db
        .query_row(
            "SELECT name,size_bytes,payload FROM uploads WHERE epoch=?1 AND id=?2 AND expires_at>?3
            AND size_bytes BETWEEN 1 AND ?4 AND length(payload)<=?5",
            params![epoch, id, now(), MAX_FILE, MAX_FILE + 65_536],
            |r| Ok((r.get(0)?, r.get::<_, usize>(1)?, r.get::<_, Vec<u8>>(2)?)),
        )
        .optional()?
        .ok_or(MISSING)?;
    let bytes = read_protected_bytes(&payload)?;
    if bytes.len() != size {
        return Err("QQ 暂存素材无法完整读取。".into());
    }
    Ok((name, bytes))
}

pub(crate) fn list_uploads(root: &Path, epoch: &str) -> Result<Value> {
    ensure_epoch(&Vault::open(root)?, epoch)?;
    Ok(serde_json::to_value(metadata(root, epoch)?)?)
}

pub(super) fn metadata(root: &Path, epoch: &str) -> Result<Vec<Upload>> {
    let Some(db) = open_existing(root, OpenFlags::SQLITE_OPEN_READ_ONLY)? else {
        return Ok(Vec::new());
    };
    let mut query = db.prepare(
        "SELECT id,name,size_bytes,expires_at FROM uploads
        WHERE epoch=?1 AND expires_at>?2 ORDER BY rowid DESC LIMIT ?3",
    )?;
    Ok(query
        .query_map(params![epoch, now(), MAX_FILES], |r| {
            Ok(Upload {
                id: r.get(0)?,
                name: r.get(1)?,
                size_bytes: r.get(2)?,
                expires_at: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn stage(root: &Path, epoch: &str, name: &str, data: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
    {
        return Err("QQ 素材名称无效。请选择有效的本地文件。".into());
    }
    if data.is_empty() || data.len() > MAX_FILE.div_ceil(3) * 4 {
        return Err("单个 QQ 素材须大于 0 且不超过 32 MiB。".into());
    }
    let bytes = STANDARD.decode(data).map_err(|_| "无法读取 QQ 素材。")?;
    if bytes.is_empty() || bytes.len() > MAX_FILE {
        return Err("单个 QQ 素材须大于 0 且不超过 32 MiB。".into());
    }
    let mut db = Connection::open(root.join(DATABASE))?;
    db.busy_timeout(Duration::from_secs(3))?;
    writable(&db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS uploads (
        id TEXT PRIMARY KEY, epoch TEXT NOT NULL, name TEXT NOT NULL,
        size_bytes INTEGER NOT NULL, expires_at INTEGER NOT NULL, payload BLOB NOT NULL
    )",
    )?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let time = now();
    tx.execute(
        "DELETE FROM uploads WHERE epoch<>?1 OR expires_at<=?2",
        params![epoch, time],
    )?;
    let (count, size) = tx.query_row(
        "SELECT COUNT(*), COALESCE(SUM(size_bytes),0) FROM uploads",
        [],
        |r| Ok((r.get::<_, usize>(0)?, r.get::<_, usize>(1)?)),
    )?;
    if count >= MAX_FILES || size.saturating_add(bytes.len()) > MAX_TOTAL {
        return Err("QQ 最多暂存 8 件素材，总大小不超过 64 MiB。".into());
    }
    tx.execute(
        "INSERT INTO uploads VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            Uuid::new_v4().to_string(),
            epoch,
            name,
            bytes.len(),
            time + TTL,
            protect_bytes(&bytes)?,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn remove(root: &Path, epoch: &str, id: &str) -> Result<()> {
    let id = Uuid::parse_str(id).map_err(|_| MISSING)?.to_string();
    let db = open_existing(root, OpenFlags::SQLITE_OPEN_READ_WRITE)?.ok_or(MISSING)?;
    writable(&db)?;
    if db.execute(
        "DELETE FROM uploads WHERE epoch=?1 AND id=?2",
        params![epoch, id],
    )? == 0
    {
        return Err(MISSING.into());
    }
    Ok(())
}

pub(super) fn clear(root: &Path) -> Result<()> {
    if let Some(db) = open_existing(root, OpenFlags::SQLITE_OPEN_READ_WRITE)? {
        writable(&db)?;
        db.execute("DELETE FROM uploads", [])?;
    }
    Ok(())
}

pub(super) fn clear_expired(root: &Path) -> Result<()> {
    if let Some(db) = open_existing(root, OpenFlags::SQLITE_OPEN_READ_WRITE)? {
        writable(&db)?;
        db.execute("DELETE FROM uploads WHERE expires_at<=?1", [now()])?;
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests;
