# How plugins work

Plugins add behaviour to a Loom site in TypeScript. They can add:
- hooks on documents;
- HTTP routes and webhooks;
- background jobs and schedules;
- tools for the AI;
- pages in the desk;
- services other plugins use.

They run in Loom's own sandbox and can only do what an administrator
approved. They're installed, upgraded, disabled and removed through
[changesets](../concepts/changesets.md), so every change is reviewed and
can be rolled back.

This page explains the model. The [tutorial](tutorial.md) builds one step
by step, and the [reference](reference.md) lists every method and type.

## A plugin

A `.loomplugin` package (a tar.gz) holds:

| File | |
|---|---|
| `plugin.json` | The manifest: name, version, `loom_api` range, a short `namespace`, the services it `requires`, uses `optional`ly and `provides`, its `permissions`, its settings DocType and its `limits`. Its JSON Schema is `packages/plugin-sdk/manifest.schema.json`. |
| `dist/server.js` | One ES module: `export default definePlugin({ setup(ctx) { … } })`. |
| `dist/tests.js` | Its tests. The server runs them before an install can be approved. |
| `dist/ui/…` | Its pages, widgets, slots and field types, if any. |
| `dist/migrations/<version>.js` | Data migrations for upgrades ([versioning](versioning.md)). |
| `doctypes/*.json` | Its own DocTypes, named `<NAMESPACE> <Name>` (`WA Conversation`), in a module named after the plugin's title. |
| `src/`, `tests/`, `ui/` | The source, so anyone can read and change it (and AGPL). |
| `CHECKSUMS` | The SHA-256 of every file. The package's own SHA-256 is its identity, and a signature covers this file. |

The **namespace** (`wa`) prefixes everything the plugin owns:
- its DocTypes (`WA Message`);
- its routes (`/api/p/wa/…`, `/api/public/wa/…`);
- its pages (`/app/p/wa/…`);
- its realtime topics;
- its AI tools (`wa__…`).

Field names starting with `wa_` are reserved for it, so two plugins never
collide.

## Services

Everything a plugin can do is a **service**: a key and a major version.
There are two kinds.

**Loom's own services**, all at version 1:

| Service | |
|---|---|
| `docs` | Read and change documents, permission-checked and exact with money |
| `hooks` | Run on document events |
| `api` | HTTP routes and webhooks |
| `queue`, `scheduler` | Background jobs, cron and daily schedules |
| `settings`, `secrets`, `kv` | Its settings, encrypted secrets, a small key-value store |
| `http` | HTTPS to approved hosts |
| `email`, `notify`, `realtime` | Email, notifications, live messages to the desk |
| `llm`, `ai` | The site's language model; tools for the assistant |
| `ui` | Pages, widgets, slots and field types |
| `log`, `crypto`, `date`, `decimal` | Helpers, usable without asking |

**Services plugins provide** to each other. A plugin lists what it
`provides` in its manifest and implements it in `setup` with
`ctx.provide(key, implementation)`. Another plugin `requires` the key (or
lists it as `optional`), asks for `service:<key>` permission, and calls it
with `ctx.use(key)`. Every call runs in the providing plugin's runtime,
with the provider's own permissions; `ctx.caller` tells it who called.

Some keys are **well-known interfaces** the core defines, which any plugin
may implement:
- `llm.provider.<name>`: the model behind `ctx.llm` (the first-party
  [`anthropic`](https://github.com/kalaivanan241/Loom-harness/tree/main/plugins/anthropic),
  [`openrouter`](https://github.com/kalaivanan241/Loom-harness/tree/main/plugins/openrouter) and
  [`deepinfra`](https://github.com/kalaivanan241/Loom-harness/tree/main/plugins/deepinfra) plugins);
- `notify.channel.<name>`: a way to reach people (the first-party
  `email-channel` provides `email`);
- `messaging.<name>`: sending messages (the
  [WhatsApp Assistant](https://github.com/kalaivanan241/Loom-harness/tree/main/examples/plugins/whatsapp-assistant)
  provides `messaging.whatsapp`);
- `payment.<name>`.

Versions follow semver. `requires: ["acme.crm@2"]` takes any 2.x provider.
Breaking a service's interface means a new major version.

## Lifecycle

A plugin is **installed** by a changeset, then **enabled** or
**disabled**. An enabled plugin is **active** while everything it requires
is available, and waits otherwise.

- **Activation follows dependencies.**
  - Plugins start in dependency order: a provider before the plugins that
    require it.
  - Disabling a provider first stops every plugin that requires it, and
    they come back with it.
  - Installing a plugin that would create a dependency cycle is refused,
    and the error names the cycle.
  - An `optional` service may come and go: check `ctx.has(key)`, or listen
    with `ctx.on("service:available" | "service:unavailable", …)`.
- **`setup(ctx)` runs once per runtime.** A plugin has several runtimes,
  and a new one may start at any time. So `setup` must register the same
  things every time, and it may only register things and read
  `ctx.plugin` and `ctx.settings`. Changing the settings runs `setup`
  again. It may return a cleanup function, which runs (with no host calls)
  when the runtime stops.
- **Disabling drains.** No new invocations start, running ones finish (up
  to a grace period), every registration is removed, and Loom checks that
  nothing was left behind.
  - A System Manager can disable a plugin at once:
    `POST /api/plugins/<name>/disable`.
  - Enabling it again goes through a changeset.
- **The circuit breaker** disables a plugin that keeps failing: 20 errors,
  limit hits or refused calls in 5 minutes. It records why, with the last
  errors, and tells every System Manager. Failures on public routes are
  shown but don't count, since anyone can send those requests; otherwise
  anyone could switch a webhook plugin off with malformed requests.
- **Every server follows the same state.** Each process loads the installed
  plugins from the database and follows changes
  (`NOTIFY loom_plugins_changed`).
- **Developer mode** (`loom plugin dev`) loads a plugin in memory on a
  developer's site and reloads it on every save. Nothing is installed.

## Registrations

What `setup` registers is how a plugin plugs in:

| Registration | Made with | Needs |
|---|---|---|
| Hook | `ctx.hooks.on(doctype, event, handler)` | `doc:read:<DocType>` (and `doc:write` to change the document) |
| Route | `ctx.api.get/post/put/patch/delete(path, handler, options)` | `api:auth:<path>`, or `api:public:<path>` with `auth: "public"` |
| Job | `ctx.queue.handle(name, handler)` | |
| Schedule | `ctx.scheduler.cron/daily/every(…)` | |
| Service | `ctx.provide(key, implementation)` | the key in `provides` |
| Assistant tool | `ctx.ai.tool(name, definition, handler)` | |
| Model tool | `ctx.llm.tool(name, definition, handler)` | |
| Page, widget | `ctx.ui.page(…)`, `ctx.ui.widget(…)` | `ui:page`, `ui:widget` |
| Slot, field type | `ctx.ui.slot(…)`, `ctx.ui.fieldType(…)` | `ui:slot:<slot>`, `ui:fieldtype`, and a System Manager's trust |

Registrations only work during `setup`. Each returns a `Disposable`. Loom
records them all, shows them on the plugin's page, and removes every one
when the plugin stops. A disabled plugin has **zero** registrations.

A plugin's tests must run every hook, route, job and schedule it
registers. The test report lists any that no test ran, and an install
can't be proposed or approved until there are none.

## Permissions

A plugin can only do what its `permissions` list, and an administrator
approves that list when installing it. Permissions are short strings:

| Permission | Allows |
|---|---|
| `doc:read:Customer`, `doc:write:Customer`, `doc:submit:…`, `doc:delete:…` | That action on that DocType. `doc:write` doesn't imply `doc:read`. |
| `doc:read:*` (and the other actions) | Only the plugin's **own** DocTypes, never all of them |
| `api:public:/webhook`, `api:auth:/orders/:id` | Serving that route |
| `http:graph.facebook.com`, `http:*.example.com` | HTTPS to that host (never an IP address or a bare `*`) |
| `secret:<name>` | Reading that secret |
| `email:send`, `notify:<channel>`, `llm:use` | Sending email and notifications; using the model |
| `ui:page`, `ui:widget`, `ui:read:<DocType>`, `ui:slot:<slot>`, `ui:fieldtype` | Desk UI, and what its pages may read |
| `service:<key>` | Calling another plugin's service |

The approval screen shows each permission in plain language ("Read
Customer records"), and on an upgrade, what changed. It flags those that
need a second look:
- wildcards (`doc:…:*`, `http:*.example.com`);
- changes to DocTypes the plugin doesn't own;
- public routes and new secrets;
- pages and widgets.

Code that runs in the desk itself (slots, field types) needs a separate
trust step as well.

### Who a plugin acts as

- **For a person:** a hook on their save, a signed-in route, a service
  call or tool they caused. The plugin can do what it was approved for
  **and** what that person may do. That includes field permission levels
  and row restrictions: a plugin approved to read every Customer, called
  by a clerk who sees only their own customers, sees only those.
- **On its own:** a public route, a job, a schedule, a migration. It acts
  as its service user, `plugin:<name>`, which has exactly what the plugin
  was approved for and nothing else.

Hooks are the exception. Like a DocType's script, a hook receives the
whole document being saved, including fields the person can't read (a
credit-limit check needs the limit even when a clerk saves the order). A
plugin must not echo those back to the person.

A missing permission throws `PermissionDenied`, with the permission it
needed (`doc:read:Customer`). DocTypes Loom protects (User, Role,
DocType, Changeset…) are never written by a plugin, whatever it was
approved for.

## Transactions

A document's hooks run **inside its transaction**: every event except
`after_commit`, after the DocType's own Rhai script.

- A `before_*` or `validate` hook may return the fields it changes (that
  needs `doc:write`).
- A throw blocks the save with its message and rolls **everything** back:
  the document, its child rows, and whatever the hook wrote (documents,
  `kv` values, queued jobs).
- Inside a transaction a plugin can't reach the outside world. These are
  refused with `NotAllowedInTransaction`:
  - `ctx.http`, `ctx.email`, `ctx.notify`, `ctx.realtime` and `ctx.llm`;
  - a delayed job.

  Queue a job instead (it's queued only if the save commits), or use
  `after_commit`.
- `after_commit` runs after a successful commit, as the person who made
  the change. It goes through an outbox row written in the same
  transaction, so it isn't lost if the server stops. Delivery is at least
  once; the event carries an `id` to deduplicate on.
- **Jobs** run as the plugin's service user and are retried when they
  throw. `retries` sets how often, and a `dedupeKey` keeps at most one job
  with that key queued or running.
- **Schedules** fire once per slot however many servers run.

The [reference](reference.md) marks every method that's refused inside a
transaction.

## The sandbox

Plugin code runs in QuickJS, one heap per runtime. There is no Node, no
DOM, no `fetch`, no timers, no file system and no network. Everything
outside goes through `ctx`, and the host checks every call.

| Limit | Default |
|---|---|
| Memory | 64 MB per runtime |
| Stack | 1 MB |
| CPU per invocation (running JavaScript; waiting on the host doesn't count) | 2 s for hooks, routes and service calls; 60 s for jobs and schedules |
| Wall clock per invocation | 5 s inside a document's transaction; 10 s for routes; 300 s for jobs |
| Host calls per invocation | 500 |
| Concurrency | 4 interactive and 2 background runtimes per plugin |
| Quotas (`limits` in plugin.json) | `http_calls_per_minute`, `emails_per_day`, `llm_tokens_per_day` |

A plugin's code runs on two thread pools of its own, so a tight loop never
holds a thread that serves requests. A runtime that hits a limit is thrown
away, because its state may be half-updated. Each runtime runs one
invocation at a time, so module-level variables are never shared between
two requests in flight.

## Talking to the world

All of these are refused inside a transaction.

- **`ctx.http.fetch`.** HTTPS to the hosts in `http:` permissions only,
  on every redirect too.
  - IP addresses, and private or internal addresses (including names that
    resolve to them), are refused.
  - The timeout is 10 s by default and 120 s at most; responses are 5 MB
    at most.
- **`ctx.email.send`.** Sent from the site's address, queued with the
  change and retried.
- **`ctx.notify.send`.** In the desk (`inapp`), or through a
  `notify.channel.<name>` plugin.
- **`ctx.realtime.publish`.** Messages on the plugin's own topics, to desk
  sessions and its pages.
- **`ctx.llm.run`.** The site's model, through an `llm.provider.<name>`
  plugin; the `llm_provider` setting picks one if several are active.
  - The model may call the plugin's `ctx.llm.tool`s, which get the run's
    `scope`. The plugin's code sets the scope and the model can't change
    it, so a tool for "this customer" can't be talked into another
    customer's records.
  - Usage counts towards a daily token quota.
- **`ctx.ai.tool`.** A tool for the desk's assistant and the MCP server,
  run as the person using them.

## In the desk

**Pages** (`/app/p/<namespace>/<route>`) and home-page **widgets** are the
plugin's own HTML, in a sandboxed iframe:
- They have an opaque origin, no access to the desk, no forms or popups,
  and a CSP that blocks every request to another site (`connect-src
  'none'`; images, scripts and fonts only from the plugin's own files).
- Through `@loom/plugin-ui` they read the DocTypes in their
  `ui:read:<DocType>` permissions, as the person using the desk.
- They change data through the plugin's routes, hear its realtime topics,
  and follow the desk's theme.
- A page that loads another document in its frame is closed. If it
  happened in a System Manager's desk, the plugin is disabled; anyone
  else's report is audited and the System Managers are told. The request
  has already left, though, so a page can send what it shows elsewhere
  once. Approving `ui:page` means trusting the plugin with whatever its
  pages may read; the approval screen says so.

**Slots** (in the navbar, form header and sidebar, and list rows) and
**field types** run in the desk itself:
- They load only for a plugin a System Manager has **trusted** on its
  page. Trust is audited, can't come from a changeset, and an upgrade
  clears it.
- They must say how to unmount. They're unmounted when the page changes
  or the plugin is disabled or untrusted.

## When things go wrong

- **A hook that throws** blocks the save, with its message.
- **A route** that throws one of the host's errors and doesn't catch it
  answers for the request: 403 for `PermissionDenied`, 404 for
  `NotFound`, 400 for `ValidationError`, with the host's message. Anything
  else is a 500 with an error id; the details are only in the plugin's
  log.
- **A job that throws** is retried.
- **Plugins** in the desk (`/app/plugins`) shows, for each plugin:
  - its state and last errors;
  - calls and failures over time;
  - CPU, HTTP calls and tokens against its quotas;
  - what it registered, its versions, its audit trail and its log.

| Admin API | |
|---|---|
| `GET /api/plugins` | Installed plugins, their state and why any is disabled |
| `GET /api/plugins/<name>` | One plugin: manifest, quotas, registrations, versions, audit |
| `POST /api/plugins/packages` | Upload a `.loomplugin` (20 MB at most) |
| `POST /api/plugins/<name>/disable` | Disable now: `{ "reason": "…" }` |
| `PUT /api/plugins/<name>/settings` | New settings; `setup` runs again |
| `POST /api/plugins/<name>/trust` | `{ "trusted": true }`: let its slots and field types run in the desk |
| `GET /api/plugins/<name>/log?after=<id>` | The plugin's log |
| `GET /api/plugins/<name>/usage?hours=24` | Usage per minute (up to 6 h) or hour (up to 7 days) |
| `POST /api/plugins/dev/load` | `loom plugin dev`, developer mode only |
