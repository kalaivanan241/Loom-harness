//! `ctx.realtime.publish`: a message on the plugin's own topic
//! (`plugin:<namespace>:<topic>`) for desk sessions and the plugin's pages
//! that listen to it. It reaches every process through
//! `NOTIFY loom_realtime`; a message too big for a NOTIFY payload is stored
//! in `__realtime_payload` and passed by id.

use serde_json::{json, Value};
use sqlx::PgPool;

use crate::error::HostError;
use crate::serve::CallEnv;

pub const CHANNEL: &str = "loom_realtime";
pub const MAX_PAYLOAD: usize = 64 * 1024;
/// Under PostgreSQL's 8,000-byte NOTIFY limit, with room for the envelope.
const INLINE: usize = 7 * 1024;
pub const MAX_USERS: usize = 200;

fn valid_topic(t: &str) -> bool {
    (1..=64).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

pub async fn publish(env: &CallEnv<'_>, args: &[Value]) -> Result<Value, HostError> {
    let type_error = |m: String| HostError::new("TypeError", m);
    let topic = args.first().and_then(Value::as_str).unwrap_or_default();
    if !valid_topic(topic) {
        return Err(type_error(
            "realtime.publish: the topic is 1-64 lowercase letters, digits and - _ .".into(),
        ));
    }
    let payload = args.get(1).cloned().unwrap_or(Value::Null);
    if payload.to_string().len() > MAX_PAYLOAD {
        return Err(type_error(format!(
            "realtime.publish: the payload is {} KB at most",
            MAX_PAYLOAD / 1024
        )));
    }
    let users = match &args.get(2).unwrap_or(&Value::Null)["users"] {
        Value::Null => None,
        Value::Array(list) if list.len() <= MAX_USERS && list.iter().all(Value::is_string) => {
            Some(list.clone())
        }
        _ => {
            return Err(type_error(format!(
                "realtime.publish: users is a list of up to {MAX_USERS} users' emails"
            )))
        }
    };
    let mut message = json!({
        "topic": format!("plugin:{}:{topic}", env.plugin.manifest.namespace()),
        "payload": payload,
    });
    if let Some(users) = users {
        message["for_users"] = Value::Array(users);
    }
    send(env.ctx.pool(), &message)
        .await
        .map_err(|e| HostError::new("Error", e.to_string()))?;
    Ok(Value::Null)
}

/// NOTIFY every process of `message`, by reference when it is big.
pub async fn send(pool: &PgPool, message: &Value) -> sqlx::Result<()> {
    let text = message.to_string();
    let notice = match text.len() > INLINE {
        false => text,
        true => {
            sqlx::query(
                "DELETE FROM \"__realtime_payload\" WHERE created < NOW() - INTERVAL '10 minutes'",
            )
            .execute(pool)
            .await?;
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO \"__realtime_payload\" (data) VALUES ($1) RETURNING id",
            )
            .bind(message)
            .fetch_one(pool)
            .await?;
            json!({ "ref": id }).to_string()
        }
    };
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(CHANNEL)
        .bind(notice)
        .execute(pool)
        .await?;
    Ok(())
}

/// The message a NOTIFY carried: itself, or the stored one it points to.
pub async fn resolve(pool: &PgPool, notice: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(notice).ok()?;
    match v["ref"].as_i64() {
        None => Some(v),
        Some(id) => sqlx::query_scalar("SELECT data FROM \"__realtime_payload\" WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn topics_are_short_lowercase_words() {
        assert!(super::valid_topic("stock.low"));
        assert!(super::valid_topic("job-42_done"));
        assert!(!super::valid_topic(""));
        assert!(!super::valid_topic("Stock"));
        assert!(!super::valid_topic("a:b"));
        assert!(!super::valid_topic(&"a".repeat(65)));
    }
}
