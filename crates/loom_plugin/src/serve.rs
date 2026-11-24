//! Serving a plugin invocation's host calls on the caller's connection:
//! the policy check (phase, declared services, approved permissions) and
//! the core services `docs`, `queue`, `kv` and `log`, plus calls into
//! another plugin's service.

use std::sync::{Arc, Mutex};

use loom_core::context::RequestContext;
use loom_core::doctype::controller::{self, HookRunner};
use loom_core::doctype::crud::ListArgs;
use loom_core::error::LoomError;
use loom_core::perms::{check_grant, DocAction};
use loom_queue::queue::{self as jobs, EnqueueOptions};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};

use crate::error::{HostError, PluginError};
use crate::limits::InvocationLimits;
use crate::manifest::CORE_SERVICES;
use crate::permission::Permission;
use crate::pool::{Event, Invocation, Lane};
use crate::registry::{ActivePlugin, Provider, Registry};
use crate::runtime::HostRequest;

/// Sandboxed code nested deeper than this is refused; the same limit as
/// Rhai scripts, and it counts both.
pub const MAX_DEPTH: u32 = 8;

const KV_VALUE_BYTES: usize = 64 * 1024;
/// The most of a log line and of its fields that's kept.
const LOG_MESSAGE_BYTES: usize = 8 * 1024;
const LOG_FIELDS_BYTES: usize = 16 * 1024;

/// `text` cut to at most `max` bytes (on a character boundary), marked.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max - " [cut]".len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} [cut]", &text[..end])
}
const KV_KEYS: i64 = 10_000;
const LOG_LINES: i64 = 10_000;
const LIST_LIMIT: u64 = 500;

/// Services that reach outside Loom. They are refused while a document's
/// transaction is open, because slow calls must not hold its row locks.
const OUTSIDE: &[&str] = &["http", "llm", "email", "notify", "realtime"];

/// Core services a plugin may use without listing them in `requires`.
const ALWAYS: &[&str] = &["log"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Inside the document's transaction: `before_*`, `validate`,
    /// `after_save`, `on_submit`, `on_cancel`, migrations.
    InTransaction,
    Free,
}

impl Phase {
    pub fn limits(self, lane: Lane) -> InvocationLimits {
        match (self, lane) {
            (Phase::InTransaction, _) => InvocationLimits::IN_TRANSACTION,
            (Phase::Free, Lane::Interactive) => InvocationLimits::INTERACTIVE,
            (Phase::Free, Lane::Background) => InvocationLimits::BACKGROUND,
        }
    }
}

/// Where `docs` and `kv` calls run.
pub enum Conn<'c> {
    /// The document's transaction: writes join it and roll back with it.
    Tx(&'c mut PgConnection),
    /// No transaction is open (a route, a job): each call commits on its
    /// own.
    Pool(&'c PgPool),
}

/// Everything needed to serve one plugin's calls.
pub struct CallEnv<'a> {
    /// Who the plugin acts as; see [`acting_for`] and [`service_user`].
    pub ctx: RequestContext,
    pub hooks: &'a dyn HookRunner,
    pub phase: Phase,
    pub plugin: Arc<ActivePlugin>,
    pub registry: &'a Registry,
    /// Secret values fetched in this invocation: scrubbed from its log
    /// lines and error text.
    secrets_seen: Arc<Mutex<Vec<String>>>,
    /// Started by a request anyone could send (a public route). Its
    /// failures are counted and shown but don't trip the circuit breaker:
    /// otherwise anyone could disable a plugin with malformed requests.
    anonymous: bool,
}

impl<'a> CallEnv<'a> {
    pub fn new(
        ctx: RequestContext,
        hooks: &'a dyn HookRunner,
        phase: Phase,
        plugin: Arc<ActivePlugin>,
        registry: &'a Registry,
    ) -> Self {
        Self {
            ctx,
            hooks,
            phase,
            plugin,
            registry,
            secrets_seen: Arc::default(),
            anonymous: false,
        }
    }

    /// For an invocation a request from anyone started (see `anonymous`).
    pub fn anonymous(mut self) -> Self {
        self.anonymous = true;
        self
    }

    fn scrub(&self, text: &str) -> String {
        let seen = self.secrets_seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.iter()
            .filter(|s| s.len() >= 4)
            .fold(text.to_string(), |t, s| t.replace(s.as_str(), "●●●●"))
    }
}

/// The context for a plugin acting on `person`'s behalf: their user and
/// roles, narrowed by the plugin's grant. When `person` is itself a
/// plugin's service user, so is this.
pub fn acting_for(person: &RequestContext, plugin: &ActivePlugin) -> RequestContext {
    let mut ctx = person.clone();
    let mut grant = plugin.grant.clone();
    grant.service_user = person.is_service_user();
    ctx.plugin = Some(Arc::new(grant));
    ctx
}

/// The context for a plugin with no person behind the call (a public
/// route, a job, a schedule): its own service user, `plugin:<name>`, with
/// its grant and nothing else.
pub fn service_user(base: &RequestContext, plugin: &ActivePlugin) -> RequestContext {
    let mut ctx = base.clone();
    ctx.user = format!("plugin:{}", plugin.name());
    ctx.roles = Vec::new();
    ctx.flags.clear();
    let mut grant = plugin.grant.clone();
    grant.service_user = true;
    ctx.plugin = Some(Arc::new(grant));
    ctx
}

/// Run one invocation of `env.plugin`, serving its calls on `conn`.
pub async fn invoke(
    conn: &mut Conn<'_>,
    env: &CallEnv<'_>,
    lane: Lane,
    mut inv: Invocation,
) -> Result<Value, PluginError> {
    if env.ctx.script_depth >= MAX_DEPTH {
        return Err(PluginError::Thrown {
            name: "LimitExceeded".into(),
            message: format!("scripts and plugins are nested more than {MAX_DEPTH} levels deep"),
            stack: None,
        });
    }
    // Already inside this plugin's own invocation (its hook saved a
    // document that fires its hook again): don't wait for the pool the
    // outer invocation may be holding.
    let running_flag = format!("plugin_running:{}", env.plugin.name());
    inv.reentrant |= env.ctx.flags.get(&running_flag).copied().unwrap_or(false);
    if let Some(r) = &env.plugin.recorder {
        r.handler(inv.handler);
    }
    env.plugin
        .usage
        .invocations
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut running = env.plugin.pool.start(lane, inv).await?;

    let mut ctx = env.ctx.clone();
    ctx.script_depth += 1;
    ctx.flags.insert(running_flag, true);
    let mut nested = CallEnv::new(ctx, env.hooks, env.phase, env.plugin.clone(), env.registry);
    nested.anonymous = env.anonymous;
    loop {
        match running.next().await {
            Event::Call(call) => {
                if let Some(r) = &nested.plugin.recorder {
                    r.call(&call.request.service, &call.request.method);
                }
                nested
                    .plugin
                    .usage
                    .host_calls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let serving = Box::pin(serve(conn, &nested, &call.request));
                let out = tokio::time::timeout_at(running.deadline(), serving)
                    .await
                    .unwrap_or_else(|_| {
                        Err(HostError::new("Timeout", "the invocation ran out of time"))
                    });
                if let Some(r) = &nested.plugin.recorder {
                    r.traced(
                        &call.request.service,
                        &call.request.method,
                        &call.request.args,
                        &out,
                    );
                }
                if let Err(e) = &out {
                    if e.name == "PermissionDenied" {
                        failed(
                            &nested,
                            format!(
                                "{}.{}: {}",
                                call.request.service, call.request.method, e.message
                            ),
                        );
                    }
                }
                let _ = call.reply.send(out);
            }
            Event::Done(out) => {
                if let Err(e) = &out {
                    if !matches!(e, PluginError::Busy { .. } | PluginError::Closed) {
                        failed(&nested, nested.scrub(&e.to_string()));
                    }
                }
                return out.map_err(|e| match e {
                    PluginError::Thrown {
                        name,
                        message,
                        stack,
                    } => PluginError::Thrown {
                        name,
                        message: nested.scrub(&message),
                        stack: stack.map(|s| nested.scrub(&s)),
                    },
                    other => other,
                });
            }
        }
    }
}

/// Count a failure towards the plugin's circuit breaker; the first time it
/// trips, disable the plugin everywhere (in the background: this may be
/// inside a transaction that is about to roll back).
fn failed(env: &CallEnv<'_>, error: String) {
    let plugin = &env.plugin;
    plugin
        .usage
        .errors
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if env.anonymous {
        tracing::warn!(plugin = %plugin.name(), "a public request failed: {}", error);
        return;
    }
    if let Some(errors) = plugin.breaker.record(&error) {
        let (pool, name, config) = (
            env.ctx.pool().clone(),
            plugin.name().to_string(),
            plugin.breaker.config(),
        );
        tokio::spawn(async move {
            if let Err(e) = crate::breaker::trip(&pool, &name, config, errors).await {
                tracing::error!(plugin = %name, "the circuit breaker could not disable it: {}", e);
            }
        });
    }
}

/// Run `$body` on the transaction, or in a transaction of its own that
/// commits if it succeeds.
/// Run `$body` on the transaction if one is open, or on a pooled
/// connection with no transaction of its own (for reads: BEGIN and COMMIT
/// would be two more round trips for nothing).
macro_rules! read_on_conn {
    ($conn:expr, |$c:ident| $body:expr) => {
        match $conn {
            Conn::Tx(tx) => {
                let $c: &mut PgConnection = &mut **tx;
                $body.await
            }
            Conn::Pool(pool) => {
                let mut pooled = pool.acquire().await.map_err(db_error)?;
                let $c: &mut PgConnection = &mut *pooled;
                $body.await
            }
        }
    };
}

/// Methods that only read, served without a transaction of their own.
const READS: &[(&str, &str)] = &[
    ("docs", "get"),
    ("docs", "list"),
    ("docs", "search"),
    ("docs", "count"),
    ("docs", "exists"),
    ("kv", "get"),
    ("kv", "list"),
];

macro_rules! on_conn {
    ($conn:expr, |$c:ident| $body:expr) => {
        match $conn {
            Conn::Tx(tx) => {
                let $c: &mut PgConnection = &mut **tx;
                $body.await
            }
            Conn::Pool(pool) => {
                let mut tx = pool.begin().await.map_err(db_error)?;
                let out = {
                    let $c: &mut PgConnection = &mut *tx;
                    $body.await
                };
                if out.is_ok() {
                    tx.commit().await.map_err(db_error)?;
                }
                out
            }
        }
    };
}

/// Check and serve one call.
pub async fn serve(
    conn: &mut Conn<'_>,
    env: &CallEnv<'_>,
    req: &HostRequest,
) -> Result<Value, HostError> {
    let service = req.service.as_str();
    if env.phase == Phase::InTransaction && OUTSIDE.contains(&service) {
        return Err(HostError::new(
            "NotAllowedInTransaction",
            format!(
                "ctx.{service}.{} can't be called while the document's transaction is open; enqueue a job or use an after_commit hook",
                req.method
            ),
        ));
    }
    if let Some(key) = service.strip_prefix("svc:") {
        return Box::pin(call_service(conn, env, key, &req.method, &req.args)).await;
    }
    // Only what the v1 API lists exists.
    if crate::api::lookup(service, &req.method).is_none_or(|m| m.kind != crate::api::Kind::Async) {
        return Err(HostError::new(
            "NotFound",
            format!("ctx.{service}.{} does not exist", req.method),
        ));
    }
    let core = CORE_SERVICES.iter().any(|(k, _)| *k == service);
    if core && !ALWAYS.contains(&service) && !env.plugin.manifest.declares(service) {
        return Err(HostError::new(
            "NotDeclared",
            format!("ctx.{service} needs \"{service}@1\" in requires in plugin.json"),
        ));
    }
    let (method, args) = (req.method.as_str(), req.args.as_slice());
    match service {
        "docs" if READS.contains(&(service, method)) => {
            read_on_conn!(conn, |c| docs(c, env, method, args))
        }
        "kv" if READS.contains(&(service, method)) => {
            read_on_conn!(conn, |c| kv(c, env, method, args))
        }
        "docs" => on_conn!(conn, |c| docs(c, env, method, args)),
        "kv" => on_conn!(conn, |c| kv(c, env, method, args)),
        "queue" => queue(conn, env, method, args).await,
        "secrets" => secret(conn, env, method, args).await,
        "llm" if method == "run" => crate::llm::run(conn, env, args).await,
        "email" => crate::notify::email(env, args).await,
        "notify" => crate::notify::send(conn, env, args).await,
        "realtime" => crate::realtime::publish(env, args).await,
        "http" => {
            let a = Args {
                call: "http.fetch".into(),
                args,
            };
            let url = a.text(0, "the URL")?;
            let pool = env.ctx.pool();
            crate::outbound::fetch(
                env.plugin.http.as_ref(),
                &env.plugin.manifest.permissions,
                &url,
                &a.get(1),
                || crate::usage::count_http_call(pool, &env.plugin),
            )
            .await
        }
        "log" => log(env, method, args).await,
        _ => Err(HostError::new(
            "NotFound",
            format!("ctx.{service}.{method} does not exist"),
        )),
    }
}

struct Args<'a> {
    call: String,
    args: &'a [Value],
}

impl Args<'_> {
    fn get(&self, i: usize) -> Value {
        self.args.get(i).cloned().unwrap_or(Value::Null)
    }

    fn text(&self, i: usize, what: &str) -> Result<String, HostError> {
        match self.args.get(i) {
            Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
            _ => Err(HostError::new(
                "TypeError",
                format!("{}: {what} must be a non-empty string", self.call),
            )),
        }
    }
}

async fn docs(
    c: &mut PgConnection,
    env: &CallEnv<'_>,
    method: &str,
    args: &[Value],
) -> Result<Value, HostError> {
    let a = Args {
        call: format!("docs.{method}"),
        args,
    };
    let ctx = &env.ctx;
    let action = match method {
        "get" | "list" | "search" | "count" | "exists" => DocAction::Read,
        "insert" | "update" => DocAction::Write,
        "submit" | "cancel" | "applyWorkflowAction" => DocAction::Submit,
        "delete" => DocAction::Delete,
        _ => {
            return Err(HostError::new(
                "NotFound",
                format!("ctx.docs.{method} does not exist"),
            ))
        }
    };
    let mut doc = a.get(0);
    let doctype = match method {
        "insert" => doc
            .get("doctype")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| {
                HostError::new("TypeError", "docs.insert: the document needs a doctype")
            })?,
        _ => a.text(0, "the DocType")?,
    };
    let meta = ctx.registry.get_meta(&doctype).await.map_err(host_error)?;
    // Before any lookup, so a missing grant never looks like "not found".
    check_grant(ctx, &meta, action).map_err(host_error)?;

    match method {
        "get" => match controller::get_in(c, ctx, &meta, &a.text(1, "the name")?).await {
            Ok(doc) => Ok(doc),
            Err(LoomError::NotFound { .. }) => Ok(Value::Null),
            Err(e) => Err(host_error(e)),
        },
        "list" | "search" => {
            let (search, opts) = match method {
                "search" => (Some(a.text(1, "the search text")?), a.get(2)),
                _ => (None, a.get(1)),
            };
            let fields: Option<Vec<String>> =
                opts.get("fields").and_then(Value::as_array).map(|f| {
                    f.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                });
            let field_refs: Option<Vec<&str>> = fields
                .as_ref()
                .map(|f| f.iter().map(String::as_str).collect());
            let as_u32 = |k: &str| {
                opts.get(k)
                    .and_then(Value::as_u64)
                    .map(|n| n.min(u32::MAX as u64) as u32)
            };
            let list = ListArgs {
                filters: opts.get("filters"),
                fields: field_refs.as_deref(),
                order_by: opts.get("orderBy").and_then(Value::as_str),
                limit: Some(as_u32("limit").unwrap_or(20).min(LIST_LIMIT as u32)),
                offset: as_u32("offset"),
                search: search.as_deref(),
            };
            let docs = controller::get_list_in(c, ctx, &meta, &list)
                .await
                .map_err(host_error)?;
            Ok(Value::Array(docs))
        }
        "count" | "exists" => {
            let filters = match a.get(1) {
                Value::String(name) => json!({ "id": name }),
                Value::Null => json!({}),
                other => other,
            };
            let n = controller::count_in(c, ctx, &meta, Some(&filters))
                .await
                .map_err(host_error)?;
            Ok(match method {
                "count" => json!(n),
                _ => json!(n > 0),
            })
        }
        "insert" => controller::insert_in(c, ctx, &meta, &mut doc, env.hooks)
            .await
            .map_err(host_error),
        "update" => {
            let mut patch = a.get(2);
            if !patch.is_object() {
                return Err(HostError::new(
                    "TypeError",
                    "docs.update: the changes must be an object",
                ));
            }
            controller::update_in(
                c,
                ctx,
                &meta,
                &a.text(1, "the name")?,
                &mut patch,
                env.hooks,
            )
            .await
            .map_err(host_error)
        }
        _ => {
            let name = a.text(1, "the name")?;
            let out = match method {
                "submit" => controller::submit_in(c, ctx, &meta, &name, env.hooks).await,
                "cancel" => controller::cancel_in(c, ctx, &meta, &name, env.hooks).await,
                "applyWorkflowAction" => {
                    let action = a.text(2, "the action")?;
                    let options = a.get(3);
                    let comment = options.get("comment").and_then(Value::as_str);
                    controller::apply_workflow_action_in(
                        c, ctx, &meta, &name, &action, comment, env.hooks,
                    )
                    .await
                }
                _ => controller::delete_in(c, ctx, &meta, &name, env.hooks)
                    .await
                    .map(|()| Value::Null),
            };
            out.map_err(host_error)
        }
    }
}

async fn queue(
    conn: &mut Conn<'_>,
    env: &CallEnv<'_>,
    method: &str,
    args: &[Value],
) -> Result<Value, HostError> {
    if method != "enqueue" {
        return Err(HostError::new(
            "NotFound",
            format!("ctx.queue.{method} does not exist"),
        ));
    }
    let a = Args {
        call: "queue.enqueue".into(),
        args,
    };
    let plugin = env.plugin.name();
    let name = a.text(0, "the job name")?;
    if env.registry.job(plugin, &name).is_none() {
        return Err(HostError::new(
            "NotFound",
            format!("queue.enqueue: no ctx.queue.handle(\"{name}\") in this plugin"),
        ));
    }
    let opts = a.get(2);
    let delay = opts.get("delay").and_then(Value::as_u64);
    if delay.is_some() && env.phase == Phase::InTransaction {
        return Err(HostError::new(
            "NotAllowedInTransaction",
            "queue.enqueue with a delay can't be called while the document's transaction is open; enqueue without one, or from an after_commit hook",
        ));
    }
    let options = EnqueueOptions {
        delay: delay.map(std::time::Duration::from_secs),
        dedupe_key: opts
            .get("dedupeKey")
            .and_then(Value::as_str)
            .map(String::from),
        max_retries: opts
            .get("retries")
            .and_then(Value::as_u64)
            .map(|n| n.min(10) as i32),
        owner: Some(format!("plugin:{plugin}")),
        ..EnqueueOptions::default()
    };
    let job = format!("plugin:{plugin}/job:{name}");
    let payload = a.get(1);
    let id = match conn {
        Conn::Tx(tx) => jobs::enqueue_in(tx, &job, &payload, options).await,
        Conn::Pool(pool) => jobs::enqueue(pool, &job, &payload, options).await.map(Some),
    }
    .map_err(|e| HostError::new("Error", e.to_string()))?;
    Ok(json!(id))
}

async fn kv(
    c: &mut PgConnection,
    env: &CallEnv<'_>,
    method: &str,
    args: &[Value],
) -> Result<Value, HostError> {
    let a = Args {
        call: format!("kv.{method}"),
        args,
    };
    let plugin = env.plugin.name();
    let key = || -> Result<String, HostError> {
        let key = a.text(0, "the key")?;
        match key.len() <= 200 {
            true => Ok(key),
            false => Err(HostError::new(
                "RangeError",
                "kv keys are at most 200 characters",
            )),
        }
    };
    match method {
        "get" => {
            let value: Option<Value> = sqlx::query_scalar(
                "SELECT value FROM \"__plugin_kv\" WHERE plugin = $1 AND key = $2 \
                 AND (expires_at IS NULL OR expires_at > NOW())",
            )
            .bind(plugin)
            .bind(key()?)
            .fetch_optional(&mut *c)
            .await
            .map_err(db_error)?;
            Ok(value.unwrap_or(Value::Null))
        }
        "set" => {
            let key = key()?;
            let value = a.get(1);
            if value.to_string().len() > KV_VALUE_BYTES {
                return Err(HostError::new(
                    "RangeError",
                    "kv values are at most 64 KB as JSON",
                ));
            }
            let ttl = a.get(2).get("ttl").and_then(Value::as_i64);
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM \"__plugin_kv\" WHERE plugin = $1 AND key <> $2",
            )
            .bind(plugin)
            .bind(&key)
            .fetch_one(&mut *c)
            .await
            .map_err(db_error)?;
            if count >= KV_KEYS {
                return Err(HostError::new(
                    "RangeError",
                    format!("a plugin can keep at most {KV_KEYS} kv keys"),
                ));
            }
            sqlx::query(
                "INSERT INTO \"__plugin_kv\" (plugin, key, value, expires_at) \
                 VALUES ($1, $2, $3, CASE WHEN $4::bigint IS NULL THEN NULL ELSE NOW() + make_interval(secs => $4::bigint) END) \
                 ON CONFLICT (plugin, key) DO UPDATE SET value = EXCLUDED.value, expires_at = EXCLUDED.expires_at, modified = NOW()",
            )
            .bind(plugin)
            .bind(&key)
            .bind(&value)
            .bind(ttl)
            .execute(&mut *c)
            .await
            .map_err(db_error)?;
            Ok(Value::Null)
        }
        "delete" => {
            let done = sqlx::query("DELETE FROM \"__plugin_kv\" WHERE plugin = $1 AND key = $2")
                .bind(plugin)
                .bind(key()?)
                .execute(&mut *c)
                .await
                .map_err(db_error)?;
            Ok(json!(done.rows_affected() > 0))
        }
        "list" => {
            let prefix = match a.get(0) {
                Value::String(p) => p,
                _ => String::new(),
            };
            let limit = a
                .get(1)
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(100)
                .clamp(1, 1000);
            let rows: Vec<(String, Value)> = sqlx::query_as(
                "SELECT key, value FROM \"__plugin_kv\" WHERE plugin = $1 AND starts_with(key, $2) \
                 AND (expires_at IS NULL OR expires_at > NOW()) ORDER BY key LIMIT $3",
            )
            .bind(plugin)
            .bind(&prefix)
            .bind(limit)
            .fetch_all(&mut *c)
            .await
            .map_err(db_error)?;
            Ok(rows
                .into_iter()
                .map(|(key, value)| json!({ "key": key, "value": value }))
                .collect())
        }
        _ => Err(HostError::new(
            "NotFound",
            format!("ctx.kv.{method} does not exist"),
        )),
    }
}

/// Logs go to `tracing` and to `__plugin_log` on their own connection, so
/// a line logged before a rollback is kept.
async fn log(env: &CallEnv<'_>, method: &str, args: &[Value]) -> Result<Value, HostError> {
    let a = Args {
        call: format!("log.{method}"),
        args,
    };
    let plugin = env.plugin.name();
    // Lines are capped, so a plugin can't fill the database with its log.
    let message = cut(
        &env.scrub(&match a.get(0) {
            Value::String(s) => s,
            other => other.to_string(),
        }),
        LOG_MESSAGE_BYTES,
    );
    let fields = match a.get(1) {
        Value::Null => Value::Null,
        f => {
            let text = env.scrub(&f.to_string());
            match text.len() > LOG_FIELDS_BYTES {
                true => {
                    json!({ "cut": format!("{} bytes of fields, more than the {} kept", text.len(), LOG_FIELDS_BYTES) })
                }
                false => serde_json::from_str(&text).unwrap_or(Value::Null),
            }
        }
    };
    match method {
        "debug" => tracing::debug!(plugin, %fields, "{}", message),
        "info" => tracing::info!(plugin, %fields, "{}", message),
        "warn" => tracing::warn!(plugin, %fields, "{}", message),
        "error" => tracing::error!(plugin, %fields, "{}", message),
        _ => {
            return Err(HostError::new(
                "NotFound",
                format!("ctx.log.{method} does not exist"),
            ))
        }
    }
    let pool = env.ctx.pool();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO \"__plugin_log\" (plugin, level, message, fields, user_email) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(plugin)
    .bind(method)
    .bind(&message)
    .bind(&fields)
    .bind(&env.ctx.user)
    .fetch_one(pool)
    .await
    .map_err(db_error)?;
    if id % 100 == 0 {
        sqlx::query(
            "DELETE FROM \"__plugin_log\" WHERE plugin = $1 AND id <= \
             (SELECT id FROM \"__plugin_log\" WHERE plugin = $1 ORDER BY id DESC OFFSET $2 LIMIT 1)",
        )
        .bind(plugin)
        .bind(LOG_LINES)
        .execute(pool)
        .await
        .map_err(db_error)?;
    }
    Ok(Value::Null)
}

/// A call into another plugin's service. It runs in the provider's
/// runtime with the provider's grant, for the same person (or, with no
/// person, as the provider's service user), in the same phase.
async fn call_service(
    conn: &mut Conn<'_>,
    env: &CallEnv<'_>,
    key: &str,
    method: &str,
    args: &[Value],
) -> Result<Value, HostError> {
    let m = &env.plugin.manifest;
    if !m.declares(key) {
        return Err(HostError::new(
            "NotDeclared",
            format!(
                "ctx.use('{key}') needs \"{key}@<major>\" in requires or optional in plugin.json"
            ),
        ));
    }
    let perm = Permission::Service(key.to_string());
    if !m.permissions.contains(&perm) {
        return Err(HostError::not_granted(
            perm.to_string(),
            format!("calling {key} needs \"{perm}\" in permissions in plugin.json"),
        ));
    }
    run_service(conn, env, key, method, args, None).await
}

/// Run `key`'s `method` in its provider's runtime, with the provider's
/// grant, for the same person (or as its service user), in the same phase.
/// The caller's own checks (declared, permitted) are done before this.
pub(crate) async fn run_service(
    conn: &mut Conn<'_>,
    env: &CallEnv<'_>,
    key: &str,
    method: &str,
    args: &[Value],
    limits: Option<InvocationLimits>,
) -> Result<Value, HostError> {
    let Some(entry) = env.registry.service(key) else {
        return Err(HostError::new(
            "ServiceUnavailable",
            format!("no active plugin provides {key}"),
        ));
    };
    let Provider::Plugin {
        plugin: provider,
        methods,
    } = entry.provider
    else {
        return Err(HostError::new(
            "NotFound",
            format!("{key} is a core service; use ctx.{key}"),
        ));
    };
    let Some(&handler) = methods.get(method) else {
        return Err(HostError::new(
            "NotFound",
            format!("{key} has no method {method}"),
        ));
    };

    let service_user = env.ctx.is_service_user();
    let mut ctx = acting_for(&env.ctx, &provider);
    if service_user {
        ctx.user = format!("plugin:{}", provider.name());
    }
    let caller = json!({
        "plugin": env.plugin.name(),
        "user": if service_user { Value::Null } else { json!(env.ctx.user) },
    });
    let inv = Invocation {
        caller,
        ..Invocation::new(
            handler,
            args.to_vec(),
            limits.unwrap_or(env.phase.limits(Lane::Interactive)),
        )
    };
    let mut provider_env = CallEnv::new(ctx, env.hooks, env.phase, provider, env.registry);
    provider_env.anonymous = env.anonymous;
    Box::pin(invoke(conn, &provider_env, Lane::Interactive, inv))
        .await
        .map_err(|e| match e {
            PluginError::Thrown { name, message, .. } => HostError::new(name, message),
            other => HostError::new("ServiceError", format!("{key}.{method}: {other}")),
        })
}

/// `secrets.get(name)`: needs `secret:<name>`. The value is remembered so
/// the rest of the invocation's log and errors never show it.
async fn secret(
    conn: &mut Conn<'_>,
    env: &CallEnv<'_>,
    method: &str,
    args: &[Value],
) -> Result<Value, HostError> {
    if method != "get" {
        return Err(HostError::new(
            "NotFound",
            format!("ctx.secrets.{method} does not exist"),
        ));
    }
    let a = Args {
        call: "secrets.get".into(),
        args,
    };
    let name = a.text(0, "the secret name")?;
    let perm = Permission::Secret(name.clone());
    if !env.plugin.manifest.permissions.contains(&perm) {
        return Err(HostError::not_granted(
            perm.to_string(),
            format!("reading this secret needs \"{perm}\" in permissions in plugin.json"),
        ));
    }
    let Some(key) = env.plugin.secret_key.as_ref() else {
        return Err(HostError::new(
            "SecretsUnavailable",
            "this site has no encryption_key, so it can't store secrets",
        ));
    };
    let plugin = env.plugin.name();
    let value = match conn {
        Conn::Tx(tx) => crate::secrets::get(tx, key, plugin, &name).await,
        Conn::Pool(pool) => {
            let mut c = pool.acquire().await.map_err(db_error)?;
            crate::secrets::get(&mut c, key, plugin, &name).await
        }
    }
    .map_err(|e| HostError::new("SecretError", e))?;
    if let Some(v) = &value {
        env.secrets_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(v.clone());
    }
    Ok(json!(value))
}

/// What plugin code sees for a failed core call.
pub fn host_error(e: LoomError) -> HostError {
    match e {
        LoomError::NotGranted { ref permission, .. } => {
            HostError::not_granted(permission.clone(), e.to_string())
        }
        LoomError::PermissionDenied(m) => HostError::new("PermissionDenied", m),
        LoomError::Validation(m) => HostError::new("ValidationError", m),
        LoomError::NotFound { .. } => HostError::new("NotFound", e.to_string()),
        LoomError::DuplicateEntry(m) => HostError::new("DuplicateEntry", m),
        LoomError::LinkValidation { .. } => HostError::new("ValidationError", e.to_string()),
        LoomError::Script(m) | LoomError::Plugin(m) => HostError::new("ScriptError", m),
        other => {
            // Database and internal errors can carry SQL; keep them in the
            // server log.
            tracing::error!("plugin call failed: {}", other);
            HostError::new("Error", "the call failed; see the server log")
        }
    }
}

fn db_error(e: sqlx::Error) -> HostError {
    host_error(LoomError::Database(e))
}
