//! The plugin host's executors and per-plugin pools of runtimes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::{mpsc, oneshot, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::AbortHandle;

use crate::error::{HostError, PluginError};
use crate::limits::InvocationLimits;
use crate::runtime::{HostCall, PluginRuntime, PluginSpec};

/// Which executor and which half of a plugin's pool an invocation uses. A
/// 60 s job never holds the runtime or the thread a save is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Hooks, routes, service calls, `after_commit`.
    Interactive,
    /// Jobs, schedules, migrations.
    Background,
}

impl Lane {
    fn index(self) -> usize {
        match self {
            Lane::Interactive => 0,
            Lane::Background => 1,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HostConfig {
    pub interactive_threads: usize,
    pub background_threads: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            interactive_threads: 2,
            background_threads: 1,
        }
    }
}

/// Owns the two Tokio runtimes plugin JS runs on, away from the threads that
/// serve requests: a tight loop blocks a plugin thread until the CPU budget
/// stops it, never a request thread.
pub struct PluginHost {
    executors: [Executor; 2],
}

struct Executor(Option<Runtime>);

impl Executor {
    fn new(name: &str, threads: usize) -> std::io::Result<Self> {
        let rt = Builder::new_multi_thread()
            .worker_threads(threads.max(1))
            .thread_name(name)
            // QuickJS's own stack limit applies first; this leaves room for
            // the Rust frames around it.
            .thread_stack_size(8 * 1024 * 1024)
            .enable_all()
            .build()?;
        Ok(Self(Some(rt)))
    }

    fn handle(&self) -> Handle {
        self.0
            .as_ref()
            .expect("executor is running")
            .handle()
            .clone()
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        if let Some(rt) = self.0.take() {
            rt.shutdown_background();
        }
    }
}

impl PluginHost {
    pub fn new(config: HostConfig) -> std::io::Result<Self> {
        Ok(Self {
            executors: [
                Executor::new("loom-plugin", config.interactive_threads)?,
                Executor::new("loom-plugin-bg", config.background_threads)?,
            ],
        })
    }

    pub fn pool(&self, spec: PluginSpec, config: PoolConfig) -> PluginPool {
        let lane = |lane: Lane, size: usize| LaneState {
            exec: self.executors[lane.index()].handle(),
            size: size.max(1),
            permits: Arc::new(Semaphore::new(size.max(1))),
            idle: Mutex::new(Vec::new()),
            waiting: AtomicUsize::new(0),
        };
        PluginPool {
            inner: Arc::new(Pool {
                spec,
                bytecode: OnceLock::new(),
                max_waiting: config.max_waiting,
                wait: config.wait,
                lanes: [
                    lane(Lane::Interactive, config.interactive),
                    lane(Lane::Background, config.background),
                ],
                generation: AtomicU64::new(0),
                closed: AtomicBool::new(false),
                created: AtomicU64::new(0),
                discarded: AtomicU64::new(0),
                inflight: Mutex::default(),
                peak_running: AtomicUsize::new(0),
                cpu_us: AtomicU64::new(0),
                peak_memory: AtomicUsize::new(0),
                next_id: AtomicU64::new(0),
                drained: Notify::new(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PoolConfig {
    /// Runtimes (and so concurrent invocations) per lane.
    pub interactive: usize,
    pub background: usize,
    /// Callers that may wait for a runtime, per lane.
    pub max_waiting: usize,
    /// How long a caller waits before getting [`PluginError::Busy`].
    pub wait: Duration,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            interactive: 4,
            background: 2,
            max_waiting: 64,
            wait: Duration::from_secs(5),
        }
    }
}

/// One invocation of a registered handler.
#[derive(Debug, Clone)]
pub struct Invocation {
    pub handler: u32,
    pub args: Vec<Value>,
    pub limits: InvocationLimits,
    /// `ctx.caller` while it runs: `{ plugin, user }` for a service method
    /// another plugin called, `null` otherwise.
    pub caller: Value,
    /// Started from inside one of this plugin's own invocations (a hook
    /// whose save fires the same plugin's hook). It skips the semaphore,
    /// which the outer invocation may be holding; `script_depth` bounds it.
    pub reentrant: bool,
}

impl Invocation {
    pub fn new(handler: u32, args: Vec<Value>, limits: InvocationLimits) -> Self {
        Self {
            handler,
            args,
            limits,
            caller: Value::Null,
            reentrant: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStats {
    pub idle: usize,
    /// Runtimes created, including ones since discarded.
    pub created: u64,
    /// Runtimes thrown away after a limit hit or a failed settle.
    pub discarded: u64,
    /// Size of the cached bytecode replicas load from; 0 before the first
    /// runtime has compiled it.
    pub bytecode_bytes: usize,
    /// The most invocations that have run at once.
    pub peak_running: usize,
    /// CPU used by every invocation so far, in microseconds.
    pub cpu_us: u64,
    /// The largest heap a runtime has had after an invocation, in bytes.
    pub peak_memory: usize,
}

/// The runtimes for one plugin version.
#[derive(Clone)]
pub struct PluginPool {
    inner: Arc<Pool>,
}

struct Pool {
    spec: PluginSpec,
    bytecode: OnceLock<Arc<[u8]>>,
    max_waiting: usize,
    wait: Duration,
    lanes: [LaneState; 2],
    generation: AtomicU64,
    closed: AtomicBool,
    created: AtomicU64,
    discarded: AtomicU64,
    /// Running invocations, so shutdown can wait for them or cancel them.
    inflight: Mutex<HashMap<u64, Inflight>>,
    peak_running: AtomicUsize,
    cpu_us: AtomicU64,
    peak_memory: AtomicUsize,
    next_id: AtomicU64,
    drained: Notify,
}

#[derive(Default)]
struct Inflight {
    cancel: Arc<AtomicBool>,
    task: Option<AbortHandle>,
}

/// Removes an invocation from `inflight` when its task ends, is aborted or
/// is dropped before it first runs.
struct InflightGuard {
    pool: Arc<Pool>,
    id: u64,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        let mut inflight = self.pool.inflight();
        inflight.remove(&self.id);
        if inflight.is_empty() {
            self.pool.drained.notify_waiters();
        }
    }
}

struct LaneState {
    exec: Handle,
    size: usize,
    permits: Arc<Semaphore>,
    idle: Mutex<Vec<PluginRuntime>>,
    waiting: AtomicUsize,
}

impl LaneState {
    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<PluginRuntime>> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl PluginPool {
    pub fn id(&self) -> &str {
        &self.inner.spec.id
    }

    /// Create the first runtime now, so a module or `setup` error surfaces
    /// when the plugin is enabled rather than on its first event.
    pub async fn activate(&self) -> Result<(), PluginError> {
        let pool = self.inner.clone();
        let lane = &self.inner.lanes[Lane::Interactive.index()];
        let rt = lane
            .exec
            .spawn(async move { pool.create().await })
            .await
            .map_err(|e| PluginError::Crashed(e.to_string()))??;
        self.inner.give_back(Lane::Interactive, rt);
        Ok(())
    }

    /// Start an invocation. Serve its host calls with [`Running::next`].
    pub async fn start(&self, lane: Lane, inv: Invocation) -> Result<Running, PluginError> {
        self.start_inner(lane, inv, false).await
    }

    async fn start_inner(
        &self,
        lane: Lane,
        inv: Invocation,
        even_if_closed: bool,
    ) -> Result<Running, PluginError> {
        let pool = &self.inner;
        if pool.closed.load(Ordering::Acquire) && !even_if_closed {
            return Err(PluginError::Closed);
        }
        let state = &pool.lanes[lane.index()];
        let permit = match inv.reentrant {
            true => None,
            false => Some(pool.admit(state).await?),
        };
        let idle = state.idle().pop();
        let (tx, calls) = mpsc::unbounded_channel();
        let (done_tx, done) = oneshot::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let wall = inv.limits.wall;
        let id = pool.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut inflight = pool.inflight();
            inflight.insert(
                id,
                Inflight {
                    cancel: cancel.clone(),
                    task: None,
                },
            );
            pool.peak_running
                .fetch_max(inflight.len(), Ordering::Relaxed);
        }
        let guard = InflightGuard {
            pool: pool.clone(),
            id,
        };
        let task = state.exec.spawn(run(
            pool.clone(),
            lane,
            idle,
            inv,
            tx,
            done_tx,
            cancel.clone(),
            (guard, permit),
        ));
        if let Some(entry) = pool.inflight().get_mut(&id) {
            entry.task = Some(task.abort_handle());
        }
        Ok(Running {
            calls,
            done,
            result: None,
            deadline: tokio::time::Instant::now() + wall,
            wall,
            cancel,
            task: task.abort_handle(),
            finished: false,
        })
    }

    /// Disable: refuse new invocations, give running ones up to `wait` to
    /// finish and cancel the rest, then run `last` (the plugin's cleanup
    /// function) with every host call refused, and drop the runtimes.
    pub async fn shutdown(
        &self,
        wait: Duration,
        last: Option<Invocation>,
    ) -> Option<Result<Value, PluginError>> {
        let pool = &self.inner;
        pool.closed.store(true, Ordering::Release);
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let drained = pool.drained.notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if pool.inflight().is_empty() {
                break;
            }
            if tokio::time::timeout_at(deadline, drained).await.is_err() {
                for entry in pool.inflight().values() {
                    entry.cancel.store(true, Ordering::Relaxed);
                    if let Some(task) = &entry.task {
                        task.abort();
                    }
                }
                break;
            }
        }
        let out = match last {
            Some(mut inv) => {
                inv.reentrant = true;
                Some(self.run_refusing_calls(inv).await)
            }
            None => None,
        };
        self.close();
        out
    }

    async fn run_refusing_calls(&self, inv: Invocation) -> Result<Value, PluginError> {
        let mut running = self.start_inner(Lane::Interactive, inv, true).await?;
        loop {
            match running.next().await {
                Event::Call(call) => {
                    let r = &call.request;
                    let message = format!(
                        "ctx.{}.{} can't be called from cleanup(); it runs in every process as the plugin stops",
                        r.service, r.method
                    );
                    let _ = call
                        .reply
                        .send(Err(HostError::new("NotAvailable", message)));
                }
                Event::Done(out) => return out,
            }
        }
    }

    /// Stop handing out runtimes. Idle ones are dropped now; running ones
    /// finish their invocation and are dropped after it.
    pub fn close(&self) {
        let pool = &self.inner;
        pool.closed.store(true, Ordering::Release);
        pool.generation.fetch_add(1, Ordering::AcqRel);
        for lane in &pool.lanes {
            lane.idle().clear();
        }
    }

    pub fn stats(&self) -> PoolStats {
        let pool = &self.inner;
        PoolStats {
            idle: pool.lanes.iter().map(|l| l.idle().len()).sum(),
            created: pool.created.load(Ordering::Relaxed),
            discarded: pool.discarded.load(Ordering::Relaxed),
            bytecode_bytes: pool.bytecode.get().map_or(0, |b| b.len()),
            peak_running: pool.peak_running.load(Ordering::Relaxed),
            cpu_us: pool.cpu_us.load(Ordering::Relaxed),
            peak_memory: pool.peak_memory.load(Ordering::Relaxed),
        }
    }
}

impl Pool {
    async fn admit(&self, lane: &LaneState) -> Result<OwnedSemaphorePermit, PluginError> {
        let busy = PluginError::Busy {
            retry_after: Duration::from_secs(1),
        };
        if lane.waiting.fetch_add(1, Ordering::AcqRel) >= self.max_waiting {
            lane.waiting.fetch_sub(1, Ordering::AcqRel);
            return Err(busy);
        }
        struct Waiting<'a>(&'a AtomicUsize);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }
        let _waiting = Waiting(&lane.waiting);
        match tokio::time::timeout(self.wait, lane.permits.clone().acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(busy),
        }
    }

    async fn create(&self) -> Result<PluginRuntime, PluginError> {
        let generation = self.generation.load(Ordering::Acquire);
        let mut rt = PluginRuntime::create(&self.spec, &self.bytecode).await?;
        self.created.fetch_add(1, Ordering::Relaxed);
        rt.generation = generation;
        Ok(rt)
    }

    fn inflight(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Inflight>> {
        self.inflight.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn give_back(&self, lane: Lane, rt: PluginRuntime) {
        let state = &self.lanes[lane.index()];
        let current = !self.closed.load(Ordering::Acquire)
            && rt.generation == self.generation.load(Ordering::Acquire);
        let mut idle = state.idle();
        if current && idle.len() < state.size {
            idle.push(rt);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    pool: Arc<Pool>,
    lane: Lane,
    idle: Option<PluginRuntime>,
    inv: Invocation,
    tx: mpsc::UnboundedSender<HostCall>,
    done: oneshot::Sender<Result<Value, PluginError>>,
    cancel: Arc<AtomicBool>,
    // Dropped in this order: the invocation leaves `inflight` before its
    // permit lets the next one in.
    held: (InflightGuard, Option<OwnedSemaphorePermit>),
) {
    let mut rt = match idle {
        Some(rt) => rt,
        None => match pool.create().await {
            Ok(rt) => rt,
            Err(e) => {
                let _ = done.send(Err(e));
                return;
            }
        },
    };
    let out = rt
        .invoke(inv.handler, &inv.args, &inv.caller, &inv.limits, cancel, tx)
        .await;
    if let Err(e) = &out {
        if e.is_limit() {
            tracing::warn!(plugin = %pool.spec.id, "invocation stopped: {}", e);
        }
    }
    let _ = done.send(out);
    pool.cpu_us
        .fetch_add(rt.cpu_used().as_micros() as u64, Ordering::Relaxed);
    // The permit is held until the runtime is idle again.
    let healthy = rt.settle().await;
    pool.peak_memory
        .fetch_max(rt.memory_used, Ordering::Relaxed);
    if healthy {
        pool.give_back(lane, rt);
    } else {
        pool.discarded.fetch_add(1, Ordering::Relaxed);
    }
    drop(held);
}

/// What a running invocation wants next.
#[derive(Debug)]
pub enum Event {
    /// A host call to check and serve. Answer it on `reply`.
    Call(HostCall),
    Done(Result<Value, PluginError>),
}

/// A started invocation. The caller serves its host calls itself, on its
/// own connection (a hook's calls join the document's transaction):
///
/// ```ignore
/// loop {
///     match running.next().await {
///         Event::Call(call) => { let out = serve(&mut conn, &call.request).await; let _ = call.reply.send(out); }
///         Event::Done(out) => break out,
///     }
/// }
/// ```
///
/// Dropping it cancels the invocation.
pub struct Running {
    calls: mpsc::UnboundedReceiver<HostCall>,
    done: oneshot::Receiver<Result<Value, PluginError>>,
    result: Option<Result<Value, PluginError>>,
    deadline: tokio::time::Instant,
    wall: Duration,
    cancel: Arc<AtomicBool>,
    task: AbortHandle,
    finished: bool,
}

impl Running {
    /// When the wall-clock limit runs out. Serving a call should not take
    /// past it.
    pub fn deadline(&self) -> tokio::time::Instant {
        self.deadline
    }

    pub async fn next(&mut self) -> Event {
        loop {
            if self.finished {
                return Event::Done(Err(PluginError::Crashed("next() called after Done".into())));
            }
            if let Some(out) = self.result.take() {
                // Calls sent before the handler returned are still served.
                if let Ok(call) = self.calls.try_recv() {
                    self.result = Some(out);
                    return Event::Call(call);
                }
                return self.finish(out);
            }
            tokio::select! {
                biased;
                Some(call) = self.calls.recv() => return Event::Call(call),
                out = &mut self.done => {
                    self.result = Some(out.unwrap_or_else(|_| {
                        Err(PluginError::Crashed("the runtime stopped".into()))
                    }));
                }
                _ = tokio::time::sleep_until(self.deadline) => {
                    self.stop();
                    return self.finish(Err(PluginError::Timeout(self.wall)));
                }
            }
        }
    }

    fn finish(&mut self, out: Result<Value, PluginError>) -> Event {
        self.finished = true;
        // Anything still queued is rejected in JS.
        self.calls.close();
        while self.calls.try_recv().is_ok() {}
        Event::Done(out)
    }

    fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.task.abort();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.finished {
            self.stop();
        }
    }
}
