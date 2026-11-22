//! The `loom_*` functions scripts call: session, database, permissions,
//! dates, background jobs.
//!
//! Database functions do not touch the database themselves: they send a
//! [`DbRequest`] through a [`DbClient`] and wait for the reply (see
//! [`crate::host::broker`]). Errors are raised as script errors, so a failed write
//! fails the hook and rolls back the document operation.

use rhai::{Dynamic, Engine, EvalAltResult};
use serde_json::Value;

use super::runtime::{script_error, ScriptTrust};
use crate::host::{DbClient, DbRequest, Reply};

type RhaiResult<T> = Result<T, Box<EvalAltResult>>;

/// Who is running the script and what it may do.
#[derive(Debug, Clone)]
pub struct ScriptIdentity {
    pub user: String,
    pub roles: Vec<String>,
    pub trust: ScriptTrust,
    pub allow_sql: bool,
}

/// Register the full `loom_*` API into the Rhai engine.
pub fn register_db_api(engine: &mut Engine, client: DbClient, who: ScriptIdentity) {
    register_core_api(engine, client.clone(), who.clone());

    // loom_call — only in the outer engine, so a called script cannot call
    // again (no unbounded recursion).
    engine.register_fn(
        "loom_call",
        move |method: &str, args: Dynamic| -> RhaiResult<Dynamic> {
            let (app_name, method_name) = method
                .split_once('.')
                .ok_or_else(|| script_error("loom_call: method path must be 'app.method_name'"))?;
            if !is_plain_name(app_name) || !is_plain_name(method_name) {
                return Err(script_error(
                    "loom_call: app and method names may only contain a-z, 0-9 and _",
                ));
            }
            let script_path = format!("apps/{}/api/{}.rhai", app_name, method_name);
            let source = std::fs::read_to_string(&script_path)
                .map_err(|_| script_error(&format!("loom_call: {} not found", script_path)))?;

            let mut sub_engine = super::create_engine();
            super::api::register_loom_api(&mut sub_engine);
            register_core_api(&mut sub_engine, client.clone(), who.clone());
            let ast = sub_engine
                .compile(&source)
                .map_err(|e| script_error(&format!("loom_call compile error: {}", e)))?;
            if !ast.iter_functions().any(|f| f.name == "main") {
                return Err(script_error(&format!(
                    "loom_call: '{}' has no main() function",
                    method
                )));
            }
            let mut scope = rhai::Scope::new();
            let loom_map = Dynamic::from(rhai::Map::new());
            sub_engine.call_fn::<Dynamic>(&mut scope, &ast, "main", (args, loom_map))
        },
    );
}

fn is_plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Register all loom API functions except loom_call.
fn register_core_api(engine: &mut Engine, client: DbClient, who: ScriptIdentity) {
    register_session_api(engine, &who);
    register_db_read_api(engine, &client, &who);
    register_db_write_api(engine, &client);
    register_permission_api(engine, &client);
    register_date_api(engine);
    register_enqueue_api(engine, &client);
    register_sendmail_api(engine);
}

fn to_json(d: &Dynamic) -> Value {
    super::convert::dynamic_to_json(d)
}

// =========================================================================
// Session
// =========================================================================

fn register_session_api(engine: &mut Engine, who: &ScriptIdentity) {
    let user = who.user.clone();
    engine.register_fn("loom_session_user", move || -> String { user.clone() });
    let roles = who.roles.clone();
    engine.register_fn("loom_session_roles", move || -> Vec<Dynamic> {
        roles.iter().map(|s| Dynamic::from(s.clone())).collect()
    });
}

// =========================================================================
// DB reads
// =========================================================================

fn register_db_read_api(engine: &mut Engine, client: &DbClient, who: &ScriptIdentity) {
    let c = client.clone();
    engine.register_fn(
        "loom_db_get_doc",
        move |doctype: &str, name: &str| -> RhaiResult<Dynamic> {
            call(
                &c,
                DbRequest::GetDoc {
                    doctype: doctype.into(),
                    name: name.into(),
                },
            )
            .map(reply_to_dynamic)
        },
    );

    let c = client.clone();
    engine.register_fn(
        "loom_db_get_value",
        move |doctype: &str, filters: Dynamic, fieldname: &str| -> RhaiResult<Dynamic> {
            call(
                &c,
                DbRequest::GetValue {
                    doctype: doctype.into(),
                    filters: to_json(&filters),
                    fieldname: fieldname.into(),
                },
            )
            .map(reply_to_dynamic)
        },
    );

    let c = client.clone();
    engine.register_fn(
        "loom_db_get_all",
        move |doctype: &str, options: Dynamic| -> RhaiResult<Dynamic> {
            call(
                &c,
                DbRequest::GetAll {
                    doctype: doctype.into(),
                    options: to_json(&options),
                },
            )
            .map(reply_to_dynamic)
        },
    );

    let c = client.clone();
    engine.register_fn(
        "loom_db_exists",
        move |doctype: &str, filters: Dynamic| -> RhaiResult<bool> {
            call(
                &c,
                DbRequest::Exists {
                    doctype: doctype.into(),
                    filters: to_json(&filters),
                },
            )
            .map(|r| r.value.as_bool().unwrap_or(false))
        },
    );

    let c = client.clone();
    engine.register_fn(
        "loom_db_count",
        move |doctype: &str, filters: Dynamic| -> RhaiResult<i64> {
            call(
                &c,
                DbRequest::Count {
                    doctype: doctype.into(),
                    filters: to_json(&filters),
                },
            )
            .map(|r| r.value.as_i64().unwrap_or(0))
        },
    );

    // Raw SQL bypasses permissions, so it is only registered for app-file
    // scripts on sites that set `allow_script_sql`; everyone else gets an
    // error explaining what to use instead.
    if who.trust == ScriptTrust::App && who.allow_sql {
        let c = client.clone();
        engine.register_fn(
            "loom_db_sql",
            move |query: &str, params: Dynamic| -> RhaiResult<Dynamic> {
                call(
                    &c,
                    DbRequest::Sql {
                        query: query.into(),
                        params: to_json(&params),
                    },
                )
                .map(reply_to_dynamic)
            },
        );
    } else {
        engine.register_fn(
            "loom_db_sql",
            |_query: &str, _params: Dynamic| -> RhaiResult<Dynamic> {
                Err(script_error(
                    "loom_db_sql is disabled: use loom_db_get_all or loom_db_get_value, \
                     which apply permissions",
                ))
            },
        );
    }
}

// =========================================================================
// DB writes
// =========================================================================

fn amount_text(amount: &Dynamic) -> RhaiResult<String> {
    match to_json(amount) {
        Value::Number(n) => Ok(n.to_string()),
        Value::String(s) => Ok(s),
        _ => Err(script_error("loom_db_add_value: amount must be a number")),
    }
}

fn register_db_write_api(engine: &mut Engine, client: &DbClient) {
    let c = client.clone();
    let set_value = move |doctype: &str,
                          name: &str,
                          field: &str,
                          value: Dynamic,
                          options: Dynamic|
          -> RhaiResult<()> {
        call(
            &c,
            DbRequest::SetValue {
                doctype: doctype.into(),
                name: name.into(),
                field: field.into(),
                value: to_json(&value),
                options: to_json(&options),
            },
        )
        .map(|_| ())
    };
    let f = set_value.clone();
    engine.register_fn(
        "loom_db_set_value",
        move |doctype: &str, name: &str, field: &str, value: Dynamic| {
            f(doctype, name, field, value, Dynamic::UNIT)
        },
    );
    engine.register_fn("loom_db_set_value", set_value);

    let c = client.clone();
    let add_value = move |doctype: &str,
                          name: &str,
                          field: &str,
                          amount: Dynamic,
                          options: Dynamic|
          -> RhaiResult<()> {
        call(
            &c,
            DbRequest::AddValue {
                doctype: doctype.into(),
                name: name.into(),
                field: field.into(),
                amount: amount_text(&amount)?,
                options: to_json(&options),
            },
        )
        .map(|_| ())
    };
    let f = add_value.clone();
    engine.register_fn(
        "loom_db_add_value",
        move |doctype: &str, name: &str, field: &str, amount: Dynamic| {
            f(doctype, name, field, amount, Dynamic::UNIT)
        },
    );
    engine.register_fn("loom_db_add_value", add_value);

    let c = client.clone();
    let insert = move |doc: Dynamic, options: Dynamic| -> RhaiResult<Dynamic> {
        call(
            &c,
            DbRequest::Insert {
                doc: to_json(&doc),
                options: to_json(&options),
            },
        )
        .map(reply_to_dynamic)
    };
    let f = insert.clone();
    engine.register_fn("loom_db_insert", move |doc: Dynamic| f(doc, Dynamic::UNIT));
    engine.register_fn("loom_db_insert", insert);

    let c = client.clone();
    let delete = move |doctype: &str, name: &str, options: Dynamic| -> RhaiResult<()> {
        call(
            &c,
            DbRequest::Delete {
                doctype: doctype.into(),
                name: name.into(),
                options: to_json(&options),
            },
        )
        .map(|_| ())
    };
    let f = delete.clone();
    engine.register_fn("loom_db_delete", move |doctype: &str, name: &str| {
        f(doctype, name, Dynamic::UNIT)
    });
    engine.register_fn("loom_db_delete", delete);
}

// =========================================================================
// Permissions
// =========================================================================

fn register_permission_api(engine: &mut Engine, client: &DbClient) {
    let c = client.clone();
    engine.register_fn(
        "loom_has_permission",
        move |doctype: &str, ptype: &str| -> RhaiResult<bool> {
            call(
                &c,
                DbRequest::HasPermission {
                    doctype: doctype.into(),
                    ptype: ptype.into(),
                },
            )
            .map(|r| r.value.as_bool().unwrap_or(false))
        },
    );

    let c = client.clone();
    engine.register_fn(
        "loom_check_permission",
        move |doctype: &str, ptype: &str| -> RhaiResult<()> {
            let allowed = call(
                &c,
                DbRequest::HasPermission {
                    doctype: doctype.into(),
                    ptype: ptype.into(),
                },
            )?
            .value
            .as_bool()
            .unwrap_or(false);
            if allowed {
                Ok(())
            } else {
                Err(script_error(&format!(
                    "Permission denied: No {} permission for {}",
                    ptype, doctype
                )))
            }
        },
    );
}

// =========================================================================
// Date helpers
// =========================================================================

fn register_date_api(engine: &mut Engine) {
    engine.register_fn("loom_add_days", |date: &str, days: i64| -> String {
        match chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") {
            Ok(d) => (d + chrono::Duration::days(days))
                .format("%Y-%m-%d")
                .to_string(),
            Err(_) => date.to_string(),
        }
    });

    engine.register_fn("loom_add_months", |date: &str, months: i64| -> String {
        match chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") {
            Ok(d) => {
                let total_months = d.year() as i64 * 12 + d.month0() as i64 + months;
                let new_year = (total_months / 12) as i32;
                let new_month = (total_months % 12) as u32 + 1;
                let new_day = d.day().min(days_in_month(new_year, new_month));
                chrono::NaiveDate::from_ymd_opt(new_year, new_month, new_day)
                    .unwrap_or(d)
                    .format("%Y-%m-%d")
                    .to_string()
            }
            Err(_) => date.to_string(),
        }
    });
}

// =========================================================================
// Enqueue
// =========================================================================

fn register_enqueue_api(engine: &mut Engine, client: &DbClient) {
    let c = client.clone();
    let enqueue = move |method: &str, args: Dynamic, options: Dynamic| -> RhaiResult<()> {
        call(
            &c,
            DbRequest::Enqueue {
                method: method.into(),
                args: match to_json(&args) {
                    Value::Null => Value::Object(Default::default()),
                    v => v,
                },
                options: to_json(&options),
            },
        )
        .map(|_| ())
    };
    let f = enqueue.clone();
    engine.register_fn("loom_enqueue", move |method: &str, args: Dynamic| {
        f(method, args, Dynamic::UNIT)
    });
    engine.register_fn("loom_enqueue", enqueue);
}

// =========================================================================
// Sendmail
// =========================================================================

fn register_sendmail_api(engine: &mut Engine) {
    engine.register_fn("loom_sendmail", |options: Dynamic| {
        tracing::warn!(
            "loom_sendmail called (not yet implemented): {:?}",
            to_json(&options)
        );
    });
}

use chrono::Datelike;

fn days_in_month(year: i32, month: u32) -> u32 {
    chrono::NaiveDate::from_ymd_opt(
        if month == 12 { year + 1 } else { year },
        if month == 12 { 1 } else { month + 1 },
        1,
    )
    .unwrap_or(chrono::NaiveDate::from_ymd_opt(year, month, 28).unwrap())
    .pred_opt()
    .unwrap()
    .day()
}

/// Send a request and raise a failure as a script error.
fn call(client: &DbClient, req: DbRequest) -> RhaiResult<Reply> {
    client.call_blocking(req).map_err(|m| script_error(&m))
}

/// A reply as a Rhai value; Currency keys become `Decimal`.
fn reply_to_dynamic(r: Reply) -> Dynamic {
    match &r.currency {
        Some(map) => super::convert::doc_to_dynamic(&r.value, map),
        None => super::convert::json_to_dynamic(&r.value),
    }
}
