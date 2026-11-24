//! P4 security review (docs/fork/PLUGIN_SECURITY.md): probes for what must
//! hold, and regression tests for the findings that were fixed.

use std::path::{Path, PathBuf};

use loom_plugin::harness::{self, Provider, Suite};
use loom_plugin::manifest;
use loom_tests::*;
use serde_json::json;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn suite(m: serde_json::Value, server: &str, tests: &str, providers: Vec<Provider>) -> Suite {
    Suite {
        manifest: manifest::parse(&m.to_string()).unwrap(),
        server_js: server.into(),
        tests_js: tests.into(),
        doctypes: vec![],
        site_doctypes: vec![],
        providers,
    }
}

/// Resource exhaustion the P1 acceptance tests didn't try: a microtask
/// loop, catastrophic regex backtracking and deeply nested JSON. Each is
/// stopped, and the plugin keeps working. (Huge log lines and the breaker
/// are tested in plugin_admin.rs, on a real site.)
#[tokio::test]
async fn exhaustion_is_stopped_and_the_plugin_keeps_working() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = json!({
        "name": "hog", "version": "1.0.0", "title": "Hog", "loom_api": "^1", "namespace": "hog",
        "requires": ["api@1"],
        "permissions": ["api:auth:/micro", "api:auth:/regex", "api:auth:/json", "api:auth:/ok"],
    });
    let server = r#"export default { setup(ctx) {
        ctx.api.get("/micro", async () => { const f = () => Promise.resolve().then(f); f(); await new Promise(() => {}); });
        ctx.api.get("/regex", () => /^(a+)+$/.test("a".repeat(40) + "b"));
        ctx.api.get("/json", () => { try { JSON.parse("[".repeat(2000000)); return "parsed"; } catch (e) { return "refused"; } });
        ctx.api.get("/ok", () => "ok");
    } };"#;
    let tests = r#"import { expect, it } from "@loom/plugin-test";
it("stops a microtask loop", async (t) => {
  expect((await t.request("GET", "/micro")).status).toBe(500);
  expect((await t.request("GET", "/ok")).body).toBe("ok");
});
it("stops catastrophic regex backtracking", async (t) => {
  expect((await t.request("GET", "/regex")).status).toBe(500);
  expect((await t.request("GET", "/ok")).body).toBe("ok");
});
it("survives deeply nested JSON", async (t) => {
  const res = await t.request("GET", "/json");
  expect([200, 500]).toContain(res.status);
  expect((await t.request("GET", "/ok")).body).toBe("ok");
});
export { default } from "@loom/plugin-test/runner";"#;
    let report = harness::run(&db.pool, suite(m, server, tests, vec![]))
        .await
        .unwrap();
    assert!(report.passed(), "{report:#?}");
}

/// A service call made from inside a document's transaction keeps the
/// transaction's rules: the provider can't make outside calls either.
#[tokio::test]
async fn a_service_called_in_a_transaction_cant_reach_outside() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let provider = Provider {
        manifest: manifest::parse(
            &json!({
                "name": "fetcher", "version": "1.0.0", "title": "Fetcher", "loom_api": "^1", "namespace": "fetch",
                "requires": ["http@1", "email@1"], "permissions": ["http:api.example.com", "email:send"],
                "provides": [{ "key": "fetch.it", "version": "1.0.0" }],
            })
            .to_string(),
        )
        .unwrap(),
        server_js: r#"export default { setup(ctx) { ctx.provide("fetch.it", {
            get: async () => (await ctx.http.fetch("https://api.example.com/x")).status,
            mail: async () => (await ctx.email.send({ to: "a@example.com", subject: "x", text: "y" })).id,
        }); } };"#
            .into(),
        doctypes: vec![],
    };
    let m = json!({
        "name": "saver", "version": "1.0.0", "title": "Saver", "loom_api": "^1", "namespace": "saver",
        "requires": ["hooks@1", "fetch.it@1", "queue@1"],
        "permissions": ["service:fetch.it", "doc:read:*", "doc:write:*"],
    });
    let server = r#"export default { setup(ctx) {
        ctx.hooks.on("SAVER Note", "before_save", async (doc) => {
            if (doc.title === "http") await ctx.use("fetch.it").get();
            if (doc.title === "mail") await ctx.use("fetch.it").mail();
        });
        ctx.queue.handle("outside", async () => ctx.use("fetch.it").get());
    } };"#;
    let tests = r#"import { expect, it } from "@loom/plugin-test";
it("refuses HTTP from a provider called in a transaction", async (t) => {
  await expect(t.insert({ doctype: "SAVER Note", title: "http" })).rejects.toThrow("transaction");
  await expect(t.insert({ doctype: "SAVER Note", title: "mail" })).rejects.toThrow("transaction");
  expect(await t.httpRequests()).toEqual([]);
});
it("allows it outside a transaction", async (t) => {
  await t.mockHttp("api.example.com", { status: 204 });
  await t.runJob("outside");
  expect((await t.httpRequests()).length).toBe(1);
});
export { default } from "@loom/plugin-test/runner";"#;
    let mut s = suite(m, server, tests, vec![provider]);
    s.doctypes = vec![serde_json::from_value(json!({
        "name": "SAVER Note", "module": "Saver", "naming_rule": "hash",
        "fields": [{ "fieldname": "title", "fieldtype": "Data" }],
        "permissions": [{ "role": "System Manager", "read": true, "write": true, "create": true }],
    }))
    .unwrap()];
    let report = harness::run(&db.pool, s).await.unwrap();
    assert!(report.passed(), "{report:#?}");
}

/// Finding 2: a build can't read files outside the plugin, whatever the
/// import looks like, and a stylesheet can't run code or reach outside.
#[test]
fn a_build_reads_nothing_outside_the_plugin() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
        || !repo()
            .join("packages/plugin-builder/node_modules/esbuild")
            .exists()
    {
        skip("node and the plugin builder");
        return;
    }
    let root = std::env::temp_dir().join(format!("loom-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    // A "server secret" beside the plugin, and the plugin itself.
    std::fs::create_dir_all(root.join("site")).unwrap();
    std::fs::write(
        root.join("site/site_config.json"),
        r#"{ "encryption_key": "TOP-SECRET-KEY" }"#,
    )
    .unwrap();
    let plugin = root.join("plugin");
    let write = |rel: &str, text: &str| {
        let path = plugin.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let manifest = r#"{ "name": "escape", "version": "1.0.0", "title": "Escape", "loom_api": "^1", "namespace": "escape" }"#;
    let absolute = root.join("site/site_config.json");
    let attempts = [
        format!("// @ts-ignore\nimport cfg from \"{}\";", absolute.display()),
        "// @ts-ignore\nimport cfg from \"../../site/site_config.json\";".to_string(),
        "// @ts-ignore\nimport cfg from \"./lib/../../../site/site_config.json\";".to_string(),
    ];
    let build = || {
        let out = std::process::Command::new("node")
            .arg(repo().join("packages/plugin-builder/build.mjs"))
            .arg(&plugin)
            .arg("--json")
            .output()
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    for attempt in &attempts {
        let _ = std::fs::remove_dir_all(&plugin);
        write("plugin.json", manifest);
        write(
            "src/server.ts",
            &format!("{attempt}\nexport const leaked = cfg;\nexport default {{ setup() {{}} }};\n"),
        );
        let result = build();
        assert_eq!(result["ok"], false, "{attempt} built: {result}");
        assert!(
            result["errors"].to_string().contains("outside the plugin"),
            "{attempt}: {result}"
        );
        let bundle = std::fs::read_to_string(plugin.join("dist/server.js")).unwrap_or_default();
        assert!(!bundle.contains("TOP-SECRET-KEY"));
    }

    // A page's script must be in ui/, and a stylesheet can't load plugins
    // or configs (which run code) or import from outside.
    for (file, text) in [
        (
            "ui/index.html",
            "<script type=\"module\" src=\"../../site/x.ts\"></script>",
        ),
        (
            "ui/styles.css",
            "@import \"tailwindcss\";\n@plugin \"./evil.js\";",
        ),
        (
            "ui/styles.css",
            "@import \"tailwindcss\";\n@config \"../../site/tailwind.config.js\";",
        ),
        (
            "ui/styles.css",
            "@import \"tailwindcss\";\n@import \"../../site/site_config.json\";",
        ),
        ("ui/styles.css", "@import \"tailwindcss\";\n@source \"/\";"),
    ] {
        let _ = std::fs::remove_dir_all(&plugin);
        write("plugin.json", manifest);
        write("src/server.ts", "export default { setup() {} };\n");
        write(file, text);
        let result = build();
        assert_eq!(result["ok"], false, "{file} {text:?} built: {result}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
