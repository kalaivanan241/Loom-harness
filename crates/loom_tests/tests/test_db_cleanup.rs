//! The test-database cleanup only drops this crate's old test databases:
//! real decoys named like dev, site and near-miss databases survive it.

use loom_tests::*;
use sqlx::PgPool;

async fn exists(admin: &PgPool, name: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
        .bind(name)
        .fetch_one(admin)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_cleanup_drops_old_test_databases_and_nothing_else() {
    skip_without_db!();
    let base = std::env::var("TEST_DATABASE_URL").unwrap();
    let admin = PgPool::connect(&base).await.unwrap();
    let tag = &uuid::Uuid::new_v4().simple().to_string()[..12];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // An old test database (from 2001), and decoys that must survive.
    let old = format!("loom_test_1000000000_{tag}");
    let recent = format!("loom_test_{now}_{tag}");
    let decoys = [
        format!("loom_dev_{tag}"),
        format!("loom_test_dev_{tag}"),
        format!("loom_test_1000000000_{tag}_site"),
        format!("loom_testing_1000000000_{tag}"),
        format!("mysite_{tag}"),
        recent.clone(),
    ];
    for name in decoys.iter().chain([&old]) {
        sqlx::query(&format!("CREATE DATABASE \"{name}\""))
            .execute(&admin)
            .await
            .unwrap();
    }

    let dropped = drop_old_test_databases(&admin, now).await;

    assert!(dropped.contains(&old), "{dropped:?}");
    assert!(!exists(&admin, &old).await);
    for name in &decoys {
        assert!(!dropped.contains(name), "{name} was dropped");
        assert!(exists(&admin, name).await, "{name} is gone");
    }
    // Whatever else is on this server (the dev and e2e databases, say) is
    // untouched: everything dropped has the test shape.
    assert!(
        dropped.iter().all(|n| is_old_test_database(n, now)),
        "{dropped:?}"
    );
    for keep in ["postgres", "template1"] {
        assert!(exists(&admin, keep).await);
    }

    for name in &decoys {
        sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
            .execute(&admin)
            .await
            .unwrap();
    }
}
