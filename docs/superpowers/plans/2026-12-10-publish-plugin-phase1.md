# CollieCut Publish Plugin & Chrome Draft Publisher (Phase 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver Phase 1 of CollieCut's pluggable multi-platform publishing system: `PluginCategory::Publish`, standard `publish.json` + multi-aspect covers (`9:16`, `3:4`, `16:9`) + compliance linter, CLI/MCP/lightweight GUI hooks, bundled `colliecut-publisher` skill, and the `chrome_draft_publisher` plugin (zero-dep local loopback bridge + native MV3 Chrome extension with Fallback HUD and Douyin + Xiaohongshu adapters).

**Architecture:** CollieCut Core (`speech-engine`, `mcp-server`, `app-egui`) owns only deterministic, zero-crawler responsibilities: generating multi-aspect covers, building/merging `publish.json`, linting platform limits and short-drama compliance redlines, and invoking external `PluginCategory::Publish` CLI plugins with a non-blocking short handshake. All browser/platform interaction lives outside Rust inside `plugins/chrome_draft_publisher*` (a detached Python 3 stdlib `127.0.0.1` bridge + native MV3 Chrome extension that injects files/copy into the user's logged-in Google Chrome tabs and hard-stops before the final Publish button).

**Tech Stack:** Rust (Edition 2024, `serde`/`serde_json`, `image`, `clap`, `egui`), JSON Schema, Python 3 stdlib (`http.server`, `subprocess`, `unittest`), Chrome Manifest V3 (plain ES JavaScript/HTML/CSS, zero npm build step).

**Spec:** `docs/superpowers/specs/2026-12-10-publish-plugin-design.md`

## Global Constraints

- Preserve CollieCut's strict MIT + LGPL-2.1+ boundary; introduce zero new external crates, zero npm build dependencies, and zero third-party Python packages.
- Platform DOM/browser automation logic must NEVER live inside CollieCut Rust crates; it lives strictly under `plugins/`.
- Chrome extension must NEVER click any platform's final Publish / Submit button; it always stops in pre-publish / draft review state with a visible Fallback HUD.
- Local bridge must bind only `127.0.0.1`, require a per-session 256-bit random `session_token`, serve ONLY files explicitly whitelisted in `publish.json`, and auto-exit after 15 minutes idle (or explicit shutdown).
- `run_publish_plugin` must stay non-blocking (launcher waits at most 15s for extension handshake, prints one JSON status line to stdout, and exits while the bridge stays detached) so `McpHttpServer` and GUI never block or hit 60s timeouts.
- Browser launch targets **Google Chrome** first (with optional `--chrome-profile` / `COLLIECUT_CHROME_PROFILE` support), falling back to OS default only if Chrome is unavailable.
- Phase 1 GUI stays minimal: post-export quick-launch button + Plugins modal sync/open-extension-folder actions; no in-app 4-platform copy editor modal in Phase 1.

## Review Focus

1. **Unicode character length vs. UTF-8 byte length & SRT redline scanning**: Chinese platform title limits (Xiaohongshu ≤ 20 chars, Weixin ≤ 16 chars, Douyin ≤ 30 chars, Bilibili ≤ 80 chars) must count Unicode chars (`chars().count()`), not bytes; forbidden short-drama tokens (`卷一`, `卷二`, `第一幕`, `第二幕`, `Act 1`, `Chapter 1`) inside sibling `.srt` lyrics must trigger compliance errors even when titles are clean (pinned in Task 1).
2. **Corrupt stdout or non-zero exit from a `Publish` plugin**: `run_publish_plugin` must fail cleanly with stderr details instead of panicking or silently reporting success (pinned in Task 2).
3. **Re-running `publish-kit` after re-rendering a fixed video**: must preserve existing human/AI-authored `platforms.*` copy in `publish/publish.json` by default and refresh only `video`, `covers`, and `compliance`, unless `--overwrite` is passed (pinned in Task 1 & Task 3).
4. **Headless `storyboard.json` without rendered MP4**: `publish-kit` must NEVER trigger TTS/audio compilation, and must fail fast with an actionable error when no MP4 is supplied or discovered (pinned in Task 3).
5. **Bridge security (bad/missing token & path traversal)**: `chrome_publish_bridge.py` must reject missing/invalid tokens with `403` and reject non-whitelisted paths / traversal attempts (e.g. `/file/cover/../../etc/passwd`) with `403`/`404` (pinned in Task 6).

---

## File Structure Overview

- **Schemas & Core Model (`speech-engine`)**
  - Create: `schemas/publish.schema.json` — canonical JSON Schema for `publish.json` v1.0.
  - Create: `crates/speech-engine/src/publish.rs` — `PublishManifest`, platform specs, compliance linter, custom blocklist loader, lossless re-run merger, Markdown summary renderer.
  - Modify: `crates/speech-engine/src/plugins.rs` — `PluginCategory::Publish`, `PublishPluginReport`, `{{plugin_dir}}` source-dir fix, multi-file bundle sync (`sync_publish_plugin_bundle`), `run_publish_plugin`.
  - Modify: `crates/speech-engine/src/lib.rs` — export `publish` module and new plugin symbols.
- **Publish Kit & MCP (`mcp-server`)**
  - Create: `crates/mcp-server/src/publish_kit.rs` — multi-aspect cover derivation (`9:16`, `3:4` Smart Top-Anchor Crop, `16:9` clean `V1`/blurred-bg), `prepare_publish_kit`, `execute_publish`.
  - Modify: `crates/mcp-server/src/lib.rs` — export `publish_kit`.
  - Modify: `crates/mcp-server/src/tools/{schema.rs, mod.rs, handlers_pro.rs}` — add `prepare_publish_kit`, `publish_video`, and `"publish"` category in `list_plugins`.
- **CLI, Minimal GUI & Packaging (`app-egui`, `scripts/`, `skills/`)**
  - Modify: `crates/app-egui/src/{main.rs, agent_cli.rs, i18n.rs, state.rs, ui/plugins_modal.rs, ui/export_modal.rs}` — `publish-kit`, `publish`, `--setup-publish`, `Publish` tab/buttons in `plugins_modal`, lightweight post-export Publish action in `export_modal`.
  - Modify: `scripts/package-windows.ps1`, `scripts/package-linux.sh` — bundle `plugins/` on parity with `scripts/package-macos.sh`.
  - Create: `skills/colliecut-publisher/SKILL.md` — agent workflow skill for differentiated 4-platform copywriting + publishing.
- **Official Plugin (`plugins/`)**
  - Create: `plugins/chrome_draft_publisher.json` — CollieCut plugin manifest (`category: "publish"`).
  - Create: `plugins/scripts/chrome_publish_bridge.py` — detached Python 3 stdlib loopback bridge + Chrome launcher.
  - Create: `plugins/scripts/test_chrome_publish_bridge.py` — automated `unittest` suite for bridge endpoints, security, handshake, and launcher discovery.
  - Create: `plugins/chrome_draft_publisher_ext/{manifest.json, background.js, launch_bridge.js, hud.js, hud.css, adapters/common.js, adapters/douyin.js, adapters/xiaohongshu.js}` — pure native MV3 Chrome extension + Fallback HUD + Phase 1 adapters.
  - Create: `plugins/scripts/test_chrome_extension_integrity.py` — static & structural verification tests for MV3 manifest, minimal permissions, zero final-publish clicks, and adapter contract.

---

### Task 1: Publish Manifest Schema, Model, Compliance Linter & Re-Run Merger

**Files:**
- Create: `schemas/publish.schema.json`
- Create: `crates/speech-engine/src/publish.rs`
- Modify: `crates/speech-engine/src/lib.rs`

**Interfaces:**
- Produces (exported from `speech_engine`):
  - `pub const PUBLISH_SCHEMA_VERSION: &str = "1.0";`
  - `pub enum PublishPlatform { Douyin, Xiaohongshu, WeixinChannels, Bilibili }` (serde `snake_case`, with `as_str(&self) -> &'static str`, `parse_key(s: &str) -> Option<Self>`, `all() -> &'static [Self]`, `default_cover_ratio(&self) -> &'static str`)
  - `pub struct PublishManifest { pub schema_version: String, pub title: String, pub project_dir: String, pub video: PublishVideoInfo, pub covers: BTreeMap<String, String>, pub compliance: PublishCompliance, pub platforms: BTreeMap<String, PlatformPublishSpec> }`
  - `pub struct PublishVideoInfo { pub path: String, pub width: u32, pub height: u32, pub duration_sec: f64, pub size_bytes: u64 }`
  - `pub struct PublishCompliance { pub passed: bool, pub errors: Vec<String>, pub warnings: Vec<String> }`
  - `pub struct PlatformPublishSpec { pub enabled: bool, pub title: String, pub description: String, pub tags: Vec<String>, pub cover_ratio: String, pub secondary_cover_ratio: Option<String>, pub category: Option<String>, pub declared_ai: bool, pub original: bool, pub checklist: Vec<String>, pub extra: BTreeMap<String, serde_json::Value> }`
  - `pub fn default_platform_spec(platform: PublishPlatform, title: &str, subtitle_or_summary: &str, declared_ai: bool) -> PlatformPublishSpec`
  - `pub fn lint_publish_manifest(manifest: &mut PublishManifest, srt_text: Option<&str>, extra_blocklist: &[String]) -> PublishCompliance`
  - `pub fn load_custom_blocklist(path: Option<&Path>) -> Vec<String>`
  - `pub fn merge_publish_manifest(existing: Option<&PublishManifest>, fresh: PublishManifest, overwrite: bool) -> PublishManifest`
  - `pub fn render_publish_summary_md(manifest: &PublishManifest) -> String`

- [ ] **Step 1: Create `schemas/publish.schema.json`**

Write JSON Schema Draft 2020-12 matching spec §5.2 (`schema_version`, `title`, `project_dir`, `video`, `covers`, `compliance`, `platforms` with `douyin`, `xiaohongshu`, `weixin_channels`, `bilibili` properties and length/type constraints).

- [ ] **Step 2: Write failing unit tests in `crates/speech-engine/src/publish.rs`**

Add `#[cfg(test)] mod tests` covering:
- `lint_counts_unicode_chars_not_utf8_bytes`: 19 Chinese chars for Xiaohongshu title passes; 21 Chinese chars fails with a title-length error (proving `chars().count()` is used, not `len()`).
- `lint_blocks_short_drama_tokens_in_copy_and_srt`: clean titles + SRT containing `"第一幕 深夜街头"` or title containing `"卷一"` sets `compliance.passed == false` and populates `errors`.
- `lint_respects_custom_blocklist_and_ai_checklist`: custom blocklist word triggers error; `declared_ai: true` injects an AI-declaration checklist reminder without duplicating it on repeated runs.
- `merge_preserves_authored_copy_unless_overwrite`: existing authored platform `title`/`description`/`tags` survive re-run while `video`, `covers`, and `compliance` refresh; `overwrite = true` resets to `fresh`.
- `publish_schema_json_is_valid_and_matches_struct_keys`: parses `../../schemas/publish.schema.json` and verifies top-level required fields match serialized `PublishManifest`.

- [ ] **Step 3: Run tests to verify failure**

Run: `cargo test -p speech-engine publish::tests`
Expected: FAIL (module/functions not yet implemented).

- [ ] **Step 4: Implement `crates/speech-engine/src/publish.rs` and re-export in `crates/speech-engine/src/lib.rs`**

Implement all structs and functions in the Interfaces block:
- Built-in forbidden tokens: `["卷一", "卷二", "卷三", "第一幕", "第二幕", "第三幕", "act 1", "act 2", "chapter 1", "chapter 2"]` (case-insensitive substring match).
- Platform char limits (spec §5.2):
  - `douyin`: title ≤ 30 chars, description ≤ 1000 chars
  - `xiaohongshu`: title ≤ 20 chars, description ≤ 1000 chars
  - `weixin_channels`: title ≤ 16 chars, description ≤ 1000 chars
  - `bilibili`: title ≤ 80 chars, tags.len() ≤ 10, each tag ≤ 20 chars
- File existence checks: verify `video.path` exists and each enabled platform's `covers[cover_ratio]` exists (non-existent file adds an error).
- `load_custom_blocklist`: reads `~/.config/colliecut/publish_blocklist.txt` (or provided path), ignoring empty lines and `#` comments.
- Export `pub mod publish;` and key symbols from `crates/speech-engine/src/lib.rs`.

- [ ] **Step 5: Run tests to verify pass**

Run: `cargo test -p speech-engine publish::tests`
Expected: PASS (all 5+ tests green).

- [ ] **Step 6: Commit**

```bash
git add schemas/publish.schema.json crates/speech-engine/src/publish.rs crates/speech-engine/src/lib.rs
git commit -m "feat(publish): add publish manifest schema, compliance linter, and lossless merger"
```

---

### Task 2: `PluginCategory::Publish`, Multi-File Bundle Sync & Non-Blocking Publish Runner

**Files:**
- Modify: `crates/speech-engine/src/plugins.rs`
- Modify: `crates/speech-engine/src/lib.rs`

**Interfaces:**
- Produces (exported from `speech_engine`):
  - `PluginCategory::Publish` (serde `"publish"`)
  - `pub struct PublishPluginReport { pub plugin_id: String, pub status: String, pub launch_url: Option<String>, pub bridge_pid: Option<u32>, pub port: Option<u16>, pub platforms_queued: Vec<String>, pub message: Option<String>, pub raw: serde_json::Value }`
  - `pub struct SyncedPluginBundle { pub plugin_id: String, pub target_dir: PathBuf, pub manifest_path: PathBuf, pub extension_dir: Option<PathBuf>, pub files_copied: usize }`
  - `pub fn sync_publish_plugin_bundle(source_plugins_dir: &Path, target_plugins_dir: &Path, plugin_id: &str) -> Result<SyncedPluginBundle, SpeechError>`
  - `pub fn run_publish_plugin(plugin_id: Option<&str>, publish_json: &Path, platforms: &[String], chrome_profile: Option<&str>) -> Result<PublishPluginReport, SpeechError>`

- [ ] **Step 1: Write failing unit tests in `crates/speech-engine/src/plugins.rs`**

Add tests inside `crates/speech-engine/src/plugins.rs` `#[cfg(test)] mod tests`:
- `publish_category_deserializes_and_resolves_plugin_dir_from_manifest_parent`: manifest JSON with `"category": "publish"` deserializes; `resolve_plugin_dir(&manifest)` returns `manifest.source_path.parent()` instead of global `default_plugins_dir()`.
- `sync_publish_plugin_bundle_copies_manifest_scripts_and_extension_dir`: copies `<id>.json`, `scripts/chrome_publish_bridge.py`, and `<id>_ext/` into a temp target dir and returns `extension_dir: Some(...)` with accurate `files_copied`.
- `run_publish_plugin_parses_last_json_stdout_line`: executes a mock CLI script (e.g. `python3 -c ...` or `/bin/sh`) that prints log lines then a final JSON line `{"status":"session_accepted","launch_url":"http://127.0.0.1:9999/launch?token=x","bridge_pid":42,"port":9999,"platforms_queued":["douyin"]}` and verifies `PublishPluginReport` fields.
- `run_publish_plugin_surfaces_error_on_nonzero_exit_or_malformed_json`: verifies non-zero exit includes stderr in `Err(SpeechError::Audio(_))`, and malformed stdout JSON returns `Err(SpeechError::Parse(_))` (Review Focus #2).

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p speech-engine plugins::tests`
Expected: FAIL (`PluginCategory::Publish`, `sync_publish_plugin_bundle`, `run_publish_plugin` undefined).

- [ ] **Step 3: Implement `PluginCategory::Publish`, `{{plugin_dir}}` fix, `sync_publish_plugin_bundle`, and `run_publish_plugin`**

In `crates/speech-engine/src/plugins.rs`:
- Add `Publish` to `PluginCategory`.
- Add helper `plugin_base_dir(plugin: &ColliePluginManifest) -> PathBuf` returning `plugin.source_path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(default_plugins_dir)` and use it in `run_audio_separate_plugin`, `run_motion_render_plugin`, and `run_publish_plugin`.
- Implement `sync_publish_plugin_bundle`: copies `<plugin_id>.json`, copies `scripts/` if present, copies `<plugin_id>_ext/` if present (overwriting files in place so upgrades keep the Chrome unpacked path stable).
- Implement `run_publish_plugin`: looks up `PluginCategory::Publish` plugins, exposes template variables `{{publish_manifest}}`, `{{platforms}}`, `{{chrome_profile}}`, `{{plugin_dir}}`, sets `COLLIECUT_CHROME_PROFILE` env when `chrome_profile` is `Some(...)`, runs the CLI, parses the last non-empty stdout line as JSON into `PublishPluginReport`.
- Export new types/functions in `crates/speech-engine/src/lib.rs`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p speech-engine`
Expected: PASS (all existing + new plugin tests pass).

- [ ] **Step 5: Commit**

```bash
git add crates/speech-engine/src/plugins.rs crates/speech-engine/src/lib.rs
git commit -m "feat(plugins): add PluginCategory::Publish, bundle sync, and publish runner"
```

---

### Task 3: Multi-Aspect Cover Derivation & Shared Publish Kit Engine (`mcp-server`)

**Files:**
- Create: `crates/mcp-server/src/publish_kit.rs`
- Modify: `crates/mcp-server/src/lib.rs`

**Interfaces:**
- Consumes: `speech_engine::publish::*`, `speech_engine::{run_publish_plugin, PublishPluginReport}`, `media_engine::probe_media`, `media_engine::decode_frame_at` (or `TimelineDecoderPool` / existing FFmpeg frame decoder), `image::DynamicImage`.
- Produces (exported from `mcp_server::publish_kit`):
  - `pub struct PreparePublishKitOptions { pub input_path: PathBuf, pub video_path: Option<PathBuf>, pub out_dir: Option<PathBuf>, pub platforms: Vec<PublishPlatform>, pub overwrite: bool, pub cover_at_sec: Option<f64>, pub cover_crop_anchor: CoverCropAnchor }`
  - `pub enum CoverCropAnchor { Smart, Top, Center }`
  - `pub struct PublishKitReport { pub manifest_path: PathBuf, pub summary_path: PathBuf, pub manifest: PublishManifest, pub lyrics_excerpt: Option<String>, pub reused_existing_copy: bool }`
  - `pub struct ExecutePublishOptions { pub manifest_path: PathBuf, pub plugin_id: Option<String>, pub platforms: Vec<String>, pub platform_overrides: Option<BTreeMap<String, serde_json::Value>>, pub chrome_profile: Option<String>, pub skip_check: bool }`
  - `pub fn derive_publish_covers_from_images(source_cover: &image::RgbaImage, clean_hero_frame: Option<&image::RgbaImage>, out_covers_dir: &Path, anchor: CoverCropAnchor) -> Result<BTreeMap<String, String>, String>`
  - `pub fn prepare_publish_kit(opts: &PreparePublishKitOptions) -> Result<PublishKitReport, String>`
  - `pub fn execute_publish(opts: &ExecutePublishOptions) -> Result<serde_json::Value, String>`

- [ ] **Step 1: Write failing unit tests in `crates/mcp-server/src/publish_kit.rs`**

Add tests:
- `derive_covers_produces_exact_9x16_3x4_16x9_dimensions`: feed a synthetic `1080×1920` source cover (distinct colored top header `y=0..656`, middle `16:9` frame `y=656..1264`, plain bottom `y=1264..1920`) and a synthetic `1920×1080` clean hero frame -> verify output files `cover_9x16.jpg` (`1080×1920`), `cover_3x4.jpg` (`1080×1440` preserving top header pixels via Smart Top-Anchor Crop), and `cover_16x9.jpg` (`1920×1080`).
- `derive_covers_16x9_uses_blurred_bg_when_no_landscape_hero`: feed only a `1080×1920` full-bleed portrait image (`clean_hero_frame = None`) -> verify `cover_16x9.jpg` is `1920×1080` with non-black blurred side fill (not raw black pillarboxes).
- `prepare_publish_kit_fails_fast_when_storyboard_has_no_mp4`: temp dir containing only `storyboard.json` and no MP4 -> returns `Err` mentioning `--video` / render first without invoking TTS (Review Focus #4).
- `prepare_publish_kit_preserves_authored_copy_on_rerun`: create temp dir with dummy MP4 (or pre-existing cover + mocked video info helper) and existing `publish/publish.json` containing custom Xiaohongshu title `"手工精修标题"` -> re-run with `overwrite: false` -> custom title is preserved; re-run with `overwrite: true` -> reset (Review Focus #3).
- `execute_publish_applies_overrides_and_blocks_on_compliance_error`: pass `platform_overrides` containing `"第一幕 开头"` with `skip_check: false` -> returns `Err` before invoking any plugin; verify updated `publish.json` was written with merged fields.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mcp-server publish_kit::tests`
Expected: FAIL (`publish_kit` module does not exist yet).

- [ ] **Step 3: Implement `crates/mcp-server/src/publish_kit.rs` and export in `crates/mcp-server/src/lib.rs`**

Key implementation details:
- **Input resolution** (`resolve_kit_inputs`): accepts a project directory, `.ccut.json`, or `storyboard.json`. Auto-discovers sibling `*_MV.mp4` (or newest `.mp4`), sibling `*.cover.jpg`/`.png`, and sibling `lyrics.srt` / `*.srt`. Never runs `compile_storyboard_into_project` (zero TTS/audio side effects).
- **Hero frame extraction**: if sibling `.cover.jpg` exists, load it as `source_cover`; otherwise decode a clean hero frame from the MP4 at `cover_at_sec` (default `min(duration * 0.2, 6.0)`) via `media_engine`. For `16:9` clean frame: if `.ccut.json` has a `V1` landscape media asset at hero time (like 「低速滑行」), sample that `V1` frame directly; otherwise fall back to `blurred_bg` composition from `source_cover`.
- **Smart Top-Anchor Crop for `3:4` (`1080×1440`)**: for `9:16` (`1080×1920`) source covers, detect uniform bottom matte height (or default `y = 80..1520` when top region has non-uniform header/seal content) so top title + seal + center window remain intact while bottom subtitle margin is trimmed cleanly.
- **`execute_publish`**: loads `publish.json`, applies optional `platform_overrides` (deep-merging per-platform fields), re-runs `lint_publish_manifest`, persists `publish.json` + `publish_summary.md`, rejects if `!compliance.passed && !skip_check`, then calls `speech_engine::run_publish_plugin`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mcp-server publish_kit::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/mcp-server/src/publish_kit.rs crates/mcp-server/src/lib.rs
git commit -m "feat(publish): implement multi-aspect cover derivation and publish kit engine"
```

---

### Task 4: MCP Tools (`prepare_publish_kit`, `publish_video`, `list_plugins`) & Bundled Skill

**Files:**
- Modify: `crates/mcp-server/src/tools/schema.rs`
- Modify: `crates/mcp-server/src/tools/mod.rs`
- Modify: `crates/mcp-server/src/tools/handlers_pro.rs`
- Create: `skills/colliecut-publisher/SKILL.md`

**Interfaces:**
- Consumes: `crate::publish_kit::{prepare_publish_kit, execute_publish, PreparePublishKitOptions, ExecutePublishOptions, CoverCropAnchor}`, `speech_engine::PluginCategory::Publish`.
- Produces:
  - MCP tool `list_plugins`: accepts `"publish"` in `category` enum/parser.
  - MCP tool `prepare_publish_kit`: params `{ project_path?, video_path?, out_dir?, platforms?, overwrite?, cover_at_sec?, cover_crop_anchor? }` -> JSON with `manifest_path`, `summary_path`, `covers`, `compliance`, `lyrics_excerpt`, `platforms`, `reused_existing_copy`.
  - MCP tool `publish_video`: params `{ manifest_path, platforms?, platform_overrides?, plugin_id?, chrome_profile?, skip_check? }` -> JSON with `manifest_path`, `compliance`, `plugin_report`.
  - Bundled skill `skills/colliecut-publisher/SKILL.md` (auto-discovered by `colliecut --install-skills`).

- [ ] **Step 1: Write failing MCP tool tests in `crates/mcp-server/src/tools/` (or existing MCP test module)**

Add tests verifying:
- `tool_definitions()` includes `prepare_publish_kit` and `publish_video` with valid JSON schemas, and `list_plugins` schema documents `"publish"`.
- Calling `execute_tool(..., "list_plugins", json!({"category": "publish"}))` succeeds (no invalid-category error).
- Calling `execute_tool(..., "publish_video", ...)` with `platform_overrides` containing a forbidden short-drama token (`"卷一"`) writes the updated `publish.json` and returns a structured compliance error without spawning a plugin.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mcp-server publish`
Expected: FAIL (tools not registered / `"publish"` rejected by `tool_list_plugins`).

- [ ] **Step 3: Wire MCP tools and create `skills/colliecut-publisher/SKILL.md`**

- In `handlers_pro.rs`: add `"publish" => Some(PluginCategory::Publish)` in `tool_list_plugins`; implement `tool_prepare_publish_kit` and `tool_publish_video` delegating cleanly to `crate::publish_kit`.
- In `schema.rs` & `mod.rs`: register `prepare_publish_kit` and `publish_video` in `tool_definitions()` and `execute_tool(...)` dispatch.
- Update any existing tool-count / schema parity test in `crates/mcp-server` to include the 2 new tools.
- Create `skills/colliecut-publisher/SKILL.md`: concise workflow instructing AI Agents to call `prepare_publish_kit`, read `lyrics_excerpt` / `storyboard.json`, craft native platform-differentiated copy for Douyin / Xiaohongshu / WeChat Channels / Bilibili respecting exact char limits & compliance redlines, verify covers visually if needed, and call `publish_video` with `platform_overrides`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mcp-server`
Expected: PASS (all MCP tests + new publish tool tests pass).

- [ ] **Step 5: Commit**

```bash
git add crates/mcp-server/src/tools/ skills/colliecut-publisher/SKILL.md
git commit -m "feat(mcp): expose prepare_publish_kit and publish_video tools plus publisher skill"
```

---

### Task 5: CLI Subcommands, Minimal GUI Integration & Cross-Platform Packaging

**Files:**
- Modify: `crates/app-egui/src/main.rs`
- Modify: `crates/app-egui/src/agent_cli.rs`
- Modify: `crates/app-egui/src/i18n.rs`
- Modify: `crates/app-egui/src/state.rs`
- Modify: `crates/app-egui/src/ui/plugins_modal.rs`
- Modify: `crates/app-egui/src/ui/export_modal.rs`
- Modify: `scripts/package-windows.ps1`
- Modify: `scripts/package-linux.sh`

**Interfaces:**
- Consumes: `mcp_server::publish_kit::{prepare_publish_kit, execute_publish}`, `speech_engine::{PluginCategory::Publish, sync_publish_plugin_bundle, default_plugins_dir}`.
- Produces:
  - CLI `colliecut publish-kit <INPUT> [--video <MP4>] [--out-dir <DIR>] [--platforms <CSV>] [--overwrite] [--cover-at <SEC>] [--cover-anchor smart|top|center]`
  - CLI `colliecut publish <PUBLISH_JSON> [--plugin <ID>] [--platforms <CSV>] [--chrome-profile <PROFILE>] [--skip-check]`
  - CLI `colliecut --setup-publish` (syncs `chrome_draft_publisher` bundle to `default_plugins_dir()` and prints JSON including `extension_dir`)
  - GUI `plugins_modal.rs`: `PluginFilterTab::Publish`, `"Publish"` badge, **Install/Sync Publish Plugin** and **Open Chrome Extension Folder** actions.
  - GUI `export_modal.rs`: post-export lightweight action row (**Open Folder** + **Publish to Browser** using existing `publish/publish.json` or generating default kit via `prepare_publish_kit` then calling `execute_publish`).
  - Windows/Linux packaging scripts copy `plugins/` into distribution staging dirs.

- [ ] **Step 1: Write failing tests in `crates/app-egui/src/agent_cli.rs`**

Add unit tests:
- `setup_publish_syncs_bundled_plugin_into_target_dir`: calls `run_setup_publish(Some(&tmp_target))` against repo `plugins/` and verifies `chrome_draft_publisher.json`, `scripts/chrome_publish_bridge.py`, and `chrome_draft_publisher_ext/manifest.json` exist in `tmp_target` (will run fully after Task 6/7 create the plugin files, or uses a temp fixture dir in this task's unit test so Task 5 is independently green!). Use a self-contained temp source dir fixture for `sync_publish_plugin_bundle` test so Task 5 passes independently right away.
- `cli_parses_publish_kit_publish_and_setup_publish`: uses `Cli::try_parse_from(...)` to verify `colliecut publish-kit ./proj --video out.mp4 --overwrite`, `colliecut publish ./publish/publish.json --chrome-profile "Profile 1"`, and `colliecut --setup-publish`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p app-egui publish`
Expected: FAIL (`CliCommand::PublishKit`, `CliCommand::Publish`, `setup_publish` not defined).

- [ ] **Step 3: Implement CLI subcommands, minimal GUI hooks, and packaging updates**

- In `main.rs` & `agent_cli.rs`: add `CliCommand::PublishKit`, `CliCommand::Publish`, `--setup-publish` flag, `run_setup_publish(...)`, and wire GUI action handlers (spawn background thread for GUI "Publish to Browser" so egui UI never stutters, showing status toast with `launch_url` / error).
- In `i18n.rs`, `plugins_modal.rs`, `export_modal.rs`, `state.rs`:
  - Add `PluginFilterTab::Publish` and `"Publish"` category label + Sync/Open Extension Dir buttons in `plugins_modal.rs`.
  - Track `last_export_path: Option<PathBuf>` in `ExportUiState`; when export finishes cleanly with an `.mp4`, show two compact buttons: **Open Folder** (`reveal_in_file_manager`) and **Publish to Browser** (launches `prepare_publish_kit` if `publish/publish.json` missing + `execute_publish`).
- In `scripts/package-windows.ps1`: copy `$RepoRoot\plugins` into `$StageDir\plugins` when present.
- In `scripts/package-linux.sh`: copy `${REPO_ROOT}/plugins` into `${STAGE_DIR}/plugins` when present (and verify `plugin_search_dirs()` finds `../plugins` relative to `bin/colliecut` on Linux too — add `exe_dir.parent().join("plugins")` check in `speech-engine/src/plugins.rs` if missing).

- [ ] **Step 4: Run tests and build check**

Run: `cargo test -p app-egui`
Expected: PASS (compilation clean, all CLI & GUI unit tests green).

- [ ] **Step 5: Commit**

```bash
git add crates/app-egui/src/ crates/speech-engine/src/plugins.rs scripts/package-windows.ps1 scripts/package-linux.sh
git commit -m "feat(cli,gui): add publish-kit/publish commands, setup-publish, minimal export hook, and packaging"
```

---

### Task 6: Local Detached Bridge Daemon & Google Chrome Launcher (`chrome_draft_publisher`)

**Files:**
- Create: `plugins/chrome_draft_publisher.json`
- Create: `plugins/scripts/chrome_publish_bridge.py`
- Create: `plugins/scripts/test_chrome_publish_bridge.py`

**Interfaces:**
- Consumes: `publish.json` (`schemas/publish.schema.json`), invoked via `plugins/chrome_draft_publisher.json`:
  ```json
  "command": "python3",
  "args": ["{{plugin_dir}}/scripts/chrome_publish_bridge.py", "--manifest", "{{publish_manifest}}", "--platforms", "{{platforms}}", "--chrome-profile", "{{chrome_profile}}"]
  ```
- Produces:
  - Launcher stdout single final JSON line: `{"status": "session_accepted" | "launched_waiting_extension" | "failed", "launch_url": "...", "bridge_pid": <int>, "port": <int>, "platforms_queued": [...]}`
  - Detached HTTP server endpoints on `127.0.0.1:<ephemeral_port>`:
    - `GET /launch?token=<tok>` — HTML launch & progress console (includes Chrome unpacked-extension setup guide + one-click copy fallback if extension isn't installed yet; exposes `<meta name="colliecut-bridge" data-port="..." data-token="...">` for `launch_bridge.js`).
    - `GET /session?token=<tok>` — JSON `{ manifest, platforms_queued, files: { video_url, covers: { ratio: url } } }` with CORS header allowed for Chrome extension origins.
    - `POST /handshake?token=<tok>` — records extension acceptance (wakes launcher immediately).
    - `GET /file/video?token=<tok>` — streams whitelisted MP4 in chunks (`Content-Type: video/mp4`, `Content-Length`, `X-Filename`).
    - `GET /file/cover/<ratio>?token=<tok>` — streams whitelisted cover image (`9x16` / `3x4` / `16x9` or `9:16` / `3:4` / `16:9`).
    - `POST /status?token=<tok>` — stores per-platform status updates (`{ platform, state, steps, detail }`) and refreshes idle timer.
    - `GET /status?token=<tok>` — returns live per-platform statuses for the `/launch` progress console.
    - `POST /shutdown?token=<tok>` — cleanly shuts down the bridge daemon.

- [ ] **Step 1: Write failing Python tests in `plugins/scripts/test_chrome_publish_bridge.py`**

Using Python stdlib `unittest` + `urllib.request`, cover:
- `test_security_rejects_missing_or_wrong_token`: `GET /session`, `/file/video`, `/file/cover/9:16`, `POST /status` without valid token return HTTP `403` (Review Focus #5).
- `test_security_rejects_path_traversal_and_unlisted_cover`: `/file/cover/../../etc/passwd?token=...` and `/file/cover/unknown?token=...` return HTTP `404`/`403` (Review Focus #5).
- `test_session_video_and_cover_streaming_with_valid_token`: serves exact MP4 bytes and cover bytes for whitelisted files and records `POST /handshake` + `POST /status` updates reflected in `GET /status`.
- `test_launcher_handshake_exits_quickly_with_json_and_keeps_bridge_alive`: spawns bridge in `--no-browser --handshake-timeout 3` mode, simulates extension calling `POST /handshake`, asserts launcher exits within <3s printing valid single-line JSON with `status == "session_accepted"`, bridge remains reachable afterwards, and `POST /shutdown` terminates it cleanly.
- `test_chrome_command_builder_prefers_chrome_and_profile`: unit-tests `build_browser_launch_cmd(url, platform_name, chrome_profile)` for macOS (`open -a "Google Chrome" --args --profile-directory=...`), Windows, and Linux.

- [ ] **Step 2: Run tests to verify failure**

Run: `python3 -m unittest discover -s plugins/scripts -p "test_chrome_publish_bridge.py" -v`
Expected: FAIL (`chrome_publish_bridge` module does not exist).

- [ ] **Step 3: Implement `plugins/chrome_draft_publisher.json` and `plugins/scripts/chrome_publish_bridge.py`**

Key implementation details:
- Zero third-party Python dependencies (`http.server.ThreadingHTTPServer`, `secrets.token_urlsafe(32)`, `urllib.parse`, `subprocess`, `threading`, `json`, `pathlib`).
- Two modes in one script: default launcher mode spawns `sys.executable __file__ --serve ...` detached (`start_new_session=True` on POSIX; `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS` on Windows), waits for daemon ready file/pipe with ephemeral port & token, opens Google Chrome (`--no-browser` flag for automated tests), polls `/status` or handshake file for up to `--handshake-timeout` (default 15s), prints single-line JSON to stdout, and exits.
- Idle watchdog thread shuts down daemon after `--idle-timeout` (default 900s) since last authenticated request.
- `/launch` HTML page is clean bilingual Chinese UI showing either "等待 CollieCut Chrome 扩展接管（未安装请按以下 3 步加载，或直接用下方快捷复制）" or live per-platform status cards + "结束本次会话" button.

- [ ] **Step 4: Run tests to verify pass**

Run: `python3 -m unittest discover -s plugins/scripts -p "test_chrome_publish_bridge.py" -v`
Expected: PASS (all 5+ tests green, zero lingering background processes).

- [ ] **Step 5: Commit**

```bash
git add plugins/chrome_draft_publisher.json plugins/scripts/chrome_publish_bridge.py plugins/scripts/test_chrome_publish_bridge.py
git commit -m "feat(publish-plugin): add chrome_draft_publisher manifest and detached loopback bridge"
```

---

### Task 7: Pure Native MV3 Chrome Extension + Fallback HUD + Douyin & Xiaohongshu Adapters

**Files:**
- Create: `plugins/chrome_draft_publisher_ext/manifest.json`
- Create: `plugins/chrome_draft_publisher_ext/background.js`
- Create: `plugins/chrome_draft_publisher_ext/launch_bridge.js`
- Create: `plugins/chrome_draft_publisher_ext/hud.js`
- Create: `plugins/chrome_draft_publisher_ext/hud.css`
- Create: `plugins/chrome_draft_publisher_ext/adapters/common.js`
- Create: `plugins/chrome_draft_publisher_ext/adapters/douyin.js`
- Create: `plugins/chrome_draft_publisher_ext/adapters/xiaohongshu.js`
- Create: `plugins/scripts/test_chrome_extension_integrity.py`

**Interfaces:**
- Consumes: `chrome_publish_bridge.py` HTTP endpoints (`/launch`, `/session`, `/handshake`, `/file/video`, `/file/cover/<ratio>`, `/status`).
- Produces:
  - MV3 unpacked Chrome extension loadable directly from `default_plugins_dir()/chrome_draft_publisher_ext/` (zero npm build step).
  - Extension message protocol between `launch_bridge.js` ↔ `background.js` ↔ platform content scripts (`START_SESSION`, `PLATFORM_JOB`, `REPORT_STATUS`, `FETCH_BRIDGE_FILE`, `RETRY_PREFILL`).
  - Staggered serial video injection (1.5s gap / sequential handoff) to protect browser RAM, with warning in HUD when MP4 > 500MB.
  - Platform adapters for Phase 1:
    - **Douyin** (`https://creator.douyin.com/creator-micro/content/upload`)
    - **Xiaohongshu** (`https://creator.xiaohongshu.com/publish/publish?from=menu&target=video`)
  - Universal floating corner **CollieCut Publish Assistant HUD** (`hud.js` / `hud.css`) with live step checkmarks, login-expired detection + "登录后点此继续预填", one-click copy buttons (`复制标题`, `复制正文+标签`, `重新注入`), and pre-publish human checklist (`AI 辅助生成声明`, `原创声明`, etc.).

- [ ] **Step 1: Write failing integrity & static safety tests in `plugins/scripts/test_chrome_extension_integrity.py`**

Verify:
- `manifest.json` is valid MV3 (`manifest_version == 3`), declares minimal `permissions` (`tabs`, `scripting`, `storage`, `clipboardWrite`), and `host_permissions` ONLY includes `http://127.0.0.1/*` plus the 4 creator studio domains (`creator.douyin.com`, `creator.xiaohongshu.com`, `channels.weixin.qq.com`, `member.bilibili.com`).
- Every JS/CSS file referenced in `manifest.json` exists on disk and passes `node --check <file>` syntax validation (when `node` is installed).
- **Hard Safety Invariant test**: scans `adapters/*.js` and `background.js` to assert NO adapter queries or calls `.click()` on final publish buttons (explicitly guarding against accidental auto-publish!).
- Verifies `colliecut --setup-publish` end-to-end copies the real `plugins/chrome_draft_publisher*` bundle cleanly when run against the repo `plugins/` directory.

- [ ] **Step 2: Run tests to verify failure**

Run: `python3 -m unittest discover -s plugins/scripts -p "test_chrome_extension_integrity.py" -v`
Expected: FAIL (`manifest.json` and extension files do not exist yet).

- [ ] **Step 3: Implement MV3 Chrome extension, Fallback HUD, and Douyin & Xiaohongshu adapters**

- `manifest.json`: MV3, `background.service_worker: "background.js"`, `content_scripts` for `http://127.0.0.1/*` (`launch_bridge.js`), `creator.douyin.com/*`, and `creator.xiaohongshu.com/*` (`hud.css`, `hud.js`, `adapters/common.js`, plus respective platform adapter).
- `launch_bridge.js`: detects `<meta name="colliecut-bridge">`, sends `START_SESSION` to `background.js`, renders live status updates back into `/launch` page.
- `background.js`: fetches `/session`, calls `POST /handshake`, stores active session in `chrome.storage.session`, opens target platform tabs sequentially (waiting for video injection ack or 10s fallback before next platform to keep RAM low), proxies binary file fetches (`FETCH_BRIDGE_FILE`) cleanly if needed, and relays `POST /status` to the local bridge.
- `adapters/common.js`:
  - `waitForSelector(selectors, timeoutMs)` (accepts priority list of resilient selectors + Shadow DOM fallback)
  - `injectFileToInput(inputEl, blob, filename, mimeType)` via `new DataTransfer()` + `File` + dispatching `input` and `change` events
  - `setFrameworkInputValue(el, text)` supporting React/Vue controlled `<input>`/`<textarea>` (native value setter + `InputEvent`) and `contenteditable` editors (`execCommand` / `InputEvent`)
  - `isLoginRedirect(url, loginPatterns)` for clean QR login detection.
- `hud.js` / `hud.css`: Shadow-DOM-isolated floating corner card (never collides with platform CSS!) with collapsible header, step statuses, login-resume button, one-click clipboard fallbacks (`复制标题`, `复制正文+标签`, `复制标签`, `重新自动预填`, `下载当前封面`), and interactive pre-publish checklist + bold reminder `"核对无误后请手动点击页面「发布」按钮"`.
- `adapters/douyin.js` & `adapters/xiaohongshu.js`: multi-selector resilient field filling (video `<input type="file">`, title, description + `#tag` entry, cover upload trigger when visible, with every optional step failing gracefully to yellow `⚠️` + HUD fallback button instead of throwing). Strictly NEVER clicks final Publish button.

- [ ] **Step 4: Run all tests across Rust + Python**

Run:
- `python3 -m unittest discover -s plugins/scripts -p "test_*.py" -v`
- `cargo test -p speech-engine -p mcp-server -p app-egui`
Expected: ALL tests PASS.

- [ ] **Step 5: Commit**

```bash
git add plugins/chrome_draft_publisher_ext/ plugins/scripts/test_chrome_extension_integrity.py
git commit -m "feat(chrome-ext): add native MV3 publisher extension, fallback HUD, and Douyin/XHS adapters"
```

---

## End-to-End Verification Checklist (After Task 7)

1. Run `cargo test --workspace` in `CollieCut/` (or all affected crates) — zero failures, zero warnings.
2. Run `python3 -m unittest discover -s plugins/scripts -p "test_*.py" -v` — all bridge + extension tests pass.
3. Run `colliecut --setup-publish` and verify `chrome_draft_publisher_ext/` is synced to `default_plugins_dir()`.
4. Run `colliecut publish-kit` on a real rendered video project (e.g. a 「低速滑行」 MV) and visually inspect `publish/covers/cover_9x16.jpg`, `cover_3x4.jpg`, `cover_16x9.jpg`, and `publish/publish_summary.md`.
5. Load `default_plugins_dir()/chrome_draft_publisher_ext/` in Google Chrome (`chrome://extensions` → Developer Mode → Load unpacked), run `colliecut publish <publish.json> --platforms douyin,xiaohongshu`, and verify both studio tabs prefill video/copy/HUD and stop cleanly before final Publish.
