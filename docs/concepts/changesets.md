# Changesets

A **changeset** is a reviewable bundle of changes to a site's apps:
DocTypes, fields, permissions, scripts, workspaces and dashboards. The
assistant and MCP clients never change a site directly — they write
changesets, and a System Manager decides what is applied.

Changesets are documents of the core `Changeset` DocType (`CS-#####`), so
they have a list, a form, permissions and an activity log like everything
else. The review screen is `/app/Changeset/<name>`.

## Lifecycle

```
             run tests         approve            apply
  Draft ───────────────▶ Draft ───────▶ Approved ───────▶ Applied
    │  (tests_passed)          │             │                 │
    │                          │ reject      │ reject          │ rollback
    ▼                          ▼             ▼                 ▼
 (edit operations)          Rejected      Rejected        Rolled Back
```

| Step | Who | What happens |
|---|---|---|
| **Draft** | anyone allowed to propose (System Manager) | Operations are added (one tool call or `PUT /operations` at a time). Each addition is validated against the site *with the earlier operations applied* — names, fieldnames, link and table targets, protected DocTypes — and the diff, SQL and destructive flags are recomputed. Editing operations clears the test results. |
| **Run tests** | System Manager | Every script's tests run against the changeset in a transaction that is always rolled back (see below). Results are stored on the changeset. |
| **Approve** | System Manager | Only a draft with operations, and — if it contains scripts — whose tests have passed. Records `approved_by`. |
| **Apply** | System Manager | One transaction: snapshot of everything it will touch, DDL, DocType definitions, scripts, app config. Destructive changes need `confirm_destructive`. On commit, every server process reloads its DocTypes and scripts (`NOTIFY loom_meta_changed`) and open desks refresh. If any step fails, nothing is applied. |
| **Rollback** | System Manager | One transaction, from the snapshot: DocType definitions, scripts and app config return to what they were. Tables the changeset created and columns it added are dropped, so a rollback that would lose data also needs `confirm_destructive`. A dropped column comes back empty when rolling back a field removal. |
| **Reject** | System Manager | A draft or approved changeset can be rejected; it stays for the record. |
| **Draft again** | System Manager | Rolled Back and Rejected are final: a changeset is never applied twice. *Draft again* (`POST /draft-again`) copies its operations, title and assistant session into a new draft, validated against the site as it is now; it is tested, approved and applied like any other. The old one stays for the record. |

## Operations

Each operation is JSON with an `op` tag. JSON Schemas for all of them come
from the Rust types (`schemars`), so the tools validate input before
anything is stored.

| `op` | Fields | Destructive? |
|---|---|---|
| `create_doctype` | `doctype` (full definition) | no |
| `update_doctype` | `doctype` (full replacement) | if it removes fields or changes a column's type |
| `delete_doctype` | `name` | yes — drops the table |
| `add_field` | `doctype`, `field`, `after?` | no |
| `update_field` | `doctype`, `field` | if the column type changes |
| `remove_field` | `doctype`, `fieldname` | yes — drops the column |
| `set_permissions` | `doctype`, `permissions` | no |
| `set_script` | `doctype`, `script`, `tests` | no |
| `set_workspace` | `app` (name, title, icon, colour, modules, shortcuts) | no |
| `set_dashboard` | `app`, `widgets` | no |

Core DocTypes (`DocType`, `User`, `Role`, `Changeset`) and DocTypes marked
`"protected": true` cannot be touched by any operation.

## Script tests

Every `set_script` carries tests. A test inserts a document and checks the
result:

```json
{
  "name": "active members need a plan",
  "setup": [ { "doctype": "Gym Plan", "doc": { "plan_name": "Monthly", "monthly_fee": "40" } } ],
  "doc": { "full_name": "Ana", "status": "Active" },
  "expect_error": "needs a membership plan"
}
```

- `setup` records (each with its `doctype`) are inserted first, e.g. the
  plan a member links to. The test's own `doctype` defaults to the
  script's DocType.
- `expect` checks values on the saved document; Currency is compared as a
  decimal, so `"40"` equals `"40.00"`.
- `expect_error` passes if the insert fails with a message containing it.

Tests run with the changeset applied, inside a transaction that is rolled
back at the end, each test in its own savepoint — the site's data and
schema are never changed. They use the normal script limits.

## Diff and SQL preview

Before anything is approved, the review screen shows:

- a readable **diff** (`+ DocType Gym Member`, `+ status Select [Active,
  Expired]`, `~ amount: Float → Currency`, `- notes  [DESTRUCTIVE: column
  dropped]`)
- the exact **SQL** the migration will run (`CREATE TABLE`, `ALTER TABLE`,
  indexes), produced by the same planner that runs it
- **test results**, per script and test

## HTTP API

All routes need a System Manager.

| Route | |
|---|---|
| `GET /api/changeset/:name` | the changeset with diff, SQL, destructive flag, test results and the apps it creates |
| `PUT /api/changeset/:name/operations` | replace a draft's operations (`{ "operations": [...] }`) |
| `POST /api/changeset/:name/test` | run the script tests |
| `POST /api/changeset/:name/approve` | approve |
| `POST /api/changeset/:name/reject` | reject |
| `POST /api/changeset/:name/apply` | apply (`{ "confirm_destructive": true }` when needed) |
| `POST /api/changeset/:name/rollback` | roll back (`{ "confirm_destructive": true }` when needed) |
| `POST /api/changeset/:name/draft-again` | a new draft with a rolled-back or rejected changeset's operations |

Changesets are created by the tools (`propose_*`) or like any document
(`POST /api/resource/Changeset`).

## Keeping the result

An applied changeset lives in the site's database. To version it or move it
to another site, export the app to files:

```sh
loom export-app gym --out apps/gym
```

See [`examples/gym`](../../examples/gym/README.md) for an app built this way.
