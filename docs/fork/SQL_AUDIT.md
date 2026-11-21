# SQL construction audit

Every place in the workspace that builds SQL text with `format!`, as of the
end of Phase 1. Values are always bound as parameters (`$1`, `$2`, …); the
only things interpolated are identifiers, operators chosen from fixed
lists, casts chosen from fixed lists, and integers.

Rules applied everywhere:

1. **Identifiers** go through `ident::quote_ident` (double-quoted, embedded
   `"` doubled).
2. **Identifiers from metadata** (DocType names → table names, fieldnames)
   are validated when the DocType is saved or loaded
   (`ident::validate_meta`: `^[a-z][a-z0-9_]{0,62}$`, no reserved words).
3. **Identifiers from a request or a script** (`fields`, filter keys,
   `order_by`, `get_value` fieldname, `set_value` field) must be a column of
   the DocType (`ident::check_column`) or, where no DocType is at hand, a
   plain snake_case identifier (`ident::check_identifier`). Anything else is
   a 400, not a cleaned-up name.
4. **Operators** come from `FilterOp::as_sql` (a fixed list); unknown
   operators are an error. **Casts** come from `sql_cast_for_key` (a fixed
   list). **LIMIT/OFFSET** are `u32`.

| Location | What is interpolated | Why it is safe |
|---|---|---|
| `loom_core/src/doctype/crud.rs` `insert_doc`, `update_doc` | table, column names, placeholders, casts | table from validated meta; columns filtered by `is_column`; all quoted |
| `crud.rs` `fetch_doc`, `delete_doc`, `get_count` | table | validated meta, quoted |
| `crud.rs` `get_list` | table, selected columns, search columns, ORDER BY, LIMIT/OFFSET | columns `check_column`ed; search columns from meta and `is_column`; `build_order_by` checks every field and allows only ASC/DESC; integers |
| `crud.rs` `parse_filters_into` | column, operator, cast, placeholders | `check_column`; `FilterOp`; fixed casts |
| `crud.rs` `row_json_sql` | alias, Currency column names (as identifiers and as `'key'` literals) | alias is a constant or a quoted table; column names from validated meta, quoted; the literal key also has `'` doubled |
| `crud.rs` `apply_fetch_from`, `validate_link_fields` | linked DocType's table | from validated meta (`options` of a Link field), quoted |
| `loom_core/src/doctype/child.rs` | child table, columns | child meta validated; columns filtered by meta; quoted |
| `loom_core/src/db/engine.rs` `get_value`, `set_value`, `exists`, `count` | table, column, filter keys | `check_identifier` on every name, quoted |
| `loom_core/src/db/migrate.rs` `create_table`, `alter_table`, indexes | table, columns, SQL types, defaults | names validated and quoted; types from `FieldType::sql_type` (fixed); string defaults have `'` doubled, numbers and booleans rendered from JSON values |
| `migrate.rs` seed functions | `user` / `role` table names | constants, quoted |
| `loom_core/src/db/query.rs` `QueryBuilder` | columns, operators | quoted; only used by unit tests |
| `loom_core/src/perms/user_perm.rs` | Link fieldnames | from validated meta, quoted |
| `loom_core/src/script/serve.rs` `AddValue` | table, column, cast | `check_column` against meta, quoted, cast from fixed list |
| `serve.rs` `run_read_only_sql` | the script's whole query, wrapped in `SELECT row_to_json(t) FROM (…) t` | **intentionally raw**: disabled unless the site sets `allow_script_sql`, app-file scripts only, read-only transaction, 2 s timeout, no `__` tables, no `;` |
| `loom_api/src/middleware/auth.rs`, `routes/auth.rs` | `user` table name | constant, quoted |
| `loom_tests/src/lib.rs` | test database names | generated `loom_test_<hex>` names in test code only |

Not built with `format!` (static SQL with bound parameters): system tables
(`__doctype`, `__session`, `__job_queue`, …), naming series, activity log,
queue operations.
