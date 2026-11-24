# SDK reference (v1)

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
| `update<T extends DocTypeName>(doctype: T, name: string, changes: DocChanges<T>): Promise<Doc<T>>` | async | ✓ | `doc:write:<DocType>` | Change some fields of a document; its hooks run. |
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

## Types

As `@loom/plugin-sdk` declares them. `DocTypes`, `Services` and `Settings` are filled in for your site and plugin by `loom plugin types`.

```ts
/** The site's DocTypes; `loom plugin types --site <site>` fills this in. */
export interface DocTypes {}
/** Services from other plugins this one uses, by key. */
export interface Services {}
/** This plugin's settings. */
export interface Settings {}

export type DocTypeName = [keyof DocTypes] extends [never] ? string : Extract<keyof DocTypes, string>;

export interface SystemFields {
  id: string;
  owner: string;
  creation: string;
  modified: string;
  modified_by: string;
  docstatus: 0 | 1 | 2;
}

export type Doc<T extends DocTypeName = DocTypeName> =
  (T extends keyof DocTypes ? DocTypes[T] : Record<string, unknown>) & SystemFields;
export type ChildDoc<T extends DocTypeName = DocTypeName> =
  Doc<T> & { idx: number; parent: string; parentfield: string; parenttype: string };
/** A child row being written: its fields, with the ones Loom sets optional. */
export type NewChildRow<R> = Omit<R, keyof SystemFields | "idx" | "parent" | "parentfield" | "parenttype"> &
  Partial<SystemFields & { idx: number }>;
type Writable<V> = V extends ChildDoc<DocTypeName>[] ? NewChildRow<V[number]>[] : V;
/** A new document: the DocType's fields, required ones required; child rows without the fields Loom sets. */
export type NewDoc<T extends DocTypeName = DocTypeName> =
  T extends keyof DocTypes ? { [K in keyof DocTypes[T]]: Writable<DocTypes[T][K]> } : Record<string, unknown>;
/** Changes to a document: any of its fields; child rows as in NewDoc. */
export type DocChanges<T extends DocTypeName = DocTypeName> = { [K in keyof Doc<T>]?: Writable<Doc<T>[K]> };

/** An exact decimal, as a string ("19.99"). Currency fields are Money. */
export type Money = string & { readonly __money?: true };
export type Decimal = Money | string | number;
export type Rounding = "half_up" | "half_even";

export type FilterOp = "=" | "!=" | ">" | ">=" | "<" | "<=" | "like" | "not like" | "in" | "not in";
export type Filters<T extends DocTypeName = DocTypeName> =
  | { [K in keyof Doc<T>]?: Doc<T>[K] }
  | [keyof Doc<T> & string, FilterOp, unknown][];

export interface ListOptions<T extends DocTypeName = DocTypeName> {
  filters?: Filters<T>;
  fields?: (keyof Doc<T> & string)[];
  /** "field asc, other desc"; newest first by default. */
  orderBy?: string;
  limit?: number;
  offset?: number;
}

export type HookEvent = "before_insert" | "before_save" | "validate" | "before_submit" | "before_cancel" | "after_save" | "on_submit" | "on_cancel" | "after_commit";

export interface HookInfo {
  event: HookEvent;
  doctype: string;
  user: string;
}

/** What an after_commit hook receives. Delivery is at least once: use `id`. */
export interface CommitEvent<T extends DocTypeName = DocTypeName> {
  id: number;
  /** "after_commit:after_save", "after_commit:on_submit", … */
  event: string;
  doctype: T;
  docname: string;
  doc: Doc<T>;
  user: string;
}

export type HookHandler<T extends DocTypeName = DocTypeName, E extends HookEvent = HookEvent> =
  E extends "after_commit"
    ? (event: CommitEvent<T>) => unknown
    : (doc: Doc<T>, info: HookInfo) => DocChanges<T> | void | Promise<DocChanges<T> | void>;

export interface Disposable {
  /** Undo the registration (only during setup). */
  dispose(): void;
}

export interface Request {
  method: string;
  /** Relative to the plugin's namespace: "/orders/SO-1". */
  path: string;
  /** Who signed in; null on a public route. */
  user: string | null;
  params: Record<string, string>;
  query: Record<string, string>;
  /** Lower-case names; never cookie or authorization. */
  headers: Record<string, string>;
  /** The exact body, when it is UTF-8 text. */
  body: string | null;
  /** The body as base64, when it is not UTF-8. */
  bodyBase64: string | null;
  /** The parsed body, for application/json. */
  json: unknown;
}

export interface Response {
  status?: number;
  headers?: Record<string, string>;
  /** A string is sent as text/plain; anything else as JSON. */
  body?: unknown;
}

/** Return a Response, or any JSON value to send with status 200. */
export type RouteHandler = (req: Request) => unknown;

export interface RouteOptions {
  /** "user" (default): behind sign-in. "public": anyone (webhooks). */
  auth?: "user" | "public";
  /** Largest body in bytes; 1 MB by default, 10 MB at most. */
  maxBody?: number;
}

export interface JobInfo {
  jobId: number;
  attempt: number;
}

export interface EnqueueOptions {
  /** Seconds to wait first (not inside a document's transaction). */
  delay?: number;
  /** At most one queued or running job with this key. */
  dedupeKey?: string;
  retries?: number;
}

export type ScheduleHandler = (info: { jobId: number }) => unknown;

export interface FetchOptions {
  /** GET by default. */
  method?: string;
  headers?: Record<string, string>;
  /** A string is sent as is; anything else as JSON. */
  body?: unknown;
  /** Seconds; 10 by default, 120 at most. */
  timeout?: number;
}

export interface FetchResponse {
  status: number;
  /** 2xx. */
  ok: boolean;
  /** Where it ended, after redirects. */
  url: string;
  /** Lower-case names. */
  headers: Record<string, string>;
  /** The body, when it is UTF-8 text. */
  body: string | null;
  bodyBase64: string | null;
  /** The parsed body, for a JSON content type. */
  json: unknown;
}

export interface ToolDefinition {
  /** What the tool does, for the model. */
  description: string;
  /** JSON Schema of the input (an object). */
  input?: { type: "object"; properties?: Record<string, unknown>; required?: string[]; [k: string]: unknown };
  /** It only reads. */
  readOnly?: boolean;
}

/** A message, in the same form whatever the provider. */
export interface LlmMessage {
  role: "user" | "assistant";
  content: string | LlmBlock[];
}

/**
 * A provider may return blocks of its own (a model's reasoning, say); keep
 * them in `messages` as they came, and the provider gets them back.
 */
export type LlmBlock =
  | { type: "text"; text: string }
  | { type: "tool_use"; id: string; name: string; input: unknown }
  | { type: "tool_result"; tool_use_id: string; content: string; is_error?: boolean };

export interface LlmRunOptions<S = unknown> {
  /** The system prompt. */
  instructions?: string;
  /** The conversation so far; or `prompt` for a single user message. */
  messages?: LlmMessage[];
  prompt?: string;
  /** Names of this plugin's ctx.llm.tools the model may call. */
  tools?: string[];
  /** Given to every tool call; the model never sees or changes it. */
  scope?: S;
  /** Per model call; 16,000 by default. */
  maxTokens?: number;
  /** Model calls before giving up; 8 by default, 20 at most. */
  maxTurns?: number;
  /** Passed to the provider; its own default otherwise. */
  model?: string;
}

export interface LlmResult {
  /** The model's last answer, as text. */
  text: string;
  messages: LlmMessage[];
  toolCalls: { name: string; input: unknown; result: unknown; isError: boolean }[];
  usage: { inputTokens: number; outputTokens: number };
  /** "end_turn", "max_tokens", "max_turns"… */
  stopReason: string;
}

/** What a provider of `llm.provider.<name>` implements. */
export interface LlmProvider {
  complete(request: LlmRequest): Promise<LlmResponse>;
}

export interface LlmRequest {
  model: string | null;
  system: string | null;
  messages: LlmMessage[];
  tools: { name: string; description: string; input_schema: unknown }[];
  maxTokens: number;
}

export interface LlmResponse {
  content: LlmBlock[];
  /** "tool_use" when the model wants its tool calls run. */
  stopReason: string;
  usage: { inputTokens: number; outputTokens: number };
}

export interface EmailMessage {
  /** One address or several; "Ann <ann@example.com>" works too. */
  to: string | string[];
  cc?: string | string[];
  bcc?: string | string[];
  /** One line. */
  subject: string;
  /** Plain text, HTML, or both. */
  text?: string;
  html?: string;
  replyTo?: string;
}

export interface Notification {
  /** Users, by email. */
  to?: string | string[];
  /** Everyone with this role (as well as `to`). */
  role?: string;
  /** "inapp" by default; needs "notify:<channel>" in permissions. */
  channel?: string;
  title: string;
  body?: string;
  /** A desk path ("/app/…") or an https URL. */
  link?: string;
}

export interface NotifyResult {
  sent: number;
  /** People the channel couldn't reach. */
  failed: { to: string; error: string }[];
}

/** What a provider of `notify.channel.<name>` implements: tell one person. */
export interface NotifyChannel {
  send(message: { to: string; title: string; body: string | null; link: string | null }): Promise<unknown>;
}

export interface UiPage {
  /** Under /app/p/<namespace>/: lowercase words, e.g. "orders" or "orders/late". */
  route: string;
  title: string;
  /** An HTML file in dist/ui, e.g. "index.html" (built from ui/index.html). */
  entry: string;
}

export type UiSlotName = "form.sidebar" | "form.header.actions" | "list.row.actions" | "navbar.right";

/**
 * What a slot or field type module exports. `mount` must return how to
 * unmount it: the desk calls that when the page changes and when the
 * plugin is disabled or no longer trusted, and must find nothing left.
 */
export interface UiModule<P = Record<string, unknown>> {
  mount(element: HTMLElement, props: P): (() => void) | { update?(props: P): void; unmount(): void };
}

export interface UiWidget {
  /** Lowercase letters, digits and -. */
  name: string;
  title: string;
  entry: string;
  /** "medium" by default. */
  size?: "small" | "medium" | "large";
}

export interface KvEntry<V = unknown> {
  key: string;
  value: V;
}

export type LogFields = Record<string, unknown>;

export type ServiceEventName = "service:available" | "service:unavailable";

export interface ServiceEvent {
  event: ServiceEventName;
  key: string;
  provider: string;
}

export interface PluginInfo {
  name: string;
  version: string;
  namespace: string;
  title: string;
}

export interface Caller {
  plugin: string;
  /** The person behind the call, or null for the caller's service user. */
  user: string | null;
}

/**
 * What a failed host call throws. `name` says why: PermissionDenied (with
 * the `permission` it needed), NotAllowedInTransaction, ValidationError,
 * NotFound, NotDeclared, LimitExceeded…
 */
export declare class HostError extends Error {
  permission?: string;
}

export interface PluginDefinition {
  /**
   * Runs once per runtime. It may only register things (hooks, routes,
   * jobs, schedules, services) and read `ctx.plugin` and `ctx.settings`;
   * it must register the same things every time. It may return a cleanup
   * function, which runs (with no host calls) when the plugin stops.
   */
  setup(ctx: Context): void | (() => void) | Promise<void | (() => void)>;
}

export declare function definePlugin(plugin: PluginDefinition): PluginDefinition;

```

## Tests: `@loom/plugin-test`

What `tests/*.test.ts` import. `loom plugin test`, Plugin Studio and a changeset's *Run tests* run them in Loom's own runtime against a temporary copy of the site's schema.

```ts
// @loom/plugin-test: tests for a Loom plugin. `loom plugin test` (and a
// changeset's "Run tests") runs them inside Loom's own plugin runtime,
// against a temporary copy of the site's schema, with the plugin installed
// and its approved permissions, so they exercise the real host.

import type { Doc, DocChanges, DocTypeName, HookEvent, LlmBlock, LlmMessage, NewDoc, Settings } from "@loom/plugin-sdk";

export declare function describe(name: string, body: () => void): void;
export declare function it(name: string, body: (t: TestContext) => unknown): void;
export declare function expect<V>(actual: V): Expectation<V>;

export interface Expectation<V> {
  /** `===`. */
  toBe(expected: V): void;
  /** Deep equality, as JSON. */
  toEqual(expected: unknown): void;
  /** Every key of `expected` matches (deeply). */
  toMatchObject(expected: Record<string, unknown>): void;
  toBeNull(): void;
  toBeTruthy(): void;
  toBeFalsy(): void;
  /** A string containing, or an array including, `item`. */
  toContain(item: unknown): void;
  toBeGreaterThan(n: number): void;
  /** For a function: calling it throws, with `text` in the message. */
  toThrow(text?: string): void;
  readonly not: Expectation<V>;
  /** For a promise: it rejects, with `text` in the message. */
  readonly rejects: { toThrow(text?: string): Promise<void> };
}

export interface MockResponse {
  status?: number;
  headers?: Record<string, string>;
  /** A string as is; anything else as JSON. */
  body?: unknown;
}

export interface MockLlmReply {
  content: LlmBlock[];
  /** "tool_use" to have the tool_use blocks run; "end_turn" to finish. */
  stopReason: string;
  usage?: { inputTokens: number; outputTokens: number };
}
export interface Response {
  status: number;
  headers: Record<string, string>;
  body: unknown;
}

export interface TestContext {
  /** Act as `user` with `roles` (tests start as Administrator). */
  as(user: string, roles?: string[]): TestContext;
  /** Save a document through Loom: every hook runs, the plugin's included. */
  insert<T extends DocTypeName>(doc: NewDoc<T> & { doctype: T }): Promise<Doc<T>>;
  /** Documents as Administrator sees them, newest first. */
  list<T extends DocTypeName>(doctype: T, options?: { filters?: Record<string, unknown>; limit?: number }): Promise<Doc<T>[]>;
  /** Run the plugin's hooks for `event` on `doc` without saving anything; returns the doc with their changes. */
  fire<T extends DocTypeName>(doctype: T, event: HookEvent, doc: DocChanges<T>): Promise<Doc<T>>;
  /** Call one of the plugin's routes (`path` relative to its namespace). */
  request(method: string, path: string, options?: { body?: unknown; headers?: Record<string, string> }): Promise<Response>;
  /** Call one of the plugin's ai.tools as the assistant would, as this user. */
  callTool(name: string, input?: Record<string, unknown>): Promise<unknown>;
  /** Call a method of a service this plugin provides, as another plugin would, as this user. */
  callService(key: string, method: string, ...args: unknown[]): Promise<unknown>;
  /** Run one of the plugin's job handlers now. */
  runJob(name: string, payload?: unknown): Promise<void>;
  /** Move the clock on ("30m", "2h", "1d"): schedules that fall due run, then every queued job of the plugin that is due. Returns how many jobs ran. */
  advance(duration: string): Promise<number>;
  /** Set the plugin's secrets for the rest of this test. */
  secrets(values: Record<string, string>): Promise<void>;
  /** Save the plugin's settings for the rest of this test: its setup runs again with them, as when they're saved in the desk. Tests start with none. */
  settings(values: Partial<Settings>): Promise<void>;
  /**
   * Answer the plugin's requests to `host` with these responses in turn
   * (the last one repeats). Hosts without a mock answer 404; nothing in a
   * test reaches the network.
   */
  mockHttp(host: string, responses: MockResponse | MockResponse[]): Promise<void>;
  /** Emails this plugin queued (ctx.email.send), oldest first. Nothing is sent. */
  emails(): Promise<{ to: string[]; cc: string[]; bcc: string[]; subject: string; text: string | null; html: string | null; replyTo: string | null }[]>;
  /** In-app notifications (ctx.notify.send), oldest first. */
  notifications(): Promise<{ to: string; title: string; body: string; link: string | null }[]>;
  /**
   * Answer ctx.llm.run with these model replies in turn (the last one
   * repeats), instead of a provider. A string is a text answer; a
   * `MockLlmReply` can call the plugin's tools, which then really run.
   */
  mockLlm(replies: string | MockLlmReply | (string | MockLlmReply)[]): Promise<void>;
  /** What the model was sent on each call (system prompt, messages with tool results, tools). */
  llmRequests(): Promise<{ system: string | null; messages: LlmMessage[]; tools: { name: string; description: string; input_schema: unknown }[] }[]>;
  /** HMAC-SHA256 of `text` with `key`, as hex: to sign a test's webhook bodies as the sender would. */
  hmacSha256(key: string, text: string): Promise<string>;
  /** The requests the plugin sent, in order. */
  httpRequests(): Promise<{ method: string; url: string; headers: Record<string, string>; body: string }[]>;
  /** What the plugin registered. */
  registrations(): Promise<{ kind: string; key: string }[]>;
  /** The host calls the plugin made in this test, in order. */
  calls(): Promise<{ service: string; method: string }[]>;
}
```

## Pages: `@loom/plugin-ui`

What a page or widget (`ui/*.html`) imports to talk to the desk from its sandboxed iframe.

```ts
// @loom/plugin-ui: what a plugin's page or widget uses to talk to the desk.
// The page runs in a sandboxed iframe with no network access of its own:
// data comes through the desk, as the person using it, within the plugin's
// permissions.

import type { DocTypeName, Doc, Filters, ListOptions } from "@loom/plugin-sdk";

export interface PageContext {
  /** The person using the desk. */
  user: string;
  plugin: string;
  namespace: string;
  kind: "page" | "widget";
  /** The page's route or the widget's name. */
  key: string;
  /** For a page: the rest of the desk path after its route ("" or "/42"). */
  path: string;
  /** The desk URL's query string, as an object. */
  query: Record<string, string>;
}

export interface Theme {
  mode: "light" | "dark";
  /** The desk's CSS variables (`--background`, `--primary`, `--radius`, …). */
  vars: Record<string, string>;
}

export interface BridgeError extends Error {
  /** "PermissionDenied", "NotFound", "ValidationError", … */
  name: string;
}

export interface Loom {
  readonly context: PageContext;
  readonly theme: Theme;
  /**
   * Read documents of the DocTypes in the plugin's `ui:read:<DocType>`
   * permissions, as the person using the desk within the plugin's grant.
   * To change data, call one of the plugin's routes with `api`.
   */
  docs: {
    get<T extends DocTypeName>(doctype: T, name: string): Promise<Doc<T> | null>;
    list<T extends DocTypeName>(doctype: T, options?: ListOptions<T>): Promise<Doc<T>[]>;
    count<T extends DocTypeName>(doctype: T, filters?: Filters<T>): Promise<number>;
  };
  /** The plugin's own routes (ctx.api), as the person using the desk. */
  api: {
    get<R = unknown>(path: string, query?: Record<string, string>): Promise<R>;
    post<R = unknown>(path: string, body?: unknown): Promise<R>;
    put<R = unknown>(path: string, body?: unknown): Promise<R>;
    patch<R = unknown>(path: string, body?: unknown): Promise<R>;
    delete<R = unknown>(path: string): Promise<R>;
  };
  /** Messages on the plugin's topics (ctx.realtime.publish). Returns a stop function. */
  listen(topic: string, handler: (payload: unknown) => void): () => void;
  /**
   * Open a desk page ("/app/..."). A page must never load another document
   * in its own frame (navigate, reload, submit a form): the desk takes that
   * as the page leaving the plugin's files and disables the plugin.
   */
  navigate(href: string): void;
  toast(message: string, options?: { kind?: "info" | "success" | "error" }): void;
  /** The desk changed theme; the CSS variables are already applied. */
  onThemeChange(handler: (theme: Theme) => void): () => void;
}

export interface ConnectOptions {
  /** Apply the desk's theme variables and base styles to this document (default true). */
  applyTheme?: boolean;
  /** Milliseconds to wait for the desk (default 10,000). */
  timeout?: number;
}

/** Connect to the desk. Resolves once it has handed over the bridge. */
export function connect(options?: ConnectOptions): Promise<Loom>;
```
