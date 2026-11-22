//! Serving sandboxed code's requests on a connection it does not own.
//!
//! Sandboxed code (a Rhai script, a JS plugin) never touches the database
//! itself. Each request it makes is sent over a channel as a [`HostCall`],
//! and the async caller — which owns the connection, usually the document
//! operation's transaction — serves it with [`serve_calls`] and sends the
//! result back. The sandbox waits for the reply; no runtime worker ever
//! blocks on it.
//!
//! ```text
//!  async caller (owns &mut PgConnection)          sandbox (thread or task)
//!  ─────────────────────────────────────          ────────────────────────
//!  serve_calls(conn, env, calls, done)            loom_db_insert(doc)
//!      │◀──────────── HostCall { req, reply } ───────┤ (waits on reply)
//!   docs::serve(req, &mut conn).await                │
//!      │──────────── Ok(reply) ─────────────────────▶│
//!      │◀──────────── `done` resolves ───────────────┘
//! ```

use std::future::Future;
use std::sync::Arc;

use serde_json::Value;
use sqlx::PgConnection;
use tokio::sync::{mpsc, oneshot};

use crate::context::RequestContext;
use crate::doctype::controller::HookRunner;
use crate::error::{LoomError, LoomResult};
use crate::script::convert::CurrencyMap;
use crate::script::{ScriptLimits, ScriptTrust};

/// A database request made by sandboxed code.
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
/// or a list of documents, which keys are Currency (so a Rhai script
/// receives them as `Decimal`).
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
}

/// One request in flight, with the channel its reply goes back on.
pub struct HostCall {
    pub req: DbRequest,
    pub reply: oneshot::Sender<Result<Reply, String>>,
}

/// The sandbox-side handle for making requests.
#[derive(Clone)]
pub struct DbClient {
    tx: mpsc::UnboundedSender<HostCall>,
}

impl DbClient {
    /// Send a request and wait for the reply, blocking the current thread.
    /// Only call this from a thread that is not a runtime worker (a Rhai
    /// script runs on the blocking pool).
    pub fn call_blocking(&self, req: DbRequest) -> Result<Reply, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(HostCall { req, reply })
            .map_err(|_| "the database is no longer available to this script".to_string())?;
        match rx.blocking_recv() {
            Ok(result) => result,
            Err(_) => Err("the database request was abandoned".into()),
        }
    }
}

/// A connected client and the receiver its calls arrive on.
pub fn channel() -> (DbClient, mpsc::UnboundedReceiver<HostCall>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (DbClient { tx }, rx)
}

/// Everything the broker needs to serve requests.
pub struct HostEnv<'a> {
    pub ctx: &'a RequestContext,
    pub hooks: &'a dyn HookRunner,
    pub trust: ScriptTrust,
    pub limits: ScriptLimits,
}

/// Refuse to start sandboxed code nested deeper than the limit (a hook that
/// saves a document whose hook saves another…).
pub fn check_depth(env: &HostEnv<'_>) -> LoomResult<()> {
    if env.ctx.script_depth >= env.limits.max_depth {
        return Err(LoomError::Script(format!(
            "scripts are nested more than {} levels deep",
            env.limits.max_depth
        )));
    }
    Ok(())
}

/// Serve `calls` on `conn` until `done` resolves, and return its output.
///
/// Requests run one script level deeper than `env.ctx` (a document saved by
/// a script runs its own hooks nested). After `env.limits.max_db_calls`
/// calls every further request is refused.
pub async fn serve_calls<T>(
    conn: &mut PgConnection,
    env: &HostEnv<'_>,
    calls: &mut mpsc::UnboundedReceiver<HostCall>,
    done: impl Future<Output = T>,
) -> T {
    let mut nested_ctx = env.ctx.clone();
    nested_ctx.script_depth += 1;
    let nested = HostEnv {
        ctx: &nested_ctx,
        hooks: env.hooks,
        trust: env.trust,
        limits: env.limits,
    };

    tokio::pin!(done);
    let mut count: u32 = 0;
    loop {
        tokio::select! {
            Some(call) = calls.recv() => {
                count += 1;
                let out = if count > env.limits.max_db_calls {
                    Err(format!("script made more than {} database calls", env.limits.max_db_calls))
                } else {
                    super::docs::serve(conn, &nested, call.req).await.map_err(|e| describe(&e))
                };
                let _ = call.reply.send(out);
            }
            output = &mut done => break output,
        }
    }
}

/// The message sandboxed code sees for a failed request.
fn describe(e: &LoomError) -> String {
    match e {
        LoomError::Validation(m) | LoomError::Script(m) | LoomError::PermissionDenied(m) => {
            m.clone()
        }
        other => other.to_string(),
    }
}
