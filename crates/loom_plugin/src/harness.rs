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
use loom_core::doctype::controller;
use loom_core::doctype::crud::ListArgs;
use loom_core::doctype::meta::Meta;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::error::{HostError, PluginError};
use crate::limits::{InvocationLimits, RuntimeLimits};
use crate::manager::InstallRequest;
use crate::manifest::ValidManifest;
use crate::pool::{Event, Invocation, Lane, PoolConfig};
use crate::registry::{ActivePlugin, Kind};
use crate::runtime::{Bindings, HostRequest, PluginSpec};
use crate::sandbox::{error, Sandbox};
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

    pub fn failed(error: String) -> Self {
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
    let mut metas = suite.site_doctypes.clone();
    let own: Vec<&Meta> = suite
        .doctypes
        .iter()
        .chain(suite.providers.iter().flat_map(|p| &p.doctypes))
        .collect();
    metas.retain(|m| !own.iter().any(|o| o.name == m.name));
    metas.extend(own.into_iter().cloned());
    let mocks = Arc::new(crate::outbound::Mocks::default());
    let sandbox = Sandbox::create(site, "loom_plugin_test", metas, None, mocks).await?;
    let out = run_in(&sandbox, suite).await;
    sandbox.destroy().await;
    out
}

async fn run_in(sb: &Sandbox, suite: Suite) -> Result<Report, String> {
    let manager = &sb.manager;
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
    let tests = sb.host.pool(
        spec,
        PoolConfig {
            interactive: 1,
            ..PoolConfig::default()
        },
    );
    if let Err(e) = tests.activate().await {
        return Ok(Report::failed(format!("the test bundle didn't load: {e}")));
    }

    let t = Harness {
        sb,
        plugin: Mutex::new(plugin.clone()),
        seen: Mutex::new(vec![plugin.clone()]),
        settings_changed: std::sync::atomic::AtomicBool::new(false),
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
        if let Some(r) = &t.plugin().recorder {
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

    // t.settings runs setup again, so a test run may have seen several
    // instances of the plugin: a registration is covered if any instance
    // ran it.
    let mut registered: Vec<String> = Vec::new();
    let mut covered: Vec<String> = Vec::new();
    for instance in t.seen.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let ran = instance
            .recorder
            .as_ref()
            .map(|r| r.handlers_run())
            .unwrap_or_default();
        for reg in instance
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
            if !registered.contains(&label) {
                registered.push(label.clone());
            }
            if ids.iter().any(|id| ran.contains(id)) && !covered.contains(&label) {
                covered.push(label);
            }
        }
    }
    let not_covered: Vec<String> = registered
        .into_iter()
        .filter(|l| !covered.contains(l))
        .collect();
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
    sb: &'a Sandbox,
    /// The running instance; `t.settings` replaces it.
    plugin: Mutex<Arc<ActivePlugin>>,
    /// Every instance this run had, for coverage.
    seen: Mutex<Vec<Arc<ActivePlugin>>>,
    settings_changed: std::sync::atomic::AtomicBool,
}

impl Harness<'_> {
    fn plugin(&self) -> Arc<ActivePlugin> {
        self.plugin
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Run the plugin's setup again with `settings`, as saving them in the
    /// desk does.
    async fn set_settings(&self, settings: Value) -> Result<(), HostError> {
        let name = self.plugin().name().to_string();
        self.sb
            .manager
            .set_settings(&name, settings)
            .await
            .map_err(|e| HostError::new("Error", e.to_string()))?;
        let Some(active) = self.sb.manager.active(&name).await else {
            let status = self.sb.manager.status().await;
            let why = status
                .into_iter()
                .find(|s| s.name == name)
                .and_then(|s| s.error)
                .unwrap_or_else(|| "it didn't start".into());
            return Err(HostError::new(
                "Error",
                format!("setup failed with these settings: {why}"),
            ));
        };
        *self.plugin.lock().unwrap_or_else(|e| e.into_inner()) = active.clone();
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(active);
        Ok(())
    }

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
            .sb
            .table_names()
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
            .execute(&self.sb.pool)
            .await?;
        self.sb.mocks.clear();
        self.sb.llm.clear();
        if self
            .settings_changed
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            // Back to no settings for the next test.
            if let Err(e) = self.set_settings(json!({})).await {
                return Err(sqlx::Error::Protocol(e.message));
            }
        }
        Ok(())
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
            self.sb.registry.get_meta(&name).await.map_err(|_| {
                HostError::new(
                    "NotFound",
                    format!("DocType {name} doesn't exist in the test site"),
                )
            })
        };
        let current = self.plugin();
        let plugin = current.name();
        match r.method.as_str() {
            "settings" => {
                if !arg(0).is_object() {
                    return Err(HostError::new(
                        "ValidationError",
                        "settings must be an object",
                    ));
                }
                self.settings_changed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                self.set_settings(arg(0)).await.map(|_| Value::Null)
            }
            "insert" => {
                let ctx = self.sb.person(&arg(0)).await;
                let mut doc = arg(1);
                let meta = meta(doc["doctype"].as_str().unwrap_or_default().to_string()).await?;
                controller::insert(&ctx, &meta, &mut doc, self.sb.hooks.as_ref())
                    .await
                    .map_err(error)
            }
            "list" => {
                let meta = meta(text(0)).await?;
                let opts = arg(1);
                let admin = RequestContext::system(self.sb.pool.clone(), self.sb.registry.clone());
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
            "fire" => self.sb.fire(&arg(0), &text(1), &text(2), arg(3)).await,
            "request" => {
                self.sb
                    .request(&current, &arg(0), &text(1), &text(2), &arg(3))
                    .await
            }
            "runJob" => self
                .sb
                .run_job(&current, &text(0), arg(1))
                .await
                .map(|_| Value::Null),
            "advance" => self.sb.advance(&text(0)).await.map(|n| json!(n)),
            "secrets" => {
                for (name, value) in arg(0).as_object().cloned().unwrap_or_default() {
                    let value = value
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| value.to_string());
                    crate::secrets::set(&self.sb.pool, &self.sb.key, plugin, &name, &value)
                        .await
                        .map_err(|e| HostError::new("Error", e.to_string()))?;
                }
                Ok(Value::Null)
            }
            "callTool" => {
                let ctx = self.sb.person(&arg(0)).await;
                let name = text(1);
                let full = match name.contains("__") {
                    true => name,
                    false => format!("{}__{name}", current.manifest.namespace()),
                };
                let tools = crate::tools::PluginTools::new(
                    self.sb.manager.registry().clone(),
                    self.sb.hooks.clone(),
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
                let ctx = self.sb.person(&arg(0)).await;
                let key = text(1);
                if self.sb.manager.registry().provider_of(&key).as_deref() != Some(plugin) {
                    return Err(HostError::new(
                        "NotFound",
                        format!("this plugin doesn't provide {key}"),
                    ));
                }
                let env = CallEnv::new(
                    ctx,
                    self.sb.hooks.as_ref(),
                    Phase::Free,
                    current.clone(),
                    self.sb.manager.registry(),
                );
                let args = arg(3).as_array().cloned().unwrap_or_default();
                serve::run_service(
                    &mut Conn::Pool(&self.sb.pool),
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
                .fetch_all(&self.sb.pool)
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
                .fetch_all(&self.sb.pool)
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
                self.sb.mocks.set(&text(0), responses);
                Ok(Value::Null)
            }
            "mockLlm" => {
                let list = match arg(0) {
                    Value::Array(items) => items,
                    one => vec![one],
                };
                self.sb.llm.set(list);
                Ok(Value::Null)
            }
            "llmRequests" => Ok(Value::Array(self.sb.llm.seen())),
            // To sign a test's webhook bodies the way the sender would.
            "hmacSha256" => crate::helpers::call("crypto", "hmacSha256", &r.args)
                .unwrap_or_else(|| Err(HostError::new("NotFound", "no hmacSha256"))),
            "httpRequests" => Ok(self
                .sb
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
            "registrations" => Ok(current
                .registrations
                .iter()
                .map(|r| json!({ "kind": r.kind.as_str(), "key": r.key }))
                .collect()),
            "calls" => Ok(current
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
