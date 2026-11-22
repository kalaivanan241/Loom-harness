//! P2 acceptance test 3: a plugin's ai.tool shows up in the in-app
//! assistant's tools and the MCP server's, runs as the person within the
//! plugin's permissions, and disappears when the plugin is disabled.

use std::sync::Arc;

use loom_core::ai::{self, ToolEnv, ToolSource};
use loom_core::doctype::controller::NoopHookRunner;
use loom_core::doctype::meta::Meta;
use loom_core::script::ScriptLimits;
use loom_plugin::manager::{InstallRequest, JobsOnDisable, ManagerConfig, PluginManager};
use loom_plugin::tools::PluginTools;
use loom_plugin::{manifest, HostConfig, PluginHost};
use loom_tests::*;
use serde_json::json;

const CRM: &str = r#"
export default {
  setup(ctx) {
    ctx.ai.tool("find_customer", {
      description: "Find customers whose name contains some text.",
      input: { type: "object", properties: { text: { type: "string" } }, required: ["text"] },
      readOnly: true,
    }, async ({ text }) => {
      const rows = await ctx.docs.list("Ai Customer", { fields: ["id", "title"] });
      return rows.filter((r) => r.title.includes(text)).map((r) => r.title).sort();
    });
  },
};
"#;

fn customer() -> Meta {
    serde_json::from_value(json!({
        "name": "Ai Customer", "module": "Test", "naming_rule": "hash",
        "fields": [{ "fieldname": "title", "fieldtype": "Data" }],
        "permissions": [{ "role": "Sales", "read": true, "write": true, "create": true }],
    }))
    .unwrap()
}

#[tokio::test]
async fn plugin_tools_come_and_go_in_the_assistant_and_mcp() {
    skip_without_db!();
    let (db, registry) = TestDb::with_doctypes(vec![customer()]).await;
    let admin = system_ctx(&db.pool, registry.clone());
    let meta = registry.get_meta("Ai Customer").await.unwrap();
    for title in ["Acme Ltd", "Globex", "Acme Retail"] {
        loom_core::doctype::controller::insert(
            &admin,
            &meta,
            &mut json!({ "title": title }),
            &noop_hooks(),
        )
        .await
        .unwrap();
    }

    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let plugins = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    let m = json!({
        "name": "crm", "version": "1.0.0", "title": "CRM", "loom_api": "^1", "namespace": "crm",
        "requires": ["ai@1", "docs@1"], "permissions": ["doc:read:Ai Customer"],
    });
    plugins
        .install(InstallRequest {
            manifest: manifest::parse(&m.to_string()).unwrap(),
            source: CRM.into(),
            owned_doctypes: vec![],
            settings: json!({}),
        })
        .await
        .unwrap();
    let mut changed = plugins.subscribe();
    plugins.enable("crm").await.unwrap();
    assert!(changed.try_recv().is_ok());
    let tools: Arc<dyn ToolSource> = Arc::new(PluginTools::new(
        plugins.registry().clone(),
        Arc::new(NoopHookRunner),
    ));

    // Listed for the assistant (with the built-in tools) and over MCP.
    let names = |specs: Vec<ai::ToolSpec>| specs.into_iter().map(|s| s.name).collect::<Vec<_>>();
    let assistant = names(ai::tool_specs_with(Some(tools.as_ref())));
    assert!(
        assistant.contains(&"crm__find_customer".to_string()),
        "{assistant:?}"
    );
    assert!(assistant.contains(&"list_doctypes".to_string()));
    let sales = user_ctx(
        &db.pool,
        registry.clone(),
        "sam@example.com",
        vec!["Sales".into(), "All".into()],
    );
    let mcp =
        loom_mcp::LoomMcp::new(sales.clone(), ScriptLimits::default()).with_tools(tools.clone());
    let listed: Vec<String> = mcp
        .tools()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(
        listed.contains(&"crm__find_customer".to_string()),
        "{listed:?}"
    );

    // It runs as the person, through either.
    let out = mcp
        .run("crm__find_customer", json!({ "text": "Acme" }))
        .await
        .unwrap();
    assert_eq!(out, json!(["Acme Ltd", "Acme Retail"]));
    let err = mcp.run("crm__find_customer", json!({})).await.unwrap_err();
    assert_eq!(err.code, "invalid_input");
    // Someone who can't read customers gets a permission error, though the
    // plugin may read them.
    let clerk = user_ctx(
        &db.pool,
        registry.clone(),
        "clerk@example.com",
        vec!["All".into()],
    );
    let env = ToolEnv {
        ctx: &clerk,
        limits: ScriptLimits::default(),
        session: None,
        tools: Some(tools.clone()),
    };
    let err = ai::call(&env, "crm__find_customer", json!({ "text": "Acme" }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "permission", "{err}");

    // Disabled: gone from both lists, and calling it is an unknown tool.
    plugins.disable("crm", JobsOnDisable::Keep).await.unwrap();
    assert!(changed.try_recv().is_ok());
    assert!(!names(ai::tool_specs_with(Some(tools.as_ref())))
        .contains(&"crm__find_customer".to_string()));
    assert!(!mcp.tools().iter().any(|t| t.name == "crm__find_customer"));
    let err = mcp
        .run("crm__find_customer", json!({ "text": "Acme" }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "unknown_tool");
}
