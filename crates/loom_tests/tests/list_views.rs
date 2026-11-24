//! A DocType's list views: tables, boards, galleries and timelines.
//! Everyone who can read the DocType sees its shared views; System
//! Managers make them. Personal views are their owner's alone. Views are
//! checked against the DocType, names are unique where they're seen, one
//! default per scope, and the personal views kept in user settings before
//! move into the new table once.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use loom_tests::*;
use serde_json::{json, Value};
use tower::ServiceExt;

use loom_api::assistant::Assistant;
use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::doctype::{Meta, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;

fn task() -> Meta {
    serde_json::from_value(json!({
        "name": "Lv Task", "module": "Test", "naming_rule": "hash",
        "fields": [
            { "fieldname": "title", "fieldtype": "Data" },
            { "fieldname": "status", "fieldtype": "Select", "options": "Open\nDoing\nDone" },
            { "fieldname": "assignee", "fieldtype": "Link", "options": "User" },
            { "fieldname": "starts", "fieldtype": "Date" },
            { "fieldname": "due", "fieldtype": "Date" },
            { "fieldname": "photo", "fieldtype": "AttachImage" },
        ],
        "permissions": [
            { "role": "Staff", "read": true, "write": true },
            { "role": "System Manager", "read": true, "write": true, "create": true },
        ],
    }))
    .unwrap()
}

struct Site {
    db: TestDb,
    app: axum::Router,
}

async fn site() -> Site {
    let (db, registry) = TestDb::with_doctypes(vec![task()]).await;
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
        assistant: Arc::new(Assistant::disabled("not needed")),
        studio: None,
        studio_assistant: None,
    };
    for (email, roles) in [
        ("sam@example.com", r#"["Staff", "All"]"#),
        ("max@example.com", r#"["System Manager", "All"]"#),
        ("nobody@example.com", r#"["All"]"#),
    ] {
        sqlx::query(
            "INSERT INTO \"__user\" (email, password_hash, roles) VALUES ($1, $2, $3::jsonb)",
        )
        .bind(email)
        .bind(loom_core::db::migrate::hash_password("pw-12345678"))
        .bind(roles)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    Site {
        app: build_router(state, None),
        db,
    }
}

async fn login(app: &axum::Router, email: &str) -> String {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "email": email, "password": "pw-12345678" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{email}");
    res.headers()["set-cookie"].to_str().unwrap().to_string()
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
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const VIEWS: &str = "/api/list-views/Lv Task";

async fn views(app: &axum::Router, cookie: &str) -> Vec<Value> {
    let (status, v) = call(app, cookie, "GET", VIEWS, None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    v["data"].as_array().unwrap().clone()
}

fn names(views: &[Value]) -> Vec<&str> {
    views.iter().map(|v| v["name"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn shared_and_personal_views() {
    skip_without_db!();
    let site = site().await;
    let sam = login(&site.app, "sam@example.com").await;
    let max = login(&site.app, "max@example.com").await;

    // Anyone who can read the DocType keeps personal views.
    let board = json!({ "name": "By status", "kind": "board", "config": {
        "group_by": "status", "card_fields": ["assignee", "due"], "filters": [], "sort_field": "modified", "sort_order": "desc"
    } });
    let (status, b) = call(&site.app, &sam, "POST", VIEWS, Some(board.clone())).await;
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["data"]["kind"], "board");
    assert_eq!(b["data"]["shared"], false);
    let sams = b["data"]["id"].as_str().unwrap().to_string();

    // Sharing with everyone is a System Manager's.
    let mut shared = board.clone();
    shared["shared"] = json!(true);
    let (status, _) = call(&site.app, &sam, "POST", VIEWS, Some(shared)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let timeline = json!({ "name": "Schedule", "kind": "timeline", "shared": true, "config": {
        "start_field": "starts", "end_field": "due", "group_by": "assignee", "scale": "week"
    } });
    let (status, t) = call(&site.app, &max, "POST", VIEWS, Some(timeline)).await;
    assert_eq!(status, StatusCode::OK, "{t}");
    let schedule = t["data"]["id"].as_str().unwrap().to_string();
    let gallery = json!({ "name": "Photos", "kind": "gallery", "config": { "image_field": "photo", "card_fields": ["status"] } });
    let (status, _) = call(&site.app, &max, "POST", VIEWS, Some(gallery)).await;
    assert_eq!(status, StatusCode::OK);

    // Shared first, then their own; the others' personal views are theirs.
    let seen = views(&site.app, &sam).await;
    assert_eq!(names(&seen), ["Schedule", "By status"]);
    assert_eq!(seen[0]["editable"], false);
    assert_eq!(seen[1]["editable"], true);
    assert_eq!(names(&views(&site.app, &max).await), ["Schedule", "Photos"]);

    // Only a System Manager changes a shared view; only the owner a personal one.
    let mut renamed = json!({ "name": "Plan", "kind": "timeline", "shared": true, "config": { "start_field": "starts" } });
    let (status, _) = call(
        &site.app,
        &sam,
        "PUT",
        &format!("{VIEWS}/{schedule}"),
        Some(renamed.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &site.app,
        &sam,
        "DELETE",
        &format!("{VIEWS}/{schedule}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, r) = call(
        &site.app,
        &max,
        "PUT",
        &format!("{VIEWS}/{schedule}"),
        Some(renamed.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["data"]["name"], "Plan");
    renamed["name"] = json!("Mine now");
    let (status, _) = call(
        &site.app,
        &max,
        "PUT",
        &format!("{VIEWS}/{sams}"),
        Some(board.clone()),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "someone else's personal view isn't there for them"
    );

    // Names are unique among the views a person sees.
    let (status, e) = call(
        &site.app,
        &sam,
        "POST",
        VIEWS,
        Some(json!({ "name": "plan", "kind": "table" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{e}");

    // Someone who can't read the DocType sees no views.
    let nobody = login(&site.app, "nobody@example.com").await;
    let (status, _) = call(&site.app, &nobody, "GET", VIEWS, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = call(&site.app, &sam, "DELETE", &format!("{VIEWS}/{sams}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(names(&views(&site.app, &sam).await), ["Plan"]);
}

#[tokio::test]
async fn views_are_checked_against_the_doctype() {
    skip_without_db!();
    let site = site().await;
    let sam = login(&site.app, "sam@example.com").await;
    for (body, expected) in [
        (
            json!({ "name": "x", "kind": "pie" }),
            "one of: table, board, gallery, timeline",
        ),
        (
            json!({ "name": " ", "kind": "table" }),
            "1 to 140 characters",
        ),
        (
            json!({ "name": "x", "kind": "board", "config": {} }),
            "Choose the field to group the board by",
        ),
        (
            json!({ "name": "x", "kind": "board", "config": { "group_by": "due" } }),
            "can't group the board by",
        ),
        (
            json!({ "name": "x", "kind": "table", "config": { "columns": ["title", "nope"] } }),
            "has no field nope",
        ),
        (
            json!({ "name": "x", "kind": "gallery", "config": { "image_field": "title" } }),
            "can't show as the picture",
        ),
        (
            json!({ "name": "x", "kind": "timeline", "config": { "start_field": "status" } }),
            "can't start the bars",
        ),
        (
            json!({ "name": "x", "kind": "timeline", "config": {} }),
            "Choose the field to start the bars",
        ),
        (
            json!({ "name": "x", "kind": "table", "config": { "sort_field": "nope" } }),
            "no field nope to sort by",
        ),
    ] {
        let (status, e) = call(&site.app, &sam, "POST", VIEWS, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {e}");
        assert!(
            e["error"].as_str().unwrap().contains(expected),
            "{body}: {e}"
        );
    }
    // Boards can also go by who made the record.
    let (status, _) = call(
        &site.app,
        &sam,
        "POST",
        VIEWS,
        Some(json!({ "name": "By owner", "kind": "board", "config": { "group_by": "owner" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn one_default_per_scope() {
    skip_without_db!();
    let site = site().await;
    let sam = login(&site.app, "sam@example.com").await;
    let max = login(&site.app, "max@example.com").await;
    for name in ["A", "B"] {
        let (status, _) = call(
            &site.app,
            &sam,
            "POST",
            VIEWS,
            Some(json!({ "name": name, "kind": "table", "is_default": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = call(
        &site.app,
        &max,
        "POST",
        VIEWS,
        Some(json!({ "name": "Team", "kind": "table", "shared": true, "is_default": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let defaults: Vec<(String, bool)> = views(&site.app, &sam)
        .await
        .iter()
        .map(|v| {
            (
                v["name"].as_str().unwrap().to_string(),
                v["is_default"] == true,
            )
        })
        .collect();
    // The shared default stays; their own default is the last one set.
    assert_eq!(
        defaults,
        [
            ("Team".into(), true),
            ("A".into(), false),
            ("B".into(), true)
        ]
    );
}

#[tokio::test]
async fn personal_views_from_user_settings_move_once() {
    skip_without_db!();
    let site = site().await;
    sqlx::query("INSERT INTO \"__user_settings\" (user_email, key, value) VALUES ('sam@example.com', 'list_view:Lv Task', $1)")
        .bind(json!({ "views": [
            { "name": "Open ones", "is_default": true, "filters": [["status", "=", "Open"]], "columns": ["title", "due"], "sort_field": "due", "sort_order": "asc" },
            { "name": "All of them", "filters": [], "columns": [], "sort_field": "modified", "sort_order": "desc" }
        ] }))
        .execute(&site.db.pool)
        .await
        .unwrap();
    loom_core::db::migrate::migrate_system_tables(&site.db.pool)
        .await
        .unwrap();
    loom_core::db::migrate::migrate_system_tables(&site.db.pool)
        .await
        .unwrap();

    let sam = login(&site.app, "sam@example.com").await;
    let seen = views(&site.app, &sam).await;
    assert_eq!(names(&seen), ["Open ones", "All of them"]);
    assert_eq!(seen[0]["kind"], "table");
    assert_eq!(seen[0]["shared"], false);
    assert_eq!(seen[0]["is_default"], true);
    assert_eq!(
        seen[0]["config"],
        json!({ "filters": [["status", "=", "Open"]], "columns": ["title", "due"], "sort_field": "due", "sort_order": "asc" })
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__user_settings\" WHERE key LIKE 'list\\_view:%'",
    )
    .fetch_one(&site.db.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}
