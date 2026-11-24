use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StudioSiteConfig {
    pub max_sessions: Option<usize>,
    pub sample_rows: Option<usize>,
    pub dry_run_seconds: Option<u64>,
    /// The Studio agent's budget per session.
    pub agent_max_builds: Option<u32>,
    pub agent_max_tool_calls: Option<u32>,
    pub agent_max_tokens: Option<u64>,
    pub agent_max_cost_usd: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct SiteConfig {
    pub db_name: Option<String>,
    pub db_type: Option<String>,
    pub db_host: Option<String>,
    pub db_port: Option<u16>,
    pub db_user: Option<String>,
    pub db_password: Option<String>,
    pub developer_mode: Option<bool>,

    /// Let scripts shipped in app files call `loom_db_sql` (read-only).
    /// Off by default; never available to scripts stored in the database.
    pub allow_script_sql: Option<bool>,
    /// Wall-clock limit per script run, in milliseconds (default 5000).
    pub script_timeout_ms: Option<u64>,
    /// Rhai operation limit per script run (default 1,000,000).
    pub script_max_operations: Option<u64>,
    /// Database calls per script run (default 100).
    pub script_max_db_calls: Option<u32>,

    /// Origins other than the site's own allowed to call the API from a
    /// browser (CORS with credentials), e.g. `["https://desk.example.com"]`.
    pub allowed_origins: Option<Vec<String>>,
    /// Let anyone create an account (default: off).
    pub allow_signup: Option<bool>,
    /// Largest upload, in megabytes (default 25).
    pub max_upload_mb: Option<usize>,

    /// The in-app assistant (provider, model, limits).
    pub assistant: Option<loom_api::assistant::AssistantSettings>,

    /// The SMTP server email is sent through. Without it, email waits in
    /// the queue and each delivery fails with a message saying so.
    pub email: Option<loom_queue::email::EmailConfig>,

    /// How Plugin Studio isolates builds on the server:
    /// `{ "sandbox": "namespace" }` (the default: no network, CPU and file
    /// limits), `{ "sandbox": "docker", "image": "node:22-bookworm-slim" }`,
    /// or `{ "sandbox": "none" }` (a developer's own machine only).
    pub plugin_build: Option<loom_plugin::studio::build::BuildSandbox>,

    /// Plugin Studio's limits: `{ "max_sessions": 3, "sample_rows": 10,
    /// "dry_run_seconds": 60, "agent_max_builds": 40, "agent_max_tool_calls":
    /// 300, "agent_max_tokens": 3000000, "agent_max_cost_usd": 10 }`.
    pub plugin_studio: Option<StudioSiteConfig>,

    /// Publishers whose signed plugin packages the site trusts:
    /// `[{ "name": "Acme", "key": "<base64 ed25519 public key>" }]`.
    pub plugin_publishers: Option<Vec<loom_plugin::signature::Publisher>>,

    /// Base64 of 32 bytes: the key plugin secrets are encrypted with.
    /// Generated the first time it's needed; see [`encryption_key`].
    pub encryption_key: Option<String>,
}

impl SiteConfig {
    /// What sends `email:deliver` jobs.
    pub fn email_jobs(&self, pool: sqlx::PgPool) -> std::sync::Arc<loom_queue::email::EmailJobs> {
        let mailer = self.email.as_ref().and_then(|c| {
            match loom_queue::email::SmtpMailer::new(c) {
                Ok(m) => {
                    Some(std::sync::Arc::new(m) as std::sync::Arc<dyn loom_queue::email::Mailer>)
                }
                Err(e) => {
                    tracing::error!("email isn't sent: {e}");
                    None
                }
            }
        });
        std::sync::Arc::new(loom_queue::email::EmailJobs::new(pool, mailer))
    }

    /// Script limits from this config, falling back to the defaults.
    pub fn script_limits(&self) -> loom_core::script::ScriptLimits {
        let d = loom_core::script::ScriptLimits::default();
        loom_core::script::ScriptLimits {
            allow_sql: self.allow_script_sql.unwrap_or(d.allow_sql),
            timeout: self
                .script_timeout_ms
                .map(std::time::Duration::from_millis)
                .unwrap_or(d.timeout),
            max_operations: self.script_max_operations.unwrap_or(d.max_operations),
            max_db_calls: self.script_max_db_calls.unwrap_or(d.max_db_calls),
            ..d
        }
    }
}

impl SiteConfig {
    /// Build a PostgreSQL connection URL from site config fields.
    pub fn db_url(&self) -> String {
        let host = self.db_host.as_deref().unwrap_or("localhost");
        let port = self.db_port.unwrap_or(5432);
        let name = self.db_name.as_deref().unwrap_or("loom");
        let user = self.db_user.as_deref().unwrap_or("postgres");
        let password = self.db_password.as_deref().unwrap_or("");

        if password.is_empty() {
            format!("postgres://{}@{}:{}/{}", user, host, port, name)
        } else {
            format!(
                "postgres://{}:{}@{}:{}/{}",
                user, password, host, port, name
            )
        }
    }
}

/// Trust the site's plugin publishers in this process.
pub fn trust_publishers(site: Option<&str>) {
    let publishers = load_site_config(site)
        .and_then(|c| c.plugin_publishers)
        .unwrap_or_default();
    loom_plugin::signature::set_trusted(publishers);
}

/// Load site config from the first site found in the sites/ directory,
/// or from a specific site if provided.
pub fn load_site_config(site: Option<&str>) -> Option<SiteConfig> {
    load_config_file(&site_config_path(site)?)
}

/// The `site_config.json` [`load_site_config`] reads.
fn site_config_path(site: Option<&str>) -> Option<std::path::PathBuf> {
    let sites_dir = find_sites_dir()?;

    if let Some(site_name) = site {
        return Some(sites_dir.join(site_name).join("site_config.json"));
    }

    // Auto-detect: use the first (or only) site
    let entries: Vec<_> = std::fs::read_dir(&sites_dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir() && e.path().join("site_config.json").exists())
        .collect();

    if entries.len() == 1 {
        return Some(entries[0].path().join("site_config.json"));
    }

    if entries.len() > 1 {
        tracing::warn!(
            "Multiple sites found. Use --site to specify. Found: {}",
            entries
                .iter()
                .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    None
}

/// The key plugin secrets are encrypted with: `LOOM_ENCRYPTION_KEY`, or
/// `encryption_key` in `site_config.json`. With `create`, one is generated
/// and saved there the first time; only `serve` does that, so two processes
/// starting together can't each write a different key. `None` (secrets
/// unavailable) when there is none and it can't be saved, since a key that
/// isn't kept would lose every secret set with it.
pub fn encryption_key(site: Option<&str>, create: bool) -> Option<loom_plugin::secrets::SecretKey> {
    use loom_plugin::secrets::SecretKey;
    let parse = |text: &str| {
        SecretKey::from_base64(text)
            .map_err(|e| tracing::error!("plugin secrets are unavailable: {}", e))
            .ok()
    };
    if let Ok(text) = std::env::var("LOOM_ENCRYPTION_KEY") {
        return parse(&text);
    }
    // Starting the server without a key leaves plugin secrets off; say why.
    let off = |why: String| {
        if create {
            tracing::warn!(
                "plugin secrets are off: {why}. Set LOOM_ENCRYPTION_KEY (32 random bytes, base64), \
                 or start the server where it finds the site's site_config.json"
            );
        }
        None
    };
    let Some(path) = site_config_path(site) else {
        return off(format!(
            "no site_config.json found from {} (no sites/ folder above it, or several sites and no --site)",
            std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default()
        ));
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => return off(format!("can't read {}: {e}", path.display())),
    };
    let mut config: serde_json::Value = match serde_json::from_str(&text) {
        Ok(config) => config,
        Err(e) => return off(format!("{} isn't valid JSON: {e}", path.display())),
    };
    if let Some(text) = config.get("encryption_key").and_then(|v| v.as_str()) {
        return parse(text);
    }
    if !create {
        return None;
    }
    let (key, text) = SecretKey::generate();
    config["encryption_key"] = serde_json::Value::String(text);
    let written = serde_json::to_string_pretty(&config)
        .map_err(|e| e.to_string())
        .and_then(|json| std::fs::write(&path, json + "\n").map_err(|e| e.to_string()));
    match written {
        Ok(()) => {
            tracing::info!(
                "Generated encryption_key for plugin secrets in {}",
                path.display()
            );
            Some(key)
        }
        Err(e) => {
            tracing::error!(
                "plugin secrets are unavailable: can't save encryption_key to {}: {}",
                path.display(),
                e
            );
            None
        }
    }
}

/// Resolve the database URL: explicit --db-url > site_config.json > DATABASE_URL env > default.
pub fn resolve_db_url(explicit: Option<String>, site: Option<&str>) -> String {
    // 1. Explicit --db-url flag
    if let Some(url) = explicit {
        return url;
    }

    // 2. Site config
    if let Some(config) = load_site_config(site) {
        return config.db_url();
    }

    // 3. Default fallback
    "postgres://postgres@localhost/loom".to_string()
}

fn load_config_file(path: &std::path::Path) -> Option<SiteConfig> {
    let content = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

fn find_sites_dir() -> Option<std::path::PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let sites = dir.join("sites");
        if sites.is_dir() {
            return Some(sites);
        }
        if !dir.pop() {
            return None;
        }
    }
}
