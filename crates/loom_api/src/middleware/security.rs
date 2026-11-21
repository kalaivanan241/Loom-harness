//! Request-level protections: same-origin checks for cookie-authenticated
//! writes (CSRF) and WebSocket handshakes, CORS for configured origins, and
//! safe headers on uploaded files.

use std::sync::OnceLock;

use axum::{
    extract::Request,
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use tower_http::cors::{AllowOrigin, CorsLayer};

/// Site-level security settings (from `site_config.json`, else the
/// environment). Set once at startup with [`configure`].
#[derive(Debug, Clone)]
pub struct SecuritySettings {
    /// Extra origins (besides the site's own) allowed to call the API from
    /// a browser, e.g. `https://desk.example.com`. Env: `LOOM_ALLOWED_ORIGINS`.
    pub allowed_origins: Vec<String>,
    /// Whether anyone may create an account. Env: `LOOM_ALLOW_SIGNUP`.
    pub allow_signup: bool,
    /// Largest upload request, in bytes. Env: `LOOM_MAX_UPLOAD_MB`.
    pub max_upload_bytes: usize,
}

impl SecuritySettings {
    pub fn from_env() -> Self {
        let env = |k: &str| std::env::var(k).ok();
        Self {
            allowed_origins: env("LOOM_ALLOWED_ORIGINS")
                .map(|v| v.split(',').map(str::to_string).collect())
                .unwrap_or_default(),
            allow_signup: env("LOOM_ALLOW_SIGNUP").is_some_and(|v| v == "1" || v == "true"),
            max_upload_bytes: env("LOOM_MAX_UPLOAD_MB")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(25)
                * 1024
                * 1024,
        }
    }
}

static SETTINGS: OnceLock<SecuritySettings> = OnceLock::new();

/// Set the security settings; call once, before building the router.
pub fn configure(mut settings: SecuritySettings) {
    settings.allowed_origins = settings
        .allowed_origins
        .iter()
        .map(|o| o.trim().trim_end_matches('/').to_string())
        .filter(|o| !o.is_empty())
        .collect();
    let _ = SETTINGS.set(settings);
}

pub fn settings() -> &'static SecuritySettings {
    SETTINGS.get_or_init(|| {
        let mut s = SecuritySettings::from_env();
        s.allowed_origins = s
            .allowed_origins
            .iter()
            .map(|o| o.trim().trim_end_matches('/').to_string())
            .filter(|o| !o.is_empty())
            .collect();
        s
    })
}

fn allowed_origins() -> &'static [String] {
    &settings().allowed_origins
}

/// The origin (`scheme://host[:port]`) a browser request came from, from
/// `Origin` or else `Referer`.
fn request_origin(headers: &HeaderMap) -> Option<String> {
    if let Some(o) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        return Some(o.trim_end_matches('/').to_string());
    }
    let referer = headers.get(header::REFERER).and_then(|v| v.to_str().ok())?;
    let (scheme, rest) = referer.split_once("://")?;
    let host = rest.split('/').next()?;
    Some(format!("{}://{}", scheme, host))
}

/// Whether a browser request comes from the site itself or an allowed
/// origin. Requests without `Origin`/`Referer` (non-browser clients) pass.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = request_origin(headers) else {
        return true;
    };
    if origin == "null" {
        return false;
    }
    if allowed_origins().contains(&origin) {
        return true;
    }
    let origin_host = origin.split_once("://").map(|(_, h)| h).unwrap_or(&origin);
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok());
    host.is_some_and(|h| h.eq_ignore_ascii_case(origin_host))
}

fn has_session_cookie(headers: &HeaderMap) -> bool {
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(crate::routes::auth::extract_sid)
        .is_some()
}

/// CSRF protection: a state-changing request that carries the session
/// cookie must come from the site's own origin (or an allowed one). The
/// cookie is also `SameSite=Lax`; this covers same-site, cross-origin pages.
pub async fn csrf_guard(request: Request, next: Next) -> Response {
    let unsafe_method = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if unsafe_method && has_session_cookie(request.headers()) && !same_origin(request.headers()) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "Cross-origin request refused",
                "error_type": "CsrfError"
            })),
        )
            .into_response();
    }
    next.run(request).await
}

/// CORS: none by default (the desk is served from the same origin); the
/// configured origins may call the API with credentials.
pub fn cors_layer() -> Option<CorsLayer> {
    let origins: Vec<HeaderValue> = allowed_origins()
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    if origins.is_empty() {
        return None;
    }
    Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_credentials(true)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::DELETE,
                Method::PATCH,
            ])
            .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION, header::ACCEPT]),
    )
}

/// Whether the request reached us over HTTPS (directly or via a proxy).
pub fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.eq_ignore_ascii_case("https"))
        || std::env::var("LOOM_SECURE_COOKIES").is_ok_and(|v| v == "1" || v == "true")
}

/// The `Set-Cookie` attributes for the session cookie.
pub fn cookie_attributes(headers: &HeaderMap) -> &'static str {
    if is_https(headers) {
        "Path=/; HttpOnly; SameSite=Lax; Secure"
    } else {
        "Path=/; HttpOnly; SameSite=Lax"
    }
}

/// Uploaded files are user content served from the site's origin: never
/// let the browser run them. Images, PDFs and plain media display inline;
/// everything else downloads. Applies to `/uploads/...` only.
pub async fn upload_headers_for_uploads(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_ascii_lowercase();
    if !path.starts_with("/uploads/") {
        return next.run(request).await;
    }
    let mut response = next.run(request).await;
    let h = response.headers_mut();
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; img-src 'self' data:; media-src 'self'; style-src 'unsafe-inline'; sandbox"),
    );
    let inline = [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".pdf", ".mp3", ".mp4", ".webm", ".txt",
        ".csv",
    ]
    .iter()
    .any(|ext| path.ends_with(ext));
    if !inline {
        h.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn origin_checks() {
        assert!(same_origin(&headers(&[("host", "loom.example.com")])));
        assert!(same_origin(&headers(&[
            ("host", "loom.example.com"),
            ("origin", "https://loom.example.com")
        ])));
        assert!(same_origin(&headers(&[
            ("host", "127.0.0.1:8000"),
            ("x-forwarded-host", "loom.example.com"),
            ("origin", "https://loom.example.com")
        ])));
        assert!(!same_origin(&headers(&[
            ("host", "loom.example.com"),
            ("origin", "https://evil.example.com")
        ])));
        assert!(!same_origin(&headers(&[
            ("host", "loom.example.com"),
            ("origin", "null")
        ])));
        assert!(!same_origin(&headers(&[
            ("host", "loom.example.com"),
            ("referer", "https://evil.example.com/page")
        ])));
        assert!(same_origin(&headers(&[
            ("host", "loom.example.com"),
            ("referer", "https://loom.example.com/app/x")
        ])));
    }

    #[tokio::test]
    async fn uploaded_files_never_run() {
        use axum::{body::Body, routing::get, Router};
        use tower::ServiceExt;
        let app = Router::new()
            .route("/uploads/:f", get(|| async { "<script>alert(1)</script>" }))
            .layer(axum::middleware::from_fn(upload_headers_for_uploads));
        let get = |uri: &str| {
            let app = app.clone();
            let req = axum::http::Request::get(uri).body(Body::empty()).unwrap();
            async move { app.oneshot(req).await.unwrap() }
        };
        let html = get("/uploads/x.html").await;
        assert_eq!(html.headers()["content-disposition"], "attachment");
        assert!(html.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("sandbox"));
        assert_eq!(html.headers()["x-content-type-options"], "nosniff");
        let png = get("/uploads/x.png").await;
        assert!(png.headers().get("content-disposition").is_none());
        assert!(png.headers().get("content-security-policy").is_some());
    }
}
