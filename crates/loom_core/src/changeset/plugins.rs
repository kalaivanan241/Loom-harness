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

    /// Write the plugin rows on the apply transaction and return what
    /// [`PluginOps::rollback`] needs to undo them.
    async fn apply(&self, conn: &mut PgConnection, plan: &PluginPlan) -> LoomResult<Value>;

    async fn rollback(&self, conn: &mut PgConnection, undo: &Value) -> LoomResult<()>;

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
