//! A site whose apps schedule nothing still runs its plugins' schedules:
//! the real scheduler loop and a real worker, as `loom serve` starts them
//! (they once stopped at start when no app had a scheduled task).

use std::sync::Arc;
use std::time::Duration;

use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::RhaiHookRunner;
use loom_core::script::{create_engine, ScriptCache, ScriptLimits};
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::jobs::PluginJobs;
use loom_plugin::manager::{InstallRequest, ManagerConfig, PluginManager};
use loom_plugin::{manifest, HostConfig, PluginHost};
use loom_queue::{Scheduler, Worker};
use loom_tests::*;
use serde_json::json;

const TICK: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.scheduler.every("tick", "1m", () => ctx.docs.insert({ doctype: "Ns Tick", title: "ticked" }));
  },
});
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_schedule_runs_on_a_site_with_no_app_schedules() {
    skip_without_db!();
    let tick = Meta {
        name: "Ns Tick".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![DocFieldMeta {
            fieldname: "title".into(),
            fieldtype: FieldType::Data,
            ..DocFieldMeta::default()
        }],
        permissions: vec![DocPermMeta {
            role: "System Manager".into(),
            read: true,
            write: true,
            create: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    };
    let (db, registry) = TestDb::with_doctypes(vec![tick]).await;
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let m = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let manifest = json!({
        "name": "ticker", "version": "1.0.0", "title": "Ticker", "loom_api": "^1", "namespace": "ticker",
        "requires": ["docs@1", "scheduler@1"], "permissions": ["doc:read:Ns Tick", "doc:write:Ns Tick"],
    });
    m.install(InstallRequest {
        manifest: manifest::parse(&manifest.to_string()).unwrap(),
        source: TICK.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    })
    .await
    .unwrap();
    m.enable("ticker").await.unwrap();
    let rhai = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    let hooks = Arc::new(CompositeHookRunner::new(
        Arc::new(rhai),
        m.registry().clone(),
    ));
    let jobs = Arc::new(PluginJobs::new(
        m.registry().clone(),
        hooks.clone(),
        system_ctx(&db.pool, registry.clone()),
    ));

    // As serve does: app tasks from an apps folder with none, plus plugins.
    let empty_apps = std::env::temp_dir().join(format!("loom-no-apps-{}", std::process::id()));
    std::fs::create_dir_all(&empty_apps).unwrap();
    let mut scheduler = Scheduler::new(Arc::new(db.pool.clone()));
    scheduler.load_from_apps(&empty_apps);
    scheduler.add_source(jobs.clone());
    let scheduler = tokio::spawn(async move { scheduler.run().await });
    let worker = Worker::new(Arc::new(db.pool.clone()), registry.clone(), "default")
        .with_hooks(hooks, ScriptLimits::default())
        .with_external(jobs);
    let worker = tokio::spawn(async move { worker.run().await });

    let table = loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("Ns Tick"));
    let mut ticks = 0i64;
    for _ in 0..60 {
        ticks = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&db.pool)
            .await
            .unwrap();
        if ticks > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(!scheduler.is_finished(), "the scheduler stopped");
    assert_eq!(ticks, 1, "the plugin's schedule didn't run");
    scheduler.abort();
    worker.abort();
    let _ = std::fs::remove_dir(&empty_apps);
}
