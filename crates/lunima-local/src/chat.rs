use crate::sample::{FixedModel, SampleHost};
use lunima_core::{
    Action, Database, Decision, Grant, Host, Kernel, Model, Reconciliation, Result, Snapshot,
    TaskContext, ToolCall,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};

pub const TOOL: &str = "model.reply";

#[derive(Serialize, Deserialize)]
pub struct Selection {
    pub profile: String,
    pub model: String,
}

impl Selection {
    pub fn grant(&self) -> Result<Grant> {
        if uuid::Uuid::parse_str(&self.profile).is_err()
            || self.model.trim().is_empty()
            || self.model.len() > 256
            || self.model.chars().any(char::is_control)
        {
            return Err("请选择模型。".into());
        }
        Ok(Grant {
            tool: TOOL.into(),
            resource: serde_json::to_string(self)?,
        })
    }
}

#[derive(Serialize)]
pub struct Message {
    pub role: &'static str,
    pub content: String,
}

/// An explicit rejection can be recorded as a failed turn. An interrupted response
/// has an unknown billing/outcome and must not automatically call the provider again.
#[derive(Debug)]
pub struct Rejected(pub String);
impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Rejected {}

pub trait ChatProvider: Send + Sync {
    fn complete(&self, selection: &Selection, messages: &[Message]) -> Result<String>;

    fn complete_in_conversation(
        &self,
        _conversation: &str,
        selection: &Selection,
        messages: &[Message],
    ) -> Result<String> {
        self.complete(selection, messages)
    }
}

pub fn context(conversation: &str) -> Result<TaskContext> {
    let conversation = uuid::Uuid::parse_str(conversation)?.to_string();
    Ok(TaskContext {
        tenant: "lunima-desktop".into(),
        subject: "workspace-owner".into(),
        agent: "Lunima".into(),
        conversation,
    })
}

pub fn is_chat(c: &TaskContext) -> bool {
    c.tenant == "lunima-desktop" && c.subject == "workspace-owner" && c.agent == "Lunima"
}

pub(crate) struct LocalModel;
impl Model for LocalModel {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if !task.context.as_ref().is_some_and(is_chat) {
            return FixedModel.next(task);
        }
        if let Some(answer) = task.observations.last() {
            return Ok(Decision::Complete(answer.output.clone()));
        }
        let grant = task
            .grants
            .iter()
            .find(|g| g.tool == TOOL)
            .ok_or("此委托没有模型授权。")?;
        Ok(Decision::Act(Action {
            tool: TOOL.into(),
            resource: grant.resource.clone(),
            input: task.goal.clone(),
        }))
    }
}

pub(crate) struct LocalTools {
    pub sample: SampleHost,
    pub provider: Option<Arc<dyn ChatProvider>>,
    pub database: Database,
    pub receipts: PathBuf,
}

impl LocalTools {
    fn receipts(&self) -> Result<Connection> {
        let db = Connection::open(&self.receipts)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS replies (operation TEXT PRIMARY KEY, success INTEGER NOT NULL, value TEXT NOT NULL)")?;
        Ok(db)
    }
    fn receipt(&self, operation: &str) -> Result<Option<(bool, String)>> {
        Ok(self
            .receipts()?
            .query_row(
                "SELECT success,value FROM replies WHERE operation=?1",
                [operation],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }
}

impl Host for LocalTools {
    fn execute(&self, operation: &str, action: &Action) -> Result<String> {
        self.sample.execute(operation, action)
    }
    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        if action.tool != TOOL {
            return self.sample.execute_for(call, action);
        }
        let ctx = call
            .context
            .filter(|c| is_chat(c))
            .ok_or("缺少模型对话上下文。")?;
        if let Some((ok, text)) = self.receipt(call.operation)? {
            return if ok {
                Ok(text)
            } else {
                Err(Rejected(text).into())
            };
        }
        let selection: Selection = serde_json::from_str(&action.resource)?;
        let kernel = Kernel::session(&self.database)?;
        let turns = kernel.history_in_context(ctx, call.task, 33)?;
        let mut previous = Vec::new();
        let mut bytes = 0;
        for turn in turns
            .into_iter()
            .rev()
            .filter(|t| t.id != call.task && t.state == "completed")
        {
            if let Some(answer) = turn.artifact {
                bytes += turn.goal.len() + answer.len();
                if bytes > 96_000 {
                    break;
                }
                previous.push((turn.goal, answer));
            }
        }
        let mut messages = Vec::new();
        for (question, answer) in previous.into_iter().rev() {
            messages.push(Message {
                role: "user",
                content: question,
            });
            messages.push(Message {
                role: "assistant",
                content: answer,
            });
        }
        messages.push(Message {
            role: "user",
            content: action.input.clone(),
        });
        let response = match self.provider.as_ref() {
            Some(provider) => {
                provider.complete_in_conversation(&ctx.conversation, &selection, &messages)
            }
            None => Err(Rejected("此执行器尚未配置模型服务。".into()).into()),
        };
        let (ok, text) = match response {
            Ok(text) => (true, text),
            Err(e) if e.is::<Rejected>() => (false, e.to_string()),
            Err(e) => return Err(e),
        };
        self.receipts()?.execute(
            "INSERT INTO replies VALUES(?1,?2,?3)",
            params![call.operation, ok, text],
        )?;
        if ok {
            Ok(text)
        } else {
            Err(Rejected(text).into())
        }
    }
    fn reconcile(&self, operation: &str, action: &Action) -> Result<Reconciliation> {
        if action.tool != TOOL {
            return self.sample.reconcile(operation, action);
        }
        Ok(match self.receipt(operation)? {
            Some((true, text)) => Reconciliation::Applied(text),
            Some((false, _)) => Reconciliation::SafeToRetry,
            None => {
                Reconciliation::Unknown("尚未取得模型响应回执，请核对服务商的调用记录。".into())
            }
        })
    }
}
