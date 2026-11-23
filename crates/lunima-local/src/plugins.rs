//! Model-visible capabilities installed by the desktop host for its workspace owner.
use crate::chat::Rejected;
use lunima_core::{
    Action, ApprovalRule, Decision, Grant, Kernel, Reconciliation, Result, Snapshot, TaskContext,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) const READ: &str = "plugin.read";
pub(crate) const WRITE: &str = "plugin.write";
pub use lunima_core::{ToolDefinition, ToolEffect};

#[derive(Debug)]
pub(crate) struct InvalidArguments(pub Vec<lunima_core::FieldIssue>);
impl std::fmt::Display for InvalidArguments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("plugin arguments do not match the operation definition")
    }
}
impl std::error::Error for InvalidArguments {}

/// The host classifies each operation and rechecks the captured configuration revision at dispatch.
/// Descriptions, receipts, and errors can reach the model. Keep credentials in the plugin.
pub trait WorkspacePlugin: Send + Sync {
    fn id(&self) -> &'static str;
    /// Report an opaque, non-secret revision that changes when an installation or its grants change.
    fn active_revision(&self) -> Result<Option<String>>;
    fn operations(&self) -> Vec<&'static str>;
    fn describe(&self, operation: &str) -> Result<Value>;
    fn definition(&self, _operation: &str) -> Option<ToolDefinition> {
        None
    }
    fn is_write(&self, operation: &str, arguments: &Value) -> Result<bool>;
    /// Use the stable Core operation ID for provider-side idempotency or correlation.
    /// Return a Rejected error only when no external effect can have occurred.
    fn execute(
        &self,
        revision: &str,
        operation_id: &str,
        operation: &str,
        arguments: Value,
    ) -> Result<String>;
    /// Inspect a write with a missing receipt using its original operation ID and arguments.
    /// This check must leave the provider state untouched.
    fn reconcile(
        &self,
        _revision: &str,
        _operation_id: &str,
        _operation: &str,
        _arguments: &Value,
    ) -> Result<Reconciliation> {
        Ok(Reconciliation::Unknown(
            "插件尚未取得平台回执，请核实原操作。".into(),
        ))
    }
}

#[derive(Default)]
pub(crate) struct WorkspacePlugins(BTreeMap<&'static str, Arc<dyn WorkspacePlugin>>);

impl WorkspacePlugins {
    pub(crate) fn new(plugins: Vec<Arc<dyn WorkspacePlugin>>) -> Result<Self> {
        let mut registered = BTreeMap::new();
        for plugin in plugins {
            let id = plugin.id();
            if registered.insert(id, plugin).is_some() {
                return Err(format!("duplicate workspace plugin ID: {id}").into());
            }
        }
        Ok(Self(registered))
    }

    fn installed(&self, id: &str) -> Option<&dyn WorkspacePlugin> {
        self.0.get(id).map(Arc::as_ref)
    }
}

#[derive(Serialize, Deserialize)]
struct Binding {
    plugin: String,
    revision: String,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Invocation {
    operation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<Value>,
}

pub(crate) fn diagnostic_action(plugins: &WorkspacePlugins, action: &Action) -> &'static str {
    let fallback = if action.tool == WRITE { WRITE } else { READ };
    let Ok(binding) = serde_json::from_str::<Binding>(&action.resource) else {
        return fallback;
    };
    let Ok(invocation) = serde_json::from_str::<Invocation>(&action.input) else {
        return fallback;
    };
    if invocation.arguments.is_none() {
        return "plugin.describe";
    }
    plugins
        .installed(&binding.plugin)
        .and_then(|plugin| {
            plugin
                .operations()
                .into_iter()
                .find(|registered| *registered == invocation.operation)
        })
        .unwrap_or(fallback)
}

pub(crate) fn grant_enabled(
    kernel: &mut Kernel,
    ctx: &TaskContext,
    plugins: &WorkspacePlugins,
    grants: &mut Vec<Grant>,
) -> Result<()> {
    let mut enabled = Vec::new();
    for plugin in plugins.0.values() {
        if let Some(revision) = plugin.active_revision()? {
            let resource = serde_json::to_string(&Binding {
                plugin: plugin.id().into(),
                revision,
            })?;
            for tool in [READ, WRITE] {
                enabled.push(Grant {
                    tool: tool.into(),
                    resource: resource.clone(),
                });
            }
        }
    }
    if !enabled.is_empty() {
        let mut policy = kernel.approval_policy(ctx)?;
        let rule = ApprovalRule {
            tool: WRITE.into(),
            resource: None,
        };
        if !policy.rules.contains(&rule) {
            policy.rules.push(rule);
            kernel.set_approval_policy(ctx, &policy.rules, policy.revision)?;
        }
        grants.extend(enabled);
    }
    Ok(())
}

pub(crate) fn catalog(task: &Snapshot, plugins: &WorkspacePlugins) -> Result<Value> {
    let mut catalog = serde_json::Map::new();
    for grant in task.grants.iter().filter(|g| g.tool == READ) {
        let binding: Binding = serde_json::from_str(&grant.resource)?;
        if let Some(plugin) = plugins.installed(&binding.plugin) {
            catalog.insert(binding.plugin, json!(plugin.operations()));
        }
    }
    Ok(Value::Object(catalog))
}

pub(crate) fn propose(
    task: &Snapshot,
    plugins: &WorkspacePlugins,
    id: &str,
    operation: String,
    arguments: Option<Value>,
) -> Result<Decision> {
    if !task.grants.iter().any(|grant| {
        grant.tool == READ
            && serde_json::from_str::<Binding>(&grant.resource)
                .is_ok_and(|binding| binding.plugin == id)
    }) {
        return Err("本轮未授权使用该插件。".into());
    }
    let plugin = plugins
        .installed(id)
        .ok_or_else(|| Rejected("工作区未安装此插件。".into()))?;
    if !plugin.operations().contains(&operation.as_str()) {
        return Err("插件未注册此操作。".into());
    }
    if let (Some(value), Some(definition)) = (&arguments, plugin.definition(&operation)) {
        let issues = lunima_core::CompiledTool::new(definition)?.validate(&value.to_string());
        if !issues.is_empty() {
            return Err(InvalidArguments(issues).into());
        }
    }
    let tool = match &arguments {
        Some(value) if plugin.is_write(&operation, value)? => WRITE,
        Some(_) => READ,
        None => {
            plugin.describe(&operation)?;
            READ
        }
    };
    let grant = task
        .grants
        .iter()
        .find(|g| {
            g.tool == tool
                && serde_json::from_str::<Binding>(&g.resource).is_ok_and(|b| b.plugin == id)
        })
        .ok_or("本轮未授权使用该插件。")?;
    let invocation = Invocation {
        operation,
        arguments,
    };
    if task.observations.iter().any(|obs| {
        obs.action.tool == tool
            && obs.action.resource == grant.resource
            && serde_json::from_str::<Invocation>(&obs.action.input)
                .is_ok_and(|previous| previous == invocation)
    }) {
        return Err("此操作已有成功回执，请勿重复执行。".into());
    }
    Ok(Decision::Act(Action {
        tool: tool.into(),
        resource: grant.resource.clone(),
        input: serde_json::to_string(&invocation)?,
    }))
}

pub(crate) fn execute(
    plugins: &WorkspacePlugins,
    operation_id: &str,
    action: &Action,
) -> Result<String> {
    let binding: Binding = serde_json::from_str(&action.resource)?;
    let input: Invocation = serde_json::from_str(&action.input)?;
    let plugin = plugins
        .installed(&binding.plugin)
        .ok_or_else(|| Rejected("工作区未安装此插件。".into()))?;
    if plugin.active_revision()?.as_deref() != Some(&binding.revision) {
        return Err(Rejected("插件配置或授权已变更，请重新发起操作。".into()).into());
    }
    let Some(arguments) = input.arguments else {
        let mut description = plugin.describe(&input.operation)?;
        if let Some(definition) = plugin.definition(&input.operation) {
            description["contract"] = serde_json::to_value(definition)?;
        }
        return Ok(description.to_string());
    };
    let write = plugin
        .is_write(&input.operation, &arguments)
        .map_err(|e| Rejected(e.to_string()))?;
    if write != (action.tool == WRITE) {
        return Err(Rejected("操作与本轮授权不符。".into()).into());
    }
    plugin.execute(&binding.revision, operation_id, &input.operation, arguments)
}

pub(crate) fn reconcile(
    plugins: &WorkspacePlugins,
    operation_id: &str,
    action: &Action,
) -> Result<Reconciliation> {
    let binding: Binding = serde_json::from_str(&action.resource)?;
    let input: Invocation = serde_json::from_str(&action.input)?;
    if let (Some(plugin), Some(arguments)) = (plugins.installed(&binding.plugin), input.arguments)
        && plugin.active_revision()?.as_deref() == Some(&binding.revision)
    {
        return plugin.reconcile(
            &binding.revision,
            operation_id,
            &input.operation,
            &arguments,
        );
    }
    Ok(Reconciliation::Unknown(
        "插件配置或授权已变更，无法核实原操作。".into(),
    ))
}
