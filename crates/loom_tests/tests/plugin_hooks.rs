//! Plugin hooks in real saves: acceptance test 1 (a before_save hook sets a
//! field; gone when disabled, back when re-enabled) and 5 (a throwing hook
//! rolls back the document, its child rows and the hook's own writes; no
//! HTTP inside the transaction), plus ordering, re-entrance and the
//! after_commit outbox row.

use std::sync::Arc;

use loom_core::doctype::controller;
use loom_core::doctype::meta::{DocFieldMeta, DocPermMeta, FieldType, Meta, NamingRule};
use loom_core::doctype::{DocTypeRegistry, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache};
use loom_core::{LoomError, RequestContext};
use loom_plugin::hook_runner::CompositeHookRunner;
use loom_plugin::manager::{InstallRequest, JobsOnDisable, ManagerConfig, PluginManager};
use loom_plugin::{manifest, HostConfig, PluginHost, PoolConfig};
use loom_tests::*;
use serde_json::{json, Value};

fn field(name: &str, fieldtype: FieldType) -> DocFieldMeta {
    DocFieldMeta {
        fieldname: name.into(),
        fieldtype,
        ..DocFieldMeta::default()
    }
}

fn admin_perm() -> Vec<DocPermMeta> {
    vec![DocPermMeta {
        role: "Administrator".into(),
        read: true,
        write: true,
        create: true,
        delete: true,
        ..DocPermMeta::default()
    }]
}

fn metas() -> Vec<Meta> {
    vec![
        Meta {
            name: "Hk Line".into(),
            module: "Test".into(),
            is_child_table: true,
            naming_rule: NamingRule::Hash,
            fields: vec![field("item", FieldType::Data)],
            ..Meta::default()
        },
        Meta {
            name: "Hk Order".into(),
            module: "Test".into(),
            naming_rule: NamingRule::Hash,
            fields: vec![
                field("customer", FieldType::Data),
                field("status", FieldType::Data),
                field("stage", FieldType::Data),
                DocFieldMeta {
                    options: Some("Hk Line".into()),
                    ..field("lines", FieldType::Table)
                },
            ],
            permissions: admin_perm(),
            ..Meta::default()
        },
        Meta {
            name: "Hk Log".into(),
            module: "Test".into(),
            naming_rule: NamingRule::Hash,
            fields: vec![field("title", FieldType::Data)],
            permissions: admin_perm(),
            ..Meta::default()
        },
    ]
}

const PLUGIN: &str = r#"
import { definePlugin } from "@loom/plugin-sdk";
export default definePlugin({
  setup(ctx) {
    ctx.hooks.on("Hk Order", "before_save", (doc) => {
      if (doc.customer === "boom") throw new Error("customer boom is on hold");
      return { status: "checked", stage: `${doc.stage ?? ""}+plugin` };
    });
    ctx.hooks.on("Hk Order", "validate", async (doc) => {
      if (doc.customer === "writes-then-throws") {
        await ctx.docs.insert({ doctype: "Hk Log", title: "written by the hook" });
        throw new Error("rolled back");
      }
      if (doc.customer === "calls-http") await ctx.http.fetch("https://example.com");
    });
    ctx.hooks.on("Hk Order", "after_save", async (doc) => {
      if (doc.customer === "logs") await ctx.docs.insert({ doctype: "Hk Log", title: "order " + doc.customer });
    });
    // A hook on a document the plugin itself saves above: re-entrant.
    ctx.hooks.on("Hk Log", "before_save", (doc) => ({ title: doc.title + " (seen)" }));
    ctx.hooks.on("Hk Order", "after_commit", () => null);
  },
});
"#;

struct Fx {
    db: TestDb,
    registry: Arc<DocTypeRegistry>,
    m: PluginManager,
    hooks: CompositeHookRunner,
}

async fn setup(permissions: Value) -> Fx {
    let (db, registry) = TestDb::with_doctypes(metas()).await;
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    // One runtime, so a re-entrant hook would deadlock if it waited.
    let config = ManagerConfig {
        pool: PoolConfig {
            interactive: 1,
            ..PoolConfig::default()
        },
        ..ManagerConfig::default()
    };
    let m = PluginManager::new(host, db.pool.clone(), config);
    let manifest = json!({
        "name": "hello", "version": "1.0.0", "title": "Hello", "loom_api": "^1", "namespace": "hello",
        "requires": ["hooks@1", "docs@1"],
        "permissions": permissions,
    });
    m.install(InstallRequest {
        manifest: manifest::parse(&manifest.to_string()).unwrap(),
        source: PLUGIN.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    })
    .await
    .unwrap();
    m.enable("hello").await.unwrap();

    let rhai = RhaiHookRunner::new(Arc::new(create_engine()), ScriptCache::new());
    rhai.load_script(
        "Hk Order",
        r#"fn before_save(doc) { #{ stage: "rhai" } }"#.into(),
    )
    .await;
    let hooks = CompositeHookRunner::new(Arc::new(rhai), m.registry().clone());
    Fx {
        db,
        registry,
        m,
        hooks,
    }
}

fn all_permissions() -> Value {
    json!([
        "doc:read:Hk Order",
        "doc:write:Hk Order",
        "doc:read:Hk Log",
        "doc:write:Hk Log"
    ])
}

impl Fx {
    fn admin(&self) -> RequestContext {
        system_ctx(&self.db.pool, self.registry.clone())
    }

    async fn insert(&self, doc: Value) -> Result<Value, LoomError> {
        let meta = self
            .registry
            .get_meta(doc["doctype"].as_str().unwrap())
            .await
            .unwrap();
        controller::insert(&self.admin(), &meta, &mut doc.clone(), &self.hooks).await
    }

    async fn count(&self, doctype: &str) -> i64 {
        let table = loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name(doctype));
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }
}

fn order(customer: &str) -> Value {
    json!({ "doctype": "Hk Order", "customer": customer, "lines": [{ "item": "A" }, { "item": "B" }] })
}

#[tokio::test]
async fn a_before_save_hook_sets_a_field_until_the_plugin_is_disabled() {
    skip_without_db!();
    let fx = setup(all_permissions()).await;

    let saved = fx.insert(order("ann")).await.unwrap();
    assert_eq!(saved["status"], "checked");
    // The DocType's Rhai script ran first.
    assert_eq!(saved["stage"], "rhai+plugin");

    fx.m.disable("hello", JobsOnDisable::Keep).await.unwrap();
    assert!(fx.m.registry().entries_for("hello").is_empty());
    let saved = fx.insert(order("bob")).await.unwrap();
    assert!(saved["status"].is_null(), "{saved}");
    assert_eq!(saved["stage"], "rhai");

    fx.m.enable("hello").await.unwrap();
    let saved = fx.insert(order("cy")).await.unwrap();
    assert_eq!(saved["status"], "checked");
}

#[tokio::test]
async fn a_throwing_hook_rolls_back_the_document_its_rows_and_its_writes() {
    skip_without_db!();
    let fx = setup(all_permissions()).await;

    match fx.insert(order("boom")).await {
        Err(LoomError::Validation(m)) => assert_eq!(m, "customer boom is on hold"),
        other => panic!("{other:?}"),
    }
    match fx.insert(order("writes-then-throws")).await {
        Err(LoomError::Validation(m)) => assert_eq!(m, "rolled back"),
        other => panic!("{other:?}"),
    }
    assert_eq!(fx.count("Hk Order").await, 0);
    assert_eq!(fx.count("Hk Line").await, 0);
    assert_eq!(fx.count("Hk Log").await, 0);

    // No HTTP while the transaction is open.
    match fx.insert(order("calls-http")).await {
        Err(LoomError::Validation(m)) => {
            assert!(
                m.contains("can't be called while the document's transaction is open"),
                "{m}"
            )
        }
        other => panic!("{other:?}"),
    }

    // A write from after_save joins the same transaction, and the plugin's
    // own hook on that write runs re-entrantly.
    fx.insert(order("logs")).await.unwrap();
    let title: String = sqlx::query_scalar(&format!(
        "SELECT title FROM {}",
        loom_core::ident::quote_ident(&loom_core::doctype::doctype_table_name("Hk Log"))
    ))
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(title, "order logs (seen)");
}

#[tokio::test]
async fn a_patch_needs_write_permission() {
    skip_without_db!();
    let fx = setup(json!(["doc:read:Hk Order", "doc:read:Hk Log"])).await;
    match fx.insert(order("ann")).await {
        Err(LoomError::NotGranted { permission, .. }) => {
            assert_eq!(permission, "doc:write:Hk Order")
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn after_commit_writes_one_outbox_row_in_the_documents_transaction() {
    skip_without_db!();
    let fx = setup(all_permissions()).await;
    let rows = || async {
        sqlx::query_as::<_, (String, String)>("SELECT event, doctype FROM \"__outbox\"")
            .fetch_all(&fx.db.pool)
            .await
            .unwrap()
    };
    let _ = fx.insert(order("boom")).await;
    assert!(rows().await.is_empty());
    fx.insert(order("ann")).await.unwrap();
    assert_eq!(
        rows().await,
        [(
            "after_commit:after_save".to_string(),
            "Hk Order".to_string()
        )]
    );
}
