//! Acceptance test 3 (sandbox) and the runtime and pool guarantees the rest
//! of the plugin system builds on.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use loom_plugin::*;
use serde_json::{json, Value};

const MB: usize = 1024 * 1024;

const PLUGIN: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    const on = (name, fn) => ctx.test.handler(name, fn);
    on("echo", (x) => ctx.host.echo(x));
    on("throws", () => { throw new TypeError("bad input"); });
    on("forever", () => { while (true) {} });
    on("forever_caught", () => { try { while (true) {} } catch (e) { return "caught"; } });
    on("bomb", () => { const a = []; while (true) a.push(new Array(100000).fill(1)); });
    on("recurse", () => { const f = (n) => f(n + 1) + 1; return f(0); });
    on("deep_json", () => JSON.parse("[".repeat(100000) + "]".repeat(100000)).length);
    on("spin", (ms) => { const t = Date.now(); while (Date.now() - t < ms) {} return "spun"; });
    on("sleepy", async (n) => { for (let i = 0; i < n; i++) await ctx.host.sleep(50); return "ok"; });
    on("spin_while_waiting", () => Promise.all([
      ctx.host.never(),
      (async () => { await null; while (true) {} })(),
    ]));
    on("hang", () => ctx.host.never());
    on("chatty", async () => { for (;;) await ctx.host.echo(1); });
    on("denied", async () => {
      try { await ctx.docs.get("Customer", "C-1"); return "allowed"; }
      catch (e) { return { name: e.name, message: e.message, permission: e.permission, isError: e instanceof Error }; }
    });
    on("pass_function", async () => {
      try { await ctx.host.echo(() => 1); return "sent"; } catch (e) { return e.message; }
    });
    on("leaves_work", () => { ctx.host.echo("a").then(() => ctx.host.echo("late")); return "done"; });
    on("globals", () => ({
      require: typeof require, process: typeof process, fetch: typeof fetch,
      setTimeout: typeof setTimeout, std: typeof std, os: typeof os, WebAssembly: typeof WebAssembly,
    }));
    on("plugin_info", () => [ctx.plugin.name, ctx.settings.greeting]);
    on("sync_after_setup", () => {
      const flag = ctx.flag();
      try { ctx.test.handler("late", () => 1); return [flag, "registered"]; }
      catch (e) { return [flag, e.name]; }
    });
    const temp = ctx.test.handler("temporary", () => 1);
    temp.dispose();
  },
});
"#;

/// Accepts `ctx.test.handler(name, fn)` during setup and remembers the ids.
#[derive(Default)]
struct Recorder {
    handlers: Mutex<Vec<(String, u32)>>,
    setups: Mutex<usize>,
}

impl Bindings for Recorder {
    fn sync_methods(&self) -> Vec<String> {
        vec!["test.handler".into(), "ctx.flag".into()]
    }

    fn call(&self, r: &HostRequest, in_setup: bool) -> Result<Value, HostError> {
        match (r.service.as_str(), r.method.as_str(), in_setup) {
            ("test", "handler", true) => Ok(json!({ "$disposable": r.args[0] })),
            ("ctx", "flag", _) => Ok(json!(in_setup)),
            ("ctx", "dispose", true) => Ok(Value::Null),
            (s, m, _) => Err(HostError::new("NotFound", format!("no sync call {s}.{m}"))),
        }
    }

    fn finish(&self, calls: &[HostRequest]) -> Result<(), String> {
        let mut handlers = self.handlers.lock().unwrap();
        if handlers.is_empty() {
            *handlers = calls
                .iter()
                .filter(|c| c.method == "handler")
                .map(|c| {
                    let name = c.args[0].as_str().unwrap().to_string();
                    (name, c.args[1]["$handler"].as_u64().unwrap() as u32)
                })
                .collect();
        }
        *self.setups.lock().unwrap() += 1;
        Ok(())
    }
}

impl Recorder {
    fn id(&self, name: &str) -> u32 {
        let handlers = self.handlers.lock().unwrap();
        handlers.iter().find(|(n, _)| n == name).unwrap().1
    }
}

struct Plugin {
    pool: PluginPool,
    rec: Arc<Recorder>,
}

fn spec(id: &str, source: &str, rec: Arc<Recorder>) -> PluginSpec {
    PluginSpec {
        id: id.into(),
        source: source.into(),
        plugin: json!({ "name": "acme.test", "version": "1.0.0" }),
        settings: json!({ "greeting": "hi" }),
        limits: RuntimeLimits {
            memory: 16 * MB,
            stack: 256 * 1024,
        },
        bindings: rec,
        modules: Vec::new(),
    }
}

async fn plugin(host: &PluginHost, config: PoolConfig) -> Plugin {
    let rec = Arc::new(Recorder::default());
    let pool = host.pool(spec("acme.test@1.0.0", PLUGIN, rec.clone()), config);
    pool.activate().await.unwrap();
    Plugin { pool, rec }
}

fn host() -> PluginHost {
    PluginHost::new(HostConfig::default()).unwrap()
}

fn quick() -> InvocationLimits {
    InvocationLimits {
        cpu: Duration::from_millis(200),
        wall: Duration::from_secs(3),
        host_calls: 500,
    }
}

impl Plugin {
    fn invocation(&self, name: &str, args: Vec<Value>, limits: InvocationLimits) -> Invocation {
        Invocation::new(self.rec.id(name), args, limits)
    }

    async fn start(&self, name: &str, args: Vec<Value>, limits: InvocationLimits) -> Running {
        let inv = self.invocation(name, args, limits);
        self.pool.start(Lane::Interactive, inv).await.unwrap()
    }

    async fn call(
        &self,
        name: &str,
        args: Vec<Value>,
        limits: InvocationLimits,
    ) -> Result<Value, PluginError> {
        drive(self.start(name, args, limits).await).await.0
    }
}

/// Serve the test services: `host.echo(x)`, `host.sleep(ms)`, `host.never()`
/// (never answered), and `docs.*` (always denied).
async fn drive(mut run: Running) -> (Result<Value, PluginError>, Vec<HostRequest>) {
    let mut seen = Vec::new();
    let mut held = Vec::new();
    loop {
        match run.next().await {
            Event::Call(call) => {
                let r = call.request.clone();
                seen.push(r.clone());
                let out = match (r.service.as_str(), r.method.as_str()) {
                    ("host", "echo") => Ok(r.args[0].clone()),
                    ("host", "sleep") => {
                        tokio::time::sleep(Duration::from_millis(r.args[0].as_u64().unwrap()))
                            .await;
                        Ok(Value::Null)
                    }
                    ("host", "never") => {
                        held.push(call.reply);
                        continue;
                    }
                    ("docs", _) => Err(HostError::not_granted(
                        "doc:read:Customer",
                        "Permission denied: plugin 'acme.test' was not granted doc:read:Customer",
                    )),
                    _ => Err(HostError::new("NotFound", "no such service")),
                };
                let _ = call.reply.send(out);
            }
            Event::Done(out) => return (out, seen),
        }
    }
}

async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..300 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test]
async fn an_infinite_loop_is_stopped_by_the_cpu_limit() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    let started = Instant::now();
    assert_eq!(
        p.call("forever", vec![], quick()).await,
        Err(PluginError::CpuLimit(Duration::from_millis(200)))
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    // `try/catch` cannot swallow the interrupt.
    assert_eq!(
        p.call("forever_caught", vec![], quick()).await,
        Err(PluginError::CpuLimit(Duration::from_millis(200)))
    );
    eventually("both runtimes discarded", || p.pool.stats().discarded == 2).await;
    assert_eq!(
        p.call("echo", vec![json!("still here")], quick()).await,
        Ok(json!("still here"))
    );
}

#[tokio::test]
async fn an_allocation_bomb_is_stopped_by_the_memory_limit() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    let limits = InvocationLimits {
        cpu: Duration::from_secs(10),
        ..quick()
    };
    assert_eq!(
        p.call("bomb", vec![], limits).await,
        Err(PluginError::MemoryLimit(16))
    );
    eventually("runtime discarded", || p.pool.stats().discarded == 1).await;
    assert_eq!(p.call("echo", vec![json!(1)], quick()).await, Ok(json!(1)));
}

#[tokio::test]
async fn deep_recursion_is_stopped_by_the_stack_limit() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    assert_eq!(
        p.call("recurse", vec![], quick()).await,
        Err(PluginError::StackLimit)
    );
    assert_eq!(
        p.call("deep_json", vec![], quick()).await,
        Err(PluginError::StackLimit)
    );
    assert_eq!(p.call("echo", vec![json!(2)], quick()).await, Ok(json!(2)));
}

#[tokio::test]
async fn other_plugins_and_the_server_keep_working() {
    let host = host();
    let bad = plugin(&host, PoolConfig::default()).await;
    let good = plugin(&host, PoolConfig::default()).await;

    // A tick on the caller's runtime, standing in for the request threads.
    let ticks = Arc::new(Mutex::new(0u32));
    let t = ticks.clone();
    let ticker = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(10)).await;
            *t.lock().unwrap() += 1;
        }
    });

    let spin = InvocationLimits {
        cpu: Duration::from_secs(1),
        ..quick()
    };
    let looping = tokio::spawn(async move {
        let out = bad.call("forever", vec![], spin).await;
        (out, bad)
    });
    // A background job spinning at the same time, on its own executor.
    let job = {
        let inv = good.invocation("forever", vec![], spin);
        good.pool.start(Lane::Background, inv).await.unwrap()
    };
    let job = tokio::spawn(drive(job));

    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut slowest = Duration::ZERO;
    for i in 0..20 {
        let started = Instant::now();
        assert_eq!(
            good.call("echo", vec![json!(i)], quick()).await,
            Ok(json!(i))
        );
        slowest = slowest.max(started.elapsed());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        slowest < Duration::from_millis(250),
        "slowest call {slowest:?}"
    );

    let (out, _bad) = looping.await.unwrap();
    assert_eq!(out, Err(PluginError::CpuLimit(Duration::from_secs(1))));
    assert_eq!(
        job.await.unwrap().0,
        Err(PluginError::CpuLimit(Duration::from_secs(1)))
    );
    ticker.abort();
    let ticks = *ticks.lock().unwrap();
    assert!(ticks >= 50, "only {ticks} ticks in a second");
}

#[tokio::test]
async fn the_cpu_budget_pauses_while_host_calls_are_pending() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    let budget = InvocationLimits {
        cpu: Duration::from_millis(100),
        ..quick()
    };
    // 6 × 50 ms waiting on the host: 300 ms of wall clock, almost no CPU.
    assert_eq!(
        p.call("sleepy", vec![json!(6)], budget).await,
        Ok(json!("ok"))
    );
    assert_eq!(
        p.call("spin", vec![json!(300)], budget).await,
        Err(PluginError::CpuLimit(Duration::from_millis(100)))
    );
    // A call left pending does not hide JS running alongside it.
    assert_eq!(
        p.call("spin_while_waiting", vec![], budget).await,
        Err(PluginError::CpuLimit(Duration::from_millis(100)))
    );
}

#[tokio::test]
async fn the_wall_clock_stops_an_invocation_waiting_on_the_host() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    let limits = InvocationLimits {
        wall: Duration::from_millis(300),
        ..quick()
    };
    let started = Instant::now();
    assert_eq!(
        p.call("hang", vec![], limits).await,
        Err(PluginError::Timeout(Duration::from_millis(300)))
    );
    assert!(started.elapsed() < Duration::from_millis(600));
    // The runtime is not reused: the next call needs a new one.
    assert_eq!(p.call("echo", vec![json!(3)], quick()).await, Ok(json!(3)));
    assert_eq!(p.pool.stats().created, 2);
}

#[tokio::test]
async fn host_errors_are_js_errors_and_uncaught_errors_fail_the_invocation() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    assert_eq!(
        p.call("denied", vec![], quick()).await,
        Ok(json!({
            "name": "PermissionDenied",
            "message": "Permission denied: plugin 'acme.test' was not granted doc:read:Customer",
            "permission": "doc:read:Customer",
            "isError": true,
        }))
    );
    match p.call("throws", vec![], quick()).await {
        Err(PluginError::Thrown { name, message, .. }) => {
            assert_eq!(
                (name.as_str(), message.as_str()),
                ("TypeError", "bad input")
            )
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        p.call("pass_function", vec![], quick()).await,
        Ok(json!("functions can only be passed to ctx during setup()"))
    );
    assert_eq!(
        p.call("plugin_info", vec![], quick()).await,
        Ok(json!(["acme.test", "hi"]))
    );
    // Synchronous calls return values, not promises, and the host knows
    // setup is over: registering now is refused.
    assert_eq!(
        p.call("sync_after_setup", vec![], quick()).await,
        Ok(json!([false, "TypeError"]))
    );
    // A thrown error is the plugin's bug, not a limit: the runtime is kept.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(p.pool.stats().discarded, 0);
}

#[tokio::test]
async fn host_calls_are_capped_per_invocation() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    let limits = InvocationLimits {
        host_calls: 10,
        ..quick()
    };
    let (out, seen) = drive(p.start("chatty", vec![], limits).await).await;
    assert_eq!(out, Err(PluginError::TooManyHostCalls(10)));
    assert_eq!(seen.len(), 10);
}

#[tokio::test]
async fn callers_beyond_the_pool_wait_then_get_busy() {
    let host = host();
    let config = PoolConfig {
        interactive: 1,
        max_waiting: 1,
        wait: Duration::from_millis(100),
        ..PoolConfig::default()
    };
    let p = plugin(&host, config).await;
    let holding = p.start("hang", vec![], quick()).await;

    let echo = || p.invocation("echo", vec![json!(1)], quick());
    let started = Instant::now();
    let (waited, refused) = tokio::join!(p.pool.start(Lane::Interactive, echo()), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let out = p.pool.start(Lane::Interactive, echo()).await;
        (out, started.elapsed())
    });
    let busy = PluginError::Busy {
        retry_after: Duration::from_secs(1),
    };
    // The second caller finds the queue full and is refused at once…
    assert_eq!(refused.0.err(), Some(busy.clone()));
    assert!(refused.1 < Duration::from_millis(80), "{:?}", refused.1);
    // …the first waits out its 100 ms.
    assert_eq!(waited.err(), Some(busy));
    assert!(started.elapsed() >= Duration::from_millis(100));

    // A re-entrant call from inside the running invocation does not wait.
    let mut nested = p.invocation("echo", vec![json!("nested")], quick());
    nested.reentrant = true;
    let run = p.pool.start(Lane::Interactive, nested).await.unwrap();
    assert_eq!(drive(run).await.0, Ok(json!("nested")));

    // Dropping a running invocation cancels it and frees its runtime.
    drop(holding);
    assert_eq!(p.call("echo", vec![json!(4)], quick()).await, Ok(json!(4)));
}

#[tokio::test]
async fn replicas_load_from_bytecode_and_each_run_setup() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    assert!(p.pool.stats().bytecode_bytes > 0);
    let runs = futures_util::future::join_all(
        (0..3).map(|_| async { p.call("sleepy", vec![json!(2)], quick()).await }),
    )
    .await;
    assert!(runs.iter().all(|r| r == &Ok(json!("ok"))), "{runs:?}");
    let stats = p.pool.stats();
    assert_eq!(stats.created, 3);
    assert_eq!(*p.rec.setups.lock().unwrap(), 3);
    eventually("all idle", || p.pool.stats().idle == 3).await;
}

#[tokio::test]
async fn calls_made_after_a_handler_returns_never_reach_the_next_invocation() {
    let host = host();
    let config = PoolConfig {
        interactive: 1,
        ..PoolConfig::default()
    };
    let p = plugin(&host, config).await;
    let (out, seen) = drive(p.start("leaves_work", vec![], quick()).await).await;
    assert_eq!(out, Ok(json!("done")));
    // "late" is sent once "a" is answered. That can happen before the
    // handler's promise settles (then it is served here) or after (then it
    // is refused): never in the next invocation.
    let first: Vec<&Value> = seen.iter().map(|r| &r.args[0]).collect();
    assert!(
        first == [&json!("a")] || first == [&json!("a"), &json!("late")],
        "{first:?}"
    );

    let (out, seen) = drive(p.start("echo", vec![json!("second")], quick()).await).await;
    assert_eq!(out, Ok(json!("second")));
    assert_eq!(
        seen.iter().map(|r| &r.args).collect::<Vec<_>>(),
        [&vec![json!("second")]]
    );
    // Same runtime both times.
    assert_eq!(p.pool.stats().created, 1);
}

#[tokio::test]
async fn only_the_sdk_can_be_imported_and_node_globals_are_absent() {
    let host = host();
    for source in [
        "import fs from 'fs'; export default { setup() {} };",
        "import { x } from './other.js'; export default { setup() {} };",
    ] {
        let pool = host.pool(
            spec("acme.bad@1.0.0", source, Arc::default()),
            PoolConfig::default(),
        );
        match pool.activate().await {
            Err(PluginError::Load(m)) => assert!(m.contains("resolving module"), "{m}"),
            other => panic!("{other:?}"),
        }
    }
    let p = plugin(&host, PoolConfig::default()).await;
    let out = p.call("globals", vec![], quick()).await.unwrap();
    for (name, kind) in out.as_object().unwrap() {
        assert_eq!(kind, "undefined", "{name} is available");
    }
}

#[tokio::test]
async fn setup_errors_fail_activation() {
    let host = host();
    let cases = [
        (
            "export default { setup() { throw new Error('boom'); } };",
            "Error: boom",
        ),
        (
            "export default { async setup(ctx) { await ctx.docs.get('Note', 'N-1'); } };",
            "NotAvailableDuringSetup: ctx.docs.get can't be called during setup()",
        ),
        (
            "export const setup = () => {};",
            "export default definePlugin",
        ),
        ("export default { setup() { while (true) {} } };", "CPU"),
    ];
    for (source, expected) in cases {
        let pool = host.pool(
            spec("acme.bad@1.0.0", source, Arc::default()),
            PoolConfig::default(),
        );
        match pool.activate().await {
            Err(PluginError::Load(m)) => {
                assert!(m.contains(expected), "{m:?} should mention {expected:?}")
            }
            other => panic!("{source}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_closed_pool_refuses_new_invocations() {
    let host = host();
    let p = plugin(&host, PoolConfig::default()).await;
    p.pool.close();
    assert_eq!(p.pool.stats().idle, 0);
    let inv = p.invocation("echo", vec![json!(1)], quick());
    assert_eq!(
        p.pool.start(Lane::Interactive, inv).await.err(),
        Some(PluginError::Closed)
    );
}
