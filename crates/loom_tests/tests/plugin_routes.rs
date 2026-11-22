//! Plugin HTTP routes, and acceptance test 7: 100 concurrent requests are
//! served within the plugin's concurrency limit, and no invocation sees
//! another's state.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::doctype::RhaiHookRunner;
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::manager::{InstallRequest, ManagerConfig, PluginManager};
use loom_plugin::{manifest, HostConfig, PluginHost, PoolConfig};
use loom_tests::*;
use serde_json::{json, Value};

const SHOP: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";
// One per runtime: shared by every invocation that runtime serves.
let current = null;
export default definePlugin({
  setup(ctx) {
    ctx.api.get("/slow/:id", async (req) => {
      current = req.params.id;
      await ctx.kv.get("tick");
      await ctx.kv.get("tock");
      return { id: req.params.id, sawOwn: current === req.params.id };
    }, { auth: "public" });
    ctx.api.post("/echo", (req) => ({
      status: 201,
      headers: { "x-shop": "yes", "set-cookie": "sid=stolen", "access-control-allow-origin": "*" },
      body: { user: req.user, json: req.json, query: req.query, sawCookie: "cookie" in req.headers },
    }));
    ctx.api.get("/fails", () => { throw new Error("secret detail"); }, { auth: "public" });
    ctx.api.get("/text", () => ({ body: "plain" }), { auth: "public" });
  },
});
"#;

async fn app(db: &TestDb) -> (axum::Router, Arc<PluginManager>) {
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let config = ManagerConfig {
        pool: PoolConfig {
            interactive: 4,
            max_waiting: 128,
            ..PoolConfig::default()
        },
        ..ManagerConfig::default()
    };
    let plugins = Arc::new(PluginManager::new(host, db.pool.clone(), config));
    let m = json!({
        "name": "shop", "version": "1.0.0", "title": "Shop", "loom_api": "^1", "namespace": "shop",
        "requires": ["api@1", "kv@1"],
        "permissions": ["api:public:/slow/:id", "api:auth:/echo", "api:public:/fails", "api:public:/text"],
    });
    plugins
        .install(InstallRequest {
            manifest: manifest::parse(&m.to_string()).unwrap(),
            source: SHOP.into(),
            owned_doctypes: vec![],
            settings: json!({}),
        })
        .await
        .unwrap();
    plugins.enable("shop").await.unwrap();

    let registry = Arc::new(loom_core::doctype::DocTypeRegistry::new());
    let rhai = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    let state = AppState {
        pool: db.pool.clone(),
        registry,
        hook_runner: Arc::new(CompositeHookRunner::new(
            Arc::new(rhai),
            plugins.registry().clone(),
        )),
        plugins: Some(plugins.clone()),
        realtime: RealtimeHub::new(),
        cache: AppCache::new(),
        assistant: Arc::new(loom_api::assistant::Assistant::disabled("tests")),
        studio: None,
        studio_assistant: None,
    };
    (build_router(state, None), plugins)
}

async fn login(app: &axum::Router) -> String {
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "email": "Administrator", "password": "admin" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let cookie = res.headers()["set-cookie"].to_str().unwrap();
    cookie.split(';').next().unwrap().to_string()
}

async fn body(res: axum::response::Response) -> Value {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
}

#[tokio::test]
async fn a_hundred_concurrent_requests_within_the_concurrency_limit() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let (app, plugins) = app(&db).await;
    let requests = (0..100).map(|i| {
        let app = app.clone();
        async move {
            let res = app
                .oneshot(
                    Request::get(format!("/api/public/shop/slow/{i}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            (res.status(), body(res).await)
        }
    });
    let results = futures_util::future::join_all(requests).await;
    for (i, (status, out)) in results.iter().enumerate() {
        assert_eq!(*status, StatusCode::OK, "{i}: {out}");
        assert_eq!(out, &json!({ "id": i.to_string(), "sawOwn": true }));
    }
    let stats = plugins.active("shop").await.unwrap().pool.stats();
    assert!(stats.peak_running <= 4, "{stats:?}");
    assert!(stats.created <= 4, "{stats:?}");
}

#[tokio::test]
async fn routes_shape_the_request_and_response() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let (app, _plugins) = app(&db).await;
    let cookie = login(&app).await;

    let res = app
        .clone()
        .oneshot(
            Request::post("/api/p/shop/echo?x=1")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"a":1}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let h = res.headers();
    assert_eq!(h["x-shop"], "yes");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert!(h.get("set-cookie").is_none() && h.get("access-control-allow-origin").is_none());
    assert_eq!(
        body(res).await,
        json!({ "user": "Administrator", "json": { "a": 1 }, "query": { "x": "1" }, "sawCookie": false })
    );

    // A signed-in route needs a session; it isn't served under /api/public,
    // and a public one isn't served under /api/p.
    let get = |uri: &str| Request::get(uri).body(Body::empty()).unwrap();
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/p/shop/echo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/public/shop/echo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let req = Request::get("/api/p/shop/text")
        .header("cookie", &cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let res = app
        .clone()
        .oneshot(get("/api/public/shop/text"))
        .await
        .unwrap();
    assert_eq!(res.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(body(res).await, json!("plain"));

    // An error is opaque to the caller.
    let res = app
        .clone()
        .oneshot(get("/api/public/shop/fails"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let out = body(res).await;
    assert!(out["error_id"].is_string());
    assert!(!out.to_string().contains("secret detail"), "{out}");
}
