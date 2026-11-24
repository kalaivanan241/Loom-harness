# Loom

Metadata-driven application framework in Rust, inspired by [Frappe](https://frappeframework.com). Build full-stack business applications by defining DocTypes — data models with built-in CRUD, permissions, workflows, and auto-generated REST APIs + admin UI.

**No end user needs a Rust toolchain.** Apps are JSON DocType definitions and embedded Rhai scripts; anything more goes in sandboxed TypeScript **plugins**, which you can write by hand or build with **Plugin Studio** from a description.

> **About this fork.** This is a fork of [shridarpatil/loom](https://github.com/shridarpatil/loom) (AGPL-3.0, by Shridar Patil). It adds a transactional, permission-checked core with exact money handling; a React + shadcn/ui desk; reviewable [changesets](docs/concepts/changesets.md) for every schema change; an AI app builder (in the desk and over [MCP](docs/guides/mcp.md)); a [plugin system](docs/plugins/index.md) with [Plugin Studio](docs/plugins/studio.md); and a [security review](docs/fork/SECURITY.md). See the [fork changelog](docs/fork/CHANGELOG.md) and [`examples/gym`](examples/gym/README.md).

## Features

- **DocType engine** — define data models as JSON and get database tables, a REST API and the desk's forms and lists. Child tables, submittable documents, workflows, naming rules, field-level permissions.
- **Changesets** — every schema change (DocTypes, scripts, plugins) is a reviewable changeset: a diff, tests that must pass on the server, approval, apply, roll back.
- **Plugins** — TypeScript, run in a QuickJS sandbox with the permissions an administrator approved: document hooks, routes and webhooks, jobs and schedules, HTTP to approved hosts, secrets, email, LLM calls, desk pages and widgets. Typed SDK, a test library that runs in Loom itself, signed packages, a circuit breaker and quotas.
- **Plugin Studio** — describe a plugin; a builder agent writes, builds, tests and tries it in a sandbox (sample data, fake secrets, mocked HTTP), dry-runs a week of activity, and proposes it as a changeset for you to approve.
- **AI app builder** — describe an app; the assistant proposes DocTypes, permissions, scripts and a dashboard as a changeset.
- **Rhai scripting** — server-side hooks, validations and API methods without compiling Rust; hot-reloaded in developer mode.
- **Permissions** — role rules, field permlevels and row restrictions; a Role Permission Manager for site overrides.
- **Background queue and scheduler** — Postgres-backed named queues with priorities and retries; exactly-once scheduled tasks.
- **Realtime** — document changes pushed to every open list and form over WebSocket.
- **Desk** — React (TanStack Router/Query/Form/Table, shadcn/ui): metadata-driven forms and lists, DocType builder, report builder, workspaces with dashboards, dark mode.

## Quick start (Docker)

```bash
git clone git@github.com:kalaivanan241/Loom-harness.git loom
cd loom
docker compose up -d
```

Open <http://localhost:8000> and log in as `Administrator` / `admin`. The image runs the framework and the desk; Plugin Studio's server-side builds need Node and the plugin builder, so use a source checkout (below) for Studio.

## Develop locally

### Prerequisites

- **Rust** 1.87 or later (`rustup`)
- **Node.js** 22
- **PostgreSQL** 14 or later, or Docker to run it
- Linux for Plugin Studio's build sandbox (it uses unprivileged user namespaces); on macOS set `"plugin_build": { "sandbox": "none" }` in the site config (a developer's own machine only)

### 1. Get the code and its dependencies

```bash
git clone git@github.com:kalaivanan241/Loom-harness.git loom
cd loom
(cd frontend && npm ci)                  # the desk
(cd packages/plugin-builder && npm ci)   # building plugins, and Plugin Studio
```

### 2. Start Postgres and point Loom at it

```bash
docker compose up -d postgres            # or use your own Postgres
export DATABASE_URL=postgres://loom:loom@localhost:5432/mysite_localhost
```

Every `loom` command reads `DATABASE_URL`. With your own Postgres, create the database first (`createdb mysite_localhost`) and adjust the URL.

### 3. Build the CLI and create a site

```bash
cargo build -p loom_cli
alias loom="$PWD/target/debug/loom_cli"   # the commands below use it

loom new-site mysite.localhost --db-name mysite_localhost
```

This writes `sites/mysite.localhost/site_config.json` (git-ignored). Turn on developer mode there, which hot-reloads DocTypes and scripts from `apps/` and lets `loom plugin dev` load plugins in memory:

```json
{
  "db_name": "mysite_localhost",
  "db_type": "postgres",
  "developer_mode": true
}
```

### 4. Run it

Two terminals:

```bash
# The server: API, realtime, workers and scheduler on :8000. The first start
# migrates the database and creates Administrator / admin. After changing
# Rust code, rebuild and restart it (cargo run -p loom_cli -- serve does both).
loom serve --port 8000

# The desk, with hot reload, on http://localhost:5173 (it proxies /api, /ws
# and /uploads to the server; set LOOM_BACKEND to point elsewhere).
cd frontend && npm run dev
```

To have the server serve the desk itself instead (as in production), build it once with `cd frontend && npx vite build` and open <http://localhost:8000>.

### 5. Optional: sample data, the assistant, plugins

```bash
# A demo app (customers and invoices) to try things on
mkdir -p apps && cp -r frontend/e2e/demo-app apps/demo
loom install-app demo

# The AI app builder and Plugin Studio's builder use an Anthropic model:
export ANTHROPIC_API_KEY=sk-ant-…
# …and in site_config.json:  "assistant": { "provider": "anthropic", "model": "claude-opus-5-5" }
# (restart the server after changing site_config.json)
# Or, without Anthropic, the DeepInfra or OpenRouter plugin: install it from
# Plugins → Available and set its API key; the assistant uses it.

# A plugin by hand: scaffold it, type it against your site, and run it in
# the developer-mode server, rebuilt on every change. `plugin dev` signs in
# with an API token (printed once as key:secret).
export LOOM_TOKEN=$(loom api-key create Administrator | tail -1)
loom plugin new my-plugin --template hook   # or integration, ui
cd my-plugin
loom plugin types
loom plugin test
loom plugin dev
```

Plugin Studio is under **Plugins → Plugin Studio** in the desk. See [the plugin tutorial](docs/plugins/tutorial.md) and [Plugin Studio](docs/plugins/studio.md).

### Tests and checks

CI runs all of these (`.github/workflows/`); run them before opening a pull request.

```bash
# A throwaway Postgres for the tests (each test makes and drops its own database)
docker run -d --name loom-test-pg -e POSTGRES_PASSWORD=postgres -p 55432:5432 postgres:16
export TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:55432/postgres

cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
LOOM_NO_SKIPS=1 cargo test --workspace         # fails instead of skipping a test that can't run here
(cd frontend && npx tsc -b --noEmit && npx vitest run)

# End to end: builds the desk and the server, starts a fresh site on $PORT
# and runs Playwright (needs psql; npx playwright install chromium, once)
PG_URL=postgres://postgres:postgres@127.0.0.1:55432 PORT=8813 bash frontend/e2e/run-local.sh

# Licenses and advisories (cargo install cargo-deny, once)
cargo deny check && (cd frontend && npm audit) && (cd packages/plugin-builder && npm audit)
```

### Contributing

Work on a branch and open a pull request against `main`: CI must pass (formatting, clippy, Rust tests, the desk's typecheck and tests, licenses and advisories, and the end-to-end suite) before it merges.

## Creating an App

```bash
loom new-app my_app

# Creates:
# apps/my_app/
# ├── loom_app.toml     — App metadata
# ├── hooks.toml        — Scheduled tasks, fixtures, queues
# ├── doctypes/         — DocType definitions (JSON + Rhai)
# ├── api/              — Whitelisted API methods
# ├── fixtures/         — Seed data
# └── scripts/          — Shared scripts

loom install-app my_app
```

## DocType Example

```json
{
  "name": "Todo",
  "module": "My App",
  "naming_rule": "autoincrement",
  "fields": [
    { "fieldname": "title", "label": "Title", "fieldtype": "Data", "reqd": true, "in_list_view": true },
    { "fieldname": "status", "label": "Status", "fieldtype": "Select", "options": "Open\nCompleted", "default": "Open" },
    { "fieldname": "due_date", "label": "Due Date", "fieldtype": "Date" }
  ],
  "permissions": [
    { "role": "All", "read": true, "write": true, "create": true, "delete": true }
  ]
}
```

## Rhai Script Example

```rhai
fn validate(doc) {
    if doc.due_date != () && doc.due_date < today() {
        throw("Due date cannot be in the past");
    }
    doc
}

fn on_submit(doc) {
    loom_enqueue("my_app.send_notification", #{
        title: doc.title,
    });
}
```

## Plugin Example

```ts
import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    // Before an invoice is saved: refuse a negative total.
    ctx.hooks.on("Sales Invoice", "before_save", (doc) => {
      if (Number(doc.grand_total) < 0) throw new Error("The total can't be negative");
    });
  },
});
```

## CLI

```bash
loom serve                          # Server, workers and scheduler
loom new-site <name>                # Write sites/<name>/site_config.json
loom migrate                        # Sync DocTypes → database
loom new-app my_app                 # Scaffold an app
loom install-app my_app             # Install an app into the site
loom worker --queue long -c 4       # 4 workers for the "long" queue
loom export-fixtures                # Export fixture data from hooks.toml
loom console                        # Interactive Rhai REPL
loom api-key                        # API tokens (for the API and loom-mcp)
loom plugin new|types|build|pack|test|dev|install|secret|keygen
```

## Tech Stack

| Component | Choice |
|-----------|--------|
| Language | Rust |
| HTTP | Axum |
| Database | PostgreSQL |
| Scripting | Rhai |
| Plugins | TypeScript on QuickJS (`rquickjs`), esbuild |
| Desk | React 19 + TypeScript, TanStack, shadcn/ui, Tailwind |
| Queue | PostgreSQL-backed (named queues, priorities, exactly-once schedules) |
| Realtime | WebSocket (Tokio broadcast) |

## Documentation

`docs/` (built with MkDocs: `pip install mkdocs-material && mkdocs serve`). Upstream's site: <https://shridarpatil.github.io/loom/>.

## License

AGPL-3.0-only, like upstream.
