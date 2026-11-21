# MCP: build apps from Claude Desktop or Claude Code

`loom-mcp` is a [Model Context Protocol](https://modelcontextprotocol.io)
server, built on the official Rust SDK (`rmcp`). It gives any MCP client —
Claude Desktop, Claude Code, others — the same app-building tools as the
in-app [assistant](ai-assistant.md). Proposals land in a changeset that a
System Manager approves in the desk; nothing is applied from MCP.

## 1. Build it

```sh
cargo build --release -p loom_mcp
# → target/release/loom-mcp
```

## 2. Create an API token

The server acts as one Loom user, identified by a per-user API token. To
propose changes the user needs the **System Manager** role.

```sh
loom api-key create you@example.com --site mysite
# API token for you@example.com (shown once, store it safely):
# 3f2a9c81b0d4e57:9d1e…
```

Only a hash of the secret is stored. `loom api-key list` shows keys,
`loom api-key revoke <key>` removes one. The same token works for the HTTP
API (`Authorization: token key:secret`).

## 3. Connect a client

`loom-mcp` speaks MCP over stdio and needs two settings:

| Variable | |
|---|---|
| `LOOM_DATABASE_URL` | the site's Postgres URL |
| `LOOM_API_TOKEN` | `api_key:api_secret` from step 2 |

### Claude Desktop

Edit `claude_desktop_config.json` (macOS:
`~/Library/Application Support/Claude/`, Windows: `%APPDATA%\Claude\`):

```json
{
  "mcpServers": {
    "loom": {
      "command": "/opt/loom/target/release/loom-mcp",
      "env": {
        "LOOM_DATABASE_URL": "postgres://loom:secret@127.0.0.1:5432/mysite",
        "LOOM_API_TOKEN": "3f2a9c81b0d4e57:9d1e..."
      }
    }
  }
}
```

Restart Claude Desktop; the Loom tools appear in the tools menu.

When the database is on a server, run `loom-mcp` there over SSH instead of
exposing Postgres:

```json
{
  "mcpServers": {
    "loom": {
      "command": "ssh",
      "args": ["loom-server", "LOOM_DATABASE_URL=postgres://loom:secret@127.0.0.1/mysite LOOM_API_TOKEN=3f2a…:9d1e… /opt/loom/loom-mcp"]
    }
  }
}
```

### Claude Code

```sh
claude mcp add loom \
  -e LOOM_DATABASE_URL=postgres://loom:secret@127.0.0.1:5432/mysite \
  -e LOOM_API_TOKEN=3f2a9c81b0d4e57:9d1e... \
  -- /opt/loom/target/release/loom-mcp
```

## 4. Use it

Ask for what you need, e.g. *"Using Loom, build an app for my gym: members,
membership plans and monthly payments, with a dashboard of active members
and revenue this month."* The client calls the tools, ends with a changeset
name (`CS-00012`), and you review and approve it in the desk at
`/app/Changeset/CS-00012`.

## Tools

| Tool | |
|---|---|
| `list_doctypes` | DocTypes the user can read: name, module, child/submittable/protected, field count |
| `get_doctype` | a DocType's full definition |
| `propose_doctype` | a new DocType, or a full replacement, into a draft changeset |
| `propose_field_change` | add, update or remove one field (removal is flagged destructive) |
| `propose_permission` | the permission rules of a DocType |
| `propose_script` | a Rhai hook script **with tests** |
| `propose_workspace` | an app: home-page tile, modules, shortcuts |
| `propose_dashboard` | an app's dashboard widgets |
| `preview_changeset` | diff, SQL and destructive changes |
| `validate_changeset` | dry run plus every script test |
| `run_script_tests` | run the script tests and store the results |
| `get_sample_records` | up to 20 records (marked as untrusted data) |
| `create_sample_records` | insert sample records, marked as test data |

Every tool has a JSON Schema generated from its Rust input type; invalid
input comes back as a tool error the model can read and correct:

```json
{ "error": { "code": "invalid_input", "message": "…", "details": [ { "path": "/doctype/fields/2/fieldname", "message": "…" } ] } }
```

Proposals without a `changeset` go to the MCP session's own draft, created
on first use (give it a `title`).

## Notes

- **Permissions** are the token user's, checked on every call. A token for
  a user without System Manager can read but not propose.
- **The schema stays current**: when a changeset is applied in the desk,
  `loom-mcp` reloads its DocTypes (it listens for `loom_meta_changed`).
- **Logs** go to stderr (stdout carries the protocol); set `RUST_LOG=info`
  to see them.
- **Revoke** a token with `loom api-key revoke` when a machine no longer
  needs it.
