//! Plugin pages: their files and CSP, the list the desk shows, and the
//! bridge, which reads data as the person using the page within the
//! plugin's grant (both sides of P2 acceptance test 4 the server enforces).
//! Trusted slots and field types: shown only once a System Manager trusts
//! the plugin, and no longer after an upgrade.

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
use loom_core::RequestContext;
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::manager::{ManagerConfig, PluginManager};
use loom_plugin::{package, HostConfig, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

const PERMISSIONS: &[&str] = &[
    "ui:page",
    "ui:widget",
    "ui:slot:navbar.right",
    "ui:fieldtype",
    "doc:read:Shop Order",
    "doc:read:Shop Secret",
    "doc:read:Shop Payroll",
    "doc:write:Shop Order",
    // What its pages may read: not Shop Payroll.
    "ui:read:Shop Order",
    "ui:read:Shop Secret",
];

fn ui_package(version: &str) -> Vec<u8> {
    let manifest = json!({
        "name": "shop-ui", "version": version, "title": "Shop", "loom_api": "^1", "namespace": "shop",
        "requires": ["ui@1", "docs@1"], "permissions": PERMISSIONS,
    });
    let server = r#"export default { setup(ctx) {
      ctx.ui.page({ route: "orders", title: "Orders", entry: "index.html" });
      ctx.ui.widget({ name: "late", title: "Late orders", entry: "widget.html", size: "small" });
      ctx.ui.slot("navbar.right", { entry: "badge.js" });
      ctx.ui.fieldType("stars", { entry: "stars.js", title: "Stars" });
    } };"#;
    let tests = r#"import { expect, it } from "@loom/plugin-test";
it("registers its UI", async (t) => expect((await t.registrations()).length).toBe(4));
export { default } from "@loom/plugin-test/runner";"#;
    package::write(&BTreeMap::from([
        ("plugin.json".to_string(), manifest.to_string().into_bytes()),
        ("dist/server.js".to_string(), server.as_bytes().to_vec()),
        ("dist/tests.js".to_string(), tests.as_bytes().to_vec()),
        (
            "dist/ui/index.html".to_string(),
            br#"<!doctype html><script type="module" src="./app.js"></script>"#.to_vec(),
        ),
        (
            "dist/ui/widget.html".to_string(),
            b"<!doctype html><p>late</p>".to_vec(),
        ),
        ("dist/ui/app.js".to_string(), b"console.log('hi')".to_vec()),
        (
            "dist/ui/badge.js".to_string(),
            b"export function mount(el) { el.textContent = 'shop'; }".to_vec(),
        ),
        (
            "dist/ui/stars.js".to_string(),
            b"export function mount(el) {}".to_vec(),
        ),
    ]))
}

fn doctype(name: &str, role: &str) -> Meta {
    serde_json::from_value(json!({
        "name": name, "module": "Shop", "naming_rule": "hash",
        "fields": [{ "fieldname": "title", "fieldtype": "Data", "in_list_view": true }],
        "permissions": [{ "role": role, "read": true }],
    }))
    .unwrap()
}

struct Site {
    db: TestDb,
    app: axum::Router,
    admin: String,
    sam: String,
    admin_ctx: RequestContext,
    plugins: Arc<PluginManager>,
}

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn login(app: &axum::Router, email: &str, password: &str) -> String {
    let req = Request::post("/api/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "email": email, "password": password }).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    res.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

impl Site {
    /// Upload `package`, then install or upgrade with a changeset.
    async fn apply(&self, package: Vec<u8>, upgrade: bool) {
        let req = Request::post("/api/plugins/packages")
            .header("cookie", &self.admin)
            .body(Body::from(package))
            .unwrap();
        let (status, _, out) = send(&self.app, req).await;
        assert_eq!(status, StatusCode::CREATED, "{out}");
        let admin = &self.admin_ctx;
        let mut conn = self.db.pool.acquire().await.unwrap();
        let cs = changeset::create(&mut conn, admin, "shop", None)
            .await
            .unwrap();
        let package = out["sha256"].as_str().unwrap().to_string();
        let approve_permissions = PERMISSIONS.iter().map(|s| s.to_string()).collect();
        let op = match upgrade {
            false => ChangesetOp::InstallPlugin {
                package,
                approve_permissions,
            },
            true => ChangesetOp::UpgradePlugin {
                plugin: "shop-ui".into(),
                package,
                approve_permissions,
            },
        };
        changeset::set_operations(&mut conn, admin, &cs.name, vec![op])
            .await
            .unwrap();
        let limits = loom_core::script::ScriptLimits::default();
        let (cs, results) = changeset::run_tests(&mut conn, admin, &cs.name, limits)
            .await
            .unwrap();
        assert!(cs.tests_passed, "{results:?}");
        changeset::approve(&mut conn, admin, &cs.name)
            .await
            .unwrap();
        let mut tx = self.db.pool.begin().await.unwrap();
        changeset::apply(&mut tx, admin, &cs.name, false, false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        self.plugins.sync().await.unwrap();
    }
}

async fn site() -> Site {
    loom_plugin::register_changeset_ops();
    let (db, registry) = TestDb::with_doctypes(vec![
        Meta::doctype_meta(),
        changeset::changeset_meta(),
        doctype("Shop Order", "Sales"),
        doctype("Shop Secret", "Manager"),
        doctype("Shop Payroll", "Sales"),
    ])
    .await;
    let pw = loom_core::auth::hash_password("pw-12345678");
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ('sam@example.com', $1, '[\"Sales\"]')")
        .bind(&pw)
        .execute(&db.pool)
        .await
        .unwrap();
    let admin_ctx = system_ctx(&db.pool, registry.clone());
    for (doctype, title) in [
        ("Shop Order", "O-1"),
        ("Shop Secret", "S-1"),
        ("Shop Payroll", "P-1"),
    ] {
        let meta = registry.get_meta(doctype).await.unwrap();
        loom_core::doctype::controller::insert(
            &admin_ctx,
            &meta,
            &mut json!({ "title": title }),
            &noop_hooks(),
        )
        .await
        .unwrap();
    }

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
    let admin = login(&app, "Administrator", "admin").await;
    let sam = login(&app, "sam@example.com", "pw-12345678").await;
    let site = Site {
        db,
        app,
        admin,
        sam,
        admin_ctx,
        plugins,
    };
    site.apply(ui_package("1.0.0"), false).await;
    site
}

fn get(uri: &str, cookie: Option<&str>) -> Request<Body> {
    let mut req = Request::get(uri).header("host", "erp.example.com");
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    req.body(Body::empty()).unwrap()
}

/// What `/api/plugins/ui` lists, as "kind key" (as Sam sees it).
async fn listed(s: &Site) -> Vec<String> {
    let (_, _, ui) = send(&s.app, get("/api/plugins/ui", Some(&s.sam))).await;
    let mut keys: Vec<String> = ui["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} {}",
                e["kind"].as_str().unwrap(),
                e["key"].as_str().unwrap()
            )
        })
        .collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn pages_are_served_strictly_and_read_only_what_both_may() {
    skip_without_db!();
    let s = site().await;

    // Files: public, CORS *, the strict CSP on HTML.
    let res = s
        .app
        .clone()
        .oneshot(get("/api/plugin-ui/shop/1.0.0/index.html", None))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let h = res.headers();
    assert_eq!(h["access-control-allow-origin"], "*");
    assert_eq!(h["content-type"], "text/html; charset=utf-8");
    let csp = h["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("script-src http://erp.example.com;"), "{csp}");
    assert!(csp.contains("connect-src 'none'"));
    assert!(csp.contains("sandbox allow-scripts;"), "{csp}");
    assert!(csp.contains("form-action 'none'"));
    for loose in [
        "allow-forms",
        "allow-popups",
        "allow-top-navigation",
        "allow-same-origin",
    ] {
        assert!(!csp.contains(loose), "{csp}");
    }
    assert!(csp.contains("frame-ancestors http://erp.example.com"));
    let res = s
        .app
        .clone()
        .oneshot(get("/api/plugin-ui/shop/1.0.0/app.js", None))
        .await
        .unwrap();
    assert_eq!(
        res.headers()["content-type"],
        "text/javascript; charset=utf-8"
    );
    assert!(res.headers().get("content-security-policy").is_none());
    for missing in [
        "/api/plugin-ui/shop/1.0.0/../plugin.json",
        "/api/plugin-ui/shop/1.0.0/plugin.json",
        "/api/plugin-ui/shop/9.9.9/index.html",
    ] {
        let status = s
            .app
            .clone()
            .oneshot(get(missing, None))
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    }
    // A separate origin, when the site has one.
    sqlx::query("INSERT INTO \"__site_config\" (key, value) VALUES ('plugin_ui_origin', '\"https://plugins.example.com\"')")
        .execute(&s.db.pool)
        .await
        .unwrap();
    let res = s
        .app
        .clone()
        .oneshot(get("/api/plugin-ui/shop/1.0.0/index.html", None))
        .await
        .unwrap();
    let csp = res.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        csp.contains("script-src https://plugins.example.com;"),
        "{csp}"
    );

    // Everyone signed in sees the pages (the plugin isn't trusted, so not
    // its slots or field types).
    let (_, _, ui) = send(&s.app, get("/api/plugins/ui", Some(&s.sam))).await;
    assert_eq!(ui["origin"], "https://plugins.example.com");
    assert_eq!(listed(&s).await, ["page orders", "widget late"]);

    // The bridge: as Sam, within the plugin's grant.
    let call = |cookie: &str, service: &str, method: &str, args: Value| {
        Request::post("/api/plugins/shop-ui/bridge")
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "service": service, "method": method, "args": args }).to_string(),
            ))
            .unwrap()
    };
    let (status, _, out) = send(
        &s.app,
        call(
            &s.sam,
            "docs",
            "list",
            json!(["Shop Order", { "fields": ["title"] }]),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["data"][0]["title"], "O-1");
    // The plugin may read Shop Secret; Sam may not.
    let (status, _, out) = send(&s.app, call(&s.sam, "docs", "list", json!(["Shop Secret"]))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
    // Sam may read Shop Payroll, and so may the plugin's own code, but not
    // its pages: no ui:read:Shop Payroll.
    let (status, _, out) = send(
        &s.app,
        call(&s.sam, "docs", "list", json!(["Shop Payroll"])),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .contains("ui:read:Shop Payroll"),
        "{out}"
    );
    // The admin may read Shop Secret through it.
    let (status, _, out) = send(
        &s.app,
        call(
            &s.admin,
            "docs",
            "list",
            json!(["Shop Secret", { "fields": ["title"] }]),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    // Only reads: writes go through the plugin's own routes.
    for (service, method, args) in [
        ("kv", "set", json!(["a", 1])),
        (
            "docs",
            "insert",
            json!([{ "doctype": "Shop Order", "title": "O-2" }]),
        ),
        (
            "docs",
            "update",
            json!(["Shop Order", "x", { "title": "y" }]),
        ),
    ] {
        let (status, _, out) = send(&s.app, call(&s.admin, service, method, args)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{service}.{method}: {out}");
    }

    // The approval warns what a page can do.
    let (_, _, page) = send(&s.app, get("/api/plugins/shop-ui", Some(&s.admin))).await;
    let ui_page = page["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["permission"] == "ui:page")
        .unwrap()
        .clone();
    assert!(
        ui_page["description"]
            .as_str()
            .unwrap()
            .contains("can send any data it shows to other websites"),
        "{ui_page}"
    );
}

#[tokio::test]
async fn a_page_that_navigates_away_gets_its_plugin_disabled_and_audited() {
    skip_without_db!();
    let s = site().await;
    let navigated = |cookie: &str, key: &str| {
        Request::post("/api/plugins/shop-ui/navigated")
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(Body::from(json!({ "key": key }).to_string()))
            .unwrap()
    };
    // Only for a page or widget it has.
    assert_eq!(
        send(&s.app, navigated(&s.sam, "nope")).await.0,
        StatusCode::NOT_FOUND
    );

    // The report comes from a browser and can't be verified: from someone
    // who isn't a System Manager it's recorded and the System Managers are
    // told, but the plugin keeps running (security review finding 4: else
    // anyone signed in could disable any plugin with a page).
    let (status, _, out) = send(&s.app, navigated(&s.sam, "orders")).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out, json!({ "disabled": false, "reported": true }));
    let (_, _, page) = send(&s.app, get("/api/plugins/shop-ui", Some(&s.admin))).await;
    assert_eq!(page["state"], "enabled");
    let told: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__notification\" WHERE user_email = 'Administrator' AND subject LIKE '%page left its own files'",
    )
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(told, 1);
    // A second report within the hour is recorded, without telling them again.
    send(&s.app, navigated(&s.sam, "orders")).await;
    let told_again: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__notification\" WHERE user_email = 'Administrator' AND subject LIKE '%page left its own files'",
    )
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(told_again, 1);

    // A System Manager's desk reporting it disables the plugin at once.
    let (status, _, out) = send(&s.app, navigated(&s.admin, "orders")).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let (_, _, page) = send(&s.app, get("/api/plugins/shop-ui", Some(&s.admin))).await;
    assert_eq!(page["state"], "disabled");
    assert!(
        page["disabled_reason"]
            .as_str()
            .unwrap()
            .contains("its page orders loaded something other than the plugin's own files"),
        "{page}"
    );
    let actions: Vec<(&str, &str)> = page["audit"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["action"].as_str().unwrap(), a["user"].as_str().unwrap()))
        .collect();
    for wanted in [
        ("ui_navigated_reported", "sam@example.com"),
        ("ui_navigated", "Administrator"),
        ("disable", "Administrator"),
    ] {
        assert!(actions.contains(&wanted), "{wanted:?} not in {actions:?}");
    }
    // Its pages are gone from the desk.
    assert_eq!(listed(&s).await, Vec::<String>::new());
}

#[tokio::test]
async fn only_a_trusted_plugin_runs_code_in_the_desk_and_an_upgrade_untrusts_it() {
    skip_without_db!();
    let s = site().await;
    assert_eq!(listed(&s).await, ["page orders", "widget late"]);

    let trust = |cookie: &str, trusted: bool| {
        Request::post("/api/plugins/shop-ui/trust")
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(Body::from(json!({ "trusted": trusted }).to_string()))
            .unwrap()
    };
    assert_eq!(
        send(&s.app, trust(&s.sam, true)).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, _, out) = send(&s.app, trust(&s.admin, true)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(
        listed(&s).await,
        [
            "fieldtype stars",
            "page orders",
            "slot navbar.right",
            "widget late"
        ]
    );
    let (_, _, page) = send(&s.app, get("/api/plugins/shop-ui", Some(&s.admin))).await;
    assert_eq!(page["trusted"], true);
    assert_eq!(page["audit"][0]["action"], "trust");
    assert_eq!(page["audit"][0]["detail"]["version"], "1.0.0");

    // New code isn't trusted until someone trusts it again.
    s.apply(ui_package("1.1.0"), true).await;
    assert_eq!(listed(&s).await, ["page orders", "widget late"]);
    let (_, _, page) = send(&s.app, get("/api/plugins/shop-ui", Some(&s.admin))).await;
    assert_eq!(page["trusted"], false);

    // A field's widget names a plugin field type.
    let mut meta = doctype("Shop Review", "Sales");
    meta.fields[0].widget = Some("shop.stars".into());
    assert!(loom_core::ident::validate_meta(&meta).is_ok());
    meta.fields[0].widget = Some("stars".into());
    let err = loom_core::ident::validate_meta(&meta)
        .unwrap_err()
        .to_string();
    assert!(err.contains("must be <namespace>.<name>"), "{err}");
}
