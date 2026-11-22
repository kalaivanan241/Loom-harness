//! The circuit breaker. Each process counts a plugin's failures (uncaught
//! errors, limit hits, denied calls) in a sliding window; the first time it
//! trips, the plugin is disabled for every process, with the reason and its
//! last errors, an audit row and a notification to every System Manager,
//! in the desk and by email.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::json;
use sqlx::PgPool;

/// How many failures in what window trip a plugin.
#[derive(Debug, Clone, Copy)]
pub struct BreakerConfig {
    pub failures: usize,
    pub window: Duration,
}

impl Default for BreakerConfig {
    fn default() -> Self {
        Self {
            failures: 20,
            window: Duration::from_secs(5 * 60),
        }
    }
}

/// Errors kept to show why a plugin was disabled.
const KEEP_ERRORS: usize = 5;

pub struct Breaker {
    config: BreakerConfig,
    recent: Mutex<VecDeque<(Instant, String)>>,
    tripped: AtomicBool,
}

impl Breaker {
    pub fn new(config: BreakerConfig) -> Self {
        Self {
            config,
            recent: Mutex::default(),
            tripped: AtomicBool::new(false),
        }
    }

    /// Count a failure. Returns the last errors the first time this trips
    /// the breaker, `None` otherwise.
    pub fn record(&self, error: &str) -> Option<Vec<String>> {
        let now = Instant::now();
        let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        recent.push_back((now, error.chars().take(500).collect()));
        while recent
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > self.config.window)
        {
            recent.pop_front();
        }
        if recent.len() < self.config.failures || self.tripped.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(
            recent
                .iter()
                .rev()
                .take(KEEP_ERRORS)
                .map(|(_, e)| e.clone())
                .collect(),
        )
    }

    pub fn config(&self) -> BreakerConfig {
        self.config
    }
}

/// Disable `plugin` everywhere because it tripped. Nothing happens if it is
/// already disabled (another process tripped first).
pub async fn trip(
    pool: &PgPool,
    plugin: &str,
    config: BreakerConfig,
    errors: Vec<String>,
) -> sqlx::Result<bool> {
    let reason = format!(
        "circuit breaker: {} failures in {} minutes",
        config.failures,
        config.window.as_secs().div_ceil(60)
    );
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE \"__plugin\" SET state = 'disabled', disabled_reason = $2, last_errors = $3, modified = NOW() \
         WHERE name = $1 AND state = 'enabled'",
    )
    .bind(plugin)
    .bind(&reason)
    .bind(json!(errors))
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO \"__plugin_audit\" (plugin, action, user_email, detail) VALUES ($1, 'circuit_breaker', 'system', $2)",
    )
    .bind(plugin)
    .bind(json!({ "reason": reason, "errors": errors }))
    .execute(&mut *tx)
    .await?;
    let managers = loom_core::auth::users_with_role(pool, "System Manager").await;
    let subject = format!("The {plugin} plugin was disabled");
    let message = format!(
        "{reason}. Last error: {}. Re-enable it with a changeset once it is fixed.",
        errors.first().map(String::as_str).unwrap_or("unknown")
    );
    for user in &managers {
        sqlx::query(
            "INSERT INTO \"__notification\" (user_email, subject, message, link) VALUES ($1, $2, $3, $4)",
        )
        .bind(user)
        .bind(&subject)
        .bind(&message)
        .bind(format!("/app/plugins/{plugin}"))
        .execute(&mut *tx)
        .await?;
    }
    // And by email, from the core (not through a notify channel, which may
    // be the plugin that just failed). Administrator has no address.
    let email = loom_queue::email::Email {
        to: Vec::new(),
        subject: subject.clone(),
        text: Some(format!(
            "{message}\n\nIt is at /app/plugins/{plugin} in the desk."
        )),
        ..Default::default()
    };
    for user in managers.iter().filter(|u| u.contains('@')) {
        let one = loom_queue::email::Email {
            to: vec![user.clone()],
            ..email.clone()
        };
        if let Err(e) = loom_queue::email::queue_in(&mut tx, &one, None, "system").await {
            tracing::warn!(plugin, "the circuit breaker couldn't email {user}: {e}");
        }
    }
    sqlx::query("SELECT pg_notify('loom_plugins_changed', $1)")
        .bind(plugin)
        .execute(&mut *tx)
        .await?;
    let toast = json!({ "for_users": managers, "subject": subject, "message": message });
    sqlx::query("SELECT pg_notify('loom_notification', $1)")
        .bind(toast.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    tracing::error!(
        plugin,
        "disabled by the circuit breaker: {}",
        errors.join(" | ")
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trips_once_when_enough_failures_fall_in_the_window() {
        let b = Breaker::new(BreakerConfig {
            failures: 3,
            window: Duration::from_secs(60),
        });
        assert!(b.record("a").is_none());
        assert!(b.record("b").is_none());
        assert_eq!(
            b.record("c"),
            Some(vec!["c".into(), "b".into(), "a".into()])
        );
        assert!(b.record("d").is_none());
    }

    #[test]
    fn old_failures_fall_out_of_the_window() {
        let b = Breaker::new(BreakerConfig {
            failures: 2,
            window: Duration::from_millis(20),
        });
        assert!(b.record("a").is_none());
        std::thread::sleep(Duration::from_millis(40));
        assert!(b.record("b").is_none());
    }
}
