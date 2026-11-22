//! Permission strings from a manifest, parsed into one typed enum, with the
//! plain-language text the approval screen shows. The frontend never
//! re-implements these descriptions.

use std::collections::BTreeSet;
use std::fmt;

use loom_core::perms::grant::{DocAction, PluginGrant};

/// Which DocTypes a `doc:` permission covers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DocTypeSel {
    Name(String),
    /// `*`: the DocTypes this plugin owns, and nothing else.
    Own,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    Doc {
        action: Action,
        doctype: DocTypeSel,
    },
    /// `api:public:<path>` (no sign-in) or `api:auth:<path>`.
    Api {
        public: bool,
        path: String,
    },
    /// `http:graph.facebook.com` or `http:*.example.com`.
    Http(String),
    Secret(String),
    EmailSend,
    Notify(String),
    LlmUse,
    /// `service:<key>`: use another plugin's service.
    Service(String),
    UiPage,
    UiWidget,
    /// `ui:read:<DocType>`: a DocType the plugin's pages and widgets may
    /// read through the desk's bridge (and no other).
    UiRead(String),
    UiSlot(String),
    UiFieldType,
}

/// [`DocAction`] with an order, so permission sets sort the same way every
/// time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    Read,
    Write,
    Submit,
    Delete,
}

impl Action {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "read" => Action::Read,
            "write" => Action::Write,
            "submit" => Action::Submit,
            "delete" => Action::Delete,
            _ => return None,
        })
    }

    pub fn doc_action(self) -> DocAction {
        match self {
            Action::Read => DocAction::Read,
            Action::Write => DocAction::Write,
            Action::Submit => DocAction::Submit,
            Action::Delete => DocAction::Delete,
        }
    }

    fn as_str(self) -> &'static str {
        self.doc_action().as_str()
    }
}

impl Permission {
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = |why: &str| Err(format!("'{s}': {why}"));
        let mut parts = s.splitn(3, ':');
        let (kind, a, b) = (parts.next().unwrap_or(""), parts.next(), parts.next());
        Ok(match (kind, a, b) {
            ("doc", Some(action), Some(doctype)) => {
                let Some(action) = Action::parse(action) else {
                    return bad("the action must be read, write, submit or delete");
                };
                let doctype = match doctype {
                    "*" => DocTypeSel::Own,
                    d if d.trim() != d || d.is_empty() || d.contains('*') => {
                        return bad("name one DocType, or * for the plugin's own DocTypes")
                    }
                    d => DocTypeSel::Name(d.to_string()),
                };
                Permission::Doc { action, doctype }
            }
            ("api", Some(scope @ ("public" | "auth")), Some(path)) => {
                if !valid_path(path) {
                    return bad("the path must start with / and use letters, digits, - _ . and :param segments");
                }
                Permission::Api {
                    public: scope == "public",
                    path: path.to_string(),
                }
            }
            ("http", Some(domain), None) => {
                if !valid_domain(domain) {
                    return bad("name a domain such as api.example.com or *.example.com (no IP addresses, ports or a bare *)");
                }
                Permission::Http(domain.to_string())
            }
            ("secret", Some(name), None) if valid_name(name, '_') => {
                Permission::Secret(name.to_string())
            }
            ("email", Some("send"), None) => Permission::EmailSend,
            ("notify", Some(channel), None) if valid_name(channel, '-') => {
                Permission::Notify(channel.to_string())
            }
            ("llm", Some("use"), None) => Permission::LlmUse,
            ("service", Some(key), None) if crate::manifest::valid_service_key(key) => {
                Permission::Service(key.to_string())
            }
            ("ui", Some("page"), None) => Permission::UiPage,
            ("ui", Some("widget"), None) => Permission::UiWidget,
            ("ui", Some("fieldtype"), None) => Permission::UiFieldType,
            ("ui", Some("read"), Some(doctype)) => {
                if doctype.trim() != doctype || doctype.is_empty() || doctype.contains('*') {
                    return bad("name one DocType its pages may read");
                }
                Permission::UiRead(doctype.to_string())
            }
            ("ui", Some("slot"), Some(slot)) if valid_slot(slot) => {
                Permission::UiSlot(slot.to_string())
            }
            _ => return bad("not a permission Loom knows"),
        })
    }

    /// What the admin is asked to approve.
    pub fn describe(&self) -> String {
        match self {
            Permission::Doc { action, doctype } => {
                let what = match doctype {
                    DocTypeSel::Name(d) => format!("{d} records"),
                    DocTypeSel::Own => "records of its own DocTypes".into(),
                };
                match action {
                    Action::Read => format!("Read {what}"),
                    Action::Write => format!("Create and change {what}"),
                    Action::Submit => format!("Submit, cancel and amend {what}"),
                    Action::Delete => format!("Delete {what}"),
                }
            }
            Permission::Api { public: true, path } => {
                format!("Receive requests from anyone, without signing in, at {path}")
            }
            Permission::Api {
                public: false,
                path,
            } => {
                format!("Receive requests from signed-in users at {path}")
            }
            Permission::Http(d) => match d.strip_prefix("*.") {
                Some(parent) => format!("Send requests to any subdomain of {parent}"),
                None => format!("Send requests to {d}"),
            },
            Permission::Secret(name) => format!("Use the secret \u{201c}{name}\u{201d}"),
            Permission::EmailSend => "Send email".into(),
            Permission::Notify(channel) => format!("Send notifications through {channel}"),
            Permission::LlmUse => "Use the AI model (counts towards the site's AI usage)".into(),
            Permission::Service(key) => format!("Use the {key} service"),
            Permission::UiPage => {
                "Add pages to the app. A page can send any data it shows to other websites".into()
            }
            Permission::UiRead(doctype) => format!("Show {doctype} records on its pages"),
            Permission::UiWidget => "Add dashboard widgets".into(),
            Permission::UiSlot(slot) => format!("Add content to the {slot} area of the app"),
            Permission::UiFieldType => "Add field types to forms".into(),
        }
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Permission::Doc { action, doctype } => {
                let d = match doctype {
                    DocTypeSel::Name(d) => d.as_str(),
                    DocTypeSel::Own => "*",
                };
                write!(f, "doc:{}:{d}", action.as_str())
            }
            Permission::Api { public, path } => {
                write!(f, "api:{}:{path}", if *public { "public" } else { "auth" })
            }
            Permission::Http(d) => write!(f, "http:{d}"),
            Permission::Secret(n) => write!(f, "secret:{n}"),
            Permission::EmailSend => f.write_str("email:send"),
            Permission::Notify(c) => write!(f, "notify:{c}"),
            Permission::LlmUse => f.write_str("llm:use"),
            Permission::Service(k) => write!(f, "service:{k}"),
            Permission::UiPage => f.write_str("ui:page"),
            Permission::UiWidget => f.write_str("ui:widget"),
            Permission::UiRead(d) => write!(f, "ui:read:{d}"),
            Permission::UiSlot(s) => write!(f, "ui:slot:{s}"),
            Permission::UiFieldType => f.write_str("ui:fieldtype"),
        }
    }
}

/// A plugin's permissions, sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionSet(BTreeSet<Permission>);

impl PermissionSet {
    /// Parse every string; any unknown or malformed one is an error.
    pub fn parse<S: AsRef<str>>(strings: &[S]) -> Result<Self, Vec<String>> {
        let mut set = BTreeSet::new();
        let mut errors = Vec::new();
        for s in strings {
            match Permission::parse(s.as_ref()) {
                Ok(p) => {
                    set.insert(p);
                }
                Err(e) => errors.push(e),
            }
        }
        match errors.is_empty() {
            true => Ok(Self(set)),
            false => Err(errors),
        }
    }

    pub fn contains(&self, p: &Permission) -> bool {
        self.0.contains(p)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Permission> {
        self.0.iter()
    }

    /// What an upgrade adds and removes, for the approval screen.
    pub fn diff(&self, newer: &PermissionSet) -> (Vec<Permission>, Vec<Permission>) {
        let added = newer.0.difference(&self.0).cloned().collect();
        let removed = self.0.difference(&newer.0).cloned().collect();
        (added, removed)
    }

    /// Whether `action` on `doctype` is approved, with `*` meaning the
    /// plugin's own DocTypes.
    pub fn allows_doc(&self, action: Action, doctype: &str, owned: &[String]) -> bool {
        self.0.iter().any(|p| match p {
            Permission::Doc {
                action: a,
                doctype: sel,
            } if *a == action => match sel {
                DocTypeSel::Name(d) => d == doctype,
                DocTypeSel::Own => owned.iter().any(|o| o == doctype),
            },
            _ => false,
        })
    }

    /// The document part of the grant, with `*` expanded to `owned`.
    pub fn grant(&self, plugin: &str, version: &str, owned: &[String]) -> PluginGrant {
        let mut grant = PluginGrant {
            plugin: plugin.to_string(),
            version: version.to_string(),
            ..PluginGrant::default()
        };
        for p in &self.0 {
            if let Permission::Doc { action, doctype } = p {
                let names: Vec<&str> = match doctype {
                    DocTypeSel::Name(d) => vec![d.as_str()],
                    DocTypeSel::Own => owned.iter().map(String::as_str).collect(),
                };
                for d in names {
                    grant = grant.with(d, action.doc_action());
                }
            }
        }
        grant
    }
}

fn valid_name(s: &str, extra: char) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && s.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == extra)
}

fn valid_slot(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(|part| valid_name(part, '-'))
}

/// `/webhooks/whatsapp`, `/orders/:id`.
pub(crate) fn valid_path(path: &str) -> bool {
    path == "/"
        || (path.starts_with('/')
            && path.len() <= 200
            && path[1..].split('/').all(|seg| {
                let seg = seg.strip_prefix(':').unwrap_or(seg);
                !seg.is_empty()
                    && seg
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            }))
}

fn valid_domain(d: &str) -> bool {
    let host = d.strip_prefix("*.").unwrap_or(d);
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() >= 2
        && host.len() <= 253
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
        // An IP address is all digits; those go through no DNS check.
        && !labels.iter().all(|l| l.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_brief_list_and_round_trips() {
        for s in [
            "doc:read:Customer",
            "doc:write:WA Conversation",
            "doc:submit:Sales Invoice",
            "doc:delete:*",
            "api:public:/webhooks/whatsapp",
            "api:auth:/orders/:id",
            "http:graph.facebook.com",
            "http:*.example.com",
            "secret:whatsapp_token",
            "email:send",
            "notify:slack",
            "llm:use",
            "service:messaging.whatsapp",
            "ui:page",
            "ui:widget",
            "ui:slot:form.sidebar",
            "ui:fieldtype",
        ] {
            let p = Permission::parse(s).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(p.to_string(), s);
        }
    }

    #[test]
    fn refuses_unknown_and_over_broad_strings() {
        for s in [
            "doc:read:Cust*",
            "doc:*:Customer",
            "doc:read:",
            "doc:list:Customer",
            "http:*",
            "http:10.0.0.1",
            "http:example.com:8443",
            "http:localhost",
            "api:public:webhooks",
            "api:open:/x",
            "secret:Token",
            "service:docs",
            "fs:read",
            "email:read",
        ] {
            assert!(Permission::parse(s).is_err(), "{s} should not parse");
        }
    }

    #[test]
    fn plain_language() {
        let d = |s: &str| Permission::parse(s).unwrap().describe();
        assert_eq!(
            d("http:graph.facebook.com"),
            "Send requests to graph.facebook.com"
        );
        assert_eq!(d("doc:read:Customer"), "Read Customer records");
        assert_eq!(
            d("doc:write:*"),
            "Create and change records of its own DocTypes"
        );
        assert_eq!(
            d("http:*.example.com"),
            "Send requests to any subdomain of example.com"
        );
    }

    #[test]
    fn own_doctypes_expand_in_the_grant_and_upgrades_diff() {
        let v1 = PermissionSet::parse(&["doc:write:*", "doc:read:Customer"]).unwrap();
        let owned = vec!["WA Conversation".to_string(), "WA Message".to_string()];
        let grant = v1.grant("whatsapp", "1.0.0", &owned);
        assert!(grant.allows("WA Message", DocAction::Write));
        assert!(grant.allows("Customer", DocAction::Read));
        assert!(!grant.allows("Customer", DocAction::Write));
        assert!(v1.allows_doc(Action::Write, "WA Conversation", &owned));
        assert!(!v1.allows_doc(Action::Write, "Customer", &owned));

        let v2 = PermissionSet::parse(&["doc:write:*", "http:graph.facebook.com"]).unwrap();
        let (added, removed) = v1.diff(&v2);
        assert_eq!(added, [Permission::Http("graph.facebook.com".into())]);
        assert_eq!(removed.len(), 1);
    }
}
