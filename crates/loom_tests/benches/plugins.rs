//! Plugin performance, end to end through the HTTP API.
//!
//!     TEST_DATABASE_URL=postgres://… cargo bench -p loom_tests --bench plugins
//!
//! 1. Cold and warm start: enabling a plugin (loading its module and
//!    running setup in a fresh runtime) until its first request is
//!    answered, and a request to an already running plugin.
//! 2. Hook overhead: saving a document with no plugin hook, with a hook
//!    that does nothing, and with one that changes a field.
//! 3. Route throughput: requests per second to a plugin route at several
//!    concurrency levels, next to the same read through the core API.
//!
//! Requests go through the router, session auth and permission checks as a
//! non-admin user, as the desk or an integration would call them.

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
use loom_plugin::manager::{InstallRequest, JobsOnDisable, ManagerConfig, PluginManager};
use loom_plugin::{manifest, HostConfig, PluginHost};
use loom_tests::TestDb;

fn note_meta() -> Meta {
    let field = |name: &str, ft| DocFieldMeta {
        fieldname: name.into(),
        label: Some(name.into()),
        fieldtype: ft,
        ..DocFieldMeta::default()
    };
    Meta {
        name: "Bench Note".into(),
        module: "Bench".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![field("title", FieldType::Data), field("n", FieldType::Int)],
        permissions: vec![DocPermMeta {
            role: "Bench User".into(),
            read: true,
            write: true,
            create: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

/// Routes: a constant answer, and a document read through `ctx.docs`.
const ROUTES: &str = r#"export default { setup(ctx) {
    ctx.api.get("/ping", () => ({ ok: true }));
    ctx.api.get("/note/:id", (req) => ctx.docs.get("Bench Note", req.params.id));
} };"#;
const NOOP_HOOK: &str = r#"export default { setup(ctx) {
    ctx.hooks.on("Bench Note", "before_save", () => {});
} };"#;
const CHANGING_HOOK: &str = r#"export default { setup(ctx) {
    ctx.hooks.on("Bench Note", "before_save", (doc) => ({ title: String(doc.title ?? "").toUpperCase() }));
} };"#;

fn install(name: &str, permissions: &[&str], requires: &[&str], source: &str) -> InstallRequest {
    let m = json!({
        "name": name, "version": "1.0.0", "title": name, "loom_api": "^1",
        "namespace": name.replace('-', ""), "requires": requires, "permissions": permissions,
    });
    InstallRequest {
        manifest: manifest::parse(&m.to_string()).unwrap(),
        source: source.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    }
}

async fn send(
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

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Median, p95 and max of `samples`, in ms.
fn summary(samples: &mut [Duration]) -> (f64, f64, f64) {
    samples.sort();
    let p = |q: f64| samples[((samples.len() as f64 - 1.0) * q).round() as usize];
    (ms(p(0.5)), ms(p(0.95)), ms(samples[samples.len() - 1]))
}

async fn timed<F, Fut>(iterations: usize, mut f: F) -> Vec<Duration>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    f().await; // warm-up
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t = Instant::now();
        f().await;
        samples.push(t.elapsed());
    }
    samples
}

fn row(name: &str, samples: &mut [Duration]) {
    let n = samples.len();
    let (median, p95, max) = summary(samples);
    println!("| {name} | {n} | {median:.2} | {p95:.2} | {max:.2} |");
}

/// `total` GETs of `uri`, `concurrency` at a time; requests per second.
async fn throughput(
    app: &axum::Router,
    cookie: &str,
    uri: &str,
    concurrency: usize,
    total: usize,
) -> f64 {
    let t = Instant::now();
    let mut tasks = Vec::new();
    for w in 0..concurrency {
        let (app, cookie, uri) = (app.clone(), cookie.to_string(), uri.to_string());
        let share = total / concurrency + usize::from(w < total % concurrency);
        tasks.push(tokio::spawn(async move {
            for _ in 0..share {
                send(&app, &cookie, "GET", &uri, None).await;
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    total as f64 / t.elapsed().as_secs_f64()
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    if std::env::var("TEST_DATABASE_URL").is_err() {
        eprintln!("Set TEST_DATABASE_URL to run the benchmarks");
        return;
    }
    let (db, registry) = TestDb::with_doctypes(vec![note_meta()]).await;
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = Arc::new(PluginManager::new(
        host,
        db.pool.clone(),
        ManagerConfig::default(),
    ));
    let rhai = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    let hooks = Arc::new(CompositeHookRunner::new(
        Arc::new(rhai),
        plugins.registry().clone(),
    ));
    let state = AppState {
        pool: db.pool.clone(),
        registry: registry.clone(),
        hook_runner: hooks,
        plugins: Some(plugins.clone()),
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

    plugins
        .install(install(
            "bench-routes",
            &[
                "api:auth:/ping",
                "api:auth:/note/:id",
                "doc:read:Bench Note",
            ],
            &["api@1", "docs@1"],
            ROUTES,
        ))
        .await
        .unwrap();
    for (name, source, perms) in [
        ("bench-noop", NOOP_HOOK, &["doc:read:Bench Note"][..]),
        (
            "bench-change",
            CHANGING_HOOK,
            &["doc:read:Bench Note", "doc:write:Bench Note"][..],
        ),
    ] {
        plugins
            .install(install(name, perms, &["hooks@1"], source))
            .await
            .unwrap();
    }
    let note = send(
        &app,
        &cookie,
        "POST",
        "/api/resource/Bench Note".replace(' ', "%20").as_str(),
        Some(&json!({ "title": "x", "n": 1 })),
    )
    .await;
    let id = note["data"]["id"].as_str().unwrap().to_string();

    println!("\n### Start\n");
    println!("| Operation | Runs | Median ms | p95 ms | Max ms |\n|---|---:|---:|---:|---:|");
    // Cold: from enabling the plugin (load the module, run setup in a new
    // runtime) to its first request answered.
    let (mut enable, mut cold) = (Vec::new(), Vec::new());
    for _ in 0..30 {
        let t = Instant::now();
        plugins.enable("bench-routes").await.unwrap();
        let enabled = t.elapsed();
        send(&app, &cookie, "GET", "/api/p/benchroutes/ping", None).await;
        cold.push(t.elapsed());
        enable.push(enabled);
        plugins
            .disable("bench-routes", JobsOnDisable::Keep)
            .await
            .unwrap();
    }
    row("Enable a plugin (module loaded, setup run)", &mut enable);
    row("Cold: enable, then its first request answered", &mut cold);
    plugins.enable("bench-routes").await.unwrap();
    let ping = "/api/p/benchroutes/ping";
    let mut warm = timed(500, || async {
        send(&app, &cookie, "GET", ping, None).await;
    })
    .await;
    row("Warm: a request to a running plugin's route", &mut warm);
    let core = format!("/api/resource/Bench%20Note/{id}");
    let through = format!("/api/p/benchroutes/note/{id}");
    let mut core_read = timed(500, || async {
        send(&app, &cookie, "GET", &core, None).await;
    })
    .await;
    row("Read a document through the core API", &mut core_read);
    let mut plugin_read = timed(500, || async {
        send(&app, &cookie, "GET", &through, None).await;
    })
    .await;
    row(
        "The same read through a plugin route (ctx.docs.get)",
        &mut plugin_read,
    );

    println!("\n### Hook overhead on a save\n");
    println!(
        "| Save (insert) with | Runs | Median ms | p95 ms | Max ms |\n|---|---:|---:|---:|---:|"
    );
    let insert = "/api/resource/Bench%20Note";
    let body = json!({ "title": "bench", "n": 2 });
    plugins
        .disable("bench-routes", JobsOnDisable::Keep)
        .await
        .unwrap();
    let mut none = timed(300, || async {
        send(&app, &cookie, "POST", insert, Some(&body)).await;
    })
    .await;
    row("No plugin hooks", &mut none);
    plugins.enable("bench-noop").await.unwrap();
    let mut noop = timed(300, || async {
        send(&app, &cookie, "POST", insert, Some(&body)).await;
    })
    .await;
    row("A before_save hook that does nothing", &mut noop);
    plugins
        .disable("bench-noop", JobsOnDisable::Keep)
        .await
        .unwrap();
    plugins.enable("bench-change").await.unwrap();
    let mut change = timed(300, || async {
        let saved = send(&app, &cookie, "POST", insert, Some(&body)).await;
        assert_eq!(saved["data"]["title"], "BENCH");
    })
    .await;
    row("A before_save hook that changes a field", &mut change);
    plugins
        .disable("bench-change", JobsOnDisable::Keep)
        .await
        .unwrap();

    println!("\n### Route throughput\n");
    println!("| Concurrency | Plugin route (req/s) | Plugin route reading a document (req/s) | Core API read (req/s) |\n|---:|---:|---:|---:|");
    plugins.enable("bench-routes").await.unwrap();
    // The median of three trials: one run on a small machine is noisy.
    async fn median_rps(app: &axum::Router, cookie: &str, uri: &str, concurrency: usize) -> f64 {
        let mut trials = Vec::new();
        for _ in 0..3 {
            trials.push(throughput(app, cookie, uri, concurrency, 2000).await);
        }
        trials.sort_by(|a, b| a.total_cmp(b));
        trials[1]
    }
    for concurrency in [1, 4, 16, 32] {
        let ping_rps = median_rps(&app, &cookie, ping, concurrency).await;
        let read_rps = median_rps(&app, &cookie, &through, concurrency).await;
        let core_rps = median_rps(&app, &cookie, &core, concurrency).await;
        println!("| {concurrency} | {ping_rps:.0} | {read_rps:.0} | {core_rps:.0} |");
    }
}
