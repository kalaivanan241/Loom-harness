//! Plugin operations in changesets. The plugin host implements
//! [`PluginOps`] (this crate can't depend on it) and registers it once per
//! process; the engine expands plugin operations through it, so a plugin's
//! DocTypes go through the same diff, SQL preview and destructive checks
//! as any other.

use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;

use super::ops::ChangesetOp;
use crate::doctype::meta::Meta;
use crate::doctype::DocTypeRegistry;
use crate::error::LoomResult;

/// Starts the review line about an upgrade's effect on the site's data. The
/// line is in the changeset's diff when it's reviewed; applying recomputes
/// it and refuses if it differs.
pub const DATA_REVIEW: &str = "Existing data";

/// Starts the review lines naming the tables a changeset locks while it
/// applies; the desk shows them as a notice on the changeset.
pub const LOCKS_REVIEW: &str = "While this applies";

/// What a changeset's plugin operations will do.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PluginPlan {
    /// DocTypes to create or replace (the plugins' own).
    pub doctypes: Vec<Meta>,
    /// DocTypes to delete (an uninstall that deletes data, an upgrade that
    /// drops one).
    pub delete_doctypes: Vec<String>,
    /// Lines for the reviewer: versions, permissions in plain language
    /// with what changed, dependencies.
    pub review: Vec<String>,
    /// Things the reviewer should look at twice (wildcards, public routes,
    /// new secrets, writes outside the plugin's own DocTypes).
    pub flags: Vec<String>,
    /// Field-name prefixes plugins reserve (`<namespace>_`), with the
    /// DocTypes each plugin owns (where its prefix is allowed).
    pub reserved: Vec<(String, String, Vec<String>)>,
    /// Opaque to the engine: what `apply` writes.
    pub data: Value,
    /// The changeset being applied (set by `apply`).
    #[serde(default)]
    pub changeset: String,
}

#[async_trait::async_trait]
pub trait PluginOps: Send + Sync {
    /// Check `ops` (all plugin operations) and say what they will do.
    async fn resolve(
        &self,
        conn: &mut PgConnection,
        registry: &DocTypeRegistry,
        ops: &[ChangesetOp],
    ) -> LoomResult<PluginPlan>;

    /// The prefixes installed plugins reserve, for changesets with no plugin
    /// operations.
    async fn reserved(
        &self,
        conn: &mut PgConnection,
    ) -> LoomResult<Vec<(String, String, Vec<String>)>>;

    /// Write the plugin rows and run upgrade migrations on the apply
    /// transaction; return what [`PluginOps::rollback`] needs to undo them.
    /// `ctx` is the applying context (its registry is the site's before the
    /// changeset).
    async fn apply(
        &self,
        conn: &mut PgConnection,
        plan: &PluginPlan,
        ctx: &crate::context::RequestContext,
    ) -> LoomResult<Value>;

    /// Before the schema changes: an uninstall that deletes data runs the
    /// plugin's down migrations while its DocTypes still exist.
    async fn prepare(
        &self,
        conn: &mut PgConnection,
        plan: &PluginPlan,
        ctx: &crate::context::RequestContext,
    ) -> LoomResult<()> {
        let _ = (conn, plan, ctx);
        Ok(())
    }

    /// Undo an apply: down migrations, then the previous rows. Runs before
    /// the schema is rolled back, so down migrations still see it.
    async fn rollback(
        &self,
        conn: &mut PgConnection,
        undo: &Value,
        ctx: &crate::context::RequestContext,
    ) -> LoomResult<()>;

    /// Run the tests of every plugin `ops` install or upgrade, on the
    /// server (a test report inside a package is never trusted).
    async fn run_tests(
        &self,
        pool: &sqlx::PgPool,
        registry: &DocTypeRegistry,
        ops: &[ChangesetOp],
    ) -> LoomResult<Vec<super::ops::TestResult>>;
}

static PLUGIN_OPS: OnceLock<Arc<dyn PluginOps>> = OnceLock::new();

/// Register the plugin host's implementation. Later calls are ignored.
pub fn register(ops: Arc<dyn PluginOps>) {
    let _ = PLUGIN_OPS.set(ops);
}

pub fn get() -> Option<&'static Arc<dyn PluginOps>> {
    PLUGIN_OPS.get()
}
