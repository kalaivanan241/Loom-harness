//! Package signatures. A signed package has a `SIGNATURE` file (not listed
//! in `CHECKSUMS`): the publisher's ed25519 public key and its signature
//! over the `CHECKSUMS` file, which covers every other file. The site
//! trusts the publishers in `plugin_publishers` in `site_config.json`.
//! An invalid signature stops a package from being installed; an unsigned
//! one, or one signed with a key the site doesn't trust, is shown as such.

use std::sync::RwLock;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const FILE: &str = "SIGNATURE";

/// A key the site trusts: `{ "name": "Acme", "key": "<base64>" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publisher {
    pub name: String,
    /// The ed25519 public key, base64 (32 bytes).
    pub key: String,
}

/// What the `SIGNATURE` file says, checked against `CHECKSUMS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signature {
    Unsigned,
    /// The signature matches; `key` is the public key, base64.
    Valid {
        key: String,
    },
    Invalid(String),
}

#[derive(Serialize, Deserialize)]
struct SignatureFile {
    algorithm: String,
    key: String,
    signature: String,
}

static TRUSTED: RwLock<Vec<Publisher>> = RwLock::new(Vec::new());

/// The publishers this process trusts (from `site_config.json`).
pub fn set_trusted(publishers: Vec<Publisher>) {
    *TRUSTED.write().unwrap() = publishers;
}

pub fn trusted() -> Vec<Publisher> {
    TRUSTED.read().unwrap().clone()
}

/// A short, readable form of a public key.
pub fn fingerprint(key: &str) -> String {
    let hex = crate::package::sha256_hex(key.as_bytes());
    hex.as_bytes()[..16]
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

impl Signature {
    /// Check `signature_file` (the bytes of `SIGNATURE`, if any) over
    /// `checksums`.
    pub fn check(signature_file: Option<&[u8]>, checksums: &[u8]) -> Self {
        let Some(raw) = signature_file else {
            return Signature::Unsigned;
        };
        let parsed: SignatureFile = match serde_json::from_slice(raw) {
            Ok(f) => f,
            Err(e) => return Signature::Invalid(format!("SIGNATURE: {e}")),
        };
        if parsed.algorithm != "ed25519" {
            return Signature::Invalid(format!(
                "SIGNATURE: unknown algorithm {}",
                parsed.algorithm
            ));
        }
        let key = B64
            .decode(&parsed.key)
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .and_then(|b| VerifyingKey::from_bytes(&b).ok());
        let sig = B64
            .decode(&parsed.signature)
            .ok()
            .and_then(|b| <[u8; 64]>::try_from(b).ok())
            .map(|b| ed25519_dalek::Signature::from_bytes(&b));
        match (key, sig) {
            (Some(key), Some(sig)) => match key.verify_strict(checksums, &sig) {
                Ok(()) => Signature::Valid { key: parsed.key },
                Err(_) => {
                    Signature::Invalid("the signature doesn't match the package's files".into())
                }
            },
            _ => Signature::Invalid(
                "SIGNATURE: the key or signature isn't valid base64 ed25519".into(),
            ),
        }
    }

    /// Who signed it, among `trusted`.
    pub fn publisher<'a>(&self, trusted: &'a [Publisher]) -> Option<&'a Publisher> {
        match self {
            Signature::Valid { key } => trusted.iter().find(|p| &p.key == key),
            _ => None,
        }
    }

    /// For the review and the API: `{ status, publisher?, fingerprint?, error? }`.
    pub fn describe(&self, trusted: &[Publisher]) -> Value {
        match self {
            Signature::Unsigned => json!({ "status": "unsigned" }),
            Signature::Invalid(e) => json!({ "status": "invalid", "error": e }),
            Signature::Valid { key } => match self.publisher(trusted) {
                Some(p) => {
                    json!({ "status": "signed", "publisher": p.name, "fingerprint": fingerprint(key) })
                }
                None => json!({ "status": "untrusted", "fingerprint": fingerprint(key) }),
            },
        }
    }

    /// The line on the approval screen.
    pub fn review_line(&self, trusted: &[Publisher]) -> String {
        match self {
            Signature::Unsigned => "  Unsigned: nothing shows who built this package".into(),
            Signature::Invalid(e) => format!("  Signature invalid: {e}"),
            Signature::Valid { key } => match self.publisher(trusted) {
                Some(p) => format!("  Signed by {} ({})", p.name, fingerprint(key)),
                None => format!(
                    "  Signed with a key this site doesn't trust ({}); add it to plugin_publishers in site_config.json to trust it",
                    fingerprint(key)
                ),
            },
        }
    }
}

/// A new signing key: (private key, public key), both base64.
pub fn generate() -> (String, String) {
    let mut seed = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut seed);
    let key = SigningKey::from_bytes(&seed);
    (B64.encode(seed), B64.encode(key.verifying_key().to_bytes()))
}

/// The public key of a private key (base64).
pub fn public_key(private: &str) -> Result<String, String> {
    Ok(B64.encode(signing_key(private)?.verifying_key().to_bytes()))
}

fn signing_key(private: &str) -> Result<SigningKey, String> {
    let seed = B64
        .decode(private.trim())
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .ok_or("the signing key must be 32 bytes, base64 (from loom plugin keygen)")?;
    Ok(SigningKey::from_bytes(&seed))
}

/// The `SIGNATURE` file for `checksums`, signed with `private` (base64).
pub fn sign(private: &str, checksums: &[u8]) -> Result<Vec<u8>, String> {
    let key = signing_key(private)?;
    let file = SignatureFile {
        algorithm: "ed25519".into(),
        key: B64.encode(key.verifying_key().to_bytes()),
        signature: B64.encode(key.sign(checksums).to_bytes()),
    };
    Ok(serde_json::to_vec_pretty(&file).expect("serialising a signature"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_and_checks() {
        let (private, public) = generate();
        assert_eq!(public_key(&private).unwrap(), public);
        let file = sign(&private, b"abc  plugin.json\n").unwrap();
        let sig = Signature::check(Some(&file), b"abc  plugin.json\n");
        assert_eq!(
            sig,
            Signature::Valid {
                key: public.clone()
            }
        );
        assert!(matches!(
            Signature::check(Some(&file), b"abd  plugin.json\n"),
            Signature::Invalid(_)
        ));
        assert_eq!(Signature::check(None, b""), Signature::Unsigned);

        let acme = vec![Publisher {
            name: "Acme".into(),
            key: public.clone(),
        }];
        assert_eq!(sig.describe(&acme)["status"], "signed");
        assert_eq!(sig.describe(&acme)["publisher"], "Acme");
        assert_eq!(sig.describe(&[])["status"], "untrusted");
        assert!(sig.review_line(&acme).starts_with("  Signed by Acme ("));
        assert_eq!(fingerprint(&public).len(), 19);
    }
}
