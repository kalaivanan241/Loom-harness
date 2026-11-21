# Fork plan

This fork turns Loom into a metadata-driven business-app framework that an AI
can build apps on, safely. The work runs in four phases (core safety, React
frontend, AI building layer, hardening). This document records what the code
actually does today, what was confirmed or disproved from the initial review,
and the design decisions taken for each phase.

The owner asked for all phases to be implemented with the recommended
approach and no further questions, so every "open question" below is
resolved with a decision and the reason for it. Any decision can be revisited.

Original project: <https://github.com/shridarpatil/loom> by Shridar Patil,
AGPL-3.0. The licence and attribution are kept unchanged.

---

## 1. Architecture as found

| Crate | Role |
|---|---|
| `loom_core` | DocType metadata (`doctype/meta.rs`), CRUD SQL (`doctype/crud.rs`, `child.rs`), document lifecycle (`doctype/controller.rs`), naming (`naming.rs`), workflow, permissions (`perms/`), Rhai scripting (`script/`), schema migration (`db/migrate.rs`), activity log, WASM hooks. |
| `loom_api` | Axum server: `/api/resource/:doctype[/:name]` CRUD + submit/cancel, `/api/doctype`, `/api/customize`, `/api/method/:path` (Rhai API scripts), settings, activity, upload, WebSocket realtime. Cookie session or API key auth middleware. |
| `loom_queue` | Postgres-backed job queue (`__job_queue`) with LISTEN/NOTIFY, scheduler, Rhai job runner. |
| `loom_print` | minijinja print formats. |
| `loom_cli` | `loom new-site/new-app/serve/sync/migrate/export-fixtures/...`, file watcher. |
| `loom_tests` | Postgres integration tests; each test creates and drops its own database (`TEST_DATABASE_URL`). |
| `frontend/` | Vue 3 + Vite SPA (46 files). |

Request flow: auth middleware builds a `RequestContext {user, roles, registry, pool}` →
route handler loads the effective `Meta` (registry + customizations) →
`controller::{insert, update, delete, submit, cancel}` runs permission checks,
naming, `fetch_from`, Rhai hooks, link validation, CRUD SQL, child rows,
activity log → handler publishes a realtime event.

Documents are `serde_json::Value` throughout. Rows are read with
`row_to_json`, written by binding every value as text with a per-type
`::cast` suffix.

---

## 2. Review findings — confirmed, disproved, and new

### From the brief

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| 1.1 | No transactions; child save is delete-then-insert as separate statements | **Confirmed.** No `begin()` anywhere in the workspace. `controller::update` writes the parent, then `child::update_children` deletes and re-inserts each table, each on the pool. After-hooks run after the writes, so an `after_save` error returns 4xx/5xx with the data already committed. Child delete errors are swallowed with `.ok()`. | `controller.rs:84-110, 342-354`, `child.rs:139-158, 226, 262-267` |
| 1.1 | Naming series not concurrency safe | **Disproved (mostly).** `resolve_series` already uses an atomic `INSERT … ON CONFLICT DO UPDATE … RETURNING`, so names are unique under concurrency. What *is* wrong: it runs outside the document's transaction, so a failed insert burns a number (gaps), and it runs before validation. Moving it into the transaction fixes both: the counter row stays locked until commit, so concurrent inserts of one series serialise and a rollback returns the number. | `naming.rs:150-167` |
| 1.2 | Currency travels as `f64` | **Confirmed, and wider than stated.** Besides `loom_db_add_value` binding an `f64`, *every* read goes `row_to_json` → `serde_json::Number` (f64 internally, no `arbitrary_precision`) → Rhai `FLOAT`. `NUMERIC(18,6)` holds 18 significant digits; f64 holds ~15.9, so large amounts silently lose digits, and scripts do float arithmetic (`0.1 + 0.2 = 0.30000000000000004`). | `context.rs:371-375`, `crud.rs` (all `row_to_json`), `hook_runner.rs:201` |
| 1.3 | `loom_db_sql` runs any SELECT, no permission check | **Confirmed, and wider than stated.** *All* script DB helpers (`get_doc`, `get_value`, `get_all`, `exists`, `count`, `set_value`, `add_value`, `insert`, `delete`) bypass permissions entirely and run as the database owner, and write helpers bypass the document lifecycle (no hooks, validation, docstatus checks). `loom_db_sql` can read `__user.password_hash`, `__session.sid`, `__user_api_key.api_secret`. Errors in write helpers are logged and swallowed, so the script continues as if the write happened. | `context.rs:123-461` |
| 1.3 | `block_on` inside async code | **Confirmed.** `block_in_place` + `Handle::block_on` in every helper, plus `block_in_place` around script execution in `hook_runner.rs`, `routes/method.rs` and `loom_queue/worker.rs`. It ties up a runtime worker per script and panics on a current-thread runtime. | `context.rs:603-605`, `hook_runner.rs:206` |
| 1.4 | Identifiers interpolated after stripping characters | **Partly disproved; the real problem is worse.** `sanitize_identifier` is only used for `ORDER BY`. Everywhere else identifiers are interpolated as `"\"{}\""` with **no sanitising at all**: request-supplied `fields` and filter keys in `GET /api/resource/:doctype`, script-supplied field names, and DocType/field names in DDL. A `"` in any of them breaks out of the quoted identifier. This is a **SQL injection reachable by any logged-in user** — and since `/api/auth/signup` is public, by anyone. Unknown columns are not stripped from responses (`strip_fields_by_permlevel` keeps keys not in meta), so injected sub-selects return data, e.g. password hashes. | `crud.rs:117, 344, 380-433`, `engine.rs:18, 28, 60`, `migrate.rs` DDL, `perms/check.rs:120-122` |

### Found during the read (not in the brief)

| # | Finding | Severity | Phase fixed |
|---|---|---|---|
| N1 | `POST/PUT /api/resource/DocType` (create/alter DocType, i.e. run DDL) has **no role check**; any logged-in user, including a self-signed-up one, can create tables. | Critical | 1 (identifier validation happens in the same handler) |
| N2 | Submitted documents (`docstatus = 1`) can be edited and deleted: `update` and `delete` never check docstatus. Cancelled documents can be edited too. For financial records this defeats submit/cancel. | Critical | 1 |
| N3 | Amend is not implemented (no `amend`, no `amended_from`). | Feature gap | 1 (brief lists amend among transactional operations) |
| N4 | `null` values: `crud.rs` binds the string `"NULL"` (Data fields store the literal text `NULL`; Date/Int casts fail), `child.rs` binds `""` (`''::DATE` fails). | High | 1 |
| N5 | Passwords are SHA-256 with one fixed global salt; default `Administrator`/`admin`. | High | 4 (argon2, with transparent rehash on login) |
| N6 | `CorsLayer::permissive()` on cookie-authenticated routes; no CSRF protection. | High | 4 |
| N7 | `loom_call` builds a file path from script input (`apps/{app}/api/{method}.rhai`) without rejecting `..`. Limited to `.rhai` files. | Low | 1 (with script safety) |
| N8 | Child rows for a missing child DocType are silently skipped; activity-log failures are only logged. | Medium | 1 (both become errors inside the transaction) |
| N9 | `docs/concepts/scripting.md` documents table names like `"tabTodo"`; the code uses snake_case (`to_do`). | Docs | 1 (scripting docs are rewritten anyway) |

---

## 3. Phase 1 design

### 3.1 Transactions

**Executor type.** Every function that touches the database during a document
operation takes `&mut PgConnection` (what `&mut Transaction<'_, Postgres>`
derefs to). A generic `impl Executor` was rejected: an executor is consumed by
each query, so a function that runs several queries needs `Acquire`
gymnastics, and every call site gets harder to read. `&mut PgConnection`
works for a transaction and for a plain pooled connection alike.

Functions converted: `crud::{insert_doc, get_doc, get_list, update_doc,
delete_doc, get_count, exists, apply_fetch_from, validate_link_fields}`,
`child::*`, `naming::resolve_name`, `activity::log_activity`,
`db::engine::*`, `perms::get_user_permissions`, and the hook runner.

**Where the transaction lives.** The controller owns it:

```rust
pub async fn insert(ctx, meta, doc, hooks) -> LoomResult<Value> {
    let mut tx = ctx.pool().begin().await?;
    let out = insert_in(&mut tx, ctx, meta, doc, hooks).await?;   // all work
    tx.commit().await?;
    Ok(out)
}
```

`insert_in` / `update_in` / … are public so a caller that already holds a
transaction (a script calling `loom_db_insert`, changeset apply in phase 3,
fixtures import) composes them into its own transaction. Dropping the
transaction on any `?` rolls back. Realtime events are published by the route
handler *after* the controller returns, so they only fire after commit.

**Scripts inside the transaction.** The transaction stays on the async side;
the Rhai script never sees it. A hook runs like this:

1. The script runs on `tokio::task::spawn_blocking` (owned data only: an
   `Arc<AST>`, the doc as `Dynamic`, a channel sender).
2. Each `loom_db_*` call in the script sends a `DbRequest` over a channel and
   blocks *its own blocking-pool thread* on a oneshot reply.
3. The async side loops: `select!` on the next request (served with
   `&mut *tx`, through the normal permission-checked controller functions)
   and on the script's `JoinHandle`.

No runtime worker is ever blocked, there is no `block_on`, and every write a
script makes joins the document's transaction. Nested lifecycles (a hook that
inserts another document whose own hooks run) recurse through the same
broker; recursion depth is capped (8).

Background jobs enqueued by a script are inserted into `__job_queue` inside
the transaction, so they only exist if the operation commits (an outbox for
free). `NOTIFY` is transactional in Postgres, so the worker wake-up also
waits for commit.

**Naming.** `resolve_series`/`resolve_autoincrement` take the transaction.
The counter row lock is held until commit: names are unique, gapless on
rollback, and concurrent inserts of the same series serialise on that row.
Throughput for a single hot series is bounded by insert latency; that is the
accepted cost of gapless numbering (invoices need it).

**Error handling changes (behaviour changes, listed in the changelog):**
child-delete errors, missing child DocTypes, activity-log failures and script
write failures now fail the operation and roll it back instead of being logged
and ignored.

**DocType save.** `create_doctype` / `update_doctype` run the DDL, the
`__doctype` row and the `DocType` table row in one transaction (Postgres DDL
is transactional). The in-memory registry is updated after commit.

### 3.2 Docstatus rules and amend

- `update`: allowed only when `docstatus = 0`. A submitted document can only be
  changed in fields marked `allow_on_submit` (new field flag, default false).
- `delete`: allowed for `docstatus` 0 and 2 (cancelled), refused for 1.
- `amend(name)`: requires `docstatus = 2` and the Amend permission; copies the
  cancelled document and its child rows into a new draft named
  `{original}-1`, `-2`, … with `amended_from` set (Frappe's convention). A
  standard `amended_from` column is added for submittable DocTypes.
- All in one transaction. Route: `POST /api/resource/:doctype/:name/amend`.

### 3.3 Money

**Decision: Currency values are JSON strings in the API**, e.g.
`"amount": "1250.50"`. `serde_json/arbitrary_precision` was rejected because
it is a global feature: Cargo feature unification turns it on for every crate
in the build (rhai's serde support, sqlx's JSON, axum), it changes how
`serde_json::Number` behaves for everyone, and JavaScript clients would still
parse those numbers into doubles. Strings are explicit, survive JavaScript,
and match the phase 2 requirement to validate Currency as decimal strings.

- Reads: Currency columns are selected as `"col"::text` so `row_to_json`
  emits strings. One helper (`select_columns(meta)`) builds the column list for
  every read path.
- Writes: Currency accepts a string or a JSON number; both are parsed with
  `rust_decimal::Decimal::from_str` (a number is parsed from its JSON text, so
  no float arithmetic happens server side). Invalid values are a validation
  error. Values are rounded to the field's precision before binding.
- Rhai: the `rhai/decimal` feature is enabled (it uses `rust_decimal`), so
  Decimal has `+ - * /`, comparisons, `round`, `abs`, etc. Currency fields are
  converted to `Decimal` before a hook runs and back to strings afterwards.
  Extra helpers: `decimal("1.10")`, `round_money(value, places)` using the
  field policy, `loom_db_add_value` takes a Decimal.
- Rounding policy, in metadata: `DocFieldMeta.precision` (existing, default
  **2** for Currency) and `DocFieldMeta.rounding`, falling back to
  `Meta.rounding`, falling back to **`half_up`** (commercial rounding).
  `half_even` (banker's) is available. Half-up is the default because it is
  what invoices and tax authorities in most jurisdictions expect; banker's
  rounding is better for long statistical sums and is opt-in.
- Storage stays `NUMERIC(18, 6)`: no migration for existing sites; values
  are rounded to the field precision on write.
- `rust_decimal` is MIT licensed (AGPL compatible).

### 3.4 Script safety

- **`loom_db_sql` removed by default.** It is only registered when site
  config `allow_script_sql = true`, and even then only for scripts whose
  source is an app file on disk (trusted, version controlled), never for
  scripts stored in the database (which is where AI-proposed scripts land in
  phase 3). The query is run in a `READ ONLY` sub-transaction
  (`SET TRANSACTION READ ONLY` via a savepoint is not possible, so it runs as
  `SELECT … FROM (…)` with `statement_timeout`) and system tables (`__*`) are
  refused.
- **All other DB helpers go through the controller** and therefore apply the
  calling user's role permissions, `if_owner`, user permissions (row level)
  and permlevel field stripping. Writes run the full lifecycle (hooks,
  validation, docstatus rules).
- **Elevation is explicit.** A hook that must write something the user cannot
  (e.g. a ledger entry) calls `loom_db_insert(doc, #{ ignore_permissions: true })`.
  This is only honoured for app-file scripts; for database-stored scripts it
  raises an error. Phase 3 relies on this so an AI-proposed script cannot
  escalate privileges.
- **Limits** (site-config overridable): 1,000,000 operations, 5 s wall clock
  (`on_progress` deadline check), 100 DB calls per script run, 1 MB strings,
  10k-element arrays/maps, call depth 32. Rhai has no heap cap; the size limits
  bound memory indirectly. This is documented as a known limitation.
- **Execution off the runtime**: `spawn_blocking` + channel broker (3.1) for
  hooks, `/api/method` scripts and queue jobs.
- `loom_call` rejects app/method names that are not `[a-z0-9_]+`.

### 3.5 Identifiers

- `loom_core::ident` module:
  - `quote_ident(name) -> String`: `"` + name with `"` doubled + `"`. Used for
    every identifier in every SQL string. Validation is the real defence;
    quoting is defence in depth.
  - `validate_fieldname`: `^[a-z][a-z0-9_]{0,62}$`, not a standard field
    name, not a Postgres reserved keyword (list from the Postgres docs,
    Appendix C, reserved column).
  - `validate_doctype_name`: `^[A-Za-z][A-Za-z0-9 ]{0,60}$`, and the derived
    table name must satisfy the fieldname rule and not collide with `__*`
    system tables.
- Validation runs when a DocType is saved through the API, when it is synced
  from app files, and when a Customize Form adds fields. Invalid names are
  rejected with a message naming the field — never silently changed.
  Existing DocTypes loaded at startup that fail validation are refused with a
  clear startup error (silently loading them would keep the injection open).
- Runtime identifiers from requests and scripts (`fields`, filter keys,
  `order_by`, `get_value` fieldname, `set_value` field) are checked against the
  DocType's columns (meta fields with a column + standard fields). Unknown
  names are a 400 validation error instead of being interpolated.
- Audit: every `format!` that builds SQL in the workspace is reviewed and
  listed in `docs/fork/SQL_AUDIT.md`.

### 3.6 Order of commits (Phase 1)

1. `docs/fork/PLAN.md` (this file).
2. `ident` module + tests (pure, no behaviour change).
3. Runtime identifier checks in list/filter/order/get_value/set_value + quote
   everything; regression test for the `fields` injection.
4. DocType name/fieldname validation on save + role check on DocType
   create/update (N1).
5. Null binding fix (N4) + tests.
6. Thread `&mut PgConnection` through crud/child/naming/activity/engine
   (refactor only, still no transactions — tests unchanged).
7. Controller transactions + error propagation (N8) + rollback and naming
   concurrency tests.
8. Docstatus rules + amend (N2, N3) + tests.
9. Decimal money end to end + tests (0.1+0.2, 1,000-line invoice).
10. Script broker: spawn_blocking, DB helpers through the controller in the
    same transaction, permission tests, limits, `loom_db_sql` gating, `loom_call`
    path check.
11. Docs + `docs/fork/CHANGELOG.md`.

---

## 4. Phase 2 design (frontend)

- Move `frontend/` to `frontend-vue/` (kept until parity is confirmed); build
  the new app in `frontend/` with React 19, Vite, strict TS, Tailwind v4,
  shadcn/ui, TanStack Router/Query/Form/Table/Virtual, zod, Zustand, Recharts.
- Layout as specified in the brief (`src/routes`, `src/features/<area>`,
  `src/components/ui`, `src/lib/api`, `src/lib/meta`, `src/stores`).
- API types are generated from Rust with **`ts-rs`** (MIT): `#[derive(TS)]` on
  `Meta`, `DocFieldMeta`, `DocPermMeta`, `FieldType`, `Workflow`, changeset types;
  `cargo test -p loom_core export_bindings` writes `frontend/src/lib/api/generated/`.
  ts-rs is chosen over specta because it needs no runtime and only derives.
- Metadata drives everything: `lib/meta/schema.ts` (Meta → zod),
  `lib/meta/columns.ts` (Meta → TanStack Table columns), a field-control
  registry keyed by `FieldType`.
- Parity checklist in `docs/fork/FRONTEND_PARITY.md`.
- Smoke tests: Vitest + Testing Library for the metadata → zod/columns logic
  and DocForm rendering; Playwright for login, create/edit with a child
  table, submit/cancel against a running server.

## 5. Phase 3 design (AI building layer)

- `Changeset` core DocType (protected) with operations as typed JSON
  (`ChangesetOp` enum in Rust, schemars schema), diff text, SQL preview, test
  results, status `Draft → Approved → Applied → RolledBack` (plus `Rejected`).
- `loom_core::changeset`: `validate`, `preview` (dry run: apply inside a
  transaction and roll back, capturing SQL), `apply` (one transaction, stores
  a snapshot of each touched DocType's previous meta and script for rollback),
  `rollback` (restores snapshots; drops tables/columns that the changeset
  created only with explicit confirmation, flagged as destructive).
- Tools in `loom_core::ai_tools` (one implementation, schemars-validated
  inputs, structured errors), used by the in-app agent and by `crates/loom_mcp`
  (rmcp, stdio + streamable HTTP, API-token auth, acts as the token's user;
  schema-changing tools require System Manager).
- Agent loop in `loom_api::assistant` with an `LlmProvider` trait; Anthropic
  Messages API implementation (streaming SSE); model and key from site config.
  Prompts in `crates/loom_api/prompts/` (versioned files). Session log tables.
  Limits on tokens, tool calls and cost per session from site settings.
- Script tests: each proposed script carries Rhai test cases run against
  sample data inside a rolled-back transaction; failing tests block approval.
- Guardrails: core and `protected: true` DocTypes cannot be touched; record
  data returned to the model is wrapped and labelled as untrusted data.
- E2E test with a mocked provider replaying a recorded gym transcript.

## 6. Phase 4

Docs for all of the above, `examples/gym/`, benchmarks (`cargo bench` with
criterion against the test database: list of 100k rows, save with 500 child
rows), security review in `docs/fork/SECURITY.md` (auth on every route,
CSRF/CORS, argon2 passwords, upload limits, sandbox escapes, prompt injection).

## 7. Risks

- **Build resources.** This server has 2 CPUs and 7 GB RAM; a full workspace
  build (wasmtime, sqlx, axum) is slow. Tests run with `--jobs 2`.
- **The transaction refactor touches every DB function signature**; it is done
  as a pure refactor commit first so behaviour changes are reviewable on their own.
- **Error propagation is a behaviour change**: scripts that relied on silent
  failure of DB helpers will now fail the save.
- **Identifier validation can refuse existing DocTypes** with names that were
  previously accepted. Startup reports every offending name at once.
- **Currency as strings** changes the API contract for Currency fields
  (numbers → strings). The Vue frontend is updated in the same commit.
