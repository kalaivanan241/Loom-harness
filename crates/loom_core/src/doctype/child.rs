//! Child-table rows: stored in the child DocType's table with `parent`,
//! `parentfield`, `parenttype` and `idx` columns pointing back at the parent.
//!
//! All functions run on the caller's connection, so inside a document
//! operation they are part of its transaction, and every failure is returned
//! (a half-written set of child rows is never left behind).

use serde_json::{json, Value};
use sqlx::PgConnection;

use super::meta::{FieldType, Meta};
use crate::error::{LoomError, LoomResult};
use crate::ident::quote_ident;

/// Set parent metadata on child rows and ensure idx ordering.
pub fn prepare_child_rows(
    parent_name: &str,
    parent_doctype: &str,
    fieldname: &str,
    rows: &mut [Value],
) -> LoomResult<()> {
    for (i, row) in rows.iter_mut().enumerate() {
        let obj = row
            .as_object_mut()
            .ok_or_else(|| LoomError::Validation("Child row must be a JSON object".into()))?;

        obj.insert("parent".to_string(), Value::String(parent_name.to_string()));
        obj.insert(
            "parentfield".to_string(),
            Value::String(fieldname.to_string()),
        );
        obj.insert(
            "parenttype".to_string(),
            Value::String(parent_doctype.to_string()),
        );
        obj.insert("idx".to_string(), Value::Number((i as i64 + 1).into()));
    }
    Ok(())
}

/// Extract child table rows from a parent document for a given fieldname.
pub fn extract_child_rows(doc: &Value, fieldname: &str) -> Vec<Value> {
    doc.get(fieldname)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// The child DocType a Table field points at.
async fn child_meta_for(
    field: &super::meta::DocFieldMeta,
    parent: &Meta,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<Option<Meta>> {
    let child_doctype = match &field.options {
        Some(dt) if !dt.is_empty() => dt,
        _ => return Ok(None),
    };
    registry
        .get_meta(child_doctype)
        .await
        .map(Some)
        .map_err(|_| {
            LoomError::Validation(format!(
                "{}.{}: child DocType '{}' does not exist",
                parent.name, field.fieldname, child_doctype
            ))
        })
}

/// Save child table rows for a parent document during insert.
/// Recurses into grandchildren if the child DocType also has Table fields.
pub async fn insert_children(
    conn: &mut PgConnection,
    parent_meta: &Meta,
    parent_name: &str,
    doc: &mut Value,
    user: &str,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    let parent_docstatus = doc.get("docstatus").and_then(Value::as_i64).unwrap_or(0);
    for field in parent_meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
        let mut rows = extract_child_rows(doc, &field.fieldname);
        if rows.is_empty() {
            continue;
        }
        let Some(child_meta) = child_meta_for(field, parent_meta, registry).await? else {
            continue;
        };
        write_rows(
            conn,
            parent_meta,
            &child_meta,
            parent_name,
            &field.fieldname,
            &mut rows,
            parent_docstatus,
            user,
            registry,
        )
        .await?;
        if let Some(obj) = doc.as_object_mut() {
            obj.insert(field.fieldname.clone(), json!(rows));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn write_rows(
    conn: &mut PgConnection,
    parent_meta: &Meta,
    child_meta: &Meta,
    parent_name: &str,
    fieldname: &str,
    rows: &mut [Value],
    docstatus: i64,
    user: &str,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    prepare_child_rows(parent_name, &parent_meta.name, fieldname, rows)?;
    for row in rows.iter_mut() {
        set_standard_fields(row, user);
        generate_child_id(row);
        // A row is as submitted as its parent: never what the client sent.
        if let Some(obj) = row.as_object_mut() {
            obj.insert("docstatus".into(), json!(docstatus));
        }
    }
    insert_child_rows(conn, child_meta, rows).await?;

    // Recurse: insert grandchildren if this child has Table fields
    if has_table_fields(child_meta) {
        for row in rows.iter_mut() {
            let child_id = row
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Box::pin(insert_children(
                conn, child_meta, &child_id, row, user, registry,
            ))
            .await?;
        }
    }
    Ok(())
}

/// Update child table rows for a parent document.
/// Deletes existing children (and their grandchildren), then re-inserts.
/// Only Table fields present in `doc` are touched.
pub async fn update_children(
    conn: &mut PgConnection,
    parent_meta: &Meta,
    parent_name: &str,
    doc: &mut Value,
    user: &str,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    let parent_docstatus = doc.get("docstatus").and_then(Value::as_i64).unwrap_or(0);
    for field in parent_meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
        if !doc
            .as_object()
            .is_some_and(|o| o.contains_key(&field.fieldname))
        {
            continue;
        }
        let Some(child_meta) = child_meta_for(field, parent_meta, registry).await? else {
            continue;
        };
        let mut rows = extract_child_rows(doc, &field.fieldname);

        Box::pin(delete_children_for_field(
            conn,
            &child_meta,
            parent_name,
            &field.fieldname,
            registry,
        ))
        .await?;

        write_rows(
            conn,
            parent_meta,
            &child_meta,
            parent_name,
            &field.fieldname,
            &mut rows,
            parent_docstatus,
            user,
            registry,
        )
        .await?;
        if let Some(obj) = doc.as_object_mut() {
            obj.insert(field.fieldname.clone(), json!(rows));
        }
    }
    Ok(())
}

/// Load each Table field's rows (ordered by `idx`, grandchildren included)
/// into `doc`.
pub async fn load_children(
    conn: &mut PgConnection,
    parent_meta: &Meta,
    doc: &mut Value,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    let parent_name = match doc.get("id").and_then(|v| v.as_str()) {
        Some(id) => id.to_string(),
        None => return Ok(()),
    };
    for field in parent_meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
        let Some(child_meta) = child_meta_for(field, parent_meta, registry).await? else {
            continue;
        };
        let sql = format!(
            "SELECT {} FROM {} t \
             WHERE t.parent = $1 AND t.parentfield = $2 AND t.parenttype = $3 \
             ORDER BY t.idx",
            crate::doctype::crud::row_json_sql(&child_meta, "t", None),
            quote_ident(&child_meta.table_name())
        );
        let mut rows: Vec<Value> = sqlx::query_scalar(&sql)
            .bind(&parent_name)
            .bind(&field.fieldname)
            .bind(&parent_meta.name)
            .fetch_all(&mut *conn)
            .await?;
        for row in &mut rows {
            crate::doctype::crud::normalize_row(&child_meta, row);
            if has_table_fields(&child_meta) {
                Box::pin(load_children(conn, &child_meta, row, registry)).await?;
            }
        }
        if let Some(obj) = doc.as_object_mut() {
            obj.insert(field.fieldname.clone(), Value::Array(rows));
        }
    }
    Ok(())
}

/// Set `docstatus` on every child row (recursively) of a parent.
pub async fn set_children_docstatus(
    conn: &mut PgConnection,
    parent_meta: &Meta,
    parent_name: &str,
    docstatus: i16,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    for field in parent_meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
        let Some(child_meta) = child_meta_for(field, parent_meta, registry).await? else {
            continue;
        };
        let table = quote_ident(&child_meta.table_name());
        let ids: Vec<String> = sqlx::query_scalar(&format!(
            "UPDATE {} SET docstatus = $1 WHERE parent = $2 AND parentfield = $3 RETURNING id",
            table
        ))
        .bind(docstatus)
        .bind(parent_name)
        .bind(&field.fieldname)
        .fetch_all(&mut *conn)
        .await?;
        if has_table_fields(&child_meta) {
            for id in &ids {
                Box::pin(set_children_docstatus(
                    conn,
                    &child_meta,
                    id,
                    docstatus,
                    registry,
                ))
                .await?;
            }
        }
    }
    Ok(())
}

/// Delete all child rows when a parent document is deleted.
/// Recurses into grandchildren.
pub async fn delete_children(
    conn: &mut PgConnection,
    parent_meta: &Meta,
    parent_name: &str,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    for field in parent_meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
        let Some(child_meta) = child_meta_for(field, parent_meta, registry).await? else {
            continue;
        };
        Box::pin(delete_children_for_field(
            conn,
            &child_meta,
            parent_name,
            &field.fieldname,
            registry,
        ))
        .await?;
    }
    Ok(())
}

/// Delete children for a specific parent + fieldname, recursing into grandchildren.
async fn delete_children_for_field(
    conn: &mut PgConnection,
    child_meta: &Meta,
    parent_name: &str,
    fieldname: &str,
    registry: &crate::doctype::DocTypeRegistry,
) -> LoomResult<()> {
    let table = quote_ident(&child_meta.table_name());
    let ids: Vec<String> = sqlx::query_scalar(&format!(
        "DELETE FROM {} WHERE parent = $1 AND parentfield = $2 RETURNING id",
        table
    ))
    .bind(parent_name)
    .bind(fieldname)
    .fetch_all(&mut *conn)
    .await?;

    if has_table_fields(child_meta) {
        for child_id in &ids {
            Box::pin(delete_children(conn, child_meta, child_id, registry)).await?;
        }
    }
    Ok(())
}

// --- Helpers ---

fn has_table_fields(meta: &Meta) -> bool {
    meta.fields.iter().any(|f| f.fieldtype == FieldType::Table)
}

use super::meta::set_standard_fields_on_insert as set_standard_fields;

fn generate_child_id(row: &mut Value) {
    if let Some(obj) = row.as_object_mut() {
        if obj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
        {
            let id = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
            obj.insert("id".to_string(), json!(id));
        }
    }
}

/// Insert child rows with multi-row `INSERT`s (parameterized). Columns are
/// the union of the rows' keys; a row without a key gets the column
/// `DEFAULT`, as a single-row insert would.
async fn insert_child_rows(
    conn: &mut PgConnection,
    child_meta: &Meta,
    rows: &[Value],
) -> LoomResult<()> {
    let is_column = |key: &str| {
        super::meta::STANDARD_FIELDS
            .iter()
            .any(|(name, _)| *name == key)
            || child_meta
                .get_field(key)
                .is_some_and(|f| f.fieldtype.has_column())
    };
    let mut columns: Vec<&str> = Vec::new();
    for row in rows {
        let obj = row
            .as_object()
            .ok_or_else(|| LoomError::Validation("Child row must be a JSON object".into()))?;
        for key in obj.keys() {
            if is_column(key) && !columns.contains(&key.as_str()) {
                columns.push(key);
            }
        }
    }
    if columns.is_empty() {
        return Ok(());
    }
    let casts: Vec<&str> = columns
        .iter()
        .map(|c| crate::doctype::crud::sql_cast_for_key_with_meta(c, child_meta))
        .collect();
    let column_list = columns
        .iter()
        .map(|c| quote_ident(c))
        .collect::<Vec<_>>()
        .join(", ");
    // Postgres allows 65,535 bind parameters per statement.
    let per_statement = (60_000 / columns.len()).max(1);

    for chunk in rows.chunks(per_statement) {
        let mut bind_values: Vec<Option<String>> = Vec::new();
        let mut tuples = Vec::with_capacity(chunk.len());
        for row in chunk {
            let obj = row.as_object().expect("checked above");
            let mut values = Vec::with_capacity(columns.len());
            for (col, cast) in columns.iter().zip(&casts) {
                match obj.get(*col) {
                    Some(value) => {
                        bind_values.push(crate::doctype::crud::value_to_sql_param(
                            child_meta, col, value,
                        )?);
                        values.push(format!("${}{}", bind_values.len(), cast));
                    }
                    None => values.push("DEFAULT".to_string()),
                }
            }
            tuples.push(format!("({})", values.join(", ")));
        }
        let sql = format!(
            "INSERT INTO {} ({}) VALUES {}",
            quote_ident(&child_meta.table_name()),
            column_list,
            tuples.join(", "),
        );
        let mut query = sqlx::query(&sql);
        for val in &bind_values {
            query = query.bind(val);
        }
        query.execute(&mut *conn).await?;
    }
    Ok(())
}
