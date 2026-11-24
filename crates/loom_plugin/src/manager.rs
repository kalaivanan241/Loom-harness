//! Installed plugins, their dependency graph and their lifecycle in this
//! process. Activation runs in dependency order; deactivation stops
//! dependents first; disabling verifies that nothing stays registered.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use loom_core::context::RequestContext;
use loom_core::doctype::controller::HookRunner;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::bindings::PluginBindings;
use crate::breaker::{Breaker, BreakerConfig};
use crate::limits::{InvocationLimits, RuntimeLimits};
use crate::manifest::ValidManifest;
use crate::pool::Lane;
use crate::pool::{Invocation, PluginHost, PoolConfig};
use crate::registry::{ActivePlugin, Kind, Registry};
use crate::runtime::PluginSpec;
use crate::secrets::SecretKey;
use crate::serve::{self, CallEnv, Conn, Phase};

#[derive(Debug, Clone)]
pub struct ManagerConfig {
    pub pool: PoolConfig,
    pub limits: RuntimeLimits,
    /// How long disabling waits for running invocations before cancelling.
    pub drain: Duration,
    /// The site's encryption key, for `ctx.secrets`.
    pub secret_key: Option<Arc<SecretKey>>,
    pub breaker: BreakerConfig,
    /// Record each plugin's calls and the handlers that ran (the test
    /// harness).
    pub record: bool,
    /// The site is in developer_mode: `loom plugin dev` may load plugins
    /// in memory.
    pub dev: bool,
    /// Where `ctx.http.fetch` goes: the network, or mocks.
    pub http: Arc<dyn crate::outbound::Transport>,
    /// Scripted model replies for `ctx.llm.run` (tests and sandboxes).
    pub llm: Option<Arc<crate::llm::LlmMocks>>,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        Self {
            pool: PoolConfig::default(),
            limits: RuntimeLimits::default(),
            drain: Duration::from_secs(10),
            secret_key: None,
            breaker: BreakerConfig::default(),
            record: false,
            dev: false,
            http: Arc::new(crate::outbound::Network::new(Arc::new(
                crate::outbound::SystemLookup,
            ))),
            llm: None,
        }
    }
}

pub struct InstallRequest {
    pub manifest: ValidManifest,
    /// `dist/server.js`.
    pub source: String,
    /// The DocTypes the package defines; `doc:<action>:*` covers these.
    pub owned_doctypes: Vec<String>,
    pub settings: Value,
}

/// What happens to a plugin's queued jobs when it is disabled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JobsOnDisable {
    /// Leave them queued; they run if the plugin is enabled again.
    #[default]
    Keep,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Activated(String),
    Deactivated { plugin: String, reason: String },
    Failed { plugin: String, error: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginStatus {
    pub name: String,
    pub version: String,
    /// What the admin chose.
    pub enabled: bool,
    /// What is running in this process.
    pub active: bool,
    /// Required services with no provider, e.g. `acme.greeter@1`.
    pub waiting_for: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ManagerError {
    #[error("{0} is not installed")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("installing {plugin} would create a dependency cycle: {}", path.join(" → "))]
    Cycle { plugin: String, path: Vec<String> },
    #[error("{plugin} could not be activated: {error}")]
    Activation { plugin: String, error: String },
    #[error("{plugin} left registrations behind after it was disabled: {}", entries.join(", "))]
    Leak {
        plugin: String,
        entries: Vec<String>,
    },
    #[error("database error: {0}")]
    Db(String),
}

struct Installed {
    manifest: Arc<ValidManifest>,
    source: Arc<str>,
    owned: Vec<String>,
    settings: Value,
    enabled: bool,
    active: Option<Arc<ActivePlugin>>,
    error: Option<String>,
    /// Loaded by `loom plugin dev`: in memory only, never in `__plugin`.
    dev: bool,
}

type Plugins = BTreeMap<String, Installed>;

pub struct PluginManager {
    host: Arc<PluginHost>,
    db: PgPool,
    registry: Arc<Registry>,
    config: ManagerConfig,
    plugins: tokio::sync::Mutex<Plugins>,
    /// Where `service:available` / `service:unavailable` handlers run; set
    /// with [`PluginManager::set_event_context`].
    events: std::sync::RwLock<Option<EventContext>>,
    /// Told whenever what is active changes (MCP's tool list follows it).
    changed: tokio::sync::broadcast::Sender<()>,
}

#[derive(Clone)]
struct EventContext {
    hooks: Arc<dyn HookRunner>,
    base: RequestContext,
}

/// A provider came or went.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ServiceEvent {
    event: &'static str,
    key: String,
    provider: String,
}

impl std::fmt::Debug for PluginManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginManager").finish_non_exhaustive()
    }
}

impl PluginManager {
    pub fn new(host: Arc<PluginHost>, db: PgPool, config: ManagerConfig) -> Self {
        Self {
            host,
            db,
            registry: Arc::new(Registry::new()),
            config,
            plugins: tokio::sync::Mutex::default(),
            events: std::sync::RwLock::default(),
            changed: tokio::sync::broadcast::channel(16).0,
        }
    }

    /// A message each time plugins are activated or deactivated here.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.changed.subscribe()
    }

    /// Let `ctx.on("service:available" | "service:unavailable")` handlers
    /// run: saves they make run `hooks`, and `base` supplies the database
    /// and DocTypes for the plugin's service user.
    pub fn set_event_context(&self, hooks: Arc<dyn HookRunner>, base: RequestContext) {
        *self.events.write().unwrap_or_else(|e| e.into_inner()) =
            Some(EventContext { hooks, base });
    }

    /// Run the handlers of plugins that use a key optionally, as each one's
    /// service user. A failing handler is logged; it changes nothing else.
    async fn notify(&self, events: Vec<ServiceEvent>) {
        let _ = self.changed.send(());
        let Some(cx) = self
            .events
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return;
        };
        for ev in events {
            for handler in self.registry.events(ev.event) {
                let plugin = &handler.plugin;
                let uses = plugin.manifest.optional.iter().any(|r| r.key == ev.key);
                if !uses || plugin.name() == ev.provider {
                    continue;
                }
                let env = CallEnv::new(
                    serve::service_user(&cx.base, plugin),
                    cx.hooks.as_ref(),
                    Phase::Free,
                    plugin.clone(),
                    &self.registry,
                );
                let arg = json!({ "event": ev.event, "key": ev.key, "provider": ev.provider });
                let inv =
                    Invocation::new(handler.id, vec![arg], Phase::Free.limits(Lane::Interactive));
                let pool = cx.base.pool().clone();
                if let Err(e) =
                    serve::invoke(&mut Conn::Pool(&pool), &env, Lane::Interactive, inv).await
                {
                    tracing::warn!(plugin = %plugin.name(), "{} handler for {} failed: {}", ev.event, ev.key, e);
                }
            }
        }
    }

    /// The site's key for plugin secrets, if it has one.
    pub fn secret_key(&self) -> Option<&Arc<SecretKey>> {
        self.config.secret_key.as_ref()
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    /// Add a plugin, disabled. Refused if its name or namespace is taken or
    /// its `requires` would create a dependency cycle.
    pub async fn install(&self, req: InstallRequest) -> Result<(), ManagerError> {
        let mut plugins = self.plugins.lock().await;
        let name = req.manifest.name().to_string();
        if plugins.contains_key(&name) {
            return Err(ManagerError::Conflict(format!(
                "{name} is already installed"
            )));
        }
        if let Some((other, _)) = plugins
            .iter()
            .find(|(_, p)| p.manifest.namespace() == req.manifest.namespace())
        {
            return Err(ManagerError::Conflict(format!(
                "namespace '{}' is already used by {other}",
                req.manifest.namespace()
            )));
        }
        let mut graph: Vec<&ValidManifest> = plugins.values().map(|p| &*p.manifest).collect();
        graph.push(&req.manifest);
        if let Some(path) = find_cycle(&graph) {
            return Err(ManagerError::Cycle { plugin: name, path });
        }
        plugins.insert(
            name,
            Installed {
                manifest: Arc::new(req.manifest),
                source: req.source.into(),
                owned: req.owned_doctypes,
                settings: req.settings,
                enabled: false,
                active: None,
                error: None,
                dev: false,
            },
        );
        Ok(())
    }

    /// Remove a disabled plugin.
    pub async fn uninstall(&self, name: &str) -> Result<(), ManagerError> {
        let mut plugins = self.plugins.lock().await;
        match plugins.get(name) {
            None => Err(ManagerError::NotFound(name.into())),
            Some(p) if p.enabled => Err(ManagerError::Conflict(format!(
                "disable {name} before uninstalling it"
            ))),
            Some(_) => {
                plugins.remove(name);
                // Jobs kept while it was disabled can never run now.
                loom_queue::queue::cancel_owned(&self.db, &format!("plugin:{name}"))
                    .await
                    .map_err(|e| ManagerError::Db(e.to_string()))?;
                Ok(())
            }
        }
    }

    /// Enable a plugin. It activates now if everything it requires is
    /// available, and later (when a provider appears) if not. An error in
    /// its module or `setup` leaves it disabled.
    pub async fn enable(&self, name: &str) -> Result<Vec<Change>, ManagerError> {
        let mut plugins = self.plugins.lock().await;
        let p = plugins
            .get_mut(name)
            .ok_or_else(|| ManagerError::NotFound(name.into()))?;
        p.enabled = true;
        p.error = None;
        let (mut changes, mut events) = (Vec::new(), Vec::new());
        self.reconcile(&mut plugins, &mut changes, &mut events)
            .await;
        self.notify(events).await;
        let p = &plugins[name];
        if let (None, Some(error)) = (&p.active, p.error.clone()) {
            if let Some(p) = plugins.get_mut(name) {
                p.enabled = false;
            }
            return Err(ManagerError::Activation {
                plugin: name.into(),
                error,
            });
        }
        Ok(changes)
    }

    /// Disable a plugin, after deactivating every plugin that requires a
    /// service it provides. Those stay enabled and come back with it.
    pub async fn disable(
        &self,
        name: &str,
        jobs: JobsOnDisable,
    ) -> Result<Vec<Change>, ManagerError> {
        let mut plugins = self.plugins.lock().await;
        let p = plugins
            .get_mut(name)
            .ok_or_else(|| ManagerError::NotFound(name.into()))?;
        p.enabled = false;
        let (mut changes, mut events) = (Vec::new(), Vec::new());
        let out = self
            .deactivate_tree(&mut plugins, name, "disabled", &mut changes, &mut events)
            .await;
        self.notify(events).await;
        if jobs == JobsOnDisable::Cancel {
            loom_queue::queue::cancel_owned(&self.db, &format!("plugin:{name}"))
                .await
                .map_err(|e| ManagerError::Db(e.to_string()))?;
        }
        out.map(|()| changes)
    }

    /// New settings: setup runs again with them.
    pub async fn set_settings(
        &self,
        name: &str,
        settings: Value,
    ) -> Result<Vec<Change>, ManagerError> {
        let mut plugins = self.plugins.lock().await;
        let p = plugins
            .get_mut(name)
            .ok_or_else(|| ManagerError::NotFound(name.into()))?;
        p.settings = settings;
        p.error = None;
        let (mut changes, mut events) = (Vec::new(), Vec::new());
        self.deactivate_tree(
            &mut plugins,
            name,
            "settings changed",
            &mut changes,
            &mut events,
        )
        .await?;
        self.reconcile(&mut plugins, &mut changes, &mut events)
            .await;
        self.notify(events).await;
        Ok(changes)
    }

    pub async fn status(&self) -> Vec<PluginStatus> {
        let plugins = self.plugins.lock().await;
        plugins
            .iter()
            .map(|(name, p)| PluginStatus {
                name: name.clone(),
                version: p.manifest.version.to_string(),
                enabled: p.enabled,
                active: p.active.is_some(),
                waiting_for: match p.active {
                    Some(_) => Vec::new(),
                    None => self.missing(&p.manifest),
                },
                error: p.error.clone(),
            })
            .collect()
    }

    pub fn dev_mode(&self) -> bool {
        self.config.dev
    }

    /// `loom plugin dev`: run this build now, in memory, replacing the
    /// previous one. Only for plugins that aren't installed, and only in
    /// developer mode; nothing is stored, and a restart forgets it.
    pub async fn load_dev(&self, req: InstallRequest) -> Result<Vec<Change>, ManagerError> {
        if !self.config.dev {
            return Err(ManagerError::Conflict(
                "plugins can only be loaded for development in developer_mode".into(),
            ));
        }
        let mut plugins = self.plugins.lock().await;
        let name = req.manifest.name().to_string();
        let (mut changes, mut events) = (Vec::new(), Vec::new());
        match plugins.get(&name) {
            Some(p) if !p.dev => {
                return Err(ManagerError::Conflict(format!(
                    "{name} is installed; development loading is for plugins that aren't"
                )))
            }
            Some(_) => {
                self.deactivate_tree(&mut plugins, &name, "reloaded", &mut changes, &mut events)
                    .await?;
                plugins.remove(&name);
            }
            None => {}
        }
        plugins.insert(
            name.clone(),
            Installed {
                manifest: Arc::new(req.manifest),
                source: req.source.into(),
                owned: req.owned_doctypes,
                settings: req.settings,
                enabled: true,
                active: None,
                error: None,
                dev: true,
            },
        );
        self.reconcile(&mut plugins, &mut changes, &mut events)
            .await;
        self.notify(events).await;
        if let Some(error) = plugins[&name].error.clone() {
            plugins.remove(&name);
            return Err(ManagerError::Activation {
                plugin: name,
                error,
            });
        }
        Ok(changes)
    }

    /// Bring this process in line with `__plugin` (after a changeset, the
    /// circuit breaker or an admin changed it, here or in another process):
    /// load new and upgraded versions from their packages, apply state and
    /// settings, drop uninstalled plugins, then activate what is ready.
    pub async fn sync(&self) -> Result<Vec<Change>, ManagerError> {
        let db = |e: sqlx::Error| ManagerError::Db(e.to_string());
        // name, version, state, why disabled, package, settings
        type Stored = (
            String,
            String,
            String,
            Option<String>,
            String,
            Option<Value>,
        );
        let rows: Vec<Stored> = sqlx::query_as(
            "SELECT p.name, p.version, p.state, p.disabled_reason, v.package_sha256, s.value \
             FROM \"__plugin\" p JOIN \"__plugin_version\" v ON v.plugin = p.name AND v.version = p.version \
             LEFT JOIN \"__plugin_settings\" s ON s.plugin = p.name ORDER BY p.name",
        )
        .fetch_all(&self.db)
        .await
        .map_err(db)?;

        let mut plugins = self.plugins.lock().await;
        let (mut changes, mut events) = (Vec::new(), Vec::new());
        let gone: Vec<String> = plugins
            .keys()
            .filter(|k| !rows.iter().any(|r| &r.0 == *k) && !plugins[*k].dev)
            .cloned()
            .collect();
        for name in gone {
            self.deactivate_tree(
                &mut plugins,
                &name,
                "uninstalled",
                &mut changes,
                &mut events,
            )
            .await?;
            plugins.remove(&name);
        }
        for (name, version, state, reason, sha, settings) in rows {
            let settings = settings.unwrap_or_else(|| json!({}));
            let stale = plugins
                .get(&name)
                .is_none_or(|p| p.manifest.version.to_string() != version);
            if stale {
                let why = format!("upgraded to {version}");
                self.deactivate_tree(&mut plugins, &name, &why, &mut changes, &mut events)
                    .await?;
                plugins.remove(&name);
                let mut conn = self.db.acquire().await.map_err(db)?;
                let pkg = match crate::package::load(&mut conn, &sha).await.map_err(db)? {
                    Some(bytes) => crate::package::read(&bytes).map_err(|e| e.join("; ")),
                    None => Err(format!("package {sha} is missing")),
                };
                match pkg {
                    Ok(pkg) => {
                        plugins.insert(
                            name.clone(),
                            Installed {
                                owned: pkg.doctype_names(),
                                manifest: Arc::new(pkg.manifest),
                                source: pkg.server_js.into(),
                                settings: settings.clone(),
                                enabled: false,
                                active: None,
                                error: None,
                                dev: false,
                            },
                        );
                    }
                    Err(e) => {
                        tracing::error!(plugin = %name, "can't load {version}: {}", e);
                        changes.push(Change::Failed {
                            plugin: name,
                            error: e,
                        });
                        continue;
                    }
                }
            } else if plugins[&name].settings != settings {
                self.deactivate_tree(
                    &mut plugins,
                    &name,
                    "settings changed",
                    &mut changes,
                    &mut events,
                )
                .await?;
                if let Some(p) = plugins.get_mut(&name) {
                    p.settings = settings;
                    p.error = None;
                }
            }
            let enabled = state == "enabled";
            let was = plugins[&name].enabled;
            if was && !enabled {
                let why = reason.unwrap_or_else(|| "disabled".into());
                if let Some(p) = plugins.get_mut(&name) {
                    p.enabled = false;
                }
                self.deactivate_tree(&mut plugins, &name, &why, &mut changes, &mut events)
                    .await?;
            } else if enabled && !was {
                if let Some(p) = plugins.get_mut(&name) {
                    p.enabled = true;
                    p.error = None;
                }
            }
        }
        self.reconcile(&mut plugins, &mut changes, &mut events)
            .await;
        self.notify(events).await;
        Ok(changes)
    }

    /// Sync now, then again whenever `loom_plugins_changed` is notified
    /// (and every minute, in case a notification was missed).
    pub fn spawn_sync(self: &Arc<Self>) {
        let flusher = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                flusher.flush_usage().await;
            }
        });
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                match sqlx::postgres::PgListener::connect_with(&me.db).await {
                    Ok(mut listener) => match listener.listen("loom_plugins_changed").await {
                        Ok(()) => loop {
                            if let Err(e) = me.sync().await {
                                tracing::error!("syncing plugins failed: {}", e);
                            }
                            let next =
                                tokio::time::timeout(Duration::from_secs(60), listener.recv())
                                    .await;
                            if matches!(next, Ok(Err(_))) {
                                break;
                            }
                        },
                        Err(e) => tracing::warn!("plugins: LISTEN failed: {}", e),
                    },
                    Err(e) => tracing::warn!("plugins: no listener: {}", e),
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    /// Write every active plugin's usage since the last flush.
    pub async fn flush_usage(&self) {
        let active: Vec<Arc<ActivePlugin>> = {
            let plugins = self.plugins.lock().await;
            plugins.values().filter_map(|p| p.active.clone()).collect()
        };
        for plugin in active {
            if let Err(e) = crate::usage::flush(&self.db, &plugin).await {
                tracing::warn!(plugin = %plugin.name(), "recording usage failed: {}", e);
            }
        }
    }

    /// The running version of `name`, if it is active.
    pub async fn active(&self, name: &str) -> Option<Arc<ActivePlugin>> {
        self.plugins.lock().await.get(name)?.active.clone()
    }

    /// A one-off copy of active plugin `name` running `source` instead of
    /// its own code (Studio's `run_code`): the same manifest, grant, owned
    /// DocTypes, settings, secrets, HTTP and recorder, registered nowhere.
    /// `source`'s setup may register jobs whatever the plugin requires, but
    /// every host call is checked against the plugin's own manifest. Close
    /// its pool when done.
    pub async fn scratch(&self, name: &str, source: String) -> Result<Arc<ActivePlugin>, String> {
        let (real, settings) = {
            let plugins = self.plugins.lock().await;
            let p = plugins
                .get(name)
                .ok_or_else(|| format!("{name} isn't loaded"))?;
            let active = p
                .active
                .clone()
                .ok_or_else(|| format!("{name} isn't active"))?;
            (active, p.settings.clone())
        };
        let m = &real.manifest;
        let mut for_setup = (**m).clone();
        if !for_setup.declares("queue") {
            for_setup.requires.push(crate::manifest::ServiceReq {
                key: "queue".into(),
                major: 1,
            });
        }
        let bindings = Arc::new(PluginBindings::new(
            Arc::new(for_setup),
            real.owned_doctypes.clone(),
            self.registry.clone(),
        ));
        let spec = PluginSpec {
            id: format!("{}@{}+run", m.name(), m.version),
            source: source.into(),
            plugin: json!({
                "name": m.name(),
                "version": m.version.to_string(),
                "namespace": m.namespace(),
                "title": m.manifest.title,
            }),
            settings,
            limits: self.config.limits,
            bindings: bindings.clone(),
            modules: Vec::new(),
        };
        let pool = self.host.pool(spec, self.config.pool);
        pool.activate().await.map_err(|e| e.to_string())?;
        Ok(Arc::new(ActivePlugin {
            manifest: m.clone(),
            grant: real.grant.clone(),
            owned_doctypes: real.owned_doctypes.clone(),
            registrations: bindings.registrations().unwrap_or_default(),
            secret_key: real.secret_key.clone(),
            breaker: real.breaker.clone(),
            recorder: real.recorder.clone(),
            usage: Default::default(),
            http: real.http.clone(),
            llm: real.llm.clone(),
            pool,
        }))
    }

    fn missing(&self, m: &ValidManifest) -> Vec<String> {
        m.requires
            .iter()
            .filter(|r| !self.registry.satisfies(r))
            .map(|r| r.to_string())
            .collect()
    }

    /// Activate every enabled plugin whose requirements are met, repeating
    /// as providers come up, so activation follows dependency order.
    async fn reconcile(
        &self,
        plugins: &mut Plugins,
        changes: &mut Vec<Change>,
        events: &mut Vec<ServiceEvent>,
    ) {
        loop {
            let ready: Vec<String> = plugins
                .iter()
                .filter(|(_, p)| p.enabled && p.active.is_none() && p.error.is_none())
                .filter(|(_, p)| self.missing(&p.manifest).is_empty())
                .map(|(name, _)| name.clone())
                .collect();
            let mut progressed = false;
            for name in ready {
                match self.activate_one(&plugins[&name]).await {
                    Ok(active) => {
                        events.extend(provided(&active).map(|key| ServiceEvent {
                            event: "service:available",
                            key,
                            provider: name.clone(),
                        }));
                        if let Some(p) = plugins.get_mut(&name) {
                            p.active = Some(active);
                        }
                        changes.push(Change::Activated(name));
                        progressed = true;
                    }
                    Err(error) => {
                        tracing::error!(plugin = %name, "activation failed: {}", error);
                        if let Some(p) = plugins.get_mut(&name) {
                            p.error = Some(error.clone());
                        }
                        changes.push(Change::Failed {
                            plugin: name,
                            error,
                        });
                    }
                }
            }
            if !progressed {
                return;
            }
        }
    }

    async fn activate_one(&self, p: &Installed) -> Result<Arc<ActivePlugin>, String> {
        let m = &p.manifest;
        let bindings = Arc::new(PluginBindings::new(
            m.clone(),
            p.owned.clone(),
            self.registry.clone(),
        ));
        let spec = PluginSpec {
            id: format!("{}@{}", m.name(), m.version),
            source: p.source.clone(),
            plugin: json!({
                "name": m.name(),
                "version": m.version.to_string(),
                "namespace": m.namespace(),
                "title": m.manifest.title,
            }),
            settings: p.settings.clone(),
            limits: self.config.limits,
            bindings: bindings.clone(),
            modules: Vec::new(),
        };
        let pool = self.host.pool(spec, self.config.pool);
        pool.activate().await.map_err(|e| e.to_string())?;
        let active = Arc::new(ActivePlugin {
            manifest: m.clone(),
            grant: m
                .permissions
                .grant(m.name(), &m.version.to_string(), &p.owned),
            owned_doctypes: p.owned.clone(),
            registrations: bindings.registrations().unwrap_or_default(),
            secret_key: self.config.secret_key.clone(),
            breaker: Arc::new(Breaker::new(self.config.breaker)),
            recorder: self.config.record.then(Default::default),
            usage: Default::default(),
            http: self.config.http.clone(),
            llm: self.config.llm.clone(),
            pool,
        });
        let regs = &active.registrations;
        for (i, reg) in regs.iter().enumerate() {
            if let Err(e) = self.registry.register(&active, reg) {
                for done in regs[..i].iter().rev() {
                    self.registry.dispose(&active, done);
                }
                active.pool.close();
                return Err(e);
            }
        }
        if let Err(e) = self.persist(&active).await {
            for reg in regs.iter().rev() {
                self.registry.dispose(&active, reg);
            }
            active.pool.close();
            return Err(format!("could not record its registrations: {e}"));
        }
        Ok(active)
    }

    /// Deactivate `name` and, first, every active plugin that requires a
    /// service it provides.
    async fn deactivate_tree(
        &self,
        plugins: &mut Plugins,
        name: &str,
        reason: &str,
        changes: &mut Vec<Change>,
        events: &mut Vec<ServiceEvent>,
    ) -> Result<(), ManagerError> {
        let Some(active) = plugins.get(name).and_then(|p| p.active.clone()) else {
            return Ok(());
        };
        let provided: Vec<&str> = active
            .registrations
            .iter()
            .filter(|r| r.kind == Kind::Service)
            .map(|r| r.key.as_str())
            .collect();
        let dependents: Vec<String> = plugins
            .iter()
            .filter(|(n, p)| n.as_str() != name && p.active.is_some())
            .filter(|(_, p)| {
                p.manifest
                    .requires
                    .iter()
                    .any(|r| provided.contains(&r.key.as_str()))
            })
            .map(|(n, _)| n.clone())
            .collect();
        let why = format!("{name} stopped providing {}", provided.join(", "));
        for dependent in dependents {
            Box::pin(self.deactivate_tree(plugins, &dependent, &why, changes, events)).await?;
        }
        if let Some(p) = plugins.get_mut(name) {
            p.active = None;
        }
        changes.push(Change::Deactivated {
            plugin: name.into(),
            reason: reason.into(),
        });
        events.extend(self::provided(&active).map(|key| ServiceEvent {
            event: "service:unavailable",
            key,
            provider: name.into(),
        }));
        self.deactivate_one(&active).await
    }

    /// Stop invocations, run the cleanup function, dispose registrations in
    /// reverse order, drop the runtimes, then check nothing is left.
    async fn deactivate_one(&self, active: &Arc<ActivePlugin>) -> Result<(), ManagerError> {
        let name = active.name();
        if let Err(e) = crate::usage::flush(&self.db, active).await {
            tracing::warn!(plugin = %name, "recording usage failed: {}", e);
        }
        let cleanup = self
            .registry
            .cleanup(name)
            .map(|h| Invocation::new(h.id, vec![], InvocationLimits::INTERACTIVE));
        if let Some(Err(e)) = active.pool.shutdown(self.config.drain, cleanup).await {
            tracing::warn!(plugin = %name, "cleanup() failed: {}", e);
        }
        for reg in active.registrations.iter().rev() {
            self.registry.dispose(active, reg);
        }
        let db = |e: sqlx::Error| ManagerError::Db(e.to_string());
        for reg in active.registrations.iter().rev() {
            sqlx::query("DELETE FROM \"__plugin_registration\" WHERE plugin = $1 AND kind = $2 AND key = $3")
                .bind(name)
                .bind(reg.kind.as_str())
                .bind(&reg.key)
                .execute(&self.db)
                .await
                .map_err(db)?;
        }

        let mut leaks: Vec<String> = self
            .registry
            .entries_for(name)
            .into_iter()
            .map(|(kind, key)| format!("{} {key} (in memory)", kind.as_str()))
            .collect();
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT kind, key FROM \"__plugin_registration\" WHERE plugin = $1 ORDER BY kind, key",
        )
        .bind(name)
        .fetch_all(&self.db)
        .await
        .map_err(db)?;
        leaks.extend(
            rows.iter()
                .map(|(kind, key)| format!("{kind} {key} (in __plugin_registration)")),
        );
        if leaks.is_empty() {
            return Ok(());
        }
        // Remove them either way, so the next activation starts clean.
        self.registry.purge(name);
        sqlx::query("DELETE FROM \"__plugin_registration\" WHERE plugin = $1")
            .bind(name)
            .execute(&self.db)
            .await
            .map_err(db)?;
        tracing::error!(plugin = %name, "registrations leaked after disable: {}", leaks.join(", "));
        match cfg!(debug_assertions) {
            true => Err(ManagerError::Leak {
                plugin: name.into(),
                entries: leaks,
            }),
            false => Ok(()),
        }
    }

    /// Record the registrations. Rows this plugin no longer registers (left
    /// by an older version or a crashed process) are removed.
    async fn persist(&self, active: &ActivePlugin) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin().await?;
        let (kinds, keys): (Vec<&str>, Vec<&str>) = active
            .registrations
            .iter()
            .map(|r| (r.kind.as_str(), r.key.as_str()))
            .unzip();
        sqlx::query(
            "DELETE FROM \"__plugin_registration\" WHERE plugin = $1 \
             AND (kind, key) NOT IN (SELECT * FROM UNNEST($2::text[], $3::text[]))",
        )
        .bind(active.name())
        .bind(&kinds)
        .bind(&keys)
        .execute(&mut *tx)
        .await?;
        for reg in &active.registrations {
            sqlx::query(
                "INSERT INTO \"__plugin_registration\" (plugin, version, kind, key, detail) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (plugin, kind, key) DO UPDATE SET version = EXCLUDED.version, detail = EXCLUDED.detail",
            )
            .bind(active.name())
            .bind(active.version())
            .bind(reg.kind.as_str())
            .bind(&reg.key)
            .bind(&reg.detail)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await
    }
}

/// The service keys a plugin registered with `ctx.provide`.
fn provided(active: &ActivePlugin) -> impl Iterator<Item = String> + '_ {
    active
        .registrations
        .iter()
        .filter(|r| r.kind == Kind::Service)
        .map(|r| r.key.clone())
}

/// A cycle in the `requires` graph, as plugin names from the first plugin
/// back to itself.
pub fn find_cycle(manifests: &[&ValidManifest]) -> Option<Vec<String>> {
    let mut providers: HashMap<&str, Vec<&str>> = HashMap::new();
    for m in manifests {
        for (key, _) in &m.provides {
            providers.entry(key.as_str()).or_default().push(m.name());
        }
    }
    let edges: BTreeMap<&str, Vec<&str>> = manifests
        .iter()
        .map(|m| {
            let to = m
                .requires
                .iter()
                .flat_map(|r| providers.get(r.key.as_str()).cloned().unwrap_or_default())
                .collect();
            (m.name(), to)
        })
        .collect();

    fn visit<'a>(
        node: &'a str,
        edges: &BTreeMap<&'a str, Vec<&'a str>>,
        stack: &mut Vec<&'a str>,
        done: &mut Vec<&'a str>,
    ) -> Option<Vec<String>> {
        if let Some(i) = stack.iter().position(|n| *n == node) {
            let mut path: Vec<String> = stack[i..].iter().map(|s| s.to_string()).collect();
            path.push(node.to_string());
            return Some(path);
        }
        if done.contains(&node) {
            return None;
        }
        stack.push(node);
        for next in edges.get(node).into_iter().flatten() {
            if let Some(path) = visit(next, edges, stack, done) {
                return Some(path);
            }
        }
        stack.pop();
        done.push(node);
        None
    }

    let (mut stack, mut done) = (Vec::new(), Vec::new());
    edges
        .keys()
        .find_map(|n| visit(n, &edges, &mut stack, &mut done))
}
