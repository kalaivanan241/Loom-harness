//! Plugin HTTP routes. `/api/p/<namespace>/<path>` is behind sign-in and
//! the plugin acts for the user; `/api/public/<namespace>/<path>` is open
//! (webhooks) and the plugin acts as its own service user.

use std::collections::BTreeMap;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use base64::Engine;
use loom_core::context::RequestContext;
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::{Invocation, Lane, PluginError};
use serde_json::{json, Map, Value};

use crate::server::AppState;

/// Request headers the plugin never sees.
const HIDDEN_REQUEST_HEADERS: &[&str] = &["cookie", "authorization", "proxy-authorization"];

/// Response headers a plugin can't set: cookies, CORS, CSP and transport.
fn forbidden_response_header(name: &str) -> bool {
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

type Params = (String, String);

pub async fn user_route(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((namespace, path)): Path<Params>,
    method: Method,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle(
        state,
        Some(ctx),
        namespace,
        path,
        method,
        query,
        headers,
        body,
    )
    .await
}

pub async fn public_route(
    State(state): State<AppState>,
    Path((namespace, path)): Path<Params>,
    method: Method,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle(state, None, namespace, path, method, query, headers, body).await
}

#[allow(clippy::too_many_arguments)]
async fn handle(
    state: AppState,
    person: Option<RequestContext>,
    namespace: String,
    path: String,
    method: Method,
    query: BTreeMap<String, String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let not_found = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "No such plugin route", "error_type": "NotFound" })),
        )
            .into_response()
    };
    let Some(plugins) = &state.plugins else {
        return not_found();
    };
    let registry = plugins.registry();
    let path = format!("/{path}");
    let Some((route, params)) = registry.route(&namespace, method.as_str(), &path) else {
        return not_found();
    };
    // A public route is only served under /api/public, a signed-in one only
    // under /api/p.
    if route.public != person.is_none() {
        return not_found();
    }
    if body.len() > route.max_body {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": format!("The body is larger than {} bytes", route.max_body), "error_type": "TooLarge" })),
        )
            .into_response();
    }

    let mut request_headers = Map::new();
    for (name, value) in &headers {
        let name = name.as_str().to_ascii_lowercase();
        if !HIDDEN_REQUEST_HEADERS.contains(&name.as_str()) {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            request_headers.insert(name, json!(value));
        }
    }
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("application/json"));
    // The exact bytes, for signature checks: as text when they are UTF-8,
    // otherwise base64.
    let (text, base64) = match std::str::from_utf8(&body) {
        Ok(text) => (json!(text), Value::Null),
        Err(_) => (
            Value::Null,
            json!(base64::engine::general_purpose::STANDARD.encode(&body)),
        ),
    };
    let parsed = match is_json {
        true => serde_json::from_slice(&body).unwrap_or(Value::Null),
        false => Value::Null,
    };
    let req = json!({
        "method": method.as_str(),
        "path": path,
        // Who signed in; null on a public route.
        "user": person.as_ref().map(|p| p.user.clone()),
        "params": params,
        "query": query,
        "headers": request_headers,
        "body": text,
        "bodyBase64": base64,
        "json": parsed,
    });

    let plugin = route.handler.plugin.clone();
    let ctx = match &person {
        Some(person) => serve::acting_for(person, &plugin),
        None => serve::service_user(
            &RequestContext::system(state.pool.clone(), state.registry.clone()),
            &plugin,
        ),
    };
    let env = CallEnv {
        ctx,
        hooks: state.hook_runner.as_ref(),
        phase: Phase::Free,
        plugin: plugin.clone(),
        registry,
    };
    let inv = Invocation::new(
        route.handler.id,
        vec![req],
        Phase::Free.limits(Lane::Interactive),
    );
    match serve::invoke(&mut Conn::Pool(&state.pool), &env, Lane::Interactive, inv).await {
        Ok(out) => respond(out),
        Err(PluginError::Busy { retry_after }) => {
            let mut res = (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "The plugin is busy; try again shortly", "error_type": "Busy" })),
            )
                .into_response();
            if let Ok(v) = HeaderValue::from_str(&retry_after.as_secs().max(1).to_string()) {
                res.headers_mut().insert(header::RETRY_AFTER, v);
            }
            res
        }
        Err(e) => {
            let id = uuid::Uuid::new_v4().simple().to_string();
            tracing::error!(plugin = %plugin.name(), error_id = %id, "{} {} failed: {}", method, path, e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "error": format!("The plugin failed (error {id})"),
                    "error_type": "PluginError",
                    "error_id": id,
                })),
            )
                .into_response()
        }
    }
}

/// `{ status, headers, body }` is a response; anything else is a JSON body.
fn respond(out: Value) -> Response {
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
        .and_then(|s| StatusCode::from_u16(s).ok())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let (content_type, bytes) = match body {
        Value::Null => (None, Vec::new()),
        Value::String(s) => (Some("text/plain; charset=utf-8"), s.into_bytes()),
        other => (Some("application/json"), other.to_string().into_bytes()),
    };
    let mut res = Response::new(Body::from(bytes));
    *res.status_mut() = status;
    let h = res.headers_mut();
    if let Some(ct) = content_type {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    }
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        if forbidden_response_header(&name) {
            continue;
        }
        let value = match value {
            Value::String(s) => s,
            other => other.to_string(),
        };
        if let (Ok(n), Ok(v)) = (HeaderName::try_from(name), HeaderValue::from_str(&value)) {
            h.insert(n, v);
        }
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}
