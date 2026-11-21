//! Converting values between JSON (documents) and Rhai `Dynamic`.
//!
//! Currency fields are JSON strings in documents (see `crate::money`) and
//! `Decimal` in scripts, so `doc.amount + doc.tax` is exact decimal
//! arithmetic. Which keys are Currency comes from the DocType, so document
//! conversion takes a [`CurrencyMap`]; a `Decimal` going back to JSON is
//! always written as a string.

use std::collections::{HashMap, HashSet};

use rhai::{Dynamic, Map};
use serde_json::Value;

use crate::doctype::meta::{FieldType, Meta};
use crate::doctype::DocTypeRegistry;

/// Which keys of a document (and of its child rows) are Currency fields.
#[derive(Debug, Clone, Default)]
pub struct CurrencyMap {
    fields: HashSet<String>,
    children: HashMap<String, CurrencyMap>,
}

impl CurrencyMap {
    /// Build the map for a DocType, following Table fields into child
    /// DocTypes (unknown child DocTypes are skipped).
    pub async fn for_meta(meta: &Meta, registry: &DocTypeRegistry) -> Self {
        let mut map = CurrencyMap::default();
        for f in &meta.fields {
            match f.fieldtype {
                FieldType::Currency => {
                    map.fields.insert(f.fieldname.clone());
                }
                FieldType::Table => {
                    if let Some(child) = f.options.as_deref() {
                        if let Ok(child_meta) = registry.get_meta(child).await {
                            let child_map = Box::pin(Self::for_meta(&child_meta, registry)).await;
                            map.children.insert(f.fieldname.clone(), child_map);
                        }
                    }
                }
                _ => {}
            }
        }
        map
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.children.is_empty()
    }
}

/// Convert a script value to JSON. `Decimal` becomes a string; values with
/// no JSON form (functions, custom types) become `null`.
pub fn dynamic_to_json(d: &Dynamic) -> Value {
    if d.is_unit() {
        return Value::Null;
    }
    if let Ok(b) = d.as_bool() {
        return Value::Bool(b);
    }
    if let Ok(i) = d.as_int() {
        return Value::from(i);
    }
    if let Ok(f) = d.as_float() {
        return serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null);
    }
    if let Ok(dec) = d.as_decimal() {
        return Value::String(dec.normalize().to_string());
    }
    if d.is_string() || d.is_char() {
        return Value::String(d.to_string());
    }
    if let Some(arr) = d.read_lock::<rhai::Array>() {
        return Value::Array(arr.iter().map(dynamic_to_json).collect());
    }
    if let Some(map) = d.read_lock::<Map>() {
        return Value::Object(
            map.iter()
                .map(|(k, v)| (k.to_string(), dynamic_to_json(v)))
                .collect(),
        );
    }
    rhai::serde::from_dynamic(d).unwrap_or(Value::Null)
}

/// Convert JSON to a script value, with no Currency knowledge.
pub fn json_to_dynamic(v: &Value) -> Dynamic {
    doc_to_dynamic(v, &CurrencyMap::default())
}

/// Convert a document (or an array of documents) to a script value, turning
/// its Currency fields into `Decimal`.
pub fn doc_to_dynamic(v: &Value, currency: &CurrencyMap) -> Dynamic {
    match v {
        Value::Null => Dynamic::UNIT,
        Value::Bool(b) => Dynamic::from(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Dynamic::from(i),
            None => Dynamic::from(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => Dynamic::from(s.clone()),
        Value::Array(items) => Dynamic::from(
            items
                .iter()
                .map(|i| doc_to_dynamic(i, currency))
                .collect::<rhai::Array>(),
        ),
        Value::Object(obj) => {
            let plain = CurrencyMap::default();
            let mut map = Map::new();
            for (k, val) in obj {
                let d = if currency.fields.contains(k) {
                    match crate::money::parse_decimal(val) {
                        Ok(Some(dec)) => Dynamic::from_decimal(dec),
                        _ => doc_to_dynamic(val, &plain),
                    }
                } else if let Some(child) = currency.children.get(k) {
                    doc_to_dynamic(val, child)
                } else {
                    doc_to_dynamic(val, &plain)
                };
                map.insert(k.as_str().into(), d);
            }
            Dynamic::from_map(map)
        }
    }
}
