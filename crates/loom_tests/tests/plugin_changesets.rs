//! Installing, upgrading, enabling, disabling and uninstalling plugins
//! through changesets, and every process syncing from what they store.

use std::collections::BTreeMap;
use std::sync::Arc;

use loom_core::changeset::{self, ChangesetOp, Status};
use loom_core::doctype::meta::{DocFieldMeta, FieldType, Meta};
use loom_core::doctype::{controller, DocTypeRegistry, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache, ScriptLimits};
use loom_core::RequestContext;
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::manager::{Change, ManagerConfig, PluginManager};
use loom_plugin::{package, HostConfig, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

const SERVER: &str = r#"
export default {
  setup(ctx) {
    ctx.hooks.on("WA Message", "before_save", (doc) => ({ body: doc.body + " ✓" }));
    ctx.api.post("/hook", () => ({ status: 204 }), { auth: "public" });
  },
};
"#;

fn package(version: &str, extra_field: bool, permissions: &[&str]) -> Vec<u8> {
    let manifest = json!({
        "name": "wa", "version": version, "title": "WhatsApp", "loom_api": "^1", "namespace": "wa",
        "requires": ["hooks@1", "api@1"],
        "permissions": permissions,
    });
    let mut fields = vec![json!({ "fieldname": "body", "fieldtype": "Data" })];
    if extra_field {
        fields.push(json!({ "fieldname": "priority", "fieldtype": "Data" }));
    }
    let doctype = json!({
        "name": "WA Message", "module": "WhatsApp", "naming_rule": "hash", "fields": fields,
        "permissions": [{ "role": "Administrator", "read": true, "write": true, "create": true, "delete": true }],
    });
    package::write(&BTreeMap::from([
        ("plugin.json".to_string(), manifest.to_string().into_bytes()),
        ("dist/server.js".to_string(), SERVER.as_bytes().to_vec()),
        ("dist/tests.js".to_string(), TESTS.as_bytes().to_vec()),
        (
            "doctypes/wa_message.json".to_string(),
            doctype.to_string().into_bytes(),
        ),
    ]))
}

/// A test bundle: the hook runs on a saved message.
const TESTS: &str = r#"
import { expect, it } from "@loom/plugin-test";
it("marks messages", async (t) => {
  const m = await t.insert({ doctype: "WA Message", body: "hi" });
  expect(m.body).toBe("hi ✓");
});
export { default } from "@loom/plugin-test/runner";
"#;

const LOADS: &str = r#"
import { expect, it } from "@loom/plugin-test";
it("loads", () => expect(1).toBe(1));
export { default } from "@loom/plugin-test/runner";
"#;

const V1_PERMISSIONS: &[&str] = &["doc:read:*", "doc:write:*", "api:public:/hook"];
const V2_PERMISSIONS: &[&str] = &[
    "doc:read:*",
    "doc:write:*",
    "api:public:/hook",
    "http:graph.facebook.com",
];

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

struct Site {
    db: TestDb,
    registry: Arc<DocTypeRegistry>,
    admin: RequestContext,
    plugins: PluginManager,
    hooks: CompositeHookRunner,
}

async fn site(extra: Vec<Meta>) -> Site {
    loom_plugin::register_changeset_ops();
    let mut metas = vec![Meta::doctype_meta(), changeset::changeset_meta()];
    metas.extend(extra);
    let (db, registry) = TestDb::with_doctypes(metas).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let rhai = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    let hooks = CompositeHookRunner::new(Arc::new(rhai), plugins.registry().clone());
    Site {
        db,
        registry,
        admin,
        plugins,
        hooks,
    }
}

impl Site {
    /// Draft a changeset; return its diff, or the error resolving it.
    async fn draft(&self, ops: Vec<ChangesetOp>) -> Result<(String, String), String> {
        let mut conn = self.db.pool.acquire().await.unwrap();
        let cs = changeset::create(&mut conn, &self.admin, "plugin", None)
            .await
            .unwrap();
        changeset::set_operations(&mut conn, &self.admin, &cs.name, ops)
            .await
            .map(|(cs, preview)| (cs.name, preview.diff))
            .map_err(|e| e.to_string())
    }

    /// Run the tests, approve and apply a draft, reload DocTypes, then
    /// sync plugins.
    async fn apply(&self, name: &str, confirm: bool) -> Vec<Change> {
        let mut conn = self.db.pool.acquire().await.unwrap();
        let limits = ScriptLimits::default();
        let (_, results) = changeset::run_tests(&mut conn, &self.admin, name, limits)
            .await
            .unwrap();
        assert!(results.iter().all(|r| r.passed), "{results:?}");
        changeset::approve(&mut conn, &self.admin, name)
            .await
            .unwrap();
        let mut tx = self.db.pool.begin().await.unwrap();
        let (cs, resolved) = changeset::apply(&mut tx, &self.admin, name, confirm, false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(cs.status, Status::Applied);
        changeset::reload(
            &self.db.pool,
            &self.registry,
            &self.hooks,
            &resolved.doctypes,
        )
        .await
        .unwrap();
        self.plugins.sync().await.unwrap()
    }

    async fn rollback(&self, name: &str) -> Vec<Change> {
        let mut tx = self.db.pool.begin().await.unwrap();
        let (_, snap) = changeset::rollback(&mut tx, &self.admin, name, true)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        changeset::reload(&self.db.pool, &self.registry, &self.hooks, &snap.doctypes)
            .await
            .unwrap();
        self.plugins.sync().await.unwrap()
    }

    async fn upload(&self, bytes: &[u8]) -> String {
        package::store(&self.db.pool, bytes).await.unwrap()
    }

    async fn install(&self, sha: &str, permissions: &[&str]) -> String {
        let op = ChangesetOp::InstallPlugin {
            package: sha.into(),
            approve_permissions: strings(permissions),
        };
        let (name, _) = self.draft(vec![op]).await.unwrap();
        self.apply(&name, false).await;
        name
    }

    async fn message(&self, body: &str) -> Value {
        let meta = self.registry.get_meta("WA Message").await.unwrap();
        controller::insert(
            &self.admin,
            &meta,
            &mut json!({ "body": body }),
            &self.hooks,
        )
        .await
        .unwrap()
    }
}

fn state(enabled: bool) -> ChangesetOp {
    ChangesetOp::SetPluginState {
        plugin: "wa".into(),
        enabled,
    }
}

#[tokio::test]
async fn install_disable_and_reenable_through_changesets() {
    skip_without_db!();
    let s = site(vec![]).await;
    let sha = s.upload(&package("1.0.0", false, V1_PERMISSIONS)).await;

    // The reviewer approves the permissions by name.
    let wrong = ChangesetOp::InstallPlugin {
        package: sha.clone(),
        approve_permissions: strings(&["doc:read:*"]),
    };
    let err = s.draft(vec![wrong]).await.unwrap_err();
    assert!(
        err.contains("approve_permissions must list exactly"),
        "{err}"
    );

    let op = ChangesetOp::InstallPlugin {
        package: sha.clone(),
        approve_permissions: strings(V1_PERMISSIONS),
    };
    let (name, diff) = s.draft(vec![op]).await.unwrap();
    for line in [
        "Install WhatsApp 1.0.0 (wa)",
        "Create and change records of its own DocTypes — doc:write:*",
        "⚠ api:public:/hook: anyone can call /api/public/wa/hook without signing in",
        "WA Message",
    ] {
        assert!(diff.contains(line), "missing {line:?} in\n{diff}");
    }
    assert_eq!(
        s.apply(&name, false).await,
        [Change::Activated("wa".into())]
    );
    assert_eq!(s.message("hi").await["body"], "hi ✓");

    let (name, _) = s.draft(vec![state(false)]).await.unwrap();
    let changes = s.apply(&name, false).await;
    assert!(
        matches!(&changes[..], [Change::Deactivated { plugin, reason }] if plugin == "wa" && reason.starts_with("disabled by changeset")),
        "{changes:?}"
    );
    assert_eq!(s.message("off").await["body"], "off");

    // Re-enabling the same version is one light operation that says why it
    // was off.
    let (name, diff) = s.draft(vec![state(true)]).await.unwrap();
    assert!(
        diff.contains("Enable WhatsApp 1.0.0 (wa) with the permissions it has"),
        "{diff}"
    );
    assert!(
        diff.contains("It was disabled: disabled by changeset"),
        "{diff}"
    );
    assert_eq!(
        s.apply(&name, false).await,
        [Change::Activated("wa".into())]
    );
}

#[tokio::test]
async fn an_upgrade_rolls_back_to_the_previous_version() {
    skip_without_db!();
    let s = site(vec![]).await;
    let v1 = s.upload(&package("1.0.0", false, V1_PERMISSIONS)).await;
    s.install(&v1, V1_PERMISSIONS).await;
    s.message("before").await;

    let v2 = s.upload(&package("1.1.0", true, V2_PERMISSIONS)).await;
    let op = ChangesetOp::UpgradePlugin {
        plugin: "wa".into(),
        package: v2,
        approve_permissions: strings(V2_PERMISSIONS),
    };
    let (name, diff) = s.draft(vec![op]).await.unwrap();
    assert!(
        diff.contains("Upgrade WhatsApp from 1.0.0 to 1.1.0"),
        "{diff}"
    );
    assert!(
        diff.contains("+ (new) Send requests to graph.facebook.com"),
        "{diff}"
    );
    // Where data can leave is flagged for every host (security review finding 5).
    assert!(
        diff.contains("⚠ http:graph.facebook.com: can send data to graph.facebook.com"),
        "{diff}"
    );
    let changes = s.apply(&name, false).await;
    assert_eq!(
        changes.last(),
        Some(&Change::Activated("wa".into())),
        "{changes:?}"
    );
    assert_eq!(s.plugins.active("wa").await.unwrap().version(), "1.1.0");
    let meta = s.registry.get_meta("WA Message").await.unwrap();
    assert!(meta.get_field("priority").is_some());

    // One rollback puts 1.0.0 back, and its schema; the data stays.
    let changes = s.rollback(&name).await;
    assert_eq!(
        changes.last(),
        Some(&Change::Activated("wa".into())),
        "{changes:?}"
    );
    assert_eq!(s.plugins.active("wa").await.unwrap().version(), "1.0.0");
    let meta = s.registry.get_meta("WA Message").await.unwrap();
    assert!(meta.get_field("priority").is_none());
    let table =
        loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("WA Message"));
    let kept: Vec<String> = sqlx::query_scalar(&format!("SELECT body FROM {table}"))
        .fetch_all(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(kept, ["before ✓"]);
}

#[tokio::test]
async fn plugin_field_prefixes_are_reserved_and_uninstall_keeps_data_unless_asked() {
    skip_without_db!();
    let s = site(vec![test_doctype("Shop Customer")]).await;
    let v1 = s.upload(&package("1.0.0", false, V1_PERMISSIONS)).await;
    s.install(&v1, V1_PERMISSIONS).await;
    s.message("kept").await;

    let add = |fieldname: &str| ChangesetOp::AddField {
        doctype: "Shop Customer".into(),
        field: DocFieldMeta {
            fieldname: fieldname.into(),
            fieldtype: FieldType::Data,
            ..DocFieldMeta::default()
        },
        after: None,
    };
    let err = s.draft(vec![add("wa_phone")]).await.unwrap_err();
    assert!(err.contains("reserved for the wa plugin"), "{err}");
    assert!(s.draft(vec![add("phone")]).await.is_ok());

    let uninstall = |delete_data| ChangesetOp::UninstallPlugin {
        plugin: "wa".into(),
        delete_data,
    };
    let (_, diff) = s.draft(vec![uninstall(true)]).await.unwrap();
    assert!(diff.contains("delete its data: WA Message"), "{diff}");
    let (name, diff) = s.draft(vec![uninstall(false)]).await.unwrap();
    assert!(diff.contains("its DocTypes and data are kept"), "{diff}");
    s.apply(&name, false).await;
    assert!(s.plugins.status().await.is_empty());
    assert!(s.registry.get_meta("WA Message").await.is_ok());
}

#[tokio::test]
async fn a_cycle_or_a_second_install_is_refused_at_review() {
    skip_without_db!();
    let s = site(vec![]).await;
    let v1 = s.upload(&package("1.0.0", false, V1_PERMISSIONS)).await;
    s.install(&v1, V1_PERMISSIONS).await;
    let again = ChangesetOp::InstallPlugin {
        package: v1,
        approve_permissions: strings(V1_PERMISSIONS),
    };
    let err = s.draft(vec![again]).await.unwrap_err();
    assert!(err.contains("already installed"), "{err}");

    let bare = |name: &str, requires: &str, provides: &str| {
        let manifest = json!({
            "name": name, "version": "1.0.0", "title": name, "loom_api": "^1", "namespace": name,
            "requires": [requires], "provides": [{ "key": provides, "version": "1.0.0" }],
        });
        package::write(&BTreeMap::from([
            ("plugin.json".to_string(), manifest.to_string().into_bytes()),
            (
                "dist/server.js".to_string(),
                b"export default { setup() {} };".to_vec(),
            ),
            ("dist/tests.js".to_string(), LOADS.as_bytes().to_vec()),
        ]))
    };
    let alpha = s.upload(&bare("alpha", "beta.svc@1", "alpha.svc")).await;
    // alpha waits for beta.svc, so its tests can't run; apply it the way
    // developer mode does, unapproved.
    let op = ChangesetOp::InstallPlugin {
        package: alpha,
        approve_permissions: vec![],
    };
    let (name, _) = s.draft(vec![op]).await.unwrap();
    let mut tx = s.db.pool.begin().await.unwrap();
    changeset::apply(&mut tx, &s.admin, &name, false, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let beta = s.upload(&bare("beta", "alpha.svc@1", "beta.svc")).await;
    let op = ChangesetOp::InstallPlugin {
        package: beta,
        approve_permissions: vec![],
    };
    let err = s.draft(vec![op]).await.unwrap_err();
    assert!(err.contains("cycle: alpha → beta → alpha"), "{err}");
}

#[tokio::test]
async fn an_install_needs_its_tests_to_pass_on_the_server() {
    skip_without_db!();
    let s = site(vec![]).await;
    let failing = TESTS.replace("hi ✓", "hi ✗");
    let manifest = json!({
        "name": "wa", "version": "1.0.0", "title": "WhatsApp", "loom_api": "^1", "namespace": "wa",
        "requires": ["hooks@1", "api@1"], "permissions": V1_PERMISSIONS,
    });
    let doctype = json!({ "name": "WA Message", "module": "WhatsApp", "naming_rule": "hash",
        "fields": [{ "fieldname": "body", "fieldtype": "Data" }] });
    let cases = [
        (Some(failing.as_str()), "expected \"hi ✓\" to be \"hi ✗\""),
        (None, "has no tests"),
    ];
    for (tests, expected) in cases {
        let mut files = BTreeMap::from([
            ("plugin.json".to_string(), manifest.to_string().into_bytes()),
            ("dist/server.js".to_string(), SERVER.as_bytes().to_vec()),
            (
                "doctypes/wa_message.json".to_string(),
                doctype.to_string().into_bytes(),
            ),
        ]);
        if let Some(t) = tests {
            files.insert("dist/tests.js".into(), t.as_bytes().to_vec());
        }
        let sha = s.upload(&package::write(&files)).await;
        let op = ChangesetOp::InstallPlugin {
            package: sha,
            approve_permissions: strings(V1_PERMISSIONS),
        };
        let (name, _) = s.draft(vec![op]).await.unwrap();
        let mut conn = s.db.pool.acquire().await.unwrap();
        let err = changeset::approve(&mut conn, &s.admin, &name)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("tests have not passed"), "{err}");
        let (cs, results) =
            changeset::run_tests(&mut conn, &s.admin, &name, ScriptLimits::default())
                .await
                .unwrap();
        assert!(!cs.tests_passed);
        assert!(
            results
                .iter()
                .any(|r| !r.passed && r.message.contains(expected)),
            "{results:?}"
        );
        assert!(changeset::approve(&mut conn, &s.admin, &name)
            .await
            .is_err());
    }
}

/// 1.1.0 adds `length` to WA Message and a migration that fills it; its
/// down() leaves a mark, so the test can see it ran.
const MIGRATION: &str = r#"
async function up(ctx) {
  for (const m of await ctx.docs.list("WA Message", { fields: ["id", "body"], limit: 500 })) {
    await ctx.docs.update("WA Message", m.id, { length: m.body.length });
  }
}
async function down(ctx) { await ctx.kv.set("down-ran", true); }
export default { setup(ctx) { ctx.migration.steps(() => up(ctx), () => down(ctx)); } };
"#;

fn package_v11() -> Vec<u8> {
    let manifest = json!({
        "name": "wa", "version": "1.1.0", "title": "WhatsApp", "loom_api": "^1", "namespace": "wa",
        "requires": ["hooks@1", "api@1", "kv@1", "docs@1"],
        "permissions": V1_PERMISSIONS,
    });
    let doctype = json!({
        "name": "WA Message", "module": "WhatsApp", "naming_rule": "hash",
        "fields": [{ "fieldname": "body", "fieldtype": "Data" }, { "fieldname": "length", "fieldtype": "Int" }],
        "permissions": [{ "role": "Administrator", "read": true, "write": true, "create": true, "delete": true }],
    });
    package::write(&BTreeMap::from([
        ("plugin.json".to_string(), manifest.to_string().into_bytes()),
        ("dist/server.js".to_string(), SERVER.as_bytes().to_vec()),
        ("dist/tests.js".to_string(), TESTS.as_bytes().to_vec()),
        (
            "dist/migrations/1.1.0.js".to_string(),
            MIGRATION.as_bytes().to_vec(),
        ),
        (
            "doctypes/wa_message.json".to_string(),
            doctype.to_string().into_bytes(),
        ),
    ]))
}

#[tokio::test]
async fn an_upgrade_migrates_data_and_rolling_back_loses_none() {
    skip_without_db!();
    let s = site(vec![]).await;
    let v1 = s.upload(&package("1.0.0", false, V1_PERMISSIONS)).await;
    s.install(&v1, V1_PERMISSIONS).await;
    s.message("hi").await;
    s.message("hello").await;
    let table =
        loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("WA Message"));

    let v2 = s.upload(&package_v11()).await;
    let op = ChangesetOp::UpgradePlugin {
        plugin: "wa".into(),
        package: v2,
        approve_permissions: strings(V1_PERMISSIONS),
    };
    let (name, diff) = s.draft(vec![op]).await.unwrap();
    assert!(diff.contains("Runs data migrations 1.1.0"), "{diff}");
    s.apply(&name, false).await;
    assert_eq!(s.plugins.active("wa").await.unwrap().version(), "1.1.0");
    let rows: Vec<(String, i64)> = sqlx::query_as(&format!(
        "SELECT body, length::bigint FROM {table} ORDER BY body"
    ))
    .fetch_all(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(rows, [("hello ✓".to_string(), 7), ("hi ✓".to_string(), 4)]);

    // Rolling back runs down(), drops the column and returns to 1.0.0; every
    // 1.0.0 row and value is still there.
    s.rollback(&name).await;
    assert_eq!(s.plugins.active("wa").await.unwrap().version(), "1.0.0");
    let ran: Value = sqlx::query_scalar(
        "SELECT value FROM \"__plugin_kv\" WHERE plugin = 'wa' AND key = 'down-ran'",
    )
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(ran, json!(true));
    let bodies: Vec<String> =
        sqlx::query_scalar(&format!("SELECT body FROM {table} ORDER BY body"))
            .fetch_all(&s.db.pool)
            .await
            .unwrap();
    assert_eq!(bodies, ["hello ✓", "hi ✓"]);
    assert!(sqlx::query(&format!("SELECT length FROM {table}"))
        .execute(&s.db.pool)
        .await
        .is_err());
    assert!(s
        .registry
        .get_meta("WA Message")
        .await
        .unwrap()
        .get_field("length")
        .is_none());
    // And 1.0.0 works as before.
    assert_eq!(s.message("again").await["body"], "again ✓");

    // An upgrade must go forward.
    let back = ChangesetOp::UpgradePlugin {
        plugin: "wa".into(),
        package: v1,
        approve_permissions: strings(V1_PERMISSIONS),
    };
    assert!(s
        .draft(vec![back])
        .await
        .unwrap_err()
        .contains("needs a later version"));
}

/// A plugin that provides `provides` (nothing else; its tests just load).
fn provider(name: &str, version: &str, provides: &[&str]) -> Vec<u8> {
    let provides: Vec<Value> = provides
        .iter()
        .map(|k| json!({ "key": k, "version": "1.0.0" }))
        .collect();
    let manifest = json!({
        "name": name, "version": version, "title": name, "loom_api": "^1", "namespace": name.replace('-', ""),
        "provides": provides,
    });
    let calls: String = provides
        .iter()
        .map(|p| {
            format!(
                "ctx.provide({}, {{ complete: () => null, send: () => null }});",
                p["key"]
            )
        })
        .collect();
    let server = format!("export default {{ setup(ctx) {{ {calls} }} }};");
    package::write(&BTreeMap::from([
        ("plugin.json".to_string(), manifest.to_string().into_bytes()),
        ("dist/server.js".to_string(), server.into_bytes()),
        ("dist/tests.js".to_string(), LOADS.as_bytes().to_vec()),
    ]))
}

#[tokio::test]
async fn a_second_provider_of_a_key_is_refused_at_review() {
    skip_without_db!();
    let s = site(vec![]).await;
    let first = s
        .upload(&provider("llm-one", "1.0.0", &["llm.provider.fake"]))
        .await;
    s.install(&first, &[]).await;
    assert!(s.plugins.active("llm-one").await.is_some());

    // Another plugin providing the same key: refused, naming both.
    let second = s
        .upload(&provider("llm-two", "1.0.0", &["llm.provider.fake"]))
        .await;
    let op = |sha: &str| ChangesetOp::InstallPlugin {
        package: sha.into(),
        approve_permissions: vec![],
    };
    let err = s.draft(vec![op(&second)]).await.unwrap_err();
    assert!(
        err.contains("llm-two provides llm.provider.fake, which llm-one already provides"),
        "{err}"
    );
    assert!(err.contains("uninstall llm-one first"), "{err}");

    // Two in one changeset, neither installed yet: the second is refused.
    let a = s
        .upload(&provider("chan-a", "1.0.0", &["notify.channel.sms"]))
        .await;
    let b = s
        .upload(&provider("chan-b", "1.0.0", &["notify.channel.sms"]))
        .await;
    let err = s.draft(vec![op(&a), op(&b)]).await.unwrap_err();
    assert!(
        err.contains("chan-b provides notify.channel.sms, which chan-a already provides"),
        "{err}"
    );

    // An upgrade that starts providing a key another plugin has: refused.
    let other = s.upload(&provider("llm-three", "1.0.0", &[])).await;
    s.install(&other, &[]).await;
    let upgrade = s
        .upload(&provider("llm-three", "1.1.0", &["llm.provider.fake"]))
        .await;
    let err = s
        .draft(vec![ChangesetOp::UpgradePlugin {
            plugin: "llm-three".into(),
            package: upgrade,
            approve_permissions: vec![],
        }])
        .await
        .unwrap_err();
    assert!(
        err.contains("llm-three provides llm.provider.fake, which llm-one already provides"),
        "{err}"
    );

    // Its own key, on its own upgrade: fine.
    let again = s
        .upload(&provider("llm-one", "1.1.0", &["llm.provider.fake"]))
        .await;
    let ok = s
        .draft(vec![ChangesetOp::UpgradePlugin {
            plugin: "llm-one".into(),
            package: again,
            approve_permissions: vec![],
        }])
        .await;
    assert!(ok.is_ok(), "{ok:?}");
}

#[tokio::test]
async fn a_plugins_data_can_be_exported_before_it_is_deleted() {
    skip_without_db!();
    let s = site(vec![]).await;
    let v1 = s.upload(&package("1.0.0", false, V1_PERMISSIONS)).await;
    s.install(&v1, V1_PERMISSIONS).await;
    s.message("keep me").await;
    sqlx::query("INSERT INTO \"__plugin_kv\" (plugin, key, value) VALUES ('wa', 'cursor', '42')")
        .execute(&s.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO \"__plugin_secret\" (plugin, name, nonce, value) VALUES ('wa', 'graph_token', '\\x00', '\\x01')")
        .execute(&s.db.pool)
        .await
        .unwrap();

    // The review offers the export when the data is to be deleted.
    let (_, diff) = s
        .draft(vec![ChangesetOp::UninstallPlugin {
            plugin: "wa".into(),
            delete_data: true,
        }])
        .await
        .unwrap();
    assert!(diff.contains("Export it first"), "{diff}");
    assert!(diff.contains("/api/plugins/wa/export"), "{diff}");

    let doc = loom_plugin::admin::export(&s.db.pool, "wa")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(doc["plugin"], "wa");
    assert_eq!(doc["version"], "1.0.0");
    assert_eq!(doc["records"]["WA Message"][0]["body"], "keep me ✓");
    assert_eq!(
        doc["kv"][0],
        json!({ "key": "cursor", "value": 42, "expires_at": null })
    );
    // Secret names only, never values.
    assert_eq!(doc["secret_names"], json!(["graph_token"]));
    assert!(!doc.to_string().contains("\\u0001"));
    assert!(loom_plugin::admin::export(&s.db.pool, "nope")
        .await
        .unwrap()
        .is_none());
}
