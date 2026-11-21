//! The document lifecycle: permission checks, naming, hooks, validation,
//! writes, child rows and the activity log.
//!
//! Every write operation runs inside **one Postgres transaction**. The public
//! functions (`insert`, `update`, ...) begin the transaction, call the `*_in`
//! variant with it and commit; any error drops the transaction, which rolls
//! back the parent row, child rows, naming-series counters, activity records
//! and everything hooks and scripts wrote during the operation.
//!
//! The `*_in` variants take a connection that is already inside a
//! transaction, so callers that need several operations to succeed or fail
//! together (a script saving another document, a changeset, a fixtures
//! import) compose them into their own transaction.

use serde_json::Value;
use sqlx::PgConnection;

use crate::context::RequestContext;
use crate::db::activity;
use crate::error::{LoomError, LoomResult};
use crate::perms::{
    allowed_permlevels, check_permission, check_write_permlevels, strip_fields_by_permlevel,
    PermType,
};

use super::child;
use super::crud::{self, ListArgs};
use super::hooks::HookEvent;
use super::meta::Meta;
use super::naming::resolve_name;

/// Trait for executing hooks during the document lifecycle.
/// Implemented by RhaiHookRunner (and potentially WASM/compiled hook runners).
///
/// `conn` is the operation's transaction: anything the hook writes through it
/// commits or rolls back together with the document.
#[async_trait::async_trait]
pub trait HookRunner: Send + Sync {
    async fn run_hook(
        &self,
        event: HookEvent,
        doctype: &str,
        doc: &mut Value,
        ctx: &RequestContext,
        conn: &mut PgConnection,
    ) -> LoomResult<()>;
}

/// A no-op hook runner for when no scripts are loaded.
pub struct NoopHookRunner;

#[async_trait::async_trait]
impl HookRunner for NoopHookRunner {
    async fn run_hook(
        &self,
        _event: HookEvent,
        _doctype: &str,
        _doc: &mut Value,
        _ctx: &RequestContext,
        _conn: &mut PgConnection,
    ) -> LoomResult<()> {
        Ok(())
    }
}

async fn run(
    hooks: &dyn HookRunner,
    event: HookEvent,
    meta: &Meta,
    doc: &mut Value,
    ctx: &RequestContext,
    conn: &mut PgConnection,
) -> LoomResult<()> {
    hooks.run_hook(event, &meta.name, doc, ctx, conn).await
}

fn strip_for_reader(ctx: &RequestContext, meta: &Meta, doc: &mut Value) {
    if !ctx.ignore_permissions() {
        let read_levels = allowed_permlevels(meta, PermType::Read, &ctx.roles);
        strip_fields_by_permlevel(doc, meta, &read_levels);
        // Child rows follow the parent's field-level permissions.
        if let Some(obj) = doc.as_object_mut() {
            for field in meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
                if !read_levels.contains(&field.permlevel) {
                    obj.remove(&field.fieldname);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Insert
// ---------------------------------------------------------------------------

/// Insert a new document in its own transaction.
pub async fn insert(
    ctx: &RequestContext,
    meta: &Meta,
    doc: &mut Value,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    let mut tx = ctx.pool().begin().await?;
    let result = insert_in(&mut tx, ctx, meta, doc, hooks).await?;
    tx.commit().await?;
    Ok(result)
}

/// Insert a new document with the full lifecycle, on `conn`:
/// permission check → naming → fetch_from → before_insert → validate →
/// before_save → link validation → DB insert → child rows → after_insert →
/// after_save → activity log.
pub async fn insert_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    doc: &mut Value,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    if !ctx.ignore_permissions() {
        check_permission(meta, None, PermType::Create, &ctx.user, &ctx.roles)?;
        let write_levels = allowed_permlevels(meta, PermType::Write, &ctx.roles);
        check_write_permlevels(doc, meta, &write_levels)?;
    }

    // Generate name (the series counter row stays locked until commit)
    let name = resolve_name(meta, doc, conn).await?;
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("id".to_string(), Value::String(name));
    }

    crud::apply_fetch_from(conn, meta, doc).await?;

    run(hooks, HookEvent::BeforeInsert, meta, doc, ctx, conn).await?;
    run(hooks, HookEvent::Validate, meta, doc, ctx, conn).await?;
    run(hooks, HookEvent::BeforeSave, meta, doc, ctx, conn).await?;

    crud::validate_link_fields(conn, meta, doc).await?;
    crud::validate_mandatory_depends_on(meta, doc)?;

    let mut result = crud::insert_doc(conn, meta, doc, &ctx.user).await?;
    let parent_name = result
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // Child rows come from the submitted doc (the DB row has no Table columns)
    child::insert_children(conn, meta, &parent_name, doc, &ctx.user, &ctx.registry).await?;
    child::copy_child_rows(meta, doc, &mut result);

    run(hooks, HookEvent::AfterInsert, meta, &mut result, ctx, conn).await?;
    run(hooks, HookEvent::AfterSave, meta, &mut result, ctx, conn).await?;

    activity::log_activity(
        conn,
        &meta.name,
        &parent_name,
        "Created",
        &ctx.user,
        &serde_json::json!({}),
    )
    .await?;

    strip_for_reader(ctx, meta, &mut result);
    Ok(result)
}

// ---------------------------------------------------------------------------
// Read
// ---------------------------------------------------------------------------

/// Get a single document by name with permission check.
pub async fn get(ctx: &RequestContext, meta: &Meta, name: &str) -> LoomResult<Value> {
    let mut conn = ctx.pool().acquire().await?;
    get_in(&mut conn, ctx, meta, name).await
}

/// Get a single document (with its child rows) on `conn`.
pub async fn get_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
) -> LoomResult<Value> {
    let mut doc = crud::get_doc(conn, meta, name).await?;

    if !ctx.ignore_permissions() {
        check_permission(meta, Some(&doc), PermType::Read, &ctx.user, &ctx.roles)?;
    }

    child::load_children(conn, meta, &mut doc, &ctx.registry).await?;
    strip_for_reader(ctx, meta, &mut doc);
    Ok(doc)
}

/// Get a list of documents with permission check.
pub async fn get_list(
    ctx: &RequestContext,
    meta: &Meta,
    args: &ListArgs<'_>,
) -> LoomResult<Vec<Value>> {
    let mut conn = ctx.pool().acquire().await?;
    get_list_in(&mut conn, ctx, meta, args).await
}

/// Get a list of documents on `conn`, applying role permissions, user
/// permissions (row level) and field-level stripping.
pub async fn get_list_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    args: &ListArgs<'_>,
) -> LoomResult<Vec<Value>> {
    if !ctx.ignore_permissions() {
        check_permission(meta, None, PermType::Read, &ctx.user, &ctx.roles)?;
    }

    let merged = if ctx.ignore_permissions() {
        None
    } else {
        restricted_filters(conn, ctx, meta, args.filters).await?
    };
    let effective = ListArgs {
        filters: merged.as_ref().or(args.filters),
        ..*args
    };

    let mut docs = crud::get_list(conn, meta, &effective).await?;

    if !ctx.ignore_permissions() {
        let read_levels = allowed_permlevels(meta, PermType::Read, &ctx.roles);
        for doc in &mut docs {
            strip_fields_by_permlevel(doc, meta, &read_levels);
        }
    }

    Ok(docs)
}

/// Merge the caller's filters with the user's row-level restrictions.
/// Returns `None` when no restriction applies.
async fn restricted_filters(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    filters: Option<&Value>,
) -> LoomResult<Option<Value>> {
    let user_perms = crate::perms::get_user_permissions(conn, &ctx.user).await?;
    if user_perms.is_empty() {
        return Ok(None);
    }
    let (perm_clauses, _perm_values) =
        crate::perms::build_user_perm_filters(meta, &user_perms, &meta.name);
    if perm_clauses.is_empty() {
        return Ok(None);
    }

    let mut all_filters: Vec<Value> = Vec::new();
    if let Some(existing) = filters {
        if let Some(arr) = existing.as_array() {
            all_filters.extend(arr.iter().cloned());
        } else if let Some(obj) = existing.as_object() {
            for (k, v) in obj {
                all_filters.push(serde_json::json!([k, "=", v]));
            }
        }
    }

    // Rebuild the user permission restrictions as ["field", "in", [values]].
    for perm in &user_perms {
        let applies = match &perm.applicable_for {
            Some(dt) => dt == &meta.name,
            None => true,
        };
        if !applies {
            continue;
        }
        let allowed: Vec<Value> = user_perms
            .iter()
            .filter(|p| p.allow == perm.allow && p.applicable_for == perm.applicable_for)
            .map(|p| Value::String(p.for_value.clone()))
            .collect();

        if perm.allow == meta.name {
            all_filters.push(serde_json::json!(["id", "in", allowed]));
        } else {
            for field in &meta.fields {
                if field.fieldtype == super::meta::FieldType::Link
                    && field.options.as_deref() == Some(&perm.allow)
                {
                    all_filters.push(serde_json::json!([field.fieldname, "in", allowed]));
                }
            }
        }
    }

    // Deduplicate IN clauses on the same field
    let mut seen_fields = std::collections::HashSet::new();
    all_filters.retain(|f| {
        if let Some(arr) = f.as_array() {
            if let (Some(field), Some("in")) = (
                arr.first().and_then(|v| v.as_str()),
                arr.get(1).and_then(|v| v.as_str()),
            ) {
                return seen_fields.insert(format!("{}:in", field));
            }
        }
        true
    });

    Ok(Some(Value::Array(all_filters)))
}

// ---------------------------------------------------------------------------
// Update
// ---------------------------------------------------------------------------

/// Update an existing document in its own transaction.
pub async fn update(
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    doc: &mut Value,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    let mut tx = ctx.pool().begin().await?;
    let result = update_in(&mut tx, ctx, meta, name, doc, hooks).await?;
    tx.commit().await?;
    Ok(result)
}

/// Update an existing document with the full lifecycle, on `conn`:
/// permission check → permlevel write check → merge onto the stored
/// document → fetch_from → before_save → validate → link validation →
/// DB update → child rows → on_update → after_save → activity log.
///
/// `doc` may be partial; hooks always see the whole document.
pub async fn update_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    doc: &mut Value,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    // Lock the row for the rest of the transaction: concurrent saves of the
    // same document queue up instead of overwriting each other's child rows.
    let mut existing = crud::get_doc_for_update(conn, meta, name).await?;

    if !ctx.ignore_permissions() {
        check_permission(
            meta,
            Some(&existing),
            PermType::Write,
            &ctx.user,
            &ctx.roles,
        )?;
        let write_levels = allowed_permlevels(meta, PermType::Write, &ctx.roles);
        check_write_permlevels(doc, meta, &write_levels)?;
    }

    child::load_children(conn, meta, &mut existing, &ctx.registry).await?;

    // Build change details: field name, old value, new value
    let changed_details: Vec<Value> = doc
        .as_object()
        .map(|obj| {
            obj.iter()
                .filter_map(|(key, new_val)| {
                    let old_val = existing.get(key).unwrap_or(&Value::Null);
                    (old_val != new_val).then(|| {
                        serde_json::json!({
                            "field": key,
                            "from": old_val,
                            "to": new_val,
                        })
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    // Hooks and validation see the whole document, not just the changed keys.
    let mut merged = existing;
    if let (Some(target), Some(incoming)) = (merged.as_object_mut(), doc.as_object()) {
        for (k, v) in incoming {
            if k != "id" {
                target.insert(k.clone(), v.clone());
            }
        }
    }
    *doc = merged;

    crud::apply_fetch_from(conn, meta, doc).await?;

    run(hooks, HookEvent::BeforeSave, meta, doc, ctx, conn).await?;
    run(hooks, HookEvent::Validate, meta, doc, ctx, conn).await?;

    crud::validate_link_fields(conn, meta, doc).await?;
    crud::validate_mandatory_depends_on(meta, doc)?;

    let mut result = crud::update_doc(conn, meta, name, doc, &ctx.user).await?;
    child::update_children(conn, meta, name, doc, &ctx.user, &ctx.registry).await?;
    child::copy_child_rows(meta, doc, &mut result);

    run(hooks, HookEvent::OnUpdate, meta, &mut result, ctx, conn).await?;
    run(hooks, HookEvent::AfterSave, meta, &mut result, ctx, conn).await?;

    activity::log_activity(
        conn,
        &meta.name,
        name,
        "Updated",
        &ctx.user,
        &serde_json::json!({ "changed": changed_details }),
    )
    .await?;

    strip_for_reader(ctx, meta, &mut result);
    Ok(result)
}

// ---------------------------------------------------------------------------
// Delete
// ---------------------------------------------------------------------------

/// Delete a document in its own transaction.
pub async fn delete(
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
) -> LoomResult<()> {
    let mut tx = ctx.pool().begin().await?;
    delete_in(&mut tx, ctx, meta, name, hooks).await?;
    tx.commit().await?;
    Ok(())
}

/// Delete a document with the full lifecycle, on `conn`:
/// permission check → on_trash → child rows → DB delete → activity log.
pub async fn delete_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
) -> LoomResult<()> {
    let mut doc = crud::get_doc_for_update(conn, meta, name).await?;
    if !ctx.ignore_permissions() {
        check_permission(meta, Some(&doc), PermType::Delete, &ctx.user, &ctx.roles)?;
    }

    child::load_children(conn, meta, &mut doc, &ctx.registry).await?;
    run(hooks, HookEvent::OnTrash, meta, &mut doc, ctx, conn).await?;

    child::delete_children(conn, meta, name, &ctx.registry).await?;
    crud::delete_doc(conn, meta, name).await?;

    activity::log_activity(
        conn,
        &meta.name,
        name,
        "Deleted",
        &ctx.user,
        &serde_json::json!({}),
    )
    .await
}

// ---------------------------------------------------------------------------
// Submit / cancel
// ---------------------------------------------------------------------------

fn ensure_submittable(meta: &Meta) -> LoomResult<()> {
    if meta.is_submittable {
        Ok(())
    } else {
        Err(LoomError::Validation(format!(
            "{} is not submittable",
            meta.name
        )))
    }
}

fn docstatus_of(doc: &Value) -> i64 {
    doc.get("docstatus").and_then(|v| v.as_i64()).unwrap_or(0)
}

/// Submit a document (docstatus 0 → 1) in its own transaction.
pub async fn submit(
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    let mut tx = ctx.pool().begin().await?;
    let result = submit_in(&mut tx, ctx, meta, name, hooks).await?;
    tx.commit().await?;
    Ok(result)
}

/// Submit a document on `conn`:
/// permission check → verify docstatus=0 → workflow validation →
/// before_submit → validate → set docstatus=1 (parent and child rows) →
/// on_submit → activity log.
pub async fn submit_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    ensure_submittable(meta)?;
    let mut doc = crud::get_doc_for_update(conn, meta, name).await?;

    if !ctx.ignore_permissions() {
        check_permission(meta, Some(&doc), PermType::Submit, &ctx.user, &ctx.roles)?;
    }

    let docstatus = docstatus_of(&doc);
    if docstatus != 0 {
        return Err(LoomError::Validation(format!(
            "Cannot submit {}: docstatus is {} (expected 0)",
            name, docstatus
        )));
    }

    let mut next_workflow_state: Option<String> = None;
    if let Some(ref workflow) = meta.workflow {
        if workflow.is_active {
            let current_state = doc
                .get("workflow_state")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| {
                    workflow
                        .initial_state()
                        .map(|s| s.state.as_str())
                        .unwrap_or("")
                });
            let transition = workflow.validate_transition(current_state, "Submit", &ctx.roles)?;
            next_workflow_state = Some(transition.next_state.clone());
        }
    }

    child::load_children(conn, meta, &mut doc, &ctx.registry).await?;
    run(hooks, HookEvent::BeforeSubmit, meta, &mut doc, ctx, conn).await?;
    run(hooks, HookEvent::Validate, meta, &mut doc, ctx, conn).await?;

    let mut update_doc = serde_json::json!({ "docstatus": 1 });
    if let Some(state) = next_workflow_state {
        update_doc["workflow_state"] = Value::String(state);
    }
    let mut result = crud::update_doc(conn, meta, name, &mut update_doc, &ctx.user).await?;
    child::set_children_docstatus(conn, meta, name, 1, &ctx.registry).await?;
    child::load_children(conn, meta, &mut result, &ctx.registry).await?;

    run(hooks, HookEvent::OnSubmit, meta, &mut result, ctx, conn).await?;

    activity::log_activity(
        conn,
        &meta.name,
        name,
        "Submitted",
        &ctx.user,
        &serde_json::json!({}),
    )
    .await?;

    strip_for_reader(ctx, meta, &mut result);
    Ok(result)
}

/// Cancel a submitted document (docstatus 1 → 2) in its own transaction.
pub async fn cancel(
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    let mut tx = ctx.pool().begin().await?;
    let result = cancel_in(&mut tx, ctx, meta, name, hooks).await?;
    tx.commit().await?;
    Ok(result)
}

/// Cancel a document on `conn`:
/// permission check → verify docstatus=1 → workflow validation →
/// before_cancel → set docstatus=2 (parent and child rows) → on_cancel →
/// activity log.
pub async fn cancel_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    ensure_submittable(meta)?;
    let mut doc = crud::get_doc_for_update(conn, meta, name).await?;

    if !ctx.ignore_permissions() {
        check_permission(meta, Some(&doc), PermType::Cancel, &ctx.user, &ctx.roles)?;
    }

    let docstatus = docstatus_of(&doc);
    if docstatus != 1 {
        return Err(LoomError::Validation(format!(
            "Cannot cancel {}: docstatus is {} (expected 1)",
            name, docstatus
        )));
    }

    let mut next_workflow_state: Option<String> = None;
    if let Some(ref workflow) = meta.workflow {
        if workflow.is_active {
            let current_state = doc
                .get("workflow_state")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let transition = workflow.validate_transition(current_state, "Cancel", &ctx.roles)?;
            next_workflow_state = Some(transition.next_state.clone());
        }
    }

    child::load_children(conn, meta, &mut doc, &ctx.registry).await?;
    run(hooks, HookEvent::BeforeCancel, meta, &mut doc, ctx, conn).await?;

    let mut update_doc = serde_json::json!({ "docstatus": 2 });
    if let Some(state) = next_workflow_state {
        update_doc["workflow_state"] = Value::String(state);
    }
    let mut result = crud::update_doc(conn, meta, name, &mut update_doc, &ctx.user).await?;
    child::set_children_docstatus(conn, meta, name, 2, &ctx.registry).await?;
    child::load_children(conn, meta, &mut result, &ctx.registry).await?;

    run(hooks, HookEvent::OnCancel, meta, &mut result, ctx, conn).await?;

    activity::log_activity(
        conn,
        &meta.name,
        name,
        "Cancelled",
        &ctx.user,
        &serde_json::json!({}),
    )
    .await?;

    strip_for_reader(ctx, meta, &mut result);
    Ok(result)
}
