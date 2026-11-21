//! Every document operation runs in one transaction: a failure anywhere —
//! including after child rows are written, or inside a script — leaves no
//! trace, and naming-series counters stay gapless.

use std::sync::Arc;

use loom_tests::*;
use serde_json::json;

use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::{controller, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache, ScriptLimits};

fn line_meta() -> Meta {
    Meta {
        name: "Tx Line".into(),
        module: "Test".into(),
        is_child_table: true,
        naming_rule: NamingRule::Hash,
        fields: vec![
            DocFieldMeta {
                fieldname: "item".into(),
                fieldtype: FieldType::Data,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "qty".into(),
                fieldtype: FieldType::Int,
                ..DocFieldMeta::default()
            },
        ],
        ..Meta::default()
    }
}

fn order_meta() -> Meta {
    Meta {
        name: "Tx Order".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Series,
        autoname: Some("ORD-#####".into()),
        fields: vec![
            DocFieldMeta {
                fieldname: "customer".into(),
                fieldtype: FieldType::Data,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "lines".into(),
                fieldtype: FieldType::Table,
                options: Some("Tx Line".into()),
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![DocPermMeta {
            role: "Administrator".into(),
            read: true,
            write: true,
            create: true,
            delete: true,
            ..DocPermMeta::default()
        }],
        ..Meta::default()
    }
}

fn note_meta() -> Meta {
    let mut m = test_doctype("Tx Note");
    m.naming_rule = NamingRule::Hash;
    m
}

async fn hooks_with(doctype: &str, script: &str) -> RhaiHookRunner {
    let hooks = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    hooks.load_script(doctype, script.to_string()).await;
    hooks
}

async fn count(db: &TestDb, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&db.pool).await.unwrap()
}

#[tokio::test]
async fn failing_after_insert_hook_leaves_no_rows() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), order_meta(), note_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);

    // The hook runs after the parent and child rows are written, writes a
    // document of its own, then fails.
    let hooks = hooks_with(
        "Tx Order",
        r#"
fn after_insert(doc) {
    loom_db_insert(#{ doctype: "Tx Note", title: "written by the hook" });
    throw("refusing this order");
}
"#,
    )
    .await;

    let mut doc = json!({
        "customer": "ACME",
        "lines": [ { "item": "Bolt", "qty": 10 }, { "item": "Nut", "qty": 20 } ]
    });
    let err = controller::insert(&ctx, &order_meta(), &mut doc, &hooks)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("refusing this order"), "{err}");

    assert_eq!(count(&db, "SELECT COUNT(*) FROM tx_order").await, 0);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM tx_line").await, 0);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM tx_note").await, 0);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM \"__activity\" WHERE doctype = 'Tx Order'"
        )
        .await,
        0
    );

    // The series number was handed back: the next order is ORD-00001.
    let ok = controller::insert(
        &ctx,
        &order_meta(),
        &mut json!({ "customer": "ACME" }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    assert_eq!(ok["id"], "ORD-00001");
}

#[tokio::test]
async fn failing_update_keeps_previous_children() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), order_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);

    let saved = controller::insert(
        &ctx,
        &order_meta(),
        &mut json!({ "customer": "ACME", "lines": [ { "item": "Bolt", "qty": 1 } ] }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    let name = saved["id"].as_str().unwrap().to_string();

    let hooks = hooks_with(
        "Tx Order",
        r#"
fn on_update(doc) {
    if doc.lines.len() > 1 { throw("too many lines"); }
}
"#,
    )
    .await;
    let mut patch = json!({
        "customer": "Changed",
        "lines": [ { "item": "A", "qty": 1 }, { "item": "B", "qty": 2 } ]
    });
    controller::update(&ctx, &order_meta(), &name, &mut patch, &hooks)
        .await
        .unwrap_err();

    let doc = controller::get(&ctx, &order_meta(), &name).await.unwrap();
    assert_eq!(doc["customer"], "ACME");
    let lines = doc["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["item"], "Bolt");
}

#[tokio::test]
async fn get_returns_child_rows_in_order() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), order_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);
    let saved = controller::insert(
        &ctx,
        &order_meta(),
        &mut json!({ "customer": "X", "lines": [
            { "item": "first", "qty": 1 }, { "item": "second", "qty": 2 }, { "item": "third", "qty": 3 }
        ] }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    let doc = controller::get(&ctx, &order_meta(), saved["id"].as_str().unwrap())
        .await
        .unwrap();
    let items: Vec<&str> = doc["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["item"].as_str().unwrap())
        .collect();
    assert_eq!(items, ["first", "second", "third"]);
    assert_eq!(doc["lines"][2]["idx"], 3);
    assert_eq!(doc["lines"][0]["parent"], saved["id"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_inserts_get_unique_sequential_names() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![line_meta(), order_meta()]).await;

    let mut tasks = Vec::new();
    for i in 0..50 {
        let ctx = system_ctx(&db.pool, registry.clone());
        tasks.push(tokio::spawn(async move {
            let mut doc =
                json!({ "customer": format!("C{i}"), "lines": [ { "item": "x", "qty": 1 } ] });
            controller::insert(&ctx, &order_meta(), &mut doc, &noop_hooks())
                .await
                .map(|d| d["id"].as_str().unwrap().to_string())
        }));
    }
    let mut names = Vec::new();
    for t in tasks {
        names.push(t.await.unwrap().unwrap());
    }
    names.sort();
    let expected: Vec<String> = (1..=50).map(|n| format!("ORD-{:05}", n)).collect();
    assert_eq!(names, expected);
}

/// Hooks run on the blocking pool and talk to the database over a channel,
/// so they work on a current-thread runtime (the old `block_in_place`
/// implementation panicked here).
#[tokio::test(flavor = "current_thread")]
async fn hooks_with_db_calls_run_on_current_thread_runtime() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![note_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);
    let hooks = hooks_with(
        "Tx Note",
        r#"
fn before_save(doc) {
    let n = loom_db_count("Tx Note", #{});
    doc.description = "existing notes: " + n;
    doc
}
"#,
    )
    .await;
    let saved = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
        .await
        .unwrap();
    assert_eq!(saved["description"], "existing notes: 0");
}

#[tokio::test]
async fn runaway_scripts_are_stopped() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![note_meta()]).await;
    let ctx = system_ctx(&db.pool, registry);

    let hooks = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new()).with_limits(
        ScriptLimits {
            max_operations: 10_000,
            ..ScriptLimits::default()
        },
    );
    hooks
        .load_script("Tx Note", "fn validate(doc) { loop { } }".into())
        .await;
    let err = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("operation limit"), "{err}");

    let hooks = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new()).with_limits(
        ScriptLimits {
            max_db_calls: 3,
            ..ScriptLimits::default()
        },
    );
    hooks
        .load_script(
            "Tx Note",
            r#"fn validate(doc) { for i in 0..10 { loom_db_count("Tx Note", #{}); } }"#.into(),
        )
        .await;
    let err = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("database calls"), "{err}");

    let hooks = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new()).with_limits(
        ScriptLimits {
            timeout: std::time::Duration::from_millis(200),
            max_operations: u64::MAX,
            ..ScriptLimits::default()
        },
    );
    hooks
        .load_script("Tx Note", "fn validate(doc) { loop { } }".into())
        .await;
    let err = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("time limit"), "{err}");

    assert_eq!(count(&db, "SELECT COUNT(*) FROM tx_note").await, 0);
}
