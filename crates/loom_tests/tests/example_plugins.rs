//! The example plugins (examples/plugins) and the first-party ones
//! (plugins/) build, pack, and pass their own tests in Loom's runtime with
//! every route and job covered.
//! whatsapp-assistant runs against a site with the examples/shop app (the
//! Graph API and the model mocked); studio_whatsapp.rs checks Plugin Studio
//! builds exactly its files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use loom_core::doctype::meta::Meta;
use loom_plugin::harness::{self, Report, Suite};
use loom_plugin::{manifest, sdk};
use loom_tests::*;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The shop app's DocTypes: the site the WhatsApp assistant answers about.
fn shop_doctypes() -> Vec<Meta> {
    [
        "customer",
        "item",
        "sales_order_item",
        "sales_order",
        "sales_invoice",
    ]
    .iter()
    .map(|d| {
        let path = repo().join(format!("examples/shop/doctypes/{d}/{d}.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    })
    .collect()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let name = e.file_name();
        if name == "dist" || name == "node_modules" || name == "loom-site.d.ts" {
            continue;
        }
        if e.path().is_dir() {
            copy_dir(&e.path(), &to.join(&name));
        } else {
            std::fs::copy(e.path(), to.join(&name)).unwrap();
        }
    }
}

struct Built {
    report: Report,
    /// Paths under dist/ the build wrote.
    dist: Vec<String>,
    /// What its package holds, by path.
    files: BTreeMap<String, Vec<u8>>,
}

/// Build a temporary copy of the plugin in `folder` (relative to the repo)
/// against a site with `site`'s DocTypes, pack it and run its tests; panics
/// unless they pass and cover every route, job and hook.
async fn build_and_test(folder: &str, site: Vec<Meta>) -> Built {
    let db = TestDb::migrated().await;
    let name = folder.rsplit('/').next().unwrap_or(folder);
    let dir = std::env::temp_dir().join(format!("example-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&repo().join(folder), &dir);

    // Its types, as `loom plugin types` writes them: the site's DocTypes,
    // its own, and its settings.
    let manifest_text = std::fs::read_to_string(dir.join("plugin.json")).unwrap();
    let mut own: BTreeMap<String, String> = BTreeMap::new();
    for e in std::fs::read_dir(dir.join("doctypes")).unwrap().flatten() {
        let rel = format!("doctypes/{}", e.file_name().to_string_lossy());
        own.insert(rel, std::fs::read_to_string(e.path()).unwrap());
    }
    let own_metas: Vec<Meta> = own
        .values()
        .map(|t| serde_json::from_str(t).unwrap())
        .collect();
    let settings = sdk::settings_meta(&manifest_text, |p| own.get(p).map(String::as_str));
    let mut metas = site.clone();
    metas.extend(own_metas.iter().cloned());
    std::fs::write(
        dir.join("loom-site.d.ts"),
        sdk::site_dts(&metas, settings.as_ref()),
    )
    .unwrap();

    let out = std::process::Command::new("node")
        .arg(repo().join("packages/plugin-builder/build.mjs"))
        .arg(&dir)
        .arg("--json")
        .output()
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{name}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(result["ok"], true, "{name}: {:#}", result["errors"]);

    // What `loom plugin pack` packs.
    let files = loom_plugin::package::collect(&dir).unwrap();
    if let Err(errors) = loom_plugin::package::read(&loom_plugin::package::write(&files)) {
        panic!("{name} doesn't pack: {errors:?}");
    }

    let mut dist = Vec::new();
    let mut stack = vec![dir.join("dist")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            } else {
                let rel = e
                    .path()
                    .strip_prefix(&dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                dist.push(rel);
            }
        }
    }
    let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap();
    let report = harness::run(
        &db.pool,
        Suite {
            manifest: manifest::parse(&manifest_text).unwrap(),
            server_js: read("dist/server.js"),
            tests_js: read("dist/tests.js"),
            doctypes: own_metas,
            site_doctypes: site,
            providers: vec![],
        },
    )
    .await
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(report.passed(), "{name}: {report:#?}");
    assert!(report.not_covered.is_empty(), "{name}: {report:#?}");
    Built {
        report,
        dist,
        files,
    }
}

#[tokio::test]
async fn the_whatsapp_assistant_builds_and_its_tests_pass() {
    skip_without_db!();
    skip_without_builder!();
    let built = build_and_test("examples/plugins/whatsapp-assistant", shop_doctypes()).await;
    assert!(built.report.tests.len() >= 20, "{:#?}", built.report);
    for file in [
        "dist/ui/inbox.html",
        "dist/ui/inbox/main.js",
        "dist/ui/inbox/inbox.css",
        "dist/ui/customer-sidebar.js",
    ] {
        assert!(
            built.dist.iter().any(|f| f == file),
            "{file} wasn't built: {:?}",
            built.dist
        );
    }
}

/// The tutorial's plugin (docs/plugins/tutorial.md).
#[tokio::test]
async fn the_tutorials_plugin_builds_and_its_tests_pass() {
    skip_without_db!();
    skip_without_builder!();
    build_and_test("examples/plugins/payment-reminders", shop_doctypes()).await;
}

#[tokio::test]
async fn the_first_party_plugins_build_and_their_tests_pass() {
    skip_without_db!();
    skip_without_builder!();
    for name in loom_plugin::catalog::PLUGINS {
        let built = build_and_test(&format!("plugins/{name}"), vec![]).await;
        catalog_is_current(name, &built.files);
    }
}

/// Every first-party plugin is in the catalog built into Loom, and its
/// package there holds what the plugin builds to now.
/// `LOOM_UPDATE_CATALOG=1` repacks it.
fn catalog_is_current(name: &str, files: &BTreeMap<String, Vec<u8>>) {
    let path = repo().join(format!("crates/loom_plugin/catalog/{name}.loomplugin"));
    if std::env::var("LOOM_UPDATE_CATALOG").is_ok() {
        std::fs::write(&path, loom_plugin::package::write(files)).unwrap();
        return;
    }
    let hint = format!(
        "crates/loom_plugin/catalog/{name}.loomplugin is out of date with plugins/{name}: \
         run `LOOM_UPDATE_CATALOG=1 cargo test -p loom_tests --test example_plugins first_party`"
    );
    let bytes = std::fs::read(&path).unwrap();
    let packed = loom_plugin::package::read(&bytes).unwrap_or_else(|e| panic!("{hint}: {e:?}"));
    let mut packed_files = packed.files.clone();
    packed_files.remove("CHECKSUMS");
    assert_eq!(
        packed_files.keys().collect::<Vec<_>>(),
        files.keys().collect::<Vec<_>>(),
        "{hint}"
    );
    for (file, body) in files {
        assert!(packed_files[file] == *body, "{hint} ({file} differs)");
    }
    assert!(
        loom_plugin::catalog::get(packed.manifest.name()).is_some(),
        "{name} isn't in loom_plugin::catalog"
    );
}

/// The OpenRouter and DeepInfra plugins each carry the OpenAI-compatible
/// chat code (a plugin builds only from its own folder): one copy, twice.
#[test]
fn the_openai_compatible_providers_share_their_chat_code() {
    let read = |p: &str| std::fs::read_to_string(repo().join(p)).unwrap();
    assert_eq!(
        read("plugins/openrouter/src/chat.ts"),
        read("plugins/deepinfra/src/chat.ts"),
        "plugins/openrouter/src/chat.ts and plugins/deepinfra/src/chat.ts differ: change both"
    );
}

/// docs/plugins/tutorial.md shows the payment-reminders plugin: every JSON
/// and TypeScript block in it is in one of the plugin's files, line for
/// line and in order, so the tutorial can't drift from what CI tests.
#[test]
fn the_tutorial_shows_the_tested_plugin() {
    let tutorial = std::fs::read_to_string(repo().join("docs/plugins/tutorial.md")).unwrap();
    let root = repo().join("examples/plugins/payment-reminders");
    let files: Vec<String> = [
        "plugin.json",
        "doctypes/payrem_reminder.json",
        "doctypes/payrem_settings.json",
        "src/server.ts",
        "tests/reminders.test.ts",
    ]
    .iter()
    .map(|f| std::fs::read_to_string(root.join(f)).unwrap())
    .collect();
    let mut checked = 0;
    for block in tutorial.split("```").skip(1).step_by(2) {
        let Some(code) = block
            .strip_prefix("json\n")
            .or_else(|| block.strip_prefix("ts\n"))
        else {
            continue;
        };
        let lines: Vec<&str> = code
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let in_order = |file: &String| {
            let mut rest = file.lines().map(str::trim);
            lines.iter().all(|l| rest.any(|f| f == *l))
        };
        assert!(
            files.iter().any(in_order),
            "this tutorial block isn't in the plugin:\n{code}"
        );
        checked += 1;
    }
    assert!(checked >= 7, "only {checked} blocks checked");
}
