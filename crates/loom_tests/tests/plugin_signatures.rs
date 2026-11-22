//! The install review says who signed a package. (Its own test binary: the
//! trusted publishers are set once per process.)

use std::collections::BTreeMap;

use loom_core::changeset::{self, ChangesetOp};
use loom_core::doctype::meta::Meta;
use loom_plugin::package;
use loom_plugin::signature::{self, Publisher};
use loom_tests::*;
use serde_json::json;

fn files() -> BTreeMap<String, Vec<u8>> {
    let manifest = json!({ "name": "hello", "version": "1.0.0", "title": "Hello", "loom_api": "^1", "namespace": "hello" });
    BTreeMap::from([
        ("plugin.json".to_string(), manifest.to_string().into_bytes()),
        (
            "dist/server.js".to_string(),
            b"export default { setup() {} };".to_vec(),
        ),
    ])
}

#[tokio::test]
async fn the_review_says_who_signed_the_package() {
    skip_without_db!();
    loom_plugin::register_changeset_ops();
    let (db, registry) =
        TestDb::with_doctypes(vec![Meta::doctype_meta(), changeset::changeset_meta()]).await;
    let admin = system_ctx(&db.pool, registry);
    let (acme_private, acme_public) = signature::generate();
    let (stranger_private, stranger_public) = signature::generate();
    signature::set_trusted(vec![Publisher {
        name: "Acme".into(),
        key: acme_public.clone(),
    }]);

    let review = |bytes: Vec<u8>| {
        let (pool, admin) = (db.pool.clone(), admin.clone());
        async move {
            let sha = package::store(&pool, &bytes).await.unwrap();
            let mut conn = pool.acquire().await.unwrap();
            let cs = changeset::create(&mut conn, &admin, "hello", None)
                .await
                .unwrap();
            let op = ChangesetOp::InstallPlugin {
                package: sha,
                approve_permissions: vec![],
            };
            changeset::set_operations(&mut conn, &admin, &cs.name, vec![op])
                .await
                .unwrap()
                .1
                .diff
        }
    };
    let diff = review(package::write_signed(&files(), &acme_private).unwrap()).await;
    let line = format!("Signed by Acme ({})", signature::fingerprint(&acme_public));
    assert!(diff.contains(&line), "{diff}");

    let diff = review(package::write_signed(&files(), &stranger_private).unwrap()).await;
    let line = format!(
        "Signed with a key this site doesn't trust ({})",
        signature::fingerprint(&stranger_public)
    );
    assert!(diff.contains(&line), "{diff}");

    let diff = review(package::write(&files())).await;
    assert!(
        diff.contains("Unsigned: nothing shows who built this package"),
        "{diff}"
    );
}
