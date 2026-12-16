# CollieCut Timeline Voiceover Recording Design

Date: 2026-12-16
Status: Ready for user approval (builder check completed)
Target Crates: `audio-engine`, `timeline-engine`, `app-egui`, `scripts/package-macos.sh`

---

## 1. Intent & Why

Creators editing short-form and mid-form videos in CollieCut frequently need to layer real human voice onto an existing timeline—such as a 5–8 second authentic spoken/hummed opening hook over an MV intro, full-length narration/commentary, Vlog voiceover pickups, or reaction audio. Today CollieCut supports AI text-to-speech (`tts_modal.rs`) and importing pre-recorded audio files, but has no built-in microphone recording workflow.

Recording outside the editor breaks audio-visual timing (forcing creators to guess duration, export/import files manually, align on the timeline, and duck BGM by hand). Bringing native, cross-platform **Timeline Voiceover Recording** directly into CollieCut solves both the immediate opening-hook/humming workflow and general creator voiceover needs while plugging directly into CollieCut's existing strengths (windowed `volume_db` BGM automation, waveform visualization, Whisper transcription/captions, and single-step Undo).

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **One-click, non-blocking Timeline Voiceover Bar**: Open from the timeline toolbar (and Media Bin bottom dock) without obscuring the preview monitor or timeline lanes; user can scrub/reposition the playhead while the bar is open.
- **Cross-platform native microphone capture**: macOS (CoreAudio), Windows (WASAPI), Linux (ALSA/PipeWire) via the already-bundled `cpal 0.15` crate—zero new audio dependencies and 100% strict-LGPL compliant.
- **Pre-roll mic check & confidence**: Select input device (and channel mode for multi-channel USB interfaces), inspect live dBFS input meter before recording, optional visual 3-2-1 countdown before playback & capture begin at `record_start_us`.
- **Feedback/bleed protection with optional accompaniment**: Toggle **"Mute timeline while recording"** (default ON to prevent speaker bleed; turn OFF with headphones to speak/hum in sync with BGM).
- **Live visual timeline feedback**: Render a growing crimson recording clip block with live waveform peaks directly on the target audio lane as the user records.
- **Instant non-destructive insertion & windowed BGM auto-duck**: On stop, finalize a standard 16-bit PCM WAV file on disk, insert into the project at `record_start_us` as **one atomic Undo step**, auto-select the new clip, seek playhead back to `record_start_us` for immediate `Space` audition, and optionally duck overlapping BGM **only during the voiceover window** using smooth `volume_db` keyframe ramps (rather than lowering the entire song).
- **Works on both populated and empty timelines**: Recording succeeds cleanly even if the project has 0s duration or if the user records past the current timeline end.
- **Bluetooth HFP / device reconfiguration resilience**: `AudioEngine` recovers cleanly if opening a Bluetooth microphone disrupts the output stream, so `MasterClock` and video playback never freeze.
- **macOS packaging & permission safety**: Add `NSMicrophoneUsageDescription` to `scripts/package-macos.sh`'s `Info.plist` so packaged `.dmg` builds prompt properly instead of crashing via macOS TCC, plus detect silent/denied mic states with actionable OS privacy guidance.

### Non-Goals (Phase 1)
- No real-time microphone input monitoring / software foldback (prone to acoustic feedback howling and cross-platform latency issues).
- No real-time input DSP/VST effect chains (noise gate, live EQ/compression/reverb). Post-record edits reuse CollieCut's existing clip gain, fades, loudness normalization, and Whisper transcription.
- No DAW-style per-track `Arm (R)` buttons, multi-track simultaneous recording, take lanes, or In/Out auto-punch looping.
- No automatic hardware round-trip latency calibration or manual latency offset (ms) in Phase 1: sample 0 aligns directly to `record_start_us` (predictable and simple; creator can drag/nudge the inserted clip on the timeline if needed; manual ms offset is a clean Phase 2 addition if overdubbers request it). *(Builder-check call)*
- No timeline pre-roll playback or audible metronome clicks during the 3-2-1 countdown: countdown is visual-only with playhead held at `record_start_us` (works identically at `00:00` and mid-timeline with zero risk of click bleed into the mic). *(Builder-check call)*
- No MCP tool or CLI recording subcommand in Phase 1 (recorded clips immediately become standard project assets accessible to MCP/CLI).

### Anti-Goals (Failure Modes to Explicitly Avoid)
- **Blocking the preview monitor**: A centered modal that hides the video frame while recording defeats the purpose of timeline voiceover.
- **RT audio callback allocations/locks/disk I/O**: The `cpal` input callback must remain strictly lock-free and allocation-free (pushing samples into `ringbuf::HeapRb<f32>` + updating atomics only).
- **Destroying an entire BGM song with flat ducking**: Existing `apply_dialogue_ducking` sets flat `clip.gain_db` across the whole clip (and assumes `A1` is dialogue when nothing is captioned). Recording a 5–8s opening hook on `A2` over a 3-minute song on `A1` must NEVER lower the whole song or invert-duck the voiceover.
- **Polluting Undo history with temporary mute state**: Muting timeline audio during recording must use a transient playback mute flag (`AudioEngine::set_output_muted`), never mutating `Track::muted` on the `Project`.
- **Silent macOS TCC crash**: Shipping mic capture without `NSMicrophoneUsageDescription` in `Info.plist`.
- **Stateless per-sample silence switching**: Never switch channel gain per sample based on instantaneous zero-crossings (causes +6 dB distortion clicks on real stereo mics).

## 3. Constraints

- **Workspace & Licensing**: Strict MIT + LGPL-2.1+ compliance (`./scripts/verify-lgpl.sh --source-only` must pass). Reuse existing workspace dependencies (`cpal 0.15`, `ringbuf 0.4`, `egui 0.31`, `project-model`, `media-engine`); no new crates required.
- **Cross-Platform Audio Devices**: Microphones vary widely in native sample rate (16 kHz Bluetooth HFP, 44.1 kHz, 48 kHz, 96 kHz), sample format (`f32`, `i16`, `u16`), and channel count (mono, stereo, or 2-channel USB audio interfaces where a single XLR mic is on Ch 1 and Ch 2 carries low preamp noise floor).
- **Bilingual UI**: All new UI strings, tooltips, and status/error messages must have both `Lang::ZhCn` and `Lang::En` entries in `crates/app-egui/src/i18n.rs`.
- **Offline Build & Testability**: Core WAV encoding, channel downmix, input metering, windowed `volume_db` keyframe ducking, output-mute clock continuity, recording path resolution, and UI state rendering must be thoroughly unit-tested without requiring physical microphone hardware in CI.

## 4. Approaches Considered

1. **Approach A — Non-Modal Floating Timeline Voiceover Bar (Selected by user)**
   - Compact floating bar triggered from the timeline toolbar (and Media Bin bottom dock), anchored cleanly above the timeline without blocking preview or scrubbing.
   - Supports device picker, multi-channel routing selector (for `>= 2ch` interfaces), live input VU meter, 3-2-1 visual countdown, mute-timeline toggle, windowed auto-duck BGM toggle, live growing crimson clip on the timeline, and 1-step atomic Undo insertion.
   - *Trade-off*: Skips DAW track-arming and multi-take lanes in favor of instant 1-click creator ergonomics.
2. **Approach B — Centered Standalone Recorder Modal (Rejected)**
   - Modal window alongside/merged with `tts_modal.rs`.
   - *Why rejected*: Covers the monitor viewport and timeline, preventing creators from watching the picture or syncing to BGM while recording.
3. **Approach C — Full DAW Track-Arming (`R`) + Auto-Punch + Take Lanes (Rejected)**
   - Adds per-track `Arm` buttons, input routing, and take stacks.
   - *Why rejected*: Over-engineers CollieCut's lightweight editor UX, clutters track headers, and turns a 1-click task into a 3-step setup.

## 5. Architecture & Detailed Design

### 5.1 `audio-engine`: Real-Time Input Capture, Output Resilience & Windowed Ducking

#### A. New Module `crates/audio-engine/src/recorder.rs`
- **Device Discovery & Channel Mode**:
  - `pub struct AudioInputDeviceInfo { pub id: String, pub name: String, pub channels: u16, pub is_default: bool }`
  - `pub fn list_input_devices() -> Vec<AudioInputDeviceInfo>` using `cpal::default_host().input_devices()`. The default device is listed first with `is_default = true`; `id` uses a stable disambiguated key (device name + ordinal suffix when duplicate names exist).
  - `pub enum InputChannelMode { MonoMix, LeftOnly, RightOnly }` (default `MonoMix`):
    - Pure, click-free `downmix_frame(frame: &[f32], mode: InputChannelMode) -> f32`:
      - 1 channel: returns `frame[0]` regardless of mode.
      - `>= 2` channels: `MonoMix` returns mean of channels (click-free for built-in dual mics and stereo mics); `LeftOnly` returns `frame[0]` (full 0 dB gain for 2-in USB interfaces with an XLR mic on Ch 1); `RightOnly` returns `frame[1]` (for mic on Ch 2). *(Builder-check call: replaces fragile per-sample silence detection with deterministic, artifact-free routing.)*
- **Transient Capture & Monitor Engine (`pub struct AudioRecorder`)**:
  - Owns a dedicated host/writer worker thread (mirroring `AudioEngine`'s `cpal` host thread since `cpal::Stream` is `!Send` on Windows WASAPI / macOS).
  - **States**:
    1. **Monitoring (Armed, not recording)**: Opens the selected `cpal` input stream immediately when the Voiceover Bar opens (or when device/channel mode changes). The RT callback converts incoming `f32`/`i16`/`u16` frames via `downmix_frame`, computes instantaneous RMS & peak dBFS stored in lock-free atomics (`AtomicU32` via `f32::to_bits`), and drops samples without writing to disk.
    2. **Recording**: UI calls `start_recording(output_path: PathBuf) -> Result<(), RecorderError>`. The writer thread opens `BufWriter<File>`, writes a 44-byte placeholder RIFF/WAVE header (`PCM 16-bit`, `1 channel` mono, native device sample rate `sample_rate_hz`), resets sample/peak counters, and flips `is_recording: AtomicBool` to `true`.
       - **RT Callback** (strictly lock-free, zero allocation): Converts frames to mono `f32`, updates live input meter atomics, and when `is_recording` is true pushes mono `f32` samples into a bounded `ringbuf::HeapRb<f32>` (sized for ~4 seconds at device sample rate). On overflow, increments `dropped_samples: AtomicU64`.
       - **Writer Thread**: Drains the ring buffer every ~15 ms, converts clamped `[-1.0, 1.0]` `f32` to little-endian `i16` PCM, writes incrementally to `BufWriter<File>`, updates `written_frames: AtomicU64` and `max_recorded_peak: AtomicU32`, and appends live peak envelopes (~25 peaks/sec, 1 peak per 40 ms) to a `Mutex<Vec<f32>>` snapshot for timeline rendering.
    3. **Stop / Finalize (`stop_recording() -> Result<RecordedAudio, RecorderError>`)**:
       - Sets `is_recording = false`, signals the writer thread to drain remaining ringbuf samples, flushes `BufWriter`, seeks to byte 0, patches the exact RIFF chunk size & `data` chunk size in the 44-byte WAV header, and closes the file.
       - Returns `RecordedAudio { path: PathBuf, duration_us: Micros, sample_rate: u32, dropped_samples: u64, all_silent: bool }`.
       - Input stream remains open in Monitoring mode so the user can immediately check levels or record another take.
    4. **Cancel / Discard (`cancel_recording()`)**:
       - Sets `is_recording = false`, drains/closes the file handle on the writer thread, and removes the partial WAV file from disk.
- **macOS Permission & Cross-Platform Error Handling** *(Builder-check call)*:
  - Because macOS CoreAudio (`cpal 0.15`) opens input streams silently with all-zero buffers when TCC microphone permission is denied rather than returning an OS error:
    - Keep `audio-engine` pure-`cpal` (zero `unsafe` Obj-C FFI / no extra system framework linkage to audit in `package-macos.sh`), **and** detect two distinct cases cleanly:
      1. **Hard device/open/permission errors** (Windows WASAPI access denied, no input device, stream disconnect): captured via `RecorderError` / stream error callback, surfaced in the bar's error banner, disabling Record until resolved/refreshed. Mid-recording disconnects finalize whatever valid audio was captured rather than panicking.
      2. **Silent input detection (primarily macOS TCC Denied or hardware-muted mic)**: While monitoring or on stop, if the stream stays at exact digital zero (`peak == 0.0` for > 2s of monitoring or `all_silent == true` on stop), display a clear non-blocking amber hint in the Voiceover Bar (*"未检测到麦克风信号：请检查系统麦克风权限（系统设置 → 隐私与安全性 → 麦克风）或切换输入设备"* / *"No mic signal detected: check OS Microphone permission or switch input device"*). Combined with `NSMicrophoneUsageDescription` in `Info.plist`, first-time macOS launches trigger the native OS permission prompt automatically when the Voiceover Bar opens.

#### B. Output Mute & Bluetooth HFP Output-Stream Recovery (`audio-engine` & `timeline-engine`)
- Add `output_muted: Arc<AtomicBool>` to `AudioEngine` (`crates/audio-engine/src/lib.rs`) with `pub fn set_output_muted(&self, muted: bool)`.
  - Inside `CallbackState::render`: when `output_muted` is `true`, still advance `MasterClock` normally (keeping 60fps video playback locked), write silence (`T::EQUILIBRIUM`) to the output buffer, and decay output meters to `-60 dB`.
- **Output-stream recovery** *(Builder-check call)*: Refactor `AudioEngine::run_audio_host` so that if the `cpal` output stream's error callback fires (e.g., when opening a Bluetooth headset mic switches the headset from A2DP to HFP/SCO), it sets an atomic `stream_broken` flag and unparks the host thread. The host thread drops the broken stream, attempts once (after a short 150 ms settle pause) to reopen the default output device at its new sample rate without resetting `MasterClock`, and if reopening fails seamlessly transitions to the existing monotonic wall-clock fallback loop so timeline playback and recording never freeze.
- Expose `pub fn set_audio_muted(&self, muted: bool)` on `TimelinePlaybackController` (`crates/timeline-engine/src/player.rs`) forwarding directly to `self.audio_engine.set_output_muted(muted)`.

#### C. Windowed `volume_db` Keyframe Ducking (`audio-engine::loudness`) *(Builder-check call)*
- Leave existing `apply_dialogue_ducking(project, duck_db)` **completely untouched** so all existing tests (`loudness.rs`, `pro_audio_tests.rs`) and callers keep their exact flat-gain behavior.
- Add a new public function specifically for windowed voiceover ducking:
  ```rust
  pub fn apply_windowed_ducking_for_clips(
      project: &mut Project,
      dialogue_clip_ids: &HashSet<ClipId>,
      duck_db: f32,
      fade_in_us: Micros,
      fade_out_us: Micros,
  ) -> usize
  ```
  - **Semantics**:
    - Default voiceover parameters: `duck_db = -10.0` (relative attenuation in dB applied via `clip.keyframes.volume_db`, which `build_audio_tracks_from_project` already evaluates additively on top of `clip.gain_db` in both live preview and final MP4 / Smart Export), `fade_in_us = 250_000` (250 ms), `fade_out_us = 400_000` (400 ms).
    - Targets every unmuted `ClipKind::Audio` clip whose `id` is NOT in `dialogue_clip_ids` and whose timeline span `[b_start, b_end]` overlaps any dialogue clip `[v_start, v_end]`.
    - Computes clip-local window `[local_start, local_end]` clamped to `[0, b_dur]`:
      - Evaluates the BGM clip's existing `volume_db` curve at boundary timestamps (defaulting to `0.0 dB` if no keyframes exist yet) so multiple voiceover takes on the same BGM clip merge cleanly without clobbering earlier takes!
      - If `local_start > 0`: places/preserves boundary point at `ramp_in = (local_start - fade_in_us).max(0)` at its existing dB value (or `0.0`), and ducks to `min(existing_at_start, duck_db)` at `local_start` (`EasingKind::EaseInOut`).
      - If `local_start == 0` (e.g. `00:00` opening hook): starts immediately at `min(existing_at_0, duck_db)` at `t = 0` so the opening vocal isn't stepped on by 250 ms of loud BGM.
      - Any pre-existing keyframes strictly inside `(local_start, local_end)` are clamped to `<= duck_db`.
      - If `local_end < b_dur`: holds `min(existing_at_end, duck_db)` at `local_end` and ramps smoothly back to `existing_at_ramp_out` (or `0.0`) at `ramp_out = (local_end + fade_out_us).min(b_dur)` (`EasingKind::EaseInOut`).
      - Returns the number of BGM clips ducked.

---

### 5.2 Recording File Storage & Naming

Resolved deterministically by a pure helper `resolve_recording_output_path(project_path: Option<&Path>, default_library_dir: &Path, timestamp_str: &str) -> PathBuf`:
1. **Saved project (`project_path = Some(p)`)**: `<project_parent>/<project_stem>_recordings/voiceover_YYYYMMDD_HHMMSS.wav` (created automatically if missing; keeps project media portable alongside `.ccut.json`, mirroring `review_pins/` and `cards/`).
2. **Unsaved project (`project_path = None`)**: `<effective_default_library_dir>/Recordings/voiceover_YYYYMMDD_HHMMSS.wav` (reusing `AssetLibraryStore::effective_library_dir_readonly()`).
3. **Collision disambiguation**: If the candidate path already exists, append `_2`, `_3`, ... so repeated takes never overwrite each other.

---

### 5.3 `app-egui`: Non-Modal Floating Voiceover Bar & Timeline Integration

#### A. Entry Points & Keyboard Guarding
- **Timeline Toolbar** (`crates/app-egui/src/ui/timeline/toolbar_and_ruler.rs`): Add a compact `● 录音` / `● Rec` toggle button in the right-side track group (adjacent to `+V` / `+A`). Lights up vermilion/red when the Voiceover Bar is open or recording is active.
- **Media Bin Bottom Dock** (`crates/app-egui/src/ui/media_bin.rs`): Keep existing `♪ 配音` (TTS) and add a compact `● 录音` button beside it opening the same Voiceover Bar via `UiActions::toggle_voiceover_bar = true`.
- **Keyboard Behavior**:
  - While **Idle** with the Voiceover Bar open: full timeline scrubbing, playhead movement, and shortcuts remain available.
  - While **Countdown** or **Recording**:
    - `Space`: Stops & commits recording (if Recording) or cancels countdown (if Countdown).
    - `Escape`: Discards the active take cleanly and returns playhead to `record_start_us`.
    - Destructive project edits (delete, split, drag-move, undo/redo) are disabled during active recording so timeline state stays consistent.

#### B. Floating Voiceover Bar UI (`crates/app-egui/src/ui/voiceover_bar.rs`)
- Implemented as a sleek, non-modal floating `egui::Window` (no OS titlebar clutter, compact ~500×86px two-row dark Editroom surface using `theme::BG_SURFACE` + `theme::BORDER`, red accent border while recording), initially anchored at bottom-center above the timeline (`Align2::CENTER_BOTTOM` with upward offset) and draggable by the user.
- **Row 1 (Input Setup & Live Meter)**:
  - Mic device `ComboBox` + tiny `↻` refresh button (disabled while counting down or recording).
  - Conditional channel mode compact toggle (`Mix / Ch1 / Ch2`) shown **only** when the selected device reports `channels >= 2` (disabled while recording).
  - Real-time segmented input VU meter (green `-48..-16 dBFS`, amber `-16..-6 dBFS`, red `> -6 dBFS`, live numeric dB readout).
  - Close `×` button (enabled only when Idle; hidden/disabled during Countdown or Recording so users use explicit **Stop** or **Discard**).
- **Row 2 (Transport & Smart Options)**:
  - Primary button:
    - Idle: Red pill **`● 开始录音` / `● Record`**
    - Countdown: Amber pill **`3...` / `2...` / `1...` (取消)**
    - Recording: Pulsing red pill **`■ 停止 (00:05.4)` / `■ Stop (00:05.4)`** + **`丢弃` / `Discard`** button beside it.
  - Three compact toggles (disabled during Countdown/Recording):
    - **`3秒倒计时` / `3s Countdown`** (default: `true`)
    - **`录音时静音原声` / `Mute Timeline`** (default: `true`)
    - **`自动压低 BGM` / `Auto-Duck BGM`** (default: `true`)
- **Inline Status/Hint Banner**: Shown conditionally when no mic is found, open/stream error occurs, or digital silence persists (with platform-specific OS microphone privacy hint).

#### C. Recording Lifecycle & Timeline Synchronization (`CollieCutApp` / `main.rs`)
State machine owned by `CollieCutApp`:
```rust
enum VoiceoverPhase {
    Idle,
    Countdown {
        start_at: Instant,
        duration: Duration, // 3 seconds
        record_start_us: Micros,
    },
    Recording {
        record_start_us: Micros,
        target_track_id: Option<TrackId>,
        muted_timeline: bool,
        output_path: PathBuf,
    },
}
```
1. **Bar Opened**: Enumerate input devices, start `AudioRecorder` in Monitoring mode on the selected/default device so the input meter responds immediately.
2. **Record Clicked**:
   - Pause playback if currently playing; capture `record_start_us = state.playhead_us.max(0)`.
   - If `countdown_enabled`: enter `VoiceoverPhase::Countdown` (3.0s, visual-only, playhead held at `record_start_us`). Render a crisp translucent `3 / 2 / 1` badge at the center of the Monitor viewport (`monitor.rs`) as well as on the Voiceover Bar.
   - When countdown reaches 0 (or immediately if disabled):
     - Compute `output_path` via `resolve_recording_output_path`.
     - Choose preview target lane: first unlocked audio track with no clip overlapping `record_start_us` (or `None` to draw a virtual new-track preview lane indicator).
     - Call `recorder.start_recording(output_path.clone())`.
     - If `mute_timeline`: call `playback.set_audio_muted(true)`.
     - If `project.duration_us() > record_start_us`: seek `playback` to `record_start_us`, call `playback.play()`, `state.playing = true`.
     - Enter `VoiceoverPhase::Recording`.
3. **Every Frame While Recording**:
   - Poll `recorder.take_error()` — if a mid-recording device disconnect occurred, trigger stop-and-commit (salvaging valid audio) and display the error banner.
   - Compute `elapsed_us = recorder.recorded_duration_us()`.
   - Sync playhead: if `playback.is_playing()`, follow `playback.position_us()`; once playback reaches `project.duration_us()` (or on an empty timeline), keep advancing `state.playhead_us = record_start_us + elapsed_us` seamlessly so recording never halts at timeline end.
   - Update transient `state.active_recording_overlay: Option<RecordingTimelineOverlay>` (`{ start_us, duration_us, target_track_id, peaks }`) and call `ctx.request_repaint()`.
4. **Live Growing Crimson Clip on Timeline (`crates/app-egui/src/ui/timeline/lanes_and_clips.rs`)**:
   - Draws a crimson-tinted rounded clip spanning `[ov.start_us, ov.start_us + ov.duration_us]` on `ov.target_track_id` (or on the bottom audio lane when a new track will be created on commit) with a glowing red border, live waveform bars from `ov.peaks`, and `"● REC 00:05.4"` label.
5. **Stop & Commit**:
   - Restore `playback.set_audio_muted(false)` and pause playback (`self.pause_playback()`).
   - Call `recorder.stop_recording()` -> `RecordedAudio`.
   - Clear `state.active_recording_overlay`.
   - Guard accidental taps (`duration_us < 100_000`, i.e., `< 0.1s`): remove file and show a gentle status toast instead of inserting a tiny sliver.
   - Call `state.insert_recorded_voiceover(&recorded.path, record_start_us, recorded.duration_us, auto_duck_bgm)`:
     - Probes finalized WAV with `probe_media`.
     - Single atomic `commit_edit("Record Voiceover", |project| { ... })`:
       - Picks first unlocked audio track with no overlap across `[record_start_us, record_start_us + duration_us]`, or calls `project.add_track(TrackKind::Audio)`.
       - Adds `MediaAsset` to `project.assets` (immediately visible in Project Media Bin).
       - Inserts clip at `record_start_us` via `project.insert_asset_at`.
       - If `auto_duck_bgm`: calls `audio_engine::apply_windowed_ducking_for_clips(project, &HashSet::from([clip_id]), -10.0, 250_000, 400_000)`.
     - Loads waveform & PCM into `state.asset_cache` (`load_asset_extras`), selects the new clip, and **seeks playhead back to `record_start_us`** *(Builder-check call: lets the creator immediately press `Space` to audition the take they just recorded, or `Cmd+Z` to re-take from the exact same timestamp)*.
     - Shows status toast (e.g., `"已录制人声并插入时间线 (6.2s)，已自动压低 1 段背景音乐"`), plus silence warning if `recorded.all_silent`.
6. **Discard / Cancel**:
   - Restore `playback.set_audio_muted(false)`, pause playback, call `recorder.cancel_recording()` (deletes temp WAV), clear overlay, and seek playhead back to `record_start_us`.
7. **Bar Closed or App Exit (`on_exit`)**:
   - Cleanly cancel/finalize any active recording, restore `playback.set_audio_muted(false)`, and drop `AudioRecorder` so the OS microphone indicator dot (macOS orange dot / Windows tray icon) turns off immediately when the bar closes.

---

### 5.4 macOS Packaging (`scripts/package-macos.sh`)
- Add `NSMicrophoneUsageDescription` key to the generated `Info.plist`:
  ```xml
  <key>NSMicrophoneUsageDescription</key>
  <string>CollieCut needs microphone access to record voiceovers onto your video timeline.</string>
  ```

---

## 6. Testing & Verification Strategy

1. **`audio-engine` unit tests (no mic hardware required)**:
   - `wav_writer` roundtrip: write synthetic 16 kHz, 44.1 kHz, and 48 kHz mono `f32` buffers through the WAV writer, verify exact 44-byte RIFF/WAVE header, sample count, clipping clamp, and decode back cleanly via `decode_audio_48k_stereo`.
   - `downmix_frame`: test 1ch passthrough and `>= 2ch` `MonoMix`, `LeftOnly`, `RightOnly`.
   - `apply_windowed_ducking_for_clips`:
     - Recording a 5s hook at `00:00` on `A2` over a 60s BGM clip on `A1` ducks `A1` to `-10 dB` over `[0s, 5s]`, ramps smoothly back to `0 dB` by `5.4s`, leaves `[5.4s, 60s]` at `0 dB`, and never ducks `A2`.
     - Recording a mid-song take `[10s, 15s]` ramps down over `[9.75s, 10s]`, holds `-10 dB` over `[10s, 15s]`, and ramps back to `0 dB` over `[15s, 15.4s]`.
     - Two separate takes on the same BGM clip merge cleanly without clobbering the first take's duck window.
     - Existing `apply_dialogue_ducking` unit tests remain untouched and green.
   - `AudioEngine::set_output_muted`: verify muted playback keeps advancing `MasterClock` while rendering silence.
2. **`app-egui` unit tests**:
   - `resolve_recording_output_path`: saved project dir, unsaved fallback to default library dir, collision disambiguation (`_2`, `_3`).
   - `EditorState::insert_recorded_voiceover`: atomic 1-step Undo removes both asset & clip and restores BGM `volume_db` keyframes; conflict on `A1` creates/uses `A2`; windowed auto-duck ducks overlapping `A1` BGM only during the voiceover span without ducking the new voiceover clip.
   - `voiceover_bar::show`: headless `egui::Context` render test in both `Lang::ZhCn` and `Lang::En` across Idle / Countdown / Recording / Error / Silent-Hint states.
   - `i18n`: all new `TextKey` variants covered by `all_text_keys_have_non_empty_zh_and_en_translations`.
3. **LGPL & CI checks**:
   - `./scripts/verify-lgpl.sh --source-only` passes with 0 violations.
   - `cargo test -p audio-engine -p timeline-engine -p app-egui` passes with 0 compiler warnings.

## 7. What's Left to the Builder

- Exact pixel sizing, icon glyphs, and color polish of the Voiceover Bar, Monitor countdown badge, and live crimson timeline clip overlay (consistent with `theme.rs` Editroom palette).
- Exact ring buffer capacity tuning (target ~4s at device sample rate) and writer thread poll cadence (~10–20 ms).
- Exact helper decomposition inside `crates/audio-engine/src/recorder.rs` and `crates/app-egui/src/ui/voiceover_bar.rs`.
