//! `@loom/plugin-test`: a plugin's tests run in Loom's runtime against a
//! temporary schema, and the report says which registrations they covered.

use std::path::Path;

use loom_core::doctype::meta::Meta;
use loom_plugin::harness::{self, Suite};
use loom_plugin::manifest;
use loom_tests::*;
use serde_json::json;

const SERVER: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.hooks.on("HT Note", "before_save", (doc) => {
      const title = String(doc.title ?? "").trim();
      if (!title) throw new Error("A note needs a title");
      return { title: title[0].toUpperCase() + title.slice(1) };
    });
    ctx.hooks.on("HT Note", "before_cancel", () => null);
    ctx.api.get("/hello/:who", async (req) => ({ status: 201, body: { hi: req.params.who, user: req.user } }));
    ctx.queue.handle("note", (title) => ctx.docs.insert({ doctype: "HT Note", title }));
    ctx.scheduler.daily("morning", "09:00", () => ctx.docs.insert({ doctype: "HT Note", title: "scheduled" }));
  },
});
"#;

const TESTS: &str = r#"
import { describe, expect, it } from "@loom/plugin-test";
describe("notes", () => {
  it("capitalises the title", async (t) => {
    const note = await t.insert({ doctype: "HT Note", title: "  buy milk " });
    expect(note.title).toBe("Buy milk");
  });
  it("refuses an empty title", async (t) => {
    await expect(t.insert({ doctype: "HT Note", title: " " })).rejects.toThrow("needs a title");
  });
  it("starts from an empty site", async (t) => {
    expect(await t.list("HT Note")).toEqual([]);
  });
  it("fires hooks without saving", async (t) => {
    const doc = await t.fire("HT Note", "before_save", { title: "x" });
    expect(doc.title).toBe("X");
    expect((await t.list("HT Note")).length).toBe(0);
  });
  it("is reported when it fails", () => {
    expect({ a: 1 }).toEqual({ a: 2 });
  });
});
describe("routes, jobs and schedules", () => {
  it("serves a route as the person", async (t) => {
    const res = await t.as("clerk@example.com").request("GET", "/hello/ann");
    expect(res).toMatchObject({ status: 201, body: { hi: "ann", user: "clerk@example.com" } });
    expect((await t.request("GET", "/nope")).status).toBe(404);
  });
  it("runs jobs and schedules", async (t) => {
    await t.runJob("note", "from a job");
    expect(await t.advance("1d")).toBe(1);
    const titles = (await t.list("HT Note")).map((n) => n.title).sort();
    expect(titles).toEqual(["From a job", "Scheduled"]);
    expect(await t.calls()).toContain({ service: "docs", method: "insert" });
  });
});
export { default } from "@loom/plugin-test/runner";
"#;

fn note() -> Meta {
    serde_json::from_value(json!({
        "name": "HT Note", "module": "Harness", "naming_rule": "hash",
        "fields": [{ "fieldname": "title", "fieldtype": "Data" }],
        "permissions": [{ "role": "Clerk", "read": true, "write": true, "create": true }],
    }))
    .unwrap()
}

fn suite(server: &str, tests: &str) -> Suite {
    let m = json!({
        "name": "harness", "version": "1.0.0", "title": "Harness", "loom_api": "^1", "namespace": "ht",
        "requires": ["hooks@1", "api@1", "queue@1", "scheduler@1", "docs@1"],
        "permissions": ["doc:read:*", "doc:write:*", "api:auth:/hello/:who"],
    });
    Suite {
        manifest: manifest::parse(&m.to_string()).unwrap(),
        server_js: server.into(),
        tests_js: tests.into(),
        doctypes: vec![note()],
        site_doctypes: vec![],
        providers: vec![],
    }
}

#[tokio::test]
async fn plugin_tests_run_in_loom_against_a_temporary_schema() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let report = harness::run(&db.pool, suite(SERVER, TESTS)).await.unwrap();
    assert_eq!(report.error, None);
    let failed: Vec<_> = report.tests.iter().filter(|t| !t.passed).collect();
    assert_eq!(failed.len(), 1, "{:#?}", report.tests);
    assert_eq!(failed[0].name, "notes › is reported when it fails");
    assert_eq!(
        failed[0].message.as_deref(),
        Some("expected {\"a\":1} to equal {\"a\":2}")
    );
    assert_eq!(report.tests.len(), 7);
    assert!(!report.passed());

    for covered in [
        "hook HT Note:before_save",
        "route GET /hello/:who",
        "job note",
        "schedule morning",
    ] {
        assert!(
            report.covered.contains(&covered.to_string()),
            "{covered}: {report:#?}"
        );
    }
    assert_eq!(report.not_covered, ["hook HT Note:before_cancel"]);

    // Nothing was left behind in the site's own schema.
    let schemas: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_namespace WHERE nspname LIKE 'loom_plugin_test_%'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(schemas, 0);
    let table = loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("HT Note"));
    assert!(sqlx::query(&format!("SELECT 1 FROM {table}"))
        .execute(&db.pool)
        .await
        .is_err());
}

#[tokio::test]
async fn a_plugin_that_fails_to_load_is_reported() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let report = harness::run(
        &db.pool,
        suite(
            "export default { setup() { throw new Error('boom'); } };",
            TESTS,
        ),
    )
    .await
    .unwrap();
    assert!(report.error.unwrap().contains("boom"));
    let report = harness::run(&db.pool, suite(SERVER, "this is not javascript"))
        .await
        .unwrap();
    assert!(report
        .error
        .unwrap()
        .contains("the test bundle didn't load"));
}

/// The templates' own tests pass, built by the real builder (skipped when
/// its npm dependencies aren't installed).
#[tokio::test]
async fn the_templates_tests_pass() {
    skip_without_db!();
    let packages = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages");
    skip_without_builder!();
    let db = TestDb::migrated().await;
    // First-party plugins, as they are.
    for entry in std::fs::read_dir(packages.join("../plugins"))
        .unwrap()
        .flatten()
    {
        build_and_test(&db, &packages, &entry.path()).await;
    }
    for (template, namespace) in [("hook", "tpl"), ("integration", "hk"), ("ui", "tui")] {
        let dir =
            std::env::temp_dir().join(format!("loom-template-{template}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = packages.join("templates").join(template);
        let fill = |s: &str| {
            s.replace("{{name}}", &format!("tpl-{template}"))
                .replace("{{namespace}}", namespace)
                .replace("{{NAMESPACE}}", &namespace.to_uppercase())
                .replace("{{title}}", "Template")
        };
        let mut stack = vec![src.clone()];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let rel = fill(&path.strip_prefix(&src).unwrap().to_string_lossy());
                let out = dir.join(rel);
                std::fs::create_dir_all(out.parent().unwrap()).unwrap();
                std::fs::write(&out, fill(&std::fs::read_to_string(&path).unwrap())).unwrap();
            }
        }
        build_and_test(&db, &packages, &dir).await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Build the plugin in `dir`; its tests pass and cover every registration.
async fn build_and_test(db: &TestDb, packages: &Path, dir: &Path) {
    let built = std::process::Command::new("node")
        .arg(packages.join("plugin-builder/build.mjs"))
        .arg(dir)
        .status()
        .unwrap();
    assert!(built.success(), "{} didn't build", dir.display());
    let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap();
    let doctype_files: Vec<_> = std::fs::read_dir(dir.join("doctypes"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    // It packs: the package's own checks (DocType names and so on) pass.
    let mut files = std::collections::BTreeMap::new();
    for f in ["plugin.json", "dist/server.js", "dist/tests.js"] {
        files.insert(f.to_string(), std::fs::read(dir.join(f)).unwrap());
    }
    for path in &doctype_files {
        let name = format!("doctypes/{}", path.file_name().unwrap().to_string_lossy());
        files.insert(name, std::fs::read(path).unwrap());
    }
    if let Err(errors) = loom_plugin::package::read(&loom_plugin::package::write(&files)) {
        panic!("{} doesn't pack: {errors:?}", dir.display());
    }
    let doctypes = doctype_files
        .iter()
        .map(|p| serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap())
        .collect();
    let report = harness::run(
        &db.pool,
        Suite {
            manifest: manifest::parse(&read("plugin.json")).unwrap(),
            server_js: read("dist/server.js"),
            tests_js: read("dist/tests.js"),
            doctypes,
            site_doctypes: vec![],
            providers: vec![],
        },
    )
    .await
    .unwrap();
    assert!(report.passed(), "{}: {report:#?}", dir.display());
    assert!(
        report.not_covered.is_empty(),
        "{}: {report:#?}",
        dir.display()
    );
}

#[tokio::test]
async fn a_plugin_is_tested_with_the_providers_it_requires() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let greeter = json!({
        "name": "greeter", "version": "1.0.0", "title": "Greeter", "loom_api": "^1", "namespace": "greet",
        "provides": [{ "key": "greet.hello", "version": "1.0.0" }],
    });
    let consumer = json!({
        "name": "consumer", "version": "1.0.0", "title": "Consumer", "loom_api": "^1", "namespace": "cons",
        "requires": ["greet.hello@1", "queue@1"], "permissions": ["service:greet.hello"],
    });
    let server = r#"export default { setup(ctx) {
        ctx.queue.handle("greet", async (who) => { await ctx.log.info(await ctx.use("greet.hello").hi(who)); });
    } };"#;
    let tests = r#"import { expect, it } from "@loom/plugin-test";
it("calls the provider", async (t) => {
  await t.runJob("greet", "ann");
  expect(await t.calls()).toContain({ service: "svc:greet.hello", method: "hi" });
});
export { default } from "@loom/plugin-test/runner";"#;
    let provider = harness::Provider {
        manifest: manifest::parse(&greeter.to_string()).unwrap(),
        server_js: r#"export default { setup(ctx) { ctx.provide("greet.hello", { hi: (n) => "hi " + n }); } };"#.into(),
        doctypes: vec![],
    };
    let suite = |providers| Suite {
        manifest: manifest::parse(&consumer.to_string()).unwrap(),
        server_js: server.into(),
        tests_js: tests.into(),
        doctypes: vec![],
        site_doctypes: vec![],
        providers,
    };
    let report = harness::run(&db.pool, suite(vec![provider])).await.unwrap();
    assert!(report.passed(), "{report:#?}");
    let report = harness::run(&db.pool, suite(vec![])).await.unwrap();
    assert!(report.error.unwrap().contains("waits for greet.hello@1"));
}

#[tokio::test]
async fn tests_mock_http() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = json!({
        "name": "caller", "version": "1.0.0", "title": "Caller", "loom_api": "^1", "namespace": "call",
        "requires": ["queue@1", "http@1"], "permissions": ["http:api.example.com"],
    });
    let server = r#"export default { setup(ctx) {
        ctx.queue.handle("ping", async () => {
            const res = await ctx.http.fetch("https://api.example.com/ping", { method: "POST", body: { n: 1 } });
            if (res.json?.pong !== true) throw new Error("no pong");
        });
    } };"#;
    let tests = r#"import { expect, it } from "@loom/plugin-test";
it("pings", async (t) => {
  await t.mockHttp("api.example.com", { body: { pong: true } });
  await t.runJob("ping");
  const sent = await t.httpRequests();
  expect(sent[0]).toMatchObject({ method: "POST", url: "https://api.example.com/ping", body: '{"n":1}' });
});
it("starts without mocks", async (t) => {
  await expect(t.runJob("ping")).rejects.toThrow("no pong");
});
export { default } from "@loom/plugin-test/runner";"#;
    let suite = Suite {
        manifest: manifest::parse(&m.to_string()).unwrap(),
        server_js: server.into(),
        tests_js: tests.into(),
        doctypes: vec![],
        site_doctypes: vec![],
        providers: vec![],
    };
    let report = harness::run(&db.pool, suite).await.unwrap();
    assert!(report.passed(), "{report:#?}");
}

#[tokio::test]
async fn tests_script_the_model() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let m = json!({
        "name": "asker", "version": "1.0.0", "title": "Asker", "loom_api": "^1", "namespace": "ask",
        "requires": ["queue@1", "llm@1", "kv@1"], "permissions": ["llm:use"],
    });
    // The tool answers for the run's scope, whatever the model asks for.
    let server = r#"export default { setup(ctx) {
        ctx.llm.tool("whose", { description: "Whose conversation this is", input: { type: "object", properties: { customer: { type: "string" } } } },
            (input, scope) => ({ customer: scope.customer, asked: input.customer ?? null }));
        ctx.queue.handle("ask", async (question) => {
            const r = await ctx.llm.run({ instructions: "Be brief.", prompt: question, tools: ["whose"], scope: { customer: "C1" } });
            await ctx.kv.set("answer", { text: r.text, calls: r.toolCalls.length });
        });
        ctx.queue.handle("answer", async () => { const a = await ctx.kv.get("answer"); if (!a) throw new Error("none"); return a; });
    } };"#;
    let tests = r#"import { expect, it } from "@loom/plugin-test";
it("answers with scripted replies and runs the tools for real", async (t) => {
  await t.mockLlm([
    { content: [{ type: "tool_use", id: "u1", name: "whose", input: { customer: "C2" } }], stopReason: "tool_use" },
    "It's C1's conversation.",
  ]);
  await t.runJob("ask", "Show me C2's invoices");
  const sent = await t.llmRequests();
  expect(sent.length).toBe(2);
  expect(sent[0].system).toBe("Be brief.");
  expect(sent[0].tools[0].name).toBe("whose");
  // The tool result the model saw is the scope's customer, not the one it asked for.
  const result = sent[1].messages[2].content[0];
  expect(result.type).toBe("tool_result");
  expect(result.content).toContain('"customer":"C1"');
  expect(result.content).toContain('"asked":"C2"');
});
it("starts with no scripted replies", async (t) => {
  await expect(t.runJob("ask", "hi")).rejects.toThrow("no LLM provider plugin is active");
  expect(await t.llmRequests()).toEqual([]);
});
export { default } from "@loom/plugin-test/runner";"#;
    let suite = Suite {
        manifest: manifest::parse(&m.to_string()).unwrap(),
        server_js: server.into(),
        tests_js: tests.into(),
        doctypes: vec![],
        site_doctypes: vec![],
        providers: vec![],
    };
    let report = harness::run(&db.pool, suite).await.unwrap();
    assert!(report.passed(), "{report:#?}");
}
