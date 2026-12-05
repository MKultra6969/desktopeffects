//! GitHub Releases update check and verified self-updater.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use semver::Version;
use serde::Deserialize;
use thiserror::Error;

/// Repository whose latest public release is checked.
pub const GITHUB_REPOSITORY: &str = "MKUltra6969/desktopeffects";
const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/MKUltra6969/desktopeffects/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/MKUltra6969/desktopeffects/releases/latest";
/// Maximum allowed release archive size (128 MiB).
const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum allowed checksum text file size (64 KiB).
const MAX_CHECKSUM_BYTES: u64 = 64 * 1024;

/// Current compiled version from Cargo.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Downloadable release archive or binary matched to the current platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

/// Result of the latest-release check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub tag: String,
    pub url: String,
    pub update_available: bool,
    pub asset: Option<ReleaseAsset>,
    pub sha256_url: Option<String>,
}

impl UpdateInfo {
    /// Download/install page for this release.
    pub fn release_url(&self) -> &str {
        &self.url
    }

    /// True when this release has a matching asset for this platform and the binary can be updated.
    pub fn can_auto_install(&self) -> bool {
        self.update_available && self.asset.is_some() && can_self_update().is_ok()
    }
}

/// Stages reported while downloading and installing an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStage {
    Downloading,
    Installing,
}

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("update request failed: {0}")]
    Request(String),
    #[error("the repository has no published releases yet")]
    NoReleases,
    #[error("invalid GitHub response: {0}")]
    Json(#[from] serde_json::Error),
    #[error("GitHub response is missing {0}")]
    MissingField(&'static str),
    #[error("no release package matches this platform ({0})")]
    UnsupportedPlatform(String),
    #[error("automatic update unavailable: {0}")]
    NotWritable(String),
    #[error("rejected non-HTTPS download URL: {0}")]
    InvalidUrl(String),
    #[error("release archive exceeds maximum allowed size ({0} bytes)")]
    DownloadTooLarge(u64),
    #[error("SHA-256 checksum mismatch (expected {expected}, got {actual})")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("could not parse SHA-256 checksum: {0}")]
    InvalidChecksum(String),
    #[error("failed to extract release archive: {0}")]
    ExtractionFailed(String),
    #[error("downloaded binary failed verification: {0}")]
    VerificationFailed(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: Option<String>,
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ReleaseAssetJson>,
}

#[derive(Deserialize)]
struct ReleaseAssetJson {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

fn build_http_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(timeout_secs))
        .timeout_read(Duration::from_secs(timeout_secs))
        .timeout_write(Duration::from_secs(15))
        .build()
}

/// Queries the latest published GitHub release and compares it with this build.
///
/// Network failures are reported to the caller; the daemon treats them as
/// non-fatal and keeps running with the current version.
pub fn check_latest_release() -> Result<UpdateInfo, UpdateError> {
    let agent = build_http_agent(8);
    let body = agent
        .get(LATEST_RELEASE_API)
        .set(
            "User-Agent",
            &format!("desktopeffects/{}", current_version()),
        )
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|err| match err {
            ureq::Error::Status(404, _) => UpdateError::NoReleases,
            other => UpdateError::Request(other.to_string()),
        })?
        .into_string()
        .map_err(|err| UpdateError::Request(err.to_string()))?;

    parse_release_json(&body)
}

fn parse_release_json(body: &str) -> Result<UpdateInfo, UpdateError> {
    parse_release_json_for(body, std::env::consts::OS, std::env::consts::ARCH)
}

fn parse_release_json_for(body: &str, os: &str, arch: &str) -> Result<UpdateInfo, UpdateError> {
    let release: ReleaseJson = serde_json::from_str(body)?;
    if release.draft || release.prerelease {
        return Err(UpdateError::Request(
            "latest release is a draft or prerelease".into(),
        ));
    }
    let tag = release
        .tag_name
        .filter(|tag| !tag.trim().is_empty())
        .ok_or(UpdateError::MissingField("tag_name"))?;
    let url = release
        .html_url
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| RELEASE_PAGE.to_string());
    let latest_version = tag.trim().trim_start_matches(['v', 'V']).to_string();
    let current_version = current_version().to_string();
    let update_available = is_newer(&current_version, &latest_version);
    let (asset, sha256_url) = select_asset_for_target(&release.assets, os, arch);

    Ok(UpdateInfo {
        current_version,
        latest_version,
        tag,
        url,
        update_available,
        asset,
        sha256_url,
    })
}

fn is_https_url(url: &str) -> bool {
    url.starts_with("https://") && !url.chars().any(char::is_whitespace)
}

fn select_asset_for_target(
    assets: &[ReleaseAssetJson],
    os: &str,
    arch: &str,
) -> (Option<ReleaseAsset>, Option<String>) {
    let arch_aliases: &[&str] = match arch {
        "x86_64" => &["x86_64", "amd64", "win64"],
        "aarch64" => &["aarch64", "arm64"],
        _ => &[arch],
    };

    let matches_arch = |lower: &str| arch_aliases.iter().any(|a| lower.contains(a));

    let chosen = match os {
        "linux" => assets.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.contains("linux")
                && matches_arch(&lower)
                && lower.ends_with(".tar.gz")
                && is_https_url(&a.browser_download_url)
        }),
        "windows" => assets
            .iter()
            .find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.contains("windows")
                    && matches_arch(&lower)
                    && lower.ends_with(".zip")
                    && is_https_url(&a.browser_download_url)
            })
            .or_else(|| {
                assets.iter().find(|a| {
                    let lower = a.name.to_ascii_lowercase();
                    lower.contains("windows")
                        && matches_arch(&lower)
                        && lower.ends_with(".exe")
                        && is_https_url(&a.browser_download_url)
                })
            }),
        "macos" => assets
            .iter()
            .find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.contains("macos")
                    && lower.contains("universal")
                    && (lower.ends_with(".zip") || lower.ends_with(".tar.gz"))
                    && is_https_url(&a.browser_download_url)
            })
            .or_else(|| {
                assets.iter().find(|a| {
                    let lower = a.name.to_ascii_lowercase();
                    lower.contains("macos")
                        && matches_arch(&lower)
                        && (lower.ends_with(".zip") || lower.ends_with(".tar.gz"))
                        && is_https_url(&a.browser_download_url)
                })
            }),
        _ => None,
    };

    let Some(asset_json) = chosen else {
        return (None, None);
    };

    let expected_sha_name = format!("{}.sha256", asset_json.name);
    let sha256_url = assets
        .iter()
        .find(|a| {
            a.name.eq_ignore_ascii_case(&expected_sha_name)
                && is_https_url(&a.browser_download_url)
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                (lower == "sha256sums" || lower == "sha256sums.txt")
                    && is_https_url(&a.browser_download_url)
            })
        })
        .map(|a| a.browser_download_url.clone());

    let asset = ReleaseAsset {
        name: asset_json.name.clone(),
        download_url: asset_json.browser_download_url.clone(),
        size: asset_json.size,
    };
    (Some(asset), sha256_url)
}

/// Returns true when `latest` parses as a newer semantic version. Falls back to
/// a plain string comparison for non-semver tags.
fn is_newer(current: &str, latest: &str) -> bool {
    match (Version::parse(current), Version::parse(latest)) {
        (Ok(current), Ok(latest)) => latest > current,
        _ => !latest.trim().is_empty() && latest != current,
    }
}

/// Resolves the current executable path and verifies whether it can be updated in place.
pub fn can_self_update() -> Result<PathBuf, UpdateError> {
    let exe = std::env::current_exe().map_err(|err| {
        UpdateError::NotWritable(format!("could not locate current executable: {err}"))
    })?;
    let resolved = fs::canonicalize(&exe).unwrap_or(exe);
    can_self_update_path(&resolved)
}

/// Detects whether `exe_path` resides inside a macOS `.app` bundle
/// (`<parent>/<Name>.app/Contents/MacOS/<binary>`) and returns `<parent>/<Name>.app`.
pub fn detect_macos_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    let _binary = exe_path.file_name()?;
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    let app_name = app_dir.file_name().and_then(|n| n.to_str())?;
    if app_name.len() > 4 && app_name[app_name.len() - 4..].eq_ignore_ascii_case(".app") {
        Some(app_dir.to_path_buf())
    } else {
        None
    }
}

fn can_self_update_path(exe_path: &Path) -> Result<PathBuf, UpdateError> {
    let display = exe_path.to_string_lossy();
    if display.contains("/AppTranslocation/") || display.starts_with("/Volumes/") {
        return Err(UpdateError::NotWritable(
            "running from read-only disk image or App Translocation; move DesktopEffects.app to /Applications"
                .to_string(),
        ));
    }
    for immutable in ["/nix/store/", "/snap/", "/app/"] {
        if display.starts_with(immutable) {
            return Err(UpdateError::NotWritable(format!(
                "managed installation at {display}"
            )));
        }
    }

    let parent = if let Some(app_dir) = detect_macos_app_bundle(exe_path) {
        app_dir.parent().map(Path::to_path_buf).ok_or_else(|| {
            UpdateError::NotWritable("application bundle has no parent directory".to_string())
        })?
    } else {
        exe_path.parent().map(Path::to_path_buf).ok_or_else(|| {
            UpdateError::NotWritable("executable has no parent directory".to_string())
        })?
    };
    let probe = parent.join(format!(
        ".desktopeffects-update-probe-{}",
        std::process::id()
    ));
    match File::create(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            Ok(exe_path.to_path_buf())
        }
        Err(_) => Err(UpdateError::NotWritable(format!(
            "directory '{}' is read-only (system or package-manager installation)",
            parent.display()
        ))),
    }
}

/// Removes any leftover `.old` backup executable or `.app.old` bundle left behind after a self-update.
pub fn cleanup_stale_update_backup() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let resolved = fs::canonicalize(&exe).unwrap_or(exe);
    cleanup_stale_update_backup_for(&resolved);
}

fn cleanup_stale_update_backup_for(exe_path: &Path) {
    remove_backup_if_exists(&backup_path_for(exe_path));
    if let Some(app_bundle) = detect_macos_app_bundle(exe_path) {
        remove_backup_if_exists(&backup_path_for(&app_bundle));
    }
}

fn remove_backup_if_exists(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

fn backup_path_for(exe_path: &Path) -> PathBuf {
    let mut os_name = exe_path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    os_name.push(".old");
    exe_path.with_file_name(os_name)
}

/// Downloads, verifies, and installs `info` over the running executable.
///
/// On Linux user-local installs (`~/.local/bin/desktopeffects`), companion icons,
/// `.desktop` entries, and an existing GNOME Shell extension are also refreshed.
pub fn download_and_install_update<F>(
    info: &UpdateInfo,
    mut on_stage: F,
) -> Result<PathBuf, UpdateError>
where
    F: FnMut(InstallStage),
{
    let target_exe = can_self_update()?;
    let asset = info.asset.as_ref().ok_or_else(|| {
        UpdateError::UnsupportedPlatform(format!(
            "{}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    })?;
    if !is_https_url(&asset.download_url) {
        return Err(UpdateError::InvalidUrl(asset.download_url.clone()));
    }
    if asset.size > MAX_DOWNLOAD_BYTES {
        return Err(UpdateError::DownloadTooLarge(asset.size));
    }

    let staging = StagingDir::new()?;
    let archive_path = staging.path().join(&asset.name);

    on_stage(InstallStage::Downloading);
    let agent = build_http_agent(45);
    download_to_file(&agent, &asset.download_url, &archive_path, MAX_DOWNLOAD_BYTES)?;

    if let Some(sha_url) = &info.sha256_url {
        if !is_https_url(sha_url) {
            return Err(UpdateError::InvalidUrl(sha_url.clone()));
        }
        let sha_text = download_to_string(&agent, sha_url, MAX_CHECKSUM_BYTES)?;
        let expected = parse_sha256_text(&sha_text, &asset.name)?;
        let actual = sha256_file(&archive_path)?;
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err(UpdateError::ChecksumMismatch { expected, actual });
        }
    }

    on_stage(InstallStage::Installing);
    install_downloaded_asset(&archive_path, &asset.name, staging.path(), &target_exe)?;
    Ok(target_exe)
}

fn download_to_file(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<(), UpdateError> {
    let response = agent
        .get(url)
        .set(
            "User-Agent",
            &format!("desktopeffects/{}", current_version()),
        )
        .call()
        .map_err(|err| UpdateError::Request(err.to_string()))?;

    let mut reader = response.into_reader().take(max_bytes + 1);
    let mut file = File::create(dest)?;
    let mut total = 0u64;
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > max_bytes {
            return Err(UpdateError::DownloadTooLarge(total));
        }
        file.write_all(&buf[..n])?;
    }
    file.flush()?;
    Ok(())
}

fn download_to_string(
    agent: &ureq::Agent,
    url: &str,
    max_bytes: u64,
) -> Result<String, UpdateError> {
    let response = agent
        .get(url)
        .set(
            "User-Agent",
            &format!("desktopeffects/{}", current_version()),
        )
        .call()
        .map_err(|err| UpdateError::Request(err.to_string()))?;

    let mut reader = response.into_reader().take(max_bytes + 1);
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(UpdateError::DownloadTooLarge(buf.len() as u64));
    }
    String::from_utf8(buf).map_err(|err| UpdateError::InvalidChecksum(err.to_string()))
}

fn install_downloaded_asset(
    archive_path: &Path,
    asset_name: &str,
    staging_root: &Path,
    target_exe: &Path,
) -> Result<(), UpdateError> {
    let lower = asset_name.to_ascii_lowercase();
    let extract_dir = staging_root.join("extracted");
    fs::create_dir_all(&extract_dir)?;

    #[cfg(target_os = "macos")]
    {
        if lower.ends_with(".zip") {
            extract_zip(archive_path, &extract_dir)?;
        } else if lower.ends_with(".tar.gz") {
            extract_tar_gz(archive_path, &extract_dir)?;
        } else {
            return Err(UpdateError::UnsupportedPlatform(asset_name.to_string()));
        }

        if let (Some(new_app), Some(target_app)) = (
            locate_macos_app_bundle(&extract_dir)?,
            detect_macos_app_bundle(target_exe),
        ) {
            let new_binary = new_app.join("Contents/MacOS/desktopeffects");
            if !new_binary.is_file() {
                return Err(UpdateError::ExtractionFailed(format!(
                    "macOS app bundle did not contain Contents/MacOS/desktopeffects in {}",
                    new_app.display()
                )));
            }
            set_executable(&new_binary)?;
            verify_binary_runs(&new_binary)?;
            replace_app_bundle_atomic(&new_app, &target_app)?;
            return Ok(());
        }

        let new_binary = select_macos_standalone_binary(&extract_dir)?;
        set_executable(&new_binary)?;
        verify_binary_runs(&new_binary)?;
        replace_executable_atomic(&new_binary, target_exe)?;
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    {
        let (new_binary, bundle_root) = if lower.ends_with(".tar.gz") {
            extract_tar_gz(archive_path, &extract_dir)?;
            let root = locate_bundle_root(&extract_dir)?;
            let bin = select_linux_binary(&root)?;
            (bin, Some(root))
        } else if lower.ends_with(".zip") {
            extract_zip(archive_path, &extract_dir)?;
            let root = locate_bundle_root(&extract_dir)?;
            let bin = select_windows_binary(&root)?;
            (bin, Some(root))
        } else if lower.ends_with(".exe") {
            (archive_path.to_path_buf(), None)
        } else {
            return Err(UpdateError::UnsupportedPlatform(asset_name.to_string()));
        };

        #[cfg(unix)]
        set_executable(&new_binary)?;

        verify_binary_runs(&new_binary)?;
        replace_executable_atomic(&new_binary, target_exe)?;

        #[cfg(target_os = "linux")]
        if let Some(root) = bundle_root {
            let _ = refresh_linux_user_assets(&root, target_exe);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = bundle_root;

        Ok(())
    }
}

fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<(), UpdateError> {
    let output = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .output()
        .map_err(|err| UpdateError::ExtractionFailed(format!("failed to spawn tar: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(UpdateError::ExtractionFailed(if stderr.is_empty() {
            format!("tar exited with {}", output.status)
        } else {
            stderr
        }));
    }
    Ok(())
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<(), UpdateError> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("ditto")
            .arg("-xk")
            .arg(archive)
            .arg(dest)
            .output()
            .map_err(|err| {
                UpdateError::ExtractionFailed(format!("failed to spawn ditto: {err}"))
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(UpdateError::ExtractionFailed(if stderr.is_empty() {
                format!("ditto exited with {}", output.status)
            } else {
                stderr
            }));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let output = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Expand-Archive -LiteralPath $args[0] -DestinationPath $args[1] -Force",
            ])
            .arg(archive)
            .arg(dest)
            .output()
            .map_err(|err| {
                UpdateError::ExtractionFailed(format!("failed to spawn powershell: {err}"))
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(UpdateError::ExtractionFailed(if stderr.is_empty() {
                format!("Expand-Archive exited with {}", output.status)
            } else {
                stderr
            }));
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (archive, dest);
        Err(UpdateError::ExtractionFailed(
            "zip extraction is only supported on Windows and macOS".into(),
        ))
    }
}

fn locate_bundle_root(extract_dir: &Path) -> Result<PathBuf, UpdateError> {
    let mut dirs = Vec::new();
    let mut has_files = false;
    for entry in fs::read_dir(extract_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        } else if path.is_file() {
            has_files = true;
        }
    }
    if !has_files && dirs.len() == 1 {
        Ok(dirs.remove(0))
    } else {
        Ok(extract_dir.to_path_buf())
    }
}

#[cfg(not(target_os = "macos"))]
fn select_linux_binary(bundle_root: &Path) -> Result<PathBuf, UpdateError> {
    let candidates: &[&str] = if cfg!(target_env = "musl") {
        &["desktopeffects-musl", "desktopeffects"]
    } else {
        &["desktopeffects", "desktopeffects-glibc"]
    };
    for name in candidates {
        let path = bundle_root.join(name);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(UpdateError::ExtractionFailed(format!(
        "release archive did not contain a desktopeffects binary in {}",
        bundle_root.display()
    )))
}

#[cfg(not(target_os = "macos"))]
fn select_windows_binary(bundle_root: &Path) -> Result<PathBuf, UpdateError> {
    let path = bundle_root.join("desktopeffects.exe");
    if path.is_file() {
        return Ok(path);
    }
    Err(UpdateError::ExtractionFailed(format!(
        "release archive did not contain desktopeffects.exe in {}",
        bundle_root.display()
    )))
}

#[cfg(any(target_os = "macos", test))]
fn is_app_bundle_dir(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.len() > 4
        && name[name.len() - 4..].eq_ignore_ascii_case(".app")
        && path.join("Contents/MacOS").is_dir()
}

#[cfg(any(target_os = "macos", test))]
fn locate_macos_app_bundle(extract_dir: &Path) -> Result<Option<PathBuf>, UpdateError> {
    for entry in fs::read_dir(extract_dir)? {
        let path = entry?.path();
        if is_app_bundle_dir(&path) {
            return Ok(Some(path));
        }
    }
    let root = locate_bundle_root(extract_dir)?;
    if root != extract_dir {
        if is_app_bundle_dir(&root) {
            return Ok(Some(root));
        }
        for entry in fs::read_dir(&root)? {
            let path = entry?.path();
            if is_app_bundle_dir(&path) {
                return Ok(Some(path));
            }
        }
    }
    Ok(None)
}

#[cfg(any(target_os = "macos", test))]
fn select_macos_standalone_binary(extract_dir: &Path) -> Result<PathBuf, UpdateError> {
    let root = locate_bundle_root(extract_dir)?;
    let direct = root.join("desktopeffects");
    if direct.is_file() {
        return Ok(direct);
    }
    if let Some(app_dir) = locate_macos_app_bundle(extract_dir)? {
        let bundled = app_dir.join("Contents/MacOS/desktopeffects");
        if bundled.is_file() {
            return Ok(bundled);
        }
    }
    Err(UpdateError::ExtractionFailed(format!(
        "release archive did not contain a desktopeffects binary in {}",
        extract_dir.display()
    )))
}

#[cfg(any(target_os = "macos", test))]
fn replace_app_bundle_atomic(new_app: &Path, target_app: &Path) -> Result<(), UpdateError> {
    let parent = target_app.parent().ok_or_else(|| {
        UpdateError::NotWritable("target app bundle has no parent directory".into())
    })?;
    let staged_app = parent.join(format!(
        ".desktopeffects.app.update.{}.tmp",
        std::process::id()
    ));
    remove_backup_if_exists(&staged_app);

    if fs::rename(new_app, &staged_app).is_err() {
        copy_bundle_dir(new_app, &staged_app)?;
    }

    let backup = backup_path_for(target_app);
    remove_backup_if_exists(&backup);

    if let Err(err) = fs::rename(target_app, &backup) {
        let _ = fs::remove_dir_all(&staged_app);
        return Err(UpdateError::Io(err));
    }
    if let Err(err) = fs::rename(&staged_app, target_app) {
        let _ = fs::rename(&backup, target_app);
        let _ = fs::remove_dir_all(&staged_app);
        return Err(UpdateError::Io(err));
    }

    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn copy_bundle_dir(src: &Path, dst: &Path) -> Result<(), UpdateError> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("ditto")
            .arg(src)
            .arg(dst)
            .output()
            .map_err(|err| {
                UpdateError::ExtractionFailed(format!("failed to spawn ditto: {err}"))
            })?;
        if !output.status.success() {
            let _ = fs::remove_dir_all(dst);
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(UpdateError::ExtractionFailed(if stderr.is_empty() {
                format!("ditto copy exited with {}", output.status)
            } else {
                stderr
            }));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        copy_dir_recursive(src, dst).map_err(|err| {
            let _ = fs::remove_dir_all(dst);
            UpdateError::Io(err)
        })
    }
}

#[cfg(all(not(target_os = "macos"), test))]
fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if file_type.is_symlink() {
            #[cfg(unix)]
            {
                let link_target = fs::read_link(&src_path)?;
                std::os::unix::fs::symlink(link_target, &dst_path)?;
            }
            #[cfg(not(unix))]
            {
                fs::copy(&src_path, &dst_path)?;
            }
        } else {
            fs::copy(&src_path, &dst_path)?;
            let perms = fs::metadata(&src_path)?.permissions();
            fs::set_permissions(&dst_path, perms)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), UpdateError> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)?;
    Ok(())
}

fn verify_binary_runs(binary: &Path) -> Result<(), UpdateError> {
    let output = Command::new(binary)
        .arg("--version")
        .output()
        .map_err(|err| UpdateError::VerificationFailed(format!("could not execute: {err}")))?;
    if !output.status.success() {
        return Err(UpdateError::VerificationFailed(format!(
            "--version exited with {}",
            output.status
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().starts_with("desktopeffects") {
        return Err(UpdateError::VerificationFailed(format!(
            "unexpected --version output: '{}'",
            stdout.trim()
        )));
    }
    Ok(())
}

fn replace_executable_atomic(new_binary: &Path, target_exe: &Path) -> Result<(), UpdateError> {
    let parent = target_exe.parent().ok_or_else(|| {
        UpdateError::NotWritable("target executable has no parent directory".into())
    })?;
    let temp_target = parent.join(format!(
        ".desktopeffects.update.{}.tmp",
        std::process::id()
    ));
    fs::copy(new_binary, &temp_target)?;
    #[cfg(unix)]
    set_executable(&temp_target)?;

    #[cfg(unix)]
    {
        if let Err(err) = fs::rename(&temp_target, target_exe) {
            let _ = fs::remove_file(&temp_target);
            return Err(UpdateError::Io(err));
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        let backup = backup_path_for(target_exe);
        if backup.exists() {
            let _ = fs::remove_file(&backup);
        }
        if let Err(err) = fs::rename(target_exe, &backup) {
            let _ = fs::remove_file(&temp_target);
            return Err(UpdateError::Io(err));
        }
        if let Err(err) = fs::rename(&temp_target, target_exe) {
            let _ = fs::rename(&backup, target_exe);
            let _ = fs::remove_file(&temp_target);
            return Err(UpdateError::Io(err));
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn refresh_linux_user_assets(bundle_root: &Path, target_exe: &Path) -> io::Result<()> {
    let Ok(home) = std::env::var("HOME") else {
        return Ok(());
    };
    let local_bin = PathBuf::from(&home).join(".local/bin/desktopeffects");
    let local_bin_canon = fs::canonicalize(&local_bin).unwrap_or(local_bin);
    if target_exe != local_bin_canon {
        return Ok(());
    }

    let share = PathBuf::from(&home).join(".local/share");
    let icon_src = bundle_root.join("assets/desktopeffects.svg");
    if icon_src.is_file() {
        let icon_dst = share.join("icons/hicolor/scalable/apps/desktopeffects.svg");
        if let Some(parent) = icon_dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&icon_src, &icon_dst)?;
    }

    let exe_str = target_exe.to_string_lossy();
    for (name, from, to) in [
        (
            "desktopeffects.desktop",
            "Exec=desktopeffects",
            format!("Exec={exe_str}"),
        ),
        (
            "desktopeffects-settings.desktop",
            "Exec=desktopeffects --settings",
            format!("Exec={exe_str} --settings"),
        ),
    ] {
        let src = bundle_root.join("assets").join(name);
        if src.is_file() {
            let content = fs::read_to_string(&src)?;
            let updated: String = content
                .lines()
                .map(|line| if line == from { to.as_str() } else { line })
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            let dst = share.join("applications").join(name);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&dst, updated)?;
        }
    }

    let ext_dst = share.join("gnome-shell/extensions/desktopeffects@desktopeffects.org");
    if ext_dst.is_dir() {
        for file in ["metadata.json", "extension.js"] {
            let src = bundle_root.join("gnome-extension").join(file);
            if src.is_file() {
                fs::copy(&src, ext_dst.join(file))?;
            }
        }
    }
    Ok(())
}

struct StagingDir(PathBuf);

impl StagingDir {
    fn new() -> io::Result<Self> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "desktopeffects-update-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Parses a `.sha256` / `SHA256SUMS` file and extracts the 64-character hex digest for `asset_name`.
fn parse_sha256_text(text: &str, asset_name: &str) -> Result<String, UpdateError> {
    let mut fallback: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        match parts.next() {
            Some(file) => {
                let file = file.trim_start_matches('*');
                let base = Path::new(file)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(file);
                if base.eq_ignore_ascii_case(asset_name) {
                    return Ok(hash.to_ascii_lowercase());
                }
                if fallback.is_none() {
                    fallback = Some(hash.to_ascii_lowercase());
                }
            }
            None => {
                if fallback.is_none() {
                    fallback = Some(hash.to_ascii_lowercase());
                }
            }
        }
    }
    fallback.ok_or_else(|| UpdateError::InvalidChecksum("no 64-hex SHA-256 digest found".into()))
}

// ---------- Pure-Rust FIPS 180-4 SHA-256 (zero external dependencies) ----------

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

impl Sha256 {
    const INIT: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const K: [u32; 64] = [
        0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
        0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
        0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
        0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
        0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
        0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
        0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
        0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
        0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn new() -> Self {
        Self {
            state: Self::INIT,
            block: [0u8; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.block_len > 0 {
            let take = (64 - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let block = self.block;
                self.compress(&block);
                self.block_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (slot, &chunk) in w.iter_mut().zip(block.as_chunks::<4>().0.iter()) {
            *slot = u32::from_be_bytes(chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&k, &word) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;
        if self.block_len > 56 {
            self.block[self.block_len..64].fill(0);
            let block = self.block;
            self.compress(&block);
            self.block_len = 0;
        }
        self.block[self.block_len..56].fill(0);
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.block;
        self.compress(&block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_semver_is_detected() {
        assert!(is_newer("0.1.0", "0.1.1"));
        assert!(is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("0.2.0", "0.2.0"));
    }

    #[test]
    fn release_json_parses_and_strips_v_prefix() {
        let info = parse_release_json(
            r#"{"tag_name":"v9.8.7","html_url":"https://example.test/release","draft":false,"prerelease":false}"#,
        )
        .unwrap();
        assert_eq!(info.latest_version, "9.8.7");
        assert_eq!(info.tag, "v9.8.7");
        assert_eq!(info.url, "https://example.test/release");
        assert!(info.update_available);
        assert!(info.asset.is_none());
    }

    #[test]
    fn release_json_selects_matching_asset_and_sha256() {
        let json = r#"{
            "tag_name": "v9.8.7",
            "html_url": "https://github.com/MKUltra6969/desktopeffects/releases/tag/v9.8.7",
            "assets": [
                {
                    "name": "desktopeffects-9.8.7-linux-x86_64.tar.gz",
                    "browser_download_url": "https://github.com/MKUltra6969/desktopeffects/releases/download/v9.8.7/desktopeffects-9.8.7-linux-x86_64.tar.gz",
                    "size": 1234567
                },
                {
                    "name": "desktopeffects-9.8.7-linux-x86_64.tar.gz.sha256",
                    "browser_download_url": "https://github.com/MKUltra6969/desktopeffects/releases/download/v9.8.7/desktopeffects-9.8.7-linux-x86_64.tar.gz.sha256",
                    "size": 108
                },
                {
                    "name": "desktopeffects-9.8.7-windows-x86_64.zip",
                    "browser_download_url": "https://github.com/MKUltra6969/desktopeffects/releases/download/v9.8.7/desktopeffects-9.8.7-windows-x86_64.zip",
                    "size": 2345678
                }
            ]
        }"#;

        let linux = parse_release_json_for(json, "linux", "x86_64").unwrap();
        assert_eq!(
            linux.asset.as_ref().map(|a| a.name.as_str()),
            Some("desktopeffects-9.8.7-linux-x86_64.tar.gz")
        );
        assert!(
            linux
                .sha256_url
                .as_deref()
                .is_some_and(|u| u.ends_with(".tar.gz.sha256"))
        );

        let win = parse_release_json_for(json, "windows", "x86_64").unwrap();
        assert_eq!(
            win.asset.as_ref().map(|a| a.name.as_str()),
            Some("desktopeffects-9.8.7-windows-x86_64.zip")
        );
        assert!(win.sha256_url.is_none());

        let mac = parse_release_json_for(json, "macos", "aarch64").unwrap();
        assert!(mac.asset.is_none());
    }

    #[test]
    fn non_https_assets_are_ignored() {
        let json = r#"{
            "tag_name": "v9.8.7",
            "html_url": "https://example.test/release",
            "assets": [
                {
                    "name": "desktopeffects-9.8.7-linux-x86_64.tar.gz",
                    "browser_download_url": "http://insecure.example/archive.tar.gz",
                    "size": 100
                }
            ]
        }"#;
        let info = parse_release_json_for(json, "linux", "x86_64").unwrap();
        assert!(info.asset.is_none());
    }

    #[test]
    fn prerelease_is_rejected() {
        let result = parse_release_json(
            r#"{"tag_name":"v9.8.7","html_url":"https://example.test/release","prerelease":true}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        let hash = |input: &[u8]| {
            let mut h = Sha256::new();
            h.update(input);
            h.finalize_hex()
        };
        assert_eq!(
            hash(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hash(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hash(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn parse_sha256_extracts_matching_entry() {
        let text = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  other.tar.gz\n\
                    bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb  dist-ci/desktopeffects-0.3.0-linux-x86_64.tar.gz\n";
        let digest =
            parse_sha256_text(text, "desktopeffects-0.3.0-linux-x86_64.tar.gz").unwrap();
        assert_eq!(
            digest,
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
        assert!(parse_sha256_text("not-a-hash", "a.tar.gz").is_err());
    }

    #[test]
    fn immutable_package_paths_refuse_self_update() {
        assert!(can_self_update_path(Path::new("/nix/store/abc-desktopeffects/bin/desktopeffects")).is_err());
        assert!(can_self_update_path(Path::new("/snap/desktopeffects/current/bin/desktopeffects")).is_err());
        assert!(can_self_update_path(Path::new("/app/bin/desktopeffects")).is_err());
    }

    #[test]
    fn macos_universal_and_arch_assets_are_selected_with_priority() {
        let with_universal = r#"{
            "tag_name": "v9.8.7",
            "html_url": "https://github.com/MKUltra6969/desktopeffects/releases/tag/v9.8.7",
            "assets": [
                {
                    "name": "desktopeffects-9.8.7-macos-arm64.zip",
                    "browser_download_url": "https://github.com/MKUltra6969/desktopeffects/releases/download/v9.8.7/desktopeffects-9.8.7-macos-arm64.zip",
                    "size": 1000
                },
                {
                    "name": "desktopeffects-9.8.7-macos-universal.zip",
                    "browser_download_url": "https://github.com/MKUltra6969/desktopeffects/releases/download/v9.8.7/desktopeffects-9.8.7-macos-universal.zip",
                    "size": 2000
                },
                {
                    "name": "desktopeffects-9.8.7-macos-universal.zip.sha256",
                    "browser_download_url": "https://github.com/MKUltra6969/desktopeffects/releases/download/v9.8.7/desktopeffects-9.8.7-macos-universal.zip.sha256",
                    "size": 100
                }
            ]
        }"#;

        for arch in ["aarch64", "x86_64"] {
            let info = parse_release_json_for(with_universal, "macos", arch).unwrap();
            assert_eq!(
                info.asset.as_ref().map(|a| a.name.as_str()),
                Some("desktopeffects-9.8.7-macos-universal.zip")
            );
            assert!(
                info.sha256_url
                    .as_deref()
                    .is_some_and(|u| u.ends_with("macos-universal.zip.sha256"))
            );
        }

        let arch_only = r#"{
            "tag_name": "v9.8.7",
            "html_url": "https://github.com/MKUltra6969/desktopeffects/releases/tag/v9.8.7",
            "assets": [
                {
                    "name": "desktopeffects-9.8.7-macos-arm64.tar.gz",
                    "browser_download_url": "https://github.com/MKUltra6969/desktopeffects/releases/download/v9.8.7/desktopeffects-9.8.7-macos-arm64.tar.gz",
                    "size": 1100
                },
                {
                    "name": "desktopeffects-9.8.7-macos-x86_64.zip",
                    "browser_download_url": "https://github.com/MKUltra6969/desktopeffects/releases/download/v9.8.7/desktopeffects-9.8.7-macos-x86_64.zip",
                    "size": 1200
                }
            ]
        }"#;

        let arm = parse_release_json_for(arch_only, "macos", "aarch64").unwrap();
        assert_eq!(
            arm.asset.as_ref().map(|a| a.name.as_str()),
            Some("desktopeffects-9.8.7-macos-arm64.tar.gz")
        );

        let intel = parse_release_json_for(arch_only, "macos", "x86_64").unwrap();
        assert_eq!(
            intel.asset.as_ref().map(|a| a.name.as_str()),
            Some("desktopeffects-9.8.7-macos-x86_64.zip")
        );
    }

    #[test]
    fn detect_macos_app_bundle_matches_expected_layouts() {
        assert_eq!(
            detect_macos_app_bundle(Path::new(
                "/Applications/DesktopEffects.app/Contents/MacOS/desktopeffects"
            )),
            Some(PathBuf::from("/Applications/DesktopEffects.app"))
        );
        assert_eq!(
            detect_macos_app_bundle(Path::new(
                "/Users/alice/Apps/My Effects.app/Contents/MacOS/desktopeffects"
            )),
            Some(PathBuf::from("/Users/alice/Apps/My Effects.app"))
        );
        assert_eq!(
            detect_macos_app_bundle(Path::new("/usr/local/bin/desktopeffects")),
            None
        );
        assert_eq!(
            detect_macos_app_bundle(Path::new(
                "/Applications/DesktopEffects.app/Contents/Resources/desktopeffects"
            )),
            None
        );
        assert_eq!(
            detect_macos_app_bundle(Path::new("/Applications/.app/Contents/MacOS/desktopeffects")),
            None
        );
    }

    #[test]
    fn macos_dmg_and_app_translocation_paths_refuse_self_update() {
        let dmg_err = can_self_update_path(Path::new(
            "/Volumes/DesktopEffects/DesktopEffects.app/Contents/MacOS/desktopeffects",
        ))
        .unwrap_err();
        let dmg_msg = dmg_err.to_string();
        assert!(dmg_msg.contains("App Translocation") || dmg_msg.contains("disk image"));
        assert!(dmg_msg.contains("/Applications"));

        let trans_err = can_self_update_path(Path::new(
            "/private/var/folders/ab/cd/T/AppTranslocation/1234-5678/d/DesktopEffects.app/Contents/MacOS/desktopeffects",
        ))
        .unwrap_err();
        assert!(trans_err.to_string().contains("/Applications"));
    }

    #[test]
    fn macos_app_bundle_self_update_probe_and_cleanup_work() {
        let staging = StagingDir::new().unwrap();
        let apps_dir = staging.path().join("Applications");
        let app_bundle = apps_dir.join("DesktopEffects.app");
        let exe_path = app_bundle.join("Contents/MacOS/desktopeffects");
        fs::create_dir_all(exe_path.parent().unwrap()).unwrap();
        fs::write(&exe_path, "v1").unwrap();

        assert!(can_self_update_path(&exe_path).is_ok());

        // Stale .old file alongside executable AND stale .app.old directory alongside bundle.
        let exe_backup = backup_path_for(&exe_path);
        fs::write(&exe_backup, "old-bin").unwrap();
        let app_backup = backup_path_for(&app_bundle);
        fs::create_dir_all(app_backup.join("Contents/MacOS")).unwrap();
        fs::write(app_backup.join("Contents/MacOS/desktopeffects"), "v0").unwrap();

        cleanup_stale_update_backup_for(&exe_path);
        assert!(!exe_backup.exists());
        assert!(!app_backup.exists());
        assert!(exe_path.exists());
    }

    #[test]
    fn macos_app_bundle_locate_and_atomic_replace_work() {
        let staging = StagingDir::new().unwrap();
        let target_apps = staging.path().join("target_apps");
        let target_app = target_apps.join("DesktopEffects.app");
        fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();
        fs::write(target_app.join("Contents/MacOS/desktopeffects"), "old-v1").unwrap();
        fs::write(target_app.join("Contents/Info.plist"), "old-plist").unwrap();

        let extract_dir = staging.path().join("extracted");
        let new_app = extract_dir.join("DesktopEffects.app");
        fs::create_dir_all(new_app.join("Contents/MacOS")).unwrap();
        fs::write(new_app.join("Contents/MacOS/desktopeffects"), "new-v2").unwrap();
        fs::write(new_app.join("Contents/Info.plist"), "new-plist").unwrap();

        let located = locate_macos_app_bundle(&extract_dir).unwrap();
        assert_eq!(located.as_deref(), Some(new_app.as_path()));
        assert_eq!(
            select_macos_standalone_binary(&extract_dir).unwrap(),
            new_app.join("Contents/MacOS/desktopeffects")
        );

        replace_app_bundle_atomic(&new_app, &target_app).unwrap();
        assert_eq!(
            fs::read_to_string(target_app.join("Contents/MacOS/desktopeffects")).unwrap(),
            "new-v2"
        );
        assert_eq!(
            fs::read_to_string(target_app.join("Contents/Info.plist")).unwrap(),
            "new-plist"
        );
        assert!(!backup_path_for(&target_app).exists());
    }

    #[cfg(unix)]
    #[test]
    fn local_bundle_extract_verify_and_replace_works_atomically() {
        let staging = StagingDir::new().unwrap();
        let target_dir = staging.path().join("bin");
        fs::create_dir_all(&target_dir).unwrap();
        let target_exe = target_dir.join("desktopeffects");
        fs::write(&target_exe, "#!/bin/sh\necho desktopeffects 0.2.0\n").unwrap();
        set_executable(&target_exe).unwrap();

        assert!(can_self_update_path(&target_exe).is_ok());

        let bundle_src = staging.path().join("src/desktopeffects-0.3.0-linux-x86_64");
        fs::create_dir_all(&bundle_src).unwrap();
        let new_bin = bundle_src.join(if cfg!(target_env = "musl") {
            "desktopeffects-musl"
        } else {
            "desktopeffects"
        });
        fs::write(&new_bin, "#!/bin/sh\necho desktopeffects 0.3.0\n").unwrap();
        set_executable(&new_bin).unwrap();

        let archive = staging.path().join("desktopeffects-0.3.0-linux-x86_64.tar.gz");
        let status = Command::new("tar")
            .arg("-C")
            .arg(staging.path().join("src"))
            .arg("-czf")
            .arg(&archive)
            .arg("desktopeffects-0.3.0-linux-x86_64")
            .status()
            .unwrap();
        assert!(status.success());

        let work = staging.path().join("work");
        fs::create_dir_all(&work).unwrap();
        install_downloaded_asset(
            &archive,
            "desktopeffects-0.3.0-linux-x86_64.tar.gz",
            &work,
            &target_exe,
        )
        .unwrap();

        let out = Command::new(&target_exe).arg("--version").output().unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "desktopeffects 0.3.0"
        );
    }
}
