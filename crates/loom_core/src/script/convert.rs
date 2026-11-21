//! Converting values between JSON (documents) and Rhai `Dynamic`.

use rhai::Dynamic;
use serde_json::Value;

/// Convert a script value to JSON. Values with no JSON form become `null`.
pub fn dynamic_to_json(d: &Dynamic) -> Value {
    rhai::serde::from_dynamic(d).unwrap_or(Value::Null)
}

/// Convert JSON to a script value.
pub fn json_to_dynamic(v: &Value) -> Dynamic {
    rhai::serde::to_dynamic(v).unwrap_or(Dynamic::UNIT)
}
