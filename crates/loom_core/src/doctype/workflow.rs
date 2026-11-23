use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{LoomError, LoomResult};
use crate::script::convert::{doc_to_dynamic, CurrencyMap};

/// A workflow defines state transitions for a submittable document.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[ts(export)]
pub struct Workflow {
    pub name: String,
    pub document_type: String,
    pub states: Vec<WorkflowState>,
    pub transitions: Vec<WorkflowTransition>,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[ts(export)]
pub struct WorkflowState {
    pub state: String,
    pub doc_status: u8, // 0, 1, or 2
    #[serde(default)]
    pub allow_edit: Option<String>, // Role that can edit in this state
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[ts(export)]
pub struct WorkflowTransition {
    pub state: String,      // From state
    pub action: String,     // e.g., "Approve", "Reject"
    pub next_state: String, // To state
    pub allowed: String,    // Role
    /// A Rhai expression over `doc` and `user` that must be true, e.g.
    /// `doc.grand_total > 1000`.
    #[serde(default)]
    pub condition: Option<String>,
    /// Whether the document's owner may take this transition themselves.
    /// Unset means yes, as in Frappe; Administrator always may.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_self_approval: Option<bool>,
}

/// A transition someone can take now, as the desk shows it.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct AvailableTransition {
    pub action: String,
    pub next_state: String,
    /// The docstatus after it: from 0 to 1 submits, from 1 to 2 cancels.
    pub next_doc_status: u8,
}

/// A document's workflow state and the transitions open to this user.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct WorkflowStatus {
    pub workflow: String,
    pub state: String,
    pub doc_status: u8,
    pub transitions: Vec<AvailableTransition>,
}

/// Operation budget for one transition condition: an expression, not a
/// script.
const CONDITION_OPERATIONS: u64 = 10_000;

/// Whether `condition` holds for `doc` and `user`. An expression that
/// fails or isn't a boolean is an error, never "true".
pub fn condition_holds(
    condition: &str,
    doc: &Value,
    currency: &CurrencyMap,
    user: &str,
) -> LoomResult<bool> {
    let mut engine = crate::script::create_engine();
    engine.set_max_operations(CONDITION_OPERATIONS);
    let mut scope = rhai::Scope::new();
    scope.push_constant("doc", doc_to_dynamic(doc, currency));
    scope.push_constant("user", user.to_string());
    engine
        .eval_expression_with_scope::<bool>(&mut scope, condition)
        .map_err(|e| LoomError::Validation(format!("Workflow condition `{condition}`: {e}")))
}

impl Workflow {
    /// Validate that a transition is allowed from the current state.
    pub fn validate_transition(
        &self,
        current_state: &str,
        action: &str,
        user_roles: &[String],
    ) -> LoomResult<&WorkflowTransition> {
        let transition = self
            .transitions
            .iter()
            .find(|t| t.state == current_state && t.action == action)
            .ok_or_else(|| {
                LoomError::Validation(format!(
                    "No transition '{}' from state '{}'",
                    action, current_state
                ))
            })?;

        if !user_roles.iter().any(|r| r == &transition.allowed) {
            return Err(LoomError::PermissionDenied(format!(
                "Role '{}' required for action '{}' in state '{}'",
                transition.allowed, action, current_state
            )));
        }

        Ok(transition)
    }

    /// The document's state: its `workflow_state`, or the first state.
    pub fn current_state(&self, doc: &Value) -> String {
        doc.get("workflow_state")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| self.initial_state().map(|s| s.state.clone()))
            .unwrap_or_default()
    }

    /// Check that `user` may take `action` on `doc` now: a transition named
    /// `action` exists from its state, allows one of their roles, its
    /// condition holds, and, unless it allows self-approval, they don't own
    /// `doc`. With several such transitions, the first that passes wins.
    /// Listing ([`Self::available`]) and applying both use this.
    pub fn check(
        &self,
        doc: &Value,
        currency: &CurrencyMap,
        action: &str,
        user: &str,
        roles: &[String],
    ) -> LoomResult<&WorkflowTransition> {
        let state = self.current_state(doc);
        let mut refusal = None;
        for t in self
            .transitions
            .iter()
            .filter(|t| t.state == state && t.action == action)
        {
            match refusal_of(t, doc, currency, user, roles) {
                None => return Ok(t),
                Some(e) => {
                    refusal.get_or_insert(e);
                }
            }
        }
        Err(refusal.unwrap_or_else(|| {
            LoomError::Validation(format!("No transition '{}' from state '{}'", action, state))
        }))
    }

    /// The transitions `user` may take on `doc` now (see [`Self::check`]).
    /// A transition whose condition can't be evaluated is left out.
    pub fn available(
        &self,
        doc: &Value,
        currency: &CurrencyMap,
        user: &str,
        roles: &[String],
    ) -> Vec<AvailableTransition> {
        let state = self.current_state(doc);
        self.transitions
            .iter()
            .filter(|t| t.state == state)
            .filter(|t| refusal_of(t, doc, currency, user, roles).is_none())
            .filter_map(|t| {
                let next = self.states.iter().find(|s| s.state == t.next_state)?;
                Some(AvailableTransition {
                    action: t.action.clone(),
                    next_state: t.next_state.clone(),
                    next_doc_status: next.doc_status,
                })
            })
            .fold(Vec::new(), |mut out: Vec<AvailableTransition>, t| {
                // One entry per action, even if several transitions allow it.
                if !out.iter().any(|o| o.action == t.action) {
                    out.push(t);
                }
                out
            })
    }

    /// Get the initial state of the workflow.
    pub fn initial_state(&self) -> Option<&WorkflowState> {
        self.states.first()
    }
}

/// Why `user` can't take `t` on `doc`, or `None` if they can.
fn refusal_of(
    t: &WorkflowTransition,
    doc: &Value,
    currency: &CurrencyMap,
    user: &str,
    roles: &[String],
) -> Option<LoomError> {
    if !roles.iter().any(|r| r == &t.allowed) {
        return Some(LoomError::PermissionDenied(format!(
            "Role '{}' required for action '{}' in state '{}'",
            t.allowed, t.action, t.state
        )));
    }
    let owner = doc.get("owner").and_then(|v| v.as_str());
    if t.allow_self_approval == Some(false) && owner == Some(user) && user != "Administrator" {
        return Some(LoomError::PermissionDenied(format!(
            "'{}' can't be taken by the document's creator: someone else must do it",
            t.action
        )));
    }
    if let Some(condition) = t.condition.as_deref().filter(|c| !c.trim().is_empty()) {
        match condition_holds(condition, doc, currency, user) {
            Ok(true) => {}
            Ok(false) => {
                return Some(LoomError::Validation(format!(
                    "'{}' isn't allowed for this document: `{condition}` is false",
                    t.action
                )))
            }
            Err(e) => return Some(e),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn flow(condition: &str) -> Workflow {
        serde_json::from_value(json!({
            "name": "W", "document_type": "D", "is_active": true,
            "states": [{ "state": "Open", "doc_status": 0 }, { "state": "Done", "doc_status": 0 }],
            "transitions": [{ "state": "Open", "action": "Finish", "next_state": "Done", "allowed": "R", "condition": condition }]
        }))
        .unwrap()
    }

    #[test]
    fn a_condition_must_be_a_boolean_that_evaluates() {
        let doc = json!({ "qty": 3, "owner": "a@x" });
        let none = CurrencyMap::default();
        let roles = ["R".to_string()];
        assert!(condition_holds("doc.qty > 2 && user == \"b@x\"", &doc, &none, "b@x").unwrap());
        assert!(condition_holds("doc.qty", &doc, &none, "b@x").is_err());
        assert!(condition_holds("doc.qty >", &doc, &none, "b@x").is_err());
        // Endless work is stopped by the operation budget.
        assert!(condition_holds(
            "(0..1000000).reduce(|s, x| s + x, 0) > 0",
            &doc,
            &none,
            "b@x"
        )
        .is_err());

        // A broken condition hides the action and refuses it; it never allows it.
        for broken in ["doc.qty", "nonsense("] {
            let w = flow(broken);
            assert!(w.available(&doc, &none, "b@x", &roles).is_empty());
            assert!(w.check(&doc, &none, "Finish", "b@x", &roles).is_err());
        }
        assert_eq!(
            flow("doc.qty == 3")
                .available(&doc, &none, "b@x", &roles)
                .len(),
            1
        );
    }
}
