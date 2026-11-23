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
/// Pending → (Fast-track, Manager, if amount < 100) → Approved.
/// Approve and Fast-track refuse self-approval.
fn expense() -> Meta {
    serde_json::from_value(json!({
        "name": "WFA Expense", "module": "Test", "naming_rule": "hash", "is_submittable": true,
        "fields": [
            { "fieldname": "title", "fieldtype": "Data" },
            { "fieldname": "amount", "fieldtype": "Currency" },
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
                { "state": "Pending", "action": "Approve", "next_state": "Approved", "allowed": "Manager", "allow_self_approval": false },
                { "state": "Pending", "action": "Fast-track", "next_state": "Approved", "allowed": "Manager", "allow_self_approval": false, "condition": "doc.amount < 100" },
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
        self.expense_by("ann@example.com", &["Employee"], "500")
            .await
    }

    /// A user with several roles.
    fn with_roles(&self, user: &str, roles: &[&str]) -> loom_core::RequestContext {
        let mut all: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
        all.push("All".into());
        user_ctx(&self.db.pool, self.registry.clone(), user, all)
    }

    async fn expense_by(&self, user: &str, roles: &[&str], amount: &str) -> String {
        let owner = self.with_roles(user, roles);
        let doc = controller::insert(
            &owner,
            &self.meta,
            &mut json!({ "title": "Taxi", "amount": amount }),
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
            None,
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

    // Every action is in the document's activity, submits and cancels too.
    let logged: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__activity\" WHERE docname = $1 AND action = 'Workflow'",
    )
    .bind(&name)
    .fetch_one(&f.db.pool)
    .await
    .unwrap_or(-1);
    assert_eq!(logged, 5);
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
        None,
        &NoopHookRunner,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("has no active workflow"), "{err}");
}

/// What a user may do now, as the desk is told.
async fn actions(f: &Fx, ctx: &loom_core::RequestContext, name: &str) -> Vec<String> {
    let mut conn = f.db.pool.acquire().await.unwrap();
    controller::workflow_status_in(&mut conn, ctx, &f.meta, name)
        .await
        .unwrap()
        .transitions
        .into_iter()
        .map(|t| t.action)
        .collect()
}

#[tokio::test]
async fn the_server_lists_only_the_actions_this_user_can_take() {
    skip_without_db!();
    let f = fx().await;
    let ann = f.with_roles("ann@example.com", &["Employee"]);
    let max = f.with_roles("max@example.com", &["Manager"]);
    let cheap = f.expense_by("ann@example.com", &["Employee"], "50").await;
    let dear = f.expense_by("ann@example.com", &["Employee"], "500").await;

    let mut conn = f.db.pool.acquire().await.unwrap();
    let status = controller::workflow_status_in(&mut conn, &ann, &f.meta, &cheap)
        .await
        .unwrap();
    drop(conn);
    assert_eq!((status.state.as_str(), status.doc_status), ("Draft", 0));
    assert_eq!(status.transitions[0].next_state, "Pending");
    assert_eq!(actions(&f, &ann, &cheap).await, ["Send"]);
    // A manager without the Employee role can't send.
    assert!(actions(&f, &max, &cheap).await.is_empty());

    for name in [&cheap, &dear] {
        f.act("ann@example.com", "Employee", name, "Send")
            .await
            .unwrap();
    }
    // The requester has nothing to do while it waits.
    assert!(actions(&f, &ann, &cheap).await.is_empty());
    // The condition decides Fast-track.
    assert_eq!(
        actions(&f, &max, &cheap).await,
        ["Approve", "Fast-track", "Reject"]
    );
    assert_eq!(actions(&f, &max, &dear).await, ["Approve", "Reject"]);
    let err = f
        .act("max@example.com", "Manager", &dear, "Fast-track")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("`doc.amount < 100` is false"),
        "{err}"
    );
    let doc = f
        .act("max@example.com", "Manager", &cheap, "Fast-track")
        .await
        .unwrap();
    assert_eq!(doc["docstatus"], 1);

    // Approved and submitted: only a manager may revoke.
    assert_eq!(actions(&f, &max, &cheap).await, ["Revoke"]);
    assert!(actions(&f, &ann, &cheap).await.is_empty());
}

#[tokio::test]
async fn the_creator_cannot_approve_their_own_document() {
    skip_without_db!();
    let f = fx().await;
    // Sam both requests and approves.
    let sam = f.with_roles("sam@example.com", &["Employee", "Manager"]);
    let name = f
        .expense_by("sam@example.com", &["Employee", "Manager"], "50")
        .await;
    controller::apply_workflow_action(&sam, &f.meta, &name, "Send", None, &NoopHookRunner)
        .await
        .unwrap();

    // Not offered, and refused if tried; rejecting is still theirs to do.
    assert_eq!(actions(&f, &sam, &name).await, ["Reject"]);
    for action in ["Approve", "Fast-track"] {
        let err =
            controller::apply_workflow_action(&sam, &f.meta, &name, action, None, &NoopHookRunner)
                .await
                .unwrap_err();
        assert!(matches!(err, LoomError::PermissionDenied(_)), "{err}");
        assert!(err.to_string().contains("document's creator"), "{err}");
    }
    // Plain Submit can't get round it either: there's no Submit transition.
    assert!(controller::submit(&sam, &f.meta, &name, &NoopHookRunner)
        .await
        .is_err());
    // Someone else can.
    let doc = f
        .act("max@example.com", "Manager", &name, "Approve")
        .await
        .unwrap();
    assert_eq!(doc["workflow_state"], "Approved");
}

#[tokio::test]
async fn an_action_and_its_comment_go_in_the_timeline() {
    skip_without_db!();
    let f = fx().await;
    let name = f.new_expense().await;
    let ann = f.with_roles("ann@example.com", &["Employee"]);
    controller::apply_workflow_action(
        &ann,
        &f.meta,
        &name,
        "Send",
        Some("  Receipts attached  "),
        &NoopHookRunner,
    )
    .await
    .unwrap();
    let max = f.with_roles("max@example.com", &["Manager"]);
    controller::apply_workflow_action(&max, &f.meta, &name, "Approve", None, &NoopHookRunner)
        .await
        .unwrap();

    let entries: Vec<(String, Value)> = sqlx::query_as(
        "SELECT user_email, data FROM \"__activity\" WHERE docname = $1 AND action = 'Workflow' ORDER BY id",
    )
    .bind(&name)
    .fetch_all(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].0, "ann@example.com");
    assert_eq!(
        entries[0].1,
        json!({ "action": "Send", "from": "Draft", "to": "Pending", "comment": "Receipts attached" })
    );
    assert_eq!(entries[1].0, "max@example.com");
    assert_eq!(
        entries[1].1,
        json!({ "action": "Approve", "from": "Pending", "to": "Approved" })
    );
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
