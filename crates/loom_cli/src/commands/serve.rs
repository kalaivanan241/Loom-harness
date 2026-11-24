use std::sync::Arc;

use clap::Args;
use sqlx::postgres::PgPoolOptions;

use loom_api::realtime::RealtimeHub;
use loom_api::{build_router, AppCache, AppState};
use loom_core::db::migrate::{self, migrate_doctype, migrate_system_tables};
use loom_core::doctype::{DocTypeRegistry, Meta, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache};
use loom_queue::{Scheduler, Worker};

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Port to listen on
    #[arg(short, long, default_value = "8000")]
    pub port: u16,

    /// Host to bind to
    #[arg(long, default_value = "0.0.0.0")]
    pub host: String,

    /// Database URL (overrides site config)
    #[arg(long, env = "DATABASE_URL")]
    pub db_url: Option<String>,

    /// Site name
    #[arg(long)]
    pub site: Option<String>,

    /// Path to apps directory
    #[arg(long, default_value = "apps")]
    pub apps_dir: String,

    /// Path to built frontend directory (default: frontend/dist)
    #[arg(long)]
    pub frontend_dir: Option<String>,
}

pub async fn run(args: ServeArgs) -> anyhow::Result<()> {
    let db_url = crate::site_config::resolve_db_url(args.db_url, args.site.as_deref());

    tracing::info!("Connecting to database...");
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&db_url)
        .await?;

    // Ensure system tables exist
    migrate_system_tables(&pool).await?;

    // Load DocType registry
    let registry = Arc::new(DocTypeRegistry::new());

    // Bootstrap the "DocType" DocType (meta-circular)
    let doctype_meta = Meta::doctype_meta();
    migrate_doctype(&pool, &doctype_meta).await?;
    registry.register(doctype_meta).await;
    tracing::info!("Bootstrapped 'DocType' meta");
    let changeset_meta = loom_core::changeset::changeset_meta();
    migrate_doctype(&pool, &changeset_meta).await?;
    registry.register(changeset_meta).await;

    // Load from database first (existing state)
    let db_count = registry.load_from_database(&pool).await?;
    tracing::info!("Loaded {} DocTypes from database", db_count);

    // Load core DocTypes (overrides DB)
    let core_dir = std::path::Path::new("core_doctypes");
    if core_dir.exists() {
        let count = registry.load_from_directory(core_dir).await?;
        if count > 0 {
            tracing::info!("Loaded {} core DocTypes", count);
        }
    }

    // Load from apps directory (overrides DB — filesystem is authoritative)
    let apps_dir = std::path::Path::new(&args.apps_dir);
    if apps_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(apps_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let doctypes_dir = path.join("doctypes");
                    if doctypes_dir.exists() {
                        let count = registry.load_from_directory(&doctypes_dir).await?;
                        tracing::info!(
                            "Loaded {} DocTypes from app '{}'",
                            count,
                            path.file_name().unwrap_or_default().to_string_lossy()
                        );
                    }
                }
            }
        }
    }

    // Auto-migrate all loaded DocTypes
    for dt_name in registry.all_doctypes().await {
        if dt_name == "DocType" {
            continue;
        }
        if let Ok(meta) = registry.get_meta(&dt_name).await {
            migrate_doctype(&pool, &meta).await?;
        }
    }
    tracing::info!("All DocType tables migrated");

    // Seed Administrator into tabUser (if core User DocType was loaded)
    migrate::seed_admin_to_doctype_table(&pool).await?;

    // Set up hook runner and load scripts
    // The engine is built per-call inside run_hook with the user's context,
    // so we just pass a placeholder engine for the constructor.
    let engine = Arc::new(create_engine());
    let cache = ScriptCache::new();
    let limits = crate::site_config::load_site_config(args.site.as_deref())
        .map(|c| c.script_limits())
        .unwrap_or_default();
    let hook_runner = Arc::new(RhaiHookRunner::new(engine, cache).with_limits(limits));

    // Load scripts from database (installed via install-app)
    let db_script_count = hook_runner.load_scripts_from_database(&pool).await?;
    if db_script_count > 0 {
        tracing::info!("Loaded {} scripts from database", db_script_count);
    }

    // Load scripts from apps directory (overrides DB versions)
    if apps_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(apps_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let doctypes_dir = path.join("doctypes");
                    if doctypes_dir.exists() {
                        let count = hook_runner
                            .load_scripts_from_directory(&doctypes_dir)
                            .await?;
                        if count > 0 {
                            tracing::info!(
                                "Loaded {} scripts from app '{}'",
                                count,
                                path.file_name().unwrap_or_default().to_string_lossy()
                            );
                        }
                    }
                }
            }
        }
    }

    // Plugins run in their own executors; their hooks run after each
    // DocType's script. Installed plugins are loaded once they are stored
    // (P1 commit 7).
    let rhai = hook_runner;
    let plugin_host = Arc::new(loom_plugin::PluginHost::new(
        loom_plugin::HostConfig::default(),
    )?);
    let plugins = Arc::new(loom_plugin::manager::PluginManager::new(
        plugin_host,
        pool.clone(),
        loom_plugin::manager::ManagerConfig {
            secret_key: crate::site_config::encryption_key(args.site.as_deref(), true)
                .map(Arc::new),
            dev: crate::site_config::load_site_config(args.site.as_deref())
                .and_then(|c| c.developer_mode)
                .unwrap_or(false),
            ..Default::default()
        },
    ));
    let hook_runner = Arc::new(loom_plugin::hook_runner::CompositeHookRunner::new(
        rhai.clone(),
        plugins.registry().clone(),
    ));
    plugins.set_event_context(
        hook_runner.clone(),
        loom_core::RequestContext::system(pool.clone(), registry.clone()),
    );
    loom_plugin::register_changeset_ops();
    crate::site_config::trust_publishers(args.site.as_deref());
    plugins.spawn_sync();

    // Plugin jobs, schedules and after_commit deliveries.
    let plugin_jobs = Arc::new(loom_plugin::jobs::PluginJobs::new(
        plugins.registry().clone(),
        hook_runner.clone(),
        loom_core::RequestContext::system(pool.clone(), registry.clone()),
    ));
    tokio::spawn(loom_queue::outbox::run_dispatcher(
        pool.clone(),
        plugin_jobs.clone(),
    ));

    // Discover queues from app hooks.toml, always include "default"
    let mut queues: Vec<String> = vec!["default".to_string()];
    if apps_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(apps_dir) {
            for entry in entries.flatten() {
                let hooks_path = entry.path().join("hooks.toml");
                if hooks_path.exists() {
                    if let Ok(content) = std::fs::read_to_string(&hooks_path) {
                        if let Ok(hooks) = content.parse::<toml::Value>() {
                            if let Some(names) = hooks
                                .get("queues")
                                .and_then(|v| v.get("names"))
                                .and_then(|v| v.as_array())
                            {
                                for name in names {
                                    if let Some(s) = name.as_str() {
                                        if !queues.contains(&s.to_string()) {
                                            queues.push(s.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Start one worker per queue
    let email_jobs = crate::site_config::load_site_config(args.site.as_deref())
        .map(|c| c.email_jobs(pool.clone()))
        .unwrap_or_else(|| Arc::new(loom_queue::email::EmailJobs::new(pool.clone(), None)));
    for queue_name in &queues {
        let worker = Worker::new(Arc::new(pool.clone()), registry.clone(), queue_name)
            .with_hooks(hook_runner.clone(), limits)
            .with_external(plugin_jobs.clone())
            .with_external(email_jobs.clone());
        tokio::spawn(async move { worker.run().await });
    }
    tracing::info!("Started workers for queues: {}", queues.join(", "));

    // Start scheduler
    let mut scheduler = Scheduler::new(Arc::new(pool.clone()));
    scheduler.load_from_apps(apps_dir);
    scheduler.add_source(plugin_jobs);
    tokio::spawn(async move { scheduler.run().await });

    // Start file watcher in developer mode
    if crate::site_config::load_site_config(args.site.as_deref())
        .and_then(|c| c.developer_mode)
        .unwrap_or(false)
    {
        crate::file_watcher::start_watcher(Arc::new(pool.clone()), registry.clone(), rhai.clone());
    }

    let studio_config = {
        let site = crate::site_config::load_site_config(args.site.as_deref());
        let s = site
            .as_ref()
            .and_then(|c| c.plugin_studio.as_ref())
            .map(|s| (*s).clone())
            .unwrap_or_default();
        let d = loom_plugin::studio::StudioConfig::default();
        loom_plugin::studio::StudioConfig {
            build: site.and_then(|c| c.plugin_build).unwrap_or_default(),
            max_sessions: s.max_sessions.unwrap_or(d.max_sessions),
            sample_rows: s.sample_rows.unwrap_or(d.sample_rows),
            dry_run_budget: s
                .dry_run_seconds
                .map(std::time::Duration::from_secs)
                .unwrap_or(d.dry_run_budget),
            agent_max_builds: s.agent_max_builds.unwrap_or(d.agent_max_builds),
            agent_max_tool_calls: s.agent_max_tool_calls.unwrap_or(d.agent_max_tool_calls),
            agent_max_tokens: s.agent_max_tokens.unwrap_or(d.agent_max_tokens),
            agent_max_cost_usd: s.agent_max_cost_usd.unwrap_or(d.agent_max_cost_usd),
            ..d
        }
    };
    let studio = Arc::new(loom_plugin::studio::Studio::new(
        pool.clone(),
        registry.clone(),
        studio_config,
    ));
    studio.spawn_sweeper();
    // The desk assistant's model; without Anthropic, the site's LLM
    // provider plugin.
    let assistant = Arc::new({
        let config = crate::site_config::load_site_config(args.site.as_deref());
        let mut a = config
            .as_ref()
            .and_then(|c| c.assistant.clone())
            .unwrap_or_default()
            .build_with(Some(loom_plugin::llm::SiteModel::new(
                plugins.registry().clone(),
                hook_runner.clone(),
                loom_core::RequestContext::system(pool.clone(), registry.clone()),
            )));
        a.developer_mode = config.and_then(|c| c.developer_mode).unwrap_or(false);
        a
    });
    let state = AppState {
        pool,
        registry,
        hook_runner,
        plugins: Some(plugins),
        realtime: RealtimeHub::new(),
        cache: AppCache::new(),
        assistant,
        studio: Some(studio),
        studio_assistant: crate::site_config::load_site_config(args.site.as_deref())
            .and_then(|c| c.assistant)
            .and_then(|a| a.build_studio())
            .map(Arc::new),
    };
    if let Some(reason) = &state.assistant.disabled_reason {
        tracing::info!("Assistant disabled: {}", reason);
    }
    loom_api::server::spawn_meta_listener(state.clone());
    loom_api::server::spawn_notification_listener(state.clone());
    loom_api::server::spawn_realtime_listener(state.clone());
    loom_api::server::spawn_plugin_change_forwarder(state.clone());

    // Resolve frontend directory: explicit flag > frontend/dist default
    let frontend_dir = args.frontend_dir.or_else(|| {
        let default = std::path::Path::new("frontend/dist");
        if default.exists() {
            Some(default.to_string_lossy().to_string())
        } else {
            None
        }
    });
    if let Some(ref dir) = frontend_dir {
        tracing::info!("Serving frontend from {}", dir);
    }

    // Security settings: site config first, then the environment.
    {
        let mut sec = loom_api::middleware::security::SecuritySettings::from_env();
        if let Some(c) = crate::site_config::load_site_config(args.site.as_deref()) {
            if let Some(o) = c.allowed_origins {
                sec.allowed_origins = o;
            }
            if let Some(v) = c.allow_signup {
                sec.allow_signup = v;
            }
            if let Some(mb) = c.max_upload_mb {
                sec.max_upload_bytes = mb * 1024 * 1024;
            }
        }
        loom_api::middleware::security::configure(sec);
    }
    let app = build_router(state, frontend_dir);

    let addr = format!("{}:{}", args.host, args.port);
    tracing::info!("Loom server starting on http://{}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}
