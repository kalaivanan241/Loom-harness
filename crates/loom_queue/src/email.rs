//! Sending email. [`queue_in`] records a message in `__email_queue` and
//! queues an `email:deliver` job in the same transaction, so nothing is
//! sent for a save that rolls back. [`EmailJobs`] sends it through the
//! site's SMTP server (`email` in `site_config.json`) and retries with
//! backoff.

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use lettre::message::header::ContentType;
use lettre::message::{Mailbox, MultiPart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, PgPool};

use crate::queue::{self, EnqueueOptions, Job};
use crate::worker::{ExternalJobs, JobOutcome};

pub const DELIVER: &str = "email:deliver";
pub const MAX_RECIPIENTS: usize = 50;
pub const MAX_BYTES: usize = 1024 * 1024;
/// Tries before a message is given up on: then 1, 2, 4 and 8 minutes apart.
pub const MAX_ATTEMPTS: i32 = 5;

/// `email` in `site_config.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct EmailConfig {
    pub smtp_host: String,
    /// 587 for STARTTLS, 465 for TLS, 25 without.
    pub smtp_port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    #[serde(default)]
    pub security: Security,
    /// Who mail comes from, e.g. `Acme <noreply@acme.test>`. Plugins can't
    /// change it; they can set a reply-to.
    pub from: String,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    #[default]
    Starttls,
    Tls,
    /// Only for a relay on the same host or network.
    None,
}

/// A message to send.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Email {
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: Option<String>,
    pub html: Option<String>,
    pub reply_to: Option<String>,
}

impl Email {
    /// What's wrong with it, if anything.
    pub fn check(&self) -> Result<(), String> {
        let all: Vec<&String> = self.to.iter().chain(&self.cc).chain(&self.bcc).collect();
        if self.to.is_empty() {
            return Err("an email needs at least one address in to".into());
        }
        if all.len() > MAX_RECIPIENTS {
            return Err(format!(
                "an email goes to at most {MAX_RECIPIENTS} addresses"
            ));
        }
        for address in all.into_iter().chain(&self.reply_to) {
            Mailbox::from_str(address)
                .map_err(|_| format!("'{address}' is not an email address"))?;
        }
        if self.subject.trim().is_empty()
            || self.subject.contains(['\r', '\n'])
            || self.subject.len() > 998
        {
            return Err("the subject must be one line of text (998 bytes at most)".into());
        }
        if self.text.is_none() && self.html.is_none() {
            return Err("an email needs text or html".into());
        }
        let size =
            self.text.as_ref().map_or(0, String::len) + self.html.as_ref().map_or(0, String::len);
        if size > MAX_BYTES {
            return Err(format!(
                "an email's body is at most {} MB",
                MAX_BYTES / (1024 * 1024)
            ));
        }
        Ok(())
    }

    /// The message to send, from `from`.
    pub fn to_message(&self, from: &Mailbox) -> Result<Message, String> {
        let mailbox = |a: &String| Mailbox::from_str(a).map_err(|e| format!("{a}: {e}"));
        let mut b = Message::builder()
            .from(from.clone())
            .subject(self.subject.clone())
            .message_id(None);
        for a in &self.to {
            b = b.to(mailbox(a)?);
        }
        for a in &self.cc {
            b = b.cc(mailbox(a)?);
        }
        for a in &self.bcc {
            b = b.bcc(mailbox(a)?);
        }
        if let Some(a) = &self.reply_to {
            b = b.reply_to(mailbox(a)?);
        }
        let built = match (&self.text, &self.html) {
            (Some(t), Some(h)) => {
                b.multipart(MultiPart::alternative_plain_html(t.clone(), h.clone()))
            }
            (Some(t), None) => b.header(ContentType::TEXT_PLAIN).body(t.clone()),
            (None, Some(h)) => b.header(ContentType::TEXT_HTML).body(h.clone()),
            (None, None) => return Err("an email needs text or html".into()),
        };
        built.map_err(|e| e.to_string())
    }
}

/// Record `email` and queue its delivery, on `conn` (inside the caller's
/// transaction, if it has one). `plugin` is who sent it, if a plugin did.
pub async fn queue_in(
    conn: &mut PgConnection,
    email: &Email,
    plugin: Option<&str>,
    user: &str,
) -> Result<i64, String> {
    email.check()?;
    let recipients = json!({ "to": email.to, "cc": email.cc, "bcc": email.bcc });
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO \"__email_queue\" (plugin, user_email, recipients, subject, text_body, html_body, reply_to) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(plugin)
    .bind(user)
    .bind(&recipients)
    .bind(&email.subject)
    .bind(&email.text)
    .bind(&email.html)
    .bind(&email.reply_to)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| e.to_string())?;
    let opts = EnqueueOptions {
        // Retries are counted on the message, with backoff.
        max_retries: Some(0),
        dedupe_key: Some(format!("email:{id}")),
        ..Default::default()
    };
    queue::enqueue_in(conn, DELIVER, &json!({ "id": id }), opts)
        .await
        .map_err(|e| e.to_string())?;
    Ok(id)
}

/// Sends a message; returns its Message-ID.
#[async_trait::async_trait]
pub trait Mailer: Send + Sync {
    async fn send(&self, email: &Email) -> Result<String, String>;
}

pub struct SmtpMailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl SmtpMailer {
    pub fn new(config: &EmailConfig) -> Result<Self, String> {
        let from = Mailbox::from_str(&config.from)
            .map_err(|_| format!("email.from: '{}' is not an email address", config.from))?;
        let host = config.smtp_host.as_str();
        let mut builder = match config.security {
            Security::Starttls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host),
            Security::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(host),
            Security::None => Ok(AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(
                host,
            )),
        }
        .map_err(|e| format!("email.smtp_host: {e}"))?
        .timeout(Some(Duration::from_secs(30)));
        if let Some(port) = config.smtp_port {
            builder = builder.port(port);
        }
        if let (Some(user), Some(password)) = (&config.username, &config.password) {
            builder = builder.credentials(Credentials::new(user.clone(), password.clone()));
        }
        Ok(Self {
            transport: builder.build(),
            from,
        })
    }
}

#[async_trait::async_trait]
impl Mailer for SmtpMailer {
    async fn send(&self, email: &Email) -> Result<String, String> {
        let message = email.to_message(&self.from)?;
        let id = message
            .headers()
            .get_raw("Message-ID")
            .unwrap_or_default()
            .to_string();
        self.transport
            .send(message)
            .await
            .map_err(|e| e.to_string())?;
        Ok(id)
    }
}

/// Runs `email:deliver` jobs.
pub struct EmailJobs {
    pool: PgPool,
    mailer: Option<Arc<dyn Mailer>>,
}

impl EmailJobs {
    /// Without a mailer (email isn't set up) every delivery fails, and says why.
    pub fn new(pool: PgPool, mailer: Option<Arc<dyn Mailer>>) -> Self {
        Self { pool, mailer }
    }

    async fn deliver(&self, id: i64) -> Result<JobOutcome, sqlx::Error> {
        type Row = (
            serde_json::Value,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            String,
            i32,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT recipients, subject, text_body, html_body, reply_to, status, attempts \
             FROM \"__email_queue\" WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((recipients, subject, text, html, reply_to, status, attempts)) = row else {
            return Ok(JobOutcome::Done);
        };
        if status != "queued" {
            return Ok(JobOutcome::Done);
        }
        let list = |k: &str| -> Vec<String> {
            recipients[k]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        let email = Email {
            to: list("to"),
            cc: list("cc"),
            bcc: list("bcc"),
            subject,
            text,
            html,
            reply_to,
        };
        let sent = match &self.mailer {
            Some(m) => m.send(&email).await,
            None => Err("email isn't set up: add \"email\" to site_config.json".into()),
        };
        let attempts = attempts + 1;
        match sent {
            Ok(message_id) => {
                sqlx::query(
                    "UPDATE \"__email_queue\" SET status = 'sent', attempts = $2, error = NULL, \
                     message_id = $3, sent_at = NOW() WHERE id = $1",
                )
                .bind(id)
                .bind(attempts)
                .bind(message_id)
                .execute(&self.pool)
                .await?;
                Ok(JobOutcome::Done)
            }
            Err(e) => {
                let last = attempts >= MAX_ATTEMPTS;
                sqlx::query("UPDATE \"__email_queue\" SET status = $2, attempts = $3, error = $4 WHERE id = $1")
                    .bind(id)
                    .bind(if last { "failed" } else { "queued" })
                    .bind(attempts)
                    .bind(&e)
                    .execute(&self.pool)
                    .await?;
                match last {
                    true => Ok(JobOutcome::Failed(e)),
                    false => Ok(JobOutcome::Defer {
                        after: Duration::from_secs(60 << (attempts - 1)),
                        reason: e,
                    }),
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl ExternalJobs for EmailJobs {
    async fn run(&self, job: &Job) -> Option<JobOutcome> {
        if job.method != DELIVER {
            return None;
        }
        let Some(id) = job.args["id"].as_i64() else {
            return Some(JobOutcome::Failed("email:deliver needs an id".into()));
        };
        Some(
            self.deliver(id)
                .await
                .unwrap_or_else(|e| JobOutcome::Defer {
                    after: Duration::from_secs(60),
                    reason: e.to_string(),
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email() -> Email {
        Email {
            to: vec!["Ann <ann@example.com>".into()],
            subject: "Hello".into(),
            text: Some("Hi".into()),
            ..Default::default()
        }
    }

    #[test]
    fn checks_addresses_subject_and_body() {
        assert!(email().check().is_ok());
        let bad = |f: fn(&mut Email)| {
            let mut e = email();
            f(&mut e);
            e.check().unwrap_err()
        };
        assert!(bad(|e| e.to.clear()).contains("at least one"));
        assert!(bad(|e| e.cc = vec!["nope".into()]).contains("'nope' is not"));
        assert!(bad(|e| e.subject = "a\nBcc: x@y.z".into()).contains("one line"));
        assert!(bad(|e| e.text = None).contains("text or html"));
        assert!(bad(|e| e.bcc = vec!["a@b.c".into(); 50]).contains("at most 50"));
    }

    #[test]
    fn builds_a_multipart_message_from_the_site() {
        let mut e = email();
        e.html = Some("<p>Hi</p>".into());
        e.reply_to = Some("help@example.com".into());
        let from = Mailbox::from_str("Acme <noreply@acme.test>").unwrap();
        let raw = String::from_utf8(e.to_message(&from).unwrap().formatted()).unwrap();
        assert!(raw.contains("From: Acme <noreply@acme.test>"));
        assert!(raw.contains("Reply-To: help@example.com"));
        assert!(raw.contains("multipart/alternative"));
        assert!(raw.contains("Message-ID: <"));
    }
}
