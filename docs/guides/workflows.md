# Workflows

Workflows define state machines for submittable documents. They control who can transition a document between states.

## Defining a Workflow

Add a `workflow` field to your DocType JSON:

```json
{
  "name": "Leave Application",
  "module": "HR",
  "is_submittable": true,
  "workflow": {
    "name": "Leave Approval",
    "document_type": "Leave Application",
    "is_active": true,
    "states": [
      { "state": "Draft", "doc_status": 0 },
      { "state": "Pending Approval", "doc_status": 0, "allow_edit": "HR Manager" },
      { "state": "Approved", "doc_status": 1 },
      { "state": "Rejected", "doc_status": 0 },
      { "state": "Cancelled", "doc_status": 2 }
    ],
    "transitions": [
      { "state": "Draft", "action": "Submit", "next_state": "Pending Approval", "allowed": "Employee" },
      { "state": "Pending Approval", "action": "Approve", "next_state": "Approved", "allowed": "HR Manager" },
      { "state": "Pending Approval", "action": "Reject", "next_state": "Rejected", "allowed": "HR Manager" },
      { "state": "Approved", "action": "Cancel", "next_state": "Cancelled", "allowed": "HR Manager" }
    ]
  },
  "fields": [
    { "fieldname": "workflow_state", "label": "Workflow State", "fieldtype": "Data" },
    ...
  ]
}
```

## How It Works

- A workflow action ("Approve", "Reject"…) moves the document from its `workflow_state` to the transition's `next_state`. If that state's `doc_status` is 1 the draft is submitted, if 2 it is cancelled; otherwise only the state changes.
- Actions are taken from the form's **Actions** menu, which replaces Submit and Cancel under an active workflow, through `POST /api/resource/{doctype}/{name}/workflow`, or by a plugin with `ctx.docs.applyWorkflowAction`. All three use the same server code.
- The server decides which actions a user can take (`GET /api/resource/{doctype}/{name}/workflow`). The desk only shows what it returns.
- Actions that submit or cancel ask for confirmation. Every action can carry a comment, and each one is recorded in the document's timeline.
- The plain Submit and Cancel endpoints go through transitions named "Submit" and "Cancel".
- If no workflow is defined, submit/cancel work normally (just docstatus)

## Transition rules

A user can take a transition when all of these hold:

- **Role:** they have the role in `allowed`.
- **Condition:** `condition`, if set, is a Rhai expression over `doc` (with its child rows; Currency fields are exact decimals) and `user`, and it is true. For example `doc.amount <= 1000` or `user != doc.owner`. A condition that fails to evaluate, or isn't a boolean, never allows the transition.
- **Self-approval:** with `"allow_self_approval": false`, the document's creator can't take it, so someone else must approve. Unset means allowed, as in Frappe; Administrator is never refused.
- **Permissions:** their role permissions on the DocType allow the result (submit, cancel, or write for a state-only move).

When several transitions share an action name from one state (Approve for different roles or conditions), the first that passes is used.

```json
{ "state": "Pending Approval", "action": "Approve", "next_state": "Approved",
  "allowed": "Expense Approver", "allow_self_approval": false, "condition": "doc.amount <= 5000" }
```

## Key Points

- Add a `workflow_state` field to your DocType to store the current state
- The first state in the `states` array is the initial state
- `doc_status` maps states to docstatus: 0 (Draft), 1 (Submitted), 2 (Cancelled)
- `allowed` specifies which role can perform the transition
- `allow_edit` on a state specifies which role can edit the document in that state
