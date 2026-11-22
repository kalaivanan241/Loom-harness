//! P3.1 and P3.4: the overdue-invoices prompt, through the Studio API, with
//! the model replaying a recorded transcript
//! (fixtures/studio_overdue_transcript.json, from scripts/studio-transcript.py).
//! The agent writes the plugin, recovers from a build error, tests and
//! proposes it; approved, it's installed and its schedule sends the
//! reminders; disabled, it leaves nothing registered. The browser version is
//! frontend/e2e/studio-agent.spec.ts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use loom_api::assistant::{Assistant, ReplayProvider, SessionLimits};
use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::changeset;
use loom_core::doctype::meta::Meta;
use loom_core::doctype::RhaiHookRunner;
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::manager::{ManagerConfig, PluginManager};
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::studio::{Studio, StudioConfig};
use loom_plugin::{HostConfig, Invocation, Lane, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

const PROMPT: &str =
    "Remind customers about unpaid invoices more than 30 days old: check every minute, \
email each customer at most once a day per invoice, and keep a record of every reminder.";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn transcript() -> Vec<Value> {
    let text = std::fs::read_to_string(
        repo().join("crates/loom_tests/fixtures/studio_overdue_transcript.json"),
    )
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn fixture() -> BTreeMap<String, String> {
    let root = repo().join("frontend/e2e/fixtures/studio-overdue");
    let mut out = BTreeMap::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            } else {
                let rel = e
                    .path()
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read_to_string(e.path()).unwrap());
            }
        }
    }
    out
}

/// The demo app's DocTypes, as the e2e site has them.
fn demo_doctypes() -> Vec<Meta> {
    ["demo_customer", "demo_invoice_item", "demo_invoice"]
        .iter()
        .map(|d| {
            let path = repo().join(format!("frontend/e2e/demo-app/doctypes/{d}/{d}.json"));
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        })
        .collect()
}

/// The golden check: the files the transcript writes and edits are the
/// fixture's, exactly. If this fails, run scripts/studio-transcript.py.
#[test]
fn the_transcript_builds_the_fixture_plugin() {
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for response in transcript() {
        for block in response["content"].as_array().unwrap() {
            if block["type"] != "tool_use" {
                continue;
            }
            let input = &block["input"];
            let path = input["path"].as_str().unwrap_or_default().to_string();
            match block["name"].as_str().unwrap() {
                "write_file" => {
                    files.insert(path, input["content"].as_str().unwrap().into());
                }
                "edit_file" => {
                    let file = files.get_mut(&path).unwrap();
                    let (old, new) = (
                        input["old"].as_str().unwrap(),
                        input["new"].as_str().unwrap(),
                    );
                    assert_eq!(file.matches(old).count(), 1);
                    *file = file.replace(old, new);
                }
                _ => {}
            }
        }
    }
    assert_eq!(files, fixture(), "run scripts/studio-transcript.py");
}

struct Site {
    db: TestDb,
    registry: Arc<loom_core::doctype::DocTypeRegistry>,
    app: axum::Router,
    plugins: Arc<PluginManager>,
    provider: Arc<ReplayProvider>,
    cookie: String,
}

async fn site() -> Site {
    loom_plugin::register_changeset_ops();
    let mut metas = vec![Meta::doctype_meta(), changeset::changeset_meta()];
    metas.extend(demo_doctypes());
    let (db, registry) = TestDb::with_doctypes(metas).await;
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = Arc::new(PluginManager::new(
        host,
        db.pool.clone(),
        ManagerConfig::default(),
    ));
    let rhai = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    let responses = serde_json::from_value(json!(transcript())).unwrap();
    let provider = Arc::new(ReplayProvider::new(responses));
    let config = StudioConfig {
        sample_rows: 8,
        dry_run_budget: Duration::from_secs(10),
        ..StudioConfig::default()
    };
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
        assistant: Arc::new(Assistant::disabled(
            "the site's assistant isn't the Studio agent",
        )),
        studio: Some(Arc::new(Studio::new(
            db.pool.clone(),
            registry.clone(),
            config,
        ))),
        studio_assistant: Some(Arc::new(Assistant::with_provider(
            provider.clone(),
            SessionLimits::default(),
        ))),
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
        provider,
        cookie,
    }
}

impl Site {
    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri.replace(' ', "%20"))
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// POST a message to the Studio agent and collect the streamed events.
    async fn send(&self, session: &str, text: &str) -> Vec<Value> {
        let req = Request::post(format!("/api/studio/{session}/messages"))
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(Body::from(json!({ "content": text }).to_string()))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8_lossy(&bytes)
            .split("\n\n")
            .filter_map(|e| e.lines().find_map(|l| l.strip_prefix("data:")))
            .filter_map(|d| serde_json::from_str(d.trim()).ok())
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overdue_invoices_from_a_prompt() {
    skip_without_db!();
    if !repo()
        .join("packages/plugin-builder/node_modules/esbuild")
        .exists()
    {
        eprintln!("Skipping: run npm ci in packages/plugin-builder");
        return;
    }
    let s = site().await;
    let (status, opened) = s
        .call(
            "POST",
            "/api/studio/sessions",
            Some(json!({ "title": "Overdue reminders" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    let session = opened["id"].as_str().unwrap().to_string();

    // 1. The prompt: the agent builds, fixes, tests and proposes.
    let events = s.send(&session, PROMPT).await;
    let errors: Vec<&Value> = events.iter().filter(|e| e["type"] == "error").collect();
    assert!(errors.is_empty(), "{errors:?}");
    let results: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "tool_result")
        .collect();
    assert_eq!(results.len(), 16);
    assert!(results.iter().all(|r| r["ok"] == true), "{results:#?}");
    let builds: Vec<&Value> = results
        .iter()
        .copied()
        .filter(|r| r["name"] == "build")
        .collect();
    // The repair loop: the first build fails where the customer may be
    // missing, the second passes.
    assert_eq!(builds[0]["result"]["ok"], false);
    let error = &builds[0]["result"]["errors"][0];
    assert_eq!(error["file"], "src/server.ts");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("'customer' is possibly 'null'"),
        "{error}"
    );
    assert_eq!(builds[1]["result"]["ok"], true, "{}", builds[1]);
    // Trying it in the sandbox sent reminders (as mocks).
    let tried = results.iter().find(|r| r["name"] == "simulate").unwrap();
    assert!(
        tried["result"]["untrusted_calls"]
            .to_string()
            .contains("email.send"),
        "{tried}"
    );
    let tests = results.iter().find(|r| r["name"] == "run_tests").unwrap();
    assert_eq!(tests["result"]["not_covered"], json!([]), "{tests}");
    assert!(tests["result"]["tests"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["passed"] == true));
    let proposed = &results
        .iter()
        .find(|r| r["name"] == "propose_changeset")
        .unwrap()["result"];
    let cs = proposed["changeset"].as_str().unwrap().to_string();
    assert_eq!(proposed["title"], "Install Overdue reminders 0.1.0");
    assert_eq!(proposed["tests_passed"], true);
    let dry = &proposed["untrusted_dry_run"];
    assert_eq!(dry["error"], Value::Null, "{dry}");
    assert!(dry["hours"].as_u64().unwrap() > 0, "{dry}");
    for p in [
        "doc:read:Demo Invoice",
        "doc:read:Demo Customer",
        "email:send",
    ] {
        assert!(proposed["diff"].as_str().unwrap().contains(p), "{p}");
    }
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "text"
                && e["delta"].as_str().unwrap().contains("for your approval"))
    );
    assert_eq!(events.last().unwrap()["type"], "done");
    // The model got the prompt and Studio's tools only.
    let requests = s.provider.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 17);
    assert!(requests[0].system.contains("Plugin Studio"));
    assert!(requests[0]
        .tools
        .iter()
        .all(|t| t.name != "propose_doctype"));

    // The conversation is kept with the session, and every step is audited.
    let (_, history) = s
        .call("GET", &format!("/api/studio/{session}/messages"), None)
        .await;
    assert_eq!(history["messages"].as_array().unwrap().len(), 1 + 17 + 16);
    let (_, events) = s
        .call("GET", &format!("/api/studio/{session}/events"), None)
        .await;
    let kinds: Vec<&str> = events["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.iter().filter(|k| **k == "agent_tool").count(), 16);
    assert!(kinds.contains(&"propose"));
    // The changeset page shows what it was proven with.
    let (status, proof) = s
        .call("GET", &format!("/api/studio/proposals/{cs}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(proof["plugin"], "overdue-reminders");

    // 2. Approved and applied: installed, with its schedule.
    for step in ["test", "approve", "apply"] {
        let (status, out) = s
            .call(
                "POST",
                &format!("/api/changeset/{cs}/{step}"),
                Some(json!({})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{step}: {out}");
    }
    s.plugins.sync().await.unwrap();
    let plugin = s
        .plugins
        .active("overdue-reminders")
        .await
        .expect("installed and active");
    let schedule = s
        .plugins
        .registry()
        .schedules()
        .into_iter()
        .find(|t| t.handler.plugin.name() == "overdue-reminders")
        .expect("its schedule is registered");
    assert_eq!(schedule.name, "remind");

    // 3. The schedule runs (as the scheduler would): an overdue invoice gets
    // a reminder, once.
    let (_, ann) = s
        .call(
            "POST",
            "/api/resource/Demo Customer",
            Some(json!({ "customer_name": "Ann", "email": "ann@example.com" })),
        )
        .await;
    let ann = ann["data"]["id"].as_str().unwrap().to_string();
    for status in ["Unpaid", "Paid"] {
        let (code, out) = s
            .call(
                "POST",
                "/api/resource/Demo Invoice",
                Some(json!({ "customer": ann, "invoice_date": "2020-01-01", "status": status })),
            )
            .await;
        assert_eq!(code, StatusCode::CREATED, "{out}");
    }
    let system = loom_core::RequestContext::system(s.db.pool.clone(), s.registry.clone());
    for _ in 0..2 {
        let env = CallEnv::new(
            serve::service_user(&system, &plugin),
            &loom_core::doctype::controller::NoopHookRunner,
            Phase::Free,
            plugin.clone(),
            s.plugins.registry(),
        );
        let inv = Invocation::new(
            schedule.handler.id,
            vec![json!({ "jobId": 0, "attempt": 1 })],
            Phase::Free.limits(Lane::Background),
        );
        serve::invoke(&mut Conn::Pool(&s.db.pool), &env, Lane::Background, inv)
            .await
            .unwrap();
    }
    let (_, reminders) = s
        .call(
            "GET",
            "/api/resource/OVERDUE Reminder?fields=%5B%22invoice%22%2C%22customer%22%5D",
            None,
        )
        .await;
    assert_eq!(
        reminders["data"].as_array().unwrap().len(),
        1,
        "{reminders}"
    );
    assert_eq!(reminders["data"][0]["customer"], ann.as_str());
    let emails: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__email_queue\" WHERE plugin = 'overdue-reminders'",
    )
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(emails, 1);

    // 4. Disabled: nothing of it stays registered.
    let (status, out) = s
        .call(
            "POST",
            "/api/plugins/overdue-reminders/disable",
            Some(json!({ "reason": "acceptance test" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    s.plugins.sync().await.unwrap();
    assert!(s.plugins.active("overdue-reminders").await.is_none());
    assert_eq!(s.plugins.registry().entries_for("overdue-reminders"), []);
    assert!(s
        .plugins
        .registry()
        .schedules()
        .iter()
        .all(|t| t.handler.plugin.name() != "overdue-reminders"));
}
