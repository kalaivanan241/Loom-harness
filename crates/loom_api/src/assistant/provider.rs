//! The model behind the assistant, behind a trait. Messages use the
//! Anthropic Messages API shape (text, tool_use and tool_result blocks),
//! which other providers can be mapped to.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct LlmRequest {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LlmResponse {
    pub content: Vec<Block>,
    /// `end_turn`, `tool_use`, `max_tokens`, ...
    pub stop_reason: String,
    #[serde(default)]
    pub usage: Usage,
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("the assistant is not configured: {0}")]
    NotConfigured(String),
    #[error("the model provider returned an error: {0}")]
    Provider(String),
    #[error("could not reach the model provider: {0}")]
    Network(String),
}

/// A language model that can call tools. `text` receives the response text
/// as it streams.
#[async_trait::async_trait]
pub trait LlmProvider: Send + Sync {
    fn model(&self) -> &str;
    /// Why it can't answer now, for a model that comes and goes (a plugin).
    async fn ready(&self) -> Result<(), String> {
        Ok(())
    }
    async fn send(
        &self,
        req: &LlmRequest,
        text: &UnboundedSender<String>,
    ) -> Result<LlmResponse, LlmError>;
}

/// Replays recorded responses in order, one per call. Used by tests and
/// demos: a transcript is a JSON array of [`LlmResponse`]s.
pub struct ReplayProvider {
    responses: std::sync::Mutex<std::collections::VecDeque<LlmResponse>>,
    /// Requests seen, for assertions in tests.
    pub requests: std::sync::Mutex<Vec<LlmRequest>>,
}

impl ReplayProvider {
    pub fn new(responses: Vec<LlmResponse>) -> Self {
        Self {
            responses: std::sync::Mutex::new(responses.into()),
            requests: std::sync::Mutex::new(vec![]),
        }
    }

    pub fn from_file(path: &std::path::Path) -> Result<Self, LlmError> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            LlmError::NotConfigured(format!("cannot read transcript {}: {}", path.display(), e))
        })?;
        let responses: Vec<LlmResponse> = serde_json::from_str(&text).map_err(|e| {
            LlmError::NotConfigured(format!("invalid transcript {}: {}", path.display(), e))
        })?;
        Ok(Self::new(responses))
    }
}

#[async_trait::async_trait]
impl LlmProvider for ReplayProvider {
    fn model(&self) -> &str {
        "replay"
    }

    async fn send(
        &self,
        req: &LlmRequest,
        text: &UnboundedSender<String>,
    ) -> Result<LlmResponse, LlmError> {
        self.requests.lock().expect("lock").push(req.clone());
        let next = self.responses.lock().expect("lock").pop_front();
        let resp = next.unwrap_or(LlmResponse {
            content: vec![Block::Text {
                text: "(end of recorded transcript)".into(),
            }],
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        });
        for b in &resp.content {
            if let Block::Text { text: t } = b {
                let _ = text.send(t.clone());
            }
        }
        Ok(resp)
    }
}
