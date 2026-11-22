//! End-to-end performance benchmarks over the HTTP API.
//!
//!     TEST_DATABASE_URL=postgres://… cargo bench -p loom_tests --bench perf
//!
//! 1. Lists over 100,000 rows: first page, filtered and sorted, search, a
//!    deep page, a 500-row page, and a grouped count.
//! 2. A document with 500 child rows: create, read, and save it back with
//!    one row changed (what the desk sends).
//!
//! Requests go through the full stack (router, auth, permissions as a
//! non-admin user, controller, Postgres) as the desk would call them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use loom_api::assistant::Assistant;
use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::RhaiHookRunner;
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_tests::TestDb;

const ROWS: i64 = 100_000;
const CHILD_ROWS: usize = 500;

fn field(name: &str, ft: FieldType) -> DocFieldMeta {
    DocFieldMeta {
        fieldname: name.into(),
        label: Some(name.into()),
        fieldtype: ft,
        ..DocFieldMeta::default()
    }
}

fn perms() -> Vec<DocPermMeta> {
    vec![DocPermMeta {
        role: "Bench User".into(),
        read: true,
        write: true,
        create: true,
        delete: true,
        ..DocPermMeta::default()
    }]
}

fn item_meta() -> Meta {
    let mut status = field("status", FieldType::Select);
    status.options = Some("Open\nPaid\nCancelled".into());
    status.in_standard_filter = true;
    let mut title = field("title", FieldType::Data);
    title.in_list_view = true;
    Meta {
        name: "Bench Item".into(),
        module: "Bench".into(),
        naming_rule: NamingRule::Hash,
        title_field: Some("title".into()),
        search_fields: vec!["customer".into()],
        fields: vec![
            title,
            status,
            field("customer", FieldType::Data),
            field("amount", FieldType::Currency),
            field("posting_date", FieldType::Date),
        ],
        permissions: perms(),
        ..Meta::default()
    }
}

fn line_meta() -> Meta {
    Meta {
        name: "Bench Line".into(),
        module: "Bench".into(),
        is_child_table: true,
        naming_rule: NamingRule::Hash,
        fields: vec![
            field("item", FieldType::Data),
            field("qty", FieldType::Int),
            field("rate", FieldType::Currency),
            field("amount", FieldType::Currency),
        ],
        ..Meta::default()
    }
}

fn order_meta() -> Meta {
    let mut items = field("items", FieldType::Table);
    items.options = Some("Bench Line".into());
    Meta {
        name: "Bench Order".into(),
        module: "Bench".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![
            field("customer", FieldType::Data),
            items,
            field("total", FieldType::Currency),
        ],
        permissions: perms(),
        ..Meta::default()
    }
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{:02X}", b),
        })
        .collect()
}

async fn call(
    app: &axum::Router,
    cookie: &str,
    method: &str,
    uri: &str,
    body: Option<&Value>,
) -> Value {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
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
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert!(
        status == StatusCode::OK || status == StatusCode::CREATED,
        "{method} {uri}: {status} {v}"
    );
    v
}

struct Stats {
    name: String,
    samples: Vec<Duration>,
    note: String,
}

impl Stats {
    fn row(&self) -> String {
        let mut s = self.samples.clone();
        s.sort();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let p = |q: f64| s[((s.len() as f64 - 1.0) * q).round() as usize];
        format!(
            "| {} | {} | {:.1} | {:.1} | {:.1} | {} |",
            self.name,
            s.len(),
            ms(p(0.5)),
            ms(p(0.95)),
            ms(s[s.len() - 1]),
            self.note
        )
    }
}

async fn measure<F, Fut>(name: &str, iterations: usize, mut f: F) -> Stats
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = String>,
{
    // One warm-up run (caches, prepared statements).
    let _ = f(usize::MAX).await;
    let mut samples = Vec::with_capacity(iterations);
    let mut note = String::new();
    for i in 0..iterations {
        let t = Instant::now();
        note = f(i).await;
        samples.push(t.elapsed());
    }
    Stats {
        name: name.into(),
        samples,
        note,
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    if std::env::var("TEST_DATABASE_URL").is_err() {
        eprintln!("Set TEST_DATABASE_URL to run the benchmarks");
        return;
    }
    let (db, registry) = TestDb::with_doctypes(vec![item_meta(), line_meta(), order_meta()]).await;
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
        assistant: Arc::new(Assistant::disabled("benchmarks")),
        studio: None,
        studio_assistant: None,
    };
    let app = build_router(state, None);

    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ('bench@site.test', $1, '[\"Bench User\"]')")
        .bind(loom_core::auth::hash_password("bench-password"))
        .execute(&db.pool)
        .await
        .unwrap();
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"email": "bench@site.test", "password": "bench-password"}).to_string(),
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

    // Seed 100k rows directly (the seed itself is not the benchmark).
    let t = Instant::now();
    sqlx::query(
        "INSERT INTO \"bench_item\" (id, title, status, customer, amount, posting_date, owner, modified_by, creation, modified, docstatus, idx) \
         SELECT md5(g::text), 'Item ' || g, (ARRAY['Open','Paid','Cancelled'])[1 + g % 3], 'cust-' || (g % 5000), \
                round((g % 100000) / 7.0, 2), DATE '2026-01-01' + (g % 365)::int, 'bench@site.test', 'bench@site.test', \
                NOW() - (g || ' seconds')::interval, NOW() - (g || ' seconds')::interval, 0, 0 \
         FROM generate_series(1, $1) g",
    )
    .bind(ROWS)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE \"bench_item\"")
        .execute(&db.pool)
        .await
        .unwrap();
    eprintln!("seeded {} rows in {:.1}s", ROWS, t.elapsed().as_secs_f64());

    let mut results = Vec::new();
    let list = "/api/resource/Bench%20Item";
    let rows = |v: &Value| {
        format!(
            "{} rows",
            v["data"].as_array().map(|a| a.len()).unwrap_or(0)
        )
    };

    results.push(
        measure("List, first page (20, newest first)", 50, |_| {
            let (app, cookie) = (app.clone(), cookie.clone());
            async move { rows(&call(&app, &cookie, "GET", list, None).await) }
        })
        .await,
    );
    let filtered = format!(
        "{list}?filters={}&order_by={}&limit=20",
        enc(r#"[["status","=","Open"],["amount",">",5000]]"#),
        enc("amount desc")
    );
    results.push(
        measure("List, filter + sort by amount", 50, |_| {
            let (app, cookie, uri) = (app.clone(), cookie.clone(), filtered.clone());
            async move { rows(&call(&app, &cookie, "GET", &uri, None).await) }
        })
        .await,
    );
    results.push(
        measure("List, search (customer)", 30, |i| {
            let (app, cookie) = (app.clone(), cookie.clone());
            async move {
                let uri = format!("{list}?search=cust-{}", 100 + i % 900);
                rows(&call(&app, &cookie, "GET", &uri, None).await)
            }
        })
        .await,
    );
    results.push(
        measure("List, deep page (offset 50,000)", 30, |_| {
            let (app, cookie) = (app.clone(), cookie.clone());
            async move {
                rows(
                    &call(
                        &app,
                        &cookie,
                        "GET",
                        &format!("{list}?limit=20&offset=50000"),
                        None,
                    )
                    .await,
                )
            }
        })
        .await,
    );
    results.push(
        measure("List, 500-row page", 30, |_| {
            let (app, cookie) = (app.clone(), cookie.clone());
            async move { rows(&call(&app, &cookie, "GET", &format!("{list}?limit=500"), None).await) }
        })
        .await,
    );
    results.push(
        measure("Count grouped by status (100k)", 30, |_| {
            let (app, cookie) = (app.clone(), cookie.clone());
            async move {
                let v = call(
                    &app,
                    &cookie,
                    "GET",
                    "/api/aggregate/Bench%20Item?aggregate=count&group_by=status",
                    None,
                )
                .await;
                format!(
                    "{} groups",
                    v["data"].as_array().map(|a| a.len()).unwrap_or(0)
                )
            }
        })
        .await,
    );
    results.push(
        measure("Sum of amount, this year (100k)", 30, |_| {
            let (app, cookie) = (app.clone(), cookie.clone());
            async move {
                let uri = format!(
                    "/api/aggregate/Bench%20Item?aggregate=sum&field=amount&filters={}",
                    enc(r#"[["posting_date",">=","@year_start"]]"#)
                );
                call(&app, &cookie, "GET", &uri, None).await;
                "1 value".into()
            }
        })
        .await,
    );

    // A document with 500 child rows.
    let lines: Vec<Value> = (0..CHILD_ROWS)
        .map(|i| json!({ "item": format!("SKU-{i:04}"), "qty": 1 + i % 7, "rate": "12.50", "amount": format!("{}.50", 12 * (1 + i % 7)) }))
        .collect();
    let order = json!({ "customer": "cust-1", "items": lines, "total": "1000.00" });
    let created = std::sync::Mutex::new(Vec::<String>::new());
    results.push(
        measure("Create order with 500 child rows", 10, |_| {
            let (app, cookie, order) = (app.clone(), cookie.clone(), order.clone());
            let created = &created;
            async move {
                let v = call(
                    &app,
                    &cookie,
                    "POST",
                    "/api/resource/Bench%20Order",
                    Some(&order),
                )
                .await;
                created
                    .lock()
                    .unwrap()
                    .push(v["data"]["id"].as_str().unwrap().to_string());
                format!(
                    "{} rows saved",
                    v["data"]["items"].as_array().unwrap().len()
                )
            }
        })
        .await,
    );
    let name = created.lock().unwrap()[0].clone();
    let uri = format!("/api/resource/Bench%20Order/{}", enc(&name));
    let doc = call(&app, &cookie, "GET", &uri, None).await["data"].clone();
    results.push(
        measure("Read order with 500 child rows", 20, |_| {
            let (app, cookie, uri) = (app.clone(), cookie.clone(), uri.clone());
            async move {
                format!(
                    "{} rows",
                    call(&app, &cookie, "GET", &uri, None).await["data"]["items"]
                        .as_array()
                        .unwrap()
                        .len()
                )
            }
        })
        .await,
    );
    results.push(
        measure("Save order, 1 of 500 rows changed", 10, |i| {
            let (app, cookie, uri) = (app.clone(), cookie.clone(), uri.clone());
            let mut doc = doc.clone();
            async move {
                doc["items"][(i % CHILD_ROWS).min(CHILD_ROWS - 1)]["qty"] = json!(100 + i % 50);
                let v = call(&app, &cookie, "PUT", &uri, Some(&doc)).await;
                format!("{} rows", v["data"]["items"].as_array().unwrap().len())
            }
        })
        .await,
    );

    println!("| Operation | Runs | Median ms | p95 ms | Max ms | Result |");
    println!("|---|---|---|---|---|---|");
    for r in &results {
        println!("{}", r.row());
    }
}
