# Plugin API (v1)

Everything plugin code can call on `ctx`. Generated from the host's API table (`crates/loom_plugin/src/api.rs`), like the SDK's types (`packages/plugin-sdk/index.d.ts`); v1 only grows.

A service must be in the manifest's `requires` (or `optional`) to be used, except `log` and the synchronous helpers. *Async* methods return a promise; *sync* ones return their result; *registrations* only work during `setup` and return a `Disposable`. Methods marked ✗ under *in transaction* are refused while a document's transaction is open (`before_*`, `validate`, `after_save`, `on_submit`, `on_cancel` hooks).

## `ctx.docs`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `get<T extends DocTypeName>(doctype: T, name: string): Promise<Doc<T> \| null>` | async | ✓ | `doc:read:<DocType>` | One document with its child rows, or null if there is none. Fields the person can't read are left out. |
| `list<T extends DocTypeName>(doctype: T, options?: ListOptions<T>): Promise<Doc<T>[]>` | async | ✓ | `doc:read:<DocType>` | Documents matching `filters`, 20 by default and 500 at most. |
| `search<T extends DocTypeName>(doctype: T, text: string, options?: ListOptions<T>): Promise<Doc<T>[]>` | async | ✓ | `doc:read:<DocType>` | Documents whose id, title or search fields contain `text`. |
| `count<T extends DocTypeName>(doctype: T, filters?: Filters<T>): Promise<number>` | async | ✓ | `doc:read:<DocType>` | How many documents match. |
| `exists<T extends DocTypeName>(doctype: T, filters: Filters<T> \| string): Promise<boolean>` | async | ✓ | `doc:read:<DocType>` | Whether a document with this name, or matching these filters, exists. |
| `insert<T extends DocTypeName>(doc: NewDoc<T> & { doctype: T }): Promise<Doc<T>>` | async | ✓ | `doc:write:<DocType>` | Create a document; its hooks run. Returns it as saved. |
| `update<T extends DocTypeName>(doctype: T, name: string, changes: Partial<Doc<T>>): Promise<Doc<T>>` | async | ✓ | `doc:write:<DocType>` | Change some fields of a document; its hooks run. |
| `submit<T extends DocTypeName>(doctype: T, name: string): Promise<Doc<T>>` | async | ✓ | `doc:submit:<DocType>` | Submit a draft. |
| `applyWorkflowAction<T extends DocTypeName>(doctype: T, name: string, action: string, options?: { comment?: string }): Promise<Doc<T>>` | async | ✓ | `doc:submit:<DocType>` | Apply a workflow action ("Approve", "Reject"…) as the person: the transition from the document's state must allow one of their roles, its condition must hold, and the document's creator can't take one that refuses self-approval. One to a submitted or cancelled state submits or cancels it. The action and the optional comment go in the document's timeline. |
| `cancel<T extends DocTypeName>(doctype: T, name: string): Promise<Doc<T>>` | async | ✓ | `doc:submit:<DocType>` | Cancel a submitted document. |
| `delete<T extends DocTypeName>(doctype: T, name: string): Promise<void>` | async | ✓ | `doc:delete:<DocType>` | Delete a document. |

## `ctx.hooks`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `on<T extends DocTypeName, E extends HookEvent>(doctype: T, event: E, handler: HookHandler<T, E>): Disposable` | registration | — | `doc:read:<DocType>; doc:write:<DocType> to return changes` | Run `handler` on a document event. `before_*` and `validate` hooks may return an object of changes; a throw blocks the save with its message. |

## `ctx.api`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `get(path: string, handler: RouteHandler, options?: RouteOptions): Disposable` | registration | — | `api:auth:<path>, or api:public:<path> with auth: "public"` | Serve GET /api/p/<namespace><path> (or /api/public/… for a public route). `:name` segments are params. |
| `post(path: string, handler: RouteHandler, options?: RouteOptions): Disposable` | registration | — | `api:auth:<path> or api:public:<path>` | Serve POST requests. |
| `put(path: string, handler: RouteHandler, options?: RouteOptions): Disposable` | registration | — | `api:auth:<path> or api:public:<path>` | Serve PUT requests. |
| `patch(path: string, handler: RouteHandler, options?: RouteOptions): Disposable` | registration | — | `api:auth:<path> or api:public:<path>` | Serve PATCH requests. |
| `delete(path: string, handler: RouteHandler, options?: RouteOptions): Disposable` | registration | — | `api:auth:<path> or api:public:<path>` | Serve DELETE requests. |

## `ctx.queue`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `handle<P = unknown>(name: string, handler: (payload: P, info: JobInfo) => unknown): Disposable` | registration | — |  | Handle jobs called `name`. They run in the background as the plugin's service user and are retried when they throw. |
| `enqueue<P = unknown>(name: string, payload?: P, options?: EnqueueOptions): Promise<number \| null>` | async | ✓ |  | Queue a job for this plugin's `name` handler. Inside a document's transaction it is queued only if the save commits, and `delay` isn't allowed. Returns the job id (or null when `dedupeKey` matched a queued one). |

## `ctx.scheduler`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `cron(name: string, expression: string, handler: ScheduleHandler): Disposable` | registration | — |  | Run `handler` on a five-field cron expression (minute hour day month weekday, UTC). Once per slot however many servers run. |
| `daily(name: string, at: string, handler: ScheduleHandler): Disposable` | registration | — |  | Run `handler` every day at `at` ("HH:MM", UTC). |
| `every(name: string, interval: string, handler: ScheduleHandler): Disposable` | registration | — |  | Run `handler` every "Nm" (dividing an hour) or "Nh" (dividing a day). |

## `ctx.http`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `fetch(url: string, options?: FetchOptions): Promise<FetchResponse>` | async | ✗ | `http:<domain>` | An HTTPS request to an approved domain (redirects are followed only to approved domains; private and internal addresses are refused). 10 s timeout, 5 MB response, a per-minute quota. |

## `ctx.secrets`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `get(name: string): Promise<string \| null>` | async | ✓ | `secret:<name>` | A secret an admin set for this plugin, or null. Its value is scrubbed from this invocation's logs and errors. |

## `ctx.kv`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `get<V = unknown>(key: string): Promise<V \| null>` | async | ✓ |  | A value this plugin stored, or null. |
| `set(key: string, value: unknown, options?: { ttl?: number }): Promise<void>` | async | ✓ |  | Store a JSON value (64 KB at most; 10,000 keys per plugin). `ttl` is in seconds. Inside a document's transaction it rolls back with it. |
| `delete(key: string): Promise<boolean>` | async | ✓ |  | Remove a key; true if it was there. |
| `list<V = unknown>(prefix?: string, options?: { limit?: number }): Promise<KvEntry<V>[]>` | async | ✓ |  | Keys starting with `prefix`, in order (100 by default, 1,000 at most). |

## `ctx.log`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `debug(message: string, fields?: LogFields): Promise<void>` | async | ✓ |  | Write to the plugin's log. |
| `info(message: string, fields?: LogFields): Promise<void>` | async | ✓ |  | Write to the plugin's log. |
| `warn(message: string, fields?: LogFields): Promise<void>` | async | ✓ |  | Write to the plugin's log. |
| `error(message: string, fields?: LogFields): Promise<void>` | async | ✓ |  | Write to the plugin's log. |

## `ctx.crypto`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `sha256(text: string): string` | sync | ✓ |  | SHA-256 of the UTF-8 text, as hex. |
| `hmacSha256(key: string, text: string): string` | sync | ✓ |  | HMAC-SHA256, as hex (webhook signatures). |
| `randomId(bytes?: number): string` | sync | ✓ |  | `bytes` (16 by default, up to 64) random bytes, as hex. |
| `timingSafeEqual(a: string, b: string): boolean` | sync | ✓ |  | Compare two strings in constant time. |

## `ctx.decimal`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `add(a: Decimal, b: Decimal): Money` | sync | ✓ |  | a + b, exactly. |
| `sub(a: Decimal, b: Decimal): Money` | sync | ✓ |  | a − b, exactly. |
| `mul(a: Decimal, b: Decimal): Money` | sync | ✓ |  | a × b, exactly. |
| `div(a: Decimal, b: Decimal): Money` | sync | ✓ |  | a ÷ b. Dividing by zero throws a RangeError. |
| `round(a: Decimal, places?: number, rounding?: Rounding): Money` | sync | ✓ |  | Round to `places` (2 by default), the way Currency fields round. |
| `compare(a: Decimal, b: Decimal): -1 \| 0 \| 1` | sync | ✓ |  | Compare by value ("1.10" equals "1.1"). |
| `format(a: Decimal, places?: number, rounding?: Rounding): Money` | sync | ✓ |  | Round and show exactly `places` decimals. |

## `ctx.date`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `today(): string` | sync | ✓ |  | Today's date, "YYYY-MM-DD" (UTC). |
| `now(): string` | sync | ✓ |  | The current time, RFC 3339. |
| `addDays(date: string, days: number): string` | sync | ✓ |  | A "YYYY-MM-DD" date `days` later (or earlier). |
| `diffDays(from: string, to: string): number` | sync | ✓ |  | Days from one "YYYY-MM-DD" date to another. |

## `ctx.ai`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `tool<I = Record<string, unknown>>(name: string, definition: ToolDefinition, handler: (input: I) => unknown): Disposable` | registration | — |  | Offer a tool to the in-app assistant and the MCP server, as <namespace>__<name>. It runs as the person using the assistant, within this plugin's permissions; the input is checked against its schema first. |

## `ctx.llm`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `tool<I = Record<string, unknown>, S = unknown>(name: string, definition: ToolDefinition, handler: (input: I, scope: S) => unknown): Disposable` | registration | — |  | A tool ctx.llm.run may give the model. It runs as the same person as the run, and gets the run's scope, which the model can't change. |
| `run<S = unknown>(options: LlmRunOptions<S>): Promise<LlmResult>` | async | ✗ | `llm:use` | Talk to the site's language model (a plugin providing llm.provider.<name>), letting it call the tools named in options.tools until it answers. Counts towards the plugin's daily token quota. |

## `ctx.email`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `send(message: EmailMessage): Promise<{ id: number }>` | async | ✗ | `email:send` | Send an email from the site's address (`email` in site_config.json). It is sent in the background, with retries. 50 addresses and 1 MB at most; counts towards the plugin's daily quota (emails_per_day, 500 by default). |

## `ctx.notify`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `send(notification: Notification): Promise<NotifyResult>` | async | ✗ | `notify:<channel>` | Tell people something: in the desk (channel "inapp", the default), or through a channel a plugin provides as notify.channel.<name> ("email", say). 200 people at most. |

## `ctx.realtime`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `publish(topic: string, payload?: unknown, options?: { users?: string[] }): Promise<void>` | async | ✗ |  | Send a message on the plugin's topic (plugin:<namespace>:<topic>) to desk sessions and this plugin's pages listening to it: everyone signed in, or only `users`. 64 KB at most. |

## `ctx.ui`

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `page(page: UiPage): Disposable` | registration | — | `ui:page` | A page in the desk at /app/p/<namespace>/<route>: an HTML file from dist/ui, shown in a sandboxed iframe. It gets data only through @loom/plugin-ui, as the person using it, within this plugin's permissions. |
| `widget(widget: UiWidget): Disposable` | registration | — | `ui:widget` | A widget on the desk's home page, like a page but sized small, medium or large. |
| `slot(slot: UiSlotName, definition: { entry: string; title?: string }): Disposable` | registration | — | `ui:slot:<slot>` | A module (dist/ui/<entry>, exporting mount(element, props)) the desk mounts in one of its areas. Only for plugins a System Manager has marked trusted: it runs in the desk itself. |
| `fieldType(name: string, definition: { entry: string; title?: string }): Disposable` | registration | — | `ui:fieldtype` | A module that edits fields whose widget is <namespace>.<name> (mount(element, { value, onChange, field, readOnly })). Only for trusted plugins; elsewhere the field's own control is used. |

## `ctx` itself

| Method | Kind | In transaction | Needs | What it does |
|---|---|---|---|---|
| `provide<K extends string>(key: K, implementation: K extends keyof Services ? Services[K] : K extends `llm.provider.${string}` ? LlmProvider : K extends `notify.channel.${string}` ? NotifyChannel : Record<string, (...args: any[]) => unknown>): Disposable` | registration | — | `the key in provides` | Provide a service other plugins `use`. Every method takes and returns JSON; it runs in this plugin's runtime with its own permissions (see `ctx.caller`). |
| `on(event: ServiceEventName, handler: (event: ServiceEvent) => unknown): Disposable` | registration | — | `the key in optional` | Hear when a service this plugin uses optionally comes or goes. |
| `has(key: string): boolean` | sync | ✓ | `the key in requires or optional` | Whether a provider of `key` is active now. |
