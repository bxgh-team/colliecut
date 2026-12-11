# CollieCut Global Asset Library & Asset Memory Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver CollieCut's zero-copy, cross-platform Global Asset Library with customizable OS-native default path (`~/Movies/CollieCut/Library` on macOS, `%USERPROFILE%\Videos\CollieCut\Library` on Windows, `~/Videos/CollieCut/Library` on Linux), fast head/tail content-hash Asset Memory (`mood_tags`, `notes`, `delogos[]`, `ranges[]`), automatic Delogo inheritance across Storyboard/MCP/GUI, CLI/MCP/GUI Library browsing, and unified download fallback.

**Architecture:** `media-analyzer` adds path-independent `fast_content_hash` (`len + head 64 KiB + tail 64 KiB`). `mcp-server::library` owns the standalone SQLite + FTS5 + CJK `LIKE` database (`CollieCut/asset_library.sqlite`, strictly decoupled from `media_notes.sqlite`), root/default-dir management, incremental scanner, memory store, and `library://` resolver. `storyboard.rs`, `handlers_timeline.rs`, `handlers_pro.rs`, and `app-egui` wire up zero-copy search/import, automatic Delogo inheritance (with single-step Undo), CLI `colliecut library ...`, Media Bin `Project | Library` switching, and Inspector "Save Delogo to Library".

**Tech Stack:** Rust (Edition 2024, `rusqlite` bundled SQLite + FTS5, `serde`/`serde_json`, `clap`, `egui`), JSON Schema Draft 2020-12.

**Spec:** `docs/superpowers/specs/2026-12-11-global-asset-library-design.md`

## Global Constraints

- Preserve CollieCut's strict MIT + LGPL-2.1+ boundary; introduce ZERO new external Cargo crates, zero background filesystem watchers, and zero source-file copying.
- Keep `asset_library.sqlite` strictly decoupled from `media_notes.sqlite` (`notes.rs` remains untouched).
- Cross-platform default library path must use native `PathBuf` joins and support Windows paths (`%USERPROFILE%\Videos\CollieCut\Library`, `\` separators, drive letters, `\\?\` verbatim stripping), macOS (`~/Movies/CollieCut/Library`), and Linux (`$XDG_VIDEOS_DIR/CollieCut/Library` or `~/Videos/CollieCut/Library`).
- Path resolution precedence: explicit arg → `COLLIECUT_LIBRARY_DIR` env → persisted `library_settings.default_library_dir` → OS default. All path-optional operations (`library scan`, `library add`, CLI `search-media`, GUI URL download, MCP `download_media`) fall back to the effective default dir.
- `asset_memory` is keyed strictly by `fast_content_hash` (never FK-cascaded on root deletion or missing files); disconnected drives mark `missing = 1` without deleting memory.
- Delogo inheritance defaults to `true` across Storyboard (`inherit_delogo`), MCP `add_clip` (`inherit_delogo`), and GUI timeline insertion (in one atomic Undo step), while never silently writing memory on storyboard compile.

## Review Focus

1. **Cross-platform Windows path normalization & `~/` expansion**: Windows `C:\Users\...\Videos\CollieCut\Library` and `\\?\C:\...` verbatim paths normalize cleanly without corrupting drive letters or separators (pinned in Task 2).
2. **Nested/overlapping roots & disconnected drive survival**: adding a parent root over a child root re-parents `library_items` cleanly; vanished files set `missing = 1` without deleting `asset_memory` (pinned in Task 2).
3. **`remember` partial updates never clobber omitted fields**: saving `delogos` alone preserves `mood_tags`/`notes`/`ranges`; `tags` union-appends case-insensitively and `ranges` upserts within `0.05s` unless `replace_*`/`clear_*` is passed (pinned in Task 2).
4. **Moved/copied file still inherits Delogo via `fast_content_hash`**: copying a remembered video into another project's `media/` folder still inherits its exact `delogos` in Storyboard, MCP `add_clip`, and GUI timeline add (pinned in Tasks 1, 3, 4, 6).
5. **Empty-roots default-path fallback & default-dir change auto-registration**: `scan` with zero registered roots scans the effective default dir; changing `default_library_dir` auto-registers the new folder in `library_roots` so an immediate `scan` indexes it (pinned in Task 2).

---

## File Structure Overview

- **Content Fingerprinting (`media-analyzer`)**
  - Modify: `crates/media-analyzer/src/{cache.rs, lib.rs}` — `fast_content_hash`.
- **SQLite Library Engine (`mcp-server`)**
  - Create: `crates/mcp-server/src/library.rs` — `AssetLibraryStore`, `LibraryRoot`, `LibraryClipRange`, `AssetMemory`, `AssetMemoryUpdate`, `LibraryItem`, `LibrarySearchQuery`, `LibraryScanReport`, `LibraryConfigReport`, `os_default_library_dir`, `default_library_db_path`.
  - Modify: `crates/mcp-server/src/lib.rs` — export `library`.
- **Storyboard & Schema (`mcp-server`, `schemas/`)**
  - Modify: `crates/mcp-server/src/storyboard.rs` — `StoryboardShot.inherit_delogo`, `library://` URI resolution, automatic `asset_memory.delogos` inheritance with transparent report warning.
  - Modify: `schemas/storyboard.schema.json` — document `inherit_delogo` and `library://` shot paths.
- **MCP Tools & Unified Download (`mcp-server`)**
  - Modify: `crates/mcp-server/src/tools/{schema.rs, mod.rs, handlers_pro.rs, handlers_timeline.rs}` — 5 new library tools (68 → 73), `add_clip(inherit_delogo?)`, `download_media` default dir fallback + auto-index.
  - Modify: `crates/mcp-server/tests/functional_all_56_tools_e2e_tests.rs` — update tool count to `73`.
  - Create: `crates/mcp-server/tests/library_mcp_tests.rs` — isolated MCP library & inheritance E2E tests.
- **CLI, Native Folder Picker & GUI (`app-egui`, `skills/`)**
  - Modify: `crates/app-egui/src/file_dialog.rs` — cross-platform `pick_folder_in`.
  - Modify: `crates/app-egui/src/{agent_cli.rs, main.rs}` — `CliCommand::Library`, `run_search_media` default download dir + auto-index, GUI URL download default dir + auto-index, background scan job, Inspector save-delogo handler, GUI timeline Delogo auto-inheritance.
  - Modify: `crates/app-egui/src/{state.rs, i18n.rs, ui/mod.rs, ui/media_bin.rs, ui/inspector.rs}` — `Project | Library` Media Bin tab, default-dir display + Change Default Folder + Add Root + Refresh Scan + search/filters + zero-copy Import, Inspector "Save Delogo to Library" button.
  - Modify: `skills/colliecut-video-editor/SKILL.md` — document Global Asset Library & Delogo memory workflow.

---

### Task 1: Path-Independent Fast Content Fingerprint (`crates/media-analyzer`)

**Files:**
- Modify: `crates/media-analyzer/src/cache.rs`
- Modify: `crates/media-analyzer/src/lib.rs`

**Interfaces:**
- Produces (exported from `media_analyzer`):
  - `pub fn fast_content_hash(path: &Path) -> Result<String, std::io::Error>` — deterministic 32-char lowercase hex (128-bit dual FNV-1a) computed from `file_len.to_le_bytes()`, first `65536` bytes, and last `65536` bytes (reads full file once when `file_len <= 131072`).

- [ ] **Step 1: Write failing unit tests in `crates/media-analyzer/src/cache.rs`**

Cover:
- `fast_content_hash_is_path_independent_across_rename_and_copy`: write a 200 KiB synthetic file (larger than 128 KiB), copy it to a different directory with a different filename -> `fast_content_hash` is identical (32 hex chars) while `file_fingerprint_hash` differs!
- `fast_content_hash_detects_head_tail_and_length_changes`: flipping 1 byte in first 64 KiB, flipping 1 byte in last 64 KiB, or appending 1 byte each produce a different hash; small files (`<= 128 KiB`, including 0-byte empty file) hash deterministically; missing file returns `Err(io::ErrorKind::NotFound)`.

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p media-analyzer cache`
Expected: FAIL (`fast_content_hash` undefined).

- [ ] **Step 3: Implement `fast_content_hash` in `crates/media-analyzer/src/cache.rs` and re-export in `crates/media-analyzer/src/lib.rs`**

Use two independent 64-bit FNV-1a accumulators (distinct seeds/salts) over `len.to_le_bytes()`, head chunk (up to 64 KiB), and tail chunk (up to 64 KiB via `SeekFrom::End(-65536)` when `len > 131072`), formatting as `format!("{h1:016x}{h2:016x}")`.

- [ ] **Step 4: Run tests to verify pass**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p media-analyzer`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/media-analyzer/src/cache.rs crates/media-analyzer/src/lib.rs
git commit -m "feat(library): add path-independent fast_content_hash in media-analyzer"
```

---

### Task 2: Local SQLite Global Asset Library & Memory Engine (`crates/mcp-server/src/library.rs`)

**Files:**
- Create: `crates/mcp-server/src/library.rs`
- Modify: `crates/mcp-server/src/lib.rs`

**Interfaces:**
- Consumes: `media_analyzer::{fast_content_hash, file_fingerprint_hash, tag_media_file}`, `media_engine::{DecodeBackend, probe_media}`, `project_model::{DelogoRegion, MediaKind, strip_verbatim_prefix}`, `rusqlite`.
- Produces (exported from `mcp_server::library`):
  - `pub const ENV_LIBRARY_DB: &str = "COLLIECUT_LIBRARY_DB";`
  - `pub const ENV_LIBRARY_DIR: &str = "COLLIECUT_LIBRARY_DIR";`
  - `pub fn os_default_library_dir() -> PathBuf` (with testable `os_default_library_dir_for(...)` helper covering Windows `USERPROFILE`/`HOMEDRIVE+HOMEPATH`, macOS `Movies`, Linux `XDG_VIDEOS_DIR`/`Videos`)
  - `pub fn default_library_db_path() -> PathBuf`
  - `pub fn normalize_library_path(raw: &Path) -> PathBuf` (expands `~/`, strips Windows `\\?\` verbatim prefix, cleans separators)
  - `pub enum DefaultDirSource { Env, Custom, OsDefault }`
  - `pub struct LibraryConfigReport { pub default_dir: String, pub source: DefaultDirSource, pub os_default_dir: String, pub db_path: String, pub roots: Vec<LibraryRoot> }`
  - `pub struct LibraryRoot { pub id: i64, pub path: String, pub label: String, pub added_at: i64, pub item_count: usize }`
  - `pub struct LibraryClipRange { pub start: f64, pub end: f64, pub label: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub mood: Option<String> }`
  - `pub struct AssetMemory { pub content_hash: String, pub delogos: Vec<DelogoRegion>, pub ranges: Vec<LibraryClipRange>, pub mood_tags: Vec<String>, pub notes: String, pub updated_at: i64 }`
  - `pub struct AssetMemoryUpdate { pub tags: Option<Vec<String>>, pub replace_tags: bool, pub clear_tags: bool, pub notes: Option<String>, pub delogos: Option<Vec<DelogoRegion>>, pub clear_delogos: bool, pub ranges: Option<Vec<LibraryClipRange>>, pub replace_ranges: bool, pub clear_ranges: bool }`
  - `pub struct LibraryItem { pub id: i64, pub path: String, pub root_label: String, pub content_hash: String, pub name: String, pub media_kind: String, pub width: u32, pub height: u32, pub duration_sec: f64, pub fps: f64, pub orientation: String, pub auto_tags: Vec<String>, pub mood_tags: Vec<String>, pub notes: String, pub delogos: Vec<DelogoRegion>, pub ranges: Vec<LibraryClipRange>, pub missing: bool }`
  - `pub struct LibrarySearchQuery { pub query: Option<String>, pub orientation: Option<String>, pub kind: Option<String>, pub tag: Option<String>, pub min_duration: Option<f64>, pub max_duration: Option<f64>, pub has_delogo: bool, pub include_missing: bool, pub limit: usize }`
  - `pub struct LibraryScanReport { pub roots_scanned: usize, pub scanned_files: usize, pub indexed_new_or_updated: usize, pub skipped_unchanged: usize, pub marked_missing: usize, pub errors: Vec<String> }`
  - `pub struct AssetLibraryStore` with:
    - `open(path: &Path)`, `open_default()`, `open_in_memory()`
    - `config_report() -> Result<LibraryConfigReport, LibraryError>`
    - `effective_default_dir() -> Result<(PathBuf, DefaultDirSource), LibraryError>`
    - `set_default_dir(dir: &Path) -> Result<LibraryConfigReport, LibraryError>` (persists setting AND auto-registers root!)
    - `reset_default_dir() -> Result<LibraryConfigReport, LibraryError>`
    - `add_root(dir: Option<&Path>, label: Option<&str>) -> Result<LibraryRoot, LibraryError>` (handles nested/overlapping roots: child inside parent returns parent; parent over existing children re-parents items cleanly!)
    - `remove_root(dir: &Path) -> Result<bool, LibraryError>` (preserves `asset_memory`!)
    - `list_roots() -> Result<Vec<LibraryRoot>, LibraryError>`
    - `scan(dir: Option<&Path>, fast: bool) -> Result<LibraryScanReport, LibraryError>` (no dir -> scans all roots, auto-registering default dir if empty; explicit dir -> auto-registers if uncovered!)
    - `index_single_file(path: &Path, fast: bool) -> Result<Option<LibraryItem>, LibraryError>` (for post-download auto-indexing!)
    - `remember_asset(path: &Path, update: &AssetMemoryUpdate) -> Result<AssetMemory, LibraryError>` (refreshes `searchable_text` on all matching `library_items`!)
    - `lookup_memory_by_path(path: &Path) -> Result<Option<AssetMemory>, LibraryError>`
    - `lookup_memory_by_hash(content_hash: &str) -> Result<Option<AssetMemory>, LibraryError>`
    - `search(query: &LibrarySearchQuery) -> Result<Vec<LibraryItem>, LibraryError>`
    - `resolve_library_uri(uri: &str) -> Result<PathBuf, LibraryError>`

- [ ] **Step 1: Write failing unit tests in `crates/mcp-server/src/library.rs`**

Cover all Review Focus items:
- `default_dir_resolution_precedence_and_windows_path_formatting`: verifies OS-default resolution helper for macOS/Windows/Linux (including Windows `%USERPROFILE%\Videos\CollieCut\Library` and `\\?\C:\...` stripping), `set_default_dir` auto-registering the new root, and `reset_default_dir` (Review Focus #1 & #5).
- `scan_empty_roots_uses_default_dir_and_handles_nested_roots_and_missing_files`: verifies empty-roots `scan(None, true)` auto-registers default dir; adding a nested child returns parent; adding a parent over an existing child re-parents items without losing `asset_memory`; deleting a file marks `missing = 1` while `asset_memory` stays intact (Review Focus #2 & #5).
- `remember_merge_replace_clear_semantics_preserve_omitted_fields_and_refresh_fts`: saves `mood_tags` + `notes` + `ranges`, then updates `delogos` alone -> verifies `mood_tags`/`notes`/`ranges` untouched; appends `tags` with case-insensitive dedup; upserts `ranges` within `0.05s`; verifies CJK search (`"禅意"`, `"竹叶"`) + `has_delogo` + `orientation` filters hit immediately (Review Focus #3).
- `moved_or_copied_file_retains_memory_and_library_uri_resolves_cleanly`: copies remembered image/video to a brand-new path -> `lookup_memory_by_path` returns identical `delogos` and `ranges`; `resolve_library_uri("library://...")` resolves exact name, errors on 0 hits, and lists candidates on ambiguous match (Review Focus #4).

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server library::tests`
Expected: FAIL (`library` module does not exist yet).

- [ ] **Step 3: Implement `crates/mcp-server/src/library.rs` and export in `crates/mcp-server/src/lib.rs`**

Follow the proven FTS5 + CJK `LIKE` escaping pattern from `notes.rs`, WAL mode + `busy_timeout = 5000`, recursive walk capped at depth 8 skipping hidden `.` dirs and `publish`/`target`/`node_modules`, and `fast_content_hash` keying on `asset_memory`.

- [ ] **Step 4: Run tests to verify pass**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server library::tests`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/mcp-server/src/library.rs crates/mcp-server/src/lib.rs
git commit -m "feat(library): implement SQLite global asset library, customizable default path, and content-hash memory"
```

---

### Task 3: Storyboard 2.0 `library://` URI Resolution & Default Delogo Inheritance

**Files:**
- Modify: `crates/mcp-server/src/storyboard.rs`
- Modify: `schemas/storyboard.schema.json`

**Interfaces:**
- Consumes: `crate::library::AssetLibraryStore` (`open_default()`, `resolve_library_uri`, `lookup_memory_by_path`).
- Produces:
  - `StoryboardShot.inherit_delogo: bool` (`#[serde(default = "default_true")]`).
  - `compile_storyboard_into_project` resolves `shots[].path` starting with `"library://"` via `AssetLibraryStore::open_default()`, and whenever `shot.delogo.is_none() && shot.delogos.is_empty() && shot.inherit_delogo` looks up `asset_memory.delogos` by `fast_content_hash` (best-effort if DB doesn't exist), applies up to 4 regions, and records a clear message in `compile_report.warnings`.
  - Updated `schemas/storyboard.schema.json` documenting `inherit_delogo` and `library://`.

- [ ] **Step 1: Write failing tests in `crates/mcp-server/src/storyboard.rs`**

Using a temp SQLite DB via `COLLIECUT_LIBRARY_DB` (serialized/guarded cleanly so parallel tests don't collide, or passing an optional store helper):
- `storyboard_resolves_library_uri_and_inherits_delogos_by_content_hash`: indexes a synthetic PNG/MP4 in a temp library, saves 2 `DelogoRegion`s via `remember_asset`, copies the file to a separate folder, compiles a 3-shot storyboard:
  1. Shot 1 uses `"library://<filename>"` (omitting `delogos`, default `inherit_delogo: true`) -> resolves path AND inherits both `DelogoRegion`s + emits compile report warning!
  2. Shot 2 uses the copied file path with `"inherit_delogo": false` -> has 0 delogos!
  3. Shot 3 uses the copied file path with explicit `delogos: [1 region]` -> uses explicit 1 region, NOT inherited 2 regions! (Review Focus #4)
- `storyboard_schema_includes_shot_inherit_delogo`: verifies `schemas/storyboard.schema.json` declares `inherit_delogo` on shots.

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server storyboard::tests`
Expected: FAIL (`inherit_delogo` / `library://` not implemented).

- [ ] **Step 3: Implement `library://` resolution, `inherit_delogo`, and schema update**

Open `AssetLibraryStore::open_default()` once lazily per `compile_storyboard_into_project` call (returning `None` gracefully if DB cannot be opened when no `library://` URI is used, so offline/read-only compiles never break!).

- [ ] **Step 4: Run tests to verify pass**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server storyboard::tests`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/mcp-server/src/storyboard.rs schemas/storyboard.schema.json
git commit -m "feat(storyboard): support library:// URIs and automatic content-hash delogo inheritance"
```

---

### Task 4: MCP Library Tools (68 → 73), `add_clip` Delogo Inheritance & `download_media` Default Dir

**Files:**
- Modify: `crates/mcp-server/src/tools/schema.rs`
- Modify: `crates/mcp-server/src/tools/mod.rs`
- Modify: `crates/mcp-server/src/tools/handlers_pro.rs`
- Modify: `crates/mcp-server/src/tools/handlers_timeline.rs`
- Modify: `crates/mcp-server/tests/functional_all_56_tools_e2e_tests.rs`
- Create: `crates/mcp-server/tests/library_mcp_tests.rs`

**Interfaces:**
- Consumes: `crate::library::*`.
- Produces:
  - 5 new MCP tools (`68 -> 73`):
    1. `library_config`: `{ default_dir?, reset_default? }`
    2. `library_add_root`: `{ path?, label? }`
    3. `library_scan`: `{ path?, fast? }`
    4. `library_search`: `{ query?, orientation?, kind?, tag?, min_duration?, max_duration?, has_delogo?, limit? }`
    5. `library_remember`: `{ path, tags?, replace_tags?, clear_tags?, notes?, delogos?, clear_delogos?, ranges?, replace_ranges?, clear_ranges? }`
  - `add_clip` gains optional `inherit_delogo?: bool` (default `true`): auto-applies remembered `delogos` in the same `mutate_active` atomic Undo step!
  - `download_media` (when `output_dir` omitted and `host.state().cache_dir` is `None`): defaults to `<effective_default_library_dir>/downloads` and calls best-effort `store.index_single_file(&saved_path, true)`.

- [ ] **Step 1: Write failing tests in `crates/mcp-server/tests/library_mcp_tests.rs`**

Cover (isolated with temp `COLLIECUT_LIBRARY_DB` & `COLLIECUT_LIBRARY_DIR`):
- `mcp_library_config_scan_remember_and_search_end_to_end`: exercises `library_config`, `library_add_root`, `library_scan`, `library_remember`, `library_search` (CJK mood tags, `has_delogo`, `orientation`).
- `mcp_add_clip_inherits_remembered_delogos_and_supports_opt_out`: remembers 2 Delogo regions on a media file, copies it to a new path, imports it via `import_media`, calls `add_clip` (default `inherit_delogo: true`) -> asserts clip has 2 delogos and Undo removes clip atomically; calls `add_clip` with `inherit_delogo: false` -> asserts 0 delogos (Review Focus #4).

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server --test library_mcp_tests`
Expected: FAIL (tools not registered yet).

- [ ] **Step 3: Implement the 5 MCP tools, `add_clip` inheritance, `download_media` fallback, and update E2E tool count (`68 -> 73`)**

- Register schemas in `schema.rs`, dispatch in `mod.rs`, implement in `handlers_pro.rs`, update `tool_add_clip` in `handlers_timeline.rs`, update `functional_all_56_tools_e2e_tests.rs` (`>= 73` tools + exercise `library_config`/`library_search`).

- [ ] **Step 4: Run full `mcp-server` test suite**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/mcp-server/
git commit -m "feat(mcp): add 5 global library tools, add_clip delogo inheritance, and default download dir"
```

---

### Task 5: CLI `colliecut library ...`, Unified Download Fallback & Native Folder Picker (`app-egui`)

**Files:**
- Modify: `crates/app-egui/src/file_dialog.rs`
- Modify: `crates/app-egui/src/agent_cli.rs`
- Modify: `crates/app-egui/src/main.rs`

**Interfaces:**
- Consumes: `mcp_server::library::*`.
- Produces:
  - `file_dialog::pick_folder_in(initial_dir: Option<&Path>, title: &str) -> Option<PathBuf>` (cross-platform: macOS `osascript choose folder`, Windows PowerShell `FolderBrowserDialog`, Linux `zenity --file-selection --directory`).
  - CLI `CliCommand::Library { action: LibraryCommand }` with subcommands:
    - `config [--default-dir <DIR>] [--reset-default]`
    - `add [<DIR>] [--label <NAME>]`
    - `remove <DIR>`
    - `roots`
    - `scan [<DIR>] [--fast]`
    - `search [<QUERY>] [--orientation ...] [--kind ...] [--tag ...] [--min-dur ...] [--max-dur ...] [--has-delogo] [--limit N]`
    - `remember <FILE> [--tags <CSV>] [--replace-tags] [--clear-tags] [--notes <TEXT>] [--delogos <JSON>] [--clear-delogos] [--range <START:END[:LABEL]>]... [--replace-ranges] [--clear-ranges]`
  - `run_search_media` falls back to `<effective_default_library_dir>/downloads` when `--download-dir` is omitted and downloads occur, plus best-effort `index_single_file(..., true)` on each downloaded file.

- [ ] **Step 1: Write failing tests in `crates/app-egui/src/agent_cli.rs`**

Cover:
- `cli_parses_all_library_subcommands`: parses `library config --default-dir ...`, `library add`, `library scan --fast`, `library search 禅意 --orientation landscape --has-delogo`, `library remember clip.mp4 --tags 禅意,竹林 --range 16.0:24.0:高潮`.
- `parse_cli_library_range_and_delogos_validates_inputs`: verifies valid `16.0:24.0:高潮`, `16.0:24.0`, and rejects `end <= start` or negative timestamps.
- `run_library_cli_end_to_end_with_temp_db`: runs `config`, `scan`, `remember`, `search` against temp `COLLIECUT_LIBRARY_DB` & `COLLIECUT_LIBRARY_DIR`.

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui --lib library`
Expected: FAIL (`CliCommand::Library` undefined).

- [ ] **Step 3: Implement `pick_folder_in`, `CliCommand::Library`, and `run_search_media` default download dir + auto-index**

- [ ] **Step 4: Run `app-egui --lib` tests**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui --lib`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/app-egui/src/file_dialog.rs crates/app-egui/src/agent_cli.rs crates/app-egui/src/main.rs
git commit -m "feat(cli): add colliecut library subcommands, native folder picker, and default download dir"
```

---

### Task 6: GUI Media Bin `Project | Library` Tab, Unified GUI Delogo Inheritance, Inspector Save-Delogo Button & Skill Docs

**Files:**
- Modify: `crates/app-egui/src/i18n.rs`
- Modify: `crates/app-egui/src/state.rs`
- Modify: `crates/app-egui/src/ui/mod.rs`
- Modify: `crates/app-egui/src/ui/media_bin.rs`
- Modify: `crates/app-egui/src/ui/inspector.rs`
- Modify: `crates/app-egui/src/main.rs`
- Modify: `skills/colliecut-video-editor/SKILL.md`

**Interfaces:**
- Consumes: `mcp_server::library::*`, `file_dialog::pick_folder_in`.
- Produces:
  - Media Bin `MediaBinMode::{Project, Library}` segmented switch in `media_bin.rs`:
    - Default library path bar + **Change Default Folder** + **+ Add Folder** + **Refresh Scan** (async `BgUtilityJob`, never blocking 60fps UI!)
    - Live search box + orientation pills (`All` / `16:9` / `9:16`) + `Has Delogo` filter
    - Library asset cards (name, root label, resolution/duration, tags, `Delogo`/`Ranges` badges) + zero-copy **+ Import to Project** button.
  - Unified GUI timeline Delogo auto-inheritance: `EditorState::append_asset_to_timeline` and timeline drag-and-drop `insert_asset_on_track` look up `asset_memory.delogos` by `fast_content_hash` and apply them in the same atomic Undo step!
  - Inspector Delogo section **Save Delogo to Library / 记住水印到素材库** button persisting active `fx.all_delogos()` without clobbering existing tags/notes/ranges.
  - GUI URL download (`main.rs`) switches default target dir to `<effective_default_library_dir>/downloads` + best-effort `index_single_file(..., true)`.
  - Updated `skills/colliecut-video-editor/SKILL.md` documenting Global Asset Library & Delogo memory (`73` MCP tools).

- [ ] **Step 1: Write failing unit tests in `crates/app-egui/src/ui/media_bin.rs` and `crates/app-egui/src/state.rs`**

Cover:
- `media_bin_library_tab_renders_cleanly_in_both_languages`: headless egui render test for `MediaBinMode::Library` in `Lang::ZhCn` and `Lang::En` showing default dir, filters, and library items with Delogo/Ranges badges.
- `gui_append_and_insert_asset_inherit_remembered_delogos_atomically`: remembers 2 Delogo regions in temp `COLLIECUT_LIBRARY_DB`, appends the asset to timeline via `EditorState::append_asset_to_timeline` -> verifies clip gets both delogos in 1 atomic Undo step and Undo cleanly removes the clip (Review Focus #4).

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui --lib media_bin`
Expected: FAIL (`MediaBinMode::Library` not implemented yet).

- [ ] **Step 3: Implement GUI Library tab, unified timeline Delogo inheritance, Inspector save-delogo button, GUI URL download default dir, and `SKILL.md` docs**

- Wire all new bilingual `TextKey` entries into `TextKey::ALL`, `ZhCn`, and `En` in `i18n.rs`.
- Keep `Library` scan & search responsive (cache last loaded `Vec<LibraryItem>` in `EditorState`; only re-query SQLite when search text, filter, or scan completion changes — never hit SQLite on every 60fps frame!).

- [ ] **Step 4: Run full workspace tests & LGPL verification**

Run:
- `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p media-analyzer -p mcp-server -p app-egui`
- `./scripts/verify-lgpl.sh --source-only`
Expected: ALL tests PASS, 0 GPL violations, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/app-egui/src/ skills/colliecut-video-editor/SKILL.md
git commit -m "feat(gui,skills): add Media Bin Library tab, GUI delogo inheritance, save-delogo button, and docs"
```
