//! Building a session's plugin on the server: the workspace is written to
//! a temporary folder and the plugin builder (`packages/plugin-builder`)
//! runs on it in the build sandbox: no network, CPU and file-size limits,
//! a wall clock. The builder itself never runs `npm install` and refuses
//! Node built-ins and unlisted packages.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use super::StudioError;

/// How builds are isolated (`plugin_build.sandbox` in `site_config.json`).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase", tag = "sandbox")]
pub enum BuildSandbox {
    /// `unshare -rn` (a user namespace with no network) under `prlimit`.
    #[default]
    Namespace,
    /// `docker run --network none` with CPU and memory caps.
    Docker {
        #[serde(default = "default_image")]
        image: String,
    },
    /// No isolation: only for a developer's own machine.
    None,
}

fn default_image() -> String {
    "node:22-bookworm-slim".into()
}

pub const WALL: Duration = Duration::from_secs(120);
const CPU_SECONDS: u32 = 60;
const MAX_OUTPUT_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct BuildOutput {
    pub ok: bool,
    /// `{ file, line, col, code, message }`, as the builder reports them.
    pub errors: Vec<Value>,
    /// Sources and build output, path → bytes (a package's files), when ok.
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Where Loom's packages are: `LOOM_PACKAGES_DIR`, or a `packages/` with
/// the builder above the working directory or the binary.
pub fn packages_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("LOOM_PACKAGES_DIR") {
        return Some(PathBuf::from(dir));
    }
    let starts = [std::env::current_dir().ok(), std::env::current_exe().ok()];
    for start in starts.into_iter().flatten() {
        let mut dir = start.as_path();
        loop {
            if dir.join("packages/plugin-builder/build.mjs").exists() {
                return Some(dir.join("packages"));
            }
            match dir.parent() {
                Some(parent) => dir = parent,
                None => break,
            }
        }
    }
    None
}

/// Whether the namespace sandbox works on this host (user namespaces can be
/// turned off).
pub fn namespace_available() -> bool {
    std::process::Command::new("unshare")
        .args(["-rn", "true"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// `node` with the arguments `args(packages, dir)` gives, run in the build
/// sandbox (with the packages folder and `dir` mapped in for Docker).
pub fn node_in_sandbox(
    sandbox: &BuildSandbox,
    packages: &Path,
    dir: &Path,
    args: impl Fn(&Path, &Path) -> Vec<std::ffi::OsString>,
) -> Result<tokio::process::Command, StudioError> {
    let mut cmd = match sandbox {
        BuildSandbox::Namespace => {
            if !namespace_available() {
                return Err(StudioError::Refused(
                    "this server can't isolate builds (user namespaces are off): set plugin_build.sandbox to \"docker\" in site_config.json".into(),
                ));
            }
            let mut c = tokio::process::Command::new("prlimit");
            c.arg(format!("--cpu={CPU_SECONDS}"))
                .arg(format!("--fsize={MAX_OUTPUT_BYTES}"))
                .arg("--nofile=1024")
                .args(["--", "unshare", "-rn", "node"])
                .args(args(packages, dir));
            c
        }
        BuildSandbox::Docker { image } => {
            let mut c = tokio::process::Command::new("docker");
            c.args([
                "run",
                "--rm",
                "--network",
                "none",
                "--cpus",
                "1",
                "--memory",
                "1g",
                "--pids-limit",
                "256",
            ])
            .arg("-v")
            .arg(format!("{}:/plugin", dir.display()))
            .arg("-v")
            .arg(format!("{}:/packages:ro", packages.display()))
            .arg(image)
            .arg("node")
            .args(args(Path::new("/packages"), Path::new("/plugin")));
            c
        }
        BuildSandbox::None => {
            let mut c = tokio::process::Command::new("node");
            c.args(args(packages, dir));
            c
        }
    };
    cmd.kill_on_drop(true);
    Ok(cmd)
}

fn command(
    sandbox: &BuildSandbox,
    packages: &Path,
    dir: &Path,
) -> Result<tokio::process::Command, StudioError> {
    node_in_sandbox(sandbox, packages, dir, |packages, dir| {
        vec![
            packages.join("plugin-builder/build.mjs").into_os_string(),
            dir.as_os_str().to_owned(),
            "--json".into(),
        ]
    })
}

fn read_tree(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let path = e.path();
        if path.is_dir() {
            read_tree(root, &path, out)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.insert(
                rel.to_string_lossy().replace('\\', "/"),
                std::fs::read(&path)?,
            );
        }
    }
    Ok(())
}

/// Build `files` (path → content) in `sandbox`, with `extra` beside them
/// for the builder but not in the package (the site's types).
pub async fn build(
    sandbox: &BuildSandbox,
    files: &BTreeMap<String, String>,
    extra: &BTreeMap<String, String>,
) -> Result<BuildOutput, StudioError> {
    let packages = packages_dir().ok_or_else(|| {
        StudioError::Internal(
            "can't find Loom's packages/ (the plugin builder); set LOOM_PACKAGES_DIR".into(),
        )
    })?;
    if !packages
        .join("plugin-builder/node_modules/esbuild")
        .exists()
    {
        return Err(StudioError::Internal(format!(
            "the plugin builder's dependencies aren't installed: run npm ci in {}",
            packages.join("plugin-builder").display()
        )));
    }
    let dir = std::env::temp_dir().join(format!(
        "loom-studio-build-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let result = async {
        for (path, content) in files.iter().chain(extra) {
            let target = dir.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| StudioError::Internal(e.to_string()))?;
            }
            std::fs::write(&target, content).map_err(|e| StudioError::Internal(e.to_string()))?;
        }
        if !files.contains_key("plugin.json") {
            return Ok(BuildOutput {
                ok: false,
                errors: vec![json!({ "file": "plugin.json", "code": "MISSING", "message": "plugin.json is missing" })],
                files: BTreeMap::new(),
            });
        }
        let mut cmd = command(sandbox, &packages, &dir)?;
        let run = tokio::time::timeout(WALL, cmd.output()).await;
        let out = match run {
            Err(_) => {
                return Ok(BuildOutput {
                    ok: false,
                    errors: vec![json!({ "code": "TIMEOUT", "message": format!("the build took longer than {} s", WALL.as_secs()) })],
                    files: BTreeMap::new(),
                })
            }
            Ok(Err(e)) => return Err(StudioError::Internal(format!("can't run the builder: {e}"))),
            Ok(Ok(out)) => out,
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        let report: Value = stdout
            .lines()
            .rev()
            .find_map(|l| serde_json::from_str(l).ok())
            .unwrap_or_else(|| {
                let stderr = String::from_utf8_lossy(&out.stderr);
                json!({ "ok": false, "errors": [{ "code": "BUILDER", "message": format!("the builder stopped: {}", stderr.trim()) }] })
            });
        let ok = report["ok"].as_bool().unwrap_or(false);
        let errors = report["errors"].as_array().cloned().unwrap_or_default();
        let mut built = BTreeMap::new();
        if ok {
            for (path, content) in files {
                built.insert(path.clone(), content.clone().into_bytes());
            }
            read_tree(&dir, &dir.join("dist"), &mut built).map_err(|e| StudioError::Internal(e.to_string()))?;
        }
        Ok(BuildOutput { ok, errors, files: built })
    }
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    result
}
