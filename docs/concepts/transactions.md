# Transactions

Every document operation — insert, update, delete, submit, cancel and
amend — runs inside **one Postgres transaction**. It covers:

- the document row and all child-table rows (and grandchildren)
- the naming-series counter that produced the document's name
- the activity log entry
- workflow state and docstatus changes
- everything hooks and scripts write during the operation, including other
  documents they insert, update or delete
- background jobs the scripts enqueue (they exist only if the operation
  commits)

If any step fails — a validation, a link check, a hook that throws, even
`after_save` after the rows are written — the whole transaction rolls back
and nothing the operation did is left behind. Realtime events are published
only after the commit.

## Naming series

A series counter (`INV-#####`) is incremented with an atomic
`INSERT … ON CONFLICT DO UPDATE … RETURNING` inside the document's
transaction. The counter row stays locked until the transaction ends, so:

- names are unique under any concurrency
- numbering is **gapless**: a rolled-back insert returns its number
- concurrent inserts of the *same* series wait for each other; different
  series do not

## Concurrent edits

An update locks the document row (`SELECT … FOR UPDATE`) before reading it,
so two saves of the same document run one after the other instead of
overwriting each other's child rows.

## Using it from Rust

The public controller functions (`controller::insert`, `update`, `delete`,
`submit`, `cancel`, `amend`) each begin and commit their own transaction.
To make several operations succeed or fail together, begin a transaction
yourself and call the `*_in` variants with it:

```rust
let mut tx = ctx.pool().begin().await?;
let order = controller::insert_in(&mut tx, &ctx, &order_meta, &mut order_doc, hooks).await?;
controller::submit_in(&mut tx, &ctx, &order_meta, order["id"].as_str().unwrap(), hooks).await?;
tx.commit().await?;
```

All lower-level functions (`crud`, `child`, `naming`, `activity`) take
`&mut PgConnection`, which a transaction dereferences to.

## Scripts

Scripts are synchronous; the transaction belongs to the async caller. A
script therefore runs on Tokio's blocking pool, and each `loom_db_*` call
it makes is sent over a channel to the caller, which runs it on the
transaction and sends the result back. No runtime worker ever blocks on a
script, and every script write is part of the operation.

## Docstatus rules

| docstatus | Update | Delete | Submit | Cancel | Amend |
|---|---|---|---|---|---|
| 0 Draft | yes | yes | yes | — | — |
| 1 Submitted | only `allow_on_submit` fields | no (cancel first) | — | yes | — |
| 2 Cancelled | no | yes | — | — | yes |

`docstatus` itself only changes through submit, cancel and amend. Amend
copies a cancelled document (with its child rows) into a new draft named
`{name}-1`, `-2`, … with `amended_from` pointing at the original.
