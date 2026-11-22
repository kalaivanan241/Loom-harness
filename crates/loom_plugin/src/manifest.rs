//! `plugin.json`: the shape (a JSON Schema generated from [`Manifest`]) and
//! the rules beyond it.

use schemars::JsonSchema;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use crate::permission::PermissionSet;

/// The plugin API this host implements. `loom_api` ranges are checked
/// against it.
pub const API_VERSION: Version = Version::new(1, 0, 0);

/// Core services and the major version each provides. P2 adds `http`,
/// `email`, `notify`, `realtime`, `llm`, `ai` and `ui`.
pub const CORE_SERVICES: &[(&str, u64)] = &[
    ("docs", 1),
    ("hooks", 1),
    ("api", 1),
    ("queue", 1),
    ("scheduler", 1),
    ("settings", 1),
    ("secrets", 1),
    ("kv", 1),
    ("log", 1),
    ("crypto", 1),
    ("date", 1),
    ("decimal", 1),
    ("http", 1),
    ("ai", 1),
    ("llm", 1),
    ("email", 1),
    ("notify", 1),
    ("realtime", 1),
    ("ui", 1),
];

/// Interfaces the core defines and any plugin may implement:
/// `llm.provider.<name>` and so on.
pub const WELL_KNOWN_INTERFACES: &[&str] =
    &["llm.provider", "notify.channel", "messaging", "payment"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// `[a-z][a-z0-9-]{1,40}`, unique per site.
    pub name: String,
    /// Semver.
    pub version: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// A semver range of the plugin API, e.g. `^1.0`.
    pub loom_api: String,
    /// `[a-z][a-z0-9]{1,15}`, unique per site. Prefixes the plugin's
    /// DocTypes, routes and service keys.
    pub namespace: String,
    /// Services that must be available: `key@major`, e.g. `docs@1`.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Services the plugin uses when present (`ctx.has(key)`).
    #[serde(default)]
    pub optional: Vec<String>,
    #[serde(default)]
    pub provides: Vec<Provide>,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Path of the settings DocType JSON, e.g. `doctypes/wa_settings.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<String>,
    #[serde(default)]
    pub limits: Limits,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Provide {
    /// A well-known interface key (`llm.provider.<name>`, …) or
    /// `<namespace>.<name>`.
    pub key: String,
    /// Semver.
    pub version: String,
    /// The `.d.ts` describing the service, for consumers' types.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub types: Option<String>,
}

/// Quotas, enforced from P2. P1 accepts and stores them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_tokens_per_day: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_calls_per_minute: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emails_per_day: Option<u64>,
}

/// `key@major`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServiceReq {
    pub key: String,
    pub major: u64,
}

impl ServiceReq {
    pub fn is_core(&self) -> bool {
        !self.key.contains('.')
    }

    pub fn matches(&self, key: &str, version: &Version) -> bool {
        self.key == key && version.major == self.major
    }
}

impl std::fmt::Display for ServiceReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.key, self.major)
    }
}

/// A manifest that passed every rule.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidManifest {
    pub manifest: Manifest,
    pub version: Version,
    pub requires: Vec<ServiceReq>,
    pub optional: Vec<ServiceReq>,
    pub provides: Vec<(String, Version)>,
    pub permissions: PermissionSet,
}

impl ValidManifest {
    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    pub fn namespace(&self) -> &str {
        &self.manifest.namespace
    }

    /// Whether the plugin may use service `key` (it is in `requires` or
    /// `optional`).
    pub fn declares(&self, key: &str) -> bool {
        self.requires
            .iter()
            .chain(&self.optional)
            .any(|r| r.key == key)
    }
}

/// The JSON Schema of `plugin.json`, published with the SDK.
pub fn schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Manifest)).unwrap_or_default()
}

/// Parse and check `plugin.json`. Every problem is reported, not just the
/// first.
pub fn parse(json: &str) -> Result<ValidManifest, Vec<String>> {
    let manifest: Manifest = serde_json::from_str(json).map_err(|e| vec![e.to_string()])?;
    validate(manifest)
}

pub fn validate(manifest: Manifest) -> Result<ValidManifest, Vec<String>> {
    let mut errors = Vec::new();
    let m = &manifest;

    if !(m.name.len() >= 2 && m.name.len() <= 41 && word(&m.name, '-')) {
        errors.push(format!(
            "name '{}': use 2-41 lowercase letters, digits and -, starting with a letter",
            m.name
        ));
    }
    if !(m.namespace.len() >= 2 && m.namespace.len() <= 16 && word(&m.namespace, '\0')) {
        errors.push(format!(
            "namespace '{}': use 2-16 lowercase letters and digits, starting with a letter",
            m.namespace
        ));
    }
    if m.title.trim().is_empty() {
        errors.push("title is required".into());
    }
    let version = Version::parse(&m.version)
        .map_err(|e| errors.push(format!("version '{}': {e}", m.version)))
        .ok();
    match VersionReq::parse(&m.loom_api) {
        Ok(req) if req.matches(&API_VERSION) => {}
        Ok(_) => errors.push(format!(
            "loom_api '{}' does not include this host's plugin API ({API_VERSION})",
            m.loom_api
        )),
        Err(e) => errors.push(format!("loom_api '{}': {e}", m.loom_api)),
    }

    let mut reqs = |list: &[String], field: &str| -> Vec<ServiceReq> {
        let mut out = Vec::new();
        for s in list {
            match parse_req(s) {
                Ok(r) if r.is_core() && !CORE_SERVICES.contains(&(r.key.as_str(), r.major)) => {
                    errors.push(format!(
                        "{field}: '{s}' is not a service this version of Loom provides"
                    ))
                }
                Ok(r) => out.push(r),
                Err(e) => errors.push(format!("{field}: {e}")),
            }
        }
        out
    };
    let requires = reqs(&m.requires, "requires");
    let optional = reqs(&m.optional, "optional");
    for r in &requires {
        if optional.contains(r) {
            errors.push(format!("'{r}' is in both requires and optional"));
        }
    }

    let mut provides = Vec::new();
    for p in &m.provides {
        let own = p
            .key
            .strip_prefix(&format!("{}.", m.namespace))
            .is_some_and(|rest| word(rest, '_'));
        if !(own || well_known(&p.key)) {
            errors.push(format!(
                "provides '{}': use {}.<name> or a well-known interface ({})",
                p.key,
                m.namespace,
                WELL_KNOWN_INTERFACES
                    .iter()
                    .map(|k| format!("{k}.<name>"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        match Version::parse(&p.version) {
            Ok(v) => provides.push((p.key.clone(), v)),
            Err(e) => errors.push(format!("provides '{}' version '{}': {e}", p.key, p.version)),
        }
        if requires.iter().any(|r| r.key == p.key) {
            errors.push(format!("'{}' requires its own service", p.key));
        }
    }

    let permissions = PermissionSet::parse(&m.permissions)
        .map_err(|e| errors.extend(e.into_iter().map(|e| format!("permissions: {e}"))))
        .unwrap_or_default();

    match (errors.is_empty(), version) {
        (true, Some(version)) => Ok(ValidManifest {
            manifest,
            version,
            requires,
            optional,
            provides,
            permissions,
        }),
        _ => Err(errors),
    }
}

/// A DocType a plugin owns is named `<NAMESPACE> <Name>`, e.g.
/// `WA Conversation`.
pub fn check_doctype_name(namespace: &str, doctype: &str) -> Result<(), String> {
    let prefix = format!("{} ", namespace.to_uppercase());
    match doctype.strip_prefix(&prefix) {
        Some(rest) if !rest.trim().is_empty() => Ok(()),
        _ => Err(format!(
            "DocType '{doctype}' must be named '{prefix}<Name>'"
        )),
    }
}

/// Field names starting with this are reserved for the plugin's future
/// custom fields on other DocTypes.
pub fn reserved_field_prefix(namespace: &str) -> String {
    format!("{namespace}_")
}

pub(crate) fn valid_service_key(key: &str) -> bool {
    let mut parts = key.split('.');
    let first = parts.next().unwrap_or("");
    key.contains('.') && word(first, '\0') && parts.all(|p| word(p, '_'))
}

fn well_known(key: &str) -> bool {
    WELL_KNOWN_INTERFACES.iter().any(|k| {
        key.strip_prefix(k)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|name| word(name, '_'))
    })
}

fn parse_req(s: &str) -> Result<ServiceReq, String> {
    let (key, major) = s
        .split_once('@')
        .ok_or_else(|| format!("'{s}' must be key@major, e.g. docs@1"))?;
    let major = major
        .parse::<u64>()
        .map_err(|_| format!("'{s}': the version is a major number, e.g. @1"))?;
    if !(word(key, '\0') || valid_service_key(key)) {
        return Err(format!("'{s}': '{key}' is not a service key"));
    }
    Ok(ServiceReq {
        key: key.to_string(),
        major,
    })
}

/// Lowercase letters and digits starting with a letter, plus `extra`.
fn word(s: &str, extra: char) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == extra)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest(patch: serde_json::Value) -> Result<ValidManifest, Vec<String>> {
        let mut m = json!({
            "name": "whatsapp-assistant",
            "version": "1.0.0",
            "title": "WhatsApp Assistant",
            "loom_api": "^1.0",
            "namespace": "wa",
            "requires": ["docs@1", "hooks@1", "api@1", "queue@1", "secrets@1"],
            "optional": ["acme.crm@2"],
            "provides": [{ "key": "messaging.whatsapp", "version": "1.0.0", "types": "src/service.d.ts" }],
            "permissions": ["api:public:/webhooks/whatsapp", "doc:write:*", "doc:read:Customer"],
            "limits": { "llm_tokens_per_day": 200000 }
        });
        for (k, v) in patch.as_object().unwrap() {
            m[k] = v.clone();
        }
        parse(&m.to_string())
    }

    #[test]
    fn a_valid_manifest() {
        let m = manifest(json!({})).unwrap();
        assert_eq!(m.version, Version::new(1, 0, 0));
        assert_eq!(m.requires.len(), 5);
        assert!(m.declares("acme.crm"));
        assert_eq!(m.provides[0].0, "messaging.whatsapp");
    }

    #[test]
    fn every_problem_is_reported() {
        let errors = manifest(json!({
            "name": "WhatsApp",
            "namespace": "w",
            "version": "1.0",
            "loom_api": "^2",
            "requires": ["docs", "teleport@1", "docs@one"],
            "provides": [{ "key": "crm.thing", "version": "1.0.0" }],
            "permissions": ["doc:read:Cust*", "fs:read"],
        }))
        .unwrap_err();
        let text = errors.join("\n");
        for needle in [
            "name 'WhatsApp'",
            "namespace 'w'",
            "version '1.0'",
            "loom_api '^2'",
            "'docs' must be key@major",
            "'teleport@1' is not a service this version of Loom provides",
            "'docs@one'",
            "provides 'crm.thing'",
            "'doc:read:Cust*'",
            "'fs:read'",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in\n{text}");
        }
    }

    #[test]
    fn unknown_fields_and_limits_are_errors() {
        assert!(manifest(json!({ "permisions": [] })).is_err());
        assert!(manifest(json!({ "limits": { "cpu": 5 } })).is_err());
    }

    #[test]
    fn provides_own_namespace_or_well_known_keys() {
        for key in [
            "wa.inbox",
            "llm.provider.anthropic",
            "notify.channel.sms",
            "payment.stripe",
        ] {
            let p = json!([{ "key": key, "version": "1.0.0" }]);
            assert!(manifest(json!({ "provides": p })).is_ok(), "{key}");
        }
        for key in ["llm.provider", "other.inbox", "wa", "messaging"] {
            let p = json!([{ "key": key, "version": "1.0.0" }]);
            assert!(manifest(json!({ "provides": p })).is_err(), "{key}");
        }
    }

    #[test]
    fn doctype_names_and_the_schema() {
        assert!(check_doctype_name("wa", "WA Conversation").is_ok());
        assert!(check_doctype_name("wa", "Conversation").is_err());
        assert!(check_doctype_name("wa", "WA ").is_err());
        let schema = schema();
        assert_eq!(schema["title"], "Manifest");
        assert!(schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("namespace")));
    }
}
