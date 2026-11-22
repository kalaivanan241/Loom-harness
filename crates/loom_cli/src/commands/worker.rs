use std::sync::Arc;

use clap::Args;
use sqlx::postgres::PgPoolOptions;

use loom_core::db::migrate::migrate_system_tables;
use loom_queue::Worker;

#[derive(Debug, Args)]
pub struct WorkerArgs {
    /// Queue name to process
    #[arg(short, long, default_value = "default")]
    pub queue: String,

    /// Number of concurrent workers for this queue
    #[arg(short, long, default_value = "1")]
    pub concurrency: u32,

    /// Database URL (overrides site config)
    #[arg(long, env = "DATABASE_URL")]
    pub db_url: Option<String>,

    /// Site name
    #[arg(long)]
    pub site: Option<String>,
}

pub async fn run(args: WorkerArgs) -> anyhow::Result<()> {
    let db_url = crate::site_config::resolve_db_url(args.db_url, args.site.as_deref());

    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&db_url)
        .await?;

    migrate_system_tables(&pool).await?;

    // Load shared registry
    let registry = std::sync::Arc::new(loom_core::doctype::DocTypeRegistry::new());
    registry
        .register(loom_core::doctype::Meta::doctype_meta())
        .await;
    let _ = registry.load_from_database(&pool).await;

    // Load DocType scripts so documents saved by jobs run their hooks.
    let rhai = Arc::new(loom_core::doctype::RhaiHookRunner::new(
        Arc::new(loom_core::script::create_engine()),
        loom_core::script::ScriptCache::new(),
    ));
    let _ = rhai
        .load_scripts_from_directory(std::path::Path::new("apps"))
        .await;
    let _ = rhai.load_scripts_from_database(&pool).await;

    // The installed plugins, so their jobs run here and their hooks run on
    // documents jobs save.
    let plugins = Arc::new(loom_plugin::manager::PluginManager::new(
        Arc::new(loom_plugin::PluginHost::new(
            loom_plugin::HostConfig::default(),
        )?),
        pool.clone(),
        loom_plugin::manager::ManagerConfig {
            secret_key: crate::site_config::encryption_key(args.site.as_deref(), false)
                .map(Arc::new),
            ..Default::default()
        },
    ));
    let hooks = Arc::new(loom_plugin::hook_runner::CompositeHookRunner::new(
        rhai,
        plugins.registry().clone(),
    ));
    let base = loom_core::RequestContext::system(pool.clone(), registry.clone());
    plugins.set_event_context(hooks.clone(), base.clone());
    loom_plugin::register_changeset_ops();
    crate::site_config::trust_publishers(args.site.as_deref());
    plugins.spawn_sync();
    let plugin_jobs = Arc::new(loom_plugin::jobs::PluginJobs::new(
        plugins.registry().clone(),
        hooks.clone(),
        base,
    ));

    let pool = Arc::new(pool);

    tracing::info!(
        "Starting {} worker(s) for queue '{}'",
        args.concurrency,
        args.queue
    );

    let email_jobs = crate::site_config::load_site_config(args.site.as_deref())
        .map(|c| c.email_jobs(pool.as_ref().clone()))
        .unwrap_or_else(|| {
            Arc::new(loom_queue::email::EmailJobs::new(
                pool.as_ref().clone(),
                None,
            ))
        });
    let mut handles = Vec::new();
    for i in 0..args.concurrency {
        let worker = Worker::new(pool.clone(), registry.clone(), &args.queue)
            .with_hooks(hooks.clone(), hooks.limits())
            .with_external(plugin_jobs.clone())
            .with_external(email_jobs.clone());
        let handle = tokio::spawn(async move {
            tracing::info!("Worker {}/{} started", i + 1, args.concurrency);
            worker.run().await;
        });
        handles.push(handle);
    }

    // Wait forever (until Ctrl-C)
    futures_util::future::join_all(handles).await;

    Ok(())
}
