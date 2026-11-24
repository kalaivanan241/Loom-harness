//! What an admin does outside a changeset: disable a plugin at once (an
//! incident, the one exception to "everything through a changeset"),
//! change its settings, and trust it to run code in the desk. All are
//! audited; the first two reach every process through
//! `NOTIFY loom_plugins_changed`.

use serde_json::{json, Value};
use sqlx::PgPool;

/// Disable `plugin` now. False if it isn't installed or is already off.
pub async fn disable_now(
    pool: &PgPool,
    plugin: &str,
    user: &str,
    reason: &str,
) -> sqlx::Result<bool> {
    let why = match reason.trim() {
        "" => format!("disabled by {user}"),
        r => format!("disabled by {user}: {r}"),
    };
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE \"__plugin\" SET state = 'disabled', disabled_reason = $2, modified = NOW() \
         WHERE name = $1 AND state = 'enabled'",
    )
    .bind(plugin)
    .bind(&why)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    audit(&mut tx, plugin, "disable", user, json!({ "reason": why })).await?;
    tx.commit().await?;
    Ok(true)
}

/// Trust `plugin` (or stop) to run its slots and field types in the desk
/// itself. Never part of a changeset, so neither the assistant nor a
/// package can set it; an upgrade clears it. False if it isn't installed.
pub async fn set_trusted(
    pool: &PgPool,
    plugin: &str,
    user: &str,
    trusted: bool,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let version: Option<String> = sqlx::query_scalar(
        "UPDATE \"__plugin\" SET trusted = $2, modified = NOW() WHERE name = $1 RETURNING version",
    )
    .bind(plugin)
    .bind(trusted)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(version) = version else {
        return Ok(false);
    };
    let action = if trusted { "trust" } else { "distrust" };
    audit(&mut tx, plugin, action, user, json!({ "version": version })).await?;
    tx.commit().await?;
    Ok(true)
}

/// Replace `plugin`'s settings; every process runs its setup again with
/// them. They must be an object; plugin code only reads them.
pub async fn set_settings(
    pool: &PgPool,
    plugin: &str,
    user: &str,
    value: &Value,
) -> Result<(), String> {
    if !value.is_object() {
        return Err("settings must be an object".into());
    }
    let db = |e: sqlx::Error| e.to_string();
    let mut tx = pool.begin().await.map_err(db)?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM \"__plugin\" WHERE name = $1)")
            .bind(plugin)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    if !exists {
        return Err(format!("{plugin} is not installed"));
    }
    sqlx::query(
        "INSERT INTO \"__plugin_settings\" (plugin, value) VALUES ($1, $2) \
         ON CONFLICT (plugin) DO UPDATE SET value = EXCLUDED.value, modified = NOW()",
    )
    .bind(plugin)
    .bind(value)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    let keys: Vec<&String> = value
        .as_object()
        .map(|o| o.keys().collect())
        .unwrap_or_default();
    audit(&mut tx, plugin, "settings", user, json!({ "keys": keys }))
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)
}

/// The secrets `manifest` may read (its `secret:<name>` permissions).
pub fn declared_secrets(manifest: &Value) -> Vec<String> {
    manifest["permissions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str()?.strip_prefix("secret:"))
        .map(str::to_string)
        .collect()
}

/// Set one of `plugin`'s secrets, or clear it with `None`. Only a secret
/// the installed version declares; the value is never logged or audited.
pub async fn set_secret(
    pool: &PgPool,
    key: &crate::secrets::SecretKey,
    plugin: &str,
    name: &str,
    user: &str,
    value: Option<&str>,
) -> Result<(), String> {
    let db = |e: sqlx::Error| e.to_string();
    let manifest: Option<Value> = sqlx::query_scalar(
        "SELECT v.manifest FROM \"__plugin\" p \
         JOIN \"__plugin_version\" v ON v.plugin = p.name AND v.version = p.version WHERE p.name = $1",
    )
    .bind(plugin)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(manifest) = manifest else {
        return Err(format!("{plugin} is not installed"));
    };
    if !declared_secrets(&manifest).iter().any(|s| s == name) {
        return Err(format!("{plugin} has no secret called {name}"));
    }
    let action = match value {
        Some("") => return Err("the value is empty".into()),
        Some(v) => {
            crate::secrets::set(pool, key, plugin, name, v)
                .await
                .map_err(db)?;
            "secret_set"
        }
        None => {
            crate::secrets::delete(pool, plugin, name)
                .await
                .map_err(db)?;
            "secret_cleared"
        }
    };
    let mut tx = pool.begin().await.map_err(db)?;
    audit(&mut tx, plugin, action, user, json!({ "secret": name }))
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)
}

/// Everything a plugin keeps, as one JSON document, for keeping before its
/// data is deleted: the records of its own DocTypes (child tables
/// included), its settings, its key-value store and the names of its
/// secrets (never their values). `None` if it isn't installed.
pub async fn export(pool: &PgPool, plugin: &str) -> sqlx::Result<Option<Value>> {
    let row: Option<(String, Value, Option<Value>)> = sqlx::query_as(
        "SELECT p.version, v.doctypes, s.value FROM \"__plugin\" p \
         JOIN \"__plugin_version\" v ON v.plugin = p.name AND v.version = p.version \
         LEFT JOIN \"__plugin_settings\" s ON s.plugin = p.name WHERE p.name = $1",
    )
    .bind(plugin)
    .fetch_optional(pool)
    .await?;
    let Some((version, doctypes, settings)) = row else {
        return Ok(None);
    };
    let mut records = serde_json::Map::new();
    for doctype in doctypes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let table =
            loom_core::ident::quote_ident(&loom_core::doctype::meta::doctype_table_name(doctype));
        let rows: Vec<Value> =
            sqlx::query_scalar(&format!("SELECT to_jsonb(t.*) FROM {table} t ORDER BY 1"))
                .fetch_all(pool)
                .await
                .unwrap_or_default();
        records.insert(doctype.to_string(), Value::Array(rows));
    }
    let kv: Vec<(String, Value, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        "SELECT key, value, expires_at FROM \"__plugin_kv\" WHERE plugin = $1 ORDER BY key",
    )
    .bind(plugin)
    .fetch_all(pool)
    .await?;
    let secrets: Vec<String> =
        sqlx::query_scalar("SELECT name FROM \"__plugin_secret\" WHERE plugin = $1 ORDER BY name")
            .bind(plugin)
            .fetch_all(pool)
            .await?;
    Ok(Some(json!({
        "plugin": plugin,
        "version": version,
        "exported": chrono::Utc::now(),
        "settings": settings.unwrap_or_else(|| json!({})),
        "records": records,
        "kv": kv.into_iter().map(|(k, v, e)| json!({ "key": k, "value": v, "expires_at": e })).collect::<Vec<_>>(),
        "secret_names": secrets,
    })))
}

async fn audit(
    tx: &mut sqlx::PgConnection,
    plugin: &str,
    action: &str,
    user: &str,
    detail: Value,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO \"__plugin_audit\" (plugin, action, user_email, detail) VALUES ($1, $2, $3, $4)")
        .bind(plugin)
        .bind(action)
        .bind(user)
        .bind(detail)
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_notify('loom_plugins_changed', $1)")
        .bind(plugin)
        .execute(&mut *tx)
        .await?;
    Ok(())
}
