# Fork changelog

All changes on top of upstream Loom (`08d59c2`, AGPL-3.0, by Shridar
Patil). Newest phase first.

## Phase 3 — AI building layer (in progress)

Done:
- `Meta.protected` and JSON Schemas (schemars) for DocType metadata.
- Migrations plan their SQL before running it (used for previews).
- Changesets (`loom_core::changeset`, core `Changeset` DocType): typed
  operations, validation, diff + SQL preview, destructive-change flags,
  script tests on a rolled-back transaction, approve (tests must pass) →
  apply in one transaction with snapshot → rollback. 4 integration tests.
- Tool layer (`loom_core::ai`): 13 schema-validated tools acting as the
  calling user.

Left:
- Tests for the tool layer.
- Changeset API routes and registry reload on `loom_meta_changed`.
- Assistant: LLM provider trait, Anthropic Messages API (streaming),
  agent loop with token/tool-call/cost limits, versioned prompts in
  `crates/loom_api/prompts/`, session logging, replay provider, mocked
  end-to-end gym test.
- `crates/loom_mcp` (rmcp server over the same tools) + Claude Desktop config.
- Chat panel and changeset card in the frontend.
- Phase 4 (docs, `examples/gym`, benchmarks, security review).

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
