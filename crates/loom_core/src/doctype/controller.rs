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
    check_for, check_write_permlevels, levels_for, requires_owner_for, row_restrictions_apply,
    strip_fields_by_permlevel, PermType,
};

use super::child;
use super::crud::{self, ListArgs};
use super::hooks::HookEvent;
use super::meta::{FieldType, Meta};
use super::naming::resolve_name;
use super::workflow::WorkflowStatus;
use crate::script::convert::CurrencyMap;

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

/// Check role permission and row-level user permissions for one document.
async fn check_doc_access(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    doc: &Value,
    ptype: PermType,
) -> LoomResult<()> {
    if ctx.ignore_permissions() {
        return Ok(());
    }
    check_for(ctx, meta, Some(doc), ptype)?;
    if !row_restrictions_apply(ctx) {
        return Ok(());
    }
    let user_perms = crate::perms::get_user_permissions(conn, &ctx.user).await?;
    if !crate::perms::doc_allowed_by_user_perms(meta, &user_perms, doc) {
        return Err(LoomError::PermissionDenied(format!(
            "No {} permission for this {}",
            ptype.as_str(),
            meta.name
        )));
    }
    Ok(())
}

/// Password fields are write-only: they are never returned.
fn strip_passwords(meta: &Meta, doc: &mut Value) {
    if let Some(obj) = doc.as_object_mut() {
        for f in meta
            .fields
            .iter()
            .filter(|f| f.fieldtype == FieldType::Password)
        {
            obj.remove(&f.fieldname);
        }
    }
}

/// Prepare password fields in an incoming document: an empty value means
/// "unchanged"; for the User DocType, `new_password` is hashed into
/// `password_hash`, which callers cannot set directly.
fn prepare_passwords(ctx: &RequestContext, meta: &Meta, doc: &mut Value) {
    let Some(obj) = doc.as_object_mut() else {
        return;
    };
    for f in meta
        .fields
        .iter()
        .filter(|f| f.fieldtype == FieldType::Password)
    {
        let empty = match obj.get(&f.fieldname) {
            Some(Value::Null) => true,
            Some(Value::String(s)) => s.is_empty(),
            _ => false,
        };
        if empty {
            obj.remove(&f.fieldname);
        }
    }
    if meta.name == "User" {
        if !ctx.ignore_permissions() {
            obj.remove("password_hash");
        }
        if let Some(Value::String(pw)) = obj.remove("new_password") {
            obj.insert(
                "password_hash".into(),
                Value::String(crate::auth::hash_password(&pw)),
            );
        }
    }
}

fn strip_for_reader(ctx: &RequestContext, meta: &Meta, doc: &mut Value) {
    strip_passwords(meta, doc);
    if !ctx.ignore_permissions() {
        let read_levels = levels_for(ctx, meta, PermType::Read);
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
    crate::perms::access::check_changeset_writer(ctx, meta)?;
    // Integrity, not permission: Administrator too.
    sanitize_new_doc(meta, doc)?;
    prepare_passwords(ctx, meta, doc);
    insert_unchecked_fields(conn, ctx, meta, doc, hooks).await
}

/// Fill in field defaults the caller left out, so hooks and validation see
/// the document as it will be stored (not only the database column).
fn apply_defaults(meta: &Meta, doc: &mut Value) {
    let Some(obj) = doc.as_object_mut() else {
        return;
    };
    for f in meta.data_fields() {
        let Some(default) = &f.default else { continue };
        if default.is_null() || f.fieldtype.is_table() {
            continue;
        }
        let missing = match obj.get(&f.fieldname) {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.is_empty(),
            _ => false,
        };
        if missing {
            obj.insert(f.fieldname.clone(), default.clone());
        }
    }
}

/// A docstatus as a caller sent it, in whatever form (`1`, `"1"`, `1.0`,
/// `true`): 0, 1 or 2, or refused.
fn sent_docstatus(meta: &Meta, value: &Value) -> LoomResult<i64> {
    let n = match value {
        Value::Null => Some(0),
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    match n {
        Some(n @ 0..=2) => Ok(n),
        _ => Err(LoomError::Validation(format!(
            "{}: docstatus must be 0, 1 or 2",
            meta.name
        ))),
    }
}

/// The DocType's workflow, if one is active.
fn active_workflow(meta: &Meta) -> Option<&crate::doctype::workflow::Workflow> {
    meta.workflow.as_ref().filter(|w| w.is_active)
}

fn text_of(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or_default()
}

/// Fields the server owns on a new document. A caller may not choose its
/// owner, creation time, docstatus or the document it amends, and under a
/// workflow it starts in the initial state.
fn sanitize_new_doc(meta: &Meta, doc: &mut Value) -> LoomResult<()> {
    let Some(obj) = doc.as_object_mut() else {
        return Err(LoomError::Validation(
            "Document must be a JSON object".into(),
        ));
    };
    if sent_docstatus(meta, obj.get("docstatus").unwrap_or(&Value::Null))? != 0 {
        return Err(LoomError::Validation(format!(
            "{}: a new document must be a draft; submit it after saving",
            meta.name
        )));
    }
    obj.insert("docstatus".into(), Value::from(0));
    if let Some(initial) = active_workflow(meta).and_then(|w| w.initial_state()) {
        let sent = text_of(obj.get("workflow_state"));
        if !sent.is_empty() && sent != initial.state {
            return Err(LoomError::Validation(format!(
                "{}: a new document starts in the workflow's first state ({}); workflow actions move it on",
                meta.name, initial.state
            )));
        }
        obj.insert(
            "workflow_state".into(),
            Value::String(initial.state.clone()),
        );
    }
    for key in [
        "owner",
        "creation",
        "modified",
        "modified_by",
        "amended_from",
    ] {
        obj.remove(key);
    }
    Ok(())
}

async fn insert_unchecked_fields(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    doc: &mut Value,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    if !ctx.ignore_permissions() {
        check_for(ctx, meta, None, PermType::Create)?;
        let write_levels = levels_for(ctx, meta, PermType::Write);
        check_write_permlevels(doc, meta, &write_levels)?;
    }

    apply_defaults(meta, doc);

    // Generate name (the series counter row stays locked until commit)
    let name = resolve_name(meta, doc, conn).await?;
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("id".to_string(), Value::String(name));
    }

    crud::apply_fetch_from(conn, meta, doc).await?;
    // Hooks always see every child table, empty or not.
    if let Some(obj) = doc.as_object_mut() {
        for field in meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
            obj.entry(field.fieldname.clone())
                .or_insert_with(|| Value::Array(vec![]));
        }
    }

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
    // Return the rows as stored (ids, precision, defaults), not as sent.
    child::load_children(conn, meta, &mut result, &ctx.registry).await?;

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
    check_doc_access(conn, ctx, meta, &doc, PermType::Read).await?;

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
        check_for(ctx, meta, None, PermType::Read)?;
    }

    let merged = if ctx.ignore_permissions() {
        None
    } else {
        restricted_filters(conn, ctx, meta, args.filters).await?
    };
    // Users whose read access is if_owner-only see only their own documents.
    let merged = if !ctx.ignore_permissions() && requires_owner_for(ctx, meta, PermType::Read) {
        Some(with_filter(
            merged.as_ref().or(args.filters),
            serde_json::json!(["owner", "=", ctx.user]),
        ))
    } else {
        merged
    };
    let effective = ListArgs {
        filters: merged.as_ref().or(args.filters),
        ..*args
    };

    let mut docs = crud::get_list(conn, meta, &effective).await?;

    let read_levels = levels_for(ctx, meta, PermType::Read);
    for doc in &mut docs {
        strip_passwords(meta, doc);
        if !ctx.ignore_permissions() {
            strip_fields_by_permlevel(doc, meta, &read_levels);
        }
    }

    Ok(docs)
}

/// Count documents on `conn` with the same permission rules as
/// [`get_list_in`].
pub async fn count_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    filters: Option<&Value>,
) -> LoomResult<i64> {
    if ctx.ignore_permissions() {
        return crud::get_count(conn, meta, filters).await;
    }
    check_for(ctx, meta, None, PermType::Read)?;
    let mut effective = restricted_filters(conn, ctx, meta, filters).await?;
    if requires_owner_for(ctx, meta, PermType::Read) {
        effective = Some(with_filter(
            effective.as_ref().or(filters),
            serde_json::json!(["owner", "=", ctx.user]),
        ));
    }
    crud::get_count(conn, meta, effective.as_ref().or(filters)).await
}

/// Aggregate on `conn` with the same permission rules as [`get_list_in`];
/// grouping or summing a field the user cannot read is refused.
#[allow(clippy::too_many_arguments)]
pub async fn aggregate_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    filters: Option<&Value>,
    search: Option<&str>,
    group_by: Option<&str>,
    agg: crud::Aggregate,
    field: Option<&str>,
) -> LoomResult<Vec<(Value, String)>> {
    let mut effective: Option<Value> = None;
    if !ctx.ignore_permissions() {
        check_for(ctx, meta, None, PermType::Read)?;
        let read_levels = levels_for(ctx, meta, PermType::Read);
        for name in [group_by, field].into_iter().flatten() {
            if let Some(f) = meta.get_field(name) {
                if !read_levels.contains(&f.permlevel) {
                    return Err(LoomError::PermissionDenied(format!(
                        "No read permission for field '{}'",
                        name
                    )));
                }
            }
        }
        effective = restricted_filters(conn, ctx, meta, filters).await?;
        if requires_owner_for(ctx, meta, PermType::Read) {
            effective = Some(with_filter(
                effective.as_ref().or(filters),
                serde_json::json!(["owner", "=", ctx.user]),
            ));
        }
    }
    crud::aggregate(
        conn,
        meta,
        effective.as_ref().or(filters),
        search,
        group_by,
        agg,
        field,
    )
    .await
}

/// `filters` (object, array or none) plus one more `[field, op, value]`.
fn with_filter(filters: Option<&Value>, extra: Value) -> Value {
    let mut all: Vec<Value> = match filters {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::Object(o)) => o
            .iter()
            .map(|(k, v)| serde_json::json!([k, "=", v]))
            .collect(),
        _ => Vec::new(),
    };
    all.push(extra);
    Value::Array(all)
}

/// Merge the caller's filters with the user's row-level restrictions.
/// Returns `None` when no restriction applies.
async fn restricted_filters(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    filters: Option<&Value>,
) -> LoomResult<Option<Value>> {
    if !row_restrictions_apply(ctx) {
        return Ok(None);
    }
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
    crate::perms::access::check_changeset_writer(ctx, meta)?;
    // Lock the row for the rest of the transaction: concurrent saves of the
    // same document queue up instead of overwriting each other's child rows.
    let mut existing = crud::get_doc_for_update(conn, meta, name).await?;

    check_doc_access(conn, ctx, meta, &existing, PermType::Write).await?;
    prepare_passwords(ctx, meta, doc);
    if !ctx.ignore_permissions() {
        let write_levels = levels_for(ctx, meta, PermType::Write);
        check_write_permlevels(doc, meta, &write_levels)?;
    }

    child::load_children(conn, meta, &mut existing, &ctx.registry).await?;
    check_update_allowed(meta, &existing, doc)?;
    // Checked equal to the stored value; the stored one (a number) stands.
    if let Some(obj) = doc.as_object_mut() {
        obj.remove("docstatus");
    }

    // Build change details: field name, old value, new value
    let changed_details: Vec<Value> = doc
        .as_object()
        .map(|obj| {
            obj.iter()
                .filter_map(|(key, new_val)| {
                    let old_val = existing.get(key).unwrap_or(&Value::Null);
                    // Never write secrets into the activity log.
                    if meta
                        .get_field(key)
                        .is_some_and(|f| f.fieldtype == FieldType::Password)
                    {
                        return (old_val != new_val).then(
                            || serde_json::json!({ "field": key, "from": "***", "to": "***" }),
                        );
                    }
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
    // Return the rows as stored (ids, precision, defaults), not as sent.
    child::load_children(conn, meta, &mut result, &ctx.registry).await?;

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

/// Bookkeeping keys a client may send back unchanged with any document.
const BOOKKEEPING_KEYS: &[&str] = &[
    "id",
    "name",
    "owner",
    "creation",
    "modified",
    "modified_by",
    "docstatus",
    "idx",
    "parent",
    "parentfield",
    "parenttype",
    "amended_from",
    "workflow_state",
];

/// Docstatus rules for an update: drafts can change freely; submitted
/// documents only in `allow_on_submit` fields; cancelled documents never.
/// The docstatus itself only changes through submit and cancel.
fn check_update_allowed(meta: &Meta, existing: &Value, incoming: &Value) -> LoomResult<()> {
    let docstatus = docstatus_of(existing);
    if let Some(sent) = incoming.get("docstatus") {
        if sent_docstatus(meta, sent)? != docstatus {
            return Err(LoomError::Validation(format!(
                "{}: docstatus changes only through submit, cancel and amend",
                meta.name
            )));
        }
    }
    // Fields only actions change: a client may send them back unchanged.
    if incoming.get("amended_from").is_some()
        && text_of(incoming.get("amended_from")) != text_of(existing.get("amended_from"))
    {
        return Err(LoomError::Validation(format!(
            "{}: amended_from is set by amending, not by editing",
            meta.name
        )));
    }
    if active_workflow(meta).is_some()
        && incoming.get("workflow_state").is_some()
        && text_of(incoming.get("workflow_state")) != text_of(existing.get("workflow_state"))
    {
        return Err(LoomError::Validation(format!(
            "{}: workflow_state changes only through workflow actions",
            meta.name
        )));
    }
    match docstatus {
        0 => Ok(()),
        1 => {
            let Some(obj) = incoming.as_object() else {
                return Ok(());
            };
            for (key, value) in obj {
                if BOOKKEEPING_KEYS.contains(&key.as_str()) {
                    continue;
                }
                let allowed = meta.get_field(key).is_some_and(|f| f.allow_on_submit);
                if !allowed && existing.get(key) != Some(value) {
                    return Err(LoomError::Validation(format!(
                        "{}: '{}' cannot be changed after the document is submitted",
                        meta.name, key
                    )));
                }
            }
            Ok(())
        }
        _ => Err(LoomError::Validation(format!(
            "{}: a cancelled document cannot be changed; amend it instead",
            meta.name
        ))),
    }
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
    crate::perms::access::check_changeset_writer(ctx, meta)?;
    let mut doc = crud::get_doc_for_update(conn, meta, name).await?;
    check_doc_access(conn, ctx, meta, &doc, PermType::Delete).await?;
    if docstatus_of(&doc) == 1 {
        return Err(LoomError::Validation(format!(
            "{} {} is submitted; cancel it before deleting",
            meta.name, name
        )));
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
    crate::perms::access::check_changeset_writer(ctx, meta)?;
    submit_by(conn, ctx, meta, name, hooks, "Submit").await
}

/// Submit through the workflow transition named `action`.
async fn submit_by(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
    action: &str,
) -> LoomResult<Value> {
    ensure_submittable(meta)?;
    let mut doc = crud::get_doc_for_update(conn, meta, name).await?;

    check_doc_access(conn, ctx, meta, &doc, PermType::Submit).await?;

    let docstatus = docstatus_of(&doc);
    if docstatus != 0 {
        return Err(LoomError::Validation(format!(
            "Cannot submit {}: docstatus is {} (expected 0)",
            name, docstatus
        )));
    }

    child::load_children(conn, meta, &mut doc, &ctx.registry).await?;
    let next_workflow_state = workflow_transition(ctx, meta, &doc, action).await?;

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
    crate::perms::access::check_changeset_writer(ctx, meta)?;
    cancel_by(conn, ctx, meta, name, hooks, "Cancel").await
}

/// Cancel through the workflow transition named `action`.
async fn cancel_by(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
    action: &str,
) -> LoomResult<Value> {
    ensure_submittable(meta)?;
    let mut doc = crud::get_doc_for_update(conn, meta, name).await?;

    check_doc_access(conn, ctx, meta, &doc, PermType::Cancel).await?;

    let docstatus = docstatus_of(&doc);
    if docstatus != 1 {
        return Err(LoomError::Validation(format!(
            "Cannot cancel {}: docstatus is {} (expected 1)",
            name, docstatus
        )));
    }

    child::load_children(conn, meta, &mut doc, &ctx.registry).await?;
    let next_workflow_state = workflow_transition(ctx, meta, &doc, action).await?;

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

// ---------------------------------------------------------------------------
// Workflow actions
// ---------------------------------------------------------------------------

/// The next workflow state for `action` on `doc` (with its child rows), as
/// [`Workflow::check`](super::workflow::Workflow::check) allows it for
/// `ctx`; `None` when the DocType has no active workflow.
async fn workflow_transition(
    ctx: &RequestContext,
    meta: &Meta,
    doc: &Value,
    action: &str,
) -> LoomResult<Option<String>> {
    let Some(workflow) = active_workflow(meta) else {
        return Ok(None);
    };
    let currency = CurrencyMap::for_meta(meta, &ctx.registry).await;
    let transition = workflow.check(doc, &currency, action, &ctx.user, &ctx.roles)?;
    Ok(Some(transition.next_state.clone()))
}

/// A document's workflow state and the actions `ctx`'s user can take on it
/// now: the transitions from its state that allow one of their roles, whose
/// condition holds, that aren't a refused self-approval, and that their
/// document permissions allow (submit to submit, cancel to cancel, write
/// or submit to move the state). The desk shows these; applying one checks
/// it again.
pub async fn workflow_status_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
) -> LoomResult<WorkflowStatus> {
    let workflow = require_workflow(meta)?;
    let mut doc = crud::get_doc(conn, meta, name).await?;
    check_doc_access(conn, ctx, meta, &doc, PermType::Read).await?;
    child::load_children(conn, meta, &mut doc, &ctx.registry).await?;
    let docstatus = docstatus_of(&doc);
    let currency = CurrencyMap::for_meta(meta, &ctx.registry).await;
    let mut transitions = Vec::new();
    for t in workflow.available(&doc, &currency, &ctx.user, &ctx.roles) {
        let perm = match (docstatus, i64::from(t.next_doc_status)) {
            (0, 1) => PermType::Submit,
            (1, 2) => PermType::Cancel,
            (0, 0) => PermType::Write,
            (1, 1) => PermType::Submit,
            _ => continue,
        };
        if check_doc_access(conn, ctx, meta, &doc, perm).await.is_ok() {
            transitions.push(t);
        }
    }
    Ok(WorkflowStatus {
        workflow: workflow.name.clone(),
        state: workflow.current_state(&doc),
        doc_status: docstatus.clamp(0, 2) as u8,
        transitions,
    })
}

fn require_workflow(meta: &Meta) -> LoomResult<&super::workflow::Workflow> {
    match &meta.workflow {
        Some(w) if w.is_active => Ok(w),
        _ => Err(LoomError::Validation(format!(
            "{} has no active workflow",
            meta.name
        ))),
    }
}

/// Apply the workflow action `action` (e.g. "Approve") to a document in its
/// own transaction.
pub async fn apply_workflow_action(
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    action: &str,
    comment: Option<&str>,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    let mut tx = ctx.pool().begin().await?;
    let result = apply_workflow_action_in(&mut tx, ctx, meta, name, action, comment, hooks).await?;
    tx.commit().await?;
    Ok(result)
}

/// Apply a workflow action on `conn`: [`Workflow::check`] must allow it
/// (the transition exists from the document's state, allows one of the
/// user's roles, its condition holds, and it isn't a refused
/// self-approval). A transition to a submitted state submits the draft,
/// one to a cancelled state cancels it (with their hooks and permissions);
/// one that keeps the docstatus only moves `workflow_state` (needing write
/// on a draft, submit on a submitted document). Every action is recorded
/// in the document's activity with the optional `comment`.
///
/// The desk, `POST /api/resource/:doctype/:name/workflow` and plugins'
/// `ctx.docs.applyWorkflowAction` all come here.
///
/// [`Workflow::check`]: super::workflow::Workflow::check
pub async fn apply_workflow_action_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    action: &str,
    comment: Option<&str>,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    crate::perms::access::check_changeset_writer(ctx, meta)?;
    let workflow = require_workflow(meta)?;
    let mut doc = crud::get_doc_for_update(conn, meta, name).await?;
    check_doc_access(conn, ctx, meta, &doc, PermType::Read).await?;
    child::load_children(conn, meta, &mut doc, &ctx.registry).await?;
    let docstatus = docstatus_of(&doc);
    let current = workflow.current_state(&doc);
    let currency = CurrencyMap::for_meta(meta, &ctx.registry).await;
    let transition = workflow.check(&doc, &currency, action, &ctx.user, &ctx.roles)?;
    let next = workflow
        .states
        .iter()
        .find(|s| s.state == transition.next_state)
        .ok_or_else(|| {
            LoomError::Validation(format!(
                "workflow {}: state '{}' is not defined",
                workflow.name, transition.next_state
            ))
        })?;
    let result = match (docstatus, next.doc_status as i64) {
        (0, 1) => submit_by(conn, ctx, meta, name, hooks, action).await?,
        (1, 2) => cancel_by(conn, ctx, meta, name, hooks, action).await?,
        (from, to) if from == to && from < 2 => {
            let perm = if from == 0 {
                PermType::Write
            } else {
                PermType::Submit
            };
            check_doc_access(conn, ctx, meta, &doc, perm).await?;
            let mut update = serde_json::json!({ "workflow_state": next.state });
            let mut result = crud::update_doc(conn, meta, name, &mut update, &ctx.user).await?;
            child::load_children(conn, meta, &mut result, &ctx.registry).await?;
            strip_for_reader(ctx, meta, &mut result);
            result
        }
        (from, to) => {
            return Err(LoomError::Validation(format!(
            "'{action}' would move {name} from docstatus {from} to {to}, which a workflow can't do"
        )))
        }
    };
    let mut entry = serde_json::json!({ "action": action, "from": current, "to": next.state });
    if let Some(comment) = comment.map(str::trim).filter(|c| !c.is_empty()) {
        entry["comment"] = Value::String(comment.to_string());
    }
    activity::log_activity(conn, &meta.name, name, "Workflow", &ctx.user, &entry).await?;
    Ok(result)
}

// ---------------------------------------------------------------------------
// Amend
// ---------------------------------------------------------------------------

/// Amend a cancelled document in its own transaction.
pub async fn amend(
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    let mut tx = ctx.pool().begin().await?;
    let result = amend_in(&mut tx, ctx, meta, name, hooks).await?;
    tx.commit().await?;
    Ok(result)
}

/// Amend a cancelled document on `conn`: copy it (with its child rows) into
/// a new draft named `{original}-1`, `-2`, ... whose `amended_from` points
/// at the cancelled document. The new draft goes through the normal insert
/// lifecycle.
pub async fn amend_in(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    meta: &Meta,
    name: &str,
    hooks: &dyn HookRunner,
) -> LoomResult<Value> {
    crate::perms::access::check_changeset_writer(ctx, meta)?;
    ensure_submittable(meta)?;
    let mut original = crud::get_doc_for_update(conn, meta, name).await?;
    check_doc_access(conn, ctx, meta, &original, PermType::Amend).await?;
    if docstatus_of(&original) != 2 {
        return Err(LoomError::Validation(format!(
            "Cannot amend {}: only cancelled documents can be amended",
            name
        )));
    }
    child::load_children(conn, meta, &mut original, &ctx.registry).await?;

    // Amending an amendment continues the original's numbering.
    let base = match original.get("amended_from").and_then(|v| v.as_str()) {
        Some(from) if !from.is_empty() => name
            .rsplit_once('-')
            .filter(|(_, n)| n.chars().all(|c| c.is_ascii_digit()))
            .map(|(b, _)| b.to_string())
            .unwrap_or_else(|| name.to_string()),
        _ => name.to_string(),
    };
    let mut n = 1;
    let new_name = loop {
        let candidate = format!("{}-{}", base, n);
        if matches!(
            crud::get_doc(conn, meta, &candidate).await,
            Err(LoomError::NotFound { .. })
        ) {
            break candidate;
        }
        n += 1;
    };

    let mut draft = original.clone();
    if let Some(obj) = draft.as_object_mut() {
        for key in [
            "owner",
            "creation",
            "modified",
            "modified_by",
            "workflow_state",
        ] {
            obj.remove(key);
        }
        obj.insert("id".into(), Value::String(new_name));
        obj.insert("docstatus".into(), Value::from(0));
        obj.insert("amended_from".into(), Value::String(name.to_string()));
    }
    clear_child_identity(meta, &mut draft, &ctx.registry).await?;

    if !ctx.ignore_permissions() {
        check_for(ctx, meta, None, PermType::Create)?;
    }
    let result = insert_unchecked_fields(conn, ctx, meta, &mut draft, hooks).await?;

    activity::log_activity(
        conn,
        &meta.name,
        name,
        "Amended",
        &ctx.user,
        &serde_json::json!({ "amended_to": result.get("id") }),
    )
    .await?;
    Ok(result)
}

/// Drop ids and parent links from copied child rows so they are inserted as
/// new rows of the new parent.
async fn clear_child_identity(
    meta: &Meta,
    doc: &mut Value,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    for field in meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
        let child_meta = match field.options.as_deref() {
            Some(dt) if !dt.is_empty() => registry.get_meta(dt).await.ok(),
            _ => None,
        };
        if let Some(rows) = doc.get_mut(&field.fieldname).and_then(|v| v.as_array_mut()) {
            for row in rows {
                if let Some(obj) = row.as_object_mut() {
                    for key in ["id", "parent", "creation", "modified", "owner", "docstatus"] {
                        obj.remove(key);
                    }
                }
                if let Some(cm) = &child_meta {
                    Box::pin(clear_child_identity(cm, row, registry)).await?;
                }
            }
        }
    }
    Ok(())
}
