//! `ctx.llm.run`: a conversation with the site's language model, with the
//! plugin's own tools.
//!
//! The model is a plugin that provides the well-known interface
//! `llm.provider.<name>` (`complete(request)`); the site setting
//! `llm_provider` picks one when several are active. Tools are functions
//! the plugin registered in setup with `ctx.llm.tool`; a run names which
//! the model may use. Each tool call is an invocation of the plugin as the
//! same person, and gets the run's `scope`, which the plugin's code sets
//! and the model can't change: a tool for "the current customer" reads the
//! customer from `scope`, so no message can make it return another's.
//!
//! Messages use one format whatever the provider: `{ role, content }` with
//! content a string or blocks `{ type: "text", text }`,
//! `{ type: "tool_use", id, name, input }` and
//! `{ type: "tool_result", tool_use_id, content, is_error }`. Other blocks a
//! provider returns (a model's reasoning) are kept as they came and sent
//! back to it on the next call.

use std::sync::Arc;

use loom_core::context::RequestContext;
use loom_core::doctype::controller::HookRunner;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::error::{HostError, PluginError};
use crate::limits::InvocationLimits;
use crate::permission::Permission;
use crate::pool::{Invocation, Lane};
use crate::registry::{Provider, Registry};
use crate::serve::{self, CallEnv, Conn, Phase};

const PROVIDER_PREFIX: &str = "llm.provider.";

/// Scripted model replies, for tests (`t.mockLlm`) and sandboxes. While
/// replies are set, `ctx.llm.run` takes them in turn (the last one repeats)
/// instead of calling a provider, and keeps each request it would have
/// sent, so a test can check what the model was shown.
#[derive(Debug, Default)]
pub struct LlmMocks {
    replies: std::sync::Mutex<Vec<Value>>,
    seen: std::sync::Mutex<Vec<Value>>,
}

impl LlmMocks {
    /// Answer with `replies` in turn: each `{ content, stopReason, usage }`
    /// as a provider returns it (a plain string is a text answer).
    pub fn set(&self, replies: Vec<Value>) {
        *self.replies.lock().unwrap_or_else(|e| e.into_inner()) = replies;
    }

    pub fn clear(&self) {
        self.replies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// The requests the model was sent, in order.
    pub fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn armed(&self) -> bool {
        !self
            .replies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    fn complete(&self, request: Value) -> Value {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(request);
        let mut replies = self.replies.lock().unwrap_or_else(|e| e.into_inner());
        let reply = match replies.len() {
            0 => Value::Null,
            1 => replies[0].clone(),
            _ => replies.remove(0),
        };
        match reply {
            Value::String(text) => json!({
                "content": [{ "type": "text", "text": text }],
                "stopReason": "end_turn",
                "usage": { "inputTokens": 0, "outputTokens": 0 },
            }),
            other => other,
        }
    }
}
const DEFAULT_MAX_TOKENS: u64 = 16_000;
/// A model call can take minutes; the provider's `complete` gets this long
/// (the caller's own wall clock still applies, so call from a job).
const PROVIDER_LIMITS: InvocationLimits = InvocationLimits {
    wall: std::time::Duration::from_secs(180),
    ..InvocationLimits::INTERACTIVE
};
const DEFAULT_MAX_TURNS: u64 = 8;
const MAX_TURNS: u64 = 20;

/// The provider `ctx.llm` uses.
async fn provider(env: &CallEnv<'_>) -> Result<String, HostError> {
    site_provider(env.ctx.pool(), env.registry).await
}

/// The site's language model: the site's `llm_provider` setting, or the
/// only `llm.provider.<name>` active.
pub async fn site_provider(pool: &PgPool, registry: &Registry) -> Result<String, HostError> {
    let chosen: Option<Value> =
        sqlx::query_scalar("SELECT value FROM \"__site_config\" WHERE key = 'llm_provider'")
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
    let active = registry.services_with_prefix(PROVIDER_PREFIX);
    match chosen.as_ref().and_then(Value::as_str) {
        Some(name) => {
            let key = format!("{PROVIDER_PREFIX}{name}");
            match active.contains(&key) {
                true => Ok(key),
                false => Err(HostError::new(
                    "ServiceUnavailable",
                    format!(
                        "the site's llm_provider is {name}, but no active plugin provides {key}"
                    ),
                )),
            }
        }
        None => match active.as_slice() {
            [one] => Ok(one.clone()),
            [] => Err(HostError::new(
                "ServiceUnavailable",
                "no LLM provider plugin is active",
            )),
            _ => Err(HostError::new(
                "ServiceUnavailable",
                format!(
                    "several LLM providers are active ({}); set the site's llm_provider",
                    active.join(", ")
                ),
            )),
        },
    }
}

/// The site's language model for the host itself (the desk assistant):
/// the provider plugin `ctx.llm` uses, called as its service user.
#[derive(Clone)]
pub struct SiteModel {
    registry: Arc<Registry>,
    hooks: Arc<dyn HookRunner>,
    base: RequestContext,
}

impl std::fmt::Debug for SiteModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiteModel").finish_non_exhaustive()
    }
}

impl SiteModel {
    /// `base` supplies the database and DocTypes for the provider's
    /// service user.
    pub fn new(registry: Arc<Registry>, hooks: Arc<dyn HookRunner>, base: RequestContext) -> Self {
        Self {
            registry,
            hooks,
            base,
        }
    }

    /// The provider's key (`llm.provider.<name>`), or why there is none.
    pub async fn provider(&self) -> Result<String, HostError> {
        site_provider(self.base.pool(), &self.registry).await
    }

    /// One `complete(request)` call: the request and response are the
    /// provider's (`{ model, system, messages, tools, maxTokens }` and
    /// `{ content, stopReason, usage }`).
    pub async fn complete(&self, request: Value) -> Result<Value, HostError> {
        let key = self.provider().await?;
        let Some(Provider::Plugin { plugin, methods }) =
            self.registry.service(&key).map(|e| e.provider)
        else {
            return Err(HostError::new(
                "ServiceUnavailable",
                format!("no active plugin provides {key}"),
            ));
        };
        let Some(&handler) = methods.get("complete") else {
            return Err(HostError::new(
                "NotFound",
                format!("{key} has no method complete"),
            ));
        };
        let env = CallEnv::new(
            serve::service_user(&self.base, &plugin),
            self.hooks.as_ref(),
            Phase::Free,
            plugin.clone(),
            &self.registry,
        );
        let inv = Invocation::new(handler, vec![request], PROVIDER_LIMITS);
        serve::invoke(
            &mut Conn::Pool(self.base.pool()),
            &env,
            Lane::Interactive,
            inv,
        )
        .await
        .map_err(|e| match e {
            PluginError::Thrown { name, message, .. } => HostError::new(name, message),
            other => HostError::new("ServiceError", format!("{key}.complete: {other}")),
        })
    }
}

pub async fn run(
    conn: &mut Conn<'_>,
    env: &CallEnv<'_>,
    args: &[Value],
) -> Result<Value, HostError> {
    let plugin = &env.plugin;
    if !plugin.manifest.permissions.contains(&Permission::LlmUse) {
        return Err(HostError::not_granted(
            "llm:use",
            "ctx.llm needs \"llm:use\" in permissions in plugin.json",
        ));
    }
    let opts = args.first().cloned().unwrap_or(Value::Null);
    let mut messages: Vec<Value> = match &opts["messages"] {
        Value::Array(m) if !m.is_empty() => m.clone(),
        _ => match opts["prompt"].as_str() {
            Some(p) => vec![json!({ "role": "user", "content": p })],
            None => {
                return Err(HostError::new(
                    "TypeError",
                    "llm.run: give messages, or a prompt",
                ))
            }
        },
    };
    let scope = opts["scope"].clone();
    let max_tokens = opts["maxTokens"].as_u64().unwrap_or(DEFAULT_MAX_TOKENS);
    let max_turns = opts["maxTurns"]
        .as_u64()
        .unwrap_or(DEFAULT_MAX_TURNS)
        .clamp(1, MAX_TURNS);

    let mut tools = Vec::new();
    for name in opts["tools"].as_array().into_iter().flatten() {
        let name = name.as_str().unwrap_or_default();
        let tool = env.registry.llm_tool(plugin.name(), name).ok_or_else(|| {
            HostError::new(
                "NotFound",
                format!("llm.run: no ctx.llm.tool(\"{name}\") in this plugin"),
            )
        })?;
        tools.push(tool);
    }
    let tool_specs: Vec<Value> = tools
        .iter()
        .map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.input }))
        .collect();
    // Scripted replies (tests, sandboxes) stand in for the provider.
    let mock = env.plugin.llm.as_ref().filter(|m| m.armed()).cloned();
    let key = match mock {
        Some(_) => String::new(),
        None => provider(env).await?,
    };
    let pool = env.ctx.pool();

    let (mut input_tokens, mut output_tokens) = (0u64, 0u64);
    let mut tool_calls = Vec::new();
    for _ in 0..max_turns {
        let left = crate::usage::tokens_left(pool, plugin).await?;
        let request = json!({
            "model": opts["model"],
            "system": opts["instructions"],
            "messages": messages,
            "tools": tool_specs,
            "maxTokens": max_tokens.min(left),
        });
        let res = match &mock {
            Some(m) => m.complete(request),
            None => {
                Box::pin(serve::run_service(
                    conn,
                    env,
                    &key,
                    "complete",
                    &[request],
                    Some(PROVIDER_LIMITS),
                ))
                .await?
            }
        };
        let (i, o) = (
            res["usage"]["inputTokens"].as_u64().unwrap_or(0),
            res["usage"]["outputTokens"].as_u64().unwrap_or(0),
        );
        input_tokens += i;
        output_tokens += o;
        let _ = crate::usage::add_tokens(pool, plugin, i + o).await;

        let content = match &res["content"] {
            Value::Array(blocks) => blocks.clone(),
            Value::String(text) => vec![json!({ "type": "text", "text": text })],
            _ => vec![],
        };
        messages.push(json!({ "role": "assistant", "content": content }));
        let uses: Vec<&Value> = content.iter().filter(|b| b["type"] == "tool_use").collect();
        if uses.is_empty() || res["stopReason"] != "tool_use" {
            let text: Vec<&str> = content
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect();
            return Ok(json!({
                "text": text.join(""),
                "messages": messages,
                "toolCalls": tool_calls,
                "usage": { "inputTokens": input_tokens, "outputTokens": output_tokens },
                "stopReason": res["stopReason"],
            }));
        }
        let mut results = Vec::new();
        for call in uses {
            let name = call["name"].as_str().unwrap_or_default();
            let input = call["input"].clone();
            let outcome = match tools.iter().find(|t| t.name == name) {
                None => Err(format!("there is no tool named {name}")),
                Some(tool) => {
                    let inv = Invocation::new(
                        tool.handler.id,
                        vec![input.clone(), scope.clone()],
                        env.phase.limits(Lane::Interactive),
                    );
                    Box::pin(serve::invoke(conn, env, Lane::Interactive, inv))
                        .await
                        .map_err(|e| e.to_string())
                }
            };
            let (result, is_error) = match outcome {
                Ok(v) => (v, false),
                Err(e) => (json!({ "error": e }), true),
            };
            tool_calls.push(
                json!({ "name": name, "input": input, "result": result, "isError": is_error }),
            );
            results.push(json!({
                "type": "tool_result",
                "tool_use_id": call["id"],
                "content": result.to_string(),
                "is_error": is_error,
            }));
        }
        messages.push(json!({ "role": "user", "content": results }));
    }
    Ok(json!({
        "text": "",
        "messages": messages,
        "toolCalls": tool_calls,
        "usage": { "inputTokens": input_tokens, "outputTokens": output_tokens },
        "stopReason": "max_turns",
    }))
}
