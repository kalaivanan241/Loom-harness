//! Plugin Studio: sessions where a person (and the Studio agent) builds a
//! plugin against a preview sandbox, never the real site.
//!
//! Each open session has a [`Sandbox`]: a schema with the site's DocTypes
//! and sample data (generated, or an anonymised copy of real rows when the
//! admin allows it for the session), fake secrets, mocked HTTP (real calls
//! only to domains a person approves for the session), and a test clock.
//! Sessions are capped per site and closed after a day idle. Everything
//! that happens in one is recorded in `__studio_event`.

pub mod build;
pub mod dryrun;
mod propose;
pub mod sample;
pub mod workspace;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use loom_core::doctype::meta::Meta;
use loom_core::doctype::DocTypeRegistry;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::outbound::{Mocks, Network, Request, Response, SystemLookup, Transport};
use crate::sandbox::Sandbox;

#[derive(Debug, Clone)]
pub struct StudioConfig {
    /// Open sessions per site.
    pub max_sessions: usize,
    /// A session idle this long is closed.
    pub idle: Duration,
    /// Generated rows per DocType (or copied, when allowed).
    pub sample_rows: usize,
    /// How builds are isolated.
    pub build: build::BuildSandbox,
    /// The most a proposal's dry run may take; it reports how far it got.
    pub dry_run_budget: Duration,
    /// The Studio agent's budget for a whole session (its conversation):
    /// builds, test runs and proposals; tool calls; tokens; estimated cost.
    pub agent_max_builds: u32,
    pub agent_max_tool_calls: u32,
    pub agent_max_tokens: u64,
    pub agent_max_cost_usd: f64,
}

impl Default for StudioConfig {
    fn default() -> Self {
        Self {
            max_sessions: 3,
            idle: Duration::from_secs(24 * 3600),
            sample_rows: 10,
            build: build::BuildSandbox::default(),
            dry_run_budget: Duration::from_secs(60),
            agent_max_builds: 40,
            agent_max_tool_calls: 300,
            agent_max_tokens: 3_000_000,
            agent_max_cost_usd: 10.0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    pub title: String,
    /// Copy an anonymised sample of the real site's rows instead of
    /// generating them (the admin's choice, per session).
    pub real_sample: bool,
    /// An installed plugin to work on (a new version of it).
    pub plugin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StudioError {
    NotFound,
    /// Someone else's session.
    Forbidden,
    /// A rule says no; the message says which.
    Refused(String),
    Internal(String),
}

impl std::fmt::Display for StudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StudioError::NotFound => f.write_str("no such Studio session"),
            StudioError::Forbidden => f.write_str("this Studio session is someone else's"),
            StudioError::Refused(m) | StudioError::Internal(m) => f.write_str(m),
        }
    }
}

fn internal(e: impl std::fmt::Display) -> StudioError {
    StudioError::Internal(e.to_string())
}

/// Plugins' HTTP in a session: mocked, except to domains a person approved
/// for it.
#[derive(Debug)]
pub struct StudioTransport {
    pub mocks: Arc<Mocks>,
    network: Network,
    approved: RwLock<BTreeSet<String>>,
}

impl StudioTransport {
    pub fn new(mocks: Arc<Mocks>, approved: BTreeSet<String>) -> Self {
        Self {
            mocks,
            network: Network::new(Arc::new(SystemLookup)),
            approved: RwLock::new(approved),
        }
    }

    pub fn approve(&self, host: &str) {
        self.approved
            .write()
            .unwrap()
            .insert(host.to_ascii_lowercase());
    }

    pub fn approved(&self) -> Vec<String> {
        self.approved.read().unwrap().iter().cloned().collect()
    }
}

#[async_trait::async_trait]
impl Transport for StudioTransport {
    async fn send(&self, request: Request) -> Result<Response, String> {
        let host = request
            .url
            .host_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let real = self.approved.read().unwrap().contains(&host);
        match real {
            true => self.network.send(request).await,
            false => self.mocks.send(request).await,
        }
    }
}

/// An open Studio session and its sandbox.
pub struct Session {
    pub id: String,
    pub user: String,
    pub sandbox: Sandbox,
    pub transport: Arc<StudioTransport>,
    /// Secret name → the fake value the sandbox holds for it.
    fake_secrets: Mutex<BTreeMap<String, String>>,
    /// The last build, when it passed: what loading and tests use.
    pub last_build: tokio::sync::Mutex<Option<build::BuildOutput>>,
    /// The plugin loaded in the sandbox.
    plugin: Mutex<Option<String>>,
    /// The last test run.
    pub last_tests: tokio::sync::Mutex<Option<crate::harness::Report>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .field("user", &self.user)
            .field("schema", &self.sandbox.schema)
            .finish()
    }
}

impl Session {
    /// The fake value of `plugin`'s secret `name` in this sandbox, made
    /// (and stored, encrypted as usual) the first time it's asked for.
    pub async fn fake_secret(&self, plugin: &str, name: &str) -> Result<String, StudioError> {
        let existing = self.fake_secrets.lock().unwrap().get(name).cloned();
        if let Some(v) = existing {
            return Ok(v);
        }
        let value = format!(
            "fake_{name}_{}",
            &crate::package::sha256_hex(uuid::Uuid::new_v4().as_bytes())[..16]
        );
        crate::secrets::set(&self.sandbox.pool, &self.sandbox.key, plugin, name, &value)
            .await
            .map_err(internal)?;
        self.fake_secrets
            .lock()
            .unwrap()
            .insert(name.to_string(), value.clone());
        Ok(value)
    }

    /// The name of the plugin loaded in the sandbox, if any.
    pub fn plugin(&self) -> Option<String> {
        self.plugin.lock().unwrap().clone()
    }

    /// The last passing build, as a package.
    pub async fn package(&self) -> Result<crate::package::Package, StudioError> {
        let built = self.last_build.lock().await.clone().ok_or_else(|| {
            StudioError::Refused("there is no passing build: build the plugin first".into())
        })?;
        crate::package::read(&crate::package::write(&built.files)).map_err(|e| {
            StudioError::Refused(format!("the build isn't a valid package: {}", e.join("; ")))
        })
    }

    /// Every fake secret value this session holds.
    pub fn fake_secret_values(&self) -> Vec<String> {
        self.fake_secrets
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    /// `text` with every fake secret value replaced by its name, for what
    /// reaches the agent (a second line of defence: the sandbox only holds
    /// fakes in the first place).
    pub fn scrub(&self, text: &str) -> String {
        let secrets = self.fake_secrets.lock().unwrap();
        let mut out = text.to_string();
        for (name, value) in secrets.iter() {
            out = out.replace(value, &format!("[secret {name}]"));
        }
        out
    }
}

/// Something to make happen in a session's sandbox.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Simulation {
    /// Run the hooks for one event on a document, without saving.
    Event {
        doctype: String,
        event: String,
        #[serde(default)]
        doc: Value,
        #[serde(default, rename = "as")]
        who: Value,
    },
    /// Save a new document, with every hook.
    Insert {
        doctype: String,
        doc: Value,
        #[serde(default, rename = "as")]
        who: Value,
    },
    /// Change a document, with every hook.
    Update {
        doctype: String,
        name: String,
        changes: Value,
        #[serde(default, rename = "as")]
        who: Value,
    },
    /// Call one of the plugin's routes (a webhook payload, say).
    Route {
        method: String,
        path: String,
        #[serde(default)]
        body: Value,
        #[serde(default)]
        headers: Value,
        #[serde(default, rename = "as")]
        who: Value,
    },
    /// Run one of the plugin's job handlers now.
    Job {
        name: String,
        #[serde(default)]
        payload: Value,
    },
    /// Move the clock on ("30m", "2h", "1d"): due schedules and queued jobs run.
    Time { advance: String },
}

impl Simulation {
    fn kind(&self) -> &'static str {
        match self {
            Simulation::Event { .. } => "event",
            Simulation::Insert { .. } => "insert",
            Simulation::Update { .. } => "update",
            Simulation::Route { .. } => "route",
            Simulation::Job { .. } => "job",
            Simulation::Time { .. } => "time",
        }
    }
}

/// The job a `run_code` snippet runs as.
const RUN_JOB: &str = "studio.run";
/// A `run_code` snippet's size.
const MAX_CODE_BYTES: usize = 64 * 1024;
/// How much of a snippet's result comes back.
const MAX_RESULT_BYTES: usize = 32 * 1024;

pub struct Studio {
    site: PgPool,
    registry: Arc<DocTypeRegistry>,
    config: StudioConfig,
    live: tokio::sync::Mutex<HashMap<String, Arc<Session>>>,
}

/// Record something that happened in a session.
pub async fn audit(pool: &PgPool, session: &str, user: &str, kind: &str, detail: Value) {
    let _ = sqlx::query(
        "INSERT INTO \"__studio_event\" (session_id, user_email, kind, detail) VALUES ($1, $2, $3, $4)",
    )
    .bind(session)
    .bind(user)
    .bind(kind)
    .bind(detail)
    .execute(pool)
    .await;
}

impl std::fmt::Debug for Studio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Studio")
            .field("config", &self.config)
            .finish()
    }
}

impl Studio {
    pub fn new(site: PgPool, registry: Arc<DocTypeRegistry>, config: StudioConfig) -> Self {
        Self {
            site,
            registry,
            config,
            live: Default::default(),
        }
    }

    pub fn config(&self) -> &StudioConfig {
        &self.config
    }

    /// Builds, test runs and proposals the agent has made in session `id`.
    pub async fn agent_builds(&self, id: &str) -> u32 {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM \"__studio_event\" WHERE session_id = $1 AND kind = 'agent_tool' \
             AND detail->>'tool' IN ('build', 'run_tests', 'propose_changeset')",
        )
        .bind(id)
        .fetch_one(&self.site)
        .await
        .unwrap_or(0) as u32
    }

    pub fn site(&self) -> &PgPool {
        &self.site
    }

    pub fn site_registry(&self) -> &Arc<DocTypeRegistry> {
        &self.registry
    }

    /// The site's DocTypes, copied into each sandbox.
    async fn site_metas(&self) -> Vec<Meta> {
        let mut metas = Vec::new();
        for name in self.registry.all_doctypes().await {
            if let Ok(m) = self.registry.get_meta(&name).await {
                metas.push(m);
            }
        }
        metas
    }

    /// A new session for `user`, with its sandbox ready.
    pub async fn open(&self, user: &str, options: OpenOptions) -> Result<String, StudioError> {
        let open: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM \"__studio_session\" WHERE status = 'open'")
                .fetch_one(&self.site)
                .await
                .map_err(internal)?;
        if open as usize >= self.config.max_sessions {
            return Err(StudioError::Refused(format!(
                "this site has {open} open Studio sessions, the most it allows; close one first"
            )));
        }
        if let Some(p) = &options.plugin {
            let installed: Option<String> =
                sqlx::query_scalar("SELECT name FROM \"__plugin\" WHERE name = $1")
                    .bind(p)
                    .fetch_optional(&self.site)
                    .await
                    .map_err(internal)?;
            if installed.is_none() {
                return Err(StudioError::Refused(format!("{p} is not installed")));
            }
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let title = match options.title.trim() {
            "" => "New plugin".to_string(),
            t => t.to_string(),
        };
        sqlx::query(
            "INSERT INTO \"__studio_session\" (id, user_email, title, plugin, real_sample) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(user)
        .bind(&title)
        .bind(&options.plugin)
        .bind(options.real_sample)
        .execute(&self.site)
        .await
        .map_err(internal)?;
        match self
            .start(&id, user, options.real_sample, BTreeSet::new())
            .await
        {
            Ok((_, counts)) => {
                if let Some(p) = &options.plugin {
                    workspace::seed_from_installed(&self.site, &id, user, p).await?;
                }
                audit(
                    &self.site,
                    &id,
                    user,
                    "open",
                    json!({ "title": title, "plugin": options.plugin, "real_sample": options.real_sample, "sample": counts }),
                )
                .await;
                Ok(id)
            }
            Err(e) => {
                let _ = sqlx::query("UPDATE \"__studio_session\" SET status = 'failed', closed = NOW() WHERE id = $1")
                    .bind(&id)
                    .execute(&self.site)
                    .await;
                Err(e)
            }
        }
    }

    /// Build a session's sandbox and keep it live.
    async fn start(
        &self,
        id: &str,
        user: &str,
        real_sample: bool,
        approved: BTreeSet<String>,
    ) -> Result<(Arc<Session>, BTreeMap<String, usize>), StudioError> {
        let mocks = Arc::new(Mocks::default());
        let transport = Arc::new(StudioTransport::new(mocks.clone(), approved));
        let sandbox = Sandbox::create(
            &self.site,
            "loom_studio",
            self.site_metas().await,
            Some(transport.clone()),
            mocks,
        )
        .await
        .map_err(StudioError::Internal)?;
        let counts = match real_sample {
            false => sample::generate(&sandbox, self.config.sample_rows).await,
            true => {
                sample::copy_anonymised(
                    &self.site,
                    &self.registry,
                    &sandbox,
                    self.config.sample_rows,
                )
                .await
            }
        };
        let counts = match counts {
            Ok(c) => c,
            Err(e) => {
                sandbox.destroy().await;
                return Err(StudioError::Internal(format!("sample data: {e}")));
            }
        };
        sqlx::query(
            "UPDATE \"__studio_session\" SET schema_name = $2, last_active = NOW() WHERE id = $1",
        )
        .bind(id)
        .bind(&sandbox.schema)
        .execute(&self.site)
        .await
        .map_err(internal)?;
        let session = Arc::new(Session {
            id: id.to_string(),
            user: user.to_string(),
            sandbox,
            transport,
            fake_secrets: Mutex::new(BTreeMap::new()),
            last_build: tokio::sync::Mutex::new(None),
            plugin: Mutex::new(None),
            last_tests: tokio::sync::Mutex::new(None),
        });
        self.live
            .lock()
            .await
            .insert(id.to_string(), session.clone());
        Ok((session, counts))
    }

    /// `user`'s open session `id`, its sandbox rebuilt if this process
    /// doesn't have it (after a restart): the workspace is kept in the
    /// database, the sandbox is fresh.
    pub async fn session(&self, id: &str, user: &str) -> Result<Arc<Session>, StudioError> {
        type Row = (String, String, Option<String>, bool, Value);
        let row: Option<Row> = sqlx::query_as(
            "SELECT user_email, status, schema_name, real_sample, approved_hosts FROM \"__studio_session\" WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.site)
        .await
        .map_err(internal)?;
        let Some((owner, status, schema, real_sample, approved)) = row else {
            return Err(StudioError::NotFound);
        };
        if owner != user {
            return Err(StudioError::Forbidden);
        }
        if status != "open" {
            return Err(StudioError::Refused(format!(
                "this Studio session is {status}"
            )));
        }
        let _ = sqlx::query("UPDATE \"__studio_session\" SET last_active = NOW() WHERE id = $1")
            .bind(id)
            .execute(&self.site)
            .await;
        if let Some(s) = self.live.lock().await.get(id) {
            return Ok(s.clone());
        }
        if let Some(old) = schema {
            let _ = sqlx::query(&format!(
                "DROP SCHEMA IF EXISTS \"{}\" CASCADE",
                old.replace('"', "")
            ))
            .execute(&self.site)
            .await;
        }
        let approved: BTreeSet<String> = approved
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        let (session, counts) = self.start(id, &owner, real_sample, approved).await?;
        audit(&self.site, id, user, "restore", json!({ "sample": counts })).await;
        Ok(session)
    }

    /// Check that session `id` is open and `user`'s (without its sandbox).
    pub async fn owned(&self, id: &str, user: &str) -> Result<(), StudioError> {
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT user_email, status FROM \"__studio_session\" WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.site)
                .await
                .map_err(internal)?;
        match row {
            None => Err(StudioError::NotFound),
            Some((owner, _)) if owner != user => Err(StudioError::Forbidden),
            Some((_, status)) if status != "open" => Err(StudioError::Refused(format!(
                "this Studio session is {status}"
            ))),
            Some(_) => Ok(()),
        }
    }

    /// Close `user`'s session `id`: its sandbox is dropped; its files and
    /// audit log are kept.
    pub async fn close(&self, id: &str, user: &str) -> Result<(), StudioError> {
        let owner: Option<String> =
            sqlx::query_scalar("SELECT user_email FROM \"__studio_session\" WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.site)
                .await
                .map_err(internal)?;
        match owner {
            None => return Err(StudioError::NotFound),
            Some(o) if o != user => return Err(StudioError::Forbidden),
            Some(_) => {}
        }
        self.shut(id, user, "close").await;
        Ok(())
    }

    async fn shut(&self, id: &str, user: &str, why: &str) {
        let live = self.live.lock().await.remove(id);
        let schema = match live {
            Some(s) => {
                let schema = s.sandbox.schema.clone();
                match Arc::try_unwrap(s) {
                    Ok(session) => session.sandbox.destroy().await,
                    // Still in use: drop the schema; the pool goes with the last user.
                    Err(_) => {
                        let _ = sqlx::query(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
                            .execute(&self.site)
                            .await;
                    }
                }
                Some(schema)
            }
            None => None,
        };
        let stored: Option<String> = sqlx::query_scalar(
            "UPDATE \"__studio_session\" SET status = 'closed', closed = NOW() WHERE id = $1 AND status = 'open' RETURNING schema_name",
        )
        .bind(id)
        .fetch_optional(&self.site)
        .await
        .ok()
        .flatten();
        if let Some(old) = stored.filter(|s| Some(s) != schema.as_ref()) {
            let _ = sqlx::query(&format!(
                "DROP SCHEMA IF EXISTS \"{}\" CASCADE",
                old.replace('"', "")
            ))
            .execute(&self.site)
            .await;
        }
        audit(&self.site, id, user, why, json!({})).await;
    }

    /// `user`'s sessions, newest first.
    pub async fn list(&self, user: &str) -> Result<Vec<Value>, StudioError> {
        sqlx::query_scalar(
            "SELECT jsonb_build_object('id', id, 'title', title, 'status', status, 'plugin', plugin, \
             'real_sample', real_sample, 'created', created, 'last_active', last_active) \
             FROM \"__studio_session\" WHERE user_email = $1 ORDER BY created DESC LIMIT 50",
        )
        .bind(user)
        .fetch_all(&self.site)
        .await
        .map_err(internal)
    }

    /// The installed version's sources, when session `id` works on an
    /// installed plugin (for the editor's diff).
    pub async fn installed(&self, id: &str, user: &str) -> Result<Option<Value>, StudioError> {
        self.owned(id, user).await?;
        let plugin: Option<String> =
            sqlx::query_scalar("SELECT plugin FROM \"__studio_session\" WHERE id = $1")
                .bind(id)
                .fetch_one(&self.site)
                .await
                .map_err(internal)?;
        let Some(plugin) = plugin else {
            return Ok(None);
        };
        let version: Option<String> =
            sqlx::query_scalar("SELECT version FROM \"__plugin\" WHERE name = $1")
                .bind(&plugin)
                .fetch_optional(&self.site)
                .await
                .map_err(internal)?;
        let Some(version) = version else {
            return Ok(None);
        };
        let files = workspace::installed_sources(&self.site, &plugin).await?;
        Ok(Some(
            json!({ "plugin": plugin, "version": version, "files": files }),
        ))
    }

    /// Let plugins in session `id` reach `host` for real (a person's
    /// decision, audited).
    pub async fn approve_host(&self, id: &str, user: &str, host: &str) -> Result<(), StudioError> {
        let host = host.trim().to_ascii_lowercase();
        let ok = !host.is_empty()
            && host.len() <= 253
            && host.contains('.')
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        if !ok {
            return Err(StudioError::Refused(format!(
                "'{host}' is not a domain name"
            )));
        }
        let session = self.session(id, user).await?;
        session.transport.approve(&host);
        sqlx::query("UPDATE \"__studio_session\" SET approved_hosts = $2 WHERE id = $1")
            .bind(id)
            .bind(json!(session.transport.approved()))
            .execute(&self.site)
            .await
            .map_err(internal)?;
        audit(
            &self.site,
            id,
            user,
            "http_approved",
            json!({ "host": host }),
        )
        .await;
        Ok(())
    }

    /// Build the workspace of `user`'s session `id` in the build sandbox;
    /// a passing build is what the session loads and tests next.
    pub async fn build(&self, id: &str, user: &str) -> Result<Value, StudioError> {
        let session = self.session(id, user).await?;
        let files = workspace::all(&self.site, id).await?;
        let types = site_types(&session, &files).await;
        let started = std::time::Instant::now();
        let extra = BTreeMap::from([("loom-site.d.ts".to_string(), types)]);
        let mut out = build::build(&self.config.build, &files, &extra).await?;
        // The DocTypes, as installing them would check them: a mistake shows
        // here, not when a test first saves a record.
        let doctype_errors = doctype_problems(&files);
        if !doctype_errors.is_empty() {
            out.ok = false;
            out.files.clear();
            out.errors.extend(doctype_errors);
        }
        let mut summary = json!({
            "ok": out.ok,
            "errors": out.errors,
            "outputs": out.files.keys().filter(|p| p.starts_with("dist/")).collect::<Vec<_>>(),
            "ms": started.elapsed().as_millis() as u64,
        });
        if let Some(upgrade) = self.upgrade_check(id, user).await? {
            summary["upgrade"] = upgrade;
        }
        audit(
            &self.site,
            id,
            user,
            "build",
            json!({ "ok": out.ok, "errors": out.errors.len(), "ms": summary["ms"] }),
        )
        .await;
        *session.last_build.lock().await = out.ok.then_some(out);
        Ok(summary)
    }

    /// The site's DocTypes as TypeScript, as `loom plugin types` writes them
    /// (for the editor; builds get the same).
    pub async fn site_types(&self, id: &str, user: &str) -> Result<String, StudioError> {
        let session = self.session(id, user).await?;
        let files = workspace::all(&self.site, id).await?;
        Ok(site_types(&session, &files).await)
    }

    /// Load the last passing build into the sandbox, replacing what was
    /// loaded: its DocTypes are created there and every secret it asks for
    /// gets a fake value.
    pub async fn load(&self, id: &str, user: &str) -> Result<Value, StudioError> {
        let session = self.session(id, user).await?;
        let pkg = session.package().await?;
        let name = pkg.manifest.name().to_string();
        session
            .sandbox
            .add_doctypes(&pkg.doctypes)
            .await
            .map_err(StudioError::Internal)?;
        for p in pkg.manifest.permissions.iter() {
            if let crate::permission::Permission::Secret(secret) = p {
                session.fake_secret(&name, secret).await?;
            }
        }
        let request = crate::manager::InstallRequest {
            manifest: pkg.manifest.clone(),
            source: pkg.server_js.clone(),
            owned_doctypes: pkg.doctype_names(),
            settings: json!({}),
        };
        let loaded = session.sandbox.manager.load_dev(request).await;
        let (ok, error) = match &loaded {
            Ok(_) => (true, None),
            Err(e) => (false, Some(session.scrub(&e.to_string()))),
        };
        if ok {
            *session.plugin.lock().unwrap() = Some(name.clone());
        }
        audit(
            &self.site,
            id,
            user,
            "load",
            json!({ "plugin": name, "version": pkg.manifest.version.to_string(), "ok": ok, "error": error }),
        )
        .await;
        Ok(json!({ "loaded": ok, "plugin": name, "error": error }))
    }

    /// What the loaded plugin is doing in the sandbox: its state and the
    /// service graph, registrations, host calls (with each permission
    /// check's outcome), logs, resource use, and the last test report.
    pub async fn inspect(&self, id: &str, user: &str) -> Result<Value, StudioError> {
        let session = self.session(id, user).await?;
        let sb = &session.sandbox;
        sb.manager.flush_usage().await;
        let name = session.plugin();
        let mut services = Vec::new();
        for s in sb.manager.status().await {
            let active = sb.manager.active(&s.name).await;
            services.push(json!({
                "plugin": s.name, "version": s.version, "active": s.active,
                "waiting_for": s.waiting_for, "error": s.error,
                "requires": active.as_ref().map(|a| a.manifest.requires.iter().map(|r| r.to_string()).collect::<Vec<_>>()),
                "provides": active.as_ref().map(|a| a.manifest.provides.iter().map(|(k, v)| format!("{k}@{v}")).collect::<Vec<_>>()),
            }));
        }
        let active = match &name {
            Some(n) => sb.manager.active(n).await,
            None => None,
        };
        let registrations: Vec<Value> = active
            .iter()
            .flat_map(|a| a.registrations.iter())
            .map(|r| json!({ "kind": r.kind.as_str(), "key": r.key, "detail": r.detail }))
            .collect();
        let calls = active
            .as_ref()
            .and_then(|a| a.recorder.as_ref())
            .map(|r| r.trace())
            .unwrap_or_default();
        let logs: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('level', level, 'message', message, 'fields', fields, 'user', user_email, 'created', created)              FROM (SELECT * FROM \"__plugin_log\" WHERE plugin = $1 ORDER BY id DESC LIMIT 200) l ORDER BY created",
        )
        .bind(name.as_deref().unwrap_or_default())
        .fetch_all(&sb.pool)
        .await
        .unwrap_or_default();
        let usage: Option<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('invocations', COALESCE(SUM(invocations), 0), 'errors', COALESCE(SUM(errors), 0),              'cpu_ms', COALESCE(SUM(cpu_ms), 0), 'host_calls', COALESCE(SUM(host_calls), 0),              'http_calls', COALESCE(SUM(http_calls), 0), 'llm_tokens', COALESCE(SUM(llm_tokens), 0),              'peak_memory', COALESCE(MAX(peak_memory), 0)) FROM \"__plugin_usage\" WHERE plugin = $1",
        )
        .bind(name.as_deref().unwrap_or_default())
        .fetch_optional(&sb.pool)
        .await
        .ok()
        .flatten();
        let http: Vec<Value> = sb
            .mocks
            .seen()
            .into_iter()
            .map(|r| json!({ "method": r.method, "url": r.url.to_string() }))
            .collect();
        let tests = session.last_tests.lock().await.clone();
        Ok(json!({
            "plugin": name,
            "services": services,
            "registrations": registrations,
            "calls": calls,
            "logs": logs,
            "usage": usage,
            "http": http,
            "tests": tests,
        }))
    }

    /// Run the last passing build's tests, as a changeset would: in a
    /// temporary copy of the site's schema with the installed plugins it
    /// needs.
    pub async fn run_tests(
        &self,
        id: &str,
        user: &str,
    ) -> Result<crate::harness::Report, StudioError> {
        let session = self.session(id, user).await?;
        let pkg = session.package().await?;
        let site_doctypes = self.site_metas().await;
        let mut conn = self.site.acquire().await.map_err(internal)?;
        let installed = crate::changeset_ops::installed_packages(&mut conn)
            .await
            .map_err(internal)?;
        drop(conn);
        let report = match crate::changeset_ops::test_suite(&pkg, &installed, &site_doctypes) {
            None => crate::harness::Report::failed(
                "the plugin has no tests: add tests/*.test.ts".into(),
            ),
            Some(suite) => crate::harness::run(&self.site, suite)
                .await
                .unwrap_or_else(crate::harness::Report::failed),
        };
        audit(
            &self.site,
            id,
            user,
            "tests",
            json!({
                "passed": report.tests.iter().filter(|t| t.passed).count(),
                "failed": report.tests.iter().filter(|t| !t.passed).count(),
                "not_covered": report.not_covered,
                "error": report.error,
            }),
        )
        .await;
        *session.last_tests.lock().await = Some(report.clone());
        Ok(report)
    }

    /// Make `sim` happen in the sandbox: its result, and the host calls the
    /// plugin made meanwhile (with their permission checks).
    pub async fn simulate(
        &self,
        id: &str,
        user: &str,
        sim: Simulation,
    ) -> Result<Value, StudioError> {
        let session = self.session(id, user).await?;
        let sb = &session.sandbox;
        let plugin = match session.plugin() {
            Some(name) => sb.manager.active(&name).await,
            None => None,
        };
        let needs_plugin = || {
            plugin.clone().ok_or_else(|| {
                StudioError::Refused("no plugin is loaded: build and load it first".into())
            })
        };
        let recorder = plugin.as_ref().and_then(|p| p.recorder.clone());
        let before = recorder.as_ref().map(|r| r.traced_count()).unwrap_or(0);
        let host = |e: crate::error::HostError| format!("{}: {}", e.name, e.message);
        let kind = sim.kind();
        let meta = |doctype: &str| {
            let registry = sb.registry.clone();
            let doctype = doctype.to_string();
            async move {
                registry
                    .get_meta(&doctype)
                    .await
                    .map_err(|e| StudioError::Refused(e.to_string()))
            }
        };
        let out: Result<Value, String> = match sim {
            Simulation::Event {
                doctype,
                event,
                doc,
                who,
            } => sb.fire(&who, &doctype, &event, doc).await.map_err(host),
            Simulation::Insert { doctype, doc, who } => {
                let meta = meta(&doctype).await?;
                let ctx = sb.person(&who).await;
                let mut doc = doc;
                loom_core::doctype::controller::insert(&ctx, &meta, &mut doc, sb.hooks.as_ref())
                    .await
                    .map_err(|e| e.to_string())
            }
            Simulation::Update {
                doctype,
                name,
                changes,
                who,
            } => {
                let meta = meta(&doctype).await?;
                let ctx = sb.person(&who).await;
                let mut changes = changes;
                loom_core::doctype::controller::update(
                    &ctx,
                    &meta,
                    &name,
                    &mut changes,
                    sb.hooks.as_ref(),
                )
                .await
                .map_err(|e| e.to_string())
            }
            Simulation::Route {
                method,
                path,
                body,
                headers,
                who,
            } => {
                let p = needs_plugin()?;
                sb.request(
                    &p,
                    &who,
                    &method,
                    &path,
                    &json!({ "body": body, "headers": headers }),
                )
                .await
                .map_err(host)
            }
            Simulation::Job { name, payload } => {
                let p = needs_plugin()?;
                sb.run_job(&p, &name, payload).await.map_err(host)
            }
            Simulation::Time { advance } => sb
                .advance(&advance)
                .await
                .map(|ran| json!({ "jobs_ran": ran, "now": loom_queue::Clock::now(sb.clock.as_ref()) }))
                .map_err(host),
        };
        let calls = recorder.map(|r| r.trace_since(before)).unwrap_or_default();
        let (ok, value) = match out {
            Ok(v) => (true, json!({ "ok": true, "result": v, "calls": calls })),
            Err(e) => (
                false,
                json!({ "ok": false, "error": session.scrub(&e), "calls": calls }),
            ),
        };
        audit(
            &self.site,
            id,
            user,
            "simulate",
            json!({ "kind": kind, "ok": ok }),
        )
        .await;
        Ok(value)
    }

    /// Run a JavaScript snippet as the loaded plugin, in the sandbox: the
    /// body of an `async` function with `ctx` in scope, whose return value
    /// comes back. Every call it makes goes through the plugin's own
    /// permission checks: it can do only what the plugin could.
    pub async fn run_code(&self, id: &str, user: &str, code: &str) -> Result<Value, StudioError> {
        if code.len() > MAX_CODE_BYTES {
            return Err(StudioError::Refused(format!(
                "a snippet is {} KB at most",
                MAX_CODE_BYTES / 1024
            )));
        }
        let session = self.session(id, user).await?;
        let sb = &session.sandbox;
        let name = session.plugin().ok_or_else(|| {
            StudioError::Refused(
                "no plugin is loaded: run_code runs as the plugin, so build and load it first"
                    .into(),
            )
        })?;
        let source = format!(
            "import {{ definePlugin }} from \"@loom/plugin-sdk\";\n\
             export default definePlugin({{ setup(ctx) {{ ctx.queue.handle(\"{RUN_JOB}\", async () => {{\n{code}\n}}); }} }});\n"
        );
        let recorder = sb
            .manager
            .active(&name)
            .await
            .and_then(|p| p.recorder.clone());
        let before = recorder.as_ref().map(|r| r.traced_count()).unwrap_or(0);
        let out: Result<Value, String> = match sb.manager.scratch(&name, source).await {
            Err(e) => Err(format!("the snippet didn't load: {e}")),
            Ok(scratch) => {
                let handler = scratch
                    .registrations
                    .iter()
                    .find(|r| r.kind == crate::registry::Kind::Job && r.key == RUN_JOB)
                    .and_then(|r| r.handler);
                let out = match handler {
                    None => Err("the snippet didn't load".to_string()),
                    Some(handler) => {
                        let env = crate::serve::CallEnv::new(
                            crate::serve::service_user(&sb.system(), &scratch),
                            sb.hooks.as_ref(),
                            crate::serve::Phase::Free,
                            scratch.clone(),
                            sb.manager.registry(),
                        );
                        let inv = crate::pool::Invocation::new(
                            handler,
                            vec![Value::Null, json!({ "jobId": 0, "attempt": 1 })],
                            crate::serve::Phase::Free.limits(crate::pool::Lane::Background),
                        );
                        crate::serve::invoke(
                            &mut crate::serve::Conn::Pool(&sb.pool),
                            &env,
                            crate::pool::Lane::Background,
                            inv,
                        )
                        .await
                        .map_err(|e| e.to_string())
                    }
                };
                scratch.pool.close();
                out
            }
        };
        let calls = recorder.map(|r| r.trace_since(before)).unwrap_or_default();
        let denied: Vec<Value> = calls
            .iter()
            .filter(|c| c["outcome"] == "PermissionDenied")
            .map(|c| c["permission"].clone())
            .collect();
        let value = match out {
            Ok(v) => {
                let mut text = v.to_string();
                if text.len() > MAX_RESULT_BYTES {
                    let mut cut = MAX_RESULT_BYTES;
                    while !text.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    text.truncate(cut);
                    json!({ "ok": true, "truncated": session.scrub(&text), "calls": calls })
                } else {
                    let scrubbed = session.scrub(&text);
                    let result = serde_json::from_str(&scrubbed).unwrap_or(json!(scrubbed));
                    json!({ "ok": true, "result": result, "calls": calls })
                }
            }
            Err(e) => json!({ "ok": false, "error": session.scrub(&e), "calls": calls }),
        };
        audit(
            &self.site,
            id,
            user,
            "run_code",
            json!({
                "sha256": crate::package::sha256_hex(code.as_bytes()),
                "bytes": code.len(),
                "ok": value["ok"],
                "denied": denied,
            }),
        )
        .await;
        Ok(value)
    }

    /// The assistant conversation session `id` builds with, if it has one.
    pub async fn ai_session(&self, id: &str, user: &str) -> Result<Option<String>, StudioError> {
        self.owned(id, user).await?;
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT ai_session FROM \"__studio_session\" WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&self.site)
        .await
        .map_err(internal)
    }

    /// Link session `id` to assistant conversation `ai`.
    pub async fn set_ai_session(&self, id: &str, user: &str, ai: &str) -> Result<(), StudioError> {
        self.owned(id, user).await?;
        sqlx::query("UPDATE \"__studio_session\" SET ai_session = $2 WHERE id = $1")
            .bind(id)
            .bind(ai)
            .execute(&self.site)
            .await
            .map_err(internal)?;
        Ok(())
    }

    /// Session `id`'s audit log, oldest first.
    pub async fn events(&self, id: &str) -> Result<Vec<Value>, StudioError> {
        sqlx::query_scalar(
            "SELECT jsonb_build_object('id', id, 'kind', kind, 'user', user_email, 'detail', detail, 'created', created) \
             FROM \"__studio_event\" WHERE session_id = $1 ORDER BY id",
        )
        .bind(id)
        .fetch_all(&self.site)
        .await
        .map_err(internal)
    }

    /// Close sessions idle longer than the limit. Returns how many.
    pub async fn sweep(&self) -> usize {
        let idle: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, user_email FROM \"__studio_session\" WHERE status = 'open' \
             AND last_active < NOW() - make_interval(secs => $1)",
        )
        .bind(self.config.idle.as_secs_f64())
        .fetch_all(&self.site)
        .await
        .unwrap_or_default();
        for (id, user) in &idle {
            self.shut(id, user, "idle_close").await;
        }
        // Dry runs a stopped process left behind (a dry run takes minutes).
        let dry: Vec<String> = sqlx::query_scalar(
            "SELECT nspname::text FROM pg_namespace WHERE nspname LIKE 'loom\\_studio\\_dry\\_%'",
        )
        .fetch_all(&self.site)
        .await
        .unwrap_or_default();
        let now = chrono::Utc::now().timestamp();
        for schema in dry {
            if dryrun::is_stale(&schema, now) {
                let _ = sqlx::query(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
                    .execute(&self.site)
                    .await;
            }
        }
        idle.len()
    }

    /// Sweep now, then every ten minutes.
    pub fn spawn_sweeper(self: &Arc<Self>) {
        let studio = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut first = true;
            loop {
                if !std::mem::take(&mut first) {
                    tokio::time::sleep(Duration::from_secs(600)).await;
                }
                let Some(s) = studio.upgrade() else { break };
                let closed = s.sweep().await;
                if closed > 0 {
                    tracing::info!("closed {closed} idle Studio session(s)");
                }
            }
        });
    }
}

/// The sandbox's DocTypes, with the workspace's own `doctypes/*.json` in
/// place of any of the same name, as TypeScript.
async fn site_types(session: &Session, files: &BTreeMap<String, String>) -> String {
    let mut metas = Vec::new();
    for name in session.sandbox.table_names() {
        if let Ok(m) = session.sandbox.registry.get_meta(&name).await {
            metas.push(m);
        }
    }
    let own: Vec<Meta> = files
        .iter()
        .filter(|(p, _)| p.starts_with("doctypes/") && p.ends_with(".json"))
        .filter_map(|(_, c)| serde_json::from_str(c).ok())
        .collect();
    metas.retain(|m| !own.iter().any(|o| o.name == m.name));
    metas.extend(own);
    let settings = files
        .get("plugin.json")
        .and_then(|m| crate::sdk::settings_meta(m, |p| files.get(p).map(String::as_str)));
    crate::sdk::site_dts(&metas, settings.as_ref())
}

/// What installing the workspace's DocTypes would refuse: bad names, a
/// reserved field name, naming that can't make a record's name. As build
/// errors, `{ file, code, message }`.
fn doctype_problems(files: &BTreeMap<String, String>) -> Vec<Value> {
    files
        .iter()
        .filter(|(path, _)| path.starts_with("doctypes/") && path.ends_with(".json"))
        .filter_map(|(path, content)| {
            let problem = match serde_json::from_str::<loom_core::doctype::meta::Meta>(content) {
                Err(e) => e.to_string(),
                Ok(meta) => loom_core::ident::validate_meta(&meta)
                    .and_then(|()| loom_core::doctype::naming::validate_naming(&meta))
                    .err()?
                    .to_string(),
            };
            Some(json!({ "file": path, "code": "DOCTYPE", "message": problem.trim_start_matches("Validation: ") }))
        })
        .collect()
}
