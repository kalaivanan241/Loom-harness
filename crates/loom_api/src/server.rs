use std::sync::Arc;

use axum::{
    extract::{Extension, Request},
    http::StatusCode,
    middleware::{self, Next},
    response::{Html, IntoResponse},
    routing::{any, delete, get, post, put},
    Json, Router,
};
use sqlx::PgPool;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use loom_core::doctype::DocTypeRegistry;
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::manager::PluginManager;

use crate::cache::AppCache;
use crate::middleware::{auth, security};
use crate::realtime::{self, RealtimeHub};
use crate::routes::{
    self, activity, config, customize, doctype, method, resource, settings, upload,
};

/// The most any plugin route accepts; each route has its own, smaller,
/// limit (1 MB unless it sets `maxBody`).
const PLUGIN_BODY_LIMIT: usize = 10 * 1024 * 1024;

/// Shared application state accessible by all handlers.
#[derive(Debug, Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub registry: Arc<DocTypeRegistry>,
    /// Rhai scripts, then plugin hooks.
    pub hook_runner: Arc<CompositeHookRunner>,
    /// Installed plugins; `None` where plugins are not set up (tools,
    /// most tests).
    pub plugins: Option<Arc<PluginManager>>,
    pub realtime: RealtimeHub,
    pub cache: AppCache,
    pub assistant: Arc<crate::assistant::Assistant>,
    /// Plugin Studio; `None` where it isn't set up.
    pub studio: Option<Arc<loom_plugin::studio::Studio>>,
    /// Plugin Studio's agent's model, when it isn't the assistant's (a
    /// replay transcript of its own).
    pub studio_assistant: Option<Arc<crate::assistant::Assistant>>,
}

/// Reload DocTypes and scripts when another process applies or rolls back
/// a changeset (it sends `NOTIFY loom_meta_changed`).
pub fn spawn_meta_listener(state: AppState) {
    tokio::spawn(async move {
        loop {
            match sqlx::postgres::PgListener::connect_with(&state.pool).await {
                Ok(mut listener) => {
                    if listener.listen("loom_meta_changed").await.is_err() {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        continue;
                    }
                    while let Ok(_n) = listener.recv().await {
                        if let Err(e) = state.registry.load_from_database(&state.pool).await {
                            tracing::error!("reloading DocTypes failed: {}", e);
                        }
                        if let Err(e) = state
                            .hook_runner
                            .load_scripts_from_database(&state.pool)
                            .await
                        {
                            tracing::error!("reloading scripts failed: {}", e);
                        }
                        state.cache.clear_all().await;
                    }
                }
                Err(e) => tracing::warn!("meta listener: {}", e),
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
}

/// Forward `NOTIFY loom_notification` (a plugin disabled by the circuit
/// breaker, from any process) to the people it names, as a realtime toast.
pub fn spawn_notification_listener(state: AppState) {
    tokio::spawn(async move {
        loop {
            match sqlx::postgres::PgListener::connect_with(&state.pool).await {
                Ok(mut listener) => {
                    if listener.listen("loom_notification").await.is_ok() {
                        while let Ok(n) = listener.recv().await {
                            if let Ok(data) = serde_json::from_str(n.payload()) {
                                state.realtime.publish("notification", data);
                            }
                        }
                    }
                }
                Err(e) => tracing::warn!("notification listener: {}", e),
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
}

/// Forward plugins' realtime messages (`ctx.realtime.publish`, from any
/// process) to the sockets listening to their topic.
pub fn spawn_realtime_listener(state: AppState) {
    tokio::spawn(async move {
        loop {
            match sqlx::postgres::PgListener::connect_with(&state.pool).await {
                Ok(mut listener) => {
                    if listener
                        .listen(loom_plugin::realtime::CHANNEL)
                        .await
                        .is_ok()
                    {
                        while let Ok(n) = listener.recv().await {
                            if let Some(message) =
                                loom_plugin::realtime::resolve(&state.pool, n.payload()).await
                            {
                                state
                                    .realtime
                                    .publish(crate::realtime::PLUGIN_EVENT, message);
                            }
                        }
                    }
                }
                Err(e) => tracing::warn!("realtime listener: {}", e),
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
}

/// Tell desk sessions when this process's plugins change (enabled,
/// disabled, trusted code withdrawn), so they reload their pages, slots and
/// field types.
pub fn spawn_plugin_change_forwarder(state: AppState) {
    let Some(plugins) = state.plugins.clone() else {
        return;
    };
    let mut changes = plugins.subscribe();
    tokio::spawn(async move {
        // A lagged receiver still means something changed.
        while let Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) =
            changes.recv().await
        {
            state
                .realtime
                .publish("plugins_changed", serde_json::json!({}));
        }
    });
}

/// Build the Axum router with all API routes.
pub fn build_router(state: AppState, frontend_dir: Option<String>) -> Router {
    // Build auth middleware that captures state
    let auth_state = state.clone();
    let auth_layer = middleware::from_fn(move |req: Request, next: Next| {
        let s = auth_state.clone();
        async move { auth::inject_context(s, req, next).await }
    });

    // Auth routes — public, no auth middleware
    let public = Router::new()
        .route("/api/health", get(health_check))
        .route("/api/auth/login", post(routes::auth::login))
        .route("/api/auth/logout", post(routes::auth::logout))
        .route("/api/auth/signup", post(routes::auth::signup))
        // Theme config is public (read-only)
        .route("/api/config/theme", get(config::get_theme))
        // Plugin pages' files: public and versioned
        .route(
            "/api/plugin-ui/:namespace/:version/*path",
            get(routes::plugin_ui::file),
        )
        // Plugin routes with auth: "public" (webhooks)
        .route(
            "/api/public/:namespace/*path",
            any(routes::plugin::public_route)
                .layer(axum::extract::DefaultBodyLimit::max(PLUGIN_BODY_LIMIT)),
        )
        .layer(TraceLayer::new_for_http())
        .with_state(state.clone());

    // Protected routes — require auth
    let protected = Router::new()
        // Resource CRUD routes
        .route("/api/resource/:doctype", get(resource::get_list))
        .route("/api/resource/:doctype", post(resource::insert_doc))
        .route("/api/resource/:doctype/:name", get(resource::get_doc))
        .route("/api/resource/:doctype/:name", put(resource::update_doc))
        .route("/api/resource/:doctype/:name", delete(resource::delete_doc))
        // Submit / Cancel
        .route(
            "/api/resource/:doctype/:name/submit",
            post(resource::submit_doc),
        )
        .route(
            "/api/resource/:doctype/:name/cancel",
            post(resource::cancel_doc),
        )
        .route(
            "/api/resource/:doctype/:name/amend",
            post(resource::amend_doc),
        )
        .route(
            "/api/resource/:doctype/:name/workflow",
            get(resource::workflow_status).post(resource::workflow_action),
        )
        // Counts and sums for dashboards
        .route("/api/aggregate/:doctype", get(resource::aggregate))
        // A DocType's list views (table, board, gallery, timeline)
        .route(
            "/api/list-views/:doctype",
            get(routes::list_views::list).post(routes::list_views::create),
        )
        .route(
            "/api/list-views/:doctype/:id",
            put(routes::list_views::update).delete(routes::list_views::remove),
        )
        // Changeset review
        .route("/api/changeset/:name", get(routes::changeset::get))
        .route("/api/changeset/:name/test", post(routes::changeset::test))
        .route(
            "/api/changeset/:name/approve",
            post(routes::changeset::approve),
        )
        .route(
            "/api/changeset/:name/reject",
            post(routes::changeset::reject),
        )
        .route("/api/changeset/:name/apply", post(routes::changeset::apply))
        .route(
            "/api/changeset/:name/draft-again",
            post(routes::changeset::draft_again),
        )
        .route(
            "/api/changeset/:name/rollback",
            post(routes::changeset::rollback),
        )
        .route(
            "/api/changeset/:name/operations",
            put(routes::changeset::set_operations),
        )
        // Assistant
        .route("/api/assistant/status", get(routes::assistant::status))
        .route(
            "/api/assistant/sessions",
            get(routes::assistant::list_sessions),
        )
        .route(
            "/api/assistant/sessions",
            post(routes::assistant::create_session),
        )
        .route(
            "/api/assistant/sessions/:id",
            get(routes::assistant::get_session).patch(routes::assistant::update_session),
        )
        .route(
            "/api/assistant/sessions/:id/messages",
            post(routes::assistant::send_message),
        )
        // DocType meta
        .route("/api/doctype/:name", get(doctype::get_meta))
        .route("/api/doctype/:name/export", post(doctype::export_meta))
        // Customization
        .route("/api/customize/:doctype", get(customize::get_customization))
        .route(
            "/api/customize/:doctype",
            put(customize::save_customization),
        )
        .route(
            "/api/customize/:doctype/export",
            post(customize::export_customization),
        )
        // Apps
        .route("/api/apps", get(doctype::list_apps_handler))
        // Session
        .route("/api/session", get(session_info))
        // Whitelisted methods
        .route("/api/method/:path", post(method::call_method))
        // Plugin routes for signed-in users
        .route(
            "/api/p/:namespace/*path",
            any(routes::plugin::user_route)
                .layer(axum::extract::DefaultBodyLimit::max(PLUGIN_BODY_LIMIT)),
        )
        // Theme config (admin write)
        .route("/api/config/theme", put(config::save_theme))
        // User settings
        .route("/api/settings/:key", get(settings::get_setting))
        .route("/api/settings/:key", put(settings::save_setting))
        // Sidebar
        .route("/api/sidebar", get(settings::get_sidebar))
        // Plugin pages
        .route("/api/plugins/pages", get(settings::get_plugin_pages))
        // Plugin administration (System Managers)
        .route("/api/plugins", get(routes::plugins_admin::list))
        .route("/api/plugins/catalog", get(routes::plugins_admin::catalog))
        .route(
            "/api/plugins/catalog/:name/install",
            post(routes::plugins_admin::install_from_catalog),
        )
        .route(
            "/api/plugins/packages/:sha256/install",
            post(routes::plugins_admin::install_package),
        )
        .route(
            "/api/plugins/:name/secrets/:secret",
            put(routes::plugins_admin::set_secret).delete(routes::plugins_admin::clear_secret),
        )
        .route("/api/plugins/ui", get(routes::plugin_ui::list))
        // Plugin Studio
        .route(
            "/api/studio/sessions",
            get(routes::studio::list).post(routes::studio::open),
        )
        .route(
            "/api/studio/:id",
            get(routes::studio::get).delete(routes::studio::close),
        )
        .route("/api/studio/:id/http", post(routes::studio::approve_host))
        .route("/api/studio/:id/events", get(routes::studio::events))
        .route("/api/studio/:id/files", get(routes::studio::files))
        .route(
            "/api/studio/:id/files/*path",
            get(routes::studio::read_file)
                .put(routes::studio::write_file)
                .patch(routes::studio::edit_file)
                .delete(routes::studio::delete_file),
        )
        .route("/api/studio/:id/build", post(routes::studio::build))
        .route("/api/studio/:id/load", post(routes::studio::load))
        .route("/api/studio/:id/inspect", get(routes::studio::inspect))
        .route("/api/studio/:id/tests", post(routes::studio::tests))
        .route("/api/studio/:id/simulate", post(routes::studio::simulate))
        .route("/api/studio/:id/run", post(routes::studio::run_code))
        .route("/api/studio/:id/propose", post(routes::studio::propose))
        .route("/api/studio/:id/types", get(routes::studio::types))
        .route("/api/studio/:id/installed", get(routes::studio::installed))
        .route(
            "/api/studio/proposals/:changeset",
            get(routes::studio::proposal),
        )
        .route(
            "/api/studio/:id/messages",
            get(routes::studio::messages).post(routes::studio::send_message),
        )
        .route("/api/plugins/:name/bridge", post(routes::plugin_ui::bridge))
        .route(
            "/api/plugins/:name/navigated",
            post(routes::plugin_ui::navigated),
        )
        .route(
            "/api/plugins/packages",
            post(routes::plugins_admin::upload).layer(axum::extract::DefaultBodyLimit::max(
                loom_plugin::package::MAX_PACKAGE_BYTES,
            )),
        )
        .route(
            "/api/plugins/:name/disable",
            post(routes::plugins_admin::disable),
        )
        .route("/api/plugins/:name/log", get(routes::plugins_admin::log))
        .route(
            "/api/plugins/:name/usage",
            get(routes::plugins_admin::usage),
        )
        .route(
            "/api/plugins/:name/trust",
            post(routes::plugins_admin::trust),
        )
        .route(
            "/api/plugins/:name/export",
            get(routes::plugins_admin::export),
        )
        .route("/api/plugins/:name", get(routes::plugins_admin::detail))
        .route(
            "/api/plugins/dev/load",
            post(routes::plugins_admin::dev_load).layer(axum::extract::DefaultBodyLimit::max(
                loom_plugin::package::MAX_PACKAGE_BYTES,
            )),
        )
        .route(
            "/api/plugins/:name/settings",
            put(routes::plugins_admin::save_settings),
        )
        // Role Permission Manager
        .route(
            "/api/role-permission/:doctype",
            get(customize::get_role_permissions),
        )
        .route(
            "/api/role-permission/:doctype",
            put(customize::save_role_permissions),
        )
        .route(
            "/api/role-permission/:doctype",
            delete(customize::reset_role_permissions),
        )
        .route(
            "/api/role-permission-by-role/:role",
            get(customize::get_permissions_by_role),
        )
        .route("/api/notifications", get(routes::notifications::list))
        .route("/api/notifications/seen", post(routes::notifications::seen))
        // Activity / audit trail
        .route("/api/activity/:doctype/:name", get(activity::get_activity))
        .route(
            "/api/activity/:doctype/:name/comment",
            post(activity::add_comment),
        )
        // File uploads
        .route(
            "/api/upload",
            post(upload::upload_file).layer(axum::extract::DefaultBodyLimit::max(
                security::settings().max_upload_bytes,
            )),
        )
        // Uploaded files are served to signed-in users only, and never run.
        .nest_service("/uploads", ServeDir::new(upload::find_upload_dir()))
        .layer(auth_layer)
        .layer(TraceLayer::new_for_http())
        .with_state(state.clone());

    // WebSocket route — outside auth middleware (WS handles its own auth)
    let ws_routes = Router::new()
        .route("/ws", get(realtime::ws_handler))
        .with_state(state);

    let mut api = public
        .merge(protected)
        .merge(ws_routes)
        .layer(middleware::from_fn(security::upload_headers_for_uploads))
        .layer(middleware::from_fn(security::csrf_guard));
    if let Some(cors) = security::cors_layer() {
        api = api.layer(cors);
    }

    // If a frontend directory is provided, serve static assets from it
    // and fall back to index.html for SPA routes
    if let Some(ref dir) = frontend_dir {
        let spa_dir = dir.clone();
        api.fallback_service(ServeDir::new(dir).fallback(get(move || {
            let d = spa_dir.clone();
            async move { serve_index(&d).await }
        })))
    } else {
        api
    }
}

/// Read and serve index.html for SPA client-side routing fallback
async fn serve_index(dir: &str) -> impl IntoResponse {
    let index_path = std::path::Path::new(dir).join("index.html");
    match tokio::fs::read_to_string(&index_path).await {
        Ok(html) => Html(html).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Frontend not found").into_response(),
    }
}

async fn health_check() -> &'static str {
    "ok"
}

async fn session_info(
    Extension(ctx): Extension<loom_core::context::RequestContext>,
) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "user": ctx.user,
        "roles": ctx.roles,
    }))
}
