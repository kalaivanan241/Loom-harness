use std::collections::HashMap;
use std::sync::Arc;

use rhai::{Dynamic, Engine, Scope};
use serde_json::Value;
use sqlx::PgConnection;
use tokio::sync::RwLock;

use crate::context::RequestContext;
use crate::error::{LoomError, LoomResult};
use crate::host::HostEnv;
use crate::script::convert::CurrencyMap;
use crate::script::runtime::limited_engine;
use crate::script::{
    register_db_api, run_with_db, ScriptCache, ScriptIdentity, ScriptLimits, ScriptTrust,
};

use super::controller::HookRunner;
use super::hooks::HookEvent;

#[derive(Debug, Clone)]
struct LoadedScript {
    source: String,
    trust: ScriptTrust,
}

/// Rhai-based hook runner that executes DocType scripts during document lifecycle events.
pub struct RhaiHookRunner {
    cache: ScriptCache,
    /// Map of doctype name → script source and where it came from
    scripts: Arc<RwLock<HashMap<String, LoadedScript>>>,
    limits: ScriptLimits,
}

impl std::fmt::Debug for RhaiHookRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RhaiHookRunner")
            .field("limits", &self.limits)
            .finish()
    }
}

impl RhaiHookRunner {
    pub fn new(_engine: Arc<Engine>, cache: ScriptCache) -> Self {
        Self {
            cache,
            scripts: Arc::new(RwLock::new(HashMap::new())),
            limits: ScriptLimits::default(),
        }
    }

    /// Replace the resource limits applied to every hook run.
    pub fn with_limits(mut self, limits: ScriptLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn limits(&self) -> ScriptLimits {
        self.limits
    }

    /// Register a script for a DocType from an app's files (trusted).
    pub async fn load_script(&self, doctype: &str, source: String) {
        self.load_script_with_trust(doctype, source, ScriptTrust::App)
            .await
    }

    /// Register a script stored in the site's database (Customize Form, or
    /// proposed by the assistant). It always runs with the user's permissions.
    pub async fn load_site_script(&self, doctype: &str, source: String) {
        self.load_script_with_trust(doctype, source, ScriptTrust::Site)
            .await
    }

    async fn load_script_with_trust(&self, doctype: &str, source: String, trust: ScriptTrust) {
        tracing::debug!("Loading {:?} script for DocType '{}'", trust, doctype);
        self.scripts
            .write()
            .await
            .insert(doctype.to_string(), LoadedScript { source, trust });
        // Invalidate cached AST so it gets recompiled
        self.cache.invalidate(doctype).await;
    }

    /// Load Rhai scripts from the `__script` table in the database.
    pub async fn load_scripts_from_database(&self, pool: &sqlx::PgPool) -> LoomResult<usize> {
        let table_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM information_schema.tables WHERE table_name = '__script')",
        )
        .fetch_one(pool)
        .await
        .unwrap_or(false);

        if !table_exists {
            return Ok(0);
        }

        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT doctype, script FROM \"__script\"")
                .fetch_all(pool)
                .await?;

        let count = rows.len();
        for (doctype, script) in rows {
            tracing::debug!("Loaded script for '{}' from database", doctype);
            self.load_site_script(&doctype, script).await;
        }

        Ok(count)
    }

    /// Load all `.rhai` scripts from a directory tree.
    /// Expects the convention: `{dir}/{doctype_dir}/{doctype}.rhai`
    pub async fn load_scripts_from_directory(&self, dir: &std::path::Path) -> LoomResult<usize> {
        if !dir.exists() {
            return Ok(0);
        }

        // Collect scripts from filesystem (sync), then load them (async)
        let found = collect_rhai_scripts(dir)?;
        let count = found.len();

        for (doctype, source) in found {
            self.load_script(&doctype, source).await;
        }

        Ok(count)
    }
}

/// Recursively collect all `.rhai` scripts from a directory (sync filesystem walk).
fn collect_rhai_scripts(dir: &std::path::Path) -> LoomResult<Vec<(String, String)>> {
    let mut results = Vec::new();
    let mut stack = vec![dir.to_path_buf()];

    while let Some(current) = stack.pop() {
        let entries =
            std::fs::read_dir(&current).map_err(|e| LoomError::Internal(e.to_string()))?;

        for entry in entries {
            let entry = entry.map_err(|e| LoomError::Internal(e.to_string()))?;
            let path = entry.path();

            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rhai") {
                let source = std::fs::read_to_string(&path)
                    .map_err(|e| LoomError::Internal(e.to_string()))?;

                let doctype = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();

                if !doctype.is_empty() {
                    tracing::info!("Found script for '{}' at {:?}", doctype, path);
                    results.push((doctype, source));
                }
            }
        }
    }

    Ok(results)
}

#[async_trait::async_trait]
impl HookRunner for RhaiHookRunner {
    async fn run_hook(
        &self,
        event: HookEvent,
        doctype: &str,
        doc: &mut Value,
        ctx: &RequestContext,
        conn: &mut PgConnection,
    ) -> LoomResult<()> {
        self.run_hook_within(event, doctype, doc, ctx, conn, self)
            .await
    }
}

impl RhaiHookRunner {
    /// Run the DocType's script hook. Documents the script saves run their
    /// hooks through `outer`, so a runner that wraps this one (the plugin
    /// host's) still sees them.
    pub async fn run_hook_within(
        &self,
        event: HookEvent,
        doctype: &str,
        doc: &mut Value,
        ctx: &RequestContext,
        conn: &mut PgConnection,
        outer: &dyn HookRunner,
    ) -> LoomResult<()> {
        // Check if we have a script for this doctype
        let script = {
            let scripts = self.scripts.read().await;
            // Try exact match first, then lowercase
            scripts
                .get(doctype)
                .or_else(|| scripts.get(&doctype.to_lowercase().replace(' ', "_")))
                .cloned()
        };
        let Some(script) = script else {
            return Ok(()); // No script for this doctype, nothing to do
        };

        let fn_name = event.as_str();

        // Compile or get cached AST (compiling needs no registered functions)
        let ast = self
            .cache
            .get_or_compile(doctype, &crate::script::create_engine(), &script.source)
            .await
            .map_err(LoomError::Script)?;
        if !ast.iter_functions().any(|f| f.name == fn_name) {
            return Ok(()); // Function not defined, skip
        }

        // Currency fields reach the script as Decimal.
        let currency = match ctx.registry.get_meta(doctype).await {
            Ok(meta) => CurrencyMap::for_meta(&meta, &ctx.registry).await,
            Err(_) => CurrencyMap::default(),
        };
        let doc_dynamic = crate::script::convert::doc_to_dynamic(doc, &currency);
        let who = ScriptIdentity {
            user: ctx.user.clone(),
            roles: ctx.roles.clone(),
            trust: script.trust,
            allow_sql: self.limits.allow_sql,
        };
        let limits = self.limits;
        let env = HostEnv {
            ctx,
            hooks: outer,
            trust: script.trust,
            limits,
        };

        let returned = run_with_db(conn, &env, move |client, cancelled| {
            let mut engine = limited_engine(&limits, cancelled);
            crate::script::api::register_loom_api(&mut engine);
            let mut scope = Scope::new();
            scope.push("__loom_user", who.user.clone());
            scope.push("__loom_roles", who.roles.clone());
            register_db_api(&mut engine, client, who);
            let r = engine.call_fn::<Dynamic>(&mut scope, &ast, fn_name, (doc_dynamic,))?;
            Ok(crate::script::convert::dynamic_to_json(&r))
        })
        .await
        .map_err(|e| match e {
            LoomError::Script(m) => {
                LoomError::Script(format!("Error in {}.{}(): {}", doctype, fn_name, m))
            }
            other => other,
        })?;

        // If the hook returned a map, merge it back into the doc
        if let (Some(update_obj), Some(doc_obj)) = (returned.as_object(), doc.as_object_mut()) {
            for (k, v) in update_obj {
                doc_obj.insert(k.clone(), v.clone());
            }
        }
        Ok(())
    }
}
