use std::collections::HashMap;
use std::sync::Arc;

use sqlx::PgPool;

use crate::doctype::DocTypeRegistry;
use crate::perms::PluginGrant;

/// Request context that flows through the entire request lifecycle.
/// Contains user identity, permissions, site info, and database access.
#[derive(Debug, Clone)]
pub struct RequestContext {
    pub user: String,
    pub roles: Vec<String>,
    pub site: String,
    pub flags: HashMap<String, bool>,
    pub registry: Arc<DocTypeRegistry>,
    /// How many scripts deep this context is: a hook that saves another
    /// document runs that document's hooks one level deeper.
    pub script_depth: u32,
    /// Set when the call is made on a plugin's behalf: what the plugin was
    /// approved for (see [`crate::perms::access`]).
    pub plugin: Option<Arc<PluginGrant>>,
    pool: PgPool,
}

impl RequestContext {
    /// Create a new request context for an authenticated user.
    pub fn new(
        user: String,
        roles: Vec<String>,
        site: String,
        pool: PgPool,
        registry: Arc<DocTypeRegistry>,
    ) -> Self {
        Self {
            user,
            roles,
            site,
            flags: HashMap::new(),
            registry,
            script_depth: 0,
            plugin: None,
            pool,
        }
    }

    /// Create a system context (for CLI, migrations, background jobs).
    /// Runs as Administrator with all permissions.
    pub fn system(pool: PgPool, registry: Arc<DocTypeRegistry>) -> Self {
        Self {
            user: "Administrator".to_string(),
            roles: vec!["Administrator".to_string(), "All".to_string()],
            site: "default".to_string(),
            flags: HashMap::new(),
            registry,
            script_depth: 0,
            plugin: None,
            pool,
        }
    }

    /// Create a guest context (unauthenticated requests).
    pub fn guest(pool: PgPool, registry: Arc<DocTypeRegistry>) -> Self {
        Self {
            user: "Guest".to_string(),
            roles: vec!["Guest".to_string(), "All".to_string()],
            site: "default".to_string(),
            flags: HashMap::new(),
            registry,
            script_depth: 0,
            plugin: None,
            pool,
        }
    }

    /// Check if the current user is the Administrator.
    pub fn is_administrator(&self) -> bool {
        self.user == "Administrator" || self.roles.iter().any(|r| r == "Administrator")
    }

    /// Check if the current user has a specific role.
    pub fn has_role(&self, role: &str) -> bool {
        self.is_administrator() || self.roles.iter().any(|r| r == role)
    }

    /// Get a reference to the database pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Whether this is a plugin acting with no person behind the call.
    pub fn is_service_user(&self) -> bool {
        self.plugin.as_ref().is_some_and(|g| g.service_user)
    }

    /// Check if permissions should be ignored (e.g., system operations).
    /// Never for a plugin's call, even one made for Administrator.
    pub fn ignore_permissions(&self) -> bool {
        if self.plugin.is_some() {
            return false;
        }
        self.is_administrator()
            || self
                .flags
                .get("ignore_permissions")
                .copied()
                .unwrap_or(false)
    }
}
