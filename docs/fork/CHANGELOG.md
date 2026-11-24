# Fork changelog

All changes on top of upstream Loom (`08d59c2`, AGPL-3.0, by Shridar
Patil). Newest phase first.

## Naming guardrails, and better instructions for the builders

Apps built with an open model kept failing their tests at the first save:
"uses series naming but has no autoname pattern", tests guessing record
ids, scripts reading empty fields.

- **Naming is checked where definitions come in** (`naming::validate_naming`):
  a changeset proposal, a plugin package, the DocType builder, and now a
  Plugin Studio build (with the TypeScript errors, under Problems). A
  series needs a pattern with a counter, an expression its expression,
  naming by a field that field. The App builder gets the message and
  proposes again. DocTypes already on a site still load.
- **`PREFIX-.#####` works** (Frappe's way of writing a counter, which
  models write): it gives `PREFIX-00001`, not `PREFIX-.00001`. Series
  patterns also expand `.YYYY.`, `.MM.` and the like.
- **App builder prompt v2:** a series needs a pattern; empty fields are
  `()` in scripts; `fetch_from` to copy a linked value; tests give setup
  records explicit ids and use dates that stay valid.
- **Plugin Studio prompt studio-v2:** what each naming rule needs; use the
  typed `ctx.docs` instead of casting to `any`; `orderBy` is `"field desc"`;
  Check fields read back as booleans.
- Tests: naming unit tests; `naming_that_cant_make_names_is_refused_and_frappe_style_series_work`;
  `builds_report_doctype_problems`.

## Fix: Plugin Studio builds in Docker, and long build reports

- **The Docker image can build plugins.** Plugin Studio's builds need
  Node and `packages/plugin-builder` with its dependencies; the image had
  neither ("can't find Loom's packages/"). A `plugin-builder` stage
  installs them (`npm ci`) on the runtime's Debian, and the image carries
  Node 22 and `packages/` with `LOOM_PACKAGES_DIR=/opt/loom/packages`.
- **Long build reports arrived cut short.** The builder wrote its JSON
  report and exited at once; through a pipe only the first 8 KB got out,
  so a build with many type errors came back as "the builder stopped:"
  with nothing else. It now exits once the report is written.
- Docs: running Studio's builds in a container (`plugin_build.sandbox`).

## List views: table, board, gallery, timeline

- **Views of a DocType's list**, as tabs above it (*All*, shared views,
  your own) with **＋** to make one:
  - **Table**: columns, filters and sort (what saved views were).
  - **Board**: a column per value of a Select, Link, Check or Data field
    (or *Created by*), cards with chosen fields. Drag a card (or **⋯ →
    Move to**) to change the field; refused changes put the card back.
    People columns show initials.
  - **Gallery**: cards with an Attach Image picture (initials when there's
    none), chosen fields, three sizes.
  - **Timeline**: bars from a start to an end date, Week/Month/Quarter,
    *Today*, lanes by a field, colours by a Select field.
- **Shared and personal**: shared views belong to the DocType and everyone
  who can read it sees them; System Managers make and change them.
  Personal views are their owner's; *Duplicate as my own* copies a shared
  one. One default per scope; a person's own wins.
- Changing a view's filters, sort or columns offers *Save to "…"* (or
  *Save as my view* on a shared view you can't change). Filters no longer
  drop the open view.
- Sensible defaults: a board by the first Select field; a timeline's start
  and end from field names (start/from… and end/due…); cards without the
  title field.
- Server: `__list_view` and `/api/list-views/:doctype` (list, create,
  update, delete), each view checked against the DocType. Personal views
  kept in user settings (`list_view:<doctype>`) move over once.
- Docs: `docs/guides/list-views.md`. Tests: `list_views.rs` (shared and
  personal, permissions, validation, defaults, the move) and
  `list-views.spec.ts` (board by menu and drag, gallery, timeline, another
  person, edit and delete); the saved-views test in `parity-list.spec.ts`
  uses the new bar.

## Fix: revised scripts no longer block approval

- When the assistant proposed a DocType's script again, the changeset
  kept every version, and *Run tests* ran all their tests against the
  final script. Tests written for an earlier version failed, so the
  changeset could not be approved.
  - *Run tests* now runs only the tests of each DocType's last script,
    the one that is applied. Changesets drafted before this fix pass once
    their tests are run again.
  - Proposing a script for a DocType replaces the earlier one in the
    draft, tests and all, so the diff and *Edit* show one.
  - Test: `only_the_latest_script_of_a_doctype_is_tested`.

## App builder history

- **A full App builder page**, `/app/builder/{-$session}` (Ctrl K *App
  builder*, or the panel's expand button): every conversation beside the
  open one, with who started it, when, its changesets, steps and cost. On
  a phone, one or the other.
- **History in the panel**: a *Conversations* view with search (titles
  and everything said), sections by when each was last active, the status
  of each one's last changeset, and *Everyone* for System Managers. Rename
  and archive from a ⋯ menu; archived ones are listed apart and restored
  from there. There is no delete: conversations are the record of what was
  built.
- **Turns**: each request with its reply. Steps fold into one line once
  the reply is done. Every changeset shows where it was proposed, with its
  status now, opening into the review card; the one awaiting a decision is
  open. Day separators and times.
- **Sessions**: named from the first message; one message at a time (409
  while working; a mark older than 30 minutes expires); the work goes on
  with the panel closed and the desk follows it; the error that stopped a
  message is kept and shown. Only the owner writes in a conversation;
  System Managers can read anyone's.
- Server: `__ai_session` gains `archived`, `working_since`, `last_error`
  and an index on (user, modified); `GET /api/assistant/sessions` takes
  `q`, `archived` and `scope=all` and returns each conversation's
  changesets, preview and state; `GET …/:id` adds the row and message
  times; `PATCH …/:id` renames and archives. Plugin Studio's agent
  conversations stay out of the list.
- Tests: `assistant_history.rs` (naming, listing with changesets, search,
  rename, archive, Studio excluded; own vs everyone's; one at a time,
  expiry, last error; titles), `turns.test.ts`, and the history half of
  `assistant.spec.ts` in Chromium.

## Draft a changeset again

- **Draft again** on a rolled-back or rejected changeset (its card in the
  assistant panel and `/app/Changeset/<name>`; `POST
  /api/changeset/:name/draft-again`; `changeset::draft_again`). Those
  states stay final; the new draft has the same operations, title and
  assistant session, validated against the site as it is now, and goes
  through tests, approval and apply as usual. Before, a rolled-back
  changeset showed no actions at all and its changes had to be proposed
  again from scratch.
- Tests: `a_rolled_back_or_rejected_changeset_can_be_drafted_again`
  (refused while Draft or Applied; rolled back, drafted again, applied
  again; rejected) and `changeset-again.spec.ts` in Chromium.

## The assistant on a provider plugin

- **The desk assistant and Plugin Studio's agent can use the site's LLM
  provider plugin** (DeepInfra, OpenRouter, any `llm.provider.<name>`),
  the one `ctx.llm` uses. With no `assistant.provider`, Anthropic is used
  when it has a key and a model and the plugin otherwise;
  `"provider": "plugin"` always uses it, and `assistant.model` then picks
  the plugin's model.
  - The plugin runs as its service user, with its own limits (180 s a
    call). Reasoning blocks it returns are dropped.
  - Whether the assistant is on is checked live: installing or disabling
    a provider turns it on or off without a restart, and the desk reloads
    the panel's status when plugins change.
  - `loom_plugin::llm::SiteModel` calls the provider from the host;
    `LlmProvider::ready` reports why a model can't answer now.
  - Tests: `assistant_plugin_model.rs` (off with no provider, on once one
    is installed, tool calls through the assistant's loop, model
    override, Anthropic first when set up).
- **`loom serve` says why plugin secrets are off.** It creates the site's
  `encryption_key` in `site_config.json`, but when it found no site (no
  `sites/` folder above where it started, or several sites and no
  `--site`) or couldn't read the file, it went on silently. It now logs
  why and how to fix it, and the desk's error when saving a secret no
  longer tells you to start a server that is already running.
- **`docker-compose.yml` needs `LOOM_ENCRYPTION_KEY`** (from `.env`). Its
  container has no `site_config.json`, so it never had a key and plugin
  secrets couldn't be saved; Compose now says what to add.

## Shopify plugin

- **`plugins/shopify`**, a first-party plugin, built into Loom and
  installed from **Plugins → Available**. It brings a Shopify store's
  orders (with items and shipments), and each variant's stock at one
  location, into Loom through the Admin GraphQL API (2026-10).
  - **Sync.** Orders that changed sync every 10 minutes, all stock every
    hour, once someone clicked Sync now. Signed webhooks (base64
    HMAC-SHA256, repeats ignored by webhook ID) queue a sync of what
    changed at once.
  - **Actions.** A **Shopify** page (Orders, Inventory, Store) ships
    orders with tracking (one fulfilment per location), updates or
    cancels tracking, marks paid, closes, reopens, cancels (restock,
    refund, notify) and edits notes and tags. It also adjusts or sets
    stock, with Shopify's compare-and-swap and an idempotency key, trying
    once more if a sale changed the quantity meanwhile.
  - **Access.** Only Shopify Managers and System Managers can read the
    records, so nobody else reaches Shopify. It authenticates with a
    custom app's token or a Dev Dashboard app's client credentials (a
    token a day, never stored).
  - **More.** Low stock alerts to the Shopify Manager role, and three
    assistant tools.
  - **Tests.** 27 plugin tests with Shopify mocked, and
    `shopify.spec.ts` in Chromium.
- **`t.settings({...})`** in plugin tests saves the plugin's settings:
  setup runs again with them, as in the desk. Coverage counts every
  instance a test run had.
- **Packages are checked like an install.** Reading a package now runs
  the same DocType checks installing it does, so `loom plugin pack`,
  upload and the tests refuse a reserved field name (Shopify's first
  draft had a field called `order`) instead of the install failing
  later.

## Installing plugins from the desk

- **Built in.** The first-party plugins (Anthropic, OpenRouter, DeepInfra,
  Email notifications) are packed into the binary
  (`crates/loom_plugin/catalog/`). `example_plugins.rs` fails when a
  package there is out of date with its plugin's source, and
  `LOOM_UPDATE_CATALOG=1` repacks it.
- **Plugins → Available** lists them with Install or Upgrade. **Upload
  package** takes any `.loomplugin`. Both show the permissions and DocTypes
  first, then draft the changeset that installs the package, the same one
  `loom plugin install` drafts (now one function for both). Asking twice
  returns the changeset already waiting.
- **Plugin page.** A settings form built from the plugin's settings
  DocType, and its secrets: set, replace or clear, never read back, and
  audited without the value.
- API: `GET /api/plugins/catalog`, `POST /api/plugins/catalog/:name/install`,
  `POST /api/plugins/packages/:sha256/install`, `PUT`/`DELETE
  /api/plugins/:name/secrets/:secret`; the plugin's page also returns
  `settings_fields` and `secrets`. All for System Managers only.
- Tests: `plugin_admin.rs` (catalog, install, approve, secrets, upload)
  and `plugin-catalog.spec.ts` in Chromium.

## OpenRouter and DeepInfra providers

Two first-party plugins serve `ctx.llm` with other models:
`plugins/openrouter` (`llm.provider.openrouter`, any model on OpenRouter)
and `plugins/deepinfra` (`llm.provider.deepinfra`, open models on
DeepInfra). Both call an OpenAI-compatible chat completions API: tool uses
become `tool_calls`, tool results `tool` messages, and OpenRouter's
`reasoning_details` go back to the model with its answer. The model is a
setting and the API key a secret; the site setting `llm_provider` picks
between active providers. They share `src/chat.ts`, and
`example_plugins.rs` builds and tests both and checks the two copies match.
The assistant and Plugin Studio still use the built-in Anthropic client.

## Plugins P4 — benchmarks

`crates/loom_tests/benches/plugins.rs`, with results in
`docs/fork/BENCHMARKS.md`:
- cold and warm start: about 5 ms from enabling a plugin to its first
  request answered, and 0.13 ms for a request to a running plugin;
- hook overhead on a save: below the noise, under 1 ms;
- route throughput, next to the core API.

It found that every `ctx.docs`/`ctx.kv` read outside a document's
transaction opened a transaction of its own: two extra round trips. Reads
now use a pooled connection, so a document read through a plugin route
went from 1.9× to 1.7× the core API's time, and from 1,129 to 1,415 reads
a second with 4 in flight.

## Plugins P4 — security review

`docs/fork/PLUGIN_SECURITY.md` reviews the plugin system and Studio on
sandbox escapes and exhaustion, permission bypasses through services,
SSRF, secret leaks, the iframe bridge, the supply chain, prompt injection
and cross-site isolation. Probes and regression tests are in
`plugin_security_review.rs` and the affected suites. Fixed:

- **High: Studio's builds could read the server's files** (a config's
  keys, through an absolute or `../` import, or Tailwind's
  `@plugin`/`@config`). Every file a build loads must be in the plugin,
  the UI kit or the allowlist; page scripts must be in `ui/`; stylesheets
  can't run code or import from outside.
- **High: anyone could disable a plugin through its public routes**, by
  making them fail until the circuit breaker tripped. Failures of
  invocations a request from anyone started (and calls they make) are
  shown but don't trip it.
- **Medium-high: any signed-in person could disable any plugin with a
  page** (the navigation report). Only a System Manager's report disables
  it; others are audited and the System Managers told.
- **Medium:** every new outbound host is flagged in the review; log lines
  are capped (8 KB, fields 16 KB).
- **Low:** 6to4, Teredo and local-use NAT64 addresses are refused; the
  unused "multi-tenant" site middleware is removed; the docs say hooks see
  the whole document.

## Plugins P4 — plugin documentation

`docs/plugins/` brings the plugin docs together (they were in
`concepts/plugins.md` and `guides/`):

- **How plugins work:** services, lifecycle, registrations, permissions and
  transactions.
- **Tutorial:** payment reminders, step by step. Its plugin is
  `examples/plugins/payment-reminders`. CI builds and tests it, and checks
  that every code block in the tutorial is in its files.
- **Writing plugins:** the how-to guide.
- **SDK reference:** still generated from the host's API table, now with
  the SDK's types, `@loom/plugin-test` and `@loom/plugin-ui`.
- **Plugin Studio:** the builder's tools, the rules the runtime enforces,
  asking well, and replaying sessions.
- **Security model.**
- **Migrations and versioning:** versions, upgrades, the changes that need a
  migration, writing one, rollback.

## Plugins P4 — the reference plugin

- **WhatsApp Assistant** (`examples/plugins/whatsapp-assistant`), built
  through Plugin Studio from the brief's prompt. The recorded session is
  `crates/loom_tests/fixtures/studio_whatsapp_transcript.json`, from
  `scripts/studio-whatsapp-transcript.py`; `studio_whatsapp.rs` checks it
  writes exactly the example's files, recovers from a build error, tests,
  proposes, installs and disables cleanly.
  - Meta's webhook is verified, and the HMAC is checked over the raw body.
  - Messages are stored idempotently and processed in a queue job.
  - Conversations are linked to customers by phone number, with the
    24-hour window and bot/human/closed modes.
  - The assistant's tools are scoped to the conversation's customer, under
    reply and token limits.
  - There's an Inbox page with live updates, a customer-form sidebar for
    trusted installs, and the `messaging.whatsapp@1` service.
  - Its tests cover signatures, duplicates, the window, handover and a
    prompt-injection attempt; `whatsapp.spec.ts` covers the Inbox and the
    sidebar in Chromium.
- **`examples/shop`**: customers, items, sales orders and invoices, the site
  the assistant answers about. The e2e site installs it.
- The first-party `plugins/anthropic` and `plugins/email-channel` are now
  built and tested in CI (`example_plugins.rs`).
- Plugin SDK and harness:
  - `t.mockLlm` and `t.llmRequests` script the model in plugin tests, and
    `t.hmacSha256` signs test webhooks.
  - Settings are typed from the plugin's settings DocType.
  - `NewDoc` and the new `DocChanges` take child rows without the system
    fields.
  - A route that lets a host `PermissionDenied`, `NotFound` or
    `ValidationError` through answers 403, 404 or 400 instead of 500.

## Creating users and roles in the desk

- Creating a User in the desk failed ("DocType 'User' requires a name to
  be provided"): User and Role used `prompt` naming, and the desk never
  asked for a name. Users are now named by their email (what sign-in
  looks up) and roles by `role_name`.
- Any other DocType with `prompt` naming gets a required name field on
  its new-document form.

## The Vue desk removed

- Every item in `FRONTEND_PARITY.md` now has a test (`e2e/parity-shell`,
  `parity-list`, `parity-form`, `parity-tools`, alongside the existing
  specs), and `frontend-vue/` is deleted. It's in the git history before
  this change.
- Fixed on the way: a list's total ignored the search; a new document with
  an empty JSON field couldn't be saved, and form-level validation errors
  were never shown; another session's save threw away unsaved edits (the
  form now keeps them and offers Reload); the row editor's labels pointed
  at the grid cell; Save showed without write permission; Customize Form
  compared with the customized meta and its Reset dropped role-permission
  overrides; the Role Permission Manager missed roles held by users on the
  User DocType. `/api/aggregate` takes `search`; `/api/customize` returns
  the app's own field values (`app_fields`).

## Workflow actions in the desk

- Under an active workflow, the form's **Actions** menu replaces Submit and
  Cancel, and the workflow state is a badge in the header. The server lists
  the actions the user can take (`GET /api/resource/:doctype/:name/workflow`),
  and the desk only displays them.
- Transition rules are now enforced everywhere: the role, the transition's
  `condition` (a Rhai expression over `doc` and `user`, no longer ignored),
  and the new `allow_self_approval: false`, under which the creator can't
  take the transition. One check (`Workflow::check`) serves listing,
  `POST …/workflow`, `ctx.docs.applyWorkflowAction`, and plain Submit and
  Cancel through a workflow.
- Actions that submit or cancel ask for confirmation. Every action takes an
  optional comment (`{ "action", "comment" }`, and
  `applyWorkflowAction(doctype, name, action, { comment })` for plugins).
  Each one is recorded in the timeline, submits and cancels included.

## Plugins P3.1 — after the P3 review

- Upgrades apply only as their data review said. The review states what
  an upgrade does to the site's data. Applying checks it again inside its
  transaction, with SHARE locks on the tables it counts, and refuses if
  it differs. A changeset that no longer resolves at apply says so.
- `loom plugin build` warns of DocType changes a site with data would need
  a migration for, compared with the last package in the folder. Studio's
  builds and its `check_upgrade` tool give the same, with the real site's
  row counts (counts only).
- Fields only actions change can't be written (see `SECURITY.md`):
  creating documents no longer skips integrity rules for Administrator;
  `docstatus` in any form; `workflow_state` under a workflow, with a new
  `POST /api/resource/:doctype/:name/workflow`; `amended_from`; child rows'
  `docstatus`. Plugin state and trust are proven out of reach.
- Supply chain in CI: cargo-deny (licenses, advisories, bans, sources) and
  npm audit. 36 advisories in the locked dependencies were cleared;
  `loom get-app` extracts downloaded zips safely.

## Plugins P3 — Plugin Studio

Build a plugin from a description, in a sandbox, prove it works, and
propose it as a changeset. Tag `p3-done`.

### Sessions and the sandbox
- A session is a Postgres schema with the site's DocTypes, its own
  registry, plugin host, queue and test clock. It holds generated sample
  rows, or (only if its owner allows it) an anonymised copy of the site's
  newest rows. Every secret a plugin asks for gets a fake value. HTTP is
  answered by mocks unless a person approves a host for the session.
- Three open sessions per site; closed after 24 hours idle (swept at
  start and every ten minutes); the schema is dropped however a session
  ends. Everything is audited in `__studio_event`.
- The workspace (`__studio_file`) is limited to the plugin's own folders,
  256 KB a file and 300 files. A session on an installed plugin starts
  from its sources.

### Building and trying
- Server-side builds in the build sandbox (Q3): `prlimit` and
  `unshare -rn` (no network), or Docker, with a wall clock. Errors come
  back structured, and builds type-check against the site's DocTypes.
- Load in memory, the inspector (host calls with each permission check,
  the service graph, registrations, logs, usage, HTTP, test report), and
  simulators (document events, saves, routes, jobs, the clock).
- `run_code`: a snippet run as the loaded plugin, with its permissions
  and no others (P3.2).

### The agent
- The assistant loop with Studio's tools only (files, DocTypes, the SDK
  reference, examples, build, load, tests, inspect, simulate, run_code,
  propose). Results are scrubbed of fake secrets (P3.3), and sandbox
  data comes under `untrusted_*` keys.
- Budgets per message and per session (builds, tool calls, tokens,
  cost), configurable under `plugin_studio`.
- `propose_changeset` builds and tests again and refuses unless every
  registration is covered. It runs a week's dry run within a time budget
  (whose report says how much of the week it covered) and drafts the
  install or upgrade changeset. The test report and dry run are kept
  beside the changeset and shown on its page.

### The workbench (`/app/studio`)
- Lazy-loaded Monaco, typed against the SDK and the site, with
  plugin.json checked against its schema, build errors as markers and a
  diff against the installed version. Then Problems, the inspector, the
  simulators, the agent's chat, and the sandbox's data and approved
  hosts.
- monaco-editor's DOMPurify is lifted to 3.5 by an npm override (see
  `SECURITY.md`).

### Platform fixes found on the way
- Changesets change only through their actions. The generic document
  API could forge `tests_passed` and `status`, and with them approval.
- The scheduler stopped at start when the site's apps scheduled nothing,
  so plugin schedules never ran.
- Upgrades that existing data needs moved for require a migration, for
  every upgrade (see `PLUGIN_PLAN.md`).
- Plugin install and upgrade changesets show Run tests and their test
  results in the desk.
- The scheduler clears old slots hourly, so an idle simulated minute is
  free.

### Acceptance tests
- P3.1 and P3.4: `studio_transcript.rs` (the overdue-invoices prompt
  replayed through the API: built, repaired, tested, proposed, approved,
  installed, its schedule run, disabled) and `e2e/studio-agent.spec.ts`
  (the same in Chromium with the real scheduler).
- P3.2: `studio_run_code.rs`. P3.3: `studio_agent.rs`.
- Also `studio_sessions.rs`, `studio_lifecycle.rs`, `studio_workspace.rs`,
  `studio_inspect.rs`, `studio_propose.rs`, `studio_dry_run.rs`,
  `changeset_approval_gate.rs`, `plugin_upgrade_rules.rs`,
  `plugin_schedule_no_apps.rs` and `e2e/studio.spec.ts`.

## Plugins P2.1 — follow-ups before P3

- `ctx.docs.applyWorkflowAction(doctype, name, action)` and the core
  `controller::apply_workflow_action`: any workflow transition, submitting
  or cancelling when the next state says so (`workflow_actions.rs`).
- The circuit breaker also emails System Managers, through the core's
  email queue rather than a notify channel.
- An install or upgrade providing a key another plugin provides is
  refused at review, naming both (choosing between providers: P4).
- Pages and widgets: `ui:read:<DocType>` names what they may read, and the
  bridge serves reads of those only (writes go through the plugin's
  routes); the iframe and the CSP's sandbox are `allow-scripts` only; a
  second document loading in a frame closes it and disables the plugin,
  audited (`ui_navigated`); the approval says a page "can send any data
  it shows to other websites".
- Trusted modules must return how to unmount; the desk unmounts them on
  page change and when the plugin is disabled or untrusted (a realtime
  `plugins_changed` event), with a leak test; a field with a plugin widget
  falls back to its own control meanwhile.
- `loom plugin new --template ui`: React and shadcn components on the
  desk's theme variables, the base for Studio's generated pages. The
  builder supplies the UI kit (pinned) and compiles Tailwind.
- The test-database cleanup accepts only its own exact name shape, shown
  by a unit test and a test with real decoy databases.
- `docs/fork/PLAN_REVIEW_CHECKLIST.md` maps the plan review's changes and
  answers to commits.

## Plugins P2 — integration services, packaging, desk UI

What plugins can reach beyond their own data, how packages are trusted
and upgraded, and plugins in the desk. Design: `PLUGIN_PLAN.md` §5;
docs: `concepts/plugins.md`, `guides/writing-a-plugin.md`,
`guides/plugin-api.md`, `SECURITY.md`.

### Services
- `http@1`: HTTPS to approved domains only (checked on every redirect),
  no IP literals, and a resolver that refuses names resolving to private
  or internal addresses; 10 s (up to 120 s) timeout, 5 MB responses,
  `http_calls_per_minute` quota (300).
- `email@1`: Loom sends email now. `__email_queue` and an
  `email:deliver` job in the same transaction; SMTP through `lettre`
  (`email` in `site_config.json`), retried after 1, 2, 4 and 8 minutes.
  From the site's address only; 50 addresses, 1 MB, `emails_per_day`
  (500).
- `notify@1`: channels are services. `inapp` is core (the desk's
  notifications, with a bell and toasts); others are plugins providing
  `notify.channel.<name>`, called once per person.
- `realtime@1`: messages on `plugin:<namespace>:<topic>` through
  `NOTIFY loom_realtime` (big ones by reference), to sockets that
  `listen`, optionally to named users only.
- `llm@1`: `ctx.llm.run` through the plugin providing
  `llm.provider.<name>` (the `llm_provider` site setting chooses);
  `ctx.llm.tool`s get a plugin-set `scope` the model can't change;
  `llm_tokens_per_day` quota (200,000).
- `ai.tool`: plugin tools in the in-app assistant and the MCP server (it
  runs the plugins and sends `tools/list_changed`), as the person using
  them; validated against their schema.
- Per-plugin usage per minute (`__plugin_usage`: calls, errors, CPU,
  host calls, HTTP calls, tokens, peak memory).

### Packages
- Data migrations (`migrations/<version>.ts`, `up` / `down`) run inside
  the upgrade's changeset; rolling it back runs the downs first, and an
  uninstall that deletes data runs them too.
- ed25519 signatures over `CHECKSUMS` (`ed25519-dalek`, BSD-3-Clause):
  `loom plugin keygen`, `loom plugin pack --sign`; the review shows the
  publisher (`plugin_publishers` in `site_config.json`), an untrusted key
  or "unsigned"; a signature that doesn't match is refused at upload.

### Desk
- Plugins (`/app/plugins`): state, last errors, usage charts (6 hours to
  7 days, with a table view), quota meters, registrations, history, log,
  and Disable now. Chart colours are theme tokens checked for colour-blind
  separation and contrast in both themes.
- Pages and widgets (`ui@1`): the plugin's HTML in a sandboxed iframe
  with an opaque origin and a strict CSP (`/api/plugin-ui/...`, CORS `*`,
  optional `plugin_ui_origin`); `@loom/plugin-ui` connects over a
  `MessageChannel` handed over once; data calls run on the server as the
  person within the plugin's grant (`/api/plugins/:name/bridge`); the
  desk's theme variables follow.
- Trusted slots (`navbar.right`, `form.header.actions`, `form.sidebar`,
  `list.row.actions`) and field types (`DocFieldMeta.widget`): ES modules
  with `mount(element, props)`, loaded only for plugins a System Manager
  trusts (audited, never by changeset, cleared by an upgrade).

### First-party plugins (`plugins/`)
- `anthropic`: `llm.provider.anthropic` over the Messages API
  (`claude-opus-5-5` at medium effort by default, server-side fallbacks,
  prompt caching, thinking blocks kept across turns).
- `email-channel`: `notify.channel.email`, plain text and HTML.
- Both are built, tested and packed by `the_templates_tests_pass`.

### Tooling
- The builder bundles `ui/` for the browser (pages' module scripts and
  top-level modules, type-checked against the DOM) and refuses inline and
  remote scripts; `@loom/plugin-test` gains `mockHttp`, `httpRequests`,
  `callTool`, `callService`, `emails` and `notifications`.
- Test databases are named with their creation time and dropped after an
  hour (leftovers had filled PostgreSQL's shared memory);
  `frontend/e2e/run-local.sh` takes `PORT` and builds into its own site.

### Acceptance tests
1. HTTP refuses unlisted domains, private IPs and names resolving to
   them: `plugin_http.rs`.
2. Upgrade 1.0.0 → 1.1.0 adds a field with a data migration; rollback
   restores 1.0.0 and its schema with no data lost: `plugin_changesets.rs`.
3. A plugin's `ai.tool` appears in the assistant and MCP and goes when it
   is disabled: `loom_mcp/tests/plugin_tools.rs`.
4. An iframe page renders in the site's theme, reads data through the
   bridge within its permissions and is refused other data:
   `frontend/e2e/plugin-ui.spec.ts` (Chromium), `plugin_ui.rs`.
5. A `ctx.llm` tool scoped to the current customer can't return
   another's records, whatever the message says: `plugin_llm.rs`.

## Plugins P1 — runtime, registry, lifecycle, core services

TypeScript plugins on QuickJS. Design and decisions: `PLUGIN_PLAN.md`;
docs: `concepts/plugins.md`, `guides/writing-a-plugin.md`,
`guides/plugin-api.md`.

### Runtime (`crates/loom_plugin`)
- `rquickjs` 0.14 (MIT): one heap per runtime, pooled per plugin
  version (4 interactive, 2 background), one invocation per runtime.
  Memory, stack, CPU (time running JS only), wall-clock and host-call
  limits; a runtime that hits one is discarded. Plugin JS runs on two
  executors of its own, never on request threads. Replicas load
  host-compiled bytecode. A runtime settles after each invocation, so
  nothing a handler leaves running reaches the next one.
- The v1 API table (`api.rs`) is the source of truth: the host refuses
  what isn't in it, and the SDK's types and the API reference are
  generated from it (golden tests).
- Workspace `rust-version` is 1.87 (rquickjs's minimum).

### Registry and lifecycle
- `plugin.json` with a generated JSON Schema; typed permission strings
  with plain-language descriptions; DocTypes named `<NAMESPACE> <Name>`;
  `<namespace>_` field names reserved.
- Synchronous registrations from `setup` (hooks, routes, jobs,
  schedules, services, `ctx.on`, cleanup), tracked in per-kind tables and
  `__plugin_registration`; disabling disposes them in reverse and fails
  loudly (in debug builds) if anything is left.
- Dependency-ordered activation; disabling a provider stops its
  dependents first and they come back with it; cycles are refused with
  their path; `service:available` / `service:unavailable` events.
- Install, upgrade, enable, disable and uninstall through changesets
  (`InstallPlugin`, `UpgradePlugin`, `SetPluginState`,
  `UninstallPlugin`), with the permission review, flags and the plugin's
  DocTypes in the ordinary diff. Rolling back an upgrade returns to the
  previous version. Every process (`serve`, `worker`) syncs from
  `__plugin`.
- Circuit breaker (20 failures in 5 minutes) disables the plugin, records
  why and notifies System Managers (`__notification`, realtime toast).
  `POST /api/plugins/:name/disable` for incidents; admin API for
  packages, settings and the log.

### Permissions and transactions (`loom_core`)
- `RequestContext.plugin`: a plugin acts with its grant intersected with
  the person's permissions, or alone as its service user; protected
  DocTypes are never written by a plugin; a missing grant is a typed 403
  naming the permission, checked before any lookup.
- `CompositeHookRunner` (now `AppState.hook_runner`): the DocType's Rhai
  script, then plugin hooks, in the document's transaction; a throw rolls
  everything back; outside calls are refused there; `after_commit`
  through a transactional outbox (`__outbox`).
- The script broker moved to `loom_core::host` and is shared; the unused
  WASM placeholder and `wasmtime` dependency are gone.

### Queue and scheduler (`loom_queue`)
- Jobs with `run_at` delays, `dedupe_key`, `owner` and a `cancelled`
  state; `enqueue_in` on a transaction; `queue::defer`.
- Scheduled tasks run exactly once per minute across processes
  (`__scheduler_run`); a `Clock` (`TestClock` in tests); plugin schedules
  as a `TaskSource`; `validate_cron`.
- Workers hand `plugin:<name>/…` jobs to the plugin host.

### Services
`docs`, `hooks`, `api` (`/api/p/<ns>/…` and `/api/public/<ns>/…`),
`queue`, `scheduler`, `settings`, `secrets` (AES-256-GCM under the site's
`encryption_key`, scrubbed from logs and errors), `kv`, `log`, `crypto`,
`date`, `decimal`; calls into other plugins' services with `ctx.use`.

### SDK, builder, CLI, tests
- `packages/plugin-sdk` (types and manifest schema, generated),
  `packages/plugin-builder` (esbuild + tsc; Node modules and
  non-allowlisted packages refused), `packages/plugin-test`,
  `packages/templates` (`hook`, `integration`).
- `loom plugin new | types | build | test | pack | install | dev | secret`.
- Plugin tests run in Loom's runtime against a temporary schema with
  the real host; a changeset that installs or upgrades a plugin can't be
  approved until they pass on the server.

### New dependencies
rquickjs (MIT), semver, hmac, aes-gcm (with aead, ctr, ghash, polyval,
universal-hash, opaque-debug), base64, tar, flate2 (all MIT OR
Apache-2.0); npm: esbuild 0.25.12 (MIT), typescript 5.9.3 (Apache-2.0),
for the builder only.

## Phase 4 — docs, example, benchmarks, security review

### Security (see `SECURITY.md` for the full review)
- Passwords: Argon2id; old salted-SHA-256 hashes still verify and are
  upgraded at the next login.
- Password fields are write-only: never returned by reads or lists, not
  queryable, masked in the activity log. The User form's `new_password` is
  hashed into `password_hash` (it used to be stored in plain text).
- API secrets stored as hashes; new `loom api-key create|list|revoke`.
- `/ws` requires authentication and the site's origin; document events
  only reach users who can read the DocType.
- No permissive CORS (configurable `allowed_origins`); cookie-authenticated
  writes from other origins are refused.
- `/uploads` requires a session; files are served with `nosniff`, a sandbox
  CSP, and as attachments unless they are images, PDF or media. Upload size
  is configurable (`max_upload_mb`, default 25).
- Activity timeline and comments check the document, not just the DocType.
- Sign-in throttling per account, timing-safe failures, "disabled" only
  shown after a correct password; sign-up off unless `allow_signup`.
- `Secure` session cookie over HTTPS; server scripts hidden from
  non-managers in the customization API.

### Performance (see `BENCHMARKS.md`)
- Every DocType table is indexed on `modified`; child tables on
  `(parent, parentfield, idx)`. Existing sites get the indexes at migrate.
- Child rows are written with multi-row `INSERT`s.
- Grouped aggregates group on the column, not on a JSON value.
- At 100k rows the first list page went from 19 to 1 ms; saving a
  document with 500 child rows from 187 to 67 ms.
- `cargo bench -p loom_tests --bench perf` (lists over 100k rows, a
  document with 500 child rows, over the HTTP API as a non-admin user).

### Apps on disk
- `loom export-app <app>` writes an installed app (manifest, workspace,
  dashboard, DocTypes, scripts and their tests) as an installable app.
- Fix: `hooks.toml` dropped every non-string dashboard key, so widget
  filters and aggregates were lost on install.
- `examples/gym`: the gym app built by the assistant and exported; a test
  regenerates it from the recorded transcript and fails if it drifts.

### Docs
- New: `concepts/changesets.md` (lifecycle, operations, tests, API),
  `guides/ai-assistant.md` (configuration, limits, auto-apply, events),
  `guides/mcp.md` (Claude Desktop and Claude Code setup), CLI reference
  for `api-key` and `export-app`; transactions, money and the script API
  and limits were documented in Phase 1 (`concepts/`).

## Phase 3 — AI building layer

- **Changesets** (`loom_core::changeset`, core `Changeset` DocType): typed
  operations (create/update/delete DocType, add/update/remove field,
  permissions, scripts with tests, workspace, dashboard), validation
  against the site with earlier operations applied, diff and SQL preview,
  destructive-change flags, script tests in a rolled-back transaction,
  approve (tests must pass) → apply in one transaction with a snapshot →
  rollback. Core and `protected` DocTypes cannot be changed. Other server
  processes reload on `NOTIFY loom_meta_changed`.
- **Tools** (`loom_core::ai`): 13 tools with JSON Schemas generated from
  their Rust input types (schemars) and structured errors, acting as the
  calling user; only System Managers can propose.
- **Assistant** (`loom_api::assistant`): `LlmProvider` trait with an
  Anthropic Messages API provider (streaming) and a replay provider; agent
  loop with tool-call, token, cost and turn limits from site config;
  versioned system prompt (`crates/loom_api/prompts/`); every session and
  message logged with usage; SSE API; developer-mode auto-apply (needs the
  site setting and developer mode, refuses failing or destructive
  changesets).
- **MCP** (`crates/loom_mcp`, official `rmcp` SDK): `loom-mcp` serves the
  same tools over stdio, authenticated with a per-user API token; reloads
  DocTypes when changesets are applied elsewhere.
- **Desk**: assistant panel (streaming steps, persistent conversations),
  changeset review card and page (diff, SQL, tests, run tests, edit,
  approve, apply with destructive confirmation, open the new app, roll
  back).
- `apply_defaults`: field defaults are applied before hooks on insert.
- Relative date tokens in filters (`@today`, `@month_start`, `@today-30`…)
  so dashboards stay current.

### Tests
- `changeset`, `ai_tools`, `assistant_gym` (the gym prompt end to end over
  HTTP with a replayed model), `mcp_gym` (the same through a real MCP
  client), Playwright `assistant.spec.ts` (the same in the browser).

## Phase 2 — React + shadcn/ui frontend

- New desk in `frontend/`: React 19, Vite, strict TypeScript, Tailwind v4,
  shadcn/ui, TanStack Router (file routes, zod-validated search params),
  TanStack Query (query-key factories, realtime invalidation), TanStack
  Form (`<DocForm>`), TanStack Table + Virtual (`<DocList>`, child grids,
  reports), Zustand (UI state only), Recharts.
- Everything is driven by DocType metadata: a field-control registry with
  one control per FieldType, zod schemas generated from metadata, layout
  from Tab/Section/Column breaks.
- API types for DocType metadata are generated from Rust with `ts-rs`.
- Parity with every Vue page — see [FRONTEND_PARITY.md](FRONTEND_PARITY.md).
  New on top of parity: dark mode, command palette, amend, column picker,
  unsaved-changes guard, Ctrl+S, editable-after-submit fields.
- `depends_on`-style expressions are evaluated by a small safe evaluator
  instead of `new Function` (metadata may come from Customize Form or the
  assistant, so it is treated as data).
- The Vue app moved to `frontend-vue/`; it is kept until parity is
  confirmed, then deleted.

### Backend changes made for the frontend

- `GET /api/aggregate/:doctype` — count or exact sum, optionally grouped,
  with list permissions (dashboards used to fetch 10,000 rows and count
  them in the browser).
- Insert and update responses return child rows as stored.

### API contract changes

- Plugin pages export a `mount(el, { navigate })` function instead of a
  Vue component.
- The login page no longer shows the default credentials.

### Tests

- Vitest: schema generation and the condition evaluator.
- Playwright (11 tests, `frontend/e2e/run-local.sh`): login, create/edit
  with a child table, submit/cancel/amend, list URL state, realtime,
  comments, command palette, DocType builder, dashboard widget, dark mode.

### Known limitations

- The main bundle is ~800 kB minified (Recharts and the shadcn
  primitives); route-level code splitting is on, a manual vendor split is
  not done yet.
- No ESLint configuration (strict TypeScript is the gate).

## Phase 1 — a core safe for financial data

### Security fixes

- **SQL injection through `fields`, filter keys and `order_by`.**
  `GET /api/resource/:doctype?fields=[…]` interpolated field names into SQL
  unescaped; a crafted name returned arbitrary query results (the
  regression test reads the Administrator's password hash on the old code).
  Signup is public, so this needed no invitation. All request- and
  script-supplied identifiers are now checked against the DocType's columns,
  and every identifier is quoted. See [SQL_AUDIT.md](SQL_AUDIT.md).
- **Anyone could change the schema and permissions.** Creating/altering
  DocTypes, saving customizations (including server scripts), role
  permissions and exports had no role check. They now require System
  Manager.
- **Scripts bypassed all permissions.** Every `loom_db_*` helper ran as the
  database owner; `loom_db_sql` could read password hashes and sessions.
  Helpers now go through the controller as the calling user (role,
  field-level and row-level rules). `loom_db_sql` is off unless the site
  enables it, for app-file scripts only, read-only.
- **Row-level user permissions were only applied to lists.** Single-document
  read, update, delete, submit, cancel and amend now check them.
- **`if_owner` read rules were not applied to lists.**
- **Permission rules at `permlevel > 0` granted document access**; they now
  only control which fields are visible or writable.
- A new document's `owner`, `creation`, `docstatus` and `amended_from` can no
  longer be set by the caller.
- `loom_call` and `/api/method` reject app/method names outside `[a-z0-9_]`.

### Transactions

- Insert, update, delete, submit, cancel and amend each run in **one
  transaction** covering the parent row, child rows, naming series, activity
  log, workflow state and everything hooks and scripts write.
- Naming series stay atomic and are now **gapless**: a rolled-back insert
  returns its number. 50 concurrent inserts get 50 sequential names (test).
- Updates lock the row (`FOR UPDATE`).
- DocType create/update runs its DDL, `__doctype` row and DocType row in one
  transaction.
- `*_in` controller variants take a transaction so callers can compose
  operations. Lower-level functions take `&mut PgConnection`.

### Scripts

- Scripts run on the blocking pool; their DB calls are served on the
  operation's transaction over a channel (no `block_on`/`block_in_place`;
  works on a current-thread runtime).
- Limits: operations (1,000,000), wall clock (5 s), DB calls (100), nesting
  depth (8); configurable in `site_config.json`.
- `ignore_permissions: true` per call, honoured only for app-file scripts.
- `/api/method` scripts and queue jobs run in one transaction each; queue
  workers run document hooks.

### Money

- Currency values are **strings in the API**, read as exact text, parsed
  with `rust_decimal`, validated and rounded on write.
- Per-field `precision` (default 2, max 6) and `rounding` (`half_up` default,
  `half_even`), with a DocType-level default.
- Rhai has a `Decimal` type (rhai `decimal` feature): Currency fields arrive
  as Decimal; `decimal()`, `round_money()`, `round_money_even()`.
- Tests: `0.1 + 0.2 == 0.3`; a 1,000-line invoice total matches the exact
  sum and SQL `SUM`.

### Document rules

- Submitted documents can only change `allow_on_submit` fields (new field
  flag); cancelled ones not at all; submitted ones cannot be deleted;
  `docstatus` changes only through submit/cancel/amend.
- **Amend** (`POST /api/resource/:doctype/:name/amend`): copies a cancelled
  document and its child rows into `{name}-1`, `-2`, … with `amended_from`.
- Submittable DocTypes get an `amended_from` column; DocTypes with a
  workflow get `workflow_state` (it was silently dropped before unless
  declared).

### Other fixes

- `null` was stored as the text `'NULL'` (or `''`, breaking Date/Int casts).
- Child rows are read from the child tables; `GET` returns them. Previously
  they were also copied into a text column on the parent, and reads returned
  that copy. Table fields no longer get a parent column.
- Errors that were swallowed now fail and roll back: child-row deletes,
  missing child DocTypes, activity log writes, script DB writes.
- Hooks see the whole document on update (request merged onto the stored
  document) and every child table (`[]` when empty).
- Empty `in` filters no longer produce invalid SQL; unknown filter operators
  are an error instead of being ignored.
- Existing clippy warnings fixed; `cargo clippy --workspace --all-targets
  -- -D warnings` and `cargo fmt --check` pass.

### API contract changes

- Currency fields are strings in responses.
- `GET /api/resource/:doctype/:name` includes child rows.
- Unknown fields/operators in list queries return 400.
- New: `POST /api/resource/:doctype/:name/amend`.
- Schema, customization, permission and export routes return 403 for
  non-System-Managers.

### Known limitations

- Rhai has no heap limit; memory is bounded indirectly by size limits.
- `loom_db_sql`, when enabled, does not see the current operation's
  uncommitted writes (it runs on its own read-only transaction).
- Concurrent inserts of the same naming series serialise on the counter row
  (the price of gapless numbering).
- Sites created before this change keep the unused text column for each
  Table field; it is ignored and never returned.
- Passwords are still SHA-256 with a fixed salt and CORS is permissive;
  both are scheduled for the Phase 4 security pass.
- DocTypes with invalid names now refuse to load at startup (the error lists
  every offending name).
