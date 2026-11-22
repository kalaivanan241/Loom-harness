//! What each plugin uses, per minute, in `__plugin_usage`: invocations,
//! errors, CPU, peak memory, host calls, HTTP calls and LLM tokens. The
//! cheap counters build up in memory and are flushed every half minute;
//! HTTP calls and tokens are counted in the database as they happen,
//! because quotas are checked against them.

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use sqlx::PgPool;

use crate::error::HostError;
use crate::registry::ActivePlugin;

/// Quotas when neither the manifest nor the site sets one.
pub const DEFAULT_HTTP_CALLS_PER_MINUTE: u64 = 300;
pub const DEFAULT_LLM_TOKENS_PER_DAY: u64 = 200_000;
pub const DEFAULT_EMAILS_PER_DAY: u64 = 500;

#[derive(Default)]
pub struct Usage {
    pub invocations: AtomicU64,
    pub errors: AtomicU64,
    pub host_calls: AtomicU64,
    /// The pool's CPU total at the last flush.
    flushed_cpu_us: AtomicU64,
}

/// Write what `plugin` used since the last flush into the current minute.
pub async fn flush(pool: &PgPool, plugin: &ActivePlugin) -> sqlx::Result<()> {
    let u = &plugin.usage;
    let stats = plugin.pool.stats();
    let invocations = u.invocations.swap(0, Ordering::Relaxed) as i64;
    let errors = u.errors.swap(0, Ordering::Relaxed) as i64;
    let host_calls = u.host_calls.swap(0, Ordering::Relaxed) as i64;
    let cpu = stats
        .cpu_us
        .saturating_sub(u.flushed_cpu_us.swap(stats.cpu_us, Ordering::Relaxed));
    if invocations == 0 && errors == 0 && host_calls == 0 && cpu == 0 {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO \"__plugin_usage\" (plugin, minute, invocations, errors, cpu_ms, host_calls, peak_memory) \
         VALUES ($1, date_trunc('minute', NOW()), $2, $3, $4, $5, $6) \
         ON CONFLICT (plugin, minute) DO UPDATE SET \
           invocations = \"__plugin_usage\".invocations + EXCLUDED.invocations, \
           errors = \"__plugin_usage\".errors + EXCLUDED.errors, \
           cpu_ms = \"__plugin_usage\".cpu_ms + EXCLUDED.cpu_ms, \
           host_calls = \"__plugin_usage\".host_calls + EXCLUDED.host_calls, \
           peak_memory = GREATEST(\"__plugin_usage\".peak_memory, EXCLUDED.peak_memory)",
    )
    .bind(plugin.name())
    .bind(invocations)
    .bind(errors)
    .bind((cpu / 1000) as i64)
    .bind(host_calls)
    .bind(stats.peak_memory as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Count one outbound HTTP call, refusing it beyond the per-minute quota.
pub async fn count_http_call(pool: &PgPool, plugin: &ActivePlugin) -> Result<(), HostError> {
    let limit = plugin
        .manifest
        .manifest
        .limits
        .http_calls_per_minute
        .unwrap_or(DEFAULT_HTTP_CALLS_PER_MINUTE);
    let n: i64 = sqlx::query_scalar(
        "INSERT INTO \"__plugin_usage\" (plugin, minute, http_calls) VALUES ($1, date_trunc('minute', NOW()), 1) \
         ON CONFLICT (plugin, minute) DO UPDATE SET http_calls = \"__plugin_usage\".http_calls + 1 \
         RETURNING http_calls",
    )
    .bind(plugin.name())
    .fetch_one(pool)
    .await
    .map_err(|e| HostError::new("Error", e.to_string()))?;
    match n as u64 > limit {
        true => Err(quota("http_calls_per_minute", limit)),
        false => Ok(()),
    }
}

/// Tokens left today, or a QuotaExceeded error when there are none.
pub async fn tokens_left(pool: &PgPool, plugin: &ActivePlugin) -> Result<u64, HostError> {
    let limit = plugin
        .manifest
        .manifest
        .limits
        .llm_tokens_per_day
        .unwrap_or(DEFAULT_LLM_TOKENS_PER_DAY);
    let used: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(llm_tokens), 0)::bigint FROM \"__plugin_usage\" \
         WHERE plugin = $1 AND minute >= date_trunc('day', NOW())",
    )
    .bind(plugin.name())
    .fetch_one(pool)
    .await
    .map_err(|e| HostError::new("Error", e.to_string()))?;
    match (used as u64) < limit {
        true => Ok(limit - used as u64),
        false => Err(quota("llm_tokens_per_day", limit)),
    }
}

/// Refuse an email beyond the plugin's daily quota.
pub async fn check_email_quota(pool: &PgPool, plugin: &ActivePlugin) -> Result<(), HostError> {
    let limit = plugin
        .manifest
        .manifest
        .limits
        .emails_per_day
        .unwrap_or(DEFAULT_EMAILS_PER_DAY);
    let sent: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__email_queue\" WHERE plugin = $1 AND created >= date_trunc('day', NOW())",
    )
    .bind(plugin.name())
    .fetch_one(pool)
    .await
    .map_err(|e| HostError::new("Error", e.to_string()))?;
    match (sent as u64) < limit {
        true => Ok(()),
        false => Err(quota("emails_per_day", limit)),
    }
}

pub async fn add_tokens(pool: &PgPool, plugin: &ActivePlugin, tokens: u64) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO \"__plugin_usage\" (plugin, minute, llm_tokens) VALUES ($1, date_trunc('minute', NOW()), $2) \
         ON CONFLICT (plugin, minute) DO UPDATE SET llm_tokens = \"__plugin_usage\".llm_tokens + EXCLUDED.llm_tokens",
    )
    .bind(plugin.name())
    .bind(tokens as i64)
    .execute(pool)
    .await?;
    Ok(())
}

fn quota(name: &str, limit: u64) -> HostError {
    HostError {
        name: "QuotaExceeded".into(),
        message: format!("the plugin's {name} quota ({limit}) is used up"),
        permission: None,
    }
}

/// Usage over the last `hours` (1 to 168), for the observability page: per
/// minute up to 6 hours, per hour beyond, with totals.
pub async fn history(pool: &PgPool, plugin: &str, hours: i64) -> sqlx::Result<Value> {
    let hours = hours.clamp(1, 168);
    let bucket = if hours <= 6 { "minute" } else { "hour" };
    // bucket, invocations, errors, cpu_ms, host_calls, http_calls, llm_tokens, peak_memory
    type Row = (
        chrono::DateTime<chrono::Utc>,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
    );
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT date_trunc('{bucket}', minute) AS t, SUM(invocations)::bigint, SUM(errors)::bigint, \
         SUM(cpu_ms)::bigint, SUM(host_calls)::bigint, SUM(http_calls)::bigint, SUM(llm_tokens)::bigint, \
         MAX(peak_memory)::bigint FROM \"__plugin_usage\" \
         WHERE plugin = $1 AND minute > NOW() - make_interval(hours => $2::int) GROUP BY t ORDER BY t"
    ))
    .bind(plugin)
    .bind(hours)
    .fetch_all(pool)
    .await?;
    let mut totals = [0i64; 6];
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(t, invocations, errors, cpu_ms, host_calls, http_calls, llm_tokens, peak_memory)| {
            for (sum, v) in totals.iter_mut().zip([invocations, errors, cpu_ms, host_calls, http_calls, llm_tokens]) {
                *sum += v;
            }
            json!({ "t": t, "invocations": invocations, "errors": errors, "cpu_ms": cpu_ms, "host_calls": host_calls,
                    "http_calls": http_calls, "llm_tokens": llm_tokens, "peak_memory": peak_memory })
        })
        .collect();
    let [invocations, errors, cpu_ms, host_calls, http_calls, llm_tokens] = totals;
    Ok(json!({
        "hours": hours,
        "bucket": bucket,
        "data": data,
        "totals": { "invocations": invocations, "errors": errors, "cpu_ms": cpu_ms, "host_calls": host_calls,
                    "http_calls": http_calls, "llm_tokens": llm_tokens },
    }))
}

/// Each quota: its limit, and what is used of it now.
pub async fn quotas(
    pool: &PgPool,
    plugin: &str,
    limits: &crate::manifest::Limits,
) -> sqlx::Result<Value> {
    let http: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(http_calls), 0)::bigint FROM \"__plugin_usage\" \
         WHERE plugin = $1 AND minute = date_trunc('minute', NOW())",
    )
    .bind(plugin)
    .fetch_one(pool)
    .await?;
    let tokens: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(llm_tokens), 0)::bigint FROM \"__plugin_usage\" \
         WHERE plugin = $1 AND minute >= date_trunc('day', NOW())",
    )
    .bind(plugin)
    .fetch_one(pool)
    .await?;
    let emails: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__email_queue\" WHERE plugin = $1 AND created >= date_trunc('day', NOW())",
    )
    .bind(plugin)
    .fetch_one(pool)
    .await?;
    Ok(json!([
        { "name": "http_calls_per_minute", "limit": limits.http_calls_per_minute.unwrap_or(DEFAULT_HTTP_CALLS_PER_MINUTE), "used": http },
        { "name": "llm_tokens_per_day", "limit": limits.llm_tokens_per_day.unwrap_or(DEFAULT_LLM_TOKENS_PER_DAY), "used": tokens },
        { "name": "emails_per_day", "limit": limits.emails_per_day.unwrap_or(DEFAULT_EMAILS_PER_DAY), "used": emails },
    ]))
}

/// Invocations and errors in the last 24 hours, by plugin.
pub async fn last_day(pool: &PgPool) -> sqlx::Result<Vec<(String, i64, i64)>> {
    sqlx::query_as(
        "SELECT plugin, SUM(invocations)::bigint, SUM(errors)::bigint FROM \"__plugin_usage\" \
         WHERE minute > NOW() - INTERVAL '24 hours' GROUP BY plugin",
    )
    .fetch_all(pool)
    .await
}
