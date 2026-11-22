//! `crypto`, `decimal` and `date`: synchronous helpers with no I/O and no
//! permissions, run in Rust so they follow the same rules as the core.
//! `decimal` rounds with [`loom_core::money`], the code Currency fields use.

use chrono::{Duration, NaiveDate, Utc};
use hmac::{Hmac, Mac};
use loom_core::money::{self, MoneyPolicy, Rounding};
use rand::RngCore;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::HostError;

pub const SYNC_HELPERS: &[&str] = &[
    "crypto.sha256",
    "crypto.hmacSha256",
    "crypto.randomId",
    "crypto.timingSafeEqual",
    "decimal.add",
    "decimal.sub",
    "decimal.mul",
    "decimal.div",
    "decimal.round",
    "decimal.compare",
    "decimal.format",
    "date.today",
    "date.now",
    "date.addDays",
    "date.diffDays",
];

/// Serve one helper call, or `None` if `service.method` is not a helper.
pub fn call(service: &str, method: &str, args: &[Value]) -> Option<Result<Value, HostError>> {
    let name = format!("{service}.{method}");
    if !SYNC_HELPERS.contains(&name.as_str()) {
        return None;
    }
    let text = |i: usize| -> Result<String, HostError> {
        args.get(i)
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| type_error(&name, &format!("argument {} must be a string", i + 1)))
    };
    let dec = |i: usize| -> Result<Decimal, HostError> {
        let v = args.get(i).unwrap_or(&Value::Null);
        money::parse_decimal(v)
            .map_err(|e| type_error(&name, &e.to_string()))?
            .ok_or_else(|| type_error(&name, &format!("argument {} must be a number", i + 1)))
    };
    let places = |i: usize, default: u32| -> Result<u32, HostError> {
        match args.get(i) {
            None | Some(Value::Null) => Ok(default),
            Some(v) => v
                .as_u64()
                .filter(|n| *n <= 18)
                .map(|n| n as u32)
                .ok_or_else(|| type_error(&name, "decimal places must be 0-18")),
        }
    };
    let date = |i: usize| -> Result<NaiveDate, HostError> {
        let s = text(i)?;
        NaiveDate::parse_from_str(&s, "%Y-%m-%d")
            .map_err(|_| type_error(&name, &format!("'{s}' is not a YYYY-MM-DD date")))
    };

    Some((|| {
        Ok(match name.as_str() {
            "crypto.sha256" => json!(hex(&Sha256::digest(text(0)?.as_bytes()))),
            "crypto.hmacSha256" => {
                let mut mac = Hmac::<Sha256>::new_from_slice(text(0)?.as_bytes())
                    .map_err(|e| type_error(&name, &e.to_string()))?;
                mac.update(text(1)?.as_bytes());
                json!(hex(&mac.finalize().into_bytes()))
            }
            "crypto.randomId" => {
                let n = places(0, 16)?.clamp(1, 64) as usize;
                let mut bytes = vec![0u8; n];
                rand::thread_rng().fill_bytes(&mut bytes);
                json!(hex(&bytes))
            }
            "crypto.timingSafeEqual" => {
                json!(bool::from(text(0)?.as_bytes().ct_eq(text(1)?.as_bytes())))
            }
            "decimal.add" => json!((dec(0)? + dec(1)?).to_string()),
            "decimal.sub" => json!((dec(0)? - dec(1)?).to_string()),
            "decimal.mul" => json!(dec(0)?
                .checked_mul(dec(1)?)
                .ok_or_else(|| type_error(&name, "the result is too large"))?
                .to_string()),
            "decimal.div" => {
                let divisor = dec(1)?;
                if divisor.is_zero() {
                    return Err(HostError::new(
                        "RangeError",
                        "decimal.div: division by zero",
                    ));
                }
                json!((dec(0)? / divisor).normalize().to_string())
            }
            "decimal.round" | "decimal.format" => {
                let rounding = match args.get(2).and_then(Value::as_str) {
                    None | Some("half_up") => Rounding::HalfUp,
                    Some("half_even") => Rounding::HalfEven,
                    Some(other) => {
                        return Err(type_error(
                            &name,
                            &format!("rounding '{other}' must be half_up or half_even"),
                        ))
                    }
                };
                let policy = MoneyPolicy {
                    precision: places(1, 2)?,
                    rounding,
                };
                json!(policy.format(dec(0)?))
            }
            "decimal.compare" => json!(match dec(0)?.cmp(&dec(1)?) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }),
            "date.today" => json!(Utc::now().date_naive().to_string()),
            "date.now" => json!(Utc::now().to_rfc3339()),
            "date.addDays" => {
                let n = args.get(1).and_then(Value::as_i64).ok_or_else(|| {
                    type_error(&name, "argument 2 must be a whole number of days")
                })?;
                json!((date(0)? + Duration::days(n)).to_string())
            }
            "date.diffDays" => json!((date(1)? - date(0)?).num_days()),
            _ => unreachable!("listed in SYNC_HELPERS"),
        })
    })())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn type_error(call: &str, message: &str) -> HostError {
    HostError::new("TypeError", format!("{call}: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, args: Value) -> Result<Value, HostError> {
        let (s, m) = name.split_once('.').unwrap();
        call(s, m, args.as_array().unwrap()).unwrap()
    }

    #[test]
    fn crypto() {
        assert_eq!(
            c("crypto.sha256", json!(["abc"])).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // RFC 4231 test case 2.
        assert_eq!(
            c(
                "crypto.hmacSha256",
                json!(["Jefe", "what do ya want for nothing?"])
            )
            .unwrap(),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            c("crypto.randomId", json!([]))
                .unwrap()
                .as_str()
                .unwrap()
                .len(),
            32
        );
        assert_eq!(
            c("crypto.timingSafeEqual", json!(["a", "a"])).unwrap(),
            true
        );
        assert_eq!(
            c("crypto.timingSafeEqual", json!(["a", "b"])).unwrap(),
            false
        );
    }

    #[test]
    fn decimals_round_like_currency_fields() {
        assert_eq!(c("decimal.add", json!(["0.1", "0.2"])).unwrap(), "0.3");
        assert_eq!(c("decimal.mul", json!(["19.99", 3])).unwrap(), "59.97");
        assert_eq!(c("decimal.div", json!(["10", "4"])).unwrap(), "2.5");
        assert_eq!(
            c("decimal.div", json!(["1", "0"])).unwrap_err().name,
            "RangeError"
        );
        assert_eq!(c("decimal.round", json!(["2.345", 2])).unwrap(), "2.35");
        assert_eq!(
            c("decimal.round", json!(["2.345", 2, "half_even"])).unwrap(),
            "2.34"
        );
        assert_eq!(c("decimal.format", json!(["5", 2])).unwrap(), "5.00");
        assert_eq!(c("decimal.compare", json!(["1.10", "1.1"])).unwrap(), 0);
        assert_eq!(
            c("decimal.add", json!(["x", "1"])).unwrap_err().name,
            "TypeError"
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            c("date.addDays", json!(["2026-02-27", 2])).unwrap(),
            "2026-03-01"
        );
        assert_eq!(
            c("date.diffDays", json!(["2026-01-01", "2026-03-01"])).unwrap(),
            59
        );
        assert!(c("date.addDays", json!(["27/02/2026", 1])).is_err());
        assert!(call("date", "parse", &[]).is_none());
    }
}
