//! SQLite FTS5 + CJK substring fallback store for AI visual media notes.
//!
//! Notes are keyed by `media_analyzer::file_fingerprint_hash(path)` (`path|len|mtime_secs`)
//! so replacing or modifying a media file on disk cleanly invalidates stale notes, and notes
//! stay strictly out of the portable CollieCut project JSON.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use media_analyzer::file_fingerprint_hash;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value as SqlValue};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by [`MediaNotesStore`].
#[derive(Debug, Error)]
pub enum NotesError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// A search hit returned by [`MediaNotesStore::search_notes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteHit {
    pub file_key: String,
    pub path: String,
    pub name: String,
    pub notes: String,
    pub snippet: String,
    pub updated_at: i64,
}

/// Returns the default OS app-data SQLite path (`CollieCut/media_notes.sqlite`).
pub fn default_notes_db_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library/Application Support/CollieCut/media_notes.sqlite");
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
                .join("media_notes.sqlite");
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("CollieCut/media_notes.sqlite");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join(".local/share/CollieCut/media_notes.sqlite");
        }
    }

    std::env::temp_dir().join("CollieCut/media_notes.sqlite")
}

/// Persistent SQLite + FTS5 visual media notes store.
pub struct MediaNotesStore {
    conn: Connection,
}

impl MediaNotesStore {
    /// Opens (and initializes if needed) a file-backed SQLite database at `path`.
    pub fn open(path: &Path) -> Result<Self, NotesError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let _ = conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        );
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    /// Opens an ephemeral in-memory SQLite database (ideal for unit/integration tests).
    pub fn open_in_memory() -> Result<Self, NotesError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    /// Opens the OS-standard `CollieCut/media_notes.sqlite` database.
    pub fn open_default() -> Result<Self, NotesError> {
        Self::open(&default_notes_db_path())
    }

    fn init_schema(&self) -> Result<(), NotesError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS media_notes (
                 id INTEGER PRIMARY KEY,
                 file_key TEXT UNIQUE NOT NULL,
                 path TEXT NOT NULL,
                 name TEXT NOT NULL,
                 notes TEXT NOT NULL,
                 updated_at INTEGER NOT NULL
             );

             CREATE INDEX IF NOT EXISTS idx_media_notes_path ON media_notes(path);

             CREATE VIRTUAL TABLE IF NOT EXISTS media_notes_fts USING fts5(
                 name,
                 notes,
                 content='media_notes',
                 content_rowid='id'
             );

             CREATE TRIGGER IF NOT EXISTS media_notes_ai AFTER INSERT ON media_notes BEGIN
                 INSERT INTO media_notes_fts(rowid, name, notes)
                 VALUES (new.id, new.name, new.notes);
             END;

             CREATE TRIGGER IF NOT EXISTS media_notes_ad AFTER DELETE ON media_notes BEGIN
                 INSERT INTO media_notes_fts(media_notes_fts, rowid, name, notes)
                 VALUES ('delete', old.id, old.name, old.notes);
             END;

             CREATE TRIGGER IF NOT EXISTS media_notes_au AFTER UPDATE ON media_notes BEGIN
                 INSERT INTO media_notes_fts(media_notes_fts, rowid, name, notes)
                 VALUES ('delete', old.id, old.name, old.notes);
                 INSERT INTO media_notes_fts(rowid, name, notes)
                 VALUES (new.id, new.name, new.notes);
             END;",
        )?;
        Ok(())
    }

    /// Inserts or updates visual notes for `path`, keyed by its current file fingerprint hash.
    ///
    /// Any stale row previously stored for the same `path` under an older fingerprint is removed
    /// so FTS search never surfaces outdated notes for replaced files.
    pub fn upsert_note(&self, path: &str, name: &str, notes: &str) -> Result<String, NotesError> {
        let file_key = file_fingerprint_hash(Path::new(path));
        let updated_at = now_unix_secs();
        let clean_notes = notes.trim();

        self.conn.execute(
            "DELETE FROM media_notes WHERE path = ?1 AND file_key != ?2",
            params![path, &file_key],
        )?;

        self.conn.execute(
            "INSERT INTO media_notes (file_key, path, name, notes, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(file_key) DO UPDATE SET
                 path = excluded.path,
                 name = excluded.name,
                 notes = excluded.notes,
                 updated_at = excluded.updated_at",
            params![&file_key, path, name, clean_notes, updated_at],
        )?;

        Ok(file_key)
    }

    /// Looks up saved notes for `path` using its current disk fingerprint hash.
    /// Returns `None` if no note exists or if the file changed on disk since the note was written.
    pub fn get_note(&self, path: &str) -> Result<Option<String>, NotesError> {
        let file_key = file_fingerprint_hash(Path::new(path));
        self.get_note_by_key(&file_key)
    }

    /// Looks up saved notes directly by `file_key`.
    pub fn get_note_by_key(&self, file_key: &str) -> Result<Option<String>, NotesError> {
        let note = self
            .conn
            .query_row(
                "SELECT notes FROM media_notes WHERE file_key = ?1",
                params![file_key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(note)
    }

    /// Deletes any stored note associated with `path` (matching current fingerprint or path).
    pub fn delete_note(&self, path: &str) -> Result<bool, NotesError> {
        let file_key = file_fingerprint_hash(Path::new(path));
        let deleted = self.conn.execute(
            "DELETE FROM media_notes WHERE file_key = ?1 OR path = ?2",
            params![&file_key, path],
        )?;
        Ok(deleted > 0)
    }

    /// Runs SQLite FTS5's built-in `'integrity-check'` to verify the external-content FTS5 index
    /// matches the `media_notes` base table.
    pub fn verify_fts_integrity(&self) -> Result<(), NotesError> {
        self.conn.execute(
            "INSERT INTO media_notes_fts(media_notes_fts) VALUES('integrity-check')",
            [],
        )?;
        Ok(())
    }

    /// Searches stored notes using FTS5 token search (with safe special-character escaping) and
    /// CJK / substring `LIKE` fallback so Chinese queries without spaces match reliably.
    pub fn search_notes(&self, query: &str, limit: usize) -> Result<Vec<NoteHit>, NotesError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let capped_limit = limit.min(200) as i64;

        if !contains_cjk(trimmed)
            && !trimmed.chars().any(|c| matches!(c, '%' | '_' | '\\'))
            && let Some(fts_query) = build_safe_fts5_query(trimmed)
            && let Ok(hits) = self.search_fts5(&fts_query, capped_limit)
            && !hits.is_empty()
        {
            return Ok(hits);
        }

        self.search_like_fallback(trimmed, capped_limit)
    }

    fn search_fts5(&self, fts_query: &str, limit: i64) -> Result<Vec<NoteHit>, NotesError> {
        let mut stmt = self.conn.prepare(
            "SELECT m.file_key, m.path, m.name, m.notes,
                    snippet(media_notes_fts, 1, '[', ']', '...', 16),
                    m.updated_at
             FROM media_notes_fts
             JOIN media_notes m ON m.id = media_notes_fts.rowid
             WHERE media_notes_fts MATCH ?1
             ORDER BY bm25(media_notes_fts)
             LIMIT ?2",
        )?;

        let rows = stmt.query_map(params![fts_query, limit], |row| {
            let notes: String = row.get(3)?;
            let raw_snippet: Option<String> = row.get(4)?;
            let snippet = raw_snippet
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| truncate_snippet(&notes, 120));
            Ok(NoteHit {
                file_key: row.get(0)?,
                path: row.get(1)?,
                name: row.get(2)?,
                notes,
                snippet,
                updated_at: row.get(5)?,
            })
        })?;

        let mut hits = Vec::new();
        for row in rows {
            hits.push(row?);
        }
        Ok(hits)
    }

    fn search_like_fallback(&self, query: &str, limit: i64) -> Result<Vec<NoteHit>, NotesError> {
        let terms: Vec<&str> = query.split_whitespace().take(8).collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        let mut sql = String::from(
            "SELECT file_key, path, name, notes, updated_at FROM media_notes WHERE ",
        );
        let mut bind_vals: Vec<SqlValue> = Vec::with_capacity(terms.len() + 1);

        for (idx, term) in terms.iter().enumerate() {
            if idx > 0 {
                sql.push_str(" AND ");
            }
            let p = idx + 1;
            sql.push_str(&format!(
                "(name LIKE ?{p} ESCAPE '\\' OR notes LIKE ?{p} ESCAPE '\\')"
            ));
            bind_vals.push(SqlValue::Text(format!("%{}%", escape_like_term(term))));
        }

        let limit_param = terms.len() + 1;
        sql.push_str(&format!(" ORDER BY updated_at DESC LIMIT ?{limit_param}"));
        bind_vals.push(SqlValue::Integer(limit));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(bind_vals), |row| {
            let name: String = row.get(2)?;
            let notes: String = row.get(3)?;
            let snippet = build_like_snippet(&notes, &name, &terms);
            Ok(NoteHit {
                file_key: row.get(0)?,
                path: row.get(1)?,
                name,
                notes,
                snippet,
                updated_at: row.get(4)?,
            })
        })?;

        let mut hits = Vec::new();
        for row in rows {
            hits.push(row?);
        }
        Ok(hits)
    }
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

/// Converts arbitrary user input into a safe FTS5 MATCH query where every extracted word token
/// is double-quoted with prefix matching (`"token"*`), preventing FTS5 syntax errors on quotes,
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

fn build_like_snippet(notes: &str, name: &str, terms: &[&str]) -> String {
    let source = if notes.trim().is_empty() { name } else { notes };
    let lower_src = source.to_lowercase();

    for term in terms {
        let lower_term = term.to_lowercase();
        if let Some(byte_pos) = lower_src.find(&lower_term) {
            let chars: Vec<char> = source.chars().collect();
            let char_idx = lower_src[..byte_pos].chars().count().min(chars.len());
            let start = char_idx.saturating_sub(24);
            let end = (char_idx + term.chars().count() + 48)
                .min(chars.len())
                .max(start);
            let mut snippet = String::new();
            if start > 0 {
                snippet.push_str("...");
            }
            for &ch in &chars[start..end] {
                snippet.push(ch);
            }
            if end < chars.len() {
                snippet.push_str("...");
            }
            return snippet;
        }
    }

    truncate_snippet(source, 120)
}

fn truncate_snippet(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        text.to_string()
    } else {
        let mut s: String = chars[..max_chars].iter().collect();
        s.push_str("...");
        s
    }
}
