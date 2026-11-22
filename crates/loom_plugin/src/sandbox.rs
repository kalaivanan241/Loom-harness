//! An isolated copy of a site in one Postgres schema of its database: the
//! system tables, the given DocTypes, a plugin host and manager of its own,
//! hooks, a queue worker and a scheduler on a test clock, HTTP mocks and a
//! secret key of its own. Every query Loom makes uses unqualified table
//! names, so a pool whose connections set `search_path` to the schema is a
//! complete site. Plugin tests (`harness`) use one for a run; a Studio
//! session keeps one while it is open.

use std::sync::Arc;
use std::time::Duration;

use loom_core::context::RequestContext;
use loom_core::doctype::hook_runner::RhaiHookRunner;
use loom_core::doctype::meta::Meta;
use loom_core::doctype::DocTypeRegistry;
use loom_queue::{Scheduler, TestClock, Worker};
use sqlx::PgPool;

use crate::hook_runner::CompositeHookRunner;
use crate::jobs::PluginJobs;
use crate::manager::{ManagerConfig, PluginManager};
use crate::outbound::{Mocks, Transport};
use crate::pool::PluginHost;
use crate::secrets::SecretKey;

pub struct Sandbox {
    pub schema: String,
    /// The real site's pool (to drop the schema with).
    site: PgPool,
    /// Connections into the schema.
    pub pool: PgPool,
    pub registry: Arc<DocTypeRegistry>,
    pub host: Arc<PluginHost>,
    pub manager: PluginManager,
    pub hooks: Arc<CompositeHookRunner>,
    pub jobs: Arc<PluginJobs>,
    pub scheduler: Scheduler,
    pub worker: Worker,
    pub clock: Arc<TestClock>,
    pub key: Arc<SecretKey>,
    /// Canned HTTP responses; `http` is what plugins' fetches go through.
    pub mocks: Arc<Mocks>,
    /// The DocTypes in the schema.
    pub tables: std::sync::Mutex<Vec<String>>,
}

/// A schema name: `prefix` and 12 random hex characters.
fn schema_name(prefix: &str) -> String {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    format!("{prefix}_{}", &crate::package::sha256_hex(&b)[..12])
}

impl Sandbox {
    /// A new schema named `<prefix>_<random>` with the system tables and
    /// `metas`. Plugins' HTTP goes to `http`, or to the mocks.
    pub async fn create(
        site: &PgPool,
        prefix: &str,
        metas: Vec<Meta>,
        http: Option<Arc<dyn Transport>>,
        mocks: Arc<Mocks>,
    ) -> Result<Sandbox, String> {
        let schema = schema_name(prefix);
        sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
            .execute(site)
            .await
            .map_err(|e| format!("can't create a sandbox schema: {e}"))?;
        let built = Self::build(site, &schema, metas, http, mocks).await;
        if built.is_err() {
            let _ = sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
                .execute(site)
                .await;
        }
        built
    }

    async fn build(
        site: &PgPool,
        schema: &str,
        metas: Vec<Meta>,
        http: Option<Arc<dyn Transport>>,
        mocks: Arc<Mocks>,
    ) -> Result<Sandbox, String> {
        let options = (*site.connect_options())
            .clone()
            .options([("search_path", schema)]);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .map_err(|e| e.to_string())?;
        let e = |e: loom_core::error::LoomError| e.to_string();
        loom_core::db::migrate::migrate_system_tables(&pool)
            .await
            .map_err(e)?;
        let registry = Arc::new(DocTypeRegistry::new());
        registry.register(Meta::doctype_meta()).await;
        let mut tables = Vec::new();
        for meta in metas.iter().filter(|m| m.name != "DocType") {
            loom_core::db::migrate::migrate_doctype(&pool, meta)
                .await
                .map_err(e)?;
            registry.register(meta.clone()).await;
            tables.push(meta.name.clone());
        }

        let host = Arc::new(PluginHost::new(Default::default()).map_err(|e| e.to_string())?);
        let key = Arc::new(SecretKey::generate().0);
        let config = ManagerConfig {
            http: http.unwrap_or_else(|| mocks.clone()),
            record: true,
            // Studio reloads its plugin in place, as `loom plugin dev` does.
            dev: true,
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
        let jobs = Arc::new(PluginJobs::new(
            manager.registry().clone(),
            hooks.clone(),
            base,
        ));
        let clock = Arc::new(TestClock::at(chrono::Utc::now()));
        let mut scheduler = Scheduler::new(Arc::new(pool.clone())).with_clock(clock.clone());
        scheduler.add_source(jobs.clone());
        let worker = Worker::new(Arc::new(pool.clone()), registry.clone(), "default")
            .with_hooks(hooks.clone(), Default::default())
            .with_external(jobs.clone());
        Ok(Sandbox {
            schema: schema.to_string(),
            site: site.clone(),
            pool,
            registry,
            host,
            manager,
            hooks,
            jobs,
            scheduler,
            worker,
            clock,
            key,
            mocks,
            tables: std::sync::Mutex::new(tables),
        })
    }

    /// Create (or alter) `metas`' tables in the schema and register them.
    pub async fn add_doctypes(&self, metas: &[Meta]) -> Result<(), String> {
        for meta in metas {
            loom_core::db::migrate::migrate_doctype(&self.pool, meta)
                .await
                .map_err(|e| e.to_string())?;
            self.registry.register(meta.clone()).await;
            let mut tables = self.tables.lock().unwrap();
            if !tables.contains(&meta.name) {
                tables.push(meta.name.clone());
            }
        }
        Ok(())
    }

    /// The DocTypes in the schema now.
    pub fn table_names(&self) -> Vec<String> {
        self.tables.lock().unwrap().clone()
    }

    /// Acting as the sandbox's Administrator.
    pub fn system(&self) -> RequestContext {
        RequestContext::system(self.pool.clone(), self.registry.clone())
    }

    /// Stop its plugins, close its pool and drop the schema.
    pub async fn destroy(self) {
        for s in self.manager.status().await {
            let _ = self.manager.disable(&s.name, Default::default()).await;
        }
        self.pool.close().await;
        let _ = sqlx::query(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .execute(&self.site)
            .await;
    }
}
