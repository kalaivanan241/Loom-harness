//! Acceptance tests 1 (registrations come and go with enable and disable)
//! and 2 (service dependencies and cycles), plus the leak check.

use std::sync::Arc;
use std::time::{Duration, Instant};

use loom_plugin::manager::{
    Change, InstallRequest, JobsOnDisable, ManagerConfig, ManagerError, PluginManager,
};
use loom_plugin::{manifest, Event, HostConfig, Invocation, InvocationLimits, Lane, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

fn manager(db: &TestDb) -> PluginManager {
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let config = ManagerConfig {
        drain: Duration::from_millis(300),
        ..ManagerConfig::default()
    };
    PluginManager::new(host, db.pool.clone(), config)
}

fn plugin(name: &str, extra: Value, source: &str) -> InstallRequest {
    let mut m = json!({
        "name": name,
        "version": "1.0.0",
        "title": name,
        "loom_api": "^1.0",
        "namespace": name.replace('-', ""),
    });
    for (k, v) in extra.as_object().unwrap() {
        m[k] = v.clone();
    }
    InstallRequest {
        manifest: manifest::parse(&m.to_string()).unwrap(),
        source: format!("import {{ definePlugin }} from '@loom/plugin-sdk';\n{source}"),
        owned_doctypes: vec![],
        settings: json!({ "at": "09:00" }),
    }
}

const HELLO: &str = r#"
export default definePlugin({
  setup(ctx) {
    ctx.hooks.on("Note", "before_save", (doc) => ({ title: doc.title + "!" }));
    ctx.api.get("/ping", () => ({ status: 200, body: "pong" }));
    ctx.queue.handle("sync", () => ctx.host.never());
    ctx.scheduler.daily("report", ctx.settings.at, () => null);
    return () => {};
  },
});
"#;

fn hello() -> InstallRequest {
    plugin(
        "hello",
        json!({
            "requires": ["hooks@1", "api@1", "queue@1", "scheduler@1"],
            "permissions": ["doc:read:Note", "api:auth:/ping"],
        }),
        HELLO,
    )
}

async fn rows(db: &TestDb, plugin: &str) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT kind, key FROM \"__plugin_registration\" WHERE plugin = $1 ORDER BY kind, key",
    )
    .bind(plugin)
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

/// Run a handler whose host calls are all refused.
async fn invoke(
    handler: &loom_plugin::registry::Handler,
    args: Vec<Value>,
) -> Result<Value, String> {
    let inv = Invocation::new(handler.id, args, InvocationLimits::INTERACTIVE);
    let mut run = handler
        .plugin
        .pool
        .start(Lane::Interactive, inv)
        .await
        .unwrap();
    loop {
        match run.next().await {
            Event::Call(call) => drop(call),
            Event::Done(out) => return out.map_err(|e| e.to_string()),
        }
    }
}

#[tokio::test]
async fn enabling_registers_and_disabling_leaves_nothing() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    m.install(hello()).await.unwrap();
    assert!(rows(&db, "hello").await.is_empty());

    for round in 0..2 {
        assert_eq!(
            m.enable("hello").await.unwrap(),
            [Change::Activated("hello".into())]
        );
        let reg = m.registry();
        let hooks = reg.hooks("Note", "before_save");
        assert_eq!(hooks.len(), 1, "round {round}");
        assert_eq!(
            invoke(&hooks[0], vec![json!({ "title": "Hi" })]).await,
            Ok(json!({ "title": "Hi!" }))
        );
        assert!(reg.route("hello", "GET", "/ping").is_some());
        assert!(reg.job("hello", "sync").is_some());
        let schedules = reg.schedules();
        assert_eq!(schedules[0].task_id(), "plugin:hello/report");
        assert_eq!(schedules[0].cron, "0 9 * * *");
        assert_eq!(
            rows(&db, "hello").await,
            [
                ("cleanup".into(), "cleanup".into()),
                ("hook".into(), "Note:before_save".into()),
                ("job".into(), "sync".into()),
                ("route".into(), "GET /ping".into()),
                ("schedule".into(), "report".into()),
            ]
        );

        let changes = m.disable("hello", JobsOnDisable::Keep).await.unwrap();
        assert_eq!(
            changes,
            [Change::Deactivated {
                plugin: "hello".into(),
                reason: "disabled".into()
            }]
        );
        assert!(reg.entries_for("hello").is_empty());
        assert!(reg.hooks("Note", "before_save").is_empty());
        assert!(reg.schedules().is_empty());
        assert!(rows(&db, "hello").await.is_empty());
        let status = &m.status().await[0];
        assert!(!status.enabled && !status.active);
    }
}

#[tokio::test]
async fn a_leaked_registration_fails_disable_loudly() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    m.install(hello()).await.unwrap();
    m.enable("hello").await.unwrap();
    // A row nothing in this process will dispose.
    sqlx::query("INSERT INTO \"__plugin_registration\" (plugin, version, kind, key) VALUES ('hello', '1.0.0', 'job', 'ghost')")
        .execute(&db.pool)
        .await
        .unwrap();
    match m.disable("hello", JobsOnDisable::Keep).await {
        Err(ManagerError::Leak { plugin, entries }) => {
            assert_eq!(plugin, "hello");
            assert_eq!(entries, ["job ghost (in __plugin_registration)"]);
        }
        other => panic!("{other:?}"),
    }
    // Cleaned up anyway, so the plugin can come back.
    assert!(rows(&db, "hello").await.is_empty());
    m.enable("hello").await.unwrap();
}

#[tokio::test]
async fn disabling_waits_for_running_invocations_then_cancels_them() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    m.install(hello()).await.unwrap();
    m.enable("hello").await.unwrap();
    let job = m.registry().job("hello", "sync").unwrap();
    let inv = Invocation::new(job.id, vec![], InvocationLimits::BACKGROUND);
    let mut running = job.plugin.pool.start(Lane::Background, inv).await.unwrap();
    // The job waits on a host call nobody answers.
    let Event::Call(_held) = running.next().await else {
        panic!("expected a host call");
    };

    let started = Instant::now();
    m.disable("hello", JobsOnDisable::Keep).await.unwrap();
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(300) && took < Duration::from_secs(2),
        "{took:?}"
    );
    let Event::Done(out) = running.next().await else {
        panic!("expected the job to end");
    };
    assert!(out.is_err(), "{out:?}");
}

const GREETER: &str = r#"
export default definePlugin({
  setup(ctx) {
    ctx.provide("greet.hello", { hi: (name) => "hi " + name });
  },
});
"#;

const WELCOME: &str = r#"
export default definePlugin({
  setup(ctx) {
    ctx.hooks.on("Note", "validate", () => null);
  },
});
"#;

#[tokio::test]
async fn a_dependent_follows_its_provider() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    m.install(plugin(
        "greet",
        json!({ "provides": [{ "key": "greet.hello", "version": "1.2.0" }] }),
        GREETER,
    ))
    .await
    .unwrap();
    m.install(plugin(
        "welcome",
        json!({ "requires": ["greet.hello@1", "hooks@1"], "permissions": ["doc:read:Note"] }),
        WELCOME,
    ))
    .await
    .unwrap();

    // Enabled before its provider: it waits.
    assert_eq!(m.enable("welcome").await.unwrap(), []);
    let status = m.status().await;
    let welcome = status.iter().find(|s| s.name == "welcome").unwrap();
    assert!(welcome.enabled && !welcome.active);
    assert_eq!(welcome.waiting_for, ["greet.hello@1"]);

    // The provider comes up, then the dependent, in that order.
    assert_eq!(
        m.enable("greet").await.unwrap(),
        [
            Change::Activated("greet".into()),
            Change::Activated("welcome".into())
        ]
    );
    assert_eq!(
        m.registry().provider_of("greet.hello").as_deref(),
        Some("greet")
    );
    assert_eq!(m.registry().hooks("Note", "validate").len(), 1);

    // Disabling the provider stops the dependent first.
    assert_eq!(
        m.disable("greet", JobsOnDisable::Keep).await.unwrap(),
        [
            Change::Deactivated {
                plugin: "welcome".into(),
                reason: "greet stopped providing greet.hello".into()
            },
            Change::Deactivated {
                plugin: "greet".into(),
                reason: "disabled".into()
            },
        ]
    );
    assert!(m.registry().entries_for("welcome").is_empty());
    assert!(!m.registry().has("greet.hello"));
    assert!(rows(&db, "welcome").await.is_empty());
    let status = m.status().await;
    let welcome = status.iter().find(|s| s.name == "welcome").unwrap();
    assert!(welcome.enabled && !welcome.active);

    // And it comes back with it.
    assert_eq!(
        m.enable("greet").await.unwrap(),
        [
            Change::Activated("greet".into()),
            Change::Activated("welcome".into())
        ]
    );
}

#[tokio::test]
async fn an_install_that_creates_a_cycle_is_refused() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    let source = "export default definePlugin({ setup() {} });";
    m.install(plugin(
        "alpha",
        json!({ "requires": ["beta.svc@1"], "provides": [{ "key": "alpha.svc", "version": "1.0.0" }] }),
        source,
    ))
    .await
    .unwrap();
    let err = m
        .install(plugin(
            "beta",
            json!({ "requires": ["alpha.svc@1"], "provides": [{ "key": "beta.svc", "version": "1.0.0" }] }),
            source,
        ))
        .await
        .unwrap_err();
    match &err {
        ManagerError::Cycle { plugin, path } => {
            assert_eq!(plugin, "beta");
            assert_eq!(path, &["alpha", "beta", "alpha"]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        err.to_string(),
        "installing beta would create a dependency cycle: alpha → beta → alpha"
    );
}

#[tokio::test]
async fn a_bad_registration_leaves_the_plugin_disabled() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    m.install(plugin(
        "nosy",
        json!({ "requires": ["hooks@1"], "permissions": ["doc:read:Note"] }),
        r#"export default definePlugin({ setup(ctx) { ctx.hooks.on("Customer", "before_save", () => null); } });"#,
    ))
    .await
    .unwrap();
    match m.enable("nosy").await {
        Err(ManagerError::Activation { error, .. }) => assert!(
            error.contains("PermissionDenied") && error.contains("doc:read:Customer"),
            "{error}"
        ),
        other => panic!("{other:?}"),
    }
    let status = &m.status().await[0];
    assert!(!status.enabled && !status.active);
    assert!(m.registry().entries_for("nosy").is_empty());
}

#[tokio::test]
async fn two_providers_of_one_key_cannot_both_be_active() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    let source = r#"export default definePlugin({ setup(ctx) { ctx.provide("llm.provider.fake", { complete: () => "ok" }); } });"#;
    for name in ["fake-one", "fake-two"] {
        let provides = json!({ "provides": [{ "key": "llm.provider.fake", "version": "1.0.0" }] });
        m.install(plugin(name, provides, source)).await.unwrap();
    }
    m.enable("fake-one").await.unwrap();
    let err = m.enable("fake-two").await.unwrap_err().to_string();
    assert!(err.contains("already provided by plugin fake-one"), "{err}");
}

#[tokio::test]
async fn new_settings_run_setup_again() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    m.install(hello()).await.unwrap();
    m.enable("hello").await.unwrap();
    let changes = m
        .set_settings("hello", json!({ "at": "10:30" }))
        .await
        .unwrap();
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(m.registry().schedules()[0].cron, "30 10 * * *");
}

const WATCHER: &str = r#"
export default definePlugin({
  setup(ctx) {
    const seen = (e) => ctx.kv.set(`${e.event}:${e.key}`, { provider: e.provider, has: ctx.has(e.key) });
    ctx.on("service:available", seen);
    ctx.on("service:unavailable", seen);
  },
});
"#;

#[tokio::test]
async fn optional_users_hear_when_a_provider_comes_and_goes() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = manager(&db);
    m.set_event_context(
        Arc::new(loom_core::doctype::controller::NoopHookRunner),
        system_ctx(
            &db.pool,
            Arc::new(loom_core::doctype::DocTypeRegistry::new()),
        ),
    );
    m.install(plugin(
        "greet",
        json!({ "provides": [{ "key": "greet.hello", "version": "1.2.0" }] }),
        GREETER,
    ))
    .await
    .unwrap();
    m.install(plugin(
        "watcher",
        json!({ "requires": ["kv@1"], "optional": ["greet.hello@1"] }),
        WATCHER,
    ))
    .await
    .unwrap();
    m.enable("watcher").await.unwrap();

    let kv = || async {
        sqlx::query_as::<_, (String, Value)>(
            "SELECT key, value FROM \"__plugin_kv\" WHERE plugin = 'watcher' ORDER BY key",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap()
    };
    assert!(kv().await.is_empty());

    m.enable("greet").await.unwrap();
    assert_eq!(
        kv().await,
        [(
            "service:available:greet.hello".to_string(),
            json!({ "provider": "greet", "has": true })
        )]
    );
    // An optional dependency stays active without its provider.
    m.disable("greet", JobsOnDisable::Keep).await.unwrap();
    assert!(m.active("watcher").await.is_some());
    assert_eq!(
        kv().await[1],
        (
            "service:unavailable:greet.hello".to_string(),
            json!({ "provider": "greet", "has": false })
        )
    );
}
