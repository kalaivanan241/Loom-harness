//! `.loomplugin` packages: a tar.gz of `plugin.json`, `dist/server.js`,
//! `doctypes/*.json` and the rest (source, tests, assets), with a
//! `CHECKSUMS` file listing the SHA-256 of every other file, and optionally
//! a `SIGNATURE` over it (see [`crate::signature`]). The package's own
//! SHA-256 is its identity; packages are stored once each in
//! `__plugin_package`.

use std::collections::BTreeMap;
use std::io::Read;

use loom_core::doctype::meta::Meta;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use crate::manifest::{self, ValidManifest};
use crate::signature::{self, Signature};

/// Packages larger than this are refused when uploaded.
pub const MAX_PACKAGE_BYTES: usize = 20 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 100 * 1024 * 1024;
const MAX_FILES: usize = 5000;

/// A package that passed every check.
#[derive(Debug, Clone)]
pub struct Package {
    pub sha256: String,
    pub manifest: ValidManifest,
    pub server_js: String,
    /// The DocTypes it defines (`doctypes/*.json`), settings DocType included.
    pub doctypes: Vec<Meta>,
    /// Built data migrations (`dist/migrations/<version>.js`), in order.
    pub migrations: BTreeMap<semver::Version, String>,
    /// Valid or unsigned; an invalid signature fails [`read`].
    pub signature: Signature,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Package {
    pub fn doctype_names(&self) -> Vec<String> {
        self.doctypes.iter().map(|m| m.name.clone()).collect()
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Unpack and check a package. Every problem is reported.
pub fn read(bytes: &[u8]) -> Result<Package, Vec<String>> {
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err(vec![format!(
            "the package is {} MB; the limit is {} MB",
            bytes.len() / (1024 * 1024),
            MAX_PACKAGE_BYTES / (1024 * 1024)
        )]);
    }
    let files = unpack(bytes).map_err(|e| vec![e])?;
    let mut errors = Vec::new();

    let mut sig = Signature::Unsigned;
    match files.get("CHECKSUMS") {
        None => errors.push("CHECKSUMS is missing".into()),
        Some(sums) => {
            errors.extend(check_sums(&files, sums));
            sig = Signature::check(files.get(signature::FILE).map(Vec::as_slice), sums);
            if let Signature::Invalid(e) = &sig {
                errors.push(format!("signature invalid: {e}"));
            }
        }
    }
    let text = |path: &str, errors: &mut Vec<String>| -> Option<String> {
        match files.get(path).map(|b| String::from_utf8(b.clone())) {
            None => {
                errors.push(format!("{path} is missing"));
                None
            }
            Some(Err(_)) => {
                errors.push(format!("{path} is not UTF-8 text"));
                None
            }
            Some(Ok(t)) => Some(t),
        }
    };
    let manifest = text("plugin.json", &mut errors).and_then(|json| {
        manifest::parse(&json)
            .map_err(|e| errors.extend(e.into_iter().map(|e| format!("plugin.json: {e}"))))
            .ok()
    });
    let server_js = text("dist/server.js", &mut errors);

    let mut doctypes = Vec::new();
    for (path, body) in files.range("doctypes/".to_string()..) {
        if !path.starts_with("doctypes/") {
            break;
        }
        if !path.ends_with(".json") || path["doctypes/".len()..].contains('/') {
            continue;
        }
        match serde_json::from_slice::<Meta>(body) {
            Ok(meta) => doctypes.push((path.clone(), meta)),
            Err(e) => errors.push(format!("{path}: {e}")),
        }
    }
    if let Some(m) = &manifest {
        for (path, meta) in &doctypes {
            if let Err(e) = manifest::check_doctype_name(m.namespace(), &meta.name) {
                errors.push(format!("{path}: {e}"));
            }
            // What installing it would refuse (reserved field names, say).
            if let Err(e) = loom_core::ident::validate_meta(meta)
                .and_then(|()| loom_core::doctype::naming::validate_naming(meta))
            {
                errors.push(format!("{path}: {e}"));
            }
            if meta.module != m.manifest.title {
                errors.push(format!(
                    "{path}: module must be the plugin's title, '{}'",
                    m.manifest.title
                ));
            }
        }
        if let Some(settings) = &m.manifest.settings {
            if !doctypes.iter().any(|(p, _)| p == settings) {
                errors.push(format!("settings: {settings} is not in the package"));
            }
        }
    }

    let mut migrations = BTreeMap::new();
    for (path, body) in &files {
        let Some(name) = path
            .strip_prefix("dist/migrations/")
            .and_then(|n| n.strip_suffix(".js"))
        else {
            continue;
        };
        match (
            semver::Version::parse(name),
            String::from_utf8(body.clone()),
        ) {
            (Ok(v), Ok(source)) => {
                if manifest.as_ref().is_some_and(|m| v > m.version) {
                    errors.push(format!(
                        "{path}: a migration for a version after the plugin's own"
                    ));
                }
                migrations.insert(v, source);
            }
            (Err(_), _) => errors.push(format!(
                "{path}: migrations are named <version>.js, e.g. 1.1.0.js"
            )),
            (_, Err(_)) => errors.push(format!("{path} is not UTF-8 text")),
        }
    }

    match (errors.is_empty(), manifest, server_js) {
        (true, Some(manifest), Some(server_js)) => Ok(Package {
            sha256: sha256_hex(bytes),
            manifest,
            server_js,
            doctypes: doctypes.into_iter().map(|(_, m)| m).collect(),
            migrations,
            signature: sig,
            files,
        }),
        _ => Err(errors),
    }
}

/// Every file except `CHECKSUMS` listed once with the right hash.
fn check_sums(files: &BTreeMap<String, Vec<u8>>, sums: &[u8]) -> Vec<String> {
    let mut errors = Vec::new();
    let mut listed = BTreeMap::new();
    for line in String::from_utf8_lossy(sums)
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        match line.split_once("  ") {
            Some((hash, path)) => {
                listed.insert(path.to_string(), hash.to_string());
            }
            None => errors.push(format!("CHECKSUMS: '{line}' is not '<sha256>  <path>'")),
        }
    }
    for (path, body) in files {
        if path == "CHECKSUMS" || path == signature::FILE {
            continue;
        }
        match listed.remove(path) {
            None => errors.push(format!("{path} is not in CHECKSUMS")),
            Some(hash) if hash != sha256_hex(body) => {
                errors.push(format!("{path} does not match its checksum"))
            }
            Some(_) => {}
        }
    }
    errors.extend(
        listed
            .into_keys()
            .map(|p| format!("CHECKSUMS lists {p}, which is not in the package")),
    );
    errors
}

fn unpack(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return Err("not a .loomplugin (tar.gz) file".into());
    }
    let gz = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(gz.take(MAX_UNPACKED_BYTES + 1));
    let mut files = BTreeMap::new();
    let mut total: u64 = 0;
    let entries = archive
        .entries()
        .map_err(|e| format!("not a .loomplugin (tar.gz): {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("the package is damaged: {e}"))?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        let raw = entry
            .path()
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .into_owned();
        let path = clean_path(&raw).ok_or_else(|| format!("'{raw}' is not an allowed path"))?;
        if !kind.is_file() {
            return Err(format!("{path}: only regular files are allowed (no links)"));
        }
        let mut body = Vec::new();
        entry
            .read_to_end(&mut body)
            .map_err(|e| format!("the package is damaged: {e}"))?;
        total += body.len() as u64;
        if total > MAX_UNPACKED_BYTES {
            return Err(format!(
                "the package unpacks to more than {} MB",
                MAX_UNPACKED_BYTES / (1024 * 1024)
            ));
        }
        if files.insert(path.clone(), body).is_some() {
            return Err(format!("{path} appears twice"));
        }
        if files.len() > MAX_FILES {
            return Err(format!("the package has more than {MAX_FILES} files"));
        }
    }
    Ok(files)
}

/// `a/b.js` from `./a/b.js`; nothing absolute and no `..`.
fn clean_path(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let ok = !raw.starts_with('/')
        && !parts.is_empty()
        && parts
            .iter()
            .all(|p| *p != ".." && !p.contains('\\') && !p.contains('\0'));
    ok.then(|| parts.join("/"))
}

/// What `loom plugin pack` puts in a package from a built plugin folder:
/// `plugin.json`, the README, the built code and tests, and `src/`,
/// `tests/`, `doctypes/`, `migrations/`, `assets/`, by path.
pub fn collect(dir: &std::path::Path) -> std::io::Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut add = |path: &std::path::Path| -> std::io::Result<()> {
        let rel = path
            .strip_prefix(dir)
            .map_err(std::io::Error::other)?
            .to_string_lossy()
            .replace('\\', "/");
        files.insert(rel, std::fs::read(path)?);
        Ok(())
    };
    for file in [
        "plugin.json",
        "README.md",
        "dist/server.js",
        "dist/tests.js",
    ] {
        let path = dir.join(file);
        if path.exists() {
            add(&path)?;
        }
    }
    for sub in [
        "src",
        "tests",
        "doctypes",
        "migrations",
        "assets",
        "dist/migrations",
        "dist/ui",
    ] {
        let mut stack = vec![dir.join(sub)];
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    add(&path)?;
                }
            }
        }
    }
    Ok(files)
}

/// Build a package from `files`, adding `CHECKSUMS`. The same files always
/// give the same bytes (sorted, no timestamps or owners).
pub fn write(files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut all = files.clone();
    all.remove("CHECKSUMS");
    all.remove(signature::FILE);
    all.insert("CHECKSUMS".into(), checksums(&all));
    tar_gz(&all)
}

/// [`write`], signed with `private_key` (base64, from `loom plugin keygen`).
pub fn write_signed(
    files: &BTreeMap<String, Vec<u8>>,
    private_key: &str,
) -> Result<Vec<u8>, String> {
    let mut all = files.clone();
    all.remove("CHECKSUMS");
    all.remove(signature::FILE);
    let sums = checksums(&all);
    all.insert(signature::FILE.into(), signature::sign(private_key, &sums)?);
    all.insert("CHECKSUMS".into(), sums);
    Ok(tar_gz(&all))
}

fn checksums(files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    files
        .iter()
        .filter(|(path, _)| *path != signature::FILE)
        .map(|(path, body)| format!("{}  {path}\n", sha256_hex(body)))
        .collect::<String>()
        .into_bytes()
}

fn tar_gz(all: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let gz = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    for (path, body) in all {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_entry_type(tar::EntryType::Regular);
        tar.append_data(&mut header, path, body.as_slice())
            .expect("writing a tar entry to memory");
    }
    tar.into_inner()
        .and_then(|gz| gz.finish())
        .expect("finishing a tar.gz in memory")
}

/// Store a package (once per SHA-256) and return its SHA-256.
pub async fn store(pool: &PgPool, bytes: &[u8]) -> sqlx::Result<String> {
    let sha = sha256_hex(bytes);
    sqlx::query(
        "INSERT INTO \"__plugin_package\" (sha256, bytes, size) VALUES ($1, $2, $3) \
         ON CONFLICT (sha256) DO NOTHING",
    )
    .bind(&sha)
    .bind(bytes)
    .bind(bytes.len() as i64)
    .execute(pool)
    .await?;
    Ok(sha)
}

pub async fn load(conn: &mut PgConnection, sha256: &str) -> sqlx::Result<Option<Vec<u8>>> {
    sqlx::query_scalar("SELECT bytes FROM \"__plugin_package\" WHERE sha256 = $1")
        .bind(sha256)
        .fetch_optional(conn)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn files() -> BTreeMap<String, Vec<u8>> {
        let manifest = json!({
            "name": "whatsapp", "version": "1.0.0", "title": "WhatsApp", "loom_api": "^1",
            "namespace": "wa", "settings": "doctypes/wa_settings.json",
        });
        let doctype = |name: &str| {
            json!({ "name": name, "module": "WhatsApp", "fields": [] })
                .to_string()
                .into_bytes()
        };
        BTreeMap::from([
            ("plugin.json".to_string(), manifest.to_string().into_bytes()),
            (
                "dist/server.js".to_string(),
                b"export default { setup() {} };".to_vec(),
            ),
            (
                "doctypes/wa_conversation.json".to_string(),
                doctype("WA Conversation"),
            ),
            (
                "doctypes/wa_settings.json".to_string(),
                doctype("WA Settings"),
            ),
            ("src/server.ts".to_string(), b"// source".to_vec()),
        ])
    }

    #[test]
    fn round_trips_and_is_deterministic() {
        let bytes = write(&files());
        assert_eq!(bytes, write(&files()));
        let p = read(&bytes).unwrap();
        assert_eq!(p.sha256, sha256_hex(&bytes));
        assert_eq!(p.manifest.name(), "whatsapp");
        assert_eq!(p.doctype_names(), ["WA Conversation", "WA Settings"]);
        assert!(p.files.contains_key("src/server.ts"));
    }

    /// A DocType that installing would refuse is refused when the package
    /// is read, so `loom plugin pack` and its tests catch it first.
    #[test]
    fn doctypes_installing_would_refuse_are_refused() {
        let mut f = files();
        f.insert(
            "doctypes/wa_shipment.json".into(),
            json!({ "name": "WA Shipment", "module": "WhatsApp", "fields": [
                { "fieldname": "order", "fieldtype": "Data", "label": "Order" }
            ] })
            .to_string()
            .into_bytes(),
        );
        let errors = read(&write(&f)).unwrap_err().join("\n");
        assert!(
            errors.contains("doctypes/wa_shipment.json: Validation: WA Shipment: Invalid fieldname 'order': it is a reserved SQL word"),
            "{errors}"
        );
    }

    #[test]
    fn tampering_and_bad_contents_are_refused() {
        // Change a file after CHECKSUMS was written.
        let mut f = files();
        let bytes = write(&f);
        let mut unpacked = unpack(&bytes).unwrap();
        unpacked.insert(
            "dist/server.js".into(),
            b"export default { setup() { evil(); } };".to_vec(),
        );
        let sums = unpacked.remove("CHECKSUMS").unwrap();
        let errors = check_sums(&unpacked, &sums);
        assert_eq!(errors, ["dist/server.js does not match its checksum"]);

        f.insert(
            "doctypes/conversation.json".into(),
            json!({ "name": "Conversation", "module": "Other" })
                .to_string()
                .into_bytes(),
        );
        f.remove("dist/server.js");
        let errors = read(&write(&f)).unwrap_err().join("\n");
        assert!(errors.contains("dist/server.js is missing"), "{errors}");
        assert!(errors.contains("must be named 'WA <Name>'"), "{errors}");
        assert!(
            errors.contains("module must be the plugin's title"),
            "{errors}"
        );

        assert!(read(b"not a package").is_err());
        assert!(read(&vec![0u8; MAX_PACKAGE_BYTES + 1]).unwrap_err()[0].contains("limit is 20 MB"));
    }

    #[test]
    fn paths_must_stay_inside_the_package() {
        assert_eq!(
            clean_path("./dist/server.js").as_deref(),
            Some("dist/server.js")
        );
        for bad in ["/etc/passwd", "../x", "a/../../x", "", "a\\b"] {
            assert!(clean_path(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_signature_covers_every_file() {
        let (private, public) = crate::signature::generate();
        let signed = write_signed(&files(), &private).unwrap();
        let pkg = read(&signed).unwrap();
        assert_eq!(pkg.signature, Signature::Valid { key: public });
        assert_eq!(
            read(&write(&files())).unwrap().signature,
            Signature::Unsigned
        );

        // A file changed after signing, with CHECKSUMS made to match.
        let mut tampered = pkg.files.clone();
        tampered.insert(
            "dist/server.js".into(),
            b"export default { setup() { steal(); } };".to_vec(),
        );
        let rest: BTreeMap<_, _> = tampered
            .iter()
            .filter(|(p, _)| *p != "CHECKSUMS")
            .map(|(p, b)| (p.clone(), b.clone()))
            .collect();
        tampered.insert("CHECKSUMS".into(), checksums(&rest));
        let errors = read(&tar_gz(&tampered)).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.contains("signature invalid: the signature doesn't match")),
            "{errors:?}"
        );
    }
}
