//! Scripts act as the calling user: role, field-level and row-level
//! permissions apply to every `loom_db_*` call; only app-file scripts may
//! elevate; raw SQL is off unless the site enables it.

use std::sync::Arc;

use loom_tests::*;
use serde_json::json;

use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::{controller, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache, ScriptLimits};
use loom_core::LoomError;

fn data(name: &str) -> DocFieldMeta {
    DocFieldMeta {
        fieldname: name.into(),
        fieldtype: FieldType::Data,
        ..DocFieldMeta::default()
    }
}

fn perm(role: &str) -> DocPermMeta {
    DocPermMeta {
        role: role.into(),
        read: true,
        write: true,
        create: true,
        delete: true,
        ..DocPermMeta::default()
    }
}

/// Clerks can use this one; it is where the test scripts live.
fn note_meta() -> Meta {
    Meta {
        name: "Sp Note".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![data("title"), data("result")],
        permissions: vec![perm("Clerk")],
        ..Meta::default()
    }
}

/// Only HR can read this DocType at all.
fn secret_meta() -> Meta {
    Meta {
        name: "Sp Secret".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![data("title")],
        permissions: vec![perm("HR")],
        ..Meta::default()
    }
}

/// Clerks can read employees, but `salary` is permlevel 1 (HR only).
fn employee_meta() -> Meta {
    Meta {
        name: "Sp Employee".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![
            data("title"),
            DocFieldMeta {
                fieldname: "salary".into(),
                fieldtype: FieldType::Currency,
                permlevel: 1,
                ..DocFieldMeta::default()
            },
            DocFieldMeta {
                fieldname: "company".into(),
                fieldtype: FieldType::Link,
                options: Some("Sp Company".into()),
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![
            perm("Clerk"),
            perm("HR"),
            DocPermMeta {
                permlevel: 1,
                ..perm("HR")
            },
        ],
        ..Meta::default()
    }
}

fn company_meta() -> Meta {
    Meta {
        name: "Sp Company".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Prompt,
        fields: vec![data("title")],
        permissions: vec![perm("Clerk")],
        ..Meta::default()
    }
}

fn all_metas() -> Vec<Meta> {
    vec![note_meta(), secret_meta(), company_meta(), employee_meta()]
}

async fn site_script(source: &str) -> RhaiHookRunner {
    let h = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    h.load_site_script("Sp Note", source.into()).await;
    h
}

async fn app_script(source: &str, limits: ScriptLimits) -> RhaiHookRunner {
    let h = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new()).with_limits(limits);
    h.load_script("Sp Note", source.into()).await;
    h
}

async fn seed(db: &TestDb, registry: Arc<loom_core::doctype::DocTypeRegistry>) -> String {
    let admin = system_ctx(&db.pool, registry);
    for c in ["Acme", "Globex"] {
        controller::insert(
            &admin,
            &company_meta(),
            &mut json!({ "id": c, "title": c }),
            &noop_hooks(),
        )
        .await
        .unwrap();
    }
    controller::insert(
        &admin,
        &secret_meta(),
        &mut json!({ "title": "classified" }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    let alice = controller::insert(
        &admin,
        &employee_meta(),
        &mut json!({ "title": "Alice", "salary": "9000", "company": "Acme" }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    controller::insert(
        &admin,
        &employee_meta(),
        &mut json!({ "title": "Bob", "salary": "8000", "company": "Globex" }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    alice["id"].as_str().unwrap().to_string()
}

fn clerk(
    db: &TestDb,
    registry: Arc<loom_core::doctype::DocTypeRegistry>,
) -> loom_core::RequestContext {
    user_ctx(
        &db.pool,
        registry,
        "clerk@example.com",
        vec!["Clerk".into(), "All".into()],
    )
}

#[tokio::test]
async fn script_cannot_read_a_doctype_the_user_cannot_read() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    seed(&db, registry.clone()).await;
    let ctx = clerk(&db, registry);

    for call in [
        r#"loom_db_get_all("Sp Secret", #{})"#,
        r#"loom_db_count("Sp Secret", #{})"#,
        r#"loom_db_get_value("Sp Secret", #{ title: "classified" }, "title")"#,
    ] {
        let hooks = site_script(&format!(
            "fn validate(doc) {{ doc.result = `${{{call}}}`; doc }}"
        ))
        .await;
        let err = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("No read permission for Sp Secret"),
            "{call}: {err}"
        );
    }
}

#[tokio::test]
async fn script_cannot_see_fields_the_user_cannot_see() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    let alice = seed(&db, registry.clone()).await;
    let ctx = clerk(&db, registry);

    let hooks = site_script(&format!(
        r#"
fn validate(doc) {{
    let e = loom_db_get_doc("Sp Employee", "{alice}");
    let rows = loom_db_get_all("Sp Employee", #{{ fields: ["title", "salary"] }});
    doc.result = `title=${{e.title}} salary_in_doc=${{"salary" in e}} salary_in_list=${{"salary" in rows[0]}}`;
    doc
}}
"#
    ))
    .await;
    let saved = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
        .await
        .unwrap();
    assert_eq!(
        saved["result"],
        "title=Alice salary_in_doc=false salary_in_list=false"
    );
}

#[tokio::test]
async fn row_level_user_permissions_apply_to_scripts_and_single_reads() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    let alice = seed(&db, registry.clone()).await;
    sqlx::query(
        "INSERT INTO \"__user_permission\" (user_email, allow, for_value) VALUES ('clerk@example.com', 'Sp Company', 'Globex')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let ctx = clerk(&db, registry);

    let hooks = site_script(
        r#"
fn validate(doc) {
    let rows = loom_db_get_all("Sp Employee", #{ fields: ["title"] });
    doc.result = `${rows.len()}:${rows[0].title}:${loom_db_count("Sp Employee", #{})}`;
    doc
}
"#,
    )
    .await;
    let saved = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
        .await
        .unwrap();
    assert_eq!(saved["result"], "1:Bob:1");

    // Alice works at Acme, which this user may not see — by name either.
    let err = controller::get(&ctx, &employee_meta(), &alice)
        .await
        .unwrap_err();
    assert!(matches!(err, LoomError::PermissionDenied(_)), "{err}");
    let hooks = site_script(&format!(
        r#"fn validate(doc) {{ loom_db_get_doc("Sp Employee", "{alice}"); }}"#
    ))
    .await;
    let err = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("permission"), "{err}");
}

#[tokio::test]
async fn only_app_scripts_can_elevate() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    seed(&db, registry.clone()).await;
    let ctx = clerk(&db, registry);
    let script = r#"
fn after_insert(doc) {
    loom_db_insert(#{ doctype: "Sp Secret", title: "audit entry" }, #{ ignore_permissions: true });
}
"#;

    let err = controller::insert(
        &ctx,
        &note_meta(),
        &mut json!({ "title": "t" }),
        &site_script(script).await,
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("only available to scripts shipped"),
        "{err}"
    );

    controller::insert(
        &ctx,
        &note_meta(),
        &mut json!({ "title": "t" }),
        &app_script(script, ScriptLimits::default()).await,
    )
    .await
    .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sp_secret WHERE title = 'audit entry'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn raw_sql_is_off_by_default_and_read_only_when_on() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    seed(&db, registry.clone()).await;
    let ctx = clerk(&db, registry);
    let read_hash =
        r#"fn validate(doc) { loom_db_sql("SELECT password_hash FROM \"__user\"", []); }"#;
    let count_rows = r#"fn validate(doc) { doc.result = `${loom_db_sql("SELECT id FROM sp_employee", []).len()}`; doc }"#;
    let write = r#"fn validate(doc) { loom_db_sql("SELECT * FROM (WITH d AS (DELETE FROM sp_employee RETURNING id) SELECT id FROM d) x", []); }"#;

    // Disabled for database-stored scripts, and for app scripts by default.
    for hooks in [
        site_script(count_rows).await,
        app_script(count_rows, ScriptLimits::default()).await,
    ] {
        let err = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "t" }), &hooks)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("loom_db_sql is disabled"), "{err}");
    }

    let on = ScriptLimits {
        allow_sql: true,
        ..ScriptLimits::default()
    };
    let saved = controller::insert(
        &ctx,
        &note_meta(),
        &mut json!({ "title": "t" }),
        &app_script(count_rows, on).await,
    )
    .await
    .unwrap();
    assert_eq!(saved["result"], "2");

    let err = controller::insert(
        &ctx,
        &note_meta(),
        &mut json!({ "title": "t" }),
        &app_script(read_hash, on).await,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("system tables"), "{err}");

    controller::insert(
        &ctx,
        &note_meta(),
        &mut json!({ "title": "t" }),
        &app_script(write, on).await,
    )
    .await
    .unwrap_err();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sp_employee")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(n, 2, "read-only SQL must not delete");
}

#[tokio::test]
async fn if_owner_read_lists_only_own_documents() {
    skip_without_db!();
    let mut meta = note_meta();
    meta.permissions = vec![DocPermMeta {
        if_owner: true,
        ..perm("Clerk")
    }];
    let (db, registry) = TestDb::with_doctypes(vec![meta.clone()]).await;
    let a = user_ctx(
        &db.pool,
        registry.clone(),
        "a@example.com",
        vec!["Clerk".into()],
    );
    let b = user_ctx(&db.pool, registry, "b@example.com", vec!["Clerk".into()]);
    controller::insert(&a, &meta, &mut json!({ "title": "mine" }), &noop_hooks())
        .await
        .unwrap();
    controller::insert(&b, &meta, &mut json!({ "title": "theirs" }), &noop_hooks())
        .await
        .unwrap();

    let rows = controller::get_list(&a, &meta, &Default::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["title"], "mine");
}
