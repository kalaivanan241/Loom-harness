//! The in-app assistant: an agent loop that calls a language model with the
//! Loom tools (`loom_core::ai`) and records every session.

pub mod agent;
pub mod anthropic;
pub mod plugin;
pub mod provider;
pub mod studio;

use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use provider::{
    Block, LlmProvider, LlmRequest, LlmResponse, Message, ReplayProvider, Role, Usage,
};

/// The system prompt, versioned. Changing the prompt means adding a new
/// file and bumping the version so sessions record which prompt they used.
pub const PROMPT_VERSION: &str = "v2";
pub const SYSTEM_PROMPT: &str = include_str!("../../prompts/system_v2.md");

/// Per-session limits.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SessionLimits {
    /// Tool calls across the whole session.
    pub max_tool_calls: u32,
    /// Input + output tokens across the whole session.
    pub max_tokens: u64,
    /// Estimated cost across the whole session, in US dollars.
    pub max_cost_usd: f64,
    /// Price per million input tokens, for the cost estimate.
    pub input_cost_per_mtok: f64,
    /// Price per million output tokens, for the cost estimate.
    pub output_cost_per_mtok: f64,
    /// `max_tokens` for each model response.
    pub max_output_tokens: u32,
    /// Model calls per user message (stops runaway loops).
    pub max_turns_per_message: u32,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            max_tool_calls: 60,
            max_tokens: 1_500_000,
            max_cost_usd: 5.0,
            input_cost_per_mtok: 3.0,
            output_cost_per_mtok: 15.0,
            max_output_tokens: 8192,
            max_turns_per_message: 30,
        }
    }
}

/// The assistant's configuration for a site. Built from `site_config.json`
/// (`"assistant": {...}`); the API key may come from `ANTHROPIC_API_KEY`.
#[derive(Clone)]
pub struct Assistant {
    pub provider: Option<Arc<dyn LlmProvider>>,
    pub limits: SessionLimits,
    /// Apply passing changesets automatically — only honoured when the site
    /// is in developer mode.
    pub auto_apply_in_developer_mode: bool,
    /// Whether the site runs in developer mode (from site_config.json).
    pub developer_mode: bool,
    /// Why the assistant is off, when it is.
    pub disabled_reason: Option<String>,
}

impl std::fmt::Debug for Assistant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Assistant")
            .field(
                "model",
                &self.provider.as_ref().map(|p| p.model().to_string()),
            )
            .field("limits", &self.limits)
            .finish()
    }
}

impl Assistant {
    pub fn disabled(reason: &str) -> Self {
        Self {
            provider: None,
            limits: SessionLimits::default(),
            auto_apply_in_developer_mode: false,
            developer_mode: false,
            disabled_reason: Some(reason.into()),
        }
    }

    /// Whether passing changesets are applied without review: only when the
    /// site setting allows it *and* the site is in developer mode.
    pub fn auto_apply(&self) -> bool {
        self.auto_apply_in_developer_mode && self.developer_mode
    }

    /// Why the assistant can't answer now, if it can't.
    pub async fn unavailable(&self) -> Option<String> {
        match &self.provider {
            None => Some(
                self.disabled_reason
                    .clone()
                    .unwrap_or_else(|| "the assistant is not configured".into()),
            ),
            Some(p) => p.ready().await.err(),
        }
    }

    pub fn with_provider(provider: Arc<dyn LlmProvider>, limits: SessionLimits) -> Self {
        Self {
            provider: Some(provider),
            limits,
            auto_apply_in_developer_mode: false,
            developer_mode: false,
            disabled_reason: None,
        }
    }
}

/// `"assistant"` section of `site_config.json`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AssistantSettings {
    /// `anthropic`, `plugin` (the site's LLM provider plugin, the one
    /// `ctx.llm` uses) or `replay`. Unset: Anthropic when it has a key and
    /// a model, otherwise the plugin.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// Prefer the `ANTHROPIC_API_KEY` environment variable.
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    /// For `replay`: a JSON transcript of model responses.
    #[serde(default)]
    pub transcript: Option<String>,
    /// For `replay`: Plugin Studio's agent's own transcript.
    #[serde(default)]
    pub studio_transcript: Option<String>,
    #[serde(default)]
    pub max_tool_calls: Option<u32>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub max_cost_usd: Option<f64>,
    #[serde(default)]
    pub input_cost_per_mtok: Option<f64>,
    #[serde(default)]
    pub output_cost_per_mtok: Option<f64>,
    #[serde(default)]
    pub auto_apply_in_developer_mode: Option<bool>,
}

impl AssistantSettings {
    /// Plugin Studio's agent, when it replays a transcript of its own;
    /// otherwise it uses the assistant's model.
    pub fn build_studio(&self) -> Option<Assistant> {
        let transcript = self.studio_transcript.clone()?;
        (self.provider.as_deref() == Some("replay")).then(|| {
            AssistantSettings {
                transcript: Some(transcript),
                ..self.clone()
            }
            .build()
        })
    }

    pub fn build(&self) -> Assistant {
        self.build_with(None)
    }

    /// `build`, with the site's LLM provider plugin for `plugin`.
    pub fn build_with(&self, plugins: Option<loom_plugin::llm::SiteModel>) -> Assistant {
        let d = SessionLimits::default();
        let limits = SessionLimits {
            max_tool_calls: self.max_tool_calls.unwrap_or(d.max_tool_calls),
            max_tokens: self.max_tokens.unwrap_or(d.max_tokens),
            max_cost_usd: self.max_cost_usd.unwrap_or(d.max_cost_usd),
            input_cost_per_mtok: self.input_cost_per_mtok.unwrap_or(d.input_cost_per_mtok),
            output_cost_per_mtok: self.output_cost_per_mtok.unwrap_or(d.output_cost_per_mtok),
            ..d
        };
        let anthropic_key = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .or_else(|| self.api_key.clone())
            .filter(|k| !k.is_empty());
        let plugin = |model: Option<String>| match &plugins {
            Some(site) => {
                Ok(Arc::new(plugin::PluginProvider::new(site.clone(), model))
                    as Arc<dyn LlmProvider>)
            }
            None => Err("the plugin provider needs plugins, which this server doesn't run".into()),
        };
        let provider: Result<Arc<dyn LlmProvider>, String> = match self.provider.as_deref() {
            Some("replay") => match &self.transcript {
                Some(path) => ReplayProvider::from_file(std::path::Path::new(path))
                    .map(|p| Arc::new(p) as Arc<dyn LlmProvider>)
                    .map_err(|e| e.to_string()),
                None => Err("the replay provider needs `transcript`".into()),
            },
            Some("plugin") => plugin(self.model.clone()),
            Some("anthropic") | None => match (anthropic_key, &self.model) {
                (Some(key), Some(model)) => Ok(Arc::new(anthropic::AnthropicProvider::new(
                    key,
                    model.clone(),
                    self.base_url.clone(),
                )) as Arc<dyn LlmProvider>),
                // Nothing chosen and Anthropic isn't set up: the plugin.
                _ if self.provider.is_none() && plugins.is_some() => plugin(None),
                (_, None) => Err("set assistant.model in site_config.json".into()),
                _ => Err("set ANTHROPIC_API_KEY (or assistant.api_key in site_config.json)".into()),
            },
            Some(other) => Err(format!("unknown assistant provider '{}'", other)),
        };
        match provider {
            Ok(p) => Assistant {
                provider: Some(p),
                limits,
                auto_apply_in_developer_mode: self.auto_apply_in_developer_mode.unwrap_or(false),
                developer_mode: false,
                disabled_reason: None,
            },
            Err(reason) => Assistant {
                limits,
                ..Assistant::disabled(&reason)
            },
        }
    }
}
