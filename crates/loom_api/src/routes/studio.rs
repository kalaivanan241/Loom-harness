//! Plugin Studio's API: sessions with their preview sandboxes. Humans and
//! the Studio agent use the same routes. System Managers only; a session
//! belongs to whoever opened it.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use loom_core::context::RequestContext;
use loom_plugin::studio::{OpenOptions, Studio, StudioError};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::server::AppState;

pub(crate) fn refuse(status: StatusCode, error: impl Into<String>, error_type: &str) -> Response {
    (
        status,
        Json(json!({ "error": error.into(), "error_type": error_type })),
    )
        .into_response()
}

pub(crate) fn studio_error(e: StudioError) -> Response {
    let (status, kind) = match &e {
        StudioError::NotFound => (StatusCode::NOT_FOUND, "NotFound"),
        StudioError::Forbidden => (StatusCode::FORBIDDEN, "PermissionError"),
        StudioError::Refused(_) => (StatusCode::CONFLICT, "Refused"),
        StudioError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "InternalError"),
    };
    refuse(status, e.to_string(), kind)
}

/// The Studio, for a System Manager; otherwise the response to send.
pub(crate) fn studio<'a>(
    state: &'a AppState,
    ctx: &RequestContext,
) -> Result<&'a Studio, Box<Response>> {
    if !ctx.has_role("System Manager") {
        return Err(Box::new(refuse(
            StatusCode::FORBIDDEN,
            "Plugin Studio is for System Managers",
            "PermissionError",
        )));
    }
    state.studio.as_deref().ok_or_else(|| {
        Box::new(refuse(
            StatusCode::NOT_FOUND,
            "Plugin Studio isn't set up on this server",
            "NotFound",
        ))
    })
}

#[derive(Debug, Default, Deserialize)]
pub struct OpenBody {
    #[serde(default)]
    pub title: String,
    /// An anonymised copy of real rows instead of generated ones.
    #[serde(default)]
    pub real_sample: bool,
    /// An installed plugin to work on.
    pub plugin: Option<String>,
}

/// POST /api/studio/sessions
pub async fn open(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Json(body): Json<OpenBody>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let options = OpenOptions {
        title: body.title,
        real_sample: body.real_sample,
        plugin: body.plugin,
    };
    match studio.open(&ctx.user, options).await {
        Ok(id) => (StatusCode::CREATED, Json(json!({ "id": id }))).into_response(),
        Err(e) => studio_error(e),
    }
}

/// GET /api/studio/sessions
pub async fn list(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.list(&ctx.user).await {
        Ok(data) => Json(json!({ "data": data })).into_response(),
        Err(e) => studio_error(e),
    }
}

/// GET /api/studio/:id: the session and what its sandbox holds.
pub async fn get(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let session = match studio.session(&id, &ctx.user).await {
        Ok(s) => s,
        Err(e) => return studio_error(e),
    };
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', id, 'title', title, 'status', status, 'plugin', plugin, \
         'real_sample', real_sample, 'created', created, 'last_active', last_active) \
         FROM \"__studio_session\" WHERE id = $1",
    )
    .bind(&id)
    .fetch_optional(studio.site())
    .await
    .ok()
    .flatten();
    let mut doctypes = Vec::new();
    for name in &session.sandbox.tables {
        let table =
            loom_core::ident::quote_ident(&loom_core::doctype::meta::doctype_table_name(name));
        let rows: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&session.sandbox.pool)
            .await
            .unwrap_or(0);
        doctypes.push(json!({ "name": name, "rows": rows }));
    }
    let mut out = row.unwrap_or_else(|| json!({ "id": id }));
    out["doctypes"] = json!(doctypes);
    out["approved_hosts"] = json!(session.transport.approved());
    out["fake_secrets"] = json!(session.fake_secret_values().len());
    Json(out).into_response()
}

/// DELETE /api/studio/:id: close it; its sandbox is dropped.
pub async fn close(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.close(&id, &ctx.user).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => studio_error(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct ApproveBody {
    pub host: String,
}

/// POST /api/studio/:id/http: let the session's plugins reach a domain for
/// real (otherwise their HTTP is mocked). A person's decision, audited.
pub async fn approve_host(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
    Json(body): Json<ApproveBody>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.approve_host(&id, &ctx.user, &body.host).await {
        Ok(()) => {
            Json(json!({ "approved": body.host.trim().to_ascii_lowercase() })).into_response()
        }
        Err(e) => studio_error(e),
    }
}

/// GET /api/studio/:id/events: the session's audit log.
pub async fn events(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let owner: Option<String> =
        sqlx::query_scalar("SELECT user_email FROM \"__studio_session\" WHERE id = $1")
            .bind(&id)
            .fetch_optional(studio.site())
            .await
            .ok()
            .flatten();
    match owner {
        None => studio_error(StudioError::NotFound),
        Some(o) if o != ctx.user => studio_error(StudioError::Forbidden),
        Some(_) => match studio.events(&id).await {
            Ok(data) => Json(json!({ "data": data })).into_response(),
            Err(e) => studio_error(e),
        },
    }
}
