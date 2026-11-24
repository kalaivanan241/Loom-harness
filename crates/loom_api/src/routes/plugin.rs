//! Plugin HTTP routes. `/api/p/<namespace>/<path>` is behind sign-in and
//! the plugin acts for the user; `/api/public/<namespace>/<path>` is open
//! (webhooks) and the plugin acts as its own service user.

use std::collections::BTreeMap;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use loom_core::context::RequestContext;
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::{Invocation, Lane, PluginError};
use serde_json::{json, Value};

use crate::server::AppState;

type Params = (String, String);

pub async fn user_route(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((namespace, path)): Path<Params>,
    method: Method,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle(
        state,
        Some(ctx),
        namespace,
        path,
        method,
        query,
        headers,
        body,
    )
    .await
}

pub async fn public_route(
    State(state): State<AppState>,
    Path((namespace, path)): Path<Params>,
    method: Method,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle(state, None, namespace, path, method, query, headers, body).await
}

#[allow(clippy::too_many_arguments)]
async fn handle(
    state: AppState,
    person: Option<RequestContext>,
    namespace: String,
    path: String,
    method: Method,
    query: BTreeMap<String, String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let not_found = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "No such plugin route", "error_type": "NotFound" })),
        )
            .into_response()
    };
    let Some(plugins) = &state.plugins else {
        return not_found();
    };
    let registry = plugins.registry();
    let path = format!("/{path}");
    let Some((route, params)) = registry.route(&namespace, method.as_str(), &path) else {
        return not_found();
    };
    // A public route is only served under /api/public, a signed-in one only
    // under /api/p.
    if route.public != person.is_none() {
        return not_found();
    }
    if body.len() > route.max_body {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": format!("The body is larger than {} bytes", route.max_body), "error_type": "TooLarge" })),
        )
            .into_response();
    }

    let req = loom_plugin::http::request(loom_plugin::http::Incoming {
        method: method.as_str(),
        path: &path,
        user: person.as_ref().map(|p| p.user.as_str()),
        params,
        query,
        headers: headers
            .iter()
            .map(|(n, v)| (n.as_str().to_string(), v.as_bytes().to_vec()))
            .collect(),
        body: &body,
    });

    let plugin = route.handler.plugin.clone();
    let ctx = match &person {
        Some(person) => serve::acting_for(person, &plugin),
        None => serve::service_user(
            &RequestContext::system(state.pool.clone(), state.registry.clone()),
            &plugin,
        ),
    };
    let env = CallEnv::new(
        ctx,
        state.hook_runner.as_ref(),
        Phase::Free,
        plugin.clone(),
        registry,
    );
    // Anyone can call a public route: its failures don't trip the breaker.
    let env = if person.is_none() {
        env.anonymous()
    } else {
        env
    };
    let inv = Invocation::new(
        route.handler.id,
        vec![req],
        Phase::Free.limits(Lane::Interactive),
    );
    match serve::invoke(&mut Conn::Pool(&state.pool), &env, Lane::Interactive, inv).await {
        Ok(out) => respond(out),
        Err(e) if loom_plugin::http::thrown_response(&e).is_some() => {
            respond(loom_plugin::http::thrown_response(&e).unwrap_or_default())
        }
        Err(PluginError::Busy { retry_after }) => {
            let mut res = (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "The plugin is busy; try again shortly", "error_type": "Busy" })),
            )
                .into_response();
            if let Ok(v) = HeaderValue::from_str(&retry_after.as_secs().max(1).to_string()) {
                res.headers_mut().insert(header::RETRY_AFTER, v);
            }
            res
        }
        Err(e) => {
            let id = uuid::Uuid::new_v4().simple().to_string();
            tracing::error!(plugin = %plugin.name(), error_id = %id, "{} {} failed: {}", method, path, e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "error": format!("The plugin failed (error {id})"),
                    "error_type": "PluginError",
                    "error_id": id,
                })),
            )
                .into_response()
        }
    }
}

fn respond(out: Value) -> Response {
    let out = loom_plugin::http::response(out);
    let mut res = Response::new(Body::from(out.body));
    *res.status_mut() =
        StatusCode::from_u16(out.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let h = res.headers_mut();
    if let Some(ct) = out.content_type {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    }
    for (name, value) in out.headers {
        if let (Ok(n), Ok(v)) = (HeaderName::try_from(name), HeaderValue::from_str(&value)) {
            h.insert(n, v);
        }
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}
