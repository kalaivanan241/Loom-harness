//! Proposing a session's plugin: built and tested again, every registration
//! covered, a week's dry run, then a changeset (install or upgrade) whose
//! preview carries the permission diff and whose own test run is attached.
//! The administrator reviews and approves it like any other changeset.

use serde_json::{json, Value};

use loom_core::changeset::{self, ChangesetOp};
use loom_core::context::RequestContext;

use super::{audit, internal, Studio, StudioError};

impl Studio {
    /// Propose session `id`'s plugin as a changeset, for `ctx` (a System
    /// Manager) to review. Refused unless the build passes, the tests pass
    /// and every registration is covered. A draft already proposed from
    /// this session is replaced.
    pub async fn propose(
        &self,
        ctx: &RequestContext,
        id: &str,
        title: Option<&str>,
    ) -> Result<Value, StudioError> {
        let user = ctx.user.as_str();
        let built = self.build(id, user).await?;
        if built["ok"] != true {
            return Err(StudioError::Refused(format!(
                "the build fails; fix it first: {}",
                built["errors"]
            )));
        }
        let tests = self.run_tests(id, user).await?;
        if let Some(error) = &tests.error {
            return Err(StudioError::Refused(format!(
                "the tests didn't run: {error}"
            )));
        }
        if tests.tests.is_empty() {
            return Err(StudioError::Refused("the plugin has no tests".into()));
        }
        let failed: Vec<&str> = tests
            .tests
            .iter()
            .filter(|t| !t.passed)
            .map(|t| t.name.as_str())
            .collect();
        if !failed.is_empty() {
            return Err(StudioError::Refused(format!(
                "tests fail: {}",
                failed.join("; ")
            )));
        }
        if !tests.not_covered.is_empty() {
            return Err(StudioError::Refused(format!(
                "no test covers: {}; add tests for them",
                tests.not_covered.join(", ")
            )));
        }

        let session = self.session(id, user).await?;
        let pkg = session.package().await?;
        self.check_upgrade(&pkg).await?;
        let bytes = crate::package::write(
            &session
                .last_build
                .lock()
                .await
                .clone()
                .map(|b| b.files)
                .unwrap_or_default(),
        );
        drop(session);
        let real_sample: bool =
            sqlx::query_scalar("SELECT real_sample FROM \"__studio_session\" WHERE id = $1")
                .bind(id)
                .fetch_one(&self.site)
                .await
                .map_err(internal)?;
        let dry_run = self.dry_run(&pkg, real_sample).await;

        let m = &pkg.manifest;
        let sha = crate::package::store(&self.site, &bytes)
            .await
            .map_err(internal)?;
        let installed: Option<String> =
            sqlx::query_scalar("SELECT version FROM \"__plugin\" WHERE name = $1")
                .bind(m.name())
                .fetch_optional(&self.site)
                .await
                .map_err(internal)?;
        let approve: Vec<String> = m.permissions.iter().map(|p| p.to_string()).collect();
        let (default_title, op) = match &installed {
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
        let title = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(String::from)
            .unwrap_or(default_title);

        let refused = |e: loom_core::error::LoomError| StudioError::Refused(e.to_string());
        let ai: Option<String> =
            sqlx::query_scalar("SELECT ai_session FROM \"__studio_session\" WHERE id = $1")
                .bind(id)
                .fetch_one(&self.site)
                .await
                .map_err(internal)?;
        let mut conn = self.site.acquire().await.map_err(internal)?;
        let draft: Option<String> = sqlx::query_scalar(
            "SELECT p.changeset FROM \"__studio_proposal\" p JOIN \"changeset\" c ON c.id = p.changeset \
             WHERE p.session_id = $1 AND c.status = 'Draft' ORDER BY p.created DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(internal)?;
        let name = match draft {
            Some(name) => {
                changeset::set_title(&mut conn, ctx, &name, &title)
                    .await
                    .map_err(refused)?;
                name
            }
            None => {
                changeset::create(&mut conn, ctx, &title, ai.as_deref())
                    .await
                    .map_err(refused)?
                    .name
            }
        };
        let (_, preview) = changeset::set_operations(&mut conn, ctx, &name, vec![op])
            .await
            .map_err(refused)?;
        let (cs, results) = changeset::run_tests(
            &mut conn,
            ctx,
            &name,
            loom_core::script::ScriptLimits::default(),
        )
        .await
        .map_err(refused)?;
        sqlx::query(
            "INSERT INTO \"__studio_proposal\" (changeset, session_id, plugin, version, test_report, dry_run) \
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (changeset) DO UPDATE SET \
             version = EXCLUDED.version, test_report = EXCLUDED.test_report, dry_run = EXCLUDED.dry_run, created = NOW()",
        )
        .bind(&name)
        .bind(id)
        .bind(m.name())
        .bind(m.version.to_string())
        .bind(json!(tests))
        .bind(json!(dry_run))
        .execute(&mut *conn)
        .await
        .map_err(internal)?;
        drop(conn);
        audit(
            &self.site,
            id,
            user,
            "propose",
            json!({ "changeset": name, "plugin": m.name(), "version": m.version.to_string(), "upgrade": installed.is_some() }),
        )
        .await;
        Ok(json!({
            "changeset": name,
            "title": cs.title,
            "diff": preview.diff,
            "flags": preview.flags,
            "tests_passed": cs.tests_passed,
            "tests": results.len(),
            "covered": tests.covered,
            "dry_run": dry_run,
        }))
    }

    /// A new version of an installed plugin must be a later version, and
    /// DocType changes that touch existing data (a field removed or given
    /// another type) need a migration for it. Adding fields or DocTypes
    /// doesn't: the schema change does that.
    async fn check_upgrade(&self, pkg: &crate::package::Package) -> Result<(), StudioError> {
        let mut conn = self.site.acquire().await.map_err(internal)?;
        let installed = crate::changeset_ops::installed_packages(&mut conn)
            .await
            .map_err(internal)?;
        let Some(old) = installed
            .iter()
            .find(|p| p.manifest.name() == pkg.manifest.name())
        else {
            return Ok(());
        };
        let (from, to) = (&old.manifest.version, &pkg.manifest.version);
        if to <= from {
            return Err(StudioError::Refused(format!(
                "{} {from} is installed: set a later version in plugin.json (e.g. {}.{}.{})",
                pkg.manifest.name(),
                from.major,
                from.minor,
                from.patch + 1
            )));
        }
        let mut touched = Vec::new();
        for was in &old.doctypes {
            let now = pkg.doctypes.iter().find(|d| d.name == was.name);
            for f in was.fields.iter().filter(|f| f.fieldtype.has_column()) {
                match now.and_then(|d| d.fields.iter().find(|n| n.fieldname == f.fieldname)) {
                    None => touched.push(format!("{}.{} is removed", was.name, f.fieldname)),
                    Some(n) if n.fieldtype != f.fieldtype => touched.push(format!(
                        "{}.{} changes from {:?} to {:?}",
                        was.name, f.fieldname, f.fieldtype, n.fieldtype
                    )),
                    Some(_) => {}
                }
            }
        }
        if !touched.is_empty() && crate::migrate::between(pkg, from).is_empty() {
            return Err(StudioError::Refused(format!(
                "these changes affect existing data: {}; add migrations/{to}.ts with up(ctx) (and down(ctx)) to move it",
                touched.join("; ")
            )));
        }
        Ok(())
    }

    /// What proposal `changeset` was proven with, if Studio proposed it.
    pub async fn proposal(&self, changeset: &str) -> Result<Option<Value>, StudioError> {
        sqlx::query_scalar(
            "SELECT jsonb_build_object('changeset', changeset, 'session', session_id, 'plugin', plugin, \
             'version', version, 'test_report', test_report, 'dry_run', dry_run, 'created', created) \
             FROM \"__studio_proposal\" WHERE changeset = $1",
        )
        .bind(changeset)
        .fetch_optional(&self.site)
        .await
        .map_err(internal)
    }
}
