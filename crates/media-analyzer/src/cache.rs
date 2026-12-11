//! Disk-backed atomic JSON cache keyed by source file fingerprint (`path|len|mtime_secs`).

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;

const FNV1A_64_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_OFFSET_ALT: u64 = 0x517c_c1b7_2722_0a95;
const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;
const FAST_HASH_CHUNK_BYTES: usize = 65_536;
const FAST_HASH_FULL_READ_LIMIT: u64 = (FAST_HASH_CHUNK_BYTES * 2) as u64;

#[inline]
fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
    }
    hash
}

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
    let hash = fnv1a_update(FNV1A_64_OFFSET, stamp.as_bytes());
    format!("{hash:016x}")
}

/// Computes a path-independent 128-bit (32 lowercase hex chars) fast content fingerprint.
///
/// Hashes `file_len.to_le_bytes()`, the first 64 KiB, and the last 64 KiB (reading the entire
/// file once when `file_len <= 131072`) using two independent 64-bit FNV-1a accumulators.
pub fn fast_content_hash(path: &Path) -> Result<String, std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();

    let mut h1 = FNV1A_64_OFFSET;
    let mut h2 = FNV1A_64_OFFSET_ALT;
    let mut feed = |bytes: &[u8]| {
        h1 = fnv1a_update(h1, bytes);
        h2 = fnv1a_update(h2, bytes);
    };

    feed(&len.to_le_bytes());

    if len <= FAST_HASH_FULL_READ_LIMIT {
        let mut buf = Vec::with_capacity(len as usize);
        file.read_to_end(&mut buf)?;
        feed(&buf);
    } else {
        let mut buf = vec![0u8; FAST_HASH_CHUNK_BYTES];
        file.read_exact(&mut buf)?;
        feed(&buf);

        file.seek(SeekFrom::End(-(FAST_HASH_CHUNK_BYTES as i64)))?;
        file.read_exact(&mut buf)?;
        feed(&buf);
    }

    Ok(format!("{h1:016x}{h2:016x}"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "colliecut-media-analyzer-test-{label}-{}-{seq}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create test temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_pattern_bytes(len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| ((i.wrapping_mul(31).wrapping_add(i >> 7)) & 0xff) as u8)
            .collect()
    }

    fn assert_lowercase_hex_32(hash: &str) {
        assert_eq!(hash.len(), 32, "expected 32 hex chars, got {hash:?}");
        assert!(
            hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "expected lowercase hex chars, got {hash:?}"
        );
        assert_ne!(
            &hash[..16],
            &hash[16..],
            "expected two independent 64-bit halves, got {hash:?}"
        );
    }

    #[test]
    fn fast_content_hash_is_path_independent_across_rename_and_copy() {
        let dir_a = TestDir::new("hash-a");
        let dir_b = TestDir::new("hash-b");

        let payload = make_pattern_bytes(200 * 1024);
        let orig = dir_a.path().join("original_clip.mp4");
        let copied = dir_b.path().join("renamed_subdir_copy.mov");

        std::fs::write(&orig, &payload).expect("write original file");
        std::fs::copy(&orig, &copied).expect("copy file");

        let h_orig = crate::fast_content_hash(&orig).expect("hash original");
        let h_copy = fast_content_hash(&copied).expect("hash copy");

        assert_lowercase_hex_32(&h_orig);
        assert_eq!(h_orig, h_copy);
        assert_ne!(file_fingerprint_hash(&orig), file_fingerprint_hash(&copied));

        let renamed = dir_b.path().join("moved_clip.mp4");
        std::fs::rename(&copied, &renamed).expect("rename file");
        let h_renamed = fast_content_hash(&renamed).expect("hash renamed");
        assert_eq!(h_orig, h_renamed);
    }

    #[test]
    fn fast_content_hash_detects_head_tail_and_length_changes() {
        let dir = TestDir::new("hash-mutations");
        let base_len = 200 * 1024;
        let base = make_pattern_bytes(base_len);

        let base_path = dir.path().join("base.bin");
        std::fs::write(&base_path, &base).expect("write base");
        let h_base = fast_content_hash(&base_path).expect("hash base");
        assert_lowercase_hex_32(&h_base);

        // Flip 1 byte in first 64 KiB.
        let mut head_flip = base.clone();
        head_flip[1234] ^= 0x01;
        let head_path = dir.path().join("head_flip.bin");
        std::fs::write(&head_path, &head_flip).expect("write head flip");
        let h_head = fast_content_hash(&head_path).expect("hash head flip");
        assert_ne!(h_base, h_head);

        // Flip 1 byte in last 64 KiB.
        let mut tail_flip = base.clone();
        tail_flip[base_len - 500] ^= 0x80;
        let tail_path = dir.path().join("tail_flip.bin");
        std::fs::write(&tail_path, &tail_flip).expect("write tail flip");
        let h_tail = fast_content_hash(&tail_path).expect("hash tail flip");
        assert_ne!(h_base, h_tail);
        assert_ne!(h_head, h_tail);

        // Append 1 byte.
        let mut appended = base.clone();
        appended.push(0x42);
        let append_path = dir.path().join("appended.bin");
        std::fs::write(&append_path, &appended).expect("write appended");
        let h_append = fast_content_hash(&append_path).expect("hash appended");
        assert_ne!(h_base, h_append);

        // Small files (<= 128 KiB), including 0-byte empty file and exact 128 KiB boundary.
        let empty_path = dir.path().join("empty.bin");
        std::fs::write(&empty_path, []).expect("write empty");
        let h_empty_1 = fast_content_hash(&empty_path).expect("hash empty 1");
        let h_empty_2 = fast_content_hash(&empty_path).expect("hash empty 2");
        assert_lowercase_hex_32(&h_empty_1);
        assert_eq!(h_empty_1, h_empty_2);

        let small_path = dir.path().join("small.bin");
        std::fs::write(&small_path, make_pattern_bytes(4096)).expect("write small");
        let h_small_1 = fast_content_hash(&small_path).expect("hash small 1");
        let h_small_2 = fast_content_hash(&small_path).expect("hash small 2");
        assert_lowercase_hex_32(&h_small_1);
        assert_eq!(h_small_1, h_small_2);
        assert_ne!(h_empty_1, h_small_1);

        let exact_128k_path = dir.path().join("exact_128k.bin");
        std::fs::write(&exact_128k_path, make_pattern_bytes(128 * 1024)).expect("write 128k");
        let h_128k_1 = fast_content_hash(&exact_128k_path).expect("hash 128k 1");
        let h_128k_2 = fast_content_hash(&exact_128k_path).expect("hash 128k 2");
        assert_lowercase_hex_32(&h_128k_1);
        assert_eq!(h_128k_1, h_128k_2);

        let over_128k_path = dir.path().join("over_128k.bin");
        std::fs::write(&over_128k_path, make_pattern_bytes(128 * 1024 + 1)).expect("write 128k+1");
        let h_over_128k = fast_content_hash(&over_128k_path).expect("hash 128k+1");
        assert_lowercase_hex_32(&h_over_128k);
        assert_ne!(h_128k_1, h_over_128k);

        // Missing file returns NotFound.
        let missing = dir.path().join("does_not_exist.bin");
        let err = fast_content_hash(&missing).expect_err("missing file must error");
        assert_eq!(err.kind(), ErrorKind::NotFound);
    }
}
