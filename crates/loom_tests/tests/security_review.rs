//! Fixes from the security review (docs/fork/SECURITY.md), over HTTP.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use loom_tests::*;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

use loom_api::assistant::Assistant;
use loom_api::realtime::RealtimeHub;
use loom_api::server::{build_router, AppState};
use loom_api::AppCache;
use loom_core::doctype::meta::DocPermMeta;
use loom_core::doctype::{DocTypeRegistry, Meta, RhaiHookRunner};
use loom_core::script::{create_engine, ScriptCache};
use loom_plugin::hook_runner::CompositeHookRunner;

fn user_meta() -> Meta {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core_doctypes/user/user.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Readable only by its owner (and System Managers).
fn private_note() -> Meta {
    let mut m = test_doctype("Private Note");
    m.permissions = vec![
        DocPermMeta {
            role: "All".into(),
            read: true,
            write: true,
            create: true,
            if_owner: true,
            ..DocPermMeta::default()
        },
        DocPermMeta {
            role: "System Manager".into(),
            read: true,
            write: true,
            create: true,
            ..DocPermMeta::default()
        },
    ];
    m
}

struct Site {
    db: TestDb,
    app: axum::Router,
    state: AppState,
    #[allow(dead_code)]
    registry: Arc<DocTypeRegistry>,
}

async fn site() -> Site {
    let (db, registry) = TestDb::with_doctypes(vec![user_meta(), private_note()]).await;
    let state = AppState {
        pool: db.pool.clone(),
        registry: registry.clone(),
        hook_runner: Arc::new(CompositeHookRunner::without_plugins(RhaiHookRunner::new(
            Arc::new(create_engine()),
            ScriptCache::new(),
        ))),
        plugins: None,
        realtime: RealtimeHub::new(),
        cache: AppCache::new(),
        assistant: Arc::new(Assistant::disabled("not configured")),
        studio: None,
        studio_assistant: None,
    };
    Site {
        app: build_router(state.clone(), None),
        db,
        state,
        registry,
    }
}

async fn add_user(pool: &sqlx::PgPool, email: &str, password_hash: &str, roles: &str) {
    sqlx::query("INSERT INTO \"__user\" (email, password_hash, roles) VALUES ($1, $2, $3::jsonb)")
        .bind(email)
        .bind(password_hash)
        .bind(roles)
        .execute(pool)
        .await
        .unwrap();
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri.replace(' ', "%20"));
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let res = app
        .clone()
        .oneshot(
            req.body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(json!(null)),
    )
}

async fn login(app: &axum::Router, email: &str, password: &str) -> (StatusCode, String) {
    let (status, headers, _) = send(
        app,
        "POST",
        "/api/auth/login",
        &[],
        Some(json!({ "email": email, "password": password })),
    )
    .await;
    let cookie = headers
        .get("set-cookie")
        .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string())
        .unwrap_or_default();
    (status, cookie)
}

#[tokio::test]
async fn legacy_password_hashes_are_upgraded_on_login() {
    skip_without_db!();
    let s = site().await;
    // SHA-256 of "loom_salt_" + password: the scheme before the fork.
    let legacy = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(b"loom_salt_old-password"))
    };
    add_user(&s.db.pool, "old@site.test", &legacy, "[\"All\"]").await;
    let (status, _) = login(&s.app, "old@site.test", "old-password").await;
    assert_eq!(status, StatusCode::OK);
    let stored: String =
        sqlx::query_scalar("SELECT password_hash FROM \"__user\" WHERE email = 'old@site.test'")
            .fetch_one(&s.db.pool)
            .await
            .unwrap();
    assert!(stored.starts_with("$argon2id$"), "{stored}");
    // And it still works afterwards.
    assert_eq!(
        login(&s.app, "old@site.test", "old-password").await.0,
        StatusCode::OK
    );
    assert_eq!(
        login(&s.app, "old@site.test", "wrong").await.0,
        StatusCode::UNAUTHORIZED
    );
}

/// The desk sends no id: a user is named by their email, which is what
/// sign-in looks up.
#[tokio::test]
async fn a_user_created_without_an_id_is_named_by_email_and_can_sign_in() {
    skip_without_db!();
    let s = site().await;
    let (_, admin) = login(&s.app, "Administrator", "admin").await;
    let auth = [("cookie", admin.as_str())];
    let (status, _, created) = send(
        &s.app,
        "POST",
        "/api/resource/User",
        &auth,
        Some(json!({
            "email": "dana@site.test", "full_name": "Dana", "enabled": 1,
            "roles_json": ["All"], "new_password": "dana-pass-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["data"]["id"], "dana@site.test");
    assert_eq!(
        login(&s.app, "dana@site.test", "dana-pass-1").await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn passwords_are_write_only_and_hashed() {
    skip_without_db!();
    let s = site().await;
    let (_, admin) = login(&s.app, "Administrator", "admin").await;
    let auth = [("cookie", admin.as_str())];

    // Creating a user with new_password stores an Argon2 hash, not the text.
    let (status, _, created) = send(
        &s.app,
        "POST",
        "/api/resource/User",
        &auth,
        Some(json!({
            "id": "carol@site.test", "email": "carol@site.test", "enabled": 1,
            "roles_json": ["All"], "new_password": "carol-pass-1",
            "password_hash": "attacker-chosen"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(created["data"].get("password_hash").is_none());
    assert!(created["data"].get("new_password").is_none());
    let (hash, plain): (String, Option<String>) = sqlx::query_as(
        "SELECT password_hash, new_password FROM \"user\" WHERE id = 'carol@site.test'",
    )
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert!(hash.starts_with("$argon2id$"));
    assert!(plain.is_none());
    assert_eq!(
        login(&s.app, "carol@site.test", "carol-pass-1").await.0,
        StatusCode::OK
    );

    // Reads never include password fields, even for a System Manager.
    let (_, _, doc) = send(
        &s.app,
        "GET",
        "/api/resource/User/carol@site.test",
        &auth,
        None,
    )
    .await;
    assert!(doc["data"].get("password_hash").is_none(), "{doc}");
    let (_, _, list) = send(
        &s.app,
        "GET",
        "/api/resource/User?fields=%5B%22id%22,%22password_hash%22%5D",
        &auth,
        None,
    )
    .await;
    assert!(list["data"][0].get("password_hash").is_none(), "{list}");
    // …and they cannot be probed through filters or grouping.
    let (status, _, _) = send(
        &s.app,
        "GET",
        "/api/resource/User?filters=%5B%5B%22password_hash%22,%22like%22,%22%24argon2%25%22%5D%5D",
        &auth,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Saving the form back unchanged (empty password) keeps the password;
    // the change is not written to the activity log in clear.
    let (status, _, _) = send(
        &s.app,
        "PUT",
        "/api/resource/User/carol@site.test",
        &auth,
        Some(json!({ "full_name": "Carol", "new_password": "" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        login(&s.app, "carol@site.test", "carol-pass-1").await.0,
        StatusCode::OK
    );
    let (status, _, _) = send(
        &s.app,
        "PUT",
        "/api/resource/User/carol@site.test",
        &auth,
        Some(json!({ "new_password": "carol-pass-2" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        login(&s.app, "carol@site.test", "carol-pass-2").await.0,
        StatusCode::OK
    );
    let log: String = sqlx::query_scalar("SELECT string_agg(data::text, ' ') FROM \"__activity\"")
        .fetch_one(&s.db.pool)
        .await
        .unwrap_or_default();
    assert!(
        !log.contains("carol-pass") && !log.contains("argon2"),
        "{log}"
    );
}

#[tokio::test]
async fn cookie_writes_from_other_origins_are_refused() {
    skip_without_db!();
    let s = site().await;
    let (_, admin) = login(&s.app, "Administrator", "admin").await;
    let body = json!({ "title": "x" });
    let (status, _, _) = send(
        &s.app,
        "POST",
        "/api/resource/Private Note",
        &[
            ("cookie", &admin),
            ("host", "loom.test"),
            ("origin", "https://evil.test"),
        ],
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = send(
        &s.app,
        "POST",
        "/api/resource/Private Note",
        &[
            ("cookie", &admin),
            ("host", "loom.test"),
            ("origin", "http://loom.test"),
        ],
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    // Reads are not affected, nor are token-authenticated clients.
    let (status, _, _) = send(
        &s.app,
        "GET",
        "/api/resource/Private Note",
        &[
            ("cookie", &admin),
            ("host", "loom.test"),
            ("origin", "https://evil.test"),
        ],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // No permissive CORS: other origins get no Access-Control headers.
    let (_, headers, _) = send(
        &s.app,
        "GET",
        "/api/health",
        &[("origin", "https://evil.test")],
        None,
    )
    .await;
    assert!(headers.get("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn api_tokens_are_hashed_and_work() {
    skip_without_db!();
    let s = site().await;
    let (key, secret) = loom_core::auth::create_api_key(&s.db.pool, "Administrator")
        .await
        .unwrap();
    let stored: (String, String) = sqlx::query_as(
        "SELECT api_secret, api_secret_hash FROM \"__user_api_key\" WHERE api_key = $1",
    )
    .bind(&key)
    .fetch_one(&s.db.pool)
    .await
    .unwrap();
    assert_eq!(stored.0, "");
    assert_ne!(stored.1, secret);
    let good = format!("token {key}:{secret}");
    let bad = format!("token {key}:{secret}x");
    let (status, _, body) = send(
        &s.app,
        "GET",
        "/api/session",
        &[("authorization", &good)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["user"], "Administrator");
    let (status, _, _) = send(
        &s.app,
        "GET",
        "/api/session",
        &[("authorization", &bad)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn activity_follows_document_permissions() {
    skip_without_db!();
    let s = site().await;
    let pw = loom_core::auth::hash_password("pw-12345678");
    add_user(&s.db.pool, "alice@site.test", &pw, "[\"All\"]").await;
    add_user(&s.db.pool, "bob@site.test", &pw, "[\"All\"]").await;
    let (_, alice) = login(&s.app, "alice@site.test", "pw-12345678").await;
    let (_, bob) = login(&s.app, "bob@site.test", "pw-12345678").await;
    let (_, _, note) = send(
        &s.app,
        "POST",
        "/api/resource/Private Note",
        &[("cookie", &alice)],
        Some(json!({ "title": "alice's" })),
    )
    .await;
    let name = note["data"]["id"].as_str().unwrap().to_string();
    let uri = format!("/api/activity/Private Note/{name}");
    assert_eq!(
        send(&s.app, "GET", &uri, &[("cookie", &alice)], None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&s.app, "GET", &uri, &[("cookie", &bob)], None).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, _, _) = send(
        &s.app,
        "POST",
        &format!("{uri}/comment"),
        &[("cookie", &bob)],
        Some(json!({ "content": "hi" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn sign_in_is_throttled_and_sign_up_is_off_by_default() {
    skip_without_db!();
    let s = site().await;
    let pw = loom_core::auth::hash_password("right-password");
    add_user(&s.db.pool, "dave@site.test", &pw, "[\"All\"]").await;
    for _ in 0..10 {
        assert_eq!(
            login(&s.app, "dave@site.test", "guess").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    // Locked, even with the right password, until the window passes.
    assert_eq!(
        login(&s.app, "dave@site.test", "right-password").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    // A disabled account is only revealed to someone with its password.
    add_user(&s.db.pool, "erin@site.test", &pw, "[\"All\"]").await;
    sqlx::query("UPDATE \"__user\" SET enabled = false WHERE email = 'erin@site.test'")
        .execute(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(
        login(&s.app, "erin@site.test", "nope").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        login(&s.app, "erin@site.test", "right-password").await.0,
        StatusCode::FORBIDDEN
    );

    let (status, _, _) = send(
        &s.app,
        "POST",
        "/api/auth/signup",
        &[],
        Some(json!({ "email": "mallory@site.test", "password": "long-enough-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn uploads_need_a_session() {
    skip_without_db!();
    let s = site().await;
    let (status, _, _) = send(&s.app, "GET", "/uploads/anything.png", &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

async fn read_frame(ws: &mut tokio::net::TcpStream) -> String {
    let mut buf = vec![0u8; 1024];
    match tokio::time::timeout(std::time::Duration::from_millis(800), ws.read(&mut buf)).await {
        Ok(Ok(n)) => String::from_utf8_lossy(&buf[..n]).to_string(),
        _ => String::new(),
    }
}

async fn handshake(
    addr: std::net::SocketAddr,
    cookie: Option<&str>,
) -> (u16, tokio::net::TcpStream) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let cookie = cookie
        .map(|c| format!("Cookie: {c}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "GET /ws HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{cookie}\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 1024];
    let n = stream.read(&mut buf).await.unwrap();
    let head = String::from_utf8_lossy(&buf[..n]).to_string();
    let code = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (code, stream)
}

/// The WebSocket handshake needs a session, and events only reach users
/// who can read the DocType.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_requires_auth_and_filters_events() {
    skip_without_db!();
    let s = site().await;
    let pw = loom_core::auth::hash_password("pw-12345678");
    add_user(&s.db.pool, "frank@site.test", &pw, "[\"Guest Only\"]").await;
    let (_, admin) = login(&s.app, "Administrator", "admin").await;
    let (_, frank) = login(&s.app, "frank@site.test", "pw-12345678").await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = s.app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    assert_eq!(handshake(addr, None).await.0, 401);
    let (code, mut admin_ws) = handshake(addr, Some(&admin)).await;
    assert_eq!(code, 101);
    let (code, mut frank_ws) = handshake(addr, Some(&frank)).await;
    assert_eq!(code, 101);

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    s.state
        .realtime
        .publish_doc_update("Private Note", "n1", "insert");

    assert!(read_frame(&mut admin_ws).await.contains("Private Note"));
    // Frank's only role has no access to Private Note: nothing arrives.
    assert!(!read_frame(&mut frank_ws).await.contains("Private Note"));
}

/// A masked (client) text frame.
async fn send_text(ws: &mut tokio::net::TcpStream, text: &str) {
    let bytes = text.as_bytes();
    let mask = [7u8, 1, 4, 2];
    let mut frame = vec![0x81u8];
    match bytes.len() {
        n if n < 126 => frame.push(0x80 | n as u8),
        n => {
            frame.push(0x80 | 126);
            frame.extend((n as u16).to_be_bytes());
        }
    }
    frame.extend(mask);
    frame.extend(bytes.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    ws.write_all(&frame).await.unwrap();
}

/// Everything that arrives within a moment.
async fn read_all(ws: &mut tokio::net::TcpStream) -> String {
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    while let Ok(Ok(n)) =
        tokio::time::timeout(std::time::Duration::from_millis(500), ws.read(&mut buf)).await
    {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&out).to_string()
}

/// A plugin's realtime messages (from any process, through NOTIFY) reach
/// only sockets listening to their topic, and only the users they name;
/// one too big for NOTIFY arrives whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_realtime_messages_reach_only_listeners() {
    skip_without_db!();
    let s = site().await;
    let pw = loom_core::auth::hash_password("pw-12345678");
    add_user(&s.db.pool, "frank@site.test", &pw, "[\"Guest Only\"]").await;
    let (_, admin) = login(&s.app, "Administrator", "admin").await;
    let (_, frank) = login(&s.app, "frank@site.test", "pw-12345678").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = s.app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    loom_api::server::spawn_realtime_listener(s.state.clone());

    let (_, mut admin_ws) = handshake(addr, Some(&admin)).await;
    let (_, mut frank_ws) = handshake(addr, Some(&frank)).await;
    let listen = |topic: &str| json!({ "event": "listen", "data": { "topic": topic } }).to_string();
    send_text(&mut admin_ws, &listen("plugin:shop:stock")).await;
    send_text(&mut frank_ws, &listen("plugin:shop:orders")).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let publish = |message: Value| {
        let pool = s.db.pool.clone();
        async move { loom_plugin::realtime::send(&pool, &message).await.unwrap() }
    };
    publish(json!({ "topic": "plugin:shop:stock", "payload": { "left": 3 } })).await;
    assert!(read_all(&mut admin_ws)
        .await
        .contains(r#""payload":{"left":3}"#));
    assert_eq!(
        read_all(&mut frank_ws).await,
        "",
        "frank isn't listening to stock"
    );

    // Named users only.
    send_text(&mut frank_ws, &listen("plugin:shop:stock")).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    publish(json!({ "topic": "plugin:shop:stock", "payload": "for frank", "for_users": ["frank@site.test"] })).await;
    assert!(read_all(&mut frank_ws).await.contains("for frank"));
    assert_eq!(read_all(&mut admin_ws).await, "");

    let big = "x".repeat(20_000);
    publish(json!({ "topic": "plugin:shop:stock", "payload": big })).await;
    let got = read_all(&mut admin_ws).await;
    assert!(got.contains(&big), "{} bytes arrived", got.len());
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM \"__realtime_payload\"")
        .fetch_one(&s.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 1);
}
