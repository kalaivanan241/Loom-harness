//! The desk assistant on the site's LLM provider plugin (DeepInfra,
//! OpenRouter…) when Anthropic isn't set up: off until a provider is
//! active, then the plugin answers, calling Loom's tools through the
//! assistant's own loop.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use loom_tests::*;
use serde_json::{json, Value};
use tower::ServiceExt;

use loom_api::assistant::AssistantSettings;
use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::changeset;
use loom_core::doctype::{Meta, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::llm::SiteModel;
use loom_plugin::manager::{InstallRequest, ManagerConfig, PluginManager};
use loom_plugin::{manifest, HostConfig, PluginHost};

/// A model that lists the DocTypes, then says what it was sent. Its first
/// answer carries a reasoning block, as reasoning models' do.
const FAKE_MODEL: &str = r#"
export default { setup(ctx) {
  ctx.provide("llm.provider.fake", {
    async complete(req) {
      const usage = { inputTokens: 12, outputTokens: 3 };
      const last = req.messages[req.messages.length - 1];
      const result = Array.isArray(last.content) ? last.content.find((b) => b.type === "tool_result") : null;
      if (!result) {
        return {
          content: [
            { type: "reasoning", details: [{ text: "list them first" }] },
            { type: "tool_use", id: "call_1", name: "list_doctypes", input: {} },
          ],
          stopReason: "tool_use",
          usage,
        };
      }
      const sent = req.messages.flatMap((m) => (Array.isArray(m.content) ? m.content.map((b) => b.type) : ["string"]));
      const seen = {
        model: req.model ?? null,
        system: typeof req.system === "string" && req.system.length > 0,
        tools: req.tools.some((t) => t.name === "list_doctypes"),
        maxTokens: req.maxTokens,
        blocks: sent,
        listed: result.content.includes("Changeset"),
      };
      return { content: [{ type: "text", text: "SEEN " + JSON.stringify(seen) }], stopReason: "end_turn", usage };
    },
  });
} };
"#;

struct Site {
    _db: TestDb,
    app: axum::Router,
    plugins: Arc<PluginManager>,
}

async fn site(settings: Value) -> Site {
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = Arc::new(PluginManager::new(
        host,
        db.pool.clone(),
        ManagerConfig::default(),
    ));
    let hook_runner = Arc::new(CompositeHookRunner::new(
        Arc::new(RhaiHookRunner::new(
            Arc::new(create_engine()),
            ScriptCache::new(),
        )),
        plugins.registry().clone(),
    ));
    let settings: AssistantSettings = serde_json::from_value(settings).unwrap();
    let assistant = settings.build_with(Some(SiteModel::new(
        plugins.registry().clone(),
        hook_runner.clone(),
        system_ctx(&db.pool, registry.clone()),
    )));
    let state = AppState {
        pool: db.pool.clone(),
        registry,
        hook_runner,
        plugins: Some(plugins.clone()),
        realtime: RealtimeHub::new(),
        cache: AppCache::new(),
        assistant: Arc::new(assistant),
        studio: None,
        studio_assistant: None,
    };
    Site {
        app: build_router(state, None),
        _db: db,
        plugins,
    }
}

async fn install_fake_model(m: &PluginManager) {
    let manifest = json!({
        "name": "fake-llm", "version": "1.0.0", "title": "Fake model", "loom_api": "^1", "namespace": "fakellm",
        "provides": [{ "key": "llm.provider.fake", "version": "1.0.0" }],
    });
    m.install(InstallRequest {
        manifest: manifest::parse(&manifest.to_string()).unwrap(),
        source: FAKE_MODEL.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    })
    .await
    .unwrap();
    m.enable("fake-llm").await.unwrap();
}

async fn call(app: &axum::Router, cookie: &str, method: &str, uri: &str) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("cookie", cookie)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(json!(null)),
    )
}

async fn login(app: &axum::Router) -> String {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "email": "Administrator", "password": "admin" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    res.headers()["set-cookie"].to_str().unwrap().to_string()
}

/// POST a message: the status and the streamed events.
async fn send(app: &axum::Router, cookie: &str, session: &str) -> (StatusCode, Vec<Value>) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/assistant/sessions/{session}/messages"))
                .header("cookie", cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "content": "What DocTypes are there?" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let events = String::from_utf8_lossy(&bytes)
        .split("\n\n")
        .filter_map(|e| e.lines().find_map(|l| l.strip_prefix("data:")))
        .filter_map(|d| serde_json::from_str(d.trim()).ok())
        .collect();
    (status, events)
}

async fn new_session(app: &axum::Router, cookie: &str) -> String {
    let (status, s) = call(app, cookie, "POST", "/api/assistant/sessions").await;
    assert_eq!(status, StatusCode::OK, "{s}");
    s["data"]["id"].as_str().unwrap().to_string()
}

/// The fake model's last answer, parsed.
fn seen(events: &[Value]) -> Value {
    let text: String = events
        .iter()
        .filter(|e| e["type"] == "text")
        .filter_map(|e| e["delta"].as_str())
        .collect();
    let json = text
        .strip_prefix("SEEN ")
        .unwrap_or_else(|| panic!("{events:?}"));
    serde_json::from_str(json).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_anthropic_the_assistant_uses_the_provider_plugin() {
    skip_without_db!();
    let site = site(json!({})).await;
    let admin = login(&site.app).await;

    // No provider plugin yet: off, saying how to turn it on.
    let (_, status) = call(&site.app, &admin, "GET", "/api/assistant/status").await;
    assert_eq!(status["data"]["enabled"], false, "{status}");
    let reason = status["data"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("no LLM provider plugin is active")
            && reason.contains("Install DeepInfra or OpenRouter from Plugins"),
        "{reason}"
    );
    let session = new_session(&site.app, &admin).await;
    let (code, _) = send(&site.app, &admin, &session).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);

    // A provider is installed: on, with no restart.
    install_fake_model(&site.plugins).await;
    let (_, status) = call(&site.app, &admin, "GET", "/api/assistant/status").await;
    assert_eq!(status["data"]["enabled"], true, "{status}");
    assert_eq!(status["data"]["model"], "plugin");
    assert_eq!(status["data"]["reason"], Value::Null);

    let (code, events) = send(&site.app, &admin, &session).await;
    assert_eq!(code, StatusCode::OK);
    assert!(!events.iter().any(|e| e["type"] == "error"), "{events:?}");
    let tool_call = events.iter().find(|e| e["type"] == "tool_call").unwrap();
    assert_eq!(tool_call["name"], "list_doctypes");
    let result = events.iter().find(|e| e["type"] == "tool_result").unwrap();
    assert_eq!(result["ok"], true, "{result}");
    // The model got the assistant's prompt and tools, and the tool's
    // result; its reasoning block wasn't kept or sent back.
    assert_eq!(
        seen(&events),
        json!({
            "model": null,
            "system": true,
            "tools": true,
            "maxTokens": 8192,
            "blocks": ["text", "tool_use", "tool_result"],
            "listed": true,
        })
    );
    let usage = events.iter().find(|e| e["type"] == "usage").unwrap();
    assert_eq!(usage["input_tokens"], 24, "{usage}");
    assert_eq!(events.last().unwrap()["type"], "done");

    // The plugin can be turned off again.
    site.plugins
        .disable("fake-llm", Default::default())
        .await
        .unwrap();
    let (_, status) = call(&site.app, &admin, "GET", "/api/assistant/status").await;
    assert_eq!(status["data"]["enabled"], false, "{status}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_plugin_provider_can_be_asked_for_a_model() {
    skip_without_db!();
    let site = site(json!({ "provider": "plugin", "model": "Qwen/Qwen3-Coder" })).await;
    install_fake_model(&site.plugins).await;
    let admin = login(&site.app).await;
    let (_, status) = call(&site.app, &admin, "GET", "/api/assistant/status").await;
    assert_eq!(status["data"]["model"], "Qwen/Qwen3-Coder", "{status}");
    let session = new_session(&site.app, &admin).await;
    let (_, events) = send(&site.app, &admin, &session).await;
    assert_eq!(seen(&events)["model"], "Qwen/Qwen3-Coder");
}

#[test]
fn anthropic_still_comes_first_when_it_is_set_up() {
    let a: AssistantSettings =
        serde_json::from_value(json!({ "model": "claude-opus-5-5", "api_key": "k" })).unwrap();
    let built = a.build();
    assert_eq!(built.provider.unwrap().model(), "claude-opus-5-5");
    // Without plugins, a site with nothing set up says what to set.
    let none = AssistantSettings::default().build();
    if std::env::var("ANTHROPIC_API_KEY").is_err() {
        assert_eq!(
            none.disabled_reason.as_deref(),
            Some("set assistant.model in site_config.json")
        );
    }
    let plugin: AssistantSettings =
        serde_json::from_value(json!({ "provider": "plugin" })).unwrap();
    assert!(plugin
        .build()
        .disabled_reason
        .unwrap()
        .contains("needs plugins"));
}
