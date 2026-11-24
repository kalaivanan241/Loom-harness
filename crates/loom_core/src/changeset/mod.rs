//! Changesets: reviewable, reversible bundles of schema, permission,
//! script, workspace and dashboard changes.
//!
//! Lifecycle: **Draft** (operations can be added; tests run) → **Approved**
//! (by a System Manager, only with passing tests) → **Applied** (in one
//! transaction, with a snapshot) → **Rolled Back**. A draft can also be
//! **Rejected**. Both are final; `draft_again` copies their operations into
//! a new draft. Every change the AI assistant proposes is a changeset.

pub mod engine;
pub mod ops;
pub mod plugins;
pub mod tests_runner;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgConnection;

use crate::context::RequestContext;
use crate::doctype::controller::{self, NoopHookRunner};
use crate::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use crate::error::{LoomError, LoomResult};

pub use engine::{Preview, Resolved, Snapshot, CORE_DOCTYPES};
pub use ops::{
    AppSpec, ChangesetOp, DashboardWidget, ScriptTest, SetupRecord, TestResult, WorkspaceItem,
};

pub const CHANGESET: &str = "Changeset";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Draft,
    Approved,
    Applied,
    #[serde(rename = "Rolled Back")]
    RolledBack,
    Rejected,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Draft => "Draft",
            Status::Approved => "Approved",
            Status::Applied => "Applied",
            Status::RolledBack => "Rolled Back",
            Status::Rejected => "Rejected",
        }
    }

    fn parse(s: &str) -> Status {
        match s {
            "Approved" => Status::Approved,
            "Applied" => Status::Applied,
            "Rolled Back" => Status::RolledBack,
            "Rejected" => Status::Rejected,
            _ => Status::Draft,
        }
    }
}

/// A changeset as stored in the `Changeset` DocType.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Changeset {
    pub name: String,
    pub title: String,
    pub status: Status,
    pub operations: Vec<ChangesetOp>,
    pub diff: String,
    pub migration_preview: String,
    pub destructive: bool,
    pub test_results: Vec<TestResult>,
    pub tests_passed: bool,
    pub proposed_by: String,
    pub approved_by: Option<String>,
    pub session: Option<String>,
    pub snapshot: Option<Snapshot>,
}

fn data(name: &str, label: &str, fieldtype: FieldType) -> DocFieldMeta {
    DocFieldMeta {
        fieldname: name.into(),
        label: Some(label.into()),
        fieldtype,
        read_only: true,
        ..DocFieldMeta::default()
    }
}

/// The `Changeset` DocType (core, protected).
pub fn changeset_meta() -> Meta {
    Meta {
        name: CHANGESET.into(),
        module: "Core".into(),
        naming_rule: NamingRule::Series,
        autoname: Some("CS-#####".into()),
        title_field: Some("title".into()),
        sort_field: Some("creation".into()),
        sort_order: Some("desc".into()),
        protected: true,
        fields: vec![
            DocFieldMeta {
                in_list_view: true,
                read_only: false,
                ..data("title", "Title", FieldType::Data)
            },
            DocFieldMeta {
                options: Some("Draft\nApproved\nApplied\nRolled Back\nRejected".into()),
                in_list_view: true,
                in_standard_filter: true,
                default: Some(json!("Draft")),
                ..data("status", "Status", FieldType::Select)
            },
            DocFieldMeta {
                in_list_view: true,
                ..data("proposed_by", "Proposed by", FieldType::Data)
            },
            data("approved_by", "Approved by", FieldType::Data),
            data("session", "Assistant session", FieldType::Data),
            DocFieldMeta {
                fieldname: "cb_1".into(),
                fieldtype: FieldType::ColumnBreak,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                in_list_view: true,
                ..data("destructive", "Destructive", FieldType::Check)
            },
            data("tests_passed", "Tests passed", FieldType::Check),
            data("applied_on", "Applied on", FieldType::Datetime),
            data("rolled_back_on", "Rolled back on", FieldType::Datetime),
            DocFieldMeta {
                fieldname: "sb_changes".into(),
                label: Some("Changes".into()),
                fieldtype: FieldType::SectionBreak,
                ..DocFieldMeta::default()
            },
            data("diff", "Diff", FieldType::Code),
            data("migration_preview", "SQL", FieldType::Code),
            data("test_results", "Test results", FieldType::JSON),
            DocFieldMeta {
                fieldname: "sb_raw".into(),
                label: Some("Operations".into()),
                fieldtype: FieldType::SectionBreak,
                collapsible: true,
                ..DocFieldMeta::default()
            },
            data("operations", "Operations", FieldType::JSON),
            DocFieldMeta {
                hidden: true,
                ..data("snapshot", "Snapshot", FieldType::JSON)
            },
            data("error", "Last error", FieldType::SmallText),
        ],
        permissions: vec![DocPermMeta {
            role: "System Manager".into(),
            read: true,
            write: true,
            create: true,
            delete: true,
            report: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

fn system(ctx: &RequestContext) -> RequestContext {
    let mut c = RequestContext::system(ctx.pool().clone(), ctx.registry.clone());
    c.user = ctx.user.clone();
    c.flags
        .insert(crate::perms::access::CHANGESET_WRITER.into(), true);
    c
}

fn from_doc(doc: &Value) -> LoomResult<Changeset> {
    let json_field = |k: &str| -> Value {
        match doc.get(k) {
            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
            Some(v) => v.clone(),
            None => Value::Null,
        }
    };
    let s = |k: &str| doc.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let b = |k: &str| doc.get(k).and_then(Value::as_bool).unwrap_or(false);
    let ops = json_field("operations");
    Ok(Changeset {
        name: s("id"),
        title: s("title"),
        status: Status::parse(&s("status")),
        operations: if ops.is_null() {
            vec![]
        } else {
            serde_json::from_value(ops)
                .map_err(|e| LoomError::Internal(format!("stored operations are invalid: {}", e)))?
        },
        diff: s("diff"),
        migration_preview: s("migration_preview"),
        destructive: b("destructive"),
        test_results: serde_json::from_value(json_field("test_results")).unwrap_or_default(),
        tests_passed: b("tests_passed"),
        proposed_by: s("proposed_by"),
        approved_by: doc
            .get("approved_by")
            .and_then(Value::as_str)
            .map(String::from),
        session: doc.get("session").and_then(Value::as_str).map(String::from),
        snapshot: serde_json::from_value(json_field("snapshot")).ok(),
    })
}

/// Load a changeset.
pub async fn load(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
) -> LoomResult<Changeset> {
    let meta = ctx.registry.get_meta(CHANGESET).await?;
    let doc = controller::get_in(conn, &system(ctx), &meta, name).await?;
    from_doc(&doc)
}

async fn save(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
    patch: Value,
) -> LoomResult<Changeset> {
    let meta = ctx.registry.get_meta(CHANGESET).await?;
    let mut patch = patch;
    let doc =
        controller::update_in(conn, &system(ctx), &meta, name, &mut patch, &NoopHookRunner).await?;
    from_doc(&doc)
}

fn require_manager(ctx: &RequestContext) -> LoomResult<()> {
    if ctx.has_role("System Manager") {
        Ok(())
    } else {
        Err(LoomError::PermissionDenied(
            "only a System Manager can change the schema".into(),
        ))
    }
}

/// Create an empty draft.
pub async fn create(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    title: &str,
    session: Option<&str>,
) -> LoomResult<Changeset> {
    require_manager(ctx)?;
    let meta = ctx.registry.get_meta(CHANGESET).await?;
    let mut doc = json!({
        "title": if title.trim().is_empty() { "Untitled changeset" } else { title },
        "status": "Draft",
        "proposed_by": ctx.user,
        "session": session,
        "operations": [],
        "test_results": [],
    });
    let saved = controller::insert_in(conn, &system(ctx), &meta, &mut doc, &NoopHookRunner).await?;
    from_doc(&saved)
}

/// Re-resolve the operations and store the diff, SQL and destructive flag.
/// Clears earlier test results: they no longer describe these operations.
pub async fn refresh(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    cs: &Changeset,
) -> LoomResult<(Changeset, Preview)> {
    let (_, preview) = engine::preview(conn, &ctx.registry, &cs.operations).await?;
    let saved = save(
        conn,
        ctx,
        &cs.name,
        json!({
            "diff": preview.diff,
            "migration_preview": preview.sql.join(";\n"),
            "destructive": !preview.destructive.is_empty(),
            "test_results": [],
            "tests_passed": false,
            "error": null,
        }),
    )
    .await?;
    Ok((saved, preview))
}

/// Append operations to a draft. They are validated together with the
/// existing ones; nothing is stored if the result is invalid.
pub async fn add_operations(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
    new_ops: Vec<ChangesetOp>,
) -> LoomResult<(Changeset, Preview)> {
    require_manager(ctx)?;
    let cs = load(conn, ctx, name).await?;
    if cs.status != Status::Draft {
        return Err(LoomError::Validation(format!(
            "changeset {} is {}; only drafts can be changed",
            name,
            cs.status.as_str()
        )));
    }
    let mut ops = cs.operations.clone();
    // A new script for a DocType replaces its earlier one, tests and all.
    for new in &new_ops {
        if let ChangesetOp::SetScript { doctype, .. } = new {
            ops.retain(|o| !matches!(o, ChangesetOp::SetScript { doctype: d, .. } if d == doctype));
        }
    }
    ops.extend(new_ops);
    engine::resolve(conn, &ctx.registry, &ops).await?;
    let cs = save(conn, ctx, name, json!({ "operations": ops })).await?;
    refresh(conn, ctx, &cs).await
}

/// Replace all operations of a draft (the reviewer's "Edit").
pub async fn set_operations(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
    ops: Vec<ChangesetOp>,
) -> LoomResult<(Changeset, Preview)> {
    require_manager(ctx)?;
    let cs = load(conn, ctx, name).await?;
    if cs.status != Status::Draft {
        return Err(LoomError::Validation(format!(
            "changeset {} is not a draft",
            name
        )));
    }
    engine::resolve(conn, &ctx.registry, &ops).await?;
    let cs = save(conn, ctx, name, json!({ "operations": ops })).await?;
    refresh(conn, ctx, &cs).await
}

/// Rename a draft.
pub async fn set_title(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
    title: &str,
) -> LoomResult<Changeset> {
    require_manager(ctx)?;
    let cs = load(conn, ctx, name).await?;
    if cs.status != Status::Draft {
        return Err(LoomError::Validation(format!(
            "changeset {} is not a draft",
            name
        )));
    }
    save(conn, ctx, name, json!({ "title": title })).await
}

/// Run the script tests and store the results.
pub async fn run_tests(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
    limits: crate::script::ScriptLimits,
) -> LoomResult<(Changeset, Vec<TestResult>)> {
    let cs = load(conn, ctx, name).await?;
    let resolved = engine::resolve(conn, &ctx.registry, &cs.operations).await?;
    let mut results = tests_runner::run_script_tests(
        ctx.pool(),
        &ctx.registry,
        &resolved,
        &cs.operations,
        limits,
    )
    .await?;
    let plugin_ops: Vec<ChangesetOp> = cs
        .operations
        .iter()
        .filter(|o| needs_plugin_tests(o))
        .cloned()
        .collect();
    if !plugin_ops.is_empty() {
        let host = plugins::get().ok_or_else(|| {
            LoomError::Validation("plugins aren't available in this process".into())
        })?;
        results.extend(
            host.run_tests(ctx.pool(), &ctx.registry, &plugin_ops)
                .await?,
        );
    }
    let passed = results.iter().all(|r| r.passed);
    let cs = save(
        conn,
        ctx,
        name,
        json!({ "test_results": results, "tests_passed": passed }),
    )
    .await?;
    Ok((cs, results))
}

/// Installing or upgrading a plugin runs its tests first.
pub fn needs_plugin_tests(op: &ChangesetOp) -> bool {
    matches!(
        op,
        ChangesetOp::InstallPlugin { .. } | ChangesetOp::UpgradePlugin { .. }
    )
}

/// Approve a draft. Its tests must have been run and passed.
pub async fn approve(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
) -> LoomResult<Changeset> {
    require_manager(ctx)?;
    let cs = load(conn, ctx, name).await?;
    if cs.status != Status::Draft {
        return Err(LoomError::Validation(format!(
            "changeset {} is {}, not a draft",
            name,
            cs.status.as_str()
        )));
    }
    if cs.operations.is_empty() {
        return Err(LoomError::Validation(
            "the changeset has no operations".into(),
        ));
    }
    let has_tests = cs
        .operations
        .iter()
        .any(|o| matches!(o, ChangesetOp::SetScript { .. }) || needs_plugin_tests(o));
    if has_tests && !cs.tests_passed {
        return Err(LoomError::Validation(
            "the tests have not passed; run them and fix the failures before approving".into(),
        ));
    }
    save(
        conn,
        ctx,
        name,
        json!({ "status": "Approved", "approved_by": ctx.user }),
    )
    .await
}

pub async fn reject(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
) -> LoomResult<Changeset> {
    require_manager(ctx)?;
    let cs = load(conn, ctx, name).await?;
    if !matches!(cs.status, Status::Draft | Status::Approved) {
        return Err(LoomError::Validation(format!(
            "changeset {} is {}",
            name,
            cs.status.as_str()
        )));
    }
    save(conn, ctx, name, json!({ "status": "Rejected" })).await
}

/// Apply an approved changeset (or, with `allow_unapproved`, a draft — used
/// for developer-mode auto-apply). Runs on the caller's transaction.
pub async fn apply(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
    confirm_destructive: bool,
    allow_unapproved: bool,
) -> LoomResult<(Changeset, Resolved)> {
    require_manager(ctx)?;
    let cs = load(conn, ctx, name).await?;
    let ok_status =
        cs.status == Status::Approved || (allow_unapproved && cs.status == Status::Draft);
    if !ok_status {
        return Err(LoomError::Validation(format!(
            "changeset {} is {}; it must be approved before it is applied",
            name,
            cs.status.as_str()
        )));
    }
    // It resolved when it was reviewed; if it doesn't now, the site has
    // changed under it.
    let mut resolved = engine::resolve(conn, &ctx.registry, &cs.operations)
        .await
        .map_err(|e| match e {
            LoomError::Validation(m) => LoomError::Validation(format!(
                "changeset {name} no longer applies as it was reviewed: {m}"
            )),
            other => other,
        })?;
    if let Some(plan) = resolved.plugins.as_mut() {
        plan.changeset = name.to_string();
        // Resolved again inside this transaction (with the affected tables
        // locked): what it says about the site's data must be what was
        // reviewed.
        for line in &plan.review {
            let line = line.trim();
            if line.starts_with(plugins::DATA_REVIEW) && !cs.diff.contains(line) {
                return Err(LoomError::Validation(format!(
                    "the site's data has changed since changeset {name} was reviewed: now \"{line}\"; reject it and draft the upgrade again, so it is reviewed and tested as things are"
                )));
            }
        }
    }
    let snapshot = engine::apply_in(conn, &resolved, confirm_destructive, ctx).await?;
    let cs = save(
        conn,
        ctx,
        name,
        json!({
            "status": "Applied",
            "approved_by": cs.approved_by.clone().unwrap_or_else(|| ctx.user.clone()),
            "applied_on": chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            "snapshot": snapshot,
        }),
    )
    .await?;
    Ok((cs, resolved))
}

/// Roll back an applied changeset from its snapshot.
pub async fn rollback(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
    confirm_destructive: bool,
) -> LoomResult<(Changeset, Snapshot)> {
    require_manager(ctx)?;
    let cs = load(conn, ctx, name).await?;
    if cs.status != Status::Applied {
        return Err(LoomError::Validation(format!(
            "changeset {} is {}, not applied",
            name,
            cs.status.as_str()
        )));
    }
    let snap = cs
        .snapshot
        .clone()
        .ok_or_else(|| LoomError::Internal("applied changeset has no snapshot".into()))?;
    engine::rollback_in(conn, &snap, confirm_destructive, ctx).await?;
    let cs = save(
        conn,
        ctx,
        name,
        json!({
            "status": "Rolled Back",
            "rolled_back_on": chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        }),
    )
    .await?;
    Ok((cs, snap))
}

/// A new draft with a rolled-back or rejected changeset's operations, to
/// test, approve and apply again. The old changeset stays as it is, for
/// the record; the draft is in the same assistant session, so the
/// assistant works on it next.
pub async fn draft_again(
    conn: &mut PgConnection,
    ctx: &RequestContext,
    name: &str,
) -> LoomResult<(Changeset, Preview)> {
    require_manager(ctx)?;
    let old = load(conn, ctx, name).await?;
    if !matches!(old.status, Status::RolledBack | Status::Rejected) {
        return Err(LoomError::Validation(format!(
            "changeset {} is {}: only a rolled-back or rejected changeset can be drafted again",
            name,
            old.status.as_str()
        )));
    }
    let draft = create(conn, ctx, &old.title, old.session.as_deref()).await?;
    set_operations(conn, ctx, &draft.name, old.operations).await
}

/// Bring a process's registry and hook runner up to date with the database
/// after a changeset was applied or rolled back (here or in another process).
pub async fn reload(
    pool: &sqlx::PgPool,
    registry: &crate::doctype::DocTypeRegistry,
    hooks: &crate::doctype::RhaiHookRunner,
    changed: &std::collections::BTreeMap<String, Option<Meta>>,
) -> LoomResult<()> {
    for (name, meta) in changed {
        match meta {
            Some(m) => registry.register(m.clone()).await,
            None => registry.unregister(name).await,
        }
    }
    registry.load_from_database(pool).await?;
    hooks.load_scripts_from_database(pool).await?;
    Ok(())
}
