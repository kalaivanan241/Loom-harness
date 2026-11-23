use clap::Args;
use std::path::{Path, PathBuf};

#[derive(Debug, Args)]
pub struct GetAppArgs {
    /// Git URL, tarball URL (.tar.gz), zip URL (.zip), or local archive path
    pub source: String,

    /// Override the app directory name (default: derived from source)
    #[arg(long)]
    pub app_name: Option<String>,
}

pub async fn run(args: GetAppArgs) -> anyhow::Result<()> {
    let source = &args.source;

    // Determine source type and extract app name
    let app_name = args
        .app_name
        .clone()
        .unwrap_or_else(|| derive_app_name(source));
    let target = Path::new("apps").join(&app_name);

    if target.exists() {
        anyhow::bail!("Directory '{}' already exists", target.display());
    }

    std::fs::create_dir_all("apps")?;

    if is_archive(source) {
        if is_url(source) {
            // Download and extract archive
            download_and_extract(source, &target).await?;
        } else {
            // Local archive file
            extract_local(Path::new(source), &target)?;
        }
    } else {
        // Treat as git URL
        git_clone(source, &target)?;
    }

    // Verify loom_app.toml
    let app_toml = find_app_toml(&target);
    match app_toml {
        Some(toml_path) => {
            // If loom_app.toml is nested (e.g. archive extracted with a root dir),
            // move contents up
            let toml_parent = toml_path.parent().unwrap();
            if toml_parent != target {
                let temp = target.with_extension("_tmp");
                std::fs::rename(toml_parent, &temp)?;
                // Remove the original target (now has leftover dirs)
                let _ = std::fs::remove_dir_all(&target);
                std::fs::rename(&temp, &target)?;
            }
            tracing::info!("App '{}' installed into apps/{}", app_name, app_name);
        }
        None => {
            tracing::warn!(
                "Warning: loom_app.toml not found in '{}'. This may not be a valid Loom app.",
                target.display()
            );
        }
    }

    Ok(())
}

fn derive_app_name(source: &str) -> String {
    let s = source.trim_end_matches('/');
    let last = s.rsplit('/').next().unwrap_or(s);
    last.trim_end_matches(".git")
        .trim_end_matches(".tar.gz")
        .trim_end_matches(".tgz")
        .trim_end_matches(".zip")
        .to_string()
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

fn is_archive(s: &str) -> bool {
    let lower = s.to_lowercase();
    lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".zip")
        || (is_url(s) && (lower.contains("/archive/") || lower.contains("/releases/")))
}

fn git_clone(url: &str, target: &Path) -> anyhow::Result<()> {
    tracing::info!("Cloning {} into {}", url, target.display());
    let status = std::process::Command::new("git")
        .args(["clone", "--depth", "1", url, &target.to_string_lossy()])
        .status()?;
    if !status.success() {
        anyhow::bail!("git clone failed");
    }
    Ok(())
}

async fn download_and_extract(url: &str, target: &Path) -> anyhow::Result<()> {
    tracing::info!("Downloading {}...", url);

    let response = reqwest::get(url).await?;
    if !response.status().is_success() {
        anyhow::bail!("Download failed: HTTP {}", response.status());
    }

    let bytes = response.bytes().await?;
    let tmp = tempfile::NamedTempFile::new()?;
    std::fs::write(tmp.path(), &bytes)?;

    let lower = url.to_lowercase();
    if lower.ends_with(".zip") {
        extract_zip(tmp.path(), target)?;
    } else {
        extract_tar_gz(tmp.path(), target)?;
    }

    Ok(())
}

fn extract_local(path: &Path, target: &Path) -> anyhow::Result<()> {
    tracing::info!("Extracting {}...", path.display());
    let lower = path.to_string_lossy().to_lowercase();
    if lower.ends_with(".zip") {
        extract_zip(path, target)?;
    } else {
        extract_tar_gz(path, target)?;
    }
    Ok(())
}

fn extract_tar_gz(archive_path: &Path, target: &Path) -> anyhow::Result<()> {
    let file = std::fs::File::open(archive_path)?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);

    std::fs::create_dir_all(target)?;
    archive.unpack(target)?;

    Ok(())
}

/// Extract a downloaded archive, trusting nothing in it: every name must
/// stay inside `target`, symbolic links are refused, and files get default
/// permissions (no set-user-ID or other bits from the archive).
fn extract_zip(archive_path: &Path, target: &Path) -> anyhow::Result<()> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;

    std::fs::create_dir_all(target)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let raw = entry.name()?.to_string();
        let Some(name) = entry.enclosed_name() else {
            anyhow::bail!("the archive has an entry outside its folder: {raw}");
        };
        if entry.is_symlink() {
            anyhow::bail!("the archive has a symbolic link: {raw}");
        }
        let path = target.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&path)?;
        std::io::copy(&mut entry, &mut out)?;
    }

    Ok(())
}

/// Find loom_app.toml — might be at the root or one level deep
/// (archives often have a single top-level directory)
fn find_app_toml(dir: &Path) -> Option<PathBuf> {
    // Check root
    let root = dir.join("loom_app.toml");
    if root.exists() {
        return Some(root);
    }

    // Check one level deep
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let nested = path.join("loom_app.toml");
                if nested.exists() {
                    return Some(nested);
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::extract_zip;

    /// A zip with `entries`: (name, contents, a symlink?).
    fn zip(path: &std::path::Path, entries: &[(&str, &str, bool)]) {
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, body, link) in entries {
            if *link {
                w.add_symlink(*name, *body, opts).unwrap();
            } else {
                w.start_file(*name, opts.unix_permissions(0o4755)).unwrap();
                w.write_all(body.as_bytes()).unwrap();
            }
        }
        w.finish().unwrap();
    }

    #[test]
    fn a_downloaded_zip_cannot_reach_outside_its_folder() {
        let dir = std::env::temp_dir().join(format!("loom-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (archive, target) = (dir.join("app.zip"), dir.join("out"));

        zip(
            &archive,
            &[
                ("app/loom_app.toml", "name = 'x'", false),
                ("app/hooks/a.rhai", "1", false),
            ],
        );
        extract_zip(&archive, &target).unwrap();
        assert_eq!(
            std::fs::read_to_string(target.join("app/loom_app.toml")).unwrap(),
            "name = 'x'"
        );
        // No set-user-ID or other bits from the archive.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(target.join("app/hooks/a.rhai"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o7000, 0, "{mode:o}");
        }

        zip(&archive, &[("../escaped.txt", "x", false)]);
        let err = extract_zip(&archive, &dir.join("out2")).unwrap_err();
        assert!(err.to_string().contains("outside its folder"), "{err}");
        assert!(!dir.join("escaped.txt").exists());

        zip(&archive, &[("app/link", "/etc", true)]);
        let err = extract_zip(&archive, &dir.join("out3")).unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
