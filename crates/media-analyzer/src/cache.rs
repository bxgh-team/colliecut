//! Disk-backed atomic JSON cache keyed by source file fingerprint (`path|len|mtime_secs`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Current on-disk schema version for analysis cache entries.
pub const ANALYSIS_CACHE_VERSION: u32 = 2;

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns the OS-standard cache directory for CollieCut media analysis results.
pub fn default_cache_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join("Library/Application Support/CollieCut/Analysis");
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(app_data) = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()))
        {
            return PathBuf::from(app_data).join("CollieCut").join("Analysis");
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("CollieCut/Analysis");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join(".cache/CollieCut/Analysis");
        }
    }

    std::env::temp_dir().join("colliecut-analysis")
}

pub(crate) fn system_time_to_unix_secs(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(dur) => dur.as_secs().min(i64::MAX as u64) as i64,
        Err(err) => -(err.duration().as_secs().min(i64::MAX as u64) as i64),
    }
}

/// Computes a deterministic FNV-1a 64-bit hex fingerprint of `path|len|mtime_secs`.
///
/// Reused by both `media-analyzer` and `mcp-server` so edited/replaced files invalidate cached
/// analysis and visual notes automatically.
pub fn file_fingerprint_hash(path: &Path) -> String {
    let meta = std::fs::metadata(path).ok();
    let len = meta.as_ref().map_or(0, std::fs::Metadata::len);
    let mtime_secs = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .map_or(0, system_time_to_unix_secs);

    let stamp = format!("{}|{len}|{mtime_secs}", path.to_string_lossy());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in stamp.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Builds the cache JSON path for `(source, kind, version)` inside `cache_dir`.
pub fn cache_file_path(cache_dir: &Path, source: &Path, kind: &str, version: u32) -> PathBuf {
    let stem: String = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("media")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    let stem = if stem.is_empty() {
        "media".to_string()
    } else {
        stem
    };
    let hash = file_fingerprint_hash(source);
    cache_dir.join(format!("{stem}-{hash}-{kind}-v{version}.json"))
}

/// Attempts to read and deserialize a cached JSON entry for `(source, kind, version)`.
pub fn load_cached<T: DeserializeOwned>(
    cache_dir: &Path,
    source: &Path,
    kind: &str,
    version: u32,
) -> Option<T> {
    let path = cache_file_path(cache_dir, source, kind, version);
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Atomically serializes and writes a cached JSON entry for `(source, kind, version)`.
pub fn store_cached<T: Serialize>(
    cache_dir: &Path,
    source: &Path,
    kind: &str,
    version: u32,
    value: &T,
) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(cache_dir)?;
    let dest = cache_file_path(cache_dir, source, kind, version);
    let json = serde_json::to_vec(value)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;

    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cache.json");
    let tmp = cache_dir.join(format!(".{file_name}.{}.{}.tmp", std::process::id(), seq));

    if let Err(err) = std::fs::write(&tmp, &json) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}
