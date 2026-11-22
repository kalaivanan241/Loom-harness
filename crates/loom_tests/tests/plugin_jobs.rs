//! Plugin jobs, schedules and after_commit deliveries through the real
//! worker, scheduler and outbox dispatcher.

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::{controller, DocTypeRegistry, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache, ScriptLimits};
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::jobs::PluginJobs;
use loom_plugin::manager::{InstallRequest, JobsOnDisable, ManagerConfig, PluginManager};
use loom_plugin::{manifest, HostConfig, PluginHost};
use loom_queue::queue::{self, EnqueueOptions};
use loom_queue::{outbox, Scheduler, TestClock, Worker};
use loom_tests::*;
use serde_json::{json, Value};

fn doctype(name: &str, role: &str) -> Meta {
    Meta {
        name: name.into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![DocFieldMeta {
            fieldname: "title".into(),
            fieldtype: FieldType::Data,
            ..DocFieldMeta::default()
        }],
        permissions: vec![DocPermMeta {
            role: role.into(),
            read: true,
            write: true,
            create: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

const TASKS: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.queue.handle("note", (payload, info) =>
      ctx.docs.insert({ doctype: "Pj Note", title: `${payload.title} (attempt ${info.attempt})` }));
    ctx.scheduler.daily("morning", "09:00", () => ctx.docs.insert({ doctype: "Pj Note", title: "scheduled" }));
    ctx.hooks.on("Pj Note", "after_commit", async (event) => {
      if (event.user === "plugin:tasks") return;
      // Runs as the person who saved: a clerk can't read Pj Audit.
      let audit;
      try { audit = await ctx.docs.list("Pj Audit"); } catch (e) { audit = e.name; }
      await ctx.kv.set("after_commit", { event: event.event, docname: event.docname, user: event.user, audit });
    });
  },
});
"#;

struct Fx {
    db: TestDb,
    registry: Arc<DocTypeRegistry>,
    m: PluginManager,
    jobs: Arc<PluginJobs>,
    worker: Worker,
}

async fn setup() -> Fx {
    let (db, registry) = TestDb::with_doctypes(vec![
        doctype("Pj Note", "Clerk"),
        doctype("Pj Audit", "Auditor"),
    ])
    .await;
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ('clerk@example.com', '-', '[\"Clerk\", \"All\"]')")
        .execute(&db.pool)
        .await
        .unwrap();
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let m = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let manifest = json!({
        "name": "tasks", "version": "1.0.0", "title": "Tasks", "loom_api": "^1", "namespace": "tasks",
        "requires": ["docs@1", "queue@1", "scheduler@1", "hooks@1", "kv@1"],
        "permissions": ["doc:read:Pj Note", "doc:write:Pj Note", "doc:read:Pj Audit"],
    });
    m.install(InstallRequest {
        manifest: manifest::parse(&manifest.to_string()).unwrap(),
        source: TASKS.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    })
    .await
    .unwrap();
    m.enable("tasks").await.unwrap();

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
    let worker = Worker::new(Arc::new(db.pool.clone()), registry.clone(), "default")
        .with_hooks(hooks, ScriptLimits::default())
        .with_external(jobs.clone());
    Fx {
        db,
        registry,
        m,
        jobs,
        worker,
    }
}

impl Fx {
    async fn notes(&self) -> Vec<(String, String)> {
        let table =
            loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("Pj Note"));
        sqlx::query_as(&format!(
            "SELECT title, owner FROM {table} ORDER BY creation"
        ))
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }

    async fn job(&self, id: i64) -> (String, Option<String>) {
        sqlx::query_as("SELECT status, error FROM \"__job_queue\" WHERE id = $1")
            .bind(id)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn the_worker_runs_a_plugin_job_as_its_service_user() {
    skip_without_db!();
    let fx = setup().await;
    let opts = EnqueueOptions {
        owner: Some("plugin:tasks".into()),
        ..EnqueueOptions::default()
    };
    let id = queue::enqueue(
        &fx.db.pool,
        "plugin:tasks/job:note",
        &json!({ "title": "hi" }),
        opts,
    )
    .await
    .unwrap();
    assert!(fx.worker.run_one().await.unwrap());
    assert_eq!(fx.job(id).await.0, "completed");
    assert_eq!(
        fx.notes().await,
        [("hi (attempt 1)".into(), "plugin:tasks".into())]
    );
}

#[tokio::test]
async fn a_disabled_plugins_job_waits_without_using_an_attempt() {
    skip_without_db!();
    let fx = setup().await;
    fx.m.disable("tasks", JobsOnDisable::Keep).await.unwrap();
    let id = queue::enqueue(
        &fx.db.pool,
        "plugin:tasks/job:note",
        &json!({ "title": "x" }),
        EnqueueOptions::default(),
    )
    .await
    .unwrap();
    assert!(fx.worker.run_one().await.unwrap());
    let (status, error) = fx.job(id).await;
    assert_eq!(status, "queued");
    assert_eq!(error.as_deref(), Some("plugin tasks is not active"));
    let (attempts, later): (i32, bool) =
        sqlx::query_as("SELECT attempts, run_at > NOW() FROM \"__job_queue\" WHERE id = $1")
            .bind(id)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!((attempts, later), (0, true));
    // Not picked up again before it is due.
    assert!(!fx.worker.run_one().await.unwrap());
}

#[tokio::test]
async fn a_plugin_schedule_runs_once_per_slot() {
    skip_without_db!();
    let fx = setup().await;
    let clock = Arc::new(TestClock::at(
        Utc.with_ymd_and_hms(2026, 11, 23, 9, 0, 5).unwrap(),
    ));
    let mut scheduler = Scheduler::new(Arc::new(fx.db.pool.clone())).with_clock(clock);
    scheduler.add_source(fx.jobs.clone());
    assert_eq!(scheduler.tick().await.unwrap(), 1);
    assert_eq!(scheduler.tick().await.unwrap(), 0);
    let method: String = sqlx::query_scalar("SELECT method FROM \"__job_queue\"")
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    assert_eq!(method, "plugin:tasks/schedule:morning");
    assert!(fx.worker.run_one().await.unwrap());
    assert_eq!(fx.notes().await[0].0, "scheduled");
}

#[tokio::test]
async fn after_commit_runs_after_the_commit_as_the_person_who_saved() {
    skip_without_db!();
    let fx = setup().await;
    let clerk = user_ctx(
        &fx.db.pool,
        fx.registry.clone(),
        "clerk@example.com",
        vec!["Clerk".into(), "All".into()],
    );
    let meta = fx.registry.get_meta("Pj Note").await.unwrap();
    let hooks = CompositeHookRunner::new(
        Arc::new(RhaiHookRunner::new(
            Arc::new(create_engine()),
            ScriptCache::new(),
        )),
        fx.m.registry().clone(),
    );
    let saved = controller::insert(&clerk, &meta, &mut json!({ "title": "by clerk" }), &hooks)
        .await
        .unwrap();

    assert_eq!(
        outbox::dispatch_pending(&fx.db.pool, fx.jobs.as_ref(), 10)
            .await
            .unwrap(),
        1
    );
    assert!(fx.worker.run_one().await.unwrap());
    let seen: Value = sqlx::query_scalar(
        "SELECT value FROM \"__plugin_kv\" WHERE plugin = 'tasks' AND key = 'after_commit'",
    )
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(
        seen,
        json!({
            "event": "after_commit:after_save",
            "docname": saved["id"],
            "user": "clerk@example.com",
            "audit": "PermissionDenied",
        })
    );
}
