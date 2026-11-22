//! End to end, from an empty site: "I run a small gym…" → the assistant
//! (a mocked model replaying a recorded tool-call transcript) proposes a
//! changeset → a human approves and applies it over the HTTP API → the
//! DocTypes, permissions, scripts, workspace and dashboard work.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use loom_tests::*;
use serde_json::{json, Value};
use tower::ServiceExt;

use loom_api::assistant::{Assistant, ReplayProvider, SessionLimits};
use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::changeset;
use loom_core::doctype::{DocTypeRegistry, Meta, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;

const PROMPT: &str = "I run a small gym. Track members, membership plans and monthly payments. \
Members can have one active plan. Show a dashboard of active members and revenue this month.";

fn transcript() -> ReplayProvider {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/gym_transcript.json");
    ReplayProvider::from_file(&path).unwrap()
}

struct Site {
    db: TestDb,
    app: axum::Router,
    registry: Arc<DocTypeRegistry>,
    provider: Arc<ReplayProvider>,
}

async fn empty_site() -> Site {
    empty_site_with(|_| {}).await
}

async fn empty_site_with(configure: impl FnOnce(&mut Assistant)) -> Site {
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let provider = Arc::new(transcript());
    let state = AppState {
        pool: db.pool.clone(),
        registry: registry.clone(),
        hook_runner: Arc::new(CompositeHookRunner::without_plugins(RhaiHookRunner::new(
            Arc::new(create_engine()),
            ScriptCache::new(),
        ))),
        plugins: None,
        realtime: RealtimeHub::new(),
        cache: AppCache::new(),
        assistant: Arc::new({
            let mut a = Assistant::with_provider(provider.clone(), SessionLimits::default());
            configure(&mut a);
            a
        }),
        studio: None,
        studio_assistant: None,
    };
    Site {
        app: build_router(state, None),
        db,
        registry,
        provider,
    }
}

async fn call(
    app: &axum::Router,
    cookie: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri.replace(' ', "%20"))
        .header("cookie", cookie);
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let res = app
        .clone()
        .oneshot(
            req.body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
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

async fn login(app: &axum::Router, email: &str, password: &str) -> String {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "email": email, "password": password }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    res.headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string()
}

/// POST a message and collect the streamed events.
async fn send(app: &axum::Router, cookie: &str, session: &str, text: &str) -> Vec<Value> {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/assistant/sessions/{}/messages", session))
                .header("cookie", cookie)
                .header("content-type", "application/json")
                .body(Body::from(json!({ "content": text }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8_lossy(&bytes)
        .split("\n\n")
        .filter_map(|e| e.lines().find_map(|l| l.strip_prefix("data:")))
        .filter_map(|d| serde_json::from_str(d.trim()).ok())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gym_app_from_a_prompt() {
    skip_without_db!();
    let site = empty_site().await;
    let admin = login(&site.app, "Administrator", "admin").await;

    // 1. Talk to the assistant.
    let (status, s) = call(
        &site.app,
        &admin,
        "POST",
        "/api/assistant/sessions",
        Some(json!({ "title": "Gym" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{s}");
    let session = s["data"]["id"].as_str().unwrap().to_string();
    let events = send(&site.app, &admin, &session, PROMPT).await;

    let errors: Vec<&Value> = events.iter().filter(|e| e["type"] == "error").collect();
    assert!(errors.is_empty(), "{errors:?}");
    let failed: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "tool_result" && e["ok"] != true)
        .collect();
    assert!(failed.is_empty(), "tool calls failed: {failed:#?}");
    assert_eq!(
        events.iter().filter(|e| e["type"] == "tool_call").count(),
        9
    );
    assert!(events
        .iter()
        .any(|e| e["type"] == "text" && e["delta"].as_str().unwrap().contains("ready for review")));
    assert_eq!(events.last().unwrap()["type"], "done");
    let validation = events
        .iter()
        .find(|e| e["type"] == "tool_result" && e["name"] == "validate_changeset")
        .unwrap();
    assert_eq!(validation["result"]["tests_passed"], 6, "{validation:#}");
    let cs = events.iter().find(|e| e["type"] == "changeset").unwrap()["name"]
        .as_str()
        .unwrap()
        .to_string();

    // The model saw the tools and the Loom system prompt.
    let first = site.provider.requests.lock().unwrap()[0].clone();
    assert_eq!(first.tools.len(), 13);
    assert!(first.system.contains("changeset"));
    assert!(first.system.contains("Untrusted data"));

    // Nothing exists until a human approves.
    assert!(site.registry.get_meta("Gym Member").await.is_err());

    // 2. Review: diff, SQL, passing tests.
    let (_, c) = call(
        &site.app,
        &admin,
        "GET",
        &format!("/api/changeset/{}", cs),
        None,
    )
    .await;
    let c = &c["data"];
    assert_eq!(c["status"], "Draft");
    assert_eq!(c["tests_passed"], true);
    assert_eq!(c["destructive"], false);
    assert!(c["diff"]
        .as_str()
        .unwrap()
        .contains("+ submittable DocType Gym Payment"));
    assert!(c["migration_preview"]
        .as_str()
        .unwrap()
        .contains("CREATE TABLE \"gym_member\""));

    // A non-manager cannot approve.
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ('staff@gym.test', $1, '[\"Gym Staff\", \"All\"]')")
        .bind(loom_core::db::migrate::hash_password("pw-staff"))
        .execute(&site.db.pool)
        .await
        .unwrap();
    let staff = login(&site.app, "staff@gym.test", "pw-staff").await;
    let (status, _) = call(
        &site.app,
        &staff,
        "POST",
        &format!("/api/changeset/{}/approve", cs),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 3. Approve and apply.
    let (status, a) = call(
        &site.app,
        &admin,
        "POST",
        &format!("/api/changeset/{}/approve", cs),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{a}");
    let (status, a) = call(
        &site.app,
        &admin,
        "POST",
        &format!("/api/changeset/{}/apply", cs),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(a["data"]["status"], "Applied");
    assert_eq!(a["data"]["apps"], json!(["gym"]));

    // 4. The app works — as gym staff, with the scripts enforcing the rules.
    let (status, r) = call(
        &site.app,
        &admin,
        "POST",
        "/api/resource/Gym Plan",
        Some(json!({ "plan_name": "Monthly", "monthly_fee": "40", "duration_months": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    let (status, r) = call(
        &site.app,
        &staff,
        "POST",
        "/api/resource/Gym Member",
        Some(json!({ "full_name": "Ann Lee", "plan": "Monthly", "joined_on": "2026-01-31" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    assert_eq!(r["data"]["plan_expires_on"], "2026-02-28");
    let member = r["data"]["id"].as_str().unwrap().to_string();
    assert!(member.starts_with("MEM-"));

    let (status, r) = call(
        &site.app,
        &staff,
        "POST",
        "/api/resource/Gym Member",
        Some(json!({ "full_name": "No Plan" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(r["error"]
        .as_str()
        .unwrap()
        .contains("needs a membership plan"));

    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let (status, r) = call(
        &site.app,
        &staff,
        "POST",
        "/api/resource/Gym Payment",
        Some(json!({ "member": member, "paid_on": today })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    assert_eq!(r["data"]["amount"], "40.00");
    assert_eq!(r["data"]["member_name"], "Ann Lee");
    let payment = r["data"]["id"].as_str().unwrap().to_string();
    let (status, r) = call(
        &site.app,
        &staff,
        "POST",
        &format!("/api/resource/Gym Payment/{}/submit", payment),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");

    // Staff cannot change the schema or delete members.
    let (status, _) = call(
        &site.app,
        &staff,
        "DELETE",
        &format!("/api/resource/Gym Member/{}", member),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 5. The workspace and dashboard.
    let (_, apps) = call(&site.app, &admin, "GET", "/api/apps", None).await;
    let gym = apps["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "gym")
        .unwrap()
        .clone();
    assert_eq!(gym["title"], "Gym");
    assert_eq!(gym["workspace"].as_array().unwrap().len(), 4);
    let widgets = gym["dashboard"].as_array().unwrap();
    assert_eq!(widgets.len(), 5);

    let active = &widgets[0];
    let uri = format!(
        "/api/aggregate/Gym Member?filters={}",
        urlencode(&active["filters"].to_string())
    );
    let (_, v) = call(&site.app, &staff, "GET", &uri, None).await;
    assert_eq!(v["data"]["value"], "1");

    let revenue = &widgets[1];
    let uri = format!(
        "/api/aggregate/Gym Payment?aggregate=sum&field=amount&filters={}",
        urlencode(&revenue["filters"].to_string())
    );
    let (_, v) = call(&site.app, &staff, "GET", &uri, None).await;
    assert_eq!(
        v["data"]["value"].as_str().unwrap().parse::<f64>().unwrap(),
        40.0,
        "{v}"
    );

    // 6. The session is logged for auditing.
    let (tool_calls, cost): (i32, f64) =
        sqlx::query_as("SELECT tool_calls, cost_usd::float8 FROM \"__ai_session\" WHERE id = $1")
            .bind(&session)
            .fetch_one(&site.db.pool)
            .await
            .unwrap();
    assert_eq!(tool_calls, 9);
    assert!(cost > 0.0);
    let (_, log) = call(
        &site.app,
        &admin,
        "GET",
        &format!("/api/assistant/sessions/{}", session),
        None,
    )
    .await;
    let messages = log["data"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1 + 10 + 9); // user prompt, 10 model turns, 9 tool results
                                            // The staff user cannot read the admin's conversation.
    let (status, _) = call(
        &site.app,
        &staff,
        "GET",
        &format!("/api/assistant/sessions/{}", session),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_apply_only_in_developer_mode() {
    skip_without_db!();
    // The setting alone does nothing outside developer mode.
    let site = empty_site_with(|a| a.auto_apply_in_developer_mode = true).await;
    let admin = login(&site.app, "Administrator", "admin").await;
    let (_, s) = call(&site.app, &admin, "POST", "/api/assistant/sessions", None).await;
    let events = send(&site.app, &admin, s["data"]["id"].as_str().unwrap(), PROMPT).await;
    assert!(!events.iter().any(|e| e["type"] == "applied"));
    assert!(site.registry.get_meta("Gym Member").await.is_err());

    // Setting + developer mode: applied without review, with a link to the app.
    let site = empty_site_with(|a| {
        a.auto_apply_in_developer_mode = true;
        a.developer_mode = true;
    })
    .await;
    let admin = login(&site.app, "Administrator", "admin").await;
    let (_, s) = call(&site.app, &admin, "POST", "/api/assistant/sessions", None).await;
    let events = send(&site.app, &admin, s["data"]["id"].as_str().unwrap(), PROMPT).await;
    let applied = events
        .iter()
        .find(|e| e["type"] == "applied")
        .expect("applied event");
    assert_eq!(applied["route"], "/app/gym");
    assert!(site.registry.get_meta("Gym Member").await.is_ok());
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{:02X}", b)
            }
        })
        .collect()
}
