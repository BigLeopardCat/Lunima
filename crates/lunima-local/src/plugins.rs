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
pub(crate) const PREAUTHORIZED_WRITE: &str = "plugin.write.preauthorized";
const PLANNER_DESCRIPTION_BYTES: usize = 4_096;
/// Maximum Unicode characters of a single tool receipt shown on a desktop planning turn.
pub const MAX_PLANNER_RECEIPT_CHARS: usize = 4_000;
pub use lunima_core::{ToolDefinition, ToolEffect};

/// Operations and effects enabled by one captured host grant.
pub struct OperationAccess {
    pub operations: Vec<&'static str>,
    pub read_only: bool,
}

pub(crate) fn is_plugin_tool(tool: &str) -> bool {
    matches!(tool, READ | WRITE | PREAUTHORIZED_WRITE)
}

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
    fn revision_for_context(&self, _context: &TaskContext) -> Result<Option<String>> {
        self.active_revision()
    }
    fn revision_is_active(&self, revision: &str) -> Result<bool> {
        Ok(self.active_revision()?.as_deref() == Some(revision))
    }
    fn operations(&self) -> Vec<&'static str>;
    /// Omit write capabilities entirely for providers offering only reads.
    fn read_only(&self) -> bool {
        false
    }
    fn access_for_revision(&self, _revision: &str) -> Result<OperationAccess> {
        Ok(OperationAccess {
            operations: self.operations(),
            read_only: self.read_only(),
        })
    }
    /// Common reads whose static descriptions help the model act in its first decision.
    /// Descriptions are subject to a shared context budget and must contain no account data.
    fn preloaded_reads(&self) -> &'static [&'static str] {
        &[]
    }
    /// Reads whose results the host permits a delegated task to share with its
    /// requesting conversation. Ordinary account and conversation reads stay private.
    fn consultation_reads(&self) -> &'static [&'static str] {
        &[]
    }
    /// A host-rendered public draft uses the owner's selected model and returns text without sending.
    fn public_draft_operation(&self) -> Option<&'static str> {
        None
    }
    fn describe(&self, operation: &str) -> Result<Value>;
    fn definition(&self, _operation: &str) -> Option<ToolDefinition> {
        None
    }
    fn is_write(&self, operation: &str, arguments: &Value) -> Result<bool>;
    /// Return true only for a write covered by existing workspace consent for this target.
    /// The host checks again at dispatch. All other writes go through individual review.
    fn preauthorizes_write(&self, _operation: &str, _arguments: &Value) -> Result<bool> {
        Ok(false)
    }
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
    /// A read can incur a provider charge even if the caller lost its result.
    fn reconcile_read(&self, _operation: &str) -> Reconciliation {
        Reconciliation::SafeToRetry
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    consultation: bool,
}

impl Binding {
    fn access(&self, plugin: &dyn WorkspacePlugin) -> Result<OperationAccess> {
        let mut access = plugin.access_for_revision(&self.revision)?;
        if self.consultation {
            access
                .operations
                .retain(|op| plugin.consultation_reads().contains(op));
            access.read_only = true;
        }
        Ok(access)
    }
}

pub(crate) fn consultation_grants(
    ctx: &TaskContext,
    plugins: &WorkspacePlugins,
) -> Result<Vec<Grant>> {
    let mut grants = Vec::new();
    for plugin in plugins
        .0
        .values()
        .filter(|p| !p.consultation_reads().is_empty())
    {
        if let Some(revision) = plugin.revision_for_context(ctx)? {
            let binding = Binding {
                plugin: plugin.id().into(),
                revision,
                consultation: true,
            };
            if !binding.access(plugin.as_ref())?.operations.is_empty() {
                grants.push(Grant {
                    tool: READ.into(),
                    resource: serde_json::to_string(&binding)?,
                });
            }
        }
    }
    Ok(grants)
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Invocation {
    operation: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    public_draft: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<Value>,
}

pub(crate) fn diagnostic_action(plugins: &WorkspacePlugins, action: &Action) -> &'static str {
    let fallback = if action.tool == READ { READ } else { WRITE };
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
        if let Some(revision) = plugin.revision_for_context(ctx)? {
            let access = plugin.access_for_revision(&revision)?;
            if access.operations.is_empty() {
                continue;
            }
            let resource = serde_json::to_string(&Binding {
                plugin: plugin.id().into(),
                revision,
                consultation: false,
            })?;
            let tools: &[&str] = if access.read_only {
                &[READ]
            } else {
                &[READ, WRITE, PREAUTHORIZED_WRITE]
            };
            for &tool in tools {
                enabled.push(Grant {
                    tool: tool.into(),
                    resource: resource.clone(),
                });
            }
        }
    }
    if enabled.iter().any(|grant| grant.tool == WRITE) {
        let mut policy = kernel.approval_policy(ctx)?;
        let rule = ApprovalRule {
            tool: WRITE.into(),
            resource: None,
        };
        if !policy.rules.contains(&rule) {
            policy.rules.push(rule);
            kernel.set_approval_policy(ctx, &policy.rules, policy.revision)?;
        }
    }
    grants.extend(enabled);
    Ok(())
}

pub(crate) fn catalog(task: &Snapshot, plugins: &WorkspacePlugins) -> Result<Value> {
    let mut catalog = serde_json::Map::new();
    for grant in task.grants.iter().filter(|g| g.tool == READ) {
        let binding: Binding = serde_json::from_str(&grant.resource)?;
        if let Some(plugin) = plugins.installed(&binding.plugin) {
            let access = binding.access(plugin)?;
            if !access.operations.is_empty() {
                catalog.insert(binding.plugin, json!(access.operations));
            }
        }
    }
    Ok(Value::Object(catalog))
}

/// Enrich the model request without changing the persisted planning action used to match receipts.
pub(crate) fn planner_input(
    input: String,
    grants: &[Grant],
    plugins: &WorkspacePlugins,
) -> Result<String> {
    let mut descriptions = serde_json::Map::new();
    let mut remaining = PLANNER_DESCRIPTION_BYTES - 2;
    for grant in grants.iter().filter(|grant| grant.tool == READ) {
        let binding: Binding = serde_json::from_str(&grant.resource)?;
        let Some(plugin) = plugins.installed(&binding.plugin) else {
            continue;
        };
        let names = if binding.consultation {
            plugin.consultation_reads()
        } else {
            plugin.preloaded_reads()
        };
        if names.is_empty() {
            continue;
        }
        let registered = binding.access(plugin)?.operations;
        let mut reads = serde_json::Map::new();
        for &name in names.iter().filter(|name| registered.contains(name)) {
            let Ok(description) = plugin.describe(name) else {
                continue;
            };
            // Count serialized keys with each description, including structural overhead.
            let bytes = serde_json::to_vec(&(&binding.plugin, name, &description))?.len() + 1;
            if bytes <= remaining {
                remaining -= bytes;
                reads.insert(name.to_owned(), description);
            }
        }
        if !reads.is_empty() {
            descriptions.insert(binding.plugin, Value::Object(reads));
        }
    }
    if descriptions.is_empty() {
        return Ok(input);
    }
    let mut state: Value = serde_json::from_str(&input)?;
    if let Some(guide) = state["plugin_guide"].as_str() {
        state["plugin_guide"] = json!(format!(
            "{guide} plugin_descriptions 已提供部分只读操作的参数。已有所需说明时直接用 use_plugin，参数全可省略时传 {{}}。"
        ));
    }
    state["plugin_descriptions"] = Value::Object(descriptions);
    Ok(serde_json::to_string(&state)?)
}

pub(crate) fn propose(
    task: &Snapshot,
    plugins: &WorkspacePlugins,
    id: &str,
    operation: String,
    arguments: Option<Value>,
) -> Result<Decision> {
    let read = task
        .grants
        .iter()
        .find(|grant| {
            grant.tool == READ
                && serde_json::from_str::<Binding>(&grant.resource)
                    .is_ok_and(|binding| binding.plugin == id)
        })
        .ok_or("本轮未授权使用该插件。")?;
    let plugin = plugins
        .installed(id)
        .ok_or_else(|| Rejected("工作区未安装此插件。".into()))?;
    let binding: Binding = serde_json::from_str(&read.resource)?;
    let access = binding.access(plugin)?;
    if !access.operations.contains(&operation.as_str()) {
        return Err("此操作不在本轮插件授权范围内。".into());
    }
    if let (Some(value), Some(definition)) = (&arguments, plugin.definition(&operation)) {
        let issues = lunima_core::CompiledTool::new(definition)?.validate(&value.to_string());
        if !issues.is_empty() {
            return Err(InvalidArguments(issues).into());
        }
    }
    let tool = match &arguments {
        Some(value) if plugin.is_write(&operation, value)? => {
            if access.read_only {
                return Err("此插件授权仅读取。".into());
            }
            // Tasks persisted before this grant existed retain their original approval boundary.
            if task
                .grants
                .iter()
                .any(|g| g.tool == PREAUTHORIZED_WRITE && g.resource == read.resource)
                && plugin.preauthorizes_write(&operation, value)?
            {
                PREAUTHORIZED_WRITE
            } else {
                WRITE
            }
        }
        Some(_) => READ,
        None => {
            plugin.describe(&operation)?;
            READ
        }
    };
    let grant = task
        .grants
        .iter()
        .find(|g| g.tool == tool && g.resource == read.resource)
        .ok_or("本轮未授权使用该插件。")?;
    let invocation = Invocation {
        public_draft: arguments.is_some() && plugin.public_draft_operation() == Some(&operation),
        operation,
        arguments,
    };
    if task.observations.iter().any(|obs| {
        is_plugin_tool(&obs.action.tool)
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
    context: &TaskContext,
    operation_id: &str,
    action: &Action,
    draft: impl FnOnce(&str, &str, &str) -> Result<String>,
) -> Result<String> {
    let binding: Binding = serde_json::from_str(&action.resource)?;
    let input: Invocation = serde_json::from_str(&action.input)?;
    let plugin = plugins
        .installed(&binding.plugin)
        .ok_or_else(|| Rejected("工作区未安装此插件。".into()))?;
    if plugin.revision_for_context(context)?.as_deref() != Some(&binding.revision) {
        return Err(Rejected("插件配置或授权已变更，请重新发起操作。".into()).into());
    }
    let access = binding.access(plugin)?;
    if !access.operations.contains(&input.operation.as_str()) {
        return Err(Rejected("此操作不在本轮插件授权范围内。".into()).into());
    }
    let Some(arguments) = input.arguments else {
        if action.tool != READ {
            return Err(Rejected("操作与本轮授权不符。".into()).into());
        }
        let mut description = plugin.describe(&input.operation)?;
        if let Some(definition) = plugin.definition(&input.operation) {
            description["contract"] = serde_json::to_value(definition)?;
        }
        return Ok(description.to_string());
    };
    let write = plugin
        .is_write(&input.operation, &arguments)
        .map_err(|e| Rejected(e.to_string()))?;
    let allowed = (!write || !access.read_only)
        && match action.tool.as_str() {
            READ => !write,
            WRITE => write,
            PREAUTHORIZED_WRITE if write => plugin
                .preauthorizes_write(&input.operation, &arguments)
                .map_err(|error| Rejected(error.to_string()))?,
            _ => false,
        };
    if !allowed {
        return Err(Rejected("操作与本轮授权不符。".into()).into());
    }
    if input.public_draft {
        if plugin.public_draft_operation() != Some(&input.operation) || action.tool != READ {
            return Err(Rejected("插件拟稿操作已变更。".into()).into());
        }
        let brief = arguments["brief"].as_str().ok_or("缺少公开草稿要求。")?;
        return draft(plugin.id(), &binding.revision, brief);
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
    if action.tool == READ {
        return Ok(if input.public_draft {
            Reconciliation::Unknown("尚未取得草稿模型的回执，请核对服务商调用记录。".into())
        } else if input.arguments.is_some() {
            plugins
                .installed(&binding.plugin)
                .map_or(Reconciliation::SafeToRetry, |plugin| {
                    plugin.reconcile_read(&input.operation)
                })
        } else {
            Reconciliation::SafeToRetry
        });
    }
    if let (Some(plugin), Some(arguments)) = (plugins.installed(&binding.plugin), input.arguments)
        && plugin.revision_is_active(&binding.revision)?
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_public_model_draft_is_not_replayed_after_plugin_removal() -> Result<()> {
        let plugins = WorkspacePlugins::default();
        let mut action = Action {
            tool: READ.into(),
            resource: json!({"plugin":"channel","revision":"old"}).to_string(),
            input: json!({"operation":"message.compose","public_draft":true,"arguments":{"brief":"hello"}}).to_string(),
        };
        assert!(matches!(
            reconcile(&plugins, "original", &action)?,
            Reconciliation::Unknown(_)
        ));
        action.input = json!({"operation":"inbox.recent","arguments":{}}).to_string();
        assert!(matches!(
            reconcile(&plugins, "read", &action)?,
            Reconciliation::SafeToRetry
        ));
        Ok(())
    }
}
