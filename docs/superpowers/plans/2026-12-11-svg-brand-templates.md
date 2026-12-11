# CollieCut Parameterized SVG Brand Frame & Story Card Templates Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build CollieCut's cross-platform, zero-dependency hybrid SVG template system covering built-in `cinema_frame` (full-timeline brand frame with adaptive title+seal centering and `duration: "auto"`) and `story_card` (`paper_prologue` + `cinema_scrim`), user external `templates/<id>.json + .svg`, CLI/MCP/Storyboard/Surgical-Patch support, GUI Inspector in-place editing, and upgraded creator skills.

**Architecture:** `project-model` stores optional `Clip.svg_template: Option<SvgTemplateBinding>` (100% backward compatible). `media-engine` adds real `usvg`-shaped text width measurement (`measure_svg_text_width`) and the dual-track `svg_templates` module generating pure XML SVG rendered by existing `resvg`. `mcp-server` integrates top-level `brand_frame` (with `V2` reservation and `V3+` spillover) and per-beat template overlays/shots into `storyboard.rs`, adds 4 MCP tools (`list_templates`, `render_template`, `add_template_clip`, `update_clip_template`), and extends `surgical.rs`. `app-egui` exposes `colliecut templates` / `render-template` and an in-place Inspector template editor with atomic Undo.

**Tech Stack:** Rust (Edition 2024, `resvg 0.51` / `usvg` / `fontdb`, `serde`/`serde_json`, `clap`, `egui`), JSON Schema Draft 2020-12.

**Spec:** `docs/superpowers/specs/2026-12-11-svg-brand-templates-design.md`

## Global Constraints

- Preserve CollieCut's strict MIT + LGPL-2.1+ boundary; introduce ZERO new external Cargo crate dependencies and zero external OS scripts or headless browsers.
- Never hardcode personal brand strings (e.g. `"低速滑行"`) as defaults inside CollieCut Rust core; `seal_text` and copy are 100% caller-supplied parameters (empty/omitted `seal_text` hides the stamp cleanly).
- Built-in template IDs (`cinema_frame`, `story_card`) are reserved; external files with colliding IDs must be ignored with a warning, and external template IDs must reject path traversal (`[A-Za-z0-9_-]` only).
- `cinema_frame` and `story_card(cinema_scrim)` must reject non-portrait canvases (`width >= height` or insufficient vertical matte `< 25%` of height) with an actionable error; `story_card(paper_prologue)` must work on any aspect ratio (`9:16`, `4:5`, `1:1`, `16:9`).
- MCP `update_clip_template` follows existing MCP conventions (in-memory `mutate_active` atomic Undo + `PlaybackCommand::Seek`, never implicitly overwriting `.ccut.json` on disk); CLI `colliecut patch` (`surgical.rs`) handles disk persistence + `.focus.json` for `--watch`.
- Phase 1 GUI stays focused on in-place Inspector editing of existing template clips (no standalone Template Browser/Insert modal).

## Review Focus

1. **Ultra-long title (`>= 12` CJK chars) + seal stamp clipping/collision**: `cinema_frame` must adaptively shrink font size via `measure_svg_text_width` so `title_x >= 48` and `seal_right <= width - 48` with zero overlap between title and seal (pinned in Task 2).
2. **XML special characters (`&`, `<`, `>`, `"`, `'`) in title/lines/external template params**: must be XML-escaped before SVG parsing so `resvg` renders cleanly without parse errors (pinned in Task 2).
3. **`brand_frame` overlapping mid-video `story_card` or `beat.title`**: reserving `V2` across `brand_frame`'s span must spill overlapping beat overlays/titles onto `V3+` so neither `brand_frame` nor the mid-video card is truncated or hidden by `resolve_overlaps` (pinned in Task 3).
4. **Non-portrait aspect ratio (`16:9`, `1:1`) passed to `cinema_frame` / `cinema_scrim`**: must fail fast with a clear error rather than rendering a distorted slit, while `paper_prologue` succeeds on `16:9` and `1:1` (pinned in Task 2).
5. **In-place template edit cache busting & Undo integrity**: updating a clip's template params must produce a fresh content-hashed `.svg` path (busting GPU image & Smart Render caches) and cleanly restore the prior asset & binding on Undo (pinned in Task 4 & Task 5).

---

## File Structure Overview

- **Model & Engine (`project-model`, `media-engine`)**
  - Modify: `crates/project-model/src/{model.rs, lib.rs}` — `SvgTemplateBinding` + `Clip.svg_template`.
  - Modify: `crates/media-engine/src/{svg_loader.rs, lib.rs}` — `measure_svg_text_width` + export `svg_templates`.
  - Create: `crates/media-engine/src/svg_templates.rs` — built-in `cinema_frame` / `story_card`, external `templates/` loader, `list_templates`, `render_template_svg`, `render_template_to_file`, `materialize_template_svg`.
- **Storyboard, Surgical Patch & MCP (`mcp-server`, `schemas/`)**
  - Modify: `crates/mcp-server/src/storyboard.rs` — `StoryboardBrandFrame`, `brand_frame` compilation with `start_after_beat` + `duration: "auto"` + `V2` reservation, overlay/shot `template`/`preset`/`params`.
  - Modify: `schemas/storyboard.schema.json` — add `brand_frame` and overlay/shot `template`/`preset`/`params` definitions.
  - Modify: `crates/mcp-server/src/surgical.rs` — `template_preset` and `template_params` support on `ClipPatchSpec`.
  - Modify: `crates/mcp-server/src/tools/{schema.rs, mod.rs, handlers_pro.rs}` — `list_templates`, `render_template`, `add_template_clip`, `update_clip_template`.
  - Create: `crates/mcp-server/tests/svg_templates_mcp_tests.rs` — focused MCP & storyboard template E2E tests.
- **CLI, GUI Inspector & Skills (`app-egui`, `skills/`)**
  - Modify: `crates/app-egui/src/{agent_cli.rs, main.rs, i18n.rs, state.rs, ui/mod.rs, ui/inspector.rs}` — `templates` & `render-template` CLI subcommands, Inspector in-place template editor card + atomic apply + Undo.
  - Modify: `skills/colliecut-video-editor/SKILL.md` — document native templates (`brand_frame`, `story_card`, `colliecut templates`, `render-template`).
  - Update: `~/.agents/skills/disu-huaxing-style/SKILL.md` — switch 「低速滑行风格」 from `render_header.swift` to native CollieCut `brand_frame` & `story_card`.

---

### Task 1: `SvgTemplateBinding` Model (`project-model`) & Real Glyph Width Measurement (`media-engine`)

**Files:**
- Modify: `crates/project-model/src/model.rs`
- Modify: `crates/project-model/src/lib.rs`
- Modify: `crates/media-engine/src/svg_loader.rs`
- Modify: `crates/media-engine/src/lib.rs`

**Interfaces:**
- Produces (exported from `project_model`):
  - `pub struct SvgTemplateBinding { pub template: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub preset: Option<String>, #[serde(default)] pub width: u32, #[serde(default)] pub height: u32, #[serde(default)] pub params: BTreeMap<String, serde_json::Value> }`
  - `Clip.svg_template: Option<SvgTemplateBinding>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`)
- Produces (exported from `media_engine`):
  - `pub fn measure_svg_text_width(text: &str, font_family: &str, font_size: f32, bold: bool, letter_spacing: f32) -> f32`

- [ ] **Step 1: Write failing tests in `crates/project-model/src/model.rs` and `crates/media-engine/src/svg_loader.rs`**

Add tests:
- `clip_svg_template_roundtrips_and_legacy_json_deserializes_as_none` in `project-model`: verifies a `Clip` with `svg_template: Some(...)` round-trips cleanly through JSON, and a legacy clip JSON without `"svg_template"` deserializes with `svg_template == None`.
- `measure_svg_text_width_scales_with_cjk_length_and_letter_spacing` in `media-engine`: verifies empty string returns `0.0`, `"我"` < `"生日快乐"` < `"我在朋友的梦里开车去他家"`, and `letter_spacing: 10.0` produces a strictly wider measurement than `letter_spacing: 0.0` for multi-char CJK text.

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p project-model -p media-engine svg`
Expected: FAIL (`SvgTemplateBinding` / `measure_svg_text_width` undefined).

- [ ] **Step 3: Implement `SvgTemplateBinding` and `measure_svg_text_width`**

- In `crates/project-model/src/model.rs`: define `SvgTemplateBinding` (with `BTreeMap<String, serde_json::Value>`), add `svg_template: Option<SvgTemplateBinding>` to `Clip` (initializing `None` in constructors/helpers), re-export in `crates/project-model/src/lib.rs`.
- In `crates/media-engine/src/svg_loader.rs`: implement `measure_svg_text_width` by building a minimal `<svg xmlns="http://www.w3.org/2000/svg" width="4096" height="512"><text x="0" y="256" ...>escaped</text></svg>`, parsing via `usvg::Tree::from_str` with the existing shared `CrossPlatformFontResolver` options, and reading the root group's `bounding_box().width()` (falling back to deterministic CJK/ASCII advance estimate if zero or parse fails). Re-export in `crates/media-engine/src/lib.rs`.

- [ ] **Step 4: Run tests to verify pass**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p project-model -p media-engine`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/project-model/ crates/media-engine/
git commit -m "feat(templates): add Clip.svg_template binding and usvg glyph width measurement"
```

---

### Task 2: Hybrid Dual-Track SVG Template Engine (`crates/media-engine/src/svg_templates.rs`)

**Files:**
- Create: `crates/media-engine/src/svg_templates.rs`
- Modify: `crates/media-engine/src/lib.rs`

**Interfaces:**
- Consumes: `crate::svg_loader::{measure_svg_text_width, render_svg_str_rgba, render_svg_to_png}`, `project_model::SvgTemplateBinding`.
- Produces (exported from `media_engine::svg_templates` & re-exported from `media_engine`):
  - `pub const BUILTIN_TEMPLATE_IDS: &[&str] = &["cinema_frame", "story_card"];`
  - `pub enum TemplateParamType { String, Multiline, Bool, Color, Number }` (serde `snake_case`)
  - `pub struct TemplateParamSpec { pub name: String, pub kind: TemplateParamType, pub label: String, pub default: Option<serde_json::Value>, pub required: bool }`
  - `pub struct SvgTemplateDescriptor { pub id: String, pub name: String, pub name_zh: Option<String>, pub description: String, pub kind: String, pub builtin: bool, pub default_width: u32, pub default_height: u32, pub presets: BTreeMap<String, BTreeMap<String, serde_json::Value>>, pub params: Vec<TemplateParamSpec>, pub source_path: Option<PathBuf> }`
  - `pub struct RenderedTemplate { pub svg: String, pub width: u32, pub height: u32, pub warnings: Vec<String> }`
  - `pub fn default_templates_dir() -> PathBuf`
  - `pub fn list_templates(project_dir: Option<&Path>) -> Vec<SvgTemplateDescriptor>`
  - `pub fn render_template_svg(template_id: &str, preset: Option<&str>, params: &BTreeMap<String, serde_json::Value>, width: Option<u32>, height: Option<u32>, project_dir: Option<&Path>) -> Result<RenderedTemplate, MediaError>`
  - `pub fn render_template_to_file(template_id: &str, preset: Option<&str>, params: &BTreeMap<String, serde_json::Value>, width: Option<u32>, height: Option<u32>, out_path: &Path, project_dir: Option<&Path>) -> Result<(u32, u32, Vec<String>), MediaError>`
  - `pub fn materialize_template_svg(binding: &SvgTemplateBinding, out_dir: &Path, project_dir: Option<&Path>) -> Result<(PathBuf, Vec<String>), MediaError>`

- [ ] **Step 1: Write failing unit tests in `crates/media-engine/src/svg_templates.rs`**

Cover:
- `cinema_frame_renders_cream_and_dark_with_transparent_16x9_cutout_and_optional_seal`: renders `1080×1920` via `render_svg_str_rgba`; verifies top/bottom opaque matte, center `y=656..1264` alpha == 0, red seal pixels present when `seal_text = "低速滑行"`, and NO red seal pixels when `seal_text` is empty/omitted.
- `cinema_frame_scales_ultra_long_title_so_seal_never_clips_or_overlaps`: compares 2-char `"我"`, 4-char `"生日快乐"`, and 14-char `"我在朋友的梦里开车去他家一起浪"` with `seal_text: "低速滑行"`, asserting parsed SVG `title_x >= 48.0`, `seal_x > title_x`, `seal_x + seal_size <= 1032.0`, and font size shrinks cleanly (Review Focus #1).
- `cinema_frame_and_cinema_scrim_reject_landscape_and_square_while_paper_prologue_accepts_all`: verifies `cinema_frame` and `story_card(preset="cinema_scrim")` return `Err` on `1920×1080` and `1080×1080`, while `story_card(preset="paper_prologue")` succeeds and rasterizes cleanly on `1920×1080`, `1080×1080`, and `1080×1920` (Review Focus #4).
- `story_card_cinema_scrim_has_translucent_center_and_opaque_bars`: verifies `y=100` alpha == 255, `y=960` background pixel alpha is ~148 (`0.58 * 255` ± 15), and multi-line text renders visible ivory pixels inside the window.
- `xml_special_chars_in_builtin_and_external_templates_escape_cleanly`: passes `"Rock & Roll <Live> \"2026\" 'A'"` to both `cinema_frame` and an external `.json + .svg` template (including `{{lines_tspan:x=540,dy=68}}`), verifying `render_svg_str_rgba` succeeds without XML parse error (Review Focus #2).
- `external_template_rejects_builtin_shadowing_and_path_traversal`: verifies `cinema_frame.json` in project `templates/` is ignored (cannot shadow built-in) and `"../evil"` template ID returns `Err`.

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p media-engine svg_templates`
Expected: FAIL (module does not exist yet).

- [ ] **Step 3: Implement `crates/media-engine/src/svg_templates.rs` and export in `crates/media-engine/src/lib.rs`**

Key details matching spec §4.2:
- `cinema_frame`: exact `1080×1920` reference geometry scaled cleanly for portrait canvases (`4:5` and `9:16`), `window_aspect` (`"16:9"` default, `"4:3"`, `"1:1"`), guard `height > width && (height - win_h) >= height * 0.25`, `cream` / `dark` / `minimal` presets, adaptive title sizing + `measure_svg_text_width` exact `[Title + Gap + Seal]` centering, optional hex color overrides (`bg_color`, `title_color`, `subtitle_color`, `seal_color`), 4-char 2×2 red seal stamp (or 2–3 char single-line centered; >4 chars truncated to 4 with warning).
- `story_card`: `paper_prologue` (all aspects, subtle inner border + optional corner sparkles + eyebrow + hairline + auto-wrapped vertically-centered lines + optional bottom seal) and `cinema_scrim` (portrait guard, opaque matte bars + semi-transparent scrim `scrim_opacity` default `0.58` + eyebrow + vertically-centered lines).
- External templates: load `<id>.json + <id>.svg` from `<project_dir>/templates` → `default_templates_dir()` (`COLLIECUT_TEMPLATES_DIR` override) → bundled `<resources>/templates`, skip colliding built-in IDs with warning, validate `[A-Za-z0-9_-]` IDs, apply flat `presets` overrides, XML-escape all `{{var}}` substitutions, expand `{{lines_tspan:x=...,dy=...}}`.
- `materialize_template_svg`: renders SVG, computes deterministic 64-bit FNV-1a hex hash (`12` chars) of the generated SVG XML, writes `<out_dir>/tpl_<safe_id>_<hash12>.svg` only if not already present (idempotent + cache-friendly!).

- [ ] **Step 4: Run tests to verify pass**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p media-engine`
Expected: PASS (all existing + new template tests green, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/media-engine/src/svg_templates.rs crates/media-engine/src/lib.rs
git commit -m "feat(templates): implement dual-track SVG template engine for cinema_frame, story_card, and external templates"
```

---

### Task 3: Storyboard 2.0 `brand_frame` & Template Overlays/Shots + JSON Schema Parity

**Files:**
- Modify: `crates/mcp-server/src/storyboard.rs`
- Modify: `schemas/storyboard.schema.json`

**Interfaces:**
- Consumes: `media_engine::svg_templates::{materialize_template_svg, render_template_svg}`, `project_model::SvgTemplateBinding`.
- Produces:
  - `StoryboardSpec.brand_frame: Option<StoryboardBrandFrame>` with `{ template, preset?, params, start?, start_after_beat?, end?, duration?, fade_in, fade_out, track? }` (`duration` accepts `null`, `"auto"`, or positive seconds via custom serde `BrandFrameDuration` enum).
  - `StoryboardOverlay` & `StoryboardShot`: optional `template: Option<String>`, `preset: Option<String>`, `params: BTreeMap<String, serde_json::Value>`.
  - `compile_storyboard_into_project`: reserves `V2` across `brand_frame`'s time range so overlapping `beat.title` / `beat.overlays` auto-spill onto `V3+`; attaches `clip.svg_template = Some(...)` to all compiled template clips; saves generated `.svg` under `<base_dir>/cards/` (falling back to `sfx_cache_dir` when `base_dir` is `None`).

- [ ] **Step 1: Write failing tests in `crates/mcp-server/src/storyboard.rs`**

Add tests:
- `storyboard_brand_frame_auto_duration_and_start_after_beat_reserves_v2_and_spills_mid_overlay_to_v3`: compiles a 3-beat `9:16` storyboard where beat 1 has a `story_card` (`paper_prologue`, omitting `duration` -> inherits beat 1 duration on `V2`), `brand_frame` has `start_after_beat: 1` and `duration: "auto"`, and beat 2 has a mid-video `story_card` overlay. Verifies:
  1. Beat 1 `story_card` sits on `V2` with `duration == beat 1` and `clip.svg_template.is_some()`;
  2. `brand_frame` sits on `V2` starting at beat 1's end and spanning to timeline end (`max(beats_end, bgm_end)`) with `clip.svg_template.is_some()` — NOT truncated by beat 2's overlay;
  3. Beat 2's mid-video `story_card` spilled cleanly onto `V3` above `brand_frame` (Review Focus #3).
- `storyboard_brand_frame_errors_on_out_of_range_start_after_beat`: `start_after_beat: 5` on a 2-beat storyboard returns a clear `Err`.
- `storyboard_schema_includes_brand_frame_and_overlay_template_fields`: parses `../../schemas/storyboard.schema.json` and verifies `brand_frame` plus `template`/`preset`/`params` on shots and overlays are declared.

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server storyboard::tests`
Expected: FAIL (`brand_frame` / `template` fields not yet implemented).

- [ ] **Step 3: Implement `StoryboardBrandFrame`, `V2` reservation, overlay/shot template compilation, and schema update**

- In `crates/mcp-server/src/storyboard.rs`:
  - Add `BrandFrameDuration` (`Auto` | `Seconds(f64)`), `StoryboardBrandFrame`, and `brand_frame: Option<StoryboardBrandFrame>` on `StoryboardSpec`.
  - Add `template`, `preset`, `params` to `StoryboardOverlay` and `StoryboardShot`.
  - Before the beat loop, compute whether `brand_frame` reserves `V2` (by default `track` is `V2`, starting after `start_after_beat` or `start_sec`). During beat `idx`, if that beat overlaps `brand_frame`'s reserved `V2` range (e.g. `idx >= start_after_beat` or `beat_end_us > bf_start_us`), automatically allocate `beat.title` and `beat.overlays` onto `V3+` (`min_idx = 2`) so `V2` stays clean for `brand_frame`.
  - After the beat + BGM loop (once exact `total_timeline_us` is known), materialize `brand_frame`'s SVG to `<cards_dir>/tpl_<id>_<hash12>.svg`, insert it onto `V2` (or specified track) spanning `[bf_start_us, bf_end_us]`, apply `fade_in`/`fade_out`, and attach `clip.svg_template = Some(binding)`.
  - Attach `clip.svg_template = Some(binding)` on template-compiled overlay & shot clips too.
- Update `schemas/storyboard.schema.json` with `brand_frame`, `template`, `preset`, and `params`.

- [ ] **Step 4: Run tests to verify pass**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server storyboard::tests`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/mcp-server/src/storyboard.rs schemas/storyboard.schema.json
git commit -m "feat(storyboard): support top-level brand_frame with auto duration and beat template cards"
```

---

### Task 4: MCP Tools (`list_templates`, `render_template`, `add_template_clip`, `update_clip_template`) & Surgical Patch (`surgical.rs`)

**Files:**
- Modify: `crates/mcp-server/src/surgical.rs`
- Modify: `crates/mcp-server/src/tools/schema.rs`
- Modify: `crates/mcp-server/src/tools/mod.rs`
- Modify: `crates/mcp-server/src/tools/handlers_pro.rs`
- Modify: `crates/mcp-server/tests/functional_all_56_tools_e2e_tests.rs` (update exact tool count if asserted)
- Create: `crates/mcp-server/tests/svg_templates_mcp_tests.rs`

**Interfaces:**
- Consumes: `media_engine::svg_templates::{list_templates, render_template_to_file, materialize_template_svg}`, `project_model::SvgTemplateBinding`.
- Produces:
  - `ClipPatchSpec` gains `template_preset: Option<String>` and `template_params: Option<BTreeMap<String, serde_json::Value>>` (applied in `apply_clip_patch` / `surgical.rs`, writing a new content-hashed `.svg` and updating the clip's `asset_id` + `svg_template`!).
  - 4 new MCP tools (64 -> 68 total):
    1. `list_templates`: `{ project_path? }` -> JSON list of templates & param specs.
    2. `render_template`: `{ template, preset?, params?, width?, height?, out_path, project_path? }` -> renders `.svg` or `.png`, returns `{ path, width, height, warnings }`.
    3. `add_template_clip`: `{ template, preset?, params?, start, duration, track?, fade_in?, fade_out?, width?, height? }` -> materializes `.svg`, imports asset, inserts clip with `SvgTemplateBinding` attached in 1 atomic Undo step, emits `PlaybackCommand::Seek`.
    4. `update_clip_template`: `{ clip_id, preset?, params? }` -> deep/shallow-merges `params` into existing `clip.svg_template`, materializes fresh content-hashed `.svg` (guaranteed cache bust!), updates clip `asset_id` + `svg_template` in 1 atomic Undo step (`mutate_active` — no implicit disk `.ccut.json` save!), emits `PlaybackCommand::Seek` (Review Focus #5).

- [ ] **Step 1: Write failing tests in `crates/mcp-server/tests/svg_templates_mcp_tests.rs` and `crates/mcp-server/src/surgical.rs`**

Cover:
- `mcp_list_and_render_template_tools_work_end_to_end`: `list_templates` returns `cinema_frame` and `story_card`; `render_template` writes a valid PNG file with expected dimensions.
- `mcp_add_and_update_clip_template_bust_cache_and_undo_cleanly`: calls `add_template_clip` (`cinema_frame`, title `"原标题"`), then `update_clip_template` (title `"新标题"`), asserts `asset_id` / `.svg` path changed (new content hash!) and `clip.svg_template.params["title"] == "新标题"`, then triggers Undo and verifies prior `asset_id` & `"原标题"` restore cleanly (Review Focus #5).
- `mcp_update_clip_template_rejects_non_template_clip`: calling `update_clip_template` on a plain clip returns an explicit error.
- `surgical_patch_updates_clip_template_params_and_regenerates_svg`: unit test in `surgical.rs` verifying `ClipPatchSpec` with `template_params` regenerates a fresh `.svg` file and updates `clip.svg_template` + `asset_id`.

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server --test svg_templates_mcp_tests`
Expected: FAIL (tools not registered yet).

- [ ] **Step 3: Implement surgical patch support and 4 MCP tools**

- Extract a clean shared helper `apply_template_update_to_project(project: &mut Project, clip_id: &ClipId, preset: Option<String>, params_patch: Option<&BTreeMap<String, Value>>, cards_dir: &Path, project_dir: Option<&Path>) -> Result<(PathBuf, Vec<String>), String>` (used by BOTH `surgical.rs`, MCP `update_clip_template`, and later GUI Inspector — zero logic duplication!).
- Register `list_templates`, `render_template`, `add_template_clip`, `update_clip_template` in `schema.rs`, `mod.rs`, `handlers_pro.rs`, and update `functional_all_56_tools_e2e_tests.rs` tool count assertion.

- [ ] **Step 4: Run full `mcp-server` test suite**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p mcp-server`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/mcp-server/
git commit -m "feat(mcp,patch): add template MCP tools and surgical clip template patching"
```

---

### Task 5: CLI (`colliecut templates`, `colliecut render-template`) & GUI Inspector In-Place Template Editor

**Files:**
- Modify: `crates/app-egui/src/agent_cli.rs`
- Modify: `crates/app-egui/src/main.rs`
- Modify: `crates/app-egui/src/i18n.rs`
- Modify: `crates/app-egui/src/state.rs`
- Modify: `crates/app-egui/src/ui/mod.rs`
- Modify: `crates/app-egui/src/ui/inspector.rs`

**Interfaces:**
- Consumes: `media_engine::svg_templates::{list_templates, render_template_to_file}`, `mcp_server::surgical::apply_template_update_to_project` (or shared helper exported from `mcp_server`).
- Produces:
  - CLI `colliecut templates [--project-dir <DIR>]` -> structured JSON list of built-in & user templates.
  - CLI `colliecut render-template <TEMPLATE_ID> [--preset <PRESET>] [--params <JSON_OR_FILE>] [--width W] [--height H] --out <OUT.SVG|OUT.PNG> [--project-dir <DIR>]` -> renders `.svg` or `.png` and prints JSON `{ template, preset, out, width, height, warnings }`.
  - GUI Inspector **「SVG Template / 模板参数」** card when a selected clip has `clip.svg_template.is_some()`:
    - Edits `preset` / `theme` + string/multiline/bool params in a lightweight draft state in `EditorState` (synced whenever selected `clip_id` changes).
    - Clicking **Apply / 应用更新** fires `UiActions.apply_clip_template` -> `main.rs` calls the shared `apply_template_update_to_project` inside `history.mutate(...)` (single atomic Undo step!), invalidates preview image/decoder cache, and displays a concise status toast.

- [ ] **Step 1: Write failing tests in `crates/app-egui/src/agent_cli.rs` and `crates/app-egui/src/ui/inspector.rs`**

Cover:
- `cli_parses_templates_and_render_template_subcommands`: verifies `Cli::try_parse_from(["colliecut", "templates"])` and `Cli::try_parse_from(["colliecut", "render-template", "cinema_frame", "--preset", "cream", "--params", "{\"title\":\"测试\"}", "--out", "/tmp/out.png"])`.
- `run_render_template_writes_valid_png_and_svg`: runs `run_render_template` into a temp dir for both `.svg` and `.png` outputs and verifies dimensions & JSON fields.
- `inspector_renders_svg_template_editor_in_both_languages`: headless egui render test with a selected clip carrying `SvgTemplateBinding` (`cinema_frame` + `story_card`) in both `Lang::ZhCn` and `Lang::En`, verifying zero panic and clean UI rendering.

- [ ] **Step 2: Run tests to verify failure**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui template`
Expected: FAIL (`CliCommand::Templates` / `CliCommand::RenderTemplate` not defined).

- [ ] **Step 3: Implement CLI subcommands, Inspector template card, and `main.rs` atomic apply handler**

- Add `CliCommand::Templates` and `CliCommand::RenderTemplate` in `agent_cli.rs` and dispatch in `main.rs`.
- Add bilingual `TextKey` entries in `i18n.rs` (wired into `TextKey::ALL` and both `ZhCn`/`En`).
- Add `TemplateEditorDraft` in `state.rs` (tracks `clip_id`, `preset`, string/multiline field buffers so typing never mutates `ProjectHistory` on every keystroke; only clicking **Apply** commits one atomic Undo step!).
- In `main.rs`, handle `actions.apply_clip_template`: write regenerated `.svg` to `<project_dir>/cards/` (or temp cache dir for unsaved projects), update `Project` via `apply_template_update_to_project`, clear/refresh preview texture cache so 60fps monitor updates immediately.

- [ ] **Step 4: Run full `app-egui` tests**

Run: `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui`
Expected: PASS (0 failures, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/app-egui/src/
git commit -m "feat(cli,gui): add templates/render-template CLI and Inspector in-place template editor"
```

---

### Task 6: Visual Typography Verification & Skill Upgrades (`colliecut-video-editor` + `disu-huaxing-style`)

**Files:**
- Modify: `skills/colliecut-video-editor/SKILL.md`
- Modify: `/Users/weiwu/.agents/skills/disu-huaxing-style/SKILL.md` (user skill outside repo — updated cleanly without breaking git repo cleanliness)

**Interfaces:**
- Consumes: built `colliecut render-template` CLI binary from Task 5.
- Produces: visually verified PNG proofs (in `/tmp/colliecut_tpl_verify/`, cleaned up after inspection) + updated skills retiring `render_header.swift`.

- [ ] **Step 1: Render 5 real visual verification PNGs via `colliecut render-template`**

Run `colliecut render-template` to `/tmp/colliecut_tpl_verify/`:
1. `cinema_frame` (`cream`, 2-char title `"我"`, `seal_text: "低速滑行"`)
2. `cinema_frame` (`cream`, 4-char title `"生日快乐"`, `seal_text: "低速滑行"`)
3. `cinema_frame` (`cream`, 11-char title `"我在朋友的梦里开车去他家"`, `seal_text: "低速滑行"`, eyebrow/subtitle/motto)
4. `story_card` (`paper_prologue`, `cream`, 7-line prologue from 《我在朋友的梦里开车去他家》, `seal_text: "低速滑行"`)
5. `story_card` (`cinema_scrim`, `dark`, 5-line prologue from 《我_人格分屏终极版》)

- [ ] **Step 2: Visually inspect all 5 PNGs with `read_file`**

Verify:
- `[Title + Gap + Seal]` centered cleanly for 2-char, 4-char, and 11-char titles with zero clipping or seal overlap;
- `paper_prologue` lines vertically centered inside border with crisp bottom red seal;
- `cinema_scrim` translucent center scrim & readable typography;
- If any pixel-spacing/baseline polish is needed, refine `crates/media-engine/src/svg_templates.rs` and re-verify!

- [ ] **Step 3: Upgrade `skills/colliecut-video-editor/SKILL.md` and `/Users/weiwu/.agents/skills/disu-huaxing-style/SKILL.md`**

- Document `brand_frame`, `story_card`, `colliecut templates`, `colliecut render-template`, and MCP `list_templates`/`render_template`/`add_template_clip`/`update_clip_template` in `skills/colliecut-video-editor/SKILL.md`.
- Update `/Users/weiwu/.agents/skills/disu-huaxing-style/SKILL.md` to declare native `brand_frame` (`template: "cinema_frame"`, `seal_text: "低速滑行"`) and `story_card` (`paper_prologue` / `cinema_scrim`), marking `render_header.swift` as legacy/retired.

- [ ] **Step 4: Run final workspace test & LGPL verification**

Run:
- `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p project-model -p media-engine -p mcp-server -p app-egui`
- `./scripts/verify-lgpl.sh --source-only`
Expected: ALL tests PASS, 0 GPL violations.

- [ ] **Step 5: Commit repo changes**

```bash
git add skills/colliecut-video-editor/SKILL.md
git commit -m "docs(skills): document native SVG brand_frame and story_card templates"
```
