//! Regression tests for identifier injection, NULL binding and the System
//! Manager requirement on schema-changing routes.

use loom_tests::*;
use serde_json::{json, Value};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::doctype::meta::{DocFieldMeta, FieldType};
use loom_core::doctype::{controller, crud, DocTypeRegistry, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache};
use loom_core::LoomError;
use loom_plugin::hook_runner::CompositeHookRunner;

async fn build_test_app(db: &TestDb, registry: Arc<DocTypeRegistry>) -> axum::Router {
    // The server registers the meta-DocType at startup; tests must too.
    registry
        .register(loom_core::doctype::Meta::doctype_meta())
        .await;
    loom_core::db::migrate::migrate_doctype(&db.pool, &loom_core::doctype::Meta::doctype_meta())
        .await
        .unwrap();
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
        assistant: std::sync::Arc::new(loom_api::assistant::Assistant::disabled("tests")),
        studio: None,
        studio_assistant: None,
    };
    build_router(state, None)
}

async fn body_json(response: axum::response::Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(json!(null))
}

async fn login(app: &axum::Router, email: &str, password: &str) -> String {
    let response = app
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
    assert_eq!(response.status(), StatusCode::OK, "login as {email}");
    response
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

async fn create_plain_user(db: &TestDb, email: &str, password: &str) {
    sqlx::query(
        "INSERT INTO \"__user\" (email, password_hash, roles) VALUES ($1, $2, '[\"All\"]')",
    )
    .bind(email)
    .bind(loom_core::db::migrate::hash_password(password))
    .execute(&db.pool)
    .await
    .unwrap();
}

async fn get(app: &axum::Router, cookie: &str, uri: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    (status, body_json(response).await)
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[tokio::test]
async fn injected_field_names_are_rejected() {
    skip_without_db!();
    let meta = test_doctype("Inject Item");
    let (db, registry) = TestDb::with_doctypes(vec![meta.clone()]).await;
    let ctx = system_ctx(&db.pool, registry.clone());
    let mut doc = json!({ "title": "visible" });
    controller::insert(&ctx, &meta, &mut doc, &noop_hooks())
        .await
        .unwrap();

    let app = build_test_app(&db, registry).await;
    let cookie = login(&app, "Administrator", "admin").await;

    // A field name that breaks out of the quoted identifier to read the
    // password hash table.
    let evil_field = r#"id", (SELECT password_hash FROM "__user" LIMIT 1) AS "leak"#;
    let uri = format!(
        "/api/resource/Inject%20Item?fields={}",
        enc(&json!([evil_field]).to_string())
    );
    let (status, body) = get(&app, &cookie, &uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let admin_hash = loom_core::db::migrate::hash_password("admin");
    assert!(
        !body.to_string().contains(&admin_hash),
        "password hash leaked"
    );

    // The same through a filter key.
    let evil_filter = json!({ r#"title" = '' OR "id" IS NOT NULL OR "title"#: "x" });
    let uri = format!(
        "/api/resource/Inject%20Item?filters={}",
        enc(&evil_filter.to_string())
    );
    let (status, _) = get(&app, &cookie, &uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // And through order_by.
    let uri = format!(
        "/api/resource/Inject%20Item?order_by={}",
        enc("title; DROP TABLE inject_item")
    );
    let (status, _) = get(&app, &cookie, &uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Unknown operators and unknown fields are errors, not ignored filters.
    let uri = format!(
        "/api/resource/Inject%20Item?filters={}",
        enc(&json!([["title", "~~", "x"]]).to_string())
    );
    let (status, _) = get(&app, &cookie, &uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Legitimate queries still work.
    let uri = format!(
        "/api/resource/Inject%20Item?fields={}&order_by={}&filters={}",
        enc(r#"["id","title"]"#),
        enc("title asc, modified desc"),
        enc(&json!([["title", "like", "%vis%"]]).to_string())
    );
    let (status, body) = get(&app, &cookie, &uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn crud_rejects_unknown_columns() {
    skip_without_db!();
    let meta = test_doctype("Unknown Col");
    let (db, _registry) = TestDb::with_doctypes(vec![meta.clone()]).await;
    let conn = &mut *db.pool.acquire().await.unwrap();
    let err = crud::get_list(
        conn,
        &meta,
        &loom_core::doctype::crud::ListArgs {
            filters: Some(&json!({ "nope": 1 })),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LoomError::Validation(_)), "{err}");

    let err = loom_core::db::engine::get_value(conn, "Unknown Col", &json!("x"), "a\"b")
        .await
        .unwrap_err();
    assert!(matches!(err, LoomError::Validation(_)), "{err}");
}

#[tokio::test]
async fn null_and_empty_values_are_stored_as_null() {
    skip_without_db!();
    let mut meta = test_doctype("Null Item");
    meta.fields.push(DocFieldMeta {
        fieldname: "due_date".into(),
        fieldtype: FieldType::Date,
        ..DocFieldMeta::default()
    });
    let (db, registry) = TestDb::with_doctypes(vec![meta.clone()]).await;
    let ctx = system_ctx(&db.pool, registry);

    let mut doc = json!({
        "title": "nulls",
        "description": null,
        "due_date": "",
        "priority": ""
    });
    let saved = controller::insert(&ctx, &meta, &mut doc, &noop_hooks())
        .await
        .unwrap();
    assert_eq!(
        saved["description"],
        Value::Null,
        "null must not become the text NULL"
    );
    assert_eq!(saved["due_date"], Value::Null);
    assert_eq!(saved["priority"], Value::Null);

    let id = saved["id"].as_str().unwrap().to_string();
    let mut patch = json!({ "due_date": "2026-01-31", "description": "set" });
    controller::update(&ctx, &meta, &id, &mut patch, &noop_hooks())
        .await
        .unwrap();
    let mut patch = json!({ "due_date": null, "description": null });
    let updated = controller::update(&ctx, &meta, &id, &mut patch, &noop_hooks())
        .await
        .unwrap();
    assert_eq!(updated["due_date"], Value::Null);
    assert_eq!(updated["description"], Value::Null);

    // Filtering on null finds it.
    let rows = crud::get_list(
        &mut db.pool.acquire().await.unwrap(),
        &meta,
        &loom_core::doctype::crud::ListArgs {
            filters: Some(&json!({ "description": null })),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn doctype_changes_require_system_manager() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![test_doctype("Existing DT")]).await;
    let app = build_test_app(&db, registry).await;
    create_plain_user(&db, "plain@example.com", "pw-plain").await;
    let cookie = login(&app, "plain@example.com", "pw-plain").await;

    let new_dt = json!({
        "name": "Sneaky Table",
        "module": "Test",
        "fields": [{ "fieldname": "x", "fieldtype": "Data" }]
    });
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/resource/DocType")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .body(Body::from(new_dt.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/role-permission/Existing%20DT")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .body(Body::from(
                    json!({"permissions": [{"role": "All", "read": true, "write": true}]})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/customize/Existing%20DT")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .body(Body::from(
                    json!({"server_script": "fn validate(doc) { doc }"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn invalid_doctype_names_are_rejected_not_rewritten() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![]).await;
    let app = build_test_app(&db, registry.clone()).await;
    let cookie = login(&app, "Administrator", "admin").await;

    for (body, what) in [
        (
            json!({"name": "Bad\"Name", "module": "Test", "fields": []}),
            "quote in DocType name",
        ),
        (
            json!({"name": "Fine Name", "module": "Test",
                   "fields": [{"fieldname": "a\" text, \"b", "fieldtype": "Data"}]}),
            "quote in fieldname",
        ),
        (
            json!({"name": "Fine Name", "module": "Test",
                   "fields": [{"fieldname": "select", "fieldtype": "Data"}]}),
            "reserved word",
        ),
        (
            json!({"name": "Fine Name", "module": "Test",
                   "fields": [{"fieldname": "Amount", "fieldtype": "Currency"}]}),
            "uppercase fieldname",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/resource/DocType")
                    .header("content-type", "application/json")
                    .header("cookie", &cookie)
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{what}");
    }
    assert!(!registry.exists("Fine Name").await);
}
