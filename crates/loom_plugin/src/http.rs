//! What a plugin route receives and how what it returns becomes a response.
//! The API's route handler and the test harness both use these, so a test's
//! `t.request` sees exactly what a real request would.

use std::collections::BTreeMap;

use base64::Engine;
use serde_json::{json, Map, Value};

/// Request headers the plugin never sees.
const HIDDEN_REQUEST_HEADERS: &[&str] = &["cookie", "authorization", "proxy-authorization"];

/// Response headers a plugin can't set: cookies, CORS, CSP and transport.
pub fn forbidden_response_header(name: &str) -> bool {
    matches!(
        name,
        "set-cookie"
            | "content-security-policy"
            | "content-security-policy-report-only"
            | "strict-transport-security"
            | "content-length"
            | "transfer-encoding"
            | "connection"
    ) || name.starts_with("access-control-")
}

pub struct Incoming<'a> {
    pub method: &'a str,
    /// Relative to the namespace, with a leading `/`.
    pub path: &'a str,
    /// Who signed in; `None` on a public route.
    pub user: Option<&'a str>,
    pub params: BTreeMap<String, String>,
    pub query: BTreeMap<String, String>,
    /// Names in any case; values as sent.
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: &'a [u8],
}

/// The JSON object a route handler gets as `req`.
pub fn request(r: Incoming<'_>) -> Value {
    let mut headers = Map::new();
    let mut is_json = false;
    for (name, value) in &r.headers {
        let name = name.to_ascii_lowercase();
        let value = String::from_utf8_lossy(value).into_owned();
        if name == "content-type" && value.starts_with("application/json") {
            is_json = true;
        }
        if !HIDDEN_REQUEST_HEADERS.contains(&name.as_str()) {
            headers.insert(name, json!(value));
        }
    }
    // The exact bytes, for signature checks: as text when they are UTF-8,
    // otherwise base64.
    let (text, base64) = match std::str::from_utf8(r.body) {
        Ok(text) => (json!(text), Value::Null),
        Err(_) => (
            Value::Null,
            json!(base64::engine::general_purpose::STANDARD.encode(r.body)),
        ),
    };
    let parsed = match is_json {
        true => serde_json::from_slice(r.body).unwrap_or(Value::Null),
        false => Value::Null,
    };
    json!({
        "method": r.method,
        "path": r.path,
        "user": r.user,
        "params": r.params,
        "query": r.query,
        "headers": headers,
        "body": text,
        "bodyBase64": base64,
        "json": parsed,
    })
}

pub struct Outgoing {
    pub status: u16,
    pub content_type: Option<&'static str>,
    /// Lower-case, forbidden ones removed.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// `{ status, headers, body }` is a response; anything else is a JSON body
/// with status 200.
pub fn response(out: Value) -> Outgoing {
    let shaped = out.as_object().is_some_and(|o| {
        !o.is_empty()
            && o.keys()
                .all(|k| matches!(k.as_str(), "status" | "headers" | "body"))
    });
    let (status, headers, body) = match shaped {
        true => (
            out["status"].as_u64().unwrap_or(200),
            out["headers"].as_object().cloned().unwrap_or_default(),
            out["body"].clone(),
        ),
        false => (200, Map::new(), out),
    };
    let status = u16::try_from(status)
        .ok()
        .filter(|s| (100..600).contains(s))
        .unwrap_or(500);
    let (content_type, body) = match body {
        Value::Null => (None, Vec::new()),
        Value::String(s) => (Some("text/plain; charset=utf-8"), s.into_bytes()),
        other => (Some("application/json"), other.to_string().into_bytes()),
    };
    let headers = headers
        .into_iter()
        .map(|(name, value)| {
            let value = match value {
                Value::String(s) => s,
                other => other.to_string(),
            };
            (name.to_ascii_lowercase(), value)
        })
        .filter(|(name, _)| !forbidden_response_header(name))
        .collect();
    Outgoing {
        status,
        content_type,
        headers,
        body,
    }
}
