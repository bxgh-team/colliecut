# CollieCut Craft & Audio Polish (`v0.9.0`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close CollieCut's highest-ROI real-world craft gaps vs. Editroom—adding pure-Rust per-clip Voice Cleanup & 3-Band EQ (auto-optional on recorded voiceovers), `Q`/`W` Ripple Trim shortcuts, hardware-exact WGSL Blend Modes (`Normal`/`Multiply`/`Screen`/`Add`), modular refactoring of `main.rs` and `state.rs`, and accurate up-to-date `README.md` / `README.zh-CN.md` documentation.

**Architecture:** `project-model` gains backward-compatible `AudioEnhance` (per-clip EQ/HPF/noise-gate) and `BlendMode` (on `ClipEffects`). `audio-engine::dsp` implements zero-dependency RBJ Biquad 3-band EQ + high-pass filter + smooth RMS noise gate, executed inside `timeline-engine::player::build_audio_tracks_from_project` so live preview and final/smart export match bit-for-bit. `gpu-compositor` caches 4 native `wgpu::BlendState` pipelines (exact premultiplied `Normal`, `Multiply`, `Screen`, `Add`) with zero extra render targets. `app-egui` adds `Q`/`W` Ripple Trim ops, Inspector EQ + Blend controls, Voiceover Bar `Clear Voice` toggle, surgical module extraction of `main.rs` and `state.rs`, and refreshed bilingual READMEs.

**Tech Stack:** Rust (Edition 2024), `project-model`, `audio-engine`, `gpu-compositor`, `timeline-engine`, `app-egui`, `wgpu 24`, `egui 0.31` (zero new crate dependencies).

## Global Constraints

- Strict MIT + LGPL-2.1+ compliance: zero new crates; `./scripts/verify-lgpl.sh --source-only` must pass with 0 violations.
- All macOS Cargo commands require `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig`.
- Full backward compatibility for existing `.ccut.json` project files: all new `project-model` fields use `#[serde(default, skip_serializing_if = "...")]`.
- Zero compiler warnings across `cargo check --workspace --tests`.
- All new UI copy must have non-empty `Lang::ZhCn` and `Lang::En` translations in `crates/app-egui/src/i18n.rs`.

## Review Focus

1. **Biquad filter stability & NaN/Inf safety:** Extreme frequency/gain parameters or non-finite PCM inputs must never produce NaN/Inf or unstable poles in `audio-engine::dsp` (clamp HPF to `[20, 400]` Hz, EQ gains to `[-12, 12]` dB, sanitize non-finite inputs). *(Pinned in Task 1 tests)*
2. **`Q` / `W` Ripple Trim edge cases:** Pressing `Q`/`W` when playhead is outside the target clip, at exact clip head/tail (`delta <= 0`), on a locked track, or leaving `< MIN_CLIP_DURATION_US` must safely no-op without corrupting clips, and linked video+audio pairs must ripple together in 1 atomic Undo step. *(Pinned in Task 2 tests)*
3. **Premultiplied alpha math across `BlendMode` at fractional opacity:** `Normal`, `Multiply`, `Screen`, and `Add` must all reduce to identity (`dst`) when foreground `opacity == 0.0` and produce exact expected color blends at `opacity == 1.0` in real GPU render tests. *(Pinned in Task 2 tests)*
4. **Module split zero-regression parity:** Extracting submodules from `main.rs` and `state.rs` must keep all existing `pub` re-exports in `app_egui::state::*` intact so zero external tests (`tests/*.rs`) or crates break. *(Pinned in Task 4 verification)*
5. **Bilingual README accuracy:** `README.md` and `README.zh-CN.md` must match actual MCP tool count (73), CLI subcommands, and shipped features without broken relative links. *(Pinned in Task 5 verification)*

---

## File Structure

- `crates/project-model/src/model.rs` — Add `BlendMode` (on `ClipEffects`), `AudioEqPreset`, `AudioEnhance` (on `Clip`, `ActiveAudioClip`).
- `crates/project-model/src/ops.rs` — Add `Project::ripple_trim_to_playhead(playhead_us, clip_ids, trim_head: bool) -> Option<Micros>`.
- `crates/audio-engine/src/dsp.rs` *(new)* — Pure-Rust stereo RBJ Biquad HPF + 3-band EQ + smooth RMS noise gate (`process_audio_enhance_48k_stereo`).
- `crates/audio-engine/src/lib.rs` — Export `pub mod dsp;` and `process_audio_enhance_48k_stereo`.
- `crates/timeline-engine/src/player.rs` — Apply `process_audio_enhance_48k_stereo` inside `build_audio_tracks_from_project` when `!clip.audio_enhance.is_identity()`.
- `crates/gpu-compositor/src/lib.rs` — Add `BlendMode` on `RenderLayer`, 4 cached `wgpu::RenderPipeline`s (`Normal`, `Multiply`, `Screen`, `Add`), per-layer pipeline switching in `record_composite_pass`.
- `crates/timeline-engine/src/lib.rs` — Pass `clip.effects.blend_mode` through `ResolvedLayer` -> `RenderLayer`.
- `crates/app-egui/src/shortcuts.rs` — Bind `Key::Q` -> `RippleTrimStart`, `Key::W` -> `RippleTrimEnd`.
- `crates/app-egui/src/i18n.rs` — Bilingual keys for Voice Cleanup / EQ presets & sliders, Blend Mode, Ripple Trim shortcuts, Voiceover `Clear Voice` toggle.
- `crates/app-egui/src/ui/inspector.rs` — Add **Voice & EQ** preset chips + sliders in Audio tab/section, and **Blend Mode** dropdown in Basic/FX section (with coalesced Undo).
- `crates/app-egui/src/ui/voiceover_bar.rs` & `state.rs` — Add `clear_voice_enhance: bool` (default `true`) toggle to Voiceover Bar and apply `AudioEnhance::clear_voice()` on recorded clip insertion when enabled.
- `crates/app-egui/src/ui/help_modal.rs` — Document `Q` / `W` Ripple Trim shortcuts in Help modal.
- `crates/app-egui/src/main.rs` + `crates/app-egui/src/app_voiceover.rs` *(new)* + `crates/app-egui/src/cli_dispatch.rs` *(new)* — Cleanly split voiceover controller methods and CLI dispatch out of `main.rs`.
- `crates/app-egui/src/state.rs` + `crates/app-egui/src/state_voiceover.rs` *(new)* — Cleanly extract voiceover state, path resolution, and insertion helpers out of `state.rs` while re-exporting all `pub` items at `crate::state::*`.
- `README.md`, `README.zh-CN.md` — Sync documentation to current capabilities.

---

### Task 1: Pure-Rust Voice Cleanup & 3-Band EQ (`project-model` + `audio-engine::dsp` + `timeline-engine`)

**Files:**
- Modify: `crates/project-model/src/model.rs` (add `AudioEqPreset`, `AudioEnhance`, add `audio_enhance: AudioEnhance` on `Clip` & `ActiveAudioClip`)
- Create: `crates/audio-engine/src/dsp.rs`
- Modify: `crates/audio-engine/src/lib.rs`
- Modify: `crates/timeline-engine/src/player.rs:40-105`

**Interfaces:**
- Consumes: `project_model::Clip`, `audio_engine::audio_decoder::TARGET_SAMPLE_RATE`
- Produces:
  - `project_model::AudioEqPreset { Off, ClearVoice, WarmPodcast, BackgroundMusic }` (`ALL`, `to_enhance()`)
  - `project_model::AudioEnhance { pub highpass_hz: f32, pub noise_gate_db: f32, pub low_db: f32, pub mid_db: f32, pub high_db: f32 }` (`Default` = off/flat, `is_identity()`, `clear_voice()`, `warm_podcast()`, `background_music()`, `sanitized()`)
  - `audio_engine::process_audio_enhance_48k_stereo(samples: &mut [f32], enhance: &AudioEnhance)`

- [ ] **Step 1: Write failing unit tests in `crates/audio-engine/src/dsp.rs` and `crates/project-model/src/model.rs`**
  - `audio_enhance_serde_roundtrip_and_identity_skip`: default `AudioEnhance` is identity, omitted in JSON, legacy JSON without `audio_enhance` deserializes cleanly as identity; `AudioEqPreset::ClearVoice.to_enhance()` is non-identity.
  - `dsp_highpass_attenuates_40hz_rumble_and_preserves_1khz_voice`: 48 kHz stereo buffer with 40 Hz sine attenuated by > 10 dB when `highpass_hz = 100.0`, while 1000 Hz sine loses < 1 dB.
  - `dsp_3band_eq_boosts_2500hz_presence_and_cuts_mid`: `mid_db = +6.0` boosts 2.5 kHz sine by > 4 dB; `mid_db = -6.0` attenuates 2.5 kHz sine by > 4 dB.
  - `dsp_noise_gate_silences_quiet_floor_and_passes_speech`: `-55 dBFS` quiet section is attenuated by > 15 dB under `noise_gate_db = -42.0`, while `-12 dBFS` speech passes within 1 dB.
  - `dsp_sanitizes_nan_and_extreme_params_without_instability`: NaN/Inf samples and extreme out-of-range params produce 100% finite outputs.

- [ ] **Step 2: Run failing tests**
  - Run: `cargo test -p project-model --lib audio_enhance && cargo test -p audio-engine --lib dsp` -> Expected: FAIL.

- [ ] **Step 3: Implement `AudioEnhance`/`AudioEqPreset` in `project-model`, RBJ Biquad + smooth RMS noise gate in `audio-engine/src/dsp.rs`, and wire into `timeline-engine/src/player.rs::build_audio_tracks_from_project`**
  - In `build_audio_tracks_from_project`, when `!clip.audio_enhance.is_identity()`, pre-render clip PCM (just like `vol_kf`) and call `audio_engine::process_audio_enhance_48k_stereo(&mut warped, &clip.audio_enhance)` so both live playback AND `export_project` / `smart_export_project` inherit EQ & Voice Cleanup automatically.
  - Add a unit test in `timeline-engine` verifying `build_audio_tracks_from_project` applies `AudioEnhance` to a clip without altering untouched clips.

- [ ] **Step 4: Verify & commit**
  - Run: `cargo test -p project-model -p audio-engine --lib && cargo test -p timeline-engine --lib && cargo check -p project-model -p audio-engine -p timeline-engine`
  - Commit: `feat(audio): add pure-Rust Voice Cleanup, noise gate, and 3-band Biquad EQ`

---

### Task 2: `Q`/`W` Ripple Trim & Hardware-Exact WGSL Blend Modes (`project-model` + `gpu-compositor` + `timeline-engine` + `app-egui` shortcuts)

**Files:**
- Modify: `crates/project-model/src/model.rs` (add `BlendMode { Normal, Multiply, Screen, Add }` and `blend_mode: BlendMode` on `ClipEffects`, update `ClipEffects::is_identity`)
- Modify: `crates/project-model/src/ops.rs` (add `Project::ripple_trim_to_playhead`)
- Modify: `crates/gpu-compositor/src/lib.rs` (add `BlendMode` on `RenderLayer`, build 4 native `wgpu::BlendState` pipelines, switch per layer in `record_composite_pass`)
- Modify: `crates/timeline-engine/src/lib.rs` (propagate `blend_mode` in `ResolvedLayer` -> `RenderLayer`)
- Modify: `crates/app-egui/src/shortcuts.rs` & `crates/app-egui/src/ui/mod.rs` (`ShortcutEvent::RippleTrimStart`, `ShortcutEvent::RippleTrimEnd`, `UiActions::ripple_trim_start`, `UiActions::ripple_trim_end`)

**Interfaces:**
- Consumes: `project_model::{Project, ClipEffects, ClipId}`
- Produces:
  - `project_model::BlendMode { Normal, Multiply, Screen, Add }` (`ALL`, `is_default()`, `as_str()`, `from_str_loose()`)
  - `Project::ripple_trim_to_playhead(&mut self, playhead_us: Micros, selected_clips: &HashSet<ClipId>, trim_head: bool) -> Option<Micros>` (returns new playhead position if edited, `None` if no-op)
  - `gpu_compositor::BlendMode` (re-export `project_model::BlendMode` or mirror cleanly)
  - `ShortcutEvent::RippleTrimStart` (`Key::Q`), `ShortcutEvent::RippleTrimEnd` (`Key::W`)

- [ ] **Step 1: Write failing tests**
  - In `crates/project-model/src/ops.rs`:
    - `ripple_trim_head_trims_clip_and_shifts_following_clips_and_linked_audio`: 2 sequential clips `[0..10s]` (with linked audio) and `[10s..15s]`; `ripple_trim_to_playhead(3s, selected, true)` trims head to `source_start += 3s`, `duration = 7s`, shifts `[0..7s]` and second clip to `[7s..12s]`, returns `Some(0)` (new playhead at clip start).
    - `ripple_trim_tail_trims_clip_and_pulls_following_clips_left`: playhead at `6s` on `[0..10s]`, `trim_head = false` trims tail to `duration = 6s`, pulls second clip to `[6s..11s]`, returns `Some(6s)`.
    - `ripple_trim_rejects_locked_track_outside_playhead_and_tiny_remainder`: returns `None` without mutating project.
  - In `crates/project-model/src/model.rs`:
    - `blend_mode_default_skipped_and_non_default_breaks_effects_identity`.
  - In `crates/app-egui/src/shortcuts.rs`:
    - `q_and_w_resolve_to_ripple_trim_start_and_end`.

- [ ] **Step 2: Run failing tests**
  - Run: `cargo test -p project-model --lib ripple_trim && cargo test -p app-egui --lib q_and_w_resolve` -> Expected: FAIL.

- [ ] **Step 3: Implement Ripple Trim, WGSL 4-pipeline hardware Blend Modes, and `Q`/`W` shortcuts**
  - In `gpu-compositor/src/lib.rs`: build 4 `wgpu::RenderPipeline`s (`pipeline_normal`, `pipeline_multiply`, `pipeline_screen`, `pipeline_add`) using exact premultiplied `wgpu::BlendState`:
    - `Normal`: `PREMULTIPLIED_ALPHA_BLENDING`
    - `Multiply`: color `src=Dst, dst=OneMinusSrcAlpha, op=Add`, alpha `src=One, dst=OneMinusSrcAlpha, op=Add`
    - `Screen`: color `src=OneMinusDst, dst=One, op=Add`, alpha `src=One, dst=OneMinusSrcAlpha, op=Add`
    - `Add`: color `src=One, dst=One, op=Add`, alpha `src=One, dst=OneMinusSrcAlpha, op=Add`
    Switch `pass.set_pipeline(...)` per layer in `record_composite_pass` only when `blend_mode` changes.
  - Also wire `blend_mode` in `crates/mcp-server/src/storyboard.rs` / `schemas/storyboard.schema.json`? Keep strictly scoped to `project-model`, `gpu-compositor`, `timeline-engine`, `app-egui` (and verify `cargo check --workspace --tests` passes cleanly!).

- [ ] **Step 4: Verify & commit**
  - Run: `cargo test -p project-model -p gpu-compositor -p timeline-engine --lib && cargo test -p app-egui --lib shortcuts && cargo check --workspace --tests`
  - Commit: `feat(editor,gpu): add Q/W ripple trim and hardware WGSL blend modes`

---

### Task 3: Inspector Voice Cleanup / EQ & Blend Mode UI, Voiceover `Clear Voice` Toggle & Help Modal (`app-egui`)

**Files:**
- Modify: `crates/app-egui/src/i18n.rs`
- Modify: `crates/app-egui/src/state.rs` (add `clear_voice_enhance: bool` default `true` to `VoiceoverUiState`, add `clear_voice_enhance: bool` parameter or helper on `insert_recorded_voiceover`, add `ripple_trim_at_playhead(&mut self, trim_head: bool)`)
- Modify: `crates/app-egui/src/ui/inspector.rs` (Audio tab: **Voice & EQ** preset chips + High-Pass / Noise Gate / Low / Mid / High sliders with coalesced Undo; Basic/FX tab: **Blend Mode** `ComboBox` for visual clips)
- Modify: `crates/app-egui/src/ui/voiceover_bar.rs` (add compact **`人声增强 / Clear Voice`** toggle checkbox in Row 2, disabled while recording)
- Modify: `crates/app-egui/src/ui/help_modal.rs` (add `Q` / `W` Ripple Trim rows)
- Modify: `crates/app-egui/src/main.rs` (dispatch `actions.ripple_trim_start` / `actions.ripple_trim_end` and pass `state.voiceover.clear_voice_enhance` to `insert_recorded_voiceover`)

**Interfaces:**
- Consumes: `AudioEnhance`, `AudioEqPreset`, `BlendMode`, `Project::ripple_trim_to_playhead`, `ShortcutEvent::RippleTrimStart/End` from Tasks 1–2
- Produces: Complete Inspector UI for EQ/Voice Cleanup and Blend Modes, Voiceover Bar `Clear Voice` toggle, `Q`/`W` shortcut execution in GUI, and Help modal entries.

- [ ] **Step 1: Write failing tests**
  - In `crates/app-egui/src/state.rs`:
    - `insert_recorded_voiceover_applies_clear_voice_enhance_when_enabled`: verify recorded clip gets `AudioEnhance::clear_voice()` when `clear_voice = true` and `AudioEnhance::default()` when `false`, undone in 1 step.
    - `ripple_trim_at_playhead_commits_single_undo_and_updates_playhead`.
  - In `crates/app-egui/src/ui/inspector.rs`:
    - `inspector_renders_voice_eq_presets_and_blend_mode_in_both_languages`: headless egui test verifying Audio clip renders EQ presets/sliders and Video clip renders Blend Mode selector without panic in `ZhCn` and `En`.

- [ ] **Step 2: Run failing tests** -> Expected: FAIL.

- [ ] **Step 3: Implement Inspector EQ + Blend Mode UI, Voiceover `Clear Voice` toggle, `Q`/`W` dispatch, i18n keys, and Help modal rows**

- [ ] **Step 4: Verify & commit**
  - Run: `cargo test -p app-egui --lib && cargo test -p app-egui --test timeline_ui_tests --test phase2_ui_tests && cargo check --workspace --tests`
  - Commit: `feat(ui): add Inspector Voice EQ, Blend Mode selector, Clear Voice recording toggle, and Q/W shortcuts`

---

### Task 4: Surgical Modularization of `main.rs` and `state.rs` (`app-egui`)

**Files:**
- Create: `crates/app-egui/src/app_voiceover.rs` (move `VoiceoverPhase`, `VoiceoverCommitOutcome`, `format_utc_timestamp`, `finalize_missing_recorder_state`, `apply_mid_recording_disconnect_ui`, and `impl CollieCutApp` voiceover methods + their unit tests out of `main.rs`)
- Create: `crates/app-egui/src/state_voiceover.rs` (move `MIN_RECORDING_DURATION_US`, `RecordingTimelineOverlay`, `VoiceoverBarPhase`, `VoiceoverUiState`, `resolve_recording_output_path`, `compute_recording_playhead_us`, `insert_recorded_voiceover` + their unit tests out of `state.rs`)
- Create: `crates/app-egui/src/state_library.rs` (move `MediaBinMode`, `LibraryOrientationFilter`, `EditorState` asset-library cache/filter/delogo-memory methods + tests out of `state.rs`)
- Modify: `crates/app-egui/src/main.rs` (declare `mod app_voiceover;`, remove moved code)
- Modify: `crates/app-egui/src/lib.rs` (declare `mod state_voiceover; mod state_library;` or nested under `state.rs`)
- Modify: `crates/app-egui/src/state.rs` (re-export `pub use crate::state_voiceover::*;` and `pub use crate::state_library::*;` so 100% of external imports `app_egui::state::*` remain identical!)

**Interfaces:**
- Consumes: Existing `app-egui` code
- Produces: Pure structural refactor — zero behavioral change, zero breaking public API changes, `main.rs` trimmed by ~750+ lines and `state.rs` trimmed by ~950+ lines.

- [ ] **Step 1: Record baseline test count and line counts before refactoring**
- [ ] **Step 2: Extract `app_voiceover.rs`, `state_voiceover.rs`, and `state_library.rs` cleanly**
- [ ] **Step 3: Verify 100% identical compilation & test pass with 0 warnings**
  - Run: `cargo check --workspace --tests && cargo test -p app-egui --lib --bins && cargo test -p app-egui --test timeline_ui_tests --test phase2_ui_tests --test ui_logic_tests --test subtitle_persistence_tests`
- [ ] **Step 4: Commit**
  - Commit: `refactor(app-egui): extract voiceover and asset-library submodules from main.rs and state.rs`

---

### Task 5: Refresh `README.md` & `README.zh-CN.md` to Current Capabilities + Final Full Verification

**Files:**
- Modify: `README.md`
- Modify: `README.zh-CN.md`

**Interfaces:**
- Consumes: Actual codebase reality (`CHANGELOG.md`, 73 MCP tools, `v0.9.0`-ready feature set)
- Produces: Accurate, honest, up-to-date English and Chinese READMEs with verified relative links and zero stale `v0.4.0 / 62 MCP Tools` claims.

- [ ] **Step 1: Audit `README.md` and `README.zh-CN.md` against actual codebase**
  - Verify exact MCP tool count (`crates/mcp-server/src/tools/schema.rs`), CLI subcommands (`crates/app-egui/src/agent_cli.rs`), and all relative file links (`docs/`, `examples/`, `schemas/`, `packaging/`).
- [ ] **Step 2: Update `README.md` and `README.zh-CN.md` cleanly**
  - Update headline & badges (`73 MCP Tools`, latest capabilities: Timeline Voiceover Recording, Built-in Voice Cleanup & 3-Band EQ, `Q/W` Ripple Trim, Hardware WGSL Blend Modes, Non-Destructive 4-Edge GPU Crop + 8-Handle Gizmo, SVG Brand Frame Templates, Global Asset Library & Delogo Memory, Dedicated `T1..Tn` Subtitle Tracks, One-Click Demucs Vocal Separation, Multi-Platform Draft Publisher, Auto-Update Checker, 10× Smart Segment Render).
- [ ] **Step 3: Verify links, LGPL, and full build**
  - Run `./scripts/verify-lgpl.sh --source-only` and `cargo check --workspace --tests`.
- [ ] **Step 4: Commit**
  - Commit: `docs(readme): sync README.md and README.zh-CN.md with v0.8-v0.9 capabilities`
