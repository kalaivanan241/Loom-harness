# Resource API

CRUD endpoints auto-generated for every DocType.

## List Documents

```
GET /api/resource/{doctype}
```

Query parameters:

| Param | Type | Description |
|-------|------|-------------|
| `filters` | JSON string | `[["status","=","Open"]]` or `{"status":"Open"}` |
| `fields` | JSON array or CSV | `["id","title","status"]` |
| `order_by` | string | `"modified desc"` |
| `limit` | integer | Max rows (default: 20) |
| `offset` | integer | Skip rows |
| `search_term` | string | Full-text search on name + title + search fields |

Example:

```bash
curl 'http://localhost:8000/api/resource/Todo?filters=[["status","=","Open"]]&limit=10'
```

Response:

```json
{
  "data": [
    { "id": "1", "title": "Buy groceries", "status": "Open" },
    { "id": "2", "title": "Call dentist", "status": "Open" }
  ]
}
```

## Get Document

```
GET /api/resource/{doctype}/{name}
```

```json
{
  "data": {
    "id": "1",
    "title": "Buy groceries",
    "status": "Open",
    "owner": "Administrator",
    "creation": "2026-03-15 10:00:00",
    "modified": "2026-03-15 10:00:00"
  }
}
```

## Create Document

```
POST /api/resource/{doctype}
Content-Type: application/json

{ "title": "New task", "status": "Open" }
```

Returns `201 Created` with the full document.

## Update Document

```
PUT /api/resource/{doctype}/{name}
Content-Type: application/json

{ "status": "Completed" }
```

Only send the fields you want to change.

## Delete Document

```
DELETE /api/resource/{doctype}/{name}
```

Returns `{ "message": "ok" }`.

## Submit Document

```
POST /api/resource/{doctype}/{name}/submit
```

Changes `docstatus` from 0 to 1. Only works on submittable DocTypes.

## Cancel Document

```
POST /api/resource/{doctype}/{name}/cancel
```

Changes `docstatus` from 1 to 2.

## Workflow Actions

```
GET /api/resource/{doctype}/{name}/workflow
```

The document's workflow state and the actions you can take on it now:

```json
{ "data": { "workflow": "Expense approval", "state": "Pending Approval", "doc_status": 0,
  "transitions": [{ "action": "Approve", "next_state": "Approved", "next_doc_status": 1 }] } }
```

An action is listed only if its transition allows one of your roles, its
condition holds, it isn't a self-approval the transition refuses, and your
document permissions allow it (submit to submit, cancel to cancel, write to
move a draft's state). The desk's Actions menu shows exactly this list.

```
POST /api/resource/{doctype}/{name}/workflow
{ "action": "Approve", "comment": "Within policy" }
```

Takes a workflow action, checked the same way again. It submits or cancels
when the next state says so. The action, the states it moved between and
the optional comment go in the document's activity.

## Fields only actions change

A document's `docstatus` changes only through submit, cancel and amend;
its `workflow_state`, under an active workflow, only through workflow
actions; and `amended_from` only by amending. Writing a different value,
in any form (`"1"` as well as `1`), is refused, for Administrator too.
Sending a value back unchanged is fine. A new document is a draft and
starts in the workflow's first state. A child row's `docstatus` is always
its parent's. Changesets change only through their own actions.

## Filter Operators

When using array-format filters `[field, operator, value]`:

| Operator | Description |
|----------|-------------|
| `=` | Equal |
| `!=` | Not equal |
| `>`, `>=`, `<`, `<=` | Comparison |
| `like` | SQL LIKE (`%pattern%`) |
| `not like` | SQL NOT LIKE |
| `in` | In array: `["status", "in", ["Open", "Draft"]]` |
| `not in` | Not in array |
| `between` | Range: `["date", "between", ["2026-01-01", "2026-12-31"]]` |
| `is` | Is NULL: `["field", "is", null]` |
| `is not` | Is not NULL: `["field", "is not", null]` |
