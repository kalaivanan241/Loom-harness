//! Turning a list of [`ChangesetOp`]s into a validated plan, applying it in
//! one transaction, and rolling it back.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgConnection;

use super::ops::{AppSpec, ChangesetOp};
use crate::db::migrate;
use crate::doctype::meta::{DocFieldMeta, FieldType, Meta};
use crate::doctype::DocTypeRegistry;
use crate::error::{LoomError, LoomResult};
use crate::ident;

/// DocTypes that changesets may never touch, protected flag or not.
pub const CORE_DOCTYPES: &[&str] = &["DocType", "User", "Role", "Changeset"];

/// The state a changeset leads to, computed without writing anything.
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    /// Final definition of every touched DocType (`None` = deleted).
    pub doctypes: BTreeMap<String, Option<Meta>>,
    /// Definition before the changeset (`None` = did not exist).
    pub before: BTreeMap<String, Option<Meta>>,
    /// Final script of every DocType whose script the changeset sets.
    pub scripts: BTreeMap<String, String>,
    /// Final `installed_apps` value, if the changeset touches apps.
    pub apps: Option<Vec<Value>>,
    /// Human-readable descriptions of destructive changes.
    pub destructive: Vec<String>,
    /// What the plugin operations will do, if there are any.
    pub plugins: Option<super::plugins::PluginPlan>,
}

/// What `preview` shows a reviewer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preview {
    pub diff: String,
    pub sql: Vec<String>,
    pub destructive: Vec<String>,
    /// Plugin permissions and settings the reviewer should look at twice.
    #[serde(default)]
    pub flags: Vec<String>,
}

/// Everything needed to undo an applied changeset.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub doctypes: BTreeMap<String, Option<Meta>>,
    pub scripts: BTreeMap<String, Option<String>>,
    pub apps: Option<Value>,
    /// DocTypes the changeset created or changed, as applied.
    pub applied: BTreeMap<String, Option<Meta>>,
    /// What undoes the plugin operations.
    #[serde(default)]
    pub plugins: Option<Value>,
}

fn guard(name: &str, registry_meta: Option<&Meta>) -> LoomResult<()> {
    if CORE_DOCTYPES.contains(&name) || registry_meta.is_some_and(|m| m.protected) {
        return Err(LoomError::PermissionDenied(format!(
            "'{}' is a protected DocType and cannot be changed by a changeset",
            name
        )));
    }
    Ok(())
}

async fn current_apps(conn: &mut PgConnection) -> LoomResult<Vec<Value>> {
    let v: Option<Value> =
        sqlx::query_scalar("SELECT value FROM \"__site_config\" WHERE key = 'installed_apps'")
            .fetch_optional(&mut *conn)
            .await?;
    Ok(v.and_then(|v| v.as_array().cloned()).unwrap_or_default())
}

fn app_json(app: &AppSpec, existing: Option<&Value>) -> Value {
    let mut v = existing.cloned().unwrap_or_else(|| json!({}));
    v["name"] = json!(app.name);
    v["title"] = json!(app.title);
    if let Some(icon) = &app.icon {
        v["icon"] = json!(icon);
    }
    if let Some(color) = &app.color {
        v["color"] = json!(color);
    }
    v["modules"] = json!(app.modules);
    v["workspace"] = serde_json::to_value(&app.workspace).unwrap_or(json!([]));
    v
}

/// Apply the operations in memory and validate the result.
pub async fn resolve(
    conn: &mut PgConnection,
    registry: &DocTypeRegistry,
    ops: &[ChangesetOp],
) -> LoomResult<Resolved> {
    let mut r = Resolved::default();
    let mut apps: Option<Vec<Value>> = None;

    // Plugin operations become their DocTypes' create/update/delete, so
    // everything below checks them like any other.
    let (plugin_ops, other): (Vec<ChangesetOp>, Vec<ChangesetOp>) =
        ops.iter().cloned().partition(ChangesetOp::is_plugin_op);
    let mut expanded = other;
    if !plugin_ops.is_empty() {
        let host = super::plugins::get().ok_or_else(|| {
            LoomError::Validation("plugins aren't available in this process".into())
        })?;
        let plan = host.resolve(conn, registry, &plugin_ops).await?;
        for meta in &plan.doctypes {
            expanded.push(match registry.get_meta(&meta.name).await {
                Ok(_) => ChangesetOp::UpdateDoctype {
                    doctype: meta.clone(),
                },
                Err(_) => ChangesetOp::CreateDoctype {
                    doctype: meta.clone(),
                },
            });
        }
        for name in &plan.delete_doctypes {
            expanded.push(ChangesetOp::DeleteDoctype { name: name.clone() });
        }
        r.plugins = Some(plan);
    }
    let ops = expanded.as_slice();

    async fn load(
        r: &mut Resolved,
        registry: &DocTypeRegistry,
        name: &str,
    ) -> LoomResult<Option<Meta>> {
        if !r.doctypes.contains_key(name) {
            let existing = registry.get_meta(name).await.ok();
            guard(name, existing.as_ref())?;
            r.before.insert(name.to_string(), existing.clone());
            r.doctypes.insert(name.to_string(), existing);
        }
        Ok(r.doctypes.get(name).cloned().flatten())
    }
    fn missing(name: &str) -> LoomError {
        LoomError::Validation(format!("DocType '{}' does not exist", name))
    }

    for (i, op) in ops.iter().enumerate() {
        let at = |e: LoomError| match e {
            LoomError::Validation(m) => {
                LoomError::Validation(format!("operation {}: {}", i + 1, m))
            }
            other => other,
        };
        match op {
            ChangesetOp::CreateDoctype { doctype } => {
                if load(&mut r, registry, &doctype.name).await?.is_some() {
                    return Err(at(LoomError::Validation(format!(
                        "DocType '{}' already exists; use update_doctype",
                        doctype.name
                    ))));
                }
                let mut m = doctype.clone();
                m.protected = false;
                r.doctypes.insert(m.name.clone(), Some(m));
            }
            ChangesetOp::UpdateDoctype { doctype } => {
                load(&mut r, registry, &doctype.name)
                    .await?
                    .ok_or_else(|| at(missing(&doctype.name)))?;
                let mut m = doctype.clone();
                m.protected = false;
                r.doctypes.insert(m.name.clone(), Some(m));
            }
            ChangesetOp::DeleteDoctype { name } => {
                load(&mut r, registry, name)
                    .await?
                    .ok_or_else(|| at(missing(name)))?;
                r.doctypes.insert(name.clone(), None);
                r.scripts.remove(name);
            }
            ChangesetOp::AddField {
                doctype,
                field,
                after,
            } => {
                let mut m = load(&mut r, registry, doctype)
                    .await?
                    .ok_or_else(|| at(missing(doctype)))?;
                if m.get_field(&field.fieldname).is_some() {
                    return Err(at(LoomError::Validation(format!(
                        "{} already has a field '{}'",
                        doctype, field.fieldname
                    ))));
                }
                let pos = match after {
                    Some(a) => m
                        .fields
                        .iter()
                        .position(|f| &f.fieldname == a)
                        .map(|p| p + 1)
                        .ok_or_else(|| {
                            at(LoomError::Validation(format!(
                                "{} has no field '{}'",
                                doctype, a
                            )))
                        })?,
                    None => m.fields.len(),
                };
                m.fields.insert(pos, field.clone());
                r.doctypes.insert(doctype.clone(), Some(m));
            }
            ChangesetOp::UpdateField { doctype, field } => {
                let mut m = load(&mut r, registry, doctype)
                    .await?
                    .ok_or_else(|| at(missing(doctype)))?;
                let slot = m
                    .fields
                    .iter_mut()
                    .find(|f| f.fieldname == field.fieldname)
                    .ok_or_else(|| {
                        at(LoomError::Validation(format!(
                            "{} has no field '{}'",
                            doctype, field.fieldname
                        )))
                    })?;
                *slot = field.clone();
                r.doctypes.insert(doctype.clone(), Some(m));
            }
            ChangesetOp::RemoveField { doctype, fieldname } => {
                let mut m = load(&mut r, registry, doctype)
                    .await?
                    .ok_or_else(|| at(missing(doctype)))?;
                let before = m.fields.len();
                m.fields.retain(|f| &f.fieldname != fieldname);
                if m.fields.len() == before {
                    return Err(at(LoomError::Validation(format!(
                        "{} has no field '{}'",
                        doctype, fieldname
                    ))));
                }
                r.doctypes.insert(doctype.clone(), Some(m));
            }
            ChangesetOp::SetPermissions {
                doctype,
                permissions,
            } => {
                let mut m = load(&mut r, registry, doctype)
                    .await?
                    .ok_or_else(|| at(missing(doctype)))?;
                m.permissions = permissions.clone();
                r.doctypes.insert(doctype.clone(), Some(m));
            }
            ChangesetOp::SetScript {
                doctype,
                script,
                tests,
            } => {
                load(&mut r, registry, doctype)
                    .await?
                    .ok_or_else(|| at(missing(doctype)))?;
                if tests.is_empty() {
                    return Err(at(LoomError::Validation(format!(
                        "the script for {} needs at least one test",
                        doctype
                    ))));
                }
                crate::script::create_engine()
                    .compile(script)
                    .map_err(|e| {
                        at(LoomError::Validation(format!(
                            "script for {} does not compile: {}",
                            doctype, e
                        )))
                    })?;
                r.scripts.insert(doctype.clone(), script.clone());
            }
            ChangesetOp::SetWorkspace { app } => {
                ident::check_identifier(&app.name).map_err(at)?;
                let list = match apps.as_mut() {
                    Some(l) => l,
                    None => apps.insert(current_apps(conn).await?),
                };
                if app.name == "system" {
                    return Err(LoomError::PermissionDenied(
                        "the System app cannot be changed".into(),
                    ));
                }
                match list.iter_mut().find(|a| a["name"] == json!(app.name)) {
                    Some(existing) => *existing = app_json(app, Some(existing)),
                    None => list.push(app_json(app, None)),
                }
            }
            // Already expanded into their DocTypes above.
            ChangesetOp::InstallPlugin { .. }
            | ChangesetOp::UpgradePlugin { .. }
            | ChangesetOp::SetPluginState { .. }
            | ChangesetOp::UninstallPlugin { .. } => {}
            ChangesetOp::SetDashboard { app, widgets } => {
                let list = match apps.as_mut() {
                    Some(l) => l,
                    None => apps.insert(current_apps(conn).await?),
                };
                let entry = list
                    .iter_mut()
                    .find(|a| a["name"] == json!(app))
                    .ok_or_else(|| {
                        at(LoomError::Validation(format!(
                            "app '{}' does not exist; add a workspace first",
                            app
                        )))
                    })?;
                entry["dashboard"] = serde_json::to_value(widgets).unwrap_or(json!([]));
            }
        }
    }
    r.apps = apps;

    check_reserved_fields(conn, &r).await?;
    validate(&r, registry).await?;
    collect_destructive(conn, &mut r).await?;
    Ok(r)
}

/// Fields named `<namespace>_…` are kept for that plugin's future custom
/// fields: a field added anywhere else with an installed (or being
/// installed) plugin's prefix is refused.
async fn check_reserved_fields(conn: &mut PgConnection, r: &Resolved) -> LoomResult<()> {
    let Some(host) = super::plugins::get() else {
        return Ok(());
    };
    let mut reserved = host.reserved(conn).await?;
    if let Some(plan) = &r.plugins {
        reserved.extend(plan.reserved.iter().cloned());
    }
    for (name, meta) in &r.doctypes {
        let Some(meta) = meta else { continue };
        let before = r.before.get(name).cloned().flatten();
        let added = meta.fields.iter().filter(|f| {
            before
                .as_ref()
                .is_none_or(|b| b.get_field(&f.fieldname).is_none())
        });
        for field in added {
            for (prefix, plugin, owned) in &reserved {
                if field.fieldname.starts_with(prefix.as_str()) && !owned.contains(name) {
                    return Err(LoomError::Validation(format!(
                        "{name}.{}: field names starting with '{prefix}' are reserved for the {plugin} plugin",
                        field.fieldname
                    )));
                }
            }
        }
    }
    Ok(())
}

async fn exists_after(r: &Resolved, registry: &DocTypeRegistry, name: &str) -> Option<Meta> {
    match r.doctypes.get(name) {
        Some(m) => m.clone(),
        None => registry.get_meta(name).await.ok(),
    }
}

async fn validate(r: &Resolved, registry: &DocTypeRegistry) -> LoomResult<()> {
    for (name, meta) in &r.doctypes {
        let Some(meta) = meta else {
            // Nothing may still point at a deleted DocType.
            for other in registry.all_doctypes().await {
                if r.doctypes.get(&other).is_some_and(|m| m.is_none()) {
                    continue;
                }
                if let Some(m) = exists_after(r, registry, &other).await {
                    if m.fields.iter().any(|f| {
                        matches!(f.fieldtype, FieldType::Link | FieldType::Table)
                            && f.options.as_deref() == Some(name)
                    }) {
                        return Err(LoomError::Validation(format!(
                            "cannot delete {}: {} still links to it",
                            name, m.name
                        )));
                    }
                }
            }
            continue;
        };
        ident::validate_meta(meta)?;
        crate::doctype::naming::validate_naming(meta)?;
        if meta.is_child_table && meta.is_submittable {
            return Err(LoomError::Validation(format!(
                "{}: a child table cannot be submittable",
                name
            )));
        }
        for f in &meta.fields {
            validate_field_target(r, registry, meta, f).await?;
        }
    }
    for doctype in r.scripts.keys() {
        if exists_after(r, registry, doctype).await.is_none() {
            return Err(LoomError::Validation(format!(
                "script for unknown DocType '{}'",
                doctype
            )));
        }
    }
    if let Some(apps) = &r.apps {
        for app in apps {
            for w in app["dashboard"].as_array().into_iter().flatten() {
                if let Some(dt) = w["doctype"].as_str() {
                    let Some(m) = exists_after(r, registry, dt).await else {
                        return Err(LoomError::Validation(format!(
                            "dashboard widget '{}' uses unknown DocType '{}'",
                            w["label"].as_str().unwrap_or(""),
                            dt
                        )));
                    };
                    for key in ["field", "value_field"] {
                        if let Some(f) = w[key].as_str() {
                            ident::check_column(&m, f).map_err(|_| {
                                LoomError::Validation(format!(
                                    "dashboard widget '{}': {} has no field '{}'",
                                    w["label"].as_str().unwrap_or(""),
                                    dt,
                                    f
                                ))
                            })?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

async fn validate_field_target(
    r: &Resolved,
    registry: &DocTypeRegistry,
    meta: &Meta,
    f: &DocFieldMeta,
) -> LoomResult<()> {
    match f.fieldtype {
        FieldType::Link | FieldType::Table => {
            let target = f.options.as_deref().unwrap_or("");
            if target.is_empty() {
                return Err(LoomError::Validation(format!(
                    "{}.{}: a {:?} field needs the target DocType in `options`",
                    meta.name, f.fieldname, f.fieldtype
                )));
            }
            let Some(t) = exists_after(r, registry, target).await else {
                return Err(LoomError::Validation(format!(
                    "{}.{}: DocType '{}' does not exist",
                    meta.name, f.fieldname, target
                )));
            };
            if f.fieldtype == FieldType::Table && !t.is_child_table {
                return Err(LoomError::Validation(format!(
                    "{}.{}: '{}' is not a child table DocType",
                    meta.name, f.fieldname, target
                )));
            }
            if f.fieldtype == FieldType::Link && t.is_child_table {
                return Err(LoomError::Validation(format!(
                    "{}.{}: cannot link to child table DocType '{}'",
                    meta.name, f.fieldname, target
                )));
            }
        }
        FieldType::Select if f.options.as_deref().unwrap_or("").trim().is_empty() => {
            return Err(LoomError::Validation(format!(
                "{}.{}: a Select field needs its options (one per line)",
                meta.name, f.fieldname
            )));
        }
        _ => {}
    }
    Ok(())
}

async fn collect_destructive(conn: &mut PgConnection, r: &mut Resolved) -> LoomResult<()> {
    let mut out = Vec::new();
    for (name, after) in &r.doctypes {
        let before = r.before.get(name).cloned().flatten();
        match (before, after) {
            (Some(b), None) => out.push(format!(
                "Delete DocType {} and its table with all its data",
                b.name
            )),
            (Some(b), Some(a)) => {
                let cols = migrate::table_columns(conn, &b).await.unwrap_or_default();
                for f in b.data_fields().filter(|f| f.fieldtype.has_column()) {
                    if a.get_field(&f.fieldname).is_none() && cols.contains(&f.fieldname) {
                        out.push(format!(
                            "Drop column {}.{} and its data",
                            b.name, f.fieldname
                        ));
                    } else if let Some(nf) = a.get_field(&f.fieldname) {
                        if nf.fieldtype.sql_type() != f.fieldtype.sql_type() {
                            out.push(format!(
                                "Change {}.{} from {:?} to {:?} (the column is recreated and its data dropped)",
                                b.name, f.fieldname, f.fieldtype, nf.fieldtype
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    r.destructive = out;
    Ok(())
}

/// The SQL the changeset will run, computed against the current schema.
pub async fn plan_sql(conn: &mut PgConnection, r: &Resolved) -> LoomResult<Vec<String>> {
    let mut sql = Vec::new();
    for (name, after) in &r.doctypes {
        let before = r.before.get(name).cloned().flatten();
        match (before, after) {
            (Some(b), None) => sql.push(migrate::drop_table_sql(&b)),
            (b, Some(a)) => {
                if let Some(b) = &b {
                    let cols = migrate::table_columns(conn, b).await?;
                    for f in b.data_fields().filter(|f| f.fieldtype.has_column()) {
                        let gone = a.get_field(&f.fieldname).is_none();
                        let retyped = a
                            .get_field(&f.fieldname)
                            .is_some_and(|nf| nf.fieldtype.sql_type() != f.fieldtype.sql_type());
                        if (gone || retyped) && cols.contains(&f.fieldname) {
                            sql.push(migrate::drop_column_sql(b, &f.fieldname));
                        }
                    }
                }
                let mut planned = migrate::plan_doctype_in(conn, a).await?;
                // Retyped columns are dropped above, so they are re-added here.
                if let Some(b) = &b {
                    for f in a.data_fields().filter(|f| f.fieldtype.has_column()) {
                        let retyped = b
                            .get_field(&f.fieldname)
                            .is_some_and(|of| of.fieldtype.sql_type() != f.fieldtype.sql_type());
                        if retyped {
                            planned.push(format!(
                                "ALTER TABLE {} ADD COLUMN {} {}",
                                ident::quote_ident(&a.table_name()),
                                ident::quote_ident(&f.fieldname),
                                f.fieldtype.sql_type()
                            ));
                        }
                    }
                }
                sql.extend(planned);
            }
            (None, None) => {}
        }
    }
    Ok(sql)
}

/// A reviewer-friendly description of the changes.
pub fn diff(r: &Resolved, ops: &[ChangesetOp]) -> String {
    let mut out = String::new();
    for (name, after) in &r.doctypes {
        let before = r.before.get(name).cloned().flatten();
        match (&before, after) {
            (None, Some(a)) => {
                let kind = if a.is_child_table {
                    "child table"
                } else if a.is_submittable {
                    "submittable DocType"
                } else {
                    "DocType"
                };
                let _ = writeln!(out, "+ {} {} (module {})", kind, a.name, a.module);
                for f in a.data_fields() {
                    let _ = writeln!(out, "    + {}", describe_field(f));
                }
                for p in &a.permissions {
                    let _ = writeln!(out, "    + permission {}", describe_perm(p));
                }
            }
            (Some(b), None) => {
                let _ = writeln!(
                    out,
                    "- DocType {}  [DESTRUCTIVE: table and data dropped]",
                    b.name
                );
            }
            (Some(b), Some(a)) => {
                let _ = writeln!(out, "~ DocType {}", a.name);
                for f in a.data_fields() {
                    match b.get_field(&f.fieldname) {
                        None => {
                            let _ = writeln!(out, "    + {}", describe_field(f));
                        }
                        Some(of)
                            if serde_json::to_value(of).ok() != serde_json::to_value(f).ok() =>
                        {
                            let _ = writeln!(
                                out,
                                "    ~ {}  (was {})",
                                describe_field(f),
                                describe_field(of)
                            );
                        }
                        _ => {}
                    }
                }
                for f in b.data_fields() {
                    if a.get_field(&f.fieldname).is_none() {
                        let _ =
                            writeln!(out, "    - {}  [DESTRUCTIVE: column dropped]", f.fieldname);
                    }
                }
                if serde_json::to_value(&a.permissions).ok()
                    != serde_json::to_value(&b.permissions).ok()
                {
                    for p in &a.permissions {
                        let _ = writeln!(out, "    = permission {}", describe_perm(p));
                    }
                }
                for (label, x, y) in [
                    ("submittable", b.is_submittable, a.is_submittable),
                    ("child table", b.is_child_table, a.is_child_table),
                ] {
                    if x != y {
                        let _ = writeln!(out, "    ~ {}: {} → {}", label, x, y);
                    }
                }
            }
            (None, None) => {}
        }
    }
    for op in ops {
        match op {
            ChangesetOp::SetScript {
                doctype,
                script,
                tests,
            } => {
                let _ = writeln!(
                    out,
                    "~ Script for {} ({} lines, {} test{})",
                    doctype,
                    script.lines().count(),
                    tests.len(),
                    if tests.len() == 1 { "" } else { "s" }
                );
            }
            ChangesetOp::SetWorkspace { app } => {
                let _ = writeln!(
                    out,
                    "~ App {} \"{}\" ({} shortcut{})",
                    app.name,
                    app.title,
                    app.workspace.len(),
                    if app.workspace.len() == 1 { "" } else { "s" }
                );
                for w in &app.workspace {
                    let _ = writeln!(out, "    + {} → {}", w.label, w.route);
                }
            }
            ChangesetOp::SetDashboard { app, widgets } => {
                let _ = writeln!(out, "~ Dashboard of {} ({} widgets)", app, widgets.len());
                for w in widgets {
                    let _ = writeln!(out, "    + {} {}", w.kind, w.label);
                }
            }
            _ => {}
        }
    }
    out
}

fn describe_field(f: &DocFieldMeta) -> String {
    let mut s = format!("{} {:?}", f.fieldname, f.fieldtype);
    if let Some(o) = &f.options {
        if matches!(f.fieldtype, FieldType::Link | FieldType::Table) {
            let _ = write!(s, " → {}", o);
        } else if f.fieldtype == FieldType::Select {
            let _ = write!(s, " [{}]", o.lines().collect::<Vec<_>>().join(", "));
        }
    }
    if f.reqd {
        s.push_str(" mandatory");
    }
    if f.unique {
        s.push_str(" unique");
    }
    if f.permlevel > 0 {
        let _ = write!(s, " permlevel {}", f.permlevel);
    }
    s
}

fn describe_perm(p: &crate::doctype::meta::DocPermMeta) -> String {
    let mut rights = Vec::new();
    for (on, name) in [
        (p.read, "read"),
        (p.write, "write"),
        (p.create, "create"),
        (p.delete, "delete"),
        (p.submit, "submit"),
        (p.cancel, "cancel"),
        (p.amend, "amend"),
    ] {
        if on {
            rights.push(name);
        }
    }
    format!(
        "{}{}: {}{}",
        p.role,
        if p.permlevel > 0 {
            format!(" (level {})", p.permlevel)
        } else {
            String::new()
        },
        rights.join(", "),
        if p.if_owner {
            " (own documents only)"
        } else {
            ""
        }
    )
}

/// Resolve, plan and describe a changeset without changing anything.
pub async fn preview(
    conn: &mut PgConnection,
    registry: &DocTypeRegistry,
    ops: &[ChangesetOp],
) -> LoomResult<(Resolved, Preview)> {
    let r = resolve(conn, registry, ops).await?;
    let sql = plan_sql(conn, &r).await?;
    let mut diff = diff(&r, ops);
    if let Some(plan) = &r.plugins {
        let mut review: String = plan.review.iter().map(|l| format!("{l}\n")).collect();
        if !plan.flags.is_empty() {
            review.push_str("Look at these twice:\n");
            for flag in &plan.flags {
                review.push_str(&format!("  ⚠ {flag}\n"));
            }
        }
        diff = format!("{review}{diff}");
    }
    let p = Preview {
        diff,
        sql,
        destructive: r.destructive.clone(),
        flags: r
            .plugins
            .as_ref()
            .map(|p| p.flags.clone())
            .unwrap_or_default(),
    };
    Ok((r, p))
}

async fn current_script(conn: &mut PgConnection, doctype: &str) -> LoomResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT script FROM \"__script\" WHERE doctype = $1 OR name = $1 LIMIT 1",
    )
    .bind(doctype)
    .fetch_optional(&mut *conn)
    .await?)
}

/// Write one DocType definition: `__doctype` row and `DocType` table row.
async fn store_meta(conn: &mut PgConnection, meta: &Meta) -> LoomResult<()> {
    let meta_json = serde_json::to_value(meta).map_err(|e| LoomError::Internal(e.to_string()))?;
    sqlx::query(
        "INSERT INTO \"__doctype\" (name, module, meta, modified) VALUES ($1, $2, $3, NOW()) \
         ON CONFLICT (name) DO UPDATE SET meta = $3, module = $2, modified = NOW()",
    )
    .bind(&meta.name)
    .bind(&meta.module)
    .bind(&meta_json)
    .execute(&mut *conn)
    .await?;

    let dt = Meta::doctype_meta();
    sqlx::query(&format!(
        "DELETE FROM {} WHERE id = $1",
        ident::quote_table(&dt)
    ))
    .bind(&meta.name)
    .execute(&mut *conn)
    .await?;
    let mut row = json!({
        "id": meta.name,
        "module": meta.module,
        "is_submittable": meta.is_submittable,
        "is_child_table": meta.is_child_table,
        "is_single": meta.is_single,
        "naming_rule": serde_json::to_value(&meta.naming_rule).unwrap_or(Value::Null),
        "autoname": meta.autoname,
        "title_field": meta.title_field,
        "sort_field": meta.sort_field,
        "sort_order": meta.sort_order,
        "fields_json": serde_json::to_value(&meta.fields).unwrap_or(Value::Null),
        "permissions_json": serde_json::to_value(&meta.permissions).unwrap_or(Value::Null),
    });
    crate::doctype::crud::insert_doc(conn, &dt, &mut row, "Administrator").await?;
    Ok(())
}

async fn remove_meta(conn: &mut PgConnection, name: &str) -> LoomResult<()> {
    sqlx::query("DELETE FROM \"__doctype\" WHERE name = $1")
        .bind(name)
        .execute(&mut *conn)
        .await?;
    let dt = Meta::doctype_meta();
    sqlx::query(&format!(
        "DELETE FROM {} WHERE id = $1",
        ident::quote_table(&dt)
    ))
    .bind(name)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn store_script(
    conn: &mut PgConnection,
    doctype: &str,
    script: Option<&str>,
) -> LoomResult<()> {
    sqlx::query("DELETE FROM \"__script\" WHERE doctype = $1 OR name = $1")
        .bind(doctype)
        .execute(&mut *conn)
        .await?;
    if let Some(script) = script {
        sqlx::query(
            "INSERT INTO \"__script\" (name, doctype, script, modified) VALUES ($1, $1, $2, NOW())",
        )
        .bind(doctype)
        .bind(script)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn store_apps(conn: &mut PgConnection, apps: &Value) -> LoomResult<()> {
    sqlx::query(
        "INSERT INTO \"__site_config\" (key, value, modified) VALUES ('installed_apps', $1, NOW()) \
         ON CONFLICT (key) DO UPDATE SET value = $1, modified = NOW()",
    )
    .bind(apps)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Apply a resolved changeset on `conn` (inside the caller's transaction):
/// schema migrations, metadata rows, scripts and apps. Returns what is needed
/// to roll it back. Refuses destructive changes unless `confirm_destructive`.
pub async fn apply_in(
    conn: &mut PgConnection,
    r: &Resolved,
    confirm_destructive: bool,
    ctx: &crate::context::RequestContext,
) -> LoomResult<Snapshot> {
    if !r.destructive.is_empty() && !confirm_destructive {
        return Err(LoomError::Validation(format!(
            "this changeset is destructive and needs explicit confirmation: {}",
            r.destructive.join("; ")
        )));
    }
    let mut snap = Snapshot::default();

    // Children first: parents' Table fields point at them.
    let mut order: Vec<(&String, &Option<Meta>)> = r.doctypes.iter().collect();
    order.sort_by_key(|(_, m)| !m.as_ref().is_some_and(|m| m.is_child_table));

    if let Some(plan) = &r.plugins {
        let host = super::plugins::get().ok_or_else(|| {
            LoomError::Validation("plugins aren't available in this process".into())
        })?;
        host.prepare(conn, plan, ctx).await?;
    }
    for sql in plan_sql(conn, r).await? {
        sqlx::query(&sql)
            .execute(&mut *conn)
            .await
            .map_err(|e| LoomError::Validation(format!("migration failed: {} ({})", e, sql)))?;
    }
    for (name, after) in order {
        snap.doctypes
            .insert(name.clone(), r.before.get(name).cloned().flatten());
        snap.applied.insert(name.clone(), after.clone());
        match after {
            Some(m) => store_meta(conn, m).await?,
            None => {
                remove_meta(conn, name).await?;
                snap.scripts
                    .insert(name.clone(), current_script(conn, name).await?);
                store_script(conn, name, None).await?;
            }
        }
    }
    for (doctype, script) in &r.scripts {
        snap.scripts
            .entry(doctype.clone())
            .or_insert(current_script(conn, doctype).await?);
        store_script(conn, doctype, Some(script)).await?;
    }
    if let Some(apps) = &r.apps {
        snap.apps = Some(Value::Array(current_apps(conn).await?));
        store_apps(conn, &Value::Array(apps.clone())).await?;
    }
    if let Some(plan) = &r.plugins {
        let host = super::plugins::get().ok_or_else(|| {
            LoomError::Validation("plugins aren't available in this process".into())
        })?;
        snap.plugins = Some(host.apply(conn, plan, ctx).await?);
    }
    // Other server processes reload their registries when this commits.
    sqlx::query("SELECT pg_notify('loom_meta_changed', 'changeset')")
        .execute(&mut *conn)
        .await?;
    Ok(snap)
}

/// What rolling back would drop (DocTypes the changeset created, columns it
/// added). Restoring dropped columns brings the column back, not its data.
pub fn rollback_destructive(snap: &Snapshot) -> Vec<String> {
    let mut out = Vec::new();
    for (name, before) in &snap.doctypes {
        let applied = snap.applied.get(name).cloned().flatten();
        match (before, applied) {
            (None, Some(_)) => out.push(format!(
                "Drop DocType {} created by this changeset, with its data",
                name
            )),
            (Some(b), Some(a)) => {
                for f in a.data_fields().filter(|f| f.fieldtype.has_column()) {
                    if b.get_field(&f.fieldname).is_none() {
                        out.push(format!(
                            "Drop column {}.{} added by this changeset",
                            name, f.fieldname
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Undo an applied changeset on `conn` from its snapshot.
pub async fn rollback_in(
    conn: &mut PgConnection,
    snap: &Snapshot,
    confirm_destructive: bool,
    ctx: &crate::context::RequestContext,
) -> LoomResult<()> {
    let destructive = rollback_destructive(snap);
    if !destructive.is_empty() && !confirm_destructive {
        return Err(LoomError::Validation(format!(
            "rolling back is destructive and needs explicit confirmation: {}",
            destructive.join("; ")
        )));
    }
    // Plugins first: their down migrations need the schema as it is.
    if let Some(undo) = &snap.plugins {
        let host = super::plugins::get().ok_or_else(|| {
            LoomError::Validation("plugins aren't available in this process".into())
        })?;
        host.rollback(conn, undo, ctx).await?;
    }
    // Parents first when dropping, so nothing points at a dropped child.
    let mut names: Vec<&String> = snap.doctypes.keys().collect();
    names.sort_by_key(|n| {
        snap.applied
            .get(*n)
            .cloned()
            .flatten()
            .is_some_and(|m| m.is_child_table)
    });
    for name in names {
        let before = snap.doctypes.get(name).cloned().flatten();
        let applied = snap.applied.get(name).cloned().flatten();
        match (before, applied) {
            (None, Some(a)) => {
                sqlx::query(&migrate::drop_table_sql(&a))
                    .execute(&mut *conn)
                    .await?;
                remove_meta(conn, name).await?;
            }
            (Some(b), applied) => {
                if let Some(a) = applied {
                    for f in a.data_fields().filter(|f| f.fieldtype.has_column()) {
                        let added = b.get_field(&f.fieldname).is_none();
                        let retyped = b
                            .get_field(&f.fieldname)
                            .is_some_and(|of| of.fieldtype.sql_type() != f.fieldtype.sql_type());
                        if added || retyped {
                            sqlx::query(&migrate::drop_column_sql(&a, &f.fieldname))
                                .execute(&mut *conn)
                                .await?;
                        }
                    }
                }
                migrate::migrate_doctype_in(conn, &b).await?;
                store_meta(conn, &b).await?;
            }
            (None, None) => {}
        }
    }
    for (doctype, script) in &snap.scripts {
        store_script(conn, doctype, script.as_deref()).await?;
    }
    if let Some(apps) = &snap.apps {
        store_apps(conn, apps).await?;
    }
    sqlx::query("SELECT pg_notify('loom_meta_changed', 'rollback')")
        .execute(&mut *conn)
        .await?;
    Ok(())
}
