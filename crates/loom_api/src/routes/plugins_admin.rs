//! Plugin administration for System Managers: upload a package (installing
//! it is a changeset), see what's installed and running, disable a plugin
//! at once, change its settings.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use loom_core::context::RequestContext;
use loom_plugin::package;
use serde_json::{json, Value};

use crate::server::AppState;

fn refuse(status: StatusCode, error: impl Into<String>, error_type: &str) -> Response {
    (
        status,
        Json(json!({ "error": error.into(), "error_type": error_type })),
    )
        .into_response()
}

/// The refusal for anyone but a System Manager.
fn not_a_manager(ctx: &RequestContext) -> Option<Response> {
    (!ctx.has_role("System Manager")).then(|| {
        refuse(
            StatusCode::FORBIDDEN,
            "only a System Manager can manage plugins",
            "PermissionError",
        )
    })
}

/// POST /api/plugins/packages: store a `.loomplugin` and describe it.
pub async fn upload(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    body: Bytes,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    let pkg = match package::read(&body) {
        Ok(pkg) => pkg,
        Err(errors) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "the package was refused", "error_type": "ValidationError", "errors": errors })),
            )
                .into_response()
        }
    };
    let sha = match package::store(&state.pool, &body).await {
        Ok(sha) => sha,
        Err(e) => {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                e.to_string(),
                "DatabaseError",
            )
        }
    };
    let m = &pkg.manifest;
    let permissions: Vec<Value> = m
        .permissions
        .iter()
        .map(|p| json!({ "permission": p.to_string(), "description": p.describe() }))
        .collect();
    (
        StatusCode::CREATED,
        Json(json!({
            "sha256": sha,
            "name": m.name(),
            "version": m.version.to_string(),
            "title": m.manifest.title,
            "doctypes": pkg.doctype_names(),
            "permissions": permissions,
        })),
    )
        .into_response()
}

/// GET /api/plugins: what's installed, and what runs in this process.
pub async fn list(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    let rows: Vec<(String, String, String, Option<String>, Value)> = match sqlx::query_as(
        "SELECT name, version, state, disabled_reason, last_errors FROM \"__plugin\" ORDER BY name",
    )
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                e.to_string(),
                "DatabaseError",
            )
        }
    };
    let running = match &state.plugins {
        Some(p) => p.status().await,
        None => Vec::new(),
    };
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(name, version, state, reason, errors)| {
            let here = running.iter().find(|s| s.name == name);
            json!({
                "name": name,
                "version": version,
                "state": state,
                "disabled_reason": reason,
                "last_errors": errors,
                "active": here.is_some_and(|s| s.active),
                "waiting_for": here.map(|s| s.waiting_for.clone()).unwrap_or_default(),
                "error": here.and_then(|s| s.error.clone()),
            })
        })
        .collect();
    Json(json!({ "data": data })).into_response()
}

/// POST /api/plugins/:name/disable `{ "reason": "…" }`: at once, audited.
pub async fn disable(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    let reason = body
        .as_ref()
        .and_then(|b| b.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match loom_plugin::admin::disable_now(&state.pool, &name, &ctx.user, &reason).await {
        Ok(true) => {
            if let Some(p) = &state.plugins {
                let _ = p.sync().await;
            }
            Json(json!({ "message": format!("{name} is disabled") })).into_response()
        }
        Ok(false) => refuse(
            StatusCode::NOT_FOUND,
            format!("{name} is not an enabled plugin"),
            "NotFound",
        ),
        Err(e) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
            "DatabaseError",
        ),
    }
}

/// PUT /api/plugins/:name/settings: replace them; setup runs again.
pub async fn save_settings(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    Json(value): Json<Value>,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    match loom_plugin::admin::set_settings(&state.pool, &name, &ctx.user, &value).await {
        Ok(()) => {
            if let Some(p) = &state.plugins {
                let _ = p.sync().await;
            }
            Json(json!({ "message": format!("{name}'s settings are saved") })).into_response()
        }
        Err(e) => refuse(StatusCode::BAD_REQUEST, e, "ValidationError"),
    }
}
