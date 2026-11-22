use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::clock::{Clock, SystemClock};
use crate::error::{QueueError, QueueResult};
use crate::queue::{self, EnqueueOptions};

/// A scheduled task definition (from app hooks.toml).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub cron: String,
    pub method: String,
}

impl ScheduledTask {
    /// Identifies the task across processes and restarts.
    /// `app:<method>:<cron>`, or `<method>:<cron>` for a plugin's
    /// (`plugin:<name>/schedule:<schedule>:<cron>`). A changed cron is a new
    /// task.
    pub fn id(&self) -> String {
        match self.method.starts_with("plugin:") {
            true => format!("{}:{}", self.method, self.cron),
            false => format!("app:{}:{}", self.method, self.cron),
        }
    }
}

/// Scheduler — runs scheduled tasks based on simple interval matching.
/// Checks every minute which tasks should run.
///
/// Every `serve` process runs one. A task runs **once per minute slot**
/// however many there are: the process that records the slot in
/// `__scheduler_run` enqueues the job, in the same transaction.
/// Tasks that come and go while the scheduler runs (plugin schedules).
/// Asked on every tick.
pub trait TaskSource: Send + Sync {
    fn tasks(&self) -> Vec<ScheduledTask>;
}

pub struct Scheduler {
    pool: Arc<PgPool>,
    tasks: Vec<ScheduledTask>,
    sources: Vec<Arc<dyn TaskSource>>,
    clock: Arc<dyn Clock>,
}

impl Scheduler {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self {
            pool,
            tasks: Vec::new(),
            sources: Vec::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Run on another clock (tests, Plugin Studio).
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Add a task (app tasks come from `load_from_apps`).
    pub fn add_source(&mut self, source: Arc<dyn TaskSource>) {
        self.sources.push(source);
    }

    pub fn add_task(&mut self, task: ScheduledTask) {
        self.tasks.push(task);
    }

    /// Enqueue every task due in the clock's current minute that no process
    /// has enqueued for that minute yet. Returns how many this call
    /// enqueued.
    pub async fn tick(&self) -> QueueResult<usize> {
        let now = self.clock.now();
        let slot = now
            .with_second(0)
            .and_then(|t| t.with_nanosecond(0))
            .unwrap_or(now);
        let mut enqueued = 0;
        let dynamic: Vec<ScheduledTask> = self.sources.iter().flat_map(|s| s.tasks()).collect();
        let due = self
            .tasks
            .iter()
            .chain(&dynamic)
            .filter(|t| should_run(&t.cron, &slot));
        for task in due {
            if self.run_once(task, slot).await? {
                enqueued += 1;
            }
        }
        // Slots this old can no longer be claimed; keep the table small (on
        // the hour is often enough, and makes an idle minute free).
        if slot.minute() == 0 {
            sqlx::query("DELETE FROM \"__scheduler_run\" WHERE slot < $1")
                .bind(slot - chrono::Duration::days(7))
                .execute(self.pool.as_ref())
                .await
                .map_err(internal)?;
        }
        Ok(enqueued)
    }

    /// Claim `slot` for `task` and enqueue it, or do nothing if another
    /// process already has.
    async fn run_once(&self, task: &ScheduledTask, slot: DateTime<Utc>) -> QueueResult<bool> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let claimed = sqlx::query(
            "INSERT INTO \"__scheduler_run\" (task_id, slot) VALUES ($1, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(task.id())
        .bind(slot)
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected()
            == 1;
        if !claimed {
            return Ok(false);
        }
        tracing::info!("Scheduling task: {}", task.method);
        queue::enqueue_in(
            &mut tx,
            &task.method,
            &serde_json::json!({}),
            EnqueueOptions::default(),
        )
        .await?;
        tx.commit().await.map_err(internal)?;
        Ok(true)
    }

    /// Load scheduled tasks from all apps' hooks.toml files.
    pub fn load_from_apps(&mut self, apps_dir: &std::path::Path) {
        if !apps_dir.exists() {
            return;
        }

        let entries = match std::fs::read_dir(apps_dir) {
            Ok(e) => e,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            let hooks_path = entry.path().join("hooks.toml");
            if !hooks_path.exists() {
                continue;
            }

            let content = match std::fs::read_to_string(&hooks_path) {
                Ok(c) => c,
                Err(_) => continue,
            };

            let hooks: toml::Value = match content.parse::<toml::Value>() {
                Ok(v) => v,
                Err(_) => continue,
            };

            if let Some(schedulers) = hooks
                .get("scheduler")
                .and_then(|v: &toml::Value| v.as_array())
            {
                for entry in schedulers {
                    if let Some(table) = entry.as_table() {
                        let cron = table
                            .get("cron")
                            .and_then(|v: &toml::Value| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let method = table
                            .get("method")
                            .and_then(|v: &toml::Value| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if !cron.is_empty() && !method.is_empty() {
                            tracing::info!("Registered scheduled task: {} ({})", method, cron);
                            self.add_task(ScheduledTask { cron, method });
                        }
                    }
                }
            }
        }
    }

    /// Run the scheduler loop. Checks every minute for tasks to execute.
    /// Whether there's nothing that could ever be due: no tasks, and no
    /// source (plugins) that could add some.
    pub fn is_idle(&self) -> bool {
        self.tasks.is_empty() && self.sources.is_empty()
    }

    pub async fn run(&self) {
        // Plugins' schedules come and go, so a source keeps it running even
        // with no app tasks.
        if self.is_idle() {
            tracing::info!("No scheduled tasks configured");
            return;
        }

        tracing::info!(
            "Scheduler started with {} app task(s) and {} dynamic source(s)",
            self.tasks.len(),
            self.sources.len()
        );

        loop {
            let now = chrono::Utc::now();
            if let Err(e) = self.tick().await {
                tracing::error!("Scheduler tick failed: {}", e);
            }

            // Sleep until the next minute boundary
            let next_minute = (now + chrono::Duration::seconds(60))
                .with_second(0)
                .unwrap_or(now);
            let sleep_duration = (next_minute - now)
                .to_std()
                .unwrap_or(Duration::from_secs(60));
            tokio::time::sleep(sleep_duration).await;
        }
    }
}

/// Check a cron expression is one [`should_run`] understands: five fields
/// (minute, hour, day, month, weekday), each `*`, `*/N`, a number or a
/// comma-separated list of numbers, within the field's range.
pub fn validate_cron(cron: &str) -> Result<(), String> {
    const FIELDS: [(&str, u32, u32); 5] = [
        ("minute", 0, 59),
        ("hour", 0, 23),
        ("day", 1, 31),
        ("month", 1, 12),
        ("weekday", 0, 6),
    ];
    let parts: Vec<&str> = cron.split_whitespace().collect();
    if parts.len() != 5 {
        return Err(format!(
            "'{cron}' needs five fields: minute hour day month weekday"
        ));
    }
    for (part, (name, lo, hi)) in parts.iter().zip(FIELDS) {
        let ok = if *part == "*" {
            true
        } else if let Some(step) = part.strip_prefix("*/") {
            step.parse::<u32>().is_ok_and(|n| n > 0 && n <= hi)
        } else {
            part.split(',')
                .all(|v| v.parse::<u32>().is_ok_and(|n| (lo..=hi).contains(&n)))
        };
        if !ok {
            return Err(format!(
                "'{part}' is not a valid {name} ({lo}-{hi}, *, */N or a list)"
            ));
        }
    }
    Ok(())
}

/// Simple cron matching — supports: "* * * * *" (min hour day month weekday)
/// Each field can be: *, a number, or */N (every N).
fn should_run(cron: &str, now: &chrono::DateTime<chrono::Utc>) -> bool {
    use chrono::Datelike;
    use chrono::Timelike;

    let parts: Vec<&str> = cron.split_whitespace().collect();
    if parts.len() != 5 {
        return false;
    }

    let checks = [
        (parts[0], now.minute()),
        (parts[1], now.hour()),
        (parts[2], now.day()),
        (parts[3], now.month()),
        (parts[4], now.weekday().num_days_from_sunday()),
    ];

    for (pattern, value) in &checks {
        if !matches_cron_field(pattern, *value) {
            return false;
        }
    }

    true
}

fn matches_cron_field(pattern: &str, value: u32) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(step) = pattern.strip_prefix("*/") {
        if let Ok(n) = step.parse::<u32>() {
            return n > 0 && value.is_multiple_of(n);
        }
    }
    if let Ok(n) = pattern.parse::<u32>() {
        return value == n;
    }
    // Comma-separated values
    if pattern.contains(',') {
        return pattern
            .split(',')
            .any(|p| p.trim().parse::<u32>().ok() == Some(value));
    }
    false
}

fn internal(e: sqlx::Error) -> QueueError {
    QueueError::Internal(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::validate_cron;

    struct NoTasks;
    impl super::TaskSource for NoTasks {
        fn tasks(&self) -> Vec<super::ScheduledTask> {
            Vec::new()
        }
    }

    /// A site whose apps schedule nothing still runs plugins' schedules.
    #[tokio::test]
    async fn a_source_keeps_the_scheduler_running_without_app_tasks() {
        let pool = std::sync::Arc::new(
            sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://localhost/unused")
                .unwrap(),
        );
        let mut s = super::Scheduler::new(pool);
        assert!(s.is_idle());
        s.add_source(std::sync::Arc::new(NoTasks));
        assert!(!s.is_idle());
    }

    #[test]
    fn validates_what_the_matcher_understands() {
        for ok in [
            "* * * * *",
            "0 9 * * *",
            "*/15 * * * 1,2,3",
            "30 23 31 12 6",
        ] {
            assert_eq!(validate_cron(ok), Ok(()), "{ok}");
        }
        for bad in [
            "* * * *",
            "60 * * * *",
            "0 24 * * *",
            "0 9 0 * *",
            "*/0 * * * *",
            "0-5 * * * *",
            "@daily",
        ] {
            assert!(validate_cron(bad).is_err(), "{bad}");
        }
    }
}
