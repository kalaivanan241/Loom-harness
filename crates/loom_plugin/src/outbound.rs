//! `ctx.http.fetch`: outbound HTTPS for plugins, to approved domains only.
//!
//! - Only `https`, and never to an IP literal.
//! - The host must match one of the plugin's `http:<domain>` permissions
//!   (`*.example.com` covers subdomains, not example.com itself). Redirects
//!   are followed by hand, up to five, and every hop is checked again.
//! - Every address a name resolves to is vetted before connecting, and the
//!   connection goes to the vetted address: loopback, private, CGNAT,
//!   link-local (cloud metadata), unique-local, multicast and reserved
//!   addresses are refused, IPv4-mapped IPv6 included. A DNS rebind
//!   between the check and the connection isn't possible.
//! - 10 s timeout, 5 MB response cap, a per-minute quota.
//!
//! Tests and Plugin Studio swap the transport for mocks.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::Url;
use serde_json::{json, Map, Value};

use crate::error::HostError;
use crate::permission::{Permission, PermissionSet};

pub const TIMEOUT: Duration = Duration::from_secs(10);
/// The longest `timeout` a request may ask for (model calls are slow).
pub const MAX_TIMEOUT: Duration = Duration::from_secs(120);
pub const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// Why an address may not be connected to, if it may not.
pub fn forbidden(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => forbidden_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return forbidden_v4(v4);
            }
            let s = v6.segments();
            // NAT64 (64:ff9b::/96) carries an IPv4 address too.
            if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
                let v4 =
                    Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8);
                return forbidden_v4(v4);
            }
            // 6to4 (2002::/16) carries an IPv4 address in its next 32 bits.
            if s[0] == 0x2002 {
                let v4 =
                    Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8);
                return forbidden_v4(v4).or(Some("a 6to4 address"));
            }
            if v6.is_loopback() || v6.is_unspecified() {
                Some("a loopback address")
            } else if s[0] == 0x2001 && s[1] == 0 {
                Some("a Teredo address")
            } else if s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1 {
                Some("a local-use NAT64 address")
            } else if (s[0] & 0xfe00) == 0xfc00 {
                Some("a unique-local address")
            } else if (s[0] & 0xffc0) == 0xfe80 {
                Some("a link-local address")
            } else if v6.is_multicast() {
                Some("a multicast address")
            } else if s[0] == 0 && s[1..6] == [0, 0, 0, 0, 0] {
                Some("a reserved address")
            } else {
                None
            }
        }
    }
}

fn forbidden_v4(ip: Ipv4Addr) -> Option<&'static str> {
    let o = ip.octets();
    if ip.is_loopback() || o[0] == 0 {
        Some("a loopback address")
    } else if ip.is_private() {
        Some("a private address")
    } else if o[0] == 100 && (64..128).contains(&o[1]) {
        Some("a carrier-grade NAT address")
    } else if ip.is_link_local() {
        Some("a link-local address (cloud metadata lives here)")
    } else if ip.is_multicast() || ip.is_broadcast() || o[0] >= 240 {
        Some("a multicast or reserved address")
    } else if (o[0] == 192 && o[1] == 0 && o[2] == 0) || (o[0] == 198 && (18..20).contains(&o[1])) {
        Some("a reserved address")
    } else {
        None
    }
}

/// Whether `host` matches an `http:` permission.
pub fn allowed(host: &str, permissions: &PermissionSet) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    permissions.iter().any(|p| match p {
        Permission::Http(d) => match d.strip_prefix("*.") {
            Some(parent) => host.ends_with(&format!(".{parent}")),
            None => host == *d,
        },
        _ => false,
    })
}

/// How names become addresses (the system resolver, or a fixed map in
/// tests).
#[async_trait::async_trait]
pub trait Lookup: Send + Sync {
    async fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>>;
}

pub struct SystemLookup;

#[async_trait::async_trait]
impl Lookup for SystemLookup {
    async fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok(tokio::net::lookup_host((host, 0))
            .await?
            .map(|a| a.ip())
            .collect())
    }
}

/// Resolves through a [`Lookup`] and refuses the whole name if any of its
/// addresses is forbidden.
struct VettingResolver(Arc<dyn Lookup>);

impl Resolve for VettingResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.0.clone();
        Box::pin(async move {
            let host = name.as_str().to_string();
            let ips = lookup.lookup(&host).await?;
            if ips.is_empty() {
                return Err(format!("{host} doesn't resolve").into());
            }
            if let Some((ip, why)) = ips.iter().find_map(|ip| forbidden(*ip).map(|w| (*ip, w))) {
                return Err(format!("refused: {host} resolves to {ip}, {why}").into());
            }
            let addrs: Addrs = Box::new(
                ips.into_iter()
                    .map(|ip| SocketAddr::new(ip, 0))
                    .collect::<Vec<_>>()
                    .into_iter(),
            );
            Ok(addrs)
        })
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Longer than the default, when the plugin asked for it.
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone, Default)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[async_trait::async_trait]
pub trait Transport: Send + Sync + std::fmt::Debug {
    async fn send(&self, request: Request) -> Result<Response, String>;
}

/// The real network, through the vetting resolver.
#[derive(Debug)]
pub struct Network {
    client: reqwest::Client,
}

impl Network {
    pub fn new(lookup: Arc<dyn Lookup>) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .https_only(true)
            .no_proxy()
            .dns_resolver(Arc::new(VettingResolver(lookup)))
            .user_agent("Loom plugin")
            .build()
            .expect("building the plugin HTTP client");
        Self { client }
    }
}

#[async_trait::async_trait]
impl Transport for Network {
    async fn send(&self, r: Request) -> Result<Response, String> {
        let method = reqwest::Method::from_bytes(r.method.as_bytes()).map_err(|e| e.to_string())?;
        let mut req = self.client.request(method, r.url);
        if let Some(t) = r.timeout {
            req = req.timeout(t);
        }
        for (k, v) in &r.headers {
            req = req.header(k, v);
        }
        let mut res = req.body(r.body).send().await.map_err(describe)?;
        let status = res.status().as_u16();
        let headers = res
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(describe)? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_RESPONSE_BYTES {
                return Err(format!(
                    "the response is larger than {} MB",
                    MAX_RESPONSE_BYTES / (1024 * 1024)
                ));
            }
        }
        Ok(Response {
            status,
            headers,
            body,
        })
    }
}

/// The resolver's refusal, not reqwest's wrapping of it.
fn describe(e: reqwest::Error) -> String {
    let mut source: Option<&dyn std::error::Error> = Some(&e);
    while let Some(s) = source {
        let text = s.to_string();
        if text.starts_with("refused:") {
            return text;
        }
        source = s.source();
    }
    if e.is_timeout() {
        return format!("the request took longer than {} s", TIMEOUT.as_secs());
    }
    e.to_string()
}

/// Canned responses by host, for tests and Studio. Unknown hosts get 404.
#[derive(Debug, Default)]
pub struct Mocks {
    responses: Mutex<BTreeMap<String, Vec<Response>>>,
    seen: Mutex<Vec<Request>>,
}

impl Mocks {
    /// Answer requests to `host` with `responses` in turn, repeating the
    /// last one.
    pub fn set(&self, host: &str, responses: Vec<Response>) {
        self.responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(host.to_ascii_lowercase(), responses);
    }

    pub fn clear(&self) {
        self.responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn seen(&self) -> Vec<Request> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait::async_trait]
impl Transport for Mocks {
    async fn send(&self, r: Request) -> Result<Response, String> {
        let host = r.url.host_str().unwrap_or_default().to_string();
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).push(r);
        let mut all = self.responses.lock().unwrap_or_else(|e| e.into_inner());
        Ok(match all.get_mut(&host) {
            Some(list) if list.len() > 1 => list.remove(0),
            Some(list) => list.first().cloned().unwrap_or_default(),
            None => Response {
                status: 404,
                headers: vec![],
                body: format!("no mock for {host}").into_bytes(),
            },
        })
    }
}

/// `fetch(url, { method, headers, body })` as plugin code calls it.
/// `count` is called once per request actually sent (the quota).
pub async fn fetch<F, Fut>(
    transport: &dyn Transport,
    permissions: &PermissionSet,
    url: &str,
    options: &Value,
    mut count: F,
) -> Result<Value, HostError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), HostError>>,
{
    let refuse = |m: String| HostError::new("HttpRefused", m);
    let mut url = Url::parse(url)
        .map_err(|e| HostError::new("TypeError", format!("http.fetch: '{url}': {e}")))?;
    let mut method = options["method"]
        .as_str()
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let mut headers: Vec<(String, String)> = options["headers"]
        .as_object()
        .map(|h| {
            h.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.as_str()
                            .map(String::from)
                            .unwrap_or_else(|| v.to_string()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let timeout = match options["timeout"].as_f64() {
        None => None,
        Some(s) if s > 0.0 && s <= MAX_TIMEOUT.as_secs_f64() => Some(Duration::from_secs_f64(s)),
        Some(_) => {
            return Err(HostError::new(
                "TypeError",
                format!(
                    "http.fetch: timeout is in seconds, at most {}",
                    MAX_TIMEOUT.as_secs()
                ),
            ))
        }
    };
    let mut body = match &options["body"] {
        Value::Null => Vec::new(),
        Value::String(s) => s.clone().into_bytes(),
        other => {
            if !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            {
                headers.push(("content-type".into(), "application/json".into()));
            }
            other.to_string().into_bytes()
        }
    };
    for hop in 0..=MAX_REDIRECTS {
        if url.scheme() != "https" {
            return Err(refuse(format!(
                "only https is allowed, not {}",
                url.scheme()
            )));
        }
        let host = match url.host() {
            Some(url::Host::Domain(d)) => d.to_string(),
            Some(_) => {
                return Err(refuse(format!(
                    "{url}: requests to IP addresses aren't allowed; use a domain"
                )))
            }
            None => return Err(refuse(format!("{url} has no host"))),
        };
        if !allowed(&host, permissions) {
            let perm = format!("http:{host}");
            return Err(HostError::not_granted(
                perm.clone(),
                format!("requests to {host} need \"{perm}\" in permissions in plugin.json"),
            ));
        }
        count().await?;
        let request = Request {
            method: method.clone(),
            url: url.clone(),
            headers: headers.clone(),
            body: body.clone(),
            timeout,
        };
        let res = transport
            .send(request)
            .await
            .map_err(|e| HostError::new("HttpError", e))?;
        let location = res
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| v.clone());
        match (res.status, location) {
            (301 | 302 | 303 | 307 | 308, Some(location)) if hop < MAX_REDIRECTS => {
                url = url
                    .join(&location)
                    .map_err(|e| refuse(format!("bad redirect to '{location}': {e}")))?;
                if !matches!(res.status, 307 | 308) {
                    method = "GET".into();
                    body.clear();
                    headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
                }
            }
            (301 | 302 | 303 | 307 | 308, Some(_)) => {
                return Err(refuse(format!("more than {MAX_REDIRECTS} redirects")))
            }
            _ => return Ok(response_json(res, url.as_str())),
        }
    }
    unreachable!("the loop returns")
}

fn response_json(res: Response, url: &str) -> Value {
    let mut headers = Map::new();
    let mut is_json = false;
    for (k, v) in res.headers {
        let k = k.to_ascii_lowercase();
        if k == "content-type" && v.contains("json") {
            is_json = true;
        }
        headers.insert(k, json!(v));
    }
    let (text, base64) = match std::str::from_utf8(&res.body) {
        Ok(t) => (json!(t), Value::Null),
        Err(_) => (
            Value::Null,
            json!(base64::engine::general_purpose::STANDARD.encode(&res.body)),
        ),
    };
    let parsed = match is_json {
        true => serde_json::from_slice(&res.body).unwrap_or(Value::Null),
        false => Value::Null,
    };
    json!({
        "status": res.status,
        "ok": (200..300).contains(&res.status),
        "url": url,
        "headers": headers,
        "body": text,
        "bodyBase64": base64,
        "json": parsed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_addresses() {
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            // Security review: IPv6 forms that carry an IPv4 address.
            "2002:a9fe:a9fe::1",
            "2002:0a00:0001::1",
            "2002:0808:0808::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "64:ff9b:1::a00:1",
        ] {
            assert!(forbidden(bad.parse().unwrap()).is_some(), "{bad}");
        }
        for ok in [
            "93.184.216.34",
            "8.8.8.8",
            "2606:4700::1111",
            "64:ff9b::808:808",
        ] {
            assert!(forbidden(ok.parse().unwrap()).is_none(), "{ok}");
        }
    }

    #[test]
    fn the_allowlist() {
        let p = PermissionSet::parse(&["http:api.example.com", "http:*.hooks.dev"]).unwrap();
        assert!(allowed("api.example.com", &p));
        assert!(allowed("API.example.com.", &p));
        assert!(!allowed("example.com", &p));
        assert!(!allowed("evil-api.example.com", &p));
        assert!(allowed("a.hooks.dev", &p));
        assert!(allowed("a.b.hooks.dev", &p));
        assert!(!allowed("hooks.dev", &p));
        assert!(!allowed("hooks.dev.evil.com", &p));
    }
}
