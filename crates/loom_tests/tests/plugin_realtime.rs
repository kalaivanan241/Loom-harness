//! ctx.realtime.publish: on the plugin's own topic, through NOTIFY.

use std::sync::Arc;

use loom_core::doctype::controller::NoopHookRunner;
use loom_plugin::manager::{InstallRequest, ManagerConfig, PluginManager};
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::{manifest, HostConfig, Invocation, Lane, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

const SHOP: &str = r#"
export default { setup(ctx) {
  ctx.queue.handle("tell", async ([topic, payload, options]) => {
    try { await ctx.realtime.publish(topic, payload, options); return "sent"; }
    catch (e) { return { error: e.name, message: e.message }; }
  });
} };
"#;

async fn tell(m: &PluginManager, db: &TestDb, args: Value, phase: Phase) -> Value {
    let job = m.registry().job("shop", "tell").unwrap();
    let registry = Arc::new(loom_core::doctype::DocTypeRegistry::new());
    let ctx = serve::service_user(&system_ctx(&db.pool, registry), &job.plugin);
    let env = CallEnv::new(
        ctx,
        &NoopHookRunner,
        phase,
        job.plugin.clone(),
        m.registry(),
    );
    let inv = Invocation::new(job.id, vec![args], phase.limits(Lane::Background));
    match phase {
        Phase::Free => serve::invoke(&mut Conn::Pool(&db.pool), &env, Lane::Background, inv)
            .await
            .unwrap(),
        Phase::InTransaction => {
            let mut tx = db.pool.begin().await.unwrap();
            serve::invoke(&mut Conn::Tx(&mut tx), &env, Lane::Background, inv)
                .await
                .unwrap()
        }
    }
}

#[tokio::test]
async fn a_plugin_publishes_on_its_own_topic() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let m = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let manifest = json!({
        "name": "shop", "version": "1.0.0", "title": "Shop", "loom_api": "^1", "namespace": "shop",
        "requires": ["realtime@1", "queue@1"],
    });
    m.install(InstallRequest {
        manifest: manifest::parse(&manifest.to_string()).unwrap(),
        source: SHOP.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    })
    .await
    .unwrap();
    m.enable("shop").await.unwrap();

    let mut listener = sqlx::postgres::PgListener::connect_with(&db.pool)
        .await
        .unwrap();
    listener
        .listen(loom_plugin::realtime::CHANNEL)
        .await
        .unwrap();
    let out = tell(
        &m,
        &db,
        json!(["stock.low", { "item": "BOLT" }, { "users": ["ann@example.com"] }]),
        Phase::Free,
    )
    .await;
    assert_eq!(out, "sent");
    let notice = listener.recv().await.unwrap();
    let message = loom_plugin::realtime::resolve(&db.pool, notice.payload())
        .await
        .unwrap();
    assert_eq!(
        message,
        json!({ "topic": "plugin:shop:stock.low", "payload": { "item": "BOLT" }, "for_users": ["ann@example.com"] })
    );

    let out = tell(&m, &db, json!(["Stock:Low", 1]), Phase::Free).await;
    assert_eq!(out["error"], "TypeError", "{out}");
    let out = tell(&m, &db, json!(["big", "x".repeat(70 * 1024)]), Phase::Free).await;
    assert!(out["message"].as_str().unwrap().contains("64 KB"), "{out}");
    let out = tell(&m, &db, json!(["late", 1]), Phase::InTransaction).await;
    assert_eq!(out["error"], "NotAllowedInTransaction", "{out}");
}
