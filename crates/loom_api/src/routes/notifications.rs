//! The signed-in person's notifications: from the core (a plugin the
//! circuit breaker disabled) and from plugins (`ctx.notify.send`).

use axum::{
    extract::{Extension, Query},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use loom_core::context::RequestContext;

type Failure = (StatusCode, Json<Value>);

fn db(e: sqlx::Error) -> Failure {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": e.to_string() })),
    )
}

#[derive(Debug, Deserialize)]
pub struct ListParams {
    pub limit: Option<i64>,
}

/// GET /api/notifications: the latest (50 by default, 200 at most), and
/// how many are unseen.
pub async fn list(
    Extension(ctx): Extension<RequestContext>,
    Query(params): Query<ListParams>,
) -> Result<Json<Value>, Failure> {
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    type Row = (
        i64,
        String,
        String,
        Option<String>,
        bool,
        chrono::DateTime<chrono::Utc>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, subject, message, link, seen, created FROM \"__notification\" \
         WHERE user_email = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(&ctx.user)
    .bind(limit)
    .fetch_all(ctx.pool())
    .await
    .map_err(db)?;
    let unseen: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"__notification\" WHERE user_email = $1 AND NOT seen",
    )
    .bind(&ctx.user)
    .fetch_one(ctx.pool())
    .await
    .map_err(db)?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, subject, message, link, seen, created)| {
            json!({ "id": id, "subject": subject, "message": message, "link": link, "seen": seen, "created": created })
        })
        .collect();
    Ok(Json(json!({ "data": data, "unseen": unseen })))
}

#[derive(Debug, Deserialize)]
pub struct SeenBody {
    /// These; or all of them when left out.
    pub ids: Option<Vec<i64>>,
}

/// POST /api/notifications/seen
pub async fn seen(
    Extension(ctx): Extension<RequestContext>,
    Json(body): Json<SeenBody>,
) -> Result<Json<Value>, Failure> {
    let done = match body.ids {
        Some(ids) => sqlx::query(
            "UPDATE \"__notification\" SET seen = TRUE WHERE user_email = $1 AND id = ANY($2) AND NOT seen",
        )
        .bind(&ctx.user)
        .bind(ids),
        None => sqlx::query("UPDATE \"__notification\" SET seen = TRUE WHERE user_email = $1 AND NOT seen")
            .bind(&ctx.user),
    }
    .execute(ctx.pool())
    .await
    .map_err(db)?;
    Ok(Json(json!({ "marked": done.rows_affected() })))
}
