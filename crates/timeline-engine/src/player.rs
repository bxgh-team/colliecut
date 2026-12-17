use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use audio_engine::{
    AudioEngine, AudioMeters, AudioTrackSource, MasterClock, StereoLevels, render_clip_pcm_48k,
};
use media_engine::DecodeBackend;
use project_model::{AssetId, Project, time::Micros};
use tracing::warn;

use crate::{ResolvedFrame, TimelineDecoderPool};

/// Live playback and scrub telemetry snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackTelemetry {
    pub backend: Option<DecodeBackend>,
    pub dropped_frames: u64,
    pub av_drift_ms: f64,
    pub last_scrub_ms: f64,
    pub stereo_levels: StereoLevels,
}

impl Default for PlaybackTelemetry {
    fn default() -> Self {
        Self {
            backend: None,
            dropped_frames: 0,
            av_drift_ms: 0.0,
            last_scrub_ms: 0.0,
            stereo_levels: StereoLevels::default(),
        }
    }
}

/// Builds `audio-engine` mix tracks from a [`Project`]'s audible audio clips and pre-decoded PCM buffers,
/// pre-rendering reversed and speed-ramped clips off the RT audio thread for glitch-free playback.
pub fn build_audio_tracks_from_project(
    project: &Project,
    audio_pcm_map: &HashMap<AssetId, Arc<Vec<f32>>>,
) -> Vec<AudioTrackSource> {
    let mut tracks = Vec::new();
    for clip in project.audible_audio_clips() {
        let Some(pcm) = audio_pcm_map.get(&clip.asset_id) else {
            continue;
        };
        if pcm.is_empty() || clip.duration_us <= 0 || clip.gain_linear <= 0.0 {
            continue;
        }
        let vol_kf = project
            .clip(&clip.clip_id)
            .and_then(|c| c.keyframes.as_ref())
            .map(|k| &k.volume_db)
            .filter(|t| !t.is_empty());

        if clip.reversed || clip.speed_ramp.is_some() || vol_kf.is_some() {
            let mut warped = render_clip_pcm_48k(
                pcm,
                clip.source_start_us,
                clip.duration_us,
                clip.speed,
                clip.speed_ramp,
                clip.reversed,
            );
            if warped.is_empty() {
                continue;
            }
            if let Some(vkf) = vol_kf {
                let total_frames = warped.len() / 2;
                for frame_idx in 0..total_frames {
                    let local_us = ((frame_idx as i128) * 1_000_000 / 48_000) as Micros;
                    if let Some(db) = vkf.evaluate(local_us) {
                        let mult = project_model::db_to_linear(db);
                        warped[frame_idx * 2] *= mult;
                        warped[frame_idx * 2 + 1] *= mult;
                    }
                }
            }
            tracks.push(AudioTrackSource {
                samples_48k_stereo: Arc::new(warped),
                offset_us: clip.start_us,
                source_start_us: 0,
                duration_us: Some(clip.duration_us),
                speed: 1.0,
                gain: clip.gain_linear,
                fade_in_us: clip.fade_in_us,
                fade_out_us: clip.fade_out_us,
            });
        } else {
            tracks.push(AudioTrackSource {
                samples_48k_stereo: Arc::clone(pcm),
                offset_us: clip.start_us,
                source_start_us: clip.source_start_us,
                duration_us: Some(clip.duration_us),
                speed: clip.speed,
                gain: clip.gain_linear,
                fade_in_us: clip.fade_in_us,
                fade_out_us: clip.fade_out_us,
            });
        }
    }
    tracks
}

struct ControlState {
    project: Arc<Project>,
    render_w: u32,
    render_h: u32,
    backend: DecodeBackend,
    scrub_requested_at: Instant,
}

struct LatestOutput {
    frame: Option<Arc<ResolvedFrame>>,
    telemetry: PlaybackTelemetry,
}

struct PlayerShared {
    playing: AtomicBool,
    shutdown: AtomicBool,
    use_proxies: AtomicBool,
    seek_gen: AtomicU64,
    project_gen: AtomicU64,
    config_gen: AtomicU64,
    wake_mutex: Mutex<()>,
    wake_cv: Condvar,
    control: Mutex<ControlState>,
    output: Mutex<LatestOutput>,
}

impl PlayerShared {
    fn notify(&self) {
        let _guard = self.wake_mutex.lock().unwrap_or_else(|e| e.into_inner());
        self.wake_cv.notify_all();
    }
}

/// Background multi-clip timeline playback and scrub controller driven by [`MasterClock`].
pub struct TimelinePlaybackController {
    audio_engine: AudioEngine,
    clock: MasterClock,
    shared: Arc<PlayerShared>,
    worker: Option<JoinHandle<()>>,
}

impl TimelinePlaybackController {
    /// Creates and starts a background playback/scrub controller for `project`.
    pub fn new(
        project: Arc<Project>,
        audio_pcm_map: HashMap<AssetId, Arc<Vec<f32>>>,
        backend: DecodeBackend,
    ) -> Self {
        let initial_tracks = build_audio_tracks_from_project(&project, &audio_pcm_map);
        let audio_engine = AudioEngine::start(initial_tracks);
        let clock = audio_engine.clock();

        let render_w = project.width.max(1);
        let render_h = project.height.max(1);

        let shared = Arc::new(PlayerShared {
            playing: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            use_proxies: AtomicBool::new(false),
            seek_gen: AtomicU64::new(1), // Trigger initial frame resolution at t=0.
            project_gen: AtomicU64::new(1),
            config_gen: AtomicU64::new(0),
            wake_mutex: Mutex::new(()),
            wake_cv: Condvar::new(),
            control: Mutex::new(ControlState {
                project,
                render_w,
                render_h,
                backend,
                scrub_requested_at: Instant::now(),
            }),
            output: Mutex::new(LatestOutput {
                frame: None,
                telemetry: PlaybackTelemetry::default(),
            }),
        });

        let worker_shared = Arc::clone(&shared);
        let worker_clock = clock.clone();
        let worker = thread::Builder::new()
            .name("timeline-playback-worker".to_string())
            .spawn(move || {
                playback_worker_loop(worker_shared, worker_clock, backend);
            })
            .expect("failed to spawn timeline-playback-worker thread");

        Self {
            audio_engine,
            clock,
            shared,
            worker: Some(worker),
        }
    }

    /// Hot-swaps the active project and audio PCM buffers, rebuilding audio mix tracks smoothly
    /// without freezing the UI or reopening the audio device.
    pub fn set_project(
        &self,
        project: Arc<Project>,
        audio_pcm_map: HashMap<AssetId, Arc<Vec<f32>>>,
    ) {
        let new_tracks = build_audio_tracks_from_project(&project, &audio_pcm_map);
        self.audio_engine.set_tracks(new_tracks);
        {
            let mut ctrl = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
            ctrl.project = project;
            ctrl.scrub_requested_at = Instant::now();
        }
        self.shared.project_gen.fetch_add(1, Ordering::AcqRel);
        self.shared.notify();
    }

    /// Starts or resumes timeline playback from the current position.
    pub fn play(&self) {
        self.clock.play();
        self.shared.playing.store(true, Ordering::Release);
        self.shared.notify();
    }

    /// Pauses timeline playback at the current position.
    pub fn pause(&self) {
        self.clock.pause();
        self.shared.playing.store(false, Ordering::Release);
        self.shared.notify();
    }

    /// Seeks immediately to `t_us`, superseding any unstarted prior scrub request, and triggers
    /// a click-free audio scrub grain when scrubbing while paused.
    pub fn seek(&self, t_us: Micros) {
        let clamped = t_us.max(0);
        self.clock.seek(clamped);
        if !self.shared.playing.load(Ordering::Acquire) {
            self.audio_engine.trigger_scrub_grain(clamped);
        }
        {
            let mut ctrl = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
            ctrl.scrub_requested_at = Instant::now();
        }
        self.shared.seek_gen.fetch_add(1, Ordering::AcqRel);
        self.shared.notify();
    }

    /// Returns a cloneable handle to the real-time stereo VU [`AudioMeters`].
    pub fn meters(&self) -> AudioMeters {
        self.audio_engine.meters()
    }

    /// Mutes or unmutes real-time audio output while keeping timeline playback and [`MasterClock`] running.
    pub fn set_audio_muted(&self, muted: bool) {
        self.audio_engine.set_output_muted(muted);
    }

    /// Updates target canvas size used for text rasterization and layout resolution.
    pub fn set_render_size(&self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        let changed = {
            let mut ctrl = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
            if ctrl.render_w != w || ctrl.render_h != h {
                ctrl.render_w = w;
                ctrl.render_h = h;
                true
            } else {
                false
            }
        };
        if changed {
            self.shared.config_gen.fetch_add(1, Ordering::AcqRel);
            self.shared.notify();
        }
    }

    /// Updates the preferred video decode backend.
    pub fn set_backend(&self, backend: DecodeBackend) {
        let changed = {
            let mut ctrl = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
            if ctrl.backend != backend {
                ctrl.backend = backend;
                true
            } else {
                false
            }
        };
        if changed {
            self.shared.config_gen.fetch_add(1, Ordering::AcqRel);
            self.shared.notify();
        }
    }

    /// Toggles 720p editing proxy preference for live preview playback.
    pub fn set_use_proxies(&self, enabled: bool) {
        let prev = self.shared.use_proxies.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            self.shared.config_gen.fetch_add(1, Ordering::AcqRel);
            self.shared.notify();
        }
    }

    /// Current playback head timestamp in microseconds.
    pub fn position_us(&self) -> Micros {
        self.clock.position_us()
    }

    /// Returns `true` when playback is active.
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire) && self.clock.is_playing()
    }

    /// Latest resolved frame ready to submit to `GpuCompositor` on the UI thread.
    pub fn latest_frame(&self) -> Option<Arc<ResolvedFrame>> {
        let out = self.shared.output.lock().unwrap_or_else(|e| e.into_inner());
        out.frame.clone()
    }

    /// Latest telemetry snapshot (active backend, dropped frames, A/V drift, scrub latency, VU levels).
    pub fn telemetry(&self) -> PlaybackTelemetry {
        let mut tel = {
            let out = self.shared.output.lock().unwrap_or_else(|e| e.into_inner());
            out.telemetry
        };
        tel.stereo_levels = self.audio_engine.meters().snapshot_db();
        tel
    }
}

impl Drop for TimelinePlaybackController {
    fn drop(&mut self) {
        self.clock.pause();
        self.shared.playing.store(false, Ordering::Release);
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.notify();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn playback_worker_loop(
    shared: Arc<PlayerShared>,
    clock: MasterClock,
    initial_backend: DecodeBackend,
) {
    let mut pool = TimelineDecoderPool::new(initial_backend);
    let mut seen_seek_gen = 0u64;
    let mut seen_project_gen = 0u64;
    let mut seen_config_gen = 0u64;
    let mut was_playing = false;
    let mut needs_seek = true;
    let mut user_seek_pending = true;
    let mut next_play_t_us: Micros = 0;
    let mut dropped_frames: u64 = 0;
    let mut consecutive_drops: u32 = 0;

    loop {
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }

        let is_playing = shared.playing.load(Ordering::Acquire);
        if !is_playing {
            was_playing = false;
            let cur_seek = shared.seek_gen.load(Ordering::Acquire);
            let cur_proj = shared.project_gen.load(Ordering::Acquire);
            let cur_cfg = shared.config_gen.load(Ordering::Acquire);

            if cur_seek != seen_seek_gen || cur_proj != seen_project_gen || cur_cfg != seen_config_gen
            {
                seen_seek_gen = cur_seek;
                seen_project_gen = cur_proj;
                seen_config_gen = cur_cfg;

                let (project, w, h, backend, requested_at) = {
                    let ctrl = shared.control.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        Arc::clone(&ctrl.project),
                        ctrl.render_w,
                        ctrl.render_h,
                        ctrl.backend,
                        ctrl.scrub_requested_at,
                    )
                };
                pool.set_backend(backend);
                pool.set_use_proxies(shared.use_proxies.load(Ordering::Acquire));

                let target_us = clock.position_us().max(0);
                match pool.resolve_frame_at(&project, target_us, w, h, false) {
                    Ok(frame) => {
                        let is_stale = shared.seek_gen.load(Ordering::Acquire) != seen_seek_gen
                            || shared.project_gen.load(Ordering::Acquire) != seen_project_gen
                            || shared.config_gen.load(Ordering::Acquire) != seen_config_gen
                            || shared.playing.load(Ordering::Acquire);
                        let mut out = shared.output.lock().unwrap_or_else(|e| e.into_inner());
                        if !is_stale || out.frame.is_none() {
                            if let Some(b) = frame.primary_backend {
                                out.telemetry.backend = Some(b);
                            }
                            if !is_stale {
                                out.telemetry.last_scrub_ms =
                                    requested_at.elapsed().as_secs_f64() * 1000.0;
                            }
                            out.frame = Some(Arc::new(frame));
                        }
                    }
                    Err(err) => {
                        warn!(target_us, error = %err, "scrub frame resolve failed");
                    }
                }
                continue;
            }

            // Sleep until play(), seek(), set_project(), config update, or shutdown.
            let mut guard = shared.wake_mutex.lock().unwrap_or_else(|e| e.into_inner());
            while !shared.shutdown.load(Ordering::Acquire)
                && !shared.playing.load(Ordering::Acquire)
                && shared.seek_gen.load(Ordering::Acquire) == seen_seek_gen
                && shared.project_gen.load(Ordering::Acquire) == seen_project_gen
                && shared.config_gen.load(Ordering::Acquire) == seen_config_gen
            {
                guard = shared.wake_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            continue;
        }

        // Playing mode
        if !was_playing {
            was_playing = true;
            needs_seek = true;
            user_seek_pending = true;
            consecutive_drops = 0;
        }
        let cur_seek = shared.seek_gen.load(Ordering::Acquire);
        let cur_proj = shared.project_gen.load(Ordering::Acquire);
        let cur_cfg = shared.config_gen.load(Ordering::Acquire);
        if cur_seek != seen_seek_gen {
            seen_seek_gen = cur_seek;
            needs_seek = true;
            user_seek_pending = true;
            consecutive_drops = 0;
        }
        if cur_proj != seen_project_gen || cur_cfg != seen_config_gen {
            seen_project_gen = cur_proj;
            seen_config_gen = cur_cfg;
        }

        let (project, w, h, backend) = {
            let ctrl = shared.control.lock().unwrap_or_else(|e| e.into_inner());
            (
                Arc::clone(&ctrl.project),
                ctrl.render_w,
                ctrl.render_h,
                ctrl.backend,
            )
        };
        pool.set_backend(backend);

        let frame_dur_us = project.fps.frame_duration_us().max(1);
        let duration_us = project.duration_us();

        let did_user_seek = needs_seek && user_seek_pending;
        let target_t_us = if needs_seek {
            needs_seek = false;
            user_seek_pending = false;
            clock.position_us().max(0)
        } else {
            next_play_t_us
        };

        if duration_us <= 0 {
            if shared.seek_gen.load(Ordering::Acquire) == seen_seek_gen {
                clock.pause();
                clock.seek(0);
                shared.playing.store(false, Ordering::Release);
            }
            let mut out = shared.output.lock().unwrap_or_else(|e| e.into_inner());
            out.frame = Some(Arc::new(ResolvedFrame {
                timeline_pts_us: 0,
                layers: Vec::new(),
                primary_backend: None,
            }));
            continue;
        }

        if target_t_us >= duration_us {
            if shared.seek_gen.load(Ordering::Acquire) == seen_seek_gen {
                clock.pause();
                clock.seek(duration_us);
                shared.playing.store(false, Ordering::Release);
            }
            continue;
        }

        let sequential = !did_user_seek;
        let frame = match pool.resolve_frame_at(&project, target_t_us, w, h, sequential) {
            Ok(frame) => frame,
            Err(err) => {
                warn!(target_t_us, error = %err, "playback frame resolve failed");
                next_play_t_us = target_t_us.saturating_add(frame_dur_us);
                continue;
            }
        };

        next_play_t_us = target_t_us.saturating_add(frame_dur_us);

        // Pace presentation to MasterClock.
        while shared.playing.load(Ordering::Acquire)
            && !shared.shutdown.load(Ordering::Acquire)
            && clock.position_us() < target_t_us
        {
            if shared.seek_gen.load(Ordering::Acquire) != seen_seek_gen {
                break;
            }
            let rem = target_t_us - clock.position_us();
            if rem > 2_000 {
                thread::sleep(Duration::from_millis(1));
            } else {
                thread::yield_now();
            }
        }

        if shared.seek_gen.load(Ordering::Acquire) != seen_seek_gen
            || !shared.playing.load(Ordering::Acquire)
            || shared.shutdown.load(Ordering::Acquire)
        {
            continue;
        }

        let mut clock_now = clock.position_us();
        let late_us = clock_now - target_t_us;

        if did_user_seek && late_us > frame_dur_us {
            // Phase 0 lesson: after an initial/user seek on a long-GOP clip, re-sync the clock to
            // the landed frame and present immediately so playback never enters a drop-and-seek loop.
            clock.seek(target_t_us);
            clock_now = target_t_us;
            consecutive_drops = 0;
        } else if late_us > frame_dur_us.saturating_mul(2) {
            dropped_frames += 1;
            consecutive_drops += 1;
            next_play_t_us = clock_now;
            if consecutive_drops < 4 {
                // Skip publishing briefly while catching up, but publish at least every 4th drop
                // so the monitor always stays visibly responsive.
                let mut out = shared.output.lock().unwrap_or_else(|e| e.into_inner());
                out.telemetry.dropped_frames = dropped_frames;
                out.telemetry.av_drift_ms = (late_us as f64) / 1000.0;
                continue;
            }
            consecutive_drops = 0;
        } else {
            consecutive_drops = 0;
        }

        let mut out = shared.output.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = frame.primary_backend {
            out.telemetry.backend = Some(b);
        }
        out.telemetry.dropped_frames = dropped_frames;
        out.telemetry.av_drift_ms = (clock_now - target_t_us) as f64 / 1000.0;
        out.frame = Some(Arc::new(frame));
    }
}
