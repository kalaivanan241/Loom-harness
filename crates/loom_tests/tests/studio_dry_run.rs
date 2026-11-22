//! A proposal's dry run within its time budget, and dry runs a stopped
//! process left behind.

use std::path::Path;
use std::time::Duration;

use loom_core::doctype::meta::Meta;
use loom_plugin::studio::{workspace, OpenOptions, Studio, StudioConfig};
use loom_tests::*;
use serde_json::{json, Value};

/// A schedule every minute: 1,440 jobs a day, more than a dry run can do
/// in a few seconds.
#[tokio::test]
async fn a_busy_plugin_is_dry_run_until_the_budget_runs_out() {
    skip_without_db!();
    if !Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/plugin-builder/node_modules/esbuild")
        .exists()
    {
        eprintln!("Skipping: run npm ci in packages/plugin-builder");
        return;
    }
    let m = |v: Value| -> Meta { serde_json::from_value(v).unwrap() };
    let perms = json!([{ "role": "System Manager", "read": true, "write": true, "create": true }]);
    let (db, registry) = TestDb::with_doctypes(vec![m(json!({
        "name": "DR Invoice", "module": "T", "naming_rule": "hash",
        "fields": [{ "fieldname": "amount", "fieldtype": "Currency" }], "permissions": perms
    }))])
    .await;
    let config = StudioConfig {
        dry_run_budget: Duration::from_secs(3),
        ..StudioConfig::default()
    };
    let studio = Studio::new(db.pool.clone(), registry, config);
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let manifest = r#"{"name":"tick","version":"0.1.0","title":"Tick","loom_api":"^1","namespace":"tick",
      "requires":["docs@1","scheduler@1"],"permissions":["doc:read:DR Invoice"]}"#;
    let server = r#"import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({ setup(ctx) {
  ctx.scheduler.every("tick", "1m", async () => { await ctx.docs.list("DR Invoice", { limit: 1 }); });
} });"#;
    workspace::write(&db.pool, &id, "Administrator", "plugin.json", manifest)
        .await
        .unwrap();
    workspace::write(&db.pool, &id, "Administrator", "src/server.ts", server)
        .await
        .unwrap();
    assert_eq!(
        studio.build(&id, "Administrator").await.unwrap()["ok"],
        true
    );
    let pkg = studio
        .session(&id, "Administrator")
        .await
        .unwrap()
        .package()
        .await
        .unwrap();

    let started = std::time::Instant::now();
    let report = studio.dry_run(&pkg, false).await;
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(report.error, None);
    assert!(
        report.hours > 0 && report.hours < 7 * 24,
        "{}",
        report.hours
    );
    let stopped = report.stopped.as_deref().unwrap();
    assert!(
        stopped.starts_with("the dry run's 3 s ran out: it covered "),
        "{stopped}"
    );
    let covered = format!("of the 7 days ({}%)", report.covered_percent);
    assert!(stopped.contains(&covered), "{stopped}");
    assert_eq!(report.covered_percent, report.hours * 100 / 168);
    assert!(report.covered_percent < 100);
    assert!(
        report.summary.starts_with("covered ") && report.summary.contains(&covered),
        "{}",
        report.summary
    );
    // Every job the schedule made ran: sixty an hour, none dropped.
    let jobs: usize = report.jobs_per_day.iter().sum();
    assert_eq!(
        jobs,
        60 * report.hours as usize,
        "{:?}",
        report.jobs_per_day
    );
    studio.close(&id, "Administrator").await.unwrap();
}

#[tokio::test]
async fn dry_runs_a_stopped_process_left_are_swept() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let registry = std::sync::Arc::new(loom_core::doctype::DocTypeRegistry::new());
    let studio = Studio::new(db.pool.clone(), registry, StudioConfig::default());
    let now = chrono::Utc::now().timestamp();
    let (old, fresh) = (
        format!("loom_studio_dry_{}_aaaa", now - 7200),
        format!("loom_studio_dry_{}_bbbb", now),
    );
    for s in [&old, &fresh] {
        sqlx::query(&format!("CREATE SCHEMA \"{s}\""))
            .execute(&db.pool)
            .await
            .unwrap();
    }
    studio.sweep().await;
    let left: Vec<String> = sqlx::query_scalar(
        "SELECT nspname::text FROM pg_namespace WHERE nspname LIKE 'loom_studio_dry_%' ORDER BY 1",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert!(!left.contains(&old), "{left:?}");
    assert!(left.contains(&fresh), "{left:?}");
    sqlx::query(&format!("DROP SCHEMA \"{fresh}\""))
        .execute(&db.pool)
        .await
        .unwrap();
}
