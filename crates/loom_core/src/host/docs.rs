//! The `docs` service: sandboxed code's database requests, served on the
//! caller's connection with the caller's permissions.

use serde_json::{json, Value};
use sqlx::PgConnection;

use std::sync::Arc;

use super::broker::{DbRequest, HostEnv, Reply};
use crate::context::RequestContext;
use crate::doctype::controller;
use crate::doctype::crud::{self, ListArgs};
use crate::doctype::meta::FieldType;
use crate::error::{LoomError, LoomResult};
use crate::ident::{check_column, quote_ident};
use crate::perms::{check_for, has_permission_for, levels_for, PermType};
use crate::script::convert::CurrencyMap;
use crate::script::ScriptTrust;

/// Serve one request made by a script. Documents in the reply carry their
/// DocType's Currency map so scripts receive Currency fields as `Decimal`.
pub async fn serve(
    conn: &mut PgConnection,
    env: &HostEnv<'_>,
    req: DbRequest,
) -> LoomResult<Reply> {
    let doc_type = match &req {
        DbRequest::GetDoc { doctype, .. } | DbRequest::GetAll { doctype, .. } => {
            Some(doctype.clone())
        }
        DbRequest::Insert { doc, .. } => {
            doc.get("doctype").and_then(Value::as_str).map(String::from)
        }
        _ => None,
    };
    let value = serve_value(conn, env, req).await?;
    let currency = match doc_type {
        Some(dt) => match env.ctx.registry.get_meta(&dt).await {
            Ok(meta) => Some(Arc::new(
                CurrencyMap::for_meta(&meta, &env.ctx.registry).await,
            )),
            Err(_) => None,
        },
        None => None,
    };
    Ok(Reply { value, currency })
}

/// The context a request runs under: the caller's, or — when an app-file
/// script passes `ignore_permissions: true` — the caller's with permission
/// checks off. Database-stored scripts cannot elevate. An app-file script
/// that elevates while handling a plugin's write takes over from the
/// plugin: its grant no longer narrows that request.
fn effective_ctx(env: &HostEnv<'_>, options: &Value) -> LoomResult<RequestContext> {
    let mut ctx = env.ctx.clone();
    let elevate = options
        .get("ignore_permissions")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if elevate {
        if env.trust != ScriptTrust::App {
            return Err(LoomError::PermissionDenied(
                "ignore_permissions is only available to scripts shipped in an app's files".into(),
            ));
        }
        ctx.flags.insert("ignore_permissions".into(), true);
        ctx.plugin = None;
    }
    Ok(ctx)
}

fn list_args_from<'a>(options: &'a Value, fields: Option<&'a [&'a str]>) -> ListArgs<'a> {
    let as_u32 = |key: &str| {
        options
            .get(key)
            .and_then(Value::as_u64)
            .map(|v| v.min(u32::MAX as u64) as u32)
    };
    ListArgs {
        filters: options.get("filters"),
        fields,
        order_by: options.get("order_by").and_then(Value::as_str),
        limit: as_u32("limit"),
        offset: as_u32("offset"),
        search: None,
    }
}

/// Filters given as a document name are shorthand for `{"id": name}`.
fn filters_value(filters: Value) -> Value {
    match filters {
        Value::String(name) => json!({ "id": name }),
        Value::Null => json!({}),
        other => other,
    }
}

async fn serve_value(
    conn: &mut PgConnection,
    env: &HostEnv<'_>,
    req: DbRequest,
) -> LoomResult<Value> {
    let registry = &env.ctx.registry;
    match req {
        DbRequest::GetDoc { doctype, name } => {
            let meta = registry.get_meta(&doctype).await?;
            match controller::get_in(conn, env.ctx, &meta, &name).await {
                Ok(doc) => Ok(doc),
                Err(LoomError::NotFound { .. }) => Ok(Value::Null),
                Err(e) => Err(e),
            }
        }
        DbRequest::GetValue {
            doctype,
            filters,
            fieldname,
        } => {
            let meta = registry.get_meta(&doctype).await?;
            check_column(&meta, &fieldname)?;
            let filters = filters_value(filters);
            let fields = [fieldname.as_str()];
            let args = ListArgs {
                filters: Some(&filters),
                fields: Some(&fields),
                limit: Some(1),
                ..ListArgs::default()
            };
            let rows = controller::get_list_in(conn, env.ctx, &meta, &args).await?;
            Ok(rows
                .first()
                .and_then(|r| r.get(&fieldname))
                .cloned()
                .unwrap_or(Value::Null))
        }
        DbRequest::GetAll { doctype, options } => {
            let meta = registry.get_meta(&doctype).await?;
            let fields: Option<Vec<String>> = options.get("fields").and_then(|v| {
                v.as_array().map(|a| {
                    a.iter()
                        .filter_map(|f| f.as_str().map(String::from))
                        .collect()
                })
            });
            let field_refs: Option<Vec<&str>> = fields
                .as_ref()
                .map(|v| v.iter().map(String::as_str).collect());
            let args = list_args_from(&options, field_refs.as_deref());
            Ok(Value::Array(
                controller::get_list_in(conn, env.ctx, &meta, &args).await?,
            ))
        }
        DbRequest::Exists { doctype, filters } => {
            let meta = registry.get_meta(&doctype).await?;
            let filters = filters_value(filters);
            Ok(Value::Bool(
                controller::count_in(conn, env.ctx, &meta, Some(&filters)).await? > 0,
            ))
        }
        DbRequest::Count { doctype, filters } => {
            let meta = registry.get_meta(&doctype).await?;
            let filters = filters_value(filters);
            Ok(json!(
                controller::count_in(conn, env.ctx, &meta, Some(&filters)).await?
            ))
        }
        DbRequest::SetValue {
            doctype,
            name,
            field,
            value,
            options,
        } => {
            let ctx = effective_ctx(env, &options)?;
            let meta = registry.get_meta(&doctype).await?;
            check_column(&meta, &field)?;
            let mut patch = json!({ field: value });
            controller::update_in(conn, &ctx, &meta, &name, &mut patch, env.hooks).await?;
            Ok(Value::Null)
        }
        DbRequest::AddValue {
            doctype,
            name,
            field,
            amount,
            options,
        } => {
            // An atomic increment (stock counters, balances): permission,
            // field-level and docstatus checks apply, hooks do not run.
            let ctx = effective_ctx(env, &options)?;
            let meta = registry.get_meta(&doctype).await?;
            check_column(&meta, &field)?;
            let field_meta = meta.get_field(&field).ok_or_else(|| {
                LoomError::Validation(format!("loom_db_add_value: '{}' is not a field", field))
            })?;
            if !matches!(
                field_meta.fieldtype,
                FieldType::Int | FieldType::Float | FieldType::Currency | FieldType::Percent
            ) {
                return Err(LoomError::Validation(format!(
                    "loom_db_add_value: '{}' is not a number field",
                    field
                )));
            }
            let doc = crud::get_doc_for_update(conn, &meta, &name).await?;
            if !ctx.ignore_permissions() {
                check_for(&ctx, &meta, Some(&doc), PermType::Write)?;
                let levels = levels_for(&ctx, &meta, PermType::Write);
                if !levels.contains(&field_meta.permlevel) {
                    return Err(LoomError::PermissionDenied(format!(
                        "No write permission for field '{}'",
                        field
                    )));
                }
            }
            let docstatus = doc.get("docstatus").and_then(Value::as_i64).unwrap_or(0);
            if docstatus != 0 && !(docstatus == 1 && field_meta.allow_on_submit) {
                return Err(LoomError::Validation(format!(
                    "{} {} is not a draft; '{}' cannot be changed",
                    meta.name, name, field
                )));
            }
            let amount = crate::money::parse_decimal_str(&amount)?.to_string();
            let col = quote_ident(&field);
            let cast = crud::sql_cast_for_key_with_meta(&field, &meta);
            let sql = format!(
                "UPDATE {} SET {col} = (COALESCE({col}, 0) + $1::NUMERIC){cast}, \
                 modified = NOW(), modified_by = $3 WHERE id = $2",
                quote_ident(&meta.table_name())
            );
            sqlx::query(&sql)
                .bind(&amount)
                .bind(&name)
                .bind(&ctx.user)
                .execute(&mut *conn)
                .await?;
            Ok(Value::Null)
        }
        DbRequest::Insert { mut doc, options } => {
            let ctx = effective_ctx(env, &options)?;
            let doctype = doc
                .get("doctype")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if doctype.is_empty() {
                return Err(LoomError::Validation(
                    "loom_db_insert: the document needs a 'doctype' field".into(),
                ));
            }
            if let Some(o) = doc.as_object_mut() {
                o.remove("doctype");
            }
            let meta = registry.get_meta(&doctype).await?;
            controller::insert_in(conn, &ctx, &meta, &mut doc, env.hooks).await
        }
        DbRequest::Delete {
            doctype,
            name,
            options,
        } => {
            let ctx = effective_ctx(env, &options)?;
            let meta = registry.get_meta(&doctype).await?;
            controller::delete_in(conn, &ctx, &meta, &name, env.hooks).await?;
            Ok(Value::Null)
        }
        DbRequest::Sql { query, params } => {
            if env.trust != ScriptTrust::App || !env.limits.allow_sql {
                return Err(LoomError::PermissionDenied(
                    "loom_db_sql is disabled for this script".into(),
                ));
            }
            run_read_only_sql(env, &query, &params).await
        }
        DbRequest::Enqueue {
            method,
            args,
            options,
        } => {
            let queue = options
                .get("queue")
                .and_then(Value::as_str)
                .unwrap_or("default");
            let priority = options.get("priority").and_then(Value::as_i64).unwrap_or(0) as i32;
            let max_retries = options
                .get("max_retries")
                .and_then(Value::as_i64)
                .unwrap_or(3) as i32;
            // Inside the document's transaction: the job only exists if the
            // operation commits.
            sqlx::query(
                "INSERT INTO \"__job_queue\" (method, args, queue, priority, status, attempts, max_retries, created) \
                 VALUES ($1, $2, $3, $4, 'queued', 0, $5, NOW())",
            )
            .bind(&method)
            .bind(&args)
            .bind(queue)
            .bind(priority)
            .bind(max_retries)
            .execute(&mut *conn)
            .await?;
            Ok(Value::Null)
        }
        DbRequest::HasPermission { doctype, ptype } => {
            let meta = registry.get_meta(&doctype).await?;
            let pt = PermType::parse(&ptype).ok_or_else(|| {
                LoomError::Validation(format!("Unknown permission type: {}", ptype))
            })?;
            Ok(Value::Bool(has_permission_for(env.ctx, &meta, None, pt)))
        }
    }
}

/// Run a script's raw SELECT on its own connection, in a READ ONLY
/// transaction with a statement timeout. System tables (`__*`) are refused.
/// It does not see the calling operation's uncommitted writes.
async fn run_read_only_sql(env: &HostEnv<'_>, query: &str, params: &Value) -> LoomResult<Value> {
    let trimmed = query.trim_start();
    if !trimmed.to_uppercase().starts_with("SELECT") {
        return Err(LoomError::Validation(
            "loom_db_sql: only SELECT queries are allowed".into(),
        ));
    }
    if query.contains("__") || query.contains(';') {
        return Err(LoomError::Validation(
            "loom_db_sql: system tables and multiple statements are not allowed".into(),
        ));
    }
    let binds: Vec<String> = params
        .as_array()
        .map(|a| {
            a.iter()
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut tx = env.ctx.pool().begin().await?;
    sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '2s'")
        .execute(&mut *tx)
        .await?;
    let wrapped = format!("SELECT row_to_json(t) FROM ({}) t", query);
    let mut q = sqlx::query_scalar::<_, Value>(&wrapped);
    for b in &binds {
        q = q.bind(b);
    }
    let rows = q.fetch_all(&mut *tx).await?;
    tx.rollback().await?;
    Ok(Value::Array(rows))
}
