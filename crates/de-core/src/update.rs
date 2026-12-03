//! GitHub Releases update check.

use semver::Version;
use serde::Deserialize;
use thiserror::Error;

/// Repository whose latest public release is checked.
pub const GITHUB_REPOSITORY: &str = "MKUltra6969/desktopeffects";
const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/MKUltra6969/desktopeffects/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/MKUltra6969/desktopeffects/releases/latest";

/// Current compiled version from Cargo.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Result of the latest-release check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub tag: String,
    pub url: String,
    pub update_available: bool,
}

impl UpdateInfo {
    /// Download/install page for this release.
    pub fn release_url(&self) -> &str {
        &self.url
    }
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
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: Option<String>,
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// Queries the latest published GitHub release and compares it with this build.
///
/// Network failures are reported to the caller; the daemon treats them as
/// non-fatal and keeps running with the current version.
pub fn check_latest_release() -> Result<UpdateInfo, UpdateError> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(8))
        .timeout_read(std::time::Duration::from_secs(8))
        .timeout_write(std::time::Duration::from_secs(8))
        .build();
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

    Ok(UpdateInfo {
        current_version,
        latest_version,
        tag,
        url,
        update_available,
    })
}

/// Returns true when `latest` parses as a newer semantic version. Falls back to
/// a plain string comparison for non-semver tags.
fn is_newer(current: &str, latest: &str) -> bool {
    match (Version::parse(current), Version::parse(latest)) {
        (Ok(current), Ok(latest)) => latest > current,
        _ => !latest.trim().is_empty() && latest != current,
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
    }

    #[test]
    fn prerelease_is_rejected() {
        let result = parse_release_json(
            r#"{"tag_name":"v9.8.7","html_url":"https://example.test/release","prerelease":true}"#,
        );
        assert!(result.is_err());
    }
}
