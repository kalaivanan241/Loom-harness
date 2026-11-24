//! Changeset review: preview, test, approve, reject, apply, roll back, edit.
//! System Managers only.

use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use loom_core::changeset::{self, ChangesetOp};
use loom_core::context::RequestContext;

use crate::server::AppState;

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn err(e: loom_core::LoomError) -> (StatusCode, Json<Value>) {
    let status = match &e {
        loom_core::LoomError::NotFound { .. } => StatusCode::NOT_FOUND,
        loom_core::LoomError::Validation(_) => StatusCode::BAD_REQUEST,
        loom_core::LoomError::PermissionDenied(_) | loom_core::LoomError::NotGranted { .. } => {
            StatusCode::FORBIDDEN
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(json!({ "error": e.to_string(), "error_type": e.error_type() })),
    )
}

fn view(cs: &changeset::Changeset) -> Value {
    json!({
        "name": cs.name,
        "title": cs.title,
        "status": cs.status.as_str(),
        "operations": cs.operations,
        "diff": cs.diff,
        "migration_preview": cs.migration_preview,
        "destructive": cs.destructive,
        "test_results": cs.test_results,
        "tests_passed": cs.tests_passed,
        // Scripts' tests, and the tests of a plugin it installs or upgrades.
        "has_tests": cs.operations.iter().any(|o| {
            matches!(o, ChangesetOp::SetScript { .. }) || changeset::needs_plugin_tests(o)
        }),
        "proposed_by": cs.proposed_by,
        "approved_by": cs.approved_by,
        "session": cs.session,
        "apps": cs.operations.iter().filter_map(|o| match o {
            ChangesetOp::SetWorkspace { app } => Some(app.name.clone()),
            _ => None,
        }).collect::<Vec<_>>(),
    })
}

/// Bring this process up to date after an apply or rollback, and tell
/// connected clients.
pub async fn after_change(
    state: &AppState,
    changed: &std::collections::BTreeMap<String, Option<loom_core::doctype::Meta>>,
) {
    if let Err(e) =
        changeset::reload(&state.pool, &state.registry, &state.hook_runner, changed).await
    {
        tracing::error!("reloading after a changeset failed: {}", e);
    }
    state.cache.clear_all().await;
    for name in changed.keys() {
        state
            .realtime
            .publish_doc_update("DocType", name, "updated");
    }
}

pub async fn get(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
) -> ApiResult {
    super::require_system_manager(&ctx)?;
    let mut conn = super::conn(&state.pool).await?;
    let cs = changeset::load(&mut conn, &ctx, &name).await.map_err(err)?;
    Ok(Json(json!({ "data": view(&cs) })))
}

pub async fn test(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
) -> ApiResult {
    super::require_system_manager(&ctx)?;
    let mut conn = super::conn(&state.pool).await?;
    let (cs, _) = changeset::run_tests(&mut conn, &ctx, &name, state.hook_runner.limits())
        .await
        .map_err(err)?;
    state
        .realtime
        .publish_doc_update(changeset::CHANGESET, &name, "updated");
    Ok(Json(json!({ "data": view(&cs) })))
}

pub async fn approve(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
) -> ApiResult {
    super::require_system_manager(&ctx)?;
    let mut tx = super::begin(&state.pool).await?;
    let cs = changeset::approve(&mut tx, &ctx, &name)
        .await
        .map_err(err)?;
    tx.commit().await.map_err(|e| err(e.into()))?;
    state
        .realtime
        .publish_doc_update(changeset::CHANGESET, &name, "updated");
    Ok(Json(json!({ "data": view(&cs) })))
}

pub async fn reject(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
) -> ApiResult {
    super::require_system_manager(&ctx)?;
    let mut tx = super::begin(&state.pool).await?;
    let cs = changeset::reject(&mut tx, &ctx, &name).await.map_err(err)?;
    tx.commit().await.map_err(|e| err(e.into()))?;
    state
        .realtime
        .publish_doc_update(changeset::CHANGESET, &name, "updated");
    Ok(Json(json!({ "data": view(&cs) })))
}

/// POST /api/changeset/:name/draft-again: a rolled-back or rejected
/// changeset's operations in a new draft.
pub async fn draft_again(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
) -> ApiResult {
    super::require_system_manager(&ctx)?;
    let mut tx = super::begin(&state.pool).await?;
    let (cs, _) = changeset::draft_again(&mut tx, &ctx, &name)
        .await
        .map_err(err)?;
    tx.commit().await.map_err(|e| err(e.into()))?;
    state
        .realtime
        .publish_doc_update(changeset::CHANGESET, &cs.name, "created");
    Ok(Json(json!({ "data": view(&cs) })))
}

#[derive(Debug, Default, Deserialize)]
pub struct ConfirmBody {
    #[serde(default)]
    pub confirm_destructive: bool,
}

pub async fn apply(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    body: Option<Json<ConfirmBody>>,
) -> ApiResult {
    super::require_system_manager(&ctx)?;
    let confirm = body.map(|b| b.confirm_destructive).unwrap_or(false);
    let mut tx = super::begin(&state.pool).await?;
    let (cs, resolved) = changeset::apply(&mut tx, &ctx, &name, confirm, false)
        .await
        .map_err(err)?;
    tx.commit().await.map_err(|e| err(e.into()))?;
    after_change(&state, &resolved.doctypes).await;
    state
        .realtime
        .publish_doc_update(changeset::CHANGESET, &name, "updated");
    Ok(Json(json!({ "data": view(&cs) })))
}

pub async fn rollback(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    body: Option<Json<ConfirmBody>>,
) -> ApiResult {
    super::require_system_manager(&ctx)?;
    let confirm = body.map(|b| b.confirm_destructive).unwrap_or(false);
    let mut tx = super::begin(&state.pool).await?;
    let (cs, snap) = changeset::rollback(&mut tx, &ctx, &name, confirm)
        .await
        .map_err(err)?;
    tx.commit().await.map_err(|e| err(e.into()))?;
    let mut changed = snap.doctypes.clone();
    for (k, v) in &snap.applied {
        if !snap.doctypes.get(k).is_some_and(|b| b.is_some()) && v.is_some() {
            changed.insert(k.clone(), None);
        }
    }
    after_change(&state, &changed).await;
    state
        .realtime
        .publish_doc_update(changeset::CHANGESET, &name, "updated");
    Ok(Json(
        json!({ "data": view(&cs), "rollback_destructive": changeset::engine::rollback_destructive(&snap) }),
    ))
}

#[derive(Debug, Deserialize)]
pub struct OperationsBody {
    pub operations: Vec<ChangesetOp>,
}

/// The reviewer's "Edit": replace the operations of a draft.
pub async fn set_operations(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(name): Path<String>,
    Json(body): Json<OperationsBody>,
) -> ApiResult {
    super::require_system_manager(&ctx)?;
    let mut tx = super::begin(&state.pool).await?;
    let (cs, _) = changeset::set_operations(&mut tx, &ctx, &name, body.operations)
        .await
        .map_err(err)?;
    tx.commit().await.map_err(|e| err(e.into()))?;
    state
        .realtime
        .publish_doc_update(changeset::CHANGESET, &name, "updated");
    Ok(Json(json!({ "data": view(&cs) })))
}
