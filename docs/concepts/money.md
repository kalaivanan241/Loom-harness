# Money

Currency fields are exact decimals everywhere: in the database, in the
REST API, in validation and in scripts. Nothing on the server converts a
Currency value to a binary float.

## In the API: strings

Currency values are **JSON strings** with exactly the field's precision:

```json
{ "rate": "19.99", "qty": 3, "amount": "59.97" }
```

On input, a Currency field accepts a string (`"19.99"`) or a JSON number
(`19.99`). Numbers are parsed from their JSON text, not through a float.
Invalid values (`"12abc"`, `true`) and values with more than 12 digits
before the decimal point are validation errors.

Why strings and not `serde_json`'s `arbitrary_precision`: that feature is
global to the build (it changes `serde_json::Number` for every crate that
uses it), and JavaScript clients would still parse long numbers into
doubles. A string survives every hop.

## Precision and rounding

Set on the field, in DocType JSON:

```json
{ "fieldname": "grand_total", "fieldtype": "Currency", "precision": 2, "rounding": "half_up" }
```

| Setting | Values | Default |
|---|---|---|
| `precision` | 0–6 decimal places | 2 |
| `rounding` (field) | `half_up`, `half_even` | the DocType's `rounding` |
| `rounding` (DocType) | `half_up`, `half_even` | `half_up` |

- `half_up` (commercial rounding): halves round away from zero — 2.345 → 2.35,
  −2.345 → −2.35. This is what invoices and most tax rules expect.
- `half_even` (banker's rounding): halves round to the even neighbour —
  2.345 → 2.34, 2.355 → 2.36. Better for long statistical sums.

Values are rounded to the field's policy **when they are saved**, whether
they come from the API, a script or a fixture. Storage is `NUMERIC(18, 6)`.

## In scripts: Decimal

Hooks receive Currency fields as Rhai `Decimal`, and documents returned by
`loom_db_get_doc` / `loom_db_get_all` / `loom_db_insert` do too. Decimal
supports `+ - * /`, comparisons, and arithmetic with integers. See
[Rhai Scripting](scripting.md#money-currency-fields) for `decimal()`,
`round_money()` and `round_money_even()`.

Float and Percent fields stay `DOUBLE PRECISION` and are floats in scripts;
do not use them for money.
