//! Plugin operations in changesets: what the review shows, what applying
//! writes to `__plugin` / `__plugin_version`, and how a rollback puts the
//! previous rows back. Every process's [`crate::manager::PluginManager`]
//! then syncs from those rows.

use std::collections::{BTreeMap, BTreeSet};

use loom_core::changeset::ops::{ChangesetOp, TestResult};
use loom_core::changeset::plugins::{PluginOps, PluginPlan};
use loom_core::doctype::meta::Meta;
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

/// One plugin per service key: a package may not provide a key another
/// installed plugin provides. (Letting the admin choose between providers
/// of a well-known key comes later.)
fn check_provides(m: &ValidManifest, rows: &BTreeMap<String, Row>) -> LoomResult<()> {
    for (key, _) in &m.provides {
        let other = rows
            .values()
            .find(|r| r.name != m.name() && r.manifest.provides.iter().any(|(k, _)| k == key));
        if let Some(other) = other {
            return Err(LoomError::Validation(format!(
                "{} provides {key}, which {} already provides; only one installed plugin may provide a service, so uninstall {} first",
                m.name(),
                other.name,
                other.name
            )));
        }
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
            // Where data can leave: worth a look for every host, and the
            // easiest thing for a manipulated Studio builder to slip in.
            Permission::Http(d) => match d.strip_prefix("*.") {
                Some(parent) => Some(format!("{p}: can send data to any subdomain of {parent}")),
                None => Some(format!("{p}: can send data to {d}")),
            },
            Permission::Api { public: true, path } => Some(format!(
                "{p}: anyone can call /api/public/{namespace}{path} without signing in"
            )),
            Permission::Secret(name) => Some(format!("{p}: a new secret, \u{201c}{name}\u{201d}")),
            Permission::UiPage | Permission::UiWidget => {
                Some(format!("{p}: can send any data it shows to other websites"))
            }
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
                    check_provides(m, &rows)?;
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
                    let trusted = crate::signature::trusted();
                    plan.review.push(pkg.signature.review_line(&trusted));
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
                        "signature": pkg.signature.describe(&trusted),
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
                    if m.version <= old.manifest.version {
                        return Err(bad(format!(
                            "{plugin} {} is installed; an upgrade needs a later version (to go back, roll back the upgrade's changeset)",
                            old.version
                        )));
                    }
                    let migrations = crate::migrate::between(&pkg, &old.manifest.version);
                    // The site's definitions, or the installed package's.
                    let installed_pkg = installed_packages(conn)
                        .await?
                        .into_iter()
                        .find(|p| p.manifest.name() == plugin);
                    let mut installed_metas = Vec::new();
                    for d in &old.doctypes {
                        match registry.get_meta(d).await {
                            Ok(meta) => installed_metas.push(meta),
                            Err(_) => installed_metas.extend(
                                installed_pkg
                                    .iter()
                                    .flat_map(|p| p.doctypes.iter())
                                    .filter(|m| &m.name == d)
                                    .cloned(),
                            ),
                        }
                    }
                    let assessed = crate::upgrade::assess(
                        conn,
                        &crate::upgrade::risks(&installed_metas, &pkg.doctypes),
                    )
                    .await;
                    let affected: Vec<&crate::upgrade::Assessed> =
                        assessed.iter().filter(|a| a.rows > 0).collect();
                    if !affected.is_empty() && migrations.is_empty() {
                        let list: Vec<&str> = affected.iter().map(|a| a.message.as_str()).collect();
                        return Err(bad(format!(
                            "upgrading {plugin} to {} affects existing data: {}; add migrations/{}.ts with up(ctx) (and down(ctx)) to move it",
                            m.version,
                            list.join("; "),
                            m.version
                        )));
                    }
                    check_approval(m, approve_permissions)?;
                    check_provides(m, &rows)?;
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
                    let trusted = crate::signature::trusted();
                    plan.review.push(pkg.signature.review_line(&trusted));
                    if !migrations.is_empty() {
                        let list: Vec<String> = migrations.iter().map(|v| v.to_string()).collect();
                        plan.review.push(format!(
                            "  Runs data migrations {}; rolling back runs their down() in reverse",
                            list.join(", ")
                        ));
                    }
                    // What the reviewer approves about the site's data;
                    // applying refuses if it's different by then.
                    let changes: Vec<&str> = affected.iter().map(|a| a.change.as_str()).collect();
                    plan.review.push(format!(
                        "  {}: {}",
                        loom_core::changeset::plugins::DATA_REVIEW,
                        if changes.is_empty() {
                            "nothing to move".to_string()
                        } else {
                            format!("to move, by its migrations: {}", changes.join("; "))
                        }
                    ));
                    // The tables it locks, so the reviewer can pick a quiet time.
                    let (locked, paused) = crate::upgrade::locks(&installed_metas, &pkg.doctypes);
                    let marker = loom_core::changeset::plugins::LOCKS_REVIEW;
                    if !locked.is_empty() {
                        plan.review.push(format!(
                            "  {marker}, reads and writes to {} wait: their columns change",
                            locked.join(", ")
                        ));
                    }
                    if !paused.is_empty() {
                        plan.review.push(format!(
                            "  {marker}, writes to {} are paused while existing data is checked; reads go on",
                            paused.join(", ")
                        ));
                    }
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
                        "migrations": migrations.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
                        "signature": pkg.signature.describe(&trusted),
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
                            plan.review.push(format!(
                                "  Export it first if you may want it back: Export data on the plugin's page (GET /api/plugins/{plugin}/export)"
                            ));
                            plan.flags
                                .push(format!("{plugin}: its data will be deleted"));
                            plan.delete_doctypes.extend(row.doctypes.iter().cloned());
                        }
                        false => plan.review.push(format!(
                            "Uninstall {}; its DocTypes and data are kept",
                            row.manifest.manifest.title
                        )),
                    }
                    // Deleting the data undoes what the migrations did first.
                    let downs = match delete_data {
                        true => {
                            let sha: String = sqlx::query_scalar(
                                "SELECT package_sha256 FROM \"__plugin_version\" WHERE plugin = $1 AND version = $2",
                            )
                            .bind(plugin)
                            .bind(&row.version)
                            .fetch_one(&mut *conn)
                            .await?;
                            let installed = load_package(conn, &sha).await?;
                            let versions: Vec<String> =
                                installed.migrations.keys().map(|v| v.to_string()).collect();
                            if !versions.is_empty() {
                                plan.review.push(format!(
                                    "  Runs down() of migrations {} first",
                                    versions.join(", ")
                                ));
                            }
                            json!({ "package": sha, "migrations": versions })
                        }
                        false => json!({}),
                    };
                    data.push(json!({
                        "op": "uninstall", "name": plugin, "delete_data": delete_data, "downs": downs,
                    }));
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

    async fn run_tests(
        &self,
        pool: &sqlx::PgPool,
        registry: &DocTypeRegistry,
        ops: &[ChangesetOp],
    ) -> LoomResult<Vec<TestResult>> {
        let mut site_doctypes = Vec::new();
        for name in registry.all_doctypes().await {
            if let Ok(meta) = registry.get_meta(&name).await {
                site_doctypes.push(meta);
            }
        }
        // What can provide services in the test site: the other plugins in
        // this changeset, then the installed ones.
        let mut candidates: Vec<Package> = Vec::new();
        let mut conn = pool.acquire().await?;
        for op in ops {
            if let ChangesetOp::InstallPlugin { package, .. }
            | ChangesetOp::UpgradePlugin { package, .. } = op
            {
                candidates.push(load_package(&mut conn, package).await?);
            }
        }
        for pkg in installed_packages(&mut conn).await? {
            if !candidates
                .iter()
                .any(|c| c.manifest.name() == pkg.manifest.name())
            {
                candidates.push(pkg);
            }
        }
        drop(conn);

        let mut results = Vec::new();
        let fail = |script: &str, name: &str, message: String| TestResult {
            script: script.into(),
            name: name.into(),
            passed: false,
            message,
        };
        for op in ops {
            let sha = match op {
                ChangesetOp::InstallPlugin { package, .. }
                | ChangesetOp::UpgradePlugin { package, .. } => package,
                _ => continue,
            };
            let mut conn = pool.acquire().await?;
            let pkg = load_package(&mut conn, sha).await?;
            drop(conn);
            let name = pkg.manifest.name().to_string();
            let Some(suite) = test_suite(&pkg, &candidates, &site_doctypes) else {
                results.push(fail(&name, "tests", "the package has no tests (dist/tests.js); `loom plugin pack` builds them from tests/".into()));
                continue;
            };
            let report = crate::harness::run(pool, suite)
                .await
                .map_err(LoomError::Internal)?;
            match (&report.error, report.tests.is_empty()) {
                (Some(error), _) => results.push(fail(&name, "load", error.clone())),
                (None, true) => {
                    results.push(fail(&name, "tests", "the test bundle has no tests".into()))
                }
                _ => {}
            }
            if !report.not_covered.is_empty() {
                // Not a failure in P1; Plugin Studio will require coverage.
                tracing::info!(plugin = %name, "registrations no test ran: {}", report.not_covered.join(", "));
            }
            for t in report.tests {
                results.push(TestResult {
                    script: name.clone(),
                    name: t.name,
                    passed: t.passed,
                    message: t
                        .message
                        .unwrap_or_else(|| format!("passed in {} ms", t.duration_ms)),
                });
            }
        }
        Ok(results)
    }

    async fn reserved(
        &self,
        conn: &mut PgConnection,
    ) -> LoomResult<Vec<(String, String, Vec<String>)>> {
        Ok(reserved_of(installed(conn).await?.values()))
    }

    async fn prepare(
        &self,
        conn: &mut PgConnection,
        plan: &PluginPlan,
        ctx: &loom_core::context::RequestContext,
    ) -> LoomResult<()> {
        for op in plan.data.as_array().into_iter().flatten() {
            if op["op"] == "uninstall" {
                run_migrations(conn, ctx, &op["downs"], crate::migrate::Direction::Down).await?;
            }
        }
        Ok(())
    }

    async fn apply(
        &self,
        conn: &mut PgConnection,
        plan: &PluginPlan,
        ctx: &loom_core::context::RequestContext,
    ) -> LoomResult<Value> {
        let mut undo = Vec::new();
        for op in plan.data.as_array().into_iter().flatten() {
            let name = op["name"].as_str().unwrap_or_default();
            let before: Option<Value> =
                sqlx::query_scalar("SELECT to_jsonb(p) FROM \"__plugin\" p WHERE name = $1")
                    .bind(name)
                    .fetch_optional(&mut *conn)
                    .await?;
            undo.push(json!({
                "name": name,
                "before": before,
                "package": op["package"],
                "migrations": op["migrations"],
            }));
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
                         SET version = EXCLUDED.version, approved_permissions = EXCLUDED.approved_permissions, modified = NOW(), \
                         trusted = FALSE",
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
        // After the schema change, which the engine made first.
        for op in plan.data.as_array().into_iter().flatten() {
            run_migrations(conn, ctx, op, crate::migrate::Direction::Up).await?;
        }
        notify(conn).await?;
        Ok(Value::Array(undo))
    }

    async fn rollback(
        &self,
        conn: &mut PgConnection,
        undo: &Value,
        ctx: &loom_core::context::RequestContext,
    ) -> LoomResult<()> {
        for entry in undo.as_array().into_iter().flatten().rev() {
            run_migrations(conn, ctx, entry, crate::migrate::Direction::Down).await?;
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

/// Run the migrations an upgrade op (or its undo entry) lists, from its
/// package: `up`s in order, or `down`s in reverse.
async fn run_migrations(
    conn: &mut PgConnection,
    ctx: &loom_core::context::RequestContext,
    op: &Value,
    direction: crate::migrate::Direction,
) -> LoomResult<()> {
    let mut versions: Vec<semver::Version> = op["migrations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str()?.parse().ok())
        .collect();
    let Some(sha) = op["package"].as_str().filter(|_| !versions.is_empty()) else {
        return Ok(());
    };
    if direction == crate::migrate::Direction::Down {
        versions.reverse();
    }
    let pkg = load_package(conn, sha).await?;
    for v in &versions {
        crate::migrate::run(conn, ctx, &pkg, v, direction)
            .await
            .map_err(LoomError::Validation)?;
    }
    Ok(())
}

/// A drafted install (or upgrade) of a package.
#[derive(Debug, Clone)]
pub struct DraftedInstall {
    pub changeset: String,
    pub title: String,
    /// The installed version it upgrades, if any.
    pub upgrades: Option<String>,
    /// What the changeset's review shows.
    pub diff: String,
}

/// Store `bytes` and draft the changeset that installs the package, or
/// upgrades to it when another version is installed: what `loom plugin
/// install` and the desk's Install do. Approving the changeset approves
/// exactly the permissions its manifest asks for. A package that already
/// has a changeset waiting gets that one back instead of a second.
pub async fn draft_install(
    pool: &sqlx::PgPool,
    ctx: &loom_core::RequestContext,
    bytes: &[u8],
) -> LoomResult<DraftedInstall> {
    let pkg = package::read(bytes)
        .map_err(|e| LoomError::Validation(format!("the package is invalid: {}", e.join("; "))))?;
    let sha = package::store(pool, bytes).await?;
    let mut conn = pool.acquire().await?;
    let conn = &mut *conn;
    let m = &pkg.manifest;
    let installed: Option<String> =
        sqlx::query_scalar("SELECT version FROM \"__plugin\" WHERE name = $1")
            .bind(m.name())
            .fetch_optional(&mut *conn)
            .await?;
    if let Some(name) = pending_install(conn, &sha).await? {
        let cs = loom_core::changeset::load(conn, ctx, &name).await?;
        return Ok(DraftedInstall {
            changeset: name,
            title: cs.title,
            upgrades: installed,
            diff: cs.diff,
        });
    }
    let approve: Vec<String> = m.permissions.iter().map(|p| p.to_string()).collect();
    let (title, op) = match &installed {
        Some(from) => (
            format!("Upgrade {} from {from} to {}", m.manifest.title, m.version),
            ChangesetOp::UpgradePlugin {
                plugin: m.name().into(),
                package: sha,
                approve_permissions: approve,
            },
        ),
        None => (
            format!("Install {} {}", m.manifest.title, m.version),
            ChangesetOp::InstallPlugin {
                package: sha,
                approve_permissions: approve,
            },
        ),
    };
    let cs = loom_core::changeset::create(conn, ctx, &title, None).await?;
    let (cs, preview) = loom_core::changeset::set_operations(conn, ctx, &cs.name, vec![op]).await?;
    Ok(DraftedInstall {
        changeset: cs.name,
        title,
        upgrades: installed,
        diff: preview.diff,
    })
}

/// The Draft or Approved changeset that installs or upgrades to the
/// package `sha256`, if there is one.
pub async fn pending_install(conn: &mut PgConnection, sha256: &str) -> LoomResult<Option<String>> {
    let table = loom_core::ident::quote_ident(&loom_core::doctype::meta::doctype_table_name(
        loom_core::changeset::CHANGESET,
    ));
    let names: Vec<(String, Value)> = sqlx::query_as(&format!(
        "SELECT id, operations::jsonb FROM {table} WHERE status IN ('Draft', 'Approved') ORDER BY creation DESC"
    ))
    .fetch_all(&mut *conn)
    .await?;
    Ok(names.into_iter().find_map(|(name, ops)| {
        ops.as_array()?
            .iter()
            .any(|op| {
                matches!(op["op"].as_str(), Some("install_plugin" | "upgrade_plugin"))
                    && op["package"] == sha256
            })
            .then_some(name)
    }))
}

/// The installed plugins' packages, at their current versions.
pub async fn installed_packages(conn: &mut PgConnection) -> LoomResult<Vec<Package>> {
    let installed: Vec<String> = sqlx::query_scalar(
        "SELECT v.package_sha256 FROM \"__plugin\" p \
         JOIN \"__plugin_version\" v ON v.plugin = p.name AND v.version = p.version ORDER BY p.name",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Vec::new();
    for sha in installed {
        if let Ok(pkg) = load_package(conn, &sha).await {
            out.push(pkg);
        }
    }
    Ok(out)
}

/// What the harness runs for `pkg`: its test bundle, with the site's
/// DocTypes and the `candidates` it needs as providers. `None` when the
/// package has no tests.
pub fn test_suite(
    pkg: &Package,
    candidates: &[Package],
    site_doctypes: &[Meta],
) -> Option<crate::harness::Suite> {
    let tests = pkg.files.get("dist/tests.js")?;
    let providers = providers_for(pkg, candidates);
    // The plugin's own DocTypes (an upgrade's new ones) replace the site's.
    let site = site_doctypes
        .iter()
        .filter(|m| !pkg.doctype_names().contains(&m.name))
        .filter(|m| {
            !providers
                .iter()
                .any(|p| p.doctypes.iter().any(|d| d.name == m.name))
        })
        .cloned()
        .collect();
    Some(crate::harness::Suite {
        manifest: pkg.manifest.clone(),
        server_js: pkg.server_js.clone(),
        tests_js: String::from_utf8_lossy(tests).into_owned(),
        doctypes: pkg.doctypes.clone(),
        site_doctypes: site,
        providers,
    })
}

/// The candidates `pkg` needs, transitively, providers before the plugins
/// that need them.
fn providers_for(pkg: &Package, candidates: &[Package]) -> Vec<crate::harness::Provider> {
    let mut chosen: Vec<&Package> = Vec::new();
    let mut needed: Vec<crate::manifest::ServiceReq> = pkg
        .manifest
        .requires
        .iter()
        .filter(|r| !r.is_core())
        .cloned()
        .collect();
    while let Some(req) = needed.pop() {
        let Some(found) = candidates.iter().find(|c| {
            c.manifest.name() != pkg.manifest.name()
                && c.manifest.provides.iter().any(|(k, v)| req.matches(k, v))
        }) else {
            continue;
        };
        if chosen
            .iter()
            .any(|c| c.manifest.name() == found.manifest.name())
        {
            continue;
        }
        chosen.push(found);
        needed.extend(
            found
                .manifest
                .requires
                .iter()
                .filter(|r| !r.is_core())
                .cloned(),
        );
    }
    chosen
        .into_iter()
        .rev()
        .map(|c| crate::harness::Provider {
            manifest: c.manifest.clone(),
            server_js: c.server_js.clone(),
            doctypes: c.doctypes.clone(),
        })
        .collect()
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
