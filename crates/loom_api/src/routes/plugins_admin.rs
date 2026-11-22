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
            "signature": pkg.signature.describe(&loom_plugin::signature::trusted()),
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

/// POST /api/plugins/dev/load: `loom plugin dev` sends a fresh build to run
/// in memory. Only in developer_mode; its DocTypes are created as they are.
pub async fn dev_load(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    body: Bytes,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    let Some(plugins) = state.plugins.as_ref().filter(|p| p.dev_mode()) else {
        return refuse(
            StatusCode::NOT_FOUND,
            "plugins can only be loaded for development in developer_mode",
            "NotFound",
        );
    };
    let pkg = match package::read(&body) {
        Ok(pkg) => pkg,
        Err(errors) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "the build was refused", "error_type": "ValidationError", "errors": errors })),
            )
                .into_response()
        }
    };
    for meta in &pkg.doctypes {
        if let Err(e) = loom_core::db::migrate::migrate_doctype(&state.pool, meta).await {
            return refuse(
                StatusCode::BAD_REQUEST,
                format!("{}: {e}", meta.name),
                "ValidationError",
            );
        }
        state.registry.register(meta.clone()).await;
    }
    let request = loom_plugin::manager::InstallRequest {
        owned_doctypes: pkg.doctype_names(),
        manifest: pkg.manifest,
        source: pkg.server_js,
        settings: json!({}),
    };
    let name = request.manifest.name().to_string();
    match plugins.load_dev(request).await {
        Ok(_) => {
            let registrations: Vec<Value> = match plugins.active(&name).await {
                Some(a) => a
                    .registrations
                    .iter()
                    .map(|r| json!({ "kind": r.kind.as_str(), "key": r.key }))
                    .collect(),
                None => Vec::new(),
            };
            let waiting = plugins
                .status()
                .await
                .into_iter()
                .find(|s| s.name == name)
                .map(|s| s.waiting_for)
                .unwrap_or_default();
            Json(json!({ "name": name, "registrations": registrations, "waiting_for": waiting }))
                .into_response()
        }
        Err(e) => refuse(StatusCode::BAD_REQUEST, e.to_string(), "PluginError"),
    }
}

/// GET /api/plugins/:name/log?after=<id>: the plugin's log, oldest first.
pub async fn log(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    axum::extract::Query(q): axum::extract::Query<std::collections::BTreeMap<String, String>>,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    let after: i64 = q.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    // id, level, message, fields, user, created
    type Line = (
        i64,
        String,
        String,
        Value,
        String,
        chrono::DateTime<chrono::Utc>,
    );
    let rows: Result<Vec<Line>, _> = sqlx::query_as(
        "SELECT id, level, message, fields, user_email, created FROM \"__plugin_log\" \
         WHERE plugin = $1 AND id > $2 ORDER BY id LIMIT 500",
    )
    .bind(&name)
    .bind(after)
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => {
            let data: Vec<Value> = rows
                .into_iter()
                .map(|(id, level, message, fields, user, created)| {
                    json!({ "id": id, "level": level, "message": message, "fields": fields, "user": user, "created": created })
                })
                .collect();
            Json(json!({ "data": data })).into_response()
        }
        Err(e) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
            "DatabaseError",
        ),
    }
}
