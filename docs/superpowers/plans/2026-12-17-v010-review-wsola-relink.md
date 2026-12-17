# CollieCut `v0.10.0` Review Panel, WSOLA Pitch Stretch, Agent Parity & Smart Relink Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restore and elevate Frame-by-Frame Review Pins into a first-class Left Dock panel + MCP `get_review_pins` tool for seamless Agent rework, add pure-Rust WSOLA pitch-preserving time stretch, bring full Storyboard/MCP/docs parity for `v0.9.0` (`AudioEnhance`, `BlendMode`, `preserve_pitch`), and add content-hash Relink Missing Media + inline double-click Track Renaming.

**Architecture:** `audio-engine::time_stretch` implements pure-Rust stereo WSOLA time stretching integrated in `timeline-engine::player::build_audio_tracks_from_project` (preview + export parity). `app-egui` promotes Review Pins to `LeftPanelTab::Review` (`ui/review_panel.rs`) with Monitor `📌` quick-pin and `Shift+M`, backed by MCP `get_review_pins` (74 total MCP tools). `mcp-server` wires `audio_enhance`, `blend_mode`, and `preserve_pitch` through `storyboard.rs`, `storyboard.schema.json`, `surgical.rs`, and `handlers_timeline.rs`/`handlers_pro.rs`. `project-model::Track` gains optional `name` for inline timeline track renaming, and `state_library.rs` + `media_bin.rs` add one-click missing-media relink via `AssetLibraryStore` and optional folder scan.

**Tech Stack:** Rust (Edition 2024), `project-model`, `audio-engine`, `timeline-engine`, `mcp-server`, `app-egui` (zero new crate dependencies).

## Global Constraints

- Strict MIT + LGPL-2.1+ compliance: zero new crates; `./scripts/verify-lgpl.sh --source-only` must pass with 0 violations.
- All macOS Cargo commands require `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig`.
- Full backward compatibility for existing `.ccut.json` files: all new `project-model` fields use `#[serde(default, ...)]` with clean skip-if-default.
- Zero compiler warnings across `cargo check --workspace --tests`.
- All new UI copy must have non-empty `Lang::ZhCn` and `Lang::En` translations in `crates/app-egui/src/i18n.rs`.

## Review Focus

1. **WSOLA pitch accuracy & edge safety:** `time_stretch_wsola_48k_stereo` must preserve fundamental frequency of a 440 Hz tone within ±3% at `speed = 1.5` and `0.75`, never panic on short buffers (`< 1920` frames) or `speed` extremes (`0.25..4.0`), and bypass cleanly when `speed == 1.0`. *(Pinned in Task 1 tests)*
2. **Review Pin -> Agent rework completeness:** `get_review_pins` MCP tool must return pins sorted by `time_us`, include exact `timecode`, `frame_index`, `active_clips` (with track badge, clip_id, clip_name), `resolved` (`tint == MarkerTint::Green`), and optional `snapshot_path` when `render_snapshots: true` without corrupting project state or failing when `project_path` is unsaved. *(Pinned in Task 2 tests)*
3. **4-surface AI schema parity:** `blend_mode`, `audio_enhance`, and `preserve_pitch` must stay in sync across `project-model`, `schemas/storyboard.schema.json`, `storyboard.rs`, `surgical.rs`, and MCP tool schemas (`schema_parity_tests` + `functional_all_56_tools_e2e_tests` updated to 74 tools). *(Pinned in Task 3 tests)*
4. **Relink safety & atomicity:** Relinking missing assets must only touch assets whose current path does not exist on disk (never clobbering existing live media), prefer exact content/filename+duration match, commit as 1 atomic Undo step, and cleanly reload asset cache. *(Pinned in Task 4 tests)*
5. **Track renaming UX & Undo:** Double-clicking a track header renames only that track (1 atomic Undo step), empty/whitespace clears custom name back to default badge (`V1`/`A1`/`T1`), and renaming is disabled while voiceover recording is active. *(Pinned in Task 4 tests)*

---

### Task 1: Pure-Rust WSOLA Pitch-Preserving Time Stretch (`project-model` + `audio-engine` + `timeline-engine` + `app-egui`)

**Files:**
- Modify: `crates/project-model/src/model.rs` (add `preserve_pitch: bool` defaulting to `true` on `Clip` & `ActiveAudioClip`)
- Modify: `crates/project-model/src/ops.rs` (populate `preserve_pitch` in `audible_audio_clips`)
- Create: `crates/audio-engine/src/time_stretch.rs`
- Modify: `crates/audio-engine/src/lib.rs` (export `pub mod time_stretch;` and `time_stretch_wsola_48k_stereo`)
- Modify: `crates/timeline-engine/src/player.rs` (use WSOLA in `build_audio_tracks_from_project` when `clip.preserve_pitch && !clip.reversed && clip.speed_ramp.is_none() && (clip.speed - 1.0).abs() > 1e-3`)
- Modify: `crates/timeline-engine/src/smart_export.rs` (verify `segment_content_hash` invalidates when `preserve_pitch` changes)
- Modify: `crates/app-egui/src/i18n.rs` & `crates/app-egui/src/ui/inspector.rs` (add `保音高 / Preserve Pitch` checkbox in Speed section for Video/Audio clips)

**Interfaces:**
- Produces:
  - `Clip.preserve_pitch: bool` (serde default `true`, skip serializing when `true`)
  - `audio_engine::time_stretch_wsola_48k_stereo(pcm_48k_stereo: &[f32], source_start_us: Micros, duration_us: Micros, speed: f64) -> Vec<f32>`

- [ ] **Step 1: Write failing unit tests in `crates/audio-engine/src/time_stretch.rs` and `crates/project-model/src/model.rs`**
  - `wsola_preserves_440hz_pitch_at_1_5x_and_0_75x_speed`: generate 1.0s 440 Hz stereo sine at 48 kHz, stretch at `1.5x` and `0.75x`, measure zero-crossing frequency in the middle steady-state region, assert detected frequency is within `[425.0, 455.0]` Hz (whereas naive resampling shifts to 660 Hz / 330 Hz) and output length matches `duration_us`.
  - `wsola_handles_short_buffers_and_extreme_speeds_without_panicking`: test 0-frame, 100-frame, `0.25x`, `4.0x`, and NaN speed cleanly.
  - `clip_preserve_pitch_defaults_true_and_omits_default_in_json`.
- [ ] **Step 2: Run failing tests** -> Expected: FAIL.
- [ ] **Step 3: Implement stereo WSOLA (`1920`-frame Hann window, `960`-frame synthesis hop, `±576`-frame normalized cross-correlation search), wire into `player.rs`, add Inspector checkbox + i18n**
- [ ] **Step 4: Run `cargo test -p project-model -p audio-engine --lib && cargo test -p timeline-engine --lib && cargo test -p app-egui --lib inspector && cargo check --workspace --tests` and commit**
  - Commit: `feat(audio): add pure-Rust WSOLA pitch-preserving time stretch and Inspector toggle`

---

### Task 2: First-Class Frame-by-Frame Review Panel (`review_panel.rs`) + Monitor Quick-Pin + MCP `get_review_pins` Tool

**Files:**
- Modify: `crates/app-egui/src/state.rs` (add `LeftPanelTab::Review`, `review_filter: ReviewPinFilter`, `review_focus_input: bool`, `MarkerTint` resolve helpers)
- Modify: `crates/app-egui/src/shortcuts.rs` (`Shift+M` -> `ShortcutEvent::QuickReviewPin`)
- Modify: `crates/app-egui/src/ui/mod.rs` (add `pub mod review_panel;` and `UiActions::quick_review_pin: bool`)
- Create: `crates/app-egui/src/ui/review_panel.rs`
- Modify: `crates/app-egui/src/ui/monitor.rs` (add crisp `📌` quick-pin button beside `M` on transport bar)
- Modify: `crates/app-egui/src/ui/inspector.rs` (replace buried full review pins form in FX tab with compact jump button `"打开审片批注面板 (N)"` so Review Panel is the single source of truth)
- Modify: `crates/app-egui/src/ui/help_modal.rs` & `crates/app-egui/src/i18n.rs` (add `Shift+M` shortcut & Review panel bilingual keys)
- Modify: `crates/app-egui/src/main.rs` (add 4th Left Dock tab `审片 / Review` with pending badge count, render `ui::review_panel::show`, handle `actions.quick_review_pin`)
- Modify: `crates/mcp-server/src/tools/{schema.rs, handlers_pro.rs, mod.rs}` & `crates/mcp-server/tests/functional_all_56_tools_e2e_tests.rs` (add MCP tool `get_review_pins`, total `73 -> 74` tools)

**Interfaces:**
- Produces:
  - `LeftPanelTab::Review` + `ReviewPinFilter { All, Open, Resolved }`
  - `ui::review_panel::show(ui: &mut egui::Ui, state: &mut EditorState, actions: &mut UiActions)`
  - MCP tool `get_review_pins(include_resolved?: bool, render_snapshots?: bool)` returning `{ count, open_count, resolved_count, pins: [{ id, time_us, timecode, frame_index, note, tint, resolved, active_clips, snapshot_path? }] }`

- [ ] **Step 1: Write failing tests in `crates/app-egui/src/ui/review_panel.rs` and `crates/mcp-server/tests/`**
  - `review_panel_renders_and_filters_pins_bilingually`: headless egui test verifying empty state, populated pins (Red/Yellow/Green), filter switching, and quick-pin focus in both `ZhCn` and `En`.
  - `mcp_get_review_pins_returns_sorted_pins_active_clips_and_filter`: add E2E test calling `add_marker` (Red & Green) then `get_review_pins` verifying sorted output, `timecode`, `frame_index`, `active_clips`, `resolved` flag, and `include_resolved: false` filtering.
- [ ] **Step 2: Run failing tests** -> Expected: FAIL.
- [ ] **Step 3: Implement `review_panel.rs`, Left Dock 4th tab, Monitor `📌` button, `Shift+M`, and MCP `get_review_pins` tool (update tool count assertion in `functional_all_56_tools_e2e_tests.rs` from 73 to 74)**
- [ ] **Step 4: Run `cargo test -p mcp-server --lib && cargo test -p mcp-server --test tools_and_notes_tests && cargo test -p app-egui --lib && cargo check --workspace --tests` and commit**
  - Commit: `feat(review,mcp): promote frame-by-frame Review Panel to Left Dock and add get_review_pins MCP tool`

---

### Task 3: AI Agent Schema & MCP Parity (`AudioEnhance`, `BlendMode`, `preserve_pitch`) + Sync `AI_AGENT_GUIDE` & `USER_GUIDE`

**Files:**
- Modify: `schemas/storyboard.schema.json` (add `blend_mode` on shots/overlays/title_cards, `audio_enhance` & `preserve_pitch` on audio/shots/voiceover)
- Modify: `crates/mcp-server/src/storyboard.rs` (parse `blend_mode`, `audio_enhance` preset string or object, and `preserve_pitch` in `compile_storyboard`)
- Modify: `crates/mcp-server/src/surgical.rs` (support patching `blend_mode`, `audio_enhance`, `preserve_pitch` in `patch_clip`)
- Modify: `crates/mcp-server/src/tools/{schema.rs, handlers_pro.rs, handlers_timeline.rs}` (expose `blend_mode` on `set_clip_effects` and `audio_enhance` + `preserve_pitch` on `set_clip_audio` / `patch_clip`)
- Modify: `crates/mcp-server/tests/schema_parity_tests.rs` (lock `BlendMode` and `AudioEqPreset` parity across model, schema, storyboard, and MCP!)
- Modify: `docs/AI_AGENT_GUIDE.md` & `docs/USER_GUIDE.md` (and `.zh-CN.md` counterparts if present — inspect `docs/` first!)

**Interfaces:**
- Produces: Full 4-surface AI parity for `blend_mode`, `audio_enhance`, and `preserve_pitch`, plus up-to-date `74`-tool Agent & User guides.

- [ ] **Step 1: Write failing tests in `crates/mcp-server/tests/schema_parity_tests.rs` and `storyboard.rs`**
  - `blend_modes_and_audio_eq_presets_stay_in_sync_across_model_schema_and_mcp`
  - `storyboard_and_patch_clip_apply_blend_mode_audio_enhance_and_preserve_pitch`
- [ ] **Step 2: Run failing tests** -> Expected: FAIL.
- [ ] **Step 3: Implement schema, storyboard, surgical patch, MCP handlers, and update `docs/AI_AGENT_GUIDE*.md` & `docs/USER_GUIDE*.md`**
- [ ] **Step 4: Run `cargo test -p mcp-server --test schema_parity_tests && cargo test -p mcp-server --lib && cargo check --workspace --tests` and commit**
  - Commit: `feat(mcp,docs): add Storyboard/MCP parity for AudioEnhance, BlendMode, preserve_pitch and update guides`

---

### Task 4: Content-Hash One-Click Relink Missing Media + Double-Click Track Renaming (`project-model` + `app-egui`)

**Files:**
- Modify: `crates/project-model/src/model.rs` (add `pub name: Option<String>` with `#[serde(default, skip_serializing_if = "Option::is_none")]` on `Track`)
- Modify: `crates/project-model/src/ops.rs` (add `Project::rename_track(&mut self, track_id: &TrackId, name: Option<String>) -> bool`)
- Modify: `crates/app-egui/src/state.rs` (add `renaming_track_id: Option<TrackId>`, `renaming_track_buf: String`, `EditorState::rename_track_atomic`)
- Modify: `crates/app-egui/src/state_library.rs` (add `RelinkReport` and `EditorState::relink_missing_assets(&mut self, extra_search_dir: Option<&Path>) -> RelinkReport`)
- Modify: `crates/app-egui/src/ui/mod.rs` (add `UiActions::relink_missing_from_library: bool`, `UiActions::relink_missing_pick_folder: bool`)
- Modify: `crates/app-egui/src/ui/media_bin.rs` (render amber missing-media banner with **`一键重连 / Auto-Relink`** and **`选目录找回 / Locate Folder…`** when any project asset path is missing on disk)
- Modify: `crates/app-egui/src/ui/timeline/toolbar_and_ruler.rs` (display custom track name beside `V1`/`A1`/`T1` and support double-click inline rename with Enter/Escape, disabled during voiceover recording)
- Modify: `crates/app-egui/src/i18n.rs` & `crates/app-egui/src/main.rs` (bilingual keys + file dialog & relink action dispatch)

**Interfaces:**
- Produces:
  - `Track.name: Option<String>`, `Project::rename_track`
  - `RelinkReport { pub relinked: usize, pub still_missing: usize }`
  - `EditorState::relink_missing_assets(&mut self, extra_search_dir: Option<&Path>) -> RelinkReport`

- [ ] **Step 1: Write failing tests**
  - In `crates/project-model/src/ops.rs`: `rename_track_sets_trims_and_clears_custom_name`
  - In `crates/app-egui/src/state_library.rs`: `relink_missing_assets_recovers_moved_file_from_folder_and_library_atomically` (moves a real WAV/file to another directory, calls `relink_missing_assets`, verifies asset path updated, live untouched assets ignored, and 1-step `undo()` restores original path!).
- [ ] **Step 2: Run failing tests** -> Expected: FAIL.
- [ ] **Step 3: Implement Track renaming + Content-Hash Relink Missing Media + UI banner & timeline inline rename**
- [ ] **Step 4: Run `cargo test -p project-model -p app-egui --lib && cargo test -p app-egui --test timeline_ui_tests && ./scripts/verify-lgpl.sh --source-only && cargo check --workspace --tests` and commit**
  - Commit: `feat(project,ui): add content-hash Relink Missing Media and double-click timeline track renaming`
