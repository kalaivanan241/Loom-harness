//! Currency values are exact end to end: stored as NUMERIC, read as text,
//! returned as strings with the field's precision, rounded by the field's
//! policy, and Decimal in scripts.

use std::str::FromStr;
use std::sync::Arc;

use loom_tests::*;
use rust_decimal::Decimal;
use serde_json::json;

use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::{controller, RhaiHookRunner};
use loom_core::money::Rounding;
use loom_core::script::{create_engine, ScriptCache};

fn currency(name: &str) -> DocFieldMeta {
    DocFieldMeta {
        fieldname: name.into(),
        fieldtype: FieldType::Currency,
        ..DocFieldMeta::default()
    }
}

fn line_meta() -> Meta {
    Meta {
        name: "Money Line".into(),
        module: "Test".into(),
        is_child_table: true,
        naming_rule: NamingRule::Hash,
        fields: vec![
            DocFieldMeta {
                fieldname: "qty".into(),
                fieldtype: FieldType::Int,
                ..DocFieldMeta::default()
            },
            currency("rate"),
            currency("amount"),
        ],
        ..Meta::default()
    }
}

fn invoice_meta() -> Meta {
    Meta {
        name: "Money Invoice".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![
            currency("a"),
            currency("b"),
            currency("total"),
            DocFieldMeta {
                fieldname: "exact".into(),
                fieldtype: FieldType::Check,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                precision: Some(6),
                ..currency("big")
            },
            DocFieldMeta {
                rounding: Some(Rounding::HalfEven),
                ..currency("bankers")
            },
            DocFieldMeta {
                fieldname: "lines".into(),
                fieldtype: FieldType::Table,
                options: Some("Money Line".into()),
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![DocPermMeta {
            role: "Administrator".into(),
            read: true,
            write: true,
            create: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

const TOTALS_SCRIPT: &str = r#"
fn before_save(doc) {
    doc.exact = (doc.a + doc.b) == decimal("0.3");
    let total = decimal(0);
    for line in doc.lines {
        total += line.rate * line.qty;
    }
    doc.total = total;
    doc
}
"#;

async fn hooks() -> RhaiHookRunner {
    let h = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    h.load_script("Money Invoice", TOTALS_SCRIPT.into()).await;
    h
}

#[tokio::test]
async fn point_one_plus_point_two_is_point_three() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), invoice_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);

    // One value as a string, one as a JSON number: neither goes through a float.
    let saved = controller::insert(
        &ctx,
        &invoice_meta(),
        &mut json!({ "a": "0.1", "b": 0.2 }),
        &hooks().await,
    )
    .await
    .unwrap();
    assert_eq!(saved["a"], "0.10");
    assert_eq!(saved["b"], "0.20");
    assert_eq!(saved["exact"], true, "0.1 + 0.2 == 0.3 inside the script");

    let sum: String = sqlx::query_scalar("SELECT (a + b)::text FROM money_invoice")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        Decimal::from_str(&sum).unwrap(),
        Decimal::from_str("0.3").unwrap()
    );
}

#[tokio::test]
async fn thousand_line_invoice_total_is_exact() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), invoice_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);

    // Rates chosen to be inexact in binary: 0.01, 0.07, 0.13, ...
    let mut lines = Vec::new();
    let mut expected = Decimal::ZERO;
    for i in 0..1000u32 {
        let rate = Decimal::new(((i * 6) % 997 + 1) as i64, 2);
        let qty = (i % 7 + 1) as i64;
        expected += rate * Decimal::from(qty);
        lines.push(json!({ "qty": qty, "rate": rate.to_string() }));
    }

    let saved = controller::insert(
        &ctx,
        &invoice_meta(),
        &mut json!({ "a": "0", "b": "0", "lines": lines }),
        &hooks().await,
    )
    .await
    .unwrap();
    let mut want = expected;
    want.rescale(2);
    assert_eq!(saved["total"], want.to_string());

    // The database agrees with the script.
    let db_sum: String = sqlx::query_scalar("SELECT SUM(rate * qty)::text FROM money_line")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(Decimal::from_str(&db_sum).unwrap(), expected);

    // And reading it back returns the same exact strings.
    let doc = controller::get(&ctx, &invoice_meta(), saved["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(doc["total"], want.to_string());
    assert_eq!(doc["lines"].as_array().unwrap().len(), 1000);
    assert_eq!(doc["lines"][0]["rate"], "0.01");
}

#[tokio::test]
async fn rounding_policy_and_precision_are_applied() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), invoice_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);

    let saved = controller::insert(
        &ctx,
        &invoice_meta(),
        &mut json!({
            "a": "2.345",          // default: half-up, 2 places
            "b": "-2.345",
            "bankers": "2.345",    // half-even
            "big": "123456789012.1234567"  // 12 integer digits, 6 places
        }),
        &loom_tests::noop_hooks(),
    )
    .await
    .unwrap();
    assert_eq!(saved["a"], "2.35");
    assert_eq!(saved["b"], "-2.35");
    assert_eq!(saved["bankers"], "2.34");
    assert_eq!(saved["big"], "123456789012.123457");

    // Too many integer digits and non-numbers are validation errors.
    for bad in [
        json!({ "a": "1000000000000" }),
        json!({ "a": "12abc" }),
        json!({ "a": true }),
    ] {
        let err = controller::insert(&ctx, &invoice_meta(), &mut bad.clone(), &noop_hooks())
            .await
            .unwrap_err();
        assert!(
            matches!(err, loom_core::LoomError::Validation(_)),
            "{bad}: {err}"
        );
    }

    // Filters on Currency fields compare exactly.
    let rows = controller::get_list(
        &ctx,
        &invoice_meta(),
        &loom_core::doctype::crud::ListArgs {
            filters: Some(&json!([["big", "=", "123456789012.123457"]])),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["big"], "123456789012.123457");
}
