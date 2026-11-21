# Frontend parity: Vue (`frontend-vue/`) → React (`frontend/`)

Checked against the Vue app page by page. ✅ = works in the React app and is
covered by a test where noted (`e2e:` Playwright against a running server,
`unit:` Vitest). `frontend-vue/` stays in the repository until parity is
confirmed by the project owner.

## Shell

| Item | Status | Notes |
|---|---|---|
| Login with redirect back to the requested page | ✅ e2e | Same-site redirects only. The page no longer prints the default credentials. |
| Session guard on every `/app` route | ✅ e2e | `beforeLoad` on `/app`; 401 → login. |
| Navbar: brand/logo, search, user menu, log out | ✅ | Search opens the command palette. The Vue bell and "Help" placeholders (no behaviour) are not carried over. |
| Command palette (Ctrl/Cmd+K) | ✅ e2e | Apps, lists, "New …", Report Builder, DocType builder, permissions. |
| Sidebar: current app detection, workspace items, collapse | ✅ | Same detection rules (app route, DocType module, workspace route). Collapse state persists. |
| Theme: site branding (`/api/config/theme`) | ✅ | Primary colour, font, radius, logo, brand name. |
| Light / dark / system mode | ✅ e2e | New: the Vue app had no dark mode. |
| Toasts | ✅ | sonner. |
| Realtime updates over `/ws` | ✅ e2e | `doc_update` invalidates the DocType's queries; lists and open documents refresh. |
| Plugin pages (`/api/plugins/pages`) | ✅ | **Contract change:** a bundle exports `mount(el, { navigate })` (framework-neutral) instead of a Vue component. |
| Keyboard: skip link, focus rings, Ctrl+S to save, Enter opens list rows | ✅ | |

## Desk / workspaces

| Item | Status | Notes |
|---|---|---|
| Home: installed apps grid | ✅ e2e | |
| App workspace: shortcut icons (display modes) | ✅ | |
| Dashboard widgets: number, shortcut, chart (bar h/v, line, donut) | ✅ e2e | Recharts. Counts and groupings come from the new `GET /api/aggregate/:doctype` instead of downloading 10,000 rows. Widgets can also **sum** a field. |
| Customize dashboard: add / edit / remove / width, saved per user | ✅ e2e | Same settings key `dashboard:<app>`. |
| `/app/<name>` resolves to app workspace, plugin page or list | ✅ | |

## List view (`<DocList>`)

| Item | Status | Notes |
|---|---|---|
| Columns from `in_list_view`, status badges, docstatus badge | ✅ | |
| Server-side sort by any column | ✅ e2e | |
| Standard filters + any field/operator filter | ✅ e2e | Operators: =, !=, <, >, ≤, ≥, contains, in, between, is set/empty. |
| Search | ✅ | |
| Pagination with total count, page size 20/50/100/500 | ✅ | Virtualised rows above 60 rows per page (TanStack Virtual). |
| List state in the URL (page, size, sort, filters, columns, view) | ✅ e2e | zod-validated search params. |
| Column picker | ✅ | New. |
| Bulk select, delete, export CSV | ✅ | |
| Saved views (save, default, delete, apply) | ✅ | Same settings key `list_view:<doctype>`. |
| Client-script buttons (list / both) | ✅ | |
| Edit DocType / Customize / Permissions links for admins | ✅ | Under "Setup". |

## Form (`<DocForm>`)

| Item | Status | Notes |
|---|---|---|
| Tabs → sections → columns, collapsible sections | ✅ e2e | |
| A control for every FieldType (registry) | ✅ | Data, Text types, Code, JSON, Int, Float, Percent, Currency (exact string), Check, Select, Link (async combobox + open link), Date, Datetime, Time, Color, Attach, AttachImage, Password, DynamicLink. `registerFieldControl()` adds new types. |
| Child tables as editable grids | ✅ e2e | Add, delete selected, drag to reorder, full-row editor dialog, arrow-key/Enter navigation. |
| Mandatory, `mandatory_depends_on`, `depends_on`, `read_only_depends_on`, `set_only_once`, `read_only` | ✅ unit | zod schema generated from metadata. Conditions are evaluated by a safe expression evaluator (no `eval`/`new Function`). |
| Field-level permissions (permlevel read/write) | ✅ | |
| fetch_from preview when a Link changes | ✅ | Server stays authoritative. |
| Client scripts: validate, on_change, add_button | ✅ | `on_change(fieldname, value, doc)` as documented (the Vue app passed `(doc, fieldname)`). |
| Create / Save (changed fields only) | ✅ e2e | |
| Submit / Cancel / Delete with confirmations | ✅ e2e | |
| Amend | ✅ e2e | New (backend added in Phase 1). |
| Editable-after-submit fields | ✅ | New (`allow_on_submit`). |
| Activity timeline and comments | ✅ e2e | |
| Reload on realtime change when not dirty | ✅ | |
| Unsaved-changes guard on navigation / tab close | ✅ | New. |

## Tools

| Item | Status | Notes |
|---|---|---|
| Report Builder: DocType, columns, filters, order, limit, CSV | ✅ | |
| DocType Builder: settings, naming, sections/tabs, 1–3 columns, drag & drop, field properties, permissions, create & edit | ✅ e2e | Field names are checked with the server's rules as you type. Currency precision and rounding are editable. |
| Customize Form: hidden/mandatory/read-only/default overrides, client and server scripts, export, reset | ✅ | |
| Role Permission Manager: by DocType (override/reset) and by role | ✅ | |

## Tests

- `npm run typecheck` — strict TypeScript, 0 errors.
- `npm test` — Vitest: metadata → zod schema, safe condition evaluator.
- `npm run test:e2e` (or `e2e/run-local.sh`) — Playwright: login, wrong
  password, create + edit with child table, submit/cancel/amend, list URL
  state, realtime, comments, command palette, DocType builder (create and
  validation), dashboard widget, dark mode.
