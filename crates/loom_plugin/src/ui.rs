//! Plugin pages and widgets (`ctx.ui.page`, `ctx.ui.widget`): files from a
//! package's `dist/ui/`, shown in the desk in a sandboxed iframe with an
//! opaque origin. The files are public and versioned, served from
//! `/api/plugin-ui/<namespace>/<version>/<file>` with CORS `*` (a null-origin
//! document loads module scripts with CORS) and a CSP that allows only the
//! plugin UI origin's own scripts and no network access: a page gets data
//! only through the desk's bridge, which runs [`bridge`] as the person using
//! the desk, within the plugin's grant.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use loom_core::doctype::controller::HookRunner;
use loom_core::RequestContext;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::error::HostError;
use crate::registry::{ActivePlugin, Registry};
use crate::runtime::HostRequest;
use crate::serve::{self, CallEnv, Conn, Phase};

/// The site setting naming a separate origin for plugin UI files, e.g.
/// `https://plugins.example.com`. Without it they come from the site's host.
pub const ORIGIN_SETTING: &str = "plugin_ui_origin";
const CACHED_PACKAGES: usize = 32;

/// The desk's areas a trusted plugin's module can be mounted in.
pub const SLOTS: &[&str] = &[
    "form.sidebar",
    "form.header.actions",
    "list.row.actions",
    "navbar.right",
];

/// What a page may ask the desk for, as host calls: reads only, of the
/// DocTypes in its `ui:read:<DocType>` permissions. A page changes data
/// through its plugin's own routes, where its server code decides.
pub const BRIDGE_CALLS: &[(&str, &str)] = &[("docs", "get"), ("docs", "list"), ("docs", "count")];

/// A path inside `dist/ui/`: words of letters, digits, `-_.`, no `..`.
pub fn valid_file(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 200
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

pub fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// The CSP for a page or widget document. `origin` is where the plugin UI
/// files are served from; `ancestor` the desk's origin, when known.
pub fn csp(origin: &str, ancestor: Option<&str>) -> String {
    let mut policy = format!(
        "default-src 'none'; script-src {origin}; style-src {origin} 'unsafe-inline'; \
         img-src {origin} data: blob:; font-src {origin} data:; media-src {origin}; \
         connect-src 'none'; form-action 'none'; base-uri 'none'; \
         sandbox allow-scripts"
    );
    if let Some(a) = ancestor {
        policy.push_str(&format!("; frame-ancestors {a}"));
    }
    policy
}

/// The separate plugin UI origin, if the site has one.
pub async fn configured_origin(pool: &PgPool) -> Option<String> {
    let v: Option<Value> = sqlx::query_scalar("SELECT value FROM \"__site_config\" WHERE key = $1")
        .bind(ORIGIN_SETTING)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    v.and_then(|v| v.as_str().map(|s| s.trim_end_matches('/').to_string()))
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
}

type Files = Arc<BTreeMap<String, Vec<u8>>>;

static CACHE: Mutex<Option<HashMap<String, Files>>> = Mutex::new(None);

/// `dist/ui/<path>` of `namespace`'s installed `version`, if it exists.
pub async fn file(
    pool: &PgPool,
    namespace: &str,
    version: &str,
    path: &str,
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    if !valid_file(path) {
        return Ok(None);
    }
    let sha: Option<String> = sqlx::query_scalar(
        "SELECT package_sha256 FROM \"__plugin_version\" WHERE manifest->>'namespace' = $1 AND version = $2",
    )
    .bind(namespace)
    .bind(version)
    .fetch_optional(pool)
    .await?;
    let Some(sha) = sha else {
        return Ok(None);
    };
    let cached = CACHE
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .get(&sha)
        .cloned();
    let files = match cached {
        Some(f) => f,
        None => {
            let mut conn = pool.acquire().await?;
            let Some(bytes) = crate::package::load(&mut conn, &sha).await? else {
                return Ok(None);
            };
            let Ok(pkg) = crate::package::read(&bytes) else {
                return Ok(None);
            };
            let ui: BTreeMap<String, Vec<u8>> = pkg
                .files
                .into_iter()
                .filter_map(|(p, b)| Some((p.strip_prefix("dist/ui/")?.to_string(), b)))
                .collect();
            let ui = Arc::new(ui);
            let mut cache = CACHE.lock().unwrap();
            let cache = cache.get_or_insert_with(HashMap::new);
            if cache.len() >= CACHED_PACKAGES {
                cache.clear();
            }
            cache.insert(sha, ui.clone());
            ui
        }
    };
    Ok(files.get(path).cloned())
}

/// The pages and widgets running in this process, for the desk.
pub fn entries(registry: &Registry) -> Vec<Value> {
    registry
        .ui_entries()
        .into_iter()
        .map(|e| {
            let m = &e.plugin.manifest;
            json!({
                "plugin": m.name(),
                "namespace": m.namespace(),
                "version": m.version.to_string(),
                "kind": e.kind.as_str(),
                "key": e.key,
                "title": e.title,
                "entry": e.entry,
                "size": e.size,
            })
        })
        .collect()
}

/// A page's data call (`docs.list`, …), made by the desk for the person
/// using it: the same checks as the plugin's own server code, acting as
/// that person within the plugin's grant. Only plugins with a page or
/// widget may be called this way.
#[allow(clippy::too_many_arguments)]
pub async fn bridge(
    pool: &PgPool,
    user: &RequestContext,
    hooks: &dyn HookRunner,
    registry: &Registry,
    plugin: &Arc<ActivePlugin>,
    service: &str,
    method: &str,
    args: Vec<Value>,
) -> Result<Value, HostError> {
    if !BRIDGE_CALLS.contains(&(service, method)) {
        return Err(HostError::new(
            "NotFound",
            format!("a page can't call {service}.{method}"),
        ));
    }
    let has_ui = registry
        .ui_entries()
        .iter()
        .any(|e| e.plugin.name() == plugin.name());
    if !has_ui {
        return Err(HostError::new(
            "NotFound",
            format!("{} has no pages or widgets", plugin.name()),
        ));
    }
    let doctype = args.first().and_then(Value::as_str).unwrap_or_default();
    let perm = crate::permission::Permission::UiRead(doctype.to_string());
    if !plugin.manifest.permissions.contains(&perm) {
        return Err(HostError::not_granted(
            perm.to_string(),
            format!(
                "its pages may read {doctype} only with \"{perm}\" in permissions in plugin.json"
            ),
        ));
    }
    let env = CallEnv::new(
        serve::acting_for(user, plugin),
        hooks,
        Phase::Free,
        plugin.clone(),
        registry,
    );
    let request = HostRequest {
        service: service.into(),
        method: method.into(),
        args,
    };
    serve::serve(&mut Conn::Pool(pool), &env, &request).await
}

/// What a page's navigation report did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Navigated {
    /// The plugin was disabled.
    Disabled,
    /// Recorded, and the System Managers told; the plugin keeps running.
    Reported,
    /// The plugin has no such running page or widget (or was disabled).
    Unknown,
}

/// A plugin's page loaded a second document in its frame: it navigated
/// away from the plugin's files (or reloaded), which pages must not do.
///
/// The report comes from a browser and can't be verified, so only a
/// System Manager's desk (`can_disable`) disables the plugin at once.
/// Anyone else's is audited and the System Managers are told (once an hour
/// per plugin), so that no signed-in person can disable plugins at will.
pub async fn navigated_away(
    pool: &PgPool,
    registry: &Registry,
    plugin: &str,
    key: &str,
    user: &str,
    can_disable: bool,
) -> sqlx::Result<Navigated> {
    let shown = registry.ui_entries().iter().any(|e| {
        e.plugin.name() == plugin && e.key == key && matches!(e.kind.as_str(), "page" | "widget")
    });
    if !shown {
        return Ok(Navigated::Unknown);
    }
    if !can_disable {
        let recent: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM \"__plugin_audit\" WHERE plugin = $1 AND action = 'ui_navigated_reported' \
             AND created > NOW() - INTERVAL '1 hour')",
        )
        .bind(plugin)
        .fetch_one(pool)
        .await?;
        sqlx::query(
            "INSERT INTO \"__plugin_audit\" (plugin, action, user_email, detail) VALUES ($1, 'ui_navigated_reported', $2, $3)",
        )
        .bind(plugin)
        .bind(user)
        .bind(json!({ "key": key }))
        .execute(pool)
        .await?;
        if !recent {
            for manager in loom_core::auth::users_with_role(pool, "System Manager").await {
                sqlx::query(
                    "INSERT INTO \"__notification\" (user_email, subject, message, link) VALUES ($1, $2, $3, $4)",
                )
                .bind(&manager)
                .bind(format!("The {plugin} plugin's page left its own files"))
                .bind(format!(
                    "{user}'s desk reported that its page {key} loaded something other than the plugin's own files. \
                     If you didn't expect that, disable the plugin."
                ))
                .bind(format!("/app/plugins/{plugin}"))
                .execute(pool)
                .await?;
            }
        }
        return Ok(Navigated::Reported);
    }
    let reason = format!("its page {key} loaded something other than the plugin's own files");
    if !crate::admin::disable_now(pool, plugin, user, &reason).await? {
        return Ok(Navigated::Unknown);
    }
    sqlx::query(
        "INSERT INTO \"__plugin_audit\" (plugin, action, user_email, detail) VALUES ($1, 'ui_navigated', $2, $3)",
    )
    .bind(plugin)
    .bind(user)
    .bind(json!({ "key": key }))
    .execute(pool)
    .await?;
    Ok(Navigated::Disabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_stay_inside_dist_ui() {
        assert!(valid_file("index.html"));
        assert!(valid_file("assets/main-4f2a.js"));
        for bad in [
            "",
            "../plugin.json",
            "a/../b",
            ".env",
            "a//b",
            "/index.html",
            "a b",
        ] {
            assert!(!valid_file(bad), "{bad}");
        }
    }

    #[test]
    fn the_csp_allows_only_the_plugin_origin_and_no_network() {
        let p = csp(
            "https://plugins.example.com",
            Some("https://erp.example.com"),
        );
        assert!(p.contains("script-src https://plugins.example.com;"));
        assert!(p.contains("connect-src 'none'"));
        assert!(p.contains("sandbox allow-scripts;"));
        assert!(
            !p.contains("allow-forms")
                && !p.contains("allow-popups")
                && !p.contains("allow-top-navigation")
        );
        assert!(p.contains("form-action 'none'"));
        assert!(p.ends_with("frame-ancestors https://erp.example.com"));
        assert!(!p.contains("'self'"));
    }
}
