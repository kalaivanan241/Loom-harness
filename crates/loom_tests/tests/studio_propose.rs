//! Proposing a Studio plugin: refused until it's tested and covered, then a
//! changeset with the permission diff, its own test run and a week's dry
//! run, which installs the plugin when approved.

use std::path::Path;
use std::sync::Arc;

use loom_core::changeset::{self, ChangesetOp, Status};
use loom_core::doctype::meta::Meta;
use loom_core::script::ScriptLimits;
use loom_plugin::manager::{ManagerConfig, PluginManager};
use loom_plugin::studio::{workspace, OpenOptions, Studio, StudioConfig};
use loom_plugin::{HostConfig, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

fn metas() -> Vec<Meta> {
    let m = |v: Value| -> Meta { serde_json::from_value(v).unwrap() };
    let perms = json!([{ "role": "System Manager", "read": true, "write": true, "create": true }]);
    vec![
        Meta::doctype_meta(),
        changeset::changeset_meta(),
        m(json!({
            "name": "PR Customer", "module": "Test", "naming_rule": "hash",
            "fields": [
                { "fieldname": "customer_name", "fieldtype": "Data", "reqd": true },
                { "fieldname": "email", "fieldtype": "Data", "reqd": true }
            ],
            "permissions": perms
        })),
        m(json!({
            "name": "PR Invoice", "module": "Test", "naming_rule": "hash",
            "fields": [
                { "fieldname": "customer", "fieldtype": "Link", "options": "PR Customer", "reqd": true },
                { "fieldname": "amount", "fieldtype": "Currency" },
                { "fieldname": "due_date", "fieldtype": "Date", "reqd": true },
                { "fieldname": "status", "fieldtype": "Select", "options": "Unpaid\nPaid" }
            ],
            "permissions": perms
        })),
    ]
}

const MANIFEST: &str = r#"{
  "name": "overdue", "version": "0.1.0", "title": "Overdue reminders", "loom_api": "^1", "namespace": "overdue",
  "description": "Emails customers about overdue invoices every morning.",
  "requires": ["docs@1", "hooks@1", "scheduler@1", "email@1", "date@1"],
  "permissions": ["doc:read:*", "doc:write:*", "doc:read:PR Invoice", "doc:write:PR Invoice", "doc:read:PR Customer", "email:send"]
}"#;

/// The plugin's own DocType: a reminder sent.
const REMINDER: &str = r#"{
  "name": "OVERDUE Reminder", "module": "Overdue reminders", "naming_rule": "hash",
  "fields": [
    { "fieldname": "invoice", "fieldtype": "Data", "reqd": true },
    { "fieldname": "sent_on", "fieldtype": "Date" }
  ],
  "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true, "delete": true }]
}"#;

const SERVER: &str = r#"import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.hooks.on("PR Invoice", "before_save", (doc) => (doc.status ? undefined : { status: "Unpaid" }));
    ctx.scheduler.daily("remind", "09:00", async () => {
      const today = ctx.date.today();
      const unpaid = await ctx.docs.list("PR Invoice", { filters: { status: "Unpaid" }, fields: ["id", "customer", "due_date"] });
      for (const inv of unpaid.filter((i) => String(i.due_date) < today)) {
        const customer = await ctx.docs.get("PR Customer", String(inv.customer));
        if (!customer) continue;
        await ctx.email.send({ to: String(customer.email), subject: `Invoice ${inv.id} is overdue`, text: "Please pay it." });
        await ctx.docs.insert({ doctype: "OVERDUE Reminder", invoice: String(inv.id), sent_on: today });
      }
    });
  },
});
"#;

const HOOK_TEST: &str = r#"import { expect, it } from "@loom/plugin-test";
it("marks new invoices unpaid", async (t) => {
  const c = await t.insert({ doctype: "PR Customer", customer_name: "Ann", email: "ann@example.com" });
  const inv = await t.insert({ doctype: "PR Invoice", customer: c.id, due_date: "2020-01-01" });
  expect(inv.status).toBe("Unpaid");
});
"#;

const SCHEDULE_TEST: &str = r#"import { expect, it } from "@loom/plugin-test";
it("emails about overdue invoices each morning", async (t) => {
  const c = await t.insert({ doctype: "PR Customer", customer_name: "Ann", email: "ann@example.com" });
  await t.insert({ doctype: "PR Invoice", customer: c.id, due_date: "2020-01-01" });
  await t.advance("1d");
  const emails = await t.emails();
  expect(emails.length).toBe(1);
  expect(emails[0].to).toEqual(["ann@example.com"]);
});
"#;

#[tokio::test]
async fn a_tested_covered_plugin_is_proposed_with_its_reports_and_installs_when_approved() {
    skip_without_db!();
    if !Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/plugin-builder/node_modules/esbuild")
        .exists()
    {
        eprintln!("Skipping: run npm ci in packages/plugin-builder");
        return;
    }
    loom_plugin::register_changeset_ops();
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let studio = Studio::new(
        db.pool.clone(),
        registry.clone(),
        StudioConfig {
            sample_rows: 6,
            ..StudioConfig::default()
        },
    );
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    for (path, content) in [
        ("plugin.json", MANIFEST),
        ("doctypes/overdue_reminder.json", REMINDER),
        ("src/server.ts", SERVER),
        ("tests/hook.test.ts", HOOK_TEST),
    ] {
        workspace::write(&db.pool, &id, "Administrator", path, content)
            .await
            .unwrap();
    }

    // The schedule has no test yet: refused, saying what's missing.
    let err = studio.propose(&admin, &id, None).await.unwrap_err();
    assert!(
        err.to_string().contains("no test covers: schedule remind"),
        "{err}"
    );
    // A failing test is refused too.
    workspace::write(
        &db.pool,
        &id,
        "Administrator",
        "tests/remind.test.ts",
        &SCHEDULE_TEST.replace("toBe(1)", "toBe(2)"),
    )
    .await
    .unwrap();
    let err = studio.propose(&admin, &id, None).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("tests fail: emails about overdue invoices each morning"),
        "{err}"
    );

    workspace::write(
        &db.pool,
        &id,
        "Administrator",
        "tests/remind.test.ts",
        SCHEDULE_TEST,
    )
    .await
    .unwrap();
    let out = studio.propose(&admin, &id, None).await.unwrap();
    let name = out["changeset"].as_str().unwrap().to_string();
    assert_eq!(out["title"], "Install Overdue reminders 0.1.0");
    assert_eq!(out["tests_passed"], true, "{out}");
    let diff = out["diff"].as_str().unwrap();
    for p in ["doc:read:PR Invoice", "doc:write:PR Invoice", "email:send"] {
        assert!(diff.contains(p), "the diff names {p}: {diff}");
    }

    // The dry run: a week, every hooked sample invoice saved again, and an
    // email a morning for each overdue one.
    let dry = &out["dry_run"];
    assert_eq!(dry["error"], Value::Null, "{dry}");
    assert_eq!(dry["days"], 7);
    assert_eq!(dry["covered_percent"], 100);
    assert_eq!(dry["stopped"], Value::Null);
    assert_eq!(dry["jobs_per_day"].as_array().unwrap().len(), 7);
    assert_eq!(dry["resaved"]["PR Invoice"], 6, "{dry}");
    assert!(dry["emails"].as_u64().unwrap() >= 7, "{dry}");
    assert_eq!(
        dry["emails"].as_u64().unwrap() % 7,
        0,
        "the same reminders each day: {dry}"
    );
    assert!(dry["email_examples"][0]["subject"]
        .as_str()
        .unwrap()
        .ends_with("is overdue"));
    assert!(
        dry["email_examples"][0]["to"][0]
            .as_str()
            .unwrap()
            .ends_with("@example.com"),
        "{dry}"
    );
    // A reminder recorded for each email, and nothing else touched (the
    // re-saved invoices already have a status, so their hook changes nothing).
    assert_eq!(
        dry["created"],
        json!({ "OVERDUE Reminder": dry["emails"] }),
        "{dry}"
    );
    assert_eq!(dry["changed"], json!({}), "{dry}");
    let summary = dry["summary"].as_str().unwrap();
    assert!(
        summary.starts_with(&format!("{} emails, 0 notifications", dry["emails"])),
        "{summary}"
    );
    assert!(
        summary.ends_with("0 HTTP calls, 0 failed jobs"),
        "{summary}"
    );
    assert_eq!(dry["failed_jobs"], json!([]));
    assert_eq!(dry["http_requests"], 0);
    assert!(dry["usage"]["invocations"].as_u64().unwrap() >= 7);
    // Nothing of the dry run's sandbox is left.
    let left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_namespace WHERE nspname LIKE 'loom_studio_dry%'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);

    // The proposal is kept beside the changeset; proposing again replaces it.
    let kept = studio.proposal(&name).await.unwrap().unwrap();
    assert_eq!(kept["plugin"], "overdue");
    assert_eq!(kept["dry_run"], *dry);
    assert_eq!(kept["test_report"]["not_covered"], json!([]));
    let again = studio
        .propose(&admin, &id, Some("Overdue reminders"))
        .await
        .unwrap();
    assert_eq!(again["changeset"], name.as_str());

    // Approved and applied, it's installed, active and registered; disabled,
    // nothing of it stays registered.
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let mut conn = db.pool.acquire().await.unwrap();
    let cs = changeset::load(&mut conn, &admin, &name).await.unwrap();
    assert_eq!(cs.title, "Overdue reminders");
    assert!(cs.tests_passed);
    assert!(matches!(
        cs.operations[..],
        [ChangesetOp::InstallPlugin { .. }]
    ));
    changeset::approve(&mut conn, &admin, &name).await.unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    let (cs, _) = changeset::apply(&mut tx, &admin, &name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(cs.status, Status::Applied);
    plugins.sync().await.unwrap();
    let active = plugins
        .active("overdue")
        .await
        .expect("installed and active");
    let regs: Vec<String> = active
        .registrations
        .iter()
        .map(|r| format!("{}:{}", r.kind.as_str(), r.key))
        .collect();
    assert_eq!(regs, ["hook:PR Invoice:before_save", "schedule:remind"]);
    assert!(plugins
        .registry()
        .schedules()
        .iter()
        .any(|s| s.handler.plugin.name() == "overdue"));

    // A new version, from the installed one's sources: it must be later, and
    // a change that loses data needs a migration (there's a reminder to lose).
    let reminders =
        loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("OVERDUE Reminder"));
    sqlx::query(&format!(
        "INSERT INTO {reminders} (id, invoice, sent_on) VALUES ('r1', 'INV-1', '2026-01-01')"
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    let up = studio
        .open(
            "Administrator",
            OpenOptions {
                plugin: Some("overdue".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let err = studio.propose(&admin, &up, None).await.unwrap_err();
    assert!(
        err.to_string().contains(
            "overdue 0.1.0 is installed: set a later version in plugin.json (e.g. 0.1.1)"
        ),
        "{err}"
    );
    let w = |path: &'static str, content: String| {
        let (pool, up) = (db.pool.clone(), up.clone());
        async move {
            workspace::write(&pool, &up, "Administrator", path, &content)
                .await
                .unwrap()
        }
    };
    w("plugin.json", MANIFEST.replace("0.1.0", "0.2.0")).await;
    w(
        "doctypes/overdue_reminder.json",
        REMINDER.replace(
            ",\n    { \"fieldname\": \"sent_on\", \"fieldtype\": \"Date\" }",
            "",
        ),
    )
    .await;
    w("src/server.ts", SERVER.replace(", sent_on: today", "")).await;
    // Before proposing, Studio says so, from the real site's row counts
    // (never its data); the build reports the same.
    let check = studio
        .upgrade_check(&up, "Administrator")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(check["from"], "0.1.0");
    assert_eq!(
        check["changes"],
        json!([{ "change": "OVERDUE Reminder.sent_on is removed", "rows_here": 1 }])
    );
    assert_eq!(check["needs_migration_here"], true);
    assert_eq!(
        check["warnings"][0],
        "needs migrations/0.2.0.ts here: OVERDUE Reminder.sent_on is removed"
    );
    assert!(!check.to_string().contains("INV-1"), "no data: {check}");
    let built = studio.build(&up, "Administrator").await.unwrap();
    assert_eq!(built["upgrade"], check, "{built}");
    // With no rows here, it still warns: a site with data would need one.
    sqlx::query(&format!("DELETE FROM {reminders}"))
        .execute(&db.pool)
        .await
        .unwrap();
    let check = studio
        .upgrade_check(&up, "Administrator")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(check["needs_migration_here"], false);
    assert_eq!(
        check["warnings"][0],
        "OVERDUE Reminder.sent_on is removed: no rows here, but a site with data in it would need migrations/0.2.0.ts"
    );
    sqlx::query(&format!(
        "INSERT INTO {reminders} (id, invoice, sent_on) VALUES ('r1', 'INV-1', '2026-01-01')"
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    let err = studio.propose(&admin, &up, None).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("OVERDUE Reminder.sent_on is removed; add migrations/0.2.0.ts"),
        "{err}"
    );
    w(
        "migrations/0.2.0.ts",
        "export async function up() {}\n".into(),
    )
    .await;
    let check = studio
        .upgrade_check(&up, "Administrator")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(check["migrations"], json!(["0.2.0"]));
    assert_eq!(check["warnings"], json!([]));
    let upgrade = studio.propose(&admin, &up, None).await.unwrap();
    assert_eq!(
        upgrade["title"], "Upgrade Overdue reminders from 0.1.0 to 0.2.0",
        "{upgrade}"
    );
    let cs = changeset::load(&mut conn, &admin, upgrade["changeset"].as_str().unwrap())
        .await
        .unwrap();
    assert!(matches!(
        cs.operations[..],
        [ChangesetOp::UpgradePlugin { .. }]
    ));
    studio.close(&up, "Administrator").await.unwrap();

    let cs = changeset::create(&mut conn, &admin, "Disable overdue", None)
        .await
        .unwrap();
    changeset::set_operations(
        &mut conn,
        &admin,
        &cs.name,
        vec![ChangesetOp::SetPluginState {
            plugin: "overdue".into(),
            enabled: false,
        }],
    )
    .await
    .unwrap();
    changeset::run_tests(&mut conn, &admin, &cs.name, ScriptLimits::default())
        .await
        .unwrap();
    changeset::approve(&mut conn, &admin, &cs.name)
        .await
        .unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    changeset::apply(&mut tx, &admin, &cs.name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    plugins.sync().await.unwrap();
    assert!(plugins.active("overdue").await.is_none());
    assert!(plugins
        .registry()
        .schedules()
        .iter()
        .all(|s| s.handler.plugin.name() != "overdue"));
    assert_eq!(plugins.registry().entries_for("overdue"), []);
    assert!(plugins
        .registry()
        .hooks("PR Invoice", "before_save")
        .is_empty());
    studio.close(&id, "Administrator").await.unwrap();
}
