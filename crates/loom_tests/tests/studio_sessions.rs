//! Plugin Studio sessions and their preview sandboxes.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use loom_core::doctype::controller::{self, NoopHookRunner};
use loom_core::doctype::meta::Meta;
use loom_core::doctype::DocTypeRegistry;
use loom_plugin::studio::{OpenOptions, Studio, StudioConfig, StudioError};
use loom_tests::*;
use serde_json::{json, Value};

fn metas() -> Vec<Meta> {
    let m = |v: Value| -> Meta { serde_json::from_value(v).unwrap() };
    vec![
        m(json!({
            "name": "Studio Customer", "module": "Test", "naming_rule": "hash",
            "fields": [
                { "fieldname": "customer_name", "fieldtype": "Data", "reqd": true },
                { "fieldname": "email", "fieldtype": "Data" },
                { "fieldname": "phone", "fieldtype": "Data" }
            ],
            "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
        })),
        m(json!({
            "name": "Studio Invoice Item", "module": "Test", "naming_rule": "hash", "is_child_table": true,
            "fields": [
                { "fieldname": "item", "fieldtype": "Data" },
                { "fieldname": "qty", "fieldtype": "Int" }
            ]
        })),
        m(json!({
            "name": "Studio Invoice", "module": "Test", "naming_rule": "hash",
            "fields": [
                { "fieldname": "customer", "fieldtype": "Link", "options": "Studio Customer", "reqd": true },
                { "fieldname": "amount", "fieldtype": "Currency" },
                { "fieldname": "due_date", "fieldtype": "Date" },
                { "fieldname": "status", "fieldtype": "Select", "options": "Draft\nUnpaid\nPaid" },
                { "fieldname": "items", "fieldtype": "Table", "options": "Studio Invoice Item" }
            ],
            "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
        })),
    ]
}

struct Site {
    db: TestDb,
    registry: Arc<DocTypeRegistry>,
    real_customer: String,
}

async fn site() -> Site {
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let customer = registry.get_meta("Studio Customer").await.unwrap();
    let ann = controller::insert(
        &admin,
        &customer,
        &mut json!({ "customer_name": "Ann Real", "email": "ann@acme-real.com", "phone": "+44 20 7946 0000" }),
        &NoopHookRunner,
    )
    .await
    .unwrap();
    let invoice = registry.get_meta("Studio Invoice").await.unwrap();
    controller::insert(
        &admin,
        &invoice,
        &mut json!({ "customer": ann["id"], "amount": 120, "status": "Unpaid", "items": [{ "item": "Bolts", "qty": 3 }] }),
        &NoopHookRunner,
    )
    .await
    .unwrap();
    Site {
        real_customer: ann["id"].as_str().unwrap().to_string(),
        db,
        registry,
    }
}

async fn rows(pool: &sqlx::PgPool, doctype: &str) -> Vec<Value> {
    let table =
        loom_core::ident::quote_ident(&loom_core::doctype::meta::doctype_table_name(doctype));
    sqlx::query_scalar(&format!("SELECT to_jsonb(t.*) FROM {table} t"))
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn schema_exists(pool: &sqlx::PgPool, schema: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1)")
        .bind(schema)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_session_gets_a_sandbox_of_the_site_with_sample_data_and_nothing_real() {
    skip_without_db!();
    let s = site().await;
    let studio = Studio::new(
        s.db.pool.clone(),
        s.registry.clone(),
        StudioConfig::default(),
    );
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let session = studio.session(&id, "Administrator").await.unwrap();
    let sb = &session.sandbox;

    // The site's DocTypes, with generated rows; links resolve, children too.
    let customers = rows(&sb.pool, "Studio Customer").await;
    let invoices = rows(&sb.pool, "Studio Invoice").await;
    assert_eq!(customers.len(), 10);
    assert_eq!(invoices.len(), 10);
    let ids: Vec<&str> = customers
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(invoices
        .iter()
        .all(|i| ids.contains(&i["customer"].as_str().unwrap())));
    assert!(!rows(&sb.pool, "Studio Invoice Item").await.is_empty());
    assert!(customers
        .iter()
        .all(|c| c["email"].as_str().unwrap().ends_with("@example.com")));
    // Nothing of the real site's, and nothing written to it.
    assert!(!customers.iter().any(|c| c["customer_name"] == "Ann Real"));
    assert_eq!(rows(&s.db.pool, "Studio Customer").await.len(), 1);

    // Fake secrets, stored in the sandbox, scrubbed from text.
    let token = session.fake_secret("wa", "graph_token").await.unwrap();
    assert!(token.starts_with("fake_graph_token_"));
    assert_eq!(
        session.fake_secret("wa", "graph_token").await.unwrap(),
        token
    );
    let mut conn = sb.pool.acquire().await.unwrap();
    let stored = loom_plugin::secrets::get(&mut conn, &sb.key, "wa", "graph_token")
        .await
        .unwrap();
    assert_eq!(stored.as_deref(), Some(token.as_str()));
    drop(conn);
    assert_eq!(
        session.scrub(&format!("Bearer {token}")),
        "Bearer [secret graph_token]"
    );

    // HTTP is mocked unless a person approves the domain.
    assert!(session.transport.approved().is_empty());
    let err = studio
        .approve_host(&id, "Administrator", "not a host")
        .await
        .unwrap_err();
    assert!(matches!(err, StudioError::Refused(_)), "{err}");
    studio
        .approve_host(&id, "Administrator", "Graph.Facebook.com")
        .await
        .unwrap();
    assert_eq!(session.transport.approved(), ["graph.facebook.com"]);

    let kinds: Vec<String> = studio
        .events(&id)
        .await
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(kinds, ["open", "http_approved"]);

    // Closing drops the schema.
    let schema = sb.schema.clone();
    drop(session);
    studio.close(&id, "Administrator").await.unwrap();
    assert!(!schema_exists(&s.db.pool, &schema).await);
    let err = studio.session(&id, "Administrator").await.unwrap_err();
    assert_eq!(
        err,
        StudioError::Refused("this Studio session is closed".into())
    );
}

#[tokio::test]
async fn sessions_are_capped_owned_and_closed_when_idle() {
    skip_without_db!();
    let s = site().await;
    let config = StudioConfig {
        max_sessions: 2,
        idle: Duration::from_secs(3600),
        sample_rows: 2,
        ..StudioConfig::default()
    };
    let studio = Studio::new(s.db.pool.clone(), s.registry.clone(), config);
    let a = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let b = studio
        .open("ops@example.com", OpenOptions::default())
        .await
        .unwrap();
    let err = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("2 open Studio sessions"), "{err}");
    assert_eq!(
        studio.session(&b, "Administrator").await.unwrap_err(),
        StudioError::Forbidden
    );
    let err = studio
        .open(
            "Administrator",
            OpenOptions {
                plugin: Some("nope".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, StudioError::Refused(_)));

    // Idle: both closed, schemas dropped.
    assert_eq!(studio.sweep().await, 0);
    sqlx::query("UPDATE \"__studio_session\" SET last_active = NOW() - INTERVAL '2 hours'")
        .execute(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(studio.sweep().await, 2);
    let open: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM \"__studio_session\" WHERE status = 'open'")
            .fetch_one(&s.db.pool)
            .await
            .unwrap();
    assert_eq!(open, 0);
    let schemas: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_namespace WHERE nspname LIKE 'loom\\_studio\\_%'",
    )
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(schemas, 0);
    assert_eq!(
        studio.events(&a).await.unwrap().last().unwrap()["kind"],
        "idle_close"
    );
}

#[tokio::test]
async fn an_anonymised_sample_keeps_ids_and_links_but_not_names_emails_or_phones() {
    skip_without_db!();
    let s = site().await;
    let studio = Studio::new(
        s.db.pool.clone(),
        s.registry.clone(),
        StudioConfig::default(),
    );
    let id = studio
        .open(
            "Administrator",
            OpenOptions {
                real_sample: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let session = studio.session(&id, "Administrator").await.unwrap();
    let customers = rows(&session.sandbox.pool, "Studio Customer").await;
    assert_eq!(customers.len(), 1);
    let c = &customers[0];
    assert_eq!(c["id"], s.real_customer.as_str());
    let text = c.to_string();
    for real in ["Ann Real", "ann@acme-real.com", "7946"] {
        assert!(!text.contains(real), "{text}");
    }
    assert!(c["email"].as_str().unwrap().ends_with("@example.com"));
    assert!(c["phone"].as_str().unwrap().starts_with("+1555"));
    let invoices = rows(&session.sandbox.pool, "Studio Invoice").await;
    assert_eq!(invoices[0]["customer"], s.real_customer.as_str());
    let items = rows(&session.sandbox.pool, "Studio Invoice Item").await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["qty"], 3);
}

#[tokio::test]
async fn another_process_rebuilds_a_sessions_sandbox() {
    skip_without_db!();
    let s = site().await;
    let first = Studio::new(
        s.db.pool.clone(),
        s.registry.clone(),
        StudioConfig::default(),
    );
    let id = first
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let old = first
        .session(&id, "Administrator")
        .await
        .unwrap()
        .sandbox
        .schema
        .clone();
    // A restart: the same database, a new Studio.
    let second = Studio::new(
        s.db.pool.clone(),
        s.registry.clone(),
        StudioConfig::default(),
    );
    let session = second.session(&id, "Administrator").await.unwrap();
    assert_ne!(session.sandbox.schema, old);
    assert!(!schema_exists(&s.db.pool, &old).await);
    assert_eq!(
        rows(&session.sandbox.pool, "Studio Customer").await.len(),
        10
    );
    assert_eq!(
        second.events(&id).await.unwrap().last().unwrap()["kind"],
        "restore"
    );
    drop(session);
    second.close(&id, "Administrator").await.unwrap();
}

#[tokio::test]
async fn the_api_is_for_system_managers() {
    skip_without_db!();
    let s = site().await;
    let studio = Arc::new(Studio::new(
        s.db.pool.clone(),
        s.registry.clone(),
        StudioConfig::default(),
    ));
    let state = loom_api::server::AppState {
        pool: s.db.pool.clone(),
        registry: s.registry.clone(),
        hook_runner: Arc::new(
            loom_plugin::hook_runner::CompositeHookRunner::without_plugins(
                loom_core::doctype::RhaiHookRunner::new(
                    Arc::new(loom_core::script::create_engine()),
                    loom_core::script::ScriptCache::new(),
                ),
            ),
        ),
        plugins: None,
        realtime: loom_api::realtime::RealtimeHub::new(),
        cache: loom_api::AppCache::new(),
        assistant: Arc::new(loom_api::assistant::Assistant::disabled("tests")),
        studio: Some(studio),
        studio_assistant: None,
    };
    let app = loom_api::server::build_router(state, None);
    let pw = loom_core::auth::hash_password("pw-12345678");
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ('sam@example.com', $1, '[\"Sales\"]')")
        .bind(&pw)
        .execute(&s.db.pool)
        .await
        .unwrap();
    let login = |email: &'static str, password: &'static str| {
        let app = app.clone();
        async move {
            let req = Request::post("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "email": email, "password": password }).to_string(),
                ))
                .unwrap();
            let res = app.oneshot(req).await.unwrap();
            res.headers()["set-cookie"]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_string()
        }
    };
    let admin = login("Administrator", "admin").await;
    let sam = login("sam@example.com", "pw-12345678").await;
    let send = |method: &str, uri: &str, cookie: &str, body: Option<Value>| {
        let app = app.clone();
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
            )
        }
    };

    let (status, _) = send(
        "POST",
        "/api/studio/sessions",
        &sam,
        Some(json!({ "title": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, out) = send(
        "POST",
        "/api/studio/sessions",
        &admin,
        Some(json!({ "title": "Overdue invoices" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{out}");
    let id = out["id"].as_str().unwrap().to_string();
    let (status, out) = send("GET", &format!("/api/studio/{id}"), &admin, None).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["title"], "Overdue invoices");
    assert!(out["doctypes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["name"] == "Studio Invoice" && d["rows"] == 10));
    let (_, list) = send("GET", "/api/studio/sessions", &admin, None).await;
    assert_eq!(list["data"][0]["id"], id.as_str());
    let (status, _) = send(
        "POST",
        &format!("/api/studio/{id}/http"),
        &admin,
        Some(json!({ "host": "api.example.com" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, events) = send("GET", &format!("/api/studio/{id}/events"), &admin, None).await;
    assert_eq!(events["data"].as_array().unwrap().len(), 2);
    let (status, _) = send("DELETE", &format!("/api/studio/{id}"), &admin, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}
