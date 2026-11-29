//! Content-fingerprinted on-disk transcript cache (`path + file_size + mtime`).

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use project_model::Transcript;
use serde::{Deserialize, Serialize};

use crate::SpeechError;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedTranscriptRecord {
    file_size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    transcript: Transcript,
}

/// Disk-backed transcript cache so each media asset is transcribed once and reloaded in `< 2 ms`.
#[derive(Debug, Clone)]
pub struct TranscriptCache {
    dir: PathBuf,
}

impl TranscriptCache {
    /// Creates a cache rooted at the OS-appropriate CollieCut cache directory.
    pub fn default_location() -> Self {
        Self {
            dir: default_cache_dir(),
        }
    }

    /// Creates a cache rooted at an explicit directory (ideal for deterministic tests).
    pub fn at_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Returns a cached [`Transcript`] if `media_path` exists and matches size + mtime.
    pub fn get_for_file(&self, media_path: &Path) -> Option<Transcript> {
        let (size, secs, nanos) = file_fingerprint(media_path).ok()?;
        let cache_path = self.cache_file_for(media_path);
        let raw = fs::read_to_string(cache_path).ok()?;
        let rec: CachedTranscriptRecord = serde_json::from_str(&raw).ok()?;
        if rec.file_size == size && rec.mtime_secs == secs && rec.mtime_nanos == nanos {
            Some(rec.transcript)
        } else {
            None
        }
    }

    /// Atomically persists `transcript` for `media_path` into the cache directory.
    pub fn put_for_file(
        &self,
        media_path: &Path,
        transcript: &Transcript,
    ) -> Result<(), SpeechError> {
        let (size, secs, nanos) = file_fingerprint(media_path)?;
        fs::create_dir_all(&self.dir)?;
        let record = CachedTranscriptRecord {
            file_size: size,
            mtime_secs: secs,
            mtime_nanos: nanos,
            transcript: transcript.clone(),
        };
        let cache_path = self.cache_file_for(media_path);
        let tmp_path = cache_path.with_extension("json.tmp");
        let payload = serde_json::to_string_pretty(&record)
            .map_err(|e| SpeechError::Parse(e.to_string()))?;
        fs::write(&tmp_path, payload)?;
        fs::rename(&tmp_path, &cache_path)?;
        Ok(())
    }

    fn cache_file_for(&self, media_path: &Path) -> PathBuf {
        let canonical = fs::canonicalize(media_path).unwrap_or_else(|_| media_path.to_path_buf());
        let mut hasher = DefaultHasher::new();
        canonical.to_string_lossy().hash(&mut hasher);
        let key = hasher.finish();
        self.dir.join(format!("tr_{key:016x}.json"))
    }
}

fn file_fingerprint(path: &Path) -> Result<(u64, u64, u32), SpeechError> {
    let meta = fs::metadata(path)?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default();
    Ok((meta.len(), modified.as_secs(), modified.subsec_nanos()))
}

fn default_cache_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join("Library/Caches/CollieCut/transcripts");
    }
    #[cfg(target_os = "windows")]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join(r"CollieCut\Cache\transcripts");
    }
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        return PathBuf::from(xdg).join("colliecut/transcripts");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".cache/colliecut/transcripts");
    }
    std::env::temp_dir().join("colliecut_transcripts")
}
