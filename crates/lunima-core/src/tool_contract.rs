//! Portable model-facing operation metadata. Authority and receipt lookup remain host contracts.
use crate::Grant;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolEffect {
    Read,
    Write,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ToolDefinition {
    pub description: String,
    pub input_schema: Value,
    pub effect: ToolEffect,
    /// What a successful return proves, including which records a read covers.
    pub receipt: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GrantedTool {
    #[serde(flatten)]
    pub grant: Grant,
    #[serde(flatten)]
    pub definition: ToolDefinition,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FieldIssue {
    /// JSON Pointer in the proposed arguments. An empty pointer denotes the root.
    pub path: String,
    pub expected: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ToolFeedback {
    pub tool: String,
    pub resource: String,
    pub attempt: i64,
    pub issues: Vec<FieldIssue>,
}

#[cfg(feature = "structured-tools")]
pub struct CompiledTool {
    pub(crate) definition: ToolDefinition,
    validator: jsonschema::Validator,
}

#[cfg(feature = "structured-tools")]
impl CompiledTool {
    pub fn new(definition: ToolDefinition) -> crate::Result<Self> {
        if definition.description.trim().is_empty() || definition.receipt.trim().is_empty() {
            return Err("a structured tool needs a description and receipt semantics".into());
        }
        let validator = jsonschema::validator_for(&definition.input_schema)?;
        Ok(Self {
            definition,
            validator,
        })
    }

    pub fn validate(&self, input: &str) -> Vec<FieldIssue> {
        use jsonschema::error::ValidationErrorKind;
        const LIMIT: usize = 8;
        let Ok(value) = serde_json::from_str::<Value>(input) else {
            return vec![FieldIssue {
                path: String::new(),
                expected: "valid JSON".into(),
            }];
        };
        let mut issues = Vec::new();
        for error in self.validator.iter_errors(&value) {
            let path = error.instance_path().to_string();
            let member = |name: &str, expected: &str| FieldIssue {
                path: format!("{path}/{}", name.replace('~', "~0").replace('/', "~1")),
                expected: expected.into(),
            };
            match error.kind() {
                ValidationErrorKind::Required {
                    property: Value::String(name),
                } => {
                    issues.push(member(name, "required field"));
                }
                ValidationErrorKind::AdditionalProperties { unexpected }
                | ValidationErrorKind::UnevaluatedProperties { unexpected } => {
                    issues.extend(
                        unexpected
                            .iter()
                            .take(LIMIT - issues.len())
                            .map(|name| member(name, "field is not allowed")),
                    );
                }
                _ => issues.push(FieldIssue {
                    path,
                    expected: error.masked().to_string(),
                }),
            }
            if issues.len() == LIMIT {
                break;
            }
        }
        issues
    }
}
