//! `ctx.email.send` and `ctx.notify.send`.
//!
//! Email goes through the core's queue ([`loom_queue::email`]): from the
//! site's address, sent in the background with retries.
//!
//! A notification goes through a channel. `inapp` is the desk's own
//! notifications; any other is a plugin providing `notify.channel.<name>`,
//! whose `send` is called once per person, as the same person (or service
//! user) that sent the notification. The sender needs `notify:<channel>`.

use std::collections::BTreeSet;

use loom_queue::email::Email;
use serde_json::{json, Value};

use crate::error::HostError;
use crate::permission::Permission;
use crate::serve::{self, CallEnv, Conn};

pub const CHANNEL_PREFIX: &str = "notify.channel.";
pub const MAX_PEOPLE: usize = 200;
const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 10_000;
/// Of the body, in the desk's toast (NOTIFY payloads are small).
const TOAST_BODY: usize = 500;

fn type_error(message: impl Into<String>) -> HostError {
    HostError::new("TypeError", message.into())
}

/// A string or a list of strings.
fn addresses(v: &Value, what: &str) -> Result<Vec<String>, HostError> {
    let bad = || type_error(format!("{what} must be a string or a list of strings"));
    match v {
        Value::Null => Ok(vec![]),
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(items) => items
            .iter()
            .map(|i| i.as_str().map(String::from).ok_or_else(bad))
            .collect(),
        _ => Err(bad()),
    }
}

fn optional_text(v: &Value, what: &str) -> Result<Option<String>, HostError> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(type_error(format!("{what} must be a string"))),
    }
}

pub async fn email(env: &CallEnv<'_>, args: &[Value]) -> Result<Value, HostError> {
    let plugin = &env.plugin;
    if !plugin.manifest.permissions.contains(&Permission::EmailSend) {
        return Err(HostError::not_granted(
            "email:send",
            "ctx.email needs \"email:send\" in permissions in plugin.json",
        ));
    }
    let m = args.first().cloned().unwrap_or(Value::Null);
    let message = Email {
        to: addresses(&m["to"], "email.send: to")?,
        cc: addresses(&m["cc"], "email.send: cc")?,
        bcc: addresses(&m["bcc"], "email.send: bcc")?,
        subject: optional_text(&m["subject"], "email.send: subject")?.unwrap_or_default(),
        text: optional_text(&m["text"], "email.send: text")?,
        html: optional_text(&m["html"], "email.send: html")?,
        reply_to: optional_text(&m["replyTo"], "email.send: replyTo")?,
    };
    message
        .check()
        .map_err(|e| HostError::new("ValidationError", format!("email.send: {e}")))?;
    let pool = env.ctx.pool();
    crate::usage::check_email_quota(pool, plugin).await?;
    let mut conn = pool
        .acquire()
        .await
        .map_err(|e| HostError::new("Error", e.to_string()))?;
    let id = loom_queue::email::queue_in(&mut conn, &message, Some(plugin.name()), &env.ctx.user)
        .await
        .map_err(|e| HostError::new("Error", e))?;
    Ok(json!({ "id": id }))
}

pub async fn send(
    conn: &mut Conn<'_>,
    env: &CallEnv<'_>,
    args: &[Value],
) -> Result<Value, HostError> {
    let n = args.first().cloned().unwrap_or(Value::Null);
    let channel =
        optional_text(&n["channel"], "notify.send: channel")?.unwrap_or_else(|| "inapp".into());
    let permission = Permission::Notify(channel.clone());
    if !env.plugin.manifest.permissions.contains(&permission) {
        return Err(HostError::not_granted(
            permission.to_string(),
            format!(
                "notifying through {channel} needs \"{permission}\" in permissions in plugin.json"
            ),
        ));
    }
    let title = optional_text(&n["title"], "notify.send: title")?.unwrap_or_default();
    if title.trim().is_empty() || title.chars().count() > MAX_TITLE {
        return Err(type_error(format!(
            "notify.send: title must be text, {MAX_TITLE} characters at most"
        )));
    }
    let body = optional_text(&n["body"], "notify.send: body")?;
    if body.as_ref().is_some_and(|b| b.len() > MAX_BODY) {
        return Err(type_error(format!(
            "notify.send: body is {MAX_BODY} bytes at most"
        )));
    }
    let link = optional_text(&n["link"], "notify.send: link")?;
    if link
        .as_ref()
        .is_some_and(|l| !(l.starts_with('/') || l.starts_with("https://")))
    {
        return Err(type_error(
            "notify.send: link must be a desk path (\"/app/…\") or an https URL",
        ));
    }

    let pool = env.ctx.pool();
    let mut people: BTreeSet<String> = addresses(&n["to"], "notify.send: to")?
        .into_iter()
        .collect();
    if let Some(role) = optional_text(&n["role"], "notify.send: role")? {
        people.extend(loom_core::auth::users_with_role(pool, &role).await);
    }
    if people.is_empty() && n["role"].is_null() {
        return Err(type_error("notify.send: give to (users' emails) or a role"));
    }
    if people.len() > MAX_PEOPLE {
        return Err(type_error(format!(
            "notify.send: {MAX_PEOPLE} people at most"
        )));
    }

    if channel == "inapp" {
        let db = |e: sqlx::Error| HostError::new("Error", e.to_string());
        let mut tx = pool.begin().await.map_err(db)?;
        for person in &people {
            sqlx::query("INSERT INTO \"__notification\" (user_email, subject, message, link) VALUES ($1, $2, $3, $4)")
                .bind(person)
                .bind(&title)
                .bind(body.as_deref().unwrap_or_default())
                .bind(&link)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        let short: String = body
            .as_deref()
            .unwrap_or_default()
            .chars()
            .take(TOAST_BODY)
            .collect();
        let toast =
            json!({ "for_users": people, "subject": title, "message": short, "link": link });
        sqlx::query("SELECT pg_notify('loom_notification', $1)")
            .bind(toast.to_string())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(json!({ "sent": people.len(), "failed": [] }));
    }

    let key = format!("{CHANNEL_PREFIX}{channel}");
    if env.registry.service(&key).is_none() {
        return Err(HostError::new(
            "ServiceUnavailable",
            format!("no active plugin provides {key}"),
        ));
    }
    let (mut sent, mut failed) = (0, Vec::new());
    for person in &people {
        let message = json!({ "to": person, "title": title, "body": body, "link": link });
        match Box::pin(serve::run_service(
            conn,
            env,
            &key,
            "send",
            &[message],
            None,
        ))
        .await
        {
            Ok(_) => sent += 1,
            Err(e) => {
                failed.push(json!({ "to": person, "error": format!("{}: {}", e.name, e.message) }))
            }
        }
    }
    Ok(json!({ "sent": sent, "failed": failed }))
}
