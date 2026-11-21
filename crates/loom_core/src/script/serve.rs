//! Serving scripts' database requests on the caller's connection.

use serde_json::{json, Value};
use sqlx::PgConnection;

use std::sync::Arc;

use super::convert::CurrencyMap;
use super::runtime::{DbRequest, Reply, ScriptEnv};
use crate::doctype::crud::{self, ListArgs};
use crate::error::{LoomError, LoomResult};
use crate::ident::quote_ident;

/// Serve one request made by a script. Documents in the reply carry their
/// DocType's Currency map so scripts receive Currency fields as `Decimal`.
pub async fn serve(
    conn: &mut PgConnection,
    env: &ScriptEnv<'_>,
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

async fn serve_value(
    conn: &mut PgConnection,
    env: &ScriptEnv<'_>,
    req: DbRequest,
) -> LoomResult<Value> {
    let registry = &env.ctx.registry;
    match req {
        DbRequest::GetDoc { doctype, name } => {
            let meta = registry.get_meta(&doctype).await?;
            match crud::get_doc(conn, &meta, &name).await {
                Ok(doc) => Ok(doc),
                Err(LoomError::NotFound { .. }) => Ok(Value::Null),
                Err(e) => Err(e),
            }
        }
        DbRequest::GetValue {
            doctype,
            filters,
            fieldname,
        } => Ok(
            crate::db::engine::get_value(conn, &doctype, &filters, &fieldname)
                .await?
                .unwrap_or(Value::Null),
        ),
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
            let args = ListArgs {
                filters: options.get("filters"),
                fields: field_refs.as_deref(),
                order_by: options.get("order_by").and_then(Value::as_str),
                limit: options
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|v| v.min(u32::MAX as u64) as u32),
                offset: options
                    .get("offset")
                    .and_then(Value::as_u64)
                    .map(|v| v.min(u32::MAX as u64) as u32),
                search: None,
            };
            Ok(Value::Array(crud::get_list(conn, &meta, &args).await?))
        }
        DbRequest::Exists { doctype, filters } => Ok(Value::Bool(
            crate::db::engine::exists(conn, &doctype, &filters).await?,
        )),
        DbRequest::Count { doctype, filters } => Ok(json!(
            crate::db::engine::count(conn, &doctype, Some(&filters)).await?
        )),
        DbRequest::SetValue {
            doctype,
            name,
            field,
            value,
            ..
        } => {
            crate::db::engine::set_value(conn, &doctype, &name, &field, &value).await?;
            Ok(Value::Null)
        }
        DbRequest::AddValue {
            doctype,
            name,
            field,
            amount,
            ..
        } => {
            crate::ident::check_identifier(&field)?;
            let table = crate::doctype::meta::doctype_table_name(&doctype);
            let col = quote_ident(&field);
            let sql = format!(
                "UPDATE {} SET {col} = COALESCE({col}, 0) + $1::NUMERIC, modified = NOW() WHERE id = $2",
                quote_ident(&table)
            );
            sqlx::query(&sql)
                .bind(&amount)
                .bind(&name)
                .execute(&mut *conn)
                .await?;
            Ok(Value::Null)
        }
        DbRequest::Insert { mut doc, .. } => {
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
            crud::insert_doc(conn, &meta, &mut doc, &env.ctx.user).await
        }
        DbRequest::Delete { doctype, name, .. } => {
            let meta = registry.get_meta(&doctype).await?;
            crud::delete_doc(conn, &meta, &name).await?;
            Ok(Value::Null)
        }
        DbRequest::Sql { query, params } => {
            if !query.trim_start().to_uppercase().starts_with("SELECT") {
                return Err(LoomError::Validation(
                    "loom_db_sql: only SELECT queries are allowed".into(),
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
            let wrapped = format!("SELECT row_to_json(t) FROM ({}) t", query);
            let mut q = sqlx::query_scalar::<_, Value>(&wrapped);
            for b in &binds {
                q = q.bind(b);
            }
            Ok(Value::Array(q.fetch_all(&mut *conn).await?))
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
            let pt = crate::perms::PermType::parse(&ptype).ok_or_else(|| {
                LoomError::Validation(format!("Unknown permission type: {}", ptype))
            })?;
            Ok(Value::Bool(crate::perms::has_permission(
                &meta,
                None,
                pt,
                &env.ctx.user,
                &env.ctx.roles,
            )))
        }
    }
}
