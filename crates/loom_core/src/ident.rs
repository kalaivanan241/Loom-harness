//! SQL identifier validation and quoting.
//!
//! Every table and column name that reaches a SQL string goes through
//! [`quote_ident`]. Names that come from metadata are validated once, when the
//! DocType is saved ([`validate_doctype_name`], [`validate_fieldname`]); names
//! that come from a request or a script are checked against the DocType's
//! known columns ([`check_column`]) before they are used at all.
//!
//! Validation is the real defence; quoting is defence in depth.

use crate::doctype::meta::{doctype_table_name, Meta, STANDARD_FIELDS};
use crate::error::{LoomError, LoomResult};

/// Maximum identifier length in Postgres (NAMEDATALEN - 1).
const MAX_IDENT_LEN: usize = 63;

/// Postgres keywords that are reserved (cannot be used as a column name
/// without quoting in at least one context). From the Postgres 16 docs,
/// Appendix C, "reserved" and "reserved (can be function or type)".
const RESERVED_WORDS: &[&str] = &[
    "all",
    "analyse",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "asymmetric",
    "authorization",
    "binary",
    "both",
    "case",
    "cast",
    "check",
    "collate",
    "collation",
    "column",
    "concurrently",
    "constraint",
    "create",
    "cross",
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "default",
    "deferrable",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "false",
    "fetch",
    "for",
    "foreign",
    "freeze",
    "from",
    "full",
    "grant",
    "group",
    "having",
    "ilike",
    "in",
    "initially",
    "inner",
    "intersect",
    "into",
    "is",
    "isnull",
    "join",
    "lateral",
    "leading",
    "left",
    "like",
    "limit",
    "localtime",
    "localtimestamp",
    "natural",
    "not",
    "notnull",
    "null",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "outer",
    "overlaps",
    "placing",
    "primary",
    "references",
    "returning",
    "right",
    "select",
    "session_user",
    "similar",
    "some",
    "symmetric",
    "system_user",
    "table",
    "tablesample",
    "then",
    "to",
    "trailing",
    "true",
    "union",
    "unique",
    "user",
    "using",
    "variadic",
    "verbose",
    "when",
    "where",
    "window",
    "with",
];

/// Names that have a meaning in documents beyond being a column.
const RESERVED_FIELDNAMES: &[&str] = &["name", "doctype", "amended_from"];

/// Quote an identifier for use in SQL: wrap in double quotes and double any
/// embedded double quote.
pub fn quote_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    for ch in name.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

/// The quoted table name for a DocType.
pub fn quote_table(meta: &Meta) -> String {
    quote_ident(&meta.table_name())
}

fn is_snake_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    s.len() <= MAX_IDENT_LEN
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Whether `s` is a Postgres reserved keyword.
pub fn is_reserved_word(s: &str) -> bool {
    RESERVED_WORDS.contains(&s)
}

/// Validate a fieldname declared in DocType metadata.
///
/// Rule: `^[a-z][a-z0-9_]{0,62}$`, not a Postgres reserved word, not a
/// standard column, not one of the names Loom gives a meaning to.
pub fn validate_fieldname(fieldname: &str) -> LoomResult<()> {
    if !is_snake_ident(fieldname) {
        return Err(LoomError::Validation(format!(
            "Invalid fieldname '{}': use lowercase letters, digits and underscores, \
             starting with a letter, at most {} characters",
            fieldname, MAX_IDENT_LEN
        )));
    }
    if is_reserved_word(fieldname) {
        return Err(LoomError::Validation(format!(
            "Invalid fieldname '{}': it is a reserved SQL word",
            fieldname
        )));
    }
    if STANDARD_FIELDS.iter().any(|(n, _)| *n == fieldname) {
        return Err(LoomError::Validation(format!(
            "Invalid fieldname '{}': it is a standard field every DocType already has",
            fieldname
        )));
    }
    if RESERVED_FIELDNAMES.contains(&fieldname) {
        return Err(LoomError::Validation(format!(
            "Invalid fieldname '{}': the name is reserved by Loom",
            fieldname
        )));
    }
    Ok(())
}

/// Validate a DocType name and the table name derived from it.
///
/// Rule: starts with a letter, then letters, digits and single spaces, at
/// most 61 characters; the derived snake_case table name must itself be a
/// valid identifier. Reserved words are allowed for table names (core has a
/// `User` DocType, table `user`) because table names are always quoted.
pub fn validate_doctype_name(name: &str) -> LoomResult<()> {
    let ok_chars = name.len() <= 61
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ')
        && !name.contains("  ")
        && !name.ends_with(' ');
    if !ok_chars {
        return Err(LoomError::Validation(format!(
            "Invalid DocType name '{}': use letters, digits and single spaces, \
             starting with a letter, at most 61 characters",
            name
        )));
    }
    let table = doctype_table_name(name);
    if !is_snake_ident(&table) {
        return Err(LoomError::Validation(format!(
            "Invalid DocType name '{}': its table name '{}' is not a valid SQL identifier",
            name, table
        )));
    }
    Ok(())
}

/// Validate every name in a DocType definition: the DocType name, each
/// fieldname (unique within the DocType), and the field references in
/// `title_field`, `search_fields`, `sort_field` and `fetch_from`.
pub fn validate_meta(meta: &Meta) -> LoomResult<()> {
    validate_doctype_name(&meta.name)?;

    let mut seen = std::collections::HashSet::new();
    for field in &meta.fields {
        validate_fieldname(&field.fieldname)
            .map_err(|e| LoomError::Validation(format!("{}: {}", meta.name, strip_prefix(&e))))?;
        if !seen.insert(field.fieldname.as_str()) {
            return Err(LoomError::Validation(format!(
                "{}: fieldname '{}' is used more than once",
                meta.name, field.fieldname
            )));
        }
    }

    for field in &meta.fields {
        if let Some(w) = &field.widget {
            let ok = w.split_once('.').is_some_and(|(ns, name)| {
                ns.len() >= 2
                    && ns
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                    && !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            });
            if !ok {
                return Err(LoomError::Validation(format!(
                    "{}: widget of '{}' must be <namespace>.<name>, a plugin's field type",
                    meta.name, field.fieldname
                )));
            }
        }
        if field.fieldtype == crate::doctype::meta::FieldType::Currency
            && field
                .precision
                .is_some_and(|p| u32::from(p) > crate::money::MAX_PRECISION)
        {
            return Err(LoomError::Validation(format!(
                "{}: precision of '{}' is at most {} for Currency fields",
                meta.name,
                field.fieldname,
                crate::money::MAX_PRECISION
            )));
        }
    }

    let column_ok = |f: &str| is_column(meta, f);
    if let Some(tf) = &meta.title_field {
        if !tf.is_empty() && !column_ok(tf) {
            return Err(LoomError::Validation(format!(
                "{}: title_field '{}' is not a field of this DocType",
                meta.name, tf
            )));
        }
    }
    if let Some(sf) = &meta.sort_field {
        if !sf.is_empty() && !column_ok(sf) {
            return Err(LoomError::Validation(format!(
                "{}: sort_field '{}' is not a field of this DocType",
                meta.name, sf
            )));
        }
    }
    for sf in &meta.search_fields {
        if !column_ok(sf) {
            return Err(LoomError::Validation(format!(
                "{}: search field '{}' is not a field of this DocType",
                meta.name, sf
            )));
        }
    }
    for field in &meta.fields {
        if let Some(fetch) = &field.fetch_from {
            let valid = fetch
                .split_once('.')
                .is_some_and(|(link, src)| column_ok(link) && is_snake_ident(src));
            if !valid {
                return Err(LoomError::Validation(format!(
                    "{}: fetch_from '{}' on '{}' must be '<link_field>.<fieldname>'",
                    meta.name, fetch, field.fieldname
                )));
            }
        }
    }
    Ok(())
}

fn strip_prefix(e: &LoomError) -> String {
    match e {
        LoomError::Validation(m) => m.clone(),
        other => other.to_string(),
    }
}

/// Check a name used as an identifier where no DocType metadata is at hand
/// (e.g. a script naming a field by string). Same rule as a fieldname, minus
/// the reserved-name checks, so standard columns are allowed.
pub fn check_identifier(name: &str) -> LoomResult<()> {
    if is_snake_ident(name) {
        Ok(())
    } else {
        Err(LoomError::Validation(format!(
            "Invalid identifier '{}'",
            name
        )))
    }
}

/// Whether `name` is a column of this DocType's table (a standard column or a
/// declared field that stores data).
pub fn is_column(meta: &Meta, name: &str) -> bool {
    STANDARD_FIELDS.iter().any(|(n, _)| *n == name)
        || (meta.is_submittable && name == "amended_from")
        || (meta.workflow.is_some() && name == "workflow_state")
        || meta.get_field(name).is_some_and(|f| {
            f.fieldtype.has_column() && f.fieldtype != crate::doctype::meta::FieldType::Table
        })
}

/// Check that a request- or script-supplied name is a column of the DocType.
pub fn check_column(meta: &Meta, name: &str) -> LoomResult<()> {
    if is_column(meta, name) {
        Ok(())
    } else {
        Err(LoomError::Validation(format!(
            "Unknown field '{}' for {}",
            name, meta.name
        )))
    }
}

/// Like [`check_column`], for names used to filter, group or sort: password
/// fields are refused, so their stored values cannot be probed.
pub fn check_queryable(meta: &Meta, name: &str) -> LoomResult<()> {
    check_column(meta, name)?;
    if meta
        .get_field(name)
        .is_some_and(|f| f.fieldtype == crate::doctype::meta::FieldType::Password)
    {
        return Err(LoomError::Validation(format!(
            "'{}' is a password field and cannot be queried",
            name
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_doubles_embedded_quotes() {
        assert_eq!(quote_ident("amount"), "\"amount\"");
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
        assert_eq!(quote_ident("x\" OR 1=1 --"), "\"x\"\" OR 1=1 --\"");
    }

    #[test]
    fn fieldname_rules() {
        assert!(validate_fieldname("grand_total").is_ok());
        assert!(validate_fieldname("a1").is_ok());
        for bad in [
            "", "Total", "1abc", "_x", "a-b", "a b", "a\"b", "select", "user", "id", "owner",
            "name", "doctype", "ünï",
        ] {
            assert!(
                validate_fieldname(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
        assert!(validate_fieldname(&"a".repeat(63)).is_ok());
        assert!(validate_fieldname(&"a".repeat(64)).is_err());
    }

    #[test]
    fn doctype_name_rules() {
        for good in [
            "Sales Invoice",
            "ToDo",
            "Item",
            "Gym Member 2",
            "User",
            "Order",
        ] {
            assert!(validate_doctype_name(good).is_ok(), "{good:?}");
        }
        for bad in [
            "",
            "1Item",
            "Sales  Invoice",
            "Item ",
            "Item\"",
            "Sales-Invoice",
        ] {
            assert!(
                validate_doctype_name(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }
}
