//! Running a changeset's script tests against sample data, with the
//! changeset applied inside a transaction that is always rolled back.

use std::str::FromStr;
use std::sync::Arc;

use serde_json::Value;
use sqlx::PgPool;

use super::engine::{apply_in, Resolved};
use super::ops::{ChangesetOp, TestResult};
use crate::context::RequestContext;
use crate::doctype::{controller, DocTypeRegistry, RhaiHookRunner};
use crate::error::LoomResult;
use crate::script::ScriptLimits;

/// Values are equal if they are equal JSON, or both parse as the same
/// decimal number ("0.3" == "0.30" == 0.3).
pub fn values_match(expected: &Value, actual: &Value) -> bool {
    if expected == actual {
        return true;
    }
    let num = |v: &Value| match v {
        Value::Number(n) => rust_decimal::Decimal::from_str(&n.to_string()).ok(),
        Value::String(s) => rust_decimal::Decimal::from_str(s.trim()).ok(),
        _ => None,
    };
    match (num(expected), num(actual)) {
        (Some(a), Some(b)) => a == b,
        _ => match (expected, actual) {
            (Value::Bool(b), Value::Number(n)) | (Value::Number(n), Value::Bool(b)) => {
                n.as_i64() == Some(i64::from(*b))
            }
            _ => false,
        },
    }
}

/// Run every test of every `set_script` operation. The changeset (schema,
/// metadata and scripts) is applied in a transaction that is rolled back,
/// and each test runs in its own savepoint, so tests cannot see each other
/// and nothing is ever kept.
pub async fn run_script_tests(
    pool: &PgPool,
    registry: &DocTypeRegistry,
    resolved: &Resolved,
    ops: &[ChangesetOp],
    limits: ScriptLimits,
) -> LoomResult<Vec<TestResult>> {
    let mut results = Vec::new();
    // A DocType's last script is the one applied; earlier versions' tests
    // describe code that's gone, so only the last one's run.
    let mut latest: Vec<(&String, &Vec<super::ops::ScriptTest>)> = Vec::new();
    for op in ops {
        if let ChangesetOp::SetScript { doctype, tests, .. } = op {
            latest.retain(|(d, _)| *d != doctype);
            latest.push((doctype, tests));
        }
    }
    let tests: Vec<(&String, &super::ops::ScriptTest)> = latest
        .into_iter()
        .flat_map(|(doctype, tests)| tests.iter().map(move |t| (doctype, t)))
        .collect();
    if tests.is_empty() {
        return Ok(results);
    }

    let mut tx = pool.begin().await?;
    // Destructive changes are fine here: the transaction is rolled back.
    // A registry and hook runner that see the changeset's world.
    let temp = Arc::new(registry.deep_clone().await);
    let ctx = crate::context::RequestContext::system(pool.clone(), temp.clone());
    apply_in(&mut tx, resolved, true, &ctx).await?;
    for meta in resolved.doctypes.values().flatten() {
        temp.register(meta.clone()).await;
    }
    for (name, after) in &resolved.doctypes {
        if after.is_none() {
            temp.unregister(name).await;
        }
    }
    let hooks = RhaiHookRunner::new(
        Arc::new(crate::script::create_engine()),
        crate::script::ScriptCache::new(),
    )
    .with_limits(limits);
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT COALESCE(doctype, name), script FROM \"__script\"")
            .fetch_all(&mut *tx)
            .await?;
    for (doctype, script) in rows {
        hooks.load_site_script(&doctype, script).await;
    }
    let ctx = RequestContext::system(pool.clone(), temp.clone());

    for (script_doctype, test) in tests {
        let doctype = test
            .doctype
            .clone()
            .unwrap_or_else(|| script_doctype.clone());
        sqlx::query("SAVEPOINT loom_script_test")
            .execute(&mut *tx)
            .await?;
        let outcome: Result<Value, String> = async {
            for s in &test.setup {
                let meta = temp.get_meta(&s.doctype).await.map_err(|e| e.to_string())?;
                let mut doc = s.doc.clone();
                controller::insert_in(&mut tx, &ctx, &meta, &mut doc, &hooks)
                    .await
                    .map_err(|e| format!("setup {} failed: {}", s.doctype, e))?;
            }
            let meta = temp.get_meta(&doctype).await.map_err(|e| e.to_string())?;
            let mut doc = test.doc.clone();
            controller::insert_in(&mut tx, &ctx, &meta, &mut doc, &hooks)
                .await
                .map_err(|e| e.to_string())
        }
        .await;
        sqlx::query("ROLLBACK TO SAVEPOINT loom_script_test")
            .execute(&mut *tx)
            .await?;

        let (passed, message) = match (&test.expect_error, outcome) {
            (Some(want), Err(err)) if err.contains(want.as_str()) => {
                (true, format!("failed as expected: {}", err))
            }
            (Some(want), Err(err)) => (
                false,
                format!("expected an error containing '{}', got: {}", want, err),
            ),
            (Some(want), Ok(_)) => (
                false,
                format!(
                    "expected an error containing '{}', but the insert succeeded",
                    want
                ),
            ),
            (None, Err(err)) => (false, format!("insert failed: {}", err)),
            (None, Ok(saved)) => {
                let mismatches: Vec<String> = test
                    .expect
                    .iter()
                    .filter(|(k, v)| {
                        !values_match(v, saved.get(k.as_str()).unwrap_or(&Value::Null))
                    })
                    .map(|(k, v)| {
                        format!(
                            "{}: expected {}, got {}",
                            k,
                            v,
                            saved.get(k.as_str()).unwrap_or(&Value::Null)
                        )
                    })
                    .collect();
                if mismatches.is_empty() {
                    (true, "ok".to_string())
                } else {
                    (false, mismatches.join("; "))
                }
            }
        };
        results.push(TestResult {
            script: script_doctype.clone(),
            name: test.name.clone(),
            passed,
            message,
        });
    }
    tx.rollback().await?;
    Ok(results)
}
