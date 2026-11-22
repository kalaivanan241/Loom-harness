//! What a plugin was approved to do with documents.
//!
//! A [`PluginGrant`] travels in [`crate::RequestContext::plugin`] for every
//! call made on a plugin's behalf. It is checked before the user's own
//! permissions, so a plugin can never do more than it was approved for,
//! whoever it is acting for.

use std::collections::{HashMap, HashSet};

use super::PermType;

/// The document actions a plugin permission (`doc:<action>:<DocType>`) names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocAction {
    Read,
    Write,
    Submit,
    Delete,
}

impl DocAction {
    /// The action a permission type needs. `write` covers create and
    /// update; `submit` covers submit, cancel and amend.
    pub fn for_ptype(ptype: PermType) -> Self {
        match ptype {
            PermType::Read | PermType::Report | PermType::Export | PermType::Print => {
                DocAction::Read
            }
            PermType::Write | PermType::Create | PermType::Email | PermType::Share => {
                DocAction::Write
            }
            PermType::Submit | PermType::Cancel | PermType::Amend => DocAction::Submit,
            PermType::Delete => DocAction::Delete,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DocAction::Read => "read",
            DocAction::Write => "write",
            DocAction::Submit => "submit",
            DocAction::Delete => "delete",
        }
    }
}

/// A plugin's approved document permissions, and whether it is acting for
/// a person.
#[derive(Debug, Clone, Default)]
pub struct PluginGrant {
    pub plugin: String,
    pub version: String,
    /// DocType → approved actions. Wildcards for the plugin's own DocTypes
    /// are expanded to names before the grant is built.
    pub docs: HashMap<String, HashSet<DocAction>>,
    /// No person is behind this call (a public route, a job, a schedule):
    /// the plugin acts as its own service user, and the grant replaces the
    /// role, field and row checks instead of narrowing them.
    pub service_user: bool,
}

impl PluginGrant {
    pub fn allows(&self, doctype: &str, action: DocAction) -> bool {
        self.docs
            .get(doctype)
            .is_some_and(|actions| actions.contains(&action))
    }

    /// Allow `action` on `doctype` (builder style, for hosts and tests).
    pub fn with(mut self, doctype: &str, action: DocAction) -> Self {
        self.docs
            .entry(doctype.to_string())
            .or_default()
            .insert(action);
        self
    }
}

/// The permission string a plugin would need, e.g. `doc:read:Customer`.
pub fn doc_permission(action: DocAction, doctype: &str) -> String {
    format!("doc:{}:{}", action.as_str(), doctype)
}
