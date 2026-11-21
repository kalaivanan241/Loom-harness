use crate::site_config::resolve_db_url;
use clap::{Args, Subcommand};

#[derive(Debug, Args)]
pub struct ApiKeyArgs {
    /// Database URL (overrides site config)
    #[arg(long, env = "DATABASE_URL", global = true)]
    pub db_url: Option<String>,

    /// Site name
    #[arg(long, global = true)]
    pub site: Option<String>,

    #[command(subcommand)]
    pub action: ApiKeyAction,
}

#[derive(Debug, Subcommand)]
pub enum ApiKeyAction {
    /// Create an API token for a user; the secret is shown once
    Create {
        /// The user the token acts as (their email / id)
        user: String,
    },
    /// List API keys (never the secrets)
    List,
    /// Revoke an API key
    Revoke { api_key: String },
}

pub async fn run(args: ApiKeyArgs) -> anyhow::Result<()> {
    let db_url = resolve_db_url(args.db_url, args.site.as_deref());
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db_url)
        .await?;
    loom_core::db::migrate::migrate_system_tables(&pool).await?;
    match args.action {
        ApiKeyAction::Create { user } => {
            // The User DocType table may not exist on a fresh site.
            let in_user_table: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM \"user\" WHERE id = $1)")
                    .bind(&user)
                    .fetch_one(&pool)
                    .await
                    .unwrap_or(false);
            let in_legacy: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM \"__user\" WHERE email = $1)")
                    .bind(&user)
                    .fetch_one(&pool)
                    .await?;
            let exists = in_user_table || in_legacy;
            anyhow::ensure!(exists, "no user '{}'", user);
            let (key, secret) = loom_core::auth::create_api_key(&pool, &user).await?;
            println!("API token for {} (shown once, store it safely):", user);
            println!("{}:{}", key, secret);
        }
        ApiKeyAction::List => {
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT api_key, user_name FROM \"__user_api_key\" ORDER BY user_name",
            )
            .fetch_all(&pool)
            .await?;
            for (key, user) in rows {
                println!("{}\t{}", key, user);
            }
        }
        ApiKeyAction::Revoke { api_key } => {
            if loom_core::auth::revoke_api_key(&pool, &api_key).await? {
                println!("Revoked {}", api_key);
            } else {
                anyhow::bail!("no API key '{}'", api_key);
            }
        }
    }
    Ok(())
}
