//! Acceptance test 6 (a plugin that keeps failing is disabled and the
//! admins are told), and the plugin admin API: upload, list, disable at
//! once, settings.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::changeset::{self, ChangesetOp};
use loom_core::doctype::meta::Meta;
use loom_core::doctype::RhaiHookRunner;
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::breaker::BreakerConfig;
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::manager::{ManagerConfig, PluginManager};
use loom_plugin::{package, HostConfig, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

const FLAKY: &str = r#"
export default {
  setup(ctx) {
    ctx.api.get("/work", () => { throw new Error("upstream said no"); });
    ctx.api.post("/hook", (req) => JSON.parse(req.body ?? "").value, { auth: "public" });
    ctx.api.get("/noisy", async () => { await ctx.log.info("x".repeat(5000000), { big: "y".repeat(5000000) }); return "logged"; });
    ctx.api.get("/greeting", () => ({ greeting: ctx.settings.greeting ?? null }), { auth: "public" });
  },
};
"#;

const FLAKY_TESTS: &str = r#"
import { expect, it } from "@loom/plugin-test";
it("refuses work", async (t) => expect((await t.request("GET", "/work")).status).toBe(500));
it("refuses a bad hook", async (t) => expect((await t.request("POST", "/hook", { body: "?" })).status).toBe(500));
it("logs", async (t) => expect((await t.request("GET", "/noisy")).body).toBe("logged"));
export { default } from "@loom/plugin-test/runner";
"#;

fn flaky_package() -> Vec<u8> {
    let manifest = json!({
        "name": "flaky", "version": "1.0.0", "title": "Flaky", "loom_api": "^1", "namespace": "flaky",
        "requires": ["api@1"],
        "permissions": ["api:auth:/work", "api:public:/hook", "api:auth:/noisy", "api:public:/greeting"],
    });
    package::write(&BTreeMap::from([
        ("plugin.json".to_string(), manifest.to_string().into_bytes()),
        ("dist/server.js".to_string(), FLAKY.as_bytes().to_vec()),
        ("dist/tests.js".to_string(), FLAKY_TESTS.as_bytes().to_vec()),
    ]))
}

struct Site {
    db: TestDb,
    registry: Arc<loom_core::doctype::DocTypeRegistry>,
    app: axum::Router,
    plugins: Arc<PluginManager>,
    cookie: String,
}

async fn site() -> Site {
    site_with(false).await
}

async fn site_with(dev: bool) -> Site {
    loom_plugin::register_changeset_ops();
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ('ops@example.com', '-', '[\"System Manager\"]')")
        .execute(&db.pool)
        .await
        .unwrap();
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let config = ManagerConfig {
        breaker: BreakerConfig {
            failures: 3,
            window: Duration::from_secs(300),
        },
        dev,
        secret_key: Some(Arc::new(loom_plugin::secrets::SecretKey::generate().0)),
        ..ManagerConfig::default()
    };
    let plugins = Arc::new(PluginManager::new(host, db.pool.clone(), config));
    let rhai = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    let state = AppState {
        pool: db.pool.clone(),
        registry: registry.clone(),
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
    let app = build_router(state, None);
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
    let cookie = res.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    Site {
        db,
        registry,
        app,
        plugins,
        cookie,
    }
}

impl Site {
    async fn send(&self, req: Request<Body>) -> (StatusCode, Value) {
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.send(
            Request::get(uri)
                .header("cookie", &self.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    /// Upload through the API, then install with a changeset.
    async fn install_flaky(&self) {
        let req = Request::post("/api/plugins/packages")
            .header("cookie", &self.cookie)
            .body(Body::from(flaky_package()))
            .unwrap();
        let (status, out) = self.send(req).await;
        assert_eq!(status, StatusCode::CREATED, "{out}");
        assert!(
            out["permissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["description"]
                    == "Receive requests from anyone, without signing in, at /greeting"),
            "{out}"
        );
        let admin = system_ctx(&self.db.pool, self.registry.clone());
        let mut conn = self.db.pool.acquire().await.unwrap();
        let cs = changeset::create(&mut conn, &admin, "flaky", None)
            .await
            .unwrap();
        let op = ChangesetOp::InstallPlugin {
            package: out["sha256"].as_str().unwrap().into(),
            approve_permissions: vec![
                "api:auth:/work".into(),
                "api:public:/hook".into(),
                "api:auth:/noisy".into(),
                "api:public:/greeting".into(),
            ],
        };
        changeset::set_operations(&mut conn, &admin, &cs.name, vec![op])
            .await
            .unwrap();
        let limits = loom_core::script::ScriptLimits::default();
        let (cs, _) = changeset::run_tests(&mut conn, &admin, &cs.name, limits)
            .await
            .unwrap();
        assert!(cs.tests_passed);
        changeset::approve(&mut conn, &admin, &cs.name)
            .await
            .unwrap();
        let mut tx = self.db.pool.begin().await.unwrap();
        changeset::apply(&mut tx, &admin, &cs.name, false, false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        self.plugins.sync().await.unwrap();
        assert!(self.plugins.active("flaky").await.is_some());
    }

    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", &self.cookie)
            .header("content-type", "application/json");
        let body = body
            .map(|b| Body::from(b.to_string()))
            .unwrap_or_else(Body::empty);
        self.send(req.body(body).unwrap()).await
    }

    /// Test, approve and apply the changeset `name`, as the desk's buttons do.
    async fn approve_and_apply(&self, name: &str) {
        let admin = system_ctx(&self.db.pool, self.registry.clone());
        let mut conn = self.db.pool.acquire().await.unwrap();
        let limits = loom_core::script::ScriptLimits::default();
        let (cs, _) = changeset::run_tests(&mut conn, &admin, name, limits)
            .await
            .unwrap();
        assert!(cs.tests_passed, "{name}'s tests failed");
        changeset::approve(&mut conn, &admin, name).await.unwrap();
        let mut tx = self.db.pool.begin().await.unwrap();
        changeset::apply(&mut tx, &admin, name, false, false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        self.plugins.sync().await.unwrap();
    }

    async fn state(&self) -> (String, Option<String>, Value) {
        sqlx::query_as(
            "SELECT state, disabled_reason, last_errors FROM \"__plugin\" WHERE name = 'flaky'",
        )
        .fetch_one(&self.db.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn a_plugin_that_keeps_failing_is_disabled_and_the_admins_are_told() {
    skip_without_db!();
    let s = site().await;
    s.install_flaky().await;
    for _ in 0..3 {
        let (status, _) = s.get("/api/p/flaky/work").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }
    let mut disabled = None;
    for _ in 0..200 {
        let row = s.state().await;
        if row.0 == "disabled" {
            disabled = Some(row);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (_, reason, errors) = disabled.expect("the breaker disabled the plugin");
    assert_eq!(
        reason.as_deref(),
        Some("circuit breaker: 3 failures in 5 minutes")
    );
    assert!(
        errors[0].as_str().unwrap().contains("upstream said no"),
        "{errors}"
    );

    let told: Vec<(String, String)> =
        sqlx::query_as("SELECT user_email, subject FROM \"__notification\" ORDER BY user_email")
            .fetch_all(&s.db.pool)
            .await
            .unwrap();
    assert_eq!(
        told,
        [
            (
                "Administrator".to_string(),
                "The flaky plugin was disabled".to_string()
            ),
            (
                "ops@example.com".to_string(),
                "The flaky plugin was disabled".to_string()
            ),
        ]
    );
    // By email too, from the core: to each manager with an address
    // (Administrator has none), not counted as any plugin's email.
    let emails: Vec<(Option<String>, Value, String, String)> = sqlx::query_as(
        "SELECT plugin, recipients, subject, text_body FROM \"__email_queue\" ORDER BY id",
    )
    .fetch_all(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(emails.len(), 1, "{emails:?}");
    let (plugin, recipients, subject, text) = &emails[0];
    assert_eq!(plugin, &None);
    assert_eq!(recipients["to"], json!(["ops@example.com"]));
    assert_eq!(subject, "The flaky plugin was disabled");
    assert!(
        text.contains("upstream said no") && text.contains("/app/plugins/flaky"),
        "{text}"
    );
    let deliveries: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM \"__job_queue\" WHERE method = 'email:deliver'")
            .fetch_one(&s.db.pool)
            .await
            .unwrap();
    assert_eq!(deliveries, 1);

    let audit: String = sqlx::query_scalar(
        "SELECT action FROM \"__plugin_audit\" WHERE plugin = 'flaky' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(audit, "circuit_breaker");

    // The admin sees it in the desk, and marks it seen.
    let (status, mine) = s.get("/api/notifications").await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    assert_eq!(mine["unseen"], 1);
    assert_eq!(mine["data"][0]["subject"], "The flaky plugin was disabled");
    assert_eq!(mine["data"][0]["link"], "/app/plugins/flaky");
    let req = Request::post("/api/notifications/seen")
        .header("cookie", &s.cookie)
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(s.send(req).await.1["marked"], 1);
    assert_eq!(s.get("/api/notifications").await.1["unseen"], 0);

    // Every process stops it.
    s.plugins.sync().await.unwrap();
    assert!(s.plugins.active("flaky").await.is_none());
    assert_eq!(s.get("/api/p/flaky/work").await.0, StatusCode::NOT_FOUND);
    let (_, list) = s.get("/api/plugins").await;
    assert_eq!(list["data"][0]["state"], "disabled");
    assert_eq!(list["data"][0]["active"], false);
}

#[tokio::test]
async fn admins_disable_at_once_and_change_settings() {
    skip_without_db!();
    let s = site().await;
    let bad = Request::post("/api/plugins/packages")
        .header("cookie", &s.cookie)
        .body(Body::from("not a package"))
        .unwrap();
    let (status, out) = s.send(bad).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        out["errors"][0]
            .as_str()
            .unwrap()
            .contains("not a .loomplugin"),
        "{out}"
    );

    s.install_flaky().await;
    let settings = Request::put("/api/plugins/flaky/settings")
        .header("cookie", &s.cookie)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"greeting":"hello"}"#))
        .unwrap();
    assert_eq!(s.send(settings).await.0, StatusCode::OK);
    assert_eq!(
        s.get("/api/public/flaky/greeting").await.1,
        json!({ "greeting": "hello" })
    );

    let disable = Request::post("/api/plugins/flaky/disable")
        .header("cookie", &s.cookie)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"reason":"incident 42"}"#))
        .unwrap();
    assert_eq!(s.send(disable).await.0, StatusCode::OK);
    assert_eq!(
        s.state().await.1.as_deref(),
        Some("disabled by Administrator: incident 42")
    );
    assert!(s.plugins.active("flaky").await.is_none());
    let actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM \"__plugin_audit\" WHERE plugin = 'flaky' ORDER BY id",
    )
    .fetch_all(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(actions, ["install", "settings", "disable"]);

    // Without a session these are refused.
    let anon = Request::post("/api/plugins/flaky/disable")
        .body(Body::empty())
        .unwrap();
    assert_eq!(s.send(anon).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn developer_mode_loads_builds_in_memory_and_shows_the_log() {
    skip_without_db!();
    let load = |s: &Site, server: &str| {
        let manifest = json!({
            "name": "devy", "version": "0.1.0", "title": "Devy", "loom_api": "^1", "namespace": "devy",
            "requires": ["api@1"], "permissions": ["api:public:/hi"],
        });
        let bytes = package::write(&BTreeMap::from([
            ("plugin.json".to_string(), manifest.to_string().into_bytes()),
            ("dist/server.js".to_string(), server.as_bytes().to_vec()),
        ]));
        Request::post("/api/plugins/dev/load")
            .header("cookie", &s.cookie)
            .body(Body::from(bytes))
            .unwrap()
    };
    let v1 = r#"export default { setup(ctx) { ctx.api.get("/hi", async () => { await ctx.log.info("said hi"); return "v1"; }, { auth: "public" }); } };"#;
    let v2 = v1.replace("\"v1\"", "\"v2\"");

    let off = site().await;
    assert_eq!(off.send(load(&off, v1)).await.0, StatusCode::NOT_FOUND);

    let s = site_with(true).await;
    let (status, out) = s.send(load(&s, v1)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(
        out["registrations"],
        json!([{ "kind": "route", "key": "GET /hi" }])
    );
    let hi = || async {
        s.send(
            Request::get("/api/public/devy/hi")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .1
    };
    assert_eq!(hi().await, Value::Null); // text bodies aren't JSON
                                         // A new build replaces the old one, and syncing from the database
                                         // doesn't drop it.
    assert_eq!(s.send(load(&s, &v2)).await.0, StatusCode::OK);
    s.plugins.sync().await.unwrap();
    let res = s
        .app
        .clone()
        .oneshot(
            Request::get("/api/public/devy/hi")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&bytes[..], b"v2");

    let (_, log) = s.get("/api/plugins/devy/log?after=0").await;
    assert_eq!(log["data"].as_array().unwrap().len(), 2, "{log}");
    assert_eq!(log["data"][0]["message"], "said hi");
    let last = log["data"][1]["id"].as_i64().unwrap();
    let (_, newer) = s.get(&format!("/api/plugins/devy/log?after={last}")).await;
    assert_eq!(newer["data"], json!([]));

    // A broken build is refused and says why.
    let (status, out) = s
        .send(load(
            &s,
            "export default { setup() { throw new Error('typo'); } };",
        ))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(out["error"].as_str().unwrap().contains("typo"), "{out}");
}

#[tokio::test]
async fn the_plugin_page_shows_what_it_does_and_uses() {
    skip_without_db!();
    let s = site().await;
    s.install_flaky().await;
    for _ in 0..2 {
        s.get("/api/public/flaky/greeting").await;
    }
    s.get("/api/p/flaky/work").await;
    s.plugins.flush_usage().await;

    let (status, list) = s.get("/api/plugins").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(
        list["data"][0]["last_day"],
        json!({ "invocations": 3, "errors": 1 })
    );

    let (status, page) = s.get("/api/plugins/flaky").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["state"], "enabled");
    assert_eq!(page["manifest"]["title"], "Flaky");
    assert!(
        page["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["permission"] == "api:auth:/work"),
        "{page}"
    );
    assert_eq!(page["here"]["active"], true);
    let keys: Vec<&str> = page["here"]["registrations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        ["GET /work", "POST /hook", "GET /noisy", "GET /greeting"]
    );
    assert!(page["here"]["pool"]["created"].as_u64().unwrap() >= 1);
    assert_eq!(
        page["quotas"][0],
        json!({ "name": "http_calls_per_minute", "limit": 300, "used": 0 })
    );
    assert_eq!(page["versions"][0]["version"], "1.0.0");
    assert!(page["audit"].as_array().is_some());

    let (_, usage) = s.get("/api/plugins/flaky/usage?hours=2").await;
    assert_eq!(usage["bucket"], "minute");
    assert_eq!(usage["totals"]["invocations"], 3);
    assert_eq!(usage["totals"]["errors"], 1);
    assert!(!usage["data"].as_array().unwrap().is_empty());
    assert_eq!(
        s.get("/api/plugins/flaky/usage?hours=48").await.1["bucket"],
        "hour"
    );
    assert_eq!(s.get("/api/plugins/nope").await.0, StatusCode::NOT_FOUND);
}

/// A plugin's state, trust, version and disabled reason change only through
/// their actions (changesets, disable now, trust), never by writing them:
/// they aren't documents, and the settings route keeps to settings.
#[tokio::test]
async fn plugin_state_and_trust_change_only_through_their_actions() {
    skip_without_db!();
    let s = site().await;
    s.install_flaky().await;
    let json_req = |method: &str, uri: &str, body: Value| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", &s.cookie)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let forged = json!({ "state": "disabled", "trusted": true, "disabled_reason": "x", "version": "9.9.9", "approved_permissions": ["doc:write:*"] });
    async fn detail(s: &Site) -> (Value, Value, Value) {
        let (_, d) = s.get("/api/plugins/flaky").await;
        (
            d["state"].clone(),
            d["trusted"].clone(),
            d["version"].clone(),
        )
    }
    let before = detail(&s).await;
    assert_eq!(before, (json!("enabled"), json!(false), json!("1.0.0")));

    // Not through the document API: the plugin table isn't a DocType.
    for (method, uri) in [
        ("PUT", "/api/resource/__plugin/flaky"),
        ("POST", "/api/resource/__plugin"),
        ("DELETE", "/api/resource/__plugin/flaky"),
        ("PUT", "/api/resource/Plugin/flaky"),
    ] {
        let (status, out) = s.send(json_req(method, uri, forged.clone())).await;
        assert!(status.is_client_error(), "{method} {uri}: {out}");
    }
    // Nor the plugin's own routes: its page is read-only, and settings are
    // only settings.
    for method in ["PUT", "PATCH", "POST"] {
        let (status, _) = s
            .send(json_req(method, "/api/plugins/flaky", forged.clone()))
            .await;
        assert!(status.is_client_error(), "{method} /api/plugins/flaky");
    }
    let mut settings = forged.clone();
    settings["greeting"] = json!("hi");
    s.send(json_req("PUT", "/api/plugins/flaky/settings", settings))
        .await;
    assert_eq!(detail(&s).await, before);
    let approved: Value =
        sqlx::query_scalar("SELECT approved_permissions FROM \"__plugin\" WHERE name = 'flaky'")
            .fetch_one(&s.db.pool)
            .await
            .unwrap();
    assert!(!approved.to_string().contains("doc:write:*"), "{approved}");

    // Through the actions, they change.
    let (status, _) = s
        .send(json_req(
            "POST",
            "/api/plugins/flaky/trust",
            json!({ "trusted": true }),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = s
        .send(json_req(
            "POST",
            "/api/plugins/flaky/disable",
            json!({ "reason": "test" }),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        detail(&s).await,
        (json!("disabled"), json!(true), json!("1.0.0"))
    );
}

/// Security review finding 3: anyone can send a public route requests, so
/// their failures don't count towards the circuit breaker (else anyone
/// could disable a webhook plugin with malformed requests). Its own
/// failures, on signed-in routes, jobs and hooks, still do.
#[tokio::test]
async fn strangers_cant_trip_the_circuit_breaker() {
    skip_without_db!();
    let s = site().await;
    s.install_flaky().await;
    for _ in 0..10 {
        let req = Request::post("/api/public/flaky/hook")
            .body(Body::from("not json"))
            .unwrap();
        assert_eq!(s.send(req).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(s.state().await.0, "enabled");
    s.plugins.sync().await.unwrap();
    assert!(s.plugins.active("flaky").await.is_some());
    // The failures are still shown on its page.
    let (_, detail) = s.get("/api/plugins/flaky").await;
    assert!(detail.to_string().contains("errors"), "{detail}");
}

/// Security review finding 6: a log line and its fields are cut to a size
/// (a plugin could otherwise fill the database with 30 MB lines).
#[tokio::test]
async fn huge_log_lines_are_cut() {
    skip_without_db!();
    let s = site().await;
    s.install_flaky().await;
    assert_eq!(s.get("/api/p/flaky/noisy").await.0, StatusCode::OK);
    let (message, fields): (String, Value) = sqlx::query_as(
        "SELECT message, fields FROM \"__plugin_log\" WHERE plugin = 'flaky' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert!(message.len() <= 8 * 1024 + 64, "{} bytes", message.len());
    assert!(
        message.ends_with("[cut]"),
        "{}",
        &message[message.len() - 20..]
    );
    assert!(
        fields.to_string().len() <= 16 * 1024 + 64,
        "{}",
        fields.to_string().len()
    );
}

/// The first-party plugins are built in: a System Manager sees them in the
/// catalog, installs one with a changeset, and sets its API key and model
/// from the desk.
#[tokio::test]
async fn built_in_plugins_install_from_the_catalog() {
    skip_without_db!();
    let s = site().await;
    let (status, out) = s.get("/api/plugins/catalog").await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let names: Vec<&str> = out["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "shopify",
            "anthropic",
            "openrouter",
            "deepinfra",
            "email-channel"
        ]
    );
    let row = |out: &Value| out["data"][2].clone();
    let openrouter = row(&out);
    assert_eq!(openrouter["action"], "install");
    assert_eq!(openrouter["installed"], Value::Null);
    assert_eq!(openrouter["pending"], Value::Null);
    assert!(openrouter["readme"]
        .as_str()
        .unwrap()
        .starts_with("# OpenRouter"));
    assert!(
        openrouter["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["permission"] == "http:openrouter.ai"),
        "{openrouter}"
    );

    // Install drafts a changeset; asking again returns the same one.
    let (status, drafted) = s
        .call("POST", "/api/plugins/catalog/openrouter/install", None)
        .await;
    assert_eq!(status, StatusCode::CREATED, "{drafted}");
    assert_eq!(drafted["title"], "Install OpenRouter 1.0.0");
    let cs = drafted["changeset"].as_str().unwrap().to_string();
    let (_, again) = s
        .call("POST", "/api/plugins/catalog/openrouter/install", None)
        .await;
    assert_eq!(again["changeset"], cs.as_str());
    assert_eq!(
        row(&s.get("/api/plugins/catalog").await.1)["pending"],
        cs.as_str()
    );
    assert!(s.plugins.active("openrouter").await.is_none());

    s.approve_and_apply(&cs).await;
    assert!(s.plugins.active("openrouter").await.is_some());
    let after = row(&s.get("/api/plugins/catalog").await.1);
    assert_eq!(after["action"], "installed");
    assert_eq!(after["installed"], "1.0.0");
    assert_eq!(after["pending"], Value::Null);
    let (status, out) = s
        .call("POST", "/api/plugins/catalog/openrouter/install", None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    let (status, _) = s
        .call("POST", "/api/plugins/catalog/nope/install", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Its page has the settings form's fields and its secrets, unset.
    let (_, page) = s.get("/api/plugins/openrouter").await;
    assert_eq!(
        page["secrets"],
        json!([{ "name": "api_key", "set": false }])
    );
    assert_eq!(page["settings_fields"][0]["fieldname"], "model");

    let (status, out) = s
        .call(
            "PUT",
            "/api/plugins/openrouter/secrets/api_key",
            Some(json!({ "value": "sk-or-1" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(
        s.get("/api/plugins/openrouter").await.1["secrets"][0]["set"],
        true
    );
    let key = s.plugins.secret_key().unwrap().clone();
    let mut conn = s.db.pool.acquire().await.unwrap();
    assert_eq!(
        loom_plugin::secrets::get(&mut conn, &key, "openrouter", "api_key")
            .await
            .unwrap()
            .as_deref(),
        Some("sk-or-1")
    );
    for (secret, value) in [("api_key", ""), ("other", "x")] {
        let uri = format!("/api/plugins/openrouter/secrets/{secret}");
        let (status, out) = s.call("PUT", &uri, Some(json!({ "value": value }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{secret}: {out}");
    }
    let (status, _) = s
        .call(
            "PUT",
            "/api/plugins/nope/secrets/api_key",
            Some(json!({ "value": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = s
        .call("DELETE", "/api/plugins/openrouter/secrets/api_key", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        s.get("/api/plugins/openrouter").await.1["secrets"][0]["set"],
        false
    );

    // The value is never in the audit trail or the page.
    let audit: Vec<(String, Value)> = sqlx::query_as(
        "SELECT action, detail FROM \"__plugin_audit\" WHERE plugin = 'openrouter' ORDER BY id",
    )
    .fetch_all(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(
        audit.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(),
        ["install", "secret_set", "secret_cleared"]
    );
    assert!(!format!("{audit:?}{page}").contains("sk-or-1"));
}

/// A package uploaded in the desk installs the same way.
#[tokio::test]
async fn an_uploaded_package_installs_with_a_changeset() {
    skip_without_db!();
    let s = site().await;
    let req = Request::post("/api/plugins/packages")
        .header("cookie", &s.cookie)
        .body(Body::from(flaky_package()))
        .unwrap();
    let (status, uploaded) = s.send(req).await;
    assert_eq!(status, StatusCode::CREATED);
    let uri = format!(
        "/api/plugins/packages/{}/install",
        uploaded["sha256"].as_str().unwrap()
    );
    let (status, drafted) = s.call("POST", &uri, None).await;
    assert_eq!(status, StatusCode::CREATED, "{drafted}");
    assert_eq!(drafted["title"], "Install Flaky 1.0.0");
    s.approve_and_apply(drafted["changeset"].as_str().unwrap())
        .await;
    assert!(s.plugins.active("flaky").await.is_some());

    let missing = format!("/api/plugins/packages/{}/install", "0".repeat(64));
    assert_eq!(
        s.call("POST", &missing, None).await.0,
        StatusCode::NOT_FOUND
    );
}
