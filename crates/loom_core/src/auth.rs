//! Credentials: password hashing and API tokens.
//!
//! Passwords are hashed with Argon2id (PHC strings). Hashes from older Loom
//! versions (salted SHA-256) still verify, and [`needs_rehash`] tells the
//! login path to upgrade them. API secrets are random 128-bit values, so a
//! single SHA-256 is enough to store them; only the hash is kept.

use argon2::password_hash::{
    rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::Argon2;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use subtle::ConstantTimeEq;

/// Hash a password with Argon2id and a random salt.
pub fn hash_password(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .expect("argon2 hashing with default parameters cannot fail")
}

/// Check a password against a stored hash (Argon2 or legacy SHA-256).
pub fn verify_password(password: &str, stored: &str) -> bool {
    if let Ok(parsed) = PasswordHash::new(stored) {
        return Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok();
    }
    is_legacy_hash(stored) && bool::from(legacy_hash(password).as_bytes().ct_eq(stored.as_bytes()))
}

/// Whether a stored hash should be replaced by [`hash_password`] after a
/// successful login.
pub fn needs_rehash(stored: &str) -> bool {
    PasswordHash::new(stored).is_err()
}

fn is_legacy_hash(stored: &str) -> bool {
    stored.len() == 64 && stored.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The pre-fork scheme: SHA-256 of a fixed prefix and the password.
fn legacy_hash(password: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("loom_salt_{}", password).as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Store a new password hash for a user (User DocType and legacy table).
pub async fn set_password_hash(pool: &PgPool, user: &str, hash: &str) -> sqlx::Result<()> {
    let table = crate::ident::quote_ident(&crate::doctype::doctype_table_name("User"));
    // The User table may not exist yet on a fresh site.
    let _ = sqlx::query(&format!(
        "UPDATE {} SET password_hash = $2 WHERE id = $1",
        table
    ))
    .bind(user)
    .bind(hash)
    .execute(pool)
    .await;
    sqlx::query("UPDATE \"__user\" SET password_hash = $2 WHERE email = $1")
        .bind(user)
        .bind(hash)
        .execute(pool)
        .await?;
    Ok(())
}

/// SHA-256 (hex) of an API secret, as stored.
pub fn hash_api_secret(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

/// A new API key and secret for `user`. The secret is returned once and
/// only its hash is stored.
pub async fn create_api_key(pool: &PgPool, user: &str) -> sqlx::Result<(String, String)> {
    let key = uuid::Uuid::new_v4().simple().to_string()[..15].to_string();
    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    sqlx::query(
        "INSERT INTO \"__user_api_key\" (api_key, api_secret, api_secret_hash, user_name) VALUES ($1, '', $2, $3)",
    )
    .bind(&key)
    .bind(hash_api_secret(&secret))
    .bind(user)
    .execute(pool)
    .await?;
    Ok((key, secret))
}

/// The user an API key and secret belong to, if they match.
pub async fn validate_api_key(pool: &PgPool, key: &str, secret: &str) -> Option<String> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT user_name, api_secret_hash FROM \"__user_api_key\" WHERE api_key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await
    .ok()?;
    let (user, stored) = row?;
    let stored = stored?;
    bool::from(hash_api_secret(secret).as_bytes().ct_eq(stored.as_bytes())).then_some(user)
}

/// Remove an API key.
pub async fn revoke_api_key(pool: &PgPool, key: &str) -> sqlx::Result<bool> {
    let r = sqlx::query("DELETE FROM \"__user_api_key\" WHERE api_key = $1")
        .bind(key)
        .execute(pool)
        .await?;
    Ok(r.rows_affected() > 0)
}

/// A user's roles. Tries the User DocType table first, then the legacy
/// `__user` table. Disabled users have none.
pub async fn user_roles(pool: &PgPool, email: &str) -> Vec<String> {
    let user_table = crate::doctype::doctype_table_name("User");
    let sql = format!(
        "SELECT roles_json FROM {} WHERE id = $1 AND enabled = true",
        crate::ident::quote_ident(&user_table)
    );
    let roles_json: Option<Value> = sqlx::query_scalar(&sql)
        .bind(email)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();

    if let Some(val) = roles_json {
        return parse_roles_json(&val);
    }

    // Fallback to __user (legacy)
    let roles_json: Option<Value> =
        sqlx::query_scalar("SELECT roles FROM \"__user\" WHERE email = $1 AND enabled = TRUE")
            .bind(email)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

    parse_roles_json(&roles_json.unwrap_or(Value::Null))
}

fn parse_roles_json(val: &Value) -> Vec<String> {
    match val {
        Value::Array(arr) => arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect(),
        Value::String(s) => {
            // Might be a JSON string stored as text
            serde_json::from_str::<Vec<String>>(s).unwrap_or_else(|_| vec!["All".to_string()])
        }
        _ => vec!["All".to_string()],
    }
}

/// Every role the site knows: Role records and the roles users hold (on
/// the User DocType and in the legacy `__user` table), sorted.
pub async fn known_roles(pool: &PgPool) -> Vec<String> {
    let mut roles: Vec<String> = Vec::new();
    let role_table = crate::ident::quote_ident(&crate::doctype::doctype_table_name("Role"));
    roles.extend(
        sqlx::query_scalar::<_, String>(&format!("SELECT id FROM {role_table}"))
            .fetch_all(pool)
            .await
            .unwrap_or_default(),
    );
    let user_table = crate::ident::quote_ident(&crate::doctype::doctype_table_name("User"));
    let held: Vec<Value> = sqlx::query_scalar(&format!(
        "SELECT roles_json FROM {user_table} WHERE roles_json IS NOT NULL"
    ))
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let legacy: Vec<Value> =
        sqlx::query_scalar("SELECT roles FROM \"__user\" WHERE roles IS NOT NULL")
            .fetch_all(pool)
            .await
            .unwrap_or_default();
    for v in held.iter().chain(&legacy) {
        roles.extend(parse_roles_json(v));
    }
    roles.sort();
    roles.dedup();
    roles
}

/// Every enabled user with `role`, and Administrator.
pub async fn users_with_role(pool: &PgPool, role: &str) -> Vec<String> {
    let user_table = crate::doctype::doctype_table_name("User");
    let sql = format!(
        "SELECT id, roles_json FROM {} WHERE enabled = true",
        crate::ident::quote_ident(&user_table)
    );
    let mut rows: Vec<(String, Value)> = sqlx::query_as(&sql)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let legacy: Vec<(String, Value)> =
        sqlx::query_as("SELECT email, roles FROM \"__user\" WHERE enabled = TRUE")
            .fetch_all(pool)
            .await
            .unwrap_or_default();
    rows.extend(legacy);
    let mut users: Vec<String> = rows
        .into_iter()
        .filter(|(_, roles)| parse_roles_json(roles).iter().any(|r| r == role))
        .map(|(user, _)| user)
        .collect();
    users.push("Administrator".into());
    users.sort();
    users.dedup();
    users
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2_round_trip() {
        let h = hash_password("s3cret");
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("s3cret", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!needs_rehash(&h));
        // Salted: the same password hashes differently.
        assert_ne!(h, hash_password("s3cret"));
    }

    #[test]
    fn legacy_hashes_verify_and_need_rehash() {
        let legacy = legacy_hash("admin");
        assert!(verify_password("admin", &legacy));
        assert!(!verify_password("admin2", &legacy));
        assert!(needs_rehash(&legacy));
        assert!(!verify_password("", ""));
        assert!(!verify_password("x", "not-a-hash"));
    }

    #[test]
    fn api_secret_hash_is_stable() {
        assert_eq!(hash_api_secret("abc"), hash_api_secret("abc"));
        assert_ne!(hash_api_secret("abc"), hash_api_secret("abd"));
    }
}
