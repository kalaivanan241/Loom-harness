# Plugins

Plugins add behaviour to a Loom site in TypeScript: hooks on documents,
HTTP routes and webhooks, background jobs and schedules, and services
other plugins use. They run in Loom's own sandbox, can do only what an
admin approved, and are installed, upgraded, disabled and removed through
[changesets](changesets.md), so every change is reviewed and can be rolled
back.

This page explains how they work. To write one, see
[Writing a plugin](../guides/writing-a-plugin.md); every method is listed in
the [Plugin API](../guides/plugin-api.md). [Plugin Studio](../guides/plugin-studio.md) builds, tries and
tests one with you in the desk, from a description, and proposes it as a
changeset.

## What a plugin is

A `.loomplugin` package (a tar.gz) holding:

- `plugin.json`: the manifest. Name, version, a short `namespace` that
  prefixes its DocTypes and routes, the services it `requires` or uses
  `optional`ly (`docs@1`, `hooks@1`, `acme.crm@2`…), what it `provides`,
  and its `permissions`. Its JSON Schema is
  `packages/plugin-sdk/manifest.schema.json`.
- `dist/server.js`: one ES module, `export default definePlugin({ setup(ctx) { … } })`.
- `dist/tests.js`: its tests, which the server runs before an install can
  be approved.
- `doctypes/*.json`: its own DocTypes, named `<NAMESPACE> <Name>`.
- `src/`, `tests/`: the source, so anyone can inspect it (and AGPL).
- `CHECKSUMS`: the SHA-256 of every file. The package's own SHA-256 is its
  identity.

## The sandbox

Plugin code runs in QuickJS (`rquickjs`), one heap per runtime. There is
no Node, no DOM, no `fetch`, no timers, no file system and no network:
everything outside goes through `ctx`, and every call is checked by the
host.

| Limit | Default |
|---|---|
| Memory | 64 MB per runtime |
| Stack | 1 MB |
| CPU per invocation (time running JS; waiting on the host doesn't count) | 2 s for hooks, routes and service calls; 60 s for jobs and schedules |
| Wall clock per invocation | 5 s inside a document's transaction; 10 s for routes; 300 s for jobs |
| Host calls per invocation | 500 |
| Concurrency | 4 interactive and 2 background runtimes per plugin |

A plugin's code runs on two thread pools of its own, so a tight loop
never holds a thread that serves requests. A runtime that hits a limit
is thrown away, because its state may be half-updated. Each runtime runs
one invocation at a time, so module-level variables are never shared
between two requests in flight, and nothing a handler leaves running
reaches the next invocation.

`setup(ctx)` runs once per runtime. It may only register things and read
`ctx.plugin` and `ctx.settings`, and it must register the same things
every time.

## Who a plugin acts as

- **For a person** (a hook on their save, a signed-in route, a service
  call they caused): what the plugin was approved for **and** what that
  person may do, field and row level included.
- **On its own** (a public route, a job, a schedule): its service user,
  `plugin:<name>`, which has only what the plugin was approved for.

Missing permissions throw `PermissionDenied`, naming the permission
(`doc:read:Customer`). DocTypes Loom protects (User, Role, Changeset…) are
never written by a plugin, whatever it was approved for.

Permissions are strings such as `doc:read:Customer`, `doc:write:*` (only
the plugin's own DocTypes), `api:public:/webhook`, `secret:token`,
`service:acme.crm`. The approval screen shows each in plain language
("Read Customer records"), flags the risky ones, and on an upgrade shows
what changed.

## Hooks and transactions

`ctx.hooks.on(doctype, event, handler)`, for `before_insert`,
`before_save`, `validate`, `before_submit`, `before_cancel`,
`after_save`, `on_submit`, `on_cancel` and `after_commit`.

- Every event except `after_commit` runs **inside the document's
  transaction**, after the DocType's Rhai script. A `before_*` or
  `validate` hook may return the fields it changes (that needs
  `doc:write`). A throw rolls everything back: the document, its child
  rows and whatever the hook wrote. These hooks can't make outside calls
  (`ctx.http`, a delayed job…): enqueue a job or use `after_commit`.
- `after_commit` runs after a successful commit, as the person who made
  the change, through an outbox row written in the same transaction.
  Delivery is at least once; the event carries an `id` for that.

## Services and dependencies

A plugin `provide`s a service (`acme.crm`, or a well-known interface
such as `llm.provider.<name>`); another `use`s it. Plugins are activated
in dependency order. Disabling a provider stops the plugins that require
it first, and they come back with it. An install that would create a
dependency cycle is refused, naming the cycle. A plugin that uses a
service `optional`ly checks `ctx.has(key)` and can listen for
`service:available` / `service:unavailable`.

## Talking to the world

None of these work inside a document's transaction; use a job or
`after_commit`.

- `ctx.http.fetch`: HTTPS to the domains in `http:<domain>` permissions
  only, on every redirect too; IP addresses, private and internal
  addresses (and names that resolve to them) are refused. A per-minute
  quota.
- `ctx.email.send`: from the site's address, through the SMTP server in
  `site_config.json`, queued with the change and retried. A daily quota.
- `ctx.notify.send`: in the desk (`inapp`), or through a channel a
  plugin provides as `notify.channel.<name>` (the first-party
  `email-channel` provides `email`).
- `ctx.realtime.publish`: messages on the plugin's own topic, to desk
  sessions and its pages.
- `ctx.llm.run`: the site's language model, through the plugin that
  provides `llm.provider.<name>` (the first-party `anthropic`; the
  `llm_provider` site setting picks one when several are active). The
  model may call the plugin's `ctx.llm.tool`s, which get the run's
  `scope`; the model can't change it, so a tool for "this customer"
  can't be talked into another's records. A daily token quota.
- `ctx.ai.tool`: a tool for the in-app assistant and the MCP server, run
  as the person using them.

## In the desk

A plugin's **pages** (`/app/p/<namespace>/<route>`) and home-page
**widgets** are its own HTML in a sandboxed iframe: an opaque origin, no
network of its own, no access to the desk, no forms or popups. Through
`@loom/plugin-ui` it reads the DocTypes in its `ui:read:<DocType>`
permissions as the person using the desk (within the plugin's grant),
changes data through the plugin's own routes, hears its realtime topics,
and follows the desk's theme. A page that loads another document in its
frame is closed and its plugin disabled. Their files are public and served
with a strict CSP, from the site or a separate `plugin_ui_origin`.

**Slots** (in the navbar, form header and sidebar, list rows) and **field
types** (a field's `widget`) run in the desk itself, so they load only
for a plugin a System Manager has trusted on its page. Trust is audited,
can't come from a changeset, and an upgrade clears it. They must say how
to unmount, and are unmounted when the page changes or the plugin is
disabled or untrusted; a field then uses its own control.

## Installing, upgrading and removing

All through changesets: `InstallPlugin`, `UpgradePlugin`,
`SetPluginState` and `UninstallPlugin`. The review shows the permissions,
the dependencies and the plugin's DocTypes as an ordinary schema diff.
*Run tests* runs the plugin's tests on the server, in a temporary schema
(the test report inside a package is never trusted), and the changeset
can't be approved until they pass. Rolling back an upgrade returns to the
previous version and its schema, running the down steps of the data
migrations (`migrations/<version>.ts`) the upgrade ran.

A package may be signed (`loom plugin pack --sign`): the review says who
signed it if the site trusts that key (`plugin_publishers` in
`site_config.json`), or that it is unsigned; a package whose signature
doesn't match its files can't be uploaded.

Every process loads the installed plugins from the database and follows
changes (`NOTIFY loom_plugins_changed`). Disabling a plugin stops new
invocations, waits for running ones, removes everything it registered,
and checks nothing was left behind.

Field names starting with an installed plugin's `<namespace>_` are kept
for that plugin; other DocTypes can't use them.

## When things go wrong

- A hook's throw blocks the save with its message; a route's error is a
  500 with an error id, the details only in the log.
- The **circuit breaker** disables a plugin that keeps failing (20 errors,
  limit hits or denied calls in 5 minutes), records why with its last
  errors, and tells every System Manager.
- A System Manager can disable a plugin at once:
  `POST /api/plugins/<name>/disable`. Re-enabling is a changeset.
- **Plugins** in the desk (`/app/plugins`) shows each plugin's state, last
  errors, calls and failures over time, CPU, HTTP calls, tokens, quotas,
  what it registered, its history and its log.

## Admin API

| Endpoint | |
|---|---|
| `GET /api/plugins` | Installed plugins, their state and why any is disabled |
| `POST /api/plugins/packages` | Upload a `.loomplugin` (20 MB at most) |
| `POST /api/plugins/<name>/disable` | Disable now, `{ "reason": "…" }` |
| `PUT /api/plugins/<name>/settings` | New settings; `setup` runs again |
| `GET /api/plugins/<name>/log?after=<id>` | The plugin's log |
| `GET /api/plugins/<name>` | One plugin: manifest, quotas, registrations, versions, audit |
| `GET /api/plugins/<name>/usage?hours=24` | Usage per minute (up to 6 h) or hour (up to 7 days) |
| `POST /api/plugins/<name>/trust` | `{ "trusted": true }`: let its slots and field types run in the desk |
| `POST /api/plugins/dev/load` | `loom plugin dev`, developer mode only |
