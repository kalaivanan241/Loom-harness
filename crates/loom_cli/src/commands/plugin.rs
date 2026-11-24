//! `loom plugin …`: write, type, build, pack, test and install plugins.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context};
use clap::{Args, Subcommand};

use loom_core::changeset::{self, ChangesetOp};
use loom_core::doctype::meta::Meta;
use loom_core::doctype::DocTypeRegistry;
use loom_plugin::{package, sdk};

#[derive(Debug, Args)]
pub struct PluginArgs {
    #[command(subcommand)]
    command: PluginCommand,
}

#[derive(Debug, Args)]
struct Site {
    /// Database URL (overrides site config)
    #[arg(long, env = "DATABASE_URL")]
    db_url: Option<String>,
    /// Site name
    #[arg(long)]
    site: Option<String>,
}

#[derive(Debug, Subcommand)]
enum PluginCommand {
    /// Write a new plugin folder from a template.
    New {
        /// The plugin's name: lowercase letters, digits and -.
        name: String,
        /// `hook` (a before_save hook on its own DocType), `integration`
        /// (a signed webhook and a background job) or `ui` (a page in the
        /// desk with React and shadcn components on the desk's theme).
        #[arg(long, default_value = "hook")]
        template: String,
        /// Short prefix for its DocTypes and routes (default: from the name).
        #[arg(long)]
        namespace: Option<String>,
        #[arg(long)]
        title: Option<String>,
    },
    /// Write loom-site.d.ts (the site's DocTypes, typed) and a tsconfig.json.
    Types {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[command(flatten)]
        site: Site,
    },
    /// Type-check and bundle into dist/.
    Build {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// The allowlist of pure-JS packages a plugin may bundle.
        #[arg(long)]
        deps: Option<PathBuf>,
    },
    /// Build, then write <name>-<version>.loomplugin.
    Pack {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        deps: Option<PathBuf>,
        /// Sign the package with this private key (from `keygen`).
        #[arg(long)]
        sign: Option<PathBuf>,
    },
    /// Make a key pair for signing packages: the private key goes to
    /// `out` (keep it secret), the public key is printed for sites to trust.
    Keygen {
        #[arg(long, default_value = "loom-signing.key")]
        out: PathBuf,
        /// The publisher name sites will see.
        #[arg(long)]
        name: String,
    },
    /// Build, then run tests/ in Loom's runtime against a temporary copy of
    /// the site's schema (with the installed plugins it requires).
    Test {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        deps: Option<PathBuf>,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        site: Site,
    },
    /// Watch the folder; on every change, rebuild and run the build in a
    /// developer_mode server's memory (no changeset, gone on restart), and
    /// print the plugin's log as it runs.
    Dev {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        deps: Option<PathBuf>,
        /// The dev server.
        #[arg(long, default_value = "http://127.0.0.1:8000")]
        url: String,
        /// A System Manager's API token, `key:secret` (`loom api-key`).
        #[arg(long, env = "LOOM_TOKEN")]
        token: String,
    },
    /// Upload a package and draft the changeset that installs (or
    /// upgrades) it. It is never applied here: review it in the desk.
    Install {
        file: PathBuf,
        #[command(flatten)]
        site: Site,
    },
    /// Set one of a plugin's secrets; the value is read from stdin.
    Secret {
        plugin: String,
        name: String,
        #[command(flatten)]
        site: Site,
    },
}

pub async fn run(args: PluginArgs) -> anyhow::Result<()> {
    match args.command {
        PluginCommand::New {
            name,
            template,
            namespace,
            title,
        } => new(&name, &template, namespace, title),
        PluginCommand::Types { dir, site } => types(&dir, &site).await,
        PluginCommand::Build { dir, deps } => build(&dir, deps.as_deref()),
        PluginCommand::Pack { dir, deps, sign } => {
            pack(&dir, deps.as_deref(), sign.as_deref()).map(|_| ())
        }
        PluginCommand::Keygen { out, name } => keygen(&out, &name),
        PluginCommand::Test {
            dir,
            deps,
            json,
            site,
        } => test(&dir, deps.as_deref(), json, &site).await,
        PluginCommand::Dev {
            dir,
            deps,
            url,
            token,
        } => dev(&dir, deps.as_deref(), &url, &token).await,
        PluginCommand::Install { file, site } => install(&file, &site).await,
        PluginCommand::Secret { plugin, name, site } => secret(&plugin, &name, &site).await,
    }
}

const TEMPLATES: &[(&str, &[(&str, &str)])] = &[
    (
        "hook",
        &[
            (
                "plugin.json",
                include_str!("../../../../packages/templates/hook/plugin.json"),
            ),
            (
                "src/server.ts",
                include_str!("../../../../packages/templates/hook/src/server.ts"),
            ),
            (
                "tests/note.test.ts",
                include_str!("../../../../packages/templates/hook/tests/note.test.ts"),
            ),
            (
                "doctypes/{{namespace}}_note.json",
                include_str!(
                    "../../../../packages/templates/hook/doctypes/{{namespace}}_note.json"
                ),
            ),
            (
                "README.md",
                include_str!("../../../../packages/templates/hook/README.md"),
            ),
        ],
    ),
    (
        "integration",
        &[
            (
                "plugin.json",
                include_str!("../../../../packages/templates/integration/plugin.json"),
            ),
            (
                "src/server.ts",
                include_str!("../../../../packages/templates/integration/src/server.ts"),
            ),
            (
                "tests/webhook.test.ts",
                include_str!("../../../../packages/templates/integration/tests/webhook.test.ts"),
            ),
            (
                "doctypes/{{namespace}}_event.json",
                include_str!(
                    "../../../../packages/templates/integration/doctypes/{{namespace}}_event.json"
                ),
            ),
            (
                "README.md",
                include_str!("../../../../packages/templates/integration/README.md"),
            ),
        ],
    ),
    (
        "ui",
        &[
            (
                "README.md",
                include_str!("../../../../packages/templates/ui/README.md"),
            ),
            (
                "doctypes/{{namespace}}_task.json",
                include_str!("../../../../packages/templates/ui/doctypes/{{namespace}}_task.json"),
            ),
            (
                "plugin.json",
                include_str!("../../../../packages/templates/ui/plugin.json"),
            ),
            (
                "src/server.ts",
                include_str!("../../../../packages/templates/ui/src/server.ts"),
            ),
            (
                "tests/tasks.test.ts",
                include_str!("../../../../packages/templates/ui/tests/tasks.test.ts"),
            ),
            (
                "ui/app/App.tsx",
                include_str!("../../../../packages/templates/ui/ui/app/App.tsx"),
            ),
            (
                "ui/components/ui/badge.tsx",
                include_str!("../../../../packages/templates/ui/ui/components/ui/badge.tsx"),
            ),
            (
                "ui/components/ui/button.tsx",
                include_str!("../../../../packages/templates/ui/ui/components/ui/button.tsx"),
            ),
            (
                "ui/components/ui/card.tsx",
                include_str!("../../../../packages/templates/ui/ui/components/ui/card.tsx"),
            ),
            (
                "ui/components/ui/input.tsx",
                include_str!("../../../../packages/templates/ui/ui/components/ui/input.tsx"),
            ),
            (
                "ui/components/ui/table.tsx",
                include_str!("../../../../packages/templates/ui/ui/components/ui/table.tsx"),
            ),
            (
                "ui/index.html",
                include_str!("../../../../packages/templates/ui/ui/index.html"),
            ),
            (
                "ui/lib/utils.ts",
                include_str!("../../../../packages/templates/ui/ui/lib/utils.ts"),
            ),
            (
                "ui/main.tsx",
                include_str!("../../../../packages/templates/ui/ui/main.tsx"),
            ),
            (
                "ui/styles.css",
                include_str!("../../../../packages/templates/ui/ui/styles.css"),
            ),
        ],
    ),
];

fn new(
    name: &str,
    template: &str,
    namespace: Option<String>,
    title: Option<String>,
) -> anyhow::Result<()> {
    let Some((_, files)) = TEMPLATES.iter().find(|(t, _)| *t == template) else {
        bail!("no template '{template}'; use hook, integration or ui");
    };
    let namespace = namespace.unwrap_or_else(|| {
        let ns: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(16)
            .collect();
        ns.to_lowercase()
    });
    let title = title.unwrap_or_else(|| {
        name.split('-')
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect::<String>())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" ")
    });
    let dir = PathBuf::from(name);
    if dir.exists() {
        bail!("{} already exists", dir.display());
    }
    let fill = |s: &str| {
        s.replace("{{name}}", name)
            .replace("{{namespace}}", &namespace)
            .replace("{{NAMESPACE}}", &namespace.to_uppercase())
            .replace("{{title}}", &title)
    };
    for (path, body) in files.iter() {
        let path = dir.join(fill(path));
        std::fs::create_dir_all(path.parent().unwrap_or(&dir))?;
        std::fs::write(&path, fill(body))?;
    }
    // The manifest has to be valid before anything else works.
    let manifest = std::fs::read_to_string(dir.join("plugin.json"))?;
    if let Err(errors) = loom_plugin::manifest::parse(&manifest) {
        bail!("the new plugin.json is invalid: {}", errors.join("; "));
    }
    println!("Created {}/ from the {template} template.", dir.display());
    println!("Next: cd {name} && loom plugin types --site <site> && loom plugin test");
    Ok(())
}

async fn registry(site: &Site) -> anyhow::Result<(sqlx::PgPool, Arc<DocTypeRegistry>)> {
    let url = crate::site_config::resolve_db_url(site.db_url.clone(), site.site.as_deref());
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await?;
    loom_core::db::migrate::migrate_system_tables(&pool).await?;
    // Drafting a changeset needs its table, which `serve` would create.
    loom_core::db::migrate::migrate_doctype(&pool, &changeset::changeset_meta()).await?;
    let registry = DocTypeRegistry::new();
    registry.register(Meta::doctype_meta()).await;
    registry.register(changeset::changeset_meta()).await;
    registry.load_from_database(&pool).await?;
    Ok((pool, Arc::new(registry)))
}

/// `doctypes/*.json` by path ("doctypes/x.json"), as text.
fn own_doctype_files(dir: &Path) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir.join("doctypes"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") {
            if let (Some(name), Ok(text)) = (path.file_name(), std::fs::read_to_string(&path)) {
                out.insert(format!("doctypes/{}", name.to_string_lossy()), text);
            }
        }
    }
    out
}

/// The plugin's own DocTypes, from `doctypes/*.json`.
fn own_doctypes(dir: &Path) -> anyhow::Result<Vec<Meta>> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir.join("doctypes")) else {
        return Ok(out);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") {
            let text = std::fs::read_to_string(&path)?;
            out.push(serde_json::from_str(&text).with_context(|| format!("{}", path.display()))?);
        }
    }
    Ok(out)
}

async fn types(dir: &Path, site: &Site) -> anyhow::Result<()> {
    let (_, registry) = registry(site).await?;
    let mut metas = Vec::new();
    for name in registry.all_doctypes().await {
        if let Ok(meta) = registry.get_meta(&name).await {
            metas.push(meta);
        }
    }
    let own = own_doctypes(dir)?;
    metas.retain(|m| !own.iter().any(|o| o.name == m.name));
    metas.extend(own);
    let manifest = std::fs::read_to_string(dir.join("plugin.json")).unwrap_or_default();
    let files: std::collections::BTreeMap<String, String> = own_doctype_files(dir);
    let settings = sdk::settings_meta(&manifest, |p| files.get(p).map(String::as_str));
    std::fs::write(
        dir.join("loom-site.d.ts"),
        sdk::site_dts(&metas, settings.as_ref()),
    )?;

    // For editors: the same types the builder checks against.
    let packages = packages_dir()?;
    let tsconfig = dir.join("tsconfig.json");
    if !tsconfig.exists() {
        let config = serde_json::json!({
            "compilerOptions": {
                "strict": true, "noEmit": true, "target": "es2022", "module": "esnext",
                "moduleResolution": "bundler", "lib": ["es2022"], "types": [],
                "paths": {
                    "@loom/plugin-sdk": [packages.join("plugin-sdk/index.d.ts")],
                    "@loom/plugin-test": [packages.join("plugin-test/index.d.ts")],
                },
            },
            "include": ["src", "tests", "loom-site.d.ts"],
        });
        std::fs::write(&tsconfig, serde_json::to_string_pretty(&config)? + "\n")?;
    }
    println!("Wrote loom-site.d.ts ({} DocTypes).", metas.len());
    Ok(())
}

/// `packages/` of this Loom checkout: `LOOM_PACKAGES_DIR`, or found by
/// walking up from the current directory and from the binary.
fn packages_dir() -> anyhow::Result<PathBuf> {
    if let Ok(dir) = std::env::var("LOOM_PACKAGES_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let starts = [std::env::current_dir().ok(), std::env::current_exe().ok()];
    for start in starts.into_iter().flatten() {
        let mut dir = start.as_path();
        loop {
            let candidate = dir.join("packages/plugin-builder/build.mjs");
            if candidate.exists() {
                return Ok(dir.join("packages"));
            }
            match dir.parent() {
                Some(parent) => dir = parent,
                None => break,
            }
        }
    }
    bail!("can't find Loom's packages/ (with plugin-builder); set LOOM_PACKAGES_DIR")
}

fn build(dir: &Path, deps: Option<&Path>) -> anyhow::Result<()> {
    let packages = packages_dir()?;
    let builder = packages.join("plugin-builder");
    if !builder.join("node_modules/esbuild").exists() {
        bail!(
            "the plugin builder's dependencies aren't installed: run `npm ci` in {}",
            builder.display()
        );
    }
    let mut cmd = std::process::Command::new("node");
    cmd.arg(builder.join("build.mjs")).arg(dir);
    if let Some(deps) = deps {
        cmd.arg("--deps").arg(deps);
    }
    let status = cmd
        .status()
        .context("running node (is Node.js installed?)")?;
    if !status.success() {
        bail!("the build failed");
    }
    for warning in upgrade_warnings(dir) {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

/// The newest package in `dir` of the plugin `new` is, at an older
/// version: what a site would be upgrading from.
fn previous_package(dir: &Path, new: &package::Package) -> Option<(PathBuf, package::Package)> {
    let (name, version) = (new.manifest.name(), &new.manifest.version);
    let prefix = format!("{name}-");
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let file = p.file_name().and_then(|f| f.to_str()).unwrap_or_default();
            file.starts_with(&prefix) && file.ends_with(".loomplugin")
        })
        .filter_map(|p| {
            let pkg = package::read(&std::fs::read(&p).ok()?).ok()?;
            (pkg.manifest.name() == name && pkg.manifest.version < *version).then_some((p, pkg))
        })
        .max_by(|a, b| a.1.manifest.version.cmp(&b.1.manifest.version))
}

/// DocType changes since the last package that a site with data would need
/// a migration for (the build can't know which sites have data).
fn upgrade_warnings(dir: &Path) -> Vec<String> {
    let Ok(files) = package_files(dir) else {
        return Vec::new();
    };
    let Ok(new) = package::read(&package::write(&files)) else {
        return Vec::new();
    };
    match previous_package(dir, &new) {
        Some((_, old)) => loom_plugin::upgrade::build_warnings(&old, &new),
        None => Vec::new(),
    }
}

/// Everything that goes into a package, by path.
fn package_files(dir: &Path) -> anyhow::Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut add = |path: &Path| -> anyhow::Result<()> {
        let rel = path.strip_prefix(dir)?.to_string_lossy().replace('\\', "/");
        files.insert(rel, std::fs::read(path)?);
        Ok(())
    };
    for file in [
        "plugin.json",
        "README.md",
        "dist/server.js",
        "dist/tests.js",
    ] {
        let path = dir.join(file);
        if path.exists() {
            add(&path)?;
        }
    }
    for sub in [
        "src",
        "tests",
        "doctypes",
        "migrations",
        "assets",
        "dist/migrations",
        "dist/ui",
    ] {
        let mut stack = vec![dir.join(sub)];
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    add(&path)?;
                }
            }
        }
    }
    Ok(files)
}

fn pack(dir: &Path, deps: Option<&Path>, sign: Option<&Path>) -> anyhow::Result<PathBuf> {
    build(dir, deps)?;
    let files = package_files(dir)?;
    let bytes = match sign {
        None => package::write(&files),
        Some(key) => {
            let private = std::fs::read_to_string(key)
                .map_err(|e| anyhow::anyhow!("reading {}: {e}", key.display()))?;
            package::write_signed(&files, &private).map_err(|e| anyhow::anyhow!(e))?
        }
    };
    let pkg = package::read(&bytes)
        .map_err(|e| anyhow::anyhow!("the package is invalid:\n  {}", e.join("\n  ")))?;
    let out = dir.join(format!(
        "{}-{}.loomplugin",
        pkg.manifest.name(),
        pkg.manifest.version
    ));
    std::fs::write(&out, &bytes)?;
    println!(
        "Wrote {} ({} KB, sha256 {})",
        out.display(),
        bytes.len().div_ceil(1024),
        pkg.sha256
    );
    if let loom_plugin::signature::Signature::Valid { key } = &pkg.signature {
        println!("Signed with {}", loom_plugin::signature::fingerprint(key));
    }
    Ok(out)
}

fn keygen(out: &Path, name: &str) -> anyhow::Result<()> {
    if out.exists() {
        anyhow::bail!("{} exists; choose another --out", out.display());
    }
    let (private, public) = loom_plugin::signature::generate();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(out)?, format!("{private}\n").as_bytes())?;
    println!(
        "Wrote the private key to {} (keep it secret).",
        out.display()
    );
    println!("Sign with: loom plugin pack --sign {}", out.display());
    println!("Sites trust it with this in site_config.json:");
    println!(
        "  \"plugin_publishers\": [{}]",
        serde_json::json!({ "name": name, "key": public })
    );
    println!(
        "Fingerprint: {}",
        loom_plugin::signature::fingerprint(&public)
    );
    Ok(())
}

async fn test(dir: &Path, deps: Option<&Path>, json: bool, site: &Site) -> anyhow::Result<()> {
    build(dir, deps)?;
    let bytes = package::write(&package_files(dir)?);
    let pkg = package::read(&bytes)
        .map_err(|e| anyhow::anyhow!("the plugin is invalid:\n  {}", e.join("\n  ")))?;
    let (pool, registry) = registry(site).await?;
    let mut site_doctypes = Vec::new();
    for name in registry.all_doctypes().await {
        if let Ok(meta) = registry.get_meta(&name).await {
            site_doctypes.push(meta);
        }
    }
    let mut conn = pool.acquire().await?;
    let installed = loom_plugin::changeset_ops::installed_packages(&mut conn).await?;
    drop(conn);
    let Some(suite) = loom_plugin::changeset_ops::test_suite(&pkg, &installed, &site_doctypes)
    else {
        bail!("there are no tests: add tests/*.test.ts");
    };
    let report = loom_plugin::harness::run(&pool, suite)
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        if let Some(e) = &report.error {
            println!("✗ {e}");
        }
        for t in &report.tests {
            match (t.passed, &t.message) {
                (true, _) => println!("✓ {} ({} ms)", t.name, t.duration_ms),
                (false, m) => println!("✗ {}\n    {}", t.name, m.as_deref().unwrap_or("failed")),
            }
        }
        let passed = report.tests.iter().filter(|t| t.passed).count();
        println!("\n{passed} of {} passed", report.tests.len());
        if !report.not_covered.is_empty() {
            println!("No test ran: {}", report.not_covered.join(", "));
        }
    }
    if !report.passed() {
        std::process::exit(1);
    }
    Ok(())
}

/// The newest modification time under the plugin's sources.
fn last_change(dir: &Path) -> std::time::SystemTime {
    let mut newest = std::time::SystemTime::UNIX_EPOCH;
    let mut stack = vec![
        dir.join("src"),
        dir.join("tests"),
        dir.join("doctypes"),
        dir.join("plugin.json"),
    ];
    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                stack.extend(entries.flatten().map(|e| e.path()));
            }
        } else if let Ok(modified) = meta.modified() {
            newest = newest.max(modified);
        }
    }
    newest
}

async fn dev(dir: &Path, deps: Option<&Path>, url: &str, token: &str) -> anyhow::Result<()> {
    let client = reqwest::Client::new();
    let url = url.trim_end_matches('/');
    let auth = format!("token {token}");
    let mut seen = std::time::SystemTime::UNIX_EPOCH;
    let mut name: Option<String> = None;
    let mut after: i64 = 0;
    println!("Watching {} (Ctrl-C to stop)", dir.display());
    loop {
        let changed = last_change(dir);
        if changed > seen {
            seen = changed;
            match build(dir, deps).and_then(|()| Ok(package::write(&package_files(dir)?))) {
                Err(e) => println!("✗ {e}"),
                Ok(bytes) => {
                    let res = client
                        .post(format!("{url}/api/plugins/dev/load"))
                        .header("authorization", &auth)
                        .body(bytes)
                        .send()
                        .await?;
                    let ok = res.status().is_success();
                    let body: serde_json::Value =
                        serde_json::from_slice(&res.bytes().await?).unwrap_or_default();
                    if ok {
                        name = body["name"].as_str().map(String::from);
                        let regs: Vec<String> = body["registrations"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|r| {
                                format!(
                                    "{} {}",
                                    r["kind"].as_str().unwrap_or(""),
                                    r["key"].as_str().unwrap_or("")
                                )
                            })
                            .collect();
                        println!(
                            "✓ loaded {}: {}",
                            name.as_deref().unwrap_or("?"),
                            regs.join(", ")
                        );
                        if let Some(waiting) =
                            body["waiting_for"].as_array().filter(|w| !w.is_empty())
                        {
                            println!("  waiting for {waiting:?}");
                        }
                    } else {
                        println!(
                            "✗ {}",
                            body["error"]
                                .as_str()
                                .unwrap_or("the server refused the build")
                        );
                        for e in body["errors"].as_array().into_iter().flatten() {
                            println!("    {}", e.as_str().unwrap_or_default());
                        }
                    }
                }
            }
        }
        if let Some(n) = &name {
            let res = client
                .get(format!("{url}/api/plugins/{n}/log?after={after}"))
                .header("authorization", &auth)
                .send()
                .await;
            if let Ok(res) = res {
                let body: serde_json::Value =
                    serde_json::from_slice(&res.bytes().await.unwrap_or_default())
                        .unwrap_or_default();
                for line in body["data"].as_array().into_iter().flatten() {
                    after = after.max(line["id"].as_i64().unwrap_or(after));
                    println!(
                        "[{}] {} {}",
                        line["level"].as_str().unwrap_or(""),
                        line["message"].as_str().unwrap_or(""),
                        line["fields"]
                    );
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

async fn install(file: &Path, site: &Site) -> anyhow::Result<()> {
    let bytes = std::fs::read(file)?;
    let pkg = package::read(&bytes)
        .map_err(|e| anyhow::anyhow!("the package is invalid:\n  {}", e.join("\n  ")))?;
    let (pool, registry) = registry(site).await?;
    loom_plugin::register_changeset_ops();
    crate::site_config::trust_publishers(site.site.as_deref());
    let sha = package::store(&pool, &bytes).await?;
    let m = &pkg.manifest;
    let installed: Option<String> =
        sqlx::query_scalar("SELECT version FROM \"__plugin\" WHERE name = $1")
            .bind(m.name())
            .fetch_optional(&pool)
            .await?;
    let approve: Vec<String> = m.permissions.iter().map(|p| p.to_string()).collect();
    let (title, op) = match &installed {
        Some(from) => (
            format!("Upgrade {} from {from} to {}", m.manifest.title, m.version),
            ChangesetOp::UpgradePlugin {
                plugin: m.name().into(),
                package: sha,
                approve_permissions: approve,
            },
        ),
        None => (
            format!("Install {} {}", m.manifest.title, m.version),
            ChangesetOp::InstallPlugin {
                package: sha,
                approve_permissions: approve,
            },
        ),
    };
    let ctx = loom_core::RequestContext::system(pool.clone(), registry);
    let mut conn = pool.acquire().await?;
    let cs = changeset::create(&mut conn, &ctx, &title, None).await?;
    let (cs, preview) = changeset::set_operations(&mut conn, &ctx, &cs.name, vec![op]).await?;
    println!("{}\n", preview.diff.trim_end());
    println!(
        "Drafted changeset {}: review and approve it in the desk (/app/changeset/{}).",
        cs.name, cs.name
    );
    Ok(())
}

async fn secret(plugin: &str, name: &str, site: &Site) -> anyhow::Result<()> {
    let key = crate::site_config::encryption_key(site.site.as_deref(), false)
        .context("this site has no encryption_key yet: start `loom serve` once (it creates one), or set LOOM_ENCRYPTION_KEY")?;
    let mut value = String::new();
    std::io::stdin().read_to_string(&mut value)?;
    let value = value.strip_suffix('\n').unwrap_or(&value);
    if value.is_empty() {
        bail!("no value on stdin");
    }
    let url = crate::site_config::resolve_db_url(site.db_url.clone(), site.site.as_deref());
    let pool = sqlx::PgPool::connect(&url).await?;
    loom_plugin::secrets::set(&pool, &key, plugin, name, value).await?;
    println!("Set {plugin}'s secret {name}.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::TEMPLATES;

    /// Building after a DocType change warns when a site with data would
    /// need a migration, comparing with the last package in the folder.
    #[test]
    fn a_build_warns_of_upgrades_that_need_a_migration() {
        use std::collections::BTreeMap;
        let dir = std::env::temp_dir().join(format!("loom-upgrade-warn-{}", std::process::id()));
        let write = |version: &str, fields: serde_json::Value| {
            std::fs::create_dir_all(dir.join("dist")).unwrap();
            std::fs::create_dir_all(dir.join("doctypes")).unwrap();
            let manifest = serde_json::json!({ "name": "warn", "version": version, "title": "Warn", "loom_api": "^1", "namespace": "warn" });
            let doctype = serde_json::json!({ "name": "WARN Item", "module": "Warn", "naming_rule": "hash", "fields": fields });
            std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
            std::fs::write(dir.join("dist/server.js"), "export default { setup() {} };").unwrap();
            std::fs::write(dir.join("doctypes/warn_item.json"), doctype.to_string()).unwrap();
        };
        write(
            "1.0.0",
            serde_json::json!([{ "fieldname": "a", "fieldtype": "Data" }, { "fieldname": "b", "fieldtype": "Data" }]),
        );
        // Nothing to compare with yet.
        assert!(super::upgrade_warnings(&dir).is_empty());
        let files: BTreeMap<String, Vec<u8>> = super::package_files(&dir).unwrap();
        std::fs::write(
            dir.join("warn-1.0.0.loomplugin"),
            loom_plugin::package::write(&files),
        )
        .unwrap();
        // 1.1.0 renames b.
        write(
            "1.1.0",
            serde_json::json!([{ "fieldname": "a", "fieldtype": "Data" }, { "fieldname": "c", "fieldtype": "Data" }]),
        );
        let warnings = super::upgrade_warnings(&dir);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("WARN Item.b looks renamed to c"),
            "{}",
            warnings[0]
        );
        assert!(
            warnings[0].ends_with("(from 1.0.0: a site with data in it needs migrations/1.1.0.ts)")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every file in packages/templates/<template> is in the binary.
    #[test]
    fn the_templates_are_embedded_whole() {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/templates");
        for (template, files) in TEMPLATES {
            let dir = root.join(template);
            let mut on_disk = Vec::new();
            let mut stack = vec![dir.clone()];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).unwrap().flatten() {
                    if e.path().is_dir() {
                        stack.push(e.path());
                    } else {
                        let rel = e
                            .path()
                            .strip_prefix(&dir)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/");
                        on_disk.push(rel);
                    }
                }
            }
            on_disk.sort();
            let mut embedded: Vec<String> = files.iter().map(|(p, _)| p.to_string()).collect();
            embedded.sort();
            assert_eq!(embedded, on_disk, "template {template}");
        }
    }
}
