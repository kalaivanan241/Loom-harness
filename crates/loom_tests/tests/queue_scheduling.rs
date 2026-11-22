//! Delayed, deduplicated and owned jobs; scheduler ticks that run a task
//! once per minute however many processes tick; the after-commit outbox.

use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use loom_tests::*;
use serde_json::json;

use loom_queue::outbox::{self, OutboxEvent, OutboxJob, OutboxSubscribers};
use loom_queue::queue::{self, EnqueueOptions};
use loom_queue::scheduler::ScheduledTask;
use loom_queue::{Scheduler, TestClock};

async fn jobs(db: &TestDb, method: &str) -> Vec<(i64, String)> {
    sqlx::query_as("SELECT id, status FROM \"__job_queue\" WHERE method = $1 ORDER BY id")
        .bind(method)
        .fetch_all(&db.pool)
        .await
        .unwrap()
}

fn keyed(key: &str) -> EnqueueOptions {
    EnqueueOptions {
        dedupe_key: Some(key.into()),
        ..EnqueueOptions::default()
    }
}

#[tokio::test]
async fn a_dedupe_key_allows_one_queued_or_running_job() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let a = queue::enqueue(&db.pool, "app.sync", &json!({}), keyed("sync:1"))
        .await
        .unwrap();
    let b = queue::enqueue(&db.pool, "app.sync", &json!({}), keyed("sync:1"))
        .await
        .unwrap();
    assert_eq!(a, b);
    assert_eq!(jobs(&db, "app.sync").await.len(), 1);

    // Still one while it runs…
    let job = queue::dequeue(&db.pool, "default").await.unwrap().unwrap();
    let c = queue::enqueue(&db.pool, "app.sync", &json!({}), keyed("sync:1"))
        .await
        .unwrap();
    assert_eq!(c, job.id);

    // …and free again once it has finished.
    queue::mark_completed(&db.pool, job.id).await.unwrap();
    let d = queue::enqueue(&db.pool, "app.sync", &json!({}), keyed("sync:1"))
        .await
        .unwrap();
    assert_ne!(d, a);
    assert_eq!(jobs(&db, "app.sync").await.len(), 2);
}

#[tokio::test]
async fn a_job_enqueued_in_a_rolled_back_transaction_does_not_exist() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let mut tx = db.pool.begin().await.unwrap();
    let id = queue::enqueue_in(&mut tx, "app.tx", &json!({}), EnqueueOptions::default())
        .await
        .unwrap();
    assert!(id.is_some());
    tx.rollback().await.unwrap();
    assert!(jobs(&db, "app.tx").await.is_empty());
}

#[tokio::test]
async fn a_delayed_job_waits_until_it_is_due() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let id = queue::enqueue(
        &db.pool,
        "app.later",
        &json!({}),
        EnqueueOptions {
            delay: Some(Duration::from_secs(3600)),
            ..EnqueueOptions::default()
        },
    )
    .await
    .unwrap();
    assert!(queue::dequeue(&db.pool, "default").await.unwrap().is_none());
    assert!(!queue::has_queued_jobs(&db.pool, "default").await.unwrap());

    sqlx::query("UPDATE \"__job_queue\" SET run_at = NOW() - INTERVAL '1 second' WHERE id = $1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    let job = queue::dequeue(&db.pool, "default").await.unwrap().unwrap();
    assert_eq!(job.id, id);
}

#[tokio::test]
async fn cancelling_an_owner_cancels_only_its_queued_jobs() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let owned = |owner: &str| EnqueueOptions {
        owner: Some(owner.into()),
        ..EnqueueOptions::default()
    };
    let running = queue::enqueue(&db.pool, "plugin:a/one", &json!({}), owned("plugin:a"))
        .await
        .unwrap();
    queue::dequeue(&db.pool, "default").await.unwrap().unwrap();
    for _ in 0..2 {
        queue::enqueue(&db.pool, "plugin:a/one", &json!({}), owned("plugin:a"))
            .await
            .unwrap();
    }
    queue::enqueue(&db.pool, "plugin:b/one", &json!({}), owned("plugin:b"))
        .await
        .unwrap();

    assert_eq!(queue::cancel_owned(&db.pool, "plugin:a").await.unwrap(), 2);
    let a = jobs(&db, "plugin:a/one").await;
    assert_eq!(a[0], (running, "running".to_string()));
    assert!(a[1..].iter().all(|(_, s)| s == "cancelled"), "{a:?}");
    // Only plugin b's job is left to run.
    let next = queue::dequeue(&db.pool, "default").await.unwrap().unwrap();
    assert_eq!(next.method, "plugin:b/one");
    assert!(queue::dequeue(&db.pool, "default").await.unwrap().is_none());
}

fn scheduler(db: &TestDb, clock: Arc<TestClock>, cron: &str) -> Scheduler {
    let mut s = Scheduler::new(Arc::new(db.pool.clone())).with_clock(clock);
    s.add_task(ScheduledTask {
        cron: cron.into(),
        method: "app.report".into(),
    });
    s
}

#[tokio::test]
async fn many_processes_run_a_scheduled_task_once_per_minute() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let clock = Arc::new(TestClock::at(
        Utc.with_ymd_and_hms(2026, 11, 23, 9, 0, 12).unwrap(),
    ));
    // Four "processes" ticking the same minute at the same time.
    let schedulers: Vec<Scheduler> = (0..4)
        .map(|_| scheduler(&db, clock.clone(), "* * * * *"))
        .collect();
    let counts = futures_util::future::join_all(schedulers.iter().map(|s| s.tick())).await;
    let total: usize = counts.into_iter().map(|c| c.unwrap()).sum();
    assert_eq!(total, 1);

    // The job finishing does not free the slot (a dedupe key would).
    let job = queue::dequeue(&db.pool, "default").await.unwrap().unwrap();
    queue::mark_completed(&db.pool, job.id).await.unwrap();
    clock.advance(chrono::Duration::seconds(40)); // 09:00:52, same minute
    for s in &schedulers {
        assert_eq!(s.tick().await.unwrap(), 0);
    }

    clock.advance(chrono::Duration::seconds(10)); // 09:01:02
    let total: usize = futures_util::future::join_all(schedulers.iter().map(|s| s.tick()))
        .await
        .into_iter()
        .map(|c| c.unwrap())
        .sum();
    assert_eq!(total, 1);
    assert_eq!(jobs(&db, "app.report").await.len(), 2);
}

#[tokio::test]
async fn a_test_clock_moves_a_daily_task_forward() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let clock = Arc::new(TestClock::at(
        Utc.with_ymd_and_hms(2026, 11, 23, 8, 59, 30).unwrap(),
    ));
    let s = scheduler(&db, clock.clone(), "0 9 * * *");
    assert_eq!(s.tick().await.unwrap(), 0);
    clock.advance(chrono::Duration::minutes(1));
    assert_eq!(s.tick().await.unwrap(), 1);
    clock.advance(chrono::Duration::minutes(1));
    assert_eq!(s.tick().await.unwrap(), 0);
    clock.advance(chrono::Duration::days(1) - chrono::Duration::minutes(1));
    assert_eq!(s.tick().await.unwrap(), 1);
}

/// Two subscribers per event, like two plugins with after_commit hooks.
struct Two;

impl OutboxSubscribers for Two {
    fn jobs_for(&self, ev: &OutboxEvent) -> Vec<OutboxJob> {
        ["plugin:a/after_commit", "plugin:b/after_commit"]
            .into_iter()
            .map(|m| OutboxJob {
                method: format!("{m}:{}", ev.doctype),
                queue: None,
                owner: None,
            })
            .collect()
    }
}

async fn write(db: &TestDb, name: &str, commit: bool) {
    let mut tx = db.pool.begin().await.unwrap();
    outbox::write_in(
        &mut tx,
        "after_commit:after_save",
        "Note",
        name,
        &json!({ "id": name, "title": "t" }),
        "clerk@example.com",
    )
    .await
    .unwrap();
    if commit {
        tx.commit().await.unwrap();
    } else {
        tx.rollback().await.unwrap();
    }
}

async fn all_jobs(db: &TestDb) -> Vec<(String, serde_json::Value)> {
    sqlx::query_as("SELECT method, args FROM \"__job_queue\" ORDER BY id")
        .fetch_all(&db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn outbox_events_are_delivered_only_after_commit_and_once() {
    skip_without_db!();
    let db = TestDb::migrated().await;

    write(&db, "N-1", false).await;
    assert_eq!(
        outbox::dispatch_pending(&db.pool, &Two, 100).await.unwrap(),
        0
    );
    assert!(all_jobs(&db).await.is_empty());

    write(&db, "N-2", true).await;
    assert_eq!(
        outbox::dispatch_pending(&db.pool, &Two, 100).await.unwrap(),
        1
    );
    let queued = all_jobs(&db).await;
    assert_eq!(queued.len(), 2);
    assert_eq!(queued[0].0, "plugin:a/after_commit:Note");
    let ev = &queued[0].1["event"];
    assert_eq!(ev["docname"], "N-2");
    assert_eq!(ev["user"], "clerk@example.com");
    assert_eq!(ev["doc"]["title"], "t");
    assert!(ev["id"].as_i64().is_some());

    // Dispatched events are not dispatched again…
    assert_eq!(
        outbox::dispatch_pending(&db.pool, &Two, 100).await.unwrap(),
        0
    );
    // …and if one is (a crash between enqueue and marking), the jobs are
    // deduplicated while they are still pending.
    sqlx::query("UPDATE \"__outbox\" SET dispatched_at = NULL")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        outbox::dispatch_pending(&db.pool, &Two, 100).await.unwrap(),
        1
    );
    assert_eq!(all_jobs(&db).await.len(), 2);
}

#[tokio::test]
async fn concurrent_dispatchers_share_the_outbox() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    for i in 0..20 {
        write(&db, &format!("N-{i}"), true).await;
    }
    let (a, b) = tokio::join!(
        outbox::dispatch_pending(&db.pool, &Two, 7),
        outbox::dispatch_pending(&db.pool, &Two, 7)
    );
    let mut done = a.unwrap() + b.unwrap();
    while done < 20 {
        let n = outbox::dispatch_pending(&db.pool, &Two, 7).await.unwrap();
        assert!(n > 0);
        done += n;
    }
    assert_eq!(done, 20);
    assert_eq!(all_jobs(&db).await.len(), 40);
}
