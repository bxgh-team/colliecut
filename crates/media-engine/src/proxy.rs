//! Lightweight 720p Proxy Workflow (`ProxyManager`).
//!
//! Generates fast-seeking 720p H.264 editing proxies for heavy 4K/high-res footage into a
//! fingerprinted cache directory so live multi-track timeline editing stays locked at 60fps,
//! while final export (`export_project`) ALWAYS renders from the original full-resolution master.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::MediaError;

/// Maximum target height for generated editing proxies.
pub const PROXY_MAX_HEIGHT: u32 = 720;

/// Returns `true` when `width × height` exceeds 720p and benefits from a 720p editing proxy.
pub fn needs_proxy(width: u32, height: u32) -> bool {
    width > 1280 || height > PROXY_MAX_HEIGHT
}

/// Default OS cache directory for CollieCut 720p editing proxies.
pub fn default_proxy_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| {
                #[cfg(target_os = "macos")]
                {
                    PathBuf::from(h).join("Library/Caches")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    PathBuf::from(h).join(".cache")
                }
            })
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("colliecut").join("proxies")
}

/// Computes a deterministic, content-fingerprinted 720p proxy file path for `source_path`.
pub fn proxy_path_for(source_path: &Path, proxy_dir: Option<&Path>) -> PathBuf {
    let dir = proxy_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_proxy_dir);
    let mut hasher = DefaultHasher::new();
    source_path.to_string_lossy().hash(&mut hasher);
    if let Ok(meta) = std::fs::metadata(source_path) {
        meta.len().hash(&mut hasher);
        if let Ok(modified) = meta.modified()
            && let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH)
        {
            dur.as_secs().hash(&mut hasher);
        }
    }
    let hash = hasher.finish();
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect::<String>();
    dir.join(format!("{stem}_{hash:016x}_720p.mp4"))
}

/// Resolves the effective decode path: returns the cached 720p proxy when `use_proxy` is enabled
/// and the proxy file exists on disk; otherwise returns `source_path` unchanged.
pub fn resolve_playback_path(
    source_path: &Path,
    use_proxy: bool,
    proxy_dir: Option<&Path>,
) -> PathBuf {
    if use_proxy {
        let candidate = proxy_path_for(source_path, proxy_dir);
        if candidate.is_file() {
            return candidate;
        }
    }
    source_path.to_path_buf()
}

/// Generates (or reuses an existing cached) fast-seeking 720p H.264 editing proxy for `source_path`.
///
/// Uses an atomic `.tmp.mp4` write + rename so concurrent readers never observe a half-written proxy.
pub fn generate_720p_proxy(
    source_path: &Path,
    proxy_dir: Option<&Path>,
) -> Result<PathBuf, MediaError> {
    if !source_path.is_file() {
        return Err(MediaError::DecodeFailed(format!(
            "source media '{}' does not exist",
            source_path.display()
        )));
    }
    let dest = proxy_path_for(source_path, proxy_dir);
    if dest.is_file() {
        return Ok(dest);
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| MediaError::DecodeFailed(format!("failed to create proxy dir: {e}")))?;
    }

    let tmp_dest = dest.with_extension("tmp.mp4");
    let scale_filter = format!("scale=-2:'min({PROXY_MAX_HEIGHT},ih)'");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
        ])
        .arg(source_path)
        .args([
            "-vf",
            &scale_filter,
            "-c:v",
            "h264",
            "-g",
            "15",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-movflags",
            "+faststart",
        ])
        .arg(&tmp_dest)
        .status()
        .map_err(|e| MediaError::DecodeFailed(format!("failed to spawn ffmpeg for proxy: {e}")))?;

    if !status.success() {
        let _ = std::fs::remove_file(&tmp_dest);
        return Err(MediaError::DecodeFailed(format!(
            "ffmpeg proxy generation exited with status {status}"
        )));
    }

    std::fs::rename(&tmp_dest, &dest)
        .map_err(|e| MediaError::DecodeFailed(format!("failed to finalize proxy file: {e}")))?;
    Ok(dest)
}
