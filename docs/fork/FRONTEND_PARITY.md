# Frontend parity: Vue → React (`frontend/`)

The Vue desk (`frontend-vue/`) was checked against the React app page by
page. Every item below works in the React app and has a test that covers
it, so `frontend-vue/` has been removed. It is in the git history before
that commit if it's ever needed.

Tests: `e2e/<spec>` is Playwright against a running server
(`frontend/e2e/`); `unit:` is Vitest. The demo app the specs use is
`frontend/e2e/demo-app` (its "Demo Kitchen Sink" DocType has every field
type and layout rule).

## Shell

| Item | Notes | Test |
|---|---|---|
| Login with redirect back to the requested page | Same-site redirects only. The page no longer prints the default credentials. | `parity-shell`: login returns to the page that was asked for; `smoke`: wrong password |
| Session guard on every `/app` route | `beforeLoad` on `/app`; 401 → login. | `parity-shell`: navbar (after logging out, `/app` goes to login) |
| Navbar: brand/logo, search, user menu, log out | Search opens the command palette. The Vue bell and "Help" placeholders (no behaviour) are not carried over. | `parity-shell`: navbar |
| Command palette (Ctrl/Cmd+K) | Apps, lists, "New …", Report Builder, DocType builder, permissions. | `parity`: command palette |
| Sidebar: current app detection, workspace items, collapse | Same detection rules (app route, DocType module, workspace route). Collapse state persists. | `parity-shell`: sidebar |
| Theme: site branding (`/api/config/theme`) | Primary colour, font, radius, logo, brand name. | `parity-shell`: site branding |
| Light / dark / system mode | New: the Vue app had no dark mode. | `parity`: theme can be switched to dark |
| Toasts | sonner. | `parity-form`, `parity-tools`: saves, deletes and errors assert their toasts |
| Realtime updates over `/ws` | `doc_update` invalidates the DocType's queries; lists and open documents refresh. | `parity`: realtime list; `parity-form`: realtime |
| Plugin pages (`/api/plugins/pages`) | **Contract change:** a bundle exports `mount(el, { navigate })` (framework-neutral) instead of a Vue component. | `parity-shell`: `/app/<name>` (an app page); `plugin-ui` |
| Keyboard: skip link, focus rings, Ctrl+S to save, Enter opens list rows | | `parity-shell`: keyboard; `parity-form`: unsaved changes (Ctrl+S) |

## Desk / workspaces

| Item | Notes | Test |
|---|---|---|
| Home: installed apps grid | | `smoke`: login shows the installed apps |
| App workspace: shortcut icons (display modes) | `display`: unset shows an item in both places, `"icons"` or `"sidebar"` in one. | `parity-shell`: shortcut icons; sidebar |
| Dashboard widgets: number, shortcut, chart (bar h/v, line, donut) | Recharts. Counts and groupings come from `GET /api/aggregate/:doctype` instead of downloading 10,000 rows. Widgets can also **sum** a field. | `parity-tools`: dashboard; `parity`: add a widget |
| Customize dashboard: add / edit / remove / width, saved per user | Same settings key `dashboard:<app>`. | `parity-tools`: dashboard; `parity`: add a widget |
| `/app/<name>` resolves to app workspace, plugin page or list | | `parity-shell`: `/app/<name>` |

## List view (`<DocList>`)

| Item | Notes | Test |
|---|---|---|
| Columns from `in_list_view`, status badges, docstatus badge | | `parity-list`: columns and badges |
| Server-side sort by any column | | `smoke`: list view |
| Standard filters + any field/operator filter | Operators: =, !=, <, >, ≤, ≥, contains, in, between, is set/empty. | `smoke`: list view; `parity-tools`: Report Builder (field/operator filter) |
| Search | The total and the pages count the search too. | `parity-list`: search |
| Pagination with total count, page size 20/50/100/500 | Virtualised rows above 60 rows per page (TanStack Virtual). | `parity-list`: pagination |
| List state in the URL (page, size, sort, filters, columns, view) | zod-validated search params. | `smoke`: list view; `parity-list`: pagination, column picker, saved views |
| Column picker | New. | `parity-list`: column picker |
| Bulk select, delete, export CSV | | `parity-list`: bulk select |
| Saved views (save, default, delete, apply) | Now list views (`/api/list-views`): table, board, gallery and timeline, shared or personal; older personal views move over. | `parity-list`: saved views; `list-views` |
| Client-script buttons (list / both) | | `parity-form`: client scripts |
| Edit DocType / Customize / Permissions links for admins | Under "Setup". | `parity-list`: Setup menu |

## Form (`<DocForm>`)

| Item | Notes | Test |
|---|---|---|
| Tabs → sections → columns, collapsible sections | | `parity-form`: every field type |
| A control for every FieldType (registry) | Data, Text types, Code, JSON, Int, Float, Percent, Currency (exact string), Check, Select, Link (async combobox + open link), Date, Datetime, Time, Color, Attach, AttachImage, Password, DynamicLink. `registerFieldControl()` adds new types. | `parity-form`: every field type (each one saved and read back) |
| Child tables as editable grids | Add, delete selected, drag to reorder, full-row editor dialog, arrow-key/Enter navigation. | `parity-form`: child table; `smoke`: child table |
| Mandatory, `mandatory_depends_on`, `depends_on`, `read_only_depends_on`, `set_only_once`, `read_only` | zod schema generated from metadata. Conditions are evaluated by a safe expression evaluator (no `eval`/`new Function`). | unit: `schema.test.ts`, `depends.test.ts`; `parity-form`: depends_on… |
| Field-level permissions (permlevel read/write) | | `parity-form`: field-level permissions |
| fetch_from preview when a Link changes | Server stays authoritative. | `parity-form`: depends_on… and the fetch_from preview |
| Client scripts: validate, on_change, add_button | `on_change(fieldname, value, doc)` as documented (the Vue app passed `(doc, fieldname)`). | `parity-form`: client scripts |
| Create / Save (changed fields only) | | `smoke`: create and edit; `parity-form`: realtime (saving writes only the edited field) |
| Submit / Cancel / Delete with confirmations | | `smoke`: submit, cancel, amend; `parity-form`: delete |
| Workflow actions | New: an Actions menu replaces Submit/Cancel under an active workflow; the server lists what the user can take. | `workflow` |
| Amend | New (backend added in Phase 1). | `smoke`: submit, cancel, amend |
| Editable-after-submit fields | New (`allow_on_submit`). | `parity-form`: after submit |
| Activity timeline and comments | | `parity`: activity timeline; `workflow` (actions in the timeline) |
| Reload on realtime change when not dirty | With unsaved edits the form keeps them and offers Reload. | `parity-form`: realtime |
| Unsaved-changes guard on navigation / tab close | New. | `parity-form`: unsaved changes |

## Tools

| Item | Notes | Test |
|---|---|---|
| Report Builder: DocType, columns, filters, order, limit, CSV | | `parity-tools`: Report Builder |
| DocType Builder: settings, naming, sections/tabs, 1–3 columns, drag & drop, field properties, permissions, create & edit | Field names are checked with the server's rules as you type. Currency precision and rounding are editable. | `parity`: DocType builder (create, and invalid fieldnames) |
| Customize Form: hidden/mandatory/read-only/default overrides, client and server scripts, export, reset | Reset keeps the Role Permission Manager's overrides. | `parity-tools`: Customize Form; `parity-form`: client scripts |
| Role Permission Manager: by DocType (override/reset) and by role | Offers every role the site knows (Role records and users' roles). | `parity-tools`: Role Permission Manager |

## Bugs the parity tests found (fixed)

- A list's total and page count ignored the search box.
- A new document with an empty JSON field could never be saved, and
  form-level validation errors were never shown, so the save failed
  silently.
- Another session's save threw away the form's unsaved edits.
- The row editor's labels pointed at the grid cell (duplicate ids), and
  Save showed for users without write permission.
- Customize Form compared overrides with the already-customized meta, so
  Reset didn't show the app's values; Reset also dropped the DocType's
  role-permission overrides.
- The Role Permission Manager offered only roles from the legacy `__user`
  table, not those of users on the User DocType.

## Running them

- `npx tsc -b --noEmit` and `npx vitest run` in `frontend/`.
- `PG_URL=… PORT=8813 bash frontend/e2e/run-local.sh` builds the desk and
  the server, starts a fresh site with the demo app, and runs every spec.
  CI runs it on pull requests, on main and nightly, and fails if any test
  is skipped.
