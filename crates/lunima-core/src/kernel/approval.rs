use super::{
    Kernel, operation_event,
    storage::{Db, Transaction, params},
};
use crate::{
    Action, ApprovalPolicy, ApprovalRule, CommandError, Result, Snapshot, TaskContext, WaitReason,
};
use uuid::Uuid;

fn validate_principal(ctx: &TaskContext) -> Result<()> {
    if [&ctx.tenant, &ctx.subject]
        .iter()
        .any(|part| part.trim().is_empty() || part.contains('\0'))
    {
        return Err("approval policy requires a tenant and subject".into());
    }
    Ok(())
}

fn load(db: &Db, ctx: &TaskContext) -> Result<ApprovalPolicy> {
    let revision = db.optional(
        "SELECT revision FROM approval_policies WHERE tenant=?1 AND subject=?2",
        params![ctx.tenant, ctx.subject],
        |r| r.get(0),
    )?;
    let Some(revision) = revision else {
        return Ok(ApprovalPolicy::default());
    };
    let mut rules = db.all(
        "SELECT tool,NULLIF(resource,'') FROM approval_rules WHERE tenant=?1 AND subject=?2",
        params![ctx.tenant, ctx.subject],
        |r| {
            Ok(ApprovalRule {
                tool: r.get(0)?,
                resource: r.get(1)?,
            })
        },
    )?;
    rules.sort_unstable();
    Ok(ApprovalPolicy { revision, rules })
}

impl Kernel {
    /// Load the current tool confirmation rules for this authenticated tenant and subject.
    pub fn approval_policy(&mut self, ctx: &TaskContext) -> Result<ApprovalPolicy> {
        validate_principal(ctx)?;
        let tx = self.db.read()?;
        let policy = load(&tx, ctx)?;
        tx.commit()?;
        Ok(policy)
    }

    /// Replace the principal's rules using an observed revision. Open requests keep their
    /// original action and revision until reviewed or withdrawn by a task control.
    pub fn set_approval_policy(
        &mut self,
        ctx: &TaskContext,
        rules: &[ApprovalRule],
        expected_revision: i64,
    ) -> Result<ApprovalPolicy> {
        validate_principal(ctx)?;
        let mut rules = rules.to_vec();
        for rule in &rules {
            if rule.tool.is_empty()
                || rule.tool.trim() != rule.tool
                || rule.tool.chars().any(char::is_control)
                || rule
                    .resource
                    .as_ref()
                    .is_some_and(|r| r.is_empty() || r.contains('\0'))
            {
                return Err("approval rules require a tool identifier and either an exact resource or no resource".into());
            }
        }
        rules.sort_unstable();
        rules.dedup();
        let tx = self.db.write(None, None)?;
        tx.lock_approval_policy(ctx, true)?;
        let current = load(&tx, ctx)?;
        if expected_revision != current.revision {
            return Err(CommandError::Conflict(format!(
                "approval policy revision conflict: expected {expected_revision}, current {}",
                current.revision
            ))
            .into());
        }
        if rules == current.rules {
            tx.commit()?;
            return Ok(current);
        }
        let revision = current
            .revision
            .checked_add(1)
            .ok_or("approval policy revision exhausted")?;
        tx.execute(
            "INSERT INTO approval_policies(tenant,subject,revision) VALUES(?1,?2,?3)
            ON CONFLICT(tenant,subject) DO UPDATE SET revision=excluded.revision",
            params![ctx.tenant, ctx.subject, revision],
        )?;
        tx.execute(
            "DELETE FROM approval_rules WHERE tenant=?1 AND subject=?2",
            params![ctx.tenant, ctx.subject],
        )?;
        for rule in &rules {
            tx.execute(
                "INSERT INTO approval_rules(tenant,subject,tool,resource) VALUES(?1,?2,?3,?4)",
                params![
                    ctx.tenant,
                    ctx.subject,
                    rule.tool,
                    rule.resource.as_deref().unwrap_or("")
                ],
            )?;
        }
        tx.commit()?;
        Ok(ApprovalPolicy { revision, rules })
    }
}

/// Called only after checking the version, resource grant and provider. Return the operation ID
/// to dispatch, or hold the task without creating an external operation.
pub(super) fn operation(
    tx: &Transaction<'_>,
    task: &Snapshot,
    action: &Action,
    proposal: &str,
) -> Result<Option<String>> {
    let Some(ctx) = &task.context else {
        return Ok(Some(Uuid::new_v4().to_string()));
    };
    let open: Option<(String, String, String)> = tx.optional(
        "SELECT id,action,state FROM action_approvals WHERE task=?1 AND version=?2
         AND state IN ('pending','approved','declined')",
        params![task.id, task.version],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if let Some((id, saved, state)) = open {
        if saved != proposal || state != "approved" {
            return Err("tool call lacks approval for this exact action".into());
        }
        tx.execute(
            "UPDATE action_approvals SET state='dispatched' WHERE id=?1",
            params![id],
        )?;
        return Ok(Some(id));
    }
    tx.lock_approval_policy(ctx, false)?;
    let revision = tx.optional(
        "SELECT p.revision FROM approval_policies p JOIN approval_rules r USING(tenant,subject)
        WHERE p.tenant=?1 AND p.subject=?2 AND r.tool=?3 AND r.resource IN ('',?4) LIMIT 1",
        params![ctx.tenant, ctx.subject, action.tool, action.resource],
        |r| r.get::<i64>(0),
    )?;
    let Some(revision) = revision else {
        return Ok(Some(Uuid::new_v4().to_string()));
    };
    if task.background_check {
        return Err("private background check requires human approval for this action".into());
    }
    let id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO action_approvals(id,task,version,action,policy_revision,state)
         VALUES(?1,?2,?3,?4,?5,'pending')",
        params![id, task.id, task.version, proposal, revision],
    )?;
    tx.execute(
        "UPDATE tasks SET state='waiting',problem='Waiting for tool approval' WHERE id=?1",
        params![task.id],
    )?;
    let detail = serde_json::json!({
        "request": id,
        "version": task.version,
        "policy_revision": revision,
        "tool": action.tool,
    });
    operation_event(
        tx,
        &task.id,
        "action_approval_requested",
        &detail.to_string(),
        &id,
    )?;
    Ok(None)
}

pub(super) fn wait_reason(db: &Db, task: &Snapshot) -> Result<Option<WaitReason>> {
    db.optional(
        "SELECT id,policy_revision,action,state FROM action_approvals WHERE task=?1 AND version=?2
         AND state IN ('pending','declined')",
        params![task.id, task.version],
        |r| {
            let request = r.get(0)?;
            let policy_revision = r.get(1)?;
            let action = serde_json::from_str(&r.get::<String>(2)?)?;
            Ok(if r.get::<String>(3)? == "pending" {
                WaitReason::ActionApproval {
                    request,
                    policy_revision,
                    action,
                }
            } else {
                WaitReason::ActionDeclined {
                    request,
                    policy_revision,
                    action,
                }
            })
        },
    )
}

pub(super) fn review(
    tx: &Transaction<'_>,
    task: &str,
    version: i64,
    request: &str,
    allow: bool,
) -> Result<&'static str> {
    let decision = if allow { "approved" } else { "declined" };
    let updated = tx.execute(
        "UPDATE action_approvals SET state=?1 WHERE id=?2 AND task=?3 AND version=?4 AND state='pending'",
        params![decision, request, task, version],
    )?;
    if updated != 1 {
        return Err(CommandError::Conflict("no matching pending tool approval".into()).into());
    }
    let (state, problem) = if allow {
        ("running", None)
    } else {
        (
            "waiting",
            Some("Tool action declined; steer or cancel the task"),
        )
    };
    tx.execute(
        "UPDATE tasks SET state=?1,problem=?2 WHERE id=?3",
        params![state, problem, task],
    )?;
    Ok(state)
}

pub(super) fn withdraw(tx: &Transaction<'_>, task: &str, version: i64) -> Result<bool> {
    let updated = tx.execute(
        "UPDATE action_approvals SET state='withdrawn' WHERE task=?1 AND version=?2
         AND state IN ('pending','approved','declined')",
        params![task, version],
    )?;
    Ok(updated > 0)
}
