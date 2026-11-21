//! Apps on disk: export an installed app (built in the desk or through a
//! changeset) to files, and read an app's manifest back.
//!
//! Layout, as `loom_cli install-app` and `migrate` expect it:
//!
//! ```text
//! <app>/loom_app.toml              name, title, icon, colour, modules
//! <app>/hooks.toml                 [[workspace]] shortcuts, [[dashboard]] widgets
//! <app>/doctypes/<slug>/<slug>.json        the DocType
//! <app>/doctypes/<slug>/<slug>.rhai        its hook script, if any
//! <app>/doctypes/<slug>/<slug>.tests.json  the script's tests, if any
//! ```

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::changeset::ChangesetOp;
use crate::doctype::meta::{doctype_table_name, Meta};
use crate::error::{LoomError, LoomResult};

/// What [`export_app`] wrote.
#[derive(Debug, Default)]
pub struct ExportedApp {
    pub doctypes: Vec<String>,
    pub scripts: usize,
    pub files: Vec<PathBuf>,
}

fn io(e: impl std::fmt::Display) -> LoomError {
    LoomError::Internal(e.to_string())
}

/// JSON → TOML, dropping nulls (TOML has none).
fn to_toml(v: &Value) -> Option<toml::Value> {
    Some(match v {
        Value::Null => return None,
        Value::Bool(b) => toml::Value::Boolean(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => toml::Value::Integer(i),
            None => toml::Value::Float(n.as_f64()?),
        },
        Value::String(s) => toml::Value::String(s.clone()),
        Value::Array(a) => toml::Value::Array(a.iter().filter_map(to_toml).collect()),
        Value::Object(o) => toml::Value::Table(
            o.iter()
                .filter_map(|(k, v)| Some((k.clone(), to_toml(v)?)))
                .collect(),
        ),
    })
}

fn write(out: &mut ExportedApp, path: PathBuf, contents: String) -> LoomResult<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    std::fs::write(&path, contents).map_err(io)?;
    out.files.push(path);
    Ok(())
}

/// Export the installed app `app` (its manifest, workspace, dashboard,
/// DocTypes, scripts and their tests) into `dir`.
pub async fn export_app(pool: &PgPool, app: &str, dir: &Path) -> LoomResult<ExportedApp> {
    let apps: Value =
        sqlx::query_scalar("SELECT value FROM \"__site_config\" WHERE key = 'installed_apps'")
            .fetch_optional(pool)
            .await?
            .unwrap_or(json!([]));
    let spec = apps
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"] == app))
        .cloned()
        .ok_or_else(|| LoomError::Validation(format!("no installed app '{}'", app)))?;
    let modules: Vec<String> = spec["modules"]
        .as_array()
        .map(|m| {
            m.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let mut out = ExportedApp::default();

    // loom_app.toml
    let mut manifest = Map::new();
    manifest.insert("name".into(), json!(app));
    manifest.insert("version".into(), json!("0.1.0"));
    for key in ["title", "description", "icon", "color"] {
        if let Some(v) = spec.get(key).filter(|v| !v.is_null()) {
            manifest.insert(key.into(), v.clone());
        }
    }
    manifest.insert("modules".into(), json!(modules));
    let manifest = toml::to_string(&to_toml(&json!({ "app": manifest })).unwrap()).map_err(io)?;
    write(&mut out, dir.join("loom_app.toml"), manifest)?;

    // hooks.toml: workspace shortcuts and dashboard widgets
    let mut hooks = Map::new();
    for key in ["workspace", "dashboard"] {
        if let Some(items) = spec
            .get(key)
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
        {
            hooks.insert(key.into(), Value::Array(items.clone()));
        }
    }
    if !hooks.is_empty() {
        let text = toml::to_string(&to_toml(&Value::Object(hooks)).unwrap()).map_err(io)?;
        write(&mut out, dir.join("hooks.toml"), text)?;
    }

    // DocTypes in the app's modules, with their scripts and tests.
    let rows: Vec<(String, Value)> =
        sqlx::query_as("SELECT name, meta FROM \"__doctype\" ORDER BY name")
            .fetch_all(pool)
            .await?;
    let tests = latest_script_tests(pool).await?;
    for (name, meta_json) in rows {
        let meta: Meta = serde_json::from_value(meta_json).map_err(io)?;
        if !modules.contains(&meta.module) {
            continue;
        }
        let slug = doctype_table_name(&name);
        let base = dir.join("doctypes").join(&slug);
        let text = serde_json::to_string_pretty(&meta).map_err(io)? + "\n";
        write(&mut out, base.join(format!("{slug}.json")), text)?;

        let script: Option<String> =
            sqlx::query_scalar("SELECT script FROM \"__script\" WHERE doctype = $1 OR name = $2")
                .bind(&name)
                .bind(&slug)
                .fetch_optional(pool)
                .await?;
        if let Some(script) = script {
            let mut text = script;
            if !text.ends_with('\n') {
                text.push('\n');
            }
            write(&mut out, base.join(format!("{slug}.rhai")), text)?;
            out.scripts += 1;
            if let Some(t) = tests.get(&name).filter(|t| !t.is_null()) {
                let text = serde_json::to_string_pretty(t).map_err(io)? + "\n";
                write(&mut out, base.join(format!("{slug}.tests.json")), text)?;
            }
        }
        out.doctypes.push(name);
    }
    Ok(out)
}

/// The tests of each DocType's script, from the most recently applied
/// changeset that set it.
async fn latest_script_tests(
    pool: &PgPool,
) -> LoomResult<std::collections::HashMap<String, Value>> {
    let mut found = std::collections::HashMap::new();
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM information_schema.tables WHERE table_name = 'changeset')",
    )
    .fetch_one(pool)
    .await?;
    if !exists {
        return Ok(found);
    }
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT operations::jsonb FROM \"changeset\" WHERE status = 'Applied' ORDER BY modified DESC",
    )
    .fetch_all(pool)
    .await?;
    for ops in rows {
        let ops: Vec<ChangesetOp> = serde_json::from_value(ops).unwrap_or_default();
        for op in ops {
            if let ChangesetOp::SetScript { doctype, tests, .. } = op {
                found
                    .entry(doctype)
                    .or_insert_with(|| serde_json::to_value(tests).unwrap_or(Value::Null));
            }
        }
    }
    Ok(found)
}

/// TOML → JSON.
fn to_json(v: &toml::Value) -> Value {
    match v {
        toml::Value::String(s) => json!(s),
        toml::Value::Integer(i) => json!(i),
        toml::Value::Float(f) => json!(f),
        toml::Value::Boolean(b) => json!(b),
        toml::Value::Datetime(d) => json!(d.to_string()),
        toml::Value::Array(a) => Value::Array(a.iter().map(to_json).collect()),
        toml::Value::Table(t) => {
            Value::Object(t.iter().map(|(k, v)| (k.clone(), to_json(v))).collect())
        }
    }
}

/// Read an app directory's manifest (`loom_app.toml` and `hooks.toml`) as
/// the entry stored in the site's `installed_apps`. `None` if the
/// directory has no `loom_app.toml` or it names no app.
pub fn read_app_config(dir: &Path) -> LoomResult<Option<Value>> {
    let manifest = dir.join("loom_app.toml");
    if !manifest.exists() {
        return Ok(None);
    }
    let parsed: toml::Value = std::fs::read_to_string(&manifest)
        .map_err(io)?
        .parse()
        .map_err(io)?;
    let Some(app) = parsed.get("app") else {
        return Ok(None);
    };
    let name = app.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if name.is_empty() {
        return Ok(None);
    }
    let hooks: toml::Value = std::fs::read_to_string(dir.join("hooks.toml"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(toml::Value::Table(Default::default()));
    let list = |key: &str| {
        hooks
            .get(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter(|v| v.is_table())
                    .map(to_json)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let get = |key: &str| app.get(key).map(to_json).unwrap_or(Value::Null);
    Ok(Some(json!({
        "name": name,
        "title": app.get("title").and_then(|v| v.as_str()).unwrap_or(name),
        "icon": get("icon"),
        "color": get("color"),
        "modules": get("modules"),
        "workspace": list("workspace"),
        "dashboard": list("dashboard"),
    })))
}
