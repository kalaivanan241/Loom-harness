//! Running Rhai scripts without blocking the async runtime, with every
//! database call joining the caller's transaction.
//!
//! A script is synchronous; the database is async and the transaction is
//! owned by the async caller. So the script runs on Tokio's blocking pool,
//! and each `loom_db_*` call it makes goes through the host broker
//! ([`crate::host::broker`]), which serves it on the caller's connection —
//! usually the document operation's transaction. The script's thread waits
//! for the reply; no runtime worker ever does.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rhai::{Dynamic, Engine, EvalAltResult};
use sqlx::PgConnection;

use crate::error::{LoomError, LoomResult};
use crate::host::{self, DbClient, HostEnv};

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

/// A Rhai runtime error carrying `msg`.
pub fn script_error(msg: &str) -> Box<EvalAltResult> {
    msg.to_string().into()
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
    env: &HostEnv<'_>,
    build: F,
) -> LoomResult<T>
where
    T: Send + 'static,
    F: FnOnce(DbClient, Arc<AtomicBool>) -> Result<T, Box<EvalAltResult>> + Send + 'static,
{
    host::check_depth(env)?;

    let (client, mut calls) = host::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = cancelled.clone();
    let handle = tokio::task::spawn_blocking(move || build(client, flag));

    match host::serve_calls(conn, env, &mut calls, handle).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(classify(*e)),
        Err(join_err) => {
            cancelled.store(true, Ordering::Relaxed);
            Err(LoomError::Script(format!("script crashed: {}", join_err)))
        }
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
