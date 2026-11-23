use serde_json::Value;
use sqlx::PgConnection;

use super::meta::{FieldType, Meta};
use crate::error::{LoomError, LoomResult};
use crate::ident::{check_column, check_queryable, quote_ident};

/// Insert a new document into the database using parameterized queries.
/// Automatically generates `id` based on the DocType's naming rule if not already set.
pub async fn insert_doc(
    conn: &mut PgConnection,
    meta: &Meta,
    doc: &mut Value,
    user: &str,
) -> LoomResult<Value> {
    // Auto-generate id if not provided
    let has_id = doc
        .get("id")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.is_empty());
    if !has_id {
        let name = super::naming::resolve_name(meta, doc, conn).await?;
        if let Some(obj) = doc.as_object_mut() {
            obj.insert("id".to_string(), Value::String(name));
        }
    }

    validate_required_fields(meta, doc)?;
    set_standard_fields_on_insert(doc, user);

    let table = meta.table_name();
    let obj = doc
        .as_object()
        .ok_or_else(|| LoomError::Validation("Document must be a JSON object".to_string()))?;

    let mut columns = Vec::new();
    let mut placeholders = Vec::new();
    let mut bind_values: Vec<Option<String>> = Vec::new();
    let mut idx = 1;

    for (key, value) in obj {
        if crate::ident::is_column(meta, key) {
            let cast = sql_cast_for_key(key, meta);
            columns.push(quote_ident(key));
            placeholders.push(format!("${}{}", idx, cast));
            bind_values.push(value_to_sql_param(meta, key, value)?);
            idx += 1;
        }
    }

    if columns.is_empty() {
        return Err(LoomError::Validation(
            "No valid fields to insert".to_string(),
        ));
    }

    let qt = quote_ident(&table);
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({}) RETURNING {}",
        qt,
        columns.join(", "),
        placeholders.join(", "),
        row_json_sql(meta, &qt, None)
    );

    tracing::debug!("INSERT SQL: {}", sql);

    let mut query = sqlx::query_scalar::<_, Value>(&sql);
    for val in &bind_values {
        query = query.bind(val);
    }

    let mut row = query.fetch_one(&mut *conn).await?;
    normalize_row(meta, &mut row);
    Ok(row)
}

/// Fetch a single document by name (the parent row only; see
/// `child::load_children`).
pub async fn get_doc(conn: &mut PgConnection, meta: &Meta, name: &str) -> LoomResult<Value> {
    fetch_doc(conn, meta, name, false).await
}

/// Fetch a single document and lock its row until the transaction ends
/// (`SELECT ... FOR UPDATE`).
pub async fn get_doc_for_update(
    conn: &mut PgConnection,
    meta: &Meta,
    name: &str,
) -> LoomResult<Value> {
    fetch_doc(conn, meta, name, true).await
}

async fn fetch_doc(
    conn: &mut PgConnection,
    meta: &Meta,
    name: &str,
    for_update: bool,
) -> LoomResult<Value> {
    let table = meta.table_name();
    let sql = format!(
        "SELECT {} FROM {} t WHERE t.id = $1{}",
        row_json_sql(meta, "t", None),
        quote_ident(&table),
        if for_update { " FOR UPDATE" } else { "" }
    );

    let row: Option<Value> = sqlx::query_scalar(&sql)
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?;

    row.map(|mut r| {
        normalize_row(meta, &mut r);
        r
    })
    .ok_or_else(|| LoomError::NotFound {
        doctype: meta.name.clone(),
        name: name.to_string(),
    })
}

/// What to list: filters, columns, ordering, pagination and search.
#[derive(Debug, Clone, Copy, Default)]
pub struct ListArgs<'a> {
    /// Object (`{"field": value}`) or array (`[["field", "op", value]]`) filters.
    pub filters: Option<&'a Value>,
    /// Columns to return; all columns when `None`.
    pub fields: Option<&'a [&'a str]>,
    /// `field [asc|desc], ...`; defaults to `modified DESC`.
    pub order_by: Option<&'a str>,
    /// Page size; defaults to 20.
    pub limit: Option<u32>,
    pub offset: Option<u32>,
    /// Case-insensitive search on the id, title and search fields.
    pub search: Option<&'a str>,
}

/// The WHERE clause for a list's search box: `term` in the id, the title
/// field, the search fields (or, without those, the text-like fields).
/// Binds its pattern onto `bind_values`.
fn search_clause(
    meta: &Meta,
    search_text: Option<&str>,
    bind_values: &mut Vec<Option<String>>,
) -> Option<String> {
    let term = search_text.filter(|t| !t.is_empty())?;
    {
        {
            let pattern = format!("%{}%", term);
            bind_values.push(Some(pattern));
            let param_idx = bind_values.len();

            let mut search_cols = vec!["id".to_string()];

            // Add title_field
            if let Some(ref tf) = meta.title_field {
                if !search_cols.contains(tf) {
                    search_cols.push(tf.clone());
                }
            }

            // Add search_fields
            for sf in &meta.search_fields {
                if !search_cols.contains(sf) {
                    search_cols.push(sf.clone());
                }
            }

            // If only "id" so far, fall back to all text-compatible data fields
            if search_cols.len() <= 1 {
                for f in meta.data_fields() {
                    if matches!(
                        f.fieldtype,
                        super::meta::FieldType::Data
                            | super::meta::FieldType::Link
                            | super::meta::FieldType::Select
                            | super::meta::FieldType::Text
                            | super::meta::FieldType::SmallText
                            | super::meta::FieldType::LongText
                    ) && !search_cols.contains(&f.fieldname)
                    {
                        search_cols.push(f.fieldname.clone());
                    }
                }
            }

            let search_parts: Vec<String> = search_cols
                .iter()
                .filter(|col| crate::ident::is_column(meta, col))
                .map(|col| format!("{}::TEXT ILIKE ${}", quote_ident(col), param_idx))
                .collect();
            if search_parts.is_empty() {
                return None;
            }
            Some(format!("({})", search_parts.join(" OR ")))
        }
    }
}

/// Fetch a list of documents with optional filters, fields, ordering, pagination, and search.
pub async fn get_list(
    conn: &mut PgConnection,
    meta: &Meta,
    args: &ListArgs<'_>,
) -> LoomResult<Vec<Value>> {
    let ListArgs {
        filters,
        fields,
        order_by,
        limit,
        offset,
        search: search_text,
    } = *args;
    let table = meta.table_name();

    let select_cols = match fields {
        Some(f) if !f.is_empty() => {
            let mut cols = Vec::with_capacity(f.len());
            for name in f {
                check_column(meta, name)?;
                cols.push(quote_ident(name));
            }
            cols.join(", ")
        }
        _ => "*".to_string(),
    };

    let mut sql = format!(
        "SELECT {} FROM (SELECT {} FROM {}",
        row_json_sql(meta, "t", fields),
        select_cols,
        quote_ident(&table)
    );
    let mut bind_values: Vec<Option<String>> = Vec::new();
    let mut where_clauses: Vec<String> = Vec::new();

    if let Some(filters) = filters {
        parse_filters_into(filters, meta, &mut bind_values, &mut where_clauses)?;
    }

    // Full-text search on name, title_field, search_fields, and text-like fields
    if let Some(clause) = search_clause(meta, search_text, &mut bind_values) {
        where_clauses.push(clause);
    }

    if !where_clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&where_clauses.join(" AND "));
    }

    let order = build_order_by(meta, order_by.unwrap_or("modified DESC"))?;
    sql.push_str(&format!(" ORDER BY {}", order));

    if let Some(limit) = limit {
        sql.push_str(&format!(" LIMIT {}", limit));
    } else {
        sql.push_str(" LIMIT 20");
    }

    if let Some(offset) = offset {
        sql.push_str(&format!(" OFFSET {}", offset));
    }

    sql.push_str(") t");

    tracing::debug!("LIST SQL: {}", sql);

    // Build the query with binds
    let mut query = sqlx::query_scalar::<_, Value>(&sql);
    for val in &bind_values {
        query = query.bind(val);
    }

    let mut rows = query.fetch_all(&mut *conn).await?;
    // Sites created before child rows moved to their own tables still have a
    // stale text column per Table field; never return it.
    for row in &mut rows {
        normalize_row(meta, row);
        if let Some(obj) = row.as_object_mut() {
            for f in meta.fields.iter().filter(|f| f.fieldtype.is_table()) {
                obj.remove(&f.fieldname);
            }
        }
    }
    Ok(rows)
}

/// Update an existing document.
pub async fn update_doc(
    conn: &mut PgConnection,
    meta: &Meta,
    name: &str,
    doc: &mut Value,
    user: &str,
) -> LoomResult<Value> {
    set_standard_fields_on_update(doc, user);

    let table = meta.table_name();
    let obj = doc
        .as_object()
        .ok_or_else(|| LoomError::Validation("Document must be a JSON object".to_string()))?;

    let mut set_clauses = Vec::new();
    let mut bind_values: Vec<Option<String>> = Vec::new();
    let mut idx = 1;

    for (key, value) in obj {
        if key == "id" || key == "creation" || key == "owner" {
            continue; // Don't update immutable fields
        }
        if crate::ident::is_column(meta, key) {
            let cast = sql_cast_for_key(key, meta);
            set_clauses.push(format!("{} = ${}{}", quote_ident(key), idx, cast));
            bind_values.push(value_to_sql_param(meta, key, value)?);
            idx += 1;
        }
    }

    if set_clauses.is_empty() {
        return get_doc(conn, meta, name).await;
    }

    let qt = quote_ident(&table);
    let sql = format!(
        "UPDATE {} SET {} WHERE id = ${} RETURNING {}",
        qt,
        set_clauses.join(", "),
        idx,
        row_json_sql(meta, &qt, None)
    );

    let mut query = sqlx::query_scalar::<_, Value>(&sql);
    for val in &bind_values {
        query = query.bind(val);
    }
    query = query.bind(name);

    let row = query.fetch_optional(&mut *conn).await?;
    row.map(|mut r| {
        normalize_row(meta, &mut r);
        r
    })
    .ok_or_else(|| LoomError::NotFound {
        doctype: meta.name.clone(),
        name: name.to_string(),
    })
}

/// Delete a document by name.
pub async fn delete_doc(conn: &mut PgConnection, meta: &Meta, name: &str) -> LoomResult<()> {
    let table = meta.table_name();
    let sql = format!("DELETE FROM {} WHERE id = $1", quote_ident(&table));

    let result = sqlx::query(&sql).bind(name).execute(&mut *conn).await?;

    if result.rows_affected() == 0 {
        return Err(LoomError::NotFound {
            doctype: meta.name.clone(),
            name: name.to_string(),
        });
    }

    Ok(())
}

/// Get the count of documents matching filters.
pub async fn get_count(
    conn: &mut PgConnection,
    meta: &Meta,
    filters: Option<&Value>,
) -> LoomResult<i64> {
    let table = meta.table_name();
    let mut sql = format!("SELECT COUNT(*) FROM {}", quote_ident(&table));
    let mut bind_values: Vec<Option<String>> = Vec::new();

    if let Some(filters) = filters {
        let mut where_clauses = Vec::new();
        parse_filters_into(filters, meta, &mut bind_values, &mut where_clauses)?;
        if !where_clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_clauses.join(" AND "));
        }
    }

    let mut query = sqlx::query_scalar::<_, i64>(&sql);
    for val in &bind_values {
        query = query.bind(val);
    }

    let count = query.fetch_one(&mut *conn).await?;
    Ok(count)
}

/// What to compute per group (or over all matching rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aggregate {
    Count,
    /// Sum of a number field.
    Sum,
}

/// Count or sum documents matching `filters`, optionally grouped by a
/// column. Values are exact decimal strings. Groups are ordered by value,
/// largest first, at most 100.
pub async fn aggregate(
    conn: &mut PgConnection,
    meta: &Meta,
    filters: Option<&Value>,
    search: Option<&str>,
    group_by: Option<&str>,
    agg: Aggregate,
    field: Option<&str>,
) -> LoomResult<Vec<(Value, String)>> {
    let value_expr = match agg {
        Aggregate::Count => "COUNT(*)".to_string(),
        Aggregate::Sum => {
            let field = field.ok_or_else(|| {
                LoomError::Validation("aggregate=sum needs a field to sum".into())
            })?;
            check_column(meta, field)?;
            let numeric = meta.get_field(field).is_some_and(|f| {
                matches!(
                    f.fieldtype,
                    FieldType::Int | FieldType::Float | FieldType::Currency | FieldType::Percent
                )
            });
            if !numeric {
                return Err(LoomError::Validation(format!(
                    "'{}' is not a number field",
                    field
                )));
            }
            format!("COALESCE(SUM({}), 0)", quote_ident(field))
        }
    };
    let mut where_sql = String::new();
    let mut bind_values: Vec<Option<String>> = Vec::new();
    let mut where_clauses = Vec::new();
    if let Some(filters) = filters {
        parse_filters_into(filters, meta, &mut bind_values, &mut where_clauses)?;
    }
    // The same search a list makes, so its count matches.
    if let Some(clause) = search_clause(meta, search, &mut bind_values) {
        where_clauses.push(clause);
    }
    if !where_clauses.is_empty() {
        where_sql = format!(" WHERE {}", where_clauses.join(" AND "));
    }
    let table = quote_ident(&meta.table_name());
    let sql = match group_by {
        // Group on the column itself and convert only the (few) groups to
        // JSON: hashing jsonb per row is several times slower.
        Some(g) => {
            check_queryable(meta, g)?;
            format!(
                "SELECT to_jsonb(g) AS k, v::text AS v FROM \
                 (SELECT {} AS g, {} AS v FROM {}{} GROUP BY 1 ORDER BY 2 DESC LIMIT 100) s \
                 ORDER BY s.v DESC",
                quote_ident(g),
                value_expr,
                table,
                where_sql
            )
        }
        None => format!(
            "SELECT 'null'::jsonb AS k, ({})::text AS v FROM {}{}",
            value_expr, table, where_sql
        ),
    };

    let mut query = sqlx::query_as::<_, (Value, String)>(&sql);
    for val in &bind_values {
        query = query.bind(val);
    }
    Ok(query.fetch_all(&mut *conn).await?)
}

/// Check if a document exists.
pub async fn exists(conn: &mut PgConnection, meta: &Meta, filters: &Value) -> LoomResult<bool> {
    let count = get_count(conn, meta, Some(filters)).await?;
    Ok(count > 0)
}

// --- Filter parsing ---

/// Parse filters (object or array format) into WHERE clauses and bind values.
///
/// Supported formats:
/// - Object:  `{"field": "value", ...}`  → equality only
/// - Array:   `[["field", "=", "value"], ...]` → any operator
/// - Between: `["field", "between", ["low", "high"]]`
///
/// Every field must be a column of the DocType and every operator must be
/// known; anything else is a validation error rather than a skipped filter,
/// because silently dropping a filter returns more rows than were asked for.
fn parse_filters_into(
    filters: &Value,
    meta: &Meta,
    bind_values: &mut Vec<Option<String>>,
    where_clauses: &mut Vec<String>,
) -> LoomResult<()> {
    use crate::db::query::FilterOp;

    // Object format: {"field": "value"} — equality
    if let Some(obj) = filters.as_object() {
        for (key, value) in obj {
            check_queryable(meta, key)?;
            let col = quote_ident(key);
            match filter_param(meta, key, value)? {
                None => where_clauses.push(format!("{} IS NULL", col)),
                param => {
                    bind_values.push(param);
                    let cast = sql_cast_for_key(key, meta);
                    where_clauses.push(format!("{} = ${}{}", col, bind_values.len(), cast));
                }
            }
        }
        return Ok(());
    }

    let Some(arr) = filters.as_array() else {
        if filters.is_null() {
            return Ok(());
        }
        return Err(LoomError::Validation(
            "Filters must be an object or an array of [field, operator, value]".into(),
        ));
    };

    for item in arr {
        let tuple = item.as_array().filter(|t| t.len() >= 2).ok_or_else(|| {
            LoomError::Validation(format!(
                "Invalid filter {}: expected [field, operator, value]",
                item
            ))
        })?;
        let field = tuple[0]
            .as_str()
            .ok_or_else(|| LoomError::Validation(format!("Invalid filter field {}", tuple[0])))?;
        let op_str = tuple[1].as_str().ok_or_else(|| {
            LoomError::Validation(format!("Invalid filter operator {}", tuple[1]))
        })?;
        let op = FilterOp::parse(op_str).ok_or_else(|| {
            LoomError::Validation(format!("Unknown filter operator '{}'", op_str))
        })?;
        let value = tuple.get(2).unwrap_or(&Value::Null);

        check_queryable(meta, field)?;
        let col = quote_ident(field);
        let cast = sql_cast_for_key(field, meta);

        match op {
            FilterOp::IsNull => where_clauses.push(format!("{} IS NULL", col)),
            FilterOp::IsNotNull => where_clauses.push(format!("{} IS NOT NULL", col)),
            FilterOp::In | FilterOp::NotIn => {
                let vals = value.as_array().ok_or_else(|| {
                    LoomError::Validation(format!("Filter '{}' {} needs a list", field, op_str))
                })?;
                if vals.is_empty() {
                    // `IN ()` is a syntax error; an empty IN matches nothing.
                    where_clauses.push(
                        if matches!(op, FilterOp::In) {
                            "FALSE"
                        } else {
                            "TRUE"
                        }
                        .to_string(),
                    );
                    continue;
                }
                let mut placeholders = Vec::with_capacity(vals.len());
                for v in vals {
                    bind_values.push(filter_param(meta, field, v)?);
                    placeholders.push(format!("${}{}", bind_values.len(), cast));
                }
                where_clauses.push(format!(
                    "{} {} ({})",
                    col,
                    op.as_sql(),
                    placeholders.join(", ")
                ));
            }
            FilterOp::Between => {
                let range = value.as_array().filter(|r| r.len() == 2).ok_or_else(|| {
                    LoomError::Validation(format!("Filter '{}' between needs [low, high]", field))
                })?;
                bind_values.push(filter_param(meta, field, &range[0])?);
                let lo = bind_values.len();
                bind_values.push(filter_param(meta, field, &range[1])?);
                let hi = bind_values.len();
                where_clauses.push(format!(
                    "{} BETWEEN ${}{} AND ${}{}",
                    col, lo, cast, hi, cast
                ));
            }
            FilterOp::Like | FilterOp::NotLike => {
                bind_values.push(Some(value_to_text(value)));
                where_clauses.push(format!(
                    "{}::TEXT {} ${}",
                    col,
                    op.as_sql(),
                    bind_values.len()
                ));
            }
            _ => {
                bind_values.push(filter_param(meta, field, value)?);
                where_clauses.push(format!(
                    "{} {} ${}{}",
                    col,
                    op.as_sql(),
                    bind_values.len(),
                    cast,
                ));
            }
        }
    }
    Ok(())
}

// --- Helpers ---

// Standard field helpers are in meta.rs:
// super::meta::set_standard_fields_on_insert / set_standard_fields_on_update
use super::meta::{set_standard_fields_on_insert, set_standard_fields_on_update};

fn validate_required_fields(meta: &Meta, doc: &Value) -> LoomResult<()> {
    for field in meta.required_fields() {
        let value = doc.get(&field.fieldname);
        let is_empty = match value {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.is_empty(),
            _ => false,
        };
        if is_empty {
            return Err(LoomError::Validation(format!(
                "{}: {} is required",
                meta.name,
                field.label.as_deref().unwrap_or(&field.fieldname)
            )));
        }
    }
    Ok(())
}

/// SQL that renders `t.*` as JSON with every number as exact text, for rows
/// whose DocType is not at hand.
const EXACT_ROW_JSON: &str =
    "(SELECT jsonb_object_agg(e.key, CASE WHEN jsonb_typeof(e.value) = 'number' \
     THEN to_jsonb(e.value #>> '{}') ELSE e.value END) FROM jsonb_each(to_jsonb(t.*)) e)";

/// SQL expression for one row of `alias` as JSON, with Currency columns as
/// exact text (`row_to_json` would emit them as JSON numbers, which a JSON
/// parser reads as binary floats). `selected` limits it to the columns of a
/// sub-select.
pub fn row_json_sql(meta: &Meta, alias: &str, selected: Option<&[&str]>) -> String {
    let currency: Vec<&str> = meta
        .fields
        .iter()
        .filter(|f| f.fieldtype == FieldType::Currency)
        .map(|f| f.fieldname.as_str())
        .filter(|name| selected.is_none_or(|s| s.is_empty() || s.contains(name)))
        .collect();
    if currency.is_empty() {
        return format!("to_jsonb({}.*)", alias);
    }
    // jsonb_build_object takes at most 100 arguments: 50 pairs per call.
    let overrides: Vec<String> = currency
        .chunks(50)
        .map(|chunk| {
            let pairs: Vec<String> = chunk
                .iter()
                .map(|name| {
                    format!(
                        "'{}', {}.{}::text",
                        name.replace('\'', "''"),
                        alias,
                        quote_ident(name)
                    )
                })
                .collect();
            format!("jsonb_build_object({})", pairs.join(", "))
        })
        .collect();
    format!("(to_jsonb({}.*) || {})", alias, overrides.join(" || "))
}

/// Render the Currency fields of a row read from the database with exactly
/// their precision (`"12.500000"` → `"12.50"`).
pub fn normalize_row(meta: &Meta, row: &mut Value) {
    if let Some(obj) = row.as_object_mut() {
        for field in meta
            .fields
            .iter()
            .filter(|f| f.fieldtype == FieldType::Currency)
        {
            if let Some(v) = obj.get_mut(&field.fieldname) {
                *v = crate::money::normalize_output(meta, field, v);
            }
        }
    }
}

/// Relative dates usable as filter values on Date/Datetime fields, so a
/// saved filter (a dashboard's "this month") keeps meaning the same thing:
/// `@today`, `@yesterday`, `@tomorrow`, `@week_start`, `@month_start`,
/// `@month_end`, `@year_start`, `@year_end`, and `@today-30` / `@today+7`
/// (days).
pub fn resolve_date_token(token: &str, today: chrono::NaiveDate) -> Option<String> {
    use chrono::{Datelike, Duration, NaiveDate};
    let t = token.strip_prefix('@')?;
    let d = match t {
        "today" => today,
        "yesterday" => today - Duration::days(1),
        "tomorrow" => today + Duration::days(1),
        "week_start" => today - Duration::days(today.weekday().num_days_from_monday() as i64),
        "month_start" => today.with_day(1)?,
        "month_end" => {
            let (y, m) = if today.month() == 12 {
                (today.year() + 1, 1)
            } else {
                (today.year(), today.month() + 1)
            };
            NaiveDate::from_ymd_opt(y, m, 1)? - Duration::days(1)
        }
        "year_start" => NaiveDate::from_ymd_opt(today.year(), 1, 1)?,
        "year_end" => NaiveDate::from_ymd_opt(today.year(), 12, 31)?,
        _ => {
            let rest = t.strip_prefix("today")?;
            let days: i64 = rest.parse().ok()?;
            today + Duration::days(days)
        }
    };
    Some(d.format("%Y-%m-%d").to_string())
}

fn is_date_column(meta: &Meta, key: &str) -> bool {
    matches!(key, "creation" | "modified")
        || meta
            .get_field(key)
            .is_some_and(|f| matches!(f.fieldtype, FieldType::Date | FieldType::Datetime))
}

/// Filter values: like `value_to_sql_param`, plus relative date tokens on
/// date columns.
fn filter_param(meta: &Meta, key: &str, value: &Value) -> LoomResult<Option<String>> {
    if let Some(token) = value.as_str().filter(|s| s.starts_with('@')) {
        if is_date_column(meta, key) {
            return resolve_date_token(token, chrono::Local::now().date_naive())
                .map(Some)
                .ok_or_else(|| LoomError::Validation(format!("Unknown date '{}'", token)));
        }
    }
    value_to_sql_param(meta, key, value)
}

/// Render a JSON value as text for a LIKE pattern or a text column.
fn value_to_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Convert a document value into a bind parameter for `key`.
///
/// `null` becomes SQL `NULL` (`None`), never the text `"NULL"`. An empty
/// string is `NULL` for every non-text type, because forms send `""` for an
/// empty date or number and `''::DATE` is an error.
pub fn value_to_sql_param(meta: &Meta, key: &str, value: &Value) -> LoomResult<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    if let Some(field) = meta
        .get_field(key)
        .filter(|f| f.fieldtype == FieldType::Currency)
    {
        return crate::money::normalize_input(meta, field, value);
    }
    let fieldtype = meta.get_field(key).map(|f| &f.fieldtype);
    let is_text = match fieldtype {
        Some(ft) => matches!(
            ft,
            FieldType::Data
                | FieldType::Link
                | FieldType::DynamicLink
                | FieldType::Select
                | FieldType::Text
                | FieldType::SmallText
                | FieldType::LongText
                | FieldType::Code
                | FieldType::TextEditor
                | FieldType::HTMLEditor
                | FieldType::Password
                | FieldType::Attach
                | FieldType::AttachImage
                | FieldType::Color
        ),
        // Standard columns: id/owner/... are text; docstatus/idx/creation are not.
        None => !matches!(key, "docstatus" | "idx" | "creation" | "modified"),
    };
    if !is_text && value.as_str().is_some_and(|s| s.trim().is_empty()) {
        return Ok(None);
    }
    let text = match (fieldtype, value) {
        (Some(FieldType::Check), Value::Bool(b)) => b.to_string(),
        (Some(FieldType::Check), Value::Number(n)) => (n.as_f64() != Some(0.0)).to_string(),
        (Some(FieldType::JSON | FieldType::Geolocation), Value::String(s)) => s.clone(),
        (_, Value::String(s)) => s.clone(),
        (_, other) => other.to_string(),
    };
    Ok(Some(text))
}

/// Auto-populate fields that have `fetch_from` set.
/// e.g., `fetch_from: "employee.employee_name"` → when `employee` Link is set,
/// fetch `employee_name` from the linked Employee doc and set it on this doc.
pub async fn apply_fetch_from(
    conn: &mut PgConnection,
    meta: &Meta,
    doc: &mut Value,
) -> LoomResult<()> {
    // Collect fetch_from fields: (target_fieldname, link_fieldname, source_fieldname)
    let fetch_fields: Vec<(&str, String, String)> = meta
        .fields
        .iter()
        .filter_map(|f| {
            let fetch = f.fetch_from.as_deref()?;
            let (link_field, source_field) = fetch.split_once('.')?;
            Some((
                f.fieldname.as_str(),
                link_field.to_string(),
                source_field.to_string(),
            ))
        })
        .collect();

    if fetch_fields.is_empty() {
        return Ok(());
    }

    // Group by link field to avoid fetching the same linked doc multiple times
    let mut link_docs: std::collections::HashMap<String, Option<Value>> =
        std::collections::HashMap::new();

    for (_, link_field, _) in &fetch_fields {
        if link_docs.contains_key(link_field) {
            continue;
        }
        let link_value = doc
            .get(link_field)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if link_value.is_empty() {
            link_docs.insert(link_field.clone(), None);
            continue;
        }

        // Find the Link field's target DocType
        let target_doctype = meta
            .fields
            .iter()
            .find(|f| f.fieldname == *link_field && f.fieldtype == FieldType::Link)
            .and_then(|f| f.options.as_deref());

        let linked_doc = if let Some(dt) = target_doctype {
            let table = super::meta::doctype_table_name(dt);
            // The target's metadata is not at hand, so read every number as
            // exact text and convert it for the receiving field below.
            let sql = format!(
                "SELECT {} FROM {} t WHERE t.id = $1",
                EXACT_ROW_JSON,
                quote_ident(&table)
            );
            sqlx::query_scalar::<_, Value>(&sql)
                .bind(&link_value)
                .fetch_optional(&mut *conn)
                .await
                .unwrap_or(None)
        } else {
            None
        };

        link_docs.insert(link_field.clone(), linked_doc);
    }

    // Apply fetched values
    if let Some(obj) = doc.as_object_mut() {
        for (target_field, link_field, source_field) in &fetch_fields {
            if let Some(Some(linked_doc)) = link_docs.get(link_field) {
                let value = linked_doc.get(source_field).cloned().unwrap_or(Value::Null);
                let value = match meta.get_field(target_field).map(|f| &f.fieldtype) {
                    Some(FieldType::Int) => value
                        .as_str()
                        .and_then(|s| s.parse::<i64>().ok())
                        .map(Value::from)
                        .unwrap_or(value),
                    Some(FieldType::Float | FieldType::Percent) => value
                        .as_str()
                        .and_then(|s| s.parse::<f64>().ok())
                        .and_then(serde_json::Number::from_f64)
                        .map(Value::Number)
                        .unwrap_or(value),
                    _ => value,
                };
                obj.insert(target_field.to_string(), value);
            } else {
                // Link is empty — clear the fetched field
                obj.insert(target_field.to_string(), Value::Null);
            }
        }
    }

    Ok(())
}

/// Evaluate `mandatory_depends_on` expressions and enforce conditional required fields.
/// The expression is a simple field reference like `eval:doc.is_active` or just a fieldname.
pub fn validate_mandatory_depends_on(meta: &Meta, doc: &Value) -> LoomResult<()> {
    for field in &meta.fields {
        let expr = match &field.mandatory_depends_on {
            Some(e) if !e.is_empty() => e,
            _ => continue,
        };

        // Evaluate the condition — check if the referenced field is truthy
        let is_mandatory = evaluate_simple_condition(expr, doc);

        if !is_mandatory {
            continue;
        }

        // Field is conditionally required — check if it has a value
        let value = doc.get(&field.fieldname);
        let is_empty = match value {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.is_empty(),
            _ => false,
        };

        if is_empty {
            return Err(LoomError::Validation(format!(
                "{}: {} is required",
                meta.name,
                field.label.as_deref().unwrap_or(&field.fieldname)
            )));
        }
    }
    Ok(())
}

/// Evaluate a simple condition expression against a document.
/// Supports:
///   - `fieldname` — truthy check on a field value
///   - `eval:doc.fieldname` — same, Frappe-style prefix
///   - `eval:doc.fieldname == "value"` — equality check
///   - `eval:doc.fieldname != "value"` — inequality check
fn evaluate_simple_condition(expr: &str, doc: &Value) -> bool {
    let expr = expr.trim();

    // Strip "eval:" prefix and "doc." prefix
    let expr = expr.strip_prefix("eval:").unwrap_or(expr).trim();

    // Check for == or != operators
    if let Some((left, right)) = expr.split_once("==") {
        let field = left.trim().strip_prefix("doc.").unwrap_or(left.trim());
        let expected = right.trim().trim_matches('"').trim_matches('\'');
        let actual = doc.get(field).and_then(|v| v.as_str()).unwrap_or("");
        return actual == expected;
    }
    if let Some((left, right)) = expr.split_once("!=") {
        let field = left.trim().strip_prefix("doc.").unwrap_or(left.trim());
        let expected = right.trim().trim_matches('"').trim_matches('\'');
        let actual = doc.get(field).and_then(|v| v.as_str()).unwrap_or("");
        return actual != expected;
    }

    // Simple truthy check on a field
    let field = expr.strip_prefix("doc.").unwrap_or(expr);
    match doc.get(field) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty() && s != "0",
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::Array(a)) => !a.is_empty(),
        _ => true,
    }
}

/// Validate that all Link field values reference existing documents.
pub async fn validate_link_fields(
    conn: &mut PgConnection,
    meta: &Meta,
    doc: &Value,
) -> LoomResult<()> {
    for field in meta.fields.iter() {
        if field.fieldtype != FieldType::Link {
            continue;
        }
        let target_doctype = match &field.options {
            Some(dt) if !dt.is_empty() => dt,
            _ => continue,
        };

        let value = match doc.get(&field.fieldname).and_then(|v| v.as_str()) {
            Some(v) if !v.is_empty() => v,
            _ => continue, // Null/empty — skip (required check is separate)
        };

        let target_table = super::meta::doctype_table_name(target_doctype);
        let exists: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS (SELECT 1 FROM {} WHERE id = $1)",
            quote_ident(&target_table)
        ))
        .bind(value)
        .fetch_one(&mut *conn)
        .await
        .unwrap_or(false);

        if !exists {
            return Err(LoomError::LinkValidation {
                doctype: meta.name.clone(),
                fieldname: field.fieldname.clone(),
                value: value.to_string(),
            });
        }
    }
    Ok(())
}

/// Return a SQL cast suffix for bind params that need type coercion.
/// Public alias for use by child.rs and other modules.
pub fn sql_cast_for_key_with_meta(key: &str, meta: &Meta) -> &'static str {
    sql_cast_for_key(key, meta)
}

fn sql_cast_for_key(key: &str, meta: &Meta) -> &'static str {
    // Standard timestamp fields
    match key {
        "creation" | "modified" => return "::TIMESTAMP",
        "docstatus" | "idx" => return "::INTEGER",
        _ => {}
    }
    // Check meta field type
    if let Some(field) = meta.get_field(key) {
        match field.fieldtype {
            super::meta::FieldType::Date => return "::DATE",
            super::meta::FieldType::Datetime => return "::TIMESTAMP",
            super::meta::FieldType::Time => return "::TIME",
            super::meta::FieldType::Int => return "::BIGINT",
            super::meta::FieldType::Float | super::meta::FieldType::Percent => {
                return "::DOUBLE PRECISION"
            }
            super::meta::FieldType::Currency => return "::NUMERIC",
            super::meta::FieldType::Check => return "::BOOLEAN",
            super::meta::FieldType::JSON | super::meta::FieldType::Geolocation => return "::JSONB",
            _ => {}
        }
    }
    ""
}

/// Build an ORDER BY clause from `field [asc|desc], ...`.
///
/// Each field must be a column of the DocType; anything else (unknown
/// names, extra tokens, punctuation) is a validation error.
pub fn build_order_by(meta: &Meta, input: &str) -> LoomResult<String> {
    let mut parts = Vec::new();
    for part in input.split(',') {
        let tokens: Vec<&str> = part.split_whitespace().collect();
        let (field, dir) = match tokens.as_slice() {
            [field] => (*field, "ASC"),
            [field, dir] if dir.eq_ignore_ascii_case("asc") => (*field, "ASC"),
            [field, dir] if dir.eq_ignore_ascii_case("desc") => (*field, "DESC"),
            _ => {
                return Err(LoomError::Validation(format!(
                    "Invalid order_by '{}': expected 'field [asc|desc]'",
                    part.trim()
                )))
            }
        };
        check_queryable(meta, field)?;
        parts.push(format!("{} {}", quote_ident(field), dir));
    }
    if parts.is_empty() {
        return Ok("\"modified\" DESC".to_string());
    }
    Ok(parts.join(", "))
}

#[cfg(test)]
mod date_token_tests {
    use super::resolve_date_token;
    use chrono::NaiveDate;

    #[test]
    fn tokens() {
        let d = NaiveDate::from_ymd_opt(2026, 2, 18).unwrap(); // a Wednesday
        let r = |t: &str| resolve_date_token(t, d);
        assert_eq!(r("@today").as_deref(), Some("2026-02-18"));
        assert_eq!(r("@month_start").as_deref(), Some("2026-02-01"));
        assert_eq!(r("@month_end").as_deref(), Some("2026-02-28"));
        assert_eq!(r("@week_start").as_deref(), Some("2026-02-16"));
        assert_eq!(r("@year_end").as_deref(), Some("2026-12-31"));
        assert_eq!(r("@today-30").as_deref(), Some("2026-01-19"));
        assert_eq!(r("@today+7").as_deref(), Some("2026-02-25"));
        assert_eq!(r("@someday"), None);
        let dec = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        assert_eq!(
            resolve_date_token("@month_end", dec).as_deref(),
            Some("2026-12-31")
        );
    }
}
