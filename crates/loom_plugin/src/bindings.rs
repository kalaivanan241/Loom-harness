//! The registering calls `setup(ctx)` makes, checked as they are made (so a
//! bad one throws at its own line in plugin code) and turned into
//! [`Registration`]s once setup succeeds.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::error::HostError;
use crate::manifest::ValidManifest;
use crate::permission::{Action, Permission};
use crate::registry::{Kind, Registration, Registry, HOOK_EVENTS, LIFECYCLE_EVENTS};
use crate::runtime::{Bindings, HostRequest};

const MAX_BODY: u64 = 1024 * 1024;
const MAX_BODY_LIMIT: u64 = 10 * 1024 * 1024;

/// The v1 registration API, as `service.method`.
pub const REGISTRATIONS: &[&str] = &[
    "hooks.on",
    "api.get",
    "api.post",
    "api.put",
    "api.patch",
    "api.delete",
    "queue.handle",
    "scheduler.cron",
    "scheduler.daily",
    "scheduler.every",
    "ctx.provide",
    "ctx.on",
    "ai.tool",
    "llm.tool",
    "ui.page",
    "ui.widget",
    "ui.slot",
    "ui.fieldType",
];

pub struct PluginBindings {
    manifest: Arc<ValidManifest>,
    owned: Vec<String>,
    registry: Arc<Registry>,
    /// What the first runtime's setup registered. Every later runtime must
    /// register the same.
    first: Mutex<Option<Vec<Registration>>>,
}

impl PluginBindings {
    pub fn new(manifest: Arc<ValidManifest>, owned: Vec<String>, registry: Arc<Registry>) -> Self {
        Self {
            manifest,
            owned,
            registry,
            first: Mutex::new(None),
        }
    }

    /// The registrations, once a runtime's setup has finished.
    pub fn registrations(&self) -> Option<Vec<Registration>> {
        self.first.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn registration(&self, r: &HostRequest) -> Result<Registration, HostError> {
        let m = &self.manifest;
        let arg = |i: usize| r.args.get(i).cloned().unwrap_or(Value::Null);
        let text = |i: usize, what: &str| -> Result<String, HostError> {
            match arg(i) {
                Value::String(s) if !s.trim().is_empty() => Ok(s),
                _ => Err(type_error(&format!(
                    "{}.{}: {what} must be a non-empty string",
                    r.service, r.method
                ))),
            }
        };
        let handler = |i: usize| -> Result<u32, HostError> {
            handler_ref(&arg(i)).ok_or_else(|| {
                type_error(&format!(
                    "{}.{}: argument {} must be a function",
                    r.service,
                    r.method,
                    i + 1
                ))
            })
        };
        let needs = |service: &str| -> Result<(), HostError> {
            match m.declares(service) {
                true => Ok(()),
                false => Err(HostError::new(
                    "NotDeclared",
                    format!("ctx.{service} needs \"{service}@1\" in requires in plugin.json"),
                )),
            }
        };
        let reg = |kind, key: String, handler, detail| Registration {
            kind,
            key,
            handler: Some(handler),
            detail,
        };

        Ok(match (r.service.as_str(), r.method.as_str()) {
            ("hooks", "on") => {
                needs("hooks")?;
                let doctype = text(0, "the DocType")?;
                let event = text(1, "the event")?;
                if !HOOK_EVENTS.contains(&event.as_str()) {
                    return Err(type_error(&format!(
                        "hooks.on: '{event}' is not a hook event; use one of {}",
                        HOOK_EVENTS.join(", ")
                    )));
                }
                if !m
                    .permissions
                    .allows_doc(Action::Read, &doctype, &self.owned)
                {
                    return Err(not_granted(&format!("doc:read:{doctype}"), "a hook on it"));
                }
                let detail = json!({ "doctype": doctype, "event": event });
                reg(
                    Kind::Hook,
                    format!("{doctype}:{event}"),
                    handler(2)?,
                    detail,
                )
            }
            ("api", verb @ ("get" | "post" | "put" | "patch" | "delete")) => {
                needs("api")?;
                let path = text(0, "the path")?;
                if !crate::permission::valid_path(&path) {
                    return Err(type_error(&format!(
                        "api.{verb}: '{path}' must start with / and use letters, digits, - _ . and :param segments"
                    )));
                }
                let opts = arg(2);
                let public = match opts.get("auth").and_then(Value::as_str) {
                    None | Some("user") => false,
                    Some("public") => true,
                    Some(other) => {
                        return Err(type_error(&format!(
                            "api.{verb}: auth must be \"user\" or \"public\", not \"{other}\""
                        )))
                    }
                };
                let max_body = match opts.get("maxBody") {
                    None => MAX_BODY,
                    Some(v) => v.as_u64().filter(|n| *n <= MAX_BODY_LIMIT).ok_or_else(|| {
                        type_error(&format!(
                            "api.{verb}: maxBody is a number of bytes up to {MAX_BODY_LIMIT}"
                        ))
                    })?,
                };
                let perm = Permission::Api {
                    public,
                    path: path.clone(),
                };
                if !m.permissions.contains(&perm) {
                    return Err(not_granted(&perm.to_string(), "this route"));
                }
                let method = verb.to_uppercase();
                let detail = json!({ "method": method, "path": path, "public": public, "max_body": max_body });
                reg(Kind::Route, format!("{method} {path}"), handler(1)?, detail)
            }
            ("queue", "handle") => {
                needs("queue")?;
                let name = job_name(&text(0, "the job name")?, "queue.handle")?;
                reg(Kind::Job, name, handler(1)?, json!({}))
            }
            ("scheduler", kind @ ("cron" | "daily" | "every")) => {
                needs("scheduler")?;
                let name = job_name(&text(0, "the schedule name")?, &format!("scheduler.{kind}"))?;
                let when = text(1, "the time")?;
                let cron = match kind {
                    "cron" => when.clone(),
                    "daily" => daily(&when)?,
                    _ => every(&when)?,
                };
                loom_queue::scheduler::validate_cron(&cron)
                    .map_err(|e| type_error(&format!("scheduler.{kind}: {e}")))?;
                reg(Kind::Schedule, name, handler(2)?, json!({ "cron": cron }))
            }
            ("ctx", "provide") => {
                let key = text(0, "the service key")?;
                let Some((_, version)) = m.provides.iter().find(|(k, _)| *k == key) else {
                    return Err(type_error(&format!(
                        "ctx.provide: '{key}' is not in provides in plugin.json"
                    )));
                };
                let methods: BTreeMap<String, u32> = match arg(1) {
                    Value::Object(o) if !o.is_empty() => o
                        .iter()
                        .map(|(name, v)| handler_ref(v).map(|id| (name.clone(), id)))
                        .collect::<Option<_>>()
                        .ok_or_else(|| type_error("ctx.provide: every member of the implementation must be a function"))?,
                    _ => return Err(type_error("ctx.provide: the implementation must be an object of functions")),
                };
                let detail = json!({ "version": version.to_string(), "methods": methods });
                Registration {
                    kind: Kind::Service,
                    key,
                    handler: None,
                    detail,
                }
            }
            ("ctx", "on") => {
                let event = text(0, "the event")?;
                if !LIFECYCLE_EVENTS.contains(&event.as_str()) {
                    return Err(type_error(&format!(
                        "ctx.on: '{event}' is not an event; use {}",
                        LIFECYCLE_EVENTS.join(" or ")
                    )));
                }
                reg(Kind::Event, event, handler(1)?, json!({}))
            }
            ("ctx", "cleanup") => reg(Kind::Cleanup, "cleanup".into(), handler(0)?, json!({})),
            ("llm", "tool") => {
                needs("llm")?;
                let name = text(0, "the tool name")?;
                let ok = name.len() <= 64
                    && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                if !ok {
                    return Err(type_error(&format!(
                        "llm.tool: '{name}' must be letters, digits, _ and -"
                    )));
                }
                let def = arg(1);
                let description = def["description"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if description.is_empty() {
                    return Err(type_error(
                        "llm.tool: the definition needs a description (the model reads it)",
                    ));
                }
                let input = match &def["input"] {
                    Value::Null => json!({ "type": "object", "properties": {} }),
                    schema => schema.clone(),
                };
                if input["type"] != "object" || jsonschema::validator_for(&input).is_err() {
                    return Err(type_error(
                        "llm.tool: input must be a valid JSON Schema with \"type\": \"object\"",
                    ));
                }
                reg(
                    Kind::LlmTool,
                    name,
                    handler(2)?,
                    json!({ "description": description, "input": input }),
                )
            }
            ("ai", "tool") => {
                needs("ai")?;
                let name = text(0, "the tool name")?;
                let ok = name.len() <= 40
                    && name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                if !ok {
                    return Err(type_error(&format!(
                        "ai.tool: '{name}' must be lowercase letters, digits and _, starting with a letter"
                    )));
                }
                let def = arg(1);
                let description = def["description"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if description.is_empty() {
                    return Err(type_error(
                        "ai.tool: the definition needs a description (the model reads it)",
                    ));
                }
                let input = match &def["input"] {
                    Value::Null => json!({ "type": "object", "properties": {} }),
                    schema => schema.clone(),
                };
                if input["type"] != "object" {
                    return Err(type_error(
                        "ai.tool: input must be a JSON Schema with \"type\": \"object\"",
                    ));
                }
                if let Err(e) = jsonschema::validator_for(&input) {
                    return Err(type_error(&format!(
                        "ai.tool: input is not a valid JSON Schema: {e}"
                    )));
                }
                let detail = json!({
                    "name": format!("{}__{name}", m.namespace()),
                    "description": description,
                    "input": input,
                    "read_only": def["readOnly"].as_bool().unwrap_or(false),
                });
                reg(Kind::Tool, name, handler(2)?, detail)
            }
            ("ui", method @ ("slot" | "fieldType")) => {
                needs("ui")?;
                let slot = method == "slot";
                let call = format!("ui.{method}");
                let key = text(
                    0,
                    if slot {
                        "the slot"
                    } else {
                        "the field type's name"
                    },
                )?;
                let perm = if slot {
                    if !crate::ui::SLOTS.contains(&key.as_str()) {
                        return Err(type_error(&format!(
                            "ui.slot: '{key}' is not a slot; use {}",
                            crate::ui::SLOTS.join(", ")
                        )));
                    }
                    Permission::UiSlot(key.clone())
                } else {
                    let ok = key.len() <= 40
                        && key.starts_with(|c: char| c.is_ascii_lowercase())
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                    if !ok {
                        return Err(type_error(&format!(
                            "ui.fieldType: '{key}' must be lowercase letters, digits and -"
                        )));
                    }
                    Permission::UiFieldType
                };
                if !m.permissions.contains(&perm) {
                    return Err(not_granted(&perm.to_string(), &call));
                }
                let def = arg(1);
                let entry = def["entry"].as_str().unwrap_or_default().to_string();
                if !crate::ui::valid_file(&entry) || !entry.ends_with(".js") {
                    return Err(type_error(&format!(
                        "{call}: entry is a .js module in dist/ui, e.g. \"rating.js\" (built from ui/rating.ts)"
                    )));
                }
                let title = def["title"].as_str().unwrap_or(&key).trim().to_string();
                Registration {
                    kind: if slot { Kind::Slot } else { Kind::FieldType },
                    key,
                    handler: None,
                    detail: json!({ "title": title, "entry": entry, "size": null }),
                }
            }
            ("ui", kind @ ("page" | "widget")) => {
                needs("ui")?;
                let perm = if kind == "page" {
                    Permission::UiPage
                } else {
                    Permission::UiWidget
                };
                if !m.permissions.contains(&perm) {
                    return Err(not_granted(&perm.to_string(), &format!("ui.{kind}")));
                }
                let def = arg(0);
                let call = format!("ui.{kind}");
                let key = def[if kind == "page" { "route" } else { "name" }]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let words = key.split('/').all(|w| {
                    !w.is_empty()
                        && w.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                });
                if !words || key.len() > 64 || (kind == "widget" && key.contains('/')) {
                    return Err(type_error(&format!(
                        "{call}: '{key}' must be lowercase letters, digits and - (a page's route may have / between words)"
                    )));
                }
                let title = def["title"].as_str().unwrap_or_default().trim().to_string();
                if title.is_empty() || title.chars().count() > 80 {
                    return Err(type_error(&format!(
                        "{call}: give a title (80 characters at most)"
                    )));
                }
                let entry = def["entry"].as_str().unwrap_or_default().to_string();
                if !crate::ui::valid_file(&entry) || !entry.ends_with(".html") {
                    return Err(type_error(&format!(
                        "{call}: entry is an .html file in dist/ui, e.g. \"index.html\""
                    )));
                }
                let size = match (kind, def["size"].as_str()) {
                    ("page", _) => None,
                    (_, None) => Some("medium"),
                    (_, Some(s @ ("small" | "medium" | "large"))) => Some(s),
                    (_, Some(other)) => {
                        return Err(type_error(&format!(
                            "ui.widget: size is small, medium or large, not {other}"
                        )))
                    }
                };
                let kind = if kind == "page" {
                    Kind::Page
                } else {
                    Kind::Widget
                };
                Registration {
                    kind,
                    key,
                    handler: None,
                    detail: json!({ "title": title, "entry": entry, "size": size }),
                }
            }
            (s, m) => {
                return Err(HostError::new(
                    "NotFound",
                    format!("ctx.{s}.{m} is not a registration"),
                ))
            }
        })
    }
}

impl Bindings for PluginBindings {
    fn sync_methods(&self) -> Vec<String> {
        REGISTRATIONS
            .iter()
            .chain(crate::helpers::SYNC_HELPERS)
            .map(|s| s.to_string())
            .chain(["ctx.has".to_string()])
            .collect()
    }

    fn call(&self, r: &HostRequest, in_setup: bool) -> Result<Value, HostError> {
        if let Some(out) = crate::helpers::call(&r.service, &r.method, &r.args) {
            return out;
        }
        match (r.service.as_str(), r.method.as_str()) {
            ("ctx", "has") => {
                let key = r.args.first().and_then(Value::as_str).unwrap_or_default();
                if !self.manifest.declares(key) {
                    return Err(HostError::new(
                        "NotDeclared",
                        format!("ctx.has('{key}'): add \"{key}@<major>\" to optional in plugin.json"),
                    ));
                }
                Ok(json!(self.registry.has(key)))
            }
            _ if !in_setup => Err(HostError::new(
                "NotAvailable",
                format!(
                    "ctx.{}.{} only works in setup(); registrations change when the plugin is re-enabled or its settings change",
                    r.service, r.method
                ),
            )),
            ("ctx", "dispose") => Ok(Value::Null),
            _ => {
                let reg = self.registration(r)?;
                Ok(json!({ "$disposable": { "kind": reg.kind.as_str(), "key": reg.key } }))
            }
        }
    }

    fn finish(&self, calls: &[HostRequest]) -> Result<(), String> {
        let mut regs: Vec<Registration> = Vec::new();
        for call in calls {
            if (call.service.as_str(), call.method.as_str()) == ("ctx", "dispose") {
                let token = call.args.first().cloned().unwrap_or_default();
                let (kind, key) = (token["kind"].as_str(), token["key"].as_str());
                regs.retain(|r| Some(r.kind.as_str()) != kind || Some(r.key.as_str()) != key);
                continue;
            }
            let name = format!("{}.{}", call.service, call.method);
            if !REGISTRATIONS.contains(&name.as_str()) && name != "ctx.cleanup" {
                continue; // ctx.has and the helpers register nothing
            }
            let reg = self.registration(call).map_err(|e| e.message)?;
            if regs.iter().any(|r| r.kind == reg.kind && r.key == reg.key) {
                return Err(format!(
                    "{} '{}' is registered twice",
                    reg.kind.as_str(),
                    reg.key
                ));
            }
            regs.push(reg);
        }
        let mut first = self.first.lock().unwrap_or_else(|e| e.into_inner());
        match first.as_ref() {
            None => {
                *first = Some(regs);
                Ok(())
            }
            Some(expected) if *expected == regs => Ok(()),
            Some(expected) => Err(format!(
                "setup() must register the same things every time: the first run registered {}; this run registered {}",
                summary(expected),
                summary(&regs)
            )),
        }
    }
}

fn summary(regs: &[Registration]) -> String {
    let parts: Vec<String> = regs
        .iter()
        .map(|r| format!("{} {}", r.kind.as_str(), r.key))
        .collect();
    match parts.is_empty() {
        true => "nothing".into(),
        false => parts.join(", "),
    }
}

fn handler_ref(v: &Value) -> Option<u32> {
    v.get("$handler")?.as_u64().map(|n| n as u32)
}

fn type_error(message: &str) -> HostError {
    HostError::new("TypeError", message)
}

fn not_granted(permission: &str, what: &str) -> HostError {
    HostError::not_granted(
        permission,
        format!("{what} needs \"{permission}\" in permissions in plugin.json"),
    )
}

fn job_name(name: &str, call: &str) -> Result<String, HostError> {
    let ok = name.len() <= 100
        && name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.".contains(c));
    match ok {
        true => Ok(name.to_string()),
        false => Err(type_error(&format!(
            "{call}: '{name}' must be lowercase letters, digits, _ - and ., starting with a letter"
        ))),
    }
}

/// `"09:30"` → `30 9 * * *` (UTC).
fn daily(at: &str) -> Result<String, HostError> {
    let parsed = at
        .split_once(':')
        .and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)))
        .filter(|(h, m)| *h < 24 && *m < 60 && at.len() == 5);
    match parsed {
        Some((h, m)) => Ok(format!("{m} {h} * * *")),
        None => Err(type_error(&format!(
            "scheduler.daily: '{at}' must be HH:MM in UTC, e.g. \"09:00\""
        ))),
    }
}

/// `"15m"` → `*/15 * * * *`, `"2h"` → `0 */2 * * *`. Only intervals that
/// divide an hour or a day evenly, one minute or more.
fn every(interval: &str) -> Result<String, HostError> {
    let bad = || {
        type_error(&format!(
            "scheduler.every: '{interval}' must be minutes that divide an hour (\"1m\" … \"30m\") or hours that divide a day (\"1h\" … \"12h\")"
        ))
    };
    let (n, unit) = interval.split_at(interval.len().saturating_sub(1));
    let n: u32 = n.parse().map_err(|_| bad())?;
    match unit {
        "m" if (1..60).contains(&n) && 60 % n == 0 => Ok(match n {
            1 => "* * * * *".into(),
            n => format!("*/{n} * * * *"),
        }),
        "h" if (1..24).contains(&n) && 24 % n == 0 => Ok(match n {
            1 => "0 * * * *".into(),
            n => format!("0 */{n} * * *"),
        }),
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest;

    fn bindings(permissions: &[&str]) -> PluginBindings {
        let m = manifest::parse(
            &json!({
                "name": "acme-crm", "version": "1.0.0", "title": "CRM", "loom_api": "^1",
                "namespace": "acme",
                "requires": ["hooks@1", "api@1", "queue@1", "scheduler@1"],
                "optional": ["messaging.whatsapp@1"],
                "provides": [{ "key": "acme.crm", "version": "1.2.0" }],
                "permissions": permissions,
            })
            .to_string(),
        )
        .unwrap();
        PluginBindings::new(
            Arc::new(m),
            vec!["ACME Lead".into()],
            Arc::new(Registry::new()),
        )
    }

    fn req(service: &str, method: &str, args: Value) -> HostRequest {
        HostRequest {
            service: service.into(),
            method: method.into(),
            args: args.as_array().unwrap().clone(),
        }
    }

    const F: fn(u32) -> Value = |id| json!({ "$handler": id });

    #[test]
    fn registrations_are_checked_against_the_manifest() {
        let b = bindings(&["doc:read:*", "api:public:/hook"]);
        let ok = |r: HostRequest| b.call(&r, true).map(|_| ()).map_err(|e| e.message);
        assert_eq!(
            ok(req(
                "hooks",
                "on",
                json!(["ACME Lead", "before_save", F(0)])
            )),
            Ok(())
        );
        let err = |r: HostRequest| b.call(&r, true).unwrap_err();
        assert_eq!(
            err(req("hooks", "on", json!(["Customer", "before_save", F(0)])))
                .permission
                .as_deref(),
            Some("doc:read:Customer")
        );
        assert!(
            err(req("hooks", "on", json!(["ACME Lead", "on_trash", F(0)])))
                .message
                .contains("not a hook event")
        );
        assert_eq!(
            ok(req(
                "api",
                "post",
                json!(["/hook", F(1), { "auth": "public" }])
            )),
            Ok(())
        );
        assert_eq!(
            err(req("api", "post", json!(["/hook", F(1)])))
                .permission
                .as_deref(),
            Some("api:auth:/hook")
        );
        assert!(
            err(req("ctx", "provide", json!(["acme.other", { "x": F(2) }])))
                .message
                .contains("not in provides")
        );
        assert!(err(req("scheduler", "every", json!(["sync", "7m", F(3)])))
            .message
            .contains("divide an hour"));
        assert!(err(req(
            "scheduler",
            "cron",
            json!(["sync", "61 * * * *", F(3)])
        ))
        .message
        .contains("minute"));
    }

    #[test]
    fn registering_after_setup_and_undeclared_services_are_refused() {
        let b = bindings(&["doc:read:*"]);
        let r = req("hooks", "on", json!(["ACME Lead", "validate", F(0)]));
        assert_eq!(b.call(&r, false).unwrap_err().name, "NotAvailable");
        assert_eq!(
            b.call(&req("ctx", "has", json!(["messaging.whatsapp"])), false),
            Ok(json!(false))
        );
        assert_eq!(
            b.call(&req("ctx", "has", json!(["acme.billing"])), false)
                .unwrap_err()
                .name,
            "NotDeclared"
        );
    }

    #[test]
    fn every_runtime_must_register_the_same_things() {
        let b = bindings(&["doc:read:*"]);
        let hook = |e: &str| req("hooks", "on", json!(["ACME Lead", e, F(0)]));
        let dispose = req(
            "ctx",
            "dispose",
            json!([{ "kind": "hook", "key": "ACME Lead:validate" }]),
        );
        b.finish(&[hook("before_save"), hook("validate"), dispose.clone()])
            .unwrap();
        assert_eq!(b.registrations().unwrap().len(), 1);
        b.finish(&[hook("before_save")]).unwrap();
        let err = b
            .finish(&[hook("before_save"), hook("validate")])
            .unwrap_err();
        assert!(err.contains("the same things every time"), "{err}");
        assert!(b
            .finish(&[hook("validate"), hook("validate")])
            .unwrap_err()
            .contains("twice"));
    }

    #[test]
    fn schedule_shorthands() {
        assert_eq!(daily("09:30").unwrap(), "30 9 * * *");
        assert!(daily("9:30").is_err());
        assert_eq!(every("1m").unwrap(), "* * * * *");
        assert_eq!(every("15m").unwrap(), "*/15 * * * *");
        assert_eq!(every("6h").unwrap(), "0 */6 * * *");
        for bad in ["0m", "45m", "5h", "1d", "m"] {
            assert!(every(bad).is_err(), "{bad}");
        }
    }
}
