# Phase 1 Implementation Plan: CollieCut Minimalist Manual NLE

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` with model tiering (`flash` for self-contained UI/i18n/review tasks; `inherit` for core engine/FFI/GPU/timeline architecture) to optimize token consumption while preserving quality. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the usable V1 manual video editor binary (`colliecut` in `crates/app-egui`) on top of the verified Phase 0 media/GPU/audio foundation, featuring Editroom's minimalist 3-pane layout, magnetic multi-track timeline, 8 film LUTs + basic grading + system-font titles, infinite CoW Undo/Redo, portable `schema_version: 1` JSON projects, bilingual `zh-CN`/`en` UI, and WYSIWYG LGPL MP4/WAV export — with **zero new external Cargo crates** (100% `--offline` from existing vendored crates).

**Architecture:**
- Expand `crates/project-model` into the single source of truth for timeline data, editing mutations, CoW undo history (`Arc<Project>`), and portable JSON persistence.
- Extend `crates/gpu-compositor` so video (`NV12`/`P010`), still images, solid colors, and `ab_glyph` system-font text layers share one exact `wgpu` shader pipeline (with aspect-fit, scale/pan transform, exposure/contrast/saturation, 8 film 3D LUTs, and premultiplied cross-dissolve) for identical preview and export.
- Extend `crates/media-engine` with image/audio-only probing, waveform peak extraction, a multi-clip/multi-track `TimelineEngine` (bounded LRU decoder pool + parallel dual-track decoding), and full-project `export_project()`.
- Add `crates/app-egui` (`[[bin]] name = "colliecut"`) implementing the Editroom-inspired dark minimalist 3-pane editor with runtime OS CJK fonts, bilingual `zh-CN`/`en` UI, native OS file dialogs, magnetic multi-track timeline, and global shortcuts.
- Keep `crates/spike-app` and all 55+ Phase 0 tests compiling and passing untouched.

**Tech Stack:** Rust 2024 workspace, `ffmpeg-next 8` (LGPL), `wgpu 24`, `cpal 0.15`, `egui 0.31` / `eframe 0.31`, `ab_glyph` (already vendored), `image` (already vendored), `serde` / `serde_json` (already vendored).

**Workspace & Git Rules:**
- Independent Git repo at `/Users/weiwu/workdir/Editroom/CollieCut`. Never modify `/Users/weiwu/workdir/Editroom` Swift sources.
- Develop Phase 1 on branch `phase1/minimalist-nle` branched from `main`.
- Always run Cargo from inside `CollieCut/` with `--offline` (`cd CollieCut && cargo ... --offline`).
- Strictly preserve MIT + LGPL FFmpeg boundary (no `libx264`/`libx265` in runtime code).

---

## Task Overview & Subagent Model Allocation

| Task | Scope | Target Crates | Implementer Model | Reviewer Model |
| :--- | :--- | :--- | :--- | :--- |
| **Task 1** | Full `project-model` (`schema_version: 1`), editing ops, CoW `ProjectHistory`, JSON I/O with relative paths | `project-model` | `inherit` | `flash` |
| **Task 2** | `gpu-compositor` transform, exposure/contrast/saturation, RGBA/solid/image layers, OS CJK `ab_glyph` text rasterizer | `gpu-compositor` | `inherit` | `flash` |
| **Task 3** | `media-engine` image/audio probe, waveform peaks, multi-clip `TimelineEngine`, full-project LGPL `export_project` | `media-engine`, `audio-engine` | `inherit` | `inherit` |
| **Task 4** | `app-egui` scaffold, Editroom dark theme, runtime OS CJK fonts, `zh-CN`/`en` i18n, zero-dep native file dialogs, `EditorState` | `app-egui` | `flash` | `flash` |
| **Task 5** | `app-egui` Top Bar, Left Media Library, Center `wgpu` Monitor + Transport, Right Collapsible Inspector, Export modal | `app-egui` | `inherit` | `flash` |
| **Task 6** | `app-egui` Magnetic Multi-Track Timeline (ruler, scrub, trim, move+snap, blade, waveforms, thumbnails, markers, I/O) & Shortcuts | `app-egui` | `inherit` | `inherit` |
| **Task 7** | End-to-end integration tests, full workspace verification (`clippy`, `test`, release `colliecut` build), and branch finalization | workspace | `inherit` | `flash` |

---

## Task 1: Full `project-model` Domain Schema, Editing Ops, CoW History & JSON I/O

**Files:**
- Modify: `crates/project-model/Cargo.toml`
- Modify: `crates/project-model/src/lib.rs`
- Create: `crates/project-model/src/id.rs`
- Create: `crates/project-model/src/model.rs`
- Create: `crates/project-model/src/ops.rs`
- Create: `crates/project-model/src/history.rs`
- Create: `crates/project-model/src/io.rs`
- Create: `crates/project-model/tests/project_ops_tests.rs`

**Design Requirements:**
- [ ] Add `serde` and `serde_json` (and `thiserror`) from workspace dependencies to `crates/project-model/Cargo.toml`.
- [ ] `id.rs`: Zero-dep UUID-v4-formatted string IDs (`TrackId`, `ClipId`, `AssetId`, `MarkerId`, `LinkId`) generated from monotonic atomic counter + timestamp/entropy, implementing `Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Display`.
- [ ] `model.rs`:
  - `pub const PROJECT_SCHEMA_VERSION: u32 = 1;`
  - `AspectPreset` (`Widescreen16x9` 1920×1080 / 3840×2160, `Vertical9x16` 1080×1920, `Square1x1` 1080×1080, `Portrait4x5` 1080×1350).
  - `Rgba` (`r, g, b, a: f32`), `TrackKind` (`Video`, `Audio`), `Track` (`id`, `kind`, `hidden`, `muted`, `solo`, `locked`, `gain_db: f32`).
  - `MediaKind` (`Video`, `Audio`, `Image`), `MediaAsset` (`id`, `path: String`, `relative_path: Option<String>`, `name`, `kind`, `duration_us: Micros`, `width: u32`, `height: u32`, `fps: FrameRate`, `has_audio: bool`).
  - `ClipKind` (`Video`, `Audio`, `Image`, `Solid`, `Text`), `FadeCurve` (`Linear`, `EaseIn`, `EaseOut`, `Smooth`), `ColorGrade` (`look: String`, `exposure: f32`, `contrast: f32`, `saturation: f32`), `ClipTransform` (`scale: f32`, `x: f32`, `y: f32`), `TextStyle` (`text: String`, `font_name: String`, `bold: bool`, `size: f32`, `color: Rgba`, `x: f32`, `y: f32`), `TransitionKind` (`CrossDissolve`), `Transition` (`kind`, `duration_us: Micros`).
  - `Clip` with `i64` microsecond fields (`start_us`, `duration_us`, `source_start_us`, `fade_in_us`, `fade_out_us`), `speed: f64` (clamped `[0.25, 4.0]`), `gain_db: f32`, `link_id: Option<LinkId>`, `color: Rgba`, `text: TextStyle`, `grade: Option<ColorGrade>`, `transform: Option<ClipTransform>`, `transition_in: Option<Transition>`.
  - `MarkerTint` (`White`, `Yellow`, `Green`, `Blue`, `Purple`, `Red`), `Marker` (`id`, `time_us: Micros`, `name: String`, `tint`).
  - `Project` (`schema_version: u32`, `name: String`, `width: u32`, `height: u32`, `fps: FrameRate`, `video_tracks: Vec<Track>` default 2 `[V1, V2]`, `audio_tracks: Vec<Track>` default 2 `[A1, A2]`, `clips: Vec<Clip>`, `assets: Vec<MediaAsset>`, `markers: Vec<Marker>`, `in_point_us: Option<Micros>`, `out_point_us: Option<Micros>`).
- [ ] `ops.rs`:
  - `Project::snap_frame_us(t_us)` (delegates to `time::snap_to_frame`), `duration_us()`, `play_range_us()`, `is_track_audible()`, `linked_clip_ids()`, `unlocked_clip_ids()`, `snap_targets(excluding)`, `edit_points()`, `trim_limits(clip_id, left, excluding)`.
  - Mutations: `add_track`, `remove_track`, `resolve_overlaps(keeping)` (Editroom overwrite edit: splits or trims overlapped clips on same track), `append_asset` / `insert_asset_at` (creates linked V+A pair when video asset has audio), `insert_text_clip`, `insert_solid_clip`, `move_clips(ids, delta_us, target_track_map)`, `trim_clip_head(id, new_start_us)`, `trim_clip_tail(id, new_end_us)`, `split_clips_at(ids, t_us)` (preserves `source_start_us`, `speed`, `link_id` split into new shared link on right half), `delete_clips(ids)`, `ripple_delete_clips(ids)`, `close_gaps(track_id)`, `detach_audio(clip_id)` (unlinks paired audio or creates audio clip on free audio track), `duplicate_clips(ids)`, `set_clip_speed(id, new_speed)`, `cropped_to_range(start_us, end_us)`, `add_marker`, `remove_marker`.
  - Timeline evaluation: `ActiveVideoLayer` (`clip_id`, `track_index`, `source_time_us`, `opacity: f32`, `kind`) and `Project::active_video_layers_at(t_us) -> Vec<ActiveVideoLayer>` (bottom-to-top V1..Vn order, respecting `hidden`, `fade_in_us`/`fade_out_us` with `FadeCurve`, and `transition_in` Cross-Dissolve overlap where the outgoing clip extends across the dissolve window and incoming clip fades `0 -> 1` on top).
  - Audio evaluation: `ActiveAudioClip` (`clip_id`, `asset_id`, `start_us`, `duration_us`, `source_start_us`, `speed`, `gain_linear`, `fade_in_us`, `fade_out_us`) and `Project::audible_audio_clips() -> Vec<ActiveAudioClip>` (respecting track mute/solo/gain_db + clip gain_db).
- [ ] `history.rs`: `ProjectHistory` holding `Arc<Project>` undo/redo stacks (configurable max depth, default 200), `commit(project, label)`, `undo()`, `redo()`, `is_dirty()`, `mark_saved()`, plus `DraftSession` (`begin_draft`, `commit_draft`) so Phase 2 Magic Agent plugs straight in.
- [ ] `io.rs`: `save_project(project, path)` stamping `relative_path` for every asset relative to `path.parent()` + atomic write via `.tmp` sibling; `load_project(path)` checking `schema_version == 1`, resolving missing paths from `relative_path`, returning `LoadResult { project, relocated_assets, missing_assets }`.
- [ ] Tests (`project_ops_tests.rs`): test every editing mutation, linked split/detach, overwrite overlap splitting a clip in two, ripple delete + close gaps, Cross-Dissolve layer weights at `0% / 50% / 100%`, CoW undo/redo, and save → move directory → load relative path recovery.
- [ ] Verify: `cd CollieCut && cargo test --offline -p project-model && cargo clippy --offline -p project-model --all-targets -- -D warnings`.

---

## Task 2: `gpu-compositor` Upgrade (Transform, Basic Grade, Solid/Image/RGBA, & System-Font Text)

**Files:**
- Modify: `crates/gpu-compositor/Cargo.toml` (add `ab_glyph` from vendored crates)
- Create: `crates/gpu-compositor/src/font.rs`
- Modify: `crates/gpu-compositor/src/shaders/composite.wgsl`
- Modify: `crates/gpu-compositor/src/lib.rs`
- Create: `crates/gpu-compositor/tests/phase1_compositor_tests.rs`

**Design Requirements:**
- [ ] Keep existing `CompositeLayer<'a>` fields/constructors backward-compatible OR provide seamless defaults so `crates/spike-app` and all 6 existing `compositor_tests.rs` pass unchanged (update `spike-app` only if adding fields with helper constructors, or keep `CompositeLayer` fields compatible with `Default` / `CompositeLayer::video(frame, opacity, look)`).
- [ ] Add `BasicGrade { exposure: f32, contrast: f32, saturation: f32 }` (default `0.0, 1.0, 1.0`), `LayerTransform { scale: f32, offset_x: f32, offset_y: f32 }` (default `1.0, 0.0, 0.0`), and `LayerSource<'a>`:
  - `Video(&'a DecodedFrame)`
  - `Rgba { data: &'a [u8], width: u32, height: u32 }` (for still images & rasterized text bitmaps)
  - `Solid([f32; 4])` (1×1 RGBA solid color)
- [ ] Update `composite.wgsl` (`LayerUniforms` properly 16-byte aligned):
  - Aspect-fit + transform UV calculation: computes fitted rect of `(src_w, src_h)` inside `(dst_w, dst_h)` (letterbox/pillarbox fit at `scale == 1.0`), then applies user `scale` and normalized pan `(offset_x, offset_y)`; pixels outside `[0.0, 1.0]` discard/return transparent `vec4(0.0)` so scaled-down overlays composite cleanly over lower tracks!
  - `pixel_mode == 3u`: direct sRGB `Rgba8Unorm` texture sampling (for still images, solids, and pre-rasterized text overlays — respecting per-pixel alpha multiplied by `params.opacity`!).
  - Basic color grading right before the 3D LUT pass (for `pixel_mode != 3u` or when grade is non-identity):
    - Exposure: `rgb * exp2(exposure)`
    - Contrast: `(rgb - 0.5) * contrast + 0.5`
    - Saturation: `mix(vec3(dot(rgb, rec709_luma)), rgb, saturation)`
- [ ] `font.rs`:
  - `SystemFontRegistry`: discovers OS CJK/Latin `.ttc`/`.ttf` font files at runtime (macOS PingFang / STHeiti / Hiragino / HelveticaNeue; Windows `msyh.ttc` / `simhei.ttf` / `segoeui.ttf`; Linux Noto Sans CJK / WenQuanYi / DejaVu), loads via `ab_glyph::FontArc` (supporting `.ttc` index 0), with graceful fallback to `epaint_default_fonts` / empty fallback if headless container has no fonts.
  - `TextRasterizer`: rasterizes `project_model::TextStyle` into an RGBA8 buffer at `(canvas_w, canvas_h)` with scaled point size (`size * (canvas_h / 1080.0)`), multi-line centering at `(x, y)`, soft dark drop shadow for legibility, and an internal LRU cache (cap 32 entries) so unchanged titles cost 0ms per frame.
- [ ] Tests (`phase1_compositor_tests.rs`):
  - Scale & pan transform moves/crops pixels accurately and reveals lower track outside bounds.
  - Exposure (+1 EV brightens), Contrast, and Saturation (0.0 produces grayscale) match expected pixel values.
  - Solid color + RGBA overlay + CJK/English text rasterization render non-empty pixels and maintain exact preview vs offscreen RGBA parity.
- [ ] Verify: `cd CollieCut && cargo test --offline -p gpu-compositor` (unsandboxed for Metal) and `cargo clippy --offline -p gpu-compositor --all-targets -- -D warnings`.

---

## Task 3: `media-engine` Multi-Clip `TimelineEngine`, Image/Audio Probing, Waveforms & Full-Project Export

**Files:**
- Modify: `crates/media-engine/Cargo.toml` (add `image` from vendored crates, `audio-engine`, `gpu-compositor` as optional/direct deps — check cycle! Note `gpu-compositor` already depends on `media-engine`, so **do NOT create a crate cycle**: put `timeline_export` either in a new lightweight `crates/timeline-engine` crate or keep `media-engine` independent of `gpu-compositor` by passing a render closure / trait! Keeping `media-engine` independent of `gpu-compositor` via a closure or adding a thin `crates/timeline-engine` crate is much cleaner — let's check!)

**Cycle-Free Dependency Graph:**
```text
project-model
  ├── media-engine (FFmpeg decode/probe/image/waveform/scrub/exporter)
  ├── audio-engine (cpal + MasterClock + audio decode + mixer + speed resample)
  └── gpu-compositor (wgpu + LUTs + text rasterizer; depends on project-model + media-engine)
        └── timeline-engine (or directly inside media-engine via callback + app-egui)
```
Using a dedicated small crate **`crates/timeline-engine`** (depends on `project-model`, `media-engine`, `gpu-compositor`, `audio-engine`) gives us:
- Zero circular dependencies!
- Both `app-egui` (Phase 1) and `mcp-server` / `magic-agent` (Phase 2, headless `get_frame` and `export`!) can share the exact same `TimelineEngine` and `export_project()` without touching UI code!

**Files for Task 3:**
- Modify: `Cargo.toml` (add `"crates/timeline-engine"` to workspace members)
- Modify: `crates/media-engine/Cargo.toml` (add `image = { version = "0.25", default-features = false, features = ["png", "jpeg"] }` — verify exact vendored version of `image`!)
- Modify: `crates/media-engine/src/probe.rs` (add `MediaProbeInfo` + `probe_media(path)` supporting Video, Audio-only, and Image files)
- Create: `crates/media-engine/src/image_loader.rs` (loads PNG/JPG into `RgbaFrame { width, height, rgba: Arc<Vec<u8>> }`)
- Create: `crates/media-engine/src/waveform.rs` (computes normalized peak buckets `Vec<f32>` from 48kHz stereo `f32` PCM)
- Modify: `crates/audio-engine/src/mixer.rs` (add constant `speed: f64` resampling + `source_start_us: Micros` + `duration_us: Micros` on `AudioTrackSource` with backward-compatible defaults or `AudioTrackSource::simple(...)` so all Phase 0 audio tests stay green!)
- Create: `crates/timeline-engine/Cargo.toml`, `src/lib.rs`, `src/player.rs`, `src/export.rs`
- Create: `crates/timeline-engine/tests/timeline_export_tests.rs`

**Design Requirements:**
- [ ] `media-engine`:
  - `probe_media(path)` detects image extensions (`.png`, `.jpg`, `.jpeg`) via `image` crate (default duration 5s = `5_000_000` µs), audio-only streams (`.mp3`, `.wav`, `.m4a`, `.aac`, `.flac`, `.ogg`), and video streams via FFmpeg, populating `MediaAsset` fields cleanly.
  - `extract_waveform_peaks(samples_48k_stereo: &[f32], buckets: usize) -> Vec<f32>` produces `[0.0, 1.0]` peak envelope.
- [ ] `audio-engine`:
  - Add `source_start_us: Micros`, `duration_us: Option<Micros>`, and `speed: f64` (default `1.0`) to `AudioTrackSource` (or add a clean helper method so existing callers stay minimal and clean), using linear interpolation in `mix_window` when `speed != 1.0` and clamping to `[source_start_us, source_start_us + duration_us * speed]`.
- [ ] `timeline-engine`:
  - `TimelineRenderContext`: holds bounded LRU `VideoDecoder` pool (cap 8 open decoders keyed by `(AssetId, track_idx)` so cuts between clips reuse warm decoders without reopening FFmpeg contexts), cached `RgbaFrame`s for still images, and `TextRasterizer`.
  - `render_timeline_frame(project, compositor, render_ctx, target_view_or_offscreen, t_us, target_w, target_h)`:
    - Evaluates `project.active_video_layers_at(t_us)`.
    - When ≥2 video clips overlap at `t_us` (e.g. V1+V2 or Cross-Dissolve), decodes them **in parallel** using `std::thread::scope`!
    - Maps each active layer (`Video`, `Image`, `Solid`, `Text`) to `CompositeLayer` with its `ColorGrade`, `ClipTransform`, `LookId`, and `opacity` (combining fade envelope + dissolve weight).
    - Renders through the single shared `GpuCompositor`!
  - `TimelinePlaybackController`: background playback + scrub worker driven by `AudioEngine`'s `MasterClock`, supports hot `update_project(Arc<Project>)` (rebuilds audio mix tracks smoothly on edits without freezing UI), `play()`, `pause()`, `seek(t_us)`, `latest_frame()`, and exposes `active_backend` + telemetry (`fps`, `dropped_frames`, `scrub_ms`, `av_drift_ms`).
  - `export_project(project, config, progress_cb) -> Result<ExportReport, ExportError>`:
    - If `config.use_in_out` and `project.play_range_us()` exists, crops project to In/Out range.
    - Builds `AudioTrackSource` list from `project.audible_audio_clips()`.
    - Renders each frame via `GpuCompositor::new_headless()` + `render_timeline_frame` and feeds `media_engine::export_clip` (strictly LGPL: HW-first + `libopenh264` fallback / HW-only HEVC / WAV).
- [ ] Tests (`timeline_export_tests.rs`):
  - Multi-clip project (2 video clips with 0.5s Cross-Dissolve + speed 1.5x + Warm Film LUT + Title text + audio track) renders frames with zero errors and exports valid H.264 MP4 + WAV verified by `probe_file`.
- [ ] Verify: `cd CollieCut && cargo test --offline --workspace` (unsandboxed for Metal/VideoToolbox) + `cargo clippy --offline --workspace --all-targets -- -D warnings`.

---

## Task 4: `app-egui` Scaffold, Dark Minimalist Theme, OS CJK Fonts, Bilingual i18n, Native File Dialogs & `EditorState`

**Files:**
- Modify: `Cargo.toml` (add `"crates/app-egui"` to workspace members)
- Create: `crates/app-egui/Cargo.toml` (`[[bin]] name = "colliecut"`)
- Create: `crates/app-egui/src/lib.rs`, `src/main.rs`
- Create: `crates/app-egui/src/i18n.rs`
- Create: `crates/app-egui/src/theme.rs`
- Create: `crates/app-egui/src/file_dialog.rs`
- Create: `crates/app-egui/src/state.rs`

**Design Requirements:**
- [ ] `i18n.rs`: `Lang { ZhCn, En }` (default auto-detected from `LANG`/`LC_ALL` or `ZhCn`, live-switchable with 1 click in top bar) and strongly typed `TextKey` enum + `tr(lang, key) -> &'static str` covering all UI strings.
- [ ] `theme.rs`:
  - Editroom-inspired dark theme (`BG_APP = #111113`, `BG_PANEL = #161619`, `BG_SURFACE = #1E1E23`, `BORDER = #2A2A30`, `ACCENT = #F25C3B`, `TEXT_PRIMARY = #EDEDEA`, `TEXT_MUTED = #8E8E93`).
  - `configure_fonts_and_style(ctx)`: loads OS CJK font bytes from `gpu_compositor::font::find_system_cjk_font_bytes()` and appends it to `egui::FontFamily::Proportional` and `Monospace` so Chinese UI and Chinese video titles render crisply without shipping font binaries!
- [ ] `file_dialog.rs`:
  - Cross-platform zero-dep native OS dialogs (`pick_media_files()`, `pick_open_project()`, `pick_save_project(default_name)`, `pick_export_path(default_name, ext)`) via `osascript` (macOS), PowerShell WinForms (Windows), `zenity`/`kdialog` (Linux), returning `Option<PathBuf>` / `Vec<PathBuf>`.
  - Reuse our verified `parse_user_path(raw: &str) -> PathBuf` (handles spaces, `\ `, quotes, `file://`, `~/`).
- [ ] `state.rs`:
  - `EditorState`: holds `history: ProjectHistory`, `project_path: Option<PathBuf>`, `selected_clips: HashSet<ClipId>`, `tool: EditTool` (`Select` | `Blade`), `snap_enabled: bool`, `playhead_us: Micros`, `playing: bool`, `zoom_px_per_sec: f32`, `scroll_x_px: f32`, `lang: Lang`, `scale_mode`, `media_cache` (background thumbnails + waveform peaks + decoded audio PCM), `pending_inspector_edit: Option<Arc<Project>>` (for coalescing slider drags into 1 Undo step on drag stop!), `export_modal_open`, `export_job`, `status_banner`.
  - Helper methods for every user action (`import_paths`, `append_asset_to_timeline`, `add_text_at_playhead`, `add_solid_at_playhead`, `commit_edit`, `begin_drag_edit`/`finish_drag_edit`, `undo`, `redo`, `save`, `save_as`, `open`, `new_project`).
- [ ] Unit tests for `i18n`, `parse_user_path`, and `EditorState` undo/redo & drag coalescing.
- [ ] Verify: `cd CollieCut && cargo test --offline -p app-egui && cargo clippy --offline -p app-egui --all-targets -- -D warnings`.

---

## Task 5: `app-egui` Top Bar, Left Media Library, Center `wgpu` Monitor, Right Collapsible Inspector & Export Modal

**Files:**
- Create: `crates/app-egui/src/ui/mod.rs`
- Create: `crates/app-egui/src/ui/top_bar.rs`
- Create: `crates/app-egui/src/ui/media_bin.rs`
- Create: `crates/app-egui/src/ui/monitor.rs`
- Create: `crates/app-egui/src/ui/inspector.rs`
- Create: `crates/app-egui/src/ui/export_modal.rs`

**Design Requirements:**
- [ ] `top_bar.rs`: Minimal single-row bar (~40px): editable project name + saved/modified dot, File buttons (`New`, `Open`, `Save`), Undo/Redo, Canvas aspect/resolution dropdown (`16:9 1080p`, `16:9 4K`, `9:16 Vertical`, `1:1 Square`, `4:5 Portrait`), `中/EN` toggle, and crisp white `Export` pill button.
- [ ] `media_bin.rs`: Left panel (~240px): header (`MEDIA` + `+ Import` / `Aa` Text / `■` Solid icon buttons), live search box filtering assets by name, scrollable asset cards (thumbnail + filename + duration + resolution/audio badge), drag-source for dropping directly onto timeline tracks, double-click to append to timeline, OS drag-and-drop support anywhere on the window.
- [ ] `monitor.rs`: Center panel: letterboxed/pillarboxed `wgpu` preview texture (`Rgba8UnormSrgb`), clean aspect frame border, optional small telemetry badge toggle, and Editroom-style bottom transport strip:
  - Monospace SMPTE timecode `HH:MM:SS:FF / HH:MM:SS:FF`
  - Prev Edit (`|<`), Step Back (`<`), circular Play/Pause, Step Forward (`>`), Next Edit (`>|`)
  - In (`[`), Out (`]`), Clear I/O, Marker (`M`), Scale (`Auto / Half / Full`)
  - **CRITICAL:** Never use `Slider::step_by` on playback position; always guard programmatic updates from triggering seek storms.
- [ ] `inspector.rs`: Right collapsible panel (~260px), shown automatically when a single clip is selected (with close/collapse button):
  - Header: clip name, track label, time range.
  - **Playback**: Speed (`0.25x`–`4.0x` slider + `0.5x`/`1x`/`2x` quick chips), Volume dB (`-40..+12 dB`).
  - **Transform** (video/image/solid): Scale (`0.1..4.0`), X (`-1..1`), Y (`-1..1`), Reset button.
  - **Color** (video/image): Look selector (None + all 8 Editroom film looks), Exposure (`-2..+2`), Contrast (`0.5..1.5`), Saturation (`0..2`), Reset button.
  - **Fade & Transition**: Fade In (s), Fade Out (s), Cross-Dissolve In (s) with curve selector.
  - **Text** (text clips): Multiline text editor (CJK works seamlessly), Font Size, Bold checkbox, Color presets + RGB picker, X/Y position.
  - All slider drags coalesce via `begin_drag_edit` / `finish_drag_edit` so dragging produces **1** clean Undo step!
- [ ] `export_modal.rs`: Clean centered modal: output path + Browse button, Codec (`H.264 MP4` / `HEVC MP4` / `WAV 48k`), Quality (`High` / `Web`), Range (`Full Timeline` / `In–Out Range` when set), live progress bar + elapsed time, HEVC hardware-unavailable friendly fallback prompt to H.264, and "Done" summary.
- [ ] Verify: `cd CollieCut && cargo test --offline -p app-egui && cargo clippy --offline -p app-egui --all-targets -- -D warnings`.

---

## Task 6: `app-egui` Magnetic Multi-Track Timeline & Global Keyboard Shortcuts

**Files:**
- Create: `crates/app-egui/src/ui/timeline.rs`
- Create: `crates/app-egui/src/shortcuts.rs`
- Modify: `crates/app-egui/src/lib.rs` & `src/main.rs` (wire full `CollieCutApp` implementing `eframe::App`)

**Design Requirements:**
- [ ] `timeline.rs`: Bottom full-width panel (~280–340px resizable):
  - **Compact toolbar**: Select (`V`) / Blade (`B`) toggle, Snap toggle (`N`), Split (`S`), Delete, Ripple Delete, Close Gaps, Detach Audio, Duplicate, `+V` / `+A` add track, Zoom slider + Fit-to-View button.
  - **Left Track Headers** (~130px):
    - Video tracks stacked top-to-bottom (`V2`, `V1` — highest track on top, V1 at bottom nearest audio): track label, Hide eye toggle, Lock toggle.
    - Audio tracks stacked top-to-bottom (`A1`, `A2`): track label, Mute (`M`), Solo (`S`), Lock toggle, Gain dB drag control.
  - **Scrollable/Zoomable Timeline Canvas**:
    - **Time Ruler**: adaptive tick spacing (frames / 1s / 5s / 10s / 30s based on `zoom_px_per_sec`), In/Out translucent range bar, colored Marker diamonds (click to jump, right-click to delete), click/drag anywhere on ruler to scrub smoothly!
    - **Clip Rendering**:
      - Rounded clip blocks (`4px` radius), subtle border highlight when selected or linked-selected.
      - Video clips: background thumbnail filmstrip tiles (from async `ScrubCache` / thumbnail extractor) + clip title + speed pill (`200%`) + fade triangles + diagonal hatch overlay on Cross-Dissolve overlap region.
      - Audio clips: real waveform bars (from `waveform.rs`) + clip title + fade triangles.
      - Text/Solid clips: clean distinct tint + text preview / solid color swatch.
    - **Direct Manipulation**:
      - **Click / Shift-Click**: select clip (auto-selecting linked clip unless Alt-held).
      - **Drag Body**: move clip horizontally (time) and vertically (compatible tracks) with magnetic snapping (8px screen threshold to playhead, other clip edges, markers, In/Out) drawing a crisp vertical snap guide line; commits 1 Undo step with `resolve_overlaps` on drop!
      - **Drag Head / Tail Handle** (6px edge hit zones): trim head/tail clamped to `trim_limits`, live preview update, commits 1 Undo step on release!
      - **Blade Mode (`B`)**: hovering over any clip shows a crisp vermilion cut indicator at cursor time (snapped if Snap enabled); clicking splits the clip cleanly!
      - **Media Bin Drop**: dragging an asset from Media Bin onto a track lane shows a ghost drop preview and inserts the clip at that exact time & track on release!
    - **Playhead**: full-height crisp vermilion needle (`#F25C3B`) with top cap drawn over all tracks.
    - **Navigation**: `Cmd/Ctrl + Scroll` zooms centered on cursor; horizontal scroll / `Shift + Scroll` pans smoothly.
- [ ] `shortcuts.rs`: Global shortcut handler gated on `!ctx.wants_keyboard_input()` so typing in Search, Project Name, or Text Inspector never triggers edit shortcuts:
  - `Space` Play/Pause, `Left`/`Right` ±1 frame, `Up`/`Down` prev/next edit point, `V` Select, `B` Blade, `N` Snap, `S` Split at playhead, `I` Set In, `O` Set Out, `Alt+X` Clear In/Out, `M` Add Marker, `Backspace`/`Delete` Delete, `Shift+Backspace` Ripple Delete, `Cmd/Ctrl+Z` Undo, `Cmd/Ctrl+Shift+Z` Redo, `Cmd/Ctrl+D` Duplicate, `Cmd/Ctrl+S` Save, `Cmd/Ctrl+O` Open, `Cmd/Ctrl+E` Export.
- [ ] Verify: `cd CollieCut && cargo test --offline -p app-egui && cargo clippy --offline --workspace --all-targets -- -D warnings`.

---

## Task 7: End-to-End Integration Verification & Release Binary Build

**Files:**
- Create: `crates/timeline-engine/tests/e2e_phase1_workflow_tests.rs`

**Verification Checklist:**
- [ ] End-to-end headless workflow test:
  1. Create a `Project`, import 2 fixture videos + 1 generated still PNG + audio, append/insert across V1/V2/A1.
  2. Trim head/tail, split clip with blade, move clip with overwrite overlap, apply `WarmFilm` LUT + Exposure/Contrast + Scale/Pan transform + 0.5s Cross-Dissolve + Chinese/English Text clip.
  3. Verify Undo & Redo restore exact `Arc<Project>` state.
  4. Save project JSON to temp dir A, copy media + JSON to temp dir B, delete temp dir A, reload from temp dir B -> verify relative-path auto-recovery succeeds (`missing_assets == 0`).
  5. Export Full Timeline (H.264 MP4) + In–Out Range (WAV 48k) + 9:16 Vertical crop (H.264 MP4) and verify every exported file via `probe_file`.
- [ ] Run full workspace checks:
  - `cd CollieCut && cargo clippy --offline --workspace --all-targets -- -D warnings` (0 warnings)
  - `cd CollieCut && cargo test --offline --workspace` (all Phase 0 + Phase 1 tests pass)
  - `cd CollieCut && cargo build --offline --release -p app-egui` (`target/release/colliecut` builds cleanly; report binary size)
- [ ] Merge `phase1/minimalist-nle` into `main` cleanly and verify `git status` is clean.
