//! Who a plugin acts as: its approved grant, intersected with the person it
//! acts for, or alone (on every field and row) as its own service user.
//! Protected DocTypes are never written on a plugin's behalf.

use std::sync::Arc;

use loom_tests::*;
use serde_json::{json, Value};

use loom_core::doctype::controller;
use loom_core::doctype::crud::{Aggregate, ListArgs};
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::{DocTypeRegistry, RhaiHookRunner};
use loom_core::perms::{check_for, DocAction, PermType, PluginGrant};
use loom_core::script::{create_engine, ScriptCache};
use loom_core::{LoomError, RequestContext};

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
        submit: true,
        cancel: true,
        amend: true,
        ..DocPermMeta::default()
    }
}

fn note_meta() -> Meta {
    Meta {
        name: "Pg Note".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![data("title")],
        permissions: vec![perm("Clerk")],
        ..Meta::default()
    }
}

fn log_meta() -> Meta {
    Meta {
        name: "Pg Log".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields: vec![data("title")],
        permissions: vec![perm("Clerk")],
        ..Meta::default()
    }
}

fn order_meta() -> Meta {
    Meta {
        name: "Pg Order".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        is_submittable: true,
        fields: vec![data("title")],
        permissions: vec![perm("Clerk")],
        ..Meta::default()
    }
}

/// Clerks can read employees; `salary` is permlevel 1 (HR only).
fn employee_meta() -> Meta {
    Meta {
        name: "Pg Employee".into(),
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
                options: Some("Pg Company".into()),
                ..DocFieldMeta::default()
            },
        ],
        permissions: vec![
            perm("Clerk"),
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
        name: "Pg Company".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Prompt,
        fields: vec![data("title")],
        permissions: vec![perm("Clerk")],
        ..Meta::default()
    }
}

fn locked_meta() -> Meta {
    Meta {
        name: "Pg Locked".into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        protected: true,
        fields: vec![data("title")],
        permissions: vec![perm("Clerk")],
        ..Meta::default()
    }
}

fn all_metas() -> Vec<Meta> {
    vec![
        note_meta(),
        log_meta(),
        order_meta(),
        employee_meta(),
        company_meta(),
        locked_meta(),
    ]
}

fn grant(service_user: bool) -> PluginGrant {
    PluginGrant {
        plugin: "demo".into(),
        version: "1.0.0".into(),
        service_user,
        ..PluginGrant::default()
    }
}

/// The plugin acting as its own service user.
fn service(db: &TestDb, registry: Arc<DocTypeRegistry>, g: PluginGrant) -> RequestContext {
    let mut ctx = user_ctx(&db.pool, registry, "plugin:demo", vec![]);
    ctx.plugin = Some(Arc::new(PluginGrant {
        service_user: true,
        ..g
    }));
    ctx
}

/// The plugin acting for a clerk (no HR role).
fn for_clerk(db: &TestDb, registry: Arc<DocTypeRegistry>, g: PluginGrant) -> RequestContext {
    let mut ctx = user_ctx(
        &db.pool,
        registry,
        "clerk@example.com",
        vec!["Clerk".into(), "All".into()],
    );
    ctx.plugin = Some(Arc::new(g));
    ctx
}

struct Seeded {
    note: String,
    draft_order: String,
    submitted_order: String,
    cancelled_order: String,
    alice: String,
}

async fn seed(db: &TestDb, registry: Arc<DocTypeRegistry>) -> Seeded {
    let admin = system_ctx(&db.pool, registry);
    let h = noop_hooks();
    let id = |v: Value| v["id"].as_str().unwrap().to_string();
    for c in ["Acme", "Globex"] {
        controller::insert(&admin, &company_meta(), &mut json!({ "id": c }), &h)
            .await
            .unwrap();
    }
    let note = id(
        controller::insert(&admin, &note_meta(), &mut json!({ "title": "n" }), &h)
            .await
            .unwrap(),
    );
    let mut orders = Vec::new();
    for _ in 0..3 {
        orders.push(id(controller::insert(
            &admin,
            &order_meta(),
            &mut json!({ "title": "o" }),
            &h,
        )
        .await
        .unwrap()));
    }
    for o in &orders[1..] {
        controller::submit(&admin, &order_meta(), o, &h)
            .await
            .unwrap();
    }
    controller::cancel(&admin, &order_meta(), &orders[2], &h)
        .await
        .unwrap();
    let alice = id(controller::insert(
        &admin,
        &employee_meta(),
        &mut json!({ "title": "Alice", "salary": "9000", "company": "Acme" }),
        &h,
    )
    .await
    .unwrap());
    controller::insert(
        &admin,
        &employee_meta(),
        &mut json!({ "title": "Bob", "salary": "8000", "company": "Globex" }),
        &h,
    )
    .await
    .unwrap();
    Seeded {
        note,
        draft_order: orders[0].clone(),
        submitted_order: orders[1].clone(),
        cancelled_order: orders[2].clone(),
        alice,
    }
}

fn not_granted(result: Result<impl std::fmt::Debug, LoomError>, permission: &str, what: &str) {
    match result {
        Err(LoomError::NotGranted {
            permission: p,
            plugin,
        }) => {
            assert_eq!(p, permission, "{what}");
            assert_eq!(plugin, "demo");
        }
        other => panic!("{what}: expected NotGranted({permission}), got {other:?}"),
    }
}

#[tokio::test]
async fn a_plugin_without_a_grant_is_refused_at_every_entry_point() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    let s = seed(&db, registry.clone()).await;
    let h = noop_hooks();

    // Both modes: as its service user, and acting for a clerk who could do
    // all of this herself.
    for ctx in [
        service(&db, registry.clone(), grant(true)),
        for_clerk(&db, registry.clone(), grant(false)),
    ] {
        let (note, order) = (note_meta(), order_meta());
        let mut conn = db.pool.acquire().await.unwrap();
        not_granted(
            controller::insert(&ctx, &note, &mut json!({ "title": "x" }), &h).await,
            "doc:write:Pg Note",
            "insert",
        );
        not_granted(
            controller::get(&ctx, &note, &s.note).await,
            "doc:read:Pg Note",
            "get",
        );
        not_granted(
            controller::get_list(&ctx, &note, &ListArgs::default()).await,
            "doc:read:Pg Note",
            "get_list",
        );
        not_granted(
            controller::count_in(&mut conn, &ctx, &note, None).await,
            "doc:read:Pg Note",
            "count",
        );
        not_granted(
            controller::aggregate_in(
                &mut conn,
                &ctx,
                &note,
                None,
                None,
                None,
                Aggregate::Count,
                None,
            )
            .await,
            "doc:read:Pg Note",
            "aggregate",
        );
        not_granted(
            controller::update(&ctx, &note, &s.note, &mut json!({ "title": "y" }), &h).await,
            "doc:write:Pg Note",
            "update",
        );
        not_granted(
            controller::delete(&ctx, &note, &s.note, &h).await,
            "doc:delete:Pg Note",
            "delete",
        );
        not_granted(
            controller::submit(&ctx, &order, &s.draft_order, &h).await,
            "doc:submit:Pg Order",
            "submit",
        );
        not_granted(
            controller::cancel(&ctx, &order, &s.submitted_order, &h).await,
            "doc:submit:Pg Order",
            "cancel",
        );
        not_granted(
            controller::amend(&ctx, &order, &s.cancelled_order, &h).await,
            "doc:submit:Pg Order",
            "amend",
        );
    }
}

#[tokio::test]
async fn a_service_user_with_a_grant_sees_every_field_and_row() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    let s = seed(&db, registry.clone()).await;
    let g = grant(true)
        .with("Pg Employee", DocAction::Read)
        .with("Pg Employee", DocAction::Write)
        .with("Pg Note", DocAction::Write);
    let ctx = service(&db, registry.clone(), g);

    let alice = controller::get(&ctx, &employee_meta(), &s.alice)
        .await
        .unwrap();
    assert_eq!(alice["salary"], "9000.00");
    let all = controller::get_list(&ctx, &employee_meta(), &ListArgs::default())
        .await
        .unwrap();
    assert_eq!(all.len(), 2);

    // Permlevel-1 fields are writable too.
    controller::update(
        &ctx,
        &employee_meta(),
        &s.alice,
        &mut json!({ "salary": "9500" }),
        &noop_hooks(),
    )
    .await
    .unwrap();

    // Server-owned fields stay the server's: the owner is the plugin.
    let note = controller::insert(
        &ctx,
        &note_meta(),
        &mut json!({ "title": "t", "owner": "someone@example.com" }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    assert_eq!(note["owner"], "plugin:demo");

    // `write` does not imply `read`.
    not_granted(
        controller::get(&ctx, &note_meta(), &s.note).await,
        "doc:read:Pg Note",
        "write-only grant",
    );
}

#[tokio::test]
async fn acting_for_a_person_is_the_intersection_of_grant_and_person() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    let s = seed(&db, registry.clone()).await;
    sqlx::query(
        "INSERT INTO \"__user_permission\" (user_email, allow, for_value) \
         VALUES ('clerk@example.com', 'Pg Company', 'Globex')",
    )
    .execute(&db.pool)
    .await
    .unwrap();

    let g = grant(false)
        .with("Pg Employee", DocAction::Read)
        .with("Pg Employee", DocAction::Write);
    let ctx = for_clerk(&db, registry.clone(), g);

    // Row level: the clerk only sees Globex employees, so Bob.
    let rows = controller::get_list(&ctx, &employee_meta(), &ListArgs::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["title"], "Bob");
    // Field level: no salary for a clerk, even though the plugin may read it.
    assert!(rows[0].get("salary").is_none(), "{:?}", rows[0]);
    let err = controller::get(&ctx, &employee_meta(), &s.alice)
        .await
        .unwrap_err();
    assert!(matches!(err, LoomError::PermissionDenied(_)), "{err}");
    let err = controller::update(
        &ctx,
        &employee_meta(),
        rows[0]["id"].as_str().unwrap(),
        &mut json!({ "salary": "1" }),
        &noop_hooks(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LoomError::PermissionDenied(_)), "{err}");
}

#[tokio::test]
async fn acting_for_administrator_is_still_limited_by_the_grant() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    let s = seed(&db, registry.clone()).await;
    let mut ctx = system_ctx(&db.pool, registry.clone());
    ctx.plugin = Some(Arc::new(grant(false).with("Pg Employee", DocAction::Read)));

    assert!(!ctx.ignore_permissions());
    not_granted(
        controller::get(&ctx, &note_meta(), &s.note).await,
        "doc:read:Pg Note",
        "administrator",
    );
    let alice = controller::get(&ctx, &employee_meta(), &s.alice)
        .await
        .unwrap();
    assert_eq!(alice["salary"], "9000.00", "Administrator sees every level");
}

#[tokio::test]
async fn protected_doctypes_are_never_written_by_a_plugin() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let locked = controller::insert(
        &admin,
        &locked_meta(),
        &mut json!({ "title": "l" }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    let locked_id = locked["id"].as_str().unwrap().to_string();

    // Even a (wrongly) approved write grant is refused, as its service user
    // and acting for Administrator.
    let mut g = grant(true);
    for a in [
        DocAction::Read,
        DocAction::Write,
        DocAction::Submit,
        DocAction::Delete,
    ] {
        g = g.with("Pg Locked", a).with("User", a).with("Role", a);
    }
    let svc = service(&db, registry.clone(), g.clone());
    let mut for_admin = system_ctx(&db.pool, registry.clone());
    for_admin.plugin = Some(Arc::new(PluginGrant {
        service_user: false,
        ..g
    }));

    for ctx in [&svc, &for_admin] {
        let err = controller::insert(ctx, &locked_meta(), &mut json!({}), &noop_hooks())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("plugins cannot change"), "{err}");
        let err = controller::delete(ctx, &locked_meta(), &locked_id, &noop_hooks())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("plugins cannot change"), "{err}");
        // Reading is allowed with a grant.
        controller::get(ctx, &locked_meta(), &locked_id)
            .await
            .unwrap();

        // Core DocTypes are protected by name.
        for core in ["User", "Role", "DocType", "Changeset"] {
            let meta = Meta {
                name: core.into(),
                ..Meta::default()
            };
            for ptype in [
                PermType::Create,
                PermType::Write,
                PermType::Delete,
                PermType::Submit,
            ] {
                assert!(
                    check_for(ctx, &meta, None, ptype).is_err(),
                    "{core} {ptype:?}"
                );
            }
        }
    }
}

/// Hooks run by a plugin's write stay inside the plugin's grant; an app
/// script that explicitly elevates takes over from the plugin.
#[tokio::test]
async fn hooks_triggered_by_a_plugin_stay_inside_its_grant() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(all_metas()).await;
    let ctx = service(
        &db,
        registry.clone(),
        grant(true).with("Pg Note", DocAction::Write),
    );

    let write_log = |elevate: bool| {
        format!(
            r#"fn after_save(doc) {{ loom_db_insert(#{{ doctype: "Pg Log", title: "from hook" }}{}); doc }}"#,
            if elevate {
                ", #{ ignore_permissions: true }"
            } else {
                ""
            }
        )
    };

    // A site script (no elevation possible): the plugin lacks Pg Log.
    let site = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    site.load_site_script("Pg Note", write_log(false)).await;
    let err = controller::insert(&ctx, &note_meta(), &mut json!({ "title": "a" }), &site)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("doc:write:Pg Log"), "{err}");

    // An app script that elevates: allowed, as it would be for anyone.
    let app = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    app.load_script("Pg Note", write_log(true)).await;
    controller::insert(&ctx, &note_meta(), &mut json!({ "title": "b" }), &app)
        .await
        .unwrap();
    let admin = system_ctx(&db.pool, registry);
    let logs = controller::get_list(&admin, &log_meta(), &ListArgs::default())
        .await
        .unwrap();
    assert_eq!(logs.len(), 1);
}
