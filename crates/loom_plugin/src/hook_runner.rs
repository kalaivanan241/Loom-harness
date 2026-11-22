//! One hook runner for everything: the DocType's Rhai script first, then
//! plugin hooks in activation order, then registration order within a
//! plugin. Every caller that takes `&dyn HookRunner` gets plugin hooks.

use std::sync::Arc;

use loom_core::context::RequestContext;
use loom_core::doctype::controller::HookRunner;
use loom_core::doctype::hook_runner::RhaiHookRunner;
use loom_core::doctype::hooks::HookEvent;
use loom_core::error::{LoomError, LoomResult};
use loom_core::perms::grant::doc_permission;
use loom_core::perms::DocAction;
use serde_json::{json, Value};
use sqlx::PgConnection;

use crate::error::PluginError;
use crate::permission::Action;
use crate::pool::{Invocation, Lane};
use crate::registry::{Handler, Registry};
use crate::serve::{self, CallEnv, Conn, Phase};

/// Fields a `before_*` hook may not change: identity and bookkeeping.
const SYSTEM_FIELDS: &[&str] = &[
    "id",
    "name",
    "doctype",
    "owner",
    "creation",
    "modified",
    "modified_by",
    "docstatus",
];

pub struct CompositeHookRunner {
    rhai: Arc<RhaiHookRunner>,
    registry: Arc<Registry>,
}

impl std::fmt::Debug for CompositeHookRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompositeHookRunner")
            .field("rhai", &self.rhai)
            .finish_non_exhaustive()
    }
}

/// Script loading and limits are the Rhai runner's.
impl std::ops::Deref for CompositeHookRunner {
    type Target = RhaiHookRunner;

    fn deref(&self) -> &RhaiHookRunner {
        &self.rhai
    }
}

impl CompositeHookRunner {
    pub fn new(rhai: Arc<RhaiHookRunner>, registry: Arc<Registry>) -> Self {
        Self { rhai, registry }
    }

    /// Rhai scripts only, with an empty plugin registry (tools, tests).
    pub fn without_plugins(rhai: RhaiHookRunner) -> Self {
        Self::new(Arc::new(rhai), Arc::new(Registry::new()))
    }

    pub fn rhai(&self) -> &Arc<RhaiHookRunner> {
        &self.rhai
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    async fn run_plugin_hook(
        &self,
        handler: &Handler,
        event: &str,
        doctype: &str,
        doc: &mut Value,
        ctx: &RequestContext,
        conn: &mut PgConnection,
    ) -> LoomResult<()> {
        let plugin = &handler.plugin;
        let env = CallEnv {
            ctx: serve::acting_for(ctx, plugin),
            hooks: self,
            phase: Phase::InTransaction,
            plugin: plugin.clone(),
            registry: &self.registry,
        };
        let info = json!({ "event": event, "doctype": doctype, "user": ctx.user });
        let inv = Invocation::new(
            handler.id,
            vec![doc.clone(), info],
            Phase::InTransaction.limits(Lane::Interactive),
        );
        let returned = serve::invoke(&mut Conn::Tx(conn), &env, Lane::Interactive, inv)
            .await
            .map_err(|e| hook_error(plugin.name(), event, doctype, e))?;
        if !event.starts_with("before_") && event != "validate" {
            return Ok(()); // after-write hooks can't change the stored document
        }
        let patch = match returned {
            Value::Null => return Ok(()),
            Value::Object(patch) if patch.is_empty() => return Ok(()),
            Value::Object(patch) => patch,
            _ => {
                return Err(LoomError::Plugin(format!(
                    "{}'s {event} hook on {doctype} must return an object of changes or nothing",
                    plugin.name()
                )))
            }
        };
        if !plugin
            .manifest
            .permissions
            .allows_doc(Action::Write, doctype, &plugin.owned_doctypes)
        {
            return Err(LoomError::NotGranted {
                plugin: plugin.name().into(),
                permission: doc_permission(DocAction::Write, doctype),
            });
        }
        if let Some(field) = patch.keys().find(|k| SYSTEM_FIELDS.contains(&k.as_str())) {
            return Err(LoomError::Plugin(format!(
                "{}'s {event} hook on {doctype} can't change {field}",
                plugin.name()
            )));
        }
        if let Some(doc) = doc.as_object_mut() {
            doc.extend(patch);
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl HookRunner for CompositeHookRunner {
    async fn run_hook(
        &self,
        event: HookEvent,
        doctype: &str,
        doc: &mut Value,
        ctx: &RequestContext,
        conn: &mut PgConnection,
    ) -> LoomResult<()> {
        self.rhai
            .run_hook_within(event, doctype, doc, ctx, conn, self)
            .await?;
        let name = event.as_str();
        let exposed = matches!(
            event,
            HookEvent::BeforeInsert
                | HookEvent::BeforeSave
                | HookEvent::Validate
                | HookEvent::BeforeSubmit
                | HookEvent::BeforeCancel
                | HookEvent::AfterSave
                | HookEvent::OnSubmit
                | HookEvent::OnCancel
        );
        if exposed {
            for handler in self.registry.hooks(doctype, name) {
                self.run_plugin_hook(&handler, name, doctype, doc, ctx, conn)
                    .await?;
            }
        }
        // after_commit: one outbox row, in this transaction, delivered once
        // it commits.
        let commits = matches!(
            event,
            HookEvent::AfterSave | HookEvent::OnSubmit | HookEvent::OnCancel | HookEvent::OnTrash
        );
        if commits && self.registry.has_hook(doctype, "after_commit") {
            let docname = doc
                .get("id")
                .or_else(|| doc.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            loom_queue::outbox::write_in(
                conn,
                &format!("after_commit:{name}"),
                doctype,
                &docname,
                doc,
                &ctx.user,
            )
            .await
            .map_err(|e| LoomError::Internal(e.to_string()))?;
        }
        Ok(())
    }
}

/// A throw from a hook blocks the save with its message, as a validation
/// error (or a permission error, if that is what it was). A limit hit or a
/// crash is the plugin's fault and reported as such.
fn hook_error(plugin: &str, event: &str, doctype: &str, e: PluginError) -> LoomError {
    match e {
        PluginError::Thrown { name, message, .. } if name == "PermissionDenied" => {
            LoomError::PermissionDenied(message)
        }
        PluginError::Thrown { message, .. } => LoomError::Validation(message),
        other => LoomError::Plugin(format!("{plugin}'s {event} hook on {doctype}: {other}")),
    }
}
