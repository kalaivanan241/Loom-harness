//! Counts and sums for dashboards, with list permissions applied.

use loom_tests::*;
use serde_json::json;

use loom_core::doctype::controller;
use loom_core::doctype::crud::Aggregate;
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::LoomError;

fn payment_meta() -> Meta {
    Meta {
        name: "Agg Payment".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![
            DocFieldMeta {
                fieldname: "plan".into(),
                fieldtype: FieldType::Data,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "amount".into(),
                fieldtype: FieldType::Currency,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "margin".into(),
                fieldtype: FieldType::Currency,
                permlevel: 1,
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![DocPermMeta {
            role: "Clerk".into(),
            read: true,
            write: true,
            create: true,
            if_owner: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

#[tokio::test]
async fn counts_and_exact_sums() {
    skip_without_db!();
    let meta = payment_meta();
    let (db, registry) = TestDb::with_doctypes(vec![meta.clone()]).await;
    let a = user_ctx(
        &db.pool,
        registry.clone(),
        "a@example.com",
        vec!["Clerk".into()],
    );
    let b = user_ctx(
        &db.pool,
        registry.clone(),
        "b@example.com",
        vec!["Clerk".into()],
    );
    for (ctx, plan, amount) in [
        (&a, "Gold", "0.10"),
        (&a, "Gold", "0.20"),
        (&a, "Silver", "5.05"),
        (&b, "Gold", "1000.00"),
    ] {
        controller::insert(
            ctx,
            &meta,
            &mut json!({ "plan": plan, "amount": amount }),
            &noop_hooks(),
        )
        .await
        .unwrap();
    }
    let mut conn = db.pool.acquire().await.unwrap();

    // if_owner: user a only aggregates their own three payments.
    let total = controller::aggregate_in(
        &mut conn,
        &a,
        &meta,
        None,
        None,
        None,
        Aggregate::Count,
        None,
    )
    .await
    .unwrap();
    assert_eq!(total[0].1, "3");
    // A list's search box narrows the count the same way it narrows the
    // list (plan is a text field, so it's searched).
    let silver = controller::aggregate_in(
        &mut conn,
        &a,
        &meta,
        None,
        Some("silv"),
        None,
        Aggregate::Count,
        None,
    )
    .await
    .unwrap();
    assert_eq!(silver[0].1, "1");
    let sum = controller::aggregate_in(
        &mut conn,
        &a,
        &meta,
        None,
        None,
        None,
        Aggregate::Sum,
        Some("amount"),
    )
    .await
    .unwrap();
    assert_eq!(
        sum[0]
            .1
            .parse::<rust_decimal::Decimal>()
            .unwrap()
            .to_string(),
        "5.350000"
    );

    let grouped = controller::aggregate_in(
        &mut conn,
        &a,
        &meta,
        Some(&json!([["amount", ">", "0.15"]])),
        None,
        Some("plan"),
        Aggregate::Count,
        None,
    )
    .await
    .unwrap();
    assert_eq!(grouped.len(), 2);

    // Admin sees everything; the sum is exact.
    let admin = system_ctx(&db.pool, registry);
    let by_plan = controller::aggregate_in(
        &mut conn,
        &admin,
        &meta,
        None,
        None,
        Some("plan"),
        Aggregate::Sum,
        Some("amount"),
    )
    .await
    .unwrap();
    assert_eq!(by_plan[0].0, json!("Gold"));
    assert_eq!(
        by_plan[0].1.parse::<rust_decimal::Decimal>().unwrap(),
        "1000.30".parse::<rust_decimal::Decimal>().unwrap()
    );

    // A field the user cannot read cannot be summed or grouped.
    let err = controller::aggregate_in(
        &mut conn,
        &a,
        &meta,
        None,
        None,
        None,
        Aggregate::Sum,
        Some("margin"),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LoomError::PermissionDenied(_)), "{err}");
    // Summing text is refused.
    let err = controller::aggregate_in(
        &mut conn,
        &admin,
        &meta,
        None,
        None,
        None,
        Aggregate::Sum,
        Some("plan"),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LoomError::Validation(_)), "{err}");
}
