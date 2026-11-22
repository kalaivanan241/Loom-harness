//! Which DocType changes in an upgrade need a data migration: those the
//! schema change alone would lose data on, or that existing rows may not
//! satisfy. Adding optional fields, or DocTypes, never does. Each check
//! looks at the site's data: with no rows, there is nothing to migrate.
//!
//! - a DocType or a field removed;
//! - a field removed and another of the same type added (a rename, as Loom
//!   sees it: the values would be lost);
//! - a field's type changed, or a Link's target;
//! - fewer decimals (Float, Currency);
//! - a field becoming unique;
//! - a required field without a default, new or made required, while rows
//!   have no value for it;
//! - Select options removed that rows use.

use loom_core::doctype::meta::{DocFieldMeta, FieldType, Meta};
use loom_core::ident::quote_ident;
use serde_json::Value;
use sqlx::PgConnection;

fn table(doctype: &str) -> String {
    quote_ident(&loom_core::doctype::doctype_table_name(doctype))
}

async fn count(conn: &mut PgConnection, sql: &str, bind: Option<Vec<String>>) -> i64 {
    let q = sqlx::query_scalar::<_, i64>(sql);
    let q = match bind {
        Some(b) => q.bind(b),
        None => q,
    };
    q.fetch_one(&mut *conn).await.unwrap_or(0)
}

fn options(f: &DocFieldMeta) -> Vec<String> {
    f.options
        .as_deref()
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|o| !o.is_empty())
        .map(String::from)
        .collect()
}

/// Decimals a field keeps: Currency 2 unless set, Float all unless set.
fn decimals(f: &DocFieldMeta) -> Option<u8> {
    match f.fieldtype {
        FieldType::Currency => Some(f.precision.unwrap_or(2)),
        FieldType::Float | FieldType::Percent => Some(f.precision.unwrap_or(u8::MAX)),
        _ => None,
    }
}

fn has_default(f: &DocFieldMeta) -> bool {
    !matches!(&f.default, None | Some(Value::Null))
        && !matches!(&f.default, Some(Value::String(s)) if s.is_empty())
}

/// Why upgrading from `old` (the site's DocTypes, as installed) to `new`
/// needs a migration; empty when it doesn't.
pub async fn needs_migration(conn: &mut PgConnection, old: &[Meta], new: &[Meta]) -> Vec<String> {
    let mut out = Vec::new();
    for was in old {
        let t = table(&was.name);
        let rows = count(conn, &format!("SELECT COUNT(*) FROM {t}"), None).await;
        if rows == 0 {
            continue;
        }
        let Some(now) = new.iter().find(|d| d.name == was.name) else {
            out.push(format!("the DocType {} is removed ({rows} rows)", was.name));
            continue;
        };
        let cols = |m: &Meta| -> Vec<DocFieldMeta> {
            m.fields
                .iter()
                .filter(|f| f.fieldtype.has_column())
                .cloned()
                .collect()
        };
        let (before, after) = (cols(was), cols(now));
        let mut removed: Vec<&DocFieldMeta> = before
            .iter()
            .filter(|f| !after.iter().any(|n| n.fieldname == f.fieldname))
            .collect();
        let mut added: Vec<&DocFieldMeta> = after
            .iter()
            .filter(|f| !before.iter().any(|o| o.fieldname == f.fieldname))
            .collect();
        // A removed field and an added one of the same type: a rename.
        removed.retain(|r| {
            match added.iter().position(|a| a.fieldtype == r.fieldtype) {
                Some(i) => {
                    let a = added.remove(i);
                    out.push(format!(
                        "{}.{} looks renamed to {} (a field removed and one added: its values would be lost)",
                        was.name, r.fieldname, a.fieldname
                    ));
                    false
                }
                None => true,
            }
        });
        for r in removed {
            out.push(format!("{}.{} is removed", was.name, r.fieldname));
        }
        for a in added {
            if a.reqd && !has_default(a) {
                out.push(format!(
                    "{}.{} is new and required, with no default, and {rows} rows have no value",
                    was.name, a.fieldname
                ));
            }
        }
        for f in &before {
            let Some(n) = after.iter().find(|n| n.fieldname == f.fieldname) else {
                continue;
            };
            let col = quote_ident(&f.fieldname);
            let label = format!("{}.{}", was.name, f.fieldname);
            if n.fieldtype != f.fieldtype {
                out.push(format!(
                    "{label} changes from {:?} to {:?}",
                    f.fieldtype, n.fieldtype
                ));
                continue;
            }
            if f.fieldtype == FieldType::Link && n.options != f.options {
                out.push(format!(
                    "{label} links to {} instead of {}",
                    n.options.as_deref().unwrap_or("nothing"),
                    f.options.as_deref().unwrap_or("nothing")
                ));
            }
            if let (Some(a), Some(b)) = (decimals(f), decimals(n)) {
                if b < a {
                    let show = |d: u8| {
                        if d == u8::MAX {
                            "all".to_string()
                        } else {
                            d.to_string()
                        }
                    };
                    out.push(format!(
                        "{label} keeps fewer decimals ({} → {})",
                        show(a),
                        show(b)
                    ));
                }
            }
            if n.unique && !f.unique {
                out.push(format!("{label} becomes unique"));
            }
            if n.reqd && !f.reqd && !has_default(n) {
                let empty = count(
                    conn,
                    &format!("SELECT COUNT(*) FROM {t} WHERE {col} IS NULL OR {col}::text = ''"),
                    None,
                )
                .await;
                if empty > 0 {
                    out.push(format!(
                        "{label} becomes required, with no default, and {empty} rows have no value"
                    ));
                }
            }
            if f.fieldtype == FieldType::Select {
                let kept = options(n);
                let dropped: Vec<String> = options(f)
                    .into_iter()
                    .filter(|o| !kept.contains(o))
                    .collect();
                if !dropped.is_empty() {
                    let used = count(
                        conn,
                        &format!("SELECT COUNT(*) FROM {t} WHERE {col}::text = ANY($1)"),
                        Some(dropped.clone()),
                    )
                    .await;
                    if used > 0 {
                        out.push(format!(
                            "{label} drops options {used} rows use ({})",
                            dropped.join(", ")
                        ));
                    }
                }
            }
        }
    }
    out
}
