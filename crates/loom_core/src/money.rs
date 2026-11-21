//! Exact decimal handling for `Currency` fields.
//!
//! Policy (documented in `docs/concepts/money.md`):
//!
//! - Currency values travel through the API as **JSON strings** with exactly
//!   the field's precision, e.g. `"1250.50"`. Inputs may be strings or JSON
//!   numbers; numbers are parsed from their JSON text, never through float
//!   arithmetic.
//! - Each Currency field has a precision (`DocFieldMeta.precision`, default
//!   [`DEFAULT_PRECISION`]) and a rounding mode (`DocFieldMeta.rounding`,
//!   falling back to `Meta.rounding`, falling back to [`Rounding::HalfUp`]).
//! - Values are rounded to the field policy before they are written.
//! - Storage is `NUMERIC(18, 6)`: at most 12 integer digits and 6 decimals.

use std::str::FromStr;

use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::doctype::meta::{DocFieldMeta, Meta};
use crate::error::{LoomError, LoomResult};

/// Decimal places used for a Currency field that does not set `precision`.
pub const DEFAULT_PRECISION: u32 = 2;

/// The column scale (`NUMERIC(18, 6)`); no field can be more precise.
pub const MAX_PRECISION: u32 = 6;

/// Largest absolute value a Currency column can hold (12 integer digits).
const MAX_INTEGER_DIGITS: u32 = 12;

/// How a value is rounded to the field's precision.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ts_rs::TS,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Rounding {
    /// Commercial rounding: halves round away from zero (2.345 → 2.35).
    #[default]
    HalfUp,
    /// Banker's rounding: halves round to the even neighbour (2.345 → 2.34).
    HalfEven,
}

impl Rounding {
    fn strategy(self) -> RoundingStrategy {
        match self {
            Rounding::HalfUp => RoundingStrategy::MidpointAwayFromZero,
            Rounding::HalfEven => RoundingStrategy::MidpointNearestEven,
        }
    }
}

/// The precision and rounding that apply to one field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoneyPolicy {
    pub precision: u32,
    pub rounding: Rounding,
}

impl Default for MoneyPolicy {
    fn default() -> Self {
        Self {
            precision: DEFAULT_PRECISION,
            rounding: Rounding::HalfUp,
        }
    }
}

impl MoneyPolicy {
    pub fn for_field(meta: &Meta, field: &DocFieldMeta) -> Self {
        Self {
            precision: field
                .precision
                .map(u32::from)
                .unwrap_or(DEFAULT_PRECISION)
                .min(MAX_PRECISION),
            rounding: field.rounding.or(meta.rounding).unwrap_or_default(),
        }
    }

    pub fn round(&self, d: Decimal) -> Decimal {
        let mut r = d.round_dp_with_strategy(self.precision, self.rounding.strategy());
        r.rescale(self.precision);
        r
    }

    /// Round and render with exactly `precision` decimals.
    pub fn format(&self, d: Decimal) -> String {
        self.round(d).to_string()
    }
}

/// Parse a decimal from a JSON value. `null` and `""` are `None`.
pub fn parse_decimal(v: &Value) -> LoomResult<Option<Decimal>> {
    let text = match v {
        Value::Null => return Ok(None),
        Value::String(s) if s.trim().is_empty() => return Ok(None),
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(_) | Value::Array(_) | Value::Object(_) => {
            return Err(LoomError::Validation(format!("'{}' is not a number", v)))
        }
    };
    parse_decimal_str(&text).map(Some)
}

/// Parse a decimal from text, accepting plain (`12.50`) and scientific
/// (`1.25e3`) notation.
pub fn parse_decimal_str(text: &str) -> LoomResult<Decimal> {
    Decimal::from_str(text)
        .or_else(|_| Decimal::from_scientific(text))
        .map_err(|_| LoomError::Validation(format!("'{}' is not a valid decimal number", text)))
}

/// Validate, round and render a Currency input for storage.
pub fn normalize_input(meta: &Meta, field: &DocFieldMeta, v: &Value) -> LoomResult<Option<String>> {
    let Some(d) = parse_decimal(v).map_err(|e| label_error(meta, field, e))? else {
        return Ok(None);
    };
    let policy = MoneyPolicy::for_field(meta, field);
    let rounded = policy.round(d);
    let limit = Decimal::from(10u64.pow(MAX_INTEGER_DIGITS));
    if rounded.abs() >= limit {
        return Err(LoomError::Validation(format!(
            "{}: {} is too large (at most {} digits before the decimal point)",
            meta.name,
            field.label.as_deref().unwrap_or(&field.fieldname),
            MAX_INTEGER_DIGITS
        )));
    }
    Ok(Some(rounded.to_string()))
}

/// Render a stored Currency value (as read from the database, usually a
/// string from a `::text` cast) in the field's output form.
pub fn normalize_output(meta: &Meta, field: &DocFieldMeta, v: &Value) -> Value {
    match parse_decimal(v) {
        Ok(Some(d)) => Value::String(MoneyPolicy::for_field(meta, field).format(d)),
        _ => Value::Null,
    }
}

fn label_error(meta: &Meta, field: &DocFieldMeta, e: LoomError) -> LoomError {
    match e {
        LoomError::Validation(m) => LoomError::Validation(format!(
            "{}: {}: {}",
            meta.name,
            field.label.as_deref().unwrap_or(&field.fieldname),
            m
        )),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn d(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn exact_addition() {
        assert_eq!(d("0.1") + d("0.2"), d("0.3"));
    }

    #[test]
    fn rounding_modes() {
        let up = MoneyPolicy {
            precision: 2,
            rounding: Rounding::HalfUp,
        };
        let even = MoneyPolicy {
            precision: 2,
            rounding: Rounding::HalfEven,
        };
        assert_eq!(up.format(d("2.345")), "2.35");
        assert_eq!(even.format(d("2.345")), "2.34");
        assert_eq!(up.format(d("-2.345")), "-2.35");
        assert_eq!(up.format(d("7")), "7.00");
        assert_eq!(even.format(d("2.355")), "2.36");
    }

    #[test]
    fn parse_inputs() {
        assert_eq!(parse_decimal(&json!("12.50")).unwrap(), Some(d("12.50")));
        assert_eq!(parse_decimal(&json!(0.1)).unwrap(), Some(d("0.1")));
        assert_eq!(parse_decimal(&json!(12)).unwrap(), Some(d("12")));
        assert_eq!(parse_decimal(&json!("1.5e2")).unwrap(), Some(d("150")));
        assert_eq!(parse_decimal(&json!(null)).unwrap(), None);
        assert_eq!(parse_decimal(&json!("")).unwrap(), None);
        assert!(parse_decimal(&json!("abc")).is_err());
        assert!(parse_decimal(&json!(true)).is_err());
    }
}
