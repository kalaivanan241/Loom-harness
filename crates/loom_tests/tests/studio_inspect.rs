//! Loading a Studio session's plugin into its sandbox, and the inspector.

use std::path::Path;

use loom_core::doctype::controller::NoopHookRunner;
use loom_core::doctype::meta::Meta;
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::studio::{workspace, OpenOptions, Studio, StudioConfig};
use loom_plugin::{Invocation, Lane};
use loom_tests::*;
use serde_json::{json, Value};

fn metas() -> Vec<Meta> {
    let m = |v: Value| -> Meta { serde_json::from_value(v).unwrap() };
    vec![
        m(json!({
            "name": "Studio Customer", "module": "Test", "naming_rule": "hash",
            "fields": [{ "fieldname": "customer_name", "fieldtype": "Data", "reqd": true }],
            "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
        })),
        m(json!({
            "name": "Studio Invoice", "module": "Test", "naming_rule": "hash",
            "fields": [
                { "fieldname": "customer", "fieldtype": "Link", "options": "Studio Customer", "reqd": true },
                { "fieldname": "amount", "fieldtype": "Currency" },
                { "fieldname": "due_date", "fieldtype": "Date" }
            ],
            "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }]
        })),
    ]
}

const MANIFEST: &str = r#"{
  "name": "overdue", "version": "0.1.0", "title": "Overdue", "loom_api": "^1", "namespace": "overdue",
  "requires": ["docs@1", "queue@1", "secrets@1", "http@1"],
  "permissions": ["doc:read:Studio Invoice", "secret:api_token", "http:api.example.com"]
}"#;

const SERVER: &str = r#"import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.queue.handle("scan", async () => {
      const invoices = await ctx.docs.list("Studio Invoice", { fields: ["id", "amount"] });
      await ctx.log.info("scanned", { count: invoices.length });
      const token = await ctx.secrets.get("api_token");
      await ctx.http.fetch("https://api.example.com/notify", { method: "POST", headers: { authorization: `Bearer ${token}` } });
      try { await ctx.docs.list("Studio Customer"); } catch { /* not granted */ }
      return invoices.length;
    });
  },
});
"#;

const TESTS: &str = r#"import { expect, it } from "@loom/plugin-test";
it("scans", async (t) => {
  await t.mockHttp("api.example.com", { status: 200, body: {} });
  await t.runJob("scan");
  expect((await t.httpRequests()).length).toBe(1);
});
"#;

#[tokio::test]
async fn a_loaded_plugin_is_inspected_with_its_calls_and_their_permission_checks() {
    skip_without_db!();
    if !Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/plugin-builder/node_modules/esbuild")
        .exists()
    {
        eprintln!("Skipping: run npm ci in packages/plugin-builder");
        return;
    }
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let studio = Studio::new(
        db.pool.clone(),
        registry,
        StudioConfig {
            sample_rows: 3,
            ..StudioConfig::default()
        },
    );
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    for (path, content) in [
        ("plugin.json", MANIFEST),
        ("src/server.ts", SERVER),
        ("tests/scan.test.ts", TESTS),
    ] {
        workspace::write(&db.pool, &id, "Administrator", path, content)
            .await
            .unwrap();
    }
    // Nothing to load before a passing build.
    let err = studio.load(&id, "Administrator").await.unwrap_err();
    assert!(err.to_string().contains("build the plugin first"), "{err}");
    // Builds are typed against the site's DocTypes, as `loom plugin types`
    // makes them: a DocType that doesn't exist is a type error.
    let types = studio.site_types(&id, "Administrator").await.unwrap();
    assert!(
        types.contains("\"Studio Invoice\"") && types.contains("due_date"),
        "{types}"
    );
    workspace::write(
        &db.pool,
        &id,
        "Administrator",
        "src/server.ts",
        &SERVER.replace("\"Studio Customer\"", "\"Studio Nobody\""),
    )
    .await
    .unwrap();
    let built = studio.build(&id, "Administrator").await.unwrap();
    assert_eq!(built["ok"], false);
    assert!(
        built["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("\"Studio Nobody\""),
        "{built}"
    );
    workspace::write(&db.pool, &id, "Administrator", "src/server.ts", SERVER)
        .await
        .unwrap();
    assert_eq!(
        studio.build(&id, "Administrator").await.unwrap()["ok"],
        true
    );
    let out = studio.load(&id, "Administrator").await.unwrap();
    assert_eq!(
        out,
        json!({ "loaded": true, "plugin": "overdue", "error": null })
    );

    let session = studio.session(&id, "Administrator").await.unwrap();
    let token = session.fake_secret("overdue", "api_token").await.unwrap();
    assert!(token.starts_with("fake_api_token_"));

    // Run its job in the sandbox, as a simulator will.
    let sb = &session.sandbox;
    sb.mocks.set("api.example.com", vec![Default::default()]);
    let job = sb.manager.registry().job("overdue", "scan").unwrap();
    let env = CallEnv::new(
        serve::service_user(&sb.system(), &job.plugin),
        &NoopHookRunner,
        Phase::Free,
        job.plugin.clone(),
        sb.manager.registry(),
    );
    let inv = Invocation::new(
        job.id,
        vec![Value::Null, json!({ "jobId": 0, "attempt": 1 })],
        Phase::Free.limits(Lane::Background),
    );
    let n = serve::invoke(&mut Conn::Pool(&sb.pool), &env, Lane::Background, inv)
        .await
        .unwrap();
    assert_eq!(n, 3);
    drop(session);

    let i = studio.inspect(&id, "Administrator").await.unwrap();
    assert_eq!(i["plugin"], "overdue");
    assert_eq!(i["services"][0]["plugin"], "overdue");
    assert_eq!(i["services"][0]["active"], true);
    assert_eq!(
        i["registrations"],
        json!([{ "kind": "job", "key": "scan", "detail": {} }])
    );
    let calls: Vec<(String, String)> = i["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["call"].as_str().unwrap().into(),
                c["outcome"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert!(
        calls.contains(&("docs.list".into(), "ok".into())),
        "{calls:?}"
    );
    assert!(
        calls.contains(&("http.fetch".into(), "ok".into())),
        "{calls:?}"
    );
    let denied = i["calls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["outcome"] == "PermissionDenied")
        .unwrap();
    assert_eq!(denied["call"], "docs.list");
    assert_eq!(denied["permission"], "doc:read:Studio Customer");
    assert_eq!(i["logs"][0]["message"], "scanned");
    assert_eq!(i["usage"]["invocations"], 1);
    assert_eq!(i["usage"]["http_calls"], 1);
    assert_eq!(i["http"][0]["url"], "https://api.example.com/notify");
    // The token went out in the request header, never into the logs.
    assert!(!i["logs"].to_string().contains(&token));

    // The tests, run as a changeset would run them.
    let report = studio.run_tests(&id, "Administrator").await.unwrap();
    assert!(report.passed(), "{report:?}");
    assert_eq!(report.covered, ["job scan"]);
    let i = studio.inspect(&id, "Administrator").await.unwrap();
    assert_eq!(i["tests"]["tests"][0]["passed"], true);
    let kinds: Vec<String> = studio
        .events(&id)
        .await
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().into())
        .collect();
    assert!(
        kinds.ends_with(&["build".into(), "load".into(), "tests".into()]),
        "{kinds:?}"
    );
    studio.close(&id, "Administrator").await.unwrap();
}

const SIM_MANIFEST: &str = r#"{
  "name": "sims", "version": "0.1.0", "title": "Sims", "loom_api": "^1", "namespace": "sims",
  "requires": ["docs@1", "hooks@1", "api@1", "queue@1", "scheduler@1"],
  "permissions": ["doc:read:Studio Invoice", "doc:write:Studio Invoice", "api:auth:/webhook"]
}"#;

const SIM_SERVER: &str = r#"import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.hooks.on("Studio Invoice", "before_save", async (doc) => {
      if (Number(doc.amount) < 0) throw new Error("amount can't be negative");
      return { amount: String(Math.round(Number(doc.amount))) };
    });
    ctx.api.post("/webhook", async (req) => ({ status: 202, body: { got: JSON.parse(req.body ?? "null") } }));
    ctx.queue.handle("double", async (n: number) => n * 2);
    ctx.scheduler.every("tick", "1h", async () => { await ctx.log.info("tick"); });
  },
});
"#;

#[tokio::test]
async fn simulators_drive_the_loaded_plugin() {
    skip_without_db!();
    if !Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/plugin-builder/node_modules/esbuild")
        .exists()
    {
        eprintln!("Skipping: run npm ci in packages/plugin-builder");
        return;
    }
    use loom_plugin::studio::Simulation;
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let studio = Studio::new(
        db.pool.clone(),
        registry,
        StudioConfig {
            sample_rows: 2,
            ..StudioConfig::default()
        },
    );
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let sim = |v: Value| -> Simulation { serde_json::from_value(v).unwrap() };
    // Nothing loaded: a job can't run.
    let err = studio
        .simulate(
            &id,
            "Administrator",
            sim(json!({ "kind": "job", "name": "double" })),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no plugin is loaded"), "{err}");

    for (path, content) in [("plugin.json", SIM_MANIFEST), ("src/server.ts", SIM_SERVER)] {
        workspace::write(&db.pool, &id, "Administrator", path, content)
            .await
            .unwrap();
    }
    let built = studio.build(&id, "Administrator").await.unwrap();
    assert_eq!(built["ok"], true, "{built}");
    assert_eq!(
        studio.load(&id, "Administrator").await.unwrap()["loaded"],
        true
    );
    let session = studio.session(&id, "Administrator").await.unwrap();
    let customer: String = sqlx::query_scalar(&format!(
        "SELECT id FROM {} LIMIT 1",
        loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("Studio Customer"))
    ))
    .fetch_one(&session.sandbox.pool)
    .await
    .unwrap();
    drop(session);
    let run = |v: Value| {
        let studio = &studio;
        let id = id.clone();
        async move { studio.simulate(&id, "Administrator", sim(v)).await.unwrap() }
    };

    // An event: the hook's changes, nothing saved.
    let out = run(json!({ "kind": "event", "doctype": "Studio Invoice", "event": "before_save", "doc": { "amount": 12.6 } })).await;
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["result"]["amount"], "13");
    let out = run(json!({ "kind": "event", "doctype": "Studio Invoice", "event": "before_save", "doc": { "amount": -1 } })).await;
    assert_eq!(out["ok"], false);
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .contains("amount can't be negative"),
        "{out}"
    );

    // A save goes through every hook.
    let out = run(json!({ "kind": "insert", "doctype": "Studio Invoice", "doc": { "customer": customer, "amount": 99.4 } })).await;
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["result"]["amount"], "99.00");
    let name = out["result"]["id"].as_str().unwrap().to_string();
    let out = run(json!({ "kind": "update", "doctype": "Studio Invoice", "name": name, "changes": { "amount": 10.7 } })).await;
    assert_eq!(out["result"]["amount"], "11.00", "{out}");

    // A webhook payload, a job, the clock.
    let out = run(json!({ "kind": "route", "method": "POST", "path": "/webhook", "body": { "event": "paid" } })).await;
    assert_eq!(out["result"]["status"], 202, "{out}");
    assert_eq!(out["result"]["body"], json!({ "got": { "event": "paid" } }));
    let out = run(json!({ "kind": "job", "name": "double", "payload": 21 })).await;
    assert_eq!(out["result"], 42, "{out}");
    let out = run(json!({ "kind": "time", "advance": "3h" })).await;
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(
        out["calls"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["call"] == "log.info")
            .count(),
        3,
        "{out}"
    );
    let i = studio.inspect(&id, "Administrator").await.unwrap();
    assert_eq!(
        i["logs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["message"] == "tick")
            .count(),
        3
    );

    let sims: Vec<Value> = studio
        .events(&id)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e["kind"] == "simulate")
        .collect();
    assert_eq!(sims.len(), 7);
    studio.close(&id, "Administrator").await.unwrap();
}
