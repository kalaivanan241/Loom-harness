//! A Studio session's workspace, and builds in the build sandbox.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use loom_plugin::studio::build::{node_in_sandbox, BuildSandbox};
use loom_plugin::studio::{workspace, OpenOptions, Studio, StudioConfig, StudioError};
use loom_tests::*;
use serde_json::{json, Value};

const MANIFEST: &str = r#"{
  "name": "overdue", "version": "0.1.0", "title": "Overdue", "loom_api": "^1",
  "namespace": "overdue", "requires": ["queue@1"]
}"#;

const SERVER: &str = r#"import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.queue.handle("ping", async () => "pong");
  },
});
"#;

const TESTS: &str = r#"import { expect, it } from "@loom/plugin-test";
it("pings", async (t) => { await t.runJob("ping"); expect(1).toBe(1); });
"#;

async fn studio(db: &TestDb) -> Studio {
    let registry = Arc::new(loom_core::doctype::DocTypeRegistry::new());
    let config = StudioConfig {
        sample_rows: 1,
        ..StudioConfig::default()
    };
    Studio::new(db.pool.clone(), registry, config)
}

#[tokio::test]
async fn the_workspace_keeps_files_in_the_plugins_folders_and_audits_writes() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let studio = studio(&db).await;
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let pool = &db.pool;
    workspace::write(pool, &id, "Administrator", "plugin.json", MANIFEST)
        .await
        .unwrap();
    workspace::write(pool, &id, "Administrator", "src/server.ts", SERVER)
        .await
        .unwrap();
    workspace::edit(
        pool,
        &id,
        "Administrator",
        "src/server.ts",
        "\"pong\"",
        "\"PONG\"",
    )
    .await
    .unwrap();
    assert!(workspace::read(pool, &id, "src/server.ts")
        .await
        .unwrap()
        .contains("\"PONG\""));
    let err = workspace::edit(
        pool,
        &id,
        "Administrator",
        "src/server.ts",
        "nothing like this",
        "x",
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("doesn't contain that text"),
        "{err}"
    );

    for bad in ["dist/server.js", "../secrets.txt", "src/../../x.ts", ".env"] {
        let err = workspace::write(pool, &id, "Administrator", bad, "x")
            .await
            .unwrap_err();
        assert!(matches!(err, StudioError::Refused(_)), "{bad}: {err}");
    }
    let big = "x".repeat(workspace::MAX_FILE_BYTES + 1);
    assert!(
        workspace::write(pool, &id, "Administrator", "src/big.ts", &big)
            .await
            .is_err()
    );

    let listed: Vec<String> = workspace::list(pool, &id)
        .await
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(listed, ["plugin.json", "src/server.ts"]);
    workspace::delete(pool, &id, "Administrator", "plugin.json")
        .await
        .unwrap();
    assert!(workspace::read(pool, &id, "plugin.json").await.is_err());

    // Writes are audited with what was written (not the text itself).
    let writes: Vec<Value> = studio
        .events(&id)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e["kind"] == "write_file")
        .collect();
    assert_eq!(writes.len(), 3);
    assert_eq!(writes[0]["detail"]["path"], "plugin.json");
    assert_eq!(writes[0]["detail"]["sha256"].as_str().unwrap().len(), 64);
    assert!(studio
        .events(&id)
        .await
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "delete_file"));
    studio.close(&id, "Administrator").await.unwrap();
}

#[tokio::test]
async fn builds_run_in_the_sandbox_and_report_structured_errors() {
    skip_without_db!();
    skip_without_builder!();
    let db = TestDb::migrated().await;
    let studio = studio(&db).await;
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    for (path, content) in [
        ("plugin.json", MANIFEST),
        ("src/server.ts", SERVER),
        ("tests/ping.test.ts", TESTS),
    ] {
        workspace::write(&db.pool, &id, "Administrator", path, content)
            .await
            .unwrap();
    }
    let out = studio.build(&id, "Administrator").await.unwrap();
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["outputs"], json!(["dist/server.js", "dist/tests.js"]));
    let session = studio.session(&id, "Administrator").await.unwrap();
    let built = session.last_build.lock().await.clone().unwrap();
    assert!(String::from_utf8_lossy(&built.files["dist/server.js"]).contains("pong"));
    assert!(built.files.contains_key("src/server.ts"));
    drop(session);

    // A type error: reported where it is, and nothing kept.
    workspace::edit(
        &db.pool,
        &id,
        "Administrator",
        "src/server.ts",
        "ctx.queue.handle",
        "ctx.queue.handel",
    )
    .await
    .unwrap();
    let out = studio.build(&id, "Administrator").await.unwrap();
    assert_eq!(out["ok"], false);
    let e = &out["errors"][0];
    assert_eq!(e["file"], "src/server.ts");
    assert_eq!(e["line"], 4);
    assert!(e["code"].as_str().unwrap().starts_with("TS"), "{e}");
    let session = studio.session(&id, "Administrator").await.unwrap();
    assert!(session.last_build.lock().await.is_none());
    drop(session);
    let builds: Vec<Value> = studio
        .events(&id)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e["kind"] == "build")
        .collect();
    assert_eq!(
        builds
            .iter()
            .map(|b| b["detail"]["ok"].clone())
            .collect::<Vec<_>>(),
        [json!(true), json!(false)]
    );
    studio.close(&id, "Administrator").await.unwrap();
}

/// A plugin with many type errors: the whole report comes back, though it
/// is far longer than what a pipe takes at once.
#[tokio::test]
async fn a_long_build_report_arrives_whole() {
    skip_without_db!();
    skip_without_builder!();
    let db = TestDb::migrated().await;
    let studio = studio(&db).await;
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let mut server = String::from("import { definePlugin } from \"@loom/plugin-sdk\";\n");
    for i in 0..300 {
        server.push_str(&format!(
            "export const wrong_{i}: number = \"a string that is not a number, number {i}\";\n"
        ));
    }
    server.push_str("export default definePlugin({ setup() {} });\n");
    for (path, content) in [
        ("plugin.json", MANIFEST),
        ("src/server.ts", server.as_str()),
    ] {
        workspace::write(&db.pool, &id, "Administrator", path, content)
            .await
            .unwrap();
    }
    let out = studio.build(&id, "Administrator").await.unwrap();
    assert_eq!(out["ok"], false);
    let errors = out["errors"].as_array().unwrap();
    assert_eq!(
        errors.len(),
        300,
        "{}",
        &out.to_string()[..300.min(out.to_string().len())]
    );
    assert!(out["errors"].to_string().len() > 16 * 1024);
    assert!(errors.iter().all(|e| e["code"] == "TS2322"));
    studio.close(&id, "Administrator").await.unwrap();
}

/// A DocType that installing would refuse fails the build, with the
/// TypeScript errors, so it's fixed before any test saves a record.
#[tokio::test]
async fn builds_report_doctype_problems() {
    skip_without_db!();
    skip_without_builder!();
    let db = TestDb::migrated().await;
    let studio = studio(&db).await;
    let id = studio
        .open("Administrator", OpenOptions::default())
        .await
        .unwrap();
    let doctype = json!({
        "name": "OVERDUE Note", "module": "Overdue", "naming_rule": "series",
        "fields": [{ "fieldname": "body", "fieldtype": "Text" }],
    });
    for (path, content) in [
        ("plugin.json", MANIFEST.to_string()),
        ("src/server.ts", SERVER.to_string()),
        ("doctypes/overdue_note.json", doctype.to_string()),
    ] {
        workspace::write(&db.pool, &id, "Administrator", path, &content)
            .await
            .unwrap();
    }
    let out = studio.build(&id, "Administrator").await.unwrap();
    assert_eq!(out["ok"], false, "{out}");
    assert_eq!(
        out["errors"],
        json!([{
            "file": "doctypes/overdue_note.json",
            "code": "DOCTYPE",
            "message": "OVERDUE Note: series naming needs an autoname pattern with a counter, such as \"APT-#####\" (gives APT-00001, APT-00002…)"
        }])
    );
    let session = studio.session(&id, "Administrator").await.unwrap();
    assert!(session.last_build.lock().await.is_none());
    drop(session);

    let mut fixed = doctype.clone();
    fixed["autoname"] = json!("NOTE-#####");
    workspace::write(
        &db.pool,
        &id,
        "Administrator",
        "doctypes/overdue_note.json",
        &fixed.to_string(),
    )
    .await
    .unwrap();
    let out = studio.build(&id, "Administrator").await.unwrap();
    assert_eq!(out["ok"], true, "{out}");
    studio.close(&id, "Administrator").await.unwrap();
}

/// What the build sandbox runs can't reach the network, even this
/// machine's own listeners.
#[tokio::test]
async fn the_build_sandbox_has_no_network() {
    skip_without_namespaces!();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { while listener.accept().await.is_ok() {} });
    let probe = format!(
        "require('net').connect({port}, '127.0.0.1').on('connect', () => process.exit(0)).on('error', () => process.exit(3))"
    );
    let run = |sandbox: BuildSandbox| {
        let probe = probe.clone();
        async move {
            let mut cmd = node_in_sandbox(
                &sandbox,
                Path::new("/tmp"),
                Path::new("/tmp"),
                move |_, _| vec!["-e".into(), probe.clone().into()],
            )
            .unwrap();
            cmd.status().await.unwrap().code()
        }
    };
    // Outside the sandbox it connects; inside, it can't.
    assert_eq!(run(BuildSandbox::None).await, Some(0));
    assert_eq!(run(BuildSandbox::Namespace).await, Some(3));
}

#[tokio::test]
async fn a_session_on_an_installed_plugin_starts_from_its_sources() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let files = BTreeMap::from([
        (
            "plugin.json".to_string(),
            MANIFEST.replace("0.1.0", "1.0.0").into_bytes(),
        ),
        (
            "dist/server.js".to_string(),
            b"export default { setup() {} };".to_vec(),
        ),
        ("src/server.ts".to_string(), SERVER.as_bytes().to_vec()),
        ("tests/ping.test.ts".to_string(), TESTS.as_bytes().to_vec()),
    ]);
    let sha = loom_plugin::package::store(&db.pool, &loom_plugin::package::write(&files))
        .await
        .unwrap();
    sqlx::query("INSERT INTO \"__plugin\" (name, namespace, version, state) VALUES ('overdue', 'overdue', '1.0.0', 'enabled')")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO \"__plugin_version\" (plugin, version, manifest, package_sha256) VALUES ('overdue', '1.0.0', '{}', $1)")
        .bind(&sha)
        .execute(&db.pool)
        .await
        .unwrap();
    let studio = studio(&db).await;
    let id = studio
        .open(
            "Administrator",
            OpenOptions {
                plugin: Some("overdue".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let paths: Vec<String> = workspace::list(&db.pool, &id)
        .await
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect();
    // Sources only: no build output, no checksums.
    assert_eq!(
        paths,
        ["plugin.json", "src/server.ts", "tests/ping.test.ts"]
    );
    assert!(workspace::read(&db.pool, &id, "plugin.json")
        .await
        .unwrap()
        .contains("1.0.0"));
    studio.close(&id, "Administrator").await.unwrap();
}
