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
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&args.db_url)
        .await?;
    let (user, roles) = loom_mcp::authenticate(&pool, &args.token).await?;
    tracing::info!("loom-mcp acting as {}", user);
    let registry = loom_mcp::load_registry(&pool).await?;
    loom_mcp::spawn_meta_listener(pool.clone(), registry.clone());
    let ctx = loom_core::RequestContext::new(user, roles, "default".into(), pool, registry);
    let server = loom_mcp::LoomMcp::new(ctx, loom_core::script::ScriptLimits::default());
    let running = server.serve(rmcp::transport::stdio()).await?;
    running.waiting().await?;
    Ok(())
}
