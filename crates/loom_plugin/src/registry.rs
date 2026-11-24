//! What active plugins registered, in this process: the tables the hook
//! runner, routes, worker and scheduler read, and the service registry.
//! Every entry is added by one registration and removed by its disposer;
//! nothing is derived, so a leak after disabling is visible.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use loom_core::perms::grant::PluginGrant;
use semver::Version;
use serde_json::{json, Value};

use crate::manifest::{ServiceReq, ValidManifest, CORE_SERVICES};
use crate::pool::PluginPool;

/// v1 hook events. All run in the document's transaction except
/// `after_commit`, which goes through the outbox.
pub const HOOK_EVENTS: &[&str] = &[
    "before_insert",
    "before_save",
    "validate",
    "before_submit",
    "before_cancel",
    "after_save",
    "on_submit",
    "on_cancel",
    "after_commit",
];

/// Events `ctx.on` accepts.
pub const LIFECYCLE_EVENTS: &[&str] = &["service:available", "service:unavailable"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Hook,
    Route,
    Job,
    Schedule,
    Service,
    Event,
    Cleanup,
    Tool,
    LlmTool,
    /// `ctx.ui.page`: an iframe page in the desk.
    Page,
    /// `ctx.ui.widget`: an iframe widget on the home page.
    Widget,
    /// `ctx.ui.slot`: a module the desk mounts in one of its areas, for
    /// trusted plugins only.
    Slot,
    /// `ctx.ui.fieldType`: a module that edits fields with that `widget`,
    /// for trusted plugins only.
    FieldType,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Hook => "hook",
            Kind::Route => "route",
            Kind::Job => "job",
            Kind::Schedule => "schedule",
            Kind::Service => "service",
            Kind::Event => "event",
            Kind::Cleanup => "cleanup",
            Kind::Tool => "tool",
            Kind::LlmTool => "llm_tool",
            Kind::Page => "page",
            Kind::Widget => "widget",
            Kind::Slot => "slot",
            Kind::FieldType => "fieldtype",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "hook" => Kind::Hook,
            "route" => Kind::Route,
            "job" => Kind::Job,
            "schedule" => Kind::Schedule,
            "service" => Kind::Service,
            "event" => Kind::Event,
            "cleanup" => Kind::Cleanup,
            "tool" => Kind::Tool,
            "llm_tool" => Kind::LlmTool,
            "page" => Kind::Page,
            "widget" => Kind::Widget,
            "slot" => Kind::Slot,
            "fieldtype" => Kind::FieldType,
            _ => return None,
        })
    }
}

/// One thing `setup` registered.
#[derive(Debug, Clone, PartialEq)]
pub struct Registration {
    pub kind: Kind,
    /// Unique per plugin and kind: `Note:before_save`, `GET /orders/:id`,
    /// the job or schedule name, the service key, the event name.
    pub key: String,
    pub handler: Option<u32>,
    pub detail: Value,
}

/// A plugin version running in this process.
pub struct ActivePlugin {
    pub manifest: Arc<ValidManifest>,
    pub pool: PluginPool,
    /// The approved document permissions with `*` expanded. Callers set
    /// `service_user` for calls with no person behind them.
    pub grant: PluginGrant,
    pub owned_doctypes: Vec<String>,
    pub registrations: Vec<Registration>,
    /// For `ctx.secrets`; `None` when the site has no encryption key.
    pub secret_key: Option<Arc<crate::secrets::SecretKey>>,
    pub breaker: Arc<crate::breaker::Breaker>,
    /// Set by the test harness: what this plugin did.
    pub recorder: Option<Arc<Recorder>>,
    pub usage: crate::usage::Usage,
    /// Where `ctx.http.fetch` goes.
    pub http: Arc<dyn crate::outbound::Transport>,
    /// Scripted model replies for `ctx.llm.run` (tests and sandboxes).
    pub llm: Option<Arc<crate::llm::LlmMocks>>,
}

/// The host calls a plugin made and the handlers that ran, in order (for
/// `t.calls()` and test coverage).
#[derive(Default)]
pub struct Recorder {
    calls: std::sync::Mutex<Vec<(String, String)>>,
    handlers: std::sync::Mutex<std::collections::BTreeSet<u32>>,
    /// The latest host calls with their outcomes (Studio's inspector).
    trace: std::sync::Mutex<std::collections::VecDeque<Value>>,
    /// Every host call traced so far, including those the trace dropped.
    traced: std::sync::atomic::AtomicU64,
}

/// Host calls kept in a recorder's trace.
const TRACE_LEN: usize = 500;
/// Characters of a call's arguments kept in the trace.
const TRACE_ARGS: usize = 400;

impl Recorder {
    pub fn call(&self, service: &str, method: &str) {
        let mut calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
        calls.push((service.to_string(), method.to_string()));
    }

    /// A host call and how it went: `ok`, or the error's name, with the
    /// permission it lacked when that was why.
    pub fn traced(
        &self,
        service: &str,
        method: &str,
        args: &[Value],
        out: &Result<Value, crate::error::HostError>,
    ) {
        let mut args = Value::Array(args.to_vec()).to_string();
        if args.len() > TRACE_ARGS {
            let mut cut = TRACE_ARGS;
            while !args.is_char_boundary(cut) {
                cut -= 1;
            }
            args.truncate(cut);
            args.push('…');
        }
        let entry = match out {
            Ok(_) => {
                json!({ "call": format!("{service}.{method}"), "args": args, "outcome": "ok", "at": chrono::Utc::now() })
            }
            Err(e) => json!({
                "call": format!("{service}.{method}"), "args": args, "outcome": e.name,
                "permission": e.permission, "message": e.message, "at": chrono::Utc::now(),
            }),
        };
        let mut trace = self.trace.lock().unwrap_or_else(|e| e.into_inner());
        if trace.len() == TRACE_LEN {
            trace.pop_front();
        }
        trace.push_back(entry);
        self.traced
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// How many host calls have been traced.
    pub fn traced_count(&self) -> u64 {
        self.traced.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The host calls traced after the first `count` (those still kept).
    pub fn trace_since(&self, count: u64) -> Vec<Value> {
        let trace = self.trace.lock().unwrap_or_else(|e| e.into_inner());
        let total = self.traced.load(std::sync::atomic::Ordering::Relaxed);
        let new = total.saturating_sub(count).min(trace.len() as u64) as usize;
        trace.iter().skip(trace.len() - new).cloned().collect()
    }

    /// The latest host calls, oldest first.
    pub fn trace(&self) -> Vec<Value> {
        self.trace
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn handler(&self, id: u32) {
        self.handlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id);
    }

    /// The calls since the last `take_calls`, keeping them.
    pub fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The calls since the last `take_calls`.
    pub fn take_calls(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.calls.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn handlers_run(&self) -> std::collections::BTreeSet<u32> {
        self.handlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl ActivePlugin {
    pub fn name(&self) -> &str {
        self.manifest.name()
    }

    pub fn version(&self) -> String {
        self.manifest.version.to_string()
    }
}

/// A registered handler: which plugin, which function.
#[derive(Clone)]
pub struct Handler {
    pub plugin: Arc<ActivePlugin>,
    pub id: u32,
}

impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Handler({}#{})", self.plugin.name(), self.id)
    }
}

#[derive(Debug, Clone)]
pub struct Route {
    pub handler: Handler,
    pub method: String,
    /// Relative to the namespace: `/orders/:id`.
    pub path: String,
    pub public: bool,
    pub max_body: usize,
}

/// A plugin's `ctx.ai.tool`, for the assistant and MCP.
#[derive(Debug, Clone)]
pub struct Tool {
    pub handler: Handler,
    /// `<namespace>__<tool>`.
    pub name: String,
    pub description: String,
    /// JSON Schema of the input.
    pub input: Value,
    pub read_only: bool,
}

#[derive(Debug, Clone)]
pub struct Schedule {
    pub handler: Handler,
    pub name: String,
    pub cron: String,
}

impl Schedule {
    /// The scheduler's task id: `plugin:<name>/<schedule>`.
    pub fn task_id(&self) -> String {
        format!("plugin:{}/{}", self.handler.plugin.name(), self.name)
    }
}

/// A page or widget a plugin shows in the desk, in a sandboxed iframe.
#[derive(Clone)]
pub struct UiEntry {
    pub plugin: Arc<ActivePlugin>,
    pub kind: Kind,
    /// The page's route under `/app/p/<namespace>/`, or the widget's name.
    pub key: String,
    pub title: String,
    /// The HTML file in `dist/ui/`.
    pub entry: String,
    /// Widgets: small, medium or large.
    pub size: Option<String>,
}

#[derive(Clone)]
pub enum Provider {
    Core,
    Plugin {
        plugin: Arc<ActivePlugin>,
        /// Method name → handler.
        methods: BTreeMap<String, u32>,
    },
}

#[derive(Clone)]
pub struct ServiceEntry {
    pub version: Version,
    pub provider: Provider,
}

#[derive(Default)]
struct Tables {
    /// (DocType, event) → handlers in activation, then registration, order.
    hooks: BTreeMap<(String, String), Vec<Handler>>,
    /// (namespace, METHOD, path).
    routes: BTreeMap<(String, String, String), Route>,
    /// (plugin, job name).
    jobs: BTreeMap<(String, String), Handler>,
    /// Task id → schedule.
    schedules: BTreeMap<String, Schedule>,
    services: BTreeMap<String, ServiceEntry>,
    /// (plugin, event).
    events: BTreeMap<(String, String), Handler>,
    cleanups: BTreeMap<String, Handler>,
    /// `<namespace>__<tool>` → the tool.
    tools: BTreeMap<String, Tool>,
    /// (plugin, name) → a tool its `ctx.llm.run` may give the model.
    llm_tools: BTreeMap<(String, String), Tool>,
    /// (namespace, kind, route or name) → a page or widget.
    ui: BTreeMap<(String, &'static str, String), UiEntry>,
}

pub struct Registry {
    tables: RwLock<Tables>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    /// A registry with the core services.
    pub fn new() -> Self {
        let mut tables = Tables::default();
        for (key, major) in CORE_SERVICES {
            tables.services.insert(
                key.to_string(),
                ServiceEntry {
                    version: Version::new(*major, 0, 0),
                    provider: Provider::Core,
                },
            );
        }
        Self {
            tables: RwLock::new(tables),
        }
    }

    pub fn register(&self, plugin: &Arc<ActivePlugin>, reg: &Registration) -> Result<(), String> {
        let name = plugin.name().to_string();
        let handler = || Handler {
            plugin: plugin.clone(),
            id: reg.handler.unwrap_or(0),
        };
        let d = &reg.detail;
        let s = |k: &str| d[k].as_str().unwrap_or_default().to_string();
        let mut t = self.write();
        match reg.kind {
            Kind::Hook => {
                let list = t.hooks.entry((s("doctype"), s("event"))).or_default();
                if list.iter().any(|h| h.plugin.name() == name) {
                    return Err(format!("hook {} is already registered", reg.key));
                }
                list.push(handler());
            }
            Kind::Route => {
                let key = (
                    plugin.manifest.namespace().to_string(),
                    s("method"),
                    s("path"),
                );
                if t.routes.contains_key(&key) {
                    return Err(format!("route {} is already registered", reg.key));
                }
                let route = Route {
                    handler: handler(),
                    method: s("method"),
                    path: s("path"),
                    public: d["public"].as_bool().unwrap_or(false),
                    max_body: d["max_body"].as_u64().unwrap_or(0) as usize,
                };
                t.routes.insert(key, route);
            }
            Kind::Job => {
                if t.jobs.insert((name, reg.key.clone()), handler()).is_some() {
                    return Err(format!("job {} is already registered", reg.key));
                }
            }
            Kind::Schedule => {
                let schedule = Schedule {
                    handler: handler(),
                    name: reg.key.clone(),
                    cron: s("cron"),
                };
                if t.schedules.insert(schedule.task_id(), schedule).is_some() {
                    return Err(format!("schedule {} is already registered", reg.key));
                }
            }
            Kind::Service => {
                if let Some(existing) = t.services.get(&reg.key) {
                    let by = match &existing.provider {
                        Provider::Core => "Loom".to_string(),
                        Provider::Plugin { plugin, .. } => format!("plugin {}", plugin.name()),
                    };
                    return Err(format!(
                        "{} is already provided by {by}; only one provider can be active",
                        reg.key
                    ));
                }
                let version = s("version")
                    .parse()
                    .map_err(|e| format!("service {} version: {e}", reg.key))?;
                let methods = d["methods"]
                    .as_object()
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| Some((k.clone(), v.as_u64()? as u32)))
                            .collect()
                    })
                    .unwrap_or_default();
                let provider = Provider::Plugin {
                    plugin: plugin.clone(),
                    methods,
                };
                t.services
                    .insert(reg.key.clone(), ServiceEntry { version, provider });
            }
            Kind::Event => {
                if t.events
                    .insert((name, reg.key.clone()), handler())
                    .is_some()
                {
                    return Err(format!("ctx.on('{}') is already registered", reg.key));
                }
            }
            Kind::Cleanup => {
                t.cleanups.insert(name, handler());
            }
            Kind::Tool => {
                let tool = Tool {
                    handler: handler(),
                    name: s("name"),
                    description: s("description"),
                    input: d["input"].clone(),
                    read_only: d["read_only"].as_bool().unwrap_or(false),
                };
                if t.tools.insert(tool.name.clone(), tool).is_some() {
                    return Err(format!("tool {} is already registered", reg.key));
                }
            }
            Kind::LlmTool => {
                let tool = Tool {
                    handler: handler(),
                    name: reg.key.clone(),
                    description: s("description"),
                    input: d["input"].clone(),
                    read_only: false,
                };
                if t.llm_tools.insert((name, reg.key.clone()), tool).is_some() {
                    return Err(format!("llm tool {} is already registered", reg.key));
                }
            }
            Kind::Page | Kind::Widget | Kind::Slot | Kind::FieldType => {
                let entry = UiEntry {
                    plugin: plugin.clone(),
                    kind: reg.kind,
                    key: reg.key.clone(),
                    title: s("title"),
                    entry: s("entry"),
                    size: d["size"].as_str().map(String::from),
                };
                let key = (
                    plugin.manifest.namespace().to_string(),
                    reg.kind.as_str(),
                    reg.key.clone(),
                );
                if t.ui.insert(key, entry).is_some() {
                    return Err(format!(
                        "{} {} is already registered",
                        reg.kind.as_str(),
                        reg.key
                    ));
                }
            }
        }
        Ok(())
    }

    /// Remove one registration. False if it was not there.
    pub fn dispose(&self, plugin: &ActivePlugin, reg: &Registration) -> bool {
        let name = plugin.name();
        let d = &reg.detail;
        let s = |k: &str| d[k].as_str().unwrap_or_default().to_string();
        let mut t = self.write();
        match reg.kind {
            Kind::Hook => {
                let key = (s("doctype"), s("event"));
                let Some(list) = t.hooks.get_mut(&key) else {
                    return false;
                };
                let before = list.len();
                list.retain(|h| h.plugin.name() != name);
                let removed = list.len() < before;
                if list.is_empty() {
                    t.hooks.remove(&key);
                }
                removed
            }
            Kind::Route => {
                let key = (
                    plugin.manifest.namespace().to_string(),
                    s("method"),
                    s("path"),
                );
                t.routes.remove(&key).is_some()
            }
            Kind::Job => t
                .jobs
                .remove(&(name.to_string(), reg.key.clone()))
                .is_some(),
            Kind::Schedule => t
                .schedules
                .remove(&format!("plugin:{name}/{}", reg.key))
                .is_some(),
            Kind::Service => {
                let mine = matches!(
                    t.services.get(&reg.key),
                    Some(ServiceEntry { provider: Provider::Plugin { plugin: p, .. }, .. }) if p.name() == name
                );
                mine && t.services.remove(&reg.key).is_some()
            }
            Kind::Event => t
                .events
                .remove(&(name.to_string(), reg.key.clone()))
                .is_some(),
            Kind::Cleanup => t.cleanups.remove(name).is_some(),
            Kind::Tool => t.tools.remove(&s("name")).is_some(),
            Kind::LlmTool => t
                .llm_tools
                .remove(&(name.to_string(), reg.key.clone()))
                .is_some(),
            Kind::Page | Kind::Widget | Kind::Slot | Kind::FieldType => {
                t.ui.remove(&(
                    plugin.manifest.namespace().to_string(),
                    reg.kind.as_str(),
                    reg.key.clone(),
                ))
                .is_some()
            }
        }
    }

    /// Everything still registered for `plugin`, in any table.
    pub fn entries_for(&self, plugin: &str) -> Vec<(Kind, String)> {
        let t = self.read();
        let mut out = Vec::new();
        for ((doctype, event), list) in &t.hooks {
            if list.iter().any(|h| h.plugin.name() == plugin) {
                out.push((Kind::Hook, format!("{doctype}:{event}")));
            }
        }
        for route in t.routes.values() {
            if route.handler.plugin.name() == plugin {
                out.push((Kind::Route, format!("{} {}", route.method, route.path)));
            }
        }
        for (p, name) in t.jobs.keys() {
            if p == plugin {
                out.push((Kind::Job, name.clone()));
            }
        }
        for s in t.schedules.values() {
            if s.handler.plugin.name() == plugin {
                out.push((Kind::Schedule, s.name.clone()));
            }
        }
        for (key, entry) in &t.services {
            if matches!(&entry.provider, Provider::Plugin { plugin: p, .. } if p.name() == plugin) {
                out.push((Kind::Service, key.clone()));
            }
        }
        for (p, event) in t.events.keys() {
            if p == plugin {
                out.push((Kind::Event, event.clone()));
            }
        }
        if t.cleanups.contains_key(plugin) {
            out.push((Kind::Cleanup, "cleanup".into()));
        }
        for tool in t.tools.values() {
            if tool.handler.plugin.name() == plugin {
                out.push((Kind::Tool, tool.name.clone()));
            }
        }
        for (p, name) in t.llm_tools.keys() {
            if p == plugin {
                out.push((Kind::LlmTool, name.clone()));
            }
        }
        for entry in t.ui.values() {
            if entry.plugin.name() == plugin {
                out.push((entry.kind, entry.key.clone()));
            }
        }
        out
    }

    /// Remove everything `plugin` has in any table. Only for cleaning up
    /// after a leak; normal disposal goes registration by registration.
    pub fn purge(&self, plugin: &str) {
        let mut t = self.write();
        for list in t.hooks.values_mut() {
            list.retain(|h| h.plugin.name() != plugin);
        }
        t.hooks.retain(|_, list| !list.is_empty());
        t.routes.retain(|_, r| r.handler.plugin.name() != plugin);
        t.jobs.retain(|(p, _), _| p != plugin);
        t.schedules.retain(|_, s| s.handler.plugin.name() != plugin);
        t.services.retain(
            |_, e| !matches!(&e.provider, Provider::Plugin { plugin: p, .. } if p.name() == plugin),
        );
        t.events.retain(|(p, _), _| p != plugin);
        t.cleanups.remove(plugin);
        t.tools
            .retain(|_, tool| tool.handler.plugin.name() != plugin);
        t.llm_tools.retain(|(p, _), _| p != plugin);
        t.ui.retain(|_, e| e.plugin.name() != plugin);
    }

    /// Whether a provider of `key` is available (any version).
    pub fn has(&self, key: &str) -> bool {
        self.read().services.contains_key(key)
    }

    pub fn satisfies(&self, req: &ServiceReq) -> bool {
        self.read()
            .services
            .get(&req.key)
            .is_some_and(|e| req.matches(&req.key, &e.version))
    }

    pub fn service(&self, key: &str) -> Option<ServiceEntry> {
        self.read().services.get(key).cloned()
    }

    /// Which plugin provides `key`, if a plugin does.
    pub fn provider_of(&self, key: &str) -> Option<String> {
        match &self.read().services.get(key)?.provider {
            Provider::Plugin { plugin, .. } => Some(plugin.name().to_string()),
            Provider::Core => None,
        }
    }

    pub fn hooks(&self, doctype: &str, event: &str) -> Vec<Handler> {
        let key = (doctype.to_string(), event.to_string());
        self.read().hooks.get(&key).cloned().unwrap_or_default()
    }

    /// Whether any plugin has a hook for `event` on `doctype`, without
    /// cloning the handlers.
    pub fn has_hook(&self, doctype: &str, event: &str) -> bool {
        let key = (doctype.to_string(), event.to_string());
        self.read().hooks.contains_key(&key)
    }

    /// The route for `method path` in `namespace`, and its `:param` values.
    /// A literal segment beats a parameter.
    pub fn route(
        &self,
        namespace: &str,
        method: &str,
        path: &str,
    ) -> Option<(Route, BTreeMap<String, String>)> {
        let t = self.read();
        let segments: Vec<&str> = path.trim_end_matches('/').split('/').collect();
        t.routes
            .iter()
            .filter(|((ns, m, _), _)| ns == namespace && m == method)
            .filter_map(|((_, _, pattern), route)| {
                let params = match_path(pattern, &segments)?;
                Some((params.len(), route.clone(), params))
            })
            .min_by_key(|(n, ..)| *n)
            .map(|(_, route, params)| (route, params))
    }

    pub fn job(&self, plugin: &str, name: &str) -> Option<Handler> {
        let key = (plugin.to_string(), name.to_string());
        self.read().jobs.get(&key).cloned()
    }

    pub fn schedules(&self) -> Vec<Schedule> {
        self.read().schedules.values().cloned().collect()
    }

    /// `ctx.on(event)` handlers, in plugin name order.
    pub fn events(&self, event: &str) -> Vec<Handler> {
        let t = self.read();
        t.events
            .iter()
            .filter(|((_, e), _)| e == event)
            .map(|(_, h)| h.clone())
            .collect()
    }

    /// Every plugin tool, by name.
    pub fn tools(&self) -> Vec<Tool> {
        self.read().tools.values().cloned().collect()
    }

    /// Every plugin page and widget, by namespace.
    pub fn ui_entries(&self) -> Vec<UiEntry> {
        self.read().ui.values().cloned().collect()
    }

    pub fn llm_tool(&self, plugin: &str, name: &str) -> Option<Tool> {
        let key = (plugin.to_string(), name.to_string());
        self.read().llm_tools.get(&key).cloned()
    }

    /// Active service keys starting with `prefix` (`llm.provider.`).
    pub fn services_with_prefix(&self, prefix: &str) -> Vec<String> {
        self.read()
            .services
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect()
    }

    pub fn tool(&self, name: &str) -> Option<Tool> {
        self.read().tools.get(name).cloned()
    }

    pub fn cleanup(&self, plugin: &str) -> Option<Handler> {
        self.read().cleanups.get(plugin).cloned()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Tables> {
        self.tables.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Tables> {
        self.tables.write().unwrap_or_else(|e| e.into_inner())
    }
}

fn match_path(pattern: &str, segments: &[&str]) -> Option<BTreeMap<String, String>> {
    let pattern: Vec<&str> = pattern.trim_end_matches('/').split('/').collect();
    if pattern.len() != segments.len() {
        return None;
    }
    let mut params = BTreeMap::new();
    for (p, s) in pattern.iter().zip(segments) {
        match p.strip_prefix(':') {
            Some(name) if !s.is_empty() => {
                params.insert(name.to_string(), s.to_string());
            }
            Some(_) => return None,
            None if p == s => {}
            None => return None,
        }
    }
    Some(params)
}

#[cfg(test)]
mod tests {
    use super::match_path;

    #[test]
    fn paths_match_literals_and_params() {
        let seg = |p: &'static str| p.split('/').collect::<Vec<_>>();
        assert!(match_path("/webhooks/whatsapp", &seg("/webhooks/whatsapp")).is_some());
        let params = match_path("/orders/:id", &seg("/orders/SO-1")).unwrap();
        assert_eq!(params["id"], "SO-1");
        assert!(match_path("/orders/:id", &seg("/orders")).is_none());
        assert!(match_path("/orders/:id", &seg("/orders/")).is_none());
        assert!(match_path("/a", &seg("/b")).is_none());
    }
}
