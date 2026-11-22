//! A session's virtual workspace: the plugin's source files, kept in
//! `__studio_file` (so they outlive the sandbox), seeded from the installed
//! version when the session works on an existing plugin.

use std::collections::BTreeMap;

use serde_json::{json, Value};
use sqlx::PgPool;

use super::{audit, StudioError};

pub const MAX_FILE_BYTES: usize = 256 * 1024;
pub const MAX_FILES: usize = 300;

/// Where a plugin's files may go.
const TOP: &[&str] = &[
    "plugin.json",
    "README.md",
    "src",
    "tests",
    "ui",
    "doctypes",
    "migrations",
    "assets",
];

/// A relative path in the workspace: words of letters, digits, `-_.`,
/// under one of the plugin's top-level folders, never `..` or `dist/`.
pub fn valid_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    !path.is_empty()
        && path.len() <= 200
        && TOP.contains(&parts[0])
        && (parts.len() == 1) == matches!(parts[0], "plugin.json" | "README.md")
        && parts.iter().all(|p| {
            !p.is_empty()
                && !p.starts_with('.')
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.{}".contains(&b))
        })
}

fn bad(m: impl Into<String>) -> StudioError {
    StudioError::Refused(m.into())
}

fn db(e: sqlx::Error) -> StudioError {
    StudioError::Internal(e.to_string())
}

pub async fn list(pool: &PgPool, session: &str) -> Result<Vec<Value>, StudioError> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('path', path, 'bytes', octet_length(content), 'modified', modified) \
         FROM \"__studio_file\" WHERE session_id = $1 ORDER BY path",
    )
    .bind(session)
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub async fn read(pool: &PgPool, session: &str, path: &str) -> Result<String, StudioError> {
    sqlx::query_scalar("SELECT content FROM \"__studio_file\" WHERE session_id = $1 AND path = $2")
        .bind(session)
        .bind(path)
        .fetch_optional(pool)
        .await
        .map_err(db)?
        .ok_or_else(|| bad(format!("there is no file {path}")))
}

/// Every file, path → content.
pub async fn all(pool: &PgPool, session: &str) -> Result<BTreeMap<String, String>, StudioError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT path, content FROM \"__studio_file\" WHERE session_id = $1 ORDER BY path",
    )
    .bind(session)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(rows.into_iter().collect())
}

pub async fn write(
    pool: &PgPool,
    session: &str,
    user: &str,
    path: &str,
    content: &str,
) -> Result<(), StudioError> {
    if !valid_path(path) {
        return Err(bad(format!(
            "{path}: files go in plugin.json, README.md, src/, tests/, ui/, doctypes/, migrations/ or assets/ (letters, digits, - _ . only; no dist/)"
        )));
    }
    if content.len() > MAX_FILE_BYTES {
        return Err(bad(format!(
            "{path} is {} KB; a file is {} KB at most",
            content.len() / 1024,
            MAX_FILE_BYTES / 1024
        )));
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__studio_file\" WHERE session_id = $1 AND path <> $2",
    )
    .bind(session)
    .bind(path)
    .fetch_one(pool)
    .await
    .map_err(db)?;
    if count as usize >= MAX_FILES {
        return Err(bad(format!("a workspace holds {MAX_FILES} files at most")));
    }
    sqlx::query(
        "INSERT INTO \"__studio_file\" (session_id, path, content) VALUES ($1, $2, $3) \
         ON CONFLICT (session_id, path) DO UPDATE SET content = EXCLUDED.content, modified = NOW()",
    )
    .bind(session)
    .bind(path)
    .bind(content)
    .execute(pool)
    .await
    .map_err(db)?;
    audit(
        pool,
        session,
        user,
        "write_file",
        json!({ "path": path, "bytes": content.len(), "sha256": crate::package::sha256_hex(content.as_bytes()) }),
    )
    .await;
    Ok(())
}

/// Replace the one occurrence of `old` in `path` with `new`.
pub async fn edit(
    pool: &PgPool,
    session: &str,
    user: &str,
    path: &str,
    old: &str,
    new: &str,
) -> Result<(), StudioError> {
    let content = read(pool, session, path).await?;
    match content.matches(old).count() {
        1 => write(pool, session, user, path, &content.replacen(old, new, 1)).await,
        0 => Err(bad(format!("{path} doesn't contain that text"))),
        n => Err(bad(format!(
            "{path} contains that text {n} times; include more around it"
        ))),
    }
}

pub async fn delete(
    pool: &PgPool,
    session: &str,
    user: &str,
    path: &str,
) -> Result<(), StudioError> {
    let done = sqlx::query("DELETE FROM \"__studio_file\" WHERE session_id = $1 AND path = $2")
        .bind(session)
        .bind(path)
        .execute(pool)
        .await
        .map_err(db)?;
    if done.rows_affected() == 0 {
        return Err(bad(format!("there is no file {path}")));
    }
    audit(pool, session, user, "delete_file", json!({ "path": path })).await;
    Ok(())
}

/// The installed version's source files (what a package keeps besides its
/// build output), to start a new version from.
pub async fn installed_sources(
    pool: &PgPool,
    plugin: &str,
) -> Result<BTreeMap<String, String>, StudioError> {
    let sha: Option<String> = sqlx::query_scalar(
        "SELECT v.package_sha256 FROM \"__plugin\" p JOIN \"__plugin_version\" v ON v.plugin = p.name AND v.version = p.version WHERE p.name = $1",
    )
    .bind(plugin)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(sha) = sha else {
        return Err(bad(format!("{plugin} is not installed")));
    };
    let mut conn = pool.acquire().await.map_err(db)?;
    let bytes = crate::package::load(&mut conn, &sha)
        .await
        .map_err(db)?
        .ok_or_else(|| StudioError::Internal(format!("the package of {plugin} is missing")))?;
    let pkg = crate::package::read(&bytes).map_err(|e| StudioError::Internal(e.join("; ")))?;
    Ok(pkg
        .files
        .into_iter()
        .filter(|(p, _)| valid_path(p))
        .filter_map(|(p, b)| Some((p, String::from_utf8(b).ok()?)))
        .collect())
}

/// Seed `session` with the installed version of `plugin`.
pub async fn seed_from_installed(
    pool: &PgPool,
    session: &str,
    user: &str,
    plugin: &str,
) -> Result<usize, StudioError> {
    let files = installed_sources(pool, plugin).await?;
    for (path, content) in &files {
        sqlx::query("INSERT INTO \"__studio_file\" (session_id, path, content) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(session)
            .bind(path)
            .bind(content)
            .execute(pool)
            .await
            .map_err(db)?;
    }
    audit(
        pool,
        session,
        user,
        "seed",
        json!({ "plugin": plugin, "files": files.len() }),
    )
    .await;
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::valid_path;

    #[test]
    fn files_stay_in_the_plugins_folders() {
        for ok in [
            "plugin.json",
            "README.md",
            "src/server.ts",
            "tests/a.test.ts",
            "ui/app/App.tsx",
            "doctypes/{{namespace}}_x.json",
        ] {
            assert!(valid_path(ok), "{ok}");
        }
        for bad in [
            "",
            "dist/server.js",
            "../x",
            "src/../../etc/passwd",
            "src",
            "plugin.json/x",
            ".env",
            "src/.hidden",
            "/src/a.ts",
            "node_modules/x/index.js",
            "src//a.ts",
            "src/a b.ts",
        ] {
            assert!(!valid_path(bad), "{bad}");
        }
    }
}
