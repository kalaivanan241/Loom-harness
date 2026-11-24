//! Changesets: propose → preview → test → approve → apply → roll back, all
//! transactional, with guardrails for protected DocTypes and destructive
//! changes.

use std::sync::Arc;

use loom_tests::*;
use serde_json::{json, Value};

use loom_core::changeset::{self, ChangesetOp, Status};
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::{controller, DocTypeRegistry, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache, ScriptLimits};
use loom_core::{LoomError, RequestContext};

async fn site() -> (TestDb, Arc<DocTypeRegistry>, RequestContext) {
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let ctx = system_ctx(&db.pool, registry.clone());
    (db, registry, ctx)
}

fn field(name: &str, ft: FieldType) -> DocFieldMeta {
    DocFieldMeta {
        fieldname: name.into(),
        label: Some(name.replace('_', " ")),
        fieldtype: ft,
        ..DocFieldMeta::default()
    }
}

fn manager_perm() -> DocPermMeta {
    DocPermMeta {
        role: "System Manager".into(),
        read: true,
        write: true,
        create: true,
        delete: true,
        submit: true,
        cancel: true,
        amend: true,
        ..DocPermMeta::default()
    }
}

/// A small invoicing app: Line (child), Invoice (submittable, totals script).
fn invoice_ops() -> Vec<ChangesetOp> {
    let line = Meta {
        name: "Cs Line".into(),
        module: "Billing".into(),
        is_child_table: true,
        naming_rule: NamingRule::Hash,
        fields: vec![
            DocFieldMeta {
                in_list_view: true,
                reqd: true,
                ..field("item", FieldType::Data)
            },
            DocFieldMeta {
                in_list_view: true,
                ..field("qty", FieldType::Int)
            },
            DocFieldMeta {
                in_list_view: true,
                ..field("rate", FieldType::Currency)
            },
            DocFieldMeta {
                read_only: true,
                in_list_view: true,
                ..field("amount", FieldType::Currency)
            },
        ],
        ..Meta::default()
    };
    let invoice = Meta {
        name: "Cs Invoice".into(),
        module: "Billing".into(),
        is_submittable: true,
        naming_rule: NamingRule::Series,
        autoname: Some("CSI-#####".into()),
        fields: vec![
            DocFieldMeta {
                reqd: true,
                ..field("customer", FieldType::Data)
            },
            DocFieldMeta {
                options: Some("Cs Line".into()),
                ..field("lines", FieldType::Table)
            },
            DocFieldMeta {
                read_only: true,
                ..field("total", FieldType::Currency)
            },
        ],
        permissions: vec![manager_perm()],
        ..Meta::default()
    };
    vec![
        ChangesetOp::CreateDoctype { doctype: line },
        ChangesetOp::CreateDoctype { doctype: invoice },
        ChangesetOp::SetScript {
            doctype: "Cs Invoice".into(),
            script: r#"
fn validate(doc) {
    if doc.lines.len() == 0 { throw("An invoice needs at least one line"); }
}
fn before_save(doc) {
    let total = decimal(0);
    for i in 0..doc.lines.len() {
        doc.lines[i].amount = doc.lines[i].rate * doc.lines[i].qty;
        total += doc.lines[i].amount;
    }
    doc.total = total;
    doc
}
"#
            .into(),
            tests: serde_json::from_value(json!([
                {
                    "name": "totals are exact",
                    "doc": { "customer": "ACME", "lines": [
                        { "item": "a", "qty": 3, "rate": "0.10" },
                        { "item": "b", "qty": 1, "rate": "0.20" }
                    ] },
                    "expect": { "total": "0.5" }
                },
                {
                    "name": "needs a line",
                    "doc": { "customer": "ACME", "lines": [] },
                    "expect_error": "at least one line"
                }
            ]))
            .unwrap(),
        },
        ChangesetOp::SetWorkspace {
            app: serde_json::from_value(json!({
                "name": "billing", "title": "Billing", "icon": "document", "modules": ["Billing"],
                "workspace": [ { "label": "Invoices", "route": "/app/Cs Invoice" } ]
            }))
            .unwrap(),
        },
        ChangesetOp::SetDashboard {
            app: "billing".into(),
            widgets: serde_json::from_value(json!([
                { "type": "number", "label": "Invoices", "doctype": "Cs Invoice" },
                { "type": "number", "label": "Billed", "doctype": "Cs Invoice", "aggregate": "sum", "value_field": "total" }
            ]))
            .unwrap(),
        },
    ]
}

async fn table_exists(db: &TestDb, table: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM information_schema.tables WHERE table_name = $1)",
    )
    .bind(table)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn full_lifecycle_preview_test_approve_apply_rollback() {
    skip_without_db!();
    let (db, registry, ctx) = site().await;
    let mut conn = db.pool.acquire().await.unwrap();

    let cs = changeset::create(&mut conn, &ctx, "Billing app", None)
        .await
        .unwrap();
    assert_eq!(cs.status, Status::Draft);
    let (cs, preview) = changeset::add_operations(&mut conn, &ctx, &cs.name, invoice_ops())
        .await
        .unwrap();

    // Preview: readable diff, exact SQL, nothing destructive, nothing applied.
    assert!(
        preview.diff.contains("+ submittable DocType Cs Invoice"),
        "{}",
        preview.diff
    );
    assert!(preview.diff.contains("+ child table Cs Line"));
    assert!(preview.diff.contains("Script for Cs Invoice"));
    assert!(
        preview
            .sql
            .iter()
            .any(|s| s.starts_with("CREATE TABLE \"cs_invoice\"")),
        "{:?}",
        preview.sql
    );
    assert!(preview.destructive.is_empty());
    assert!(!cs.destructive);
    assert!(!table_exists(&db, "cs_invoice").await);

    // Approval needs passing tests.
    let err = changeset::approve(&mut conn, &ctx, &cs.name)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("tests have not passed"), "{err}");
    let (_, results) = changeset::run_tests(&mut conn, &ctx, &cs.name, ScriptLimits::default())
        .await
        .unwrap();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.passed), "{results:?}");
    // The tests ran on a rolled-back transaction.
    assert!(!table_exists(&db, "cs_invoice").await);

    let cs = changeset::approve(&mut conn, &ctx, &cs.name).await.unwrap();
    assert_eq!(cs.status, Status::Approved);

    // Apply in one transaction, then reload this process's registry.
    let mut tx = db.pool.begin().await.unwrap();
    let (cs, resolved) = changeset::apply(&mut tx, &ctx, &cs.name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(cs.status, Status::Applied);
    let hooks = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    changeset::reload(&db.pool, &registry, &hooks, &resolved.doctypes)
        .await
        .unwrap();

    // The new DocTypes work, with the script.
    let meta = registry.get_meta("Cs Invoice").await.unwrap();
    let saved = controller::insert(
        &ctx,
        &meta,
        &mut json!({ "customer": "X", "lines": [ { "item": "a", "qty": 2, "rate": "1.25" } ] }),
        &hooks,
    )
    .await
    .unwrap();
    assert_eq!(saved["total"], "2.50");
    assert_eq!(saved["id"], "CSI-00001");

    // Workspace and dashboard are in installed_apps.
    let apps: Value =
        sqlx::query_scalar("SELECT value FROM \"__site_config\" WHERE key = 'installed_apps'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let billing = apps
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "billing")
        .unwrap();
    assert_eq!(billing["workspace"][0]["route"], "/app/Cs Invoice");
    assert_eq!(billing["dashboard"][1]["aggregate"], "sum");

    // Rolling back drops the created tables: destructive, so it needs confirmation.
    let err = changeset::rollback(&mut conn, &ctx, &cs.name, false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("explicit confirmation"), "{err}");
    let mut tx = db.pool.begin().await.unwrap();
    let (cs, snap) = changeset::rollback(&mut tx, &ctx, &cs.name, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(cs.status, Status::RolledBack);
    assert!(!table_exists(&db, "cs_invoice").await);
    assert!(!table_exists(&db, "cs_line").await);
    let apps: Value =
        sqlx::query_scalar("SELECT value FROM \"__site_config\" WHERE key = 'installed_apps'")
            .fetch_optional(&db.pool)
            .await
            .unwrap()
            .unwrap_or(json!([]));
    assert!(!apps.to_string().contains("billing"));
    changeset::reload(&db.pool, &registry, &hooks, &snap.doctypes)
        .await
        .unwrap();
    assert!(registry.get_meta("Cs Invoice").await.is_err());
}

#[tokio::test]
async fn failing_tests_block_approval() {
    skip_without_db!();
    let (db, _registry, ctx) = site().await;
    let mut conn = db.pool.acquire().await.unwrap();
    let mut ops = invoice_ops();
    if let ChangesetOp::SetScript { tests, .. } = &mut ops[2] {
        tests[0].expect.insert("total".into(), json!("999"));
    }
    let cs = changeset::create(&mut conn, &ctx, "Broken", None)
        .await
        .unwrap();
    changeset::add_operations(&mut conn, &ctx, &cs.name, ops)
        .await
        .unwrap();
    let (cs, results) = changeset::run_tests(&mut conn, &ctx, &cs.name, ScriptLimits::default())
        .await
        .unwrap();
    assert!(!cs.tests_passed);
    assert!(
        results[0].message.contains("total: expected \"999\""),
        "{results:?}"
    );
    assert!(changeset::approve(&mut conn, &ctx, &cs.name).await.is_err());
}

#[tokio::test]
async fn protected_and_invalid_changes_are_refused() {
    skip_without_db!();
    let (db, _registry, ctx) = site().await;
    let mut conn = db.pool.acquire().await.unwrap();
    let cs = changeset::create(&mut conn, &ctx, "Bad", None)
        .await
        .unwrap();

    for (ops, needle) in [
        (
            vec![ChangesetOp::AddField {
                doctype: "DocType".into(),
                field: field("x", FieldType::Data),
                after: None,
            }],
            "protected",
        ),
        (
            vec![ChangesetOp::SetPermissions {
                doctype: "Changeset".into(),
                permissions: vec![],
            }],
            "protected",
        ),
        (
            vec![ChangesetOp::CreateDoctype {
                doctype: Meta {
                    name: "Bad Fields".into(),
                    module: "X".into(),
                    fields: vec![field("select", FieldType::Data)],
                    ..Meta::default()
                },
            }],
            "reserved SQL word",
        ),
        (
            vec![ChangesetOp::CreateDoctype {
                doctype: Meta {
                    name: "Dangling".into(),
                    module: "X".into(),
                    fields: vec![DocFieldMeta {
                        options: Some("Nowhere".into()),
                        ..field("member", FieldType::Link)
                    }],
                    ..Meta::default()
                },
            }],
            "does not exist",
        ),
        (
            vec![ChangesetOp::SetScript {
                doctype: "Nope".into(),
                script: "fn validate(doc) {}".into(),
                tests: vec![],
            }],
            "does not exist",
        ),
    ] {
        let err = changeset::add_operations(&mut conn, &ctx, &cs.name, ops)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains(needle),
            "expected '{needle}': {err}"
        );
    }
    // Nothing was stored.
    let cs = changeset::load(&mut conn, &ctx, &cs.name).await.unwrap();
    assert!(cs.operations.is_empty());

    // Only System Managers may propose.
    let clerk = user_ctx(
        &db.pool,
        ctx.registry.clone(),
        "clerk@example.com",
        vec!["All".into()],
    );
    let err = changeset::create(&mut conn, &clerk, "Mine", None)
        .await
        .unwrap_err();
    assert!(matches!(err, LoomError::PermissionDenied(_)));
}

#[tokio::test]
async fn dropping_a_field_is_destructive_and_needs_confirmation() {
    skip_without_db!();
    let (db, registry, ctx) = site().await;
    let mut conn = db.pool.acquire().await.unwrap();
    let hooks = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());

    // Apply a DocType with a note field first.
    let cs = changeset::create(&mut conn, &ctx, "Note", None)
        .await
        .unwrap();
    let note = Meta {
        name: "Cs Note".into(),
        module: "X".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![
            field("title", FieldType::Data),
            field("body", FieldType::Text),
        ],
        permissions: vec![manager_perm()],
        ..Meta::default()
    };
    changeset::add_operations(
        &mut conn,
        &ctx,
        &cs.name,
        vec![ChangesetOp::CreateDoctype { doctype: note }],
    )
    .await
    .unwrap();
    changeset::approve(&mut conn, &ctx, &cs.name).await.unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    let (_, r) = changeset::apply(&mut tx, &ctx, &cs.name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    changeset::reload(&db.pool, &registry, &hooks, &r.doctypes)
        .await
        .unwrap();

    let cs = changeset::create(&mut conn, &ctx, "Drop body", None)
        .await
        .unwrap();
    let (cs, preview) = changeset::add_operations(
        &mut conn,
        &ctx,
        &cs.name,
        vec![ChangesetOp::RemoveField {
            doctype: "Cs Note".into(),
            fieldname: "body".into(),
        }],
    )
    .await
    .unwrap();
    assert!(cs.destructive);
    assert_eq!(preview.destructive.len(), 1);
    assert!(preview.diff.contains("DESTRUCTIVE"));
    assert!(preview
        .sql
        .iter()
        .any(|s| s.contains("DROP COLUMN IF EXISTS \"body\"")));
    changeset::approve(&mut conn, &ctx, &cs.name).await.unwrap();

    let mut tx = db.pool.begin().await.unwrap();
    let err = changeset::apply(&mut tx, &ctx, &cs.name, false, false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("explicit confirmation"), "{err}");
    drop(tx);

    let mut tx = db.pool.begin().await.unwrap();
    changeset::apply(&mut tx, &ctx, &cs.name, true, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let cols: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns WHERE table_name = 'cs_note'",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert!(!cols.contains(&"body".to_string()));

    // Rolling back restores the column.
    let mut tx = db.pool.begin().await.unwrap();
    changeset::rollback(&mut tx, &ctx, &cs.name, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let cols: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns WHERE table_name = 'cs_note'",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert!(cols.contains(&"body".to_string()));
}

#[tokio::test]
async fn a_rolled_back_or_rejected_changeset_can_be_drafted_again() {
    skip_without_db!();
    let (db, registry, ctx) = site().await;
    let mut conn = db.pool.acquire().await.unwrap();
    let hooks = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());

    let cs = changeset::create(&mut conn, &ctx, "Billing app", Some("session-1"))
        .await
        .unwrap();
    changeset::add_operations(&mut conn, &ctx, &cs.name, invoice_ops())
        .await
        .unwrap();
    // Only a final changeset can be drafted again.
    let err = changeset::draft_again(&mut conn, &ctx, &cs.name)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("is Draft: only a rolled-back or rejected"),
        "{err}"
    );
    changeset::run_tests(&mut conn, &ctx, &cs.name, ScriptLimits::default())
        .await
        .unwrap();
    changeset::approve(&mut conn, &ctx, &cs.name).await.unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    changeset::apply(&mut tx, &ctx, &cs.name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(changeset::draft_again(&mut conn, &ctx, &cs.name)
        .await
        .unwrap_err()
        .to_string()
        .contains("is Applied"));
    let mut tx = db.pool.begin().await.unwrap();
    changeset::rollback(&mut tx, &ctx, &cs.name, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(!table_exists(&db, "cs_invoice").await);

    // Drafted again: the same changes, title and session, its tests to run.
    let (draft, preview) = changeset::draft_again(&mut conn, &ctx, &cs.name)
        .await
        .unwrap();
    assert_ne!(draft.name, cs.name);
    assert_eq!(draft.status, Status::Draft);
    assert_eq!(draft.title, "Billing app");
    assert_eq!(draft.session.as_deref(), Some("session-1"));
    assert_eq!(draft.operations.len(), invoice_ops().len());
    assert!(draft.test_results.is_empty() && !draft.tests_passed);
    assert!(preview.diff.contains("+ submittable DocType Cs Invoice"));
    let old = changeset::load(&mut conn, &ctx, &cs.name).await.unwrap();
    assert_eq!(old.status, Status::RolledBack);

    // It goes through review and applies like any draft.
    changeset::run_tests(&mut conn, &ctx, &draft.name, ScriptLimits::default())
        .await
        .unwrap();
    changeset::approve(&mut conn, &ctx, &draft.name)
        .await
        .unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    let (applied, resolved) = changeset::apply(&mut tx, &ctx, &draft.name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(applied.status, Status::Applied);
    assert!(table_exists(&db, "cs_invoice").await);
    changeset::reload(&db.pool, &registry, &hooks, &resolved.doctypes)
        .await
        .unwrap();
    assert!(registry.get_meta("Cs Invoice").await.is_ok());

    // A rejected one too.
    let rejected = changeset::create(&mut conn, &ctx, "Field", None)
        .await
        .unwrap();
    changeset::reject(&mut conn, &ctx, &rejected.name)
        .await
        .unwrap();
    let (again, _) = changeset::draft_again(&mut conn, &ctx, &rejected.name)
        .await
        .unwrap();
    assert_eq!(again.status, Status::Draft);
}

#[tokio::test]
async fn only_the_latest_script_of_a_doctype_is_tested() {
    skip_without_db!();
    let (db, _registry, ctx) = site().await;
    let mut conn = db.pool.acquire().await.unwrap();
    // An earlier version of the invoice script, with a test the final
    // version no longer meets (the assistant revised the rule since).
    let earlier = ChangesetOp::SetScript {
        doctype: "Cs Invoice".into(),
        script: "fn before_save(doc) { doc.total = decimal(999); doc }".into(),
        tests: serde_json::from_value(json!([{
            "name": "old rule",
            "doc": { "customer": "ACME", "lines": [{ "item": "a", "qty": 1, "rate": "1" }] },
            "expect": { "total": "999" }
        }]))
        .unwrap(),
    };

    // A changeset that already holds both versions (stored before this fix).
    let cs = changeset::create(&mut conn, &ctx, "Billing app", None)
        .await
        .unwrap();
    let mut ops = invoice_ops();
    ops.insert(2, earlier.clone());
    changeset::set_operations(&mut conn, &ctx, &cs.name, ops)
        .await
        .unwrap();
    let (cs, results) = changeset::run_tests(&mut conn, &ctx, &cs.name, ScriptLimits::default())
        .await
        .unwrap();
    assert_eq!(
        results.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        ["totals are exact", "needs a line"],
        "{results:?}"
    );
    assert!(cs.tests_passed);
    changeset::approve(&mut conn, &ctx, &cs.name).await.unwrap();

    // Proposing a script again replaces the earlier one, tests and all.
    let cs = changeset::create(&mut conn, &ctx, "Billing again", None)
        .await
        .unwrap();
    let mut first = invoice_ops();
    first[2] = earlier;
    changeset::add_operations(&mut conn, &ctx, &cs.name, first)
        .await
        .unwrap();
    let revised = invoice_ops().remove(2);
    let (cs, _) = changeset::add_operations(&mut conn, &ctx, &cs.name, vec![revised.clone()])
        .await
        .unwrap();
    let scripts: Vec<Value> = cs
        .operations
        .iter()
        .filter(|o| matches!(o, ChangesetOp::SetScript { .. }))
        .map(|o| serde_json::to_value(o).unwrap())
        .collect();
    assert_eq!(scripts, [serde_json::to_value(&revised).unwrap()]);
}

/// A salon: Services named by series written the Frappe way (`SVC-.#####`),
/// Appointments linking to them.
fn salon_ops(appointment_autoname: Option<&str>) -> Vec<ChangesetOp> {
    let service = Meta {
        name: "Cs Service".into(),
        module: "Salon".into(),
        naming_rule: NamingRule::Series,
        autoname: Some("SVC-.#####".into()),
        fields: vec![
            field("service_name", FieldType::Data),
            field("price", FieldType::Currency),
        ],
        permissions: vec![manager_perm()],
        ..Meta::default()
    };
    let appointment = Meta {
        name: "Cs Appointment".into(),
        module: "Salon".into(),
        naming_rule: NamingRule::Series,
        autoname: appointment_autoname.map(String::from),
        fields: vec![
            DocFieldMeta {
                options: Some("Cs Service".into()),
                ..field("service", FieldType::Link)
            },
            DocFieldMeta {
                fetch_from: Some("service.price".into()),
                read_only: true,
                ..field("price", FieldType::Currency)
            },
        ],
        permissions: vec![manager_perm()],
        ..Meta::default()
    };
    vec![
        ChangesetOp::CreateDoctype { doctype: service },
        ChangesetOp::CreateDoctype { doctype: appointment },
        ChangesetOp::SetScript {
            doctype: "Cs Appointment".into(),
            script: "fn validate(doc) { doc }".into(),
            // The service is made in setup with an id the test can link to.
            tests: serde_json::from_value(json!([{
                "name": "the price comes from the service",
                "setup": [{ "doctype": "Cs Service", "doc": { "id": "TEST-CUT", "service_name": "Cut", "price": "35" } }],
                "doc": { "service": "TEST-CUT" },
                "expect": { "price": "35.00" }
            }]))
            .unwrap(),
        },
    ]
}

#[tokio::test]
async fn naming_that_cant_make_names_is_refused_and_frappe_style_series_work() {
    skip_without_db!();
    let (db, registry, ctx) = site().await;
    let mut conn = db.pool.acquire().await.unwrap();

    // A series without a pattern is refused when it's proposed, saying how
    // to fix it (the assistant reads this and proposes again).
    let cs = changeset::create(&mut conn, &ctx, "Salon", None)
        .await
        .unwrap();
    let err = changeset::add_operations(&mut conn, &ctx, &cs.name, salon_ops(None))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Cs Appointment: series naming needs an autoname pattern with a counter, such as \"APT-#####\""),
        "{err}"
    );

    // With a pattern written the Frappe way, it's accepted; tests link to
    // setup records by their explicit ids.
    let (cs, _) =
        changeset::add_operations(&mut conn, &ctx, &cs.name, salon_ops(Some("APT-.#####")))
            .await
            .unwrap();
    let (_, results) = changeset::run_tests(&mut conn, &ctx, &cs.name, ScriptLimits::default())
        .await
        .unwrap();
    assert!(results.iter().all(|r| r.passed), "{results:?}");
    changeset::approve(&mut conn, &ctx, &cs.name).await.unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    let (_, resolved) = changeset::apply(&mut tx, &ctx, &cs.name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let hooks = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    changeset::reload(&db.pool, &registry, &hooks, &resolved.doctypes)
        .await
        .unwrap();

    // Records get names without the dot.
    let service = controller::insert(
        &ctx,
        &registry.get_meta("Cs Service").await.unwrap(),
        &mut json!({ "service_name": "Colour", "price": "80" }),
        &hooks,
    )
    .await
    .unwrap();
    assert_eq!(service["id"], "SVC-00001");
    let appointment = controller::insert(
        &ctx,
        &registry.get_meta("Cs Appointment").await.unwrap(),
        &mut json!({ "service": "SVC-00001" }),
        &hooks,
    )
    .await
    .unwrap();
    assert_eq!(appointment["id"], "APT-00001");
    assert_eq!(appointment["price"], "80.00");
}
