//! Plugin pages and widgets: their files (public, versioned), the list the
//! desk shows, and the bridge a page's data calls go through.

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use loom_core::context::RequestContext;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::server::AppState;

fn refuse(status: StatusCode, error: impl Into<String>, error_type: &str) -> Response {
    (
        status,
        Json(json!({ "error": error.into(), "error_type": error_type })),
    )
        .into_response()
}

/// The origin this request was made to, e.g. `https://erp.example.com`.
fn request_origin(headers: &HeaderMap) -> Option<String> {
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))?
        .to_str()
        .ok()?;
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    Some(format!("{proto}://{host}"))
}

/// GET /api/plugin-ui/:namespace/:version/*path: a file from the package's
/// `dist/ui/`. Public (no credentials are sent from an opaque origin);
/// HTML gets the strict plugin-page CSP.
pub async fn file(
    State(state): State<AppState>,
    Path((namespace, version, path)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let body = match loom_plugin::ui::file(&state.pool, &namespace, &version, &path).await {
        Ok(Some(b)) => b,
        Ok(None) => return refuse(StatusCode::NOT_FOUND, "no such file", "NotFound"),
        Err(e) => {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                e.to_string(),
                "DatabaseError",
            )
        }
    };
    let here = request_origin(&headers).unwrap_or_default();
    let configured = loom_plugin::ui::configured_origin(&state.pool).await;
    // On a separate origin the desk's origin isn't known here; on the
    // site's own host it is this one.
    let (origin, ancestor) = match configured {
        Some(o) => (o, None),
        None => (here.clone(), Some(here)),
    };
    let content_type = loom_plugin::ui::content_type(&path);
    let mut response = (StatusCode::OK, body).into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    if content_type.starts_with("text/html") {
        let policy = loom_plugin::ui::csp(&origin, ancestor.as_deref());
        if let Ok(v) = HeaderValue::from_str(&policy) {
            h.insert(header::CONTENT_SECURITY_POLICY, v);
        }
        h.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
    }
    response
}

/// GET /api/plugins/ui: the pages and widgets to show, and where their
/// files come from.
pub async fn list(State(state): State<AppState>) -> Response {
    // Slots and field types run in the desk: only trusted plugins'.
    let trusted: Vec<String> = sqlx::query_scalar("SELECT name FROM \"__plugin\" WHERE trusted")
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default();
    let entries: Vec<Value> = state
        .plugins
        .as_ref()
        .map(|p| loom_plugin::ui::entries(p.registry()))
        .unwrap_or_default()
        .into_iter()
        .filter(|e| {
            matches!(e["kind"].as_str(), Some("page" | "widget"))
                || trusted.iter().any(|t| e["plugin"] == t.as_str())
        })
        .collect();
    let origin = loom_plugin::ui::configured_origin(&state.pool).await;
    Json(json!({ "data": entries, "origin": origin })).into_response()
}

#[derive(Debug, Deserialize)]
pub struct BridgeCall {
    pub service: String,
    pub method: String,
    #[serde(default)]
    pub args: Vec<Value>,
}

/// POST /api/plugins/:name/bridge: a page's data call, made by the desk as
/// the signed-in person, within the plugin's grant.
pub async fn bridge(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    Json(call): Json<BridgeCall>,
) -> Response {
    let Some(plugins) = &state.plugins else {
        return refuse(StatusCode::NOT_FOUND, "plugins are not set up", "NotFound");
    };
    let Some(plugin) = plugins.active(&name).await else {
        return refuse(
            StatusCode::NOT_FOUND,
            format!("{name} is not running"),
            "NotFound",
        );
    };
    let out = loom_plugin::ui::bridge(
        &state.pool,
        &ctx,
        state.hook_runner.as_ref(),
        plugins.registry(),
        &plugin,
        &call.service,
        &call.method,
        call.args,
    )
    .await;
    match out {
        Ok(v) => Json(json!({ "data": v })).into_response(),
        Err(e) => {
            let status = match e.name.as_str() {
                "PermissionDenied" | "NotGranted" => StatusCode::FORBIDDEN,
                "NotFound" | "DoesNotExist" => StatusCode::NOT_FOUND,
                _ => StatusCode::BAD_REQUEST,
            };
            refuse(status, e.message, &e.name)
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Navigated {
    /// The page's route or the widget's name.
    pub key: String,
}

/// POST /api/plugins/:name/navigated: the desk saw a second document load in
/// one of the plugin's frames (the page left the plugin's files). The
/// plugin is disabled at once and the event audited, with who saw it.
pub async fn navigated(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    Json(body): Json<Navigated>,
) -> Response {
    let Some(plugins) = &state.plugins else {
        return refuse(StatusCode::NOT_FOUND, "plugins are not set up", "NotFound");
    };
    // Only a System Manager's report disables at once (see navigated_away).
    let can_disable = ctx.is_administrator() || ctx.has_role("System Manager");
    match loom_plugin::ui::navigated_away(
        &state.pool,
        plugins.registry(),
        &name,
        &body.key,
        &ctx.user,
        can_disable,
    )
    .await
    {
        Ok(loom_plugin::ui::Navigated::Disabled) => {
            let _ = plugins.sync().await;
            Json(json!({ "disabled": true })).into_response()
        }
        Ok(loom_plugin::ui::Navigated::Reported) => {
            Json(json!({ "disabled": false, "reported": true })).into_response()
        }
        Ok(loom_plugin::ui::Navigated::Unknown) => refuse(
            StatusCode::NOT_FOUND,
            format!("{name} has no running page or widget {}", body.key),
            "NotFound",
        ),
        Err(e) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
            "DatabaseError",
        ),
    }
}
