use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use audio_engine::{AudioEngine, AudioTrackSource, MasterClock, decode_audio_48k_stereo};
use eframe::egui;
use gpu_compositor::{CompositeLayer, GpuCompositor, LookId, wgpu};
use media_engine::{
    DecodeBackend, DecodedFrame, ExportCodec, ExportConfig, ExportError, ExportQuality,
    ExportReport, FrameScheduler, PreviewScale, ProbeInfo, ScheduledTrack, ScrubCache, ScrubThumb,
    VideoDecoder, export_clip, probe_file,
};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use tracing::{error, info, warn};

use crate::benchmark::{SecondaryDecodeOp, advance_secondary_with, wrapped_secondary_target};

/// Preview resolution control mode in the spike viewer UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    /// Half resolution while playing or scrubbing; Full resolution when paused.
    Auto,
    Half,
    Full,
}

impl ScaleMode {
    fn label(self) -> &'static str {
        match self {
            ScaleMode::Auto => "Auto (Half play / Full pause)",
            ScaleMode::Half => "Half (<=1080p)",
            ScaleMode::Full => "Full (Native)",
        }
    }

    fn resolve(self, playing: bool, scrubbing: bool) -> PreviewScale {
        match self {
            ScaleMode::Auto => {
                if playing || scrubbing {
                    PreviewScale::Half
                } else {
                    PreviewScale::Full
                }
            }
            ScaleMode::Half => PreviewScale::Half,
            ScaleMode::Full => PreviewScale::Full,
        }
    }
}

struct LoadedClip {
    path: PathBuf,
    probe: ProbeInfo,
    audio_samples: Arc<Vec<f32>>,
}

struct PreviewTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    id: egui::TextureId,
    width: u32,
    height: u32,
}

struct PlaybackSlot {
    frame_a: Option<Arc<DecodedFrame>>,
    frame_b: Option<Arc<DecodedFrame>>,
    last_pts_us: Micros,
    dropped_frames: u64,
    av_drift_ms: f64,
}

struct PlaybackShared {
    playing: AtomicBool,
    shutdown: AtomicBool,
    seek_gen: std::sync::atomic::AtomicU64,
    wake_mutex: Mutex<()>,
    wake_cv: Condvar,
    latest: Mutex<PlaybackSlot>,
}

struct PlaybackWorker {
    shared: Arc<PlaybackShared>,
    handle: Option<JoinHandle<()>>,
}

impl PlaybackWorker {
    fn spawn(
        path_a: PathBuf,
        path_b: Option<PathBuf>,
        backend: DecodeBackend,
        clock: MasterClock,
        frame_dur_us: Micros,
    ) -> Result<Self, String> {
        let dec_a = VideoDecoder::open(&path_a, backend).map_err(|e| e.to_string())?;
        let dec_b = match path_b {
            Some(ref p) => Some(VideoDecoder::open(p, backend).map_err(|e| e.to_string())?),
            None => None,
        };

        let shared = Arc::new(PlaybackShared {
            playing: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            seek_gen: std::sync::atomic::AtomicU64::new(0),
            wake_mutex: Mutex::new(()),
            wake_cv: Condvar::new(),
            latest: Mutex::new(PlaybackSlot {
                frame_a: None,
                frame_b: None,
                last_pts_us: 0,
                dropped_frames: 0,
                av_drift_ms: 0.0,
            }),
        });

        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("spike-playback-worker".to_string())
            .spawn(move || {
                playback_worker_loop(dec_a, dec_b, clock, frame_dur_us, &worker_shared);
            })
            .map_err(|e| e.to_string())?;

        Ok(Self {
            shared,
            handle: Some(handle),
        })
    }

    fn set_playing(&self, playing: bool) {
        self.shared.playing.store(playing, Ordering::Release);
        let _guard = self
            .shared
            .wake_mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.shared.wake_cv.notify_all();
    }

    fn notify_seek(&self) {
        self.shared.seek_gen.fetch_add(1, Ordering::AcqRel);
        let _guard = self
            .shared
            .wake_mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.shared.wake_cv.notify_all();
    }

    fn latest(&self) -> (Option<Arc<DecodedFrame>>, Option<Arc<DecodedFrame>>, Micros, u64, f64) {
        let guard = self.shared.latest.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.frame_a.clone(),
            guard.frame_b.clone(),
            guard.last_pts_us,
            guard.dropped_frames,
            guard.av_drift_ms,
        )
    }
}

impl Drop for PlaybackWorker {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        {
            let _guard = self
                .shared
                .wake_mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.shared.wake_cv.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

const CATCHUP_SEEK_MIN_DROPS: u32 = 2;
const CATCHUP_MAX_SILENT_DROPS: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LateFrameAction {
    /// Frame is on time; present normally and reset consecutive drop counter.
    Present,
    /// Frame is mildly late; drop it and decode the next sequential frame.
    DropAndContinue,
    /// Frame fell far behind; drop it and seek forward to the current clock position.
    DropAndSeekCatchUp,
    /// Too many consecutive drops; count drop, publish latest frame so preview advances,
    /// and trigger a forward catch-up seek if still far behind.
    PublishFallback { seek_catchup: bool },
}

fn classify_late_frame(
    late_us: Micros,
    frame_dur_us: Micros,
    consecutive_drops: u32,
) -> LateFrameAction {
    let dur = frame_dur_us.max(1);
    if late_us <= dur {
        return LateFrameAction::Present;
    }
    if consecutive_drops >= CATCHUP_MAX_SILENT_DROPS {
        return LateFrameAction::PublishFallback {
            seek_catchup: late_us > dur.saturating_mul(2),
        };
    }
    if late_us > dur.saturating_mul(2) && consecutive_drops >= CATCHUP_SEEK_MIN_DROPS {
        return LateFrameAction::DropAndSeekCatchUp;
    }
    LateFrameAction::DropAndContinue
}

/// Maximum distance between the requested scrub position and the `FrameScheduler`'s best
/// available frame before showing an instant `ScrubCache` thumbnail fallback.
const SCRUB_FALLBACK_THRESHOLD_US: Micros = 100_000;

fn should_repaint_on_scrub_transition(was_scrubbing: bool, is_scrubbing: bool) -> bool {
    was_scrubbing && !is_scrubbing
}

fn should_seek_from_slider(
    changed: bool,
    dragged: bool,
    clicked: bool,
    has_focus: bool,
) -> bool {
    changed && (dragged || clicked || has_focus)
}

fn unescape_posix_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn percent_decode_utf8(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn strip_leading_slash_for_windows_drive(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes.len() == 3 || bytes[3] == b'/' || bytes[3] == b'\\')
    {
        &path[1..]
    } else {
        path
    }
}

/// Normalizes a user-pasted file path from Finder, Terminal, PowerShell, or `file://` URLs.
///
/// Preserves existing verbatim paths, strips matching outer quotes, decodes `file://` URLs,
/// unescapes POSIX shell backslashes (e.g. `\ `), and expands leading `~/`.
fn parse_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }
    if Path::new(trimmed).exists() {
        return PathBuf::from(trimmed);
    }

    let (unquoted, was_single_quoted) =
        if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
            (&trimmed[1..trimmed.len() - 1], true)
        } else if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
            (&trimmed[1..trimmed.len() - 1], false)
        } else {
            (trimmed, false)
        };

    let normalized = if let Some(rest) = unquoted.strip_prefix("file://") {
        let stripped = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode_utf8(stripped);
        strip_leading_slash_for_windows_drive(&decoded).to_string()
    } else if !was_single_quoted
        && (cfg!(unix) || unquoted.starts_with('/') || unquoted.starts_with("~/"))
    {
        unescape_posix_path(unquoted)
    } else {
        unquoted.to_string()
    };

    if let Some(rest) = normalized.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
    {
        return PathBuf::from(home).join(rest);
    }

    PathBuf::from(normalized)
}

fn should_use_scrub_thumb_fallback(
    playing: bool,
    is_scrubbing: bool,
    target_pos_us: Micros,
    scheduler_frame_pts_us: Option<Micros>,
) -> bool {
    if playing || !is_scrubbing {
        return false;
    }
    match scheduler_frame_pts_us {
        None => true,
        Some(pts) => {
            (pts as i128 - target_pos_us as i128).abs() > SCRUB_FALLBACK_THRESHOLD_US as i128
        }
    }
}

fn playback_worker_loop(
    mut dec_a: VideoDecoder,
    mut dec_b: Option<VideoDecoder>,
    clock: MasterClock,
    frame_dur_us: Micros,
    shared: &PlaybackShared,
) {
    let mut seen_seek_gen = shared.seek_gen.load(Ordering::Acquire);
    let mut frame_b_cur: Option<Arc<DecodedFrame>> = None;
    let mut last_target_b: Option<Micros> = None;
    let mut next_expected_pts_a: Micros = 0;
    let mut needs_seek = true;
    let mut user_seek_pending = true;
    let mut consecutive_drops: u32 = 0;

    loop {
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }

        if !shared.playing.load(Ordering::Acquire) {
            let mut guard = shared.wake_mutex.lock().unwrap_or_else(|e| e.into_inner());
            while !shared.shutdown.load(Ordering::Acquire)
                && !shared.playing.load(Ordering::Acquire)
            {
                guard = shared.wake_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            needs_seek = true;
            user_seek_pending = true;
            consecutive_drops = 0;
            continue;
        }

        let cur_seek_gen = shared.seek_gen.load(Ordering::Acquire);
        if cur_seek_gen != seen_seek_gen {
            seen_seek_gen = cur_seek_gen;
            needs_seek = true;
            user_seek_pending = true;
            consecutive_drops = 0;
        }

        let did_seek = needs_seek;
        let did_user_seek = needs_seek && user_seek_pending;
        let frame_a = if needs_seek {
            needs_seek = false;
            user_seek_pending = false;
            let target = clock.position_us();
            let res_a = thread::scope(|s| {
                let frame_b_ref = &mut frame_b_cur;
                let last_target_b_ref = &mut last_target_b;
                let handle_b = dec_b.as_mut().map(|db| {
                    let dur_b = db.probe_info().duration_us;
                    let target_b = wrapped_secondary_target(target, dur_b);
                    s.spawn(move || {
                        *frame_b_ref = db.seek_exact(target_b).ok().flatten().map(Arc::new);
                        *last_target_b_ref = Some(target_b);
                    })
                });
                let res_a = dec_a.seek_exact(target);
                if let Some(h) = handle_b {
                    let _ = h.join();
                }
                res_a
            });
            match res_a {
                Ok(Some(f)) => f,
                Ok(None) => {
                    clock.pause();
                    shared.playing.store(false, Ordering::Release);
                    continue;
                }
                Err(err) => {
                    warn!(error = %err, "playback seek failed");
                    continue;
                }
            }
        } else {
            let expected_a = next_expected_pts_a;
            let (res_a, res_b) = thread::scope(|s| {
                let frame_b_ref = &mut frame_b_cur;
                let last_target_b_ref = &mut last_target_b;
                let handle_b = dec_b.as_mut().map(|db| {
                    let dur_b = db.probe_info().duration_us;
                    s.spawn(move || {
                        advance_secondary_with(
                            frame_b_ref,
                            last_target_b_ref,
                            |fb| fb.pts_us,
                            expected_a,
                            dur_b,
                            |op| match op {
                                SecondaryDecodeOp::Next => {
                                    db.next_frame().map(|opt| opt.map(Arc::new))
                                }
                                SecondaryDecodeOp::SeekZero => {
                                    db.seek_exact(0).map(|opt| opt.map(Arc::new))
                                }
                            },
                        )
                    })
                });
                let res_a = dec_a.next_frame();
                let res_b = handle_b.and_then(|h| h.join().ok());
                (res_a, res_b)
            });
            if let Some(Err(err)) = res_b {
                warn!(error = %err, "secondary playback decode failed");
            }
            match res_a {
                Ok(Some(f)) => f,
                Ok(None) => {
                    // Loop seamlessly back to 0 when reaching EOF.
                    clock.seek(0);
                    needs_seek = true;
                    consecutive_drops = 0;
                    continue;
                }
                Err(err) => {
                    warn!(error = %err, "playback decode failed");
                    continue;
                }
            }
        };

        // Advance speculative target by half a frame so integer-microsecond rounding (e.g. 60fps
        // 16666us vs 16667us) never overshoots the actual next PTS and triggers a false wrap seek.
        next_expected_pts_a = frame_a.pts_us.saturating_add((frame_dur_us / 2).max(1));

        // Reconcile secondary track if actual frame_a PTS differed from the parallel target.
        if let Some(ref mut db) = dec_b {
            let dur_b = db.probe_info().duration_us;
            let actual_target_b = wrapped_secondary_target(frame_a.pts_us, dur_b);
            if did_seek
                && last_target_b
                    .is_none_or(|prev| (actual_target_b - prev).abs() > frame_dur_us * 2)
            {
                frame_b_cur = db.seek_exact(actual_target_b).ok().flatten().map(Arc::new);
                last_target_b = Some(actual_target_b);
            } else if last_target_b != Some(actual_target_b)
                && let Err(err) = advance_secondary_with(
                    &mut frame_b_cur,
                    &mut last_target_b,
                    |fb| fb.pts_us,
                    frame_a.pts_us,
                    dur_b,
                    |op| match op {
                        SecondaryDecodeOp::Next => db.next_frame().map(|opt| opt.map(Arc::new)),
                        SecondaryDecodeOp::SeekZero => db.seek_exact(0).map(|opt| opt.map(Arc::new)),
                    },
                )
            {
                warn!(error = %err, "secondary playback reconcile failed");
            }
        }

        while shared.playing.load(Ordering::Acquire)
            && !shared.shutdown.load(Ordering::Acquire)
            && clock.position_us() < frame_a.pts_us
        {
            if shared.seek_gen.load(Ordering::Acquire) != seen_seek_gen {
                break;
            }
            let rem = frame_a.pts_us - clock.position_us();
            if rem > 2_000 {
                thread::sleep(Duration::from_millis(1));
            } else {
                thread::yield_now();
            }
        }

        if shared.seek_gen.load(Ordering::Acquire) != seen_seek_gen {
            continue;
        }

        let mut clock_now = clock.position_us();
        let mut late_us = clock_now - frame_a.pts_us;
        if did_user_seek && late_us > frame_dur_us {
            // Re-sync clock to the landed frame after an initial/user seek so long-GOP seek
            // latency does not immediately trigger a drop-and-seek catch-up loop.
            clock.seek(frame_a.pts_us);
            clock_now = frame_a.pts_us;
            late_us = 0;
        }
        let drift_ms = ((clock_now - frame_a.pts_us).abs() as f64) / 1000.0;

        let mut slot = shared.latest.lock().unwrap_or_else(|e| e.into_inner());
        if did_seek {
            // Always present the frame we just sought to rather than dropping it into a seek loop.
            consecutive_drops = 0;
        } else {
            match classify_late_frame(late_us, frame_dur_us, consecutive_drops) {
                LateFrameAction::Present => {
                    consecutive_drops = 0;
                }
                LateFrameAction::DropAndContinue => {
                    slot.dropped_frames += 1;
                    consecutive_drops += 1;
                    continue;
                }
                LateFrameAction::DropAndSeekCatchUp => {
                    slot.dropped_frames += 1;
                    consecutive_drops += 1;
                    needs_seek = true;
                    continue;
                }
                LateFrameAction::PublishFallback { seek_catchup } => {
                    slot.dropped_frames += 1;
                    consecutive_drops = 0;
                    if seek_catchup {
                        needs_seek = true;
                    }
                }
            }
        }
        slot.last_pts_us = frame_a.pts_us;
        slot.av_drift_ms = drift_ms;
        slot.frame_a = Some(Arc::new(frame_a));
        slot.frame_b = frame_b_cur.clone();
    }
}

enum ExportStatus {
    Idle,
    Running { started: Instant },
    Done(ExportReport),
    HevcUnavailable(String),
    Failed(String),
}

struct ExportJob {
    rx: mpsc::Receiver<Result<ExportReport, ExportError>>,
    handle: Option<JoinHandle<()>>,
}

/// Phase 0 interactive spike viewer using `eframe` + `egui-wgpu` + `GpuCompositor`.
pub struct SpikeApp {
    render_state: egui_wgpu::RenderState,
    compositor: GpuCompositor,
    preview_target: Option<PreviewTexture>,
    scrub_thumb_texture: Option<egui::TextureHandle>,
    scrub_thumb_pts_us: Option<Micros>,
    using_scrub_thumb_fallback: bool,

    clip_a_input: String,
    clip_b_input: String,
    backend: DecodeBackend,
    loaded_a: Option<LoadedClip>,
    loaded_b: Option<LoadedClip>,

    scheduler: Option<FrameScheduler>,
    scrub_cache: Option<ScrubCache>,
    playback_worker: Option<PlaybackWorker>,
    audio_engine: Option<AudioEngine>,
    clock: MasterClock,

    playing: bool,
    is_scrubbing: bool,
    scale_mode: ScaleMode,
    dissolve_opacity: f32,
    selected_look: LookId,
    duration_us: Micros,
    current_pos_us: Micros,

    active_backend_label: String,
    fps_ema: f64,
    last_frame_instant: Option<Instant>,
    last_rendered_pts_a: Option<Micros>,
    last_render_signature: Option<(Micros, Micros, u32, u32, LookId, u32)>,
    presented_frames: u64,
    dropped_frames: u64,
    last_scrub_ms: f64,
    pending_scrub_timing: Option<(Micros, Instant)>,
    av_drift_ms: f64,
    last_render_size: (u32, u32),
    last_effective_scale: PreviewScale,

    export_output_input: String,
    export_codec: ExportCodec,
    export_quality: ExportQuality,
    export_status: ExportStatus,
    export_job: Option<ExportJob>,
    status_message: Option<String>,
}

impl SpikeApp {
    /// Initializes the `eframe` application sharing `cc.wgpu_render_state`'s device and queue.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_clip_a: Option<PathBuf>,
        initial_clip_b: Option<PathBuf>,
        backend: DecodeBackend,
        scale: PreviewScale,
    ) -> anyhow::Result<Self> {
        let render_state = cc
            .wgpu_render_state
            .clone()
            .ok_or_else(|| anyhow::anyhow!("eframe must be configured with the wgpu renderer"))?;

        let compositor = GpuCompositor::new_with_device(
            Arc::new(render_state.device.clone()),
            Arc::new(render_state.queue.clone()),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        )?;

        let scale_mode = match scale {
            PreviewScale::Half => ScaleMode::Auto,
            PreviewScale::Full => ScaleMode::Full,
        };

        let mut app = Self {
            render_state,
            compositor,
            preview_target: None,
            scrub_thumb_texture: None,
            scrub_thumb_pts_us: None,
            using_scrub_thumb_fallback: false,
            clip_a_input: initial_clip_a
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "target/test-fixtures/4k_hevc_8bit_30.mp4".to_string()),
            clip_b_input: initial_clip_b
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            backend,
            loaded_a: None,
            loaded_b: None,
            scheduler: None,
            scrub_cache: None,
            playback_worker: None,
            audio_engine: None,
            clock: MasterClock::new(),
            playing: false,
            is_scrubbing: false,
            scale_mode,
            dissolve_opacity: 0.5,
            selected_look: LookId::None,
            duration_us: 0,
            current_pos_us: 0,
            active_backend_label: format!("{backend:?}"),
            fps_ema: 0.0,
            last_frame_instant: None,
            last_rendered_pts_a: None,
            last_render_signature: None,
            presented_frames: 0,
            dropped_frames: 0,
            last_scrub_ms: 0.0,
            pending_scrub_timing: None,
            av_drift_ms: 0.0,
            last_render_size: (0, 0),
            last_effective_scale: scale,
            export_output_input: "target/spike-export.mp4".to_string(),
            export_codec: ExportCodec::H264,
            export_quality: ExportQuality::High,
            export_status: ExportStatus::Idle,
            export_job: None,
            status_message: Some("Load Clip A (or drag & drop MP4/MOV) to begin.".to_string()),
        };

        if let Some(clip_a) = initial_clip_a {
            app.load_clip_a(&clip_a);
        }
        if let Some(clip_b) = initial_clip_b {
            app.load_clip_b(&clip_b);
        }

        Ok(app)
    }

    fn load_clip_a(&mut self, path: &Path) {
        match load_clip_data(path) {
            Ok(clip) => {
                self.clip_a_input = path.display().to_string();
                self.loaded_a = Some(clip);
                self.rebuild_pipeline();
            }
            Err(err) => {
                self.status_message = Some(format!("Failed to load Clip A: {err}"));
            }
        }
    }

    fn load_clip_b(&mut self, path: &Path) {
        match load_clip_data(path) {
            Ok(clip) => {
                self.clip_b_input = path.display().to_string();
                self.loaded_b = Some(clip);
                self.rebuild_pipeline();
            }
            Err(err) => {
                self.status_message = Some(format!("Failed to load Clip B: {err}"));
            }
        }
    }

    fn clear_clip_b(&mut self) {
        self.clip_b_input.clear();
        self.loaded_b = None;
        self.rebuild_pipeline();
    }

    fn rebuild_pipeline(&mut self) {
        self.playing = false;
        self.clock.pause();
        self.playback_worker = None;
        self.scheduler = None;
        self.scrub_cache = None;
        self.scrub_thumb_texture = None;
        self.scrub_thumb_pts_us = None;
        self.using_scrub_thumb_fallback = false;
        self.audio_engine = None;
        self.last_render_signature = None;
        self.last_rendered_pts_a = None;
        self.presented_frames = 0;
        self.dropped_frames = 0;
        self.fps_ema = 0.0;
        self.av_drift_ms = 0.0;

        let Some(ref clip_a) = self.loaded_a else {
            self.duration_us = 0;
            self.current_pos_us = 0;
            return;
        };

        let mut tracks = vec![ScheduledTrack {
            path: clip_a.path.clone(),
            offset_us: 0,
            backend: self.backend,
        }];
        let mut dur_us = clip_a.probe.duration_us.max(1);

        if let Some(ref clip_b) = self.loaded_b {
            tracks.push(ScheduledTrack {
                path: clip_b.path.clone(),
                offset_us: 0,
                backend: self.backend,
            });
            dur_us = dur_us.max(clip_b.probe.duration_us);
        }

        // Probe the actual active decoder backend so the HUD reports real hardware vs software.
        match VideoDecoder::open(&clip_a.path, self.backend) {
            Ok(dec) => {
                self.active_backend_label = format!("{:?}", dec.active_backend());
            }
            Err(err) => {
                self.status_message = Some(format!("Decoder open error: {err}"));
                return;
            }
        }

        let mut audio_tracks = Vec::new();
        let gain = if self.loaded_b.is_some() { 0.5 } else { 1.0 };
        if !clip_a.audio_samples.is_empty() {
            audio_tracks.push(AudioTrackSource {
                samples_48k_stereo: Arc::clone(&clip_a.audio_samples),
                offset_us: 0,
                source_start_us: 0,
                duration_us: None,
                speed: 1.0,
                gain,
                fade_in_us: 0,
                fade_out_us: 0,
            });
        }
        if let Some(ref clip_b) = self.loaded_b
            && !clip_b.audio_samples.is_empty()
        {
            audio_tracks.push(AudioTrackSource {
                samples_48k_stereo: Arc::clone(&clip_b.audio_samples),
                offset_us: 0,
                source_start_us: 0,
                duration_us: None,
                speed: 1.0,
                gain,
                fade_in_us: 0,
                fade_out_us: 0,
            });
        }

        let engine = AudioEngine::start(audio_tracks);
        self.clock = engine.clock();
        self.clock.seek(0);
        self.audio_engine = Some(engine);

        match FrameScheduler::new(tracks, 24) {
            Ok(sched) => {
                sched.request_scrub(0);
                self.scheduler = Some(sched);
                self.pending_scrub_timing = Some((0, Instant::now()));
            }
            Err(err) => {
                self.status_message = Some(format!("Scheduler init error: {err}"));
            }
        }

        self.scrub_cache = Some(ScrubCache::spawn(clip_a.path.clone(), 12));

        let frame_dur_us = clip_a.probe.fps.frame_duration_us().max(1);
        match PlaybackWorker::spawn(
            clip_a.path.clone(),
            self.loaded_b.as_ref().map(|b| b.path.clone()),
            self.backend,
            self.clock.clone(),
            frame_dur_us,
        ) {
            Ok(worker) => self.playback_worker = Some(worker),
            Err(err) => warn!(error = %err, "playback worker failed to start"),
        }

        self.duration_us = dur_us;
        self.current_pos_us = 0;
        let name_a = clip_a
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("clip");
        let fps_a = f64::from(clip_a.probe.fps.num) / f64::from(clip_a.probe.fps.den.max(1));
        self.status_message = Some(if let Some(ref clip_b) = self.loaded_b {
            let name_b = clip_b
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("clip_b");
            format!(
                "Loaded A: {name_a} ({}x{} @ {fps_a:.2} fps) + B: {name_b} (Cross-Dissolve {:.0}%, backend={})",
                clip_a.probe.width,
                clip_a.probe.height,
                self.dissolve_opacity * 100.0,
                self.active_backend_label
            )
        } else {
            format!(
                "Loaded {name_a} ({}x{} @ {fps_a:.2} fps, backend={})",
                clip_a.probe.width, clip_a.probe.height, self.active_backend_label
            )
        });
    }

    fn toggle_play(&mut self) {
        if self.loaded_a.is_none() {
            return;
        }
        self.playing = !self.playing;
        if self.playing {
            self.clock.seek(self.current_pos_us);
            self.clock.play();
            if let Some(ref worker) = self.playback_worker {
                worker.notify_seek();
                worker.set_playing(true);
            }
        } else {
            self.clock.pause();
            self.current_pos_us = self.clock.position_us().min(self.duration_us);
            if let Some(ref worker) = self.playback_worker {
                worker.set_playing(false);
            }
            if let Some(ref sched) = self.scheduler {
                sched.request_scrub(self.current_pos_us);
                self.pending_scrub_timing = Some((self.current_pos_us, Instant::now()));
            }
        }
    }

    fn request_seek(&mut self, target_us: Micros) {
        let clamped = target_us.clamp(0, self.duration_us.max(0));
        self.current_pos_us = clamped;
        self.clock.seek(clamped);
        if let Some(ref worker) = self.playback_worker {
            worker.notify_seek();
        }
        if let Some(ref sched) = self.scheduler {
            sched.request_scrub(clamped);
            self.pending_scrub_timing = Some((clamped, Instant::now()));
        }
    }

    fn ensure_preview_texture(&mut self, width: u32, height: u32) -> &wgpu::TextureView {
        let needs_recreate = self
            .preview_target
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height);

        if needs_recreate {
            let texture = self
                .render_state
                .device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("spike-app-preview-texture"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let mut renderer = self.render_state.renderer.write();
            let id = match self.preview_target.take() {
                Some(old) => {
                    renderer.update_egui_texture_from_wgpu_texture(
                        &self.render_state.device,
                        &view,
                        wgpu::FilterMode::Linear,
                        old.id,
                    );
                    old.id
                }
                None => renderer.register_native_texture(
                    &self.render_state.device,
                    &view,
                    wgpu::FilterMode::Linear,
                ),
            };
            self.preview_target = Some(PreviewTexture {
                texture,
                view,
                id,
                width,
                height,
            });
            self.last_render_signature = None;
        }

        &self
            .preview_target
            .as_ref()
            .expect("preview texture created")
            .view
    }

    fn upload_scrub_thumb(&mut self, ctx: &egui::Context, thumb: &ScrubThumb) {
        if self.scrub_thumb_pts_us == Some(thumb.pts_us) && self.scrub_thumb_texture.is_some() {
            return;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [thumb.width as usize, thumb.height as usize],
            &thumb.rgba,
        );
        match self.scrub_thumb_texture.as_mut() {
            Some(handle) => handle.set(image, egui::TextureOptions::LINEAR),
            None => {
                let handle = ctx.load_texture(
                    "spike-app-scrub-thumb",
                    image,
                    egui::TextureOptions::LINEAR,
                );
                self.scrub_thumb_texture = Some(handle);
            }
        }
        self.scrub_thumb_pts_us = Some(thumb.pts_us);
    }

    fn render_preview_if_ready(&mut self, ctx: &egui::Context) {
        let Some(ref clip_a) = self.loaded_a else {
            return;
        };

        let effective_scale = self.scale_mode.resolve(self.playing, self.is_scrubbing);
        self.last_effective_scale = effective_scale;
        let (target_w, target_h) =
            effective_scale.target_size(clip_a.probe.width.max(1), clip_a.probe.height.max(1));
        self.last_render_size = (target_w, target_h);

        let (frame_a_opt, frame_b_opt) = if self.playing {
            if let Some(ref worker) = self.playback_worker {
                let (fa, fb, _pts, dropped, drift_ms) = worker.latest();
                self.dropped_frames = dropped;
                self.av_drift_ms = drift_ms;
                (fa, fb)
            } else {
                (None, None)
            }
        } else if let Some(ref sched) = self.scheduler {
            let frames = sched.current_frames(self.current_pos_us);
            let fa = frames.first().and_then(|o| o.clone());
            let fb = frames.get(1).and_then(|o| o.clone());
            (fa, fb)
        } else {
            (None, None)
        };

        if should_use_scrub_thumb_fallback(
            self.playing,
            self.is_scrubbing,
            self.current_pos_us,
            frame_a_opt.as_ref().map(|f| f.pts_us),
        ) && let Some(thumb) = self
            .scrub_cache
            .as_ref()
            .and_then(|cache| cache.nearest(self.current_pos_us))
            && thumb.width > 0
            && thumb.height > 0
            && thumb.rgba.len() == (thumb.width as usize) * (thumb.height as usize) * 4
        {
            self.upload_scrub_thumb(ctx, &thumb);
            self.using_scrub_thumb_fallback = true;
            return;
        }
        self.using_scrub_thumb_fallback = false;

        let Some(frame_a) = frame_a_opt else {
            return;
        };

        if let Some((target_us, requested_at)) = self.pending_scrub_timing
            && (frame_a.pts_us - target_us).abs() <= clip_a.probe.fps.frame_duration_us().max(50_000)
        {
            self.last_scrub_ms = requested_at.elapsed().as_secs_f64() * 1000.0;
            self.pending_scrub_timing = None;
        }

        let opacity_bits = self.dissolve_opacity.to_bits();
        let pts_b = frame_b_opt.as_ref().map(|f| f.pts_us).unwrap_or(-1);
        let sig = (
            frame_a.pts_us,
            pts_b,
            target_w,
            target_h,
            self.selected_look,
            opacity_bits,
        );

        let needs_texture = self
            .preview_target
            .as_ref()
            .is_none_or(|t| t.width != target_w || t.height != target_h);

        if !needs_texture && self.last_render_signature == Some(sig) {
            return;
        }

        let mut layers = Vec::with_capacity(2);
        layers.push(CompositeLayer {
            frame: &frame_a,
            opacity: 1.0,
            look: self.selected_look,
        });
        if let Some(ref frame_b) = frame_b_opt
            && self.dissolve_opacity > 0.001
        {
            layers.push(CompositeLayer {
                frame: frame_b,
                opacity: self.dissolve_opacity,
                look: self.selected_look,
            });
        }

        let _ = self.ensure_preview_texture(target_w, target_h);
        if let Some(ref target) = self.preview_target {
            if let Err(err) =
                self.compositor
                    .render_to_texture(&target.view, target_w, target_h, &layers)
            {
                error!(error = %err, "preview render_to_texture failed");
                return;
            }
            let _ = &target.texture;
        }

        self.last_render_signature = Some(sig);

        let now = Instant::now();
        if self.last_rendered_pts_a != Some(frame_a.pts_us) {
            if let Some(prev) = self.last_frame_instant {
                let dt = now.duration_since(prev).as_secs_f64();
                if dt > 0.0005 && dt < 1.0 {
                    let inst_fps = 1.0 / dt;
                    self.fps_ema = if self.fps_ema <= 0.0 {
                        inst_fps
                    } else {
                        0.85 * self.fps_ema + 0.15 * inst_fps
                    };
                }
            }
            self.last_frame_instant = Some(now);
            self.last_rendered_pts_a = Some(frame_a.pts_us);
            self.presented_frames += 1;
        }
    }

    fn poll_export_job(&mut self) {
        let Some(ref job) = self.export_job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(Ok(report)) => {
                self.export_status = ExportStatus::Done(report);
                if let Some(mut finished) = self.export_job.take()
                    && let Some(h) = finished.handle.take()
                {
                    let _ = h.join();
                }
            }
            Ok(Err(ExportError::HevcHardwareUnavailable(detail))) => {
                self.export_status = ExportStatus::HevcUnavailable(detail);
                if let Some(mut finished) = self.export_job.take()
                    && let Some(h) = finished.handle.take()
                {
                    let _ = h.join();
                }
            }
            Ok(Err(err)) => {
                self.export_status = ExportStatus::Failed(err.to_string());
                if let Some(mut finished) = self.export_job.take()
                    && let Some(h) = finished.handle.take()
                {
                    let _ = h.join();
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.export_status =
                    ExportStatus::Failed("export worker terminated unexpectedly".to_string());
                self.export_job = None;
            }
        }
    }

    fn start_export(&mut self) {
        if matches!(self.export_status, ExportStatus::Running { .. }) {
            return;
        }
        let Some(ref clip_a) = self.loaded_a else {
            self.export_status = ExportStatus::Failed("Load Clip A before exporting.".to_string());
            return;
        };

        let out_path = parse_user_path(&self.export_output_input);
        let width = clip_a.probe.width.max(2);
        let height = clip_a.probe.height.max(2);
        let fps = if clip_a.probe.fps.num > 0 && clip_a.probe.fps.den > 0 {
            clip_a.probe.fps
        } else {
            FrameRate { num: 30, den: 1 }
        };

        let config = ExportConfig {
            output_path: out_path,
            width,
            height,
            fps,
            codec: self.export_codec,
            quality: self.export_quality,
            start_us: 0,
            end_us: self.duration_us.max(fps.frame_duration_us().max(1)),
        };

        let mut audio_tracks = Vec::new();
        let gain = if self.loaded_b.is_some() { 0.5 } else { 1.0 };
        if !clip_a.audio_samples.is_empty() {
            audio_tracks.push(AudioTrackSource {
                samples_48k_stereo: Arc::clone(&clip_a.audio_samples),
                offset_us: 0,
                source_start_us: 0,
                duration_us: None,
                speed: 1.0,
                gain,
                fade_in_us: 0,
                fade_out_us: 0,
            });
        }
        if let Some(ref clip_b) = self.loaded_b
            && !clip_b.audio_samples.is_empty()
        {
            audio_tracks.push(AudioTrackSource {
                samples_48k_stereo: Arc::clone(&clip_b.audio_samples),
                offset_us: 0,
                source_start_us: 0,
                duration_us: None,
                speed: 1.0,
                gain,
                fade_in_us: 0,
                fade_out_us: 0,
            });
        }

        let path_a = clip_a.path.clone();
        let path_b = self.loaded_b.as_ref().map(|b| b.path.clone());
        let backend = self.backend;
        let look = self.selected_look;
        let dissolve_opacity = self.dissolve_opacity;

        let (tx, rx) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("spike-export-worker".to_string())
            .spawn(move || {
                let result = run_export_job(
                    &config,
                    &audio_tracks,
                    &path_a,
                    path_b.as_deref(),
                    backend,
                    look,
                    dissolve_opacity,
                );
                let _ = tx.send(result);
            })
            .ok();

        self.export_status = ExportStatus::Running {
            started: Instant::now(),
        };
        self.export_job = Some(ExportJob { rx, handle });
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = ctx
            .input(|i| i.raw.dropped_files.clone())
            .into_iter()
            .filter_map(|file| file.path)
            .collect();
        if paths.is_empty() {
            return;
        }
        if paths.len() >= 2 {
            self.load_clip_a(&paths[0]);
            self.load_clip_b(&paths[1]);
        } else {
            // Dropping a single file replaces Clip A and clears any previous Clip B so
            // switching test videos never silently cross-dissolves two 4K streams.
            self.loaded_b = None;
            self.clip_b_input.clear();
            self.load_clip_a(&paths[0]);
        }
    }
}

impl eframe::App for SpikeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_dropped_files(ctx);
        self.poll_export_job();

        if self.playing {
            let dur = self.duration_us.max(1);
            let pos = self.clock.position_us();
            if pos >= dur {
                self.clock.seek(0);
                self.current_pos_us = 0;
                if let Some(ref worker) = self.playback_worker {
                    worker.notify_seek();
                }
            } else {
                self.current_pos_us = pos;
            }
            ctx.request_repaint();
        } else if self.pending_scrub_timing.is_some()
            || self.is_scrubbing
            || self.using_scrub_thumb_fallback
            || matches!(self.export_status, ExportStatus::Running { .. })
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        self.render_preview_if_ready(ctx);

        egui::TopBottomPanel::top("top_controls").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("CollieCut Phase 0 Spike");
                ui.separator();

                ui.label("Clip A:");
                let edit_a = ui.add(
                    egui::TextEdit::singleline(&mut self.clip_a_input)
                        .desired_width(240.0)
                        .hint_text("Path to Clip A (.mp4/.mov)"),
                );
                let enter_a =
                    edit_a.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Load A").clicked() || enter_a {
                    let path = parse_user_path(&self.clip_a_input);
                    self.load_clip_a(&path);
                }

                ui.label("Clip B:");
                let edit_b = ui.add(
                    egui::TextEdit::singleline(&mut self.clip_b_input)
                        .desired_width(200.0)
                        .hint_text("Optional Clip B"),
                );
                let enter_b =
                    edit_b.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Load B").clicked() || enter_b {
                    let path = parse_user_path(&self.clip_b_input);
                    self.load_clip_b(&path);
                }
                if self.loaded_b.is_some() && ui.button("Clear B").clicked() {
                    self.clear_clip_b();
                }
            });

            ui.horizontal_wrapped(|ui| {
                ui.label("Look:");
                egui::ComboBox::from_id_salt("look_selector")
                    .selected_text(self.selected_look.display_name())
                    .show_ui(ui, |ui| {
                        for look in LookId::ALL {
                            ui.selectable_value(
                                &mut self.selected_look,
                                look,
                                look.display_name(),
                            );
                        }
                    });

                ui.separator();
                ui.add_enabled(
                    self.loaded_b.is_some(),
                    egui::Slider::new(&mut self.dissolve_opacity, 0.0..=1.0)
                        .text("Cross-Dissolve"),
                );

                ui.separator();
                ui.label("Scale:");
                egui::ComboBox::from_id_salt("scale_selector")
                    .selected_text(self.scale_mode.label())
                    .show_ui(ui, |ui| {
                        for mode in [ScaleMode::Auto, ScaleMode::Half, ScaleMode::Full] {
                            ui.selectable_value(&mut self.scale_mode, mode, mode.label());
                        }
                    });

                ui.separator();
                ui.label("Decode:");
                let mut backend_changed = false;
                egui::ComboBox::from_id_salt("backend_selector")
                    .selected_text(format!("{:?}", self.backend))
                    .show_ui(ui, |ui| {
                        for b in [
                            DecodeBackend::Auto,
                            DecodeBackend::VideoToolbox,
                            DecodeBackend::Qsv,
                            DecodeBackend::D3d11va,
                            DecodeBackend::Vaapi,
                            DecodeBackend::Cuda,
                            DecodeBackend::Software,
                        ] {
                            if ui
                                .selectable_value(&mut self.backend, b, format!("{b:?}"))
                                .clicked()
                            {
                                backend_changed = true;
                            }
                        }
                    });
                if backend_changed && self.loaded_a.is_some() {
                    self.rebuild_pipeline();
                }
            });
        });

        egui::TopBottomPanel::bottom("transport_and_export").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let play_label = if self.playing { "Pause" } else { "Play" };
                if ui.button(play_label).clicked() {
                    self.toggle_play();
                }
                if ui.button("|<").clicked() {
                    self.request_seek(0);
                }

                let dur_secs = (self.duration_us as f64) / (MICROS_PER_SEC as f64);
                let mut pos_secs = (self.current_pos_us as f64) / (MICROS_PER_SEC as f64);
                let slider_resp = ui.add(
                    egui::Slider::new(&mut pos_secs, 0.0..=dur_secs.max(0.01))
                        .show_value(false)
                        .clamping(egui::SliderClamping::Edits),
                );
                let was_scrubbing = self.is_scrubbing;
                self.is_scrubbing = slider_resp.dragged();
                if should_repaint_on_scrub_transition(was_scrubbing, self.is_scrubbing) {
                    ctx.request_repaint();
                }
                if should_seek_from_slider(
                    slider_resp.changed(),
                    slider_resp.dragged(),
                    slider_resp.clicked(),
                    slider_resp.has_focus(),
                ) {
                    let target_us = (pos_secs * (MICROS_PER_SEC as f64)).round() as Micros;
                    self.request_seek(target_us);
                }
                ui.monospace(format!("{pos_secs:05.2}s / {dur_secs:05.2}s"));
            });

            ui.separator();

            ui.horizontal_wrapped(|ui| {
                ui.label("Export:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.export_output_input).desired_width(210.0),
                );
                for (codec, label, ext) in [
                    (ExportCodec::H264, "H.264 MP4", "mp4"),
                    (ExportCodec::Hevc, "HEVC MP4", "mp4"),
                    (ExportCodec::Wav, "WAV 48k", "wav"),
                ] {
                    if ui
                        .selectable_value(&mut self.export_codec, codec, label)
                        .clicked()
                    {
                        let p = PathBuf::from(&self.export_output_input);
                        self.export_output_input = p.with_extension(ext).display().to_string();
                    }
                }
                ui.selectable_value(&mut self.export_quality, ExportQuality::High, "High");
                ui.selectable_value(&mut self.export_quality, ExportQuality::Web, "Web");

                let is_running = matches!(self.export_status, ExportStatus::Running { .. });
                if ui
                    .add_enabled(!is_running && self.loaded_a.is_some(), egui::Button::new("Export"))
                    .clicked()
                {
                    self.start_export();
                }

                match &self.export_status {
                    ExportStatus::Idle => {}
                    ExportStatus::Running { started } => {
                        ui.spinner();
                        ui.label(format!("Exporting... {:.1}s", started.elapsed().as_secs_f32()));
                    }
                    ExportStatus::Done(report) => {
                        ui.colored_label(
                            egui::Color32::LIGHT_GREEN,
                            format!(
                                "Done ({}, {} frames, {:.2} MB)",
                                report.encoder_name,
                                report.frames_written,
                                (report.output_bytes as f64) / (1024.0 * 1024.0)
                            ),
                        );
                    }
                    ExportStatus::HevcUnavailable(detail) => {
                        ui.colored_label(
                            egui::Color32::YELLOW,
                            format!(
                                "Hardware HEVC unavailable ({detail}). Fall back to H.264?"
                            ),
                        );
                        if ui.button("Use H.264").clicked() {
                            self.export_codec = ExportCodec::H264;
                            let p = PathBuf::from(&self.export_output_input);
                            self.export_output_input = p.with_extension("mp4").display().to_string();
                            self.export_status = ExportStatus::Idle;
                        }
                    }
                    ExportStatus::Failed(err) => {
                        ui.colored_label(egui::Color32::LIGHT_RED, format!("Export error: {err}"));
                    }
                }
            });

            if let Some(ref msg) = self.status_message {
                ui.small(msg);
            }
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let avail = ui.available_size();
            let active_preview: Option<(egui::TextureId, f32, f32, bool)> = if self
                .using_scrub_thumb_fallback
                && let Some(ref thumb_tex) = self.scrub_thumb_texture
            {
                let sz = thumb_tex.size_vec2();
                Some((thumb_tex.id(), sz.x, sz.y, true))
            } else if let Some(ref preview) = self.preview_target {
                Some((preview.id, preview.width as f32, preview.height as f32, false))
            } else if let Some(ref thumb_tex) = self.scrub_thumb_texture {
                let sz = thumb_tex.size_vec2();
                Some((thumb_tex.id(), sz.x, sz.y, true))
            } else {
                None
            };

            if let Some((tex_id, tex_w, tex_h, is_thumb_fallback)) = active_preview {
                let scale = (avail.x / tex_w.max(1.0))
                    .min(avail.y / tex_h.max(1.0))
                    .max(0.1);
                let display_size = egui::vec2(tex_w * scale, tex_h * scale);
                let response = ui.centered_and_justified(|ui| {
                    ui.image((tex_id, display_size))
                });

                // Live telemetry HUD overlay in top-left of preview area.
                let hud_pos = response.response.rect.min + egui::vec2(12.0, 12.0);
                egui::Area::new(egui::Id::new("telemetry_hud"))
                    .fixed_pos(hud_pos)
                    .interactable(false)
                    .show(ctx, |ui| {
                        egui::Frame::NONE
                            .fill(egui::Color32::from_black_alpha(180))
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                let total = self.presented_frames + self.dropped_frames;
                                let drop_pct = if total > 0 {
                                    (self.dropped_frames as f64) * 100.0 / (total as f64)
                                } else {
                                    0.0
                                };
                                ui.monospace(format!("Backend: {}", self.active_backend_label));
                                if is_thumb_fallback {
                                    ui.monospace(format!(
                                        "Scale: ScrubThumb ({}x{})",
                                        tex_w as u32, tex_h as u32
                                    ));
                                } else {
                                    ui.monospace(format!(
                                        "Scale: {:?} ({}x{})",
                                        self.last_effective_scale,
                                        self.last_render_size.0,
                                        self.last_render_size.1
                                    ));
                                }
                                ui.monospace(format!(
                                    "FPS: {:.1} | Drop: {:.1}%",
                                    self.fps_ema, drop_pct
                                ));
                                ui.monospace(format!(
                                    "Scrub: {:.1} ms | Drift: {:.1} ms",
                                    self.last_scrub_ms, self.av_drift_ms
                                ));
                                if let Some(ref cache) = self.scrub_cache {
                                    ui.monospace(format!("Thumbs: {}/12", cache.ready_count()));
                                }
                                if self.loaded_b.is_some() {
                                    ui.monospace(format!(
                                        "Layers: A + B (Dissolve {:.0}%)",
                                        self.dissolve_opacity * 100.0
                                    ));
                                }
                            });
                    });
            } else {
                ui.centered_and_justified(|ui| {
                    ui.heading("Drop an MP4/MOV file here or enter a path above and click Load A");
                });
            }
        });
    }

    fn on_exit(&mut self) {
        self.playing = false;
        self.clock.pause();
        self.playback_worker = None;
        self.scheduler = None;
        self.scrub_cache = None;
        self.scrub_thumb_texture = None;
        self.scrub_thumb_pts_us = None;
        self.using_scrub_thumb_fallback = false;
        self.audio_engine = None;

        if let Some(mut job) = self.export_job.take()
            && let Some(h) = job.handle.take()
        {
            let _ = h.join();
        }

        if let Some(preview) = self.preview_target.take() {
            self.render_state.renderer.write().free_texture(&preview.id);
        }
        info!("SpikeApp exited cleanly");
    }
}

fn load_clip_data(path: &Path) -> anyhow::Result<LoadedClip> {
    let probe = probe_file(path)?;
    let audio_samples = Arc::new(decode_audio_48k_stereo(path)?);
    Ok(LoadedClip {
        path: path.to_path_buf(),
        probe,
        audio_samples,
    })
}

struct SequentialExportReader {
    decoder: VideoDecoder,
    current: Option<DecodedFrame>,
    next: Option<DecodedFrame>,
}

impl SequentialExportReader {
    fn open(path: &Path, backend: DecodeBackend) -> Result<Self, ExportError> {
        let decoder =
            VideoDecoder::open(path, backend).map_err(|e| ExportError::EncodeFailed(e.to_string()))?;
        Ok(Self {
            decoder,
            current: None,
            next: None,
        })
    }

    fn frame_at(&mut self, target_us: Micros) -> Result<Option<&DecodedFrame>, ExportError> {
        if self.current.is_none() {
            self.current = self
                .decoder
                .seek_exact(target_us)
                .map_err(|e| ExportError::EncodeFailed(e.to_string()))?;
            self.next = self
                .decoder
                .next_frame()
                .map_err(|e| ExportError::EncodeFailed(e.to_string()))?;
            return Ok(self.current.as_ref());
        }

        while let Some(ref nxt) = self.next {
            if nxt.pts_us <= target_us {
                self.current = self.next.take();
                self.next = self
                    .decoder
                    .next_frame()
                    .map_err(|e| ExportError::EncodeFailed(e.to_string()))?;
            } else {
                break;
            }
        }

        Ok(self.current.as_ref())
    }
}

fn run_export_job(
    config: &ExportConfig,
    audio_tracks: &[AudioTrackSource],
    path_a: &Path,
    path_b: Option<&Path>,
    backend: DecodeBackend,
    look: LookId,
    dissolve_opacity: f32,
) -> Result<ExportReport, ExportError> {
    if config.codec == ExportCodec::Wav {
        return export_clip(config, audio_tracks, |_| Ok(Vec::new()));
    }

    let mut compositor =
        GpuCompositor::new_headless().map_err(|e| ExportError::EncodeFailed(e.to_string()))?;
    let mut reader_a = SequentialExportReader::open(path_a, backend)?;
    let mut reader_b = match path_b {
        Some(pb) => Some(SequentialExportReader::open(pb, backend)?),
        None => None,
    };

    export_clip(config, audio_tracks, |t_us| {
        let frame_a = reader_a
            .frame_at(t_us)?
            .ok_or_else(|| ExportError::EncodeFailed("no video frame available for export".to_string()))?;
        let frame_b = match reader_b.as_mut() {
            Some(rb) => rb.frame_at(t_us)?,
            None => None,
        };
        let mut layers = Vec::with_capacity(2);
        layers.push(CompositeLayer {
            frame: frame_a,
            opacity: 1.0,
            look,
        });
        if let Some(fb) = frame_b
            && dissolve_opacity > 0.001
        {
            layers.push(CompositeLayer {
                frame: fb,
                opacity: dissolve_opacity,
                look,
            });
        }
        compositor
            .render_offscreen_rgba(config.width, config.height, &layers)
            .map_err(|e| ExportError::EncodeFailed(e.to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_mode_auto_switches_between_half_and_full() {
        assert_eq!(ScaleMode::Auto.resolve(true, false), PreviewScale::Half);
        assert_eq!(ScaleMode::Auto.resolve(false, true), PreviewScale::Half);
        assert_eq!(ScaleMode::Auto.resolve(false, false), PreviewScale::Full);
        assert_eq!(ScaleMode::Half.resolve(false, false), PreviewScale::Half);
        assert_eq!(ScaleMode::Full.resolve(true, true), PreviewScale::Full);
    }

    #[test]
    fn scrub_release_triggers_repaint_for_full_resolution_settle() {
        assert!(should_repaint_on_scrub_transition(true, false));
        assert!(!should_repaint_on_scrub_transition(false, true));
        assert!(!should_repaint_on_scrub_transition(true, true));
        assert!(!should_repaint_on_scrub_transition(false, false));
    }

    #[test]
    fn scrub_thumb_fallback_activates_while_scrubbing_until_scheduler_resolves_target() {
        // Never use thumb fallback while playing or idle.
        assert!(!should_use_scrub_thumb_fallback(true, true, 1_000_000, None));
        assert!(!should_use_scrub_thumb_fallback(false, false, 1_000_000, None));

        // While scrubbing, fall back when scheduler has no frame yet or is > 100 ms away.
        assert!(should_use_scrub_thumb_fallback(false, true, 1_000_000, None));
        assert!(should_use_scrub_thumb_fallback(
            false,
            true,
            1_000_000,
            Some(850_000)
        ));
        assert!(should_use_scrub_thumb_fallback(
            false,
            true,
            1_000_000,
            Some(1_100_001)
        ));

        // Once scheduler resolves a frame within 100 ms, swap cleanly back to wgpu frame.
        assert!(!should_use_scrub_thumb_fallback(
            false,
            true,
            1_000_000,
            Some(900_000)
        ));
        assert!(!should_use_scrub_thumb_fallback(
            false,
            true,
            1_000_000,
            Some(1_033_333)
        ));
    }

    #[test]
    fn late_frame_catchup_drops_seeks_and_prevents_indefinite_freeze() {
        let dur = 33_333;
        assert_eq!(classify_late_frame(0, dur, 0), LateFrameAction::Present);
        assert_eq!(classify_late_frame(dur, dur, 3), LateFrameAction::Present);

        // Brief jitter drops without seeking right away.
        assert_eq!(
            classify_late_frame(dur + 1, dur, 0),
            LateFrameAction::DropAndContinue
        );
        assert_eq!(
            classify_late_frame(dur * 3, dur, 1),
            LateFrameAction::DropAndContinue
        );

        // Sustained >2-frame lag triggers a forward seek catch-up.
        assert_eq!(
            classify_late_frame(dur * 3, dur, CATCHUP_SEEK_MIN_DROPS),
            LateFrameAction::DropAndSeekCatchUp
        );

        // Reaching max silent drops publishes the latest decoded frame so preview never freezes.
        assert_eq!(
            classify_late_frame(dur + 5_000, dur, CATCHUP_MAX_SILENT_DROPS),
            LateFrameAction::PublishFallback { seek_catchup: false }
        );
        assert_eq!(
            classify_late_frame(dur * 3, dur, CATCHUP_MAX_SILENT_DROPS),
            LateFrameAction::PublishFallback { seek_catchup: true }
        );
    }

    #[test]
    fn slider_seek_ignores_programmatic_changed_without_user_interaction() {
        // egui Slider::Always clamping/step_by can set changed()=true on programmatic playback values;
        // we must NEVER trigger request_seek unless the user interacted with the slider.
        assert!(!should_seek_from_slider(true, false, false, false));
        assert!(!should_seek_from_slider(false, true, false, false));
        assert!(should_seek_from_slider(true, true, false, false));
        assert!(should_seek_from_slider(true, false, true, false));
        assert!(should_seek_from_slider(true, false, false, true));
    }

    #[test]
    fn parse_user_path_handles_spaces_shell_escapes_quotes_and_file_urls() {
        assert_eq!(
            parse_user_path("/Users/weiwu/Downloads/Test Jellyfin 4K AVC 150M.mp4"),
            PathBuf::from("/Users/weiwu/Downloads/Test Jellyfin 4K AVC 150M.mp4")
        );
        assert_eq!(
            parse_user_path(r"  /Users/weiwu/Downloads/Test\ Jellyfin\ 4K\ \(HDR\)\ 150M.mp4  "),
            PathBuf::from("/Users/weiwu/Downloads/Test Jellyfin 4K (HDR) 150M.mp4")
        );
        assert_eq!(
            parse_user_path("'/Users/weiwu/Downloads/Test Jellyfin 4K.mp4'"),
            PathBuf::from("/Users/weiwu/Downloads/Test Jellyfin 4K.mp4")
        );
        assert_eq!(
            parse_user_path("\"/Users/weiwu/Downloads/Test Jellyfin 4K.mp4\""),
            PathBuf::from("/Users/weiwu/Downloads/Test Jellyfin 4K.mp4")
        );
        assert_eq!(
            parse_user_path("file:///Users/weiwu/Downloads/Test%20Jellyfin%204K%20%E6%B5%8B%E8%AF%95.mp4"),
            PathBuf::from("/Users/weiwu/Downloads/Test Jellyfin 4K 测试.mp4")
        );
        assert_eq!(
            parse_user_path("file:///C:/Users/weiwu/clip%20%E4%B8%AD%E6%96%87.mp4"),
            PathBuf::from("C:/Users/weiwu/clip 中文.mp4")
        );
        assert_eq!(
            parse_user_path("file://localhost/D:/Videos/test.mov"),
            PathBuf::from("D:/Videos/test.mov")
        );
    }
}
