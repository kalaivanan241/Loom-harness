//! `loom-mcp`: an MCP server (stdio) for a Loom site.
//!
//!     LOOM_DATABASE_URL=postgres://… LOOM_API_TOKEN=key:secret loom-mcp
//!
//! Claude Desktop (`claude_desktop_config.json`):
//!
//!     { "mcpServers": { "loom": {
//!         "command": "/path/to/loom-mcp",
//!         "env": { "LOOM_DATABASE_URL": "postgres://…", "LOOM_API_TOKEN": "key:secret" } } } }

use clap::Parser;
use rmcp::ServiceExt;

#[derive(Parser)]
#[command(about = "MCP server exposing Loom's app-building tools over stdio")]
struct Args {
    /// Postgres URL of the site.
    #[arg(long, env = "LOOM_DATABASE_URL")]
    db_url: String,
    /// API token of the Loom user to act as: `api_key:api_secret`.
    #[arg(long, env = "LOOM_API_TOKEN", hide_env_values = true)]
    token: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // stdout carries the protocol; logs go to stderr.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args = Args::parse();
    // Changesets proposed here are checked against installed plugins too
    // (reserved field names, plugin operations).
    loom_plugin::register_changeset_ops();
    // Publishers whose signed packages are trusted, as in site_config.json.
    if let Ok(json) = std::env::var("LOOM_PLUGIN_PUBLISHERS") {
        match serde_json::from_str(&json) {
            Ok(publishers) => loom_plugin::signature::set_trusted(publishers),
            Err(e) => tracing::warn!("LOOM_PLUGIN_PUBLISHERS: {e}"),
        }
    }
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&args.db_url)
        .await?;
    let (user, roles) = loom_mcp::authenticate(&pool, &args.token).await?;
    tracing::info!("loom-mcp acting as {}", user);
    let registry = loom_mcp::load_registry(&pool).await?;
    loom_mcp::spawn_meta_listener(pool.clone(), registry.clone());
    // The installed plugins: their ai.tools are offered here, and run here.
    let secret_key = std::env::var("LOOM_ENCRYPTION_KEY")
        .ok()
        .and_then(|k| loom_plugin::secrets::SecretKey::from_base64(&k).ok())
        .map(std::sync::Arc::new);
    let plugins = std::sync::Arc::new(loom_plugin::manager::PluginManager::new(
        std::sync::Arc::new(loom_plugin::PluginHost::new(Default::default())?),
        pool.clone(),
        loom_plugin::manager::ManagerConfig {
            secret_key,
            ..Default::default()
        },
    ));
    let rhai = loom_core::doctype::RhaiHookRunner::new(
        std::sync::Arc::new(loom_core::script::create_engine()),
        loom_core::script::ScriptCache::new(),
    );
    let _ = rhai.load_scripts_from_database(&pool).await;
    let hooks = std::sync::Arc::new(loom_plugin::hook_runner::CompositeHookRunner::new(
        std::sync::Arc::new(rhai),
        plugins.registry().clone(),
    ));
    plugins.set_event_context(
        hooks.clone(),
        loom_core::RequestContext::system(pool.clone(), registry.clone()),
    );
    plugins.spawn_sync();
    let tools = std::sync::Arc::new(loom_plugin::tools::PluginTools::new(
        plugins.registry().clone(),
        hooks,
    ));

    let ctx = loom_core::RequestContext::new(user, roles, "default".into(), pool, registry);
    let server =
        loom_mcp::LoomMcp::new(ctx, loom_core::script::ScriptLimits::default()).with_tools(tools);
    let running = server.serve(rmcp::transport::stdio()).await?;
    // Plugins coming and going change the tool list.
    let peer = running.peer().clone();
    let mut changed = plugins.subscribe();
    tokio::spawn(async move {
        while changed.recv().await.is_ok() {
            if peer.notify_tool_list_changed().await.is_err() {
                break;
            }
        }
    });
    running.waiting().await?;
    Ok(())
}
