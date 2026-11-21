pub mod activity;
pub mod auth;
pub mod config;
pub mod customize;
pub mod doctype;
pub mod method;
pub mod resource;
pub mod settings;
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
