//! Check for Updates: query the public GitHub Releases API for the latest stable release
//! and compare it with the version Saffron was built as.
//!
//! The HTTP request runs on a worker thread (see `State::start_update_check`); this module
//! only owns the network call, response parsing and version comparison so it stays easy to
//! test without touching the network.

use std::cmp::Ordering;
use std::time::Duration;

use serde_json::Value;

pub const REPO: &str = "Creative-Geek/saffron";
pub const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/Creative-Geek/saffron/releases/latest";
pub const RELEASES_URL: &str = "https://github.com/Creative-Geek/saffron/releases";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The latest published stable release, as returned by the GitHub Releases API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Release tag, for example `v1.0.1`.
    pub tag: String,
    /// Release page URL (used by the "Open Release Page" button).
    pub url: String,
    /// Release title (may be empty).
    pub name: String,
}

/// Result of a Check for Updates action.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest: String,
    },
    Available {
        latest: String,
        url: String,
        name: String,
    },
    Error(String),
}

/// Display a version / tag with a leading `v`.
pub fn version_display(tag: &str) -> String {
    let t = tag.trim();
    if t.starts_with(['v', 'V']) {
        format!("v{}", &t[1..])
    } else {
        format!("v{t}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    core: Vec<u64>,
    pre: Vec<String>,
}

fn parse_version(raw: &str) -> Option<Version> {
    let s = raw.trim();
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    // Build metadata is ignored for precedence.
    let s = s.split('+').next().unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, p.split('.').map(str::to_string).collect()),
        None => (s, Vec::new()),
    };
    let mut nums = Vec::new();
    for part in core.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse::<u64>().ok()?);
    }
    while nums.len() < 3 {
        nums.push(0);
    }
    Some(Version { core: nums, pre })
}

fn cmp_version(a: &Version, b: &Version) -> Ordering {
    let len = a.core.len().max(b.core.len());
    for i in 0..len {
        let x = a.core.get(i).copied().unwrap_or(0);
        let y = b.core.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            Ordering::Equal => {}
            ord => return ord,
        }
    }
    // A release without a prerelease suffix sorts after a prerelease with the same core.
    match (a.pre.is_empty(), b.pre.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }
    let n = a.pre.len().max(b.pre.len());
    for i in 0..n {
        match (a.pre.get(i), b.pre.get(i)) {
            (Some(x), Some(y)) => {
                let xn = x.bytes().all(|c| c.is_ascii_digit());
                let yn = y.bytes().all(|c| c.is_ascii_digit());
                let ord = if xn && yn {
                    x.parse::<u64>()
                        .unwrap_or(u64::MAX)
                        .cmp(&y.parse::<u64>().unwrap_or(u64::MAX))
                } else {
                    x.cmp(y)
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            // Fewer identifiers sort before more identifiers when all earlier ones are equal.
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => break,
        }
    }
    Ordering::Equal
}

/// True when `candidate` is a newer SemVer than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let Some(a) = parse_version(candidate) else {
        return false;
    };
    let Some(b) = parse_version(current) else {
        return false;
    };
    cmp_version(&a, &b) == Ordering::Greater
}

/// Parse the subset of the GitHub "latest release" JSON that the update check needs.
pub fn parse_release_json(body: &str) -> Result<ReleaseInfo, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid update response: {e}"))?;
    let tag = value
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Update response did not include a release tag".to_string())?;
    if parse_version(tag).is_none() {
        return Err(format!("Unexpected release tag: {tag}"));
    }
    let url = value
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://github.com/{REPO}/releases/tag/{tag}"));
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    Ok(ReleaseInfo {
        tag: tag.to_string(),
        url,
        name,
    })
}

/// Turn a fetched release into the dialog state for the current app version.
pub fn status_for_release(info: ReleaseInfo, current: &str) -> UpdateStatus {
    if is_newer(&info.tag, current) {
        UpdateStatus::Available {
            latest: info.tag,
            url: info.url,
            name: info.name,
        }
    } else {
        UpdateStatus::UpToDate { latest: info.tag }
    }
}

/// Fetch the latest stable release from GitHub. Blocking; call from a worker thread.
pub fn fetch_latest() -> Result<ReleaseInfo, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(8))
        .timeout_write(Duration::from_secs(8))
        .user_agent(&format!("Saffron/{}", CURRENT_VERSION))
        .build();
    let response = agent
        .get(LATEST_RELEASE_API)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(map_transport_error)?;
    let body = response
        .into_string()
        .map_err(|e| format!("Could not read the update response: {e}"))?;
    parse_release_json(&body)
}

fn map_transport_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(404, _) => {
            "No stable release was found yet. Open the releases page to check manually.".to_string()
        }
        ureq::Error::Status(403, _) | ureq::Error::Status(429, _) => {
            "GitHub's update service is busy or rate-limited. Try again in a little while."
                .to_string()
        }
        ureq::Error::Status(code, _) => {
            format!("GitHub returned HTTP {code} while checking for updates.")
        }
        ureq::Error::Transport(t) => format!("Could not reach GitHub: {t}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_semver_style() {
        assert!(is_newer("v1.0.1", "1.0.0"));
        assert!(is_newer("1.0.1", "1.0.0"));
        assert!(is_newer("v2.0.0", "1.0.0"));
        assert!(is_newer("v1.10.0", "1.9.9"));
        assert!(is_newer("v1.0.0-preview3", "1.0.0-preview2"));
        assert!(is_newer("v1.0.1-preview1", "1.0.0"));
        assert!(!is_newer("v1.0.0", "1.0.0"));
        assert!(!is_newer("v0.9.9", "1.0.0"));
        assert!(!is_newer("v1.0.0-preview9", "1.0.0"));
        assert!(!is_newer("not-a-version", "1.0.0"));
        assert_eq!(version_display("1.2.3"), "v1.2.3");
        assert_eq!(version_display("v1.2.3"), "v1.2.3");
    }

    #[test]
    fn parses_github_release_json_and_status() {
        let info = parse_release_json(
            r#"{"tag_name":"v1.0.1","name":"Saffron v1.0.1","html_url":"https://github.com/Creative-Geek/saffron/releases/tag/v1.0.1"}"#,
        )
        .unwrap();
        assert_eq!(info.tag, "v1.0.1");
        assert_eq!(info.name, "Saffron v1.0.1");
        assert!(matches!(
            status_for_release(info, "1.0.0"),
            UpdateStatus::Available { latest, .. } if latest == "v1.0.1"
        ));

        let same = parse_release_json(r#"{"tag_name":"v1.0.0"}"#).unwrap();
        assert_eq!(
            same.url,
            "https://github.com/Creative-Geek/saffron/releases/tag/v1.0.0"
        );
        assert!(matches!(
            status_for_release(same, "1.0.0"),
            UpdateStatus::UpToDate { latest } if latest == "v1.0.0"
        ));

        assert!(parse_release_json("not json").is_err());
        assert!(parse_release_json(r#"{"tag_name":""}"#).is_err());
        assert!(parse_release_json(r#"{"tag_name":"weird"}"#).is_err());
    }

    /// Live network check against the public GitHub Releases API. Run manually after publishing:
    /// `cargo test -p saffron update::tests::fetch_latest_release_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn fetch_latest_release_live() {
        let info = fetch_latest().expect("fetch latest public stable release from GitHub");
        assert!(parse_version(&info.tag).is_some());
        assert!(info.url.starts_with("https://github.com/"));
        println!("latest release: {} — {}", info.tag, info.url);
    }
}
