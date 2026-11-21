//! Submitted documents are immutable (except allow_on_submit fields),
//! cancelled ones can only be amended, and a new document is always a draft
//! owned by its creator.

use loom_tests::*;
use serde_json::json;

use loom_core::doctype::controller;
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};

fn line_meta() -> Meta {
    Meta {
        name: "Inv Line".into(),
        module: "Test".into(),
        is_child_table: true,
        naming_rule: NamingRule::Hash,
        fields: vec![DocFieldMeta {
            fieldname: "item".into(),
            fieldtype: FieldType::Data,
            ..DocFieldMeta::default()
        }],
        ..Meta::default()
    }
}

fn invoice_meta() -> Meta {
    Meta {
        name: "Inv Doc".into(),
        module: "Test".into(),
        is_submittable: true,
        naming_rule: NamingRule::Series,
        autoname: Some("INV-####".into()),
        fields: vec![
            DocFieldMeta {
                fieldname: "customer".into(),
                fieldtype: FieldType::Data,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "remarks".into(),
                fieldtype: FieldType::Text,
                allow_on_submit: true,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "lines".into(),
                fieldtype: FieldType::Table,
                options: Some("Inv Line".into()),
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![DocPermMeta {
            role: "Accounts User".into(),
            read: true,
            write: true,
            create: true,
            delete: true,
            submit: true,
            cancel: true,
            amend: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

#[tokio::test]
async fn submitted_and_cancelled_documents_are_protected() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), invoice_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);
    let meta = invoice_meta();

    let saved = controller::insert(
        &ctx,
        &meta,
        &mut json!({ "customer": "ACME", "lines": [ { "item": "Bolt" } ] }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    let name = saved["id"].as_str().unwrap().to_string();

    // docstatus cannot be changed with a plain update
    let err = controller::update(
        &ctx,
        &meta,
        &name,
        &mut json!({ "docstatus": 1 }),
        &noop_hooks(),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("only through submit"), "{err}");

    let submitted = controller::submit(&ctx, &meta, &name, &noop_hooks())
        .await
        .unwrap();
    assert_eq!(submitted["docstatus"], 1);
    assert_eq!(submitted["lines"][0]["docstatus"], 1);

    // Ordinary fields and child rows are frozen...
    for patch in [
        json!({ "customer": "Someone else" }),
        json!({ "lines": [ { "item": "Changed" } ] }),
    ] {
        let mut p = patch.clone();
        let err = controller::update(&ctx, &meta, &name, &mut p, &noop_hooks())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("after the document is submitted"),
            "{patch}: {err}"
        );
    }
    // ...allow_on_submit fields are not, and sending the full doc back is fine.
    let mut full = submitted.clone();
    full["remarks"] = json!("paid by bank transfer");
    let updated = controller::update(&ctx, &meta, &name, &mut full, &noop_hooks())
        .await
        .unwrap();
    assert_eq!(updated["remarks"], "paid by bank transfer");

    // A submitted document cannot be deleted.
    let err = controller::delete(&ctx, &meta, &name, &noop_hooks())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("cancel it before deleting"),
        "{err}"
    );

    controller::cancel(&ctx, &meta, &name, &noop_hooks())
        .await
        .unwrap();
    let err = controller::update(
        &ctx,
        &meta,
        &name,
        &mut json!({ "remarks": "x" }),
        &noop_hooks(),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("amend it instead"), "{err}");

    // Amend: a new draft with the child rows, pointing back at the original.
    let amended = controller::amend(&ctx, &meta, &name, &noop_hooks())
        .await
        .unwrap();
    assert_eq!(amended["id"], format!("{name}-1"));
    assert_eq!(amended["docstatus"], 0);
    assert_eq!(amended["amended_from"], name);
    assert_eq!(amended["customer"], "ACME");
    let lines = amended["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["parent"], format!("{name}-1"));

    // Amending the amendment continues the numbering.
    let second = amended["id"].as_str().unwrap().to_string();
    controller::submit(&ctx, &meta, &second, &noop_hooks())
        .await
        .unwrap();
    controller::cancel(&ctx, &meta, &second, &noop_hooks())
        .await
        .unwrap();
    let third = controller::amend(&ctx, &meta, &second, &noop_hooks())
        .await
        .unwrap();
    assert_eq!(third["id"], format!("{name}-2"));

    // Only cancelled documents can be amended; the cancelled original can be deleted.
    let err = controller::amend(&ctx, &meta, third["id"].as_str().unwrap(), &noop_hooks())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("only cancelled"), "{err}");
    controller::delete(&ctx, &meta, &name, &noop_hooks())
        .await
        .unwrap();
}

#[tokio::test]
async fn new_documents_are_drafts_owned_by_their_creator() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), invoice_meta()]).await;
    let ctx = user_ctx(
        &db.pool,
        registry,
        "clerk@example.com",
        vec!["Accounts User".into()],
    );
    let meta = invoice_meta();

    let err = controller::insert(
        &ctx,
        &meta,
        &mut json!({ "customer": "ACME", "docstatus": 1 }),
        &noop_hooks(),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("must be a draft"), "{err}");

    let saved = controller::insert(
        &ctx,
        &meta,
        &mut json!({ "customer": "ACME", "owner": "boss@example.com", "amended_from": "INV-9999" }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    assert_eq!(saved["owner"], "clerk@example.com");
    assert_eq!(saved["amended_from"], serde_json::Value::Null);
}
