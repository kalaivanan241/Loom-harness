use crate::site_config::resolve_db_url;
use clap::Args;

#[derive(Debug, Args)]
pub struct ExportAppArgs {
    /// The installed app to export (its name, e.g. `gym`)
    pub app: String,

    /// Directory to write the app into (default: apps/<app>)
    #[arg(long)]
    pub out: Option<String>,

    /// Database URL (overrides site config)
    #[arg(long, env = "DATABASE_URL")]
    pub db_url: Option<String>,

    /// Site name
    #[arg(long)]
    pub site: Option<String>,
}

/// Write an app built on the site (for example through an approved
/// changeset) to files, so it can be versioned and installed elsewhere.
pub async fn run(args: ExportAppArgs) -> anyhow::Result<()> {
    let db_url = resolve_db_url(args.db_url, args.site.as_deref());
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db_url)
        .await?;
    let out = args.out.unwrap_or_else(|| format!("apps/{}", args.app));
    let exported =
        loom_core::app_files::export_app(&pool, &args.app, std::path::Path::new(&out)).await?;
    println!(
        "Exported '{}' to {}: {} DocTypes ({}), {} scripts, {} files",
        args.app,
        out,
        exported.doctypes.len(),
        exported.doctypes.join(", "),
        exported.scripts,
        exported.files.len()
    );
    Ok(())
}
