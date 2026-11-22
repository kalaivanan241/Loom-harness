//! Workflow actions other than Submit and Cancel: in the core
//! (`controller::apply_workflow_action`) and for plugins
//! (`ctx.docs.applyWorkflowAction`).

use std::sync::Arc;

use loom_core::doctype::controller::{self, NoopHookRunner};
use loom_core::doctype::meta::Meta;
use loom_core::doctype::DocTypeRegistry;
use loom_core::error::LoomError;
use loom_plugin::manager::{InstallRequest, ManagerConfig, PluginManager};
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::{manifest, HostConfig, Invocation, Lane, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

/// Draft → (Send, Employee) → Pending → (Approve, Manager) → Approved [submitted]
/// Pending → (Reject, Manager) → Draft; Approved → (Revoke, Manager) → Revoked [cancelled]
fn expense() -> Meta {
    serde_json::from_value(json!({
        "name": "WFA Expense", "module": "Test", "naming_rule": "hash", "is_submittable": true,
        "fields": [
            { "fieldname": "title", "fieldtype": "Data" },
            { "fieldname": "workflow_state", "fieldtype": "Data" }
        ],
        "permissions": [
            { "role": "Employee", "read": true, "write": true, "create": true },
            { "role": "Manager", "read": true, "write": true, "submit": true, "cancel": true }
        ],
        "workflow": {
            "name": "Expense approval", "document_type": "WFA Expense", "is_active": true,
            "states": [
                { "state": "Draft", "doc_status": 0 },
                { "state": "Pending", "doc_status": 0 },
                { "state": "Approved", "doc_status": 1 },
                { "state": "Revoked", "doc_status": 2 }
            ],
            "transitions": [
                { "state": "Draft", "action": "Send", "next_state": "Pending", "allowed": "Employee" },
                { "state": "Pending", "action": "Approve", "next_state": "Approved", "allowed": "Manager" },
                { "state": "Pending", "action": "Reject", "next_state": "Draft", "allowed": "Manager" },
                { "state": "Approved", "action": "Revoke", "next_state": "Revoked", "allowed": "Manager" }
            ]
        }
    }))
    .unwrap()
}

struct Fx {
    db: TestDb,
    registry: Arc<DocTypeRegistry>,
    meta: Meta,
}

async fn fx() -> Fx {
    let (db, registry) = TestDb::with_doctypes(vec![expense()]).await;
    let meta = registry.get_meta("WFA Expense").await.unwrap();
    Fx { db, registry, meta }
}

impl Fx {
    fn as_(&self, user: &str, role: &str) -> loom_core::RequestContext {
        user_ctx(
            &self.db.pool,
            self.registry.clone(),
            user,
            vec![role.into(), "All".into()],
        )
    }

    async fn new_expense(&self) -> String {
        let ann = self.as_("ann@example.com", "Employee");
        let doc = controller::insert(
            &ann,
            &self.meta,
            &mut json!({ "title": "Taxi" }),
            &NoopHookRunner,
        )
        .await
        .unwrap();
        doc["id"].as_str().unwrap().to_string()
    }

    async fn act(
        &self,
        user: &str,
        role: &str,
        name: &str,
        action: &str,
    ) -> Result<Value, LoomError> {
        controller::apply_workflow_action(
            &self.as_(user, role),
            &self.meta,
            name,
            action,
            &NoopHookRunner,
        )
        .await
    }
}

#[tokio::test]
async fn actions_move_the_state_and_submit_or_cancel_when_the_next_state_says_so() {
    skip_without_db!();
    let f = fx().await;
    let name = f.new_expense().await;

    // State only (docstatus stays 0), by the role the transition names.
    let doc = f
        .act("ann@example.com", "Employee", &name, "Send")
        .await
        .unwrap();
    assert_eq!(
        (doc["workflow_state"].as_str(), doc["docstatus"].as_i64()),
        (Some("Pending"), Some(0))
    );
    let err = f
        .act("ann@example.com", "Employee", &name, "Approve")
        .await
        .unwrap_err();
    assert!(matches!(err, LoomError::PermissionDenied(_)), "{err}");

    // Back and forth, then approved: submitted.
    let doc = f
        .act("max@example.com", "Manager", &name, "Reject")
        .await
        .unwrap();
    assert_eq!(doc["workflow_state"], "Draft");
    f.act("ann@example.com", "Employee", &name, "Send")
        .await
        .unwrap();
    let doc = f
        .act("max@example.com", "Manager", &name, "Approve")
        .await
        .unwrap();
    assert_eq!(
        (doc["workflow_state"].as_str(), doc["docstatus"].as_i64()),
        (Some("Approved"), Some(1))
    );

    // Revoked: cancelled.
    let doc = f
        .act("max@example.com", "Manager", &name, "Revoke")
        .await
        .unwrap();
    assert_eq!(
        (doc["workflow_state"].as_str(), doc["docstatus"].as_i64()),
        (Some("Revoked"), Some(2))
    );

    // No such transition from here.
    let err = f
        .act("max@example.com", "Manager", &name, "Approve")
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("No transition 'Approve' from state 'Revoked'"),
        "{err}"
    );

    // The state-only moves are in the document's activity.
    let logged: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__activity\" WHERE docname = $1 AND action = 'Workflow'",
    )
    .bind(&name)
    .fetch_one(&f.db.pool)
    .await
    .unwrap_or(-1);
    assert_eq!(logged, 3);
}

#[tokio::test]
async fn a_doctype_without_a_workflow_has_no_actions() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![test_submittable_doctype("WFA Note")]).await;
    let meta = registry.get_meta("WFA Note").await.unwrap();
    let admin = system_ctx(&db.pool, registry.clone());
    let doc = controller::insert(&admin, &meta, &mut json!({ "title": "x" }), &NoopHookRunner)
        .await
        .unwrap();
    let err = controller::apply_workflow_action(
        &admin,
        &meta,
        doc["id"].as_str().unwrap(),
        "Approve",
        &NoopHookRunner,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("has no active workflow"), "{err}");
}

const APPROVER: &str = r#"
export default { setup(ctx) {
  ctx.queue.handle("act", async ([name, action]) => {
    try { const d = await ctx.docs.applyWorkflowAction("WFA Expense", name, action); return { state: d.workflow_state, docstatus: d.docstatus }; }
    catch (e) { return { error: e.name, message: e.message }; }
  });
} };
"#;

async fn plugin(db: &TestDb, name: &str, permissions: Value) -> PluginManager {
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let m = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let manifest = json!({
        "name": name, "version": "1.0.0", "title": name, "loom_api": "^1", "namespace": name,
        "requires": ["docs@1", "queue@1"], "permissions": permissions,
    });
    m.install(InstallRequest {
        manifest: manifest::parse(&manifest.to_string()).unwrap(),
        source: APPROVER.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    })
    .await
    .unwrap();
    m.enable(name).await.unwrap();
    m
}

async fn run(
    m: &PluginManager,
    f: &Fx,
    plugin: &str,
    user: &str,
    role: &str,
    args: Value,
) -> Value {
    let job = m.registry().job(plugin, "act").unwrap();
    let env = CallEnv::new(
        serve::acting_for(&f.as_(user, role), &job.plugin),
        &NoopHookRunner,
        Phase::Free,
        job.plugin.clone(),
        m.registry(),
    );
    let inv = Invocation::new(job.id, vec![args], Phase::Free.limits(Lane::Interactive));
    serve::invoke(&mut Conn::Pool(&f.db.pool), &env, Lane::Interactive, inv)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_plugin_applies_actions_as_the_person_within_its_grant() {
    skip_without_db!();
    let f = fx().await;
    let name = f.new_expense().await;
    f.act("ann@example.com", "Employee", &name, "Send")
        .await
        .unwrap();

    let m = plugin(
        &f.db,
        "approver",
        json!(["doc:read:WFA Expense", "doc:submit:WFA Expense"]),
    )
    .await;
    // As Ann (an Employee), the transition's role is missing.
    let out = run(
        &m,
        &f,
        "approver",
        "ann@example.com",
        "Employee",
        json!([name, "Approve"]),
    )
    .await;
    assert_eq!(out["error"], "PermissionDenied", "{out}");
    // As Max (a Manager): approved and submitted.
    let out = run(
        &m,
        &f,
        "approver",
        "max@example.com",
        "Manager",
        json!([name, "Approve"]),
    )
    .await;
    assert_eq!(out, json!({ "state": "Approved", "docstatus": 1 }));

    // A plugin without doc:submit can't, whoever it acts for.
    let m = plugin(&f.db, "reader", json!(["doc:read:WFA Expense"])).await;
    let out = run(
        &m,
        &f,
        "reader",
        "max@example.com",
        "Manager",
        json!([name, "Revoke"]),
    )
    .await;
    assert_eq!(out["error"], "PermissionDenied", "{out}");
    assert!(
        out["message"]
            .as_str()
            .unwrap()
            .contains("doc:submit:WFA Expense"),
        "{out}"
    );
}
