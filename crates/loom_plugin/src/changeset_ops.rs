//! Plugin operations in changesets: what the review shows, what applying
//! writes to `__plugin` / `__plugin_version`, and how a rollback puts the
//! previous rows back. Every process's [`crate::manager::PluginManager`]
//! then syncs from those rows.

use std::collections::{BTreeMap, BTreeSet};

use loom_core::changeset::ops::ChangesetOp;
use loom_core::changeset::plugins::{PluginOps, PluginPlan};
use loom_core::doctype::DocTypeRegistry;
use loom_core::error::{LoomError, LoomResult};
use serde_json::{json, Value};
use sqlx::PgConnection;

use crate::manager::find_cycle;
use crate::manifest::{self, ValidManifest};
use crate::package::{self, Package};
use crate::permission::{Action, DocTypeSel, Permission, PermissionSet};

/// One installed plugin, as stored.
#[derive(Debug, Clone)]
struct Row {
    name: String,
    version: String,
    disabled_reason: Option<String>,
    manifest: ValidManifest,
    doctypes: Vec<String>,
}

async fn installed(conn: &mut PgConnection) -> LoomResult<BTreeMap<String, Row>> {
    let rows: Vec<(String, String, Option<String>, Value, Value)> = sqlx::query_as(
        "SELECT p.name, p.version, p.disabled_reason, v.manifest, v.doctypes \
         FROM \"__plugin\" p JOIN \"__plugin_version\" v ON v.plugin = p.name AND v.version = p.version",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = BTreeMap::new();
    for (name, version, disabled_reason, m, doctypes) in rows {
        let manifest = manifest::validate(
            serde_json::from_value(m).map_err(|e| LoomError::Internal(e.to_string()))?,
        )
        .map_err(|e| LoomError::Internal(format!("stored manifest of {name}: {}", e.join("; "))))?;
        let doctypes = serde_json::from_value(doctypes).unwrap_or_default();
        out.insert(
            name.clone(),
            Row {
                name,
                version,
                disabled_reason,
                manifest,
                doctypes,
            },
        );
    }
    Ok(out)
}

async fn load_package(conn: &mut PgConnection, sha: &str) -> LoomResult<Package> {
    let bytes = package::load(conn, sha)
        .await?
        .ok_or_else(|| LoomError::Validation(format!("package {sha} has not been uploaded")))?;
    package::read(&bytes)
        .map_err(|e| LoomError::Validation(format!("package {sha}: {}", e.join("; "))))
}

/// The approved list must be exactly what the manifest asks for.
fn check_approval(m: &ValidManifest, approve: &[String]) -> LoomResult<()> {
    let approved =
        PermissionSet::parse(approve).map_err(|e| LoomError::Validation(e.join("; ")))?;
    if approved != m.permissions {
        let want: Vec<String> = m.permissions.iter().map(|p| p.to_string()).collect();
        return Err(LoomError::Validation(format!(
            "approve_permissions must list exactly what {} asks for: [{}]",
            m.name(),
            want.join(", ")
        )));
    }
    Ok(())
}

/// Permission lines for the review, and flags for the risky ones.
fn describe_permissions(
    old: Option<&PermissionSet>,
    new: &PermissionSet,
    namespace: &str,
    owned: &[String],
    review: &mut Vec<String>,
    flags: &mut Vec<String>,
) {
    let empty = PermissionSet::default();
    let (added, removed) = old.unwrap_or(&empty).diff(new);
    review.push("  Permissions:".into());
    for p in new.iter() {
        let mark = match old.is_some() && added.contains(p) {
            true => "+ (new) ",
            false => "",
        };
        review.push(format!("    {mark}{} — {p}", p.describe()));
    }
    for p in &removed {
        review.push(format!("    - (removed) {} — {p}", p.describe()));
    }
    // Only what this install or upgrade adds needs a second look.
    let fresh: Vec<&Permission> = match old {
        Some(_) => added.iter().collect(),
        None => new.iter().collect(),
    };
    for p in fresh {
        let flag = match p {
            Permission::Doc {
                doctype: DocTypeSel::Own,
                ..
            } => Some(format!(
                "{p}: every DocType the plugin owns ({})",
                owned.join(", ")
            )),
            Permission::Doc {
                action,
                doctype: DocTypeSel::Name(d),
            } if *action != Action::Read && !owned.contains(d) => Some(format!(
                "{p}: changes {d} records, which the plugin doesn't own"
            )),
            Permission::Http(d) if d.starts_with("*.") => Some(format!("{p}: any subdomain")),
            Permission::Api { public: true, path } => Some(format!(
                "{p}: anyone can call /api/public/{namespace}{path} without signing in"
            )),
            Permission::Secret(name) => Some(format!("{p}: a new secret, \u{201c}{name}\u{201d}")),
            _ => None,
        };
        flags.extend(flag);
    }
}

pub struct PluginChangesetOps;

#[async_trait::async_trait]
impl PluginOps for PluginChangesetOps {
    async fn resolve(
        &self,
        conn: &mut PgConnection,
        registry: &DocTypeRegistry,
        ops: &[ChangesetOp],
    ) -> LoomResult<PluginPlan> {
        let mut rows = installed(conn).await?;
        let mut plan = PluginPlan::default();
        let mut data = Vec::new();
        let mut touched = BTreeSet::new();
        let bad = |m: String| LoomError::Validation(m);

        for op in ops {
            let name = match op {
                ChangesetOp::InstallPlugin { .. } => None,
                ChangesetOp::UpgradePlugin { plugin, .. }
                | ChangesetOp::SetPluginState { plugin, .. }
                | ChangesetOp::UninstallPlugin { plugin, .. } => Some(plugin.clone()),
                _ => continue,
            };
            if let Some(n) = &name {
                if !rows.contains_key(n) {
                    return Err(bad(format!("plugin {n} is not installed")));
                }
            }
            match op {
                ChangesetOp::InstallPlugin {
                    package: sha,
                    approve_permissions,
                } => {
                    let pkg = load_package(conn, sha).await?;
                    let m = &pkg.manifest;
                    if rows.contains_key(m.name()) {
                        return Err(bad(format!(
                            "{} is already installed; upgrade it instead",
                            m.name()
                        )));
                    }
                    if let Some(other) = rows
                        .values()
                        .find(|r| r.manifest.namespace() == m.namespace())
                    {
                        return Err(bad(format!(
                            "namespace '{}' is already used by {}",
                            m.namespace(),
                            other.name
                        )));
                    }
                    check_approval(m, approve_permissions)?;
                    for d in pkg.doctype_names() {
                        if registry.get_meta(&d).await.is_ok() {
                            return Err(bad(format!("DocType {d} already exists")));
                        }
                    }
                    let mut graph: Vec<&ValidManifest> =
                        rows.values().map(|r| &r.manifest).collect();
                    graph.push(m);
                    if let Some(path) = find_cycle(&graph) {
                        return Err(bad(format!(
                            "installing {} would create a dependency cycle: {}",
                            m.name(),
                            path.join(" → ")
                        )));
                    }
                    plan.review.push(format!(
                        "Install {} {} ({})",
                        m.manifest.title,
                        m.version,
                        m.name()
                    ));
                    describe_dependencies(m, &rows, &mut plan.review);
                    describe_permissions(
                        None,
                        &m.permissions,
                        m.namespace(),
                        &pkg.doctype_names(),
                        &mut plan.review,
                        &mut plan.flags,
                    );
                    plan.doctypes.extend(pkg.doctypes.iter().cloned());
                    data.push(json!({
                        "op": "install", "name": m.name(), "namespace": m.namespace(),
                        "version": m.version.to_string(), "package": sha,
                        "manifest": m.manifest, "doctypes": pkg.doctype_names(),
                        "permissions": m.manifest.permissions,
                    }));
                    touched.insert(m.name().to_string());
                    rows.insert(
                        m.name().to_string(),
                        Row {
                            name: m.name().into(),
                            version: m.version.to_string(),
                            disabled_reason: None,
                            manifest: m.clone(),
                            doctypes: pkg.doctype_names(),
                        },
                    );
                }
                ChangesetOp::UpgradePlugin {
                    plugin,
                    package: sha,
                    approve_permissions,
                } => {
                    let pkg = load_package(conn, sha).await?;
                    let m = &pkg.manifest;
                    let old = rows[plugin].clone();
                    if m.name() != plugin {
                        return Err(bad(format!("package {sha} is {}, not {plugin}", m.name())));
                    }
                    if m.namespace() != old.manifest.namespace() {
                        return Err(bad(format!(
                            "an upgrade can't change the namespace ('{}')",
                            old.manifest.namespace()
                        )));
                    }
                    if m.version.to_string() == old.version {
                        return Err(bad(format!(
                            "{plugin} {} is already installed",
                            old.version
                        )));
                    }
                    check_approval(m, approve_permissions)?;
                    let mut graph: Vec<&ValidManifest> = rows
                        .values()
                        .filter(|r| r.name != *plugin)
                        .map(|r| &r.manifest)
                        .collect();
                    graph.push(m);
                    if let Some(path) = find_cycle(&graph) {
                        return Err(bad(format!(
                            "upgrading {plugin} would create a dependency cycle: {}",
                            path.join(" → ")
                        )));
                    }
                    plan.review.push(format!(
                        "Upgrade {} from {} to {}",
                        m.manifest.title, old.version, m.version
                    ));
                    describe_dependencies(m, &rows, &mut plan.review);
                    describe_permissions(
                        Some(&old.manifest.permissions),
                        &m.permissions,
                        m.namespace(),
                        &pkg.doctype_names(),
                        &mut plan.review,
                        &mut plan.flags,
                    );
                    plan.doctypes.extend(pkg.doctypes.iter().cloned());
                    let dropped: Vec<String> = old
                        .doctypes
                        .iter()
                        .filter(|d| !pkg.doctype_names().contains(d))
                        .cloned()
                        .collect();
                    plan.delete_doctypes.extend(dropped);
                    data.push(json!({
                        "op": "upgrade", "name": plugin, "version": m.version.to_string(), "package": sha,
                        "manifest": m.manifest, "doctypes": pkg.doctype_names(),
                        "permissions": m.manifest.permissions,
                    }));
                    touched.insert(plugin.clone());
                    let row = rows.get_mut(plugin).expect("checked above");
                    row.version = m.version.to_string();
                    row.manifest = m.clone();
                    row.doctypes = pkg.doctype_names();
                }
                ChangesetOp::SetPluginState { plugin, enabled } => {
                    let row = &rows[plugin];
                    let title = &row.manifest.manifest.title;
                    match enabled {
                        true => {
                            plan.review.push(format!(
                                "Enable {title} {} ({plugin}) with the permissions it has:",
                                row.version
                            ));
                            for p in row.manifest.permissions.iter() {
                                plan.review.push(format!("    {} — {p}", p.describe()));
                            }
                            if let Some(why) = &row.disabled_reason {
                                plan.review.push(format!("  It was disabled: {why}"));
                            }
                        }
                        false => plan.review.push(format!("Disable {title} ({plugin})")),
                    }
                    data.push(json!({ "op": "state", "name": plugin, "enabled": enabled }));
                    touched.insert(plugin.clone());
                }
                ChangesetOp::UninstallPlugin {
                    plugin,
                    delete_data,
                } => {
                    let row = rows.remove(plugin).expect("checked above");
                    let dependents: Vec<&str> =
                        rows.values()
                            .filter(|r| {
                                r.manifest.requires.iter().any(|req| {
                                    row.manifest.provides.iter().any(|(k, _)| *k == req.key)
                                })
                            })
                            .map(|r| r.name.as_str())
                            .collect();
                    if !dependents.is_empty() {
                        return Err(bad(format!(
                            "{plugin} provides services that {} require",
                            dependents.join(", ")
                        )));
                    }
                    match delete_data {
                        true => {
                            plan.review.push(format!(
                                "Uninstall {} and delete its data: {} and its settings, key-value store and secrets",
                                row.manifest.manifest.title,
                                if row.doctypes.is_empty() { "no DocTypes".to_string() } else { row.doctypes.join(", ") }
                            ));
                            plan.delete_doctypes.extend(row.doctypes.iter().cloned());
                        }
                        false => plan.review.push(format!(
                            "Uninstall {}; its DocTypes and data are kept",
                            row.manifest.manifest.title
                        )),
                    }
                    data.push(
                        json!({ "op": "uninstall", "name": plugin, "delete_data": delete_data }),
                    );
                    touched.insert(plugin.clone());
                }
                _ => {}
            }
        }
        if touched.len() < data.len() {
            return Err(bad("a changeset can change each plugin once".into()));
        }
        plan.reserved = reserved_of(rows.values());
        plan.data = Value::Array(data);
        Ok(plan)
    }

    async fn reserved(
        &self,
        conn: &mut PgConnection,
    ) -> LoomResult<Vec<(String, String, Vec<String>)>> {
        Ok(reserved_of(installed(conn).await?.values()))
    }

    async fn apply(&self, conn: &mut PgConnection, plan: &PluginPlan) -> LoomResult<Value> {
        let mut undo = Vec::new();
        for op in plan.data.as_array().into_iter().flatten() {
            let name = op["name"].as_str().unwrap_or_default();
            let before: Option<Value> =
                sqlx::query_scalar("SELECT to_jsonb(p) FROM \"__plugin\" p WHERE name = $1")
                    .bind(name)
                    .fetch_optional(&mut *conn)
                    .await?;
            undo.push(json!({ "name": name, "before": before }));
            match op["op"].as_str() {
                Some("install") | Some("upgrade") => {
                    sqlx::query(
                        "INSERT INTO \"__plugin_version\" (plugin, version, manifest, package_sha256, installed_by, doctypes) \
                         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (plugin, version) DO UPDATE \
                         SET manifest = EXCLUDED.manifest, package_sha256 = EXCLUDED.package_sha256, doctypes = EXCLUDED.doctypes",
                    )
                    .bind(name)
                    .bind(op["version"].as_str())
                    .bind(&op["manifest"])
                    .bind(op["package"].as_str())
                    .bind(&plan.changeset)
                    .bind(&op["doctypes"])
                    .execute(&mut *conn)
                    .await?;
                    sqlx::query(
                        "INSERT INTO \"__plugin\" (name, namespace, version, state, approved_permissions) \
                         VALUES ($1, $2, $3, 'enabled', $4) ON CONFLICT (name) DO UPDATE \
                         SET version = EXCLUDED.version, approved_permissions = EXCLUDED.approved_permissions, modified = NOW()",
                    )
                    .bind(name)
                    .bind(op["namespace"].as_str().unwrap_or_default())
                    .bind(op["version"].as_str())
                    .bind(&op["permissions"])
                    .execute(&mut *conn)
                    .await?;
                }
                Some("state") => {
                    let enabled = op["enabled"].as_bool().unwrap_or(false);
                    sqlx::query(
                        "UPDATE \"__plugin\" SET state = $2, modified = NOW(), \
                         disabled_reason = CASE WHEN $2 = 'enabled' THEN NULL ELSE $3 END, \
                         last_errors = CASE WHEN $2 = 'enabled' THEN '[]'::jsonb ELSE last_errors END \
                         WHERE name = $1",
                    )
                    .bind(name)
                    .bind(if enabled { "enabled" } else { "disabled" })
                    .bind(format!("disabled by changeset {}", plan.changeset))
                    .execute(&mut *conn)
                    .await?;
                }
                Some("uninstall") => {
                    sqlx::query("DELETE FROM \"__plugin\" WHERE name = $1")
                        .bind(name)
                        .execute(&mut *conn)
                        .await?;
                    if op["delete_data"].as_bool().unwrap_or(false) {
                        for table in ["__plugin_kv", "__plugin_secret", "__plugin_settings"] {
                            sqlx::query(&format!("DELETE FROM \"{table}\" WHERE plugin = $1"))
                                .bind(name)
                                .execute(&mut *conn)
                                .await?;
                        }
                    }
                }
                _ => {}
            }
            sqlx::query(
                "INSERT INTO \"__plugin_audit\" (plugin, action, user_email, detail) VALUES ($1, $2, $3, $4)",
            )
            .bind(name)
            .bind(op["op"].as_str().unwrap_or_default())
            .bind(&plan.changeset)
            .bind(op)
            .execute(&mut *conn)
            .await?;
        }
        notify(conn).await?;
        Ok(Value::Array(undo))
    }

    async fn rollback(&self, conn: &mut PgConnection, undo: &Value) -> LoomResult<()> {
        for entry in undo.as_array().into_iter().flatten().rev() {
            let name = entry["name"].as_str().unwrap_or_default();
            sqlx::query("DELETE FROM \"__plugin\" WHERE name = $1")
                .bind(name)
                .execute(&mut *conn)
                .await?;
            if entry["before"].is_object() {
                sqlx::query(
                    "INSERT INTO \"__plugin\" SELECT * FROM jsonb_populate_record(NULL::\"__plugin\", $1)",
                )
                .bind(&entry["before"])
                .execute(&mut *conn)
                .await?;
            }
            sqlx::query(
                "INSERT INTO \"__plugin_audit\" (plugin, action, user_email, detail) VALUES ($1, 'rollback', '', $2)",
            )
            .bind(name)
            .bind(entry)
            .execute(&mut *conn)
            .await?;
        }
        notify(conn).await
    }
}

fn describe_dependencies(
    m: &ValidManifest,
    rows: &BTreeMap<String, Row>,
    review: &mut Vec<String>,
) {
    for req in m.requires.iter().filter(|r| !r.is_core()) {
        let provider = rows
            .values()
            .find(|r| r.manifest.provides.iter().any(|(k, v)| req.matches(k, v)));
        review.push(match provider {
            Some(p) => format!("  Requires {req}, provided by {}", p.name),
            None => {
                format!("  Requires {req}: no installed plugin provides it; it will wait for one")
            }
        });
    }
}

fn reserved_of<'a>(rows: impl Iterator<Item = &'a Row>) -> Vec<(String, String, Vec<String>)> {
    rows.map(|r| {
        (
            manifest::reserved_field_prefix(r.manifest.namespace()),
            r.name.clone(),
            r.doctypes.clone(),
        )
    })
    .collect()
}

/// Every process syncs its plugins when this commits.
async fn notify(conn: &mut PgConnection) -> LoomResult<()> {
    sqlx::query("SELECT pg_notify('loom_plugins_changed', '')")
        .execute(&mut *conn)
        .await?;
    Ok(())
}
