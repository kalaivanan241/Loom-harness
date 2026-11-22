//! A Studio session's life with the default configuration: three open
//! sessions per site, closed after 24 hours idle, and its schema dropped
//! when it ends, however it ends.

use std::sync::Arc;
use std::time::Duration;

use loom_core::doctype::meta::Meta;
use loom_plugin::studio::{OpenOptions, Studio, StudioConfig, StudioError};
use loom_tests::*;
use serde_json::{json, Value};

async fn studio() -> (TestDb, Arc<Studio>) {
    let meta: Meta = serde_json::from_value(json!({
        "name": "LC Note", "module": "Test", "naming_rule": "hash",
        "fields": [{ "fieldname": "title", "fieldtype": "Data" }],
        "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
    }))
    .unwrap();
    let (db, registry) = TestDb::with_doctypes(vec![meta]).await;
    let config = StudioConfig::default();
    assert_eq!(config.max_sessions, 3);
    assert_eq!(config.idle, Duration::from_secs(24 * 3600));
    let studio = Arc::new(Studio::new(db.pool.clone(), registry, config));
    (db, studio)
}

async fn schema_of(db: &TestDb, id: &str) -> String {
    sqlx::query_scalar("SELECT schema_name FROM \"__studio_session\" WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

async fn schema_exists(db: &TestDb, schema: &str) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1)")
        .bind(schema)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

async fn idle_for(db: &TestDb, id: &str, hours: i32) {
    sqlx::query("UPDATE \"__studio_session\" SET last_active = NOW() - make_interval(hours => $2) WHERE id = $1")
        .bind(id)
        .bind(hours)
        .execute(&db.pool)
        .await
        .unwrap();
}

async fn status(db: &TestDb, id: &str) -> String {
    sqlx::query_scalar("SELECT status FROM \"__studio_session\" WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_site_has_three_open_sessions_at_most() {
    skip_without_db!();
    let (_db, studio) = studio().await;
    // Whoever opens them: the cap is the site's.
    let mut open = Vec::new();
    for user in ["Administrator", "ann@example.com", "bob@example.com"] {
        open.push((
            studio.open(user, OpenOptions::default()).await.unwrap(),
            user,
        ));
    }
    let err = studio
        .open("cy@example.com", OpenOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, StudioError::Refused(_)), "{err}");
    assert!(err.to_string().contains("3 open Studio sessions"), "{err}");
    // Closing one makes room.
    let (id, user) = open.remove(0);
    studio.close(&id, user).await.unwrap();
    let fourth = studio
        .open("cy@example.com", OpenOptions::default())
        .await
        .unwrap();
    studio.close(&fourth, "cy@example.com").await.unwrap();
    for (id, user) in open {
        studio.close(&id, user).await.unwrap();
    }
}

#[tokio::test]
async fn a_session_idle_for_24_hours_is_closed_and_its_schema_dropped() {
    skip_without_db!();
    let (db, studio) = studio().await;
    let quiet = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let busy = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let (quiet_schema, busy_schema) = (schema_of(&db, &quiet).await, schema_of(&db, &busy).await);

    // 23 hours idle: kept.
    idle_for(&db, &quiet, 23).await;
    assert_eq!(studio.sweep().await, 0);
    assert_eq!(status(&db, &quiet).await, "open");

    // Using a session keeps it alive; 25 hours idle closes it.
    idle_for(&db, &quiet, 25).await;
    idle_for(&db, &busy, 25).await;
    studio.session(&busy, "Administrator").await.unwrap();
    assert_eq!(studio.sweep().await, 1);
    assert_eq!(status(&db, &quiet).await, "closed");
    assert!(!schema_exists(&db, &quiet_schema).await);
    assert_eq!(
        studio.events(&quiet).await.unwrap().last().unwrap()["kind"],
        "idle_close"
    );
    assert_eq!(status(&db, &busy).await, "open");
    assert!(schema_exists(&db, &busy_schema).await);
    let err = studio.session(&quiet, "Administrator").await.unwrap_err();
    assert!(err.to_string().contains("closed"), "{err}");

    // The sweeper `loom serve` starts sweeps at once, not only every ten
    // minutes, so a restart cleans up straight away.
    idle_for(&db, &busy, 25).await;
    studio.spawn_sweeper();
    for _ in 0..40 {
        if status(&db, &busy).await == "closed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(status(&db, &busy).await, "closed");
    assert!(!schema_exists(&db, &busy_schema).await);
}

#[tokio::test]
async fn a_session_ends_with_its_schema_dropped() {
    skip_without_db!();
    let (db, studio) = studio().await;
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let schema = schema_of(&db, &id).await;
    assert!(schema_exists(&db, &schema).await);
    let rows: i64 = sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM \"{schema}\".{}",
        loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("LC Note"))
    ))
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(rows > 0, "the sandbox has sample rows");

    // Only its owner ends it.
    assert_eq!(
        studio.close(&id, "ann@example.com").await.unwrap_err(),
        StudioError::Forbidden
    );
    assert!(schema_exists(&db, &schema).await);

    // Ended while still in use (a request holds the session): the schema
    // goes anyway.
    let held = studio.session(&id, "Administrator").await.unwrap();
    studio.close(&id, "Administrator").await.unwrap();
    assert!(!schema_exists(&db, &schema).await);
    drop(held);
    assert_eq!(status(&db, &id).await, "closed");
    let kinds: Vec<Value> = studio
        .events(&id)
        .await
        .unwrap()
        .iter()
        .map(|e| e["kind"].clone())
        .collect();
    assert_eq!(kinds.last().unwrap(), "close");

    // A session another process opened (so not live here) is dropped by
    // its recorded schema name.
    let other = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let other_schema = schema_of(&db, &other).await;
    let elsewhere = Studio::new(
        db.pool.clone(),
        Arc::new(loom_core::doctype::DocTypeRegistry::new()),
        StudioConfig::default(),
    );
    elsewhere.close(&other, "Administrator").await.unwrap();
    assert!(!schema_exists(&db, &other_schema).await);
    // No sandbox schemas are left.
    let left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_namespace WHERE nspname LIKE 'loom\\_studio\\_%'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}
