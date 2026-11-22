# Plugin plan

This plan covers the plugin system and Plugin Studio (`LOOM_PLUGIN_BRIEF.md`).
It follows on from `PLAN.md` (Phases 1–4, all done). It records what the code
does today, what is missing, the design for phases P1–P4 and the risks.

**Status: approved** with changes, which are folded into the sections below.
§9 records the owner's answers to the open questions. Each decision gives its
reason.

Original project: <https://github.com/shridarpatil/loom> by Shridar Patil,
AGPL-3.0. The licence and attribution are kept.

---

## Status

**P3 is done** (`4c9a560` … the `p3-done` tag). All four P3 acceptance
tests pass (see the changelog and `PLAN_REVIEW_CHECKLIST.md`). Where the
build differs from this plan, or goes further:

- Studio's agent lives in `loom_api/src/assistant/studio.rs` and reuses
  the assistant loop, generalised to take its own prompt and *only*
  Studio's tools. Its examples are the hook and integration templates
  (the `example_plugin` tool) rather than files in the prompt directory;
  its SDK reference is the published `.d.ts`, outlined or searched by
  topic.
- `run_code` runs JavaScript (not TypeScript) in a separate QuickJS pool
  with the loaded plugin's manifest, grant, owned DocTypes, secrets and
  HTTP policy (`Manager::scratch`).
- The dry run saves the hooked sample documents again (oldest first) and
  runs the clock for 7 days an hour at a time, within a time budget
  (60 s by default), reporting how much of the week it covered when the
  budget ends it.
- The upgrade rule is data-aware and enforced for every upgrade, not only
  Studio's: a migration is needed for changes existing rows need moved
  for (removed or renamed fields, changed types or Link targets, fewer
  decimals, new unique or required-without-default fields, Select options
  in use removed). Adding optional fields or DocTypes needs none, and a
  DocType with no rows never does.
- Budgets: 8 builds, test runs or proposals per message; per session 40
  of those, 300 tool calls, 3M tokens and $10 (all `plugin_studio` in
  `site_config.json`).
- Found and fixed on the way: the scheduler never started on a site whose
  apps schedule nothing (so plugin schedules never ran); changesets could
  be written as documents, which forged approval; plugin changesets had
  no Run tests button in the desk.
- **Later (P4):** shipping the first-party plugins in the binary;
  choosing between providers of a key at install; the WhatsApp Assistant
  built through Studio (§6.4); a live-model evaluation is prepared in
  `docs/fork/STUDIO_EVAL.md` and run by hand, not in CI.

**P2 is done** (`617abf4` … this one). All five P2 acceptance tests pass
(see the changelog). Where the build differs from this plan, or falls
short of it:

- `ctx.llm` uses one message format for every provider; tools are
  registered in setup and named per run, and get a plugin-set `scope`
  (functions can't cross into the host after setup).
- The bridge's data calls run on the server (`/api/plugins/:name/bridge`)
  through the same host-call path as plugin code, rather than in the
  desk; documents only (`get`, `list`, `count`, `insert`, `update`).
- `@loom/plugin-ui` is the bridge, theme and base styles, not a bundled
  React kit; pages can bring their own framework (from the plugin-deps
  allowlist).
- Trusted slots and field types use a framework-agnostic
  `mount(element, props)` contract, not React shared through an import
  map. Trust is cleared by an upgrade. Fields name a field type in a new
  `widget` property.
- `frame-ancestors` is set only when plugin files come from the site's
  own host; with a separate `plugin_ui_origin` the desk's origin isn't
  known to that response.
- **P2.1** (`1144f68` … `5f0bb2e`) added `docs.applyWorkflowAction`,
  breaker emails, the refusal of a second provider, `ui:read`, a read-only
  bridge, closing and disabling a page that navigates away, required
  unmounts for trusted modules, field fallback, and the `ui` template.
  See `PLAN_REVIEW_CHECKLIST.md` for every review item and its commits.
- **Later:** choosing between two providers of a well-known key at install
  (P4; a second one is refused meanwhile); the first-party plugins shipped
  in the binary (P4); the build sandbox (Q3) with server-side builds in
  P3. The export before deleting a plugin's data (Q8) is the first P3
  commit.

**P1 is done** (commits `1fac6d3` … this one). All seven P1 acceptance
tests have integration tests: `crates/loom_tests/tests/plugin_*.rs` and
`crates/loom_plugin/tests/sandbox.rs`. Where the build differs from
this plan:

- `docs.applyWorkflowAction` moved to P2 (it needs a core function that
  doesn't exist yet).
- Route requests are JSON (`body` / `bodyBase64` / `json`), not a
  `Uint8Array` with methods (§3.7).
- `date@1` works in UTC: sites have no time zone setting.
- Registrations are synchronous host calls; core services must be in
  `requires` (`log` and the pure helpers excepted); a hook needs
  `doc:read` on its DocType; `Disposable.dispose()` only works during
  setup (§3.4).
- The cleanup function `setup` returns gets no host calls, because it
  runs in every process.
- Until the install review lets an admin choose between two providers of
  one well-known key, the second fails to activate.
- An install also enables the plugin. Plugin tests run when the
  changeset's tests are run, and a package without tests can't be
  approved. Providers a plugin requires are installed in its test site
  (from the same changeset or the installed plugins).
- The test harness uses a temporary schema of the site's own database
  (`search_path`), as planned; tables are emptied between tests.
- The `ui` template waits for `ui@1` (P2).

## 1. What exists today

Verified by reading the code at `3dfd5f4`.

### 1.1 Extension points

| What | Where | How it works now | What it means for plugins |
|---|---|---|---|
| **DocType scripts** (Rhai) | `doctype/hook_runner.rs`, `script/` | One script per DocType, keyed by DocType name. Hooks are looked up by function name (`before_save`, …). Trust is `App` (from files on disk; may use `ignore_permissions`) or `Site` (stored in the database; always runs as the user). | Plugins hook in through the same `HookRunner` trait, alongside Rhai scripts, not instead of them. |
| **Script ↔ database broker** | `script/runtime.rs` (`run_with_db`), `script/serve.rs` | The script runs on Tokio's blocking pool. Each `loom_db_*` call is sent over a channel, and the async caller serves it **on the caller's own connection** (the document's transaction), with permission checks through `controller::*_in`. Limits: an operation count, a wall-clock timeout (5 s), 100 DB calls and nesting depth 8. There is **no heap limit**. | This is the pattern the JS runtime needs: host calls served on a connection the runtime doesn't own. I'll generalise it once and use it for both engines (§3.2). |
| **Document lifecycle** | `doctype/controller.rs` | Every write is one transaction. `insert`, `update`, `submit` and `cancel` call `*_in(conn, …)`. Hooks run with `&mut PgConnection`. Events: `before_insert → validate → before_save → write → after_insert → after_save`, and the equivalents for update, submit and cancel. There is **no after-commit event**, and `*_in` callers compose their own transactions, so the controller can't know when the commit happens. | `after_commit` needs an outbox written inside the transaction (§3.6). |
| **Method scripts** | `routes/method.rs` | `POST /api/method/app.method` reads `apps/<app>/api/<method>.rhai` from disk **on every call** and runs it as the user. | Plugin routes get their own mount, described below. App method scripts stay as they are. |
| **Queue** | `loom_queue/queue.rs`, `worker.rs` | `__job_queue` with `method = "app.method"` → `apps/<app>/api/<m>.rhai`, read from disk. It has priority, retries and a NOTIFY to wake workers. Jobs run **as Administrator**. There is **no delay, no dedupe key, no cancel, and no per-plugin column**. | Extend it once (`run_at`, `dedupe_key`, `owner`) and dispatch by method prefix. Plugin jobs run as the plugin's service user. |
| **Scheduler** | `loom_queue/scheduler.rs` | Reads `[[scheduler]]` entries from `apps/*/hooks.toml` at boot and runs a one-minute tick in **every** `serve` process. **Two processes enqueue every task twice.** | Plugin schedules need exactly-once enqueues across processes. A dedupe key solves it, and fixes app tasks too. A `Clock` trait gives tests and Studio time control. |
| **Changesets** | `loom_core/changeset/` | Typed operations, validated in order. Diff and SQL preview, destructive flags, tests in a rolled-back transaction. Approval needs passing tests. Apply runs in one transaction with a snapshot, and rollback restores from the snapshot. On commit it sends `NOTIFY loom_meta_changed`, and every process reloads its DocTypes and scripts (`server::spawn_meta_listener`, and the same in `loom_mcp`). | Plugin install, upgrade, state changes and uninstall become new operation kinds (§3.8). Review, approval, snapshot and rollback come for free. |
| **AI tools** | `loom_core::ai` | The static `tool_specs()` lists 13 tools, and `ai::call(env, name, input)` dispatches by name. The assistant and `loom_mcp` both use it. | `ctx.ai.tool` needs a dynamic source of tools that both consumers ask (P2). |
| **LLM provider** | `loom_api/assistant/provider.rs`, `anthropic.rs` | The `LlmProvider` trait, an Anthropic streaming adapter and a Replay provider. It lives in `loom_api`. | It moves to `loom_core` (or `loom_plugin`) so the `llm@1` service and the dogfood Anthropic plugin can share it (P2). |
| **Realtime** | `loom_api/realtime.rs` | An in-process `broadcast` hub. Events are filtered by DocType read permission. | `ctx.realtime.publish` adds plugin topics. Delivery across processes needs `NOTIFY` (P2). |
| **Plugin pages (upstream)** | `routes/settings.rs::get_plugin_pages`, `frontend/.../plugin-page.tsx` | Scans `apps/*/hooks.toml` for `[[pages]]` and **`import()`s the bundle into the desk** with full trust and the same origin. | This is effectively today's "trusted" UI path. App pages keep it. Plugin pages use iframes (P2), and trusted plugin slots reuse a stricter version of it. |
| **WASM** | `loom_core/src/wasm/` | Three placeholder files with no code. `wasmtime = "27"` is in the workspace dependencies, but **no crate uses it**. | Remove both. The host API is designed so a WASM host can implement it later (§3.2). |
| **Email** | `loom_queue/email.rs` | A two-line stub. `lettre` is a dependency but is never called. **Loom cannot send email today.** | `email@1` is new core code (P2). The "email notification channel" dogfood plugin is new, not a port. |
| **Notifications** | — | Nothing. | The circuit breaker must notify admins, so P1 needs a minimal core `Notification` DocType and a realtime toast. |
| **Secrets** | — | Nothing. Credentials live in `site_config.json`. | New encrypted `__plugin_secret` store (P1). |
| **Multi-site** | `middleware/site.rs` | A TODO. One process serves one site, and `RequestContext.site` is always `"default"`. | "One runtime per plugin per site" holds by construction: a `PluginHost` belongs to one site's `AppState`, and every Studio sandbox gets its own (§6.1). |
| **Single DocTypes** | `meta.rs` | `is_single` exists but is never set or used. | Plugin settings are stored as one JSON record validated against the settings DocType's fields, so they don't depend on singles (§3.10). |
| **Workflow actions** | `controller.rs` | Workflow transitions only happen inside `submit`. There is no separate "apply action" function. | `docs.applyWorkflowAction` needs one small core function (P1). |

### 1.2 Permissions as they are

- **Role rules** (`DocPermMeta`) cover read, write, create, submit, cancel and delete, with `if_owner`, per `permlevel`.
- **Field level:** `allowed_permlevels` and `strip_fields_by_permlevel`.
- **Row level:** user permissions (`perms/user_perm.rs`) are applied as list filters and per-document checks.
- **Elevation:** `ignore_permissions()` is true for Administrator, or when the `ignore_permissions` flag is set. Only app-file scripts can set the flag.
- **Protected DocTypes:** `CORE_DOCTYPES = DocType, User, Role, Changeset`, plus any DocType with `protected: true`. Only changesets enforce this today.

### 1.3 Gaps the brief needs that don't exist yet

1. **A JS engine.** No `rquickjs` yet. v0.14 is MIT licensed and needs Rust 1.87. The workspace declares `rust-version = "1.75"` (the toolchain here is 1.100), so it moves to 1.87.
2. **Who a call acts as** ("plugin grants ∩ user") isn't a concept in `RequestContext` or `perms`.
3. **After-commit events, an outbox, delayed or deduplicated jobs, and exactly-once scheduling.**
4. **Secrets, a KV store, email, notifications, outbound HTTP with SSRF protection.**
5. **A dynamic tool list** for the assistant and MCP, including MCP's `tools/list_changed` notification.
6. **Sandboxed schemas** for Studio and plugin tests. The good news: every query uses unqualified, quoted table names, so a pool whose connections set `search_path` gives a complete, isolated site in one Postgres schema.

---

## 2. Shape of the work

New code, and where it lives:

| Piece | Where | Why there |
|---|---|---|
| Runtime, service registry, lifecycle, host services, permissions bridge | new crate **`crates/loom_plugin`** (depends on `loom_core`, `loom_queue`) | It keeps `rquickjs` out of `loom_core`, and `loom_api`, `loom_cli` and `loom_mcp` all depend on it. |
| Changeset operations, `HookRunner` composition, outbox write, principal and grants | `loom_core` | These are core concepts. The changeset engine and the controller own them. |
| HTTP mounts (`/api/p/…`, `/api/public/…`), the Studio API, iframe asset serving | `loom_api` | |
| `loom plugin …` commands | `loom_cli` | |
| `@loom/plugin-sdk`, `@loom/plugin-test`, `@loom/plugin-ui`, `@loom/plugin-builder` | new **`packages/`** npm workspace | TypeScript packages. The SDK types are generated from Rust. |
| First-party plugins | `plugins/email-channel/`, `plugins/anthropic/` | Built and packed like any plugin. They ship in the binary as `.loomplugin` files and install through changesets. |
| Studio UI | `frontend/src/features/plugins/`, `features/studio/` | |

---

## 3. P1 design: runtime, registry, lifecycle, core services

### 3.1 Runtime and pooling

- **Engine:** `rquickjs` with `futures` (an async runtime that runs promises on Tokio), `parallel` and `loader`. `parallel` makes the runtime `Send`, so a pooled runtime can move between Tokio worker threads. The runtime evaluates **one ES module from a string** (`dist/server.js`). `loader` is used only for a built-in resolver that knows one module, the virtual `@loom/plugin-sdk`; any other `import` fails to resolve.
- **The JS side of the host API** (`crates/loom_plugin/src/js/prelude.js`) is generic. `ctx` is a proxy: `ctx.<service>.<method>(...args)` becomes one host call `(service, method, JSON args)`, and the host decides which services exist. Functions passed during `setup` (handlers) become `{"$handler": id}` references, and invocations name a handler by that id. Ids are assigned in registration order, so they match across replicas whose setup registers the same things. Host errors arrive as a JSON envelope and are thrown as a real `Error` with `name` and `permission`.
- **Unit of isolation:** a `PluginRuntime` is one QuickJS `AsyncRuntime` plus one context, holding one plugin version for one site. Plugins never share a heap.
- **One invocation at a time per runtime.** Each runtime runs at most one invocation (a hook, a request, a job, a service call). A plugin's concurrency limit is the size of its **pool**: N runtimes per lane, created lazily up to the lane's size (4 interactive and 2 background by default), behind one semaphore per lane. Callers beyond the limit wait in a bounded queue (default 64, 5 s wait). When it is full they get `503` with `Retry-After` for routes, or a retry for jobs.
  - Why not interleave invocations in one runtime, the way Node does? Because QuickJS has no `AsyncLocalStorage`. Handlers call `ctx.docs.*` on the plugin-level `ctx` from `setup(ctx)`. With one invocation per runtime, "the current invocation" is a single slot the host owns, so identity, transaction and phase can never leak between concurrent invocations (acceptance test P1.7). Interleaving would force the identity into every handler's arguments and make AI-written code worse.
- **Replicas and registration.** Every runtime in the pool runs `setup(ctx)`. Only the **first** run records registrations (§3.4). Every later replica must produce the **identical** list of `(kind, key)` pairs, otherwise the plugin fails to activate with *"setup() must register the same things every time"*.
  - To make that hold, **`setup` may only register** (hooks, routes, jobs, schedules, services, UI, tools) and read `ctx.plugin` and `ctx.settings`.
  - Data, HTTP, KV, secret and LLM calls during setup throw `NotAvailableDuringSetup`. The host enforces this.
- **Reuse.** The host caches the module's bytecode per plugin version, so a new replica skips parsing (the spike measured 7× faster). P4 measures it on real bundles.
- **Settling.** After each invocation the runtime refuses further host calls and runs until idle, so a promise a handler left running settles before the runtime serves anyone else. Calls sent before the handler returned are still served, in that invocation. A runtime that doesn't settle within 2 s is discarded.
  - Runtimes stay alive between invocations and are discarded on upgrade, disable or a limit hit. A runtime that hit its memory or CPU limit is **never returned to the pool**, because its state may be half-updated.
- **Re-entrance.** Plugin A's hook might save a document that fires plugin A's hook again. That nested invocation can't wait for the pool, or it would deadlock against itself. Nested invocations in the same call chain **bypass the semaphore** and get a fresh runtime. They are bounded by the existing `script_depth` limit (8), which already applies across Rhai and plugins.

**Limits.** Enforced by the runtime and configurable per plugin, with a site-wide cap:

| Limit | Default | Mechanism |
|---|---|---|
| Memory per runtime | 64 MB | `set_memory_limit`. Allocation fails, the invocation throws, and the runtime is discarded. |
| Stack | 1 MB | `set_max_stack_size`. A `RangeError`, then the runtime is discarded. |
| CPU per invocation | 2 s for hooks, routes and service calls; 60 s for jobs, schedules and migrations | `set_interrupt_handler` checks a budget that only counts time **while JS is running**. The clock pauses while a host call is pending, so a slow query doesn't count as CPU. |
| Wall clock per invocation | 5 s for in-transaction hooks (they hold row locks); 10 s for routes, `after_commit` and service calls; 300 s for jobs, schedules and migrations | A Tokio timeout on the whole invocation, host calls included. |
| Host calls per invocation | 500 | Counted in the broker, like `max_db_calls` today. |
| Concurrency | 4 interactive, 2 background | The pool size and semaphore described above. |

**Errors.** An uncaught exception or limit hit fails only that invocation:
- a hook error fails the save, the same as a Rhai `throw`;
- a route error returns `500` with an opaque id, with details only in the plugin log;
- a job error triggers a retry.

**Circuit breaker.** Each process keeps a sliding-window counter per plugin: by default 20 failures in 5 minutes, counting uncaught errors, limit hits and `PermissionDenied`. When it trips:
1. The plugin's state becomes `disabled` with `reason = "circuit breaker: …"` and the last errors, in one transaction with an audit row.
2. `NOTIFY loom_plugins_changed` makes every process dispose the plugin.
3. A `Notification` goes to every System Manager, as a record plus a realtime toast, and by email once `email@1` exists.

### 3.2 Async calls and Tokio: one host-call broker for both engines

Host functions must:
- serve requests on **a connection the runtime doesn't own** (the document's transaction, held by the caller as `&mut PgConnection`);
- be `async`;
- be checked on every call.

The Rhai broker already solves the first point. I'll generalise it into `loom_core::host` and use it from both engines:

```text
 caller (hook runner / route / worker)          plugin runtime (pooled)
 owns &mut PgConnection, Principal, Phase       ───────────────────────
 invoke(plugin, entry, args) ──────────────────▶ JS: handler(doc)
     │                                             await ctx.docs.get(...)
     │◀──── HostCall{service:"docs",method:"get",args, reply} ──┤ (JS promise pending)
  policy.check(principal, grants, phase, call)     │
  serve(call, &mut conn).await                     │
     │──── Ok(json) / Err(typed error) ─────────────▶│ promise resolves
     │◀──── InvocationResult(json) ─────────────────┘
```

- In JS, each host function is an `async` binding that sends a `HostCall` (service, method, JSON arguments) on the invocation's channel and awaits a `oneshot`. The JS side never touches the database or the network.
- The **caller's** loop `select!`s between the invocation finishing and incoming host calls. It serves each call on its own connection, after the **policy check**, which covers the permission, the phase and the quota.
- DB calls inside a `before_save` hook therefore join the document's transaction, and a throwing hook rolls back everything it wrote (acceptance test P1.5).
- Calls that don't need the connection (`http`, `llm`, `crypto`, `decimal`) are served the same way, so there is **one choke point** for policy and for the Studio call log (§6.2).
- Sync helpers with no I/O and no policy (`crypto.sha256`, `decimal.add`, `date.*`) are synchronous host functions running Rust code, the same `money` module the core uses, so the "same rules as the core" claim holds literally.
- The `HostCall` is language-neutral: a service key, a method and JSON. A future WASM host implements the same enum. That's the "design for WASM later" requirement.
- Rhai's `DbRequest` becomes a subset of `HostCall` (`docs.*`), and `script/serve.rs` becomes the `docs` service implementation. The code moves, nothing is duplicated, and the existing Rhai tests guard the refactor. This is P1's first refactor commit, with no behaviour change.

**Who executes the JS.** Each pooled runtime lives in a Tokio task. The invocation is sent to it over a channel, and it drives the JS promise with `rquickjs`'s async executor. QuickJS only runs between host-call awaits, which the CPU budget accounts for. A tight JS loop blocks one Tokio worker thread until the interrupt handler stops it (2 s at most for interactive work). To keep that off the request-serving threads, plugin runtimes run on **two dedicated Tokio runtimes** owned by the `PluginHost`:

- the **interactive executor** (hooks, routes, service calls, `after_commit`; 2 threads by default);
- the **background executor** (jobs, schedules, migrations; 1 thread by default).

A plugin's pool is split the same way, so a 60 s job can never take the runtime or the thread a save is waiting for.

### 3.3 Manifest

`plugin.json` is validated against a JSON Schema generated from the Rust `Manifest` type, with `schemars` as used elsewhere and the schema published at `packages/plugin-sdk/manifest.schema.json`. Rules beyond the schema:

- **`name`:** `[a-z][a-z0-9-]{1,40}`, unique per site.
- **`namespace`:** `[a-z][a-z0-9]{1,15}`, unique per site.
- **`version`:** semver.
- **`loom_api`:** a semver range checked against the host's API version, `1.0.0` at P1's release.
- **`requires` / `optional`:** `key@major` (`docs@1`). Unknown core keys are an error; unknown plugin keys mean "waiting for a provider".
- **`provides`:** either a **well-known interface key** defined by the core (`llm.provider.<name>`, `notify.channel.<name>`, `messaging.<name>`, `payment.<name>`), whose TypeScript interface ships in the SDK and which any plugin may implement, or a key in the plugin's own namespace, `<namespace>.<name>`. Anything else is refused. When two plugins provide the same well-known key, the install review shows the conflict and the admin picks which one is active. The version is semver; for a namespaced key, `types` points at a `.d.ts` that `loom plugin types` makes available to consumers.
- **`permissions`:** every string parses into a typed `Permission` (§3.5). Unknown or malformed strings are an error, not ignored.
- **DocTypes** in `doctypes/*.json` must be named `<NAMESPACE> <Name>` (`WA Conversation`), with `module` set to the plugin's title. Fields of DocTypes the plugin doesn't own can't be added in v1, which keeps the namespacing rule simple. Custom fields on other DocTypes are a later addition, and the names they will use, `<namespace>_<field>`, are **reserved now**: a site field, an app field or another plugin's field named with any installed plugin's `<namespace>_` prefix is refused at validation, so adding custom fields later can't collide.
- **`limits`:** quotas, enforced in P2 (`llm_tokens_per_day`, `http_calls_per_minute`). P1 accepts and stores them.

### 3.4 Service registry, lifecycle and registration tracking

**Service registry.** It is in-memory per process and per site. Entries look like `docs@1 → Core`, or `messaging.whatsapp@1.2.0 → Plugin(whatsapp-assistant)`.
- Core services register at boot: `docs, hooks, api, queue, scheduler, settings, secrets, kv, log, crypto, date, decimal`. P2 adds `http, email, notify, realtime, llm, ai, ui`.
- A requirement `x@1` matches a provider whose version is `1.y.z`.

**Lifecycle.** The manager keeps a dependency graph and, for each plugin, one of these states:

```text
             enable (changeset)                 all requires present
 installed ───────────────────▶ enabled/waiting ─────────────────────▶ active
     ▲                              ▲    │                               │
     │ disable                      │    └──── a required provider ◀─────┘
     │                              │          goes away (deactivate)
  disabled ◀── breaker / admin ─────┴── (provider back → reactivate)
```

- `enabled` is what the admin chose; `active` is what's running. Only `enabled` is persisted, in `__plugin.state`. `active` is computed by each process from the graph.
- **Activation** runs in topological order: create the pool's first runtime, run `setup`, record registrations, and if the plugin provides services, add them to the registry, which may activate dependents.
- **Deactivation** runs in reverse topological order, dependents first, then the provider. It disposes registrations (below) and drops the runtimes.
- **Cycles:** an install or upgrade whose `requires` would create a cycle is refused at **changeset validation**, with the cycle path in the error. That gives acceptance test P1.2. Self-requirement counts as a cycle.
- **Optional services:** `ctx.has(key)`. `ctx.on("service:available" | "service:unavailable", fn)` handlers run as normal invocations with no user, after the registry changes.
- **`ctx.use(key)`** returns a proxy. Each method call is a `HostCall { service: "svc:<key>", method, args }`. It is policy-checked (the caller needs `service:<key>` and the key in `requires` or `optional`) and then invoked in the **provider's** runtime pool (§3.5 says which principal it runs as). Arguments and results must be JSON, so no functions or handles cross plugins. The provider's TypeScript interface describes them.

**Registration tracking.** Every registering call goes through one host function, `register(kind, key, detail)`. It:
1. adds the entry to the process's in-memory table for that kind (hook table, route table, job handlers, schedule list, services, tools, UI);
2. upserts `__plugin_registration (plugin, version, kind, key, detail, created)`, unique on `(plugin, kind, key)`. Every process upserts the same rows, which is harmless;
3. returns a `Disposable`. Its `dispose()` removes both.

**The v1 registration API** (as built in commit 5; `crates/loom_plugin/src/bindings.rs`). Registrations are **synchronous** calls, so each returns a `Disposable` and a bad one throws at its own line. They are checked when made and again when setup finishes:

| Call | Key | Needs |
|---|---|---|
| `ctx.hooks.on(doctype, event, fn)` | `<DocType>:<event>` | `hooks@1` in `requires`; `doc:read:<DocType>` (the hook sees the document) |
| `ctx.api.get/post/put/patch/delete(path, fn, { auth?, maxBody? })` | `<METHOD> <path>` | `api@1`; `api:auth:<path>`, or `api:public:<path>` with `auth: "public"`; `maxBody` ≤ 10 MB, default 1 MB |
| `ctx.queue.handle(name, fn)` | name | `queue@1` |
| `ctx.scheduler.cron(name, expr, fn)`, `.daily(name, "HH:MM", fn)`, `.every(name, "15m" \| "2h", fn)` | name | `scheduler@1`; times are UTC; `every` must divide an hour or a day; the cron is validated against the scheduler's matcher |
| `ctx.provide(key, { method: fn, … })` | key | the key in `provides` |
| `ctx.on("service:available" \| "service:unavailable", fn)` | event | — |
| `return fn` from `setup` | `cleanup` | — |

- A plugin registers each key once (one `before_save` hook per DocType, for example). Using a core service the manifest doesn't `require` is refused, which keeps `requires` honest for when `hooks@2` exists.
- `Disposable.dispose()` works during setup. Afterwards registrations change only by re-running setup (re-enable or new settings), because each replica runs its own setup and they must agree.
- `ctx.has(key)` is synchronous and needs the key in `requires` or `optional`.
- The cleanup function runs once per process when the plugin stops, so it gets no host calls. One-time teardown belongs in a job.
- Two plugins providing the same well-known key: until the install review lets the admin choose (commit 7), the second one fails to activate with a message naming the first.

**Disable** runs in this order:
1. Stop new invocations, so the semaphore is closed.
2. Wait for in-flight invocations, up to the wall-clock limit, then cancel them.
3. Run the plugin's own cleanup function (returned from `setup`), if any.
4. Dispose registrations in **reverse** order.
5. Queued jobs are either drained (left in the queue, run if re-enabled) or cancelled. The plugin setting `on_disable_jobs` picks, defaulting to `keep`.
6. Drop the runtimes.
7. **Verify**: zero rows in `__plugin_registration` for the plugin and empty in-memory tables. In tests and debug builds a leak is a hard error naming the leaked entries. In release builds it's logged at error level and the entries are force-removed.

**Uninstall** = disable, then (in the changeset) either keep the plugin's DocTypes and data, or delete them: run the down migrations, then drop the DocTypes through the existing `delete_doctype` operation, which is destructive and needs confirmation. Before deleting, the review screen offers an **export** of the plugin's data (its DocTypes' records, settings and KV, never secrets) as a JSON archive, also available as `loom plugin export-data <name>`. Then `kv`, `secrets` and `settings` rows are deleted, and the package versions are kept for audit unless purged.

### 3.5 Permissions and who a plugin acts as

**Permission strings** parse into one typed enum, which the brief's whole list maps onto:

```rust
enum Permission {
    Doc { action: Read|Write|Submit|Delete, doctype: DocTypeSel },  // DocTypeSel::Name | OwnAll ("*")
    ApiPublic(PathPattern), ApiAuth(PathPattern),
    Http(DomainPattern),            // "graph.facebook.com" or "*.example.com"; never "*"
    Secret(String), EmailSend, Notify(String), LlmUse, Service(String),
    UiPage, UiWidget, UiSlot(String), UiFieldType,
}
```

- `doc:*:<ptype>` / `doc:<ptype>:*` means **"the DocTypes this plugin owns"**, and nothing else. A `*` that would reach other DocTypes doesn't parse.
- `write` covers create and update. `submit` covers submit, cancel and amend. Workflow actions need `write`, plus `submit` when the transition submits.
- Each string has a **plain-language description** for the approval screen. For example, `http:graph.facebook.com` becomes *"Send requests to graph.facebook.com"*, and `doc:read:Customer` becomes *"Read Customer records"*. The descriptions come from one Rust table that the frontend never re-implements.

**Principal.** `RequestContext` gains one field:

```rust
pub plugin: Option<Arc<PluginGrant>>   // set for every call served on a plugin's behalf
```

where `PluginGrant { plugin, version, approved: PermissionSet, service_user: bool }`. Two modes:

| Situation | `ctx.user` / roles | Rule |
|---|---|---|
| **User context**: a hook fired by a user's save, a `user`-auth route, a service call made from a user-context invocation | the user's | plugin grant **AND** the user's role, field and row permissions, all checked as they are today |
| **No user**: a public route, job, schedule, outbox delivery or `service:*` event | `plugin:<name>` with no roles | plugin grant **only**, then the controller runs with role checks replaced by the grant. Field level: all fields except `Password` (always stripped). Row level: none, since the plugin was approved for the DocType. |

- **Implementation:** a single helper, `perms::check_for(ctx, meta, doc, ptype)`, replaces the direct `check_permission` calls in `controller.rs`, `serve.rs` and `ai`. The rule is:
  - grant check if `ctx.plugin` is set, then
  - the role, field and row check unless it's a service-user context (and unless `ignore_permissions`, which plugins **can never set**).

  This is the one change inside `perms` and the controller, and the existing permission tests guard it.
- **Denial** is a typed error: `LoomError::PermissionDenied` gains an optional `permission: String`. In JS it surfaces as `class PermissionDenied extends LoomError` with `.permission = "doc:read:Customer"`.
- **Protected DocTypes** are written by no plugin, ever. That covers `CORE_DOCTYPES`, any DocType with `protected`, and every `__plugin*` and `__*` system table, which aren't DocTypes anyway. Reading `User` and `Role` is allowed with a grant, minus Password fields. The check sits **before** the grant check, so even a wrongly approved `doc:write:User` is refused (acceptance test P1.4).
- **Through services:** a service call runs in the provider's runtime with the **provider's** grant. In a user context it's also intersected with the same user. Without one, it uses the provider's service user. The caller needs `service:<key>`. Providers act on their own authority, so a provider that exposes "read any invoice" to a caller lends its grant. That risk is documented and goes in the P4 security review. The SDK's provider guide tells providers to check the calling context, which they can read as `ctx.caller` (`{ plugin, user }`).
- **Phase.** Every invocation carries a `Phase`:
  - `InTransaction` for `before_insert`, `before_save`, `validate`, `before_submit`, `before_cancel`, `after_save`, `on_submit`, `on_cancel` and migrations;
  - `Free` for everything else.

  In `InTransaction`, the broker rejects `http`, `llm`, `email`, `notify`, `realtime` and `queue.enqueue … { delay }` with `NotAllowedInTransaction`, whose message suggests "enqueue a job or use after_commit". Plain `queue.enqueue` is allowed, because it writes into the same transaction, as Rhai's does today. The phase propagates through service calls, so a provider called from a `before_save` hook also can't make HTTP calls (acceptance test P1.5).

### 3.6 Hooks, the hook runner and the outbox

- **One `HookRunner` for everything.** `AppState.hook_runner: Arc<RhaiHookRunner>` becomes `Arc<CompositeHookRunner>`, which owns the Rhai runner and the plugin host. For each event it runs the DocType's Rhai script first, then plugin hooks in activation order, then by registration order within a plugin. Every caller that takes `&dyn HookRunner` (controller, worker, changeset tests, the assistant's tool layer) gets plugin hooks with no further changes. The `.limits()` and loading methods callers use today move to the composite. This is the "change it once" item.
- **v1 hook events**, all `InTransaction` except the last:
  - before the write: `before_insert`, `before_save`, `validate`, `before_submit`, `before_cancel`. The hook may return a patch, as Rhai hooks do.
  - after the write, before the commit: `after_save` (after every insert or update), `on_submit`, `on_cancel`. The document is stored; the hook can write other documents in the same transaction or throw to roll everything back, but its return value is ignored. These map onto the controller's existing `after_save`, `on_submit` and `on_cancel` points.
  - `after_commit` (`Free`, through the outbox).
  - `after_insert`, `on_update` and `on_trash` aren't exposed in v1. They can be added later, but not changed.
- **`after_commit` through the outbox:**
  - The composite runner, at the existing `after_save`, `on_submit`, `on_cancel` and `on_trash` points, writes **one** row to `__outbox (id, event, doctype, docname, doc jsonb, user_email, created, dispatched_at)` **in the same transaction**, only if some active plugin has an `after_commit` hook for that DocType.
  - A rollback discards the row, so after_commit never fires for a rolled-back save.
  - After commit, `NOTIFY loom_outbox` wakes a dispatcher in the worker process, which claims rows with `FOR UPDATE SKIP LOCKED` and turns each (row, subscribed plugin) pair into a queue job, `plugin:<name>/after_commit:<key>`, with a dedupe key `outbox:<id>:<plugin>`.
  - The handler runs **as the user who made the change**, with a `Free` phase and the job CPU limit. Delivery is at-least-once, and the handler gets `event.id` for idempotency.
- P2 reuses the same table for webhooks and realtime fan-out.

### 3.7 Routes, queue and scheduler

- **Routes.** Two catch-all handlers, mounted once:
  - `/api/p/:ns/*path` sits behind the auth middleware. It's for `auth: "user"` routes and needs `api:auth:<path>`.
  - `/api/public/:ns/*path` sits outside auth. It's for `auth: "public"` routes and needs `api:public:<path>`.

  `path` is relative to the namespace. The handler looks up `(ns, method, path)` in the route table, which supports `:param` segments. It reads the body, capped by a per-route limit (1 MB by default, `maxBody` up to 10 MB), and passes the plugin one JSON object: `{ method, path, user, params, query, headers, body, bodyBase64, json }`. `body` is the exact text when the bytes are UTF-8 (otherwise `null`, and `bodyBase64` has them), so a signature can be checked over it; `json` is the parsed body for `application/json`; `headers` never include `cookie` or `authorization`; `user` is `null` on a public route. *(As built: arguments cross the host boundary as JSON, so a `Uint8Array` and `req.json()`/`req.text()` methods would need SDK-side wrapping; the SDK in commit 8 can add them over these fields.)* It invokes the plugin with the CPU and wall limits, and maps the returned `{ status, headers, body }` to the response.
  - **Headers:** the plugin can't set `Set-Cookie`, CORS headers or `Content-Security-Policy`, and responses get `nosniff`.
  - **CSRF:** the existing `csrf_guard` already applies to cookie-authenticated `p/` routes. `public/` routes carry no session, so there's nothing to forge.
- **Queue.** `__job_queue` gains:
  - `run_at timestamptz` (claim only `run_at <= now()`), which gives delays;
  - `dedupe_key text` with a unique partial index `WHERE status IN ('queued','running')`, where enqueue uses `ON CONFLICT DO NOTHING`;
  - `owner text` (`plugin:<name>` or null);
  - a `cancelled` status.

  The worker resolves `method` through one dispatch function:
  - `plugin:<name>/<handler>` goes to the plugin host;
  - anything else goes to the existing `apps/<app>/api/*.rhai` path, unchanged.

  `ctx.queue.handle(name)` registers `<handler> = job:<name>`. `enqueue` options are `{ delay, dedupeKey, retries }`.
- **Scheduler.** `ctx.scheduler.cron`, `daily` and `every` register schedules in the plugin host. The existing scheduler tick, which runs in every process, becomes `Scheduler::tick(now)`:
  - for each due app task or plugin schedule, in one transaction: `INSERT INTO __scheduler_run (task_id, slot) … ON CONFLICT DO NOTHING`, where `(task_id, slot)` is the primary key and `slot` is the minute; only the process whose insert succeeded enqueues the job, in the same transaction. N processes give **one** job per slot, even after an earlier slot's job has finished (a dedupe key only covers queued and running jobs, so it can't do this). Rows older than 7 days are deleted by the tick;
  - `every` is limited to a resolution of one minute or more.

  A `Clock` trait (`SystemClock`, or `TestClock` in tests and Studio) drives the tick, so tests can "move time forward". The hand-written cron matcher stays: it supports what we need, and replacing it is out of scope.

### 3.8 Install, enable, disable and uninstall through changesets

New `ChangesetOp` variants, so the existing review, approval, apply and rollback machinery does the work:

```rust
InstallPlugin   { package: PackageRef /* sha256 of a stored package */, approve_permissions: Vec<String> }
UpgradePlugin   { plugin: String, package: PackageRef, approve_permissions: Vec<String> }
SetPluginState  { plugin: String, enabled: bool }
UninstallPlugin { plugin: String, delete_data: bool }
```

**Resolution** expands an install or upgrade into what it will do:
- the plugin's DocTypes as `create_doctype` / `update_doctype`, so **the existing diff, SQL preview and destructive flags apply unchanged**;
- the permission list, with a diff against the installed version (added, removed, unchanged), in plain language;
- the dependency check (missing `requires`, cycles);
- the checksum and signature status.

**Flags** on the approval screen:
- wildcard permissions;
- `http:*.domain`;
- `doc:write` on DocTypes outside the plugin's namespace;
- `api:public`;
- new `secret:*`.

**Tests.** *Run tests* on a changeset runs the plugin's tests **on the server** in a temporary schema (§3.11). It never trusts the test report inside the package. *Approve* needs them to pass, the same rule scripts already follow.

**Apply** runs in one transaction:
1. DocType DDL (existing code);
2. up migrations, as JS run through the broker on the apply transaction, in the `InTransaction` phase with the job CPU limit;
3. the `__plugin` and `__plugin_version` rows (the package is kept);
4. `NOTIFY loom_plugins_changed`;
5. the snapshot, which records the previous version pointer and state.

After the commit, every process's lifecycle manager reconciles: it activates, deactivates or upgrades. An upgrade disposes the old version's registrations and activates the new one.

*As built (commit 7):* the operations are `ChangesetOp` variants in `loom_core`; the plugin host implements `changeset::plugins::PluginOps` and registers it in every process that applies changesets (`serve`, `worker`, `loom-mcp`), since `loom_core` can't depend on it. An install also enables the plugin (approving the install is the consent). The review lines and the flags go into the changeset's diff, so the existing review screen shows them. Every process runs `PluginManager::spawn_sync`, which loads new and upgraded versions from their stored packages on `NOTIFY loom_plugins_changed` (and every minute). Approval doesn't wait for server-side plugin tests yet; that rule comes with the test harness in commit 8.

**Rollback** of an install or upgrade changeset uses the existing snapshot path: DocTypes return to their previous definitions, which is destructive for added columns and asks for confirmation. Then the down migrations of the newer version run, and the version pointer goes back. That makes "one-click rollback" the existing *Roll back* button. Migrations live in P2, but the operation shape is fixed now.

**Disable** is the one exception to "everything through a changeset" (see §9 Q1). The circuit breaker must be able to disable a plugin immediately, and so must an admin during an incident. So:
- `SetPluginState { enabled: false }` exists as an operation;
- there is also a direct `POST /api/plugins/:name/disable` for System Managers, recorded in the audit log;
- **enabling** always goes through a changeset. Re-enabling **the same version with the same permissions** is a lightweight changeset: one `SetPluginState { enabled: true }` operation with no tests to run, whose review screen shows the version, the unchanged permissions and why it was disabled. A different version or new permissions need the full install or upgrade review.

### 3.9 Core services in P1

| Service | Surface | Notes |
|---|---|---|
| `docs@1` | `get, list, insert, update, submit, cancel, delete, count, exists, search` (`applyWorkflowAction` moved to P2: it needs a core function that doesn't exist yet) | Wraps `controller::*_in` through the broker. Currency values are strings in and out, and `ctx.decimal` works with them. `search` uses the existing list `search` argument. |
| `hooks@1` | `on(dt, event, fn)` | §3.6. `dt` must be readable by the plugin (`doc:read:<dt>`), and before-hooks that return a patch need `doc:write:<dt>`. |
| `api@1` | `get, post, put, delete(path, handler, { auth })` | §3.7 |
| `queue@1` | `handle, enqueue` | §3.7 |
| `scheduler@1` | `cron, daily, every` | §3.7 |
| `settings@1` | `ctx.settings.get()` and `ctx.settings.<field>` | Typed from `settings` in the manifest. Stored in `__plugin_settings` as JSON, validated against that DocType's fields. Edited in the desk via the generic form. Read-only to the plugin in v1. Saving settings sends `NOTIFY loom_plugins_changed`, and every process deactivates and reactivates the plugin, so `setup` runs again with the new values. |
| `secrets@1` | `get(name)` | Needs `secret:<name>`. Stored in `__plugin_secret`, encrypted with AES-256-GCM (`aes-gcm`, MIT/Apache) under a site key `encryption_key` in `site_config.json`, generated by `new-site` or on first use. Set by admins through the CLI or desk, never through plugin code. Values are **never logged**: the plugin's log and error text are scrubbed of every secret value fetched in that invocation, and the Studio call log shows `secrets.get("x") → ●●●●`. |
| `kv@1` | `get, set, delete, list(prefix)` | `__plugin_kv (plugin, key, value jsonb, expires_at)`. 64 KB per value, 10,000 keys per plugin. Writes join the current transaction when there is one. |
| `log@1` | `debug, info, warn, error(msg, fields?)` | Structured. Written to `tracing` with `plugin=`, and to a capped ring table `__plugin_log` (the last 10,000 lines per plugin) for the observability page. |
| `crypto@1` | `hmacSha256, sha256, randomId, timingSafeEqual` | Sync, Rust (`sha2`, `hmac`, `subtle`, `rand`). |
| `date@1` / `decimal@1` | Date helpers (`today`, `now`, `addDays`, `diffDays`) in UTC, since sites have no time zone setting yet; exact decimal add, sub, mul, div, round, compare and format | Sync, backed by `loom_core::money` (`rust_decimal`), so the rounding rules match the core. |

`ctx.plugin`, `ctx.provide`, `ctx.use`, `ctx.has` and `ctx.on` are part of the context itself (§3.4). Anything not in this list or in P2's doesn't exist on `ctx`. Experimental additions go under `ctx.experimental.*`.

### 3.10 SDK, generated types and CLI

- **One host API table in Rust.** It's the source of truth: each entry is `(service, method, args type, return type, permission, allowed phases, doc)`. The argument and return types derive `ts_rs::TS`; `ts-rs` is already in the workspace.
- **`loom plugin types`** generates three things from it:
  1. `@loom/plugin-sdk/index.d.ts`: every `ctx.*` interface, the error classes and the manifest type;
  2. the JS binding glue the runtime installs;
  3. `loom-site.d.ts` for a given site: `DocTypeName` as a union, `Doc<"Sales Invoice">` with real field names and types (Currency → `Money` (a branded string), Date/Datetime → `string`, Check → `boolean`, Link → `string`, Table → `ChildDoc<...>[]`, Select → a union of the options), `NewDoc<T>` with required fields, and `ListQuery<T>` with typed filters.

  A golden test fails if the checked-in SDK types drift from the Rust table, so the types and the host can't drift.
- **`@loom/plugin-sdk`** is a tiny runtime: `definePlugin` and the error classes. It's the virtual module the QuickJS loader provides, so plugins don't bundle it.
- **`@loom/plugin-builder`** is a Node script using `esbuild` (MIT) and `typescript` (Apache-2.0).
  - It runs `tsc --noEmit` against the SDK and site types, and returns structured errors as `{file, line, col, code, message}`.
  - It then runs `esbuild` to bundle a single ESM file, targeting es2022, with platform `neutral`.
  - An esbuild plugin **refuses** Node built-ins (`fs`, `net`, `child_process`, `process`, `node:*`) and any package not in the site's allowlist.
  - Allowed packages come from a pre-installed, admin-controlled directory (`plugin-deps/`). There is no `npm install` at build time.
  - Inside the platform (Studio, server-side test runs), the builder runs as a **subprocess** with a temporary working directory, a cleared environment, `prlimit` CPU and memory caps, a 60 s timeout and no network: `unshare -n` when the host allows it, otherwise a Docker container with `--network none` if configured (see §9 Q3).
- **CLI**:

| Command | P1 behaviour |
|---|---|
| `loom plugin new <name> [--template hook\|integration\|ui]` | Writes a plugin folder from templates in `packages/templates/`, with `plugin.json`, `src/server.ts`, one test and a README. |
| `loom plugin types --site <s>` | The SDK types and the site's DocType types. |
| `loom plugin build` | Type-check and bundle into `dist/`. |
| `loom plugin pack` | `build`, then write `<name>-<version>.loomplugin` (§5.2; full packaging lands in P2, P1 writes the same format unsigned). |
| `loom plugin test` | Runs `tests/*.test.ts` (§3.11). |
| `loom plugin dev --site <s>` | Watches, rebuilds, and loads the bundle **in memory** into a dev site through `POST /api/plugins/dev/load`, which only exists when `developer_mode` is on. Streams the plugin's log to the terminal over the existing WebSocket. No changeset; the in-memory plugin goes away on restart. |
| `loom plugin install <file\|url> --site <s>` | Uploads the package and creates a draft changeset with `InstallPlugin`. Prints the review link. **Never applies.** |

### 3.11 `@loom/plugin-test`

Tests run **in Loom's QuickJS runtime**, not in Node, so they exercise the real host, limits and permission checks.

- `loom plugin test` (and changeset *Run tests*, and Studio) creates a **temporary Postgres schema**, migrates it, installs the plugin's DocTypes, loads the plugin **in memory** with its requested permissions, and runs the test bundle.
- The test bundle is a separate esbuild entry, with `describe`, `it` and `expect` provided by the harness.
- **`t` helpers:**
  - `t.as(user)`: run as a test user with given roles;
  - `t.fire(dt, event, doc)`;
  - `t.request(method, path, { body, headers })`;
  - `t.runJob(name, payload)`;
  - `t.advance("1d")`: the `TestClock`, which fires due schedules;
  - `t.mockHttp(domain, handler)` (P2);
  - `t.secrets({ name: "fake" })`;
  - `t.registrations()`;
  - `t.calls()`.
- The **"fake ctx"** from the brief is the real `ctx` against the temporary site, with mocked externals. That's more faithful than a hand-written fake, and it's the same machinery Studio's preview sandbox uses (§6.1).
- The report is JSON: per test, pass/fail, duration, and which hooks, routes and jobs were exercised. Coverage of registrations is how the Studio rule *"no tests cover the plugin's hooks, routes and jobs"* is enforced.

### 3.12 P1 commit order

1. A refactor with no behaviour change: the broker moves from `script/runtime.rs` to `loom_core::host` (`HostCall`, policy hook), Rhai uses it, and the `wasm/` placeholder and the unused `wasmtime` dependency go.
2. `Principal` and `PluginGrant` in `RequestContext`, plus `perms::check_for` replacing the direct checks, with tests for both modes and for protected DocTypes.
3. Queue additions (`run_at`, `dedupe_key`, `owner`, `cancelled`), exactly-once scheduler ticks (`__scheduler_run`), `Clock`, and the outbox table and dispatcher.

**Review stop.** After commit 3, and before commit 4 builds on it, a throwaway `rquickjs` spike checks limits, interrupts, async host calls and dropping a runtime mid-promise. Its results are reported for review.

**Spike results** (`rquickjs` 0.14.0 with `futures`, `parallel`, `macro`, `loader`; release build on this 2-vCPU server; throwaway code, not committed):

| Check | Result |
|---|---|
| Cold start, 228 KB bundle | runtime + context 0.3 ms; module from source 24 ms; from host-compiled bytecode 3.3 ms (bytecode is 494 KB). Heap after load 2.5 MB. |
| Warm invocation, no host calls | 3.7 µs |
| Async host call through a broker loop (`select!` between the invocation and its calls, as in `serve_calls`) | 1.9 µs per `await host(...)`. A host error rejects the JS promise and `try/catch` sees it. |
| `while (true) {}`, 200 ms CPU budget | stopped at 200 ms with `interrupted` |
| CPU budget paused while host calls are pending | 10 × 100 ms host waits under a 200 ms budget: passes (wall 1.0 s, CPU 0.3 ms); 400 ms of busy JS: stopped |
| Allocation bomb, 32 MB limit | `out of memory` after 52 ms; a 1 GB `repeat` fails with `invalid string length`; other runtimes unaffected |
| Deep recursion, 256 KB stack | `Maximum call stack size exceeded`; deeply nested `JSON.parse` too; no process crash |
| Catastrophic regex `/(a+)+$/` | interrupted at the 200 ms budget (the regex engine checks the interrupt) |
| Drop an invocation mid-promise, then the runtime, ×200 | no panic, RSS unchanged |
| `parallel`: 4 runtimes spinning 300 ms on 2 threads | 600 ms wall (truly parallel); a runtime moved between Tokio tasks keeps working |
| `import 'fs'`, `import './other.js'` | refused ("Error resolving module"); only the virtual `@loom/plugin-sdk` resolves |
| Globals | no `require`, `process`, `fetch`, `setTimeout`, `std`, `os`, `WebAssembly`; `eval` exists (harmless inside the sandbox) |

Consequences for commit 4:
- The design holds as planned; no fallback to one OS thread per runtime is needed.
- Bytecode caching is worth it (7× faster replicas). Bytecode is loaded with an `unsafe` call that trusts its input, so the host only ever loads bytecode **it compiled itself** from the package's `dist/server.js`; bytecode inside a package is never read.
- A runtime survives an interrupt or OOM, but its JS state may be half-updated, so the plan's "discard it" rule stays.
- Host errors need a real JS `Error` with `name` and `permission` (the default conversion wraps the message in rquickjs's own text).
- `async_with` needs async closures, so the workspace `rust-version` goes to 1.87 (rquickjs's minimum) in commit 4.

4. The `loom_plugin` crate: runtime, limits and pool, with sandbox tests (acceptance test 3).
5. Manifest, permissions parsing and plain-language text, the service registry, lifecycle, and registration tracking with the leak check (acceptance tests 1 and 2).
6. Core services, then `CompositeHookRunner` and the route mounts (acceptance tests 4, 5 and 7).
7. Changeset operations, the `__plugin*` tables, the disable endpoint, the circuit breaker and `Notification` (acceptance test 6).
8. The host API table, generated SDK types, `packages/`, the builder, the CLI and the test harness.
9. Docs stubs and the CHANGELOG.

---

## 4. P2 design: integration services, packaging, UI

| Item | Design |
|---|---|
| `http@1` | `reqwest` with redirects off. Redirects are followed manually (up to 5), and **each hop** must be an allowlisted domain. **SSRF protection:** a custom `dns::Resolve` resolves the name and refuses the connection if **any** address is loopback, private (RFC 1918), CGNAT, link-local (including `169.254.169.254`), unique-local or multicast, or is IPv4-mapped IPv6 of any of those. It then connects to the vetted IP, so a DNS rebind between check and connect isn't possible. Literal IPs in URLs are refused unless explicitly allowlisted. Timeout 10 s, response cap 5 MB, quotas (`http_calls_per_minute`). Only `https`, with no development-mode exception (§9 Q5); tests and Studio use HTTP mocks. |
| `email@1` | New: SMTP through `lettre`, configured in `site_config.json`. `send` writes an `__email_queue` row in the current transaction, so it's allowed only in `Free` (§3.5). A worker job delivers it with retries. |
| `notify@1` | `send({ to, channel, title, body, link })`. **Channels are services**: `notify.channel.<name>@1`. The core provides `notify.channel.inapp` (the `Notification` DocType from P1). `plugins/email-channel` (**dogfood 1**) provides `notify.channel.email`, a well-known interface key (§3.3): it looks up the user's email, renders a template and calls `ctx.email.send`. |
| `realtime@1` | `publish(topic, payload)`, where the topic is namespaced to `plugin:<ns>:<topic>`. Subscribers are desk sessions and the plugin's iframe pages. Delivery across processes uses `pg_notify` with payloads over 7 KB passed by reference. |
| `llm@1` | `run({ instructions, messages, tools, limits, model? })`. **Tools are plugin functions** registered for that call only. The model sees only their schemas, and each tool call is an invocation of the plugin with the **same principal** as the caller (a user context stays a user context). That makes "tools scoped to the current customer" a matter of the tool's code and the user's permissions, not of the prompt (acceptance test P2.5). Per-plugin token quota per day. Providers implement the well-known interface `llm.provider.<name>@1`. A site setting `llm_provider` picks which one serves `ctx.llm`. `plugins/anthropic` (**dogfood 2**) provides `llm.provider.anthropic` with `ctx.http.fetch` to `api.anthropic.com` and `secret:anthropic_api_key`, and serves `ctx.llm`. The **built-in Rust Anthropic adapter stays** the provider for the in-app assistant and Plugin Studio's agent, so the tools that build plugins don't depend on a plugin. |
| `ai.tool` | `loom_core::ai` gains a `ToolSource` trait: the static tools, plus the plugin host's registered tools (named `<ns>__<tool>`). `tool_specs()` becomes `tool_specs(ctx)`. The assistant and `loom_mcp` both ask for it per request, and `loom_mcp` sends `notifications/tools/list_changed` on `loom_plugins_changed`. Calls run as the assistant's or MCP's user, intersected with the plugin grant. |
| Packaging | §5.2 |
| Upgrades and rollback | `migrations/<version>.ts` exports `up(ctx)` and `down(ctx)`. They run in order from the installed version to the new one in the apply transaction, and in reverse on rollback. Acceptance test P2.2 adds a field in 1.1.0 with an `up` that fills it; rolling back drops that column (confirmed), keeps every 1.0.0 row and value, and reactivates 1.0.0. |
| Quotas and observability | Counters per plugin per minute in `__plugin_usage` (invocations, errors, CPU ms, peak memory, host calls, HTTP calls, LLM tokens). Quotas are checked in the broker. The desk page `/app/plugins/<name>` shows state, version history, permissions, registrations, logs, errors, usage charts and the circuit-breaker history. |
| Iframe UI | `ctx.ui.page({ route, title, entry })` and `ctx.ui.widget(...)`. Bundles from `dist/ui/` are served from `/api/plugin-ui/<ns>/<version>/…`, preferably on a **separate origin** (site setting `plugin_ui_origin`, for example `https://plugins.<site>`), falling back to the site's own host. A null-origin iframe loading module scripts makes CORS requests, so bundles are served with `Access-Control-Allow-Origin: *`. They are public, versioned files with no credentials, so that leaks nothing. The CSP is strict (`script-src` limited to the plugin UI origin, `connect-src 'none'`, since data goes through the bridge). Inside a null-origin document `'self'` matches nothing useful, so the CSP names the plugin UI origin explicitly, and a browser test loads a page in a null-origin iframe to check the CSP allows the plugin's own scripts and blocks everything else. The page is embedded as `<iframe sandbox="allow-scripts allow-forms">`, **without** `allow-same-origin`, so it has an opaque origin: no cookies, no access to the desk's DOM or storage. `@loom/plugin-ui` talks to the desk over `postMessage`, with a per-frame `MessageChannel` port handed over at load. The desk validates every message against a schema and performs data calls **as the user ∩ the plugin's grant** through the same `perms::check_for`. Theme: the desk sends its shadcn CSS variables at load and on theme change. The UI kit (React and our shadcn components) is bundled inside the iframe. |
| Trusted slots and field types | Only for plugins a System Manager marks `trusted` (a separate, audited action, never set by a changeset written by the AI). They load as ES modules in the desk, sharing React and `@loom/ui` through an import map. This replaces the upstream `[[pages]]` `import()`, which stays for app pages from disk. Slots: `form.sidebar`, `form.header.actions`, `list.row.actions`, `navbar.right`, plus `ctx.ui.fieldType`. |

**P2 commit order:**

1. `__plugin_usage` counters (invocations, errors, CPU, host calls, HTTP calls, LLM tokens) and quotas; `http@1` with the SSRF-safe resolver, the allowlist on every redirect hop and mocks for tests (acceptance test 1).
2. `migrations/<version>.js` with `up`/`down` on upgrade and rollback (acceptance test 2).
3. `ai.tool` and the `ToolSource` for the assistant and MCP (acceptance test 3).
4. `llm@1`, provider selection, plugin tools run as the caller, the `anthropic` dogfood plugin (acceptance test 5).
5. `email@1` (`__email_queue`), `notify@1` with channels as services, `notify.channel.inapp`, the `email-channel` dogfood plugin.
6. `realtime@1`.
7. Package signatures (ed25519).
8. The observability API and desk page.
9. Iframe pages and widgets, `@loom/plugin-ui`, the bridge, theme tokens, CSP (acceptance test 4).
10. Trusted slots and field types.
11. Docs and CHANGELOG.

---

## 5. Packaging and storage

### 5.1 Tables

All are system tables (`__*`), never writable by plugins:

| Table | Holds |
|---|---|
| `__plugin` | name, namespace, state (`enabled`/`disabled`), `disabled_reason`, current version, trusted, approved permissions, limits overrides |
| `__plugin_version` | plugin, version, manifest, package sha256, signature, server test report, installed by changeset |
| `__plugin_package` | sha256 (primary key), package bytes. Identical packages are stored once. Packages over **20 MB** are refused at upload |
| `__plugin_registration` | §3.4 |
| `__plugin_settings`, `__plugin_secret`, `__plugin_kv` | §3.9 |
| `__outbox` | §3.6 (generic: after_commit now, webhooks later) |
| `__plugin_log`, `__plugin_usage`, `__plugin_audit` | observability and audit |
| `__studio_session`, `__studio_file`, `__studio_event` | §6 |

### 5.2 `.loomplugin`

A `tar.gz` (`tar` and `flate2`, MIT/Apache) containing:
- `plugin.json`
- `dist/server.js`
- `dist/ui/*`
- `doctypes/`
- `migrations/` (source and built)
- `assets/`
- `src/` (source, for inspection and AGPL)
- `tests/`
- `test-report.json`
- `CHECKSUMS` (SHA-256 of every file)

The package's own SHA-256 is its identity (`PackageRef`). The **optional signature** is ed25519 (`ed25519-dalek`, BSD-3) over the `CHECKSUMS` file. The site keeps trusted publisher keys in `site_config.json`, and the approval screen shows *signed by …* / *unsigned* / *signature invalid* (invalid blocks approval).

Packages are stored in `__plugin_package` (bytea), deduplicated by SHA-256, with a 20 MB cap. Object storage is a later addition.

---

## 6. P3 design: Plugin Studio

### P3 commit order

0. The Q8 export before deleting a plugin's data.
1. Studio sessions and the preview sandbox: a schema per session (the test
   harness's sandbox, factored out and kept alive), the site's DocTypes,
   generated sample data, fake secrets, mock HTTP, a test clock, the
   session cap and idle teardown, `__studio_session` and `__studio_event`.
2. The virtual workspace (`__studio_file`) and server-side builds in the
   build sandbox (Q3).
3. Loading in memory and the inspector: registrations, the service graph,
   host calls with their permission results, logs, usage, the test report.
4. Simulators: document events, routes, jobs, time.
5. `run_code` (acceptance test P3.2).
6. The agent: tools, prompts, the repair loop and budget, untrusted data,
   secret scrubbing, the audit log (P3.3).
7. `propose_changeset`: build, tests and coverage, the dry-run report, the
   permission diff, then a changeset.
8. The workbench in the desk: editor, inspector, simulators, the agent.
9. The overdue-invoices end-to-end test over a recorded transcript (P3.1,
   P3.4).
10. Docs and the changelog.

### 6.1 Preview sandbox

- A Studio session gets a Postgres **schema** `studio_<id>` and its own `PgPool`, whose connections run `SET search_path = studio_<id>`. Because every query uses unqualified table names, this is a complete site:
  - its own `DocTypeRegistry` loaded from the schema;
  - its own `CompositeHookRunner` and `PluginHost` (a separate "site", so separate runtimes);
  - its own queue, outbox and `TestClock`.
- **Setup:** migrate the schema, copy the real site's DocType definitions (and app scripts), then add sample data. By default it's **generated** (field-type-aware fake values, respecting links). An **anonymised sample** of real rows is used only if the admin allows it per session: up to 50 per DocType, with Data, Email and Phone fields replaced by fakes consistently, so links still resolve.
- **Fake secrets:** every `secret:*` the plugin requests gets a random marker value (`fake_<name>_<random>`), which acceptance test P3.3 searches for.
- **HTTP** goes to the session's mock table: recorded fixtures, or handlers written by the agent. Real outbound calls need **explicit approval per session and per domain** from the human, recorded in the audit log.
- **Teardown:** `DROP SCHEMA … CASCADE` when the session ends, or after 24 h idle. There's a session cap per site (default 3), because each session costs a pool and runtimes.

### 6.2 Workbench (frontend)

`/app/studio/<session>`:
- **Editor:** Monaco (MIT), lazy-loaded, with the SDK and the site's `.d.ts` loaded as extra libraries. It has a file tree, a diff against the installed version, and a manifest editor with schema validation.
- **Inspector tabs:**
  - service graph (requires, provides, active or inactive);
  - live registrations;
  - logs;
  - **host calls**, each with its permission check result. They come from the broker, which already sees every call;
  - resource use;
  - test report.
- **Simulators:** fire a document event, call a route (with saved webhook payloads), run a job, advance the clock, and open the plugin's iframe pages against the sandbox.

Humans and the agent use the same HTTP API (`/api/studio/:session/...`). The agent's tools are thin wrappers over it.

### 6.3 Agent

- **Implementation:** a second agent in `loom_api/assistant/`, reusing the existing agent loop, provider, session storage (`__ai_session`, `__ai_message`), limits and Replay provider. It has its own prompt directory `prompts/plugin_studio/` (`system_v1.md`, an SDK reference generated from the host API table, and two complete example plugins: a hook plugin and an integration plugin). Its tools are the brief's list, all scoped to the Studio session.
- **`run_code`:** builds the snippet as a tiny plugin entry and runs it as one invocation in the sandbox with the plugin's **currently requested** permissions (not approved, since it's a sandbox), through the same broker and policy. A read of a DocType not requested is denied (acceptance test P3.2). It's available to the in-app assistant only through an explicit Studio session, not on the real site.

**Rules enforced by the runtime:**

| Rule | Enforcement |
|---|---|
| The agent never sees secret values | It only reaches the sandbox, which only holds fake secrets. Every tool result is also scrubbed of the session's fake secret strings before it reaches the model, as a second line of defence. |
| The changeset is blocked unless build and tests pass | `propose_changeset` runs `build` and `run_tests` itself. It refuses if either fails, or if any registered hook, route or job wasn't exercised by a test. |
| Repair loop and budget | N build/test attempts (default 8) and a token/cost budget per session. These are the existing `SessionLimits` plus a counter. When either runs out, the agent's tools refuse and it must explain. |
| Editing an existing plugin makes a new version | `write_file` works on a workspace seeded from the installed version. `propose_changeset` requires a higher semver than the installed version, and a migration file if the DocTypes changed. The diff is shown in the changeset. |
| Data isn't instructions | Records, webhook payloads, HTTP responses and logs reach the model wrapped as `untrusted_*` blocks, as the assistant's sample records already are. |
| Audit | `__studio_event` records every prompt, tool call, file write, build, test run and the changeset id. |

**Dry-run report.** `propose_changeset` replays the last 7 days of the sandbox's sample data through the plugin (document events in time order, schedules with `TestClock`) with every external effect mocked. It reports counts per effect kind, for example *"12 emails, 12 ToDos created, 0 HTTP calls"*, and that report goes into the changeset.

The **CI e2e** (acceptance test P3.4) runs the "overdue invoices" prompt against a recorded transcript through the Replay provider, the same way `assistant_gym.rs` does today.

---

## 7. P4: reference plugin, docs, hardening

As in the brief. Notes on design:

- **WhatsApp Assistant** is built through Studio with a recorded transcript, exported to `examples/plugins/whatsapp-assistant/`, and guarded by a golden test, the same pattern as `examples/gym`.
  - The Graph API is mocked through `t.mockHttp`.
  - The signature check uses `crypto.hmacSha256` over `req.body` (or the bytes in `req.bodyBase64`) and `timingSafeEqual`.
  - Idempotency comes from a unique `wa_message_id` and `ON CONFLICT`.
  - The window logic is tested with `t.advance`.
- **Docs:** `docs/plugins/` as listed in the brief. The SDK reference is generated from the host API table, so it can't drift either.
- **Security review:** `docs/fork/PLUGIN_SECURITY.md`, covering every heading in the brief. Every high-severity finding gets fixed, with a test.
- **Benchmarks**, added to `BENCHMARKS.md`: cold start (first runtime with and without the bytecode cache), warm invocation, hook overhead on a save (no plugin, one no-op hook, one hook doing a `docs.get`), and route throughput at concurrency 1, 4 and 16.

---

## 8. Risks

1. **Scope.** This is several times larger than the earlier brief. P1 alone touches perms, the controller, the queue, the scheduler and changesets, and adds an engine and a crate. I'll keep commits small and each one green. The perms and broker refactors come first and alone, so their review is easy.
2. **QuickJS limits are only as good as its checks.**
   - The interrupt handler runs in the bytecode loop, so some long native operations (big regexes, `String.prototype.repeat` near the memory cap, large `JSON.parse`) may overrun the CPU budget before it fires. Memory caps bound most of them.
   - P1's sandbox tests include a catastrophic-backtracking regex. If QuickJS's regex engine doesn't check the interrupt, regexes get a size and step limit, or the wall-clock timeout catches it and the runtime is discarded.
3. **`rquickjs` with `parallel`.** The `parallel` feature's `Send` guarantees and the async executor are newer code. P1 starts with a spike commit that checks limits, interrupts, async host calls and dropping a runtime mid-promise before the rest is built on it. If `parallel` misbehaves, the fallback is one OS thread per runtime with a current-thread Tokio runtime and channels, which fits the same broker.
4. **Deadlocks.** An invocation waits on its caller, which serves its host calls. Service calls chain between pools, and nested hooks re-enter. The dependency graph is acyclic (cycles are refused), so pools wait in one direction, re-entrance bypasses the semaphore (§3.1), and everything has a wall-clock timeout. A test drives a deep chain to the depth limit.
5. **Build isolation on the server.** `unshare -n` needs user namespaces, and some hosts disable them. Docker `--network none` works here but adds a dependency. There is no `npm install` at build time either way, which removes the worst supply-chain path. Runtime safety doesn't depend on the builder: a malicious bundle still meets the sandbox.
6. **Memory.** With 64 MB × 4 runtimes × N plugins, plus Studio sessions, this 8 GB machine needs lower defaults. Runtimes are created lazily and idle replicas are dropped after 5 minutes.
7. **Permission refactor.** `check_for` replaces the direct permission calls. There are 11 call sites today, and a missed one would be a bypass. A test enumerates every controller entry point under a plugin service-user context with no grant and expects `PermissionDenied`.
8. **API freeze.** Whatever ships in P1 can't break. I'll keep each service to the methods listed and put anything uncertain under `ctx.experimental`.

---

## 9. Decisions on the open questions

1. **Disabling outside changesets:** yes. System Managers and the circuit breaker can disable immediately (audited). Re-enabling the same version with the same permissions is a lightweight changeset (§3.8).
2. **`after_commit` and the outbox in P1:** yes.
3. **Build sandbox:** a subprocess with `unshare -n` and rlimits; Docker when `plugin_build.sandbox = "docker"`.
4. **LLM dogfooding:** the built-in Rust Anthropic adapter stays the provider for the assistant and Studio. The Anthropic plugin is the dogfood example and serves `ctx.llm`.
5. **Outbound `http`:** HTTPS only, no dev-mode exception.
6. **Service keys:** core-defined well-known interface keys (`llm.provider.<name>`, `notify.channel.<name>`, `messaging.<name>`, `payment.<name>`) that any plugin may implement, with conflicts resolved by the admin at install. Every other key is `<namespace>.<name>`. A site setting picks the default LLM provider.
7. **Package storage:** the database, with a 20 MB cap and storage deduplicated by SHA-256.
8. **Uninstall:** keep data by default, and offer an export before deleting.
9. **Real-site sample data in Studio:** off by default, the admin turns it on per session.
10. **Currency in `ctx.docs`:** strings, with `ctx.decimal` for math.

---

## 10. Not in v1

As the brief says:
- WASM plugins, though the host API is language-neutral and ready for them;
- a marketplace;
- Node APIs;
- importing other plugins' code;
- custom fields on DocTypes a plugin doesn't own;
- `after_insert`, `on_update` and `on_trash` hook events;
- one process serving several sites (multi-site), which Loom doesn't support yet.
