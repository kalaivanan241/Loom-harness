//! Which DocType changes in a plugin upgrade need a data migration, judged
//! against the site's rows; and an upgrade changeset that needs one and
//! has none is refused.

use std::collections::BTreeMap;
use std::sync::Arc;

use loom_core::changeset::{self, ChangesetOp};
use loom_core::doctype::controller::{self, NoopHookRunner};
use loom_core::doctype::meta::Meta;
use loom_plugin::manager::{ManagerConfig, PluginManager};
use loom_plugin::upgrade::needs_migration;
use loom_plugin::{package, HostConfig, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

fn meta(fields: Value) -> Meta {
    serde_json::from_value(json!({
        "name": "UR Order", "module": "Test", "naming_rule": "hash", "fields": fields,
        "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
    }))
    .unwrap()
}

fn base() -> Value {
    json!([
        { "fieldname": "customer", "fieldtype": "Link", "options": "UR Customer" },
        { "fieldname": "note", "fieldtype": "Data" },
        { "fieldname": "status", "fieldtype": "Select", "options": "Open\nHeld\nClosed" },
        { "fieldname": "total", "fieldtype": "Currency", "precision": 4 },
        { "fieldname": "code", "fieldtype": "Data" }
    ])
}

/// `base()` with `f(fields)` applied.
fn changed(f: impl FnOnce(&mut Vec<Value>)) -> Vec<Meta> {
    let mut fields = base().as_array().unwrap().clone();
    f(&mut fields);
    vec![meta(json!(fields))]
}

fn field<'a>(fields: &'a mut [Value], name: &str) -> &'a mut Value {
    fields.iter_mut().find(|f| f["fieldname"] == name).unwrap()
}

async fn site(rows: &[Value]) -> (TestDb, Vec<Meta>) {
    let customer: Meta = serde_json::from_value(json!({
        "name": "UR Customer", "module": "Test", "naming_rule": "hash",
        "fields": [{ "fieldname": "title", "fieldtype": "Data" }],
        "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
    }))
    .unwrap();
    let old = vec![meta(base())];
    let (db, registry) = TestDb::with_doctypes(vec![customer, old[0].clone()]).await;
    let ctx = system_ctx(&db.pool, registry);
    for r in rows {
        let mut doc = r.clone();
        controller::insert(&ctx, &old[0], &mut doc, &NoopHookRunner)
            .await
            .unwrap();
    }
    (db, old)
}

async fn check(db: &TestDb, old: &[Meta], new: &[Meta]) -> Vec<String> {
    let mut conn = db.pool.acquire().await.unwrap();
    needs_migration(&mut conn, old, new).await
}

#[tokio::test]
async fn each_kind_of_change_that_existing_rows_need_moved_for() {
    skip_without_db!();
    let (db, old) =
        site(&[json!({ "note": "a", "status": "Held", "total": "1.2345", "code": "X" })]).await;
    let one = |v: Vec<String>| {
        assert_eq!(v.len(), 1, "{v:?}");
        v[0].clone()
    };

    // Nothing that loses or breaks data: an optional field, a new option,
    // more decimals, a label.
    let fine = changed(|f| {
        f.push(json!({ "fieldname": "extra", "fieldtype": "Data" }));
        field(f, "status")["options"] = json!("Open\nHeld\nClosed\nVoid");
        field(f, "total")["precision"] = json!(6);
        field(f, "note")["label"] = json!("Notes");
        f.push(
            json!({ "fieldname": "region", "fieldtype": "Data", "reqd": true, "default": "EU" }),
        );
    });
    assert_eq!(check(&db, &old, &fine).await, Vec::<String>::new());

    let removed = changed(|f| f.retain(|x| x["fieldname"] != "code"));
    assert_eq!(
        one(check(&db, &old, &removed).await),
        "UR Order.code is removed"
    );

    let renamed = changed(|f| field(f, "note")["fieldname"] = json!("remarks"));
    assert!(
        one(check(&db, &old, &renamed).await).starts_with("UR Order.note looks renamed to remarks")
    );

    let retyped = changed(|f| field(f, "code")["fieldtype"] = json!("Int"));
    assert_eq!(
        one(check(&db, &old, &retyped).await),
        "UR Order.code changes from Data to Int"
    );

    let relinked = changed(|f| field(f, "customer")["options"] = json!("UR Supplier"));
    assert_eq!(
        one(check(&db, &old, &relinked).await),
        "UR Order.customer links to UR Supplier instead of UR Customer"
    );

    let fewer = changed(|f| field(f, "total")["precision"] = json!(2));
    assert_eq!(
        one(check(&db, &old, &fewer).await),
        "UR Order.total keeps fewer decimals (4 → 2)"
    );

    let unique = changed(|f| field(f, "code")["unique"] = json!(true));
    assert_eq!(
        one(check(&db, &old, &unique).await),
        "UR Order.code becomes unique"
    );

    let required =
        changed(|f| f.push(json!({ "fieldname": "region", "fieldtype": "Data", "reqd": true })));
    assert!(one(check(&db, &old, &required).await)
        .starts_with("UR Order.region is new and required, with no default"));

    // Made required: only the rows without a value matter (customer is
    // empty here, code isn't).
    let customer_reqd = changed(|f| field(f, "customer")["reqd"] = json!(true));
    assert!(one(check(&db, &old, &customer_reqd).await)
        .starts_with("UR Order.customer becomes required"));
    let code_reqd = changed(|f| field(f, "code")["reqd"] = json!(true));
    assert_eq!(check(&db, &old, &code_reqd).await, Vec::<String>::new());

    // Select options: dropping one in use needs a migration, an unused one
    // doesn't.
    let held = changed(|f| field(f, "status")["options"] = json!("Open\nClosed"));
    assert_eq!(
        one(check(&db, &old, &held).await),
        "UR Order.status drops options 1 rows use (Held)"
    );
    let closed = changed(|f| field(f, "status")["options"] = json!("Open\nHeld"));
    assert_eq!(check(&db, &old, &closed).await, Vec::<String>::new());

    assert_eq!(
        one(check(&db, &old, &[]).await),
        "the DocType UR Order is removed (1 rows)"
    );
}

#[tokio::test]
async fn with_no_rows_there_is_nothing_to_migrate() {
    skip_without_db!();
    let (db, old) = site(&[]).await;
    let drastic = changed(|f| {
        f.retain(|x| x["fieldname"] != "code");
        field(f, "total")["precision"] = json!(0);
        f.push(json!({ "fieldname": "region", "fieldtype": "Data", "reqd": true }));
    });
    assert_eq!(check(&db, &old, &drastic).await, Vec::<String>::new());
}

fn pkg(version: &str, fields: Value, migration: bool) -> Vec<u8> {
    let manifest = json!({
        "name": "ur", "version": version, "title": "Upgrade rules", "loom_api": "^1", "namespace": "ur",
        "requires": [], "permissions": [],
    });
    let doctype = json!({
        "name": "UR Thing", "module": "Upgrade rules", "naming_rule": "hash", "fields": fields,
        "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
    });
    let mut files = BTreeMap::from([
        ("plugin.json".to_string(), manifest.to_string().into_bytes()),
        ("dist/server.js".to_string(), b"export default { setup() {} };".to_vec()),
        ("doctypes/ur_thing.json".to_string(), doctype.to_string().into_bytes()),
        (
            "dist/tests.js".to_string(),
            b"import { expect, it } from \"@loom/plugin-test\";\nit(\"loads\", () => expect(1).toBe(1));\nexport { default } from \"@loom/plugin-test/runner\";\n".to_vec(),
        ),
    ]);
    if migration {
        files.insert(
            format!("dist/migrations/{version}.js"),
            b"export default { setup(ctx) { ctx.migration.steps(async () => {}, async () => {}); } };".to_vec(),
        );
    }
    package::write(&files)
}

#[tokio::test]
async fn an_upgrade_changeset_that_needs_a_migration_is_refused_without_one() {
    skip_without_db!();
    loom_plugin::register_changeset_ops();
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let v1 = json!([{ "fieldname": "title", "fieldtype": "Data" }, { "fieldname": "size", "fieldtype": "Data" }]);
    let mut conn = db.pool.acquire().await.unwrap();
    let draft = |ops: Vec<ChangesetOp>| {
        let (pool, admin) = (db.pool.clone(), admin.clone());
        async move {
            let mut conn = pool.acquire().await.unwrap();
            let cs = changeset::create(&mut conn, &admin, "ur", None)
                .await
                .unwrap();
            changeset::set_operations(&mut conn, &admin, &cs.name, ops)
                .await
                .map(|_| cs.name)
                .map_err(|e| e.to_string())
        }
    };
    // Installed, with a row.
    let sha = package::store(&db.pool, &pkg("1.0.0", v1, false))
        .await
        .unwrap();
    let name = draft(vec![ChangesetOp::InstallPlugin {
        package: sha,
        approve_permissions: vec![],
    }])
    .await
    .unwrap();
    let (cs, _) = changeset::run_tests(&mut conn, &admin, &name, Default::default())
        .await
        .unwrap();
    assert!(cs.tests_passed, "{:?}", cs.test_results);
    changeset::approve(&mut conn, &admin, &name).await.unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    let (_, resolved) = changeset::apply(&mut tx, &admin, &name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let hooks = loom_plugin::hook_runner::CompositeHookRunner::without_plugins(
        loom_core::doctype::RhaiHookRunner::new(
            Arc::new(loom_core::script::create_engine()),
            loom_core::script::ScriptCache::new(),
        ),
    );
    changeset::reload(&db.pool, &registry, &hooks, &resolved.doctypes)
        .await
        .unwrap();
    plugins.sync().await.unwrap();
    let thing = registry.get_meta("UR Thing").await.unwrap();
    controller::insert(
        &admin,
        &thing,
        &mut json!({ "title": "t", "size": "L" }),
        &NoopHookRunner,
    )
    .await
    .unwrap();

    // 1.1.0 renames size to dimensions: refused without a migration…
    let v2 = json!([{ "fieldname": "title", "fieldtype": "Data" }, { "fieldname": "dimensions", "fieldtype": "Data" }]);
    let sha = package::store(&db.pool, &pkg("1.1.0", v2.clone(), false))
        .await
        .unwrap();
    let err = draft(vec![ChangesetOp::UpgradePlugin {
        plugin: "ur".into(),
        package: sha,
        approve_permissions: vec![],
    }])
    .await
    .unwrap_err();
    assert!(err.contains("upgrading ur to 1.1.0 affects existing data: UR Thing.size looks renamed to dimensions"), "{err}");
    assert!(err.contains("add migrations/1.1.0.ts"), "{err}");
    // …and drafted with one.
    let sha = package::store(&db.pool, &pkg("1.1.0", v2, true))
        .await
        .unwrap();
    draft(vec![ChangesetOp::UpgradePlugin {
        plugin: "ur".into(),
        package: sha,
        approve_permissions: vec![],
    }])
    .await
    .unwrap();
}

/// Drafted, tested and approved when the site's data said one thing,
/// applied when it says another: refused, inside the apply transaction.
#[tokio::test]
async fn apply_refuses_when_the_sites_data_changed_since_review() {
    skip_without_db!();
    loom_plugin::register_changeset_ops();
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let hooks = loom_plugin::hook_runner::CompositeHookRunner::without_plugins(
        loom_core::doctype::RhaiHookRunner::new(
            Arc::new(loom_core::script::create_engine()),
            loom_core::script::ScriptCache::new(),
        ),
    );
    // Draft `pkg`, test and approve it; the diff it was reviewed with.
    let approved = |bytes: Vec<u8>, upgrade: bool| {
        let (pool, admin) = (db.pool.clone(), admin.clone());
        async move {
            let sha = package::store(&pool, &bytes).await.unwrap();
            let op = match upgrade {
                false => ChangesetOp::InstallPlugin {
                    package: sha,
                    approve_permissions: vec![],
                },
                true => ChangesetOp::UpgradePlugin {
                    plugin: "ur".into(),
                    package: sha,
                    approve_permissions: vec![],
                },
            };
            let mut conn = pool.acquire().await.unwrap();
            let cs = changeset::create(&mut conn, &admin, "ur", None)
                .await
                .unwrap();
            let (_, preview) = changeset::set_operations(&mut conn, &admin, &cs.name, vec![op])
                .await
                .unwrap();
            let (tested, _) = changeset::run_tests(&mut conn, &admin, &cs.name, Default::default())
                .await
                .unwrap();
            assert!(tested.tests_passed, "{:?}", tested.test_results);
            changeset::approve(&mut conn, &admin, &cs.name)
                .await
                .unwrap();
            (cs.name, preview.diff)
        }
    };
    let apply = |name: String| {
        let (pool, admin) = (db.pool.clone(), admin.clone());
        async move {
            let mut tx = pool.begin().await.unwrap();
            // Confirmed: a rename drops the old column (its migration moved it).
            match changeset::apply(&mut tx, &admin, &name, true, false).await {
                Ok((_, resolved)) => {
                    tx.commit().await.unwrap();
                    Ok(resolved)
                }
                Err(e) => Err(e.to_string()),
            }
        }
    };
    let v1 = json!([{ "fieldname": "title", "fieldtype": "Data" }, { "fieldname": "size", "fieldtype": "Data" }]);
    let (name, _) = approved(pkg("1.0.0", v1, false), false).await;
    let resolved = apply(name).await.unwrap();
    changeset::reload(&db.pool, &registry, &hooks, &resolved.doctypes)
        .await
        .unwrap();
    plugins.sync().await.unwrap();
    let thing = registry.get_meta("UR Thing").await.unwrap();

    // Reviewed with no rows (nothing to move, so no migration needed)…
    let v2 = json!([{ "fieldname": "title", "fieldtype": "Data" }, { "fieldname": "dimensions", "fieldtype": "Data" }]);
    let (up, diff) = approved(pkg("1.1.0", v2.clone(), false), true).await;
    assert!(diff.contains("Existing data: nothing to move"), "{diff}");
    // The review names the table it locks, for the changeset page.
    assert!(
        diff.contains(
            "While this applies, reads and writes to UR Thing wait: their columns change"
        ),
        "{diff}"
    );
    // …then a row arrives before it's applied: refused, and nothing changed.
    controller::insert(
        &admin,
        &thing,
        &mut json!({ "title": "t", "size": "L" }),
        &NoopHookRunner,
    )
    .await
    .unwrap();
    let err = apply(up.clone()).await.unwrap_err();
    assert!(
        err.contains(
            "no longer applies as it was reviewed: upgrading ur to 1.1.0 affects existing data"
        ),
        "{err}"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM changeset WHERE id = $1")
        .bind(&up)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(status, "Approved");
    let version: String = sqlx::query_scalar("SELECT version FROM \"__plugin\" WHERE name = 'ur'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(version, "1.0.0");

    // Reviewed with the row (and a migration to move it)…
    let (up2, diff) = approved(pkg("1.1.0", v2, true), true).await;
    assert!(
        diff.contains(
            "Existing data: to move, by its migrations: UR Thing.size looks renamed to dimensions"
        ),
        "{diff}"
    );
    // …then the rows go: what was approved no longer describes the site.
    sqlx::query(&format!(
        "DELETE FROM {}",
        loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("UR Thing"))
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    let err = apply(up2.clone()).await.unwrap_err();
    assert!(
        err.contains("now \"Existing data: nothing to move\""),
        "{err}"
    );
    // Unchanged since review, it applies.
    controller::insert(
        &admin,
        &thing,
        &mut json!({ "title": "u", "size": "M" }),
        &NoopHookRunner,
    )
    .await
    .unwrap();
    apply(up2).await.unwrap();
    let version: String = sqlx::query_scalar("SELECT version FROM \"__plugin\" WHERE name = 'ur'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(version, "1.1.0");
}

/// Inside a transaction (applying), checking the data locks the tables it
/// counted, so no write can change the answer before the transaction ends;
/// outside one (drafting), it holds nothing.
#[tokio::test]
async fn the_check_holds_its_tables_inside_a_transaction() {
    skip_without_db!();
    let (db, old) = site(&[json!({ "note": "a", "code": "X" })]).await;
    let removed = changed(|f| f.retain(|x| x["fieldname"] != "code"));
    let risks = loom_plugin::upgrade::risks(&old, &removed);
    let table = loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("UR Order"));
    let insert = format!("INSERT INTO {table} (id, note) VALUES (gen_random_uuid()::text, 'b')");
    let write = |sql: String| {
        let pool = db.pool.clone();
        async move {
            let mut other = pool.acquire().await.unwrap();
            sqlx::query("SET lock_timeout = '300ms'")
                .execute(&mut *other)
                .await
                .unwrap();
            sqlx::query(&sql)
                .execute(&mut *other)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    };

    let mut tx = db.pool.begin().await.unwrap();
    let assessed = loom_plugin::upgrade::assess(&mut tx, &risks).await;
    assert_eq!(assessed[0].rows, 1);
    let err = write(insert.clone()).await.unwrap_err();
    assert!(err.contains("lock timeout"), "{err}");
    tx.rollback().await.unwrap();
    write(insert.clone()).await.unwrap();

    let mut conn = db.pool.acquire().await.unwrap();
    assert_eq!(
        loom_plugin::upgrade::assess(&mut conn, &risks).await[0].rows,
        2
    );
    write(insert).await.unwrap();
}
