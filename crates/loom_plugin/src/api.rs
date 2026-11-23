//! The plugin API, v1: every method plugin code can call on `ctx`, with its
//! TypeScript signature, what it needs and when it may run. It is the
//! source of truth: the SDK's types are generated from it
//! (`loom plugin types`), the host refuses any call that isn't in it, and
//! tests keep it in step with the bindings and the checked-in SDK.
//!
//! v1 is frozen: methods can be added, never changed or removed.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Returns a promise; served by the invocation's caller.
    Async,
    /// Returns its result directly; pure, no I/O.
    Sync,
    /// Only during `setup`; returns a `Disposable`.
    Registration,
}

#[derive(Debug, Clone, Copy)]
pub struct Method {
    /// `docs`, `kv`…, or `ctx` for `ctx.<name>` itself.
    pub service: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    /// The TypeScript signature (generics and parameters through the
    /// return type), as it appears in the SDK.
    pub signature: &'static str,
    /// What it needs beyond the service in `requires`, for the docs.
    pub needs: &'static str,
    /// Allowed while a document's transaction is open.
    pub in_transaction: bool,
    pub doc: &'static str,
}

const fn m(
    service: &'static str,
    name: &'static str,
    kind: Kind,
    signature: &'static str,
    needs: &'static str,
    in_transaction: bool,
    doc: &'static str,
) -> Method {
    Method {
        service,
        name,
        kind,
        signature,
        needs,
        in_transaction,
        doc,
    }
}

use Kind::{Async, Registration, Sync};

pub const API: &[Method] = &[
    // docs@1
    m("docs", "get", Async, "<T extends DocTypeName>(doctype: T, name: string): Promise<Doc<T> | null>", "doc:read:<DocType>", true,
      "One document with its child rows, or null if there is none. Fields the person can't read are left out."),
    m("docs", "list", Async, "<T extends DocTypeName>(doctype: T, options?: ListOptions<T>): Promise<Doc<T>[]>", "doc:read:<DocType>", true,
      "Documents matching `filters`, 20 by default and 500 at most."),
    m("docs", "search", Async, "<T extends DocTypeName>(doctype: T, text: string, options?: ListOptions<T>): Promise<Doc<T>[]>", "doc:read:<DocType>", true,
      "Documents whose id, title or search fields contain `text`."),
    m("docs", "count", Async, "<T extends DocTypeName>(doctype: T, filters?: Filters<T>): Promise<number>", "doc:read:<DocType>", true,
      "How many documents match."),
    m("docs", "exists", Async, "<T extends DocTypeName>(doctype: T, filters: Filters<T> | string): Promise<boolean>", "doc:read:<DocType>", true,
      "Whether a document with this name, or matching these filters, exists."),
    m("docs", "insert", Async, "<T extends DocTypeName>(doc: NewDoc<T> & { doctype: T }): Promise<Doc<T>>", "doc:write:<DocType>", true,
      "Create a document; its hooks run. Returns it as saved."),
    m("docs", "update", Async, "<T extends DocTypeName>(doctype: T, name: string, changes: Partial<Doc<T>>): Promise<Doc<T>>", "doc:write:<DocType>", true,
      "Change some fields of a document; its hooks run."),
    m("docs", "submit", Async, "<T extends DocTypeName>(doctype: T, name: string): Promise<Doc<T>>", "doc:submit:<DocType>", true,
      "Submit a draft."),
    m("docs", "applyWorkflowAction", Async, "<T extends DocTypeName>(doctype: T, name: string, action: string, options?: { comment?: string }): Promise<Doc<T>>", "doc:submit:<DocType>", true,
      "Apply a workflow action (\"Approve\", \"Reject\"…) as the person: the transition from the document's state must allow one of their roles, its condition must hold, and the document's creator can't take one that refuses self-approval. One to a submitted or cancelled state submits or cancels it. The action and the optional comment go in the document's timeline."),
    m("docs", "cancel", Async, "<T extends DocTypeName>(doctype: T, name: string): Promise<Doc<T>>", "doc:submit:<DocType>", true,
      "Cancel a submitted document."),
    m("docs", "delete", Async, "<T extends DocTypeName>(doctype: T, name: string): Promise<void>", "doc:delete:<DocType>", true,
      "Delete a document."),
    // hooks@1
    m("hooks", "on", Registration, "<T extends DocTypeName, E extends HookEvent>(doctype: T, event: E, handler: HookHandler<T, E>): Disposable", "doc:read:<DocType>; doc:write:<DocType> to return changes", false,
      "Run `handler` on a document event. `before_*` and `validate` hooks may return an object of changes; a throw blocks the save with its message."),
    // api@1
    m("api", "get", Registration, "(path: string, handler: RouteHandler, options?: RouteOptions): Disposable", "api:auth:<path>, or api:public:<path> with auth: \"public\"", false,
      "Serve GET /api/p/<namespace><path> (or /api/public/… for a public route). `:name` segments are params."),
    m("api", "post", Registration, "(path: string, handler: RouteHandler, options?: RouteOptions): Disposable", "api:auth:<path> or api:public:<path>", false,
      "Serve POST requests."),
    m("api", "put", Registration, "(path: string, handler: RouteHandler, options?: RouteOptions): Disposable", "api:auth:<path> or api:public:<path>", false,
      "Serve PUT requests."),
    m("api", "patch", Registration, "(path: string, handler: RouteHandler, options?: RouteOptions): Disposable", "api:auth:<path> or api:public:<path>", false,
      "Serve PATCH requests."),
    m("api", "delete", Registration, "(path: string, handler: RouteHandler, options?: RouteOptions): Disposable", "api:auth:<path> or api:public:<path>", false,
      "Serve DELETE requests."),
    // queue@1
    m("queue", "handle", Registration, "<P = unknown>(name: string, handler: (payload: P, info: JobInfo) => unknown): Disposable", "", false,
      "Handle jobs called `name`. They run in the background as the plugin's service user and are retried when they throw."),
    m("queue", "enqueue", Async, "<P = unknown>(name: string, payload?: P, options?: EnqueueOptions): Promise<number | null>", "", true,
      "Queue a job for this plugin's `name` handler. Inside a document's transaction it is queued only if the save commits, and `delay` isn't allowed. Returns the job id (or null when `dedupeKey` matched a queued one)."),
    // scheduler@1
    m("scheduler", "cron", Registration, "(name: string, expression: string, handler: ScheduleHandler): Disposable", "", false,
      "Run `handler` on a five-field cron expression (minute hour day month weekday, UTC). Once per slot however many servers run."),
    m("scheduler", "daily", Registration, "(name: string, at: string, handler: ScheduleHandler): Disposable", "", false,
      "Run `handler` every day at `at` (\"HH:MM\", UTC)."),
    m("scheduler", "every", Registration, "(name: string, interval: string, handler: ScheduleHandler): Disposable", "", false,
      "Run `handler` every \"Nm\" (dividing an hour) or \"Nh\" (dividing a day)."),
    // http@1
    m("http", "fetch", Async, "(url: string, options?: FetchOptions): Promise<FetchResponse>", "http:<domain>", false,
      "An HTTPS request to an approved domain (redirects are followed only to approved domains; private and internal addresses are refused). 10 s timeout, 5 MB response, a per-minute quota."),
    // secrets@1
    m("secrets", "get", Async, "(name: string): Promise<string | null>", "secret:<name>", true,
      "A secret an admin set for this plugin, or null. Its value is scrubbed from this invocation's logs and errors."),
    // kv@1
    m("kv", "get", Async, "<V = unknown>(key: string): Promise<V | null>", "", true,
      "A value this plugin stored, or null."),
    m("kv", "set", Async, "(key: string, value: unknown, options?: { ttl?: number }): Promise<void>", "", true,
      "Store a JSON value (64 KB at most; 10,000 keys per plugin). `ttl` is in seconds. Inside a document's transaction it rolls back with it."),
    m("kv", "delete", Async, "(key: string): Promise<boolean>", "", true,
      "Remove a key; true if it was there."),
    m("kv", "list", Async, "<V = unknown>(prefix?: string, options?: { limit?: number }): Promise<KvEntry<V>[]>", "", true,
      "Keys starting with `prefix`, in order (100 by default, 1,000 at most)."),
    // log@1 (usable without listing it in requires)
    m("log", "debug", Async, "(message: string, fields?: LogFields): Promise<void>", "", true, "Write to the plugin's log."),
    m("log", "info", Async, "(message: string, fields?: LogFields): Promise<void>", "", true, "Write to the plugin's log."),
    m("log", "warn", Async, "(message: string, fields?: LogFields): Promise<void>", "", true, "Write to the plugin's log."),
    m("log", "error", Async, "(message: string, fields?: LogFields): Promise<void>", "", true, "Write to the plugin's log."),
    // crypto@1
    m("crypto", "sha256", Sync, "(text: string): string", "", true, "SHA-256 of the UTF-8 text, as hex."),
    m("crypto", "hmacSha256", Sync, "(key: string, text: string): string", "", true, "HMAC-SHA256, as hex (webhook signatures)."),
    m("crypto", "randomId", Sync, "(bytes?: number): string", "", true, "`bytes` (16 by default, up to 64) random bytes, as hex."),
    m("crypto", "timingSafeEqual", Sync, "(a: string, b: string): boolean", "", true, "Compare two strings in constant time."),
    // decimal@1
    m("decimal", "add", Sync, "(a: Decimal, b: Decimal): Money", "", true, "a + b, exactly."),
    m("decimal", "sub", Sync, "(a: Decimal, b: Decimal): Money", "", true, "a − b, exactly."),
    m("decimal", "mul", Sync, "(a: Decimal, b: Decimal): Money", "", true, "a × b, exactly."),
    m("decimal", "div", Sync, "(a: Decimal, b: Decimal): Money", "", true, "a ÷ b. Dividing by zero throws a RangeError."),
    m("decimal", "round", Sync, "(a: Decimal, places?: number, rounding?: Rounding): Money", "", true, "Round to `places` (2 by default), the way Currency fields round."),
    m("decimal", "compare", Sync, "(a: Decimal, b: Decimal): -1 | 0 | 1", "", true, "Compare by value (\"1.10\" equals \"1.1\")."),
    m("decimal", "format", Sync, "(a: Decimal, places?: number, rounding?: Rounding): Money", "", true, "Round and show exactly `places` decimals."),
    // date@1 (UTC)
    m("date", "today", Sync, "(): string", "", true, "Today's date, \"YYYY-MM-DD\" (UTC)."),
    m("date", "now", Sync, "(): string", "", true, "The current time, RFC 3339."),
    m("date", "addDays", Sync, "(date: string, days: number): string", "", true, "A \"YYYY-MM-DD\" date `days` later (or earlier)."),
    m("date", "diffDays", Sync, "(from: string, to: string): number", "", true, "Days from one \"YYYY-MM-DD\" date to another."),
    // ai@1
    m("ai", "tool", Registration, "<I = Record<string, unknown>>(name: string, definition: ToolDefinition, handler: (input: I) => unknown): Disposable", "", false,
      "Offer a tool to the in-app assistant and the MCP server, as <namespace>__<name>. It runs as the person using the assistant, within this plugin's permissions; the input is checked against its schema first."),
    // llm@1
    m("llm", "tool", Registration, "<I = Record<string, unknown>, S = unknown>(name: string, definition: ToolDefinition, handler: (input: I, scope: S) => unknown): Disposable", "", false,
      "A tool ctx.llm.run may give the model. It runs as the same person as the run, and gets the run's scope, which the model can't change."),
    m("llm", "run", Async, "<S = unknown>(options: LlmRunOptions<S>): Promise<LlmResult>", "llm:use", false,
      "Talk to the site's language model (a plugin providing llm.provider.<name>), letting it call the tools named in options.tools until it answers. Counts towards the plugin's daily token quota."),
    // email@1
    m("email", "send", Async, "(message: EmailMessage): Promise<{ id: number }>", "email:send", false,
      "Send an email from the site's address (`email` in site_config.json). It is sent in the background, with retries. 50 addresses and 1 MB at most; counts towards the plugin's daily quota (emails_per_day, 500 by default)."),
    // notify@1
    m("notify", "send", Async, "(notification: Notification): Promise<NotifyResult>", "notify:<channel>", false,
      "Tell people something: in the desk (channel \"inapp\", the default), or through a channel a plugin provides as notify.channel.<name> (\"email\", say). 200 people at most."),
    // realtime@1
    m("realtime", "publish", Async, "(topic: string, payload?: unknown, options?: { users?: string[] }): Promise<void>", "", false,
      "Send a message on the plugin's topic (plugin:<namespace>:<topic>) to desk sessions and this plugin's pages listening to it: everyone signed in, or only `users`. 64 KB at most."),
    // ui@1
    m("ui", "page", Registration, "(page: UiPage): Disposable", "ui:page", false,
      "A page in the desk at /app/p/<namespace>/<route>: an HTML file from dist/ui, shown in a sandboxed iframe. It gets data only through @loom/plugin-ui, as the person using it, within this plugin's permissions."),
    m("ui", "widget", Registration, "(widget: UiWidget): Disposable", "ui:widget", false,
      "A widget on the desk's home page, like a page but sized small, medium or large."),
    m("ui", "slot", Registration, "(slot: UiSlotName, definition: { entry: string; title?: string }): Disposable", "ui:slot:<slot>", false,
      "A module (dist/ui/<entry>, exporting mount(element, props)) the desk mounts in one of its areas. Only for plugins a System Manager has marked trusted: it runs in the desk itself."),
    m("ui", "fieldType", Registration, "(name: string, definition: { entry: string; title?: string }): Disposable", "ui:fieldtype", false,
      "A module that edits fields whose widget is <namespace>.<name> (mount(element, { value, onChange, field, readOnly })). Only for trusted plugins; elsewhere the field's own control is used."),
    // ctx itself
    m("ctx", "provide", Registration, "<K extends string>(key: K, implementation: K extends keyof Services ? Services[K] : K extends `llm.provider.${string}` ? LlmProvider : K extends `notify.channel.${string}` ? NotifyChannel : Record<string, (...args: any[]) => unknown>): Disposable", "the key in provides", false,
      "Provide a service other plugins `use`. Every method takes and returns JSON; it runs in this plugin's runtime with its own permissions (see `ctx.caller`)."),
    m("ctx", "on", Registration, "(event: ServiceEventName, handler: (event: ServiceEvent) => unknown): Disposable", "the key in optional", false,
      "Hear when a service this plugin uses optionally comes or goes."),
    m("ctx", "has", Sync, "(key: string): boolean", "the key in requires or optional", true,
      "Whether a provider of `key` is active now."),
];

pub fn lookup(service: &str, name: &str) -> Option<&'static Method> {
    API.iter().find(|m| m.service == service && m.name == name)
}

/// `service.method` for every method of `kind`.
pub fn names(kind: Kind) -> Vec<String> {
    API.iter()
        .filter(|m| m.kind == kind)
        .map(|m| format!("{}.{}", m.service, m.name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::REGISTRATIONS;
    use crate::helpers::SYNC_HELPERS;

    #[test]
    fn the_table_and_the_bindings_agree() {
        let mut registrations = names(Kind::Registration);
        registrations.sort();
        let mut bound: Vec<String> = REGISTRATIONS.iter().map(|s| s.to_string()).collect();
        bound.sort();
        assert_eq!(registrations, bound);

        let mut sync = names(Kind::Sync);
        sync.sort();
        let mut helpers: Vec<String> = SYNC_HELPERS
            .iter()
            .map(|s| s.to_string())
            .chain(["ctx.has".to_string()])
            .collect();
        helpers.sort();
        assert_eq!(sync, helpers);
    }

    #[test]
    fn no_method_is_listed_twice() {
        for (i, a) in API.iter().enumerate() {
            assert!(
                !API[i + 1..]
                    .iter()
                    .any(|b| a.service == b.service && a.name == b.name),
                "{}.{}",
                a.service,
                a.name
            );
        }
    }
}
