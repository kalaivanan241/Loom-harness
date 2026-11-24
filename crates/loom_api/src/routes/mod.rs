pub mod activity;
pub mod assistant;
pub mod auth;
pub mod changeset;
pub mod config;
pub mod customize;
pub mod doctype;
pub mod list_views;
pub mod method;
pub mod notifications;
pub mod plugin;
pub mod plugin_ui;
pub mod plugins_admin;
pub mod resource;
pub mod settings;
pub mod studio;
pub mod upload;

use axum::{http::StatusCode, Json};
use loom_core::context::RequestContext;
use serde_json::{json, Value};

/// Refuse the request unless the user is an Administrator or System Manager.
///
/// Used by every route that changes schema, permissions or server-side
/// scripts: those are equivalent to running code on the server.
pub(crate) fn require_system_manager(
    ctx: &RequestContext,
) -> Result<(), (StatusCode, Json<Value>)> {
    if ctx.has_role("System Manager") {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "Only a System Manager can do this",
                "error_type": "PermissionError"
            })),
        ))
    }
}

/// Take a connection from the pool, mapping failure to a 503.
pub(crate) async fn conn(
    pool: &sqlx::PgPool,
) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, (StatusCode, Json<Value>)> {
    pool.acquire().await.map_err(|e| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": format!("Database unavailable: {}", e) })),
        )
    })
}

/// Begin a transaction, mapping failure to a 503.
pub(crate) async fn begin(
    pool: &sqlx::PgPool,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, (StatusCode, Json<Value>)> {
    pool.begin().await.map_err(|e| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": format!("Database unavailable: {}", e) })),
        )
    })
}
