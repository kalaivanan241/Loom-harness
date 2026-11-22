//! Acceptance test 4 (permissions) through plugin code, and the core
//! services a plugin calls: docs, kv, log, queue, crypto/decimal, another
//! plugin's service, and what a document's transaction refuses.

use std::sync::Arc;

use loom_core::doctype::controller::NoopHookRunner;
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::DocTypeRegistry;
use loom_core::RequestContext;
use loom_plugin::manager::{InstallRequest, ManagerConfig, PluginManager};
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::{manifest, HostConfig, Invocation, Lane, PluginError, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

fn data(name: &str) -> DocFieldMeta {
    DocFieldMeta {
        fieldname: name.into(),
        fieldtype: FieldType::Data,
        ..DocFieldMeta::default()
    }
}

fn clerk_perm() -> DocPermMeta {
    DocPermMeta {
        role: "Clerk".into(),
        read: true,
        write: true,
        create: true,
        delete: true,
        ..DocPermMeta::default()
    }
}

fn meta(name: &str, fields: Vec<DocFieldMeta>, permissions: Vec<DocPermMeta>) -> Meta {
    Meta {
        name: name.into(),
        module: "Test".into(),
        naming_rule: NamingRule::Hash,
        fields,
        permissions,
        ..Meta::default()
    }
}

fn metas() -> Vec<Meta> {
    let salary = DocFieldMeta {
        fieldname: "salary".into(),
        fieldtype: FieldType::Data,
        permlevel: 1,
        ..DocFieldMeta::default()
    };
    vec![
        meta(
            "Pg Employee",
            vec![data("title"), salary],
            vec![clerk_perm()],
        ),
        meta("Pg Note", vec![data("title")], vec![clerk_perm()]),
        meta("Pg Secret", vec![data("title")], vec![clerk_perm()]),
        Meta {
            protected: true,
            ..meta("Pg Locked", vec![data("title")], vec![clerk_perm()])
        },
    ]
}

const DEMO: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";
const caught = async (f) => { try { return await f(); } catch (e) { return { error: e.name, permission: e.permission ?? null, message: e.message }; } };
export default definePlugin({
  setup(ctx) {
    const on = (name, fn) => ctx.queue.handle(name, fn);
    on("read_employee", (name) => ctx.docs.get("Pg Employee", name));
    on("list_employees", () => ctx.docs.list("Pg Employee", { fields: ["title", "salary"], orderBy: "title asc" }));
    on("read_secret", () => caught(() => ctx.docs.get("Pg Secret", "x")));
    on("write_locked", () => caught(() => ctx.docs.insert({ doctype: "Pg Locked", title: "no" })));
    on("write_note", (title) => ctx.docs.insert({ doctype: "Pg Note", title }));
    on("call_http", () => caught(() => ctx.http.fetch("https://example.com")));
    on("enqueue_later", () => caught(() => ctx.queue.enqueue("write_note", "later", { delay: 60 })));
    on("enqueue_now", () => ctx.queue.enqueue("write_note", "now"));
    on("kv", async () => {
      await ctx.kv.set("a:1", { n: 1 });
      await ctx.kv.set("a:2", [2]);
      await ctx.kv.set("b", "x");
      const one = await ctx.kv.get("a:1");
      const listed = (await ctx.kv.list("a:")).map((e) => e.key);
      const deleted = await ctx.kv.delete("a:2");
      return { one, listed, deleted, missing: await ctx.kv.get("a:2") };
    });
    on("log", async () => { await ctx.log.info("hello", { n: 1 }); return null; });
    on("helpers", () => ({
      total: ctx.decimal.add("19.99", "0.01"),
      rounded: ctx.decimal.round("2.345", 2),
      hash: ctx.crypto.sha256("abc").slice(0, 8),
    }));
    on("greet", (who) => ctx.use("greet.hello").hi(who));
    on("undeclared", () => caught(() => ctx.secrets.get("token")));
  },
});
"#;

const GREETER: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.provide("greet.hello", {
      hi: async (name) => ({ text: `hi ${name}`, caller: ctx.caller }),
    });
  },
});
"#;

fn install(name: &str, manifest: Value, source: &str) -> InstallRequest {
    let mut m = json!({ "name": name, "version": "1.0.0", "title": name, "loom_api": "^1", "namespace": name });
    for (k, v) in manifest.as_object().unwrap() {
        m[k] = v.clone();
    }
    InstallRequest {
        manifest: manifest::parse(&m.to_string()).unwrap(),
        source: source.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    }
}

struct Fx {
    db: TestDb,
    registry: Arc<DocTypeRegistry>,
    m: PluginManager,
}

async fn setup() -> Fx {
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let m = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    m.install(install(
        "greet",
        json!({ "provides": [{ "key": "greet.hello", "version": "1.0.0" }] }),
        GREETER,
    ))
    .await
    .unwrap();
    m.install(install(
        "demo",
        json!({
            "requires": ["docs@1", "queue@1", "kv@1", "greet.hello@1"],
            "permissions": ["doc:read:Pg Employee", "doc:write:Pg Note", "doc:read:Pg Note", "doc:write:Pg Locked", "service:greet.hello"],
        }),
        DEMO,
    ))
    .await
    .unwrap();
    m.enable("greet").await.unwrap();
    m.enable("demo").await.unwrap();
    Fx { db, registry, m }
}

fn clerk(db: &TestDb, registry: &Arc<DocTypeRegistry>) -> RequestContext {
    user_ctx(
        &db.pool,
        registry.clone(),
        "clerk@example.com",
        vec!["Clerk".into(), "All".into()],
    )
}

impl Fx {
    /// Run one of demo's job handlers as `person` (or, with `None`, as its
    /// service user), on `conn`, in `phase`.
    async fn run(
        &self,
        person: Option<&RequestContext>,
        conn: &mut Conn<'_>,
        phase: Phase,
        job: &str,
        args: Vec<Value>,
    ) -> Result<Value, PluginError> {
        let handler = self.m.registry().job("demo", job).unwrap();
        let plugin = handler.plugin.clone();
        let ctx = match person {
            Some(p) => serve::acting_for(p, &plugin),
            None => serve::service_user(&system_ctx(&self.db.pool, self.registry.clone()), &plugin),
        };
        let env = CallEnv::new(ctx, &NoopHookRunner, phase, plugin, self.m.registry());
        let inv = Invocation::new(handler.id, args, phase.limits(Lane::Interactive));
        serve::invoke(conn, &env, Lane::Interactive, inv).await
    }
}

async fn seed(db: &TestDb, registry: &Arc<DocTypeRegistry>) -> String {
    let admin = system_ctx(&db.pool, registry.clone());
    let employee = registry.get_meta("Pg Employee").await.unwrap();
    let doc = loom_core::doctype::controller::insert(
        &admin,
        &employee,
        &mut json!({ "title": "Alice", "salary": "9000" }),
        &noop_hooks(),
    )
    .await
    .unwrap();
    doc["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn plugins_see_the_grant_intersected_with_the_person() {
    skip_without_db!();
    let fx = setup().await;
    let (db, registry) = (&fx.db, &fx.registry);
    let alice = seed(db, registry).await;
    let clerk = clerk(db, registry);
    let pool = Conn::Pool(&db.pool);
    let mut pool = pool;

    // Acting for a clerk: the plugin may read employees, the clerk may not
    // see salaries (permlevel 1), so neither does the plugin.
    let doc = fx
        .run(
            Some(&clerk),
            &mut pool,
            Phase::Free,
            "read_employee",
            vec![json!(alice)],
        )
        .await
        .unwrap();
    assert_eq!(doc["title"], "Alice");
    assert!(doc.get("salary").is_none(), "{doc}");
    let list = fx
        .run(
            Some(&clerk),
            &mut pool,
            Phase::Free,
            "list_employees",
            vec![],
        )
        .await
        .unwrap();
    assert!(list[0].get("salary").is_none(), "{list}");

    // As its own service user it sees every field of what it was approved.
    let doc = fx
        .run(
            None,
            &mut pool,
            Phase::Free,
            "read_employee",
            vec![json!(alice)],
        )
        .await
        .unwrap();
    assert_eq!(doc["salary"], "9000");

    // Not approved: a PermissionDenied naming what it needed, either way.
    for person in [Some(&clerk), None] {
        let out = fx
            .run(person, &mut pool, Phase::Free, "read_secret", vec![])
            .await
            .unwrap();
        assert_eq!(out["error"], "PermissionDenied");
        assert_eq!(out["permission"], "doc:read:Pg Secret");
    }

    // A protected DocType is never written, even with an approval for it.
    for person in [Some(&clerk), None] {
        let out = fx
            .run(person, &mut pool, Phase::Free, "write_locked", vec![])
            .await
            .unwrap();
        assert_eq!(out["error"], "PermissionDenied", "{out} ({person:?})");
        assert!(
            out["message"].as_str().unwrap().contains("Pg Locked"),
            "{out}"
        );
    }
}

#[tokio::test]
async fn a_documents_transaction_refuses_outside_calls_and_delays() {
    skip_without_db!();
    let fx = setup().await;
    let (db, registry) = (&fx.db, &fx.registry);
    let clerk = clerk(db, registry);
    let mut tx = db.pool.begin().await.unwrap();
    {
        let mut conn = Conn::Tx(&mut tx);
        let out = fx
            .run(
                Some(&clerk),
                &mut conn,
                Phase::InTransaction,
                "call_http",
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(out["error"], "NotAllowedInTransaction");
        assert!(
            out["message"].as_str().unwrap().contains("after_commit"),
            "{out}"
        );
        let out = fx
            .run(
                Some(&clerk),
                &mut conn,
                Phase::InTransaction,
                "enqueue_later",
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(out["error"], "NotAllowedInTransaction");

        // Writes and plain enqueues join the transaction and roll back with it.
        fx.run(
            Some(&clerk),
            &mut conn,
            Phase::InTransaction,
            "write_note",
            vec![json!("in tx")],
        )
        .await
        .unwrap();
        let job = fx
            .run(
                Some(&clerk),
                &mut conn,
                Phase::InTransaction,
                "enqueue_now",
                vec![],
            )
            .await
            .unwrap();
        assert!(job.as_i64().is_some(), "{job}");
    }
    tx.rollback().await.unwrap();
    let notes_table =
        loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("Pg Note"));
    let notes: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {notes_table}"))
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM \"__job_queue\"")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!((notes, jobs), (0, 0));

    // Outside a transaction, a delayed enqueue is fine and owned by the plugin.
    let mut pool = Conn::Pool(&db.pool);
    let out = fx
        .run(None, &mut pool, Phase::Free, "enqueue_later", vec![])
        .await
        .unwrap();
    assert!(out.as_i64().is_some(), "{out}");
    let (method, owner): (String, String) =
        sqlx::query_as("SELECT method, owner FROM \"__job_queue\"")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        (method.as_str(), owner.as_str()),
        ("plugin:demo/job:write_note", "plugin:demo")
    );
}

#[tokio::test]
async fn kv_log_helpers_and_another_plugins_service() {
    skip_without_db!();
    let fx = setup().await;
    let (db, registry) = (&fx.db, &fx.registry);
    let clerk = clerk(db, registry);
    let mut pool = Conn::Pool(&db.pool);
    let out = fx
        .run(None, &mut pool, Phase::Free, "kv", vec![])
        .await
        .unwrap();
    assert_eq!(
        out,
        json!({ "one": { "n": 1 }, "listed": ["a:1", "a:2"], "deleted": true, "missing": null })
    );

    fx.run(Some(&clerk), &mut pool, Phase::Free, "log", vec![])
        .await
        .unwrap();
    let (level, message, user): (String, String, String) = sqlx::query_as(
        "SELECT level, message, user_email FROM \"__plugin_log\" WHERE plugin = 'demo'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        (level.as_str(), message.as_str(), user.as_str()),
        ("info", "hello", "clerk@example.com")
    );

    let out = fx
        .run(None, &mut pool, Phase::Free, "helpers", vec![])
        .await
        .unwrap();
    assert_eq!(
        out,
        json!({ "total": "20.00", "rounded": "2.35", "hash": "ba7816bf" })
    );

    // The provider runs in its own runtime and sees who called.
    let out = fx
        .run(
            Some(&clerk),
            &mut pool,
            Phase::Free,
            "greet",
            vec![json!("Ann")],
        )
        .await
        .unwrap();
    assert_eq!(
        out,
        json!({ "text": "hi Ann", "caller": { "plugin": "demo", "user": "clerk@example.com" } })
    );

    // A core service missing from requires is refused.
    let out = fx
        .run(None, &mut pool, Phase::Free, "undeclared", vec![])
        .await
        .unwrap();
    assert_eq!(out["error"], "NotDeclared");
}

const VAULT: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.queue.handle("use", async () => {
      const token = await ctx.secrets.get("token");
      await ctx.log.warn("calling with " + token, { token });
      throw new Error("the API refused " + token);
    });
    ctx.queue.handle("other", async () => {
      try { return await ctx.secrets.get("other"); } catch (e) { return { error: e.name, permission: e.permission }; }
    });
    ctx.queue.handle("missing", () => ctx.secrets.get("unset"));
  },
});
"#;

#[tokio::test]
async fn secrets_need_their_permission_and_never_reach_logs_or_errors() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let (key, _) = loom_plugin::secrets::SecretKey::generate();
    let key = Arc::new(key);
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let config = ManagerConfig {
        secret_key: Some(key.clone()),
        ..ManagerConfig::default()
    };
    let m = PluginManager::new(host, db.pool.clone(), config);
    m.install(install(
        "vault",
        json!({ "requires": ["queue@1", "secrets@1"], "permissions": ["secret:token", "secret:unset"] }),
        VAULT,
    ))
    .await
    .unwrap();
    m.enable("vault").await.unwrap();
    loom_plugin::secrets::set(&db.pool, &key, "vault", "token", "tok-12345")
        .await
        .unwrap();
    loom_plugin::secrets::set(&db.pool, &key, "vault", "other", "nope-6789")
        .await
        .unwrap();
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT value FROM \"__plugin_secret\" WHERE name = 'token'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains("tok-12345"));

    let run = |job: &'static str| {
        let (m, db, registry) = (&m, &db, &registry);
        async move {
            let handler = m.registry().job("vault", job).unwrap();
            let ctx = serve::service_user(&system_ctx(&db.pool, registry.clone()), &handler.plugin);
            let env = CallEnv::new(
                ctx,
                &NoopHookRunner,
                Phase::Free,
                handler.plugin.clone(),
                m.registry(),
            );
            let inv = Invocation::new(handler.id, vec![], Phase::Free.limits(Lane::Interactive));
            serve::invoke(&mut Conn::Pool(&db.pool), &env, Lane::Interactive, inv).await
        }
    };

    match run("use").await {
        Err(PluginError::Thrown { message, stack, .. }) => {
            assert_eq!(message, "the API refused ●●●●");
            assert!(!stack.unwrap_or_default().contains("tok-12345"));
        }
        other => panic!("{other:?}"),
    }
    let (message, fields): (String, Value) =
        sqlx::query_as("SELECT message, fields FROM \"__plugin_log\" WHERE plugin = 'vault'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(message, "calling with ●●●●");
    assert_eq!(fields, json!({ "token": "●●●●" }));

    assert_eq!(
        run("other").await.unwrap(),
        json!({ "error": "PermissionDenied", "permission": "secret:other" })
    );
    assert_eq!(run("missing").await.unwrap(), Value::Null);
}
