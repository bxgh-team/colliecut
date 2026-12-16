# Timeline Voiceover Recording Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add cross-platform, non-modal Timeline Voiceover Recording to CollieCut with live input metering, visual 3-2-1 countdown, mute-timeline toggle, growing crimson timeline waveform overlay, Bluetooth HFP output-stream recovery, atomic Undo insertion, windowed `volume_db` BGM auto-ducking, and macOS microphone permission metadata.

**Architecture:** `audio-engine` gains a lock-free `cpal` + `ringbuf` microphone recorder (`recorder.rs`) writing streaming 16-bit PCM WAV files off the RT thread, an atomic output-mute + output-stream recovery loop in `AudioEngine`, and windowed `volume_db` keyframe ducking in `loudness.rs`. `timeline-engine` exposes `set_audio_muted`, and `app-egui` adds a non-modal floating Voiceover Bar (`voiceover_bar.rs`), Monitor countdown badge, live timeline recording clip overlay, atomic `EditorState::insert_recorded_voiceover`, and `CollieCutApp` lifecycle/sync wiring.

**Tech Stack:** Rust (Edition 2024), `cpal 0.15`, `ringbuf 0.4`, `egui 0.31`, `project-model`, `media-engine`, `audio-engine`, `timeline-engine`, `app-egui` (zero new crate dependencies).

**Spec:** `docs/superpowers/specs/2026-12-16-timeline-voiceover-recording-design.md`

## Global Constraints

- Strict MIT + LGPL-2.1+ compliance: zero new crates; `./scripts/verify-lgpl.sh --source-only` must pass with 0 violations.
- All macOS Cargo commands require `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig`.
- RT `cpal` callbacks (input and output) must perform zero heap allocations, zero mutex locks, and zero disk I/O.
- Existing `apply_dialogue_ducking` behavior and tests must remain completely unchanged.
- All new UI copy must have non-empty `Lang::ZhCn` and `Lang::En` translations in `crates/app-egui/src/i18n.rs`.
- Zero compiler warnings in `cargo check -p audio-engine -p timeline-engine -p app-egui`.

## Review Focus

1. **Opening hook at `00:00` + multiple voiceover takes on one BGM clip:** Ducking at `t = 0` must start immediately at `-10 dB` (no loud 250 ms BGM blast at `00:00`), and recording a second take later on the same BGM clip must preserve the first take's duck window instead of overwriting it. *(Pinned in Task 1 tests)*
2. **Audio input format/channel diversity & extreme clipping:** `f32`/`i16`/`u16` mic inputs, `LeftOnly`/`RightOnly`/`MonoMix` channel routing, and out-of-range `[-2.0, 2.0]` peaks must clamp cleanly without wrap-around distortion, and WAV header sizes must match exact written bytes even on odd/short sample counts. *(Pinned in Task 2 tests)*
3. **Accidental ultra-short taps (`< 0.1s`) & same-second filename collisions:** Stopping immediately (`< 100 ms`) must not insert a broken sliver into the project, and two takes started within the same timestamp string must disambiguate to `_2.wav`, `_3.wav` rather than overwriting an existing asset referenced by the timeline. *(Pinned in Task 3 & Task 5 tests)*
4. **Recording on an empty timeline (`duration_us == 0`) or past the current timeline end:** `MasterClock` / playhead advancement must never halt early when `project.duration_us() == 0` or when `record_start_us + elapsed_us > project.duration_us()`. *(Pinned in Task 5 helper test)*
5. **macOS `.app` bundle TCC microphone crash & silent-stream UX:** `scripts/package-macos.sh` must emit `NSMicrophoneUsageDescription` in `Info.plist`, and an all-zero recorded stream must flag `all_silent == true` so the UI surfaces the OS microphone permission hint. *(Pinned in Task 2 & Task 3 tests)*

---

## File Structure

- `crates/audio-engine/src/lib.rs` — Add `output_muted: Arc<AtomicBool>`, `set_output_muted`, Bluetooth HFP output-stream error recovery -> wall-clock fallback, and `pub mod recorder;` exports.
- `crates/audio-engine/src/loudness.rs` — Add `apply_windowed_ducking_for_clips` using `clip.keyframes.volume_db` with smooth ramps and multi-take merging.
- `crates/audio-engine/src/recorder.rs` *(new)* — Device enumeration, `InputChannelMode` + `downmix_frame`, `StreamingWavWriter`, lock-free `AudioRecorder` (Monitor / Record / Stop / Cancel + live peaks + silence detection).
- `crates/timeline-engine/src/player.rs` — Add `TimelinePlaybackController::set_audio_muted`.
- `crates/app-egui/src/state.rs` — Add `RecordingTimelineOverlay`, `VoiceoverUiState`, `resolve_recording_output_path`, and `EditorState::insert_recorded_voiceover`.
- `crates/app-egui/src/i18n.rs` — Add bilingual `TextKey` variants for Voiceover Bar, toolbar/dock buttons, countdown, toggles, and mic error/silence hints.
- `crates/app-egui/src/ui/mod.rs` — Register `pub mod voiceover_bar;` and add voiceover intent fields to `UiActions`.
- `crates/app-egui/src/ui/voiceover_bar.rs` *(new)* — Non-modal floating Voiceover Bar UI + headless render tests.
- `crates/app-egui/src/ui/monitor.rs` — Render translucent `3 / 2 / 1` countdown badge at viewport center when countdown is active.
- `crates/app-egui/src/ui/timeline/toolbar_and_ruler.rs` — Add `● 录音 / ● Rec` toggle button next to `+V` / `+A`.
- `crates/app-egui/src/ui/timeline/mod.rs` — Pass `actions` to `render_toolbar` and render live growing crimson recording clip + waveform peaks on target audio lane.
- `crates/app-egui/src/ui/media_bin.rs` — Add compact `● 录音 / ● Rec` button beside existing `♪ 配音` button.
- `crates/app-egui/src/main.rs` — Wire `VoiceoverPhase` state machine, `AudioRecorder` lifecycle, countdown/recording playback sync, past-end playhead advance, `Space`/`Escape` guarding, and `on_exit` cleanup.
- `scripts/package-macos.sh` — Add `NSMicrophoneUsageDescription` to generated `Info.plist`.

---

### Task 1: Output Mute, Stream Recovery & Windowed `volume_db` Ducking (`audio-engine` + `timeline-engine`)

**Files:**
- Modify: `crates/audio-engine/src/lib.rs:100-360,445-540`
- Modify: `crates/audio-engine/src/loudness.rs:256-345`
- Modify: `crates/timeline-engine/src/player.rs:245-260`

**Interfaces:**
- Consumes: `project_model::{ClipKeyframes, Keyframe, EasingKind, KeyframeTrack}`
- Produces:
  - `audio_engine::AudioEngine::set_output_muted(&self, muted: bool)`
  - `audio_engine::apply_windowed_ducking_for_clips(project: &mut Project, dialogue_clip_ids: &HashSet<ClipId>, duck_db: f32, fade_in_us: Micros, fade_out_us: Micros) -> usize`
  - `timeline_engine::TimelinePlaybackController::set_audio_muted(&self, muted: bool)`

- [ ] **Step 1: Write failing unit tests for windowed ducking and muted output clock continuity**

In `crates/audio-engine/src/loudness.rs` (`mod tests`), add:
- `windowed_ducking_opening_hook_ducks_only_voiceover_span_and_ramps_back`: 60s BGM on `A1`, 5s voiceover at `[0, 5_000_000]` on `A2`. Call `apply_windowed_ducking_for_clips(&mut p, &HashSet::from([vo_id]), -10.0, 250_000, 400_000)`. Assert return `== 1`, `A2` has `keyframes == None`, `A1.gain_db == 0.0` (unchanged), `A1.keyframes.volume_db.evaluate(0) == Some(-10.0)`, `evaluate(4_900_000) == Some(-10.0)`, `evaluate(5_200_000)` is strictly between `-10.0` and `0.0`, and `evaluate(5_400_000) == Some(0.0)` and `evaluate(30_000_000) == Some(0.0)`.
- `windowed_ducking_mid_song_and_multi_take_merge_preserves_both_windows`: 60s BGM on `A1`, take 1 `[10s, 15s]` on `A2`, take 2 `[25s, 30s]` on `A2`. Duck take 1 then take 2 sequentially. Assert `evaluate(9_500_000) == Some(0.0)`, `evaluate(12_000_000) == Some(-10.0)`, `evaluate(20_000_000) == Some(0.0)`, `evaluate(27_000_000) == Some(-10.0)`, `evaluate(31_000_000) == Some(0.0)`.

In `crates/audio-engine/src/lib.rs` (`mod tests`), add:
- `callback_state_output_muted_silences_buffer_while_advancing_clock`: create `CallbackState` with a loud sine track and `output_muted = Arc::new(AtomicBool::new(true))`, start `clock.play()`, call `state.render(&mut buf)` for 480 frames at 48 kHz. Assert every sample in `buf` is `0.0` AND `clock.position_us() == 10_000`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p audio-engine`
Expected: FAIL (missing `apply_windowed_ducking_for_clips` / `output_muted`).

- [ ] **Step 3: Implement `apply_windowed_ducking_for_clips` in `crates/audio-engine/src/loudness.rs` and re-export in `lib.rs`**

Signature:
```rust
pub fn apply_windowed_ducking_for_clips(
    project: &mut Project,
    dialogue_clip_ids: &std::collections::HashSet<ClipId>,
    duck_db: f32,
    fade_in_us: Micros,
    fade_out_us: Micros,
) -> usize
```
Implementation rules:
- Clamp `duck_db` to `[-36.0, -1.0]`, `fade_in_us >= 0`, `fade_out_us >= 0`.
- Leave `apply_dialogue_ducking` untouched.
- Collect `(start_us, end_us)` of every clip in `dialogue_clip_ids` with `duration_us > 0` on an unmuted track.
- For each other unmuted `ClipKind::Audio` clip overlapping any dialogue range:
  - Compute clip-local `[local_start, local_end]` clamped to `[0, clip.duration_us]`.
  - Read existing `volume_db` curve values at `ramp_in = (local_start - fade_in_us).max(0)`, `local_start`, `local_end`, and `ramp_out = (local_end + fade_out_us).min(clip.duration_us)` (default `0.0` when track is empty) **before** mutating the track so multi-take merges preserve prior automation.
  - Clamp any existing points strictly inside `(local_start, local_end)` to `.min(clamped_duck)`.
  - If `local_start > 0`: upsert `ramp_in` at `existing_ramp_in`, upsert `local_start` at `existing_start.min(clamped_duck)` (`EasingKind::EaseInOut`).
  - If `local_start == 0`: upsert `0` at `existing_start.min(clamped_duck)`.
  - If `local_end < clip.duration_us`: upsert `local_end` at `existing_end.min(clamped_duck)`, upsert `ramp_out` at `existing_ramp_out` (`EasingKind::EaseInOut`).
  - Else (`local_end == clip.duration_us`): upsert `local_end` at `existing_end.min(clamped_duck)`.

- [ ] **Step 4: Implement `AudioEngine::set_output_muted`, stream-error recovery, and `TimelinePlaybackController::set_audio_muted`**

- In `crates/audio-engine/src/lib.rs`:
  - Add `output_muted: Arc<AtomicBool>` to `AudioEngine` and `CallbackState`.
  - Add `pub fn set_output_muted(&self, muted: bool)`.
  - In `CallbackState::render`: when `self.output_muted.load(Ordering::Acquire)` is `true` while playing, fill `data` with `T::EQUILIBRIUM`, decay `self.meters.decay_to_silence()`, still advance `sample_48k_int` / `clock` identically, and return. Also skip scrub grain audio when `output_muted` is `true`.
  - In `build_typed_stream` / `run_audio_host`: pass `stream_broken: Arc<AtomicBool>` + `host_thread: thread::Thread` into the `cpal` error callback so any output stream error sets `stream_broken` and unparks the host thread. In `run_audio_host`, loop: if `stream_broken` fires while `!stop_flag`, drop the broken stream, sleep `150 ms`, attempt once to reopen default output via `try_start_cpal` (without touching `MasterClock`!), and if reopening fails fall back seamlessly to `run_wall_clock_fallback(&clock, &stop_flag)`.
- In `crates/timeline-engine/src/player.rs`:
  - Add `pub fn set_audio_muted(&self, muted: bool) { self.audio_engine.set_output_muted(muted); }`.

- [ ] **Step 5: Run tests to verify pass and zero warnings**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p audio-engine -p timeline-engine --lib`
Expected: PASS, 0 warnings.

- [ ] **Step 6: Commit**

```bash
git add crates/audio-engine/src/lib.rs crates/audio-engine/src/loudness.rs crates/timeline-engine/src/player.rs
git commit -m "feat(audio-engine): add output mute, stream recovery, and windowed volume_db ducking"
```

---

### Task 2: Real-Time Microphone Recorder & Streaming WAV Writer (`audio-engine::recorder`)

**Files:**
- Create: `crates/audio-engine/src/recorder.rs`
- Modify: `crates/audio-engine/src/lib.rs:1-25` (expose `pub mod recorder;` and re-export public types)

**Interfaces:**
- Consumes: `cpal`, `ringbuf::HeapRb`, `audio_engine::decode_audio_48k_stereo` (in tests)
- Produces:
  - `pub struct AudioInputDeviceInfo { pub id: String, pub name: String, pub channels: u16, pub is_default: bool }`
  - `pub enum InputChannelMode { MonoMix, LeftOnly, RightOnly }` (Derives `Debug, Clone, Copy, PartialEq, Eq, Default` with `#[default] MonoMix`)
  - `pub struct InputLevels { pub rms_db: f32, pub peak_db: f32, pub peak_linear: f32 }`
  - `pub struct RecordedAudio { pub path: PathBuf, pub duration_us: Micros, pub sample_rate: u32, pub dropped_samples: u64, pub all_silent: bool }`
  - `pub enum RecorderError { NoInputDevice, DeviceNotFound(String), StreamOpen(String), AlreadyRecording, NotRecording, Io(String) }`
  - `pub fn list_input_devices() -> Vec<AudioInputDeviceInfo>`
  - `pub fn downmix_frame(frame: &[f32], mode: InputChannelMode) -> f32`
  - `pub struct StreamingWavWriter` (`create(path: &Path, sample_rate: u32)`, `write_samples(&mut self, mono_f32: &[f32])`, `finish(self) -> io::Result<u64>`, `abort(self)`)
  - `pub struct AudioRecorder`:
    - `pub fn open(device_id: Option<&str>, channel_mode: InputChannelMode) -> Result<Self, RecorderError>`
    - `pub fn device_info(&self) -> &AudioInputDeviceInfo`
    - `pub fn sample_rate(&self) -> u32`
    - `pub fn set_channel_mode(&self, mode: InputChannelMode)`
    - `pub fn levels(&self) -> InputLevels`
    - `pub fn is_recording(&self) -> bool`
    - `pub fn recorded_duration_us(&self) -> Micros`
    - `pub fn live_peaks_snapshot(&self) -> Vec<f32>`
    - `pub fn take_stream_error(&self) -> Option<String>`
    - `pub fn start_recording(&mut self, output_path: PathBuf) -> Result<(), RecorderError>`
    - `pub fn stop_recording(&mut self) -> Result<RecordedAudio, RecorderError>`
    - `pub fn cancel_recording(&mut self)`

- [ ] **Step 1: Write failing unit tests in `crates/audio-engine/src/recorder.rs`**

Add `#[cfg(test)] mod tests`:
- `downmix_frame_handles_mono_and_multichannel_modes`: verify 1ch `[0.6]` returns `0.6` for all modes; 2ch `[0.8, 0.0]` returns `0.4` (`MonoMix`), `0.8` (`LeftOnly`), `0.0` (`RightOnly`); empty slice returns `0.0`.
- `streaming_wav_writer_roundtrip_and_clamping_across_sample_rates`: for `rate` in `[16_000u32, 44_100, 48_000]`, write a sine burst + clipped `[2.5, -2.5]` samples via `StreamingWavWriter`, call `finish()`, verify 44-byte RIFF/WAVE header (`&bytes[0..4] == b"RIFF"`, `&bytes[8..12] == b"WAVE"`, exact `data` chunk length `== written_frames * 2`), and decode back with `decode_audio_48k_stereo(&path)` asserting non-empty finite PCM with matching approximate duration.
- `streaming_wav_writer_abort_removes_partial_file`: create writer, write 100 samples, call `abort()`, assert `!path.exists()`.
- `silence_detection_flags_all_zero_vs_audible_buffers`: verify helper `is_recording_silent(max_peak_linear: f32) -> bool` returns `true` for `0.0` / `1e-6` and `false` for `0.005`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p audio-engine recorder`
Expected: FAIL (`recorder` module not found).

- [ ] **Step 3: Implement `crates/audio-engine/src/recorder.rs` and export in `crates/audio-engine/src/lib.rs`**

Key implementation details:
- `StreamingWavWriter`: creates parent directories if needed, writes 44-byte placeholder PCM 16-bit mono header, clamps each `f32` to `[-1.0, 1.0]` (`(s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16`), tracks `frames_written: u64`, on `finish()` flushes, seeks to offset 4 (writes `(36 + data_bytes) as u32`) and offset 40 (writes `data_bytes as u32`), flushes, and returns `frames_written`. `abort()` drops file handle and `let _ = std::fs::remove_file(&path)`.
- `AudioRecorder::open`: spawns a dedicated host/writer thread that owns the `!Send` `cpal::Stream` + `ringbuf::HeapCons<f32>` + optional active `StreamingWavWriter` and responds to typed `RecorderCmd` (`Start(PathBuf, SyncSender<...>)`, `Stop(SyncSender<...>)`, `Cancel(SyncSender<()>)`, `Shutdown`) via `mpsc` channel.
- RT `cpal` input callback supports `SampleFormat::F32`, `I16`, `U16` (plus `I32`/`F64` via `cpal::Sample::to_sample::<f32>()`), calls `downmix_frame`, updates atomic RMS/peak dBFS (`AtomicU32` bit-cast) + `AtomicU8` channel mode read, and when `is_recording.load(Ordering::Acquire)` pushes mono `f32` samples to `HeapProd<f32>` (incrementing `dropped_samples` on full).
- Writer loop drains `HeapCons<f32>` every `15 ms` (using `rx.recv_timeout(Duration::from_millis(15))`), writes to `StreamingWavWriter`, updates `written_frames`, `max_recorded_peak`, and appends peak per 40 ms (`(sample_rate / 25).max(1)` frames) into `Arc<Mutex<Vec<f32>>>` for timeline live waveform display.
- `Drop` for `AudioRecorder` sends `Shutdown` (canceling any active recording and removing partial temp file) and joins the host thread cleanly.

- [ ] **Step 4: Run tests to verify pass**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p audio-engine`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/audio-engine/src/recorder.rs crates/audio-engine/src/lib.rs
git commit -m "feat(audio-engine): add lock-free cpal microphone recorder and streaming WAV writer"
```

---

### Task 3: Recording Path Resolution, Atomic Insertion State, i18n & macOS Info.plist (`app-egui` + packaging)

**Files:**
- Modify: `crates/app-egui/src/state.rs` (add `RecordingTimelineOverlay`, `VoiceoverUiState`, `resolve_recording_output_path`, `insert_recorded_voiceover`, and fields on `EditorState`)
- Modify: `crates/app-egui/src/i18n.rs` (add bilingual `TextKey` variants)
- Modify: `crates/app-egui/src/ui/mod.rs` (add voiceover `UiActions` fields)
- Modify: `scripts/package-macos.sh:109-145` (add `NSMicrophoneUsageDescription`)

**Interfaces:**
- Consumes: `audio_engine::{AudioInputDeviceInfo, InputChannelMode, InputLevels, apply_windowed_ducking_for_clips}`, `mcp_server::AssetLibraryStore::effective_library_dir_readonly`
- Produces:
  - `pub struct RecordingTimelineOverlay { pub start_us: Micros, pub duration_us: Micros, pub target_track_id: Option<TrackId>, pub peaks: Vec<f32> }`
  - `pub enum VoiceoverBarPhase { Idle, Countdown { remaining_secs: u8 }, Recording { elapsed_us: Micros } }`
  - `pub struct VoiceoverUiState` (fields: `open: bool`, `phase: VoiceoverBarPhase`, `devices: Vec<AudioInputDeviceInfo>`, `selected_device_id: Option<String>`, `channel_mode: InputChannelMode`, `input_levels: InputLevels`, `countdown_enabled: bool`, `mute_timeline: bool`, `auto_duck_bgm: bool`, `error_message: Option<String>`, `silent_hint: bool`, `active_overlay: Option<RecordingTimelineOverlay>`)
  - `pub fn resolve_recording_output_path(project_path: Option<&Path>, default_library_dir: &Path, timestamp_str: &str) -> PathBuf`
  - `pub fn EditorState::insert_recorded_voiceover(&mut self, wav_path: &Path, start_us: Micros, fallback_duration_us: Micros, auto_duck_bgm: bool, all_silent: bool) -> Result<(ClipId, usize), String>`
  - `UiActions` fields: `toggle_voiceover_bar: bool`, `close_voiceover_bar: bool`, `voiceover_refresh_devices: bool`, `voiceover_select_device: Option<String>`, `voiceover_set_channel_mode: Option<InputChannelMode>`, `voiceover_start_record: bool`, `voiceover_stop_record: bool`, `voiceover_discard_record: bool`

- [ ] **Step 1: Write failing tests in `crates/app-egui/src/state.rs`**

Add unit tests:
- `resolve_recording_output_path_handles_saved_unsaved_and_collisions`:
  - Saved project `/tmp/.../my_mv.ccut.json` -> `<dir>/my_mv_recordings/voiceover_20261216_150000.wav`.
  - Unsaved (`None`) -> `<lib_dir>/Recordings/voiceover_20261216_150000.wav`.
  - If `voiceover_20261216_150000.wav` already exists on disk, returns `voiceover_20261216_150000_2.wav`; if `_2` also exists, returns `_3.wav`.
- `insert_recorded_voiceover_atomic_undo_track_conflict_and_windowed_duck`:
  - Build a `Project` with a 30s BGM wav on `A1`, create a real 3s synthetic WAV via `audio_engine::recorder::StreamingWavWriter`.
  - Call `state.insert_recorded_voiceover(&wav_path, 0, 3_000_000, true, false)`.
  - Assert `Ok((clip_id, ducked))` with `ducked == 1`, `state.selected_clips.contains(&clip_id)`, `state.playhead_us == 0` (returned to `record_start_us`), voiceover landed on `A2` (no overlap on `A1`), `A1`'s `keyframes.volume_db` ducks `[0..3s]` to `-10.0` and restores `0.0` by `3.4s`.
  - Call `state.undo()` ONCE: assert `A2` clip and recorded asset are removed AND `A1`'s `keyframes` are fully restored to `None`!
- `macos_package_script_contains_microphone_usage_description`: read `../../scripts/package-macos.sh` via `include_str!` or `CARGO_MANIFEST_DIR`, assert it contains `<key>NSMicrophoneUsageDescription</key>`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui --lib insert_recorded_voiceover`
Expected: FAIL (missing methods/types).

- [ ] **Step 3: Implement `state.rs`, `i18n.rs`, `ui/mod.rs`, and `scripts/package-macos.sh`**

- In `crates/app-egui/src/state.rs`:
  - Add `RecordingTimelineOverlay`, `VoiceoverBarPhase`, `VoiceoverUiState` (defaults: `countdown_enabled: true`, `mute_timeline: true`, `auto_duck_bgm: true`), and `pub voiceover: VoiceoverUiState` on `EditorState`.
  - Implement `resolve_recording_output_path` (pure path builder with collision disambiguation `_2`, `_3`, ...).
  - Implement `EditorState::insert_recorded_voiceover`: probes WAV via `probe_media`, runs 1 atomic `commit_edit("Record Voiceover", ...)`, picks first unlocked non-overlapping audio track or creates a new audio track, pushes `MediaAsset`, calls `insert_asset_at`, optionally calls `apply_windowed_ducking_for_clips(project, &HashSet::from([clip_id]), -10.0, 250_000, 400_000)`, loads `asset_cache.load_asset_extras`, selects `clip_id`, sets `self.playhead_us = start_us`, and sets bilingual status toast (noting duck count and/or silence hint).
- In `crates/app-egui/src/i18n.rs`: add bilingual `TextKey` variants (`RecordVoiceover`, `VoiceoverBarTitle`, `VoiceoverStart`, `VoiceoverStop`, `VoiceoverDiscard`, `VoiceoverCountdown`, `VoiceoverMuteTimeline`, `VoiceoverAutoDuck`, `VoiceoverNoMic`, `VoiceoverSilentHint`, `VoiceoverRefreshDevices`, `VoiceoverChannelMix`, `VoiceoverChannelLeft`, `VoiceoverChannelRight`) and verify `all_text_keys_have_non_empty_zh_and_en_translations`.
- In `crates/app-egui/src/ui/mod.rs`: add the voiceover `UiActions` fields.
- In `scripts/package-macos.sh`: add `<key>NSMicrophoneUsageDescription</key>` + string description inside `Info.plist`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui --lib`
Expected: PASS (all `state::tests`, `i18n::tests`, and existing tests pass), 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/app-egui/src/state.rs crates/app-egui/src/i18n.rs crates/app-egui/src/ui/mod.rs scripts/package-macos.sh
git commit -m "feat(app-egui,packaging): add voiceover recording state, atomic insertion, i18n, and macOS mic plist"
```

---

### Task 4: Floating Voiceover Bar UI, Monitor Countdown Badge & Live Crimson Timeline Clip Overlay

**Files:**
- Create: `crates/app-egui/src/ui/voiceover_bar.rs`
- Modify: `crates/app-egui/src/ui/mod.rs:1-20`
- Modify: `crates/app-egui/src/ui/monitor.rs` (draw translucent `3 / 2 / 1` countdown badge at viewport center when `VoiceoverBarPhase::Countdown`)
- Modify: `crates/app-egui/src/ui/timeline/toolbar_and_ruler.rs:12-135` (add `● 录音 / ● Rec` button and pass `&mut UiActions`)
- Modify: `crates/app-egui/src/ui/timeline/mod.rs:325-335,565-640` (pass `actions` to `render_toolbar` and paint live growing crimson recording clip + waveform peaks)
- Modify: `crates/app-egui/src/ui/media_bin.rs:640-685` (add compact `● 录音 / ● Rec` button beside `♪ 配音`)

**Interfaces:**
- Consumes: `VoiceoverUiState`, `VoiceoverBarPhase`, `RecordingTimelineOverlay`, `UiActions` from Task 3
- Produces:
  - `pub fn ui::voiceover_bar::show(ctx: &egui::Context, state: &mut EditorState, actions: &mut UiActions)`
  - `pub fn ui::voiceover_bar::format_recording_elapsed(elapsed_us: Micros) -> String` (`"MM:SS.d"`, e.g. `"00:05.4"`)

- [ ] **Step 1: Write failing headless `egui` render tests in `crates/app-egui/src/ui/voiceover_bar.rs`**

Add `#[cfg(test)] mod tests`:
- `format_recording_elapsed_formats_minutes_seconds_and_tenths`: `0 -> "00:00.0"`, `5_430_000 -> "00:05.4"`, `65_900_000 -> "01:05.9"`.
- `voiceover_bar_renders_cleanly_across_phases_and_languages`: run headless `egui::Context` frames calling `voiceover_bar::show` for both `Lang::ZhCn` and `Lang::En` across:
  1. `Idle` with 2-channel USB mic (verifying channel selector renders)
  2. `Countdown { remaining_secs: 2 }`
  3. `Recording { elapsed_us: 6_200_000 }`
  4. `Idle` with `error_message: Some(...)` and `silent_hint: true`
  Assert zero panics and valid non-empty paint output.

- [ ] **Step 2: Run test to verify it fails**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui --lib voiceover_bar`
Expected: FAIL (`voiceover_bar` module not found).

- [ ] **Step 3: Implement `voiceover_bar.rs` and wire UI entry points & overlays**

- Create `crates/app-egui/src/ui/voiceover_bar.rs`:
  - Non-modal floating `egui::Window` (`title_bar(false)`, `collapsible(false)`, `resizable(false)`, `default_pos` centered above bottom timeline, draggable), styled with Editroom `theme::BG_SURFACE`, subtle `theme::BORDER` (crimson stroke when Recording, amber stroke when Countdown).
  - Row 1: Mic `ComboBox`, `↻` refresh button, conditional `Mix / Ch1 / Ch2` buttons when selected device `channels >= 2`, 16-segment live dBFS input VU meter + dB readout, and `×` close button (disabled/hidden during Countdown & Recording).
  - Row 2: Primary Record / Countdown-Cancel / Stop pill + Discard button (when Recording), plus `3s Countdown`, `Mute Timeline`, `Auto-Duck BGM` checkboxes (disabled during Countdown & Recording).
  - Inline error / silent-mic banner when `error_message.is_some()` or `silent_hint`.
- In `crates/app-egui/src/ui/monitor.rs`: when `state.voiceover.phase` is `VoiceoverBarPhase::Countdown { remaining_secs }`, draw a crisp centered circular dark-translucent badge with large bold `remaining_secs` numeral over `fitted` viewport rect.
- In `crates/app-egui/src/ui/timeline/toolbar_and_ruler.rs` & `mod.rs`:
  - Add `actions: &mut UiActions` parameter to `render_toolbar`; add a compact `● 录音` / `● Rec` button next to `+V`/`+A` that sets `actions.toggle_voiceover_bar = true` and highlights crimson when `state.voiceover.open`.
  - In `timeline/mod.rs`, when `state.voiceover.active_overlay` is `Some(ref ov)`, render a growing crimson rounded clip rectangle spanning `[ov.start_us, ov.start_us + ov.duration_us]` on the matched audio lane (or bottom audio lane if `target_track_id` is `None`) with live waveform vertical bars from `ov.peaks` and `"● REC MM:SS.d"` badge.
- In `crates/app-egui/src/ui/media_bin.rs`: adjust the 3-button creation row (`+ Text`, `■ Solid`, `♪ Voice`) to a clean 4-button row (or 2×2 compact grid if narrow) adding `● 录音` / `● Rec` emitting `actions.toggle_voiceover_bar = true`.

- [ ] **Step 4: Run tests and check zero compiler warnings**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui --lib`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/app-egui/src/ui/voiceover_bar.rs crates/app-egui/src/ui/mod.rs crates/app-egui/src/ui/monitor.rs crates/app-egui/src/ui/timeline/toolbar_and_ruler.rs crates/app-egui/src/ui/timeline/mod.rs crates/app-egui/src/ui/media_bin.rs
git commit -m "feat(ui): add floating Voiceover Bar, countdown badge, and live timeline recording overlay"
```

---

### Task 5: `CollieCutApp` Voiceover Lifecycle, Playback Sync, Shortcut Guarding & Full Verification

**Files:**
- Modify: `crates/app-egui/src/state.rs` (add `MIN_RECORDING_DURATION_US` and `compute_recording_playhead_us`)
- Modify: `crates/app-egui/src/main.rs` (`CollieCutApp` fields, `open/close_voiceover_bar`, `poll_voiceover_session`, `begin/stop/discard_voiceover_recording`, action dispatch, `Space`/`Escape` interception during active recording, `voiceover_bar::show`, and `on_exit` cleanup)

**Interfaces:**
- Consumes: `audio_engine::recorder::{AudioRecorder, list_input_devices}`, `TimelinePlaybackController::set_audio_muted`, `EditorState::insert_recorded_voiceover`, `resolve_recording_output_path`, `ui::voiceover_bar::show`
- Produces: Complete working end-to-end GUI voiceover recording workflow + pure helper `compute_recording_playhead_us(record_start_us: Micros, elapsed_us: Micros, playback_pos_us: Micros, playback_is_playing: bool) -> Micros`

- [ ] **Step 1: Write failing unit test for empty-timeline / past-end recording playhead helper**

In `crates/app-egui/src/main.rs` (or `crates/app-egui/src/state.rs` so `--lib` tests run it directly — place `pub fn compute_recording_playhead_us(record_start_us: Micros, elapsed_us: Micros, playback_pos_us: Micros, playback_is_playing: bool) -> Micros` and `pub const MIN_RECORDING_DURATION_US: Micros = 100_000;` in `state.rs`!):
- `compute_recording_playhead_advances_past_timeline_end_and_on_empty_project`:
  - While playback is actively playing (`playback_is_playing == true`, `playback_pos_us == 4_200_000`, `record_start_us == 0`, `elapsed_us == 4_180_000`), returns `playback_pos_us.max(record_start_us)` (`4_200_000`).
  - Once playback pauses at end of timeline or on an empty project (`playback_is_playing == false`, `record_start_us == 10_000_000`, `elapsed_us == 3_500_000`), returns `13_500_000` (never clamped back to `project.duration_us()`!).

- [ ] **Step 2: Run test to verify it fails**

Run: `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p app-egui --lib compute_recording_playhead`
Expected: FAIL (missing function).

- [ ] **Step 3: Wire full `CollieCutApp` voiceover lifecycle in `crates/app-egui/src/main.rs`**

Implementation details:
- Add `voiceover_recorder: Option<AudioRecorder>`, `voiceover_phase: VoiceoverPhase`, and `voiceover_zero_signal_since: Option<Instant>` to `CollieCutApp`.
- Opening the Voiceover Bar: enumerates devices via `list_input_devices()`, sets `state.voiceover.open = true`, opens `AudioRecorder::open(selected, channel_mode)` into Monitoring mode (populating `state.voiceover.error_message` cleanly if `NoInputDevice` / `StreamOpen`).
- Refreshing / switching device or channel mode: reopens `AudioRecorder` cleanly (only allowed while `Idle`).
- Starting record: pauses current playback, records `record_start_us = state.playhead_us.max(0)`. If `countdown_enabled`, enters `VoiceoverPhase::Countdown { start_at: Instant::now(), duration: Duration::from_secs(3), record_start_us }`; otherwise immediately calls `begin_active_recording(record_start_us)`.
- `begin_active_recording(record_start_us)`:
  - Resolves `output_path` via `resolve_recording_output_path(state.project_path.as_deref(), &AssetLibraryStore::effective_library_dir_readonly(), &timestamp_string())`.
  - Picks preview `target_track_id` (first unlocked audio track with no clip overlapping `record_start_us`).
  - Calls `recorder.start_recording(output_path.clone())`.
  - If `state.voiceover.mute_timeline`, calls `self.playback.set_audio_muted(true)`.
  - If `state.active_project().duration_us() > record_start_us`, calls `self.sync_project_to_playback()`, `self.playback.seek(record_start_us)`, `self.playback.play()`, `self.state.playing = true`.
- Per-frame `poll_voiceover_session(ctx)`:
  - Updates `state.voiceover.input_levels = recorder.levels()`; tracks continuous exact-zero monitoring (`peak_linear == 0.0` for `>= 2.0s`) to set `state.voiceover.silent_hint = true` (clears immediately when any non-zero audio arrives).
  - Advances `Countdown` -> `begin_active_recording`.
  - During `Recording`: checks `recorder.take_stream_error()` (if broken mid-take, auto-calls `stop_and_commit_voiceover` to salvage audio + shows error); updates `state.playhead_us = compute_recording_playhead_us(...)` (bypassing normal `clamp(0, dur)` while recording!); updates `state.voiceover.active_overlay` with live peaks; calls `ctx.request_repaint()`.
- `stop_and_commit_voiceover()`:
  - Restores `self.playback.set_audio_muted(false)`, pauses playback, calls `recorder.stop_recording()`, clears `active_overlay`, resets phase to `Idle`.
  - If `recorded.duration_us < MIN_RECORDING_DURATION_US`: deletes file, seeks back to `record_start_us`, sets gentle bilingual status toast.
  - Otherwise calls `state.insert_recorded_voiceover(&recorded.path, record_start_us, recorded.duration_us, state.voiceover.auto_duck_bgm, recorded.all_silent)`, syncs `self.playback.seek(record_start_us)`, `self.sync_project_to_playback()`, `self.mark_preview_pending()`.
- `discard_voiceover()`:
  - Restores `self.playback.set_audio_muted(false)`, pauses playback, calls `recorder.cancel_recording()`, clears `active_overlay`, seeks back to `record_start_us`, resets phase to `Idle`.
- Shortcuts while `Countdown` or `Recording`:
  - `Space` -> stop & commit (Recording) or discard (Countdown); `Escape` -> discard; suppress other global timeline mutation shortcuts (`Delete`, `Split`, `Undo`, `Redo`, etc.) while active.
- `close_voiceover_bar()` & `on_exit()`:
  - Safely discards any active take (on `on_exit`), restores `playback.set_audio_muted(false)`, drops `self.voiceover_recorder = None` (immediately turns off OS microphone indicator!).
- Render `ui::voiceover_bar::show(ctx, &mut self.state, &mut actions)` in `update()`.

- [ ] **Step 4: Run full verification suite & LGPL check**

Run:
1. `cd /Users/weiwu/workdir/Editroom/CollieCut && ./scripts/verify-lgpl.sh --source-only`
   Expected: `[OK] LGPL source check passed ... 0 GPL violations`.
2. `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo check --workspace`
   Expected: 0 warnings, 0 errors.
3. `cd /Users/weiwu/workdir/Editroom/CollieCut && FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig cargo test -p audio-engine -p timeline-engine -p app-egui`
   Expected: All tests pass, 0 failed.

- [ ] **Step 5: Commit**

```bash
git add crates/app-egui/src/state.rs crates/app-egui/src/main.rs
git commit -m "feat(app-egui): wire Voiceover Bar lifecycle, playback sync, and shortcut guarding"
```
