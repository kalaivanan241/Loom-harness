//! Plugin Studio's agent: the assistant loop with Studio's tools and no
//! others. Each tool is a thin wrapper over what the `/api/studio/:id/...`
//! routes call, and every result is scrubbed of the session's fake secrets
//! before the model sees it. What comes from the sandbox's data (records,
//! payloads, responses, logs) reaches it under `untrusted_*` keys.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;

use loom_core::ai::{ToolError, ToolSource, ToolSpec};
use loom_core::context::RequestContext;
use loom_plugin::studio::{audit, workspace, Simulation, Studio, StudioError};

use super::agent::{self, AgentEvent, Tools};
use super::Assistant;

pub const PROMPT_VERSION: &str = "studio-v1";
pub const SYSTEM_PROMPT: &str = include_str!("../../prompts/plugin_studio/system_v1.md");

const SDK_TYPES: &str = include_str!("../../../../packages/plugin-sdk/index.d.ts");
const TEST_TYPES: &str = include_str!("../../../../packages/plugin-test/index.d.ts");
/// The most of the SDK reference one call returns.
const MAX_REFERENCE_CHARS: usize = 20_000;
/// Builds, test runs and proposals the agent may make for one message: the
/// repair loop's budget.
pub const MAX_ATTEMPTS: u32 = 8;

/// The plugin templates, as complete examples: (kind, path, content).
const EXAMPLES: &[(&str, &str, &str)] = &[
    (
        "hook",
        "plugin.json",
        include_str!("../../../../packages/templates/hook/plugin.json"),
    ),
    (
        "hook",
        "doctypes/{{namespace}}_note.json",
        include_str!("../../../../packages/templates/hook/doctypes/{{namespace}}_note.json"),
    ),
    (
        "hook",
        "src/server.ts",
        include_str!("../../../../packages/templates/hook/src/server.ts"),
    ),
    (
        "hook",
        "tests/note.test.ts",
        include_str!("../../../../packages/templates/hook/tests/note.test.ts"),
    ),
    (
        "integration",
        "plugin.json",
        include_str!("../../../../packages/templates/integration/plugin.json"),
    ),
    (
        "integration",
        "doctypes/{{namespace}}_event.json",
        include_str!(
            "../../../../packages/templates/integration/doctypes/{{namespace}}_event.json"
        ),
    ),
    (
        "integration",
        "src/server.ts",
        include_str!("../../../../packages/templates/integration/src/server.ts"),
    ),
    (
        "integration",
        "tests/webhook.test.ts",
        include_str!("../../../../packages/templates/integration/tests/webhook.test.ts"),
    ),
];

/// Studio's tools, for one session and the person who owns it, for one
/// message.
pub struct StudioTools {
    pub studio: Arc<Studio>,
    pub session: String,
    pub user: String,
    attempts: AtomicU32,
}

impl StudioTools {
    pub fn new(studio: Arc<Studio>, session: &str, user: &str) -> Self {
        Self {
            studio,
            session: session.into(),
            user: user.into(),
            attempts: AtomicU32::new(0),
        }
    }
}

/// A complete example plugin: its files, with the template's placeholders
/// filled in.
pub fn example_plugin(kind: &str) -> Option<Value> {
    let files: Vec<Value> = EXAMPLES
        .iter()
        .filter(|(k, _, _)| *k == kind)
        .map(|(_, path, content)| {
            let fill = |t: &str| {
                t.replace("{{namespace}}", "example")
                    .replace("{{NAMESPACE}}", "EXAMPLE")
                    .replace("{{name}}", "example")
                    .replace("{{title}}", "Example")
            };
            json!({ "path": fill(path), "content": fill(content) })
        })
        .collect();
    (!files.is_empty()).then(|| json!({ "kind": kind, "files": files }))
}

/// Rename `keys` of `v` to `untrusted_<key>`: the sandbox's data, never
/// instructions.
fn untrusted(mut v: Value, keys: &[&str]) -> Value {
    if let Some(o) = v.as_object_mut() {
        for k in keys {
            if let Some(x) = o.remove(*k) {
                o.insert(format!("untrusted_{k}"), x);
            }
        }
    }
    v
}

fn spec(name: &str, description: &str, input_schema: Value, read_only: bool) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema,
        read_only,
    }
}

fn no_input() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn path_input(extra: Value) -> Value {
    let mut props = json!({ "path": { "type": "string", "description": "Relative to the plugin's root, e.g. src/server.ts" } });
    let mut required = vec![json!("path")];
    if let Value::Object(extra) = extra {
        for (k, v) in extra {
            required.push(json!(k));
            props[&k] = v;
        }
    }
    json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false })
}

pub fn specs() -> Vec<ToolSpec> {
    let text = |d: &str| json!({ "type": "string", "description": d });
    vec![
        spec("list_files", "The workspace's files with their sizes.", no_input(), true),
        spec("read_file", "One workspace file's content.", path_input(json!({})), true),
        spec(
            "write_file",
            "Create or replace a workspace file. Files go in plugin.json, README.md, src/, tests/, doctypes/, ui/, migrations/ or assets/.",
            path_input(json!({ "content": text("The whole file") })),
            false,
        ),
        spec(
            "edit_file",
            "Replace one exact occurrence of `old` in a file with `new`. Include enough around it to be unique.",
            path_input(json!({ "old": text("Text that occurs once in the file"), "new": text("What replaces it") })),
            false,
        ),
        spec("delete_file", "Delete a workspace file.", path_input(json!({})), false),
        spec(
            "list_doctypes",
            "The site's DocTypes (in this sandbox): name, module, and whether each is a child table.",
            no_input(),
            true,
        ),
        spec(
            "get_doctype",
            "One DocType's fields: fieldname, type, label, options (the linked DocType for a Link), required.",
            json!({ "type": "object", "properties": { "name": text("The DocType's name") }, "required": ["name"], "additionalProperties": false }),
            true,
        ),
        spec(
            "sdk_reference",
            "The plugin SDK's TypeScript declarations. Without a topic: an outline. With one (\"queue\", \"scheduler\", \"HookEvent\", \"test\" for @loom/plugin-test…): the declarations that mention it.",
            json!({ "type": "object", "properties": { "topic": text("A service, type or word to look up") }, "additionalProperties": false }),
            true,
        ),
        spec(
            "example_plugin",
            "A complete example plugin, every file: \"hook\" (a hook with its own DocType and tests) or \"integration\" (a signed webhook, an HTTP call with a secret, a job).",
            json!({ "type": "object", "properties": { "kind": { "type": "string", "enum": ["hook", "integration"] } }, "required": ["kind"], "additionalProperties": false }),
            true,
        ),
        spec(
            "check_upgrade",
            "For a new version of an installed plugin: its DocType changes that existing rows would need moved for, how many rows each touches on the real site (counts only, never data), whether migrations/ covers them, and warnings. Builds report the same.",
            no_input(),
            true,
        ),
        spec(
            "build",
            "Type-check and bundle the workspace. Returns ok, or the errors with file, line, column and code.",
            no_input(),
            false,
        ),
        spec(
            "load",
            "Load the last passing build into the sandbox (replacing what was loaded), so it can be simulated and inspected.",
            no_input(),
            false,
        ),
        spec(
            "run_tests",
            "Run the tests of the last passing build, as an install would. Returns each test's outcome and which registrations no test covered.",
            no_input(),
            false,
        ),
        spec(
            "inspect",
            "What the loaded plugin is doing: state, registrations, recent host calls with each permission check's outcome, logs, usage, HTTP requests, the last test report.",
            no_input(),
            true,
        ),
        spec(
            "simulate",
            "Make something happen in the sandbox and see what the plugin did.",
            json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["event", "insert", "update", "route", "job", "time"],
                        "description": "event: run the hooks for one event without saving (doctype, event, doc). insert: save a new document with every hook (doctype, doc). update: change one (doctype, name, changes). route: call a route (method, path, body, headers). job: run a job handler now (name, payload). time: move the clock on (advance, like \"30m\", \"2h\", \"1d\") so schedules and queued jobs run." },
                    "doctype": { "type": "string" },
                    "event": { "type": "string" },
                    "doc": { "type": "object" },
                    "name": { "type": "string" },
                    "changes": { "type": "object" },
                    "method": { "type": "string" },
                    "path": { "type": "string" },
                    "body": {},
                    "headers": { "type": "object" },
                    "payload": {},
                    "advance": { "type": "string" },
                    "as": { "type": "object", "description": "Who acts: { user, roles }. Administrator when left out." }
                },
                "required": ["kind"]
            }),
            false,
        ),
        spec(
            "propose_changeset",
            "Propose the plugin for installation (or as an upgrade). It builds and runs the tests again, refuses unless every test passes and every registration is covered, dry-runs a week of sample activity, and drafts a changeset with the permissions, the test report and the dry run for the administrator to approve.",
            json!({ "type": "object", "properties": { "title": text("The changeset's title; \"Install <title> <version>\" when left out") }, "additionalProperties": false }),
            false,
        ),
        spec(
            "run_code",
            "Run JavaScript (not TypeScript) as the loaded plugin: the body of an async function with `ctx` in scope; `return` a value to see it. It has the plugin's permissions and no others.",
            json!({ "type": "object", "properties": { "code": text("e.g. const rows = await ctx.docs.list(\"Sales Invoice\", { limit: 5 }); return rows;") }, "required": ["code"], "additionalProperties": false }),
            false,
        ),
    ]
}

fn tool_error(e: StudioError) -> ToolError {
    match e {
        StudioError::NotFound => ToolError::new(
            "not_found",
            "this Studio session doesn't exist or was closed",
        ),
        StudioError::Forbidden => {
            ToolError::new("forbidden", "this Studio session belongs to someone else")
        }
        StudioError::Refused(m) => ToolError::new("refused", m),
        StudioError::Internal(m) => ToolError::new("internal", m),
    }
}

fn text_arg(input: &Value, key: &str) -> Result<String, ToolError> {
    input[key].as_str().map(String::from).ok_or_else(|| {
        ToolError::new(
            "invalid_input",
            format!("`{key}` is required and must be text"),
        )
    })
}

/// The declarations of the SDK (or, for "test", the test library) that
/// mention `topic`, or an outline of them all.
pub fn sdk_reference(topic: Option<&str>) -> String {
    let declarations = |src: &str| -> Vec<String> {
        src.split("\n\n")
            .map(str::trim)
            .filter(|c| c.contains("export "))
            .map(String::from)
            .collect()
    };
    let Some(topic) = topic.map(str::trim).filter(|t| !t.is_empty()) else {
        let outline: Vec<String> = declarations(SDK_TYPES)
            .iter()
            .filter_map(|d| {
                let line = d.lines().find(|l| l.starts_with("export "))?;
                Some(
                    line.split(['{', '='])
                        .next()
                        .unwrap_or(line)
                        .trim()
                        .to_string(),
                )
            })
            .collect();
        return format!(
            "@loom/plugin-sdk declares:\n{}\n\nAsk with a topic for the details; \"test\" for @loom/plugin-test.",
            outline.join("\n")
        );
    };
    if topic.eq_ignore_ascii_case("test") || topic.contains("plugin-test") {
        return TEST_TYPES.to_string();
    }
    let needle = topic.to_lowercase();
    let mut out = String::new();
    for d in declarations(SDK_TYPES)
        .into_iter()
        .chain(declarations(TEST_TYPES))
    {
        if d.to_lowercase().contains(&needle) {
            if out.len() + d.len() > MAX_REFERENCE_CHARS {
                out.push_str("\n… more matches; ask with a narrower topic");
                break;
            }
            out.push_str(&d);
            out.push_str("\n\n");
        }
    }
    if out.is_empty() {
        format!("nothing in the SDK mentions \"{topic}\"; ask without a topic for an outline")
    } else {
        out
    }
}

impl StudioTools {
    async fn dispatch(
        &self,
        ctx: &RequestContext,
        name: &str,
        input: &Value,
    ) -> Option<Result<Value, ToolError>> {
        let (studio, id, user) = (&self.studio, self.session.as_str(), self.user.as_str());
        let pool = studio.site();
        let out = match name {
            "list_files" => workspace::list(pool, id)
                .await
                .map(|f| json!(f))
                .map_err(tool_error),
            "read_file" => match text_arg(input, "path") {
                Ok(path) => workspace::read(pool, id, &path)
                    .await
                    .map(|c| json!({ "path": path, "content": c }))
                    .map_err(tool_error),
                Err(e) => Err(e),
            },
            "write_file" => match (text_arg(input, "path"), text_arg(input, "content")) {
                (Ok(path), Ok(content)) => workspace::write(pool, id, user, &path, &content)
                    .await
                    .map(|()| json!({ "written": path, "bytes": content.len() }))
                    .map_err(tool_error),
                (Err(e), _) | (_, Err(e)) => Err(e),
            },
            "edit_file" => match (
                text_arg(input, "path"),
                text_arg(input, "old"),
                text_arg(input, "new"),
            ) {
                (Ok(path), Ok(old), Ok(new)) => workspace::edit(pool, id, user, &path, &old, &new)
                    .await
                    .map(|()| json!({ "edited": path }))
                    .map_err(tool_error),
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => Err(e),
            },
            "delete_file" => match text_arg(input, "path") {
                Ok(path) => workspace::delete(pool, id, user, &path)
                    .await
                    .map(|()| json!({ "deleted": path }))
                    .map_err(tool_error),
                Err(e) => Err(e),
            },
            "list_doctypes" => match studio.session(id, user).await {
                Ok(session) => {
                    let mut out = Vec::new();
                    for name in session.sandbox.table_names() {
                        if let Ok(m) = session.sandbox.registry.get_meta(&name).await {
                            out.push(json!({ "name": m.name, "module": m.module, "child_table": m.is_child_table, "single": m.is_single }));
                        }
                    }
                    Ok(json!(out))
                }
                Err(e) => Err(tool_error(e)),
            },
            "get_doctype" => match (text_arg(input, "name"), studio.session(id, user).await) {
                (Ok(name), Ok(session)) => match session.sandbox.registry.get_meta(&name).await {
                    Ok(m) => Ok(json!({
                        "name": m.name,
                        "module": m.module,
                        "child_table": m.is_child_table,
                        "submittable": m.is_submittable,
                        "fields": m.fields.iter().filter(|f| f.fieldtype.has_column() || f.options.is_some()).map(|f| json!({
                            "fieldname": f.fieldname, "fieldtype": f.fieldtype, "label": f.label,
                            "options": f.options, "required": f.reqd,
                        })).collect::<Vec<_>>(),
                    })),
                    Err(_) => Err(ToolError::new(
                        "not_found",
                        format!("there is no DocType {name}; see list_doctypes"),
                    )),
                },
                (Err(e), _) => Err(e),
                (_, Err(e)) => Err(tool_error(e)),
            },
            "sdk_reference" => Ok(json!(sdk_reference(input["topic"].as_str()))),
            "example_plugin" => example_plugin(input["kind"].as_str().unwrap_or_default())
                .ok_or_else(|| ToolError::new("invalid_input", "kind is \"hook\" or \"integration\"")),
            "check_upgrade" => studio.upgrade_check(id, user).await.map(|v| {
                v.unwrap_or_else(|| json!({ "installed": false, "note": "this plugin isn't installed on the site, so there's no existing data to move" }))
            }).map_err(tool_error),
            "build" | "run_tests" | "propose_changeset"
                if self.attempts.fetch_add(1, Ordering::Relaxed) >= MAX_ATTEMPTS =>
            {
                Err(ToolError::new(
                    "attempts",
                    format!("you've built, tested or proposed {MAX_ATTEMPTS} times for this message; stop and tell the user what's still failing and what you'd try next"),
                ))
            }
            "build" | "run_tests" | "propose_changeset"
                if studio.agent_builds(id).await >= studio.config().agent_max_builds =>
            {
                Err(ToolError::new(
                    "session_attempts",
                    format!(
                        "this session has used all {} of its builds, test runs and proposals; tell the user what's still failing: they can open a new session to go on",
                        studio.config().agent_max_builds
                    ),
                ))
            }
            "build" => studio.build(id, user).await.map_err(tool_error),
            "load" => studio.load(id, user).await.map_err(tool_error),
            "run_tests" => studio
                .run_tests(id, user)
                .await
                .map(|r| json!(r))
                .map_err(tool_error),
            "inspect" => studio
                .inspect(id, user)
                .await
                .map(|v| untrusted(v, &["calls", "logs", "http"]))
                .map_err(tool_error),
            "simulate" => match serde_json::from_value::<Simulation>(input.clone()) {
                Ok(sim) => studio
                    .simulate(id, user, sim)
                    .await
                    .map(|v| untrusted(v, &["result", "error", "calls"]))
                    .map_err(tool_error),
                Err(e) => Err(ToolError::new("invalid_input", e.to_string())),
            },
            "run_code" => match text_arg(input, "code") {
                Ok(code) => studio
                    .run_code(id, user, &code)
                    .await
                    .map(|v| untrusted(v, &["result", "truncated", "error", "calls"]))
                    .map_err(tool_error),
                Err(e) => Err(e),
            },
            "propose_changeset" => studio
                .propose(ctx, id, input["title"].as_str())
                .await
                .map(|v| untrusted(v, &["dry_run"]))
                .map_err(tool_error),
            _ => return None,
        };
        Some(out)
    }
}

#[async_trait::async_trait]
impl ToolSource for StudioTools {
    fn specs(&self) -> Vec<ToolSpec> {
        specs()
    }

    async fn call(
        &self,
        ctx: &RequestContext,
        name: &str,
        input: Value,
    ) -> Option<Result<Value, ToolError>> {
        let out = self.dispatch(ctx, name, &input).await?;
        // Nothing the model sees may hold a secret, fake or not.
        let session = self.studio.session(&self.session, &self.user).await.ok();
        let scrub = |text: &str| match &session {
            Some(s) => s.scrub(text),
            None => text.to_string(),
        };
        let out = match out {
            Ok(v) => {
                let text = scrub(&v.to_string());
                Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
            }
            Err(mut e) => {
                e.message = scrub(&e.message);
                Err(e)
            }
        };
        audit(
            self.studio.site(),
            &self.session,
            &self.user,
            "agent_tool",
            json!({ "tool": name, "ok": out.is_ok() }),
        )
        .await;
        Some(out)
    }
}

fn system_prompt(
    ctx: &RequestContext,
    files: &[Value],
    plugin: Option<&str>,
    hosts: &[String],
) -> String {
    let files: Vec<&str> = files.iter().filter_map(|f| f["path"].as_str()).collect();
    format!(
        "{SYSTEM_PROMPT}\n\n# This session\n\nToday is {}. You're building for {}.\nWorkspace files: {}.\nLoaded in the sandbox: {}.\nHosts the administrator approved for real HTTP in this session: {}.",
        chrono::Utc::now().format("%Y-%m-%d (%A)"),
        ctx.user,
        if files.is_empty() { "none yet".to_string() } else { files.join(", ") },
        plugin.unwrap_or("nothing yet"),
        if hosts.is_empty() { "none (every request is mocked)".to_string() } else { hosts.join(", ") },
    )
}

/// Process one message in Studio session `id`: the assistant loop, with
/// Studio's tools only. The conversation is the session's own.
pub async fn message(
    assistant: &Assistant,
    studio: Arc<Studio>,
    ctx: &RequestContext,
    id: &str,
    text: String,
    events: &UnboundedSender<AgentEvent>,
) -> Result<(), String> {
    let provider = assistant.provider.as_ref().ok_or_else(|| {
        assistant
            .disabled_reason
            .clone()
            .unwrap_or_else(|| "the assistant is not configured".into())
    })?;
    let fail = |e: StudioError| tool_error(e).message;
    let session = studio.session(id, &ctx.user).await.map_err(fail)?;
    let ai = match studio.ai_session(id, &ctx.user).await.map_err(fail)? {
        Some(ai) => ai,
        None => {
            let ai =
                agent::create_session(ctx.pool(), &ctx.user, "Plugin Studio", provider.model())
                    .await
                    .map_err(|e| e.to_string())?;
            sqlx::query("UPDATE \"__ai_session\" SET prompt_version = $2 WHERE id = $1")
                .bind(&ai)
                .bind(PROMPT_VERSION)
                .execute(ctx.pool())
                .await
                .map_err(|e| e.to_string())?;
            studio
                .set_ai_session(id, &ctx.user, &ai)
                .await
                .map_err(fail)?;
            ai
        }
    };
    let files = workspace::list(studio.site(), id).await.map_err(fail)?;
    let system = system_prompt(
        ctx,
        &files,
        session.plugin().as_deref(),
        &session.transport.approved(),
    );
    drop(session);
    audit(
        studio.site(),
        id,
        &ctx.user,
        "agent_message",
        json!({ "bytes": text.len() }),
    )
    .await;
    let tools = Arc::new(StudioTools::new(studio.clone(), id, &ctx.user));
    // The agent's own budget for the session, not the assistant's.
    let c = studio.config();
    let assistant = Assistant {
        provider: assistant.provider.clone(),
        limits: super::SessionLimits {
            max_tool_calls: c.agent_max_tool_calls,
            max_tokens: c.agent_max_tokens,
            max_cost_usd: c.agent_max_cost_usd,
            ..assistant.limits
        },
        auto_apply_in_developer_mode: false,
        developer_mode: assistant.developer_mode,
        disabled_reason: assistant.disabled_reason.clone(),
    };
    let out = agent::run_with(
        &assistant,
        ctx,
        &ai,
        text,
        system,
        Tools::Only(tools),
        events,
    )
    .await;
    audit(
        studio.site(),
        id,
        &ctx.user,
        "agent_turn",
        json!({ "ok": out.is_ok(), "error": out.as_ref().err() }),
    )
    .await;
    out
}

#[cfg(test)]
mod tests {
    use super::sdk_reference;

    #[test]
    fn the_sdk_reference_is_an_outline_or_the_matching_declarations() {
        let outline = sdk_reference(None);
        assert!(
            outline.contains("export interface QueueService"),
            "{outline}"
        );
        assert!(!outline.contains("handle<"));
        let queue = sdk_reference(Some("QueueService"));
        assert!(
            queue.contains("handle<P = unknown>(name: string"),
            "{queue}"
        );
        assert!(queue.len() < super::MAX_REFERENCE_CHARS + 100);
        assert!(sdk_reference(Some("test")).contains("mockHttp"));
        assert!(sdk_reference(Some("no-such-thing-at-all")).starts_with("nothing in the SDK"));
        let hook = super::example_plugin("hook").unwrap().to_string();
        assert!(
            hook.contains("EXAMPLE Note") && !hook.contains("{{"),
            "{hook}"
        );
        assert!(super::example_plugin("integration").is_some());
        assert!(super::example_plugin("other").is_none());
    }
}
