//! What the worker, the scheduler and the outbox dispatcher hand to plugins:
//! jobs `plugin:<name>/job:<job>`, schedules `plugin:<name>/schedule:<name>`
//! and after_commit deliveries `plugin:<name>/after_commit:<DocType>`.

use std::sync::Arc;
use std::time::Duration;

use loom_core::context::RequestContext;
use loom_core::doctype::controller::HookRunner;
use loom_queue::outbox::{OutboxEvent, OutboxJob, OutboxSubscribers};
use loom_queue::queue::Job;
use loom_queue::scheduler::{ScheduledTask, TaskSource};
use loom_queue::{ExternalJobs, JobOutcome};
use serde_json::{json, Value};

use crate::error::PluginError;
use crate::pool::{Invocation, Lane};
use crate::registry::{Handler, Registry};
use crate::serve::{self, CallEnv, Conn, Phase};

pub struct PluginJobs {
    registry: Arc<Registry>,
    hooks: Arc<dyn HookRunner>,
    /// Pool and DocType registry for the contexts jobs run in.
    base: RequestContext,
}

impl PluginJobs {
    pub fn new(registry: Arc<Registry>, hooks: Arc<dyn HookRunner>, base: RequestContext) -> Self {
        Self {
            registry,
            hooks,
            base,
        }
    }

    async fn run_job(&self, plugin: &str, target: &str, job: &Job) -> JobOutcome {
        let Some((kind, name)) = target.split_once(':') else {
            return JobOutcome::Failed(format!("'{}' is not a plugin job", job.method));
        };
        let found: Option<(Handler, Vec<Value>, Lane)> = match kind {
            "job" => self.registry.job(plugin, name).map(|h| {
                let info = json!({ "jobId": job.id, "attempt": job.attempts });
                (h, vec![job.args.clone(), info], Lane::Background)
            }),
            "schedule" => {
                let id = format!("plugin:{plugin}/{name}");
                let schedule = self
                    .registry
                    .schedules()
                    .into_iter()
                    .find(|s| s.task_id() == id);
                schedule.map(|s| {
                    (
                        s.handler,
                        vec![json!({ "jobId": job.id })],
                        Lane::Background,
                    )
                })
            }
            "after_commit" => {
                let hooks = self.registry.hooks(name, "after_commit");
                let handler = hooks.into_iter().find(|h| h.plugin.name() == plugin);
                handler.map(|h| (h, vec![job.args["event"].clone()], Lane::Interactive))
            }
            _ => return JobOutcome::Failed(format!("'{}' is not a plugin job", job.method)),
        };
        let Some((handler, args, lane)) = found else {
            // Disabled (its jobs are kept) or not active in this process
            // yet. Uninstalling cancels its jobs, so this ends.
            return JobOutcome::Defer {
                after: Duration::from_secs(60),
                reason: format!("plugin {plugin} is not active"),
            };
        };

        let plugin = handler.plugin.clone();
        let ctx = match kind {
            // After a commit: as the person who made the change.
            "after_commit" => {
                let user = job.args["event"]["user"].as_str().unwrap_or_default();
                match user.starts_with("plugin:") || user.is_empty() {
                    true => serve::service_user(&self.base, &plugin),
                    false => {
                        let roles = loom_core::auth::user_roles(self.base.pool(), user).await;
                        let mut person = self.base.clone();
                        person.user = user.to_string();
                        person.roles = roles;
                        person.flags.clear();
                        serve::acting_for(&person, &plugin)
                    }
                }
            }
            _ => serve::service_user(&self.base, &plugin),
        };
        let env = CallEnv {
            ctx,
            hooks: self.hooks.as_ref(),
            phase: Phase::Free,
            plugin,
            registry: &self.registry,
        };
        let inv = Invocation::new(handler.id, args, Phase::Free.limits(lane));
        let pool = self.base.pool().clone();
        match serve::invoke(&mut Conn::Pool(&pool), &env, lane, inv).await {
            Ok(_) => JobOutcome::Done,
            Err(PluginError::Busy { retry_after }) => JobOutcome::Defer {
                after: retry_after,
                reason: "the plugin is busy".into(),
            },
            Err(PluginError::Closed) => JobOutcome::Defer {
                after: Duration::from_secs(60),
                reason: "the plugin stopped".into(),
            },
            Err(e) => JobOutcome::Failed(e.to_string()),
        }
    }
}

#[async_trait::async_trait]
impl ExternalJobs for PluginJobs {
    async fn run(&self, job: &Job) -> Option<JobOutcome> {
        let rest = job.method.strip_prefix("plugin:")?;
        Some(match rest.split_once('/') {
            Some((plugin, target)) => self.run_job(plugin, target, job).await,
            None => JobOutcome::Failed(format!("'{}' is not a plugin job", job.method)),
        })
    }
}

impl TaskSource for PluginJobs {
    fn tasks(&self) -> Vec<ScheduledTask> {
        self.registry
            .schedules()
            .into_iter()
            .map(|s| ScheduledTask {
                method: format!("plugin:{}/schedule:{}", s.handler.plugin.name(), s.name),
                cron: s.cron,
            })
            .collect()
    }
}

impl OutboxSubscribers for PluginJobs {
    fn jobs_for(&self, event: &OutboxEvent) -> Vec<OutboxJob> {
        self.registry
            .hooks(&event.doctype, "after_commit")
            .into_iter()
            .map(|h| OutboxJob {
                method: format!("plugin:{}/after_commit:{}", h.plugin.name(), event.doctype),
                queue: None,
                owner: Some(format!("plugin:{}", h.plugin.name())),
            })
            .collect()
    }
}
