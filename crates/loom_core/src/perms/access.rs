//! Permission checks for a [`RequestContext`]: the one place that decides
//! who a call acts as.
//!
//! | Caller | Rule |
//! |---|---|
//! | a person | their role rules, field levels and row restrictions |
//! | a plugin acting for a person | the plugin's grant **and** the person's permissions |
//! | a plugin with no person (service user) | the plugin's grant only, on every field and row |
//!
//! Protected DocTypes are never written on a plugin's behalf, whatever it
//! was granted.

use std::collections::HashSet;

use serde_json::Value;

use crate::changeset::CORE_DOCTYPES;
use crate::context::RequestContext;
use crate::doctype::meta::Meta;
use crate::error::{LoomError, LoomResult};

use super::grant::{doc_permission, DocAction};
use super::{allowed_permlevels, check_permission, has_permission, requires_owner, PermType};

/// The flag the changeset module sets on the context it writes with: only
/// it changes Changeset documents.
pub const CHANGESET_WRITER: &str = "changeset_writer";

/// A changeset changes only through its own actions (draft, test, approve,
/// apply, reject, roll back), never as a document, even for Administrator:
/// otherwise `tests_passed` or `status` could be set by hand.
pub fn check_changeset_writer(ctx: &RequestContext, meta: &Meta) -> LoomResult<()> {
    if meta.name == crate::changeset::CHANGESET
        && !ctx.flags.get(CHANGESET_WRITER).copied().unwrap_or(false)
    {
        return Err(LoomError::PermissionDenied(
            "changesets change only through their actions (test, approve, apply, reject, roll back), not as documents".into(),
        ));
    }
    Ok(())
}

/// Core DocTypes and DocTypes marked `protected`.
pub fn is_protected(meta: &Meta) -> bool {
    meta.protected || CORE_DOCTYPES.contains(&meta.name.as_str())
}

/// Check the plugin grant (when the call is a plugin's) and then the role
/// rules. Callers skip this when `ctx.ignore_permissions()`, which is never
/// true for a plugin's call.
pub fn check_for(
    ctx: &RequestContext,
    meta: &Meta,
    doc: Option<&Value>,
    ptype: PermType,
) -> LoomResult<()> {
    check_grant(ctx, meta, DocAction::for_ptype(ptype))?;
    if ctx.is_service_user() {
        return Ok(());
    }
    check_permission(meta, doc, ptype, &ctx.user, &ctx.roles)
}

/// The plugin part of [`check_for`] alone: protected DocTypes, then the
/// grant. Nothing to check when the call isn't a plugin's. A plugin's
/// request is checked with this before any document is looked up, so a
/// missing grant is reported as such, never as "not found".
pub fn check_grant(ctx: &RequestContext, meta: &Meta, action: DocAction) -> LoomResult<()> {
    let Some(grant) = &ctx.plugin else {
        return Ok(());
    };
    if action != DocAction::Read && is_protected(meta) {
        return Err(LoomError::PermissionDenied(format!(
            "plugins cannot change {} documents",
            meta.name
        )));
    }
    if !grant.allows(&meta.name, action) {
        return Err(LoomError::NotGranted {
            plugin: grant.plugin.clone(),
            permission: doc_permission(action, &meta.name),
        });
    }
    Ok(())
}

/// [`check_for`] as a yes/no answer.
pub fn has_permission_for(
    ctx: &RequestContext,
    meta: &Meta,
    doc: Option<&Value>,
    ptype: PermType,
) -> bool {
    match ctx.plugin {
        Some(_) => check_for(ctx, meta, doc, ptype).is_ok(),
        None => has_permission(meta, doc, ptype, &ctx.user, &ctx.roles),
    }
}

/// The field levels `ctx` may read or write. A plugin's service user, like
/// Administrator, has every level of a DocType it was granted.
pub fn levels_for(ctx: &RequestContext, meta: &Meta, ptype: PermType) -> HashSet<u8> {
    if ctx.is_service_user() || ctx.is_administrator() {
        let mut all: HashSet<u8> = meta.fields.iter().map(|f| f.permlevel).collect();
        all.insert(0);
        return all;
    }
    allowed_permlevels(meta, ptype, &ctx.roles)
}

/// Whether `ctx` only sees documents it owns (`if_owner` rules).
pub fn requires_owner_for(ctx: &RequestContext, meta: &Meta, ptype: PermType) -> bool {
    !ctx.is_service_user() && requires_owner(meta, ptype, &ctx.user, &ctx.roles)
}

/// Whether the user's row-level restrictions (user permissions) apply.
/// A plugin's service user has none: it was approved for the whole DocType.
pub fn row_restrictions_apply(ctx: &RequestContext) -> bool {
    !ctx.is_service_user()
}
