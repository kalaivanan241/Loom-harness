//! The assistant's HTTP API. Responses stream as server-sent events.

use std::convert::Infallible;

use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
    Json,
};
use futures_util::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc::unbounded_channel;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_stream::StreamExt;

use loom_core::context::RequestContext;

use crate::assistant::agent::{self, AgentEvent};
use crate::server::AppState;

type ApiError = (StatusCode, Json<Value>);

fn db(e: sqlx::Error) -> ApiError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": e.to_string() })),
    )
}

/// GET /api/assistant/status
pub async fn status(State(state): State<AppState>) -> Json<Value> {
    let a = &state.assistant;
    Json(json!({ "data": {
        "enabled": a.provider.is_some(),
        "model": a.provider.as_ref().map(|p| p.model().to_string()),
        "reason": a.disabled_reason,
        "limits": a.limits,
    }}))
}

#[derive(Debug, Default, Deserialize)]
pub struct NewSession {
    #[serde(default)]
    pub title: String,
}

/// POST /api/assistant/sessions
pub async fn create_session(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    body: Option<Json<NewSession>>,
) -> Result<Json<Value>, ApiError> {
    let model = state
        .assistant
        .provider
        .as_ref()
        .map(|p| p.model().to_string())
        .unwrap_or_default();
    let title = body.map(|b| b.title.clone()).unwrap_or_default();
    let id = agent::create_session(&state.pool, &ctx.user, &title, &model)
        .await
        .map_err(db)?;
    Ok(Json(json!({ "data": { "id": id } })))
}

/// GET /api/assistant/sessions
pub async fn list_sessions(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({ "data": agent::list_sessions(&state.pool, &ctx.user).await.map_err(db)? }),
    ))
}

async fn own(state: &AppState, ctx: &RequestContext, id: &str) -> Result<(), ApiError> {
    match agent::session_owner(&state.pool, id).await.map_err(db)? {
        Some(owner) if owner == ctx.user || ctx.has_role("System Manager") => Ok(()),
        Some(_) => Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "This conversation belongs to someone else" })),
        )),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Conversation not found" })),
        )),
    }
}

/// GET /api/assistant/sessions/:id — the conversation so far.
pub async fn get_session(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    own(&state, &ctx, &id).await?;
    let messages = agent::messages(&state.pool, &id).await.map_err(db)?;
    Ok(Json(json!({ "data": { "id": id, "messages": messages } })))
}

#[derive(Debug, Deserialize)]
pub struct UserMessage {
    pub content: String,
}

/// POST /api/assistant/sessions/:id/messages — process a message, streaming
/// `AgentEvent`s as server-sent events.
pub async fn send_message(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
    Json(body): Json<UserMessage>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    own(&state, &ctx, &id).await?;
    if body.content.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Message is empty" })),
        ));
    }
    if state.assistant.provider.is_none() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(
                json!({ "error": state.assistant.disabled_reason.clone().unwrap_or_else(|| "The assistant is not configured".into()) }),
            ),
        ));
    }
    let (tx, rx) = unbounded_channel::<AgentEvent>();
    tokio::spawn(async move {
        let limits = state.hook_runner.limits();
        let plugin_tools = state.plugins.as_ref().map(|p| {
            std::sync::Arc::new(loom_plugin::tools::PluginTools::new(
                p.registry().clone(),
                state.hook_runner.clone(),
            )) as std::sync::Arc<dyn loom_core::ai::ToolSource>
        });
        match agent::run(
            &state.assistant,
            &ctx,
            &id,
            body.content,
            limits,
            plugin_tools,
            &tx,
        )
        .await
        {
            Ok(()) if state.assistant.auto_apply() && ctx.has_role("System Manager") => {
                match auto_apply(&state, &ctx, &id).await {
                    Ok(Some((cs, route))) => {
                        let _ = tx.send(AgentEvent::Applied {
                            changeset: cs,
                            route,
                        });
                    }
                    Ok(None) => {}
                    Err(message) => {
                        let _ = tx.send(AgentEvent::Error {
                            message: format!("auto-apply skipped: {}", message),
                        });
                    }
                }
            }
            Ok(()) => {}
            Err(message) => {
                let _ = tx.send(AgentEvent::Error { message });
            }
        }
        let _ = tx.send(AgentEvent::Done);
    });
    let stream = UnboundedReceiverStream::new(rx).map(|e| {
        Ok(Event::default().data(serde_json::to_string(&e).unwrap_or_else(|_| "{}".into())))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

/// Developer-mode auto-apply: run the session draft's tests, then approve
/// and apply it if they pass and nothing is destructive.
async fn auto_apply(
    state: &AppState,
    ctx: &RequestContext,
    session: &str,
) -> Result<Option<(String, Option<String>)>, String> {
    use loom_core::changeset;
    let name: Option<String> = sqlx::query_scalar(
        "SELECT id FROM \"changeset\" WHERE session = $1 AND status = 'Draft' ORDER BY creation DESC LIMIT 1",
    )
    .bind(session)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| e.to_string())?;
    let Some(name) = name else { return Ok(None) };
    let mut conn = state.pool.acquire().await.map_err(|e| e.to_string())?;
    let (cs, _) = changeset::run_tests(&mut conn, ctx, &name, state.hook_runner.limits())
        .await
        .map_err(|e| e.to_string())?;
    let has_tests = cs
        .operations
        .iter()
        .any(|o| matches!(o, changeset::ChangesetOp::SetScript { .. }));
    if has_tests && !cs.tests_passed {
        return Err("the script tests did not pass".into());
    }
    if cs.destructive {
        return Err("the changeset is destructive and needs a human review".into());
    }
    drop(conn);
    let mut tx = state.pool.begin().await.map_err(|e| e.to_string())?;
    changeset::approve(&mut tx, ctx, &name)
        .await
        .map_err(|e| e.to_string())?;
    let (cs, resolved) = changeset::apply(&mut tx, ctx, &name, false, false)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    super::changeset::after_change(state, &resolved.doctypes).await;
    let route = cs.operations.iter().find_map(|o| match o {
        changeset::ChangesetOp::SetWorkspace { app } => Some(format!("/app/{}", app.name)),
        _ => None,
    });
    Ok(Some((name, route)))
}
