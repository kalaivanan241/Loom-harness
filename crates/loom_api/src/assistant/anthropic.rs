//! Anthropic Messages API provider with streaming.

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;

use super::provider::{Block, LlmError, LlmProvider, LlmRequest, LlmResponse, Usage};

pub struct AnthropicProvider {
    client: reqwest::Client,
    api_key: String,
    model: String,
    base_url: String,
}

impl AnthropicProvider {
    pub fn new(api_key: String, model: String, base_url: Option<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            api_key,
            model,
            base_url: base_url.unwrap_or_else(|| "https://api.anthropic.com".into()),
        }
    }
}

/// Accumulates one streamed content block.
enum Partial {
    Text(String),
    Tool {
        id: String,
        name: String,
        json: String,
    },
}

#[async_trait::async_trait]
impl LlmProvider for AnthropicProvider {
    fn model(&self) -> &str {
        &self.model
    }

    async fn send(
        &self,
        req: &LlmRequest,
        text: &UnboundedSender<String>,
    ) -> Result<LlmResponse, LlmError> {
        let body = json!({
            "model": self.model,
            "max_tokens": req.max_tokens,
            "system": req.system,
            "messages": req.messages,
            "tools": req.tools,
            "stream": true,
        });
        let res = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| LlmError::Network(e.to_string()))?;
        if !res.status().is_success() {
            let status = res.status();
            let detail = res.text().await.unwrap_or_default();
            return Err(LlmError::Provider(format!(
                "{}: {}",
                status,
                detail.chars().take(500).collect::<String>()
            )));
        }

        let mut blocks: Vec<Partial> = Vec::new();
        let mut usage = Usage::default();
        let mut stop_reason = String::from("end_turn");
        let mut buf = String::new();
        let mut stream = res.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| LlmError::Network(e.to_string()))?;
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(end) = buf.find("\n\n") {
                let event: String = buf.drain(..end + 2).collect();
                let data: String = event
                    .lines()
                    .filter_map(|l| l.strip_prefix("data:"))
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join("");
                if data.is_empty() {
                    continue;
                }
                let v: Value = match serde_json::from_str(&data) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                match v["type"].as_str().unwrap_or("") {
                    "message_start" => {
                        usage.input_tokens =
                            v["message"]["usage"]["input_tokens"].as_u64().unwrap_or(0);
                    }
                    "content_block_start" => {
                        let b = &v["content_block"];
                        blocks.push(match b["type"].as_str() {
                            Some("tool_use") => Partial::Tool {
                                id: b["id"].as_str().unwrap_or("").into(),
                                name: b["name"].as_str().unwrap_or("").into(),
                                json: String::new(),
                            },
                            _ => Partial::Text(String::new()),
                        });
                    }
                    "content_block_delta" => {
                        let d = &v["delta"];
                        match (blocks.last_mut(), d["type"].as_str()) {
                            (Some(Partial::Text(t)), Some("text_delta")) => {
                                let s = d["text"].as_str().unwrap_or("");
                                t.push_str(s);
                                let _ = text.send(s.to_string());
                            }
                            (Some(Partial::Tool { json, .. }), Some("input_json_delta")) => {
                                json.push_str(d["partial_json"].as_str().unwrap_or(""));
                            }
                            _ => {}
                        }
                    }
                    "message_delta" => {
                        if let Some(r) = v["delta"]["stop_reason"].as_str() {
                            stop_reason = r.to_string();
                        }
                        if let Some(o) = v["usage"]["output_tokens"].as_u64() {
                            usage.output_tokens = o;
                        }
                    }
                    "error" => {
                        return Err(LlmError::Provider(
                            v["error"]["message"]
                                .as_str()
                                .unwrap_or("stream error")
                                .to_string(),
                        ));
                    }
                    _ => {}
                }
            }
        }

        let content = blocks
            .into_iter()
            .map(|b| match b {
                Partial::Text(text) => Block::Text { text },
                Partial::Tool { id, name, json } => Block::ToolUse {
                    id,
                    name,
                    input: if json.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(&json).unwrap_or(json!({ "__unparsed": json }))
                    },
                },
            })
            .filter(|b| !matches!(b, Block::Text { text } if text.is_empty()))
            .collect();
        Ok(LlmResponse {
            content,
            stop_reason,
            usage,
        })
    }
}
