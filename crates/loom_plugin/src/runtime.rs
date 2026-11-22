//! One QuickJS runtime holding one plugin version. It runs one invocation at
//! a time; the pool decides which runtime runs what.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rquickjs::function::Async;
use rquickjs::loader::{BuiltinLoader, BuiltinResolver};
use rquickjs::module::WriteOptions;
use rquickjs::{
    AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Ctx, Function, Module, Object, Promise,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use crate::error::{HostError, PluginError};
use crate::limits::{Budget, InvocationLimits, RuntimeLimits, Stop};

const PRELUDE: &str = include_str!("js/prelude.js");
/// The runtime half of `@loom/plugin-sdk`, provided as a virtual module so
/// bundles needn't include it.
const SDK: &str = include_str!("../../../packages/plugin-sdk/index.js");
const SDK_NAME: &str = "@loom/plugin-sdk";

/// Fire-and-forget calls still pending when an invocation ends get this long
/// to settle before the runtime is discarded instead of reused.
const SETTLE_WALL: Duration = Duration::from_secs(2);
const SETTLE_CPU: Duration = Duration::from_millis(100);

/// A call from plugin code: `ctx.<service>.<method>(...args)`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostRequest {
    pub service: String,
    pub method: String,
    pub args: Vec<Value>,
}

/// A request with the channel its answer goes back on. Dropping the reply
/// rejects the call in JS.
#[derive(Debug)]
pub struct HostCall {
    pub request: HostRequest,
    pub reply: oneshot::Sender<Result<Value, HostError>>,
}

/// The host side of the calls plugin code makes synchronously: registering
/// things during `setup(ctx)` (`ctx.hooks.on`, `ctx.provide`, …) and pure
/// helpers (`ctx.has`). They never wait and never touch the database. Every
/// other call is asynchronous and goes to the invocation's caller; during
/// setup those are refused, since setup may only register.
pub trait Bindings: Send + Sync {
    /// The synchronous calls, as `service.method`; `ctx.<name>` itself is
    /// `ctx.<name>`.
    fn sync_methods(&self) -> Vec<String>;

    /// Serve a synchronous call. `in_setup` is true while `setup` runs.
    fn call(&self, request: &HostRequest, in_setup: bool) -> Result<Value, HostError>;

    /// Called once setup has succeeded, with every synchronous call it made,
    /// in order. An error fails the runtime.
    fn finish(&self, calls: &[HostRequest]) -> Result<(), String> {
        let _ = calls;
        Ok(())
    }
}

/// What a pool's runtimes are made from.
pub struct PluginSpec {
    /// `<name>@<version>`, used in module names and logs.
    pub id: String,
    /// The bundle's `dist/server.js`.
    pub source: Arc<str>,
    /// `ctx.plugin` and `ctx.settings` during setup.
    pub plugin: Value,
    pub settings: Value,
    pub limits: RuntimeLimits,
    pub bindings: Arc<dyn Bindings>,
    /// More virtual modules the bundle may import, by name (the test
    /// harness's `@loom/plugin-test`). Plugins get none.
    pub modules: Vec<(String, String)>,
}

/// Where the current invocation's host calls go.
#[derive(Default)]
struct Slot {
    tx: Option<mpsc::UnboundedSender<HostCall>>,
    left: u32,
    limit: u32,
}

struct Shared {
    slot: Mutex<Slot>,
    budget: Budget,
    bindings: Arc<dyn Bindings>,
    /// The synchronous calls made so far, while setup runs.
    transcript: Mutex<Option<Vec<HostRequest>>>,
}

impl Shared {
    fn call_sync(&self, service: String, method: String, args: String) -> String {
        let reply = serde_json::from_str(&args)
            .map_err(|e| HostError::new("TypeError", e.to_string()))
            .and_then(|args| {
                let request = HostRequest {
                    service,
                    method,
                    args,
                };
                let mut transcript = self.transcript.lock().unwrap_or_else(|e| e.into_inner());
                let out = self.bindings.call(&request, transcript.is_some());
                // A call that threw registered nothing, even if setup
                // caught the error.
                if let (Some(calls), Ok(_)) = (transcript.as_mut(), &out) {
                    calls.push(request);
                }
                out
            });
        envelope(reply)
    }

    fn begin(&self, tx: mpsc::UnboundedSender<HostCall>, limit: u32) {
        *self.lock() = Slot {
            tx: Some(tx),
            left: limit,
            limit,
        };
    }

    /// After this, calls are refused: nothing a finished invocation left
    /// running can reach the next one.
    fn end(&self) {
        self.lock().tx = None;
    }

    fn send(
        &self,
        service: String,
        method: String,
        args: String,
    ) -> Result<oneshot::Receiver<Result<Value, HostError>>, HostError> {
        let mut slot = self.lock();
        let Some(tx) = slot.tx.clone() else {
            return Err(HostError::new(
                "NotAvailable",
                "calls made after a handler has returned are not run",
            ));
        };
        if slot.left == 0 {
            self.budget.halt(Stop::HostCalls);
            return Err(HostError::new(
                "LimitExceeded",
                format!("more than {} host calls in one invocation", slot.limit),
            ));
        }
        slot.left -= 1;
        let args =
            serde_json::from_str(&args).map_err(|e| HostError::new("TypeError", e.to_string()))?;
        let (reply, rx) = oneshot::channel();
        let request = HostRequest {
            service,
            method,
            args,
        };
        tx.send(HostCall { request, reply })
            .map_err(|_| HostError::new("Cancelled", "the invocation has ended"))?;
        Ok(rx)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub(crate) struct PluginRuntime {
    rt: AsyncRuntime,
    ctx: AsyncContext,
    shared: Arc<Shared>,
    memory: usize,
    /// A limit was hit: the JS state may be half-updated.
    poisoned: bool,
    /// Heap in use after the last settle, in bytes.
    pub memory_used: usize,
    pub generation: u64,
}

impl PluginRuntime {
    /// A runtime with the plugin loaded and `setup` run. The first runtime
    /// for a spec compiles the source and fills `bytecode`; later ones load
    /// from it.
    pub async fn create(
        spec: &PluginSpec,
        bytecode: &OnceLock<Arc<[u8]>>,
    ) -> Result<Self, PluginError> {
        let load = |e: rquickjs::Error| PluginError::Load(e.to_string());
        let rt = AsyncRuntime::new().map_err(load)?;
        rt.set_memory_limit(spec.limits.memory).await;
        rt.set_max_stack_size(spec.limits.stack).await;
        let (mut resolver, mut loader) = (
            BuiltinResolver::default().with_module(SDK_NAME),
            BuiltinLoader::default().with_module(SDK_NAME, SDK),
        );
        for (name, source) in &spec.modules {
            resolver = resolver.with_module(name.as_str());
            loader = loader.with_module(name.as_str(), source.as_str());
        }
        rt.set_loader(resolver, loader).await;
        let shared = Arc::new(Shared {
            slot: Mutex::default(),
            budget: Budget::default(),
            bindings: spec.bindings.clone(),
            transcript: Mutex::default(),
        });
        let s = shared.clone();
        rt.set_interrupt_handler(Some(Box::new(move || s.budget.check())))
            .await;
        let ctx = AsyncContext::full(&rt).await.map_err(load)?;
        let mut me = Self {
            rt,
            ctx,
            shared,
            memory: spec.limits.memory,
            poisoned: false,
            memory_used: 0,
            generation: 0,
        };
        me.install().await?;
        let setup = me.setup(spec, bytecode);
        match tokio::time::timeout(InvocationLimits::SETUP.wall, setup).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                return Err(PluginError::Load(format!(
                    "setup() took longer than {:?}",
                    InvocationLimits::SETUP.wall
                )))
            }
        }
        if !me.settle().await {
            return Err(PluginError::Load(
                "setup() left work running after it returned".into(),
            ));
        }
        Ok(me)
    }

    /// Define the prelude with the host-call functions.
    async fn install(&self) -> Result<(), PluginError> {
        let shared = self.shared.clone();
        let sync_shared = self.shared.clone();
        let sync_methods = self.shared.bindings.sync_methods();
        self.ctx
            .with(|ctx| {
                let host_sync = Function::new(
                    ctx.clone(),
                    move |service: String, method: String, args: String| {
                        sync_shared.call_sync(service, method, args)
                    },
                )
                .catch(&ctx)
                .map_err(|e| e.to_string())?;
                let host = Function::new(
                    ctx.clone(),
                    Async(move |service: String, method: String, args: String| {
                        // Sent now, while the caller is still serving this
                        // invocation, not when the future is first polled.
                        let sent = shared.send(service, method, args);
                        async move {
                            let reply = match sent {
                                Ok(rx) => rx.await.unwrap_or_else(|_| {
                                    Err(HostError::new("Cancelled", "the invocation has ended"))
                                }),
                                Err(e) => Err(e),
                            };
                            Ok::<_, rquickjs::Error>(envelope(reply))
                        }
                    }),
                )
                .catch(&ctx)
                .map_err(|e| e.to_string())?;
                let prelude: Function = ctx.eval(PRELUDE).catch(&ctx).map_err(|e| e.to_string())?;
                prelude
                    .call::<_, ()>((host, host_sync, sync_methods))
                    .catch(&ctx)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(PluginError::Load)
    }

    /// Evaluate the module and run `setup(ctx)`. Its registrations go to the
    /// spec's [`Bindings`]; asynchronous calls are refused.
    async fn setup(
        &mut self,
        spec: &PluginSpec,
        bytecode: &OnceLock<Arc<[u8]>>,
    ) -> Result<(), PluginError> {
        let name = format!("{}/server.js", spec.id);
        let source = spec.source.clone();
        let cached = bytecode.get().cloned();
        let input = json!({ "plugin": spec.plugin, "settings": spec.settings }).to_string();

        let (tx, mut calls) = mpsc::unbounded_channel();
        let limits = InvocationLimits::SETUP;
        self.shared.begin(tx, limits.host_calls);
        self.shared.budget.start(limits.cpu, None);
        let work = self.ctx.async_with(async move |ctx: Ctx<'_>| {
            let module = match &cached {
                // SAFETY: `load` trusts its input. These bytes were written
                // by `Module::write` below, in this process, from this
                // plugin's own source: bytecode is never read from a package
                // or from disk.
                Some(bytes) => unsafe { Module::load(ctx.clone(), bytes) }.catch(&ctx),
                None => Module::declare(ctx.clone(), name, &*source).catch(&ctx),
            }
            .map_err(fault)?;
            let written = match cached {
                Some(_) => None,
                None => Some(
                    module
                        .write(WriteOptions::default())
                        .catch(&ctx)
                        .map_err(fault)?,
                ),
            };
            let (module, done) = module.eval().catch(&ctx).map_err(fault)?;
            done.into_future::<()>().await.catch(&ctx).map_err(fault)?;
            let ns: Object = module.namespace().catch(&ctx).map_err(fault)?;
            let loom: Object = ctx.globals().get("__loom").catch(&ctx).map_err(fault)?;
            let setup: Function = loom.get("setup").catch(&ctx).map_err(fault)?;
            let promise: Promise = setup.call((ns, input)).catch(&ctx).map_err(fault)?;
            promise
                .into_future::<u32>()
                .await
                .catch(&ctx)
                .map_err(fault)?;
            Ok::<_, Fault>(written)
        });

        *self
            .shared
            .transcript
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Vec::new());
        let serve = |call: HostCall| {
            let r = &call.request;
            let _ = call.reply.send(Err(HostError::new(
                "NotAvailableDuringSetup",
                format!(
                    "ctx.{}.{} can't be called during setup(); setup may only register handlers",
                    r.service, r.method
                ),
            )));
        };
        let out = {
            let work = self.shared.budget.timed(work);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    biased;
                    Some(call) = calls.recv() => serve(call),
                    out = &mut work => break out,
                }
            }
        };
        // Calls sent in the same poll that finished setup.
        while let Ok(call) = calls.try_recv() {
            serve(call);
        }
        self.shared.end();
        let transcript = self
            .shared
            .transcript
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_default();

        let written = match (self.shared.budget.stopped(), out) {
            (Some(stop), _) => Err(self.stop_error(stop, &limits)),
            (None, Ok(written)) => Ok(written),
            (None, Err(f)) => Err(self.classify(f)),
        }
        .map_err(|e| match e {
            PluginError::Thrown { name, message, .. } => {
                PluginError::Load(format!("{name}: {message}"))
            }
            other => PluginError::Load(other.to_string()),
        })?;
        if let Some(bytes) = written {
            let _ = bytecode.set(bytes.into());
        }
        spec.bindings.finish(&transcript).map_err(PluginError::Load)
    }

    /// Run handler `handler` with `args`. Host calls go out on `tx`.
    pub async fn invoke(
        &mut self,
        handler: u32,
        args: &[Value],
        caller: &Value,
        limits: &InvocationLimits,
        cancel: Arc<AtomicBool>,
        tx: mpsc::UnboundedSender<HostCall>,
    ) -> Result<Value, PluginError> {
        let args = serde_json::to_string(args).map_err(|e| PluginError::Crashed(e.to_string()))?;
        let caller = caller.to_string();
        self.shared.begin(tx, limits.host_calls);
        self.shared.budget.start(limits.cpu, Some(cancel));
        let work = self.ctx.async_with(async move |ctx: Ctx<'_>| {
            let loom: Object = ctx.globals().get("__loom").catch(&ctx).map_err(fault)?;
            let dispatch: Function = loom.get("dispatch").catch(&ctx).map_err(fault)?;
            let promise: Promise = dispatch
                .call((handler, args, caller))
                .catch(&ctx)
                .map_err(fault)?;
            promise
                .into_future::<String>()
                .await
                .catch(&ctx)
                .map_err(fault)
        });
        let out = self.shared.budget.timed(work).await;
        self.shared.end();
        let out = match (self.shared.budget.stopped(), out) {
            (Some(stop), _) => Err(self.stop_error(stop, limits)),
            (None, Ok(text)) => {
                serde_json::from_str(&text).map_err(|e| PluginError::Crashed(e.to_string()))
            }
            (None, Err(f)) => Err(self.classify(f)),
        };
        if matches!(&out, Err(e) if e.is_limit()) {
            self.poisoned = true;
        }
        out
    }

    /// Let anything the last invocation left pending finish, with host calls
    /// refused. True if the runtime can be reused.
    pub async fn settle(&mut self) -> bool {
        if self.poisoned {
            return false;
        }
        self.shared.end();
        self.shared.budget.start(SETTLE_CPU, None);
        let idle = self.shared.budget.timed(self.rt.idle());
        if tokio::time::timeout(SETTLE_WALL, idle).await.is_err()
            || self.shared.budget.stopped().is_some()
        {
            return false;
        }
        // A plugin can catch an out-of-memory error and carry on; one that
        // is close to its limit is not reused either.
        let used = self.rt.memory_usage().await.malloc_size.max(0) as usize;
        self.memory_used = used;
        used < self.memory / 10 * 9
    }

    /// CPU the last invocation used.
    pub fn cpu_used(&self) -> Duration {
        self.shared.budget.used()
    }

    fn stop_error(&self, stop: Stop, limits: &InvocationLimits) -> PluginError {
        match stop {
            Stop::Cpu => PluginError::CpuLimit(self.shared.budget.limit()),
            Stop::Cancelled => PluginError::Timeout(limits.wall),
            Stop::HostCalls => PluginError::TooManyHostCalls(limits.host_calls),
        }
    }

    fn classify(&mut self, f: Fault) -> PluginError {
        if f.alloc || f.message.contains("out of memory") {
            self.poisoned = true;
            return PluginError::MemoryLimit(self.memory / (1024 * 1024));
        }
        if f.message.contains("Maximum call stack size exceeded")
            || f.message.contains("stack overflow")
        {
            self.poisoned = true;
            return PluginError::StackLimit;
        }
        PluginError::Thrown {
            name: f.name.unwrap_or_else(|| "Error".into()),
            message: f.message,
            stack: f.stack,
        }
    }
}

/// A JS exception, copied out of the runtime.
struct Fault {
    name: Option<String>,
    message: String,
    stack: Option<String>,
    alloc: bool,
}

fn fault(e: CaughtError<'_>) -> Fault {
    match e {
        CaughtError::Exception(ex) => Fault {
            name: ex
                .as_object()
                .get::<_, Option<String>>("name")
                .ok()
                .flatten(),
            message: ex.message().unwrap_or_default(),
            stack: ex.stack(),
            alloc: false,
        },
        CaughtError::Value(v) => Fault {
            name: None,
            message: v
                .as_string()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_else(|| format!("{v:?}")),
            stack: None,
            alloc: false,
        },
        CaughtError::Error(e) => Fault {
            name: None,
            alloc: matches!(e, rquickjs::Error::Allocation),
            message: e.to_string(),
            stack: None,
        },
    }
}

/// The prelude turns `{"err": …}` into a thrown `HostError`.
fn envelope(reply: Result<Value, HostError>) -> String {
    match reply {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "err": e }),
    }
    .to_string()
}
