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

/// GET /api/plugins/:name: one plugin, for its page: what it is and may
/// do, its quotas, what runs in this process, its versions and audit trail.
pub async fn detail(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    let db = |e: sqlx::Error| {
        refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
            "DatabaseError",
        )
    };
    // version, state, disabled_reason, last_errors, modified, manifest, settings, trusted
    type Row = (
        String,
        String,
        Option<String>,
        Value,
        chrono::DateTime<chrono::Utc>,
        Value,
        Option<Value>,
        bool,
    );
    let row: Option<Row> = match sqlx::query_as(
        "SELECT p.version, p.state, p.disabled_reason, p.last_errors, p.modified, v.manifest, s.value, p.trusted \
         FROM \"__plugin\" p JOIN \"__plugin_version\" v ON v.plugin = p.name AND v.version = p.version \
         LEFT JOIN \"__plugin_settings\" s ON s.plugin = p.name WHERE p.name = $1",
    )
    .bind(&name)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(r) => r,
        Err(e) => return db(e),
    };
    let Some((version, plugin_state, reason, last_errors, modified, manifest, settings, trusted)) =
        row
    else {
        return refuse(
            StatusCode::NOT_FOUND,
            format!("{name} is not installed"),
            "NotFound",
        );
    };
    let permissions: Vec<Value> = manifest["permissions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str())
        .map(|p| match loom_plugin::permission::Permission::parse(p) {
            Ok(parsed) => json!({ "permission": p, "description": parsed.describe() }),
            Err(_) => json!({ "permission": p, "description": p }),
        })
        .collect();
    let limits: loom_plugin::manifest::Limits =
        serde_json::from_value(manifest["limits"].clone()).unwrap_or_default();
    let quotas = match loom_plugin::usage::quotas(&state.pool, &name, &limits).await {
        Ok(q) => q,
        Err(e) => return db(e),
    };
    let versions: Vec<(String, String, String, chrono::DateTime<chrono::Utc>)> =
        match sqlx::query_as(
            "SELECT version, package_sha256, installed_by, created FROM \"__plugin_version\" \
         WHERE plugin = $1 ORDER BY created DESC",
        )
        .bind(&name)
        .fetch_all(&state.pool)
        .await
        {
            Ok(v) => v,
            Err(e) => return db(e),
        };
    let audit: Vec<(String, String, Value, chrono::DateTime<chrono::Utc>)> = match sqlx::query_as(
        "SELECT action, user_email, detail, created FROM \"__plugin_audit\" \
         WHERE plugin = $1 ORDER BY id DESC LIMIT 50",
    )
    .bind(&name)
    .fetch_all(&state.pool)
    .await
    {
        Ok(a) => a,
        Err(e) => return db(e),
    };
    let here = match &state.plugins {
        None => Value::Null,
        Some(plugins) => {
            let status = plugins.status().await.into_iter().find(|s| s.name == name);
            let active = plugins.active(&name).await;
            json!({
                "active": active.is_some(),
                "waiting_for": status.as_ref().map(|s| s.waiting_for.clone()).unwrap_or_default(),
                "error": status.and_then(|s| s.error),
                "registrations": active.as_ref().map(|a| a.registrations.iter()
                    .map(|r| json!({ "kind": r.kind.as_str(), "key": r.key }))
                    .collect::<Vec<_>>()).unwrap_or_default(),
                "pool": active.map(|a| {
                    let s = a.pool.stats();
                    json!({ "idle": s.idle, "created": s.created, "discarded": s.discarded,
                            "peak_running": s.peak_running, "cpu_ms": s.cpu_us / 1000,
                            "peak_memory": s.peak_memory, "bytecode_bytes": s.bytecode_bytes })
                }),
            })
        }
    };
    Json(json!({
        "name": name,
        "version": version,
        "state": plugin_state,
        "disabled_reason": reason,
        "last_errors": last_errors,
        "modified": modified,
        "manifest": manifest,
        "permissions": permissions,
        "settings": settings.unwrap_or_else(|| json!({})),
        "trusted": trusted,
        "quotas": quotas,
        "here": here,
        "versions": versions.into_iter().map(|(v, sha, by, at)| json!({ "version": v, "package": sha, "installed_by": by, "created": at })).collect::<Vec<_>>(),
        "audit": audit.into_iter().map(|(action, user, detail, at)| json!({ "action": action, "user": user, "detail": detail, "created": at })).collect::<Vec<_>>(),
    }))
    .into_response()
}

/// POST /api/plugins/:name/trust { trusted }: let a plugin's slots and
/// field types run in the desk (or stop). Audited; never by changeset.
pub async fn trust(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    let Some(trusted) = body["trusted"].as_bool() else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "give trusted: true or false",
            "ValidationError",
        );
    };
    match loom_plugin::admin::set_trusted(&state.pool, &name, &ctx.user, trusted).await {
        Ok(true) => {
            // Desk sessions drop (or load) its slots and field types now.
            state.realtime.publish("plugins_changed", json!({}));
            Json(json!({ "trusted": trusted })).into_response()
        }
        Ok(false) => refuse(
            StatusCode::NOT_FOUND,
            format!("{name} is not installed"),
            "NotFound",
        ),
        Err(e) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
            "DatabaseError",
        ),
    }
}

/// GET /api/plugins/:name/export: the plugin's records, settings,
/// key-value store and secret names as a JSON download, before its data is
/// deleted. Audited.
pub async fn export(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    match loom_plugin::admin::export(&state.pool, &name).await {
        Ok(Some(doc)) => {
            let _ = sqlx::query(
                "INSERT INTO \"__plugin_audit\" (plugin, action, user_email, detail) VALUES ($1, 'export', $2, '{}')",
            )
            .bind(&name)
            .bind(&ctx.user)
            .execute(&state.pool)
            .await;
            let file = format!(
                "attachment; filename=\"{name}-{}-export.json\"",
                doc["version"].as_str().unwrap_or_default()
            );
            let mut res = Json(doc).into_response();
            if let Ok(v) = axum::http::HeaderValue::from_str(&file) {
                res.headers_mut()
                    .insert(axum::http::header::CONTENT_DISPOSITION, v);
            }
            res
        }
        Ok(None) => refuse(
            StatusCode::NOT_FOUND,
            format!("{name} is not installed"),
            "NotFound",
        ),
        Err(e) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
            "DatabaseError",
        ),
    }
}

/// GET /api/plugins/:name/usage?hours=24
pub async fn usage(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    axum::extract::Query(q): axum::extract::Query<std::collections::BTreeMap<String, String>>,
) -> Response {
    if let Some(r) = not_a_manager(&ctx) {
        return r;
    }
    let hours = q.get("hours").and_then(|v| v.parse().ok()).unwrap_or(24);
    match loom_plugin::usage::history(&state.pool, &name, hours).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
            "DatabaseError",
        ),
    }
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
    let day = loom_plugin::usage::last_day(&state.pool)
        .await
        .unwrap_or_default();
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(name, version, state, reason, errors)| {
            let here = running.iter().find(|s| s.name == name);
            let (invocations, failures) = day
                .iter()
                .find(|(p, _, _)| *p == name)
                .map_or((0, 0), |(_, i, e)| (*i, *e));
            json!({
                "last_day": { "invocations": invocations, "errors": failures },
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
