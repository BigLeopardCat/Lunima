use super::{
    Kernel, context,
    storage::{Db, params},
};
use crate::{
    CommandError, Grant, MemoryChange, MemoryEntry, Result, TaskContext, memory::valid_key,
};
use sha2::{Digest, Sha256};

fn validate(ctx: &TaskContext, topic: &str, key: &str) -> Result<()> {
    if [
        ctx.tenant.as_str(),
        &ctx.subject,
        &ctx.agent,
        &ctx.conversation,
    ]
    .iter()
    .any(|s| s.trim().is_empty() || s.contains('\0'))
        || !valid_key(topic)
        || !valid_key(key)
    {
        return Err("invalid agent memory scope or key".into());
    }
    Ok(())
}

impl Kernel {
    /// Persist a user-confirmed fact, correction or deletion. The host authenticates the user.
    /// A command ID belongs to a single memory key. Replays return its original revision.
    pub fn change_memory(
        &mut self,
        ctx: &TaskContext,
        command: &str,
        change: &MemoryChange,
    ) -> Result<i64> {
        validate(ctx, &change.topic, &change.key)?;
        if !valid_key(command)
            || change.expected_revision < 0
            || change
                .value
                .as_ref()
                .is_some_and(|v| v.trim().is_empty() || v.len() > 2048 || v.contains('\0'))
        {
            return Err("invalid memory change".into());
        }
        let entry = serde_json::to_string(&(
            "memory",
            &ctx.tenant,
            &ctx.subject,
            &ctx.agent,
            &change.topic,
            &change.key,
        ))?;
        let fingerprint = format!("{:x}", Sha256::digest(serde_json::to_vec(&(ctx, change))?));
        let tx = self.db.write(None, Some(&entry))?;
        if context::get(&tx, &change.source_task)?.as_ref() != Some(ctx) || tx.exists(
            "SELECT 1 FROM agent_requests WHERE child=?1 UNION ALL SELECT 1 FROM follow_ups WHERE task=?1
             UNION ALL SELECT 1 FROM deliveries WHERE executor=?1 AND task<>?1 LIMIT 1",
            params![change.source_task])? {
            return Err(CommandError::NotFound.into());
        }
        if let Some((prior, revision)) = tx.optional(
            "SELECT fingerprint,revision FROM memory_receipts WHERE entry=?1 AND command=?2",
            params![entry, command],
            |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
        )? {
            return if prior == fingerprint {
                Ok(revision)
            } else {
                Err(CommandError::Conflict(
                    "memory command already used with different content".into(),
                )
                .into())
            };
        }
        let current = revision(&tx, ctx, &change.topic, &change.key)?;
        if current != change.expected_revision {
            return Err(CommandError::Conflict(format!(
                "memory revision conflict: current {current}"
            ))
            .into());
        }
        if change.value.is_none() && current == 0 {
            return Err(CommandError::NotFound.into());
        }
        let next = current.checked_add(1).ok_or("memory revision exhausted")?;
        tx.execute("INSERT INTO agent_memories(tenant,subject,agent,topic,name,revision,value,source_conversation,source_task)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(tenant,subject,agent,topic,name) DO UPDATE SET
            revision=excluded.revision,value=excluded.value,source_conversation=excluded.source_conversation,source_task=excluded.source_task",
            params![ctx.tenant, ctx.subject, ctx.agent, change.topic, change.key, next, change.value, ctx.conversation, change.source_task])?;
        tx.execute(
            "INSERT INTO memory_receipts(entry,command,fingerprint,revision) VALUES(?1,?2,?3,?4)",
            params![entry, command, fingerprint, next],
        )?;
        tx.commit()?;
        Ok(next)
    }

    /// Also returns the revision of a deleted key so stale clients cannot recreate it.
    pub fn memory_revision(&self, ctx: &TaskContext, topic: &str, key: &str) -> Result<i64> {
        validate(ctx, topic, key)?;
        revision(&self.db, ctx, topic, key)
    }

    /// Page current entries alphabetically by key. The cursor is the last key returned.
    pub fn memories_in_topic(
        &self,
        ctx: &TaskContext,
        topic: &str,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<MemoryEntry>> {
        if !valid_key(topic) {
            return Err("invalid memory topic".into());
        }
        read_topic(
            &self.db,
            ctx,
            topic,
            after.unwrap_or_default(),
            limit.clamp(1, 100),
        )
    }
}

fn revision(db: &Db, ctx: &TaskContext, topic: &str, key: &str) -> Result<i64> {
    Ok(db.optional("SELECT revision FROM agent_memories WHERE tenant=?1 AND subject=?2 AND agent=?3 AND topic=?4 AND name=?5",
        params![ctx.tenant,ctx.subject,ctx.agent,topic,key], |r| r.get(0))?.unwrap_or(0))
}

fn read_topic(
    db: &Db,
    ctx: &TaskContext,
    topic: &str,
    after: &str,
    limit: i64,
) -> Result<Vec<MemoryEntry>> {
    db.all("SELECT name,value,revision,source_conversation,source_task FROM agent_memories
        WHERE tenant=?1 AND subject=?2 AND agent=?3 AND topic=?4 AND name>?5 AND value IS NOT NULL ORDER BY name LIMIT ?6",
        params![ctx.tenant,ctx.subject,ctx.agent,topic,after,limit], |r| Ok(MemoryEntry {
            topic: topic.into(), key:r.get(0)?, value:r.get(1)?, revision:r.get(2)?,
            source_conversation:r.get(3)?, source_task:r.get(4)?,
        }))
}

pub(super) fn for_task(db: &Db, ctx: &TaskContext, grants: &[Grant]) -> Result<Vec<MemoryEntry>> {
    const LIMIT: usize = 16;
    let mut entries = Vec::new();
    let mut topics = std::collections::HashSet::new();
    for grant in grants.iter().filter(|g| g.tool == "memory.recall") {
        if topics.insert(&grant.resource) && valid_key(&grant.resource) {
            entries.extend(read_topic(
                db,
                ctx,
                &grant.resource,
                "",
                (LIMIT - entries.len()) as i64,
            )?);
        }
        if entries.len() == LIMIT || topics.len() == LIMIT {
            break;
        }
    }
    Ok(entries)
}
