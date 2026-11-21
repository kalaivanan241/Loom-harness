# Loom Framework

A metadata-driven application framework written in Rust, inspired by Python's Frappe Framework.

Build full-stack business applications by defining DocTypes — data models with built-in CRUD, permissions, workflows, and auto-generated REST APIs + admin UI.

**No end user needs a Rust toolchain.** Apps are built using JSON DocType definitions and embedded Rhai scripts.

---

## Quick Start

```bash
# Create a new site
loom new-site mysite.localhost

# Start the server
loom serve

# Open the Desk UI
open http://localhost:8000
```

## Key Features

- **DocType Engine** — Define data models as JSON, get CRUD, REST API, and admin UI automatically
- **Core DocTypes** — Built-in User and Role DocTypes for authentication and access control
- **Rhai Scripting** — Write server-side hooks, validations, and API methods without compiling Rust
- **Client Scripts** — Add custom buttons and validation to forms and list views via JavaScript
- **Permission System** — Role-based access with field-level permissions and User Permission filtering
- **Background Queue** — Custom named queues via hooks.toml, concurrent workers, scheduled tasks
- **File Upload** — Built-in file upload API with sanitized filenames
- **Developer Mode** — File watcher for hot-reloading DocTypes, scripts, and client scripts on save
- **Fixture Export** — Export document records as JSON fixtures via CLI or hooks.toml declarations
- **Realtime** — WebSocket pub/sub for live document updates across tabs/users
- **Multi-tenant** — Each site has its own database and site_config.json
- **App Workspaces** — Per-app home page with configurable icons and color themes
- **Dashboard Widgets** — Number cards, shortcuts, and charts (bar, line, donut) on workspaces
- **Context-Aware Sidebar** — Sidebar adapts to the current app, showing relevant modules and shortcuts
- **App System** — Install 3rd party apps without a compiler
- **AI App Builder** — Describe an app in plain language; the assistant proposes DocTypes, permissions, scripts with tests, a workspace and a dashboard as a [changeset](concepts/changesets.md) you review and approve ([guide](guides/ai-assistant.md))
- **MCP Server** — The same tools for Claude Desktop, Claude Code and other MCP clients ([guide](guides/mcp.md))
- **Exact Money** — Currency fields are decimals end to end, with per-field precision and rounding ([details](concepts/money.md))
- **One Transaction per Operation** — Documents, child rows, hooks and the writes they make commit or roll back together ([details](concepts/transactions.md))

## Architecture

```
Layer 2: Compiled Rust (framework core only)
Layer 1: Rhai Scripts (hooks, validations, hot-reloadable)
Layer 0: JSON DocTypes (data models — no compilation needed)
```

Most apps only use Layers 0 and 1.

*Email sending is planned for a future release.*
