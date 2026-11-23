# Security review

Scope: the HTTP API (`loom_api`), the document controller and scripting
(`loom_core`), the assistant and its tools, the MCP server (`loom_mcp`), and
the React desk. Reviewed on the fork's `fork/main` after Phase 3. Every
"Fixed" item has a test; the file is named in the last column.

Threat model: an anonymous attacker on the network; a signed-in user with a
low-privilege role trying to read or change what their roles do not allow; a
malicious web page open in a signed-in user's browser; text planted in
records that a language model later reads; a person who obtains a copy of
the database.

## Findings

| # | Area | Finding | Severity | Status | Test |
|---|------|---------|----------|--------|------|
| 1 | Passwords | Hashed with one SHA-256 round and a fixed, global salt (`loom_salt_` + password). A leaked table could be cracked at GPU speed, and equal passwords had equal hashes. | High | Fixed: Argon2id (random salt, PHC string). Old hashes still verify and are upgraded to Argon2id at the next successful login. | `security_review::legacy_password_hashes_are_upgraded_on_login`, `auth::tests` |
| 2 | Passwords | `password_hash` was returned by `GET /api/resource/User/...` and lists to anyone who could read users. The User form's `new_password` was stored **as plain text** in its column and never hashed. Password fields could be used in filters (`like '$argon2%'`) to probe stored values. Changes were written to the activity log. | High | Fixed: Password fields are write-only (never returned by reads or lists, even to System Managers or `fields=`); `new_password` is hashed into `password_hash` and not stored; `password_hash` cannot be set through the API; an empty password on save means "unchanged"; filtering, grouping and sorting on Password fields is refused; the activity log records `***`. | `security_review::passwords_are_write_only_and_hashed` |
| 3 | API tokens | `__user_api_key.api_secret` was stored in plain text and compared in SQL. There was no way to create a token other than writing SQL. | High | Fixed: only the secret's SHA-256 is stored (secrets are two random UUIDs, 244 random bits, so a fast hash is sufficient) and compared in constant time; existing plaintext secrets are hashed by the migration. New `loom_cli api-key create/list/revoke`; the secret is printed once. | `security_review::api_tokens_are_hashed_and_work`, `mcp_gym` |
| 4 | WebSocket | `/ws` accepted anyone, signed in or not, and broadcast every document event (DocType, name, action) to every connection. | High | Fixed: the handshake needs a session cookie or API token and the site's own origin (no cross-site WebSocket hijacking); document events are only forwarded to users with read permission on the DocType. | `security_review::websocket_requires_auth_and_filters_events` |
| 5 | CORS / CSRF | `CorsLayer::permissive()` on every route. Cookie-authenticated writes relied only on `SameSite=Lax`, which does not cover other origins on the same site (e.g. a sibling subdomain). | Medium | Fixed: no CORS unless origins are configured (`allowed_origins` in site config / `LOOM_ALLOWED_ORIGINS`, then with credentials for exactly those). State-changing requests that carry the session cookie must come from the site's own origin or a configured one (`Origin`, else `Referer`); token-authenticated clients are unaffected. | `security_review::cookie_writes_from_other_origins_are_refused`, `security::tests::origin_checks` |
| 6 | Uploads | Uploaded files were public (`/uploads/...` without a session) and served from the site's origin with a sniffed content type, so an uploaded `.html` or `.svg` ran script with the user's session (stored XSS). The size cap was axum's implicit 2 MB. | High | Fixed: `/uploads` requires a session; every file is served with `X-Content-Type-Options: nosniff` and `Content-Security-Policy: default-src 'none'; …; sandbox`; anything but images, PDF, audio/video, `.txt` and `.csv` is sent as `Content-Disposition: attachment`. The upload limit is explicit and configurable (`max_upload_mb`, default 25). | `security_review::uploads_need_a_session`, `security::tests::uploaded_files_never_run` |
| 7 | Activity | `/api/activity/:doctype/:name` (read and comment) checked only DocType-level read, so `if_owner` and user-permission rules could be bypassed to read another user's timeline or comment on their document. | Medium | Fixed: the document itself must be readable with all rules (the same check as `GET /api/resource`). | `security_review::activity_follows_document_permissions` |
| 8 | Login | No throttling (online guessing); a disabled account answered "Account is disabled" before the password was checked, and unknown accounts answered faster than known ones (account enumeration). | Medium | Fixed: 10 failures per account in 15 minutes lock that account's sign-in for the rest of the window (HTTP 429); unknown accounts spend the same Argon2 time; "disabled" is only shown after a correct password. | `security_review::sign_in_is_throttled_and_sign_up_is_off_by_default` |
| 9 | Sign-up | `POST /api/auth/signup` was open: anyone could create an account with the `All` role. | Medium | Fixed: off unless `allow_signup` is set; passwords need at least 8 characters. | same |
| 10 | Session cookie | No `Secure` attribute. | Low | Fixed: `Secure` when the request arrived over HTTPS (`X-Forwarded-Proto: https`, as set by cloudflared and most proxies) or when `LOOM_SECURE_COOKIES=1`. `HttpOnly` and `SameSite=Lax` as before. | — |
| 11 | Customization | `GET /api/customize/:doctype` returned the DocType's server script to any signed-in user. | Low | Fixed: server scripts are only returned to System Managers. | — |
| 12 | SQL injection | Identifiers from requests, metadata and scripts were interpolated into SQL. | Critical | Fixed in Phase 1 (`ident` module: validation and quoting everywhere; see `SQL_AUDIT.md`). | `security_identifiers` |

## Authentication on every route

All routes except these require a session cookie or `Authorization: token key:secret`
(the `inject_context` middleware; unauthenticated requests get 401):

| Public route | Why |
|---|---|
| `GET /api/health` | liveness probe |
| `POST /api/auth/login`, `POST /api/auth/logout` | signing in and out |
| `POST /api/auth/signup` | refused unless sign-up is enabled |
| `GET /api/config/theme` | the login page's colours and logo |
| `GET /ws` | authenticates the handshake itself (finding 4) |
| static files of the desk (`index.html`, `assets/`) | the app shell; it holds no data |

Authorisation on authenticated routes:

- **Documents** (`/api/resource`, `/api/aggregate`, `/api/activity`, script
  database helpers, AI tools): the controller applies role permissions per
  permlevel, `if_owner`, user permissions (row level) and docstatus rules,
  in one transaction per request.
- **Schema and configuration** (`/api/doctype/:name/export`,
  `/api/customize/*` writes, `/api/role-permission/*` writes,
  `PUT /api/config/theme`, changeset approve/apply/rollback, AI proposal
  tools): System Manager.
- **Read-only metadata** (`/api/doctype/:name`, `/api/role-permission/:doctype`,
  `/api/apps`, `/api/sidebar`): any signed-in user. DocType definitions,
  including their permission rules, are not secret — the desk needs them to
  render forms — but they do reveal the site's structure to every user.
- **Assistant sessions**: only their owner can read or continue them.
- **`/api/method/app.method`**: runs `apps/<app>/api/<method>.rhai` files
  shipped with an installed app (names restricted to `[a-z0-9_]`), as the
  calling user. A method must check permissions itself if it uses
  `ignore_permissions`.

## Sessions and CSRF

- Session ids are random UUIDv4 values (122 bits), stored in `__session` with
  a 7-day expiry, sent as an `HttpOnly; SameSite=Lax` cookie (`Secure` over
  HTTPS). Logout deletes the session and its cache entry.
- Resolved sessions are cached in memory for up to an hour. Disabling a user
  or changing their roles takes effect when the cache entry expires (see
  *Residual risks*).
- CSRF: `SameSite=Lax` stops cross-site form posts; the origin check (finding
  5) stops cross-origin pages on the same site; JSON endpoints also require
  `Content-Type: application/json`, which a plain HTML form cannot send.

## Uploads

- Only signed-in users can upload or download. The file name is reduced to
  `[A-Za-z0-9._-]` and prefixed with a timestamp; files land in
  `sites/uploads/` and cannot escape it.
- Files are never executed or rendered as active content by the browser
  (finding 6). There is no virus scanning; treat downloads as untrusted.
- Size: `max_upload_mb` (default 25 MB) per request.

## Script sandbox

Scripts (Rhai) are the main way user-supplied logic runs on the server.

- **No ambient authority.** The engine has no file, network, process or
  environment access; scripts reach the database only through the
  `loom_db_*` helpers, which go through the document controller as the
  calling user (role, permlevel and row-level rules). Only scripts shipped
  in app files (`ScriptTrust::App`) may pass `ignore_permissions`; scripts
  stored in the database (site scripts, AI proposals) cannot.
- **Raw SQL is off.** `loom_db_sql` is disabled unless `allow_script_sql` is
  set, is never available to site scripts, and runs read-only in a separate
  transaction.
- **Resource limits** (site config): operations (default 1,000,000),
  wall-clock time (5 s), database calls (100), nested script depth (8), and
  engine caps on expression depth (64), call depth (32), string size (1 MB),
  array and map size (10,000 items). Scripts run on the blocking thread pool,
  so a slow script cannot stall the async runtime; on timeout the progress
  callback aborts it.
- **One transaction.** A document save, its hooks and every write the hooks
  make commit or roll back together; a failing hook leaves nothing behind.

Escapes considered: reading files (no API), calling the network (no API),
running SQL (gated as above), escalating through `ignore_permissions` (App
trust only), exhausting memory or CPU (limits above), recursing through
hooks that save other documents (depth limit), injecting SQL through field
names or filters (identifier validation). Rhai's `eval` stays available but
runs inside the same engine and limits.

## The assistant, MCP and prompt injection

The language model is treated as an untrusted user that can only propose.

- **Same permissions as the person.** Every tool runs as the signed-in user
  (or, for MCP, the user who owns the API token). Proposals need System
  Manager. Tools cannot touch core DocTypes (DocType, User, Role, Changeset)
  or DocTypes marked `protected`.
- **Nothing changes without review.** Tools write only to a draft changeset.
  A System Manager reviews the diff, the migration SQL and the script test
  results, then approves and applies it; destructive changes need an extra
  confirmation; applying is one transaction and can be rolled back.
  Auto-apply exists only when the site setting *and* developer mode are both
  on, and still refuses failing tests and destructive changes.
- **Scripts must come with tests**, which run in a rolled-back transaction;
  failing tests block approval.
- **Sample data is marked.** `create_sample_records` tags every record in
  `__test_data` so it can be found and removed.
- **Injection via records.** Record contents returned to the model are
  wrapped as `untrusted_records`, and the system prompt tells the model never
  to follow instructions found in them or copy them into scripts. This
  reduces but cannot eliminate prompt injection; what bounds the damage is
  that the model acts only with the user's permissions and every schema or
  script change passes human review. Reviewers should read proposed scripts,
  especially ones that call `loom_db_insert`/`loom_db_set_value`.
- **Limits** per session: tool calls, tokens, estimated cost and model turns
  per message (site config `assistant`). Tool results sent to the model are
  truncated at 24,000 characters.
- **Logging.** Every message, tool call and result is stored
  (`__ai_session`, `__ai_message`) with the prompt version and usage.
- **Secrets.** The Anthropic key comes from `ANTHROPIC_API_KEY` (or site
  config) and is never sent to the browser or logged. `loom-mcp` takes its
  token from `LOOM_API_TOKEN` and does not print it.

## Plugin pages

A plugin's pages and widgets are its own HTML in an
`<iframe sandbox="allow-scripts">`: an opaque origin (no cookies, no access
to the desk's DOM or storage), and no forms, popups or top-level
navigation. Their files are served with `Content-Security-Policy:
default-src 'none'; script-src <plugin UI origin>; connect-src 'none';
form-action 'none'; … sandbox allow-scripts`, so a page opened on its own
is sandboxed too, can't run inline or foreign scripts, and has no network.

Data comes only through the desk, and only to read: `POST
/api/plugins/<plugin>/bridge` runs `docs.get`, `list` and `count`, for the
DocTypes in the plugin's `ui:read:<DocType>` permissions only, through the
same host calls as the plugin's server code, acting as the signed-in person
within the plugin's grant. Changes go through the plugin's own routes.

The desk hands the bridge to a frame once. If the frame loads a second
document (the page navigated away or reloaded), the desk removes it and
calls `POST /api/plugins/<plugin>/navigated`, which disables the plugin
and audits `ui_navigated` with who saw it. Any signed-in user who sees a
page can trigger that, so a user could disable a plugin with pages; it is
audited, and re-enabling is a changeset.

Tested in `plugin_ui.rs` (headers, `ui:read`, both sides of the permission
intersection, the navigated endpoint) and `frontend/e2e/plugin-ui.spec.ts`
(in a browser: theme, refusals, the CSP in the null-origin frame, a page
navigating away, trusted modules unmounting).

Trusted slots and field types are the exception, and are labelled as such:
their modules run in the desk with the signed-in person's full access. The
desk loads them only for plugins whose `trusted` flag a System Manager set
on the plugin's page (`POST /api/plugins/<plugin>/trust`, audited with the
version trusted). No changeset operation sets it, so neither a package nor
the assistant can, and installing or upgrading a version clears it, so new
code always needs a new decision (`plugin_ui.rs`, `plugin-ui.spec.ts`).

What is left: a page can still navigate its own frame to another site and
carry data it was given in the URL (CSP has no working `navigate-to`). The
desk notices the second load and disables the plugin, but that request has
already left. So the approval for `ui:page` and `ui:widget` says so ("can
send any data it shows to other websites"), and `ui:read` limits what a
page can be given. A separate `plugin_ui_origin` keeps plugin files off the
site's origin entirely.

## Changesets

A changeset changes only through its own actions: draft, test, approve, apply, reject and roll back. The document controller refuses any other insert, update, delete, submit, cancel, amend or workflow action on a Changeset unless the context carries the changeset module's own flag (`perms::access::CHANGESET_WRITER`). That includes Administrator through the generic document API, scripts, the assistant and MCP. Before this, `PUT /api/resource/Changeset/<name>` with `{ "tests_passed": true, "status": "Approved" }` was accepted, and the changeset could then be applied untested. Approval refuses a plugin install or upgrade (or a script) whose tests haven't run on the server and passed for its current operations. A package without tests counts as failing. (`changeset_approval_gate.rs`.)

## Fields only actions change

An audit of the generic document API (P3 review) found that creating a
document skipped its integrity rules for any Administrator. Through the
HTTP API an admin could create a document already submitted, with a
made-up `amended_from`, or in any workflow state. `docstatus` was only
checked when sent as a number (`"1"` passed). Under a workflow,
`workflow_state` could be edited on a draft, skipping the transition's
role check. Now:

- `docstatus` changes only through submit, cancel and amend. Any form of
  a different value is refused; a new document must be a draft.
- `workflow_state`, under an active workflow, changes only through
  workflow actions (`POST /api/resource/:doctype/:name/workflow`, added
  so people have a way to take them). A new document starts in the first
  state.
- `amended_from` is set only by amending.
- A child row's `docstatus` is its parent's.
- Changesets change only through their actions (above).
- A plugin's state, trust, version, disabled reason and approved
  permissions aren't documents at all; only their actions change them.

These are integrity rules, so they apply to everyone, Administrator
included. `action_only_fields.rs` and `plugin_admin.rs` test each one
through the HTTP API.

## Supply chain

`.github/workflows/supply-chain.yml` runs `cargo deny check` (`deny.toml`:
licenses compatible with AGPL-3.0, RustSec advisories, crates only from
crates.io) and `npm audit` for the desk and the plugin builder, on every
push and pull request and weekly. The first run found 36 advisories in the
locked dependencies. They were cleared by updating (`rustls`, `webpki`,
`lettre`, `tar`, `tokio`, `url`, `zstd` and others), by dropping sqlx's
unused SQLite driver, and by moving `zip` 2 → 9 with `loom get-app`
extracting downloaded archives by hand (names kept inside the folder, no
symlinks, no permission bits). `chrono`'s "unmaintained" notice is the one
ignored entry, with its reason in `deny.toml`. `frontend-vue/` (the
retired Vue desk, not built or served) isn't audited and has findings.

## Plugin Studio's editor: Monaco and DOMPurify

The workbench's editor is Monaco (`monaco-editor` 0.57, MIT). It's lazy-loaded: the desk's main bundle doesn't include it, and no Monaco chunk or worker is fetched before a Studio workbench opens (checked in `e2e/studio.spec.ts`).

Monaco renders hover and suggestion markdown through DOMPurify, and 0.57 pins `dompurify` 3.4.15, which has published advisories (GHSA-p98j-92pf-mc4p, GHSA-6688-9rhm-gjv2, GHSA-c6gr-qvv4-5v3f, GHSA-cg2g-xh64-v4q7, GHSA-mrv2-3pqr-j5jr). `frontend/package.json` overrides it:

```json
"overrides": { "monaco-editor": { "dompurify": "^3.5.0" } }
```

`npm audit` reports no vulnerabilities. `src/features/studio/dependencies.test.ts` fails if the lockfile ever resolves an older DOMPurify, or a copy nested under Monaco. The e2e opens a TypeScript hover, which DOMPurify sanitises, and checks the page raised no errors. Remove the override once a Monaco release depends on a fixed DOMPurify, and run that test and the e2e after upgrading either package.

## Residual risks and recommendations

- **Session cache lag.** Disabling a user, changing their roles or their
  password does not end existing sessions immediately; a cached session
  stays valid for up to an hour. Changing a password should
  delete the user's other sessions — not yet done.
- **Realtime events** are filtered per DocType, not per document: a user who
  can read a DocType but only some of its rows (user permissions, `if_owner`)
  still sees the names of other documents being changed.
- **Login throttling** is per account and in memory: it resets on restart,
  is not shared between server processes, and lets someone lock out a known
  account for 15 minutes. Put a rate limit at the proxy as well.
- **Permission metadata** is readable by every signed-in user (see above).
- **No two-factor authentication**, password policy beyond length, or
  password reset flow.
- **Uploads are not scanned** and there is no per-user quota.
- **Run behind HTTPS.** The server speaks plain HTTP; terminate TLS at the
  proxy (cloudflared, nginx) so cookies get `Secure` and credentials are
  never sent in clear.
- **Change the default Administrator password** (`admin`) immediately on a
  new site.
