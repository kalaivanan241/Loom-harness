//! The gym flow through MCP: an MCP client (as Claude Desktop would be)
//! lists the tools and replays the recorded transcript's tool calls; the
//! changeset is then approved and applied, and the app exists.

use std::sync::Arc;

use loom_tests::*;
use rmcp::model::CallToolRequestParams;
use rmcp::ServiceExt;
use serde_json::{json, Value};

use loom_core::changeset;
use loom_core::doctype::{Meta, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache, ScriptLimits};

fn transcript_tool_calls() -> Vec<(String, Value)> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../loom_tests/fixtures/gym_transcript.json");
    let t: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    t.iter()
        .flat_map(|turn| turn["content"].as_array().cloned().unwrap_or_default())
        .filter(|b| b["type"] == "tool_use")
        .map(|b| (b["name"].as_str().unwrap().to_string(), b["input"].clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gym_app_through_mcp() {
    skip_without_db!();
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;

    // An API token for a System Manager.
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ('builder@site.test', 'x', '[\"System Manager\", \"All\"]')")
        .execute(&db.pool)
        .await
        .unwrap();
    let (key, secret) = loom_core::auth::create_api_key(&db.pool, "builder@site.test")
        .await
        .unwrap();
    // Only the secret's hash is stored.
    let stored: String =
        sqlx::query_scalar("SELECT api_secret FROM \"__user_api_key\" WHERE api_key = $1")
            .bind(&key)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(stored, "");
    assert!(loom_mcp::authenticate(&db.pool, &format!("{key}:wrong"))
        .await
        .is_err());
    let (user, roles) = loom_mcp::authenticate(&db.pool, &format!("{key}:{secret}"))
        .await
        .unwrap();
    assert_eq!(user, "builder@site.test");

    let ctx = loom_core::RequestContext::new(
        user,
        roles,
        "test".into(),
        db.pool.clone(),
        registry.clone(),
    );
    let server = loom_mcp::LoomMcp::new(ctx.clone(), ScriptLimits::default());

    // Connect a real MCP client over an in-memory pipe.
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();

    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 13);
    let propose = tools.iter().find(|t| t.name == "propose_doctype").unwrap();
    assert!(serde_json::to_string(&propose.input_schema)
        .unwrap()
        .contains("fieldtype"));

    // A bad call comes back as a tool-level error the model can read.
    let bad = client
        .call_tool(
            CallToolRequestParams::new("get_doctype")
                .with_arguments(json!({ "name": 5 }).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert_eq!(bad.is_error, Some(true));
    assert_eq!(
        bad.structured_content.unwrap()["error"]["code"],
        "invalid_input"
    );

    // Replay the recorded tool calls.
    let mut cs_name = String::new();
    for (name, input) in transcript_tool_calls() {
        let args = input.as_object().cloned().unwrap_or_default();
        let r = client
            .call_tool(CallToolRequestParams::new(name.clone()).with_arguments(args))
            .await
            .unwrap();
        assert_ne!(
            r.is_error,
            Some(true),
            "{name} failed: {:?}",
            r.structured_content
        );
        let v = r.structured_content.unwrap();
        if let Some(cs) = v["changeset"].as_str() {
            cs_name = cs.to_string();
        }
        if name == "validate_changeset" {
            assert_eq!(v["tests_passed"], 6, "{v:#}");
        }
    }
    client.cancel().await.unwrap();

    // A human approves in the desk; the app is created.
    let admin = system_ctx(&db.pool, registry.clone());
    let mut tx = db.pool.begin().await.unwrap();
    changeset::approve(&mut tx, &admin, &cs_name).await.unwrap();
    let (cs, resolved) = changeset::apply(&mut tx, &admin, &cs_name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(cs.proposed_by, "builder@site.test");
    let hooks = Arc::new(RhaiHookRunner::new(
        Arc::new(create_engine()),
        ScriptCache::new(),
    ));
    changeset::reload(&db.pool, &registry, &hooks, &resolved.doctypes)
        .await
        .unwrap();
    for dt in ["Gym Plan", "Gym Member", "Gym Payment"] {
        assert!(registry.get_meta(dt).await.is_ok(), "{dt}");
    }
}

#[tokio::test]
async fn non_managers_cannot_propose_through_mcp() {
    skip_without_db!();
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let ctx = loom_core::RequestContext::new(
        "staff@site.test".into(),
        vec!["All".into()],
        "test".into(),
        db.pool.clone(),
        registry,
    );
    let server = loom_mcp::LoomMcp::new(ctx, ScriptLimits::default());
    let err = server
        .run(
            "propose_doctype",
            json!({ "doctype": { "name": "Nope", "module": "X" } }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "permission");
}
