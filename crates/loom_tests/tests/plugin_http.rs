//! P2 acceptance test 1: outbound HTTP only reaches approved domains, never
//! private or internal addresses, however the name resolves or redirects.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;

use loom_core::doctype::controller::NoopHookRunner;
use loom_core::doctype::DocTypeRegistry;
use loom_plugin::manager::{InstallRequest, ManagerConfig, PluginManager};
use loom_plugin::outbound::{Lookup, Mocks, Network, Response, Transport};
use loom_plugin::serve::{self, CallEnv, Conn, Phase};
use loom_plugin::{manifest, HostConfig, Invocation, Lane, PluginHost};
use loom_tests::*;
use serde_json::{json, Value};

const SERVER: &str = r#"
export default {
  setup(ctx) {
    ctx.queue.handle("fetch", async ([url, options]) => {
      try { return await ctx.http.fetch(url, options); }
      catch (e) { return { error: e.name, message: e.message, permission: e.permission ?? null }; }
    });
  },
};
"#;

/// Names resolved from a fixed table, as DNS would answer them.
struct FakeDns(BTreeMap<&'static str, &'static str>);

#[async_trait::async_trait]
impl Lookup for FakeDns {
    async fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        match self.0.get(host) {
            Some(ip) => Ok(vec![ip.parse().unwrap()]),
            None => Err(std::io::Error::other(format!("{host}: no such host"))),
        }
    }
}

struct Fx {
    db: TestDb,
    m: PluginManager,
    registry: Arc<DocTypeRegistry>,
}

async fn setup(http: Arc<dyn Transport>, limits: Value) -> Fx {
    let db = TestDb::migrated().await;
    let registry = Arc::new(DocTypeRegistry::new());
    let host = Arc::new(PluginHost::new(HostConfig::default()).unwrap());
    let config = ManagerConfig {
        http,
        ..ManagerConfig::default()
    };
    let m = PluginManager::new(host, db.pool.clone(), config);
    let manifest = json!({
        "name": "fetcher", "version": "1.0.0", "title": "Fetcher", "loom_api": "^1", "namespace": "fetch",
        "requires": ["queue@1", "http@1"],
        "permissions": ["http:api.example.com", "http:*.hooks.dev"],
        "limits": limits,
    });
    m.install(InstallRequest {
        manifest: manifest::parse(&manifest.to_string()).unwrap(),
        source: SERVER.into(),
        owned_doctypes: vec![],
        settings: json!({}),
    })
    .await
    .unwrap();
    m.enable("fetcher").await.unwrap();
    Fx { db, m, registry }
}

impl Fx {
    async fn fetch(&self, url: &str, options: Value) -> Value {
        let handler = self.m.registry().job("fetcher", "fetch").unwrap();
        let ctx = serve::service_user(
            &system_ctx(&self.db.pool, self.registry.clone()),
            &handler.plugin,
        );
        let env = CallEnv::new(
            ctx,
            &NoopHookRunner,
            Phase::Free,
            handler.plugin.clone(),
            self.m.registry(),
        );
        let inv = Invocation::new(
            handler.id,
            vec![json!([url, options])],
            Phase::Free.limits(Lane::Background),
        );
        serve::invoke(&mut Conn::Pool(&self.db.pool), &env, Lane::Background, inv)
            .await
            .unwrap()
    }
}

fn ok(body: &str) -> Response {
    Response {
        status: 200,
        headers: vec![("content-type".into(), "application/json".into())],
        body: body.as_bytes().to_vec(),
    }
}

fn redirect(to: &str) -> Response {
    Response {
        status: 302,
        headers: vec![("location".into(), to.into())],
        body: vec![],
    }
}

#[tokio::test]
async fn only_approved_domains_over_https() {
    skip_without_db!();
    let mocks = Arc::new(Mocks::default());
    mocks.set("api.example.com", vec![ok(r#"{"hello":"world"}"#)]);
    mocks.set(
        "a.hooks.dev",
        vec![redirect("/next"), ok(r#"{"after":"redirect"}"#)],
    );
    mocks.set(
        "b.hooks.dev",
        vec![redirect("https://evil.example.org/steal")],
    );
    let fx = setup(mocks.clone(), json!({})).await;

    let out = fx
        .fetch(
            "https://api.example.com/v1",
            json!({ "method": "POST", "body": { "x": 1 } }),
        )
        .await;
    assert_eq!(out["status"], 200);
    assert_eq!(out["json"], json!({ "hello": "world" }));
    let sent = &mocks.seen()[0];
    assert_eq!(
        (sent.method.as_str(), sent.body.as_slice()),
        ("POST", br#"{"x":1}"#.as_slice())
    );

    // A redirect within the allowlist is followed (as a GET)…
    let out = fx
        .fetch("https://a.hooks.dev/start", json!({ "method": "POST" }))
        .await;
    assert_eq!(out["json"], json!({ "after": "redirect" }));
    assert_eq!(out["url"], "https://a.hooks.dev/next");
    // …one that leaves it is refused at that hop.
    let out = fx.fetch("https://b.hooks.dev/", json!({})).await;
    assert_eq!(out["error"], "PermissionDenied");
    assert_eq!(out["permission"], "http:evil.example.org");

    for (url, error, text) in [
        (
            "https://other.example.com/",
            "PermissionDenied",
            "need \"http:other.example.com\"",
        ),
        ("https://hooks.dev/", "PermissionDenied", "http:hooks.dev"),
        ("http://api.example.com/", "HttpRefused", "only https"),
        ("https://10.0.0.1/", "HttpRefused", "IP addresses"),
        ("https://[::1]/", "HttpRefused", "IP addresses"),
        (
            "https://169.254.169.254/latest/meta-data",
            "HttpRefused",
            "IP addresses",
        ),
    ] {
        let out = fx.fetch(url, json!({})).await;
        assert_eq!(out["error"], error, "{url}: {out}");
        assert!(
            out["message"].as_str().unwrap().contains(text),
            "{url}: {out}"
        );
    }
}

#[tokio::test]
async fn a_name_that_resolves_to_a_private_address_is_refused() {
    skip_without_db!();
    let dns = FakeDns(BTreeMap::from([
        ("api.example.com", "10.0.0.5"),
        ("x.hooks.dev", "169.254.169.254"),
        ("y.hooks.dev", "::ffff:127.0.0.1"),
    ]));
    // The real client, so the vetting resolver is what refuses.
    let fx = setup(Arc::new(Network::new(Arc::new(dns))), json!({})).await;
    for (url, why) in [
        (
            "https://api.example.com/",
            "resolves to 10.0.0.5, a private address",
        ),
        (
            "https://x.hooks.dev/",
            "resolves to 169.254.169.254, a link-local address",
        ),
        ("https://y.hooks.dev/", "a loopback address"),
    ] {
        let out = fx.fetch(url, json!({})).await;
        assert_eq!(out["error"], "HttpError", "{url}: {out}");
        assert!(
            out["message"].as_str().unwrap().contains(why),
            "{url}: {out}"
        );
    }
}

#[tokio::test]
async fn the_per_minute_quota_is_enforced() {
    skip_without_db!();
    let mocks = Arc::new(Mocks::default());
    mocks.set("api.example.com", vec![ok("{}")]);
    let fx = setup(mocks, json!({ "http_calls_per_minute": 3 })).await;
    // The quota counts per calendar minute: don't straddle one.
    let into_minute = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        % 60_000;
    if into_minute > 55_000 {
        tokio::time::sleep(std::time::Duration::from_millis(
            60_200 - into_minute as u64,
        ))
        .await;
    }
    for _ in 0..3 {
        assert_eq!(
            fx.fetch("https://api.example.com/", json!({})).await["status"],
            200
        );
    }
    let out = fx.fetch("https://api.example.com/", json!({})).await;
    assert_eq!(out["error"], "QuotaExceeded");
    let calls: i64 = sqlx::query_scalar(
        "SELECT SUM(http_calls)::bigint FROM \"__plugin_usage\" WHERE plugin = 'fetcher'",
    )
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(calls, 4);

    // Invocations, host calls and CPU are recorded too.
    fx.m.flush_usage().await;
    let (invocations, host_calls): (i64, i64) =
        sqlx::query_as("SELECT SUM(invocations)::bigint, SUM(host_calls)::bigint FROM \"__plugin_usage\" WHERE plugin = 'fetcher'")
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!((invocations, host_calls), (4, 4));
}
