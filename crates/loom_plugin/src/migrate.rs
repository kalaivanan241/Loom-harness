//! Data migrations. `migrations/<version>.ts` exports `up(ctx)` and,
//! optionally, `down(ctx)`; the builder turns each into
//! `dist/migrations/<version>.js`. Upgrading runs the `up`s after the
//! installed version, up to the new one, in the changeset's transaction
//! (after the schema change); rolling back runs the `down`s in reverse,
//! before the schema is rolled back. Uninstalling with `delete_data` runs
//! every `down` first.
//!
//! A migration runs as the plugin's service user with the version's
//! approved permissions, in the transaction phase (no outside calls), with
//! the job CPU limit. Document hooks don't run during migrations.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use loom_core::context::RequestContext;
use loom_core::doctype::controller::NoopHookRunner;
use semver::Version;
use serde_json::{json, Value};
use sqlx::PgConnection;

use crate::breaker::{Breaker, BreakerConfig};
use crate::error::HostError;
use crate::limits::{InvocationLimits, RuntimeLimits};
use crate::package::Package;
use crate::pool::{Invocation, Lane, PluginHost, PoolConfig};
use crate::registry::{ActivePlugin, Registry};
use crate::runtime::{Bindings, HostRequest, PluginSpec};
use crate::serve::{self, CallEnv, Conn, Phase};

const LIMITS: InvocationLimits = InvocationLimits {
    cpu: Duration::from_secs(60),
    wall: Duration::from_secs(300),
    host_calls: 1_000_000,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

fn host() -> Result<&'static Arc<PluginHost>, String> {
    static HOST: OnceLock<Arc<PluginHost>> = OnceLock::new();
    if let Some(h) = HOST.get() {
        return Ok(h);
    }
    let h = Arc::new(PluginHost::new(Default::default()).map_err(|e| e.to_string())?);
    Ok(HOST.get_or_init(|| h))
}

/// The versions an upgrade from `from` to `pkg`'s version runs, in order.
pub fn between(pkg: &Package, from: &Version) -> Vec<Version> {
    pkg.migrations
        .keys()
        .filter(|v| *v > from && *v <= &pkg.manifest.version)
        .cloned()
        .collect()
}

/// Collects `ctx.migration.steps(up, down)`.
#[derive(Default)]
struct Steps(Mutex<Option<(Option<u32>, Option<u32>)>>);

impl Bindings for Steps {
    fn sync_methods(&self) -> Vec<String> {
        vec!["migration.steps".into()]
    }

    fn call(&self, r: &HostRequest, in_setup: bool) -> Result<Value, HostError> {
        match (r.service.as_str(), r.method.as_str(), in_setup) {
            ("migration", "steps", true) => Ok(Value::Null),
            (s, m, _) => Err(HostError::new(
                "NotFound",
                format!("{s}.{m} isn't available in a migration"),
            )),
        }
    }

    fn finish(&self, calls: &[HostRequest]) -> Result<(), String> {
        let handler = |v: Option<&Value>| v.and_then(|v| v["$handler"].as_u64()).map(|n| n as u32);
        let found = calls
            .iter()
            .find(|c| c.method == "steps")
            .map(|c| (handler(c.args.first()), handler(c.args.get(1))));
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = found;
        Ok(())
    }
}

/// Run one step of `pkg`'s migration for `version` on `conn`.
pub async fn run(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    pkg: &Package,
    version: &Version,
    direction: Direction,
) -> Result<(), String> {
    let name = pkg.manifest.name().to_string();
    let Some(source) = pkg.migrations.get(version) else {
        return Ok(());
    };
    let steps = Arc::new(Steps::default());
    let spec = PluginSpec {
        id: format!("{name}@{version}-migration"),
        source: source.as_str().into(),
        plugin: json!({ "name": name, "version": pkg.manifest.version.to_string(), "namespace": pkg.manifest.namespace() }),
        settings: json!({}),
        limits: RuntimeLimits::default(),
        bindings: steps.clone(),
        modules: Vec::new(),
    };
    let pool = host()?.pool(
        spec,
        PoolConfig {
            interactive: 1,
            background: 1,
            ..PoolConfig::default()
        },
    );
    pool.activate()
        .await
        .map_err(|e| format!("migration {version} didn't load: {e}"))?;
    let found = *steps.0.lock().unwrap_or_else(|e| e.into_inner());
    let Some((up, down)) = found else {
        pool.close();
        return Err(format!("migration {version} doesn't export up()"));
    };
    let handler = match direction {
        Direction::Up => up,
        Direction::Down => down,
    };
    let Some(handler) = handler else {
        pool.close();
        return Ok(()); // no down(): nothing to undo
    };

    // The DocTypes as the new version defines them.
    let registry = Arc::new(ctx.registry.deep_clone().await);
    for meta in &pkg.doctypes {
        registry.register(meta.clone()).await;
    }
    let owned = pkg.doctype_names();
    let active = Arc::new(ActivePlugin {
        manifest: Arc::new(pkg.manifest.clone()),
        grant: pkg
            .manifest
            .permissions
            .grant(&name, &pkg.manifest.version.to_string(), &owned),
        owned_doctypes: owned,
        registrations: Vec::new(),
        secret_key: None,
        breaker: Arc::new(Breaker::new(BreakerConfig::default())),
        recorder: None,
        usage: Default::default(),
        http: Arc::new(crate::outbound::Mocks::default()),
        llm: None,
        pool: pool.clone(),
    });
    let base = RequestContext::system(ctx.pool().clone(), registry);
    let services = Registry::new();
    let env = CallEnv::new(
        serve::service_user(&base, &active),
        &NoopHookRunner,
        Phase::InTransaction,
        active.clone(),
        &services,
    );
    let out = serve::invoke(
        &mut Conn::Tx(conn),
        &env,
        Lane::Background,
        Invocation::new(handler, vec![], LIMITS),
    )
    .await;
    pool.close();
    let step = match direction {
        Direction::Up => "up",
        Direction::Down => "down",
    };
    out.map(|_| ())
        .map_err(|e| format!("migration {version} {step}(): {e}"))
}
