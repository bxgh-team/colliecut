# CollieCut Phase 0 Media Foundation Spike Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build and verify the standalone Phase 0 media-foundation spike (`CollieCut` workspace) proving smooth 4K H.264 and 4K H.265 (8-bit NV12 & 10-bit P010 VFR) single/dual-track playback, millisecond-responsive scrubbing, < 40 ms A/V sync, SDR Rec.709 tone-mapped `wgpu` rendering with 8 Editroom film LUTs, and LGPL-compliant MP4/WAV export on Windows Intel iGPUs (plus macOS and Linux).

**Architecture:** A modular Rust Cargo workspace created in its own repository (`../CollieCut`, keeping `/Users/weiwu/workdir/Editroom` read-only). `media-engine` wraps FFmpeg 7/8 (`ffmpeg-next` + `ffmpeg-next::ffi` for hwaccel) with an OS-specific hardware-first decoder (`qsv` / `d3d11va` on Windows, `videotoolbox` on macOS, `vaapi`/`cuda` on Linux) and FFmpeg SIMD software fallback, feeding `NV12`/`P010` planes into `gpu-compositor` (`wgpu` WGSL YUV→Rec.709 tone-mapping + 3D LUT + cross-dissolve) driven by `audio-engine`'s `cpal` master clock and hosted in a minimal `egui` benchmark/verification harness (`spike-app`). Phases 1–3 will each have their own plans once Phase 0 passes the Windows Intel iGPU hard gate.

**Tech Stack:** Rust (Edition 2024, `rustc 1.95+`), FFmpeg 7/8 LGPL shared libraries (`ffmpeg-next = "8"` / FFI), `wgpu`, `eframe`/`egui`, `cpal`, `ringbuf`, `serde`/`serde_json`.

**Spec:** `docs/superpowers/specs/2026-11-27-rust-cross-platform-editroom-design.md`

## Global Constraints

- Primary target: **Windows 10/11 x64** (Intel integrated GPUs first-class, plus NVIDIA/AMD); secondary: macOS (Apple Silicon) and Linux x64.
- **Strict MIT + LGPL-2.1+ FFmpeg**: FFmpeg must be dynamically linked (`.dll`/`.dylib`/`.so`) with `--enable-gpl` and `--enable-nonfree` disabled. Never invoke `libx264` or `libx265`; H.264 software fallback uses `libopenh264`, and HEVC export is **hardware-only** (typed warning + H.264 fallback when unavailable).
- **Windows Intel iGPU Phase 0 Hard Gate**: Smooth 4K30/60 4:2:0 (8-bit & 10-bit) single-track and dual-track cross-dissolve playback/scrubbing without Microsoft Store HEVC Video Extensions; dynamic preview downscaling (half-res / 1080p) allowed during playback and scrubbing, full 4K on pause and export; A/V sync drift **< 40 ms**.
- **Color space**: V1 standardizes on **SDR Rec.709** working & export space; 10-bit `P010` BT.2020 HLG/PQ inputs are tone-mapped to Rec.709 in the WGSL ingest shader; preview and export share the same `gpu-compositor` shader pipeline.
- **Time precision**: Internal timestamps are **64-bit signed integer microseconds (`i64`)**; no `f64` drift in timeline math.
- **Repo boundary**: Create the Rust workspace in a separate git repo (e.g. `../CollieCut`); never modify Swift source files in `/Users/weiwu/workdir/Editroom`.

## Review Focus

1. **Corrupted packets & non-monotonic VFR PTS** — phone footage frequently drops frames or emits out-of-order/duplicate PTS; `VideoDecoder` must skip bad packets and clamp/resolve timestamps without panicking or hanging EOF. (Pinned in Task 2)
2. **Hardware decoder unavailable or unsupported stream profile** — e.g. older Intel iGPU rejecting 10-bit/4:2:2 or CI runner without GPU; `VideoDecoder` must log and seamlessly fall back to FFmpeg SIMD software decoding (`hevc` / `h264`) and still return valid `NV12`/`P010` frames. (Pinned in Task 2)
3. **Rapid scrub oscillation across 4K GOP boundaries** — dragging back and forth 30 times/sec must supersede stale seek requests, bound decoded-frame cache memory, and never deadlock decoder worker threads. (Pinned in Task 3)
4. **10-bit `P010` BT.2020 HLG/PQ tone-mapping & preview/export pixel parity** — HDR inputs must not produce NaN, inverted chroma, or blown-out whites, and offscreen export frames must match surface-equivalent RGBA output at identical resolution. (Pinned in Task 4)
5. **Silent/video-only clips, mixed audio sample rates (44.1 kHz + 48 kHz), or headless audio device absence** — `AudioEngine` must resample cleanly to 48 kHz stereo and fall back to a monotonic wall-clock `MasterClock` when no audio device or audio stream exists, keeping video playback running. (Pinned in Task 5)

---

## File Structure

All paths below are relative to the new Rust workspace root (`CollieCut/`):

- `Cargo.toml` — Workspace manifest pinning shared dependencies (`wgpu`, `eframe`, `egui`, `cpal`, `ringbuf`, `ffmpeg-next`, `serde`, `serde_json`, `tracing`, `thiserror`).
- `scripts/gen-test-fixtures.sh` & `scripts/gen-test-fixtures.ps1` — Generates deterministic synthetic 4K H.264, 4K H.265 8-bit, 4K H.265 10-bit HLG (`P010`), VFR clip, and 1 Hz audio-click sync clip via `ffmpeg`.
- `scripts/setup-windows-ffmpeg-lgpl.ps1` — Downloads and unpacks BtbN LGPL-shared Windows x64 FFmpeg (`bin/`, `include/`, `lib/`) and verifies `libx264`/`libx265` are absent.
- `crates/project-model/src/lib.rs` & `crates/project-model/src/time.rs` — `Micros` (`i64`), `FrameRate`, `TimeRange`, PTS/timebase conversion, and frame-snapping math.
- `crates/media-engine/src/lib.rs` — Public re-exports and `MediaError`.
- `crates/media-engine/src/probe.rs` — `MediaProbe` stream/codec/color-transfer/FPS/duration inspection.
- `crates/media-engine/src/decoder.rs` — `DecodeBackend`, `ColorSpace`, `PixelLayout`, `DecodedFrame`, `VideoDecoder` (HW priority `qsv`/`d3d11va`/`videotoolbox`/`vaapi` + SIMD SW fallback + exact GOP seek).
- `crates/media-engine/src/scrub_cache.rs` — Async low-res scrub-strip thumbnail cache (`ScrubCache`).
- `crates/media-engine/src/scheduler.rs` — `PreviewScale`, `FrameScheduler` (LRU decoded cache, superseding seek queue, dual-track prefetch).
- `crates/media-engine/src/exporter.rs` — `ExportCodec`, `ExportQuality`, `ExportConfig`, `ExportError`, `Exporter` (LGPL HW-first + `libopenh264` SW fallback; HEVC HW-only; WAV PCM).
- `crates/gpu-compositor/src/lib.rs` — `GpuCompositor`, `CompositeLayer`, `RenderTarget` (window surface + offscreen `Rgba8Unorm` readback).
- `crates/gpu-compositor/src/lut.rs` — `LookId` (8 Editroom film looks ported from `ColorGrade.swift`) and 33×33×33 3D LUT baker (`bake_lut3d`).
- `crates/gpu-compositor/src/shaders/composite.wgsl` — NV12/P010 YUV→RGB, BT.2020 HLG/PQ→Rec.709 tone-mapping, 3D LUT lookup, opacity & cross-dissolve.
- `crates/audio-engine/src/lib.rs`, `clock.rs`, `audio_decoder.rs`, `mixer.rs` — `MasterClock`, 48 kHz f32 stereo resampled `AudioDecoder`, dual-track fade/mix, `cpal` output stream with headless fallback.
- `crates/spike-app/src/main.rs`, `app.rs`, `benchmark.rs` — Minimal `eframe`/`egui` Phase 0 viewer + live telemetry HUD + `--benchmark` JSON Pass/Fail gate runner.

---

### Task 1: Workspace Scaffold, Exact Time Math & Synthetic Test Fixtures

**Files:**
- Create: `Cargo.toml`
- Create: `crates/project-model/Cargo.toml`, `crates/project-model/src/lib.rs`, `crates/project-model/src/time.rs`
- Create: `crates/media-engine/Cargo.toml`, `crates/media-engine/src/lib.rs`
- Create: `crates/gpu-compositor/Cargo.toml`, `crates/gpu-compositor/src/lib.rs`
- Create: `crates/audio-engine/Cargo.toml`, `crates/audio-engine/src/lib.rs`
- Create: `crates/spike-app/Cargo.toml`, `crates/spike-app/src/main.rs`
- Create: `scripts/gen-test-fixtures.sh`, `scripts/gen-test-fixtures.ps1`
- Test: `crates/project-model/tests/time_tests.rs`

**Interfaces:**
- Consumes: None (foundation crate).
- Produces:
  - `pub type Micros = i64;` (`pub const MICROS_PER_SEC: Micros = 1_000_000;`)
  - `pub struct FrameRate { pub num: u32, pub den: u32 }` with `pub fn frame_duration_us(&self) -> Micros`, `pub fn snap_frame(&self, t: Micros) -> Micros`
  - `pub struct Rational { pub num: i64, pub den: i64 }`
  - `pub fn pts_to_micros(pts: i64, time_base: Rational) -> Option<Micros>`
  - `pub fn micros_to_pts(us: Micros, time_base: Rational) -> i64`
  - `pub struct TimeRange { pub start: Micros, pub end: Micros }`

- [ ] **Step 1: Initialize new git repo & Cargo workspace scaffold**

Initialize `CollieCut` outside `/Users/weiwu/workdir/Editroom` (e.g., `git init CollieCut`), create workspace `Cargo.toml` listing all 5 member crates and shared workspace dependencies (`thiserror`, `tracing`, `serde`, `serde_json`, `ffmpeg-next`, `wgpu`, `eframe`, `egui`, `cpal`, `ringbuf`), and empty stub `lib.rs`/`main.rs` files.

- [ ] **Step 2: Write failing tests for integer microsecond & PTS conversion in `crates/project-model/tests/time_tests.rs`**

```rust
use project_model::time::{
    micros_to_pts, pts_to_micros, FrameRate, Rational, MICROS_PER_SEC,
};

#[test]
fn pts_90khz_and_ntsc_roundtrip_without_drift() {
    let tb_90k = Rational { num: 1, den: 90_000 };
    assert_eq!(pts_to_micros(90_000, tb_90k), Some(MICROS_PER_SEC));
    assert_eq!(micros_to_pts(MICROS_PER_SEC, tb_90k), 90_000);

    // 29.97 fps: 1001/30000 timebase, frame 3000 = 100.1s exact
    let tb_ntsc = Rational { num: 1001, den: 30_000 };
    assert_eq!(pts_to_micros(3000, tb_ntsc), Some(100_100_000));
    assert_eq!(pts_to_micros(100, Rational { num: 1, den: 0 }), None);
}

#[test]
fn snap_frame_handles_negative_and_exact_boundaries() {
    let fps30 = FrameRate { num: 30, den: 1 };
    assert_eq!(fps30.snap_frame(0), 0);
    assert_eq!(fps30.snap_frame(1_000_000), 1_000_000);
    assert_eq!(fps30.snap_frame(-50_000), 0);
}
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test -p project-model --test time_tests`
Expected: FAIL with unresolved imports for `project_model::time`.

- [ ] **Step 4: Implement `crates/project-model/src/time.rs` using `i128` intermediate math**

Implement `Micros`, `MICROS_PER_SEC`, `Rational`, `FrameRate`, `TimeRange`, `pts_to_micros` (using `i128` multiply-divide to prevent `i64` overflow on long 90 kHz streams, returning `None` when `den <= 0`), `micros_to_pts`, and `snap_frame` (clamping negative inputs to `0`).

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test -p project-model --test time_tests`
Expected: PASS (2 passed, 0 failed).

- [ ] **Step 6: Create deterministic synthetic fixture generators (`scripts/gen-test-fixtures.sh` & `scripts/gen-test-fixtures.ps1`)**

Write scripts that use CLI `ffmpeg` to generate 5 small (~3–5s) fixtures under `target/test-fixtures/`:
1. `4k_h264_30.mp4` (3840×2160, 30fps, yuv420p, H.264, 48 kHz 1 kHz 50 ms click every 1.0s)
2. `4k_hevc_8bit_30.mp4` (3840×2160, 30fps, yuv420p, HEVC, 48 kHz tone)
3. `4k_hevc_10bit_hlg.mp4` (3840×2160, 30fps, `yuv420p10le`, HEVC with `color_primaries=bt2020`, `color_trc=arib-std-b67`, `colorspace=bt2020nc`)
4. `vfr_phone_sim.mp4` (1920×1080, variable frame timestamps via `setpts`, H.264, 44.1 kHz audio)
5. `silent_video.mp4` (1280×720, 30fps, H.264, `-an` no audio stream)

Run: `bash scripts/gen-test-fixtures.sh`
Expected: Exit 0, all 5 files exist and `ffprobe` reports expected codecs/pix_fmts/color_trc.

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml crates/ scripts/gen-test-fixtures.sh scripts/gen-test-fixtures.ps1
git commit -m "chore: scaffold CollieCut workspace, time math, and test fixtures"
```

---

### Task 2: FFmpeg Hardware-First & SIMD-Fallback Video Decoder (`media-engine`)

**Files:**
- Create: `crates/media-engine/src/probe.rs`
- Create: `crates/media-engine/src/decoder.rs`
- Modify: `crates/media-engine/src/lib.rs`
- Test: `crates/media-engine/tests/decoder_tests.rs`

**Interfaces:**
- Consumes: `project_model::time::{Micros, FrameRate, Rational, pts_to_micros, micros_to_pts}`
- Produces:
  - `pub enum DecodeBackend { Auto, Qsv, D3d11va, VideoToolbox, Vaapi, Cuda, Software }`
  - `pub enum ColorSpace { Rec709, Bt2020Hlg, Bt2020Pq, Unknown }`
  - `pub enum PixelLayout { Nv12, P010 }`
  - `pub struct ProbeInfo { pub duration_us: Micros, pub width: u32, pub height: u32, pub fps: FrameRate, pub video_codec: String, pub color_space: ColorSpace, pub has_audio: bool, pub audio_sample_rate: Option<u32> }`
  - `pub struct DecodedFrame { pub pts_us: Micros, pub width: u32, pub height: u32, pub layout: PixelLayout, pub color_space: ColorSpace, pub y_plane: Vec<u8>, pub y_stride: u32, pub uv_plane: Vec<u8>, pub uv_stride: u32 }`
  - `pub fn probe_file(path: &Path) -> Result<ProbeInfo, MediaError>`
  - `pub struct VideoDecoder` with:
    - `pub fn open(path: &Path, backend: DecodeBackend) -> Result<Self, MediaError>`
    - `pub fn active_backend(&self) -> DecodeBackend`
    - `pub fn probe_info(&self) -> &ProbeInfo`
    - `pub fn next_frame(&mut self) -> Result<Option<DecodedFrame>, MediaError>`
    - `pub fn seek_exact(&mut self, target_us: Micros) -> Result<Option<DecodedFrame>, MediaError>`

- [ ] **Step 1: Write failing tests covering probe, 8-bit/10-bit decode, exact VFR seek, HW fallback, and corrupted packets in `crates/media-engine/tests/decoder_tests.rs`**

```rust
use std::path::Path;
use media_engine::{probe_file, ColorSpace, DecodeBackend, PixelLayout, VideoDecoder};

#[test]
fn probes_4k_h264_hevc_and_10bit_hlg_metadata() {
    let hlg = probe_file(Path::new("../../target/test-fixtures/4k_hevc_10bit_hlg.mp4")).unwrap();
    assert_eq!((hlg.width, hlg.height), (3840, 2160));
    assert_eq!(hlg.color_space, ColorSpace::Bt2020Hlg);
    let silent = probe_file(Path::new("../../target/test-fixtures/silent_video.mp4")).unwrap();
    assert!(!silent.has_audio);
}

#[test]
fn decodes_4k_hevc_8bit_and_10bit_to_nv12_or_p010() {
    for (file, expected_layout) in [
        ("../../target/test-fixtures/4k_hevc_8bit_30.mp4", PixelLayout::Nv12),
        ("../../target/test-fixtures/4k_hevc_10bit_hlg.mp4", PixelLayout::P010),
    ] {
        let mut dec = VideoDecoder::open(Path::new(file), DecodeBackend::Auto).unwrap();
        let frame = dec.next_frame().unwrap().expect("first frame");
        assert_eq!((frame.width, frame.height), (3840, 2160));
        assert_eq!(frame.layout, expected_layout);
        assert!(frame.y_plane.len() >= (frame.y_stride as usize) * (frame.height as usize));
    }
}

#[test]
fn seek_exact_lands_within_one_frame_on_vfr_clip() {
    let mut dec = VideoDecoder::open(
        Path::new("../../target/test-fixtures/vfr_phone_sim.mp4"),
        DecodeBackend::Auto,
    ).unwrap();
    let frame = dec.seek_exact(1_500_000).unwrap().expect("frame near 1.5s");
    assert!((frame.pts_us - 1_500_000).abs() <= 100_000, "pts={}", frame.pts_us);
}

#[test]
fn unavailable_hw_backend_falls_back_to_software_and_skips_truncated_tail() {
    // Requesting a non-host HW backend on Auto or invalid HW gracefully falls back to SW.
    let mut dec = VideoDecoder::open(
        Path::new("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
        DecodeBackend::Software,
    ).unwrap();
    assert_eq!(dec.active_backend(), DecodeBackend::Software);
    assert!(dec.next_frame().unwrap().is_some());

    // Review Focus #1: truncated copy must not panic; returns frames until EOF/error cleanly.
    let tmp = std::env::temp_dir().join("editroom_truncated.mp4");
    let raw = std::fs::read("../../target/test-fixtures/silent_video.mp4").unwrap();
    std::fs::write(&tmp, &raw[..raw.len() * 3 / 4]).unwrap();
    if let Ok(mut d) = VideoDecoder::open(&tmp, DecodeBackend::Auto) {
        while let Ok(Some(_)) = d.next_frame() {}
    }
    let _ = std::fs::remove_file(&tmp);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p media-engine --test decoder_tests`
Expected: FAIL with missing `probe_file` / `VideoDecoder`.

- [ ] **Step 3: Implement `probe.rs` and `decoder.rs` in `crates/media-engine/src/`**

- `probe_file`: opens container via `ffmpeg_next::format::input`, reads video stream dimensions, `avg_frame_rate`/`r_frame_rate`, `AVColorTransferCharacteristic` (`ARIB_STD_B67` → `Bt2020Hlg`, `SMPTE2084` → `Bt2020Pq`, else `Rec709`), and optional audio stream sample rate.
- `VideoDecoder::open`:
  - `DecodeBackend::Auto` probes OS priority list:
    - Windows (`#[cfg(target_os = "windows")]`): `[Qsv, D3d11va, Software]` (tries named `hevc_qsv`/`h264_qsv` decoder first, then `AV_HWDEVICE_TYPE_D3D11VA`, then FFmpeg multi-threaded SIMD software decoder).
    - macOS (`#[cfg(target_os = "macos")]`): `[VideoToolbox, Software]`.
    - Linux (`#[cfg(target_os = "linux")]`): `[Vaapi, Cuda, Software]`.
  - Any HW initialization or first-packet decode failure logs a `tracing::warn!` and falls back to `DecodeBackend::Software` (using `thread_count = 0` auto-threading).
  - Transfers hardware frames via `av_hwframe_transfer_data` to system memory as `NV12` or `P010LE`; if software-decoded planar `YUV420P` or `YUV420P10LE`, packs U+V planes into interleaved `UV` (`NV12` / `P010`) in a tight loop so downstream `gpu-compositor` only ever consumes 2 layouts (`Nv12` or `P010`).
  - `seek_exact(target_us)`: issues `av_seek_frame(..., AVSEEK_FLAG_BACKWARD)`, flushes codec buffers, and decodes forward discarding frames with `pts_us < target_us` (breaking safely if monotonic progress stalls or corrupt packet encountered).

- [ ] **Step 4: Run decoder tests to verify they pass**

Run: `cargo test -p media-engine --test decoder_tests -- --nocapture`
Expected: PASS (4 passed, 0 failed; verify `active_backend()` logs `VideoToolbox` on macOS or `Qsv`/`D3d11va` on Windows).

- [ ] **Step 5: Commit**

```bash
git add crates/media-engine/
git commit -m "feat(media-engine): add FFmpeg probe and HW-first/SW-fallback video decoder"
```

---

### Task 3: Scrub Strip Cache & Dual-Track Frame Scheduler (`media-engine`)

**Files:**
- Create: `crates/media-engine/src/scrub_cache.rs`
- Create: `crates/media-engine/src/scheduler.rs`
- Modify: `crates/media-engine/src/lib.rs`
- Test: `crates/media-engine/tests/scheduler_tests.rs`

**Interfaces:**
- Consumes: `VideoDecoder`, `DecodedFrame`, `DecodeBackend`, `Micros`
- Produces:
  - `pub enum PreviewScale { Half, Full }` (computes target render size: `Half` caps long edge at 1920 px; `Full` preserves native 3840×2160)
  - `pub struct ScrubThumb { pub pts_us: Micros, pub width: u32, pub height: u32, pub rgba: Vec<u8> }`
  - `pub struct ScrubCache` with `pub fn spawn(path: PathBuf, max_thumbs: usize) -> Self`, `pub fn nearest(&self, pts_us: Micros) -> Option<Arc<ScrubThumb>>`, `pub fn ready_count(&self) -> usize`
  - `pub struct ScheduledTrack { pub path: PathBuf, pub offset_us: Micros, pub backend: DecodeBackend }`
  - `pub struct FrameScheduler` with:
    - `pub fn new(tracks: Vec<ScheduledTrack>, max_cache_frames: usize) -> Result<Self, MediaError>`
    - `pub fn request_scrub(&self, timeline_us: Micros)` (supersedes any pending unstarted seek; non-blocking)
    - `pub fn current_frames(&self, timeline_us: Micros) -> Vec<Option<Arc<DecodedFrame>>>`
    - `pub fn cache_len(&self) -> usize`

- [ ] **Step 1: Write failing tests for rapid scrub oscillation, cache cap, and dual-track scheduling in `crates/media-engine/tests/scheduler_tests.rs`**

```rust
use std::path::PathBuf;
use std::time::Duration;
use media_engine::{DecodeBackend, FrameScheduler, PreviewScale, ScheduledTrack, ScrubCache};

#[test]
fn preview_scale_caps_4k_to_1080p_on_half_and_preserves_full() {
    assert_eq!(PreviewScale::Half.target_size(3840, 2160), (1920, 1080));
    assert_eq!(PreviewScale::Full.target_size(3840, 2160), (3840, 2160));
    assert_eq!(PreviewScale::Half.target_size(1280, 720), (1280, 720));
}

#[test]
fn rapid_scrub_oscillation_bounds_cache_and_resolves_latest_target() {
    // Review Focus #3: 30 rapid scrub requests must not deadlock or exceed max_cache_frames.
    let sched = FrameScheduler::new(
        vec![
            ScheduledTrack {
                path: PathBuf::from("../../target/test-fixtures/4k_h264_30.mp4"),
                offset_us: 0,
                backend: DecodeBackend::Auto,
            },
            ScheduledTrack {
                path: PathBuf::from("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
                offset_us: 0,
                backend: DecodeBackend::Auto,
            },
        ],
        16,
    ).unwrap();

    for i in 0..30 {
        let t = if i % 2 == 0 { 200_000 } else { 2_200_000 };
        sched.request_scrub(t);
    }
    sched.request_scrub(1_000_000);
    std::thread::sleep(Duration::from_millis(800));

    let frames = sched.current_frames(1_000_000);
    assert_eq!(frames.len(), 2);
    assert!(frames[0].is_some() && frames[1].is_some());
    assert!(sched.cache_len() <= 16);
}

#[test]
fn scrub_cache_populates_thumbnails_asynchronously() {
    let cache = ScrubCache::spawn(
        PathBuf::from("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
        8,
    );
    std::thread::sleep(Duration::from_millis(1200));
    assert!(cache.ready_count() >= 1);
    assert!(cache.nearest(1_000_000).is_some());
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p media-engine --test scheduler_tests`
Expected: FAIL with missing `FrameScheduler` / `ScrubCache`.

- [ ] **Step 3: Implement `scrub_cache.rs` and `scheduler.rs`**

- `ScrubCache`: spawns one low-priority background thread that opens `VideoDecoder`, seeks evenly across duration (up to `max_thumbs`), downscales Y+UV to 320px-wide RGBA thumbnails, and stores them behind `Arc<RwLock<Vec<Arc<ScrubThumb>>>>`.
- `FrameScheduler`: runs one worker thread per track reading a "latest-wins" atomic/condvar scrub slot (`AtomicI64` + generation counter) so queued stale scrubs are instantly replaced without piling up, storing decoded frames in a bounded LRU map capped at `max_cache_frames`. Cleanly stops worker threads on `Drop`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p media-engine --test scheduler_tests -- --nocapture`
Expected: PASS (3 passed, 0 failed).

- [ ] **Step 5: Commit**

```bash
git add crates/media-engine/
git commit -m "feat(media-engine): add scrub strip cache and dual-track frame scheduler"
```

---

### Task 4: `wgpu` GPU Compositor, HLG/PQ Tone-Mapping & 8 Editroom Film LUTs (`gpu-compositor`)

**Files:**
- Create: `crates/gpu-compositor/src/lut.rs`
- Create: `crates/gpu-compositor/src/shaders/composite.wgsl`
- Modify: `crates/gpu-compositor/src/lib.rs`
- Test: `crates/gpu-compositor/tests/compositor_tests.rs`

**Interfaces:**
- Consumes: `media_engine::{ColorSpace, DecodedFrame, PixelLayout}`
- Produces:
  - `pub enum LookId { None, WarmFilm, GoldenHour, FilmPrint, TealAndOrange, Pastel, BleachBypass, Mono, CoolNight }` (`pub const ALL: [LookId; 9]`)
  - `pub fn bake_lut3d(look: LookId, size: usize) -> Vec<u8>` (returns `size * size * size * 4` RGBA8 bytes matching `Editroom/Model/ColorGrade.swift`)
  - `pub struct CompositeLayer<'a> { pub frame: &'a DecodedFrame, pub opacity: f32, pub look: LookId }`
  - `pub struct GpuCompositor` with:
    - `pub fn new_headless() -> Result<Self, CompositorError>`
    - `pub fn new_with_device(device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>, surface_format: wgpu::TextureFormat) -> Result<Self, CompositorError>`
    - `pub fn render_to_texture(&mut self, target: &wgpu::TextureView, width: u32, height: u32, layers: &[CompositeLayer<'_>]) -> Result<(), CompositorError>`
    - `pub fn render_offscreen_rgba(&mut self, width: u32, height: u32, layers: &[CompositeLayer<'_>]) -> Result<Vec<u8>, CompositorError>`

- [ ] **Step 1: Write failing tests for 8 LUT math, 10-bit P010 HLG tone-mapping, cross-dissolve, and preview/export parity in `crates/gpu-compositor/tests/compositor_tests.rs`**

```rust
use gpu_compositor::{bake_lut3d, CompositeLayer, GpuCompositor, LookId};
use media_engine::{DecodeBackend, VideoDecoder};
use std::path::Path;

#[test]
fn mono_lut_desaturates_color_and_none_lut_is_identity() {
    let id = bake_lut3d(LookId::None, 33);
    assert_eq!(id.len(), 33 * 33 * 33 * 4);
    let mono = bake_lut3d(LookId::Mono, 33);
    // Pure red corner (r=32, g=0, b=0): mono must produce R==G==B.
    let idx = 32 * 4;
    assert_eq!(mono[idx], mono[idx + 1]);
    assert_eq!(mono[idx + 1], mono[idx + 2]);
}

#[test]
fn p010_hlg_renders_valid_sdr_rec709_and_matches_offscreen_parity() {
    // Review Focus #4: 10-bit HLG P010 tone-mapping must not blow out or produce uniform zero/255.
    let mut dec = VideoDecoder::open(
        Path::new("../../target/test-fixtures/4k_hevc_10bit_hlg.mp4"),
        DecodeBackend::Auto,
    ).unwrap();
    let frame = dec.next_frame().unwrap().expect("hlg frame");

    let mut comp = GpuCompositor::new_headless().unwrap();
    let rgba_a = comp
        .render_offscreen_rgba(640, 360, &[CompositeLayer { frame: &frame, opacity: 1.0, look: LookId::WarmFilm }])
        .unwrap();
    let rgba_b = comp
        .render_offscreen_rgba(640, 360, &[CompositeLayer { frame: &frame, opacity: 1.0, look: LookId::WarmFilm }])
        .unwrap();

    assert_eq!(rgba_a.len(), 640 * 360 * 4);
    assert_eq!(rgba_a, rgba_b, "render must be deterministic");
    let non_extreme = rgba_a.chunks_exact(4).filter(|p| p[0] > 5 && p[0] < 250).count();
    assert!(non_extreme > 1000, "HLG tone-mapping appears clipped or blank");
}

#[test]
fn dual_layer_cross_dissolve_blends_between_two_4k_frames() {
    let mut d1 = VideoDecoder::open(Path::new("../../target/test-fixtures/4k_h264_30.mp4"), DecodeBackend::Auto).unwrap();
    let mut d2 = VideoDecoder::open(Path::new("../../target/test-fixtures/4k_hevc_8bit_30.mp4"), DecodeBackend::Auto).unwrap();
    let f1 = d1.next_frame().unwrap().unwrap();
    let f2 = d2.next_frame().unwrap().unwrap();

    let mut comp = GpuCompositor::new_headless().unwrap();
    let only1 = comp.render_offscreen_rgba(640, 360, &[CompositeLayer { frame: &f1, opacity: 1.0, look: LookId::None }]).unwrap();
    let blend = comp.render_offscreen_rgba(640, 360, &[
        CompositeLayer { frame: &f1, opacity: 1.0, look: LookId::None },
        CompositeLayer { frame: &f2, opacity: 0.5, look: LookId::None },
    ]).unwrap();
    assert_ne!(only1, blend);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p gpu-compositor --test compositor_tests`
Expected: FAIL with missing `bake_lut3d` / `GpuCompositor`.

- [ ] **Step 3: Port Editroom's 8 film look formulas in `lut.rs` and write `composite.wgsl` + `GpuCompositor`**

- `lut.rs`: Port `GradeRecipe::apply` and `LookMath` (`goldenHour`, `filmPrint`, `pastel`, `bleachBypass`) directly from `/Users/weiwu/workdir/Editroom/Editroom/Model/ColorGrade.swift` to bake 33×33×33 RGBA8 3D LUTs.
- `composite.wgsl`:
  - Samples `y_tex` (`R8Unorm` for NV12 or `R16Unorm` for P010) and `uv_tex` (`Rg8Unorm` or `Rg16Unorm`), applies Rec.709 / BT.2020 YUV→RGB matrix.
  - For `Bt2020Hlg` and `Bt2020Pq`: applies inverse HLG/PQ OETF → BT.2020-to-BT.709 matrix → Reinhard/ACES-filmic highlight roll-off → Rec.709 OETF clamped to `[0.0, 1.0]`.
  - Samples the bound 3D LUT texture with trilinear filtering and outputs alpha-premultiplied `opacity` for clean multi-layer over-compositing.
- `GpuCompositor`: caches uploaded 3D LUT textures per `LookId`, reuses staging textures across frames, and exposes both `render_to_texture` (for `egui`/`wgpu` preview) and `render_offscreen_rgba` (for exact export readback with `COPY_BYTES_PER_ROW_ALIGNMENT` unpadding).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p gpu-compositor --test compositor_tests -- --nocapture`
Expected: PASS (3 passed, 0 failed).

- [ ] **Step 5: Commit**

```bash
git add crates/gpu-compositor/
git commit -m "feat(gpu-compositor): add wgpu NV12/P010 Rec.709 tone-mapping and 8 film LUTs"
```

---

### Task 5: `cpal` Audio Engine & Master Clock (`audio-engine`)

**Files:**
- Create: `crates/audio-engine/src/clock.rs`
- Create: `crates/audio-engine/src/audio_decoder.rs`
- Create: `crates/audio-engine/src/mixer.rs`
- Modify: `crates/audio-engine/src/lib.rs`
- Test: `crates/audio-engine/tests/audio_tests.rs`

**Interfaces:**
- Consumes: `project_model::time::{Micros, MICROS_PER_SEC}`
- Produces:
  - `pub struct MasterClock` (`Clone`, `Send`, `Sync`) with `pub fn position_us(&self) -> Micros`, `pub fn is_playing(&self) -> bool`, `pub fn play(&self)`, `pub fn pause(&self)`, `pub fn seek(&self, us: Micros)`
  - `pub fn decode_audio_48k_stereo(path: &Path) -> Result<Vec<f32>, AudioError>` (interleaved L/R 48 kHz f32; returns empty `Vec` if file has no audio stream)
  - `pub struct AudioTrackSource { pub samples_48k_stereo: Arc<Vec<f32>>, pub offset_us: Micros, pub gain: f32, pub fade_in_us: Micros, pub fade_out_us: Micros }`
  - `pub fn mix_window(tracks: &[AudioTrackSource], start_sample: usize, frame_count: usize, out: &mut [f32])`
  - `pub struct AudioEngine` with `pub fn start(tracks: Vec<AudioTrackSource>) -> Self` (opens `cpal` output if available, otherwise falls back cleanly to wall-clock mode), `pub fn clock(&self) -> MasterClock`

- [ ] **Step 1: Write failing tests for 44.1→48 kHz resampling, silent clip handling, dual-track mixing, and headless `MasterClock` sync in `crates/audio-engine/tests/audio_tests.rs`**

```rust
use audio_engine::{decode_audio_48k_stereo, mix_window, AudioEngine, AudioTrackSource};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn decodes_44_1khz_to_48khz_stereo_and_handles_silent_video() {
    // Review Focus #5: 44.1 kHz VFR clip resamples to 48 kHz stereo; silent clip returns empty without error.
    let vfr = decode_audio_48k_stereo(Path::new("../../target/test-fixtures/vfr_phone_sim.mp4")).unwrap();
    assert!(!vfr.is_empty() && vfr.len() % 2 == 0);

    let silent = decode_audio_48k_stereo(Path::new("../../target/test-fixtures/silent_video.mp4")).unwrap();
    assert!(silent.is_empty());
}

#[test]
fn mix_window_applies_gain_and_clamps_output() {
    let track = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![0.8; 4800 * 2]),
        offset_us: 0,
        gain: 0.5,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let mut out = vec![0.0f32; 200];
    mix_window(&[track], 0, 100, &mut out);
    assert!((out[0] - 0.4).abs() < 1e-4);
}

#[test]
fn master_clock_advances_within_40ms_of_wall_time_and_respects_pause_seek() {
    let engine = AudioEngine::start(vec![]);
    let clock = engine.clock();
    clock.seek(500_000);
    clock.play();
    std::thread::sleep(Duration::from_millis(250));
    clock.pause();
    let pos = clock.position_us();
    assert!((pos - 750_000).abs() < 40_000, "drift exceeded 40ms: pos={pos}");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(clock.position_us(), pos, "clock moved while paused");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p audio-engine --test audio_tests`
Expected: FAIL with missing `decode_audio_48k_stereo` / `AudioEngine`.

- [ ] **Step 3: Implement `clock.rs`, `audio_decoder.rs`, `mixer.rs`, and `AudioEngine`**

- `audio_decoder.rs`: uses `ffmpeg_next` audio decoder + `swresample` (`AV_CH_LAYOUT_STEREO`, `AV_SAMPLE_FMT_FLT`, 48,000 Hz); returns `Ok(Vec::new())` when no audio stream is found.
- `mixer.rs`: sums active `AudioTrackSource`s with linear fade-in/out envelope and soft-clips to `[-1.0, 1.0]`.
- `clock.rs` + `AudioEngine`: advances `MasterClock` by exact sample count consumed inside the `cpal` audio callback when a hardware output device is open (and automatically adapts to the device's native sample rate via linear resampling if not 48 kHz); if `cpal` finds no output device (e.g. headless CI), runs a monotonic `Instant` fallback thread so `MasterClock` still advances accurately within < 10 ms.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p audio-engine --test audio_tests -- --nocapture`
Expected: PASS (3 passed, 0 failed).

- [ ] **Step 5: Commit**

```bash
git add crates/audio-engine/
git commit -m "feat(audio-engine): add 48kHz audio decoder, mixer, and cpal master clock"
```

---

### Task 6: Strict-LGPL MP4 & WAV Exporter (`media-engine`)

**Files:**
- Create: `crates/media-engine/src/exporter.rs`
- Modify: `crates/media-engine/src/lib.rs`, `crates/media-engine/Cargo.toml`
- Test: `crates/media-engine/tests/exporter_tests.rs`

**Interfaces:**
- Consumes: `audio_engine::{AudioTrackSource, mix_window}`, `project_model::time::{Micros, FrameRate}` (video frames arrive via caller-supplied `render_frame` callback so `media-engine` stays acyclic with `gpu-compositor`)
- Produces:
  - `pub enum ExportCodec { H264, Hevc, Wav }`
  - `pub enum ExportQuality { High, Web }`
  - `pub struct ExportConfig { pub output_path: PathBuf, pub width: u32, pub height: u32, pub fps: FrameRate, pub codec: ExportCodec, pub quality: ExportQuality, pub start_us: Micros, pub end_us: Micros }`
  - `pub enum ExportError { HevcHardwareUnavailable(String), EncodeFailed(String), Io(std::io::Error) }`
  - `pub struct ExportReport { pub encoder_name: String, pub frames_written: u64, pub output_bytes: u64 }`
  - `pub fn select_lgpl_encoder(codec: ExportCodec) -> Result<String, ExportError>` (strictly forbids `libx264` and `libx265`)
  - `pub fn export_clip<F>(config: &ExportConfig, audio_tracks: &[AudioTrackSource], render_frame: F) -> Result<ExportReport, ExportError>` where `F: FnMut(Micros) -> Result<Vec<u8>, ExportError>`

- [ ] **Step 1: Write failing tests for LGPL encoder selection, H.264 MP4 export, WAV export, and GPL prohibition in `crates/media-engine/tests/exporter_tests.rs`**

```rust
use media_engine::{export_clip, probe_file, select_lgpl_encoder, ExportCodec, ExportConfig, ExportQuality};
use project_model::time::FrameRate;

#[test]
fn encoder_selection_never_picks_gpl_x264_or_x265() {
    if let Ok(name) = select_lgpl_encoder(ExportCodec::H264) {
        assert_ne!(name, "libx264");
    }
    if let Ok(name) = select_lgpl_encoder(ExportCodec::Hevc) {
        assert_ne!(name, "libx265");
    }
}

#[test]
fn exports_short_h264_mp4_and_wav_that_probe_cleanly() {
    let mp4 = std::env::temp_dir().join("editroom_spike_export.mp4");
    let cfg = ExportConfig {
        output_path: mp4.clone(),
        width: 640,
        height: 360,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::H264,
        quality: ExportQuality::Web,
        start_us: 0,
        end_us: 1_000_000,
    };
    let report = export_clip(&cfg, &[], |_| Ok(vec![128u8; 640 * 360 * 4])).unwrap();
    assert_ne!(report.encoder_name, "libx264");
    assert_eq!(report.frames_written, 30);
    let info = probe_file(&mp4).unwrap();
    assert_eq!((info.width, info.height), (640, 360));
    let _ = std::fs::remove_file(&mp4);

    let wav = std::env::temp_dir().join("editroom_spike_export.wav");
    let wcfg = ExportConfig { output_path: wav.clone(), codec: ExportCodec::Wav, ..cfg };
    let wreport = export_clip(&wcfg, &[], |_| Ok(vec![])).unwrap();
    assert!(wreport.output_bytes > 44);
    let _ = std::fs::remove_file(&wav);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p media-engine --test exporter_tests`
Expected: FAIL with missing `select_lgpl_encoder` / `export_clip`.

- [ ] **Step 3: Implement `crates/media-engine/src/exporter.rs`**

- `select_lgpl_encoder`:
  - `ExportCodec::H264`: probes OS hardware encoders in order (`["h264_qsv", "h264_mf", "h264_nvenc", "h264_amf"]` on Windows; `["h264_videotoolbox"]` on macOS; `["h264_vaapi", "h264_nvenc"]` on Linux), then falls back to `"libopenh264"` (testing actual `avcodec_open2` probe so unavailable encoders are skipped cleanly).
  - `ExportCodec::Hevc`: probes OS hardware encoders only (`["hevc_qsv", "hevc_mf", "hevc_nvenc", "hevc_amf"]` on Windows; `["hevc_videotoolbox"]` on macOS; `["hevc_vaapi", "hevc_nvenc"]` on Linux); if none open, returns `Err(ExportError::HevcHardwareUnavailable(...))`.
  - Never includes `"libx264"` or `"libx265"`.
- `export_clip`:
  - For `ExportCodec::Wav`: writes standard 48 kHz 16-bit PCM stereo RIFF WAV header + mixed samples.
  - For MP4 (`H264`/`Hevc`): initializes FFmpeg MP4 muxer with `aac` audio track + selected video encoder (bitrate computed from `ExportQuality` matching Editroom's `bpp` formula: `0.2` High / `0.085` Web, ×`0.62` for HEVC), converts each `render_frame(t)` RGBA buffer to `YUV420P`/`NV12` via `swscale`, writes interleaved packets with exact PTS, flushes encoder, and writes trailer (`faststart`).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p media-engine --test exporter_tests -- --nocapture`
Expected: PASS (2 passed, 0 failed; confirm `report.encoder_name` is `h264_videotoolbox` / `h264_qsv` / `libopenh264`, never `libx264`).

- [ ] **Step 5: Commit**

```bash
git add crates/media-engine/
git commit -m "feat(media-engine): add strict-LGPL HW-first MP4 and WAV exporter"
```

---

### Task 7: Minimal `egui` Spike App, `--benchmark` Hard-Gate Runner & Windows LGPL FFmpeg Script

**Files:**
- Create: `crates/spike-app/src/lib.rs`
- Create: `crates/spike-app/src/app.rs`
- Create: `crates/spike-app/src/benchmark.rs`
- Create: `scripts/setup-windows-ffmpeg-lgpl.ps1`
- Modify: `crates/spike-app/src/main.rs`, `crates/spike-app/Cargo.toml`
- Test: `crates/spike-app/tests/benchmark_tests.rs`

**Interfaces:**
- Consumes: `media_engine::{VideoDecoder, DecodeBackend, FrameScheduler, ScrubCache, PreviewScale, export_clip, ExportConfig, ExportCodec, ExportQuality}`, `gpu_compositor::{GpuCompositor, CompositeLayer, LookId}`, `audio_engine::{AudioEngine, decode_audio_48k_stereo, AudioTrackSource}`
- Produces:
  - `pub struct BenchmarkMetrics { pub backend_used: String, pub fps_achieved: f64, pub target_fps: f64, pub dropped_frame_pct: f64, pub median_scrub_ms: f64, pub max_av_drift_ms: f64, pub passed_phase0_gate: bool }`
  - `pub fn run_benchmark(clip_a: &Path, clip_b: Option<&Path>, backend: DecodeBackend, scale: PreviewScale) -> Result<BenchmarkMetrics, anyhow::Error>`
  - CLI modes on `spike-app`:
    - `spike-app` (GUI window: open 1–2 clips, cross-dissolve slider, 8 film LUT dropdown, Half/Full preview toggle, Play/Pause/Scrub bar, live HUD showing backend/FPS/scrub ms/drift ms, Export H.264/HEVC/WAV button)
    - `spike-app --benchmark <clip_a> [--clip-b <clip_b>] [--backend auto|qsv|d3d11va|videotoolbox|sw] [--scale half|full]` (prints JSON `BenchmarkMetrics` and exits `0` iff `passed_phase0_gate == true`)

- [ ] **Step 1: Write failing test for `--benchmark` gate evaluation in `crates/spike-app/tests/benchmark_tests.rs`**

```rust
use media_engine::{DecodeBackend, PreviewScale};
use spike_app::benchmark::run_benchmark;
use std::path::Path;

#[test]
fn benchmark_4k_hevc_and_dual_track_dissolve_produces_valid_metrics() {
    let m = run_benchmark(
        Path::new("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
        Some(Path::new("../../target/test-fixtures/4k_h264_30.mp4")),
        DecodeBackend::Auto,
        PreviewScale::Half,
    ).unwrap();
    assert!(m.fps_achieved > 0.0);
    assert!(m.max_av_drift_ms < 40.0, "drift={}", m.max_av_drift_ms);
    assert!(m.median_scrub_ms < 250.0, "scrub_ms={}", m.median_scrub_ms);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p spike-app --test benchmark_tests`
Expected: FAIL with missing `spike_app::benchmark`.

- [ ] **Step 3: Implement `benchmark.rs`, `app.rs`, `main.rs`, and `scripts/setup-windows-ffmpeg-lgpl.ps1`**

- `benchmark.rs`: runs a deterministic headless decode + `GpuCompositor::render_offscreen_rgba` + `MasterClock` sync loop across 90 frames (measuring sustained FPS, dropped frames, max A/V drift ms) followed by 10 random seeks (measuring median scrub latency ms). Sets `passed_phase0_gate = fps_achieved >= target_fps * 0.95 && max_av_drift_ms < 40.0 && median_scrub_ms < 150.0`.
- `app.rs`: `eframe::App` configured with `wgpu` backend; registers an `egui_wgpu` texture for the live preview monitor, switches to `PreviewScale::Half` while playing/scrubbing and `PreviewScale::Full` when paused, renders live HUD overlay (active backend, FPS, scrub latency, A/V drift), LUT selector (`LookId::ALL`), cross-dissolve opacity slider, and Export button calling `export_clip` (showing friendly H.264 fallback prompt on `ExportError::HevcHardwareUnavailable`).
- `scripts/setup-windows-ffmpeg-lgpl.ps1`: downloads BtbN `win64-lgpl-shared` FFmpeg 8.x archive to `vendor/ffmpeg-win64-lgpl`, sets `FFMPEG_DIR` instructions, copies runtime DLLs next to `target/release/spike-app.exe`, and verifies `ffmpeg -buildconf` contains neither `--enable-gpl` nor `libx264`/`libx265`.

- [ ] **Step 4: Run workspace test suite and CLI benchmark**

Run: `cargo test --workspace && cargo run --release -p spike-app -- --benchmark target/test-fixtures/4k_hevc_10bit_hlg.mp4 --clip-b target/test-fixtures/4k_h264_30.mp4 --backend auto --scale half`
Expected: All workspace tests PASS, JSON report prints `"passed_phase0_gate": true` (and exit code `0`).

- [ ] **Step 5: Windows Intel iGPU Hard-Gate Sign-Off Checklist (manual run on target Windows machine)**

Run on Windows Intel iGPU machine after `pwsh scripts/setup-windows-ffmpeg-lgpl.ps1`:
1. `spike-app --benchmark <real_4k_h265.mp4> --backend qsv --scale half`
2. `spike-app --benchmark <real_4k_h265.mp4> --backend d3d11va --scale half`
3. `spike-app --benchmark <real_4k_h265.mp4> --backend sw --scale half`
4. Launch GUI `spike-app`, test interactive scrubbing, 8 film LUT switching, dual-track dissolve, and MP4 (H.264 + HEVC QSV) export.
Record winning Windows backend (`qsv` vs `d3d11va`) before drafting the Phase 1 implementation plan.

- [ ] **Step 6: Commit**

```bash
git add crates/spike-app/ scripts/setup-windows-ffmpeg-lgpl.ps1
git commit -m "feat(spike-app): add egui Phase 0 viewer, benchmark gate, and Windows LGPL FFmpeg setup"
```
