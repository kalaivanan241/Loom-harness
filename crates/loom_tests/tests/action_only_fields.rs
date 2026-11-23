//! Fields that change only through actions can't be changed by writing the
//! document: `docstatus` (submit, cancel, amend), `workflow_state` under an
//! active workflow (workflow actions), `amended_from` (amend), and a child
//! row's `docstatus` (its parent's). Each through the HTTP API, as anyone
//! with write permission could try it.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::doctype::meta::Meta;
use loom_core::doctype::RhaiHookRunner;
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_tests::*;
use serde_json::{json, Value};

fn metas() -> Vec<Meta> {
    let perms = json!([{ "role": "System Manager", "read": true, "write": true, "create": true, "submit": true, "cancel": true, "amend": true }]);
    let m = |v: Value| -> Meta { serde_json::from_value(v).unwrap() };
    vec![
        m(json!({
            "name": "AO Line", "module": "Test", "is_child_table": true, "naming_rule": "hash",
            "fields": [{ "fieldname": "item", "fieldtype": "Data" }]
        })),
        m(json!({
            "name": "AO Order", "module": "Test", "naming_rule": "hash", "is_submittable": true,
            "fields": [
                { "fieldname": "title", "fieldtype": "Data" },
                { "fieldname": "lines", "fieldtype": "Table", "options": "AO Line" },
                { "fieldname": "workflow_state", "fieldtype": "Data" }
            ],
            "permissions": perms,
            "workflow": {
                "name": "Order approval", "document_type": "AO Order", "is_active": true,
                "states": [
                    { "state": "Draft", "doc_status": 0 },
                    { "state": "Pending", "doc_status": 0 },
                    { "state": "Approved", "doc_status": 1 }
                ],
                "transitions": [
                    { "state": "Draft", "action": "Send", "next_state": "Pending", "allowed": "System Manager" },
                    { "state": "Pending", "action": "Approve", "next_state": "Approved", "allowed": "System Manager" }
                ]
            }
        })),
        m(json!({
            "name": "AO Note", "module": "Test", "naming_rule": "hash", "is_submittable": true,
            "fields": [{ "fieldname": "title", "fieldtype": "Data" }],
            "permissions": perms
        })),
    ]
}

struct Site {
    db: TestDb,
    app: axum::Router,
    cookie: String,
}

async fn site() -> Site {
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let state = AppState {
        pool: db.pool.clone(),
        registry,
        hook_runner: Arc::new(CompositeHookRunner::without_plugins(RhaiHookRunner::new(
            Arc::new(create_engine()),
            ScriptCache::new(),
        ))),
        plugins: None,
        realtime: RealtimeHub::new(),
        cache: AppCache::new(),
        assistant: Arc::new(loom_api::assistant::Assistant::disabled("tests")),
        studio: None,
        studio_assistant: None,
    };
    let app = build_router(state, None);
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "email": "Administrator", "password": "admin" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let cookie = res.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    Site { db, app, cookie }
}

impl Site {
    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri.replace(' ', "%20"))
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn create(&self, doctype: &str, doc: Value) -> String {
        let (status, out) = self
            .call("POST", &format!("/api/resource/{doctype}"), doc)
            .await;
        assert_eq!(status, StatusCode::CREATED, "{out}");
        out["data"]["id"].as_str().unwrap().to_string()
    }

    async fn get(&self, doctype: &str, name: &str) -> Value {
        self.call(
            "GET",
            &format!("/api/resource/{doctype}/{name}"),
            json!(null),
        )
        .await
        .1["data"]
            .clone()
    }

    /// A PUT that must be refused, saying `why`.
    async fn refused(&self, doctype: &str, name: &str, body: Value, why: &str) {
        let (status, out) = self
            .call(
                "PUT",
                &format!("/api/resource/{doctype}/{name}"),
                body.clone(),
            )
            .await;
        assert!(status.is_client_error(), "{body} was accepted: {out}");
        assert!(out.to_string().contains(why), "{body}: {out}");
    }
}

#[tokio::test]
async fn docstatus_changes_only_through_submit_cancel_and_amend() {
    skip_without_db!();
    let s = site().await;
    // Not as a new document, in any form.
    for sent in [json!(1), json!("1"), json!(1.0), json!(true), json!(2)] {
        let (status, out) = s
            .call(
                "POST",
                "/api/resource/AO Note",
                json!({ "title": "x", "docstatus": sent }),
            )
            .await;
        assert!(
            status.is_client_error(),
            "created with docstatus {sent}: {out}"
        );
    }
    let note = s.create("AO Note", json!({ "title": "x" })).await;
    for sent in [
        json!(1),
        json!("1"),
        json!(" 1 "),
        json!(1.0),
        json!(true),
        json!(2),
    ] {
        s.refused(
            "AO Note",
            &note,
            json!({ "docstatus": sent }),
            "docstatus changes only through submit, cancel and amend",
        )
        .await;
    }
    s.refused(
        "AO Note",
        &note,
        json!({ "docstatus": "submitted" }),
        "docstatus must be 0, 1 or 2",
    )
    .await;
    assert_eq!(s.get("AO Note", &note).await["docstatus"], 0);
    // Sent back unchanged, in any form, it's fine.
    let (status, out) = s
        .call(
            "PUT",
            &format!("/api/resource/AO Note/{note}"),
            json!({ "title": "y", "docstatus": "0" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["data"]["docstatus"], 0);

    // Submitted: not back to draft, nor cancelled, by a write.
    assert_eq!(
        s.call(
            "POST",
            &format!("/api/resource/AO Note/{note}/submit"),
            json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    for sent in [json!(0), json!("0"), json!(false), json!(2)] {
        s.refused(
            "AO Note",
            &note,
            json!({ "docstatus": sent }),
            "docstatus changes only through",
        )
        .await;
    }
    assert_eq!(s.get("AO Note", &note).await["docstatus"], 1);
}

#[tokio::test]
async fn amended_from_is_set_by_amending_only() {
    skip_without_db!();
    let s = site().await;
    let note = s.create("AO Note", json!({ "title": "x" })).await;
    let other = s.create("AO Note", json!({ "title": "y" })).await;
    s.refused(
        "AO Note",
        &note,
        json!({ "amended_from": other }),
        "amended_from is set by amending",
    )
    .await;
    // Given on a new document, it's ignored.
    let made = s
        .create("AO Note", json!({ "title": "z", "amended_from": other }))
        .await;
    assert_eq!(s.get("AO Note", &made).await["amended_from"], Value::Null);
    // Amending sets it, and it stays.
    s.call(
        "POST",
        &format!("/api/resource/AO Note/{note}/submit"),
        json!({}),
    )
    .await;
    s.call(
        "POST",
        &format!("/api/resource/AO Note/{note}/cancel"),
        json!({}),
    )
    .await;
    let (status, amended) = s
        .call(
            "POST",
            &format!("/api/resource/AO Note/{note}/amend"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{amended}");
    let amended = amended["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        s.get("AO Note", &amended).await["amended_from"],
        note.as_str()
    );
    s.refused(
        "AO Note",
        &amended,
        json!({ "amended_from": other }),
        "amended_from is set by amending",
    )
    .await;
    s.refused(
        "AO Note",
        &amended,
        json!({ "amended_from": null }),
        "amended_from is set by amending",
    )
    .await;
}

#[tokio::test]
async fn workflow_state_changes_only_through_workflow_actions() {
    skip_without_db!();
    let s = site().await;
    // A new document starts in the first state, whatever it says.
    let (status, out) = s
        .call(
            "POST",
            "/api/resource/AO Order",
            json!({ "title": "o", "workflow_state": "Approved" }),
        )
        .await;
    assert!(status.is_client_error(), "{out}");
    assert!(
        out.to_string()
            .contains("starts in the workflow's first state (Draft)"),
        "{out}"
    );
    let order = s.create("AO Order", json!({ "title": "o" })).await;
    assert_eq!(s.get("AO Order", &order).await["workflow_state"], "Draft");

    // Not by writing it: that would skip the transition and its role.
    for state in ["Pending", "Approved", ""] {
        s.refused(
            "AO Order",
            &order,
            json!({ "workflow_state": state }),
            "workflow_state changes only through workflow actions",
        )
        .await;
    }
    // Sent back unchanged with an edit: fine.
    let (status, out) = s
        .call(
            "PUT",
            &format!("/api/resource/AO Order/{order}"),
            json!({ "title": "o2", "workflow_state": "Draft" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");

    // Through actions it moves, submitting when the state says so.
    let act = |action: &'static str| {
        let (s, order) = (&s, order.clone());
        async move {
            s.call(
                "POST",
                &format!("/api/resource/AO Order/{order}/workflow"),
                json!({ "action": action }),
            )
            .await
        }
    };
    let (status, out) = act("Approve").await;
    assert!(status.is_client_error(), "Approve from Draft: {out}");
    assert_eq!(act("Send").await.1["data"]["workflow_state"], "Pending");
    let (_, out) = act("Approve").await;
    assert_eq!(out["data"]["workflow_state"], "Approved", "{out}");
    assert_eq!(out["data"]["docstatus"], 1);
    s.refused(
        "AO Order",
        &order,
        json!({ "workflow_state": "Draft" }),
        "workflow_state changes only through workflow actions",
    )
    .await;
}

#[tokio::test]
async fn a_child_rows_docstatus_is_its_parents() {
    skip_without_db!();
    let s = site().await;
    let order = s
        .create(
            "AO Order",
            json!({ "title": "o", "lines": [{ "item": "a", "docstatus": 1 }] }),
        )
        .await;
    let (status, out) = s
        .call(
            "PUT",
            &format!("/api/resource/AO Order/{order}"),
            json!({ "lines": [{ "item": "b", "docstatus": 2 }] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let table = loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("AO Line"));
    let statuses: Vec<i16> =
        sqlx::query_scalar(&format!("SELECT docstatus FROM {table} WHERE parent = $1"))
            .bind(&order)
            .fetch_all(&s.db.pool)
            .await
            .unwrap();
    assert_eq!(statuses, [0]);
}
