use rhai::{Dynamic, Engine};

/// Register the loom API functions into the Rhai engine.
/// Functions are registered as global functions callable from anywhere in scripts,
/// including inside `fn` definitions.
///
/// Available in scripts as: throw(msg), today(), now(), log(msg), msgprint(msg), date_diff(d1, d2)
pub fn register_loom_api(engine: &mut Engine) {
    // throw(msg) — raise a validation error
    engine.register_fn(
        "throw",
        |msg: &str| -> Result<(), Box<rhai::EvalAltResult>> { Err(msg.into()) },
    );

    register_decimal_api(engine);

    // msgprint(msg) — flash message (logged server-side)
    engine.register_fn("msgprint", |msg: &str| {
        tracing::info!("[msgprint] {}", msg);
    });

    // log(msg) — server log
    engine.register_fn("log", |msg: &str| {
        tracing::info!("[script] {}", msg);
    });

    // today() — current date as "YYYY-MM-DD"
    engine.register_fn("today", || -> String {
        chrono::Utc::now().format("%Y-%m-%d").to_string()
    });

    // now() — current datetime as ISO string
    engine.register_fn("now", || -> String { chrono::Utc::now().to_rfc3339() });

    // date_diff(date1, date2) — days between two date strings
    engine.register_fn("date_diff", |date1: &str, date2: &str| -> Dynamic {
        let d1 = chrono::NaiveDate::parse_from_str(date1, "%Y-%m-%d");
        let d2 = chrono::NaiveDate::parse_from_str(date2, "%Y-%m-%d");
        match (d1, d2) {
            (Ok(d1), Ok(d2)) => Dynamic::from((d1 - d2).num_days()),
            _ => Dynamic::from(0_i64),
        }
    });
}

/// Exact decimal helpers. Currency fields already arrive as `Decimal`;
/// these build decimals from other values and round them.
///
/// - `decimal("12.30")`, `decimal(12)`, `decimal(0.1)` — a `Decimal`
///   (a float is converted from its shortest text form, so `decimal(0.1)` is
///   exactly 0.1)
/// - `round_money(d, places)` — commercial rounding (halves away from zero)
/// - `round_money_even(d, places)` — banker's rounding (halves to even)
fn register_decimal_api(engine: &mut Engine) {
    use rust_decimal::{Decimal, RoundingStrategy};
    use std::str::FromStr;

    engine.register_fn(
        "decimal",
        |s: &str| -> Result<Decimal, Box<rhai::EvalAltResult>> {
            crate::money::parse_decimal_str(s.trim()).map_err(|e| e.to_string().into())
        },
    );
    engine.register_fn("decimal", |i: rhai::INT| -> Decimal { Decimal::from(i) });
    engine.register_fn(
        "decimal",
        |f: rhai::FLOAT| -> Result<Decimal, Box<rhai::EvalAltResult>> {
            Decimal::from_str(&f.to_string())
                .or_else(|_| Decimal::from_scientific(&format!("{:e}", f)))
                .map_err(|_| format!("{} cannot be represented as a decimal", f).into())
        },
    );
    engine.register_fn("decimal", |d: Decimal| -> Decimal { d });
    engine.register_fn("round_money", |d: Decimal, places: rhai::INT| -> Decimal {
        let p = places.clamp(0, 28) as u32;
        let mut r = d.round_dp_with_strategy(p, RoundingStrategy::MidpointAwayFromZero);
        r.rescale(p);
        r
    });
    engine.register_fn(
        "round_money_even",
        |d: Decimal, places: rhai::INT| -> Decimal {
            let p = places.clamp(0, 28) as u32;
            let mut r = d.round_dp_with_strategy(p, RoundingStrategy::MidpointNearestEven);
            r.rescale(p);
            r
        },
    );
}

#[cfg(test)]
mod tests {
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn engine() -> rhai::Engine {
        let mut e = crate::script::create_engine();
        super::register_loom_api(&mut e);
        e
    }

    #[test]
    fn decimal_arithmetic_is_exact() {
        let e = engine();
        let r: Decimal = e.eval(r#"decimal("0.1") + decimal("0.2")"#).unwrap();
        assert_eq!(r, Decimal::from_str("0.3").unwrap());
        let ok: bool = e
            .eval(r#"decimal("0.1") + decimal("0.2") == decimal("0.3")"#)
            .unwrap();
        assert!(ok);
        // Mixed with integers (quantities)
        let r: Decimal = e.eval(r#"decimal("19.99") * 3"#).unwrap();
        assert_eq!(r, Decimal::from_str("59.97").unwrap());
        let r: Decimal = e.eval(r#"decimal(0.1) * 3"#).unwrap();
        assert_eq!(r, Decimal::from_str("0.3").unwrap());
    }

    #[test]
    fn rounding_helpers() {
        let e = engine();
        let r: Decimal = e.eval(r#"round_money(decimal("2.345"), 2)"#).unwrap();
        assert_eq!(r.to_string(), "2.35");
        let r: Decimal = e.eval(r#"round_money_even(decimal("2.345"), 2)"#).unwrap();
        assert_eq!(r.to_string(), "2.34");
        let r: Decimal = e.eval(r#"round_money(decimal("10") / 3, 2)"#).unwrap();
        assert_eq!(r.to_string(), "3.33");
    }
}
