//! Automatic & on-demand update checker backed by GitHub Releases (`/releases/latest`).
//!
//! Designed to be completely non-blocking and non-intrusive:
//! - Runs on a dedicated background thread with short connect/read timeouts (5s / 8s).
//! - Throttles silent startup checks to once every 6 hours to respect GitHub's unauthenticated rate limit.
//! - Compares versions numerically using SemVer (`0.10.0 > 0.8.1`), ignoring drafts and prereleases.
//! - Remembers user-skipped versions and auto-check preference in `<app_config>/update_state.json`.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Current compiled CollieCut version from `Cargo.toml`.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Canonical GitHub repository (`owner/name`) whose Releases act as the source of truth.
pub const DEFAULT_GITHUB_REPO: &str = "bxgh-team/colliecut";

/// Minimum interval between silent background startup checks (6 hours).
pub const AUTO_CHECK_COOLDOWN_SECS: u64 = 6 * 3600;

/// Metadata for an available newer GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub title: String,
    pub release_url: String,
    pub download_url: String,
    pub release_notes: String,
    pub published_at: Option<String>,
}

/// Result of querying GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpdateAvailable(ReleaseUpdateInfo),
    UpToDate { current: String, latest: String },
}

/// Persisted user update preferences (`update_state.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePrefs {
    #[serde(default = "default_true")]
    pub auto_check: bool,
    #[serde(default)]
    pub skipped_version: Option<String>,
    #[serde(default)]
    pub last_checked_epoch_s: Option<u64>,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self {
            auto_check: true,
            skipped_version: None,
            last_checked_epoch_s: None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Background thread handle for an in-flight GitHub Release check.
pub struct UpdateCheckJob {
    pub manual: bool,
    rx: mpsc::Receiver<Result<UpdateCheckOutcome, String>>,
}

impl UpdateCheckJob {
    /// Spawns a non-blocking background GitHub Release check.
    pub fn spawn(manual: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = check_latest_github_release(CURRENT_VERSION);
            let _ = tx.send(res);
        });
        Self { manual, rx }
    }

    pub fn try_recv(&self) -> Option<Result<UpdateCheckOutcome, String>> {
        self.rx.try_recv().ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedSemver {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub is_prerelease: bool,
}

/// Parses a SemVer string such as `"v0.8.1"`, `"0.10.0"`, or `"v1.0.0-rc.1"`.
pub fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let mut dash_parts = without_build.splitn(2, '-');
    let core = dash_parts.next()?;
    let is_prerelease = dash_parts.next().is_some_and(|pre| !pre.trim().is_empty());

    let mut nums = core.split('.');
    let major = nums.next()?.parse::<u64>().ok()?;
    let minor = nums.next()?.parse::<u64>().ok()?;
    let patch = match nums.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if nums.next().is_some() {
        return None;
    }
    Some(ParsedSemver {
        major,
        minor,
        patch,
        is_prerelease,
    })
}

/// Returns `true` strictly when `candidate` represents a newer SemVer release than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(cur), Some(cand)) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    let cur_tuple = (cur.major, cur.minor, cur.patch);
    let cand_tuple = (cand.major, cand.minor, cand.patch);
    if cand_tuple != cur_tuple {
        return cand_tuple > cur_tuple;
    }
    // Same numeric triple: stable release is newer than a pre-release build.
    cur.is_prerelease && !cand.is_prerelease
}

/// Normalizes a version/tag string into canonical `"X.Y.Z"` form for display and skip matching.
pub fn normalize_version_str(raw: &str) -> String {
    if let Some(v) = parse_semver(raw) {
        format!("{}.{}.{}", v.major, v.minor, v.patch)
    } else {
        raw.trim().trim_start_matches(['v', 'V']).to_string()
    }
}

/// Returns `true` when `prefs` skipped this exact version (ignoring leading `v`).
pub fn is_version_skipped(prefs: &UpdatePrefs, version: &str) -> bool {
    prefs
        .skipped_version
        .as_deref()
        .is_some_and(|s| normalize_version_str(s) == normalize_version_str(version))
}

pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Returns `true` when a silent startup auto-check should run now.
pub fn should_run_auto_check(prefs: &UpdatePrefs, now_s: u64) -> bool {
    if !prefs.auto_check {
        return false;
    }
    if std::env::var("COLLIECUT_DISABLE_UPDATE_CHECK")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
    {
        return false;
    }
    match prefs.last_checked_epoch_s {
        Some(prev) => now_s.saturating_sub(prev) >= AUTO_CHECK_COOLDOWN_SECS,
        None => true,
    }
}

/// Cross-platform config path for persisted update preferences (`update_state.json`),
/// colocated with CollieCut's `magic_config.json` and `recent_projects.json`.
pub fn default_update_prefs_path() -> PathBuf {
    magic_agent::default_config_path().with_file_name("update_state.json")
}

pub fn load_update_prefs(path: &Path) -> UpdatePrefs {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<UpdatePrefs>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_update_prefs(path: &Path, prefs: &UpdatePrefs) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create update prefs dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(prefs)
        .map_err(|e| format!("failed to serialize update prefs: {e}"))?;
    std::fs::write(path, body).map_err(|e| format!("failed to write update prefs: {e}"))
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    browser_download_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubReleasePayload {
    #[serde(default)]
    tag_name: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Option<Vec<GithubAsset>>,
}

fn select_platform_download_url(
    assets: &[GithubAsset],
    html_url: &str,
    target_os: &str,
    target_arch: &str,
) -> String {
    let valid: Vec<(&str, &str)> = assets
        .iter()
        .filter_map(|a| {
            let url = a.browser_download_url.as_deref()?.trim();
            if url.is_empty() {
                return None;
            }
            let name = a.name.as_deref().unwrap_or("");
            Some((name, url))
        })
        .collect();

    let pick = |predicate: &dyn Fn(&str) -> bool| -> Option<String> {
        valid
            .iter()
            .find(|(name, _)| predicate(&name.to_ascii_lowercase()))
            .map(|(_, url)| (*url).to_string())
    };

    let matched = match target_os {
        "macos" => {
            if target_arch == "aarch64" {
                pick(&|n| n.ends_with(".dmg") && (n.contains("arm64") || n.contains("aarch64")))
                    .or_else(|| pick(&|n| n.ends_with(".dmg")))
            } else {
                pick(&|n| n.ends_with(".dmg") && (n.contains("x86_64") || n.contains("intel")))
                    .or_else(|| pick(&|n| n.ends_with(".dmg")))
            }
        }
        "windows" => pick(&|n| n.ends_with(".msi") || n.ends_with(".exe"))
            .or_else(|| pick(&|n| n.contains("win") && n.ends_with(".zip"))),
        _ => pick(&|n| n.ends_with(".appimage"))
            .or_else(|| pick(&|n| n.ends_with(".deb")))
            .or_else(|| pick(&|n| n.contains("linux") && n.ends_with(".tar.gz"))),
    };

    matched.unwrap_or_else(|| html_url.to_string())
}

fn summarize_release_notes(body: &str) -> String {
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(18)
        .collect();
    let joined = lines.join("\n");
    if joined.chars().count() > 900 {
        let mut s: String = joined.chars().take(900).collect();
        s.push('…');
        s
    } else {
        joined
    }
}

/// Evaluates a GitHub `/releases/latest` JSON payload against `current_version`.
pub fn evaluate_github_release_json(
    raw_json: &str,
    current_version: &str,
    target_os: &str,
    target_arch: &str,
) -> Result<UpdateCheckOutcome, String> {
    let payload: GithubReleasePayload = serde_json::from_str(raw_json)
        .map_err(|e| format!("invalid GitHub release JSON: {e}"))?;

    let tag_name = payload.tag_name.as_deref().unwrap_or("").trim();
    if tag_name.is_empty() {
        return Err("GitHub release response missing tag_name".to_string());
    }
    let current_norm = normalize_version_str(current_version);
    let latest_norm = normalize_version_str(tag_name);

    if payload.draft || payload.prerelease {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: current_norm,
            latest: latest_norm,
        });
    }

    if is_newer_version(current_version, tag_name) {
        let html_url_raw = payload.html_url.as_deref().unwrap_or("").trim();
        let release_url = if html_url_raw.is_empty() {
            format!(
                "https://github.com/{}/releases/tag/{}",
                github_repo(),
                tag_name
            )
        } else {
            html_url_raw.to_string()
        };
        let assets = payload.assets.as_deref().unwrap_or(&[]);
        let download_url =
            select_platform_download_url(assets, &release_url, target_os, target_arch);
        let name_raw = payload.name.as_deref().unwrap_or("").trim();
        let title = if name_raw.is_empty() {
            tag_name.to_string()
        } else {
            name_raw.to_string()
        };
        let body_raw = payload.body.as_deref().unwrap_or("");
        Ok(UpdateCheckOutcome::UpdateAvailable(ReleaseUpdateInfo {
            current_version: current_norm,
            latest_version: latest_norm,
            tag_name: tag_name.to_string(),
            title,
            release_url,
            download_url,
            release_notes: summarize_release_notes(body_raw),
            published_at: payload.published_at,
        }))
    } else {
        Ok(UpdateCheckOutcome::UpToDate {
            current: current_norm,
            latest: latest_norm,
        })
    }
}

fn github_repo() -> String {
    std::env::var("COLLIECUT_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.contains('/'))
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string())
}

fn latest_release_api_url() -> String {
    if let Ok(url) = std::env::var("COLLIECUT_UPDATE_API_URL")
        && !url.trim().is_empty()
    {
        return url.trim().to_string();
    }
    format!("https://api.github.com/repos/{}/releases/latest", github_repo())
}

/// Queries GitHub Releases synchronously (intended to run on a background worker thread).
pub fn check_latest_github_release(current_version: &str) -> Result<UpdateCheckOutcome, String> {
    let url = latest_release_api_url();
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(8))
        .build();
    let resp = agent
        .get(&url)
        .set("User-Agent", &format!("CollieCut/{current_version}"))
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(403, _) => {
                "GitHub API rate limit reached (HTTP 403). Please try again later.".to_string()
            }
            ureq::Error::Status(404, _) => {
                "No published GitHub release found yet (HTTP 404).".to_string()
            }
            ureq::Error::Status(code, _) => format!("GitHub Releases returned HTTP {code}."),
            ureq::Error::Transport(t) => format!("Network error checking GitHub Releases: {t}"),
        })?;

    let body = resp
        .into_string()
        .map_err(|e| format!("failed to read GitHub release body: {e}"))?;

    evaluate_github_release_json(
        &body,
        current_version,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_multi_digit_and_prefixes() {
        assert!(is_newer_version("0.8.1", "v0.8.2"));
        assert!(is_newer_version("0.8.1", "v0.10.0"));
        assert!(is_newer_version("0.8.1", "1.0.0"));
        assert!(is_newer_version("0.9.0-rc.1", "v0.9.0"));
        assert!(!is_newer_version("0.8.1", "v0.8.1"));
        assert!(!is_newer_version("0.8.1", "v0.8.0"));
        assert!(!is_newer_version("0.10.0", "v0.9.9"));
        assert!(!is_newer_version("0.8.1", "not-a-version"));
    }

    #[test]
    fn github_release_payload_picks_platform_asset_and_skips_drafts() {
        let payload = r###"{
            "tag_name": "v0.9.0",
            "name": "CollieCut v0.9.0",
            "html_url": "https://github.com/bxgh-team/colliecut/releases/tag/v0.9.0",
            "body": "## Highlights\n- Faster rendering\n- Canvas crop",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-12-20T10:00:00Z",
            "assets": [
                {
                    "name": "CollieCut-macos-arm64.dmg",
                    "browser_download_url": "https://github.com/bxgh-team/colliecut/releases/download/v0.9.0/CollieCut-macos-arm64.dmg"
                },
                {
                    "name": "CollieCut-windows-x64.exe",
                    "browser_download_url": "https://github.com/bxgh-team/colliecut/releases/download/v0.9.0/CollieCut-windows-x64.exe"
                },
                {
                    "name": "CollieCut-linux-x86_64.AppImage",
                    "browser_download_url": "https://github.com/bxgh-team/colliecut/releases/download/v0.9.0/CollieCut-linux-x86_64.AppImage"
                }
            ]
        }"###;

        let mac = evaluate_github_release_json(payload, "0.8.1", "macos", "aarch64").unwrap();
        let UpdateCheckOutcome::UpdateAvailable(mac_info) = mac else {
            panic!("expected UpdateAvailable for macOS");
        };
        assert_eq!(mac_info.latest_version, "0.9.0");
        assert!(mac_info.download_url.ends_with("CollieCut-macos-arm64.dmg"));

        let win = evaluate_github_release_json(payload, "0.8.1", "windows", "x86_64").unwrap();
        let UpdateCheckOutcome::UpdateAvailable(win_info) = win else {
            panic!("expected UpdateAvailable for Windows");
        };
        assert!(win_info.download_url.ends_with("CollieCut-windows-x64.exe"));

        let lin = evaluate_github_release_json(payload, "0.8.1", "linux", "x86_64").unwrap();
        let UpdateCheckOutcome::UpdateAvailable(lin_info) = lin else {
            panic!("expected UpdateAvailable for Linux");
        };
        assert!(lin_info.download_url.ends_with(".AppImage"));

        let same = evaluate_github_release_json(payload, "0.9.0", "macos", "aarch64").unwrap();
        assert!(matches!(same, UpdateCheckOutcome::UpToDate { .. }));

        let prerelease_payload = payload.replace(r#""prerelease": false"#, r#""prerelease": true"#);
        let pre =
            evaluate_github_release_json(&prerelease_payload, "0.8.1", "macos", "aarch64").unwrap();
        assert!(matches!(pre, UpdateCheckOutcome::UpToDate { .. }));

        let null_fields_payload = r#"{"tag_name":"v0.9.1","name":null,"html_url":null,"body":null,"draft":false,"prerelease":false,"assets":null}"#;
        let null_res =
            evaluate_github_release_json(null_fields_payload, "0.8.1", "macos", "aarch64").unwrap();
        let UpdateCheckOutcome::UpdateAvailable(null_info) = null_res else {
            panic!("expected UpdateAvailable even when optional GitHub JSON fields are null");
        };
        assert_eq!(null_info.latest_version, "0.9.1");
        assert!(null_info.release_url.ends_with("/releases/tag/v0.9.1"));
    }

    #[test]
    fn update_prefs_roundtrip_skip_and_cooldown() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_update_prefs_test_{}",
            std::process::id()
        ));
        let path = dir.join("update_state.json");
        let prefs = UpdatePrefs {
            auto_check: true,
            skipped_version: Some("v0.9.0".to_string()),
            last_checked_epoch_s: Some(10_000),
        };
        save_update_prefs(&path, &prefs).unwrap();
        let loaded = load_update_prefs(&path);
        assert_eq!(loaded, prefs);
        assert!(is_version_skipped(&loaded, "0.9.0"));
        assert!(!is_version_skipped(&loaded, "0.9.1"));
        assert!(!should_run_auto_check(&loaded, 10_000 + 3600));
        assert!(should_run_auto_check(
            &loaded,
            10_000 + AUTO_CHECK_COOLDOWN_SECS + 1
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "live network check against GitHub Releases API"]
    fn live_github_release_check_against_real_repo() {
        let older = check_latest_github_release("0.1.0")
            .expect("live GitHub Release check for older version must succeed over HTTPS");
        match older {
            UpdateCheckOutcome::UpdateAvailable(info) => {
                assert!(is_newer_version("0.1.0", &info.latest_version));
                assert!(info.download_url.starts_with("https://"));
                eprintln!(
                    "LIVE GITHUB OK -> tag={} latest={} download={}",
                    info.tag_name, info.latest_version, info.download_url
                );
            }
            other => panic!("expected UpdateAvailable for 0.1.0, got {other:?}"),
        }

        let current_or_newer = check_latest_github_release("99.0.0")
            .expect("live GitHub Release check for future version must succeed");
        assert!(matches!(
            current_or_newer,
            UpdateCheckOutcome::UpToDate { .. }
        ));
    }
}
