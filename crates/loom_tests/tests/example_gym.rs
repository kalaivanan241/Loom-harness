//! `examples/gym` is generated, not hand-written: this test builds the gym
//! app through the AI flow (the recorded transcript's tool calls → a
//! changeset → approve → apply) and exports it with `app_files::export_app`.
//! It fails if the committed example is out of date; regenerate with
//!
//!     LOOM_UPDATE_EXAMPLES=1 cargo test -p loom_tests --test example_gym

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use loom_tests::*;
use serde_json::Value;

use loom_core::ai::{self, ToolEnv};
use loom_core::changeset;
use loom_core::doctype::{Meta, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache, ScriptLimits};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read_tree(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n != "README.md") {
                let rel = p.strip_prefix(dir).unwrap().to_string_lossy().to_string();
                out.insert(rel, std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    out
}

/// TOML has no null: compare with null object values removed.
fn strip_nulls(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), strip_nulls(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(strip_nulls).collect()),
        other => other.clone(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn examples_gym_is_the_exported_ai_built_app() {
    skip_without_db!();
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let ctx = system_ctx(&db.pool, registry.clone());
    let env = ToolEnv {
        ctx: &ctx,
        limits: ScriptLimits::default(),
        session: Some("example".into()),
        tools: None,
    };

    // Replay the recorded tool calls.
    let transcript: Vec<Value> = serde_json::from_str(
        &std::fs::read_to_string(repo().join("crates/loom_tests/fixtures/gym_transcript.json"))
            .unwrap(),
    )
    .unwrap();
    let mut cs_name = String::new();
    for block in transcript
        .iter()
        .flat_map(|t| t["content"].as_array().cloned().unwrap_or_default())
    {
        if block["type"] != "tool_use" {
            continue;
        }
        let name = block["name"].as_str().unwrap();
        let result = ai::call(&env, name, block["input"].clone()).await.unwrap();
        if let Some(cs) = result["changeset"].as_str() {
            cs_name = cs.to_string();
        }
    }

    let mut tx = db.pool.begin().await.unwrap();
    changeset::approve(&mut tx, &ctx, &cs_name).await.unwrap();
    let (_, resolved) = changeset::apply(&mut tx, &ctx, &cs_name, false, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let hooks = Arc::new(RhaiHookRunner::new(
        Arc::new(create_engine()),
        ScriptCache::new(),
    ));
    changeset::reload(&db.pool, &registry, &hooks, &resolved.doctypes)
        .await
        .unwrap();

    let tmp = std::env::temp_dir().join(format!("loom-gym-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let exported = loom_core::app_files::export_app(&db.pool, "gym", &tmp)
        .await
        .unwrap();
    assert_eq!(exported.doctypes, ["Gym Member", "Gym Payment", "Gym Plan"]);
    assert_eq!(exported.scripts, 2);

    // The manifest reads back as the installed app entry.
    let installed: Value =
        sqlx::query_scalar("SELECT value FROM \"__site_config\" WHERE key = 'installed_apps'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let entry = installed
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "gym")
        .unwrap();
    let read = loom_core::app_files::read_app_config(&tmp)
        .unwrap()
        .unwrap();
    for key in [
        "name",
        "title",
        "icon",
        "color",
        "modules",
        "workspace",
        "dashboard",
    ] {
        assert_eq!(strip_nulls(&read[key]), strip_nulls(&entry[key]), "{key}");
    }
    // The DocTypes read back as registered.
    for dt in &exported.doctypes {
        let slug = loom_core::doctype::doctype_table_name(dt);
        let file: Meta = serde_json::from_str(
            &std::fs::read_to_string(tmp.join(format!("doctypes/{slug}/{slug}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&file).unwrap(),
            serde_json::to_value(registry.get_meta(dt).await.unwrap()).unwrap()
        );
    }

    let example = repo().join("examples/gym");
    let generated = read_tree(&tmp);
    if std::env::var("LOOM_UPDATE_EXAMPLES").is_ok() {
        for rel in read_tree(&example).keys() {
            std::fs::remove_file(example.join(rel)).unwrap();
        }
        for (rel, text) in &generated {
            let p = example.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
    } else {
        let committed = read_tree(&example);
        assert_eq!(
            committed.keys().collect::<Vec<_>>(),
            generated.keys().collect::<Vec<_>>(),
            "examples/gym is out of date; run with LOOM_UPDATE_EXAMPLES=1"
        );
        for (rel, text) in &generated {
            assert_eq!(
                &committed[rel], text,
                "examples/gym/{rel} is out of date; run with LOOM_UPDATE_EXAMPLES=1"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
