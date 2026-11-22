//! The server, not the desk, decides whether a plugin install or upgrade
//! can be approved: only once its tests have run on the server and passed,
//! for exactly the operations it has now.

use std::collections::BTreeMap;
use std::sync::Arc;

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
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::manager::{ManagerConfig, PluginManager};
use loom_plugin::{package, HostConfig, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

const SERVER: &str =
    "export default { setup(ctx) { ctx.queue.handle(\"ping\", () => \"pong\"); } };";

fn tests(pass: bool) -> String {
    format!(
        "import {{ expect, it }} from \"@loom/plugin-test\";\n\
         it(\"pings\", async (t) => {{ await t.runJob(\"ping\"); expect(1).toBe({}); }});\n\
         export {{ default }} from \"@loom/plugin-test/runner\";\n",
        if pass { 1 } else { 2 }
    )
}

/// `gate` at `version`, with tests that pass or fail, or none at all.
fn pkg(version: &str, tests_js: Option<String>) -> Vec<u8> {
    let manifest = json!({
        "name": "gate", "version": version, "title": "Gate", "loom_api": "^1", "namespace": "gate",
        "requires": ["queue@1"], "permissions": [],
    });
    let mut files = BTreeMap::from([
        ("plugin.json".to_string(), manifest.to_string().into_bytes()),
        ("dist/server.js".to_string(), SERVER.as_bytes().to_vec()),
    ]);
    if let Some(t) = tests_js {
        files.insert("dist/tests.js".to_string(), t.into_bytes());
    }
    package::write(&files)
}

struct Site {
    db: TestDb,
    app: axum::Router,
    plugins: Arc<PluginManager>,
    cookie: String,
    admin: loom_core::RequestContext,
}

async fn site() -> Site {
    loom_plugin::register_changeset_ops();
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = Arc::new(PluginManager::new(
        host,
        db.pool.clone(),
        ManagerConfig::default(),
    ));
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
        app,
        plugins,
        cookie,
        admin,
    }
}

impl Site {
    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A draft with `op`, as `loom plugin install` makes it.
    async fn draft(&self, op: ChangesetOp) -> String {
        let mut conn = self.db.pool.acquire().await.unwrap();
        let cs = changeset::create(&mut conn, &self.admin, "gate", None)
            .await
            .unwrap();
        changeset::set_operations(&mut conn, &self.admin, &cs.name, vec![op])
            .await
            .unwrap();
        cs.name
    }

    async fn install(&self, bytes: &[u8]) -> String {
        let sha = package::store(&self.db.pool, bytes).await.unwrap();
        self.draft(ChangesetOp::InstallPlugin {
            package: sha,
            approve_permissions: vec![],
        })
        .await
    }

    async fn approve(&self, cs: &str) -> (StatusCode, Value) {
        self.call("POST", &format!("/api/changeset/{cs}/approve"), json!({}))
            .await
    }

    async fn test(&self, cs: &str) -> Value {
        let (status, out) = self
            .call("POST", &format!("/api/changeset/{cs}/test"), json!({}))
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        out["data"].clone()
    }

    async fn status(&self, cs: &str) -> Value {
        let (_, out) = self
            .call("GET", &format!("/api/changeset/{cs}"), json!(null))
            .await;
        out["data"]["status"].clone()
    }
}

fn refused(r: &(StatusCode, Value)) {
    assert!(r.0.is_client_error(), "approved: {:?}", r.1);
    assert!(r.1.to_string().contains("tests have not passed"), "{}", r.1);
}

#[tokio::test]
async fn an_install_is_approved_only_after_its_tests_pass_on_the_server() {
    skip_without_db!();
    let s = site().await;

    // Never tested: refused.
    let cs = s.install(&pkg("1.0.0", Some(tests(true)))).await;
    refused(&s.approve(&cs).await);

    // Claiming the tests passed through the generic document API changes
    // nothing: the changeset's fields are the server's to set.
    let forged = s
        .call(
            "PUT",
            &format!("/api/resource/Changeset/{cs}"),
            json!({ "tests_passed": true, "status": "Approved" }),
        )
        .await;
    assert!(forged.0.is_client_error(), "{:?}", forged.1);
    refused(&s.approve(&cs).await);
    assert_eq!(s.status(&cs).await, "Draft");
    // Nor can one be made, or removed, as a document.
    let made = s
        .call(
            "POST",
            "/api/resource/Changeset",
            json!({ "title": "x", "status": "Approved", "tests_passed": true, "operations": [] }),
        )
        .await;
    assert!(made.0.is_client_error(), "{:?}", made.1);
    assert!(
        made.1.to_string().contains("only through their actions"),
        "{}",
        made.1
    );
    let gone = s
        .call(
            "DELETE",
            &format!("/api/resource/Changeset/{cs}"),
            json!(null),
        )
        .await;
    assert!(gone.0.is_client_error(), "{:?}", gone.1);
    assert_eq!(s.status(&cs).await, "Draft");

    // Tested and passing: approved.
    assert_eq!(s.test(&cs).await["tests_passed"], true);
    let (status, out) = s.approve(&cs).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(s.status(&cs).await, "Approved");
}

#[tokio::test]
async fn failing_or_missing_plugin_tests_block_approval() {
    skip_without_db!();
    let s = site().await;
    let failing = s.install(&pkg("1.0.0", Some(tests(false)))).await;
    let out = s.test(&failing).await;
    assert_eq!(out["tests_passed"], false);
    refused(&s.approve(&failing).await);

    // A package without tests counts as failing, not as "nothing to test".
    let untested = s.install(&pkg("1.0.0", None)).await;
    let out = s.test(&untested).await;
    assert_eq!(out["tests_passed"], false);
    assert!(
        out["test_results"].to_string().contains("has no tests"),
        "{out}"
    );
    refused(&s.approve(&untested).await);
}

#[tokio::test]
async fn an_upgrade_needs_its_own_tests_again_after_any_change() {
    skip_without_db!();
    let s = site().await;
    let cs = s.install(&pkg("1.0.0", Some(tests(true)))).await;
    s.test(&cs).await;
    assert_eq!(s.approve(&cs).await.0, StatusCode::OK);
    let (status, out) = s
        .call("POST", &format!("/api/changeset/{cs}/apply"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    s.plugins.sync().await.unwrap();

    // The upgrade passes its tests…
    let sha = package::store(&s.db.pool, &pkg("1.1.0", Some(tests(true))))
        .await
        .unwrap();
    let up = s
        .draft(ChangesetOp::UpgradePlugin {
            plugin: "gate".into(),
            package: sha,
            approve_permissions: vec![],
        })
        .await;
    refused(&s.approve(&up).await);
    assert_eq!(s.test(&up).await["tests_passed"], true);
    // …then its package is swapped for one whose tests fail: the old pass
    // no longer counts.
    let bad = package::store(&s.db.pool, &pkg("1.1.0", Some(tests(false))))
        .await
        .unwrap();
    let ops = json!([{ "op": "upgrade_plugin", "plugin": "gate", "package": bad, "approve_permissions": [] }]);
    let (status, out) = s
        .call(
            "PUT",
            &format!("/api/changeset/{up}/operations"),
            json!({ "operations": ops }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["data"]["tests_passed"], false);
    refused(&s.approve(&up).await);
    assert_eq!(s.test(&up).await["tests_passed"], false);
    refused(&s.approve(&up).await);
}
