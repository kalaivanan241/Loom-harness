use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use crate::doctype::meta::{FieldType, Meta};
use crate::error::LoomResult;
use crate::ident::quote_ident;

/// User Permission: link-based filtering.
/// e.g., "User X can only see documents where company = 'Acme'"
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPermission {
    pub user: String,
    /// The DocType this permission applies to (e.g., "Company")
    pub allow: String,
    /// The specific value (e.g., "Acme Corp")
    pub for_value: String,
    /// If set, this permission only applies to this specific DocType's documents
    #[serde(default)]
    pub applicable_for: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

/// Load all User Permissions for a given user from the `__user_permission` table.
pub async fn get_user_permissions(
    conn: &mut PgConnection,
    user: &str,
) -> LoomResult<Vec<UserPermission>> {
    let rows: Vec<(String, String, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT user_email, allow, for_value, applicable_for, is_default \
         FROM \"__user_permission\" WHERE user_email = $1",
    )
    .bind(user)
    .fetch_all(&mut *conn)
    .await
    .unwrap_or_default();

    Ok(rows
        .into_iter()
        .map(
            |(user, allow, for_value, applicable_for, is_default)| UserPermission {
                user,
                allow,
                for_value,
                applicable_for,
                is_default,
            },
        )
        .collect())
}

/// Whether a single document is visible under the user's permissions: for
/// each restricted DocType, the document itself (if it is that DocType) or
/// every Link field pointing at it must hold an allowed value. Empty links
/// are allowed.
pub fn doc_allowed_by_user_perms(
    meta: &Meta,
    user_perms: &[UserPermission],
    doc: &serde_json::Value,
) -> bool {
    let mut allowed: std::collections::HashMap<&str, Vec<&str>> = std::collections::HashMap::new();
    for perm in user_perms {
        let applies = match &perm.applicable_for {
            Some(dt) => dt == &meta.name,
            None => true,
        };
        if applies {
            allowed
                .entry(perm.allow.as_str())
                .or_default()
                .push(perm.for_value.as_str());
        }
    }
    for (restricted, values) in &allowed {
        if *restricted == meta.name {
            let id = doc.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if !values.contains(&id) {
                return false;
            }
            continue;
        }
        for field in meta
            .fields
            .iter()
            .filter(|f| f.fieldtype == FieldType::Link && f.options.as_deref() == Some(*restricted))
        {
            match doc.get(&field.fieldname).and_then(|v| v.as_str()) {
                Some(v) if !v.is_empty() && !values.contains(&v) => return false,
                _ => {}
            }
        }
    }
    true
}

/// Build additional WHERE clauses that enforce User Permissions on a get_list query.
///
/// For each Link field in the DocType that points to a restricted DocType,
/// adds a filter: `link_field IN ('allowed_val_1', 'allowed_val_2', ...)`
///
/// Returns (clauses, bind_values) to be appended to the query.
pub fn build_user_perm_filters(
    meta: &Meta,
    user_perms: &[UserPermission],
    doctype: &str,
) -> (Vec<String>, Vec<String>) {
    let mut clauses = Vec::new();
    let mut bind_values = Vec::new();

    // Group user permissions by the DocType they restrict (the `allow` field)
    // Only include permissions that apply globally or specifically to this doctype
    let mut perm_map: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();

    for perm in user_perms {
        let applies = match &perm.applicable_for {
            Some(dt) => dt == doctype,
            None => true, // Global — applies to all DocTypes with matching Link fields
        };
        if applies {
            perm_map
                .entry(perm.allow.clone())
                .or_default()
                .push(perm.for_value.clone());
        }
    }

    if perm_map.is_empty() {
        return (clauses, bind_values);
    }

    // For each restricted DocType, find Link fields in this meta that point to it
    for (restricted_doctype, allowed_values) in &perm_map {
        // Check if this DocType itself is the restricted one (filter on "id" / "name")
        if restricted_doctype == doctype {
            let placeholders: Vec<String> = allowed_values
                .iter()
                .map(|v| {
                    bind_values.push(v.clone());
                    format!("${}", bind_values.len())
                })
                .collect();
            clauses.push(format!("\"id\" IN ({})", placeholders.join(", ")));
            continue;
        }

        // Find Link fields pointing to the restricted DocType
        for field in meta.fields.iter() {
            if field.fieldtype == FieldType::Link {
                let target = field.options.as_deref().unwrap_or("");
                if target == restricted_doctype {
                    let placeholders: Vec<String> = allowed_values
                        .iter()
                        .map(|v| {
                            bind_values.push(v.clone());
                            format!("${}", bind_values.len())
                        })
                        .collect();
                    clauses.push(format!(
                        "{} IN ({})",
                        quote_ident(&field.fieldname),
                        placeholders.join(", ")
                    ));
                }
            }
        }
    }

    (clauses, bind_values)
}
