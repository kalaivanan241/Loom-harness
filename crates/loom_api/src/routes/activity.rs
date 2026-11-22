use axum::{
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use loom_core::context::RequestContext;
use loom_core::db::activity;

use crate::server::AppState;

#[derive(Debug, Deserialize)]
pub struct ActivityParams {
    pub limit: Option<i64>,
}

/// GET /api/activity/:doctype/:name — get activity timeline for a document
pub async fn get_activity(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((doctype, name)): Path<(String, String)>,
    Query(params): Query<ActivityParams>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    // Check read permission on the doctype
    let meta = state
        .cache
        .get_effective_meta(&state.registry, &state.pool, &doctype)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))))?;

    // The document itself must be readable (row-level rules included).
    can_read_doc(&ctx, &meta, &name).await?;

    let limit = params.limit.unwrap_or(50);
    let timeline =
        activity::get_activity(&mut *super::conn(ctx.pool()).await?, &doctype, &name, limit)
            .await
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": e.to_string()})),
                )
            })?;

    Ok(Json(json!({ "data": timeline })))
}

#[derive(Debug, Deserialize)]
pub struct CommentBody {
    pub content: String,
}

/// POST /api/activity/:doctype/:name/comment — add a comment
pub async fn add_comment(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((doctype, name)): Path<(String, String)>,
    Json(body): Json<CommentBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    // Check read permission on the doctype
    let meta = state
        .cache
        .get_effective_meta(&state.registry, &state.pool, &doctype)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))))?;

    // The document itself must be readable (row-level rules included).
    can_read_doc(&ctx, &meta, &name).await?;

    activity::add_comment(
        &mut *super::conn(ctx.pool()).await?,
        &doctype,
        &name,
        &ctx.user,
        &body.content,
    )
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
    })?;

    Ok(Json(json!({ "message": "Comment added" })))
}

/// Whether the user can read this document, with all permission rules.
async fn can_read_doc(
    ctx: &RequestContext,
    meta: &loom_core::doctype::Meta,
    name: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    loom_core::doctype::controller::get(ctx, meta, name)
        .await
        .map(|_| ())
        .map_err(|e| {
            let status = match e {
                loom_core::LoomError::PermissionDenied(_)
                | loom_core::LoomError::NotGranted { .. } => StatusCode::FORBIDDEN,
                loom_core::LoomError::NotFound { .. } => StatusCode::NOT_FOUND,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (status, Json(json!({"error": e.to_string()})))
        })
}
