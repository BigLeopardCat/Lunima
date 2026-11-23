use crate::team;
use lunima_core::{ContextEntry, Kernel, Observation, Result, TaskContext};

const UNEXECUTED: &str = "上一版把一条未执行的工具指令显示成了回复。可以重新发送查询。";

fn looks_like_legacy_command(text: &str) -> bool {
    let text = text.trim();
    text.starts_with('<') && text.ends_with('>') && team::is_plugin_decision(text)
}

fn echoed_by_planner(artifact: &str, observations: &[Observation]) -> bool {
    let [.., plan, delivery] = observations else {
        return false;
    };
    plan.action.tool == team::PLAN
        && plan.output.trim() == artifact.trim()
        && delivery.action.tool == team::PUBLISH
        && delivery.output.trim() == artifact.trim()
}

/// Version 0.6.1 could publish a planner envelope as ordinary text. Only replace
/// a verbatim echo proven by its receipts. Loading history never dispatches work.
pub(crate) fn turns(
    kernel: &mut Kernel,
    ctx: &TaskContext,
    through: &str,
    limit: i64,
) -> Result<Vec<ContextEntry>> {
    let mut turns = kernel.history_in_context(ctx, through, limit)?;
    for turn in &mut turns {
        if let Some(text) = turn.artifact.as_deref()
            && turn.grants.iter().any(|grant| grant.tool == team::PLAN)
            && looks_like_legacy_command(text)
        {
            let source = kernel.snapshot_in_context(ctx, &turn.id)?;
            if echoed_by_planner(text, &source.observations) {
                turn.artifact = Some(UNEXECUTED.into());
            }
        }
    }
    Ok(turns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunima_core::{Action, Grant};

    fn receipt(tool: &str, value: &str) -> Observation {
        Observation {
            action: Action {
                tool: tool.into(),
                resource: String::new(),
                input: String::new(),
            },
            output: value.into(),
        }
    }

    #[test]
    fn only_a_proven_planner_echo_is_treated_as_an_unexecuted_command() {
        let leaked =
            r#"<{"action":"use_plugin","plugin":"qq","operation":"inbox.recent","arguments":{}}>"#;
        assert!(looks_like_legacy_command(leaked));
        assert!(!looks_like_legacy_command(&format!("示例：{leaked}")));
        assert!(!looks_like_legacy_command(r#"<{"name":"example"}>"#));
        let output = receipt(team::PUBLISH, leaked);
        assert!(echoed_by_planner(
            leaked,
            &[
                receipt(team::PLAN, &format!("\n{leaked}\n")),
                output.clone()
            ]
        ));
        let example = serde_json::json!({"action":"answer","text":leaked}).to_string();
        assert!(!echoed_by_planner(
            leaked,
            &[receipt(team::PLAN, &example), output.clone()]
        ));
        assert!(!echoed_by_planner(
            leaked,
            &[receipt("plugin.read", leaked), output]
        ));
    }

    #[test]
    fn restored_history_explains_a_legacy_echo_without_rewriting_the_receipt() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let path = workspace.path().join("state.sqlite");
        let mut kernel = Kernel::open(&path)?;
        let ctx = crate::chat::context(&uuid::Uuid::new_v4().to_string())?;
        let grant = Grant {
            tool: team::PLAN.into(),
            resource: "fixture".into(),
        };
        let id = kernel.submit_in_context(&ctx, "legacy", "请查看收件箱", &[grant])?;
        let legacy =
            r#"<{"action":"use_plugin","plugin":"qq","operation":"inbox.recent","arguments":{}}>"#;
        let saved = [
            receipt(team::PLAN, &format!("\n{legacy}")),
            receipt(team::PUBLISH, legacy),
        ];
        rusqlite::Connection::open(&path)?.execute(
            "UPDATE tasks SET state='completed',artifact=?2,observations=?3 WHERE id=?1",
            rusqlite::params![id, legacy, serde_json::to_string(&saved)?],
        )?;
        let view = turns(&mut kernel, &ctx, &id, 32)?;
        assert_eq!(view[0].artifact.as_deref(), Some(UNEXECUTED));
        assert_eq!(
            kernel.snapshot_in_context(&ctx, &id)?.artifact.as_deref(),
            Some(legacy)
        );
        Ok(())
    }
}
