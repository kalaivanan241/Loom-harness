# Rhai Scripting

Rhai is the embedded scripting language for hooks, validations, and API methods. It's sandboxed, fast, and requires no external runtime.

## DocType Scripts

Place a `.rhai` file next to the DocType JSON:

```
my_app/doctypes/employee/
├── employee.json
└── employee.rhai
```

### Hook Events

```rhai
fn before_insert(doc) {
    // Runs before a new document is inserted
    doc
}

fn validate(doc) {
    // Runs before save (insert or update)
    if doc.email == "" {
        throw("Email is required");
    }
    doc
}

fn before_save(doc) {
    // Runs before DB write
    doc.full_name = doc.first_name + " " + doc.last_name;
    doc
}

fn on_update(doc) {
    // Runs after update
}

fn on_submit(doc) {
    // Runs after submit (docstatus 0 → 1)
}

fn before_cancel(doc) {
    // Runs before cancel
}

fn on_trash(doc) {
    // Runs before delete
}
```

### Execution Order

**Insert:** `before_insert` → `validate` → `before_save` → DB INSERT → `after_insert` → `after_save`

**Update:** `before_save` → `validate` → DB UPDATE → `on_update` → `after_save`

**Submit:** `before_submit` → `validate` → DB UPDATE → `on_submit`

**Cancel:** `before_cancel` → DB UPDATE → `on_cancel`

**Delete:** `on_trash` → DB DELETE

**Amend:** copies the cancelled document, then runs the Insert hooks on the new draft

Every operation, including all its hooks, runs in **one database
transaction**. If any hook throws — even `after_save`, after the rows are
written — everything the operation did is rolled back, including documents
the script itself inserted or changed. See [Transactions](transactions.md).

Hooks always receive the whole document: on update the request is merged
onto the stored document first, and every child table is present (an empty
list when there are no rows).

## Loom API

Available in all scripts:

### Database

Database functions act **as the user who triggered the script**. Role
permissions, field-level permissions (`permlevel`) and row-level user
permissions apply exactly as they do for the REST API: a document the user
cannot read raises an error, and fields they cannot see are missing from
the result. Writes go through the full document lifecycle (hooks,
validation, submitted-document rules) inside the current transaction.

Errors raise script errors, so the hook fails and the operation rolls back.

```rhai
let doc = loom_db_get_doc("Employee", "EMP-001");

let name = loom_db_get_value("Employee", #{ department: "Engineering" }, "employee_name");

let employees = loom_db_get_all("Employee", #{
    filters: #{ status: "Active" },
    fields: ["employee_name", "department"],
    order_by: "creation desc",
    limit: 20,
});

loom_db_set_value("Employee", "EMP-001", "status", "Inactive");

// Atomic increment of a number field (no hooks run; permission and
// docstatus checks still apply)
loom_db_add_value("Leave Allocation", "LA-001", "used_leaves", 1);

let exists = loom_db_exists("Employee", #{ email: "john@example.com" });

let count = loom_db_count("Employee", #{ status: "Active" });

let new_doc = loom_db_insert(#{
    doctype: "Todo",
    title: "Follow up",
    status: "Open",
});

loom_db_delete("Todo", "TODO-123");
```

#### Writing what the user cannot

A hook sometimes has to write a record the user has no permission for (a
ledger entry, an audit row). Pass `ignore_permissions` as a last argument:

```rhai
loom_db_insert(#{ doctype: "GL Entry", account: "Sales", credit: doc.grand_total },
               #{ ignore_permissions: true });
loom_db_set_value("Stock Bin", bin, "reserved", qty, #{ ignore_permissions: true });
```

This is only honoured for scripts shipped in an app's files. Scripts stored
in the database — written in Customize Form or proposed by the assistant —
always run with the user's permissions and get an error instead.

#### Raw SQL

`loom_db_sql(query, params)` is **disabled by default**. A site can enable it
for app-file scripts with `"allow_script_sql": true` in `site_config.json`;
it is never available to scripts stored in the database. When enabled it
runs on its own read-only transaction with a 2-second statement timeout,
cannot see the current operation's uncommitted changes, and refuses
queries that mention system tables (`__*`) or contain `;`. Prefer
`loom_db_get_all`, which applies permissions.

### Money (Currency fields)

Currency fields reach scripts as exact `Decimal` values, not floats:

```rhai
fn before_save(doc) {
    let total = decimal(0);
    for line in doc.items {
        total += line.rate * line.qty;          // Decimal × integer is exact
    }
    doc.grand_total = round_money(total, 2);    // half-up
    doc.check = decimal("0.1") + decimal("0.2") == decimal("0.3");  // true
    doc
}
```

| Function | Result |
|---|---|
| `decimal("12.30")`, `decimal(12)`, `decimal(0.1)` | a `Decimal` (a float goes through its shortest text form, so `decimal(0.1)` is exactly 0.1) |
| `round_money(d, places)` | half-up rounding ("commercial") |
| `round_money_even(d, places)` | half-even rounding ("banker's") |

A Decimal written back to a Currency field is rounded to that field's
precision and rounding mode when it is saved. See [Money](money.md).

### Session

```rhai
let user = loom_session_user();       // "john@example.com"
let roles = loom_session_roles();     // ["All", "Employee"]
```

### Permissions

```rhai
let can_read = loom_has_permission("Employee", "read");  // true/false
loom_check_permission("Employee", "write");               // throws if denied
```

### Utilities

```rhai
throw("Validation error message");
log("Debug message");
msgprint("Info message for the user");

let today_str = today();                    // "2026-03-15"
let now_str = now();                        // ISO 8601 datetime
let days = date_diff("2026-03-15", "2026-03-01");  // 14
let next_week = loom_add_days("2026-03-15", 7);    // "2026-03-22"
let next_month = loom_add_months("2026-03-15", 1); // "2026-04-15"
```

### Background Jobs

```rhai
// Default queue
loom_enqueue("my_app.send_email", #{ to: "user@example.com" });

// Named queue with priority
loom_enqueue("my_app.heavy_report", #{ id: "RPT-001" }, #{
    queue: "long",
    priority: 5,
});
```

### Call Other Methods

```rhai
let result = loom_call("my_app.get_balance", #{ employee: "EMP-001" });
```

## Whitelisted API Methods

Place scripts in `api/`:

```
my_app/api/get_leave_balance.rhai
```

```rhai
fn main(params, loom) {
    loom_check_permission("Leave Application", "read");

    let balance = loom_db_get_value("Leave Allocation", #{
        employee: params.employee,
    }, "remaining_leaves");

    #{ balance: balance }
}
```

Call via HTTP:

```bash
POST /api/method/my_app.get_leave_balance
Content-Type: application/json

{"employee": "EMP-001"}
```

## Client Scripts

Client scripts run in the browser and add UI behavior to DocType forms and list views. Place a `.client.js` file next to the DocType JSON:

```
my_app/doctypes/todo/
├── todo.json
└── todo.client.js
```

### loom.validate

Run validation before save. Return a string to block the save and show an error.

```javascript
loom.validate = function(doc) {
  if (!doc.title || doc.title.trim() === "") {
    return "Title is required";
  }
};
```

### loom.add_button

Add custom action buttons to the form view, list view, or both.

```javascript
loom.add_button(label, callback, options)
```

| Parameter | Type | Description |
|-----------|------|-------------|
| `label` | string | Button text |
| `callback` | function | Called with `doc` (form) or `selectedRows` (list) |
| `options.variant` | string | `"primary"`, `"secondary"`, etc. |
| `options.view` | string | `"form"`, `"list"`, or `"both"` (default: `"both"`) |

```javascript
// Form only — receives the current document
loom.add_button("Approve", function(doc) {
  doc.status = "Approved";
}, { variant: "primary", view: "form" });

// List only — receives selected rows
loom.add_button("Bulk Close", function(selectedRows) {
  alert("Closing " + selectedRows.length + " items");
}, { view: "list" });

// Both views
loom.add_button("Print", function(docOrRows) {
  // ...
}, { view: "both" });
```

### loom.on_change

React to field value changes (form view):

```javascript
loom.on_change = function(fieldname, value, doc) {
  if (fieldname === "quantity" || fieldname === "rate") {
    doc.amount = (doc.quantity || 0) * (doc.rate || 0);
  }
};
```

### How Client Scripts Are Loaded

Client scripts are stored in the `__customization` table and served as part of the DocType meta response (`GET /api/doctype/{name}`). The frontend evaluates them when the form or list view mounts.

Client scripts are synced from `.client.js` files to the database by `loom migrate` (and `loom install-app`, which runs migrate internally). In developer mode, saving a `.client.js` file also triggers an automatic reload into the database without restarting the server.

## Sandbox Limits

Scripts run on a background thread pool, never on the server's async
workers, so a slow script does not stall other requests. Each run is
limited:

| Limit | Default | `site_config.json` key |
|-------|---------|------------------------|
| Operations | 1,000,000 | `script_max_operations` |
| Wall clock (including database time) | 5 s | `script_timeout_ms` |
| Database calls per run | 100 | `script_max_db_calls` |
| Nesting (a hook saving a document whose hook saves another…) | 8 levels | — |
| Max expression depth | 64 | — |
| Max call stack depth | 32 | — |
| Max string size | 1 MB | — |
| Max array / map size | 10,000 | — |
| Raw SQL | off | `allow_script_sql` (app-file scripts only) |
| Filesystem / network access | none | — |

Rhai has no heap limit; the size limits above bound memory indirectly.
