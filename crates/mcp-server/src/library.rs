//! Local SQLite global asset library, cross-platform customizable default directory,
//! and path-independent content-hash asset memory (`asset_library.sqlite`).
//!
//! Strictly decoupled from `media_notes.sqlite` (`notes.rs`): stores zero-copy directory roots,
//! incremental media indexes (`file_key`), FTS5 + CJK `LIKE` search, and permanent per-content
//! memory (`delogos`, `ranges`, `mood_tags`, `notes`) keyed by `media_analyzer::fast_content_hash`.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use media_analyzer::{fast_content_hash, file_fingerprint_hash, tag_media_file};
use media_engine::{DecodeBackend, probe_media};
use project_model::{DelogoRegion, MediaKind};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value as SqlValue};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Environment variable overriding the SQLite database file path.
pub const ENV_LIBRARY_DB: &str = "COLLIECUT_LIBRARY_DB";

/// Environment variable overriding the default asset library directory.
pub const ENV_LIBRARY_DIR: &str = "COLLIECUT_LIBRARY_DIR";

const SETTING_DEFAULT_LIBRARY_DIR: &str = "default_library_dir";
const DEFAULT_SEARCH_LIMIT: usize = 50;
const MAX_SEARCH_LIMIT: usize = 500;
const MAX_SCAN_DEPTH: usize = 8;
const MAX_DELOGO_REGIONS: usize = 4;
const RANGE_MATCH_TOLERANCE_SECS: f64 = 0.05;
const DEFAULT_IMAGE_DURATION_US: i64 = 5_000_000;

/// Errors returned by [`AssetLibraryStore`].
#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("ambiguous library URI '{uri}'; matches: {}", candidates.join(", "))]
    AmbiguousUri {
        uri: String,
        candidates: Vec<String>,
    },
}

/// Target operating system used for deterministic default-path resolution helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetPlatform {
    MacOs,
    Windows,
    Linux,
}

/// Environment snapshot for pure cross-platform default-path resolution.
#[derive(Debug, Clone, Default)]
pub struct PlatformEnv<'a> {
    pub home: Option<&'a str>,
    pub userprofile: Option<&'a str>,
    pub homedrive: Option<&'a str>,
    pub homepath: Option<&'a str>,
    pub xdg_videos_dir: Option<&'a str>,
}

/// Where the currently effective default library directory came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultDirSource {
    Env,
    Custom,
    OsDefault,
}

impl DefaultDirSource {
    /// Returns the canonical snake_case identifier (`"env"`, `"custom"`, or `"os_default"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Custom => "custom",
            Self::OsDefault => "os_default",
        }
    }
}

/// Configuration summary returned by [`AssetLibraryStore::config_report`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryConfigReport {
    pub default_dir: String,
    pub source: DefaultDirSource,
    pub os_default_dir: String,
    pub db_path: String,
    pub roots: Vec<LibraryRoot>,
}

/// A zero-copy registered local directory root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryRoot {
    pub id: i64,
    pub path: String,
    pub label: String,
    pub added_at: i64,
    pub item_count: usize,
}

/// A remembered favorite subclip range inside a media file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryClipRange {
    pub start: f64,
    pub end: f64,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mood: Option<String>,
}

/// Path-independent memory persisted for a media file's `fast_content_hash`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetMemory {
    pub content_hash: String,
    pub delogos: Vec<DelogoRegion>,
    pub ranges: Vec<LibraryClipRange>,
    pub mood_tags: Vec<String>,
    pub notes: String,
    pub updated_at: i64,
}

/// Partial update applied by [`AssetLibraryStore::remember_asset`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetMemoryUpdate {
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub replace_tags: bool,
    #[serde(default)]
    pub clear_tags: bool,
    pub notes: Option<String>,
    pub delogos: Option<Vec<DelogoRegion>>,
    #[serde(default)]
    pub clear_delogos: bool,
    pub ranges: Option<Vec<LibraryClipRange>>,
    #[serde(default)]
    pub replace_ranges: bool,
    #[serde(default)]
    pub clear_ranges: bool,
}

/// An indexed media file joined with its content-hash [`AssetMemory`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItem {
    pub id: i64,
    pub path: String,
    pub root_label: String,
    pub content_hash: String,
    pub name: String,
    pub media_kind: String,
    pub width: u32,
    pub height: u32,
    pub duration_sec: f64,
    pub fps: f64,
    pub orientation: String,
    pub auto_tags: Vec<String>,
    pub mood_tags: Vec<String>,
    pub notes: String,
    pub delogos: Vec<DelogoRegion>,
    pub ranges: Vec<LibraryClipRange>,
    pub missing: bool,
}

fn default_search_limit() -> usize {
    DEFAULT_SEARCH_LIMIT
}

/// Query filters for [`AssetLibraryStore::search`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibrarySearchQuery {
    pub query: Option<String>,
    pub orientation: Option<String>,
    pub kind: Option<String>,
    pub tag: Option<String>,
    pub min_duration: Option<f64>,
    pub max_duration: Option<f64>,
    #[serde(default)]
    pub has_delogo: bool,
    #[serde(default)]
    pub include_missing: bool,
    #[serde(default = "default_search_limit")]
    pub limit: usize,
}

impl Default for LibrarySearchQuery {
    fn default() -> Self {
        Self {
            query: None,
            orientation: None,
            kind: None,
            tag: None,
            min_duration: None,
            max_duration: None,
            has_delogo: false,
            include_missing: false,
            limit: DEFAULT_SEARCH_LIMIT,
        }
    }
}

/// Summary report returned by [`AssetLibraryStore::scan`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryScanReport {
    pub roots_scanned: usize,
    pub scanned_files: usize,
    pub indexed_new_or_updated: usize,
    pub skipped_unchanged: usize,
    pub marked_missing: usize,
    pub errors: Vec<String>,
}

/// Pure helper resolving the OS default library directory for a given platform and env snapshot.
pub fn os_default_library_dir_for(platform: TargetPlatform, env: &PlatformEnv<'_>) -> PathBuf {
    fn non_empty(opt: Option<&str>) -> Option<&str> {
        opt.map(str::trim).filter(|s| !s.is_empty())
    }

    match platform {
        TargetPlatform::MacOs => {
            if let Some(home) = non_empty(env.home) {
                let base = home.trim_end_matches('/');
                return PathBuf::from(format!("{base}/Movies/CollieCut/Library"));
            }
        }
        TargetPlatform::Windows => {
            let base = non_empty(env.userprofile)
                .map(str::to_string)
                .or_else(|| {
                    let drive = non_empty(env.homedrive);
                    let path = non_empty(env.homepath);
                    match (drive, path) {
                        (Some(d), Some(p)) => Some(format!("{d}{p}")),
                        (None, Some(p)) => Some(p.to_string()),
                        _ => None,
                    }
                })
                .or_else(|| non_empty(env.home).map(str::to_string));

            if let Some(base) = base {
                let cleaned = normalize_windows_path_str(&strip_verbatim_prefix_str(&base));
                let trimmed = cleaned.trim_end_matches('\\');
                return PathBuf::from(format!(r"{trimmed}\Videos\CollieCut\Library"));
            }
        }
        TargetPlatform::Linux => {
            if let Some(xdg_videos) = non_empty(env.xdg_videos_dir) {
                let base = xdg_videos.trim_end_matches('/');
                return PathBuf::from(format!("{base}/CollieCut/Library"));
            }
            if let Some(home) = non_empty(env.home) {
                let base = home.trim_end_matches('/');
                return PathBuf::from(format!("{base}/Videos/CollieCut/Library"));
            }
        }
    }

    std::env::temp_dir().join("CollieCut").join("Library")
}

/// Returns the current operating system's default asset library directory.
pub fn os_default_library_dir() -> PathBuf {
    let home = std::env::var("HOME").ok();
    let userprofile = std::env::var("USERPROFILE").ok();
    let homedrive = std::env::var("HOMEDRIVE").ok();
    let homepath = std::env::var("HOMEPATH").ok();
    let xdg_videos_dir = std::env::var("XDG_VIDEOS_DIR").ok();

    let env = PlatformEnv {
        home: home.as_deref(),
        userprofile: userprofile.as_deref(),
        homedrive: homedrive.as_deref(),
        homepath: homepath.as_deref(),
        xdg_videos_dir: xdg_videos_dir.as_deref(),
    };

    #[cfg(target_os = "macos")]
    let platform = TargetPlatform::MacOs;
    #[cfg(target_os = "windows")]
    let platform = TargetPlatform::Windows;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let platform = TargetPlatform::Linux;

    os_default_library_dir_for(platform, &env)
}

/// Returns the default OS app-data SQLite path (`CollieCut/asset_library.sqlite`),
/// honoring `COLLIECUT_LIBRARY_DB` when set and non-empty.
pub fn default_library_db_path() -> PathBuf {
    if let Ok(env_db) = std::env::var(ENV_LIBRARY_DB) {
        let trimmed = env_db.trim();
        if !trimmed.is_empty() {
            return normalize_library_path(Path::new(trimmed));
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library/Application Support/CollieCut/asset_library.sqlite");
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(app_data) = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()))
        {
            return PathBuf::from(app_data)
                .join("CollieCut")
                .join("asset_library.sqlite");
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("CollieCut/asset_library.sqlite");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join(".local/share/CollieCut/asset_library.sqlite");
        }
    }

    std::env::temp_dir()
        .join("CollieCut")
        .join("asset_library.sqlite")
}

/// Resolves the effective global asset library directory (`COLLIECUT_LIBRARY_DIR` env >
/// persisted custom setting in `asset_library.sqlite` > normalized OS default) without
/// creating an empty SQLite database file if none exists yet.
pub fn effective_library_dir_readonly() -> PathBuf {
    if let Ok(env_val) = std::env::var(ENV_LIBRARY_DIR) {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            return normalize_library_path(Path::new(trimmed));
        }
    }
    if default_library_db_path().is_file()
        && let Ok(store) = AssetLibraryStore::open_default()
        && let Ok((dir, _)) = store.effective_default_dir()
    {
        return dir;
    }
    normalize_library_path(&os_default_library_dir())
}

fn ensure_non_empty_path(path: &Path, label: &str) -> Result<(), LibraryError> {
    if path.as_os_str().is_empty() || path.to_str().is_some_and(|s| s.trim().is_empty()) {
        return Err(LibraryError::InvalidInput(format!(
            "{label} cannot be empty"
        )));
    }
    Ok(())
}

fn strip_verbatim_prefix_str(raw: &str) -> String {
    if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    raw.to_string()
}

fn is_windows_drive_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_windows_unc_path(s: &str) -> bool {
    s.starts_with(r"\\")
}

fn is_windows_style_path(s: &str) -> bool {
    is_windows_drive_path(s) || is_windows_unc_path(s)
}

fn normalize_windows_path_str(raw: &str) -> String {
    let stripped = strip_verbatim_prefix_str(raw);
    let unified = stripped.replace('/', r"\");

    if let Some(rest) = unified.strip_prefix(r"\\") {
        let raw_parts: Vec<&str> = rest.split('\\').filter(|p| !p.is_empty()).collect();
        if raw_parts.len() < 2 {
            return format!(r"\\{}", raw_parts.join(r"\"));
        }
        let server = raw_parts[0];
        let share = raw_parts[1];
        let mut tail: Vec<&str> = Vec::new();
        for seg in &raw_parts[2..] {
            match *seg {
                "." => {}
                ".." => {
                    tail.pop();
                }
                other => tail.push(other),
            }
        }
        let mut out = format!(r"\\{server}\{share}");
        for seg in tail {
            out.push('\\');
            out.push_str(seg);
        }
        return out;
    }

    if is_windows_drive_path(&unified) {
        let drive = (unified.as_bytes()[0] as char).to_ascii_uppercase();
        let after_colon = &unified[2..];
        let is_rooted = after_colon.starts_with('\\');
        let mut parts: Vec<&str> = Vec::new();
        for seg in after_colon.split('\\') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                parts.pop();
            } else {
                parts.push(seg);
            }
        }
        if parts.is_empty() {
            return if is_rooted {
                format!(r"{drive}:\")
            } else {
                format!("{drive}:")
            };
        }
        return if is_rooted {
            format!(r"{drive}:\{}", parts.join(r"\"))
        } else {
            format!(r"{drive}:{}", parts.join(r"\"))
        };
    }

    unified
}

fn current_user_home() -> Option<String> {
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return Some(home);
    }
    if let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        return Some(profile);
    }
    match (
        std::env::var("HOMEDRIVE").ok(),
        std::env::var("HOMEPATH").ok(),
    ) {
        (Some(d), Some(p)) if !d.trim().is_empty() && !p.trim().is_empty() => {
            Some(format!("{d}{p}"))
        }
        _ => None,
    }
}

fn expand_tilde(raw: &str) -> String {
    if raw == "~" {
        return current_user_home().unwrap_or_else(|| raw.to_string());
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix(r"~\"))
        && let Some(home) = current_user_home()
    {
        if is_windows_style_path(&home) {
            let trimmed_home = home.trim_end_matches(['\\', '/']);
            let win_rest = rest.replace('/', r"\");
            return format!(r"{trimmed_home}\{win_rest}");
        }
        let trimmed_home = home.trim_end_matches('/');
        let posix_rest = rest.replace('\\', "/");
        return format!("{trimmed_home}/{posix_rest}");
    }
    raw.to_string()
}

fn lexical_normalize_native(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {
                    // Never push `..` onto a root/prefix path (e.g., `/../foo` -> `/foo`).
                }
                Some(Component::ParentDir | Component::CurDir) | None => {
                    out.push(comp.as_os_str());
                }
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn canonicalize_deepest_ancestor(abs: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(abs) {
        return PathBuf::from(strip_verbatim_prefix_str(&canon.to_string_lossy()));
    }

    let mut cur = abs.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while let Some(name) = cur.file_name() {
        tail.push(name.to_os_string());
        if !cur.pop() {
            break;
        }
        if let Ok(canon) = std::fs::canonicalize(&cur) {
            let mut resolved = PathBuf::from(strip_verbatim_prefix_str(&canon.to_string_lossy()));
            for part in tail.into_iter().rev() {
                resolved.push(part);
            }
            return lexical_normalize_native(&resolved);
        }
    }

    lexical_normalize_native(abs)
}

/// Expands `~/` / `~\`, strips Windows `\\?\` / `\\?\UNC\` verbatim prefixes, and cleans separators.
pub fn normalize_library_path(raw: &Path) -> PathBuf {
    let raw_str = raw.to_string_lossy();
    let expanded = expand_tilde(&strip_verbatim_prefix_str(&raw_str));

    if is_windows_style_path(&expanded) {
        let cleaned = normalize_windows_path_str(&expanded);
        #[cfg(windows)]
        {
            let p = PathBuf::from(&cleaned);
            let resolved = canonicalize_deepest_ancestor(&p);
            return PathBuf::from(normalize_windows_path_str(&resolved.to_string_lossy()));
        }
        #[cfg(not(windows))]
        {
            return PathBuf::from(cleaned);
        }
    }

    let p = PathBuf::from(&expanded);
    let abs = lexical_normalize_native(&if p.is_absolute() {
        p
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    });
    let resolved = canonicalize_deepest_ancestor(&abs);
    let resolved_str = resolved.to_string_lossy();
    if is_windows_style_path(&resolved_str) {
        PathBuf::from(normalize_windows_path_str(&resolved_str))
    } else if resolved_str.len() > 1 {
        PathBuf::from(resolved_str.trim_end_matches('/'))
    } else {
        resolved
    }
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn canonical_compare_form(path: &str) -> (String, bool) {
    let stripped = strip_verbatim_prefix_str(path);
    if is_windows_style_path(&stripped) {
        let norm = normalize_windows_path_str(&stripped);
        let trimmed = if norm.len() > 3 && norm.ends_with('\\') {
            norm.trim_end_matches('\\').to_string()
        } else {
            norm
        };
        (trimmed.to_ascii_lowercase(), true)
    } else {
        let trimmed = if stripped.len() > 1 {
            stripped.trim_end_matches('/').to_string()
        } else {
            stripped
        };
        (trimmed, false)
    }
}

/// Returns `true` if `a` and `b` denote the same normalized library path.
pub(crate) fn same_library_path(a: &str, b: &str) -> bool {
    let (ca, wa) = canonical_compare_form(a);
    let (cb, wb) = canonical_compare_form(b);
    wa == wb && ca == cb
}

/// Returns `true` if `child` is equal to `parent` or strictly nested beneath `parent`,
/// handling both POSIX `/` and Windows `\` (case-insensitive) boundaries without prefix false positives.
pub(crate) fn is_same_or_subpath(child: &str, parent: &str) -> bool {
    let (c, c_win) = canonical_compare_form(child);
    let (p, p_win) = canonical_compare_form(parent);
    if c_win != p_win {
        return false;
    }
    if c == p {
        return true;
    }
    let sep = if p_win { b'\\' } else { b'/' };
    if p.as_bytes().last() == Some(&sep) {
        return c.starts_with(&p);
    }
    c.starts_with(&p) && c.as_bytes().get(p.len()) == Some(&sep)
}

/// Persistent SQLite global asset library and content-hash asset memory store.
pub struct AssetLibraryStore {
    conn: Connection,
    db_path: PathBuf,
    env_default_dir_override: Option<Option<PathBuf>>,
    os_default_dir_override: Option<PathBuf>,
}

impl AssetLibraryStore {
    /// Opens (and initializes if needed) a file-backed SQLite database at `path`.
    pub fn open(path: &Path) -> Result<Self, LibraryError> {
        let norm_path = normalize_library_path(path);
        if let Some(parent) = norm_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&norm_path)?;
        let _ = conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        );
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let store = Self {
            conn,
            db_path: norm_path,
            env_default_dir_override: None,
            os_default_dir_override: None,
        };
        store.init_schema()?;
        Ok(store)
    }

    /// Opens the OS-standard `CollieCut/asset_library.sqlite` database (or `COLLIECUT_LIBRARY_DB`).
    pub fn open_default() -> Result<Self, LibraryError> {
        Self::open(&default_library_db_path())
    }

    /// Opens an ephemeral in-memory SQLite database (ideal for unit/integration tests).
    pub fn open_in_memory() -> Result<Self, LibraryError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let store = Self {
            conn,
            db_path: PathBuf::from(":memory:"),
            env_default_dir_override: None,
            os_default_dir_override: None,
        };
        store.init_schema()?;
        Ok(store)
    }

    /// Overrides `COLLIECUT_LIBRARY_DIR` lookup for this store instance (test helper; avoids mutating process env).
    pub fn with_env_dir_override(mut self, dir: Option<PathBuf>) -> Self {
        self.env_default_dir_override = Some(dir);
        self
    }

    /// Overrides OS default directory resolution for this store instance (test helper).
    pub fn with_os_default_dir_override(mut self, dir: PathBuf) -> Self {
        self.os_default_dir_override = Some(dir);
        self
    }

    fn init_schema(&self) -> Result<(), LibraryError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS library_settings (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL,
                 updated_at INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS library_roots (
                 id INTEGER PRIMARY KEY,
                 path TEXT UNIQUE NOT NULL,
                 label TEXT NOT NULL,
                 added_at INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS asset_memory (
                 content_hash TEXT PRIMARY KEY,
                 delogos_json TEXT NOT NULL,
                 ranges_json TEXT NOT NULL,
                 mood_tags_json TEXT NOT NULL,
                 notes TEXT NOT NULL,
                 updated_at INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS library_items (
                 id INTEGER PRIMARY KEY,
                 path TEXT UNIQUE NOT NULL,
                 root_id INTEGER NOT NULL REFERENCES library_roots(id) ON DELETE CASCADE,
                 root_label TEXT NOT NULL,
                 content_hash TEXT NOT NULL,
                 file_key TEXT NOT NULL,
                 name TEXT NOT NULL,
                 media_kind TEXT NOT NULL,
                 width INTEGER NOT NULL,
                 height INTEGER NOT NULL,
                 duration_us INTEGER NOT NULL,
                 fps REAL NOT NULL,
                 orientation TEXT NOT NULL,
                 auto_tags_json TEXT NOT NULL,
                 searchable_text TEXT NOT NULL,
                 missing INTEGER NOT NULL DEFAULT 0,
                 fast_only INTEGER NOT NULL DEFAULT 0,
                 indexed_at INTEGER NOT NULL
             );

             CREATE INDEX IF NOT EXISTS idx_library_items_root ON library_items(root_id);
             CREATE INDEX IF NOT EXISTS idx_library_items_hash ON library_items(content_hash);
             CREATE INDEX IF NOT EXISTS idx_library_items_name ON library_items(name COLLATE NOCASE);

             CREATE VIRTUAL TABLE IF NOT EXISTS library_items_fts USING fts5(
                 name,
                 root_label,
                 searchable_text,
                 content='library_items',
                 content_rowid='id'
             );

             CREATE TRIGGER IF NOT EXISTS library_items_ai AFTER INSERT ON library_items BEGIN
                 INSERT INTO library_items_fts(rowid, name, root_label, searchable_text)
                 VALUES (new.id, new.name, new.root_label, new.searchable_text);
             END;

             CREATE TRIGGER IF NOT EXISTS library_items_ad AFTER DELETE ON library_items BEGIN
                 INSERT INTO library_items_fts(library_items_fts, rowid, name, root_label, searchable_text)
                 VALUES ('delete', old.id, old.name, old.root_label, old.searchable_text);
             END;

             CREATE TRIGGER IF NOT EXISTS library_items_au AFTER UPDATE ON library_items BEGIN
                 INSERT INTO library_items_fts(library_items_fts, rowid, name, root_label, searchable_text)
                 VALUES ('delete', old.id, old.name, old.root_label, old.searchable_text);
                 INSERT INTO library_items_fts(rowid, name, root_label, searchable_text)
                 VALUES (new.id, new.name, new.root_label, new.searchable_text);
             END;",
        )?;
        self.ensure_fast_only_column()?;
        Ok(())
    }

    fn ensure_fast_only_column(&self) -> Result<(), LibraryError> {
        let mut stmt = self.conn.prepare("PRAGMA table_info(library_items)")?;
        let has_fast_only = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .any(|col| col == "fast_only");
        drop(stmt);

        if !has_fast_only {
            self.conn.execute(
                "ALTER TABLE library_items ADD COLUMN fast_only INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        Ok(())
    }

    fn effective_os_default_dir(&self) -> PathBuf {
        let raw = self
            .os_default_dir_override
            .clone()
            .unwrap_or_else(os_default_library_dir);
        normalize_library_path(&raw)
    }

    /// Resolves the effective default library directory according to precedence:
    /// `COLLIECUT_LIBRARY_DIR` env > persisted custom setting > OS default.
    pub fn effective_default_dir(&self) -> Result<(PathBuf, DefaultDirSource), LibraryError> {
        match &self.env_default_dir_override {
            Some(Some(override_path)) => {
                return Ok((normalize_library_path(override_path), DefaultDirSource::Env));
            }
            Some(None) => {}
            None => {
                if let Ok(env_val) = std::env::var(ENV_LIBRARY_DIR) {
                    let trimmed = env_val.trim();
                    if !trimmed.is_empty() {
                        return Ok((
                            normalize_library_path(Path::new(trimmed)),
                            DefaultDirSource::Env,
                        ));
                    }
                }
            }
        }

        let custom: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM library_settings WHERE key = ?1",
                params![SETTING_DEFAULT_LIBRARY_DIR],
                |row| row.get(0),
            )
            .optional()?;

        if let Some(val) = custom {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok((
                    normalize_library_path(Path::new(trimmed)),
                    DefaultDirSource::Custom,
                ));
            }
        }

        Ok((self.effective_os_default_dir(), DefaultDirSource::OsDefault))
    }

    /// Returns the current default directory configuration, DB path, and registered roots.
    pub fn config_report(&self) -> Result<LibraryConfigReport, LibraryError> {
        let (default_dir, source) = self.effective_default_dir()?;
        let os_default = self.effective_os_default_dir();
        let roots = self.list_roots()?;
        Ok(LibraryConfigReport {
            default_dir: path_to_string(&default_dir),
            source,
            os_default_dir: path_to_string(&os_default),
            db_path: path_to_string(&self.db_path),
            roots,
        })
    }

    /// Sets a custom default library directory (creating it if needed), persists it in
    /// `library_settings`, and auto-registers it in `library_roots` while preserving existing roots.
    pub fn set_default_dir(&self, dir: &Path) -> Result<LibraryConfigReport, LibraryError> {
        ensure_non_empty_path(dir, "default library directory")?;
        let norm = normalize_library_path(dir);
        if norm.exists() && !norm.is_dir() {
            return Err(LibraryError::InvalidInput(format!(
                "path '{}' exists and is not a directory",
                norm.display()
            )));
        }
        std::fs::create_dir_all(&norm)?;
        let norm = normalize_library_path(&norm);
        let norm_str = path_to_string(&norm);
        let now = now_unix_secs();

        self.conn.execute(
            "INSERT INTO library_settings (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                 value = excluded.value,
                 updated_at = excluded.updated_at",
            params![SETTING_DEFAULT_LIBRARY_DIR, &norm_str, now],
        )?;

        self.add_root(Some(&norm), None)?;
        self.config_report()
    }

    /// Clears any persisted custom default directory so resolution falls back to OS default (or env).
    pub fn reset_default_dir(&self) -> Result<LibraryConfigReport, LibraryError> {
        self.conn.execute(
            "DELETE FROM library_settings WHERE key = ?1",
            params![SETTING_DEFAULT_LIBRARY_DIR],
        )?;
        self.config_report()
    }

    /// Registers a directory root (defaulting to `effective_default_dir()` when `dir` is `None`).
    ///
    /// - If `dir` is already inside an existing registered parent root, returns that parent root.
    /// - If `dir` is an ancestor of existing child roots, inserts `dir` and re-parents all child
    ///   `library_items` inside a transaction before removing the redundant child roots.
    pub fn add_root(
        &self,
        dir: Option<&Path>,
        label: Option<&str>,
    ) -> Result<LibraryRoot, LibraryError> {
        let target = match dir {
            Some(d) => {
                ensure_non_empty_path(d, "root directory path")?;
                let norm = normalize_library_path(d);
                if !norm.exists() {
                    return Err(LibraryError::NotFound(format!(
                        "directory does not exist: {}",
                        norm.display()
                    )));
                }
                if !norm.is_dir() {
                    return Err(LibraryError::InvalidInput(format!(
                        "path is not a directory: {}",
                        norm.display()
                    )));
                }
                norm
            }
            None => {
                let (default_dir, _) = self.effective_default_dir()?;
                if default_dir.exists() && !default_dir.is_dir() {
                    return Err(LibraryError::InvalidInput(format!(
                        "default library path is not a directory: {}",
                        default_dir.display()
                    )));
                }
                std::fs::create_dir_all(&default_dir)?;
                normalize_library_path(&default_dir)
            }
        };

        let norm_str = path_to_string(&target);
        let derived_label = label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                target
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Library")
                    .to_string()
            });

        let existing_roots = self.list_roots()?;

        // 1. Check if `target` is equal to or nested inside an existing root.
        for existing in &existing_roots {
            if is_same_or_subpath(&norm_str, &existing.path) {
                if same_library_path(&norm_str, &existing.path)
                    && let Some(explicit_label) = label.map(str::trim).filter(|s| !s.is_empty())
                    && explicit_label != existing.label
                {
                    let tx = self.conn.unchecked_transaction()?;
                    tx.execute(
                        "UPDATE library_roots SET label = ?1 WHERE id = ?2",
                        params![explicit_label, existing.id],
                    )?;
                    relabel_items_for_root(&tx, existing.id, existing.id, explicit_label)?;
                    tx.commit()?;
                    return self.get_root_by_id(existing.id);
                }
                return Ok(existing.clone());
            }
        }

        // 2. Check if `target` is an ancestor of existing child roots -> re-parent cleanly.
        let child_roots: Vec<LibraryRoot> = existing_roots
            .into_iter()
            .filter(|r| {
                is_same_or_subpath(&r.path, &norm_str) && !same_library_path(&r.path, &norm_str)
            })
            .collect();

        let now = now_unix_secs();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO library_roots (path, label, added_at) VALUES (?1, ?2, ?3)",
            params![&norm_str, &derived_label, now],
        )?;
        let new_root_id = tx.last_insert_rowid();

        for child in &child_roots {
            relabel_items_for_root(&tx, child.id, new_root_id, &derived_label)?;
            tx.execute("DELETE FROM library_roots WHERE id = ?1", params![child.id])?;
        }
        tx.commit()?;

        self.get_root_by_id(new_root_id)
    }

    /// Removes a registered root (cascading its `library_items` rows) without touching `asset_memory`.
    pub fn remove_root(&self, dir: &Path) -> Result<bool, LibraryError> {
        ensure_non_empty_path(dir, "root directory path")?;
        let norm_str = path_to_string(&normalize_library_path(dir));
        let roots = self.list_roots()?;
        let Some(target) = roots
            .into_iter()
            .find(|r| same_library_path(&r.path, &norm_str))
        else {
            return Ok(false);
        };
        let deleted = self.conn.execute(
            "DELETE FROM library_roots WHERE id = ?1",
            params![target.id],
        )?;
        Ok(deleted > 0)
    }

    /// Lists all registered roots with their active (non-missing) item counts.
    pub fn list_roots(&self) -> Result<Vec<LibraryRoot>, LibraryError> {
        let mut stmt = self.conn.prepare(
            "SELECT r.id, r.path, r.label, r.added_at,
                    (SELECT COUNT(*) FROM library_items i WHERE i.root_id = r.id AND i.missing = 0)
             FROM library_roots r
             ORDER BY r.added_at ASC, r.id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let count: i64 = row.get(4)?;
            Ok(LibraryRoot {
                id: row.get(0)?,
                path: row.get(1)?,
                label: row.get(2)?,
                added_at: row.get(3)?,
                item_count: count.max(0) as usize,
            })
        })?;
        let mut roots = Vec::new();
        for r in rows {
            roots.push(r?);
        }
        Ok(roots)
    }

    fn get_root_by_id(&self, id: i64) -> Result<LibraryRoot, LibraryError> {
        self.conn
            .query_row(
                "SELECT r.id, r.path, r.label, r.added_at,
                        (SELECT COUNT(*) FROM library_items i WHERE i.root_id = r.id AND i.missing = 0)
                 FROM library_roots r
                 WHERE r.id = ?1",
                params![id],
                |row| {
                    let count: i64 = row.get(4)?;
                    Ok(LibraryRoot {
                        id: row.get(0)?,
                        path: row.get(1)?,
                        label: row.get(2)?,
                        added_at: row.get(3)?,
                        item_count: count.max(0) as usize,
                    })
                },
            )
            .map_err(LibraryError::from)
    }

    /// Scans media files incrementally.
    ///
    /// - `dir == None`: scans all registered roots; if none exist yet, auto-registers and scans
    ///   `effective_default_dir()` (creating it if missing).
    /// - `dir == Some(d)`: auto-registers `d` if not covered by an existing root, then scans `d`.
    pub fn scan(&self, dir: Option<&Path>, fast: bool) -> Result<LibraryScanReport, LibraryError> {
        let mut report = LibraryScanReport::default();

        let targets: Vec<(LibraryRoot, PathBuf)> = match dir {
            None => {
                let mut roots = self.list_roots()?;
                if roots.is_empty() {
                    roots.push(self.add_root(None, None)?);
                }
                roots
                    .into_iter()
                    .map(|r| {
                        let scan_path = PathBuf::from(&r.path);
                        (r, scan_path)
                    })
                    .collect()
            }
            Some(explicit_dir) => {
                ensure_non_empty_path(explicit_dir, "scan directory path")?;
                let norm = normalize_library_path(explicit_dir);
                if !norm.exists() {
                    return Err(LibraryError::NotFound(format!(
                        "directory does not exist: {}",
                        norm.display()
                    )));
                }
                if !norm.is_dir() {
                    return Err(LibraryError::InvalidInput(format!(
                        "path is not a directory: {}",
                        norm.display()
                    )));
                }
                let norm_str = path_to_string(&norm);
                let covering = self
                    .list_roots()?
                    .into_iter()
                    .find(|r| is_same_or_subpath(&norm_str, &r.path));
                let root = match covering {
                    Some(r) => r,
                    None => self.add_root(Some(&norm), None)?,
                };
                vec![(root, norm)]
            }
        };

        for (root, scan_dir) in targets {
            report.roots_scanned += 1;
            let scan_dir_str = path_to_string(&scan_dir);

            if !scan_dir.exists() || !scan_dir.is_dir() {
                report.errors.push(format!(
                    "root directory unavailable (marked items missing): {}",
                    scan_dir.display()
                ));
                let marked = self.mark_unseen_missing(root.id, &scan_dir_str, &HashSet::new())?;
                report.marked_missing += marked;
                continue;
            }

            let mut discovered = Vec::new();
            collect_media_files(&scan_dir, 0, &mut discovered, &mut report.errors);
            discovered.sort();

            let mut seen_paths = HashSet::with_capacity(discovered.len());
            for file_path in discovered {
                let norm_file = normalize_library_path(&file_path);
                let norm_file_str = path_to_string(&norm_file);
                if !is_same_or_subpath(&norm_file_str, &root.path)
                    || !is_same_or_subpath(&norm_file_str, &scan_dir_str)
                {
                    continue;
                }
                if !seen_paths.insert(norm_file_str.clone()) {
                    continue;
                }
                report.scanned_files += 1;

                match self.index_file_under_root(&norm_file, &root, fast) {
                    Ok(IndexOutcome::SkippedUnchanged) => {
                        report.skipped_unchanged += 1;
                    }
                    Ok(IndexOutcome::IndexedOrRecovered) => {
                        report.indexed_new_or_updated += 1;
                    }
                    Err(err) => {
                        report
                            .errors
                            .push(format!("{}: {err}", norm_file.display()));
                    }
                }
            }

            let marked = self.mark_unseen_missing(root.id, &scan_dir_str, &seen_paths)?;
            report.marked_missing += marked;
        }

        Ok(report)
    }

    fn mark_unseen_missing(
        &self,
        root_id: i64,
        scan_dir_str: &str,
        seen_paths: &HashSet<String>,
    ) -> Result<usize, LibraryError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, path FROM library_items WHERE root_id = ?1 AND missing = 0")?;
        let rows = stmt.query_map(params![root_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;

        let mut to_mark = Vec::new();
        for row in rows {
            let (id, path) = row?;
            if is_same_or_subpath(&path, scan_dir_str) && !seen_paths.contains(&path) {
                to_mark.push(id);
            }
        }
        drop(stmt);

        for id in &to_mark {
            self.conn.execute(
                "UPDATE library_items SET missing = 1 WHERE id = ?1",
                params![id],
            )?;
        }
        Ok(to_mark.len())
    }

    /// Indexes a single media file (e.g., immediately after download), auto-registering a root
    /// if the file is not yet covered by any existing root.
    pub fn index_single_file(
        &self,
        path: &Path,
        fast: bool,
    ) -> Result<Option<LibraryItem>, LibraryError> {
        ensure_non_empty_path(path, "file path")?;
        let norm_file = normalize_library_path(path);
        if !norm_file.exists() || !norm_file.is_file() || !is_supported_media_file(&norm_file) {
            return Ok(None);
        }
        let norm_file_str = path_to_string(&norm_file);

        let root = match self
            .list_roots()?
            .into_iter()
            .find(|r| is_same_or_subpath(&norm_file_str, &r.path))
        {
            Some(r) => r,
            None => {
                let (default_dir, _) = self.effective_default_dir()?;
                let default_dir_str = path_to_string(&default_dir);
                if is_same_or_subpath(&norm_file_str, &default_dir_str) {
                    self.add_root(None, None)?
                } else {
                    let parent = norm_file.parent().ok_or_else(|| {
                        LibraryError::InvalidInput(format!(
                            "file has no parent directory: {}",
                            norm_file.display()
                        ))
                    })?;
                    self.add_root(Some(parent), None)?
                }
            }
        };

        self.index_file_under_root(&norm_file, &root, fast)?;
        self.load_item_by_path(&norm_file_str)
    }

    fn index_file_under_root(
        &self,
        norm_file: &Path,
        root: &LibraryRoot,
        fast: bool,
    ) -> Result<IndexOutcome, LibraryError> {
        let norm_file_str = path_to_string(norm_file);
        let file_key = file_fingerprint_hash(norm_file);

        let existing: Option<(i64, String, i64, i64)> = self
            .conn
            .query_row(
                "SELECT id, file_key, missing, fast_only FROM library_items WHERE path = ?1",
                params![&norm_file_str],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;

        if let Some((id, existing_key, missing, existing_fast_only)) = existing
            && existing_key == file_key
            && (fast || existing_fast_only == 0)
        {
            if missing == 0 {
                return Ok(IndexOutcome::SkippedUnchanged);
            }
            self.conn.execute(
                "UPDATE library_items SET missing = 0, indexed_at = ?1 WHERE id = ?2",
                params![now_unix_secs(), id],
            )?;
            return Ok(IndexOutcome::IndexedOrRecovered);
        }

        let content_hash = fast_content_hash(norm_file)?;
        let probed = probe_media_with_fallback(norm_file)?;
        let media_kind_str = media_kind_to_str(probed.kind);
        let orientation = classify_orientation(probed.kind, probed.width, probed.height);
        let name = norm_file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("media")
            .to_string();

        let mut auto_tags = extract_path_auto_tags(norm_file, Path::new(&root.path));
        if !fast
            && probed.kind != MediaKind::Audio
            && let Ok(report) = tag_media_file(
                norm_file,
                probed.kind,
                probed.duration_us,
                probed.width,
                probed.height,
                DecodeBackend::Software,
            )
        {
            merge_tags_case_insensitive(&mut auto_tags, report.tags.into_iter().map(|t| t.label));
        }

        let memory = self.lookup_memory_by_hash(&content_hash)?;
        let searchable_text =
            build_searchable_text(&name, &root.label, &auto_tags, memory.as_ref());
        let auto_tags_json = serde_json::to_string(&auto_tags)?;
        let fast_only: i64 = if fast { 1 } else { 0 };
        let indexed_at = now_unix_secs();

        self.conn.execute(
            "INSERT INTO library_items (
                 path, root_id, root_label, content_hash, file_key, name,
                 media_kind, width, height, duration_us, fps, orientation,
                 auto_tags_json, searchable_text, missing, fast_only, indexed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 0, ?15, ?16)
             ON CONFLICT(path) DO UPDATE SET
                 root_id = excluded.root_id,
                 root_label = excluded.root_label,
                 content_hash = excluded.content_hash,
                 file_key = excluded.file_key,
                 name = excluded.name,
                 media_kind = excluded.media_kind,
                 width = excluded.width,
                 height = excluded.height,
                 duration_us = excluded.duration_us,
                 fps = excluded.fps,
                 orientation = excluded.orientation,
                 auto_tags_json = excluded.auto_tags_json,
                 searchable_text = excluded.searchable_text,
                 missing = 0,
                 fast_only = excluded.fast_only,
                 indexed_at = excluded.indexed_at",
            params![
                &norm_file_str,
                root.id,
                &root.label,
                &content_hash,
                &file_key,
                &name,
                media_kind_str,
                probed.width as i64,
                probed.height as i64,
                probed.duration_us,
                probed.fps,
                orientation,
                &auto_tags_json,
                &searchable_text,
                fast_only,
                indexed_at,
            ],
        )?;

        Ok(IndexOutcome::IndexedOrRecovered)
    }

    /// Saves or merges path-independent asset memory keyed by `fast_content_hash(path)` and
    /// immediately refreshes `searchable_text` on all matching `library_items` rows.
    pub fn remember_asset(
        &self,
        path: &Path,
        update: &AssetMemoryUpdate,
    ) -> Result<AssetMemory, LibraryError> {
        ensure_non_empty_path(path, "asset path")?;
        let norm = normalize_library_path(path);
        let content_hash = fast_content_hash(&norm)?;

        let validated_ranges = if update.clear_ranges {
            None
        } else if let Some(ranges) = &update.ranges {
            Some(validate_ranges(ranges)?)
        } else {
            None
        };

        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;

        let mut memory = load_memory_by_hash(&tx, &content_hash)?.unwrap_or_else(|| AssetMemory {
            content_hash: content_hash.clone(),
            delogos: Vec::new(),
            ranges: Vec::new(),
            mood_tags: Vec::new(),
            notes: String::new(),
            updated_at: 0,
        });

        // delogos
        if update.clear_delogos {
            memory.delogos.clear();
        } else if let Some(delogos) = &update.delogos {
            memory.delogos = sanitize_delogos(delogos);
        }

        // notes
        if let Some(notes) = &update.notes {
            memory.notes = notes.trim().to_string();
        }

        // tags (mood_tags)
        if update.clear_tags {
            memory.mood_tags.clear();
        } else if let Some(tags) = &update.tags {
            if update.replace_tags {
                let mut next = Vec::new();
                merge_tags_case_insensitive(&mut next, tags.iter().cloned());
                memory.mood_tags = next;
            } else {
                merge_tags_case_insensitive(&mut memory.mood_tags, tags.iter().cloned());
            }
        }

        // ranges
        if update.clear_ranges {
            memory.ranges.clear();
        } else if let Some(validated) = validated_ranges {
            if update.replace_ranges {
                let mut next = Vec::new();
                upsert_ranges(&mut next, validated);
                memory.ranges = next;
            } else {
                upsert_ranges(&mut memory.ranges, validated);
            }
        }

        memory.updated_at = now_unix_secs();

        let delogos_json = serde_json::to_string(&memory.delogos)?;
        let ranges_json = serde_json::to_string(&memory.ranges)?;
        let mood_tags_json = serde_json::to_string(&memory.mood_tags)?;

        tx.execute(
            "INSERT INTO asset_memory (
                 content_hash, delogos_json, ranges_json, mood_tags_json, notes, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(content_hash) DO UPDATE SET
                 delogos_json = excluded.delogos_json,
                 ranges_json = excluded.ranges_json,
                 mood_tags_json = excluded.mood_tags_json,
                 notes = excluded.notes,
                 updated_at = excluded.updated_at",
            params![
                &memory.content_hash,
                &delogos_json,
                &ranges_json,
                &mood_tags_json,
                &memory.notes,
                memory.updated_at,
            ],
        )?;

        refresh_searchable_text_for_hash(&tx, &memory)?;
        tx.commit()?;

        Ok(memory)
    }

    /// Looks up path-independent memory for `path` via `fast_content_hash`.
    /// If `path` is missing on disk, falls back to any indexed `content_hash` for that path.
    pub fn lookup_memory_by_path(&self, path: &Path) -> Result<Option<AssetMemory>, LibraryError> {
        let norm = normalize_library_path(path);
        match fast_content_hash(&norm) {
            Ok(hash) => self.lookup_memory_by_hash(&hash),
            Err(io_err) if io_err.kind() == std::io::ErrorKind::NotFound => {
                let norm_str = path_to_string(&norm);
                let cached_hash: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT content_hash FROM library_items WHERE path = ?1",
                        params![&norm_str],
                        |row| row.get(0),
                    )
                    .optional()?;
                match cached_hash {
                    Some(hash) => self.lookup_memory_by_hash(&hash),
                    None => Ok(None),
                }
            }
            Err(io_err) => Err(LibraryError::Io(io_err)),
        }
    }

    /// Looks up path-independent memory directly by `content_hash`.
    pub fn lookup_memory_by_hash(
        &self,
        content_hash: &str,
    ) -> Result<Option<AssetMemory>, LibraryError> {
        load_memory_by_hash(&self.conn, content_hash)
    }

    /// Looks up any previously indexed `content_hash` for `path` (including rows currently marked
    /// `missing = 1`), checking both normalized and raw path forms.
    pub fn lookup_content_hash_by_path(&self, path: &Path) -> Result<Option<String>, LibraryError> {
        let norm_str = path_to_string(&normalize_library_path(path));
        if let Some(hash) = self
            .conn
            .query_row(
                "SELECT content_hash FROM library_items WHERE path = ?1 LIMIT 1",
                params![&norm_str],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(Some(hash));
        }
        let raw_str = path.to_string_lossy().replace('\\', "/");
        if raw_str != norm_str
            && let Some(hash) = self
                .conn
                .query_row(
                    "SELECT content_hash FROM library_items WHERE path = ?1 LIMIT 1",
                    params![&raw_str],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
        {
            return Ok(Some(hash));
        }
        Ok(None)
    }

    /// Finds indexed library items matching `content_hash`, prioritizing active non-missing rows.
    /// Callers verifying relink targets should check `Path::new(&item.path).is_file()`.
    pub fn find_items_by_hash(&self, content_hash: &str) -> Result<Vec<LibraryItem>, LibraryError> {
        let sql = "SELECT i.id, i.path, i.root_label, i.content_hash, i.name, i.media_kind,
                          i.width, i.height, i.duration_us, i.fps, i.orientation,
                          i.auto_tags_json, i.missing,
                          m.mood_tags_json, m.notes, m.delogos_json, m.ranges_json
                   FROM library_items i
                   LEFT JOIN asset_memory m ON m.content_hash = i.content_hash
                   WHERE i.content_hash = ?1
                   ORDER BY i.missing ASC, i.indexed_at DESC, i.id DESC";
        self.query_items(sql, vec![SqlValue::Text(content_hash.to_string())])
    }

    /// Finds indexed library items matching `name` case-insensitively, prioritizing active rows.
    /// Callers verifying relink targets should check `Path::new(&item.path).is_file()`.
    pub fn find_items_by_name(&self, name: &str) -> Result<Vec<LibraryItem>, LibraryError> {
        let sql = "SELECT i.id, i.path, i.root_label, i.content_hash, i.name, i.media_kind,
                          i.width, i.height, i.duration_us, i.fps, i.orientation,
                          i.auto_tags_json, i.missing,
                          m.mood_tags_json, m.notes, m.delogos_json, m.ranges_json
                   FROM library_items i
                   LEFT JOIN asset_memory m ON m.content_hash = i.content_hash
                   WHERE LOWER(i.name) = LOWER(?1)
                   ORDER BY i.missing ASC, i.indexed_at DESC, i.id DESC";
        self.query_items(sql, vec![SqlValue::Text(name.to_string())])
    }

    /// Searches indexed library items using FTS5 (with safe query escaping) and CJK / substring
    /// `LIKE` fallback, combined with structured metadata and memory filters.
    pub fn search(&self, query: &LibrarySearchQuery) -> Result<Vec<LibraryItem>, LibraryError> {
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let capped_limit = query.limit.min(MAX_SEARCH_LIMIT);
        let text_query = query
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Some(trimmed) = text_query
            && !contains_cjk(trimmed)
            && !trimmed.chars().any(|c| matches!(c, '%' | '_' | '\\'))
            && let Some(fts_query) = build_safe_fts5_query(trimmed)
            && let Ok(hits) = self.search_fts5(&fts_query, query, capped_limit)
            && !hits.is_empty()
        {
            return Ok(hits);
        }

        self.search_like_or_unfiltered(text_query, query, capped_limit)
    }

    fn search_fts5(
        &self,
        fts_query: &str,
        query: &LibrarySearchQuery,
        limit: usize,
    ) -> Result<Vec<LibraryItem>, LibraryError> {
        let mut sql = String::from(
            "SELECT i.id, i.path, i.root_label, i.content_hash, i.name, i.media_kind,
                    i.width, i.height, i.duration_us, i.fps, i.orientation,
                    i.auto_tags_json, i.missing,
                    m.mood_tags_json, m.notes, m.delogos_json, m.ranges_json
             FROM library_items_fts
             JOIN library_items i ON i.id = library_items_fts.rowid
             LEFT JOIN asset_memory m ON m.content_hash = i.content_hash
             WHERE library_items_fts MATCH ?1",
        );
        let mut bind_vals: Vec<SqlValue> = vec![SqlValue::Text(fts_query.to_string())];
        append_structured_filters(&mut sql, &mut bind_vals, query);

        let fetch_limit = if query.tag.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            (limit * 4).min(MAX_SEARCH_LIMIT * 2) as i64
        } else {
            limit as i64
        };
        let limit_idx = push_param(&mut bind_vals, SqlValue::Integer(fetch_limit));
        sql.push_str(&format!(
            " ORDER BY bm25(library_items_fts), i.indexed_at DESC LIMIT ?{limit_idx}"
        ));

        let items = self.query_items(&sql, bind_vals)?;
        Ok(post_filter_items(items, query, limit))
    }

    fn search_like_or_unfiltered(
        &self,
        text_query: Option<&str>,
        query: &LibrarySearchQuery,
        limit: usize,
    ) -> Result<Vec<LibraryItem>, LibraryError> {
        let mut sql = String::from(
            "SELECT i.id, i.path, i.root_label, i.content_hash, i.name, i.media_kind,
                    i.width, i.height, i.duration_us, i.fps, i.orientation,
                    i.auto_tags_json, i.missing,
                    m.mood_tags_json, m.notes, m.delogos_json, m.ranges_json
             FROM library_items i
             LEFT JOIN asset_memory m ON m.content_hash = i.content_hash
             WHERE 1 = 1",
        );
        let mut bind_vals: Vec<SqlValue> = Vec::new();

        if let Some(trimmed) = text_query {
            let terms: Vec<&str> = trimmed.split_whitespace().take(8).collect();
            for term in terms {
                let p = push_param(
                    &mut bind_vals,
                    SqlValue::Text(format!("%{}%", escape_like_term(term))),
                );
                sql.push_str(&format!(
                    " AND (i.name LIKE ?{p} ESCAPE '\\' OR i.root_label LIKE ?{p} ESCAPE '\\' OR i.searchable_text LIKE ?{p} ESCAPE '\\')"
                ));
            }
        }

        append_structured_filters(&mut sql, &mut bind_vals, query);

        let fetch_limit = if query.tag.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            (limit * 4).min(MAX_SEARCH_LIMIT * 2) as i64
        } else {
            limit as i64
        };
        let limit_idx = push_param(&mut bind_vals, SqlValue::Integer(fetch_limit));
        sql.push_str(&format!(
            " ORDER BY i.indexed_at DESC, i.id DESC LIMIT ?{limit_idx}"
        ));

        let items = self.query_items(&sql, bind_vals)?;
        Ok(post_filter_items(items, query, limit))
    }

    fn query_items(
        &self,
        sql: &str,
        bind_vals: Vec<SqlValue>,
    ) -> Result<Vec<LibraryItem>, LibraryError> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params_from_iter(bind_vals), row_to_library_item)?;
        let mut items = Vec::new();
        for r in rows {
            items.push(r?);
        }
        Ok(items)
    }

    fn load_item_by_path(&self, norm_path_str: &str) -> Result<Option<LibraryItem>, LibraryError> {
        let mut stmt = self.conn.prepare(
            "SELECT i.id, i.path, i.root_label, i.content_hash, i.name, i.media_kind,
                    i.width, i.height, i.duration_us, i.fps, i.orientation,
                    i.auto_tags_json, i.missing,
                    m.mood_tags_json, m.notes, m.delogos_json, m.ranges_json
             FROM library_items i
             LEFT JOIN asset_memory m ON m.content_hash = i.content_hash
             WHERE i.path = ?1",
        )?;
        stmt.query_row(params![norm_path_str], row_to_library_item)
            .optional()
            .map_err(LibraryError::from)
    }

    /// Resolves a `library://<ref>` URI to a unique zero-copy local file path.
    ///
    /// Precedence:
    /// 1. Exact case-insensitive filename match (`library_items.name`)
    /// 2. Relative path suffix match (e.g., `library://sub/clip.mp4`)
    /// 3. Full-text / CJK search fallback (`limit = 5`)
    pub fn resolve_library_uri(&self, uri: &str) -> Result<PathBuf, LibraryError> {
        let raw_ref = uri
            .trim()
            .strip_prefix("library://")
            .ok_or_else(|| {
                LibraryError::InvalidInput(format!("URI must start with 'library://': '{uri}'"))
            })?
            .trim();

        if raw_ref.is_empty() {
            return Err(LibraryError::InvalidInput(
                "library URI reference cannot be empty".to_string(),
            ));
        }

        // 1. Exact case-insensitive filename match.
        let mut exact_stmt = self.conn.prepare(
            "SELECT path FROM library_items
             WHERE missing = 0 AND LOWER(name) = LOWER(?1)
             ORDER BY path ASC",
        )?;
        let exact_matches: Vec<String> = exact_stmt
            .query_map(params![raw_ref], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(exact_stmt);

        match exact_matches.len() {
            1 => return Ok(PathBuf::from(&exact_matches[0])),
            n if n > 1 => {
                return Err(LibraryError::AmbiguousUri {
                    uri: uri.to_string(),
                    candidates: exact_matches,
                });
            }
            _ => {}
        }

        // 2. Relative path suffix match (normalizing `/` and `\`).
        let norm_ref_slash = raw_ref
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_lowercase();
        let suffix_pattern = format!("/{norm_ref_slash}");
        let mut all_stmt = self
            .conn
            .prepare("SELECT path FROM library_items WHERE missing = 0 ORDER BY path ASC")?;
        let suffix_matches: Vec<String> = all_stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|p| {
                let norm_p = p.replace('\\', "/").to_lowercase();
                norm_p.ends_with(&suffix_pattern) || norm_p == norm_ref_slash
            })
            .collect();
        drop(all_stmt);

        match suffix_matches.len() {
            1 => return Ok(PathBuf::from(&suffix_matches[0])),
            n if n > 1 => {
                return Err(LibraryError::AmbiguousUri {
                    uri: uri.to_string(),
                    candidates: suffix_matches,
                });
            }
            _ => {}
        }

        // 3. Search fallback (limit = 5).
        let hits = self.search(&LibrarySearchQuery {
            query: Some(raw_ref.to_string()),
            limit: 5,
            ..Default::default()
        })?;

        match hits.len() {
            0 => Err(LibraryError::NotFound(format!(
                "no asset library item matches '{uri}'"
            ))),
            1 => Ok(PathBuf::from(&hits[0].path)),
            _ => Err(LibraryError::AmbiguousUri {
                uri: uri.to_string(),
                candidates: hits.into_iter().map(|h| h.path).collect(),
            }),
        }
    }

    /// Runs SQLite FTS5's built-in `'integrity-check'` to verify `library_items_fts` matches
    /// the `library_items` base table.
    pub fn verify_fts_integrity(&self) -> Result<(), LibraryError> {
        self.conn.execute(
            "INSERT INTO library_items_fts(library_items_fts) VALUES('integrity-check')",
            [],
        )?;
        Ok(())
    }
}

enum IndexOutcome {
    SkippedUnchanged,
    IndexedOrRecovered,
}

struct ProbedAsset {
    kind: MediaKind,
    width: u32,
    height: u32,
    duration_us: i64,
    fps: f64,
}

fn probe_media_with_fallback(path: &Path) -> Result<ProbedAsset, LibraryError> {
    match probe_media(path) {
        Ok(info) => {
            let fps = if info.fps.den > 0 {
                f64::from(info.fps.num) / f64::from(info.fps.den)
            } else {
                0.0
            };
            Ok(ProbedAsset {
                kind: info.kind,
                width: info.width,
                height: info.height,
                duration_us: info.duration_us.max(0),
                fps,
            })
        }
        Err(probe_err) => {
            let is_webp = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("webp"));
            if is_webp
                && let Ok(reader) = image::ImageReader::open(path)
                && let Ok(reader) = reader.with_guessed_format()
                && let Ok((width, height)) = reader.into_dimensions()
            {
                return Ok(ProbedAsset {
                    kind: MediaKind::Image,
                    width,
                    height,
                    duration_us: DEFAULT_IMAGE_DURATION_US,
                    fps: 30.0,
                });
            }
            Err(LibraryError::InvalidInput(format!(
                "failed to probe media '{}': {probe_err}",
                path.display()
            )))
        }
    }
}

fn media_kind_to_str(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "video",
        MediaKind::Image => "image",
        MediaKind::Audio => "audio",
    }
}

fn classify_orientation(kind: MediaKind, width: u32, height: u32) -> &'static str {
    if kind == MediaKind::Audio {
        return "audio";
    }
    if width == 0 || height == 0 {
        return "unknown";
    }
    let ratio = f64::from(width) / f64::from(height);
    if ratio > 1.05 {
        "landscape"
    } else if ratio < 0.95 {
        "portrait"
    } else {
        "square"
    }
}

fn is_supported_media_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "mp4"
                    | "mov"
                    | "mkv"
                    | "webm"
                    | "m4v"
                    | "avi"
                    | "mxf"
                    | "jpg"
                    | "jpeg"
                    | "png"
                    | "webp"
                    | "svg"
                    | "svgz"
                    | "wav"
                    | "mp3"
                    | "m4a"
                    | "aac"
                    | "flac"
                    | "ogg"
            )
        })
}

fn should_skip_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("publish")
        || name.eq_ignore_ascii_case("node_modules")
        || name.eq_ignore_ascii_case("target")
}

fn collect_media_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, errors: &mut Vec<String>) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(it) => it,
        Err(err) => {
            errors.push(format!("read_dir {}: {err}", dir.display()));
            return;
        }
    };

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                errors.push(format!("dir entry in {}: {err}", dir.display()));
                continue;
            }
        };
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(err) => {
                errors.push(format!("stat {}: {err}", path.display()));
                continue;
            }
        };

        if ft.is_dir() {
            if !should_skip_dir_name(&name_str) && depth < MAX_SCAN_DEPTH {
                collect_media_files(&path, depth + 1, out, errors);
            }
        } else if (ft.is_file() || (ft.is_symlink() && path.is_file()))
            && is_supported_media_file(&path)
        {
            out.push(path);
        }
    }
}

fn extract_path_auto_tags(file_path: &Path, root_path: &Path) -> Vec<String> {
    let mut raw_tokens = Vec::new();
    let rel = file_path.strip_prefix(root_path).unwrap_or(file_path);

    if let Some(parent) = rel.parent() {
        for comp in parent.components() {
            if let Component::Normal(seg) = comp {
                split_bilingual_tokens(&seg.to_string_lossy(), &mut raw_tokens);
            }
        }
    }
    if let Some(stem) = file_path.file_stem().and_then(|s| s.to_str()) {
        split_bilingual_tokens(stem, &mut raw_tokens);
    }

    let mut tags = Vec::new();
    merge_tags_case_insensitive(&mut tags, raw_tokens);
    tags
}

fn split_bilingual_tokens(input: &str, out: &mut Vec<String>) {
    for part in input.split(|c: char| {
        matches!(
            c,
            '_' | '-'
                | '/'
                | '\\'
                | ' '
                | '\t'
                | '.'
                | '·'
                | '('
                | ')'
                | '（'
                | '）'
                | '['
                | ']'
                | '【'
                | '】'
                | ','
                | '，'
                | '+'
                | '|'
                | ':'
                | '：'
        )
    }) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if contains_cjk(trimmed) || trimmed.chars().count() >= 2 {
            out.push(trimmed.to_string());
        }
    }
}

fn merge_tags_case_insensitive(dest: &mut Vec<String>, incoming: impl IntoIterator<Item = String>) {
    let mut seen: HashSet<String> = dest.iter().map(|t| t.to_lowercase()).collect();
    for raw in incoming {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if seen.insert(lower) {
            dest.push(trimmed.to_string());
        }
    }
}

fn sanitize_delogos(regions: &[DelogoRegion]) -> Vec<DelogoRegion> {
    regions
        .iter()
        .filter(|d| {
            d.x.is_finite()
                && d.y.is_finite()
                && d.w.is_finite()
                && d.h.is_finite()
                && d.feather.is_finite()
                && d.w > 0.0
                && d.h > 0.0
        })
        .take(MAX_DELOGO_REGIONS)
        .map(|d| DelogoRegion {
            x: d.x.clamp(0.0, 0.995),
            y: d.y.clamp(0.0, 0.995),
            w: d.w.clamp(0.004, 1.0),
            h: d.h.clamp(0.004, 1.0),
            feather: d.feather.clamp(0.001, 0.08),
            mode: d.mode,
            start_us: d.start_us.max(0),
            end_us: d.end_us.max(0),
            ..*d
        })
        .collect()
}

fn validate_ranges(ranges: &[LibraryClipRange]) -> Result<Vec<LibraryClipRange>, LibraryError> {
    let mut out = Vec::with_capacity(ranges.len());
    for r in ranges {
        if !r.start.is_finite() || !r.end.is_finite() || r.start < 0.0 || r.end <= r.start {
            return Err(LibraryError::InvalidInput(format!(
                "invalid clip range [{}, {}]: expected finite start >= 0 and end > start",
                r.start, r.end
            )));
        }
        let mood = r
            .mood
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(LibraryClipRange {
            start: r.start,
            end: r.end,
            label: r.label.trim().to_string(),
            mood,
        });
    }
    Ok(out)
}

fn upsert_ranges(dest: &mut Vec<LibraryClipRange>, incoming: Vec<LibraryClipRange>) {
    for r in incoming {
        if let Some(existing) = dest.iter_mut().find(|ex| {
            (ex.start - r.start).abs() < RANGE_MATCH_TOLERANCE_SECS
                && (ex.end - r.end).abs() < RANGE_MATCH_TOLERANCE_SECS
        }) {
            existing.start = r.start;
            existing.end = r.end;
            if !r.label.is_empty() {
                existing.label = r.label;
            }
            if r.mood.is_some() {
                existing.mood = r.mood;
            }
        } else {
            dest.push(r);
        }
    }
    dest.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.end.total_cmp(&b.end))
    });
}

fn build_searchable_text(
    name: &str,
    root_label: &str,
    auto_tags: &[String],
    memory: Option<&AssetMemory>,
) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !name.trim().is_empty() {
        parts.push(name.trim());
    }
    if !root_label.trim().is_empty() {
        parts.push(root_label.trim());
    }
    for tag in auto_tags {
        if !tag.trim().is_empty() {
            parts.push(tag.trim());
        }
    }
    if let Some(mem) = memory {
        for tag in &mem.mood_tags {
            if !tag.trim().is_empty() {
                parts.push(tag.trim());
            }
        }
        if !mem.notes.trim().is_empty() {
            parts.push(mem.notes.trim());
        }
        for range in &mem.ranges {
            if !range.label.trim().is_empty() {
                parts.push(range.label.trim());
            }
            if let Some(mood) = range
                .mood
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(mood);
            }
        }
    }
    parts.join(" ")
}

fn load_memory_by_hash(
    conn: &Connection,
    content_hash: &str,
) -> Result<Option<AssetMemory>, LibraryError> {
    let row_opt: Option<(String, String, String, String, i64)> = conn
        .query_row(
            "SELECT delogos_json, ranges_json, mood_tags_json, notes, updated_at
             FROM asset_memory
             WHERE content_hash = ?1",
            params![content_hash],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;

    let Some((delogos_json, ranges_json, mood_tags_json, notes, updated_at)) = row_opt else {
        return Ok(None);
    };

    Ok(Some(AssetMemory {
        content_hash: content_hash.to_string(),
        delogos: serde_json::from_str(&delogos_json).unwrap_or_default(),
        ranges: serde_json::from_str(&ranges_json).unwrap_or_default(),
        mood_tags: serde_json::from_str(&mood_tags_json).unwrap_or_default(),
        notes,
        updated_at,
    }))
}

fn refresh_searchable_text_for_hash(
    conn: &Connection,
    memory: &AssetMemory,
) -> Result<(), LibraryError> {
    let mut stmt = conn.prepare(
        "SELECT id, name, root_label, auto_tags_json FROM library_items WHERE content_hash = ?1",
    )?;
    let rows: Vec<(i64, String, String, String)> = stmt
        .query_map(params![&memory.content_hash], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for (id, name, root_label, auto_tags_json) in rows {
        let auto_tags: Vec<String> = serde_json::from_str(&auto_tags_json).unwrap_or_default();
        let searchable = build_searchable_text(&name, &root_label, &auto_tags, Some(memory));
        conn.execute(
            "UPDATE library_items SET searchable_text = ?1 WHERE id = ?2",
            params![&searchable, id],
        )?;
    }
    Ok(())
}

fn relabel_items_for_root(
    conn: &Connection,
    old_root_id: i64,
    new_root_id: i64,
    new_label: &str,
) -> Result<(), LibraryError> {
    let mut stmt = conn.prepare(
        "SELECT id, name, content_hash, auto_tags_json FROM library_items WHERE root_id = ?1",
    )?;
    let rows: Vec<(i64, String, String, String)> = stmt
        .query_map(params![old_root_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for (id, name, content_hash, auto_tags_json) in rows {
        let auto_tags: Vec<String> = serde_json::from_str(&auto_tags_json).unwrap_or_default();
        let memory = load_memory_by_hash(conn, &content_hash)?;
        let searchable = build_searchable_text(&name, new_label, &auto_tags, memory.as_ref());
        conn.execute(
            "UPDATE library_items
             SET root_id = ?1, root_label = ?2, searchable_text = ?3
             WHERE id = ?4",
            params![new_root_id, new_label, &searchable, id],
        )?;
    }
    Ok(())
}

fn push_param(bind_vals: &mut Vec<SqlValue>, val: SqlValue) -> usize {
    bind_vals.push(val);
    bind_vals.len()
}

fn append_structured_filters(
    sql: &mut String,
    bind_vals: &mut Vec<SqlValue>,
    query: &LibrarySearchQuery,
) {
    if !query.include_missing {
        sql.push_str(" AND i.missing = 0");
    }
    if let Some(orientation) = query
        .orientation
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = push_param(bind_vals, SqlValue::Text(orientation.to_lowercase()));
        sql.push_str(&format!(" AND LOWER(i.orientation) = ?{p}"));
    }
    if let Some(kind) = query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = push_param(bind_vals, SqlValue::Text(kind.to_lowercase()));
        sql.push_str(&format!(" AND LOWER(i.media_kind) = ?{p}"));
    }
    if let Some(min_dur) = query.min_duration
        && min_dur.is_finite()
    {
        let min_us = (min_dur * 1_000_000.0).round() as i64;
        let p = push_param(bind_vals, SqlValue::Integer(min_us));
        sql.push_str(&format!(" AND i.duration_us >= ?{p}"));
    }
    if let Some(max_dur) = query.max_duration
        && max_dur.is_finite()
    {
        let max_us = (max_dur * 1_000_000.0).round() as i64;
        let p = push_param(bind_vals, SqlValue::Integer(max_us));
        sql.push_str(&format!(" AND i.duration_us <= ?{p}"));
    }
    if query.has_delogo {
        sql.push_str(
            " AND COALESCE(m.delogos_json, '[]') != '[]' AND COALESCE(m.delogos_json, '') != ''",
        );
    }
    if let Some(tag) = query
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = push_param(
            bind_vals,
            SqlValue::Text(format!("%{}%", escape_like_term(tag))),
        );
        sql.push_str(&format!(
            " AND (i.auto_tags_json LIKE ?{p} ESCAPE '\\' OR COALESCE(m.mood_tags_json, '') LIKE ?{p} ESCAPE '\\')"
        ));
    }
}

fn post_filter_items(
    items: Vec<LibraryItem>,
    query: &LibrarySearchQuery,
    limit: usize,
) -> Vec<LibraryItem> {
    let tag_filter = query
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    items
        .into_iter()
        .filter(|item| {
            if query.has_delogo && item.delogos.is_empty() {
                return false;
            }
            if let Some(tag_lower) = &tag_filter {
                let matched = item
                    .auto_tags
                    .iter()
                    .chain(item.mood_tags.iter())
                    .any(|t| t.to_lowercase() == *tag_lower);
                if !matched {
                    return false;
                }
            }
            true
        })
        .take(limit)
        .collect()
}

fn row_to_library_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryItem> {
    let width: i64 = row.get(6)?;
    let height: i64 = row.get(7)?;
    let duration_us: i64 = row.get(8)?;
    let auto_tags_json: String = row.get(11)?;
    let missing: i64 = row.get(12)?;
    let mood_tags_json: Option<String> = row.get(13)?;
    let notes: Option<String> = row.get(14)?;
    let delogos_json: Option<String> = row.get(15)?;
    let ranges_json: Option<String> = row.get(16)?;

    Ok(LibraryItem {
        id: row.get(0)?,
        path: row.get(1)?,
        root_label: row.get(2)?,
        content_hash: row.get(3)?,
        name: row.get(4)?,
        media_kind: row.get(5)?,
        width: width.max(0) as u32,
        height: height.max(0) as u32,
        duration_sec: duration_us.max(0) as f64 / 1_000_000.0,
        fps: row.get(9)?,
        orientation: row.get(10)?,
        auto_tags: serde_json::from_str(&auto_tags_json).unwrap_or_default(),
        mood_tags: mood_tags_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default(),
        notes: notes.unwrap_or_default(),
        delogos: delogos_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default(),
        ranges: ranges_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default(),
        missing: missing != 0,
    })
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or(0)
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x3000..=0x30FF
                | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xAC00..=0xD7AF
                | 0xF900..=0xFAFF
                | 0xFF00..=0xFFEF
        )
    })
}

/// Converts arbitrary user input into a safe FTS5 MATCH query where every extracted token is
/// double-quoted with prefix matching (`"token"*`), preventing FTS5 syntax errors on quotes,
/// operators (`OR`, `NOT`, `NEAR`), colons, parentheses, or punctuation.
fn build_safe_fts5_query(query: &str) -> Option<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();

    for ch in query.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            current.push(ch);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }

    if tokens.is_empty() {
        return None;
    }

    let parts: Vec<String> = tokens
        .into_iter()
        .take(12)
        .map(|tok| {
            let escaped = tok.replace('"', "\"\"");
            format!("\"{escaped}\"*")
        })
        .collect();

    Some(parts.join(" "))
}

fn escape_like_term(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for ch in term.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use image::{Rgba, RgbaImage};
    use project_model::DelogoMode;

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "colliecut-library-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn write_test_png(path: &Path, width: u32, height: u32, color: [u8; 4]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        let img = RgbaImage::from_pixel(width, height, Rgba(color));
        img.save(path).expect("save test png");
    }

    #[test]
    fn default_dir_resolution_precedence_and_windows_path_formatting() {
        // macOS OS default
        let mac = os_default_library_dir_for(
            TargetPlatform::MacOs,
            &PlatformEnv {
                home: Some("/Users/alice"),
                ..Default::default()
            },
        );
        assert_eq!(mac, PathBuf::from("/Users/alice/Movies/CollieCut/Library"));

        // Windows OS default via USERPROFILE
        let win_profile = os_default_library_dir_for(
            TargetPlatform::Windows,
            &PlatformEnv {
                userprofile: Some(r"C:\Users\Alice"),
                ..Default::default()
            },
        );
        assert_eq!(
            win_profile.to_string_lossy(),
            r"C:\Users\Alice\Videos\CollieCut\Library"
        );

        // Windows fallback via HOMEDRIVE + HOMEPATH
        let win_drive = os_default_library_dir_for(
            TargetPlatform::Windows,
            &PlatformEnv {
                homedrive: Some("D:"),
                homepath: Some(r"\Creators\Bob"),
                ..Default::default()
            },
        );
        assert_eq!(
            win_drive.to_string_lossy(),
            r"D:\Creators\Bob\Videos\CollieCut\Library"
        );

        // Linux XDG_VIDEOS_DIR and fallback to ~/Videos
        let linux_xdg = os_default_library_dir_for(
            TargetPlatform::Linux,
            &PlatformEnv {
                home: Some("/home/carol"),
                xdg_videos_dir: Some("/mnt/media/Videos"),
                ..Default::default()
            },
        );
        assert_eq!(
            linux_xdg,
            PathBuf::from("/mnt/media/Videos/CollieCut/Library")
        );

        let linux_home = os_default_library_dir_for(
            TargetPlatform::Linux,
            &PlatformEnv {
                home: Some("/home/carol"),
                ..Default::default()
            },
        );
        assert_eq!(
            linux_home,
            PathBuf::from("/home/carol/Videos/CollieCut/Library")
        );

        // Windows verbatim prefix stripping, separator cleanup, and subpath boundary checks
        assert_eq!(
            normalize_library_path(Path::new(r"\\?\c:\Footage/Zen\Library\")).to_string_lossy(),
            r"C:\Footage\Zen\Library"
        );
        assert_eq!(
            normalize_library_path(Path::new(r"\\?\UNC\nas\media\Zen\")).to_string_lossy(),
            r"\\nas\media\Zen"
        );
        assert!(is_same_or_subpath(r"C:\Footage\Zen\sub", r"c:\footage\zen"));
        assert!(!is_same_or_subpath(r"C:\Footage\Zen2", r"C:\Footage\Zen"));
        assert!(is_same_or_subpath("/tmp/zen/sub", "/tmp/zen"));
        assert!(!is_same_or_subpath("/tmp/zen2", "/tmp/zen"));

        // Precedence: Env > Custom > OsDefault, plus set_default_dir auto-register & reset_default_dir
        let tmp = make_temp_dir("precedence");
        let os_default = tmp.join("os_default");
        let custom_dir = tmp.join("custom_drive/MyLibrary");
        let existing_other = tmp.join("other_root");
        let env_dir = tmp.join("env_override");
        std::fs::create_dir_all(&existing_other).unwrap();
        std::fs::create_dir_all(&env_dir).unwrap();

        let store = AssetLibraryStore::open_in_memory()
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(os_default.clone());

        let (dir0, src0) = store.effective_default_dir().unwrap();
        assert_eq!(src0, DefaultDirSource::OsDefault);
        assert_eq!(dir0, normalize_library_path(&os_default));

        store
            .add_root(Some(&existing_other), Some("Other"))
            .unwrap();

        // set_default_dir persists Custom, creates dir, auto-registers root, keeps existing roots
        let cfg = store.set_default_dir(&custom_dir).unwrap();
        assert_eq!(cfg.source, DefaultDirSource::Custom);
        assert!(custom_dir.is_dir());
        assert_eq!(
            cfg.default_dir,
            normalize_library_path(&custom_dir).to_string_lossy()
        );
        assert_eq!(cfg.roots.len(), 2);
        assert!(cfg.roots.iter().any(|r| r.path == cfg.default_dir));
        assert!(cfg.roots.iter().any(|r| r.label == "Other"));

        // Env override takes precedence over Custom
        let store_with_env = store.with_env_dir_override(Some(env_dir.clone()));
        let (dir_env, src_env) = store_with_env.effective_default_dir().unwrap();
        assert_eq!(src_env, DefaultDirSource::Env);
        assert_eq!(dir_env, normalize_library_path(&env_dir));

        // Reset restores OsDefault once Env is absent
        let store_no_env = store_with_env.with_env_dir_override(None);
        let reset_cfg = store_no_env.reset_default_dir().unwrap();
        assert_eq!(reset_cfg.source, DefaultDirSource::OsDefault);
        assert_eq!(
            reset_cfg.default_dir,
            normalize_library_path(&os_default).to_string_lossy()
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scan_empty_roots_uses_default_dir_and_handles_nested_roots_and_missing_files() {
        let tmp = make_temp_dir("scan_roots");
        let default_dir = tmp.join("default_lib");
        let default_img = default_dir.join("01_morning_mist.png");
        write_test_png(&default_img, 320, 180, [180, 190, 200, 255]);

        let store = AssetLibraryStore::open_in_memory()
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(default_dir.clone());

        // Empty roots: scan(None, true) auto-registers and scans effective default dir
        assert!(store.list_roots().unwrap().is_empty());
        let report1 = store.scan(None, true).unwrap();
        assert_eq!(report1.roots_scanned, 1);
        assert_eq!(report1.scanned_files, 1);
        assert_eq!(report1.indexed_new_or_updated, 1);
        assert_eq!(store.list_roots().unwrap().len(), 1);

        // Incremental rescan skips unchanged file
        let report2 = store.scan(None, true).unwrap();
        assert_eq!(report2.skipped_unchanged, 1);
        assert_eq!(report2.indexed_new_or_updated, 0);

        // Nested child root returns parent without creating duplicate root
        let parent_dir = tmp.join("footage_all");
        let child_dir = parent_dir.join("zen_sub");
        let child_img = child_dir.join("bamboo_rain.png");
        write_test_png(&child_img, 320, 180, [30, 140, 60, 255]);

        // Hidden and skipped directories should be ignored during scan
        write_test_png(
            &parent_dir.join(".hidden/skip_me.png"),
            160,
            90,
            [10, 10, 10, 255],
        );
        write_test_png(
            &parent_dir.join("publish/skip_me.png"),
            160,
            90,
            [10, 10, 10, 255],
        );

        // Register child first, scan it, and attach asset_memory
        let child_root = store.add_root(Some(&child_dir), Some("ZenSub")).unwrap();
        let scan_child = store.scan(Some(&child_dir), true).unwrap();
        assert_eq!(scan_child.indexed_new_or_updated, 1);

        store
            .remember_asset(
                &child_img,
                &AssetMemoryUpdate {
                    tags: Some(vec!["禅意".to_string()]),
                    notes: Some("细雨竹叶".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();

        // Adding a child inside an already-registered parent returns that parent
        let nested_sub = child_dir.join("deeper");
        std::fs::create_dir_all(&nested_sub).unwrap();
        let reused = store.add_root(Some(&nested_sub), Some("Ignored")).unwrap();
        assert_eq!(reused.id, child_root.id);

        // Adding a parent over existing child re-parents items cleanly without deleting items or memory
        let parent_root = store
            .add_root(Some(&parent_dir), Some("AllFootage"))
            .unwrap();
        assert_eq!(parent_root.item_count, 1);
        let roots = store.list_roots().unwrap();
        assert!(roots.iter().all(|r| r.id != child_root.id));
        assert!(roots.iter().any(|r| r.id == parent_root.id));

        let found = store
            .search(&LibrarySearchQuery {
                query: Some("禅意".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].root_label, "AllFootage");

        // Scanning parent skips .hidden and publish directories
        let scan_parent = store.scan(Some(&parent_dir), true).unwrap();
        assert_eq!(scan_parent.scanned_files, 1);
        assert_eq!(scan_parent.skipped_unchanged, 1);

        // Deleting file on disk marks missing = 1 on rescan, hides from default search, preserves asset_memory
        let saved_hash = found[0].content_hash.clone();
        std::fs::remove_file(&child_img).unwrap();
        let report_missing = store.scan(Some(&parent_dir), true).unwrap();
        assert_eq!(report_missing.marked_missing, 1);

        let default_search = store
            .search(&LibrarySearchQuery {
                query: Some("禅意".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert!(default_search.is_empty());

        let with_missing = store
            .search(&LibrarySearchQuery {
                query: Some("禅意".to_string()),
                include_missing: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(with_missing.len(), 1);
        assert!(with_missing[0].missing);

        let mem = store.lookup_memory_by_hash(&saved_hash).unwrap().unwrap();
        assert_eq!(mem.notes, "细雨竹叶");

        // Restoring file recovers missing = 0
        write_test_png(&child_img, 320, 180, [30, 140, 60, 255]);
        let report_recovered = store.scan(Some(&parent_dir), true).unwrap();
        assert_eq!(report_recovered.indexed_new_or_updated, 1);
        let recovered_search = store
            .search(&LibrarySearchQuery {
                query: Some("禅意".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(recovered_search.len(), 1);
        assert!(!recovered_search[0].missing);

        // Removing root cascades library_items while preserving asset_memory
        assert!(store.remove_root(&parent_dir).unwrap());
        let after_remove = store
            .search(&LibrarySearchQuery {
                query: Some("禅意".to_string()),
                include_missing: true,
                ..Default::default()
            })
            .unwrap();
        assert!(after_remove.is_empty());
        assert!(store.lookup_memory_by_hash(&saved_hash).unwrap().is_some());

        store.verify_fts_integrity().unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn remember_merge_replace_clear_semantics_preserve_omitted_fields_and_refresh_fts() {
        let tmp = make_temp_dir("remember_semantics");
        let landscape_img = tmp.join("05_bamboo_drop.png");
        let portrait_img = tmp.join("06_city_night.png");
        write_test_png(&landscape_img, 320, 180, [40, 160, 70, 255]);
        write_test_png(&portrait_img, 180, 320, [15, 20, 45, 255]);

        let store = AssetLibraryStore::open_in_memory()
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(tmp.clone());

        store.scan(Some(&tmp), false).unwrap();

        // 1. Save mood_tags + notes + ranges
        let mem1 = store
            .remember_asset(
                &landscape_img,
                &AssetMemoryUpdate {
                    tags: Some(vec!["禅意".to_string(), "Quiet".to_string()]),
                    notes: Some("雨后竹叶水滴特写".to_string()),
                    ranges: Some(vec![LibraryClipRange {
                        start: 16.0,
                        end: 24.0,
                        label: "水滴落下".to_string(),
                        mood: Some("tranquil".to_string()),
                    }]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(mem1.mood_tags, vec!["禅意", "Quiet"]);
        assert_eq!(mem1.notes, "雨后竹叶水滴特写");
        assert_eq!(mem1.ranges.len(), 1);

        // 2. Update delogos alone -> mood_tags, notes, ranges MUST remain untouched
        let delogo = DelogoRegion {
            x: 0.78,
            y: 0.04,
            w: 0.18,
            h: 0.08,
            feather: 0.012,
            mode: DelogoMode::EdgeInpaint,
            ..DelogoRegion::default()
        };
        // Delogos replace & cap at 4 valid regions (invalid zero-size regions filtered out)
        let five_delogos = vec![
            delogo,
            delogo,
            DelogoRegion { w: 0.0, ..delogo },
            delogo,
            delogo,
            delogo,
        ];
        let mem_capped = store
            .remember_asset(
                &landscape_img,
                &AssetMemoryUpdate {
                    delogos: Some(five_delogos),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(mem_capped.delogos.len(), 4);

        let mem2 = store
            .remember_asset(
                &landscape_img,
                &AssetMemoryUpdate {
                    delogos: Some(vec![delogo]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(mem2.delogos.len(), 1);
        assert_eq!(mem2.mood_tags, vec!["禅意", "Quiet"]);
        assert_eq!(mem2.notes, "雨后竹叶水滴特写");
        assert_eq!(mem2.ranges.len(), 1);

        // 3. Append tags with case-insensitive dedup + upsert range within 0.05s tolerance
        let mem3 = store
            .remember_asset(
                &landscape_img,
                &AssetMemoryUpdate {
                    tags: Some(vec!["quiet".to_string(), "空镜".to_string()]),
                    ranges: Some(vec![
                        LibraryClipRange {
                            start: 16.02,
                            end: 23.98,
                            label: "竹叶水滴慢镜高潮".to_string(),
                            mood: Some("zen".to_string()),
                        },
                        LibraryClipRange {
                            start: 2.0,
                            end: 6.5,
                            label: "起幅空镜".to_string(),
                            mood: None,
                        },
                    ]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(mem3.mood_tags, vec!["禅意", "Quiet", "空镜"]);
        assert_eq!(mem3.ranges.len(), 2);
        let updated_range = mem3
            .ranges
            .iter()
            .find(|r| (r.start - 16.02).abs() < 0.01)
            .expect("upserted range");
        assert_eq!(updated_range.label, "竹叶水滴慢镜高潮");
        assert_eq!(updated_range.mood.as_deref(), Some("zen"));

        // Invalid range is rejected
        let invalid_range = store.remember_asset(
            &landscape_img,
            &AssetMemoryUpdate {
                ranges: Some(vec![LibraryClipRange {
                    start: 10.0,
                    end: 5.0,
                    label: "bad".to_string(),
                    mood: None,
                }]),
                ..Default::default()
            },
        );
        assert!(matches!(invalid_range, Err(LibraryError::InvalidInput(_))));

        // 4. Search immediately hits CJK tags/notes + has_delogo + orientation + tag filter
        let hits_cjk = store
            .search(&LibrarySearchQuery {
                query: Some("禅意 竹叶".to_string()),
                orientation: Some("landscape".to_string()),
                tag: Some("quiet".to_string()),
                has_delogo: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits_cjk.len(), 1);
        assert_eq!(hits_cjk[0].name, "05_bamboo_drop.png");
        assert_eq!(hits_cjk[0].delogos.len(), 1);

        // English FTS5 search + special character & operator query safety
        let hits_fts = store
            .search(&LibrarySearchQuery {
                query: Some("bamboo:drop \"quiet\"".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits_fts.len(), 1);
        assert_eq!(hits_fts[0].name, "05_bamboo_drop.png");

        // FTS5 operator/malformed punctuation must never fail with SQLite syntax errors
        let _ = store
            .search(&LibrarySearchQuery {
                query: Some("bamboo OR (NOT \"unclosed:quote".to_string()),
                ..Default::default()
            })
            .unwrap();

        // Portrait item does not match landscape filter or has_delogo
        let hits_portrait = store
            .search(&LibrarySearchQuery {
                orientation: Some("portrait".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits_portrait.len(), 1);
        assert_eq!(hits_portrait[0].name, "06_city_night.png");

        // 5. Replace and clear flags
        let mem4 = store
            .remember_asset(
                &landscape_img,
                &AssetMemoryUpdate {
                    tags: Some(vec!["黑白".to_string()]),
                    replace_tags: true,
                    clear_delogos: true,
                    clear_ranges: true,
                    notes: Some(String::new()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(mem4.mood_tags, vec!["黑白"]);
        assert!(mem4.delogos.is_empty());
        assert!(mem4.ranges.is_empty());
        assert!(mem4.notes.is_empty());

        // Clear tags flag
        let mem5 = store
            .remember_asset(
                &landscape_img,
                &AssetMemoryUpdate {
                    clear_tags: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(mem5.mood_tags.is_empty());

        store.verify_fts_integrity().unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn moved_or_copied_file_retains_memory_and_library_uri_resolves_cleanly() {
        let tmp = make_temp_dir("move_and_uri");
        let db_file = tmp.join("db/asset_library.sqlite");
        let root_a = tmp.join("zen_library");
        let root_b = tmp.join("other_project_media");
        let orig = root_a.join("05_竹叶水滴微距慢镜.png");
        let dup_a = root_a.join("shared_shot.png");
        let dup_b = root_a.join("sub/shared_shot.png");
        write_test_png(&orig, 320, 180, [45, 130, 80, 255]);
        write_test_png(&dup_a, 320, 180, [90, 90, 90, 255]);
        write_test_png(&dup_b, 320, 180, [110, 110, 110, 255]);

        // Exercise file-backed WAL database open() as well
        let store = AssetLibraryStore::open(&db_file)
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(root_a.clone());

        store.scan(Some(&root_a), true).unwrap();

        let delogo = DelogoRegion {
            x: 0.80,
            y: 0.05,
            w: 0.16,
            h: 0.07,
            feather: 0.015,
            mode: DelogoMode::SoftBlur,
            ..DelogoRegion::default()
        };
        let range = LibraryClipRange {
            start: 4.0,
            end: 10.5,
            label: "水滴特写".to_string(),
            mood: Some("zen".to_string()),
        };

        store
            .remember_asset(
                &orig,
                &AssetMemoryUpdate {
                    tags: Some(vec!["禅意".to_string()]),
                    delogos: Some(vec![delogo]),
                    ranges: Some(vec![range.clone()]),
                    ..Default::default()
                },
            )
            .unwrap();

        // Copy file to a brand-new unrelated directory -> memory follows content hash
        std::fs::create_dir_all(&root_b).unwrap();
        let copied = root_b.join("renamed_for_new_mv.png");
        std::fs::copy(&orig, &copied).unwrap();

        let mem_from_copy = store
            .lookup_memory_by_path(&copied)
            .unwrap()
            .expect("copied file must hit existing content-hash memory");
        assert_eq!(mem_from_copy.delogos, vec![delogo]);
        assert_eq!(mem_from_copy.ranges, vec![range]);
        assert_eq!(mem_from_copy.mood_tags, vec!["禅意"]);

        // Exact library:// resolution
        let resolved_exact = store
            .resolve_library_uri("library://05_竹叶水滴微距慢镜.png")
            .unwrap();
        assert_eq!(resolved_exact, normalize_library_path(&orig));

        // Search fallback resolution when uniquely matching
        let resolved_query = store.resolve_library_uri("library://竹叶水滴").unwrap();
        assert_eq!(resolved_query, normalize_library_path(&orig));

        // 0 hits -> NotFound error
        let err_missing = store
            .resolve_library_uri("library://nonexistent_clip_xyz")
            .unwrap_err();
        assert!(matches!(err_missing, LibraryError::NotFound(_)));

        // Ambiguous match -> AmbiguousUri listing candidates
        let err_ambig = store
            .resolve_library_uri("library://shared_shot.png")
            .unwrap_err();
        match err_ambig {
            LibraryError::AmbiguousUri { candidates, .. } => {
                assert_eq!(candidates.len(), 2);
            }
            other => panic!("expected AmbiguousUri, got {other:?}"),
        }

        // Disambiguating with relative suffix succeeds
        let resolved_suffix = store
            .resolve_library_uri("library://sub/shared_shot.png")
            .unwrap();
        assert_eq!(resolved_suffix, normalize_library_path(&dup_b));

        // index_single_file works for post-download auto-indexing
        let download_file = root_a.join("downloads/fresh_clip.png");
        write_test_png(&download_file, 320, 180, [200, 120, 40, 255]);
        let indexed = store
            .index_single_file(&download_file, true)
            .unwrap()
            .expect("downloaded media should be indexed");
        assert_eq!(indexed.name, "fresh_clip.png");
        assert_eq!(indexed.orientation, "landscape");

        store.verify_fts_integrity().unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn write_test_wav(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        let sample_rate: u32 = 48_000;
        let num_channels: u16 = 1;
        let bits_per_sample: u16 = 16;
        let num_samples: u32 = 4_800; // 0.1s
        let data_size = num_samples * u32::from(num_channels) * u32::from(bits_per_sample / 8);
        let byte_rate = sample_rate * u32::from(num_channels) * u32::from(bits_per_sample / 8);
        let block_align = num_channels * (bits_per_sample / 8);
        let mut buf = Vec::with_capacity(44 + data_size as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_size).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&num_channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_size.to_le_bytes());
        buf.resize(44 + data_size as usize, 0u8);
        std::fs::write(path, buf).expect("write test wav");
    }

    #[test]
    fn audio_orientation_is_audio_not_square_and_zero_dim_is_unknown() {
        assert_eq!(classify_orientation(MediaKind::Audio, 0, 0), "audio");
        assert_eq!(classify_orientation(MediaKind::Audio, 1920, 1080), "audio");
        assert_eq!(classify_orientation(MediaKind::Video, 0, 0), "unknown");
        assert_eq!(classify_orientation(MediaKind::Image, 0, 100), "unknown");
        assert_eq!(classify_orientation(MediaKind::Image, 200, 200), "square");

        let tmp = make_temp_dir("audio_orientation");
        let wav_path = tmp.join("zen_bell.wav");
        let square_path = tmp.join("square_still.png");
        write_test_wav(&wav_path);
        write_test_png(&square_path, 200, 200, [100, 100, 100, 255]);

        let store = AssetLibraryStore::open_in_memory()
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(tmp.clone());

        let report = store.scan(Some(&tmp), true).unwrap();
        assert_eq!(report.indexed_new_or_updated, 2);

        let square_hits = store
            .search(&LibrarySearchQuery {
                orientation: Some("square".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(square_hits.len(), 1);
        assert_eq!(square_hits[0].name, "square_still.png");

        let audio_hits = store
            .search(&LibrarySearchQuery {
                orientation: Some("audio".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(audio_hits.len(), 1);
        assert_eq!(audio_hits[0].name, "zen_bell.wav");
        assert_eq!(audio_hits[0].media_kind, "audio");
        assert_eq!(audio_hits[0].orientation, "audio");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn index_single_file_normalizes_path_before_existence_checks() {
        let tmp = make_temp_dir("index_single_norm");
        let root_dir = tmp.join("lib_root");
        let real_file = root_dir.join("clip_norm.png");
        write_test_png(&real_file, 320, 180, [80, 150, 90, 255]);

        let store = AssetLibraryStore::open_in_memory()
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(root_dir.clone());

        // Empty path is explicitly rejected
        assert!(matches!(
            store.index_single_file(Path::new(""), true),
            Err(LibraryError::InvalidInput(_))
        ));

        // Path with non-existent intermediate segment + `..` fails raw `Path::exists()` on POSIX,
        // but succeeds when `normalize_library_path` runs first.
        let unnormalized = root_dir.join("nonexistent_seg/../clip_norm.png");
        let indexed = store
            .index_single_file(&unnormalized, true)
            .unwrap()
            .expect("normalized path must resolve and index");
        assert_eq!(
            indexed.path,
            normalize_library_path(&real_file).to_string_lossy()
        );
        assert_eq!(indexed.name, "clip_norm.png");

        // Non-existent or unsupported files still return Ok(None)
        assert!(
            store
                .index_single_file(&root_dir.join("missing.png"), true)
                .unwrap()
                .is_none()
        );
        let txt = root_dir.join("notes.txt");
        std::fs::write(&txt, "not media").unwrap();
        assert!(store.index_single_file(&txt, true).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn scan_skips_external_symlinks_to_preserve_root_containment() {
        use std::os::unix::fs::symlink;

        let tmp = make_temp_dir("symlink_containment");
        let root_a = tmp.join("root_a");
        let root_b = tmp.join("root_b");
        let external_dir = tmp.join("external_unregistered");

        let img_a = root_a.join("owned_by_a.png");
        let img_b = root_b.join("owned_by_b.png");
        let img_ext = external_dir.join("outside.png");
        write_test_png(&img_a, 320, 180, [50, 100, 150, 255]);
        write_test_png(&img_b, 320, 180, [150, 100, 50, 255]);
        write_test_png(&img_ext, 320, 180, [200, 200, 200, 255]);

        let store = AssetLibraryStore::open_in_memory()
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(root_a.clone());

        store.add_root(Some(&root_a), Some("RootA")).unwrap();
        store.add_root(Some(&root_b), Some("RootB")).unwrap();
        store.scan(None, true).unwrap();

        // Create external symlinks inside root_a pointing to root_b and an unregistered directory
        symlink(&img_b, root_a.join("link_to_b.png")).unwrap();
        symlink(&img_ext, root_a.join("link_to_outside.png")).unwrap();

        let report_a = store.scan(Some(&root_a), true).unwrap();
        assert_eq!(report_a.scanned_files, 1);
        assert_eq!(report_a.skipped_unchanged, 1);
        assert_eq!(report_a.indexed_new_or_updated, 0);
        assert_eq!(report_a.marked_missing, 0);

        // root_b's item must still belong to RootB (not stolen by RootA)
        let hits_b = store
            .search(&LibrarySearchQuery {
                query: Some("owned_by_b".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits_b.len(), 1);
        assert_eq!(hits_b[0].root_label, "RootB");

        // Unregistered external file must never be indexed via symlink
        let hits_ext = store
            .search(&LibrarySearchQuery {
                query: Some("outside".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert!(hits_ext.is_empty());

        let roots = store.list_roots().unwrap();
        assert_eq!(roots.len(), 2);
        assert!(roots.iter().all(|r| r.item_count == 1));

        store.verify_fts_integrity().unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn empty_and_whitespace_paths_rejected_in_scan_remove_root_and_remember_asset() {
        let store = AssetLibraryStore::open_in_memory().unwrap();
        let update = AssetMemoryUpdate {
            notes: Some("should fail".to_string()),
            ..Default::default()
        };

        for bad in ["", "   ", "\t\n"] {
            let p = Path::new(bad);
            assert!(
                matches!(store.scan(Some(p), true), Err(LibraryError::InvalidInput(_))),
                "scan(Some({bad:?})) must reject empty/whitespace path"
            );
            assert!(
                matches!(store.remove_root(p), Err(LibraryError::InvalidInput(_))),
                "remove_root({bad:?}) must reject empty/whitespace path"
            );
            assert!(
                matches!(
                    store.remember_asset(p, &update),
                    Err(LibraryError::InvalidInput(_))
                ),
                "remember_asset({bad:?}) must reject empty/whitespace path"
            );
        }
        assert!(
            store.list_roots().unwrap().is_empty(),
            "rejected empty/whitespace scans must not register CWD as a root"
        );
    }

    #[test]
    fn full_scan_upgrades_fast_only_items_and_migrates_legacy_db_column() {
        let tmp = make_temp_dir("fast_only_upgrade");
        let root_dir = tmp.join("lib");
        let img_path = root_dir.join("sunset_lake.png");
        write_test_png(&img_path, 320, 180, [240, 180, 60, 255]);

        let store = AssetLibraryStore::open_in_memory()
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(root_dir.clone());

        let indexed = store
            .index_single_file(&img_path, true)
            .unwrap()
            .expect("fast single-file index must succeed");
        let fast_only_before: i64 = store
            .conn
            .query_row(
                "SELECT fast_only FROM library_items WHERE path = ?1",
                params![&indexed.path],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(fast_only_before, 1);

        // Subsequent fast scan skips unchanged and keeps fast_only = 1.
        let fast_rescan = store.scan(Some(&root_dir), true).unwrap();
        assert_eq!(fast_rescan.skipped_unchanged, 1);
        assert_eq!(fast_rescan.indexed_new_or_updated, 0);

        // Full scan (fast=false) upgrades fast_only=1 item to fast_only=0 with visual SceneTags.
        let full_scan = store.scan(Some(&root_dir), false).unwrap();
        assert_eq!(full_scan.indexed_new_or_updated, 1);
        assert_eq!(full_scan.skipped_unchanged, 0);

        let fast_only_after: i64 = store
            .conn
            .query_row(
                "SELECT fast_only FROM library_items WHERE path = ?1",
                params![&indexed.path],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(fast_only_after, 0);

        // Next full scan skips the now-upgraded item cleanly.
        let full_rescan = store.scan(Some(&root_dir), false).unwrap();
        assert_eq!(full_rescan.skipped_unchanged, 1);
        assert_eq!(full_rescan.indexed_new_or_updated, 0);

        // Verify safe migration when opening a legacy DB missing `fast_only`.
        let legacy_db = tmp.join("legacy.sqlite");
        {
            let conn = Connection::open(&legacy_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE library_roots (
                     id INTEGER PRIMARY KEY,
                     path TEXT UNIQUE NOT NULL,
                     label TEXT NOT NULL,
                     added_at INTEGER NOT NULL
                 );
                 CREATE TABLE library_items (
                     id INTEGER PRIMARY KEY,
                     path TEXT UNIQUE NOT NULL,
                     root_id INTEGER NOT NULL REFERENCES library_roots(id) ON DELETE CASCADE,
                     root_label TEXT NOT NULL,
                     content_hash TEXT NOT NULL,
                     file_key TEXT NOT NULL,
                     name TEXT NOT NULL,
                     media_kind TEXT NOT NULL,
                     width INTEGER NOT NULL,
                     height INTEGER NOT NULL,
                     duration_us INTEGER NOT NULL,
                     fps REAL NOT NULL,
                     orientation TEXT NOT NULL,
                     auto_tags_json TEXT NOT NULL,
                     searchable_text TEXT NOT NULL,
                     missing INTEGER NOT NULL DEFAULT 0,
                     indexed_at INTEGER NOT NULL
                 );",
            )
            .unwrap();
        }
        let migrated = AssetLibraryStore::open(&legacy_db).unwrap();
        let has_col: bool = migrated
            .conn
            .prepare("PRAGMA table_info(library_items)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .iter()
            .any(|c| c == "fast_only");
        assert!(has_col, "legacy DB must be migrated with fast_only column");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn posix_root_parent_dir_normalization_and_exact_case_insensitive_tag_filter() {
        assert_eq!(
            lexical_normalize_native(Path::new("/../foo")),
            PathBuf::from("/foo")
        );
        assert_eq!(
            lexical_normalize_native(Path::new("/a/../../foo")),
            PathBuf::from("/foo")
        );
        assert_eq!(
            lexical_normalize_native(Path::new("../../foo")),
            PathBuf::from("../../foo")
        );
        #[cfg(unix)]
        {
            let norm = normalize_library_path(Path::new("/../foo"));
            assert!(
                !norm.to_string_lossy().contains(".."),
                "normalized root parent path must not retain '..': {}",
                norm.display()
            );
            assert_eq!(norm, PathBuf::from("/foo"));
        }

        // Exact case-insensitive tag match: "zen" must NOT match "frozen".
        let tmp = make_temp_dir("exact_tag_match");
        let zen_img = tmp.join("clip_a.png");
        let frozen_img = tmp.join("clip_b.png");
        write_test_png(&zen_img, 320, 180, [40, 120, 80, 255]);
        write_test_png(&frozen_img, 320, 180, [180, 210, 240, 255]);

        let store = AssetLibraryStore::open_in_memory()
            .unwrap()
            .with_env_dir_override(None)
            .with_os_default_dir_override(tmp.clone());
        store.scan(Some(&tmp), true).unwrap();

        store
            .remember_asset(
                &zen_img,
                &AssetMemoryUpdate {
                    tags: Some(vec!["Zen".to_string()]),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .remember_asset(
                &frozen_img,
                &AssetMemoryUpdate {
                    tags: Some(vec!["frozen".to_string()]),
                    ..Default::default()
                },
            )
            .unwrap();

        let hits = store
            .search(&LibrarySearchQuery {
                tag: Some("zen".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1, "tag='zen' must only match exact tag 'Zen'");
        assert_eq!(hits[0].name, "clip_a.png");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
