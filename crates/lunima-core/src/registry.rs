//! Compose independent tool providers without coupling the kernel to their implementations.
use crate::{Action, FieldIssue, Grant, Host, Reconciliation, Result, ToolCall, ToolDefinition};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
};

type Provider = Arc<dyn Host + Send + Sync>;

/// An immutable runtime host once handed to `Runtime::start`. Registering a provider makes
/// its tool discoverable to the host. Each task still needs a matching resource grant.
#[derive(Clone, Default)]
pub struct ToolRegistry {
    providers: BTreeMap<String, Provider>,
    #[cfg(feature = "structured-tools")]
    definitions: BTreeMap<String, Arc<crate::CompiledTool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one exact identifier. A duplicate never replaces its first provider.
    pub fn register(
        &mut self,
        name: impl Into<String>,
        provider: Arc<dyn Host + Send + Sync>,
    ) -> Result<()> {
        let name = name.into();
        if name.trim().is_empty() || name.trim() != name || name.chars().any(char::is_control) {
            return Err(
                "tool name must be nonempty without surrounding whitespace or control characters"
                    .into(),
            );
        }
        match self.providers.entry(name) {
            Entry::Vacant(entry) => {
                entry.insert(provider);
                Ok(())
            }
            Entry::Occupied(entry) => {
                Err(format!("tool already registered: {}", entry.key()).into())
            }
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.providers.keys().map(String::as_str)
    }

    #[cfg(feature = "structured-tools")]
    pub fn register_structured(
        &mut self,
        name: impl Into<String>,
        provider: Provider,
        definition: ToolDefinition,
    ) -> Result<()> {
        let name = name.into();
        let contract = crate::CompiledTool::new(definition)?;
        self.register(name.clone(), provider)?;
        self.definitions.insert(name, Arc::new(contract));
        Ok(())
    }

    fn provider(&self, action: &Action) -> Result<&Provider> {
        self.providers
            .get(&action.tool)
            .filter(|host| host.supports(action))
            .ok_or_else(|| format!("tool is unavailable: {}", action.tool).into())
    }
}

impl Host for ToolRegistry {
    fn tool_definition(&self, grant: &Grant) -> Option<&ToolDefinition> {
        let provider = self.providers.get(&grant.tool)?;
        #[cfg(feature = "structured-tools")]
        if let Some(contract) = self.definitions.get(&grant.tool) {
            let probe = Action {
                tool: grant.tool.clone(),
                resource: grant.resource.clone(),
                input: String::new(),
            };
            return provider.supports(&probe).then_some(&contract.definition);
        }
        provider.tool_definition(grant)
    }

    fn validate_input(&self, action: &Action) -> Vec<FieldIssue> {
        #[cfg(feature = "structured-tools")]
        if let Some(contract) = self.definitions.get(&action.tool) {
            return contract.validate(&action.input);
        }
        self.providers
            .get(&action.tool)
            .map_or_else(Vec::new, |p| p.validate_input(action))
    }

    fn supports(&self, action: &Action) -> bool {
        self.providers
            .get(&action.tool)
            .is_some_and(|host| host.supports(action))
    }

    fn can_overlap_revision(&self, action: &Action) -> bool {
        self.providers
            .get(&action.tool)
            .is_some_and(|host| host.can_overlap_revision(action))
    }

    fn execute(&self, operation: &str, action: &Action) -> Result<String> {
        self.provider(action)?.execute(operation, action)
    }

    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        self.provider(action)?.execute_for(call, action)
    }

    fn reconcile(&self, operation: &str, action: &Action) -> Result<Reconciliation> {
        match self.providers.get(&action.tool) {
            Some(host) => host.reconcile(operation, action),
            None => Ok(Reconciliation::Unknown(format!(
                "receipt provider is unavailable: {}",
                action.tool
            ))),
        }
    }

    fn reconcile_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<Reconciliation> {
        match self.providers.get(&action.tool) {
            Some(host) => host.reconcile_for(call, action),
            None => Ok(Reconciliation::Unknown(format!(
                "receipt provider is unavailable: {}",
                action.tool
            ))),
        }
    }
}
