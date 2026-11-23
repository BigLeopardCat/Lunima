#![cfg(feature = "structured-tools")]

use lunima_core::{Action, Grant, Host, Result, ToolDefinition, ToolEffect, ToolRegistry};
use serde_json::json;
use std::sync::Arc;

struct Provider;
impl Host for Provider {
    fn supports(&self, action: &Action) -> bool {
        action.resource == "fixture"
    }
    fn execute(&self, _: &str, _: &Action) -> Result<String> {
        Ok("receipt".into())
    }
}

#[test]
fn unrelated_providers_publish_and_validate_the_model_visible_shape() -> Result<()> {
    let mut tools = ToolRegistry::new();
    for (name, member, leaf, effect) in [
        ("catalog.read", "filter", "direction", ToolEffect::Read),
        ("device.label", "body", "content", ToolEffect::Write),
    ] {
        let schema = json!({"type":"object","required":[member],"properties":{
            member:{"type":"object","required":[leaf],"properties":{leaf:{"type":"string"}}}
        }});
        tools.register_structured(
            name,
            Arc::new(Provider),
            ToolDefinition {
                description: name.into(),
                input_schema: schema.clone(),
                effect,
                receipt: "The provider confirms the selected scope.".into(),
            },
        )?;
        let grant = Grant {
            tool: name.into(),
            resource: "fixture".into(),
        };
        assert_eq!(tools.tool_definition(&grant).unwrap().input_schema, schema);
        let action = Action {
            tool: name.into(),
            resource: grant.resource.clone(),
            input: json!({member:{}}).to_string(),
        };
        assert_eq!(
            tools.validate_input(&action)[0].path,
            format!("/{member}/{leaf}")
        );
        assert!(
            tools
                .validate_input(&Action {
                    input: json!({member:{leaf:"ok"}}).to_string(),
                    ..action
                })
                .is_empty()
        );
        assert!(
            tools
                .tool_definition(&Grant {
                    resource: "retired".into(),
                    ..grant
                })
                .is_none()
        );
    }
    Ok(())
}
