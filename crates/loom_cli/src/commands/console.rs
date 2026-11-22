use std::sync::Arc;

use clap::Args;
use sqlx::postgres::PgPoolOptions;

use loom_core::context::RequestContext;
use loom_core::db::migrate::migrate_system_tables;
use loom_core::doctype::controller::NoopHookRunner;
use loom_core::doctype::{DocTypeRegistry, Meta};
use loom_core::host::HostEnv;
use loom_core::script::runtime::limited_engine;
use loom_core::script::{
    register_db_api, register_loom_api, run_with_db, ScriptIdentity, ScriptLimits, ScriptTrust,
};

#[derive(Debug, Args)]
pub struct ConsoleArgs {
    /// Database URL (overrides site config)
    #[arg(long, env = "DATABASE_URL")]
    pub db_url: Option<String>,

    /// Site name
    #[arg(long)]
    pub site: Option<String>,
}

pub async fn run(args: ConsoleArgs) -> anyhow::Result<()> {
    let db_url = crate::site_config::resolve_db_url(args.db_url, args.site.as_deref());

    // Connect to DB
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&db_url)
        .await?;

    migrate_system_tables(&pool).await?;

    // Load registry
    let registry = DocTypeRegistry::new();
    registry.register(Meta::doctype_meta()).await;
    let db_count = registry.load_from_database(&pool).await?;

    // Each line runs as Administrator in its own transaction.
    let registry = Arc::new(registry);
    let ctx = RequestContext::system(pool.clone(), registry.clone());
    let hooks = NoopHookRunner;
    let limits = ScriptLimits {
        allow_sql: true,
        ..ScriptLimits::default()
    };

    println!("Loom Console — Rhai REPL");
    println!("Loaded {} DocType(s) from database", db_count);
    println!("Type expressions to evaluate. Ctrl-D to exit.\n");

    let mut rl = rustyline::DefaultEditor::new()?;
    let mut scope: Option<rhai::Scope<'static>> = Some(rhai::Scope::new());

    // Add some useful variables to scope
    let dt_names = registry.all_doctypes().await;
    if let Some(s) = scope.as_mut() {
        s.push_constant("doctypes", dt_names.clone());
    }

    loop {
        match rl.readline("loom> ") {
            Ok(line) => {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }

                let _ = rl.add_history_entry(line);

                let env = HostEnv {
                    ctx: &ctx,
                    hooks: &hooks,
                    trust: ScriptTrust::App,
                    limits,
                };
                let who = ScriptIdentity {
                    user: ctx.user.clone(),
                    roles: ctx.roles.clone(),
                    trust: ScriptTrust::App,
                    allow_sql: true,
                };
                let mut line_scope = scope.take().unwrap_or_default();
                let source = line.to_string();
                let mut tx = pool.begin().await?;
                let outcome = run_with_db(&mut tx, &env, move |client, cancelled| {
                    let mut engine = limited_engine(&limits, cancelled);
                    register_loom_api(&mut engine);
                    register_db_api(&mut engine, client, who);
                    let r = engine.eval_with_scope::<rhai::Dynamic>(&mut line_scope, &source);
                    Ok((r.map_err(|e| e.to_string()), line_scope))
                })
                .await;
                match outcome {
                    Ok((result, returned_scope)) => {
                        scope = Some(returned_scope);
                        match result {
                            Ok(value) => {
                                tx.commit().await?;
                                if !value.is_unit() {
                                    println!("{}", value);
                                }
                            }
                            Err(e) => eprintln!("Error: {}", e),
                        }
                    }
                    Err(e) => eprintln!("Error: {}", e),
                }
            }
            Err(rustyline::error::ReadlineError::Interrupted) => {
                // Ctrl-C: clear line, continue
                println!("(interrupted)");
                continue;
            }
            Err(rustyline::error::ReadlineError::Eof) => {
                // Ctrl-D: exit
                println!("Bye!");
                break;
            }
            Err(e) => {
                eprintln!("Error: {}", e);
                break;
            }
        }
    }

    Ok(())
}
