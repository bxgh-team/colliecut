# Native Dual-Line Styled Subtitles Implementation Plan

> **For agentic workers:** Implementing inline task-by-task with strict TDD and verification before completion.

**Goal:** Implement CollieCut's native single-clip dual-line styled subtitles (poster/pinyin/bilingual), GPU flat-print/stroke/band/split-columns rasterization, offline Rust pinyin engine, GUI editing, declarative storyboard zones, dual-line SRT & `patch_clip`, and `story_card` `cinema_scrim` transparent matte support.

**Architecture:** All typography, dual-line content (`TextSubLine`), background band (`TextBgBand`), and column alignment live inside `project_model::TextStyle` with full `#[serde(default)]` backward compatibility (`shadow_opacity = 0.55` default). `gpu-compositor::font` rasterizes the band, optional outline stroke, controllable shadow, primary line, and secondary line in one atomic pass. `project-model::pinyin` provides pure-Rust offline Chinese-to-pinyin conversion with longest-match polyphone phrases. `app-egui`, `mcp-server`, and `media-engine` wire UI controls, declarative storyboard zones, surgical patching, and transparent scrim mattes on top.

**Tech Stack:** Rust 2024 workspace (`project-model`, `gpu-compositor`, `media-engine`, `mcp-server`, `app-egui`), `ab_glyph`, `pinyin`, `egui`, `serde`, `resvg`.

**Spec:** `CollieCut/docs/superpowers/specs/2026-12-27-dual-line-styled-subtitles-design.md`

## Global Constraints
- Zero visual regression on existing `.ccut.json` projects (`shadow_opacity` defaults to `0.55`, `sub_line` defaults to `None`, `layout` defaults to `Centered`).
- No hardcoded single-platform font binary; presets resolve via cross-platform fallback chain.
- Never silently overwrite a `sub_line` marked `manual_override == true`.
- `story_card` `cinema_scrim` keeps `transparent_matte = false` by default in `svg_templates.rs`, auto-defaulting to `true` in `storyboard.rs` when `brand_frame` is present.
- All new crates must be vendored into local `vendor/` so offline cargo config works cleanly.

## Review Focus
1. Legacy `.ccut.json` lacking all new `TextStyle` / `UserPresetPayload::Text` fields deserializes with `shadow_opacity == 0.55`, `letter_spacing == 0.0`, `sub_line == None`, `bg_band == None`, `layout == Centered`.
2. Batch style sync (`sync_text_style_to_track`, `sync_text_style_to_selection`, `UserPreset::apply_to_clip`) copies sub-line typography without overwriting target clips' `sub_line.text` or `manual_override`.
3. `SplitColumns` with mismatched column counts (e.g., 3 Chinese clauses vs 2 pinyin columns, or no commas) degrades gracefully to centered dual-line without panicking or dropping text.
4. `TextStyle` with `sub_line` present and `bg_band.fixed_y_range` set does not clip or misalign even on 9:16 portrait frames (`1080x1920`) and does not leave a 1px gap.
5. `nudge_subtitle_timing` / `set_subtitle_start_to_playhead` / `set_subtitle_end_to_playhead` sync unlocked linked clips while leaving locked tracks untouched.

---

### Task 1: Vendor `pinyin` Crate & Extend `project-model` (`TextStyle`, Presets, `UserPreset`, Offline Pinyin)
- Add `pinyin = "0.10"` to workspace `Cargo.toml` and `crates/project-model/Cargo.toml`; refresh local `vendor/` mirror and update `THIRD_PARTY_LICENSES.md`.
- Extend `TextStyle` in `crates/project-model/src/model.rs` with `TextLayoutMode`, `TextBgBandMode`, `TextSubLine`, `TextBgBand`, `SubtitleStylePreset`, `apply_style_from`, and backward-compatible defaults.
- Extend `UserPresetPayload::Text` in `crates/project-model/src/user_presets.rs` to roundtrip new fields without overwriting target `sub_line.text` or `manual_override`.
- Create `crates/project-model/src/pinyin.rs` with longest-prefix polyphone dictionary, custom override map, `PinyinCase` (`Upper`, `Lower`, `ToneMark`), and `split_by_clause` separator preservation.
- Verify with `cargo test -p project-model`.

### Task 2: Upgrade GPU Text Rasterizer (`crates/gpu-compositor/src/font.rs`)
- Add comma-separated font fallback chain resolution in `resolve_primary_font`.
- Extend `TextCacheKey` with all new `TextStyle` fields.
- Upgrade `measure_line_glyphs` to accept `letter_spacing_px`.
- Upgrade `rasterize_with_fonts` for:
  - Dual-line layout (`text` + optional `sub_line` with independent font, size, bold, color, letter_spacing, gap), centered vertically as a unit around `style.y`.
  - `SplitColumns` phrase-level column alignment with unified 90% safe width scaling and graceful fallback when column counts differ.
  - Controllable `shadow_opacity` (skip 3×3 blur when `<= 1e-4`).
  - Optional circular dilated stroke (`stroke_color`, `stroke_width`).
  - `bg_band` rendering (`FullWidth` with optional `fixed_y_range`, or `Pill` via `rounded_rect_coverage`) composited beneath shadow/stroke/glyphs.
- Add unit tests covering: backward-compat default shadow, zero-shadow flat print, `SplitColumns` `< 1px` center alignment, long-line 90% safe-width scaling, `fixed_y_range` pixel-exact edges, `Pill` band, stroke, and cache key invalidation.
- Verify with `cargo test -p gpu-compositor --lib`.

### Task 3: GUI Inspector, Subtitle Panel, Dual SRT, & `link_id` Timing Fix (`crates/app-egui`)
- Fix `nudge_subtitle_timing`, `set_subtitle_start_to_playhead`, `set_subtitle_end_to_playhead` in `crates/app-egui/src/state.rs` to use `unlocked_clip_ids(linked_clip_ids(...))`.
- Update `sync_text_style_to_track` / `sync_subtitle_style_to_all` and add `sync_text_style_to_selection`, `apply_subtitle_preset`, `generate_pinyin_for_subtitles`, `update_subtitle_sub_text`, `toggle_subtitle_manual_override`, and dual-line SRT import/export.
- Update `crates/app-egui/src/ui/inspector.rs` (`render_text_section`) with preset selector, `letter_spacing`, `shadow_opacity`, optional stroke, `SplitColumns` + `column_gap`, `sub_line` controls (with manual lock), `bg_band` controls, and track/selection batch sync buttons.
- Update `crates/app-egui/src/ui/subtitle_panel.rs` with "生成拼音" toolbar button, inline sub-line input + lock toggle, and dual-line SRT support.
- Update `crates/app-egui/src/i18n.rs` with any needed ZH/EN keys.
- Verify with `cargo test -p app-egui`.

### Task 4: Declarative Storyboard Subtitles, Dual SRT, & `patch_clip` (`crates/mcp-server`)
- Extend `StoryboardSubtitles` in `crates/mcp-server/src/storyboard.rs` with `preset`, `shadow_opacity`, `letter_spacing`, `stroke_color`, `stroke_width`, `layout`, `column_separator`, `column_gap`, `sub_line`, `auto_pinyin`, `long_line_scale`, `bg_band`, and `zones` (`beats` / `ranges`).
- Resolve relative font file paths against `base_dir` in `storyboard.rs`.
- Support dual-line `.srt` cues (splitting 2-line cues into main + `sub_line` when appropriate).
- Extend `ClipPatchSpec` & `apply_clip_patch_with_context` in `crates/mcp-server/src/surgical.rs` and tool schema in `crates/mcp-server/src/tools/schema.rs` for text/sub_text/style fields.
- Verify with `cargo test -p mcp-server`.

### Task 5: Fix `story_card` `cinema_scrim` Transparent Matte (`crates/media-engine` & `crates/mcp-server`)
- Add `transparent_matte` (default `false`), `scrim_gradient` (default `false`), and `text_stroke` (optional) to `story_card` (`cinema_scrim`) in `crates/media-engine/src/svg_templates.rs`.
- Auto-default `transparent_matte: true` in `crates/mcp-server/src/storyboard.rs` when `spec.brand_frame.is_some()` and not explicitly specified.
- Add unit tests in `svg_templates.rs` and `storyboard.rs`.
- Verify with `cargo test -p media-engine` and `cargo test -p mcp-server`.

### Task 6: Schema, Skills, & Full Workspace Verification
- Update `schemas/storyboard.schema.json` with new `subtitles` properties and `story_card` parameters.
- Update repo `skills/` and user `~/.agents/skills/` docs (`disu-huaxing-style`, `colliecut-video-editor`) to document native dual-line subtitles and deprecate external Python dual-track scripts.
- Run full workspace `cargo test` and verify clean `git diff` / `git status`.
