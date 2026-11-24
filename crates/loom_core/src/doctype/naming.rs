use sqlx::PgConnection;

use super::meta::{Meta, NamingRule};
use crate::error::{LoomError, LoomResult};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Generate an `id` (primary key) for a new document based on the DocType's naming rule.
pub fn generate_name(meta: &Meta, doc: &serde_json::Value) -> LoomResult<String> {
    match &meta.naming_rule {
        NamingRule::Autoincrement => {
            // Autoincrement is handled at the DB level; return a placeholder.
            // The actual insert will use a DB sequence.
            Ok(String::new())
        }
        NamingRule::Hash => Ok(Uuid::new_v4().to_string().replace('-', "")[..10].to_string()),
        NamingRule::ByFieldname => {
            let field = meta.autoname.as_deref().unwrap_or("name");
            // Strip "by_fieldname(" prefix and ")" suffix if present
            let field = field
                .strip_prefix("by_fieldname(")
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or(field);

            doc.get(field)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| {
                    LoomError::Validation(format!(
                        "Field '{}' is required for naming in DocType '{}'",
                        field, meta.name
                    ))
                })
        }
        NamingRule::Series => {
            // Series naming (e.g., "HR-LEAVE-.YYYY.-.#####") is handled
            // by the naming series counter in the database.
            // Return the pattern; actual resolution happens at insert time.
            let pattern = meta.autoname.as_deref().ok_or_else(|| {
                LoomError::Validation(format!(
                    "DocType '{}' uses series naming but has no autoname pattern",
                    meta.name
                ))
            })?;
            Ok(without_counter_dot(&resolve_expression(pattern, doc)?))
        }
        NamingRule::Prompt => {
            // Name must be provided by the user in the document.
            doc.get("id")
                .or_else(|| doc.get("__newname"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| {
                    LoomError::Validation(format!(
                        "DocType '{}' requires a name to be provided",
                        meta.name
                    ))
                })
        }
        NamingRule::Expression => {
            let expr = meta.autoname.as_deref().ok_or_else(|| {
                LoomError::Validation(format!(
                    "DocType '{}' uses expression naming but has no autoname expression",
                    meta.name
                ))
            })?;
            Ok(without_counter_dot(&resolve_expression(expr, doc)?))
        }
    }
}

/// `PREFIX-.#####` (Frappe's way of writing a counter) as `PREFIX-#####`:
/// the dot only marks where the counter starts, and isn't part of the name.
fn without_counter_dot(pattern: &str) -> String {
    pattern.replace(".#", "#")
}

/// What a DocType's naming needs before records can be made: a series
/// needs a pattern with a counter (`APT-#####`), an expression needs its
/// expression, naming by a field needs that field. Checked where new
/// definitions come in (proposals, plugin packages, the DocType builder),
/// so a mistake is reported there rather than on the first insert.
pub fn validate_naming(meta: &Meta) -> LoomResult<()> {
    let auto = meta
        .autoname
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty());
    let refuse = |msg: String| Err(LoomError::Validation(format!("{}: {msg}", meta.name)));
    match meta.naming_rule {
        NamingRule::Series => match auto {
            None => refuse(
                "series naming needs an autoname pattern with a counter, such as \"APT-#####\" (gives APT-00001, APT-00002…)".into(),
            ),
            Some(p) if !p.contains('#') => refuse(format!(
                "the series pattern \"{p}\" has no counter: add #####, as in \"{p}#####\""
            )),
            Some(_) => Ok(()),
        },
        NamingRule::Expression if auto.is_none() => {
            refuse("expression naming needs an autoname expression".into())
        }
        NamingRule::ByFieldname => {
            let field = auto
                .map(|a| a.strip_prefix("by_fieldname(").and_then(|s| s.strip_suffix(')')).unwrap_or(a))
                .unwrap_or("name");
            if meta.fields.iter().any(|f| f.fieldname == field) {
                Ok(())
            } else {
                refuse(format!(
                    "naming by field needs autoname to be one of its fields; there is no field \"{field}\""
                ))
            }
        }
        _ => Ok(()),
    }
}

/// Resolve a naming expression like "HR-LEAVE-.YYYY.-.#####" using document fields.
fn resolve_expression(expr: &str, doc: &serde_json::Value) -> LoomResult<String> {
    let now = chrono::Utc::now();
    let mut result = expr.to_string();

    // Replace date placeholders
    result = result.replace(".YYYY.", &now.format("%Y").to_string());
    result = result.replace(".YY.", &now.format("%y").to_string());
    result = result.replace(".MM.", &now.format("%m").to_string());
    result = result.replace(".DD.", &now.format("%d").to_string());

    // Replace field references: {field_name}
    if let Some(obj) = doc.as_object() {
        for (key, value) in obj {
            let placeholder = format!("{{{}}}", key);
            if result.contains(&placeholder) {
                let val_str = match value {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Number(n) => n.to_string(),
                    _ => value.to_string(),
                };
                result = result.replace(&placeholder, &val_str);
            }
        }
    }

    // The ##### sequence is a counter — leave it for the DB layer to resolve
    Ok(result)
}

/// Generate a hash-based name using SHA-256.
pub fn hash_name(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let result = hasher.finalize();
    format!("{:x}", result)[..10].to_string()
}

/// Full name resolution: generates the name and resolves series counters from the DB.
/// This is the function the controller should call.
pub async fn resolve_name(
    meta: &Meta,
    doc: &serde_json::Value,
    conn: &mut PgConnection,
) -> LoomResult<String> {
    // If doc already has an id set (and naming isn't autoincrement), use it
    if meta.naming_rule != NamingRule::Autoincrement {
        if let Some(name) = doc.get("id").and_then(|v| v.as_str()) {
            if !name.is_empty() {
                return Ok(name.to_string());
            }
        }
    }

    let name = generate_name(meta, doc)?;

    // If the name contains ##### sequences, resolve them via the series counter
    if name.contains('#') {
        resolve_series(conn, &name).await
    } else if name.is_empty() && meta.naming_rule == NamingRule::Autoincrement {
        // For autoincrement, use a DB sequence-based approach
        resolve_autoincrement(conn, &meta.table_name()).await
    } else {
        Ok(name)
    }
}

/// Atomically increment a counter in the `__naming_series` table and return the
/// resolved name with the ##### pattern replaced by the counter value.
async fn resolve_series(conn: &mut PgConnection, pattern: &str) -> LoomResult<String> {
    // Count the number of # characters to determine padding width
    let hash_count = pattern.chars().filter(|c| *c == '#').count();
    if hash_count == 0 {
        return Ok(pattern.to_string());
    }

    // The prefix is everything before the first #
    let prefix = &pattern[..pattern.find('#').unwrap()];

    // Atomically increment the counter
    let current: i64 = sqlx::query_scalar(
        "INSERT INTO \"__naming_series\" (name, current) VALUES ($1, 1) \
         ON CONFLICT (name) DO UPDATE SET current = \"__naming_series\".current + 1 \
         RETURNING current",
    )
    .bind(prefix)
    .fetch_one(&mut *conn)
    .await?;

    // Replace the ##### sequence with the zero-padded counter
    let hash_str = "#".repeat(hash_count);
    let counter_str = format!("{:0>width$}", current, width = hash_count);
    let result = pattern.replace(&hash_str, &counter_str);

    Ok(result)
}

/// Generate an autoincrement name using a DB-level approach.
async fn resolve_autoincrement(conn: &mut PgConnection, table_name: &str) -> LoomResult<String> {
    let current: i64 = sqlx::query_scalar(
        "INSERT INTO \"__naming_series\" (name, current) VALUES ($1, 1) \
         ON CONFLICT (name) DO UPDATE SET current = \"__naming_series\".current + 1 \
         RETURNING current",
    )
    .bind(table_name)
    .fetch_one(&mut *conn)
    .await?;

    Ok(current.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_hash_naming() {
        let meta = Meta {
            name: "Test".to_string(),
            module: "Core".to_string(),
            naming_rule: NamingRule::Hash,
            autoname: None,
            is_submittable: false,
            is_child_table: false,
            is_single: false,
            is_virtual: false,
            is_tree: false,
            title_field: None,
            search_fields: vec![],
            sort_field: None,
            sort_order: None,
            fields: vec![],
            permissions: vec![],
            workflow: None,
            ..Meta::default()
        };
        let doc = json!({});
        let name = generate_name(&meta, &doc).unwrap();
        assert_eq!(name.len(), 10);
    }

    #[test]
    fn test_prompt_naming() {
        let meta = Meta {
            name: "Test".to_string(),
            module: "Core".to_string(),
            naming_rule: NamingRule::Prompt,
            autoname: None,
            is_submittable: false,
            is_child_table: false,
            is_single: false,
            is_virtual: false,
            is_tree: false,
            title_field: None,
            search_fields: vec![],
            sort_field: None,
            sort_order: None,
            fields: vec![],
            permissions: vec![],
            workflow: None,
            ..Meta::default()
        };
        let doc = json!({"id": "my-custom-name"});
        let name = generate_name(&meta, &doc).unwrap();
        assert_eq!(name, "my-custom-name");
    }

    fn named(rule: NamingRule, autoname: Option<&str>) -> Meta {
        Meta {
            name: "Salon Appointment".to_string(),
            naming_rule: rule,
            autoname: autoname.map(String::from),
            fields: vec![crate::doctype::meta::DocFieldMeta {
                fieldname: "service_name".into(),
                ..Default::default()
            }],
            ..Meta::default()
        }
    }

    #[test]
    fn a_series_counter_written_with_a_dot_has_no_dot_in_the_name() {
        let doc = json!({});
        assert_eq!(
            generate_name(&named(NamingRule::Series, Some("APT-.#####")), &doc).unwrap(),
            "APT-#####"
        );
        assert_eq!(
            generate_name(&named(NamingRule::Series, Some("APT-#####")), &doc).unwrap(),
            "APT-#####"
        );
        let year = chrono::Utc::now().format("%Y").to_string();
        assert_eq!(
            generate_name(&named(NamingRule::Series, Some("INV-.YYYY.-.####")), &doc).unwrap(),
            format!("INV-{year}-####")
        );
    }

    #[test]
    fn naming_that_cant_make_a_name_is_refused() {
        let err = |m: Meta| validate_naming(&m).unwrap_err().to_string();
        assert!(err(named(NamingRule::Series, None))
            .contains("needs an autoname pattern with a counter, such as \"APT-#####\""));
        assert!(err(named(NamingRule::Series, Some("  "))).contains("needs an autoname pattern"));
        assert!(err(named(NamingRule::Series, Some("APT-")))
            .contains("has no counter: add #####, as in \"APT-#####\""));
        assert!(err(named(NamingRule::Expression, None)).contains("needs an autoname expression"));
        assert!(err(named(NamingRule::ByFieldname, Some("title")))
            .contains("there is no field \"title\""));
        for ok in [
            named(NamingRule::Series, Some("APT-.#####")),
            named(NamingRule::ByFieldname, Some("service_name")),
            named(NamingRule::ByFieldname, Some("by_fieldname(service_name)")),
            named(NamingRule::Autoincrement, None),
            named(NamingRule::Hash, None),
            named(NamingRule::Prompt, None),
        ] {
            assert!(
                validate_naming(&ok).is_ok(),
                "{:?} {:?}",
                ok.naming_rule,
                ok.autoname
            );
        }
    }
}
