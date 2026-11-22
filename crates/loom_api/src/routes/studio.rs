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
    for name in &session.sandbox.table_names() {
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

/// The Studio and an open session of the caller's, or the response.
async fn owned<'a>(
    state: &'a AppState,
    ctx: &RequestContext,
    id: &str,
) -> Result<&'a Studio, Box<Response>> {
    let studio = studio(state, ctx)?;
    studio
        .owned(id, &ctx.user)
        .await
        .map_err(|e| Box::new(studio_error(e)))?;
    Ok(studio)
}

/// GET /api/studio/:id/files
pub async fn files(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match owned(&state, &ctx, &id).await {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match loom_plugin::studio::workspace::list(studio.site(), &id).await {
        Ok(data) => Json(json!({ "data": data })).into_response(),
        Err(e) => studio_error(e),
    }
}

/// GET /api/studio/:id/files/*path
pub async fn read_file(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((id, path)): Path<(String, String)>,
) -> Response {
    let studio = match owned(&state, &ctx, &id).await {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match loom_plugin::studio::workspace::read(studio.site(), &id, &path).await {
        Ok(content) => Json(json!({ "path": path, "content": content })).into_response(),
        Err(e) => studio_error(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct FileBody {
    pub content: String,
}

/// PUT /api/studio/:id/files/*path
pub async fn write_file(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((id, path)): Path<(String, String)>,
    Json(body): Json<FileBody>,
) -> Response {
    let studio = match owned(&state, &ctx, &id).await {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match loom_plugin::studio::workspace::write(studio.site(), &id, &ctx.user, &path, &body.content)
        .await
    {
        Ok(()) => Json(json!({ "path": path })).into_response(),
        Err(e) => studio_error(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct EditBody {
    pub old: String,
    pub new: String,
}

/// PATCH /api/studio/:id/files/*path: replace one occurrence of `old`.
pub async fn edit_file(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((id, path)): Path<(String, String)>,
    Json(body): Json<EditBody>,
) -> Response {
    let studio = match owned(&state, &ctx, &id).await {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match loom_plugin::studio::workspace::edit(
        studio.site(),
        &id,
        &ctx.user,
        &path,
        &body.old,
        &body.new,
    )
    .await
    {
        Ok(()) => Json(json!({ "path": path })).into_response(),
        Err(e) => studio_error(e),
    }
}

/// DELETE /api/studio/:id/files/*path
pub async fn delete_file(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((id, path)): Path<(String, String)>,
) -> Response {
    let studio = match owned(&state, &ctx, &id).await {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match loom_plugin::studio::workspace::delete(studio.site(), &id, &ctx.user, &path).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => studio_error(e),
    }
}

/// POST /api/studio/:id/build: type-check and bundle the workspace in the
/// build sandbox; errors come back structured.
pub async fn build(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.build(&id, &ctx.user).await {
        Ok(out) => Json(out).into_response(),
        Err(e) => studio_error(e),
    }
}

/// POST /api/studio/:id/load: load the last passing build into the sandbox.
pub async fn load(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.load(&id, &ctx.user).await {
        Ok(out) => Json(out).into_response(),
        Err(e) => studio_error(e),
    }
}

/// GET /api/studio/:id/inspect: the loaded plugin's state, service graph,
/// registrations, host calls, logs, resource use and last test report.
pub async fn inspect(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.inspect(&id, &ctx.user).await {
        Ok(out) => Json(out).into_response(),
        Err(e) => studio_error(e),
    }
}

/// POST /api/studio/:id/tests: run the last passing build's tests.
pub async fn tests(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.run_tests(&id, &ctx.user).await {
        Ok(report) => Json(json!(report)).into_response(),
        Err(e) => studio_error(e),
    }
}

/// POST /api/studio/:id/simulate: make something happen in the sandbox (a
/// document event, a save, a route call, a job, the clock moving on).
pub async fn simulate(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
    Json(sim): Json<loom_plugin::studio::Simulation>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.simulate(&id, &ctx.user, sim).await {
        Ok(out) => Json(out).into_response(),
        Err(e) => studio_error(e),
    }
}

#[derive(serde::Deserialize)]
pub struct RunCode {
    code: String,
}

/// POST /api/studio/:id/run: run a JavaScript snippet as the loaded plugin.
pub async fn run_code(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
    Json(body): Json<RunCode>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.run_code(&id, &ctx.user, &body.code).await {
        Ok(out) => Json(out).into_response(),
        Err(e) => studio_error(e),
    }
}

#[derive(Deserialize)]
pub struct StudioMessage {
    content: String,
}

/// POST /api/studio/:id/messages: a message to the Studio agent, its work
/// streamed as server-sent events (the assistant's events).
pub async fn send_message(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
    Json(body): Json<StudioMessage>,
) -> Response {
    use crate::assistant::agent::AgentEvent;
    use axum::response::sse::{Event, KeepAlive, Sse};
    use tokio_stream::StreamExt;
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    if let Err(e) = studio.owned(&id, &ctx.user).await {
        return studio_error(e);
    }
    if body.content.trim().is_empty() {
        return refuse(
            StatusCode::BAD_REQUEST,
            "The message is empty",
            "ValidationError",
        );
    }
    let assistant = state
        .studio_assistant
        .clone()
        .unwrap_or_else(|| state.assistant.clone());
    if assistant.provider.is_none() {
        let reason = assistant
            .disabled_reason
            .clone()
            .unwrap_or_else(|| "The assistant is not configured".into());
        return refuse(StatusCode::SERVICE_UNAVAILABLE, reason, "Unavailable");
    }
    let studio = state.studio.clone().expect("checked by studio()");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<AgentEvent>();
    tokio::spawn(async move {
        if let Err(message) =
            crate::assistant::studio::message(&assistant, studio, &ctx, &id, body.content, &tx)
                .await
        {
            let _ = tx.send(AgentEvent::Error { message });
        }
        let _ = tx.send(AgentEvent::Done);
    });
    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx).map(|e| {
        Ok::<_, std::convert::Infallible>(
            Event::default().data(serde_json::to_string(&e).unwrap_or_else(|_| "{}".into())),
        )
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// GET /api/studio/:id/messages: the conversation with the Studio agent.
pub async fn messages(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let ai = match studio.ai_session(&id, &ctx.user).await {
        Ok(ai) => ai,
        Err(e) => return studio_error(e),
    };
    let messages = match ai {
        None => Vec::new(),
        Some(ai) => match crate::assistant::agent::messages(&state.pool, &ai).await {
            Ok(m) => m,
            Err(e) => return studio_error(StudioError::Internal(e.to_string())),
        },
    };
    Json(json!({ "messages": messages })).into_response()
}

#[derive(Deserialize, Default)]
pub struct Propose {
    #[serde(default)]
    title: Option<String>,
}

/// POST /api/studio/:id/propose: build, test, dry-run and draft the
/// changeset that installs (or upgrades) the session's plugin.
pub async fn propose(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
    body: Option<Json<Propose>>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let body = body.map(|b| b.0).unwrap_or_default();
    match studio.propose(&ctx, &id, body.title.as_deref()).await {
        Ok(out) => Json(out).into_response(),
        Err(e) => studio_error(e),
    }
}

/// GET /api/studio/proposals/:changeset: the test report and dry run a
/// Studio proposal was made with (404 when Studio didn't propose it).
pub async fn proposal(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(changeset): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.proposal(&changeset).await {
        Ok(Some(p)) => Json(p).into_response(),
        Ok(None) => refuse(
            StatusCode::NOT_FOUND,
            "Studio didn't propose this changeset",
            "NotFound",
        ),
        Err(e) => studio_error(e),
    }
}

/// GET /api/studio/:id/types: TypeScript for the editor: the SDK, the test
/// library, and the site's DocTypes as the build sees them.
pub async fn types(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.site_types(&id, &ctx.user).await {
        Ok(site) => Json(json!({
            "sdk": loom_plugin::sdk::sdk_dts(),
            "test": include_str!("../../../../packages/plugin-test/index.d.ts"),
            "manifest_schema": serde_json::from_str::<Value>(include_str!("../../../../packages/plugin-sdk/manifest.schema.json")).unwrap_or(Value::Null),
            "site": site,
        }))
        .into_response(),
        Err(e) => studio_error(e),
    }
}

/// GET /api/studio/:id/installed: the installed version's sources, when
/// the session works on an installed plugin (404 otherwise).
pub async fn installed(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Response {
    let studio = match studio(&state, &ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    match studio.installed(&id, &ctx.user).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => refuse(
            StatusCode::NOT_FOUND,
            "This session isn't working on an installed plugin",
            "NotFound",
        ),
        Err(e) => studio_error(e),
    }
}
