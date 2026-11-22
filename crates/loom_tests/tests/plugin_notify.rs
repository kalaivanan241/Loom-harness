//! email@1 and notify@1: email is queued with the save and sent through
//! SMTP with retries; notifications go to the desk or through a channel a
//! plugin provides.

use std::sync::{Arc, Mutex};

use loom_core::doctype::controller::NoopHookRunner;
use loom_plugin::manager::{InstallRequest, ManagerConfig, PluginManager};
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::{manifest, HostConfig, Invocation, Lane, PluginHost};
use loom_queue::email::{self, Email, EmailConfig, EmailJobs, Mailer, Security, SmtpMailer};
use loom_queue::{ExternalJobs, Job, JobOutcome};
use loom_tests::*;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// An SMTP server that accepts everything and keeps each message's DATA.
async fn fake_smtp() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let got = Arc::new(Mutex::new(Vec::new()));
    let kept = got.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let kept = kept.clone();
            tokio::spawn(async move {
                let (r, mut w) = socket.into_split();
                let mut lines = BufReader::new(r).lines();
                w.write_all(b"220 fake ESMTP\r\n").await.unwrap();
                let mut data: Option<String> = None;
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(d) = data.as_mut() {
                        if line == "." {
                            kept.lock().unwrap().push(data.take().unwrap());
                            w.write_all(b"250 queued\r\n").await.unwrap();
                        } else {
                            d.push_str(&line);
                            d.push('\n');
                        }
                        continue;
                    }
                    let command = line.to_ascii_uppercase();
                    let reply: &[u8] = if command.starts_with("EHLO") {
                        b"250-fake\r\n250 8BITMIME\r\n"
                    } else if command.starts_with("DATA") {
                        data = Some(String::new());
                        b"354 go on\r\n"
                    } else if command.starts_with("QUIT") {
                        let _ = w.write_all(b"221 bye\r\n").await;
                        break;
                    } else {
                        b"250 ok\r\n"
                    };
                    w.write_all(reply).await.unwrap();
                }
            });
        }
    });
    (port, got)
}

fn delivery(id: i64) -> Job {
    Job {
        id: 0,
        method: email::DELIVER.into(),
        args: json!({ "id": id }),
        queue: "default".into(),
        priority: 0,
        status: "running".into(),
        attempts: 1,
        max_retries: 0,
        error: None,
    }
}

async fn queue_one(db: &TestDb) -> i64 {
    let message = Email {
        to: vec!["Ann <ann@example.com>".into()],
        bcc: vec!["audit@example.com".into()],
        subject: "Your order".into(),
        text: Some("It shipped.".into()),
        ..Default::default()
    };
    let mut conn = db.pool.acquire().await.unwrap();
    email::queue_in(&mut conn, &message, None, "Administrator")
        .await
        .unwrap()
}

async fn row(db: &TestDb, id: i64) -> (String, i32, Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT status, attempts, error, message_id FROM \"__email_queue\" WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn queued_email_is_sent_through_smtp() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let id = queue_one(&db).await;
    let queued: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM \"__job_queue\" WHERE method = 'email:deliver'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(queued, 1);

    let (port, got) = fake_smtp().await;
    let config = EmailConfig {
        smtp_host: "127.0.0.1".into(),
        smtp_port: Some(port),
        username: None,
        password: None,
        security: Security::None,
        from: "Acme <noreply@acme.test>".into(),
    };
    let mailer: Arc<dyn Mailer> = Arc::new(SmtpMailer::new(&config).unwrap());
    let jobs = EmailJobs::new(db.pool.clone(), Some(mailer));
    assert!(matches!(
        jobs.run(&delivery(id)).await,
        Some(JobOutcome::Done)
    ));
    let (status, attempts, error, message_id) = row(&db, id).await;
    assert_eq!((status.as_str(), attempts, error), ("sent", 1, None));
    assert!(message_id.unwrap().starts_with('<'));
    let data = got.lock().unwrap().clone();
    assert_eq!(data.len(), 1);
    assert!(
        data[0].contains("From: Acme <noreply@acme.test>"),
        "{}",
        data[0]
    );
    assert!(data[0].contains("Subject: Your order"));
    assert!(
        !data[0].contains("audit@example.com"),
        "Bcc is not a header"
    );

    // Sending it again does nothing.
    assert!(matches!(
        jobs.run(&delivery(id)).await,
        Some(JobOutcome::Done)
    ));
    assert_eq!(got.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn without_smtp_a_delivery_is_retried_then_fails() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    let id = queue_one(&db).await;
    let jobs = EmailJobs::new(db.pool.clone(), None);
    for attempt in 1..email::MAX_ATTEMPTS {
        match jobs.run(&delivery(id)).await {
            Some(JobOutcome::Defer { after, reason }) => {
                assert_eq!(after.as_secs(), 60 << (attempt - 1));
                assert!(reason.contains("site_config.json"));
            }
            _ => panic!("attempt {attempt} should be retried later"),
        }
    }
    assert!(matches!(
        jobs.run(&delivery(id)).await,
        Some(JobOutcome::Failed(_))
    ));
    let (status, attempts, error, _) = row(&db, id).await;
    assert_eq!((status.as_str(), attempts), ("failed", email::MAX_ATTEMPTS));
    assert!(error.unwrap().contains("email isn't set up"));
}

const NOTIFIER: &str = r#"
export default { setup(ctx) {
  ctx.queue.handle("go", async (what) => {
    try {
      switch (what) {
        case "email":
          return await ctx.email.send({ to: ["ann@example.com"], subject: "Hi", text: "Hello", replyTo: "help@example.com" });
        case "bad email":
          return await ctx.email.send({ to: "ann@example.com", subject: "Hi\nBcc: all@example.com", text: "x" });
        case "inapp":
          return await ctx.notify.send({ role: "System Manager", to: "ann@example.com", title: "Stock low", body: "Reorder", link: "/app/item/X" });
        case "email channel":
          return await ctx.notify.send({ channel: "email", to: ["ann@example.com", "bob@example.com"], title: "Stock low" });
        case "sms":
          return await ctx.notify.send({ channel: "sms", to: "ann@example.com", title: "x" });
      }
    } catch (e) { return { error: e.name, message: e.message }; }
  });
} };
"#;

const CHANNEL: &str = r#"
export default { setup(ctx) {
  ctx.provide("notify.channel.email", {
    async send(m) {
      if (m.to.startsWith("bob")) throw new Error("bob has no inbox");
      await ctx.email.send({ to: m.to, subject: m.title, text: m.body ?? m.title });
      return null;
    },
  });
} };
"#;

fn install(name: &str, m: Value, source: &str) -> InstallRequest {
    let mut full = json!({ "name": name, "version": "1.0.0", "title": name, "loom_api": "^1", "namespace": name });
    for (k, v) in m.as_object().unwrap() {
        full[k] = v.clone();
    }
    InstallRequest {
        manifest: manifest::parse(&full.to_string()).unwrap(),
        source: source.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    }
}

async fn go(m: &PluginManager, db: &TestDb, what: &str) -> Value {
    let job = m.registry().job("notifier", "go").unwrap();
    let registry = Arc::new(loom_core::doctype::DocTypeRegistry::new());
    let ctx = serve::service_user(&system_ctx(&db.pool, registry), &job.plugin);
    let env = CallEnv::new(
        ctx,
        &NoopHookRunner,
        Phase::Free,
        job.plugin.clone(),
        m.registry(),
    );
    let inv = Invocation::new(
        job.id,
        vec![json!(what)],
        Phase::Free.limits(Lane::Background),
    );
    serve::invoke(&mut Conn::Pool(&db.pool), &env, Lane::Background, inv)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_plugin_emails_and_notifies_through_channels() {
    skip_without_db!();
    let db = TestDb::migrated().await;
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ('ops@example.com', '-', '[\"System Manager\"]')")
        .execute(&db.pool)
        .await
        .unwrap();
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let m = PluginManager::new(host, db.pool.clone(), ManagerConfig::default());
    m.install(install(
        "notifier",
        json!({
            "requires": ["email@1", "notify@1", "queue@1"],
            "permissions": ["email:send", "notify:inapp", "notify:email"],
            "limits": { "emails_per_day": 3 },
        }),
        NOTIFIER,
    ))
    .await
    .unwrap();
    m.enable("notifier").await.unwrap();

    let out = go(&m, &db, "email").await;
    assert!(out["id"].as_i64().is_some(), "{out}");
    let (plugin, user, recipients, reply_to): (String, String, Value, String) =
        sqlx::query_as("SELECT plugin, user_email, recipients, reply_to FROM \"__email_queue\"")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        (plugin.as_str(), user.as_str()),
        ("notifier", "plugin:notifier")
    );
    assert_eq!(recipients["to"], json!(["ann@example.com"]));
    assert_eq!(reply_to, "help@example.com");
    let out = go(&m, &db, "bad email").await;
    assert_eq!(out["error"], "ValidationError", "{out}");

    let out = go(&m, &db, "inapp").await;
    assert_eq!(out, json!({ "sent": 3, "failed": [] }));
    let told: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT user_email, subject, message, link FROM \"__notification\" ORDER BY user_email",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let people: Vec<&str> = told.iter().map(|t| t.0.as_str()).collect();
    assert_eq!(
        people,
        ["Administrator", "ann@example.com", "ops@example.com"]
    );
    assert_eq!(told[1].1, "Stock low");
    assert_eq!(told[1].3, "/app/item/X");

    // No channel plugin yet, then one.
    let out = go(&m, &db, "email channel").await;
    assert_eq!(out["error"], "ServiceUnavailable", "{out}");
    m.install(install(
        "mailer",
        json!({
            "requires": ["email@1"], "permissions": ["email:send"],
            "provides": [{ "key": "notify.channel.email", "version": "1.0.0" }],
        }),
        CHANNEL,
    ))
    .await
    .unwrap();
    m.enable("mailer").await.unwrap();
    let out = go(&m, &db, "email channel").await;
    assert_eq!(out["sent"], 1, "{out}");
    assert_eq!(out["failed"][0]["to"], "bob@example.com");
    assert!(
        out["failed"][0]["error"]
            .as_str()
            .unwrap()
            .contains("bob has no inbox"),
        "{out}"
    );
    let by_channel: Value =
        sqlx::query_scalar("SELECT recipients FROM \"__email_queue\" WHERE plugin = 'mailer'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(by_channel["to"], json!(["ann@example.com"]));

    let out = go(&m, &db, "sms").await;
    assert!(
        out["message"].as_str().unwrap().contains("\"notify:sms\""),
        "{out}"
    );

    // Two more emails fit in the day's quota of three; the next doesn't.
    for _ in 0..2 {
        assert!(go(&m, &db, "email").await["id"].is_i64());
    }
    let out = go(&m, &db, "email").await;
    assert_eq!(out["error"], "QuotaExceeded", "{out}");
}
