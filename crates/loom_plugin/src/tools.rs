//! Plugins' `ctx.ai.tool`s, offered to the in-app assistant and the MCP
//! server next to the built-in tools. A call runs as the person using the
//! assistant, narrowed to the plugin's grant, after its input is checked
//! against the tool's schema.

use std::sync::Arc;

use loom_core::ai::{ToolError, ToolSource, ToolSpec};
use loom_core::context::RequestContext;
use loom_core::doctype::controller::HookRunner;
use serde_json::Value;

use crate::error::PluginError;
use crate::pool::{Invocation, Lane};
use crate::registry::Registry;
use crate::serve::{self, CallEnv, Conn, Phase};

pub struct PluginTools {
    registry: Arc<Registry>,
    hooks: Arc<dyn HookRunner>,
}

impl PluginTools {
    pub fn new(registry: Arc<Registry>, hooks: Arc<dyn HookRunner>) -> Self {
        Self { registry, hooks }
    }
}

#[async_trait::async_trait]
impl ToolSource for PluginTools {
    fn specs(&self) -> Vec<ToolSpec> {
        self.registry
            .tools()
            .into_iter()
            .map(|t| ToolSpec {
                description: format!(
                    "{} (from the {} plugin)",
                    t.description,
                    t.handler.plugin.name()
                ),
                name: t.name,
                input_schema: t.input,
                read_only: t.read_only,
            })
            .collect()
    }

    async fn call(
        &self,
        ctx: &RequestContext,
        name: &str,
        input: Value,
    ) -> Option<Result<Value, ToolError>> {
        let tool = self.registry.tool(name)?;
        let input = if input.is_null() {
            Value::Object(Default::default())
        } else {
            input
        };
        if let Ok(validator) = jsonschema::validator_for(&tool.input) {
            let problems: Vec<String> = validator
                .iter_errors(&input)
                .map(|e| format!("{}: {e}", e.instance_path()))
                .collect();
            if !problems.is_empty() {
                return Some(Err(ToolError::new(
                    "invalid_input",
                    format!(
                        "the input does not match {name}'s schema: {}",
                        problems.join("; ")
                    ),
                )));
            }
        }
        let plugin = tool.handler.plugin.clone();
        let env = CallEnv::new(
            serve::acting_for(ctx, &plugin),
            self.hooks.as_ref(),
            Phase::Free,
            plugin,
            &self.registry,
        );
        let inv = Invocation::new(
            tool.handler.id,
            vec![input],
            Phase::Free.limits(Lane::Interactive),
        );
        let out = serve::invoke(&mut Conn::Pool(ctx.pool()), &env, Lane::Interactive, inv).await;
        Some(out.map_err(|e| match e {
            PluginError::Thrown { name, message, .. } => {
                let code = match name.as_str() {
                    "PermissionDenied" => "permission",
                    "ValidationError" | "TypeError" => "validation",
                    "NotFound" => "not_found",
                    _ => "plugin_error",
                };
                ToolError::new(code, message)
            }
            other => ToolError::new("plugin_error", other.to_string()),
        }))
    }
}
