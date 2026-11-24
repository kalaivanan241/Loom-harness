//! The site's LLM provider plugin (`llm.provider.<name>`, such as DeepInfra
//! or OpenRouter) as the assistant's model: the same one `ctx.llm` uses.
//! Plugins speak the same message format as the assistant, so a request
//! passes through; blocks the assistant doesn't keep (a model's reasoning)
//! are left out of its answer.

use loom_plugin::llm::SiteModel;
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;

use super::provider::{Block, LlmError, LlmProvider, LlmRequest, LlmResponse, Usage};

/// Shown as the model when the plugin's own setting picks it.
const PLUGIN_MODEL: &str = "plugin";

pub struct PluginProvider {
    site: SiteModel,
    /// Asked of the plugin instead of its own model setting.
    model: Option<String>,
}

impl PluginProvider {
    pub fn new(site: SiteModel, model: Option<String>) -> Self {
        Self { site, model }
    }
}

#[async_trait::async_trait]
impl LlmProvider for PluginProvider {
    fn model(&self) -> &str {
        self.model.as_deref().unwrap_or(PLUGIN_MODEL)
    }

    async fn ready(&self) -> Result<(), String> {
        self.site.provider().await.map(|_| ()).map_err(|e| {
            format!(
                "{}. Install DeepInfra or OpenRouter from Plugins, or set assistant.model in site_config.json to use Anthropic",
                e.message
            )
        })
    }

    async fn send(
        &self,
        req: &LlmRequest,
        text: &UnboundedSender<String>,
    ) -> Result<LlmResponse, LlmError> {
        let request = json!({
            "model": self.model,
            "system": req.system,
            "messages": req.messages,
            "tools": req.tools,
            "maxTokens": req.max_tokens,
        });
        let res = self
            .site
            .complete(request)
            .await
            .map_err(|e| match e.name.as_str() {
                "ServiceUnavailable" => LlmError::NotConfigured(e.message),
                _ => LlmError::Provider(e.message),
            })?;
        let content: Vec<Block> = match &res["content"] {
            Value::Array(blocks) => blocks
                .iter()
                .filter_map(|b| serde_json::from_value(b.clone()).ok())
                .collect(),
            Value::String(t) => vec![Block::Text { text: t.clone() }],
            _ => vec![],
        };
        // The plugin answers all at once: the text goes out as one piece.
        for block in &content {
            if let Block::Text { text: t } = block {
                let _ = text.send(t.clone());
            }
        }
        Ok(LlmResponse {
            content,
            stop_reason: res["stopReason"].as_str().unwrap_or("end_turn").to_string(),
            usage: Usage {
                input_tokens: res["usage"]["inputTokens"].as_u64().unwrap_or(0),
                output_tokens: res["usage"]["outputTokens"].as_u64().unwrap_or(0),
            },
        })
    }
}
