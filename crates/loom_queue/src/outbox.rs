//! Events that must only happen after a document's transaction commits.
//!
//! A hook runner writes an event with [`write_in`] **on the document's
//! transaction**: if the save rolls back, so does the event. After commit,
//! [`dispatch_pending`] (woken by `NOTIFY loom_outbox`) turns each event
//! into one job per interested subscriber. Delivery is at least once: a
//! handler gets the event id to make itself idempotent. Each
//! (event, subscriber) job has a dedupe key, so dispatching the same event
//! twice does not queue it twice.

use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};

use crate::error::{QueueError, QueueResult};
use crate::queue::{self, EnqueueOptions};

/// One stored event.
#[derive(Debug, Clone, Serialize)]
pub struct OutboxEvent {
    pub id: i64,
    /// e.g. `after_commit:after_save`.
    pub event: String,
    pub doctype: String,
    pub docname: String,
    /// The document as it was committed.
    pub doc: Value,
    /// Who made the change; after-commit handlers run as them.
    pub user: String,
}

/// A job to enqueue for an event.
#[derive(Debug, Clone)]
pub struct OutboxJob {
    pub method: String,
    pub queue: Option<String>,
    pub owner: Option<String>,
}

/// Who wants events. Asked once per event, when it is dispatched.
pub trait OutboxSubscribers: Send + Sync {
    fn jobs_for(&self, event: &OutboxEvent) -> Vec<OutboxJob>;
}

/// Record an event on `conn` (the document's transaction). Workers are
/// notified when it commits.
pub async fn write_in(
    conn: &mut PgConnection,
    event: &str,
    doctype: &str,
    docname: &str,
    doc: &Value,
    user: &str,
) -> QueueResult<i64> {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO \"__outbox\" (event, doctype, docname, doc, user_email) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(event)
    .bind(doctype)
    .bind(docname)
    .bind(doc)
    .bind(user)
    .fetch_one(&mut *conn)
    .await
    .map_err(internal)?;
    sqlx::query("SELECT pg_notify('loom_outbox', '')")
        .execute(&mut *conn)
        .await
        .map_err(internal)?;
    Ok(id)
}

/// Turn up to `batch` undispatched events into jobs. Several dispatchers can
/// run at once: each claims different events. Returns how many events it
/// dispatched.
pub async fn dispatch_pending(
    pool: &PgPool,
    subscribers: &dyn OutboxSubscribers,
    batch: i64,
) -> QueueResult<usize> {
    let mut tx = pool.begin().await.map_err(internal)?;
    let rows: Vec<(i64, String, String, String, Value, String)> = sqlx::query_as(
        "SELECT id, event, doctype, docname, doc, user_email FROM \"__outbox\" \
         WHERE dispatched_at IS NULL ORDER BY id LIMIT $1 FOR UPDATE SKIP LOCKED",
    )
    .bind(batch)
    .fetch_all(&mut *tx)
    .await
    .map_err(internal)?;

    for (id, event, doctype, docname, doc, user) in &rows {
        let ev = OutboxEvent {
            id: *id,
            event: event.clone(),
            doctype: doctype.clone(),
            docname: docname.clone(),
            doc: doc.clone(),
            user: user.clone(),
        };
        for job in subscribers.jobs_for(&ev) {
            let opts = EnqueueOptions {
                queue: job.queue,
                dedupe_key: Some(format!("outbox:{}:{}", id, job.method)),
                owner: job.owner,
                ..EnqueueOptions::default()
            };
            queue::enqueue_in(&mut tx, &job.method, &json!({ "event": ev }), opts).await?;
        }
        sqlx::query("UPDATE \"__outbox\" SET dispatched_at = NOW() WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
    }
    tx.commit().await.map_err(internal)?;
    Ok(rows.len())
}

/// Dispatch events as they arrive, until the task is cancelled. Listens on
/// `loom_outbox` and also polls every 30 seconds, so a missed notification
/// only delays delivery. Dispatched events older than 7 days are deleted.
pub async fn run_dispatcher(pool: PgPool, subscribers: std::sync::Arc<dyn OutboxSubscribers>) {
    let poll = std::time::Duration::from_secs(30);
    let mut listener = match sqlx::postgres::PgListener::connect_with(&pool).await {
        Ok(mut l) => match l.listen("loom_outbox").await {
            Ok(()) => Some(l),
            Err(e) => {
                tracing::warn!("outbox: LISTEN failed, polling: {}", e);
                None
            }
        },
        Err(e) => {
            tracing::warn!("outbox: no listener, polling: {}", e);
            None
        }
    };
    loop {
        loop {
            match dispatch_pending(&pool, subscribers.as_ref(), 100).await {
                Ok(100) => continue,
                Ok(_) => break,
                Err(e) => {
                    tracing::error!("outbox dispatch failed: {}", e);
                    break;
                }
            }
        }
        let _ = sqlx::query(
            "DELETE FROM \"__outbox\" \
             WHERE dispatched_at IS NOT NULL AND dispatched_at < NOW() - INTERVAL '7 days'",
        )
        .execute(&pool)
        .await;
        match listener.as_mut() {
            Some(l) => {
                let _ = tokio::time::timeout(poll, l.recv()).await;
            }
            None => tokio::time::sleep(poll).await,
        }
    }
}

fn internal(e: sqlx::Error) -> QueueError {
    QueueError::Internal(e.to_string())
}
