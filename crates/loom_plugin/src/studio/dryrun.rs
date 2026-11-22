//! The dry run that goes with a proposal: the built plugin in a fresh
//! sandbox with the session's kind of sample data, its hooked documents
//! saved again, then a week on the clock, an hour at a time, within a time
//! budget. The report says what it would have done: documents created,
//! changed and deleted, email, notifications, HTTP requests (all mocked),
//! failed jobs, logs and the resources it used, and how much of the week it
//! got through.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Value};

use loom_core::doctype::controller;

use super::{sample, Studio};
use crate::outbound::{Mocks, Response};
use crate::package::Package;
use crate::permission::Permission;
use crate::registry::Kind;
use crate::sandbox::Sandbox;

pub const DAYS: u32 = 7;
/// Examples kept of each kind of outcome.
const EXAMPLES: usize = 10;
/// Dry-run schemas are `loom_studio_dry_<unix seconds>_<random>`.
const PREFIX: &str = "loom_studio_dry_";
/// A dry-run schema this old was left by a process that stopped.
const STALE_SECS: i64 = 3600;

/// Whether dry-run schema `name` was left behind (`now` in unix seconds).
pub fn is_stale(name: &str, now: i64) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.split('_').next())
        .and_then(|t| t.parse::<i64>().ok())
        .is_some_and(|t| now - t > STALE_SECS)
}

#[derive(Debug, Clone, Default, Serialize, serde::Deserialize, PartialEq)]
pub struct DryRunReport {
    pub days: u32,
    /// Hours of the week it got through (`days * 24` unless it stopped).
    pub hours: u32,
    /// Why it stopped before the week was out.
    pub stopped: Option<String>,
    /// How much of the week it covered, in percent (100 unless it stopped).
    pub covered_percent: u32,
    /// Sample documents saved again, per DocType the plugin hooks.
    pub resaved: BTreeMap<String, usize>,
    /// Saves its hooks refused or failed.
    pub save_errors: Vec<String>,
    /// Jobs (schedules included) that ran, per day.
    pub jobs_per_day: Vec<usize>,
    pub created: BTreeMap<String, usize>,
    pub changed: BTreeMap<String, usize>,
    pub deleted: BTreeMap<String, usize>,
    /// Some changed documents: `{ doctype, id, fields }`.
    pub changes: Vec<Value>,
    pub emails: usize,
    pub email_examples: Vec<Value>,
    pub notifications: usize,
    pub notification_examples: Vec<Value>,
    /// Every request was answered by a mock (200, `{}` for the hosts it may
    /// call); none left the sandbox.
    pub http_requests: usize,
    pub http_examples: Vec<Value>,
    pub failed_jobs: Vec<Value>,
    /// Log lines per level.
    pub logs: BTreeMap<String, i64>,
    pub usage: Value,
    /// Why the dry run couldn't run, when it couldn't.
    pub error: Option<String>,
    /// The effects in a line: "7 emails, 6 PR Invoice changed, 0 HTTP calls".
    pub summary: String,
}

impl DryRunReport {
    fn summarise(&mut self) {
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut parts = vec![
            plural(self.emails, "email", "emails"),
            plural(self.notifications, "notification", "notifications"),
        ];
        for (what, map) in [
            ("created", &self.created),
            ("changed", &self.changed),
            ("deleted", &self.deleted),
        ] {
            for (doctype, n) in map {
                parts.push(format!("{n} {doctype} {what}"));
            }
        }
        parts.push(plural(self.http_requests, "HTTP call", "HTTP calls"));
        parts.push(plural(self.failed_jobs.len(), "failed job", "failed jobs"));
        self.summary = parts.join(", ");
        self.covered_percent = self.hours * 100 / (self.days * 24);
        if self.stopped.is_some() {
            self.summary = format!(
                "covered {} of the {} days ({}%): {}",
                span(self.hours),
                self.days,
                self.covered_percent,
                self.summary
            );
        }
    }
}

/// "2 days 5 h", "7 h".
fn span(hours: u32) -> String {
    match (hours / 24, hours % 24) {
        (0, h) => format!("{h} h"),
        (d, 0) => format!("{d} day{}", if d == 1 { "" } else { "s" }),
        (d, h) => format!("{d} day{} {h} h", if d == 1 { "" } else { "s" }),
    }
}

/// Each row of each table, without the columns every save changes.
async fn snapshot(sb: &Sandbox) -> BTreeMap<String, BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    for name in sb.table_names() {
        let table = loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name(&name));
        let rows: Vec<(String, Value)> = sqlx::query_as(&format!(
            "SELECT id::text, to_jsonb(t) - 'modified' - 'modified_by' FROM {table} t"
        ))
        .fetch_all(&sb.pool)
        .await
        .unwrap_or_default();
        out.insert(name, rows.into_iter().collect());
    }
    out
}

fn changed_fields(before: &Value, after: &Value) -> Vec<String> {
    let (Some(b), Some(a)) = (before.as_object(), after.as_object()) else {
        return Vec::new();
    };
    a.iter()
        .filter(|(k, v)| b.get(*k) != Some(*v))
        .map(|(k, _)| k.clone())
        .collect()
}

impl Studio {
    /// Dry-run `pkg` for a week. Fake secrets never appear in the report.
    pub async fn dry_run(&self, pkg: &Package, real_sample: bool) -> DryRunReport {
        let mocks = Arc::new(Mocks::default());
        for p in pkg.manifest.permissions.iter() {
            if let Permission::Http(host) = p {
                if !host.contains('*') {
                    mocks.set(
                        host,
                        vec![Response {
                            status: 200,
                            headers: vec![("content-type".into(), "application/json".into())],
                            body: b"{}".to_vec(),
                        }],
                    );
                }
            }
        }
        let sb = match Sandbox::create(
            &self.site,
            &format!("{PREFIX}{}", chrono::Utc::now().timestamp()),
            self.site_metas().await,
            Some(mocks.clone() as Arc<dyn crate::outbound::Transport>),
            mocks.clone(),
        )
        .await
        {
            Ok(sb) => sb,
            Err(e) => {
                return DryRunReport {
                    days: DAYS,
                    error: Some(format!("couldn't make a sandbox: {e}")),
                    ..Default::default()
                }
            }
        };
        let mut fakes = Vec::new();
        let mut report = self.dry_run_in(&sb, pkg, real_sample, &mut fakes).await;
        if report.error.is_none() {
            report.summarise();
        }
        sb.destroy().await;
        // Scrub as a session does.
        let mut text = serde_json::to_string(&report).unwrap_or_default();
        for (name, value) in &fakes {
            text = text.replace(value.as_str(), &format!("[secret {name}]"));
        }
        serde_json::from_str(&text).unwrap_or(report)
    }

    async fn dry_run_in(
        &self,
        sb: &Sandbox,
        pkg: &Package,
        real_sample: bool,
        fakes: &mut Vec<(String, String)>,
    ) -> DryRunReport {
        let mut report = DryRunReport {
            days: DAYS,
            ..Default::default()
        };
        let name = pkg.manifest.name().to_string();
        let sampled = match real_sample {
            false => sample::generate(sb, self.config.sample_rows).await,
            true => {
                sample::copy_anonymised(&self.site, &self.registry, sb, self.config.sample_rows)
                    .await
            }
        };
        if let Err(e) = sampled {
            report.error = Some(format!("sample data: {e}"));
            return report;
        }
        if let Err(e) = sb.add_doctypes(&pkg.doctypes).await {
            report.error = Some(format!("the plugin's DocTypes: {e}"));
            return report;
        }
        for p in pkg.manifest.permissions.iter() {
            if let Permission::Secret(secret) = p {
                let value = format!(
                    "fake_{secret}_{}",
                    &crate::package::sha256_hex(uuid::Uuid::new_v4().as_bytes())[..16]
                );
                if crate::secrets::set(&sb.pool, &sb.key, &name, secret, &value)
                    .await
                    .is_ok()
                {
                    fakes.push((secret.clone(), value));
                }
            }
        }
        let request = crate::manager::InstallRequest {
            manifest: pkg.manifest.clone(),
            source: pkg.server_js.clone(),
            owned_doctypes: pkg.doctype_names(),
            settings: json!({}),
        };
        if let Err(e) = sb.manager.load_dev(request).await {
            report.error = Some(format!("the plugin didn't start: {e}"));
            return report;
        }
        let Some(plugin) = sb.manager.active(&name).await else {
            report.error = Some("the plugin didn't start".into());
            return report;
        };
        let before = snapshot(sb).await;

        // Its hooked documents, saved again.
        let hooked: BTreeSet<String> = plugin
            .registrations
            .iter()
            .filter(|r| r.kind == Kind::Hook)
            .filter_map(|r| r.detail["doctype"].as_str().map(String::from))
            .collect();
        // Every one of them, oldest first, across DocTypes: the order they
        // were made in.
        let mut saves: Vec<(String, &String, &String)> = hooked
            .iter()
            .flat_map(|doctype| {
                before.get(doctype).into_iter().flat_map(move |rows| {
                    rows.iter().map(move |(id, row)| {
                        (
                            row["creation"].as_str().unwrap_or_default().to_string(),
                            doctype,
                            id,
                        )
                    })
                })
            })
            .collect();
        saves.sort();
        let admin = sb.system();
        for doctype in &hooked {
            report.resaved.insert(doctype.clone(), 0);
        }
        for (_, doctype, id) in saves {
            let Ok(meta) = sb.registry.get_meta(doctype).await else {
                continue;
            };
            let mut changes = json!({});
            match controller::update(&admin, &meta, id, &mut changes, sb.hooks.as_ref()).await {
                Ok(_) => *report.resaved.entry(doctype.clone()).or_default() += 1,
                Err(e) => {
                    if report.save_errors.len() < EXAMPLES {
                        report.save_errors.push(format!("{doctype} {id}: {e}"));
                    }
                }
            }
        }

        // A week on the clock, an hour at a time (so the jobs each hour
        // makes all run), until the budget runs out.
        let started = std::time::Instant::now();
        for hour in 0..DAYS * 24 {
            if started.elapsed() > self.config.dry_run_budget {
                let jobs: usize = report.jobs_per_day.iter().sum();
                report.stopped = Some(format!(
                    "the dry run's {} s ran out: it covered {} of the {DAYS} days ({}%), {jobs} jobs in",
                    self.config.dry_run_budget.as_secs(),
                    span(hour),
                    hour * 100 / (DAYS * 24)
                ));
                break;
            }
            match sb.advance("1h").await {
                Ok(n) => {
                    if hour % 24 == 0 {
                        report.jobs_per_day.push(0);
                    }
                    *report.jobs_per_day.last_mut().unwrap() += n;
                    report.hours = hour + 1;
                }
                Err(e) => {
                    report.error = Some(format!("moving the clock: {}", e.message));
                    break;
                }
            }
        }

        let after = snapshot(sb).await;
        for (doctype, rows) in &after {
            let old = before.get(doctype).cloned().unwrap_or_default();
            let created = rows.keys().filter(|id| !old.contains_key(*id)).count();
            let deleted = old.keys().filter(|id| !rows.contains_key(*id)).count();
            let mut changed = 0;
            for (id, row) in rows {
                if let Some(was) = old.get(id) {
                    if was != row {
                        changed += 1;
                        if report.changes.len() < EXAMPLES {
                            report.changes.push(json!({ "doctype": doctype, "id": id, "fields": changed_fields(was, row) }));
                        }
                    }
                }
            }
            for (map, n) in [
                (&mut report.created, created),
                (&mut report.changed, changed),
                (&mut report.deleted, deleted),
            ] {
                if n > 0 {
                    map.insert(doctype.clone(), n);
                }
            }
        }

        let emails: Vec<(Value, String)> = sqlx::query_as(
            "SELECT recipients, subject FROM \"__email_queue\" WHERE plugin = $1 ORDER BY id",
        )
        .bind(&name)
        .fetch_all(&sb.pool)
        .await
        .unwrap_or_default();
        report.emails = emails.len();
        report.email_examples = emails
            .into_iter()
            .take(EXAMPLES)
            .map(|(r, subject)| json!({ "to": r["to"], "subject": subject }))
            .collect();
        let notes: Vec<(String, String)> =
            sqlx::query_as("SELECT user_email, subject FROM \"__notification\" ORDER BY id")
                .fetch_all(&sb.pool)
                .await
                .unwrap_or_default();
        report.notifications = notes.len();
        report.notification_examples = notes
            .into_iter()
            .take(EXAMPLES)
            .map(|(to, title)| json!({ "to": to, "title": title }))
            .collect();
        let seen = mocks_seen(sb);
        report.http_requests = seen.len();
        report.http_examples = seen.into_iter().take(EXAMPLES).collect();
        let failed: Vec<(String, Option<String>, i32)> = sqlx::query_as(
            "SELECT method, error, attempts FROM \"__job_queue\" WHERE status = 'failed' AND method LIKE $1 ORDER BY id",
        )
        .bind(format!("plugin:{name}/%"))
        .fetch_all(&sb.pool)
        .await
        .unwrap_or_default();
        report.failed_jobs = failed
            .into_iter()
            .take(EXAMPLES)
            .map(|(job, error, attempts)| json!({ "job": job, "error": error, "attempts": attempts }))
            .collect();
        let logs: Vec<(String, i64)> = sqlx::query_as(
            "SELECT level, COUNT(*) FROM \"__plugin_log\" WHERE plugin = $1 GROUP BY level",
        )
        .bind(&name)
        .fetch_all(&sb.pool)
        .await
        .unwrap_or_default();
        report.logs = logs.into_iter().collect();
        sb.manager.flush_usage().await;
        report.usage = sqlx::query_scalar(
            "SELECT jsonb_build_object('invocations', COALESCE(SUM(invocations), 0), 'errors', COALESCE(SUM(errors), 0), \
             'cpu_ms', COALESCE(SUM(cpu_ms), 0), 'host_calls', COALESCE(SUM(host_calls), 0), \
             'http_calls', COALESCE(SUM(http_calls), 0), 'llm_tokens', COALESCE(SUM(llm_tokens), 0), \
             'peak_memory', COALESCE(MAX(peak_memory), 0)) FROM \"__plugin_usage\" WHERE plugin = $1",
        )
        .bind(&name)
        .fetch_one(&sb.pool)
        .await
        .unwrap_or(Value::Null);
        report
    }
}

fn mocks_seen(sb: &Sandbox) -> Vec<Value> {
    sb.mocks
        .seen()
        .into_iter()
        .map(|r| json!({ "method": r.method, "url": r.url.to_string() }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{is_stale, span};

    #[test]
    fn spans_and_stale_schemas() {
        assert_eq!(span(7), "7 h");
        assert_eq!(span(24), "1 day");
        assert_eq!(span(53), "2 days 5 h");
        let now = 1_800_000_000;
        assert!(is_stale(
            &format!("loom_studio_dry_{}_abc123", now - 7200),
            now
        ));
        assert!(!is_stale(
            &format!("loom_studio_dry_{}_abc123", now - 60),
            now
        ));
        assert!(!is_stale("loom_studio_abc123", now));
        assert!(!is_stale("loom_studio_dry_x_abc", now));
    }
}
