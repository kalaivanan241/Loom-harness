//! `@loom/plugin-test`: running a plugin's tests in Loom's own runtime.
//!
//! The harness makes a temporary Postgres schema, migrates it with the
//! site's DocTypes and the plugin's, installs the plugin there with the
//! permissions it asks for, and loads the test bundle in a runtime of its
//! own. Each test's `t.*` calls are served here against that schema, so a
//! test exercises the real host, hooks, routes, jobs, limits and checks.
//! The schema is dropped afterwards.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use loom_core::context::RequestContext;
use loom_core::doctype::controller::{self, HookRunner};
use loom_core::doctype::crud::ListArgs;
use loom_core::doctype::hook_runner::RhaiHookRunner;
use loom_core::doctype::hooks::HookEvent;
use loom_core::doctype::meta::Meta;
use loom_core::doctype::DocTypeRegistry;
use loom_core::error::LoomError;
use loom_queue::{outbox, Scheduler, TestClock, Worker};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::error::{HostError, PluginError};
use crate::hook_runner::CompositeHookRunner;
use crate::jobs::PluginJobs;
use crate::limits::{InvocationLimits, RuntimeLimits};
use crate::manager::{InstallRequest, ManagerConfig, PluginManager};
use crate::manifest::ValidManifest;
use crate::pool::{Event, Invocation, Lane, PluginHost, PoolConfig};
use crate::registry::{ActivePlugin, Kind};
use crate::runtime::{Bindings, HostRequest, PluginSpec};
use crate::secrets::SecretKey;
use crate::serve::{self, CallEnv, Conn, Phase};

const TEST_RUNTIME: &str = include_str!("../../../packages/plugin-test/runtime.js");
const TEST_RUNNER: &str = include_str!("../../../packages/plugin-test/runner.js");

/// A test gets this long, host calls included.
const TEST_LIMITS: InvocationLimits = InvocationLimits {
    cpu: Duration::from_secs(10),
    wall: Duration::from_secs(60),
    host_calls: 10_000,
};

/// What to test.
pub struct Suite {
    pub manifest: ValidManifest,
    /// `dist/server.js`.
    pub server_js: String,
    /// `dist/tests.js`.
    pub tests_js: String,
    /// The plugin's own DocTypes.
    pub doctypes: Vec<Meta>,
    /// The site's DocTypes (their tables are created, empty).
    pub site_doctypes: Vec<Meta>,
    /// Plugins providing services this one requires, installed first.
    pub providers: Vec<Provider>,
}

/// A plugin installed alongside the one under test.
#[derive(Debug, Clone)]
pub struct Provider {
    pub manifest: ValidManifest,
    pub server_js: String,
    pub doctypes: Vec<Meta>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub name: String,
    pub passed: bool,
    pub message: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub tests: Vec<Outcome>,
    /// Registrations some test ran (`hook Note:before_save`, `route GET /x`…).
    pub covered: Vec<String>,
    /// Registrations no test ran.
    pub not_covered: Vec<String>,
    /// The plugin or the test bundle didn't load: why.
    pub error: Option<String>,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.error.is_none() && !self.tests.is_empty() && self.tests.iter().all(|t| t.passed)
    }

    fn failed(error: String) -> Self {
        Self {
            tests: Vec::new(),
            covered: Vec::new(),
            not_covered: Vec::new(),
            error: Some(error),
        }
    }
}

/// Run `suite` in a temporary schema of `site`'s database.
pub async fn run(site: &PgPool, suite: Suite) -> Result<Report, String> {
    let schema = format!(
        "loom_plugin_test_{}",
        crate::package::sha256_hex(&rand_bytes())[..12].to_owned()
    );
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(site)
        .await
        .map_err(|e| format!("can't create a schema for the tests: {e}"))?;
    let options = (*site.connect_options())
        .clone()
        .options([("search_path", schema.as_str())]);
    let out = match sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await
    {
        Ok(pool) => {
            let out = run_in(&pool, suite).await;
            pool.close().await;
            out
        }
        Err(e) => Err(e.to_string()),
    };
    let _ = sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(site)
        .await;
    out
}

fn rand_bytes() -> [u8; 16] {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b
}

async fn run_in(pool: &PgPool, suite: Suite) -> Result<Report, String> {
    let e = |e: LoomError| e.to_string();
    loom_core::db::migrate::migrate_system_tables(pool)
        .await
        .map_err(e)?;
    let registry = Arc::new(DocTypeRegistry::new());
    registry.register(Meta::doctype_meta()).await;
    let mut metas = suite.site_doctypes.clone();
    let own: Vec<&Meta> = suite
        .doctypes
        .iter()
        .chain(suite.providers.iter().flat_map(|p| &p.doctypes))
        .collect();
    metas.retain(|m| !own.iter().any(|o| o.name == m.name) && m.name != "DocType");
    metas.extend(own.into_iter().cloned());
    for meta in &metas {
        loom_core::db::migrate::migrate_doctype(pool, meta)
            .await
            .map_err(e)?;
        registry.register(meta.clone()).await;
    }

    let host = Arc::new(PluginHost::new(Default::default()).map_err(|e| e.to_string())?);
    let key = Arc::new(SecretKey::generate().0);
    let mocks = Arc::new(crate::outbound::Mocks::default());
    let config = ManagerConfig {
        http: mocks.clone(),
        record: true,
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

    for p in &suite.providers {
        let request = InstallRequest {
            manifest: p.manifest.clone(),
            source: p.server_js.clone(),
            owned_doctypes: p.doctypes.iter().map(|m| m.name.clone()).collect(),
            settings: json!({}),
        };
        let installed = manager.install(request).await;
        if let Err(e) = installed.and(manager.enable(p.manifest.name()).await.map(|_| ())) {
            return Ok(Report::failed(format!(
                "{} (needed by this plugin): {e}",
                p.manifest.name()
            )));
        }
    }

    let name = suite.manifest.name().to_string();
    let request = InstallRequest {
        manifest: suite.manifest.clone(),
        source: suite.server_js.clone(),
        owned_doctypes: suite.doctypes.iter().map(|m| m.name.clone()).collect(),
        settings: json!({}),
    };
    if let Err(e) = manager.install(request).await {
        return Ok(Report::failed(e.to_string()));
    }
    if let Err(e) = manager.enable(&name).await {
        return Ok(Report::failed(e.to_string()));
    }
    let Some(plugin) = manager.active(&name).await else {
        let status = manager.status().await;
        let waiting = status
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.waiting_for.join(", "))
            .unwrap_or_default();
        return Ok(Report::failed(format!(
            "it waits for {waiting}, which no installed plugin provides; install a provider first (or in the same changeset)"
        )));
    };

    // The test bundle, in a runtime of its own.
    let cases = Arc::new(TestBindings::default());
    let spec = PluginSpec {
        id: format!("{name}-tests"),
        source: suite.tests_js.as_str().into(),
        plugin: json!({ "name": format!("{name}-tests") }),
        settings: json!({}),
        limits: RuntimeLimits::default(),
        bindings: cases.clone(),
        modules: vec![
            ("@loom/plugin-test".into(), TEST_RUNTIME.into()),
            ("@loom/plugin-test/runner".into(), TEST_RUNNER.into()),
        ],
    };
    let tests = host.pool(
        spec,
        PoolConfig {
            interactive: 1,
            ..PoolConfig::default()
        },
    );
    if let Err(e) = tests.activate().await {
        return Ok(Report::failed(format!("the test bundle didn't load: {e}")));
    }

    let jobs = Arc::new(PluginJobs::new(
        manager.registry().clone(),
        hooks.clone(),
        base.clone(),
    ));
    let clock = Arc::new(TestClock::at(chrono::Utc::now()));
    let mut scheduler = Scheduler::new(Arc::new(pool.clone())).with_clock(clock.clone());
    scheduler.add_source(jobs.clone());
    let worker = Worker::new(Arc::new(pool.clone()), registry.clone(), "default")
        .with_hooks(hooks.clone(), Default::default())
        .with_external(jobs.clone());
    let t = Harness {
        pool: pool.clone(),
        registry: registry.clone(),
        plugin: plugin.clone(),
        manager: &manager,
        hooks: hooks.clone(),
        jobs,
        scheduler,
        worker,
        clock,
        key,
        mocks,
        tables: metas.iter().map(|m| m.name.clone()).collect(),
    };

    let mut outcomes = Vec::new();
    let list = cases
        .cases
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    for (i, (test, handler)) in list.into_iter().enumerate() {
        if i > 0 {
            t.reset().await.map_err(|e| e.to_string())?;
        }
        if let Some(r) = &plugin.recorder {
            r.take_calls();
        }
        let started = Instant::now();
        let out = t.run_case(&tests, handler).await;
        outcomes.push(Outcome {
            name: test,
            passed: out.is_ok(),
            message: out.err(),
            duration_ms: started.elapsed().as_millis() as u64,
        });
    }
    tests.close();

    let ran = plugin
        .recorder
        .as_ref()
        .map(|r| r.handlers_run())
        .unwrap_or_default();
    let (mut covered, mut not_covered) = (Vec::new(), Vec::new());
    for reg in plugin
        .registrations
        .iter()
        // Nothing to run: they are seen in the desk, not called.
        .filter(|r| {
            !matches!(
                r.kind,
                Kind::Cleanup | Kind::Page | Kind::Widget | Kind::Slot | Kind::FieldType
            )
        })
    {
        let label = format!("{} {}", reg.kind.as_str(), reg.key);
        let ids: Vec<u32> = match reg.kind {
            Kind::Service => reg.detail["methods"]
                .as_object()
                .map(|m| {
                    m.values()
                        .filter_map(|v| v.as_u64())
                        .map(|v| v as u32)
                        .collect()
                })
                .unwrap_or_default(),
            _ => reg.handler.into_iter().collect(),
        };
        match ids.iter().any(|id| ran.contains(id)) {
            true => covered.push(label),
            false => not_covered.push(label),
        }
    }
    let _ = manager.disable(&name, Default::default()).await;
    Ok(Report {
        tests: outcomes,
        covered,
        not_covered,
        error: None,
    })
}

/// Collects `ctx.test.case(name, fn)` from the runner's setup.
#[derive(Default)]
struct TestBindings {
    cases: Mutex<Vec<(String, u32)>>,
}

impl Bindings for TestBindings {
    fn sync_methods(&self) -> Vec<String> {
        vec!["test.case".into()]
    }

    fn call(&self, r: &HostRequest, in_setup: bool) -> Result<Value, HostError> {
        match (r.service.as_str(), r.method.as_str(), in_setup) {
            ("test", "case", true) => Ok(Value::Null),
            (s, m, _) => Err(HostError::new(
                "NotFound",
                format!("{s}.{m} is not available in tests"),
            )),
        }
    }

    fn finish(&self, calls: &[HostRequest]) -> Result<(), String> {
        let mut cases = self.cases.lock().unwrap_or_else(|e| e.into_inner());
        if cases.is_empty() {
            *cases = calls
                .iter()
                .filter(|c| c.method == "case")
                .filter_map(|c| {
                    Some((
                        c.args[0].as_str()?.to_string(),
                        c.args[1]["$handler"].as_u64()? as u32,
                    ))
                })
                .collect();
        }
        Ok(())
    }
}

struct Harness<'a> {
    pool: PgPool,
    registry: Arc<DocTypeRegistry>,
    plugin: Arc<ActivePlugin>,
    manager: &'a PluginManager,
    hooks: Arc<CompositeHookRunner>,
    jobs: Arc<PluginJobs>,
    scheduler: Scheduler,
    worker: Worker,
    clock: Arc<TestClock>,
    key: Arc<SecretKey>,
    mocks: Arc<crate::outbound::Mocks>,
    /// DocType tables, emptied between tests.
    tables: Vec<String>,
}

impl Harness<'_> {
    async fn run_case(&self, tests: &crate::pool::PluginPool, handler: u32) -> Result<(), String> {
        let mut running = tests
            .start(
                Lane::Interactive,
                Invocation::new(handler, vec![], TEST_LIMITS),
            )
            .await
            .map_err(|e| e.to_string())?;
        loop {
            match running.next().await {
                Event::Call(call) => {
                    let out = Box::pin(self.serve(&call.request)).await;
                    let _ = call.reply.send(out);
                }
                Event::Done(Ok(_)) => return Ok(()),
                Event::Done(Err(PluginError::Thrown { message, .. })) => return Err(message),
                Event::Done(Err(e)) => return Err(e.to_string()),
            }
        }
    }

    /// Each test starts from empty tables, no secrets, no jobs.
    async fn reset(&self) -> sqlx::Result<()> {
        let mut tables: Vec<String> = self
            .tables
            .iter()
            .map(|t| loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name(t)))
            .collect();
        for system in [
            "__plugin_kv",
            "__plugin_secret",
            "__job_queue",
            "__outbox",
            "__plugin_log",
            "__scheduler_run",
            "__email_queue",
            "__notification",
            "__plugin_usage",
            "__user",
        ] {
            tables.push(format!("\"{system}\""));
        }
        sqlx::query(&format!("TRUNCATE {}", tables.join(", ")))
            .execute(&self.pool)
            .await?;
        self.mocks.clear();
        Ok(())
    }

    /// The context a test's `t.as(user, roles)` stands for. A person other
    /// than Administrator is also stored, so jobs acting for them find
    /// their roles.
    async fn person(&self, who: &Value) -> RequestContext {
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

    async fn serve(&self, r: &HostRequest) -> Result<Value, HostError> {
        if r.service != "t" {
            return Err(HostError::new(
                "NotFound",
                format!(
                    "ctx.{}.{} is not available in tests; use t",
                    r.service, r.method
                ),
            ));
        }
        let arg = |i: usize| r.args.get(i).cloned().unwrap_or(Value::Null);
        let text = |i: usize| arg(i).as_str().map(String::from).unwrap_or_default();
        let meta = |name: String| async move {
            self.registry.get_meta(&name).await.map_err(|_| {
                HostError::new(
                    "NotFound",
                    format!("DocType {name} doesn't exist in the test site"),
                )
            })
        };
        let plugin = self.plugin.name();
        match r.method.as_str() {
            "insert" => {
                let ctx = self.person(&arg(0)).await;
                let mut doc = arg(1);
                let meta = meta(doc["doctype"].as_str().unwrap_or_default().to_string()).await?;
                controller::insert(&ctx, &meta, &mut doc, self.hooks.as_ref())
                    .await
                    .map_err(error)
            }
            "list" => {
                let meta = meta(text(0)).await?;
                let opts = arg(1);
                let admin = RequestContext::system(self.pool.clone(), self.registry.clone());
                let args = ListArgs {
                    filters: opts.get("filters"),
                    fields: None,
                    order_by: None,
                    limit: Some(opts["limit"].as_u64().unwrap_or(100) as u32),
                    offset: None,
                    search: None,
                };
                controller::get_list(&admin, &meta, &args)
                    .await
                    .map(Value::Array)
                    .map_err(error)
            }
            "fire" => {
                let ctx = self.person(&arg(0)).await;
                let doctype = text(1);
                let event = hook_event(&text(2))?;
                let mut doc = arg(3);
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
                    .run_hook(event, &doctype, &mut doc, &ctx, &mut tx)
                    .await;
                let _ = tx.rollback().await;
                out.map(|()| doc).map_err(error)
            }
            "request" => self.request(&arg(0), &text(1), &text(2), &arg(3)).await,
            "runJob" => {
                let name = text(0);
                let handler = self.manager.registry().job(plugin, &name).ok_or_else(|| {
                    HostError::new("NotFound", format!("no ctx.queue.handle(\"{name}\")"))
                })?;
                let ctx = serve::service_user(
                    &RequestContext::system(self.pool.clone(), self.registry.clone()),
                    &self.plugin,
                );
                let env = CallEnv::new(
                    ctx,
                    self.hooks.as_ref(),
                    Phase::Free,
                    self.plugin.clone(),
                    self.manager.registry(),
                );
                let args = vec![arg(1), json!({ "jobId": 0, "attempt": 1 })];
                let inv = Invocation::new(handler.id, args, Phase::Free.limits(Lane::Background));
                serve::invoke(&mut Conn::Pool(&self.pool), &env, Lane::Background, inv)
                    .await
                    .map(|_| Value::Null)
                    .map_err(|e| HostError::new("JobFailed", e.to_string()))
            }
            "advance" => self.advance(&text(0)).await.map(|n| json!(n)),
            "secrets" => {
                for (name, value) in arg(0).as_object().cloned().unwrap_or_default() {
                    let value = value
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| value.to_string());
                    crate::secrets::set(&self.pool, &self.key, plugin, &name, &value)
                        .await
                        .map_err(|e| HostError::new("Error", e.to_string()))?;
                }
                Ok(Value::Null)
            }
            "callTool" => {
                let ctx = self.person(&arg(0)).await;
                let name = text(1);
                let full = match name.contains("__") {
                    true => name,
                    false => format!("{}__{name}", self.plugin.manifest.namespace()),
                };
                let tools = crate::tools::PluginTools::new(
                    self.manager.registry().clone(),
                    self.hooks.clone(),
                );
                match loom_core::ai::ToolSource::call(&tools, &ctx, &full, arg(2)).await {
                    None => Err(HostError::new("NotFound", format!("no tool {full}"))),
                    Some(Ok(v)) => Ok(v),
                    Some(Err(e)) => Err(HostError::new(
                        match e.code.as_str() {
                            "permission" => "PermissionDenied",
                            "invalid_input" | "validation" => "ValidationError",
                            _ => "ToolError",
                        },
                        e.message,
                    )),
                }
            }
            "callService" => {
                // As another plugin would: the provider's own grant, as this person.
                let ctx = self.person(&arg(0)).await;
                let key = text(1);
                if self.manager.registry().provider_of(&key).as_deref() != Some(plugin) {
                    return Err(HostError::new(
                        "NotFound",
                        format!("this plugin doesn't provide {key}"),
                    ));
                }
                let env = CallEnv::new(
                    ctx,
                    self.hooks.as_ref(),
                    Phase::Free,
                    self.plugin.clone(),
                    self.manager.registry(),
                );
                let args = arg(3).as_array().cloned().unwrap_or_default();
                serve::run_service(
                    &mut Conn::Pool(&self.pool),
                    &env,
                    &key,
                    &text(2),
                    &args,
                    None,
                )
                .await
            }
            "emails" => {
                type Row = (
                    Value,
                    String,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                );
                let rows: Vec<Row> = sqlx::query_as(
                    "SELECT recipients, subject, text_body, html_body, reply_to FROM \"__email_queue\" \
                     WHERE plugin = $1 ORDER BY id",
                )
                .bind(plugin)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| HostError::new("Error", e.to_string()))?;
                Ok(rows
                    .into_iter()
                    .map(|(r, subject, text, html, reply_to)| {
                        json!({ "to": r["to"], "cc": r["cc"], "bcc": r["bcc"], "subject": subject,
                                "text": text, "html": html, "replyTo": reply_to })
                    })
                    .collect())
            }
            "notifications" => {
                type Row = (String, String, String, Option<String>);
                let rows: Vec<Row> = sqlx::query_as(
                    "SELECT user_email, subject, message, link FROM \"__notification\" ORDER BY id",
                )
                .fetch_all(&self.pool)
                .await
                .map_err(|e| HostError::new("Error", e.to_string()))?;
                Ok(rows
                    .into_iter()
                    .map(|(to, title, body, link)| json!({ "to": to, "title": title, "body": body, "link": link }))
                    .collect())
            }
            "mockHttp" => {
                let list = match arg(1) {
                    Value::Array(items) => items,
                    one => vec![one],
                };
                let responses = list.into_iter().map(mock_response).collect();
                self.mocks.set(&text(0), responses);
                Ok(Value::Null)
            }
            "httpRequests" => Ok(self
                .mocks
                .seen()
                .into_iter()
                .map(|r| {
                    let headers: Map<String, Value> =
                        r.headers.into_iter().map(|(k, v)| (k, json!(v))).collect();
                    json!({
                        "method": r.method,
                        "url": r.url.as_str(),
                        "headers": headers,
                        "body": String::from_utf8_lossy(&r.body),
                    })
                })
                .collect()),
            "registrations" => Ok(self
                .plugin
                .registrations
                .iter()
                .map(|r| json!({ "kind": r.kind.as_str(), "key": r.key }))
                .collect()),
            "calls" => Ok(self
                .plugin
                .recorder
                .as_ref()
                .map(|r| r.calls())
                .unwrap_or_default()
                .into_iter()
                .map(|(service, method)| json!({ "service": service, "method": method }))
                .collect()),
            m => Err(HostError::new("NotFound", format!("t.{m} doesn't exist"))),
        }
    }

    async fn request(
        &self,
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
        let namespace = self.plugin.manifest.namespace();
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
            Some(p) => serve::acting_for(p, &self.plugin),
            None => serve::service_user(
                &RequestContext::system(self.pool.clone(), self.registry.clone()),
                &self.plugin,
            ),
        };
        let env = CallEnv::new(
            ctx,
            self.hooks.as_ref(),
            Phase::Free,
            self.plugin.clone(),
            self.manager.registry(),
        );
        let inv = Invocation::new(
            route.handler.id,
            vec![req],
            Phase::Free.limits(Lane::Interactive),
        );
        let out =
            match serve::invoke(&mut Conn::Pool(&self.pool), &env, Lane::Interactive, inv).await {
                Ok(v) => crate::http::response(v),
                Err(e) => crate::http::response(
                    json!({ "status": 500, "body": { "error": e.to_string() } }),
                ),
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
    async fn advance(&self, duration: &str) -> Result<usize, HostError> {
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
}

/// `{ status, headers, body }` from a test, as a mock response.
fn mock_response(r: Value) -> crate::outbound::Response {
    let body = match &r["body"] {
        Value::Null => Vec::new(),
        Value::String(s) => s.clone().into_bytes(),
        other => other.to_string().into_bytes(),
    };
    let mut headers: Vec<(String, String)> = r["headers"]
        .as_object()
        .map(|h| {
            h.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default();
    let json_body = !r["body"].is_string() && !r["body"].is_null();
    if json_body
        && !headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
    {
        headers.push(("content-type".into(), "application/json".into()));
    }
    crate::outbound::Response {
        status: r["status"].as_u64().unwrap_or(200) as u16,
        headers,
        body,
    }
}

fn parse_duration(text: &str) -> Result<chrono::Duration, HostError> {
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

fn hook_event(name: &str) -> Result<HookEvent, HostError> {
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

/// A test sees the real message, internal errors included.
fn error(e: LoomError) -> HostError {
    match e {
        LoomError::Database(_) | LoomError::Internal(_) => HostError::new("Error", e.to_string()),
        other => serve::host_error(other),
    }
}
