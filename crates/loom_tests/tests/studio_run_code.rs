//! P3.2: Studio's run_code runs a snippet as the loaded plugin, through the
//! same permission checks: it can do only what the plugin could.

use std::path::Path;

use loom_core::doctype::meta::Meta;
use loom_plugin::studio::{workspace, OpenOptions, Studio, StudioConfig};
use loom_tests::*;
use serde_json::{json, Value};

fn metas() -> Vec<Meta> {
    let m = |v: Value| -> Meta { serde_json::from_value(v).unwrap() };
    let perms = json!([{ "role": "System Manager", "read": true, "write": true, "create": true }]);
    vec![
        m(json!({
            "name": "RC Customer", "module": "Test", "naming_rule": "hash",
            "fields": [{ "fieldname": "customer_name", "fieldtype": "Data", "reqd": true }],
            "permissions": perms
        })),
        m(json!({
            "name": "RC Invoice", "module": "Test", "naming_rule": "hash",
            "fields": [{ "fieldname": "amount", "fieldtype": "Currency" }],
            "permissions": perms
        })),
    ]
}

const MANIFEST: &str = r#"{
  "name": "reader", "version": "0.1.0", "title": "Reader", "loom_api": "^1", "namespace": "reader",
  "requires": ["docs@1", "secrets@1"],
  "permissions": ["doc:read:RC Invoice", "secret:api_token"]
}"#;

const SERVER: &str = r#"import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({ setup() {} });
"#;

async fn loaded() -> Option<(TestDb, Studio, String)> {
    if !Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/plugin-builder/node_modules/esbuild")
        .exists()
    {
        eprintln!("Skipping: run npm ci in packages/plugin-builder");
        return None;
    }
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let studio = Studio::new(
        db.pool.clone(),
        registry,
        StudioConfig {
            sample_rows: 4,
            ..StudioConfig::default()
        },
    );
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    for (path, content) in [("plugin.json", MANIFEST), ("src/server.ts", SERVER)] {
        workspace::write(&db.pool, &id, "Administrator", path, content)
            .await
            .unwrap();
    }
    assert_eq!(
        studio.build(&id, "Administrator").await.unwrap()["ok"],
        true
    );
    assert_eq!(
        studio.load(&id, "Administrator").await.unwrap()["loaded"],
        true
    );
    Some((db, studio, id))
}

#[tokio::test]
async fn run_code_can_do_what_the_plugin_can_and_nothing_else() {
    skip_without_db!();
    let Some((_db, studio, id)) = loaded().await else {
        return;
    };
    let run = |code: &'static str| {
        let (studio, id) = (&studio, id.clone());
        async move { studio.run_code(&id, "Administrator", code).await.unwrap() }
    };

    // A DocType the plugin asked for.
    let out = run(r#"const rows = await ctx.docs.list("RC Invoice"); return rows.length;"#).await;
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["result"], 4);
    assert_eq!(out["calls"][0]["call"], "docs.list");
    assert_eq!(out["calls"][0]["outcome"], "ok");

    // One it didn't: refused, and said why.
    let out = run(r#"return await ctx.docs.list("RC Customer");"#).await;
    assert_eq!(out["ok"], false, "{out}");
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .contains("doc:read:RC Customer"),
        "{out}"
    );
    assert_eq!(out["calls"][0]["outcome"], "PermissionDenied");
    assert_eq!(out["calls"][0]["permission"], "doc:read:RC Customer");
    // Nor can it write what it may only read, or use a service it didn't declare.
    let out = run(r#"return await ctx.docs.insert({ doctype: "RC Invoice", amount: 1 });"#).await;
    assert_eq!(out["calls"][0]["outcome"], "PermissionDenied", "{out}");
    let out = run(r#"return await ctx.queue.enqueue("x");"#).await;
    assert_eq!(out["ok"], false);
    assert_eq!(out["calls"][0]["outcome"], "NotDeclared", "{out}");

    // Its secret is a fake, and even that never comes back.
    let session = studio.session(&id, "Administrator").await.unwrap();
    let fake = session.fake_secret("reader", "api_token").await.unwrap();
    drop(session);
    let out = run(
        r#"const t = await ctx.secrets.get("api_token"); return { token: t, again: "x" + t };"#,
    )
    .await;
    assert_eq!(out["ok"], true, "{out}");
    assert!(!out.to_string().contains(&fake), "{out}");
    assert_eq!(out["result"]["token"], "[secret api_token]");

    // A broken snippet is an error, not a crash.
    let out = run("return (;").await;
    assert_eq!(out["ok"], false);
    assert!(
        out["error"].as_str().unwrap().contains("didn't load"),
        "{out}"
    );

    // It left nothing registered, and each run was audited with what it was refused.
    let session = studio.session(&id, "Administrator").await.unwrap();
    assert!(session
        .sandbox
        .manager
        .registry()
        .job("reader", "studio.run")
        .is_none());
    drop(session);
    let runs: Vec<Value> = studio
        .events(&id)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e["kind"] == "run_code")
        .collect();
    assert_eq!(runs.len(), 6);
    assert_eq!(runs[1]["detail"]["denied"], json!(["doc:read:RC Customer"]));
    assert_eq!(runs[1]["detail"]["sha256"].as_str().unwrap().len(), 64);
    studio.close(&id, "Administrator").await.unwrap();
}

#[tokio::test]
async fn run_code_needs_a_loaded_plugin() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let studio = Studio::new(db.pool.clone(), registry, StudioConfig::default());
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let err = studio
        .run_code(&id, "Administrator", "return 1;")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("build and load it first"), "{err}");
    studio.close(&id, "Administrator").await.unwrap();
}
