//! An isolated copy of a site in one Postgres schema of its database: the
//! system tables, the given DocTypes, a plugin host and manager of its own,
//! hooks, a queue worker and a scheduler on a test clock, HTTP mocks and a
//! secret key of its own. Every query Loom makes uses unqualified table
//! names, so a pool whose connections set `search_path` to the schema is a
//! complete site. Plugin tests (`harness`) use one for a run; a Studio
//! session keeps one while it is open.

use std::sync::Arc;
use std::time::Duration;

use loom_core::context::RequestContext;
use loom_core::doctype::hook_runner::RhaiHookRunner;
use loom_core::doctype::meta::Meta;
use loom_core::doctype::DocTypeRegistry;
use loom_queue::{Scheduler, TestClock, Worker};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use loom_core::doctype::controller::HookRunner;
use loom_core::doctype::hooks::HookEvent;
use loom_core::error::LoomError;
use loom_queue::outbox;

use crate::error::HostError;
use crate::pool::{Invocation, Lane};
use crate::registry::ActivePlugin;
use crate::serve::{self, CallEnv, Conn, Phase};

use crate::hook_runner::CompositeHookRunner;
use crate::jobs::PluginJobs;
use crate::manager::{ManagerConfig, PluginManager};
use crate::outbound::{Mocks, Transport};
use crate::pool::PluginHost;
use crate::secrets::SecretKey;

pub struct Sandbox {
    pub schema: String,
    /// The real site's pool (to drop the schema with).
    site: PgPool,
    /// Connections into the schema.
    pub pool: PgPool,
    pub registry: Arc<DocTypeRegistry>,
    pub host: Arc<PluginHost>,
    pub manager: PluginManager,
    pub hooks: Arc<CompositeHookRunner>,
    pub jobs: Arc<PluginJobs>,
    pub scheduler: Scheduler,
    pub worker: Worker,
    pub clock: Arc<TestClock>,
    pub key: Arc<SecretKey>,
    /// Canned HTTP responses; `http` is what plugins' fetches go through.
    pub mocks: Arc<Mocks>,
    /// Scripted model replies (`t.mockLlm`).
    pub llm: Arc<crate::llm::LlmMocks>,
    /// The DocTypes in the schema.
    pub tables: std::sync::Mutex<Vec<String>>,
}

/// A schema name: `prefix` and 12 random hex characters.
fn schema_name(prefix: &str) -> String {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    format!("{prefix}_{}", &crate::package::sha256_hex(&b)[..12])
}

impl Sandbox {
    /// A new schema named `<prefix>_<random>` with the system tables and
    /// `metas`. Plugins' HTTP goes to `http`, or to the mocks.
    pub async fn create(
        site: &PgPool,
        prefix: &str,
        metas: Vec<Meta>,
        http: Option<Arc<dyn Transport>>,
        mocks: Arc<Mocks>,
    ) -> Result<Sandbox, String> {
        let schema = schema_name(prefix);
        sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
            .execute(site)
            .await
            .map_err(|e| format!("can't create a sandbox schema: {e}"))?;
        let built = Self::build(site, &schema, metas, http, mocks).await;
        if built.is_err() {
            let _ = sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
                .execute(site)
                .await;
        }
        built
    }

    async fn build(
        site: &PgPool,
        schema: &str,
        metas: Vec<Meta>,
        http: Option<Arc<dyn Transport>>,
        mocks: Arc<Mocks>,
    ) -> Result<Sandbox, String> {
        let options = (*site.connect_options())
            .clone()
            .options([("search_path", schema)]);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .map_err(|e| e.to_string())?;
        let e = |e: loom_core::error::LoomError| e.to_string();
        loom_core::db::migrate::migrate_system_tables(&pool)
            .await
            .map_err(e)?;
        let registry = Arc::new(DocTypeRegistry::new());
        registry.register(Meta::doctype_meta()).await;
        let mut tables = Vec::new();
        for meta in metas.iter().filter(|m| m.name != "DocType") {
            loom_core::db::migrate::migrate_doctype(&pool, meta)
                .await
                .map_err(e)?;
            registry.register(meta.clone()).await;
            tables.push(meta.name.clone());
        }

        let host = Arc::new(PluginHost::new(Default::default()).map_err(|e| e.to_string())?);
        let key = Arc::new(SecretKey::generate().0);
        let llm = Arc::new(crate::llm::LlmMocks::default());
        let config = ManagerConfig {
            http: http.unwrap_or_else(|| mocks.clone()),
            llm: Some(llm.clone()),
            record: true,
            // Studio reloads its plugin in place, as `loom plugin dev` does.
            dev: true,
            secret_key: Some(key.clone()),
            drain: Duration::from_secs(1),
            ..ManagerConfig::default()
        };
        let manager = PluginManager::new(host.clone(), pool.clone(), config);
        let base = RequestContext::system(pool.clone(), registry.clone());
        let rhai = RhaiHookRunner::new(
            Arc::new(loom_core::script::create_engine()),
            loom_core::script::ScriptCache::new(),
        );
        let hooks = Arc::new(CompositeHookRunner::new(
            Arc::new(rhai),
            manager.registry().clone(),
        ));
        manager.set_event_context(hooks.clone(), base.clone());
        let jobs = Arc::new(PluginJobs::new(
            manager.registry().clone(),
            hooks.clone(),
            base,
        ));
        let clock = Arc::new(TestClock::at(chrono::Utc::now()));
        let mut scheduler = Scheduler::new(Arc::new(pool.clone())).with_clock(clock.clone());
        scheduler.add_source(jobs.clone());
        let worker = Worker::new(Arc::new(pool.clone()), registry.clone(), "default")
            .with_hooks(hooks.clone(), Default::default())
            .with_external(jobs.clone());
        Ok(Sandbox {
            schema: schema.to_string(),
            site: site.clone(),
            pool,
            registry,
            host,
            manager,
            hooks,
            jobs,
            scheduler,
            worker,
            clock,
            key,
            mocks,
            llm,
            tables: std::sync::Mutex::new(tables),
        })
    }

    /// Create (or alter) `metas`' tables in the schema and register them.
    pub async fn add_doctypes(&self, metas: &[Meta]) -> Result<(), String> {
        for meta in metas {
            loom_core::db::migrate::migrate_doctype(&self.pool, meta)
                .await
                .map_err(|e| e.to_string())?;
            self.registry.register(meta.clone()).await;
            let mut tables = self.tables.lock().unwrap();
            if !tables.contains(&meta.name) {
                tables.push(meta.name.clone());
            }
        }
        Ok(())
    }

    /// The DocTypes in the schema now.
    pub fn table_names(&self) -> Vec<String> {
        self.tables.lock().unwrap().clone()
    }

    /// Acting as the sandbox's Administrator.
    pub fn system(&self) -> RequestContext {
        RequestContext::system(self.pool.clone(), self.registry.clone())
    }

    /// The person `who` (`{ user, roles }`) stands for (Administrator by
    /// default). A person other
    /// than Administrator is also stored, so jobs acting for them find
    /// their roles.
    pub async fn person(&self, who: &Value) -> RequestContext {
        let user = who["user"].as_str().unwrap_or("Administrator").to_string();
        let roles: Vec<String> = who["roles"]
            .as_array()
            .map(|r| {
                r.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        if user != "Administrator" {
            let _ = sqlx::query(
                "INSERT INTO \"__user\" (email, password_hash, roles) VALUES ($1, '-', $2) \
                 ON CONFLICT (email) DO UPDATE SET roles = EXCLUDED.roles",
            )
            .bind(&user)
            .bind(json!(roles))
            .execute(&self.pool)
            .await;
        }
        RequestContext::new(
            user,
            roles,
            "test".into(),
            self.pool.clone(),
            self.registry.clone(),
        )
    }

    /// Run `plugin`'s hooks for `event` on `doc` as `who`, without saving:
    /// the document as the hooks left it.
    pub async fn fire(
        &self,
        who: &Value,
        doctype: &str,
        event: &str,
        doc: Value,
    ) -> Result<Value, HostError> {
        let ctx = self.person(who).await;
        let event = hook_event(event)?;
        let mut doc = doc;
        if let Some(d) = doc.as_object_mut() {
            d.entry("doctype").or_insert(json!(doctype));
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| HostError::new("Error", e.to_string()))?;
        let out = self
            .hooks
            .run_hook(event, doctype, &mut doc, &ctx, &mut tx)
            .await;
        let _ = tx.rollback().await;
        out.map(|()| doc).map_err(error)
    }

    /// Run `plugin`'s job handler `name` now with `payload`, as its service
    /// user; what the handler returned.
    pub async fn run_job(
        &self,
        plugin: &Arc<ActivePlugin>,
        name: &str,
        payload: Value,
    ) -> Result<Value, HostError> {
        let handler = self
            .manager
            .registry()
            .job(plugin.name(), name)
            .ok_or_else(|| {
                HostError::new("NotFound", format!("no ctx.queue.handle(\"{name}\")"))
            })?;
        let ctx = serve::service_user(&self.system(), plugin);
        let env = CallEnv::new(
            ctx,
            self.hooks.as_ref(),
            Phase::Free,
            plugin.clone(),
            self.manager.registry(),
        );
        let args = vec![payload, json!({ "jobId": 0, "attempt": 1 })];
        let inv = Invocation::new(handler.id, args, Phase::Free.limits(Lane::Background));
        serve::invoke(&mut Conn::Pool(&self.pool), &env, Lane::Background, inv)
            .await
            .map_err(|e| HostError::new("JobFailed", e.to_string()))
    }

    /// Call `plugin`'s route as `who` (`{ user, roles }`) would, or as anyone
    /// for a public route: `{ status, headers, body }`.
    pub async fn request(
        &self,
        plugin: &Arc<ActivePlugin>,
        who: &Value,
        method: &str,
        path: &str,
        opts: &Value,
    ) -> Result<Value, HostError> {
        let method = method.to_uppercase();
        let (path, query) = match path.split_once('?') {
            Some((p, q)) => (p.to_string(), q),
            None => (path.to_string(), ""),
        };
        let query = query
            .split('&')
            .filter_map(|kv| {
                kv.split_once('=')
                    .map(|(k, v)| (k.to_string(), v.to_string()))
            })
            .collect();
        let namespace = plugin.manifest.namespace();
        let Some((route, params)) = self.manager.registry().route(namespace, &method, &path) else {
            return Ok(
                json!({ "status": 404, "headers": {}, "body": { "error": "No such plugin route" } }),
            );
        };
        let mut headers: Vec<(String, Vec<u8>)> = opts["headers"]
            .as_object()
            .map(|h| {
                h.iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v.as_str().unwrap_or_default().as_bytes().to_vec(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let body = match &opts["body"] {
            Value::Null => Vec::new(),
            Value::String(s) => s.clone().into_bytes(),
            other => {
                if !headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                {
                    headers.push(("content-type".into(), b"application/json".to_vec()));
                }
                other.to_string().into_bytes()
            }
        };
        let person = match route.public {
            true => None,
            false => Some(self.person(who).await),
        };
        let req = crate::http::request(crate::http::Incoming {
            method: &method,
            path: &path,
            user: person.as_ref().map(|p| p.user.as_str()),
            params,
            query,
            headers,
            body: &body,
        });
        let ctx = match &person {
            Some(p) => serve::acting_for(p, plugin),
            None => serve::service_user(
                &RequestContext::system(self.pool.clone(), self.registry.clone()),
                plugin,
            ),
        };
        let env = CallEnv::new(
            ctx,
            self.hooks.as_ref(),
            Phase::Free,
            plugin.clone(),
            self.manager.registry(),
        );
        let env = if person.is_none() {
            env.anonymous()
        } else {
            env
        };
        let inv = Invocation::new(
            route.handler.id,
            vec![req],
            Phase::Free.limits(Lane::Interactive),
        );
        let out =
            match serve::invoke(&mut Conn::Pool(&self.pool), &env, Lane::Interactive, inv).await {
                Ok(v) => crate::http::response(v),
                Err(e) => crate::http::response(crate::http::thrown_response(&e).unwrap_or_else(
                    || json!({ "status": 500, "body": { "error": e.to_string() } }),
                )),
            };
        let mut headers: Map<String, Value> = out
            .headers
            .into_iter()
            .map(|(k, v)| (k, json!(v)))
            .collect();
        if let Some(ct) = out.content_type {
            headers.insert("content-type".into(), json!(ct));
        }
        let body = match out.content_type {
            Some("application/json") => serde_json::from_slice(&out.body).unwrap_or(Value::Null),
            _ if out.body.is_empty() => Value::Null,
            _ => json!(String::from_utf8_lossy(&out.body)),
        };
        Ok(json!({ "status": out.status, "headers": headers, "body": body }))
    }

    /// Move the clock minute by minute, running due schedules; make queued
    /// jobs that long older; then run every job that is due (and the
    /// after_commit deliveries those make). Returns how many jobs ran.
    pub async fn advance(&self, duration: &str) -> Result<usize, HostError> {
        let by = parse_duration(duration)?;
        let fail = |e: String| HostError::new("Error", e);
        let mut left = by;
        while left > chrono::Duration::zero() {
            let step = left.min(chrono::Duration::minutes(1));
            self.clock.advance(step);
            left -= step;
            self.scheduler
                .tick()
                .await
                .map_err(|e| fail(e.to_string()))?;
        }
        sqlx::query("UPDATE \"__job_queue\" SET run_at = run_at - make_interval(secs => $1) WHERE status = 'queued'")
            .bind(by.num_seconds() as f64)
            .execute(&self.pool)
            .await
            .map_err(|e| fail(e.to_string()))?;
        let mut ran = 0;
        for _ in 0..1000 {
            outbox::dispatch_pending(&self.pool, self.jobs.as_ref(), 100)
                .await
                .map_err(|e| fail(e.to_string()))?;
            match self
                .worker
                .run_one()
                .await
                .map_err(|e| fail(e.to_string()))?
            {
                true => ran += 1,
                false => break,
            }
        }
        Ok(ran)
    }

    /// Stop its plugins, close its pool and drop the schema.
    pub async fn destroy(self) {
        for s in self.manager.status().await {
            let _ = self.manager.disable(&s.name, Default::default()).await;
        }
        self.pool.close().await;
        let _ = sqlx::query(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .execute(&self.site)
            .await;
    }
}

pub(crate) fn parse_duration(text: &str) -> Result<chrono::Duration, HostError> {
    let bad = || {
        HostError::new(
            "TypeError",
            format!("t.advance: '{text}' must be like \"30s\", \"15m\", \"2h\" or \"1d\""),
        )
    };
    let (n, unit) = text.split_at(text.len().saturating_sub(1));
    let n: i64 = n.parse().map_err(|_| bad())?;
    let d = match unit {
        "s" => chrono::Duration::seconds(n),
        "m" => chrono::Duration::minutes(n),
        "h" => chrono::Duration::hours(n),
        "d" => chrono::Duration::days(n),
        _ => return Err(bad()),
    };
    match d > chrono::Duration::zero() && d <= chrono::Duration::days(31) {
        true => Ok(d),
        false => Err(bad()),
    }
}

pub(crate) fn hook_event(name: &str) -> Result<HookEvent, HostError> {
    Ok(match name {
        "before_insert" => HookEvent::BeforeInsert,
        "before_save" => HookEvent::BeforeSave,
        "validate" => HookEvent::Validate,
        "before_submit" => HookEvent::BeforeSubmit,
        "before_cancel" => HookEvent::BeforeCancel,
        "after_save" => HookEvent::AfterSave,
        "on_submit" => HookEvent::OnSubmit,
        "on_cancel" => HookEvent::OnCancel,
        "after_commit" => {
            return Err(HostError::new(
                "TypeError",
                "t.fire can't run after_commit hooks; save with t.insert, then t.advance(\"1m\")",
            ))
        }
        other => {
            return Err(HostError::new(
                "TypeError",
                format!("t.fire: '{other}' is not a hook event"),
            ))
        }
    })
}

pub(crate) fn error(e: LoomError) -> HostError {
    match e {
        LoomError::Database(_) | LoomError::Internal(_) => HostError::new("Error", e.to_string()),
        other => serve::host_error(other),
    }
}
