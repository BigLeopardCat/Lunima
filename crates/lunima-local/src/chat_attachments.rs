use crate::attachment_reader::{AttachmentContent, MAX_ATTACHMENT_BYTES, read_attachment};
use base64::{Engine, engine::general_purpose::STANDARD};
use lunima_core::{Grant, Result, TaskContext};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};
use uuid::Uuid;

pub(crate) const TOOL: &str = "chat.attachment";
const MAX_ATTACHMENTS: usize = 4;
pub(crate) const MAX_TURN_BYTES: usize = 16 * 1024 * 1024;
const MISSING: &str = "当前会话找不到该附件，请重新添加。";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct AttachmentRef {
    pub id: String,
    pub name: String,
    pub media_type: String,
    pub size_bytes: usize,
    pub truncated: bool,
}

pub enum Attachment {
    Text {
        name: String,
        text: String,
        truncated: bool,
    },
    Image {
        name: String,
        media_type: String,
        bytes: Vec<u8>,
    },
}

fn open(root: &Path) -> Result<Connection> {
    let db = Connection::open(root.join("chat-attachments.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_attachments (
            id TEXT PRIMARY KEY,
            tenant TEXT NOT NULL,
            subject TEXT NOT NULL,
            conversation TEXT NOT NULL,
            name TEXT NOT NULL,
            media_type TEXT NOT NULL,
            size_bytes INTEGER NOT NULL,
            truncated INTEGER NOT NULL,
            excerpt TEXT,
            image BLOB,
            CHECK ((excerpt IS NULL) != (image IS NULL))
        );
        CREATE TABLE IF NOT EXISTS retired_attachment_rooms (
            tenant TEXT NOT NULL, subject TEXT NOT NULL, conversation TEXT NOT NULL,
            PRIMARY KEY(tenant,subject,conversation));
        CREATE TRIGGER IF NOT EXISTS reject_retired_attachment_room BEFORE INSERT ON chat_attachments
        WHEN EXISTS (SELECT 1 FROM retired_attachment_rooms WHERE tenant=NEW.tenant
            AND subject=NEW.subject AND conversation=NEW.conversation)
        BEGIN SELECT RAISE(ABORT,'这场对话已删除，无法添加附件。'); END;",
    )?;
    Ok(db)
}

pub(crate) fn erase_conversation(root: &Path, room: &str) -> Result<()> {
    let mut db = open(root)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let scope = params![crate::chat::TENANT, crate::chat::SUBJECT, room];
    tx.execute(
        "INSERT OR IGNORE INTO retired_attachment_rooms VALUES(?1,?2,?3)",
        scope,
    )?;
    tx.execute(
        "DELETE FROM chat_attachments WHERE tenant=?1 AND subject=?2 AND conversation=?3",
        scope,
    )?;
    tx.commit()?;
    Ok(())
}

pub fn stage(root: &Path, conversation: &str, name: &str, data: &str) -> Result<AttachmentRef> {
    if data.len() > MAX_ATTACHMENT_BYTES.div_ceil(3) * 4 {
        return Err("单个附件不能超过 8 MiB。".into());
    }
    let bytes = STANDARD.decode(data).map_err(|_| "无法读取附件数据。")?;
    stage_bytes(root, conversation, name, &bytes)
}

pub fn stage_bytes(
    root: &Path,
    conversation: &str,
    name: &str,
    bytes: &[u8],
) -> Result<AttachmentRef> {
    let ctx = super::chat::context(conversation)?;
    stage_bytes_in_context(root, &ctx, Uuid::new_v4(), name, bytes)
}

pub(crate) fn stage_bytes_in_context(
    root: &Path,
    ctx: &TaskContext,
    id: Uuid,
    name: &str,
    bytes: &[u8],
) -> Result<AttachmentRef> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 255
        || name.chars().any(char::is_control)
        || name.contains(['/', '\\', ':'])
    {
        return Err("附件名称无效或过长。".into());
    }
    if bytes.is_empty() {
        return Err("附件为空。".into());
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err("单个附件不能超过 8 MiB。".into());
    }
    let (media_type, truncated, excerpt, image) = match read_attachment(name, bytes)? {
        AttachmentContent::Text {
            mime_type,
            text,
            truncated,
        } => (mime_type, truncated, Some(text), None),
        AttachmentContent::Image { mime_type } => (mime_type, false, None, Some(bytes)),
    };
    let reference = AttachmentRef {
        id: id.to_string(),
        name: name.into(),
        media_type: media_type.into(),
        size_bytes: bytes.len(),
        truncated,
    };
    open(root)?.execute(
        "INSERT INTO chat_attachments VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
        ON CONFLICT(id) DO NOTHING",
        params![
            reference.id,
            ctx.tenant,
            ctx.subject,
            ctx.conversation,
            reference.name,
            reference.media_type,
            reference.size_bytes,
            reference.truncated,
            excerpt,
            image
        ],
    )?;
    Ok(reference)
}

pub(crate) fn grants(root: &Path, ctx: &TaskContext, ids: &[String]) -> Result<Vec<Grant>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if ids.len() > MAX_ATTACHMENTS {
        return Err("每条消息最多添加 4 个附件。".into());
    }
    let db = open(root)?;
    let mut query = db.prepare(
        "SELECT name,media_type,size_bytes,truncated FROM chat_attachments
        WHERE id=?1 AND tenant=?2 AND subject=?3 AND conversation=?4",
    )?;
    let mut grants = Vec::with_capacity(ids.len());
    let mut seen = HashSet::new();
    let mut total = 0;
    for id in ids {
        if Uuid::parse_str(id).is_err() || !seen.insert(id) {
            return Err("附件标识无效或重复。".into());
        }
        let reference = query
            .query_row(
                params![id, ctx.tenant, ctx.subject, ctx.conversation],
                |r| {
                    Ok(AttachmentRef {
                        id: id.clone(),
                        name: r.get(0)?,
                        media_type: r.get(1)?,
                        size_bytes: r.get(2)?,
                        truncated: r.get(3)?,
                    })
                },
            )
            .optional()?
            .ok_or(MISSING)?;
        total += reference.size_bytes;
        if total > MAX_TURN_BYTES {
            return Err("每条消息的附件总大小不能超过 16 MiB。".into());
        }
        grants.push(Grant {
            tool: TOOL.into(),
            resource: serde_json::to_string(&reference)?,
        });
    }
    Ok(grants)
}

pub(crate) fn references(grants: &[Grant]) -> Result<Vec<AttachmentRef>> {
    grants
        .iter()
        .filter(|g| g.tool == TOOL)
        .map(|g| Ok(serde_json::from_str(&g.resource)?))
        .collect()
}

pub(crate) fn total_size(references: &[AttachmentRef]) -> usize {
    references.iter().map(|file| file.size_bytes).sum()
}

pub(crate) fn read(
    root: &Path,
    ctx: &TaskContext,
    references: &[AttachmentRef],
) -> Result<Vec<Attachment>> {
    if references.is_empty() {
        return Ok(Vec::new());
    }
    let db = open(root)?;
    let mut query = db.prepare(
        "SELECT excerpt,image FROM chat_attachments
         WHERE id=?1 AND tenant=?2 AND subject=?3 AND conversation=?4
         AND name=?5 AND media_type=?6 AND size_bytes=?7 AND truncated=?8",
    )?;
    references
        .iter()
        .map(|reference| {
            query
                .query_row(
                    params![
                        reference.id,
                        ctx.tenant,
                        ctx.subject,
                        ctx.conversation,
                        reference.name,
                        reference.media_type,
                        reference.size_bytes,
                        reference.truncated
                    ],
                    |r| {
                        if let Some(text) = r.get(0)? {
                            Ok(Attachment::Text {
                                name: reference.name.clone(),
                                text,
                                truncated: reference.truncated,
                            })
                        } else {
                            Ok(Attachment::Image {
                                name: reference.name.clone(),
                                media_type: reference.media_type.clone(),
                                bytes: r.get(1)?,
                            })
                        }
                    },
                )
                .optional()?
                .ok_or_else(|| MISSING.into())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_require_the_original_tenant_subject_and_conversation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = crate::chat::context(&Uuid::new_v4().to_string())?;
        let reference = stage_bytes(
            root.path(),
            &ctx.conversation,
            "scope.txt",
            b"private attachment",
        )?;
        let ids = std::slice::from_ref(&reference.id);
        let owned = grants(root.path(), &ctx, ids)?;
        assert_eq!(
            references(&owned)?.as_slice(),
            std::slice::from_ref(&reference)
        );
        for other in [
            TaskContext {
                tenant: "other-tenant".into(),
                ..ctx.clone()
            },
            TaskContext {
                subject: "other-subject".into(),
                ..ctx.clone()
            },
            crate::chat::context(&Uuid::new_v4().to_string())?,
        ] {
            assert!(grants(root.path(), &other, ids).is_err());
            assert!(read(root.path(), &other, std::slice::from_ref(&reference)).is_err());
        }
        Ok(())
    }
}
