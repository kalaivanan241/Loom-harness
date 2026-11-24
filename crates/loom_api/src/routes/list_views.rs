//! A DocType's list views: tables, boards, galleries and timelines, each
//! with its own configuration (columns, the field to group by, the image
//! field, the date fields…) besides filters and sort.
//!
//! Shared views belong to the DocType: everyone who can read it sees them,
//! and System Managers make and change them. Personal views are their
//! owner's alone. A default view opens when the list is opened plainly:
//! the person's own default, else the shared one.

use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use loom_core::context::RequestContext;
use loom_core::doctype::meta::{FieldType, Meta};
use loom_core::perms::{has_permission, PermType};

use crate::server::AppState;

type ApiError = (StatusCode, Json<Value>);

fn refuse(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(json!({ "error": message.into() })))
}

fn db(e: sqlx::Error) -> ApiError {
    tracing::error!("list views: {}", e);
    refuse(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Couldn't read or save the list views",
    )
}

pub const KINDS: &[&str] = &["table", "board", "gallery", "timeline"];

/// Fields every record has, besides the DocType's own.
const STANDARD: &[&str] = &[
    "id",
    "owner",
    "creation",
    "modified",
    "modified_by",
    "docstatus",
];

async fn readable(state: &AppState, ctx: &RequestContext, doctype: &str) -> Result<Meta, ApiError> {
    let meta = state.registry.get_meta(doctype).await.map_err(|_| {
        refuse(
            StatusCode::NOT_FOUND,
            format!("There is no DocType {doctype}"),
        )
    })?;
    if !has_permission(&meta, None, PermType::Read, &ctx.user, &ctx.roles) {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            format!("You can't read {doctype}"),
        ));
    }
    Ok(meta)
}

const ROW: &str = "jsonb_build_object('id', id, 'name', name, 'kind', kind, 'config', config, \
    'shared', shared, 'owner', owner, 'is_default', is_default, 'position', position)";

/// GET /api/list-views/:doctype — the shared views and the person's own,
/// shared first, each in its order.
pub async fn list(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(doctype): Path<String>,
) -> Result<Json<Value>, ApiError> {
    readable(&state, &ctx, &doctype).await?;
    let rows: Vec<Value> = sqlx::query_scalar(&format!(
        "SELECT {ROW} FROM \"__list_view\" WHERE doctype = $1 AND (shared OR owner = $2) \
         ORDER BY shared DESC, position, created"
    ))
    .bind(&doctype)
    .bind(&ctx.user)
    .fetch_all(&state.pool)
    .await
    .map_err(db)?;
    let manager = ctx.has_role("System Manager");
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            let editable = if r["shared"] == true {
                manager
            } else {
                r["owner"] == ctx.user.as_str()
            };
            r["editable"] = json!(editable);
            r
        })
        .collect();
    Ok(Json(json!({ "data": rows })))
}

#[derive(Debug, Deserialize)]
pub struct ViewBody {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub config: Map<String, Value>,
    #[serde(default)]
    pub shared: bool,
    #[serde(default)]
    pub is_default: bool,
}

/// Check a view against its DocType: its kind, and that every field it
/// names exists and suits what it's used for.
pub fn validate(meta: &Meta, body: &ViewBody) -> Result<(), String> {
    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > 140 {
        return Err("A view's name has 1 to 140 characters".into());
    }
    if !KINDS.contains(&body.kind.as_str()) {
        return Err(format!("A view is one of: {}", KINDS.join(", ")));
    }
    let field = |name: &str| meta.fields.iter().find(|f| f.fieldname == name);
    let known = |name: &str| STANDARD.contains(&name) || field(name).is_some();
    let c = &body.config;
    let names = |key: &str| -> Vec<String> {
        c.get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    for key in ["columns", "card_fields"] {
        if let Some(bad) = names(key).into_iter().find(|n| !known(n)) {
            return Err(format!("{} has no field {bad}", meta.name));
        }
    }
    if let Some(sort) = c.get("sort_field").and_then(Value::as_str) {
        if !known(sort) {
            return Err(format!("{} has no field {sort} to sort by", meta.name));
        }
    }
    let one = |key: &str| c.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
    let typed = |key: &str,
                 what: &str,
                 ok: &dyn Fn(&FieldType) -> bool,
                 required: bool|
     -> Result<(), String> {
        match one(key) {
            None if required => Err(format!("Choose the field to {what}")),
            None => Ok(()),
            Some(n) if n == "owner" && key == "group_by" => Ok(()),
            Some(n) => match field(n) {
                Some(f) if ok(&f.fieldtype) => Ok(()),
                Some(f) => Err(format!(
                    "{} can't {what}: it's a {:?} field",
                    f.label.as_deref().unwrap_or(n),
                    f.fieldtype
                )),
                None => Err(format!("{} has no field {n}", meta.name)),
            },
        }
    };
    let groupable = |t: &FieldType| {
        matches!(
            t,
            FieldType::Select | FieldType::Link | FieldType::Check | FieldType::Data
        )
    };
    let dated = |t: &FieldType| matches!(t, FieldType::Date | FieldType::Datetime);
    match body.kind.as_str() {
        "board" => typed("group_by", "group the board by", &groupable, true)?,
        "gallery" => typed(
            "image_field",
            "show as the picture",
            &|t| matches!(t, FieldType::AttachImage | FieldType::Attach),
            false,
        )?,
        "timeline" => {
            typed("start_field", "start the bars", &dated, true)?;
            typed("end_field", "end the bars", &dated, false)?;
            typed("group_by", "group the timeline by", &groupable, false)?;
        }
        _ => {}
    }
    Ok(())
}

async fn check_name(
    state: &AppState,
    ctx: &RequestContext,
    doctype: &str,
    name: &str,
    except: Option<&str>,
) -> Result<(), ApiError> {
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM \"__list_view\" WHERE doctype = $1 AND (shared OR owner = $2) \
         AND lower(name) = lower($3) AND id IS DISTINCT FROM $4)",
    )
    .bind(doctype)
    .bind(&ctx.user)
    .bind(name)
    .bind(except)
    .fetch_one(&state.pool)
    .await
    .map_err(db)?;
    if taken {
        return Err(refuse(
            StatusCode::CONFLICT,
            format!("There's already a view called {name}"),
        ));
    }
    Ok(())
}

/// Only one default in a scope: the shared views, or a person's own.
async fn clear_defaults(
    state: &AppState,
    doctype: &str,
    shared: bool,
    owner: &str,
    except: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE \"__list_view\" SET is_default = FALSE WHERE doctype = $1 AND shared = $2 \
         AND ($2 OR owner = $3) AND id <> $4",
    )
    .bind(doctype)
    .bind(shared)
    .bind(owner)
    .bind(except)
    .execute(&state.pool)
    .await
    .map_err(db)?;
    Ok(())
}

async fn row(state: &AppState, doctype: &str, id: &str) -> Result<Option<Value>, ApiError> {
    sqlx::query_scalar(&format!(
        "SELECT {ROW} FROM \"__list_view\" WHERE id = $1 AND doctype = $2"
    ))
    .bind(id)
    .bind(doctype)
    .fetch_optional(&state.pool)
    .await
    .map_err(db)
}

/// POST /api/list-views/:doctype — a new view. Shared ones need a System
/// Manager.
pub async fn create(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path(doctype): Path<String>,
    Json(body): Json<ViewBody>,
) -> Result<Json<Value>, ApiError> {
    let meta = readable(&state, &ctx, &doctype).await?;
    if body.shared && !ctx.has_role("System Manager") {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "Only a System Manager can share a view with everyone",
        ));
    }
    validate(&meta, &body).map_err(|m| refuse(StatusCode::BAD_REQUEST, m))?;
    let name = body.name.trim();
    check_name(&state, &ctx, &doctype, name, None).await?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO \"__list_view\" (id, doctype, name, kind, config, owner, shared, is_default, position) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, \
           COALESCE((SELECT MAX(position) + 1 FROM \"__list_view\" WHERE doctype = $2 AND shared = $7 AND ($7 OR owner = $6)), 0))",
    )
    .bind(&id)
    .bind(&doctype)
    .bind(name)
    .bind(&body.kind)
    .bind(Value::Object(body.config.clone()))
    .bind(&ctx.user)
    .bind(body.shared)
    .bind(body.is_default)
    .execute(&state.pool)
    .await
    .map_err(db)?;
    if body.is_default {
        clear_defaults(&state, &doctype, body.shared, &ctx.user, &id).await?;
    }
    let mut r = row(&state, &doctype, &id).await?.unwrap_or_default();
    r["editable"] = json!(true);
    Ok(Json(json!({ "data": r })))
}

/// Whether this person may change the view: its owner (personal) or a
/// System Manager (shared).
async fn owned(
    state: &AppState,
    ctx: &RequestContext,
    doctype: &str,
    id: &str,
) -> Result<Value, ApiError> {
    let view = row(state, doctype, id)
        .await?
        .filter(|v| v["shared"] == true || v["owner"] == ctx.user.as_str())
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "View not found"))?;
    let allowed = if view["shared"] == true {
        ctx.has_role("System Manager")
    } else {
        view["owner"] == ctx.user.as_str()
    };
    if !allowed {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "Only a System Manager can change a shared view",
        ));
    }
    Ok(view)
}

/// PUT /api/list-views/:doctype/:id — change a view (its name, kind,
/// configuration, sharing or default).
pub async fn update(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((doctype, id)): Path<(String, String)>,
    Json(body): Json<ViewBody>,
) -> Result<Json<Value>, ApiError> {
    let meta = readable(&state, &ctx, &doctype).await?;
    owned(&state, &ctx, &doctype, &id).await?;
    if body.shared && !ctx.has_role("System Manager") {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "Only a System Manager can share a view with everyone",
        ));
    }
    validate(&meta, &body).map_err(|m| refuse(StatusCode::BAD_REQUEST, m))?;
    let name = body.name.trim();
    check_name(&state, &ctx, &doctype, name, Some(&id)).await?;
    sqlx::query(
        "UPDATE \"__list_view\" SET name = $2, kind = $3, config = $4, shared = $5, is_default = $6, modified = NOW() \
         WHERE id = $1 AND doctype = $7",
    )
    .bind(&id)
    .bind(name)
    .bind(&body.kind)
    .bind(Value::Object(body.config.clone()))
    .bind(body.shared)
    .bind(body.is_default)
    .bind(&doctype)
    .execute(&state.pool)
    .await
    .map_err(db)?;
    if body.is_default {
        let owner = row(&state, &doctype, &id)
            .await?
            .and_then(|r| r["owner"].as_str().map(String::from))
            .unwrap_or_default();
        clear_defaults(&state, &doctype, body.shared, &owner, &id).await?;
    }
    let mut r = row(&state, &doctype, &id).await?.unwrap_or_default();
    r["editable"] = json!(true);
    Ok(Json(json!({ "data": r })))
}

/// DELETE /api/list-views/:doctype/:id
pub async fn remove(
    State(state): State<AppState>,
    Extension(ctx): Extension<RequestContext>,
    Path((doctype, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    readable(&state, &ctx, &doctype).await?;
    owned(&state, &ctx, &doctype, &id).await?;
    sqlx::query("DELETE FROM \"__list_view\" WHERE id = $1 AND doctype = $2")
        .bind(&id)
        .bind(&doctype)
        .execute(&state.pool)
        .await
        .map_err(db)?;
    Ok(Json(json!({ "message": "Deleted" })))
}
