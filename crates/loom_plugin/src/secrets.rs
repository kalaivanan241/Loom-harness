//! Plugin secrets. Admins set them (CLI or desk), never plugin code; a
//! plugin reads one with `ctx.secrets.get(name)` and the `secret:<name>`
//! permission. Stored in `__plugin_secret`, encrypted with AES-256-GCM
//! under the site key, with the plugin and secret name as associated data
//! so a value can't be moved to another row.

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{AeadCore, Aes256Gcm, Key, Nonce};
use base64::Engine;
use sqlx::{PgConnection, PgPool};

/// The site's encryption key (`encryption_key` in `site_config.json`,
/// base64 of 32 bytes).
pub struct SecretKey(Key<Aes256Gcm>);

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(●●●●)")
    }
}

impl SecretKey {
    pub fn from_base64(text: &str) -> Result<Self, String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text.trim())
            .map_err(|_| "encryption_key is not base64".to_string())?;
        match bytes.len() {
            32 => Ok(Self(*Key::<Aes256Gcm>::from_slice(&bytes))),
            n => Err(format!("encryption_key must be 32 bytes, not {n}")),
        }
    }

    /// A new random key and its base64 form, to store.
    pub fn generate() -> (Self, String) {
        let key = Aes256Gcm::generate_key(OsRng);
        let text = base64::engine::general_purpose::STANDARD.encode(key);
        (Self(key), text)
    }

    fn seal(&self, plugin: &str, name: &str, value: &str) -> (Vec<u8>, Vec<u8>) {
        let nonce = Aes256Gcm::generate_nonce(OsRng);
        let aad = format!("{plugin}\0{name}");
        let sealed = Aes256Gcm::new(&self.0)
            .encrypt(
                &nonce,
                Payload {
                    msg: value.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .expect("AES-GCM encryption of an in-memory value");
        (nonce.to_vec(), sealed)
    }

    fn open(
        &self,
        plugin: &str,
        name: &str,
        nonce: &[u8],
        sealed: &[u8],
    ) -> Result<String, String> {
        let aad = format!("{plugin}\0{name}");
        if nonce.len() != 12 {
            return Err("the stored secret is damaged".into());
        }
        let plain = Aes256Gcm::new(&self.0)
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: sealed,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                "the secret can't be decrypted with this site's encryption_key".to_string()
            })?;
        String::from_utf8(plain).map_err(|_| "the stored secret is damaged".into())
    }
}

/// Set (or replace) a secret.
pub async fn set(
    pool: &PgPool,
    key: &SecretKey,
    plugin: &str,
    name: &str,
    value: &str,
) -> sqlx::Result<()> {
    let (nonce, sealed) = key.seal(plugin, name, value);
    sqlx::query(
        "INSERT INTO \"__plugin_secret\" (plugin, name, nonce, value) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (plugin, name) DO UPDATE SET nonce = EXCLUDED.nonce, value = EXCLUDED.value, modified = NOW()",
    )
    .bind(plugin)
    .bind(name)
    .bind(nonce)
    .bind(sealed)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete(pool: &PgPool, plugin: &str, name: &str) -> sqlx::Result<bool> {
    let done = sqlx::query("DELETE FROM \"__plugin_secret\" WHERE plugin = $1 AND name = $2")
        .bind(plugin)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// The names of a plugin's secrets (never their values).
pub async fn names(pool: &PgPool, plugin: &str) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT name FROM \"__plugin_secret\" WHERE plugin = $1 ORDER BY name")
        .bind(plugin)
        .fetch_all(pool)
        .await
}

/// Read one secret, or `None` if it isn't set.
pub async fn get(
    conn: &mut PgConnection,
    key: &SecretKey,
    plugin: &str,
    name: &str,
) -> Result<Option<String>, String> {
    let row: Option<(Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT nonce, value FROM \"__plugin_secret\" WHERE plugin = $1 AND name = $2",
    )
    .bind(plugin)
    .bind(name)
    .fetch_optional(conn)
    .await
    .map_err(|e| e.to_string())?;
    row.map(|(nonce, sealed)| key.open(plugin, name, &nonce, &sealed))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_values_open_only_in_their_own_row() {
        let (key, text) = SecretKey::generate();
        let (nonce, sealed) = key.seal("wa", "token", "s3cret");
        assert_eq!(key.open("wa", "token", &nonce, &sealed).unwrap(), "s3cret");
        assert!(key.open("wa", "other", &nonce, &sealed).is_err());
        assert!(key.open("evil", "token", &nonce, &sealed).is_err());
        let again = SecretKey::from_base64(&text).unwrap();
        assert_eq!(
            again.open("wa", "token", &nonce, &sealed).unwrap(),
            "s3cret"
        );
        let (other, _) = SecretKey::generate();
        assert!(other.open("wa", "token", &nonce, &sealed).is_err());
        assert!(SecretKey::from_base64("c2hvcnQ=").is_err());
        assert_eq!(format!("{key:?}"), "SecretKey(●●●●)");
    }
}
