//! Sample data for a Studio sandbox: generated from the DocTypes (the
//! default), or, when the admin allows it for the session, a small
//! anonymised copy of the real site's rows.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use loom_core::doctype::controller::{self, NoopHookRunner};
use loom_core::doctype::meta::{DocFieldMeta, FieldType, Meta};
use loom_core::doctype::DocTypeRegistry;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::sandbox::Sandbox;

/// DocTypes that get sample rows: not child tables, singles or the
/// protected core ones.
fn sampled(meta: &Meta) -> bool {
    !meta.is_child_table && !meta.is_single && !meta.protected && meta.name != "DocType"
}

/// Parents before the DocTypes that link to them.
fn in_link_order(metas: &[Meta]) -> Vec<Meta> {
    let names: BTreeSet<&str> = metas.iter().map(|m| m.name.as_str()).collect();
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    let mut left: Vec<&Meta> = metas.iter().collect();
    while !left.is_empty() {
        let before = left.len();
        left.retain(|m| {
            let ready = m.fields.iter().all(|f| {
                f.fieldtype != FieldType::Link
                    || f.options
                        .as_deref()
                        .is_none_or(|t| t == m.name || !names.contains(t) || done.contains(t))
            });
            if ready {
                done.insert(m.name.clone());
                out.push((*m).clone());
            }
            !ready
        });
        if left.len() == before {
            // A cycle: the rest in any order; their links may stay empty.
            out.extend(left.drain(..).cloned());
        }
    }
    out
}

const WORDS: &[&str] = &[
    "Acme",
    "Globex",
    "Initech",
    "Umbrella",
    "Hooli",
    "Vandelay",
    "Stark",
    "Wayne",
    "Tyrell",
    "Cyberdyne",
    "Northwind",
    "Contoso",
    "Fabrikam",
    "Wonka",
    "Gringotts",
];

fn value_for(
    field: &DocFieldMeta,
    n: usize,
    rng: &mut StdRng,
    ids: &HashMap<String, Vec<String>>,
) -> Option<Value> {
    let name = field.fieldname.to_lowercase();
    let label = field
        .label
        .clone()
        .unwrap_or_else(|| field.fieldname.replace('_', " "));
    let today = chrono::Utc::now().date_naive();
    Some(match field.fieldtype {
        FieldType::Data if name.contains("email") => json!(format!("person{n}@example.com")),
        FieldType::Data if name.contains("phone") || name.contains("mobile") => {
            json!(format!("+1555{:07}", rng.gen_range(0..10_000_000)))
        }
        FieldType::Data => json!(format!(
            "{} {} {n}",
            WORDS[rng.gen_range(0..WORDS.len())],
            label
        )),
        FieldType::Link => {
            let target = field.options.as_deref()?;
            let pool = ids.get(target)?;
            json!(pool.get(rng.gen_range(0..pool.len().max(1)))?)
        }
        FieldType::Select => {
            let options: Vec<&str> = field
                .options
                .as_deref()?
                .lines()
                .map(str::trim)
                .filter(|o| !o.is_empty())
                .collect();
            json!(options.get(rng.gen_range(0..options.len().max(1)))?)
        }
        FieldType::Int => json!(rng.gen_range(1..100)),
        FieldType::Float | FieldType::Currency => {
            json!((rng.gen_range(1_000..500_000) as f64) / 100.0)
        }
        FieldType::Percent => json!(rng.gen_range(0..100)),
        FieldType::Check => json!(rng.gen_bool(0.5)),
        // From two months ago to a month ahead: some past due, some not.
        FieldType::Date => {
            json!((today + chrono::Duration::days(rng.gen_range(-60..30))).to_string())
        }
        FieldType::Datetime => json!(format!(
            "{} {:02}:{:02}:00",
            today + chrono::Duration::days(rng.gen_range(-60..30)),
            rng.gen_range(8..18),
            rng.gen_range(0..60)
        )),
        FieldType::Time => json!(format!(
            "{:02}:{:02}:00",
            rng.gen_range(8..18),
            rng.gen_range(0..60)
        )),
        FieldType::Text | FieldType::SmallText | FieldType::LongText | FieldType::TextEditor => {
            json!(format!("Sample {label} for record {n}."))
        }
        FieldType::Color => json!("#336699"),
        _ => return None,
    })
}

fn generated_doc(
    meta: &Meta,
    n: usize,
    rng: &mut StdRng,
    ids: &HashMap<String, Vec<String>>,
    children: &HashMap<String, Meta>,
) -> Option<Map<String, Value>> {
    let mut doc = Map::new();
    for f in &meta.fields {
        if f.fieldtype == FieldType::Table {
            let child = children.get(f.options.as_deref().unwrap_or_default())?;
            let rows: Vec<Value> = (0..rng.gen_range(1..4))
                .filter_map(|i| {
                    generated_doc(child, n * 10 + i, rng, ids, children).map(Value::Object)
                })
                .collect();
            doc.insert(f.fieldname.clone(), Value::Array(rows));
            continue;
        }
        if !f.fieldtype.has_column() || f.read_only {
            continue;
        }
        match value_for(f, n, rng, ids) {
            Some(v) => {
                doc.insert(f.fieldname.clone(), v);
            }
            // A required link with nothing to link to: no such row.
            None if f.reqd => return None,
            None => {}
        }
    }
    Some(doc)
}

/// Up to `rows` generated records per DocType, the same ones every time.
/// Returns how many each got.
pub async fn generate(sb: &Sandbox, rows: usize) -> Result<BTreeMap<String, usize>, String> {
    let mut metas = Vec::new();
    for name in &sb.table_names() {
        metas.push(
            sb.registry
                .get_meta(name)
                .await
                .map_err(|e| e.to_string())?,
        );
    }
    let children: HashMap<String, Meta> = metas
        .iter()
        .filter(|m| m.is_child_table)
        .map(|m| (m.name.clone(), m.clone()))
        .collect();
    let parents: Vec<Meta> = metas.into_iter().filter(sampled).collect();
    let ctx = sb.system();
    let mut rng = StdRng::seed_from_u64(7);
    let mut ids: HashMap<String, Vec<String>> = HashMap::new();
    let mut counts = BTreeMap::new();
    for meta in in_link_order(&parents) {
        let mut made = 0;
        for n in 1..=rows {
            let Some(doc) = generated_doc(&meta, n, &mut rng, &ids, &children) else {
                continue;
            };
            let mut doc = Value::Object(doc);
            if let Ok(saved) = controller::insert(&ctx, &meta, &mut doc, &NoopHookRunner).await {
                if let Some(id) = saved["id"].as_str() {
                    ids.entry(meta.name.clone())
                        .or_default()
                        .push(id.to_string());
                }
                made += 1;
            }
        }
        counts.insert(meta.name.clone(), made);
    }
    Ok(counts)
}

/// A stand-in for `value` in `field`, the same for the same value
/// everywhere (so equal values stay equal).
fn anonymise(field: &DocFieldMeta, value: &str) -> String {
    let h = &crate::package::sha256_hex(format!("{}:{value}", field.fieldname).as_bytes())[..8];
    let name = field.fieldname.to_lowercase();
    if name.contains("email") || value.contains('@') {
        format!("user-{h}@example.com")
    } else if name.contains("phone") || name.contains("mobile") {
        let digits: String = h
            .chars()
            .map(|c| char::from(b'0' + (c as u8 % 10)))
            .collect();
        format!("+1555{digits}")
    } else {
        format!("{}-{h}", field.fieldname)
    }
}

/// Copy up to `rows` of each sampled DocType's newest rows from the real
/// site, with their child rows, ids kept (so links resolve) and every
/// Data field (emails and phones among them) replaced by a stand-in.
pub async fn copy_anonymised(
    site: &PgPool,
    site_registry: &DocTypeRegistry,
    sb: &Sandbox,
    rows: usize,
) -> Result<BTreeMap<String, usize>, String> {
    let mut counts = BTreeMap::new();
    for name in &sb.table_names() {
        let meta = site_registry
            .get_meta(name)
            .await
            .map_err(|e| e.to_string())?;
        if !sampled(&meta) {
            continue;
        }
        let parents = copy_rows(
            site,
            sb,
            &meta,
            &format!("ORDER BY modified DESC LIMIT {rows}"),
            None,
        )
        .await?;
        counts.insert(meta.name.clone(), parents.len());
        for f in meta
            .fields
            .iter()
            .filter(|f| f.fieldtype == FieldType::Table)
        {
            let Some(child) = f.options.as_deref() else {
                continue;
            };
            let Ok(child_meta) = site_registry.get_meta(child).await else {
                continue;
            };
            copy_rows(site, sb, &child_meta, "", Some(&parents)).await?;
        }
    }
    Ok(counts)
}

async fn copy_rows(
    site: &PgPool,
    sb: &Sandbox,
    meta: &Meta,
    tail: &str,
    parents: Option<&[String]>,
) -> Result<Vec<String>, String> {
    let table =
        loom_core::ident::quote_ident(&loom_core::doctype::meta::doctype_table_name(&meta.name));
    let rows: Vec<Value> = match parents {
        None => {
            sqlx::query_scalar(&format!("SELECT to_jsonb(t.*) FROM {table} t {tail}"))
                .fetch_all(site)
                .await
        }
        Some(ids) => {
            sqlx::query_scalar(&format!(
                "SELECT to_jsonb(t.*) FROM {table} t WHERE parent = ANY($1)"
            ))
            .bind(ids)
            .fetch_all(site)
            .await
        }
    }
    .map_err(|e| e.to_string())?;
    let data_fields: Vec<&DocFieldMeta> = meta
        .fields
        .iter()
        .filter(|f| f.fieldtype == FieldType::Data)
        .collect();
    let mut kept = Vec::new();
    for mut row in rows {
        for f in &data_fields {
            if let Some(v) = row.get(&f.fieldname).and_then(Value::as_str) {
                let stand_in = anonymise(f, v);
                row[&f.fieldname] = json!(stand_in);
            }
        }
        if let Some(id) = row["id"].as_str() {
            kept.push(id.to_string());
        }
        sqlx::query(&format!(
            "INSERT INTO {table} SELECT * FROM jsonb_populate_record(NULL::{table}, $1) ON CONFLICT DO NOTHING"
        ))
        .bind(&row)
        .execute(&sb.pool)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(kept)
}
