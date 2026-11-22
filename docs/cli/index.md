# CLI Reference

All commands accept a global `--site` flag to specify the target site. When omitted and only one site exists in `sites/`, it is auto-detected. Database credentials are read from `sites/{site}/site_config.json`, so `--db-url` is rarely needed.

```bash
loom [--site SITE_NAME] <command> [OPTIONS]
```

## `loom serve`

Start the web server with background workers.

```bash
loom serve [OPTIONS]
```

| Option | Default | Description |
|--------|---------|-------------|
| `-p, --port` | 8000 | Port to listen on |
| `--host` | 0.0.0.0 | Host to bind to |
| `--site` | (auto-detect) | Site name |
| `--db-url` | site_config.json | PostgreSQL connection string (override) |
| `--apps-dir` | `apps` | Path to apps directory |
| `--frontend-dir` | `frontend/dist` | Path to built frontend |

Auto-starts one worker per queue declared in `hooks.toml`. Enables file watching when `developer_mode` is true in site_config.json.

## `loom new-site`

Create a new site directory with site_config.json.

```bash
loom new-site SITE_NAME [OPTIONS]
```

| Option | Default | Description |
|--------|---------|-------------|
| `--db-name` | derived from site name | PostgreSQL database name |
| `--admin-password` | `admin` | Initial admin password |
| `--db-url` | — | Database URL (override) |

```bash
loom new-site mysite.localhost --db-name loom_dev
```

## `loom new-app`

Scaffold a new app directory.

```bash
loom new-app my_app
```

## `loom get-app`

Download an app from git, URL, or local archive.

```bash
loom get-app https://github.com/someone/my_app
loom get-app /path/to/my_app.tar.gz
```

## `loom install-app`

Install an app into the site. This runs the full `migrate` pipeline (DocTypes, scripts, client scripts, app configs) and then loads fixtures. There is no need to run `loom migrate` separately after install.

```bash
loom --site mysite.localhost install-app my_app
```

## `loom migrate`

Sync DocType definitions to database schema (creates/alters tables). Also handles:

- Core and app DocType loading and table migration
- Server scripts (`.rhai`) — loaded into `__script`
- Client scripts (`.client.js`) — loaded into `__customization`
- App configs from `hooks.toml` — workspace entries, dashboard widgets, queues, scheduler, pages
- Default user and role seeding

After pulling app changes from git, running `loom migrate` is all that's needed to apply them.

```bash
loom migrate [--site mysite.localhost]
```

| Option | Default | Description |
|--------|---------|-------------|
| `--site` | (auto-detect) | Site name |
| `--db-url` | site_config.json | PostgreSQL connection string (override) |
| `--apps-dir` | `apps` | Path to apps directory |

## `loom console`

Interactive Rhai REPL with database access. Runs as Administrator with full permissions.

```bash
loom console [--site mysite.localhost]
```

```
loom> loom_db_count("Todo", #{})
42
loom> today()
"2026-03-15"
```

## `loom worker`

Start a standalone background job worker.

```bash
loom worker [OPTIONS]
```

| Option | Default | Description |
|--------|---------|-------------|
| `-q, --queue` | `default` | Queue name to process |
| `-c, --concurrency` | 1 | Number of concurrent workers |
| `--site` | (auto-detect) | Site name |
| `--db-url` | site_config.json | PostgreSQL connection string (override) |

Examples:

```bash
# Process the "long" queue with 4 workers
loom worker --queue long --concurrency 4

# Process a custom queue on a specific site
loom worker --site mysite.localhost --queue critical
```

Workers can run on separate machines — they just need access to the same database.

## `loom export-fixtures`

Export document records as fixture JSON files.

```bash
loom export-fixtures [OPTIONS]
```

| Option | Default | Description |
|--------|---------|-------------|
| `-d, --doctype` | — | DocType to export (omit to export all from hooks.toml) |
| `-f, --filters` | — | JSON filters, e.g. `'{"module":"HR"}'` |
| `-a, --app` | (auto-detect) | Target app directory name |
| `--site` | (auto-detect) | Site name |
| `--db-url` | site_config.json | PostgreSQL connection string (override) |

Examples:

```bash
# Export all fixtures declared in hooks.toml
loom export-fixtures

# Export a single DocType with filters
loom export-fixtures --doctype Role --filters '{"module":"Core"}'

# Export to a specific app
loom export-fixtures --doctype "Leave Type" --app loom_hr
```

Output is written to `apps/{app}/fixtures/{doctype}.json`.

## `loom api-key`

Create, list or revoke per-user API tokens. A token authenticates the HTTP
API (`Authorization: token key:secret`) and [`loom-mcp`](../guides/mcp.md),
and acts with that user's permissions. Only a hash of the secret is stored;
it is printed once.

```bash
loom api-key create you@example.com --site mysite
loom api-key list --site mysite
loom api-key revoke 3f2a9c81b0d4e57 --site mysite
```

## `loom export-app`

Write an installed app — typically one built through an approved
[changeset](../concepts/changesets.md) — to files: `loom_app.toml`,
`hooks.toml` (workspace and dashboard), and for each DocType its JSON, its
Rhai script and the script's tests. The result installs on another site
like any app.

```bash
loom export-app gym --out apps/gym --site mysite
```

| Option | Description |
|--------|-------------|
| `--out` | Directory to write (default `apps/<app>`) |
| `--site` | Site name |
| `--db-url` | Database URL (overrides site config) |

## `loom plugin`

Write, type, build, test and install [plugins](../concepts/plugins.md).
The builder needs Node.js and `npm ci` in `packages/plugin-builder`.

| Command | What it does |
|---|---|
| `loom plugin new <name> [--template hook\|integration] [--namespace ns] [--title T]` | A plugin folder from a template |
| `loom plugin types [--dir .] [--site S]` | `loom-site.d.ts` (the site's DocTypes, typed) and a `tsconfig.json` |
| `loom plugin build [--dir .] [--deps DIR]` | Type-check and bundle into `dist/`; Node modules and packages outside `--deps` (the allowlist) are refused |
| `loom plugin test [--dir .] [--site S] [--json]` | Build, then run `tests/` in Loom's runtime against a temporary copy of the site's schema |
| `loom plugin pack [--dir .]` | Build and write `<name>-<version>.loomplugin` |
| `loom plugin install <file> [--site S]` | Upload the package and draft the install (or upgrade) changeset; never applies it |
| `loom plugin dev [--dir .] --token KEY:SECRET [--url URL]` | Rebuild on every change and load into a `developer_mode` server, in memory; print the plugin's log |
| `loom plugin secret <plugin> <name> [--site S]` | Set a secret, read from stdin |
