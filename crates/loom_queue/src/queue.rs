use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

use sqlx::{PgConnection, PgPool};

use crate::error::{QueueError, QueueResult};

/// A background job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: i64,
    pub method: String,
    pub args: Value,
    pub queue: String,
    pub priority: i32,
    pub status: String,
    pub attempts: i32,
    pub max_retries: i32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// Options for enqueuing a job.
#[derive(Debug, Clone, Default)]
pub struct EnqueueOptions {
    /// Queue name (default: "default")
    pub queue: Option<String>,
    /// Priority — higher runs first (default: 0)
    pub priority: Option<i32>,
    /// Max retry attempts (default: 3)
    pub max_retries: Option<i32>,
    /// Run no earlier than this long from now.
    pub delay: Option<Duration>,
    /// At most one queued or running job has this key; enqueuing it again
    /// meanwhile returns the existing job. Once that job has finished the
    /// key can be used again.
    pub dedupe_key: Option<String>,
    /// Who the job belongs to (e.g. `plugin:<name>`), so its jobs can be
    /// cancelled together.
    pub owner: Option<String>,
}

/// Enqueue a job for background execution and wake the workers.
/// Returns the job's id, or the existing job's id when `dedupe_key` matches
/// a queued or running job.
pub async fn enqueue(
    pool: &PgPool,
    method: &str,
    args: &Value,
    opts: EnqueueOptions,
) -> QueueResult<i64> {
    // The existing job can finish between the insert and the lookup; then
    // the key is free again and the next attempt inserts.
    for _ in 0..3 {
        let mut conn = pool.acquire().await.map_err(internal)?;
        if let Some(id) = enqueue_in(&mut conn, method, args, opts.clone()).await? {
            return Ok(id);
        }
        let key = opts.dedupe_key.as_deref().unwrap_or_default();
        let existing: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM \"__job_queue\" \
             WHERE dedupe_key = $1 AND status IN ('queued', 'running')",
        )
        .bind(key)
        .fetch_optional(pool)
        .await
        .map_err(internal)?;
        if let Some(id) = existing {
            return Ok(id);
        }
    }
    Err(QueueError::Internal(format!(
        "could not enqueue '{}': its dedupe key kept changing hands",
        method
    )))
}

/// Enqueue a job on `conn`. Inside a transaction the job — and the wake-up
/// notification — only exist once it commits. Returns `None` when
/// `dedupe_key` matches a queued or running job.
pub async fn enqueue_in(
    conn: &mut PgConnection,
    method: &str,
    args: &Value,
    opts: EnqueueOptions,
) -> QueueResult<Option<i64>> {
    let queue = opts.queue.as_deref().unwrap_or("default");
    let priority = opts.priority.unwrap_or(0);
    let max_retries = opts.max_retries.unwrap_or(3);
    let delay_ms = opts
        .delay
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0);

    let id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO \"__job_queue\" \
           (method, args, queue, priority, status, attempts, max_retries, created, run_at, dedupe_key, owner) \
         VALUES ($1, $2, $3, $4, 'queued', 0, $5, NOW(), NOW() + $6 * INTERVAL '1 millisecond', $7, $8) \
         ON CONFLICT (dedupe_key) WHERE dedupe_key IS NOT NULL AND status IN ('queued', 'running') \
         DO NOTHING RETURNING id",
    )
    .bind(method)
    .bind(args)
    .bind(queue)
    .bind(priority)
    .bind(max_retries)
    .bind(delay_ms as f64)
    .bind(&opts.dedupe_key)
    .bind(&opts.owner)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|e| QueueError::Internal(format!("Failed to enqueue: {}", e)))?;

    let Some(id) = id else {
        tracing::debug!(
            "Job for '{}' already queued (dedupe key {:?})",
            method,
            opts.dedupe_key
        );
        return Ok(None);
    };
    // Wake up workers listening on this queue channel (delivered on commit).
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(format!("loom_queue_{}", queue))
        .bind(id.to_string())
        .execute(&mut *conn)
        .await
        .map_err(internal)?;

    tracing::info!(
        "Enqueued job {} for '{}' on queue '{}' (priority {})",
        id,
        method,
        queue,
        priority
    );
    Ok(Some(id))
}

/// Cancel every queued job of `owner`. Running jobs finish. Returns how
/// many were cancelled.
pub async fn cancel_owned(pool: &PgPool, owner: &str) -> QueueResult<u64> {
    let done = sqlx::query(
        "UPDATE \"__job_queue\" SET status = 'cancelled', finished = NOW() \
         WHERE owner = $1 AND status = 'queued'",
    )
    .bind(owner)
    .execute(pool)
    .await
    .map_err(internal)?;
    Ok(done.rows_affected())
}

fn internal(e: sqlx::Error) -> QueueError {
    QueueError::Internal(e.to_string())
}

/// Lightweight check: are there any queued jobs on this queue?
/// Much cheaper than the full UPDATE+subquery dequeue — avoids locking.
pub async fn has_queued_jobs(pool: &PgPool, queue_name: &str) -> QueueResult<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM \"__job_queue\" \
         WHERE status = 'queued' AND queue = $1 AND run_at <= NOW() LIMIT 1)",
    )
    .bind(queue_name)
    .fetch_one(pool)
    .await
    .map_err(|e| QueueError::Internal(format!("Failed to check queue: {}", e)))?;
    Ok(exists)
}

/// Atomically fetch the next due job from a specific queue, ordered by priority (desc) then id (asc).
pub async fn dequeue(pool: &PgPool, queue_name: &str) -> QueueResult<Option<Job>> {
    let row: Option<(i64, String, Value, String, i32, i32, i32)> = sqlx::query_as(
        "UPDATE \"__job_queue\" \
         SET status = 'running', started = NOW(), attempts = attempts + 1 \
         WHERE id = ( \
           SELECT id FROM \"__job_queue\" \
           WHERE status = 'queued' AND queue = $1 AND run_at <= NOW() \
           ORDER BY priority DESC, id ASC \
           LIMIT 1 \
           FOR UPDATE SKIP LOCKED \
         ) \
         RETURNING id, method, args, queue, priority, attempts, max_retries",
    )
    .bind(queue_name)
    .fetch_optional(pool)
    .await
    .map_err(|e| QueueError::Internal(format!("Failed to dequeue: {}", e)))?;

    Ok(row.map(
        |(id, method, args, queue, priority, attempts, max_retries)| Job {
            id,
            method,
            args,
            queue,
            priority,
            status: "running".to_string(),
            attempts,
            max_retries,
            error: None,
        },
    ))
}

/// Mark a job as completed.
pub async fn mark_completed(pool: &PgPool, job_id: i64) -> QueueResult<()> {
    sqlx::query("UPDATE \"__job_queue\" SET status = 'completed', finished = NOW() WHERE id = $1")
        .bind(job_id)
        .execute(pool)
        .await
        .map_err(|e| QueueError::Internal(e.to_string()))?;
    Ok(())
}

/// Mark a job as failed. Re-queues if retries remain and sends NOTIFY to wake workers.
/// Put a job back in the queue to run after `after`, without using up an
/// attempt: its handler isn't available in this process yet (a plugin that
/// is disabled, or still activating).
pub async fn defer(pool: &PgPool, job_id: i64, after: Duration, why: &str) -> QueueResult<()> {
    sqlx::query(
        "UPDATE \"__job_queue\" SET status = 'queued', attempts = GREATEST(attempts - 1, 0), \
         run_at = NOW() + make_interval(secs => $2), error = $3 WHERE id = $1",
    )
    .bind(job_id)
    .bind(after.as_secs_f64())
    .bind(why)
    .execute(pool)
    .await
    .map_err(|e| QueueError::Internal(e.to_string()))?;
    Ok(())
}

pub async fn mark_failed(
    pool: &PgPool,
    job_id: i64,
    error: &str,
    can_retry: bool,
) -> QueueResult<()> {
    let new_status = if can_retry { "queued" } else { "failed" };
    sqlx::query(
        "UPDATE \"__job_queue\" SET status = $1, error = $2, finished = NOW() WHERE id = $3",
    )
    .bind(new_status)
    .bind(error)
    .bind(job_id)
    .execute(pool)
    .await
    .map_err(|e| QueueError::Internal(e.to_string()))?;

    // If re-queued for retry, notify workers
    if can_retry {
        // We don't know the queue name here, so fetch it
        let queue_name: Option<String> =
            sqlx::query_scalar("SELECT queue FROM \"__job_queue\" WHERE id = $1")
                .bind(job_id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();
        if let Some(q) = queue_name {
            let channel = format!("loom_queue_{}", q);
            let notify_sql = format!("NOTIFY \"{}\", '{}'", channel, job_id);
            sqlx::query(&notify_sql).execute(pool).await.ok();
        }
    }

    Ok(())
}
