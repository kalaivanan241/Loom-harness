//! Shared test utilities for Loom integration tests.
//!
//! Each test creates an isolated PostgreSQL database, runs migrations,
//! and cleans up after itself. Set `TEST_DATABASE_URL` to a Postgres
//! connection string (e.g. `postgres://postgres:postgres@localhost/postgres`)
//! to enable integration tests.

use std::sync::Arc;

use sqlx::PgPool;

use loom_core::doctype::controller::NoopHookRunner;
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::DocTypeRegistry;

/// Skip integration tests when TEST_DATABASE_URL is not set.
#[macro_export]
macro_rules! skip_without_db {
    () => {
        if std::env::var("TEST_DATABASE_URL").is_err() {
            $crate::skip("TEST_DATABASE_URL not set");
            return;
        }
    };
}

/// Skip a test that needs the plugin builder's npm dependencies when they
/// aren't installed.
#[macro_export]
macro_rules! skip_without_builder {
    () => {
        if !$crate::builder_installed() {
            $crate::skip("run npm ci in packages/plugin-builder");
            return;
        }
    };
}

/// Skip a test that needs unprivileged user namespaces (the build sandbox)
/// when the host has them off.
#[macro_export]
macro_rules! skip_without_namespaces {
    () => {
        if !loom_plugin::studio::build::namespace_available() {
            $crate::skip("no unprivileged user namespaces here");
            return;
        }
    };
}

/// Whether skipping is a failure: `LOOM_NO_SKIPS=1` (CI sets it) turns
/// every skip above into a panic, so a missing database, builder or
/// sandbox can't pass unnoticed.
pub fn no_skips() -> bool {
    std::env::var("LOOM_NO_SKIPS").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Report a skip, or fail when skips aren't allowed.
pub fn skip(why: &str) {
    if no_skips() {
        panic!("this test would be skipped ({why}), and LOOM_NO_SKIPS is set");
    }
    eprintln!("Skipping: {why}");
}

/// Whether the plugin builder's npm dependencies are installed.
pub fn builder_installed() -> bool {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/plugin-builder/node_modules/esbuild")
        .exists()
}

/// Create an isolated test database and return a pool connected to it.
/// The returned `TestDb` will drop the database when it goes out of scope.
pub struct TestDb {
    pub pool: PgPool,
    pub db_name: String,
    base_url: String,
}

/// Whether `name` is a test database this crate made more than an hour
/// before `now` (Unix seconds), and so may be dropped. Only exactly
/// `loom_test_<10-digit creation time>_<12 lowercase hex>` qualifies, the
/// shape [`TestDb::new`] uses: nothing else (`loom`, `loom_dev`,
/// `loom_e2e`, a site's database, a near miss of the pattern) ever does.
pub fn is_old_test_database(name: &str, now: u64) -> bool {
    let Some(rest) = name.strip_prefix("loom_test_") else {
        return false;
    };
    let Some((created, id)) = rest.split_once('_') else {
        return false;
    };
    let created_ok = created.len() == 10 && created.bytes().all(|b| b.is_ascii_digit());
    let id_ok = id.len() == 12 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !(created_ok && id_ok) {
        return false;
    }
    created.parse::<u64>().is_ok_and(|t| t + 3600 < now)
}

/// Drop this crate's test databases more than an hour old; returns their
/// names. `Drop` can't always clean up before the process exits, and
/// thousands of leftover databases fill PostgreSQL's shared memory (its
/// statistics). Only names [`is_old_test_database`] accepts are touched.
pub async fn drop_old_test_databases(admin: &PgPool, now: u64) -> Vec<String> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT datname FROM pg_database WHERE datname LIKE 'loom\\_test\\_%' ORDER BY datname",
    )
    .fetch_all(admin)
    .await
    .unwrap_or_default();
    let mut dropped = Vec::new();
    for name in names.into_iter().filter(|n| is_old_test_database(n, now)) {
        // The name was checked above, so it needs no quoting beyond this.
        let sql = format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)");
        if sqlx::query(&sql).execute(admin).await.is_ok() {
            dropped.push(name);
        }
    }
    dropped
}

/// [`drop_old_test_databases`], once per test process.
async fn drop_leftovers(admin: &PgPool, now: u64) {
    static ONCE: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    ONCE.get_or_init(|| async {
        drop_old_test_databases(admin, now).await;
    })
    .await;
}

impl TestDb {
    pub async fn new() -> Self {
        let base_url = std::env::var("TEST_DATABASE_URL")
            .expect("TEST_DATABASE_URL must be set for integration tests");

        // The creation time is in the name, so leftovers can be found.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let db_name = format!(
            "loom_test_{now}_{}",
            uuid::Uuid::new_v4().simple().to_string().get(..12).unwrap()
        );

        // Connect to the admin database to create our test DB
        let admin_pool = PgPool::connect(&base_url).await.unwrap();
        drop_leftovers(&admin_pool, now).await;
        sqlx::query(&format!("CREATE DATABASE \"{}\"", db_name))
            .execute(&admin_pool)
            .await
            .unwrap();
        admin_pool.close().await;

        // Build connection URL for the new test database
        let (base, _) = base_url.rsplit_once('/').expect("URL must contain /dbname");
        let test_url = format!("{}/{}", base, db_name);
        let pool = PgPool::connect(&test_url).await.unwrap();

        Self {
            pool,
            db_name,
            base_url,
        }
    }

    /// Run system table migrations and return a ready-to-use pool.
    pub async fn migrated() -> Self {
        let db = Self::new().await;
        loom_core::db::migrate::migrate_system_tables(&db.pool)
            .await
            .unwrap();
        db
    }

    /// Run full migrations including a DocType registry with the given metas.
    pub async fn with_doctypes(metas: Vec<Meta>) -> (Self, Arc<DocTypeRegistry>) {
        let db = Self::migrated().await;
        let registry = Arc::new(DocTypeRegistry::new());
        for meta in metas {
            registry.register(meta).await;
        }
        loom_core::db::migrate::migrate_all(&db.pool, &registry)
            .await
            .unwrap();
        (db, registry)
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let base_url = self.base_url.clone();
        let db_name = self.db_name.clone();

        // We can't do async cleanup in Drop, so spawn a blocking task.
        // The database will be cleaned up eventually.
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                if let Ok(admin_pool) = PgPool::connect(&base_url).await {
                    // Terminate existing connections
                    let _ = sqlx::query(&format!(
                        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '{}'",
                        db_name
                    ))
                    .execute(&admin_pool)
                    .await;
                    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\"", db_name))
                        .execute(&admin_pool)
                        .await;
                    admin_pool.close().await;
                }
            });
        });
    }
}

// ---------------------------------------------------------------------------
// Test fixture helpers
// ---------------------------------------------------------------------------

/// Build a minimal DocType meta for testing.
pub fn test_doctype(name: &str) -> Meta {
    Meta {
        name: name.to_string(),
        module: "Test".to_string(),
        naming_rule: NamingRule::Hash,
        fields: vec![
            DocFieldMeta {
                fieldname: "title".into(),
                label: Some("Title".into()),
                fieldtype: FieldType::Data,
                reqd: true,
                in_list_view: true,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "description".into(),
                label: Some("Description".into()),
                fieldtype: FieldType::Text,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "status".into(),
                label: Some("Status".into()),
                fieldtype: FieldType::Select,
                options: Some("Open\nClosed".into()),
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "priority".into(),
                label: Some("Priority".into()),
                fieldtype: FieldType::Int,
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![DocPermMeta {
            role: "Administrator".into(),
            read: true,
            write: true,
            create: true,
            delete: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

/// Build a submittable DocType meta for testing.
pub fn test_submittable_doctype(name: &str) -> Meta {
    let mut meta = test_doctype(name);
    meta.is_submittable = true;
    meta.permissions[0].submit = true;
    meta.permissions[0].cancel = true;
    meta
}

/// Build a DocType with restricted permissions for testing permlevel enforcement.
pub fn test_restricted_doctype(name: &str) -> Meta {
    Meta {
        name: name.to_string(),
        module: "Test".to_string(),
        naming_rule: NamingRule::Hash,
        fields: vec![
            DocFieldMeta {
                fieldname: "public_field".into(),
                label: Some("Public Field".into()),
                fieldtype: FieldType::Data,
                permlevel: 0,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "secret_field".into(),
                label: Some("Secret Field".into()),
                fieldtype: FieldType::Data,
                permlevel: 1,
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![
            DocPermMeta {
                role: "All".into(),
                read: true,
                write: true,
                create: true,
                delete: true,
                ..DocPermMeta::default()
            },
            DocPermMeta {
                role: "System Manager".into(),
                read: true,
                write: true,
                permlevel: 1,
                ..DocPermMeta::default()
            },
        ],
        ..Meta::default()
    }
}

/// Build a DocType with Link field for testing link validation and fetch_from.
pub fn test_linked_doctype(name: &str, link_to: &str) -> Meta {
    Meta {
        name: name.to_string(),
        module: "Test".to_string(),
        naming_rule: NamingRule::Hash,
        fields: vec![
            DocFieldMeta {
                fieldname: "title".into(),
                label: Some("Title".into()),
                fieldtype: FieldType::Data,
                reqd: true,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "linked_item".into(),
                label: Some("Linked Item".into()),
                fieldtype: FieldType::Link,
                options: Some(link_to.into()),
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "linked_title".into(),
                label: Some("Linked Title".into()),
                fieldtype: FieldType::Data,
                fetch_from: Some("linked_item.title".into()),
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![DocPermMeta {
            role: "Administrator".into(),
            read: true,
            write: true,
            create: true,
            delete: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

/// Create a system RequestContext for testing.
pub fn system_ctx(pool: &PgPool, registry: Arc<DocTypeRegistry>) -> loom_core::RequestContext {
    loom_core::RequestContext::system(pool.clone(), registry)
}

/// Create a non-admin RequestContext for testing.
pub fn user_ctx(
    pool: &PgPool,
    registry: Arc<DocTypeRegistry>,
    user: &str,
    roles: Vec<String>,
) -> loom_core::RequestContext {
    loom_core::RequestContext::new(
        user.to_string(),
        roles,
        "test".to_string(),
        pool.clone(),
        registry,
    )
}

/// Get the NoopHookRunner for tests that don't need hooks.
pub fn noop_hooks() -> NoopHookRunner {
    NoopHookRunner
}

#[cfg(test)]
mod cleanup_tests {
    use super::is_old_test_database;

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn only_old_test_databases_of_the_exact_shape_qualify() {
        // Made by TestDb::new two hours ago: dropped.
        assert!(is_old_test_database(
            "loom_test_1799992800_0123456789ab",
            NOW
        ));
        // ...but not within the hour.
        assert!(!is_old_test_database(
            "loom_test_1799999000_0123456789ab",
            NOW
        ));
        // Never the dev, e2e, site or system databases, or near misses.
        for name in [
            "loom",
            "loom_dev",
            "loom_e2e",
            "loom_obs",
            "postgres",
            "template0",
            "template1",
            "mysite",
            "erp_production",
            "loom_test",
            "loom_test_",
            "loom_test_dev",
            "loom_test_e2e",
            "loom_test_1000000000",
            "loom_test_1000000000_",
            "loom_test_1000000000_0123456789a",
            "loom_test_1000000000_0123456789abc",
            "loom_test_1000000000_0123456789AB",
            "loom_test_1000000000_0123456789ag",
            "loom_test_100000000_0123456789ab",
            "loom_test_10000000000_0123456789ab",
            "loom_test_1000000000_0123456789ab_x",
            "loom_test_1000000000_dev_0123456789",
            "loom_testing_1000000000_0123456789ab",
            "xloom_test_1000000000_0123456789ab",
            "LOOM_TEST_1000000000_0123456789AB",
            "loom_test_100000000a_0123456789ab",
            "loom_test_0123456789ab",
        ] {
            assert!(!is_old_test_database(name, NOW), "{name}");
        }
    }
}
