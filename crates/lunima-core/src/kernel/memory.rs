use super::{
    Kernel, context,
    storage::{Db, params},
};
use crate::{
    CommandError, Grant, MemoryChange, MemoryEntry, MemoryScope, Result, TaskContext,
    memory::valid_key,
};
use sha2::{Digest, Sha256};

impl MemoryScope {
    fn table(self) -> &'static str {
        match self {
            Self::Subject => "agent_memories",
            Self::Conversation => "conversation_memories",
        }
    }

    // Both stores bind ?1 as text. The subject table has no conversation partition.
    fn partition(self, ctx: &TaskContext) -> (&'static str, Option<&str>) {
        match self {
            Self::Subject => ("?1 IS NULL", None),
            Self::Conversation => ("source_conversation=?1", Some(&ctx.conversation)),
        }
    }
}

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

fn receipt_key(ctx: &TaskContext, scope: MemoryScope, change: &MemoryChange) -> Result<String> {
    // Subject keys must match historical receipt IDs and PostgreSQL advisory locks.
    Ok(match scope {
        MemoryScope::Subject => serde_json::to_string(&(
            "memory",
            &ctx.tenant,
            &ctx.subject,
            &ctx.agent,
            &change.topic,
            &change.key,
        ))?,
        MemoryScope::Conversation => {
            serde_json::to_string(&("conversation_memory", ctx, &change.topic, &change.key))?
        }
    })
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
        self.change_memory_scoped(ctx, MemoryScope::Subject, command, change)
    }

    pub fn change_memory_scoped(
        &mut self,
        ctx: &TaskContext,
        scope: MemoryScope,
        command: &str,
        change: &MemoryChange,
    ) -> Result<i64> {
        self.apply_memory(ctx, scope, command, change, None)
    }

    /// Apply a host-confirmed change from an in-flight operation. A completed command
    /// can be reconciled after cancellation. A new write requires the current task version.
    pub fn change_memory_for_operation(
        &mut self,
        ctx: &TaskContext,
        scope: MemoryScope,
        operation: &str,
        version: i64,
        change: &MemoryChange,
    ) -> Result<i64> {
        self.apply_memory(ctx, scope, operation, change, Some(version))
    }

    /// Look up the receipt for this exact change without introducing a new write.
    pub fn memory_change_receipt(
        &self,
        ctx: &TaskContext,
        scope: MemoryScope,
        command: &str,
        change: &MemoryChange,
    ) -> Result<Option<i64>> {
        let entry = receipt_key(ctx, scope, change)?;
        let fingerprint = format!("{:x}", Sha256::digest(serde_json::to_vec(&(ctx, change))?));
        self.db.optional(
            "SELECT revision FROM memory_receipts WHERE entry=?1 AND command=?2 AND fingerprint=?3",
            params![entry, command, fingerprint],
            |r| r.get(0),
        )
    }

    fn apply_memory(
        &mut self,
        ctx: &TaskContext,
        scope: MemoryScope,
        command: &str,
        change: &MemoryChange,
        operation_version: Option<i64>,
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
        let entry = receipt_key(ctx, scope, change)?;
        let fingerprint = format!("{:x}", Sha256::digest(serde_json::to_vec(&(ctx, change))?));
        let tx = self.db.write(
            operation_version.map(|_| change.source_task.as_str()),
            Some(&entry),
        )?;
        if context::get(&tx, &change.source_task)?.as_ref() != Some(ctx) || tx.exists(
            "SELECT 1 FROM agent_requests WHERE child=?1 UNION ALL SELECT 1 FROM follow_ups WHERE task=?1
             UNION ALL SELECT 1 FROM conversation_messages WHERE turn=?1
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
        if let Some(version) = operation_version
            && !tx.exists(
                "SELECT 1 FROM actions a JOIN tasks t ON a.task=t.id
                WHERE a.operation=?1 AND a.task=?2 AND a.version=?3 AND t.version=a.version
                AND a.output IS NULL AND t.state='running'",
                params![command, change.source_task, version],
            )?
        {
            return Err(
                CommandError::Conflict("memory operation is no longer current".into()).into(),
            );
        }
        let current = revision(&tx, ctx, scope, &change.topic, &change.key)?;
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
        let conflict_key = match scope {
            MemoryScope::Subject => "tenant,subject,agent,topic,name",
            MemoryScope::Conversation => "tenant,subject,agent,source_conversation,topic,name",
        };
        let table = scope.table();
        tx.execute(&format!("INSERT INTO {table}(tenant,subject,agent,topic,name,revision,value,source_conversation,source_task)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT({conflict_key}) DO UPDATE SET
            revision=excluded.revision,value=excluded.value,source_conversation=excluded.source_conversation,source_task=excluded.source_task"),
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
        self.memory_revision_scoped(ctx, MemoryScope::Subject, topic, key)
    }

    pub fn memory_revision_scoped(
        &self,
        ctx: &TaskContext,
        scope: MemoryScope,
        topic: &str,
        key: &str,
    ) -> Result<i64> {
        validate(ctx, topic, key)?;
        revision(&self.db, ctx, scope, topic, key)
    }

    /// Page current entries alphabetically by key. The cursor is the last key returned.
    pub fn memories_in_topic(
        &self,
        ctx: &TaskContext,
        topic: &str,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<MemoryEntry>> {
        self.memories_in_topic_scoped(ctx, MemoryScope::Subject, topic, after, limit)
    }

    pub fn memories_in_topic_scoped(
        &self,
        ctx: &TaskContext,
        scope: MemoryScope,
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
            scope,
            topic,
            after.unwrap_or_default(),
            limit.clamp(1, 100),
        )
    }
}

fn revision(db: &Db, ctx: &TaskContext, scope: MemoryScope, topic: &str, key: &str) -> Result<i64> {
    let (partition, conversation) = scope.partition(ctx);
    let table = scope.table();
    Ok(db.optional(&format!("SELECT revision FROM {table} WHERE {partition} AND tenant=?2 AND subject=?3 AND agent=?4 AND topic=?5 AND name=?6"),
        params![conversation,ctx.tenant,ctx.subject,ctx.agent,topic,key], |r| r.get(0))?.unwrap_or(0))
}

fn read_topic(
    db: &Db,
    ctx: &TaskContext,
    scope: MemoryScope,
    topic: &str,
    after: &str,
    limit: i64,
) -> Result<Vec<MemoryEntry>> {
    let (partition, conversation) = scope.partition(ctx);
    let table = scope.table();
    db.all(&format!("SELECT name,value,revision,source_conversation,source_task FROM {table}
        WHERE {partition} AND tenant=?2 AND subject=?3 AND agent=?4 AND topic=?5 AND name>?6 AND value IS NOT NULL ORDER BY name LIMIT ?7"),
        params![conversation,ctx.tenant,ctx.subject,ctx.agent,topic,after,limit], |r| Ok(MemoryEntry {
            scope, topic: topic.into(), key:r.get(0)?, value:r.get(1)?, revision:r.get(2)?,
            source_conversation:r.get(3)?, source_task:r.get(4)?,
        }))
}

pub(super) fn for_task(db: &Db, ctx: &TaskContext, grants: &[Grant]) -> Result<Vec<MemoryEntry>> {
    const LIMIT: usize = 16;
    let mut entries = Vec::new();
    let mut topics = std::collections::HashSet::new();
    for grant in grants {
        let scope = match grant.tool.as_str() {
            "memory.recall" => MemoryScope::Subject,
            "memory.recall_conversation" => MemoryScope::Conversation,
            _ => continue,
        };
        if valid_key(&grant.resource) && topics.insert((scope, &grant.resource)) {
            entries.extend(read_topic(
                db,
                ctx,
                scope,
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
