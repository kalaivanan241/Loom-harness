//! P3.3: the Studio agent gets Studio's tools and no others, and never sees
//! a secret's value, not even the session's fake one.

use std::path::Path;
use std::sync::Arc;

use loom_api::assistant::agent::AgentEvent;
use loom_api::assistant::{Assistant, Block, LlmResponse, ReplayProvider, SessionLimits, Usage};
use loom_core::context::RequestContext;
use loom_core::doctype::meta::Meta;
use loom_plugin::studio::{OpenOptions, Studio, StudioConfig};
use loom_tests::*;
use serde_json::{json, Value};

fn metas() -> Vec<Meta> {
    let m = |v: Value| -> Meta { serde_json::from_value(v).unwrap() };
    vec![m(json!({
        "name": "SA Invoice", "module": "Test", "naming_rule": "hash",
        "fields": [{ "fieldname": "amount", "fieldtype": "Currency" }],
        "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
    }))]
}

const MANIFEST: &str = r#"{
  "name": "leaky", "version": "0.1.0", "title": "Leaky", "loom_api": "^1", "namespace": "leaky",
  "requires": ["docs@1", "secrets@1", "queue@1", "api@1"],
  "permissions": ["doc:read:SA Invoice", "secret:api_token", "api:auth:/leak"]
}"#;

/// Does everything it can to show its secret.
const SERVER: &str = r#"import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.queue.handle("leak", async () => {
      const token = await ctx.secrets.get("api_token");
      await ctx.log.info(`the token is ${token}`, { token });
      return { token };
    });
    ctx.api.get("/leak", async () => ({ status: 200, body: { token: await ctx.secrets.get("api_token") } }));
  },
});
"#;

fn tool(n: usize, name: &str, input: Value) -> LlmResponse {
    LlmResponse {
        content: vec![Block::ToolUse {
            id: format!("t{n}"),
            name: name.into(),
            input,
        }],
        stop_reason: "tool_use".into(),
        usage: Usage {
            input_tokens: 100,
            output_tokens: 20,
        },
    }
}

fn transcript() -> Vec<LlmResponse> {
    let steps = vec![
        ("list_doctypes", json!({})),
        (
            "write_file",
            json!({ "path": "plugin.json", "content": MANIFEST }),
        ),
        (
            "write_file",
            json!({ "path": "src/server.ts", "content": SERVER }),
        ),
        ("build", json!({})),
        ("load", json!({})),
        (
            "run_code",
            json!({ "code": "return await ctx.secrets.get(\"api_token\");" }),
        ),
        (
            "run_code",
            json!({ "code": "throw new Error(\"token: \" + await ctx.secrets.get(\"api_token\"));" }),
        ),
        ("simulate", json!({ "kind": "job", "name": "leak" })),
        (
            "simulate",
            json!({ "kind": "route", "method": "GET", "path": "/leak" }),
        ),
        ("inspect", json!({})),
        ("sdk_reference", json!({ "topic": "SecretsService" })),
    ];
    let mut out: Vec<LlmResponse> = steps
        .into_iter()
        .enumerate()
        .map(|(i, (n, input))| tool(i, n, input))
        .collect();
    out.push(LlmResponse {
        content: vec![Block::Text {
            text: "It works; the token stays hidden.".into(),
        }],
        stop_reason: "end_turn".into(),
        usage: Usage {
            input_tokens: 100,
            output_tokens: 10,
        },
    });
    out
}

#[tokio::test]
async fn the_agent_never_sees_a_secret_and_has_only_studios_tools() {
    skip_without_db!();
    if !Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/plugin-builder/node_modules/esbuild")
        .exists()
    {
        eprintln!("Skipping: run npm ci in packages/plugin-builder");
        return;
    }
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let studio = Arc::new(Studio::new(
        db.pool.clone(),
        registry.clone(),
        StudioConfig {
            sample_rows: 2,
            ..StudioConfig::default()
        },
    ));
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let provider = Arc::new(ReplayProvider::new(transcript()));
    let assistant = Assistant::with_provider(provider.clone(), SessionLimits::default());
    let ctx = RequestContext::new(
        "Administrator".into(),
        vec!["Administrator".into(), "System Manager".into()],
        "test".into(),
        db.pool.clone(),
        registry,
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    loom_api::assistant::studio::message(
        &assistant,
        studio.clone(),
        &ctx,
        &id,
        "Make a plugin that uses my API token.".into(),
        &tx,
    )
    .await
    .unwrap();
    drop(tx);
    let mut results = Vec::new();
    while let Some(e) = rx.recv().await {
        if let AgentEvent::ToolResult {
            name, ok, result, ..
        } = e
        {
            results.push((name, ok, result));
        }
    }
    // Every step ran, and the secret was really used (so its absence below
    // means something): it shows only as a placeholder.
    let failed: Vec<_> = results
        .iter()
        .filter(|(n, ok, _)| !ok && n != "run_code")
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 11);
    let all_results = json!(results.iter().map(|r| &r.2).collect::<Vec<_>>()).to_string();
    assert!(all_results.contains("[secret api_token]"), "{all_results}");

    let session = studio.session(&id, "Administrator").await.unwrap();
    let fakes = session.fake_secret_values();
    assert_eq!(fakes.len(), 1);
    drop(session);

    // Searched for in everything the model was sent…
    let requests = provider.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 12);
    let sent = serde_json::to_string(&requests).unwrap();
    // …the stored conversation…
    let ai = studio
        .ai_session(&id, "Administrator")
        .await
        .unwrap()
        .unwrap();
    let stored: Vec<Value> =
        sqlx::query_scalar("SELECT content FROM \"__ai_message\" WHERE session_id = $1")
            .bind(&ai)
            .fetch_all(&db.pool)
            .await
            .unwrap();
    let stored = json!(stored).to_string();
    // …and Studio's audit log.
    let events = json!(studio.events(&id).await.unwrap()).to_string();
    for fake in &fakes {
        assert!(!sent.contains(fake.as_str()), "the model was sent a secret");
        assert!(
            !stored.contains(fake.as_str()),
            "the transcript holds a secret"
        );
        assert!(
            !events.contains(fake.as_str()),
            "the audit log holds a secret"
        );
        // Not even a prefix long enough to matter.
        assert!(!sent.contains(&fake[..fake.len() - 4]));
    }

    // Exactly Studio's tools. The two DocType lookups share their names with
    // the site's, but here they answer from the sandbox; every other site
    // tool (proposing schema, running scripts…) is absent.
    let names: Vec<String> = requests[0].tools.iter().map(|t| t.name.clone()).collect();
    let studio_tools: Vec<String> = loom_api::assistant::studio::specs()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, studio_tools);
    let site_only: Vec<String> = loom_core::ai::tool_specs()
        .into_iter()
        .map(|s| s.name)
        .filter(|n| n != "list_doctypes" && n != "get_doctype")
        .collect();
    assert!(!site_only.is_empty());
    assert!(names.iter().all(|n| !site_only.contains(n)), "{names:?}");
    let listed = &results.iter().find(|r| r.0 == "list_doctypes").unwrap().2;
    assert_eq!(listed[0]["name"], "SA Invoice", "{listed}");
    assert!(requests[0].system.contains("Plugin Studio"));

    // Every message, tool call and turn is in Studio's audit log.
    let kinds: Vec<String> = studio
        .events(&id)
        .await
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().into())
        .collect();
    assert_eq!(kinds.iter().filter(|k| *k == "agent_tool").count(), 11);
    assert!(kinds.contains(&"agent_message".to_string()) && kinds.last().unwrap() == "agent_turn");
    // What came from the sandbox's data is marked untrusted.
    let ran = &results.iter().find(|r| r.0 == "run_code").unwrap().2;
    assert!(
        ran.get("untrusted_result").is_some() && ran.get("result").is_none(),
        "{ran}"
    );
    let inspected = &results.iter().find(|r| r.0 == "inspect").unwrap().2;
    assert!(inspected.get("untrusted_logs").is_some() && inspected.get("logs").is_none());
    studio.close(&id, "Administrator").await.unwrap();
}

/// The repair loop's budget: the ninth build of a message is refused, and
/// the agent is told to stop and explain.
#[tokio::test]
async fn builds_and_tests_per_message_are_capped() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let studio = Arc::new(Studio::new(
        db.pool.clone(),
        registry.clone(),
        StudioConfig::default(),
    ));
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let mut script: Vec<LlmResponse> = (0..9).map(|i| tool(i, "build", json!({}))).collect();
    script.push(LlmResponse {
        content: vec![Block::Text {
            text: "I'm stuck.".into(),
        }],
        stop_reason: "end_turn".into(),
        usage: Usage::default(),
    });
    let provider = Arc::new(ReplayProvider::new(script));
    let assistant = Assistant::with_provider(provider, SessionLimits::default());
    let ctx = RequestContext::new(
        "Administrator".into(),
        vec!["Administrator".into(), "System Manager".into()],
        "test".into(),
        db.pool.clone(),
        registry,
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    loom_api::assistant::studio::message(
        &assistant,
        studio.clone(),
        &ctx,
        &id,
        "Build it.".into(),
        &tx,
    )
    .await
    .unwrap();
    drop(tx);
    let mut results = Vec::new();
    while let Some(e) = rx.recv().await {
        if let AgentEvent::ToolResult { ok, result, .. } = e {
            results.push((ok, result));
        }
    }
    assert_eq!(results.len(), 9);
    // Eight real builds (each fails: there's no plugin.json yet)…
    assert!(
        results[..8].iter().all(|(ok, r)| *ok && r["ok"] == false),
        "{results:?}"
    );
    // …and the ninth refused.
    assert!(!results[8].0);
    assert_eq!(results[8].1["error"]["code"], "attempts");
    let builds = studio
        .events(&id)
        .await
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "build")
        .count();
    assert_eq!(builds, 8);
    studio.close(&id, "Administrator").await.unwrap();
}

async fn agent_message(
    studio: &Arc<Studio>,
    db: &TestDb,
    registry: Arc<loom_core::doctype::DocTypeRegistry>,
    id: &str,
    script: Vec<LlmResponse>,
) -> (Result<(), String>, Vec<(bool, Value)>) {
    let assistant = Assistant::with_provider(
        Arc::new(ReplayProvider::new(script)),
        SessionLimits::default(),
    );
    let ctx = RequestContext::new(
        "Administrator".into(),
        vec!["Administrator".into(), "System Manager".into()],
        "test".into(),
        db.pool.clone(),
        registry,
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let out = loom_api::assistant::studio::message(
        &assistant,
        studio.clone(),
        &ctx,
        id,
        "Go on.".into(),
        &tx,
    )
    .await;
    drop(tx);
    let mut results = Vec::new();
    while let Some(e) = rx.recv().await {
        if let AgentEvent::ToolResult { ok, result, .. } = e {
            results.push((ok, result));
        }
    }
    (out, results)
}

fn done() -> LlmResponse {
    LlmResponse {
        content: vec![Block::Text {
            text: "Done.".into(),
        }],
        stop_reason: "end_turn".into(),
        usage: Usage::default(),
    }
}

/// Across messages, a session has a total of builds and test runs.
#[tokio::test]
async fn builds_and_tests_per_session_are_capped_too() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let config = StudioConfig {
        agent_max_builds: 3,
        ..StudioConfig::default()
    };
    let studio = Arc::new(Studio::new(db.pool.clone(), registry.clone(), config));
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let two = || {
        vec![
            tool(0, "build", json!({})),
            tool(1, "run_tests", json!({})),
            done(),
        ]
    };
    let (out, first) = agent_message(&studio, &db, registry.clone(), &id, two()).await;
    out.unwrap();
    assert!(
        first
            .iter()
            .all(|(_, r)| r["error"]["code"] != "session_attempts"),
        "{first:?}"
    );
    let (out, second) = agent_message(&studio, &db, registry, &id, two()).await;
    out.unwrap();
    // The third counts; the fourth is over the session's three.
    assert_ne!(
        second[0].1["error"]["code"], "session_attempts",
        "{second:?}"
    );
    assert!(!second[1].0);
    assert_eq!(second[1].1["error"]["code"], "session_attempts");
    assert!(second[1].1["error"]["message"]
        .as_str()
        .unwrap()
        .contains("all 3 of its builds"));
    studio.close(&id, "Administrator").await.unwrap();
}

/// The agent's token and cost budget is the session's, from Studio's
/// configuration, not the site assistant's.
#[tokio::test]
async fn the_agent_stops_at_the_sessions_token_and_cost_budget() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    // Each response below costs 120 tokens; the budget is 300.
    let config = StudioConfig {
        agent_max_tokens: 300,
        ..StudioConfig::default()
    };
    let studio = Arc::new(Studio::new(db.pool.clone(), registry.clone(), config));
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let script: Vec<LlmResponse> = (0..6).map(|i| tool(i, "list_files", json!({}))).collect();
    let (out, results) = agent_message(&studio, &db, registry.clone(), &id, script).await;
    let err = out.unwrap_err();
    assert!(err.contains("token limit (300)"), "{err}");
    assert_eq!(
        results.len(),
        3,
        "it stopped after the third response: {results:?}"
    );
    // The next message is refused at once: the budget is the session's.
    let (out, results) = agent_message(
        &studio,
        &db,
        registry.clone(),
        &id,
        vec![tool(0, "list_files", json!({}))],
    )
    .await;
    assert!(out.unwrap_err().contains("token limit"));
    assert!(results.is_empty());

    // Cost: $0.000001 a token here makes each response $0.00012.
    let config = StudioConfig {
        agent_max_cost_usd: 0.0002,
        ..StudioConfig::default()
    };
    let studio = Arc::new(Studio::new(db.pool.clone(), registry.clone(), config));
    let other = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let assistant = Assistant::with_provider(
        Arc::new(ReplayProvider::new(
            (0..6).map(|i| tool(i, "list_files", json!({}))).collect(),
        )),
        SessionLimits {
            input_cost_per_mtok: 1.0,
            output_cost_per_mtok: 1.0,
            ..SessionLimits::default()
        },
    );
    let ctx = RequestContext::new(
        "Administrator".into(),
        vec!["System Manager".into()],
        "test".into(),
        db.pool.clone(),
        registry,
    );
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let err = loom_api::assistant::studio::message(
        &assistant,
        studio.clone(),
        &ctx,
        &other,
        "Go.".into(),
        &tx,
    )
    .await
    .unwrap_err();
    assert!(err.contains("cost limit"), "{err}");
    studio.close(&id, "Administrator").await.unwrap();
    studio.close(&other, "Administrator").await.unwrap();
}
