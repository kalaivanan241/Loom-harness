//! The operations a changeset is made of. They are the only way the AI
//! assistant (or anyone using the changeset API) changes a site's schema,
//! permissions, scripts, workspaces and dashboards.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::doctype::meta::{DocFieldMeta, DocPermMeta, Meta};

/// One proposed change.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChangesetOp {
    /// Create a new DocType (and its table).
    CreateDoctype { doctype: Meta },
    /// Replace an existing DocType's whole definition. Fields that disappear
    /// have their columns dropped, which is destructive.
    UpdateDoctype { doctype: Meta },
    /// Delete a DocType and drop its table (destructive).
    DeleteDoctype { name: String },
    /// Add a field to a DocType, after `after` (a fieldname) or at the end.
    AddField {
        doctype: String,
        field: DocFieldMeta,
        #[serde(default)]
        after: Option<String>,
    },
    /// Replace one field's definition; `field.fieldname` picks the field.
    UpdateField {
        doctype: String,
        field: DocFieldMeta,
    },
    /// Remove a field and drop its column (destructive).
    RemoveField { doctype: String, fieldname: String },
    /// Replace a DocType's permission rules.
    SetPermissions {
        doctype: String,
        permissions: Vec<DocPermMeta>,
    },
    /// Set (or replace) the Rhai hook script of a DocType. Scripts must come
    /// with tests; a changeset whose tests fail cannot be approved.
    SetScript {
        doctype: String,
        script: String,
        #[serde(default)]
        tests: Vec<ScriptTest>,
    },
    /// Create or replace an app's workspace: its tile on the home page and
    /// the shortcuts shown on its page and in the sidebar.
    SetWorkspace { app: AppSpec },
    /// Replace an app's default dashboard widgets.
    SetDashboard {
        app: String,
        widgets: Vec<DashboardWidget>,
    },
    /// Install (and enable) a plugin from an uploaded package, named by its
    /// SHA-256. `approve_permissions` must list exactly the permissions its
    /// manifest asks for: approving the changeset approves them.
    InstallPlugin {
        package: String,
        #[serde(default)]
        approve_permissions: Vec<String>,
    },
    /// Replace an installed plugin with another version of it.
    UpgradePlugin {
        plugin: String,
        package: String,
        #[serde(default)]
        approve_permissions: Vec<String>,
    },
    /// Enable or disable an installed plugin, at the version it has.
    SetPluginState { plugin: String, enabled: bool },
    /// Remove a plugin. Its DocTypes and data are kept unless `delete_data`.
    UninstallPlugin {
        plugin: String,
        #[serde(default)]
        delete_data: bool,
    },
}

impl ChangesetOp {
    /// The DocType this operation changes, if any.
    pub fn doctype(&self) -> Option<&str> {
        match self {
            ChangesetOp::CreateDoctype { doctype } | ChangesetOp::UpdateDoctype { doctype } => {
                Some(&doctype.name)
            }
            ChangesetOp::DeleteDoctype { name } => Some(name),
            ChangesetOp::AddField { doctype, .. }
            | ChangesetOp::UpdateField { doctype, .. }
            | ChangesetOp::RemoveField { doctype, .. }
            | ChangesetOp::SetPermissions { doctype, .. }
            | ChangesetOp::SetScript { doctype, .. } => Some(doctype),
            ChangesetOp::SetWorkspace { .. }
            | ChangesetOp::SetDashboard { .. }
            | ChangesetOp::InstallPlugin { .. }
            | ChangesetOp::UpgradePlugin { .. }
            | ChangesetOp::SetPluginState { .. }
            | ChangesetOp::UninstallPlugin { .. } => None,
        }
    }

    /// Handled by the plugin host (see [`super::plugins`]).
    pub fn is_plugin_op(&self) -> bool {
        matches!(
            self,
            ChangesetOp::InstallPlugin { .. }
                | ChangesetOp::UpgradePlugin { .. }
                | ChangesetOp::SetPluginState { .. }
                | ChangesetOp::UninstallPlugin { .. }
        )
    }
}

/// An app: a tile on the home page that groups DocTypes (by module) and
/// shortcuts.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct AppSpec {
    /// Slug used in URLs, e.g. `gym` → `/app/gym`. Lowercase letters,
    /// digits and underscores.
    pub name: String,
    pub title: String,
    /// One of: home, grid, document, users, settings, shield, lock, chart,
    /// check, cube, bolt.
    #[serde(default)]
    pub icon: Option<String>,
    /// CSS colour, e.g. `#16a34a`.
    #[serde(default)]
    pub color: Option<String>,
    /// DocType modules that belong to this app.
    #[serde(default)]
    pub modules: Vec<String>,
    #[serde(default)]
    pub workspace: Vec<WorkspaceItem>,
}

/// A shortcut on an app's workspace.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct WorkspaceItem {
    pub label: String,
    /// A desk route, e.g. `/app/Gym Member` or `/app/Gym Member/new`.
    pub route: String,
    #[serde(default)]
    pub icon: Option<String>,
    /// `icons` (page only), `sidebar` (sidebar only) or `both` (default).
    #[serde(default)]
    pub display: Option<String>,
}

/// A dashboard widget. Values come from `/api/aggregate` with the viewer's
/// permissions.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct DashboardWidget {
    /// `number`, `chart` or `shortcut`.
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doctype: Option<String>,
    /// List filters, e.g. `[["status", "=", "Active"]]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<Value>,
    /// `count` (default) or `sum`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<String>,
    /// The number field to sum when `aggregate` is `sum`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_field: Option<String>,
    /// Charts: the field to group by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Charts: `bar`, `line` or `donut`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chart_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    /// Shortcuts: the route to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Grid columns to span, 1–4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<u8>,
}

/// A test for a script: insert `doc` (after the `setup` records) with the
/// changeset applied, then check the saved document or the error.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct ScriptTest {
    pub name: String,
    /// The DocType to insert into; defaults to the script's DocType.
    #[serde(default)]
    pub doctype: Option<String>,
    /// Records to insert first (e.g. the Member a Payment links to).
    #[serde(default)]
    pub setup: Vec<SetupRecord>,
    /// The document to insert.
    pub doc: Value,
    /// Expected values on the saved document (Currency compared exactly as
    /// decimals, so `"0.3"` equals `"0.30"`).
    #[serde(default)]
    pub expect: serde_json::Map<String, Value>,
    /// If set, the insert must fail with an error containing this text.
    #[serde(default)]
    pub expect_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct SetupRecord {
    pub doctype: String,
    pub doc: Value,
}

/// The outcome of one script test.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct TestResult {
    pub script: String,
    pub name: String,
    pub passed: bool,
    pub message: String,
}
