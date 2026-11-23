//! Core DocTypes are named by the field people fill in, so the desk (which
//! sends no id) can create them.

use loom_core::doctype::controller::{self, NoopHookRunner};
use loom_core::doctype::meta::Meta;
use loom_tests::*;
use serde_json::json;

fn core(name: &str) -> Meta {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../core_doctypes/{name}/{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[tokio::test]
async fn users_and_roles_are_named_by_email_and_role_name() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![core("user"), core("role")]).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let user = registry.get_meta("User").await.unwrap();
    let role = registry.get_meta("Role").await.unwrap();

    let u = controller::insert(
        &admin,
        &user,
        &mut json!({ "email": "eve@site.test", "full_name": "Eve" }),
        &NoopHookRunner,
    )
    .await
    .unwrap();
    assert_eq!(u["id"], "eve@site.test");
    let r = controller::insert(
        &admin,
        &role,
        &mut json!({ "role_name": "Expense Approver" }),
        &NoopHookRunner,
    )
    .await
    .unwrap();
    assert_eq!(r["id"], "Expense Approver");

    // Without the naming field, the error says which field is missing.
    let err = controller::insert(&admin, &role, &mut json!({}), &NoopHookRunner)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("role_name"), "{err}");
}
