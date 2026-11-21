//! Running Rhai scripts without blocking the async runtime, with every
//! database call joining the caller's transaction.
//!
//! A script is synchronous; the database is async and the transaction is
//! owned by the async caller. So the script runs on Tokio's blocking pool,
//! and each `loom_db_*` call it makes is sent over a channel as a
//! [`DbRequest`]. The async side ([`run_with_db`]) serves those requests on
//! the caller's connection — usually the document operation's transaction —
//! and sends the result back. The script's thread waits for the reply; no
//! runtime worker ever does.
//!
//! ```text
//!  async caller (owns &mut PgConnection)          blocking thread
//!  ─────────────────────────────────────          ───────────────
//!  run_with_db ──spawn_blocking──────────────────▶ engine.call_fn(...)
//!      │                                              │ loom_db_insert(doc)
//!      │◀──────────── DbCall { req, reply } ──────────┤ (waits on reply)
//!   serve(req, &mut conn).await                       │
//!      │──────────── Ok(value) ─────────────────────▶│
//!      │◀──────────── JoinHandle completes ───────────┘
//! ```

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rhai::{Dynamic, Engine, EvalAltResult};
use serde_json::Value;
use sqlx::PgConnection;
use tokio::sync::{mpsc, oneshot};

use crate::context::RequestContext;
use crate::doctype::controller::HookRunner;
use crate::error::{LoomError, LoomResult};
use crate::script::convert::CurrencyMap;

/// Where a script's source came from, which decides what it may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptTrust {
    /// Loaded from an app's files on disk: version controlled and deployed
    /// by a developer. May elevate with `ignore_permissions` and, when the
    /// site allows it, use `loom_db_sql`.
    App,
    /// Stored in the database (Customize Form, or proposed by the AI
    /// assistant). Always runs with the calling user's permissions.
    Site,
}

/// Resource limits for one script run.
#[derive(Debug, Clone, Copy)]
pub struct ScriptLimits {
    /// Rhai operation budget (roughly: expressions evaluated).
    pub max_operations: u64,
    /// Wall-clock budget, including time spent waiting for the database.
    pub timeout: Duration,
    /// Maximum `loom_db_*` calls per run.
    pub max_db_calls: u32,
    /// Maximum nesting of scripts that trigger other documents' scripts.
    pub max_depth: u32,
    /// Allow `loom_db_sql` for [`ScriptTrust::App`] scripts.
    pub allow_sql: bool,
}

impl Default for ScriptLimits {
    fn default() -> Self {
        Self {
            max_operations: 1_000_000,
            timeout: Duration::from_secs(5),
            max_db_calls: 100,
            max_depth: 8,
            allow_sql: false,
        }
    }
}

/// A database request made by a script.
#[derive(Debug)]
pub enum DbRequest {
    GetDoc {
        doctype: String,
        name: String,
    },
    GetValue {
        doctype: String,
        filters: Value,
        fieldname: String,
    },
    GetAll {
        doctype: String,
        options: Value,
    },
    Exists {
        doctype: String,
        filters: Value,
    },
    Count {
        doctype: String,
        filters: Value,
    },
    SetValue {
        doctype: String,
        name: String,
        field: String,
        value: Value,
        options: Value,
    },
    AddValue {
        doctype: String,
        name: String,
        field: String,
        amount: String,
        options: Value,
    },
    Insert {
        doc: Value,
        options: Value,
    },
    Delete {
        doctype: String,
        name: String,
        options: Value,
    },
    Sql {
        query: String,
        params: Value,
    },
    Enqueue {
        method: String,
        args: Value,
        options: Value,
    },
    HasPermission {
        doctype: String,
        ptype: String,
    },
}

/// The answer to a [`DbRequest`]: a JSON value and, when it is a document
/// or a list of documents, which keys are Currency (so the script receives
/// them as `Decimal`).
#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub value: Value,
    pub currency: Option<Arc<CurrencyMap>>,
}

impl Reply {
    pub fn plain(value: Value) -> Self {
        Self {
            value,
            currency: None,
        }
    }

    pub fn into_dynamic(self) -> Dynamic {
        match &self.currency {
            Some(map) => super::convert::doc_to_dynamic(&self.value, map),
            None => super::convert::json_to_dynamic(&self.value),
        }
    }
}

struct DbCall {
    req: DbRequest,
    reply: oneshot::Sender<Result<Reply, String>>,
}

/// The script-side handle for making database requests.
#[derive(Clone)]
pub struct DbClient {
    tx: mpsc::UnboundedSender<DbCall>,
}

impl DbClient {
    /// Send a request and wait for the reply. Only call this from the
    /// script's blocking thread.
    pub fn call(&self, req: DbRequest) -> Result<Reply, Box<EvalAltResult>> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(DbCall { req, reply })
            .map_err(|_| script_error("the database is no longer available to this script"))?;
        match rx.blocking_recv() {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(msg)) => Err(script_error(&msg)),
            Err(_) => Err(script_error("the database request was abandoned")),
        }
    }
}

/// A Rhai runtime error carrying `msg`.
pub fn script_error(msg: &str) -> Box<EvalAltResult> {
    msg.to_string().into()
}

/// Everything the broker needs to serve a script's requests.
pub struct ScriptEnv<'a> {
    pub ctx: &'a RequestContext,
    pub hooks: &'a dyn HookRunner,
    pub trust: ScriptTrust,
    pub limits: ScriptLimits,
}

/// Build a sandboxed engine with limits applied. `cancelled` is set when the
/// async side gives up on the script; the progress callback then stops it.
pub fn limited_engine(limits: &ScriptLimits, cancelled: Arc<AtomicBool>) -> Engine {
    let mut engine = super::create_engine();
    engine.set_max_operations(limits.max_operations);
    let deadline = Instant::now() + limits.timeout;
    engine.on_progress(move |_ops| {
        if cancelled.load(Ordering::Relaxed) {
            Some(Dynamic::from("script cancelled"))
        } else if Instant::now() > deadline {
            Some(Dynamic::from("script exceeded its time limit"))
        } else {
            None
        }
    });
    engine
}

/// Run a script on the blocking pool, serving its database requests on
/// `conn`.
///
/// `build` receives a [`DbClient`] and the cancellation flag and must build
/// the engine, register the API and run the script. Its error becomes
/// [`LoomError::Script`] (or [`LoomError::Validation`] for `throw()`).
pub async fn run_with_db<T, F>(
    conn: &mut PgConnection,
    env: &ScriptEnv<'_>,
    build: F,
) -> LoomResult<T>
where
    T: Send + 'static,
    F: FnOnce(DbClient, Arc<AtomicBool>) -> Result<T, Box<EvalAltResult>> + Send + 'static,
{
    if env.ctx.script_depth >= env.limits.max_depth {
        return Err(LoomError::Script(format!(
            "scripts are nested more than {} levels deep",
            env.limits.max_depth
        )));
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<DbCall>();
    let cancelled = Arc::new(AtomicBool::new(false));
    let client = DbClient { tx };
    let flag = cancelled.clone();
    let mut handle = tokio::task::spawn_blocking(move || build(client, flag));

    // Nested lifecycles started by this script run one level deeper.
    let mut nested_ctx = env.ctx.clone();
    nested_ctx.script_depth += 1;
    let nested = ScriptEnv {
        ctx: &nested_ctx,
        hooks: env.hooks,
        trust: env.trust,
        limits: env.limits,
    };

    let mut calls: u32 = 0;
    let result = loop {
        tokio::select! {
            Some(call) = rx.recv() => {
                calls += 1;
                let out = if calls > env.limits.max_db_calls {
                    Err(format!("script made more than {} database calls", env.limits.max_db_calls))
                } else {
                    super::serve::serve(conn, &nested, call.req).await.map_err(|e| describe(&e))
                };
                let _ = call.reply.send(out);
            }
            joined = &mut handle => break joined,
        }
    };

    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(classify(*e)),
        Err(join_err) => {
            cancelled.store(true, Ordering::Relaxed);
            Err(LoomError::Script(format!("script crashed: {}", join_err)))
        }
    }
}

fn describe(e: &LoomError) -> String {
    match e {
        LoomError::Validation(m) | LoomError::Script(m) | LoomError::PermissionDenied(m) => {
            m.clone()
        }
        other => other.to_string(),
    }
}

/// Map a Rhai error to a Loom error. `throw("msg")` and errors from DB
/// helpers (validation, permission) surface as validation errors so the
/// user sees the message; everything else is a script error.
pub fn classify(e: EvalAltResult) -> LoomError {
    match e {
        EvalAltResult::ErrorRuntime(value, _) => LoomError::Validation(value.to_string()),
        EvalAltResult::ErrorInFunctionCall(_, _, inner, _) => classify(*inner),
        EvalAltResult::ErrorTooManyOperations(_) => {
            LoomError::Script("script exceeded its operation limit".into())
        }
        EvalAltResult::ErrorTerminated(reason, _) => LoomError::Script(reason.to_string()),
        other => LoomError::Script(other.to_string()),
    }
}
