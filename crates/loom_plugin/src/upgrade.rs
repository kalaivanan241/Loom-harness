//! Which DocType changes in an upgrade need a data migration: those the
//! schema change alone would lose data on, or that existing rows may not
//! satisfy. Adding optional fields, or DocTypes, never does.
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
//!
//! [`risks`] finds them from the definitions alone (for warnings: some
//! site may have data). [`assess`] counts, on one site, the rows each
//! touches (counts only, never values). [`needs_migration`] is the rule
//! upgrades enforce: the risks that touch rows here.

use loom_core::doctype::meta::{DocFieldMeta, FieldType, Meta};
use loom_core::ident::quote_ident;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;

/// The rows a change touches.
#[derive(Debug, Clone, PartialEq)]
enum Touches {
    /// Every row of the DocType.
    All,
    /// Rows with no value in this column.
    Empty(String),
    /// Rows whose column holds one of these values.
    Values(String, Vec<String>),
}

/// A change in an upgrade that existing rows would need moved for.
#[derive(Debug, Clone, PartialEq)]
pub struct Risk {
    pub doctype: String,
    /// What changes, without counts: "UR Order.code is removed".
    pub change: String,
    touches: Touches,
}

/// A risk, counted on one site.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Assessed {
    pub doctype: String,
    pub change: String,
    /// Rows on this site it touches.
    pub rows: i64,
    /// Said with the count: "UR Order.status drops options 3 rows use (Held)".
    pub message: String,
}

fn table(doctype: &str) -> String {
    quote_ident(&loom_core::doctype::doctype_table_name(doctype))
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

fn columns(m: &Meta) -> Vec<DocFieldMeta> {
    m.fields
        .iter()
        .filter(|f| f.fieldtype.has_column())
        .cloned()
        .collect()
}

/// Every change from `old` to `new` that rows, if a site has any, would
/// need moved for.
pub fn risks(old: &[Meta], new: &[Meta]) -> Vec<Risk> {
    let mut out = Vec::new();
    for was in old {
        let mut push = |change: String, touches: Touches| {
            out.push(Risk {
                doctype: was.name.clone(),
                change,
                touches,
            })
        };
        let Some(now) = new.iter().find(|d| d.name == was.name) else {
            push(format!("the DocType {} is removed", was.name), Touches::All);
            continue;
        };
        let (before, after) = (columns(was), columns(now));
        let mut removed: Vec<&DocFieldMeta> = before
            .iter()
            .filter(|f| !after.iter().any(|n| n.fieldname == f.fieldname))
            .collect();
        let mut added: Vec<&DocFieldMeta> = after
            .iter()
            .filter(|f| !before.iter().any(|o| o.fieldname == f.fieldname))
            .collect();
        // A removed field and an added one of the same type: a rename.
        removed.retain(|r| match added.iter().position(|a| a.fieldtype == r.fieldtype) {
            Some(i) => {
                let a = added.remove(i);
                push(
                    format!(
                        "{}.{} looks renamed to {} (a field removed and one added: its values would be lost)",
                        was.name, r.fieldname, a.fieldname
                    ),
                    Touches::All,
                );
                false
            }
            None => true,
        });
        for r in removed {
            push(
                format!("{}.{} is removed", was.name, r.fieldname),
                Touches::All,
            );
        }
        for a in added {
            if a.reqd && !has_default(a) {
                push(
                    format!(
                        "{}.{} is new and required, with no default",
                        was.name, a.fieldname
                    ),
                    Touches::All,
                );
            }
        }
        for f in &before {
            let Some(n) = after.iter().find(|n| n.fieldname == f.fieldname) else {
                continue;
            };
            let label = format!("{}.{}", was.name, f.fieldname);
            if n.fieldtype != f.fieldtype {
                push(
                    format!(
                        "{label} changes from {:?} to {:?}",
                        f.fieldtype, n.fieldtype
                    ),
                    Touches::All,
                );
                continue;
            }
            if f.fieldtype == FieldType::Link && n.options != f.options {
                push(
                    format!(
                        "{label} links to {} instead of {}",
                        n.options.as_deref().unwrap_or("nothing"),
                        f.options.as_deref().unwrap_or("nothing")
                    ),
                    Touches::All,
                );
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
                    push(
                        format!("{label} keeps fewer decimals ({} → {})", show(a), show(b)),
                        Touches::All,
                    );
                }
            }
            if n.unique && !f.unique {
                push(format!("{label} becomes unique"), Touches::All);
            }
            if n.reqd && !f.reqd && !has_default(n) {
                push(
                    format!("{label} becomes required, with no default"),
                    Touches::Empty(f.fieldname.clone()),
                );
            }
            if f.fieldtype == FieldType::Select {
                let kept = options(n);
                let dropped: Vec<String> = options(f)
                    .into_iter()
                    .filter(|o| !kept.contains(o))
                    .collect();
                if !dropped.is_empty() {
                    push(
                        format!("{label} drops options {}", dropped.join(", ")),
                        Touches::Values(f.fieldname.clone(), dropped),
                    );
                }
            }
        }
    }
    out
}

/// Count, on this site, the rows each risk touches: counts only, never
/// values. Inside a transaction (applying a changeset) it also takes a
/// SHARE lock on each table, so no write can change the answer before the
/// transaction ends.
pub async fn assess(conn: &mut PgConnection, risks: &[Risk]) -> Vec<Assessed> {
    let mut locked = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for r in risks {
        let t = table(&r.doctype);
        if locked.insert(t.clone()) {
            // Outside a transaction block Postgres refuses LOCK TABLE, and
            // nothing needs holding: the error is the signal.
            let _ = sqlx::query(&format!("LOCK TABLE {t} IN SHARE MODE"))
                .execute(&mut *conn)
                .await;
        }
        let (sql, bind) = match &r.touches {
            Touches::All => (format!("SELECT COUNT(*) FROM {t}"), None),
            Touches::Empty(col) => {
                let c = quote_ident(col);
                (
                    format!("SELECT COUNT(*) FROM {t} WHERE {c} IS NULL OR {c}::text = ''"),
                    None,
                )
            }
            Touches::Values(col, values) => (
                format!(
                    "SELECT COUNT(*) FROM {t} WHERE {}::text = ANY($1)",
                    quote_ident(col)
                ),
                Some(values.clone()),
            ),
        };
        let q = sqlx::query_scalar::<_, i64>(&sql);
        let q = match bind {
            Some(b) => q.bind(b),
            None => q,
        };
        let rows = q.fetch_one(&mut *conn).await.unwrap_or(0);
        let message = match &r.touches {
            Touches::All if r.change.starts_with("the DocType") => {
                format!("{} ({rows} rows)", r.change)
            }
            Touches::All if r.change.contains("is new and required") => {
                format!("{}, and {rows} rows have no value", r.change)
            }
            Touches::All => r.change.clone(),
            Touches::Empty(_) => format!("{}, and {rows} rows have no value", r.change),
            Touches::Values(col, values) => format!(
                "{}.{col} drops options {rows} rows use ({})",
                r.doctype,
                values.join(", ")
            ),
        };
        out.push(Assessed {
            doctype: r.doctype.clone(),
            change: r.change.clone(),
            rows,
            message,
        });
    }
    out
}

/// What upgrading from `old` (the site's DocTypes, as installed) to `new`
/// needs a migration for on this site: the risks that touch rows here.
pub async fn needs_migration(conn: &mut PgConnection, old: &[Meta], new: &[Meta]) -> Vec<String> {
    assess(conn, &risks(old, new))
        .await
        .into_iter()
        .filter(|a| a.rows > 0)
        .map(|a| a.message)
        .collect()
}

/// The same, as the changes without counts (what a reviewer approves).
pub async fn needs_migration_changes(
    conn: &mut PgConnection,
    old: &[Meta],
    new: &[Meta],
) -> Vec<String> {
    assess(conn, &risks(old, new))
        .await
        .into_iter()
        .filter(|a| a.rows > 0)
        .map(|a| a.change)
        .collect()
}

/// For a build: the changes from `old` (the version before) to `new` that
/// a site with data would need a migration for, when `new` brings none.
/// Whether any site has data is unknown here, so each is a warning.
pub fn build_warnings(old: &crate::package::Package, new: &crate::package::Package) -> Vec<String> {
    if !crate::migrate::between(new, &old.manifest.version).is_empty() {
        return Vec::new();
    }
    let version = &new.manifest.version;
    risks(&old.doctypes, &new.doctypes)
        .into_iter()
        .map(|r| {
            format!(
                "{} (from {}: a site with data in it needs migrations/{version}.ts)",
                r.change, old.manifest.version
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::build_warnings;
    use crate::package;

    fn pkg(version: &str, fields: serde_json::Value, migration: bool) -> package::Package {
        let manifest = json!({ "name": "ww", "version": version, "title": "W", "loom_api": "^1", "namespace": "ww" });
        let doctype =
            json!({ "name": "WW Item", "module": "W", "naming_rule": "hash", "fields": fields });
        let mut files = BTreeMap::from([
            ("plugin.json".to_string(), manifest.to_string().into_bytes()),
            (
                "dist/server.js".to_string(),
                b"export default { setup() {} };".to_vec(),
            ),
            (
                "doctypes/ww_item.json".to_string(),
                doctype.to_string().into_bytes(),
            ),
        ]);
        if migration {
            files.insert(
                format!("dist/migrations/{version}.js"),
                b"export default {};".to_vec(),
            );
        }
        package::read(&package::write(&files)).unwrap()
    }

    #[test]
    fn an_upgrade_locks_the_tables_it_changes_and_pauses_writes_to_those_it_checks() {
        let item = |fields: serde_json::Value| -> loom_core::doctype::meta::Meta {
            serde_json::from_value(json!({ "name": "WW Item", "module": "W", "naming_rule": "hash", "fields": fields })).unwrap()
        };
        let tag = |options: &str| -> loom_core::doctype::meta::Meta {
            serde_json::from_value(
                json!({ "name": "WW Tag", "module": "W", "naming_rule": "hash",
                "fields": [{ "fieldname": "kind", "fieldtype": "Select", "options": options }] }),
            )
            .unwrap()
        };
        let old = vec![
            item(json!([{ "fieldname": "a", "fieldtype": "Data" }])),
            tag("x\ny"),
        ];
        // Options dropped: checked (writes paused), but no column changes.
        // A new column: reads and writes wait.
        let new = vec![
            item(
                json!([{ "fieldname": "a", "fieldtype": "Data" }, { "fieldname": "b", "fieldtype": "Int" }]),
            ),
            tag("x"),
        ];
        assert_eq!(
            super::locks(&old, &new),
            (vec!["WW Item".to_string()], vec!["WW Tag".to_string()])
        );
        // Nothing changes: nothing locked.
        assert_eq!(super::locks(&old, &old), (vec![], vec![]));
    }

    #[test]
    fn a_build_warns_of_changes_that_need_a_migration_on_a_site_with_data() {
        let old = pkg(
            "1.0.0",
            json!([{ "fieldname": "a", "fieldtype": "Data" }, { "fieldname": "b", "fieldtype": "Int" }]),
            false,
        );
        let fine = pkg(
            "1.1.0",
            json!([{ "fieldname": "a", "fieldtype": "Data" }, { "fieldname": "b", "fieldtype": "Int" }, { "fieldname": "c", "fieldtype": "Data" }]),
            false,
        );
        assert!(build_warnings(&old, &fine).is_empty());
        let risky = pkg(
            "1.1.0",
            json!([{ "fieldname": "a", "fieldtype": "Data", "unique": true }]),
            false,
        );
        let w = build_warnings(&old, &risky);
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!(
            w[0],
            "WW Item.b is removed (from 1.0.0: a site with data in it needs migrations/1.1.0.ts)"
        );
        assert!(w[1].starts_with("WW Item.a becomes unique"));
        // With its migration: nothing to warn of.
        let moved = pkg(
            "1.1.0",
            json!([{ "fieldname": "a", "fieldtype": "Data", "unique": true }]),
            true,
        );
        assert!(build_warnings(&old, &moved).is_empty());
    }
}

/// The installed tables an upgrade from `old` to `new` locks while it
/// applies: `locked` (columns or constraints change, so reads and writes
/// wait for the whole apply) and `writes_paused` (only checked for
/// existing data under a SHARE lock, so reads go on). Each is sorted.
pub fn locks(old: &[Meta], new: &[Meta]) -> (Vec<String>, Vec<String>) {
    // What the schema change looks at for a column.
    let signature = |m: &Meta| -> Vec<String> {
        let mut cols: Vec<String> = columns(m)
            .iter()
            .map(|f| {
                format!(
                    "{}:{:?}:{}:{}:{:?}:{:?}",
                    f.fieldname, f.fieldtype, f.unique, f.reqd, f.precision, f.length
                )
            })
            .collect();
        cols.sort();
        cols
    };
    let mut locked: Vec<String> = old
        .iter()
        .filter(|was| match new.iter().find(|d| d.name == was.name) {
            None => true,
            Some(now) => signature(was) != signature(now),
        })
        .map(|m| m.name.clone())
        .collect();
    locked.sort();
    let mut paused: Vec<String> = risks(old, new)
        .into_iter()
        .map(|r| r.doctype)
        .filter(|d| !locked.contains(d))
        .collect();
    paused.sort();
    paused.dedup();
    (locked, paused)
}
