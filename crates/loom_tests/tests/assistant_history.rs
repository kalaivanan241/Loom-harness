//! The App builder's history: conversations are named by their first
//! message, listed with their changesets, searched, renamed and archived;
//! one message is worked on at a time; the error that stopped one is kept;
//! people see their own conversations, and System Managers can read (not
//! write in) everyone's.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use loom_tests::*;
use serde_json::{json, Value};
use tower::ServiceExt;

use loom_api::assistant::agent;
use loom_api::assistant::{Assistant, ReplayProvider, SessionLimits};
use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::changeset;
use loom_core::doctype::{Meta, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;

const PROMPT: &str = "I run a small gym. Track members, membership plans and monthly payments. \
Members can have one active plan. Show a dashboard of active members and revenue this month.";

struct Site {
    db: TestDb,
    app: axum::Router,
}

async fn site(limits: SessionLimits) -> Site {
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/gym_transcript.json");
    let provider = Arc::new(ReplayProvider::from_file(&path).unwrap());
    let state = AppState {
        pool: db.pool.clone(),
        registry,
        hook_runner: Arc::new(CompositeHookRunner::without_plugins(RhaiHookRunner::new(
            Arc::new(create_engine()),
            ScriptCache::new(),
        ))),
        plugins: None,
        realtime: RealtimeHub::new(),
        cache: AppCache::new(),
        assistant: Arc::new(Assistant::with_provider(provider, limits)),
        studio: None,
        studio_assistant: None,
    };
    Site {
        app: build_router(state, None),
        db,
    }
}

async fn call(
    app: &axum::Router,
    cookie: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri.replace(' ', "%20"))
                .header("cookie", cookie)
                .header("content-type", "application/json")
                .body(Body::from(body.unwrap_or(json!({})).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        // A message's events, as server-sent events.
        json!(String::from_utf8_lossy(&bytes)
            .split("\n\n")
            .filter_map(|e| e.lines().find_map(|l| l.strip_prefix("data:")))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .collect::<Vec<_>>())
    });
    (status, value)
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
    res.headers()["set-cookie"].to_str().unwrap().to_string()
}

async fn add_user(db: &TestDb, email: &str, roles: &str) {
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ($1, $2, $3::jsonb)")
        .bind(email)
        .bind(loom_core::db::migrate::hash_password("pw-12345678"))
        .bind(roles)
        .execute(&db.pool)
        .await
        .unwrap();
}

async fn new_session(app: &axum::Router, cookie: &str) -> String {
    let (status, s) = call(app, cookie, "POST", "/api/assistant/sessions", None).await;
    assert_eq!(status, StatusCode::OK, "{s}");
    s["data"]["id"].as_str().unwrap().to_string()
}

async fn send(app: &axum::Router, cookie: &str, id: &str, text: &str) -> (StatusCode, Value) {
    call(
        app,
        cookie,
        "POST",
        &format!("/api/assistant/sessions/{id}/messages"),
        Some(json!({ "content": text })),
    )
    .await
}

async fn list(app: &axum::Router, cookie: &str, query: &str) -> Vec<Value> {
    let (status, l) = call(
        app,
        cookie,
        "GET",
        &format!("/api/assistant/sessions{query}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{l}");
    l["data"].as_array().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversations_are_named_listed_searched_renamed_and_archived() {
    skip_without_db!();
    let site = site(SessionLimits::default()).await;
    let admin = login(&site.app, "Administrator", "admin").await;

    let gym = new_session(&site.app, &admin).await;
    let (status, events) = send(&site.app, &admin, &gym, PROMPT).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !events
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "error"),
        "{events}"
    );
    let other = new_session(&site.app, &admin).await;

    // Newest first; named by the first message, cut at a word.
    let rows = list(&site.app, &admin, "").await;
    assert_eq!(
        rows.iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [other.as_str(), gym.as_str()]
    );
    let row = &rows[1];
    assert_eq!(
        row["title"],
        "I run a small gym. Track members, membership plans and…"
    );
    assert_eq!(rows[0]["title"], "New conversation");
    assert_eq!(row["preview"], PROMPT);
    assert_eq!(row["owner"], "Administrator");
    assert_eq!(row["working"], false);
    assert_eq!(row["last_error"], Value::Null);
    assert!(row["tool_calls"].as_i64().unwrap() > 0);
    // With the changeset it proposed, and its status now.
    let changesets = row["changesets"].as_array().unwrap();
    assert_eq!(changesets.len(), 1, "{row}");
    assert_eq!(changesets[0]["status"], "Draft");
    let cs = changesets[0]["name"].as_str().unwrap().to_string();
    let (status, _) = call(
        &site.app,
        &admin,
        "POST",
        &format!("/api/changeset/{cs}/reject"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list(&site.app, &admin, "").await[1]["changesets"][0]["status"],
        "Rejected"
    );

    // The conversation, each message with when it was sent.
    let (status, s) = call(
        &site.app,
        &admin,
        "GET",
        &format!("/api/assistant/sessions/{gym}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let messages = s["data"]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"][0]["text"], PROMPT);
    assert!(
        messages.iter().all(|m| m["created"].is_string()),
        "{messages:?}"
    );
    assert_eq!(s["data"]["title"], row["title"]);

    // Search: the title or anything said.
    let found = list(&site.app, &admin, "?q=membership").await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["id"], gym.as_str());
    assert_eq!(
        list(&site.app, &admin, "?q=Gym%20Payment").await.len(),
        1,
        "matches tool calls too"
    );
    assert!(list(&site.app, &admin, "?q=bakery").await.is_empty());
    assert!(
        list(&site.app, &admin, "?q=%25").await.is_empty(),
        "% is literal"
    );

    // Rename, archive, unarchive.
    let (status, r) = call(
        &site.app,
        &admin,
        "PATCH",
        &format!("/api/assistant/sessions/{gym}"),
        Some(json!({ "title": "  Gym app  " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["data"]["title"], "Gym app");
    let (status, _) = call(
        &site.app,
        &admin,
        "PATCH",
        &format!("/api/assistant/sessions/{gym}"),
        Some(json!({ "title": " " })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    call(
        &site.app,
        &admin,
        "PATCH",
        &format!("/api/assistant/sessions/{gym}"),
        Some(json!({ "archived": true })),
    )
    .await;
    let rows = list(&site.app, &admin, "").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], other.as_str());
    let archived = list(&site.app, &admin, "?archived=true").await;
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0]["title"], "Gym app");
    assert_eq!(archived[0]["archived"], true);
    call(
        &site.app,
        &admin,
        "PATCH",
        &format!("/api/assistant/sessions/{gym}"),
        Some(json!({ "archived": false })),
    )
    .await;
    assert_eq!(list(&site.app, &admin, "").await.len(), 2);

    // Plugin Studio's agent conversations aren't the App builder's.
    let studio = agent::create_session(&site.db.pool, "Administrator", "Plugin Studio", "replay")
        .await
        .unwrap();
    sqlx::query("INSERT INTO \"__studio_session\" (id, user_email, ai_session) VALUES ('st1', 'Administrator', $1)")
        .bind(&studio)
        .execute(&site.db.pool)
        .await
        .unwrap();
    assert!(!list(&site.app, &admin, "")
        .await
        .iter()
        .any(|r| r["id"] == studio.as_str()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn people_see_their_own_and_managers_read_everyones() {
    skip_without_db!();
    let site = site(SessionLimits::default()).await;
    add_user(&site.db, "sam@example.com", r#"["Sales", "All"]"#).await;
    add_user(&site.db, "max@example.com", r#"["System Manager", "All"]"#).await;
    let sam = login(&site.app, "sam@example.com", "pw-12345678").await;
    let max = login(&site.app, "max@example.com", "pw-12345678").await;
    let admin = login(&site.app, "Administrator", "admin").await;

    let mine = new_session(&site.app, &sam).await;
    send(&site.app, &sam, &mine, "What can you do?").await;
    let theirs = new_session(&site.app, &admin).await;

    let rows = list(&site.app, &sam, "").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["title"], "What can you do?");
    let (status, _) = call(
        &site.app,
        &sam,
        "GET",
        &format!("/api/assistant/sessions/{theirs}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &site.app,
        &sam,
        "GET",
        "/api/assistant/sessions?scope=all",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A System Manager reads everyone's, for review, but doesn't write in them.
    let all = list(&site.app, &max, "?scope=all").await;
    let owners: Vec<&str> = all.iter().map(|r| r["owner"].as_str().unwrap()).collect();
    assert!(
        owners.contains(&"sam@example.com") && owners.contains(&"Administrator"),
        "{owners:?}"
    );
    assert!(
        list(&site.app, &max, "").await.is_empty(),
        "their own list is their own"
    );
    let (status, s) = call(
        &site.app,
        &max,
        "GET",
        &format!("/api/assistant/sessions/{mine}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{s}");
    let (status, _) = send(&site.app, &max, &mine, "hello").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &site.app,
        &max,
        "PATCH",
        &format!("/api/assistant/sessions/{mine}"),
        Some(json!({ "archived": true })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_message_at_a_time_and_the_last_error_is_kept() {
    skip_without_db!();
    // No budget at all: the first message stops at the cost limit.
    let site = site(SessionLimits {
        max_cost_usd: 0.0,
        ..SessionLimits::default()
    })
    .await;
    let admin = login(&site.app, "Administrator", "admin").await;
    let id = new_session(&site.app, &admin).await;

    // While a message is being worked on, another waits its turn.
    assert!(agent::begin_work(&site.db.pool, &id).await.unwrap());
    assert!(!agent::begin_work(&site.db.pool, &id).await.unwrap());
    let row = &list(&site.app, &admin, "").await[0];
    assert_eq!(row["working"], true);
    let (status, e) = send(&site.app, &admin, &id, "hello").await;
    assert_eq!(status, StatusCode::CONFLICT, "{e}");
    assert!(e["error"].as_str().unwrap().contains("still working"));
    agent::end_work(&site.db.pool, &id, None).await.unwrap();

    // A mark left by a server that stopped mid-run expires.
    sqlx::query(
        "UPDATE \"__ai_session\" SET working_since = NOW() - INTERVAL '31 minutes' WHERE id = $1",
    )
    .bind(&id)
    .execute(&site.db.pool)
    .await
    .unwrap();
    assert_eq!(list(&site.app, &admin, "").await[0]["working"], false);

    let (status, events) = send(&site.app, &admin, &id, "hello").await;
    assert_eq!(status, StatusCode::OK);
    let error = events
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "error")
        .unwrap()["message"]
        .clone();
    assert!(error.as_str().unwrap().contains("cost limit"), "{error}");
    let (_, s) = call(
        &site.app,
        &admin,
        "GET",
        &format!("/api/assistant/sessions/{id}"),
        None,
    )
    .await;
    assert_eq!(s["data"]["last_error"], error);
    assert_eq!(s["data"]["working"], false);
}

#[test]
fn titles_come_from_the_first_line_cut_at_a_word() {
    assert_eq!(agent::title_from("  Track my gym  \nmore"), "Track my gym");
    assert_eq!(agent::title_from("\n\n  hello   world "), "hello world");
    assert_eq!(
        agent::title_from(
            "Build an inventory app for a bakery with recipes, ingredients, suppliers and daily batches"
        ),
        "Build an inventory app for a bakery with recipes…"
    );
    let long = "x".repeat(100);
    assert_eq!(agent::title_from(&long).chars().count(), 61);
}
