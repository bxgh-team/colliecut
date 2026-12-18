pub mod audio_decoder;
pub mod clock;
pub mod dsp;
pub mod limiter;
pub mod loudness;
pub mod meters;
pub mod mixer;
pub mod recorder;
pub mod time_stretch;

pub use audio_decoder::{AudioError, decode_audio_48k_stereo};
pub use clock::MasterClock;
pub use dsp::process_audio_enhance_48k_stereo;
pub use limiter::{
    DEFAULT_LIMITER_LOOKAHEAD_FRAMES, DEFAULT_TRUE_PEAK_CEILING_DBFS, MasterBusMixer,
    TruePeakLimiter, measure_true_peak_dbfs,
};
pub use loudness::{
    LoudnessMeasurement, LoudnessNormalizeReport, apply_dialogue_ducking,
    apply_windowed_ducking_for_clips, measure_clip_slice_lufs, measure_lufs_48k_stereo,
    normalize_project_loudness,
};
pub use meters::{AudioMeters, SCRUB_GRAIN_FRAMES_48K, ScrubGrainSlot, StereoLevels, hann_window};
pub use mixer::{AudioTrackSource, mix_window, mix_window_unclipped, render_clip_pcm_48k};
pub use project_model;
pub use recorder::{
    AudioInputDeviceInfo, AudioRecorder, InputChannelMode, InputLevels, RecordedAudio,
    RecorderError, StreamingWavWriter, downmix_frame, is_recording_silent, list_input_devices,
};
pub use time_stretch::time_stretch_wsola_48k_stereo;

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use project_model::time::MICROS_PER_SEC;
use tracing::{info, warn};

use crate::audio_decoder::{TARGET_CHANNELS, TARGET_SAMPLE_RATE};

const FALLBACK_TICK_INTERVAL: Duration = Duration::from_millis(2);
const STREAM_RECOVERY_DELAY: Duration = Duration::from_millis(150);
const STREAM_HEALTHY_UPTIME: Duration = Duration::from_secs(1);
const MAX_CONSECUTIVE_RAPID_STREAM_FAILURES: u32 = 3;
const SCRATCH_48K_FRAMES: usize = 2048;

pub fn crate_ready() -> bool {
    true
}

struct TracksState {
    current: Arc<Vec<AudioTrackSource>>,
    retired: Option<Arc<Vec<AudioTrackSource>>>,
}

struct TracksSlot {
    version: AtomicU64,
    state: Mutex<TracksState>,
}

impl TracksSlot {
    fn new(tracks: Vec<AudioTrackSource>) -> Self {
        Self {
            version: AtomicU64::new(0),
            state: Mutex::new(TracksState {
                current: Arc::new(tracks),
                retired: None,
            }),
        }
    }

    fn set(&self, tracks: Vec<AudioTrackSource>) {
        // Allocate before acquiring lock and drop old Arcs after releasing lock so neither
        // allocation nor deallocation happens inside the lock or on the RT audio thread.
        let new_tracks = Arc::new(tracks);
        let (old_current, old_retired) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let old_current = std::mem::replace(&mut guard.current, new_tracks);
            let old_retired = guard.retired.take();
            (old_current, old_retired)
        };
        drop(old_current);
        drop(old_retired);
        self.version.fetch_add(1, Ordering::AcqRel);
    }

    fn current(&self) -> (u64, Arc<Vec<AudioTrackSource>>) {
        let ver = self.version.load(Ordering::Acquire);
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (ver, Arc::clone(&guard.current))
    }

    fn try_refresh(&self, current_ver: &mut u64, local: &mut Arc<Vec<AudioTrackSource>>) {
        let ver = self.version.load(Ordering::Acquire);
        if ver != *current_ver
            && let Ok(mut guard) = self.state.try_lock()
        {
            let next = Arc::clone(&guard.current);
            let old = std::mem::replace(local, next);
            if guard.retired.is_none() {
                guard.retired = Some(old);
            }
            *current_ver = ver;
        }
    }
}

/// Real-time audio playback engine driving [`MasterClock`] via `cpal` or a monotonic wall-clock
/// fallback when no audio output device is available.
pub struct AudioEngine {
    clock: MasterClock,
    tracks_slot: Arc<TracksSlot>,
    meters: AudioMeters,
    scrub_slot: ScrubGrainSlot,
    output_muted: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    host_thread: Option<JoinHandle<()>>,
}

impl AudioEngine {
    /// Starts the audio engine for `tracks`, opening the default `cpal` output stream if available
    /// and falling back cleanly to a monotonic `Instant` driver thread otherwise.
    pub fn start(tracks: Vec<AudioTrackSource>) -> Self {
        let clock = MasterClock::new();
        let tracks_slot = Arc::new(TracksSlot::new(tracks));
        let meters = AudioMeters::new();
        let scrub_slot = ScrubGrainSlot::new();
        let output_muted = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);

        let thread_clock = clock.clone();
        let thread_tracks = Arc::clone(&tracks_slot);
        let thread_meters = meters.clone();
        let thread_scrub = scrub_slot.clone();
        let thread_muted = Arc::clone(&output_muted);
        let thread_stop = Arc::clone(&stop_flag);

        let host_thread = thread::Builder::new()
            .name("audio-engine-host".to_string())
            .spawn(move || {
                run_audio_host(
                    thread_tracks,
                    thread_clock,
                    thread_meters,
                    thread_scrub,
                    thread_muted,
                    thread_stop,
                    ready_tx,
                );
            })
            .expect("failed to spawn audio-engine-host thread");

        let _ = ready_rx.recv();

        Self {
            clock,
            tracks_slot,
            meters,
            scrub_slot,
            output_muted,
            stop_flag,
            host_thread: Some(host_thread),
        }
    }

    /// Returns a cloneable handle to the shared [`MasterClock`].
    pub fn clock(&self) -> MasterClock {
        self.clock.clone()
    }

    /// Returns a cloneable handle to the lock-free real-time stereo VU [`AudioMeters`].
    pub fn meters(&self) -> AudioMeters {
        self.meters.clone()
    }

    /// Triggers a crisp ~65 ms Hann-windowed audio scrub snippet at `pos_us` while paused.
    pub fn trigger_scrub_grain(&self, pos_us: project_model::time::Micros) {
        self.scrub_slot.trigger(pos_us);
    }

    /// Replaces the active audio tracks smoothly without reopening the audio output stream.
    pub fn set_tracks(&self, tracks: Vec<AudioTrackSource>) {
        self.tracks_slot.set(tracks);
    }

    /// Mutes or unmutes real-time audio output while keeping [`MasterClock`] advancing smoothly.
    pub fn set_output_muted(&self, muted: bool) {
        self.output_muted.store(muted, Ordering::Release);
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.host_thread.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

struct CallbackState {
    tracks_slot: Arc<TracksSlot>,
    tracks_ver: u64,
    tracks: Arc<Vec<AudioTrackSource>>,
    clock: MasterClock,
    meters: AudioMeters,
    scrub_slot: ScrubGrainSlot,
    output_muted: Arc<AtomicBool>,
    last_scrub_epoch: u64,
    scrub_start_48k: usize,
    scrub_cursor: usize,
    scrub_remaining: usize,
    device_rate: u32,
    channels: usize,
    scratch: Vec<f32>,
    was_playing: bool,
    last_seek_epoch: u64,
    sample_48k_int: usize,
    sample_48k_rem: u128,
    clock_rem_num: u128,
}

impl CallbackState {
    fn new(
        tracks_slot: Arc<TracksSlot>,
        clock: MasterClock,
        meters: AudioMeters,
        scrub_slot: ScrubGrainSlot,
        output_muted: Arc<AtomicBool>,
        device_rate: u32,
        channels: usize,
    ) -> Self {
        let (_, epoch, _) = clock.snapshot();
        let (tracks_ver, tracks) = tracks_slot.current();
        Self {
            tracks_slot,
            tracks_ver,
            tracks,
            clock,
            meters,
            scrub_slot,
            output_muted,
            last_scrub_epoch: 0,
            scrub_start_48k: 0,
            scrub_cursor: 0,
            scrub_remaining: 0,
            device_rate: device_rate.max(1),
            channels: channels.max(1),
            scratch: vec![0.0f32; SCRATCH_48K_FRAMES * TARGET_CHANNELS],
            was_playing: false,
            last_seek_epoch: epoch,
            sample_48k_int: 0,
            sample_48k_rem: 0,
            clock_rem_num: 0,
        }
    }

    fn seed_cursor_from_us(&mut self, pos_us: i64) {
        let us = pos_us.max(0) as u128;
        let prod = us * (TARGET_SAMPLE_RATE as u128);
        let micro_scale = MICROS_PER_SEC as u128;
        let mut int_frames = (prod / micro_scale) as usize;
        let rem_micros = prod % micro_scale;
        let dev_rate = self.device_rate as u128;
        let mut rem_dev = (rem_micros * dev_rate + micro_scale / 2) / micro_scale;
        if rem_dev >= dev_rate {
            int_frames += 1;
            rem_dev -= dev_rate;
        }
        self.sample_48k_int = int_frames;
        self.sample_48k_rem = rem_dev;
        self.clock_rem_num = 0;
    }

    fn render<T: Sample + FromSample<f32>>(&mut self, data: &mut [T]) {
        let total_dev_frames = data.len() / self.channels;
        if total_dev_frames == 0 {
            return;
        }

        self.tracks_slot
            .try_refresh(&mut self.tracks_ver, &mut self.tracks);

        let output_muted = self.output_muted.load(Ordering::Acquire);
        let (playing, seek_epoch, start_pos_us) = self.clock.snapshot();
        if !playing {
            if output_muted {
                let _ = self.scrub_slot.poll(&mut self.last_scrub_epoch);
                self.scrub_remaining = 0;
                for sample in data.iter_mut() {
                    *sample = T::EQUILIBRIUM;
                }
                self.meters.decay_to_silence();
                self.was_playing = false;
                self.clock_rem_num = 0;
                return;
            }
            if let Some(scrub_us) = self.scrub_slot.poll(&mut self.last_scrub_epoch) {
                let target_48k = ((scrub_us.max(0) as u128 * TARGET_SAMPLE_RATE as u128)
                    / MICROS_PER_SEC as u128) as usize;
                self.scrub_start_48k = target_48k;
                self.scrub_cursor = 0;
                self.scrub_remaining = SCRUB_GRAIN_FRAMES_48K;
            }
            if self.scrub_remaining > 0 {
                let frames_to_play = total_dev_frames.min(self.scrub_remaining).min(SCRATCH_48K_FRAMES);
                let scratch_slice = &mut self.scratch[..frames_to_play * TARGET_CHANNELS];
                mix_window(
                    &self.tracks,
                    self.scrub_start_48k + self.scrub_cursor,
                    frames_to_play,
                    scratch_slice,
                );
                for f in 0..frames_to_play {
                    let w = hann_window(self.scrub_cursor + f, SCRUB_GRAIN_FRAMES_48K);
                    scratch_slice[f * 2] *= w;
                    scratch_slice[f * 2 + 1] *= w;
                }
                self.meters.update_from_interleaved(scratch_slice);
                write_interleaved_chunk(
                    scratch_slice,
                    &mut data[..frames_to_play * self.channels],
                    self.channels,
                );
                for sample in data[frames_to_play * self.channels..].iter_mut() {
                    *sample = T::EQUILIBRIUM;
                }
                self.scrub_cursor += frames_to_play;
                self.scrub_remaining = self.scrub_remaining.saturating_sub(frames_to_play);
            } else {
                for sample in data.iter_mut() {
                    *sample = T::EQUILIBRIUM;
                }
                self.meters.decay_to_silence();
            }
            self.was_playing = false;
            self.clock_rem_num = 0;
            return;
        }
        self.scrub_remaining = 0;

        if !self.was_playing || seek_epoch != self.last_seek_epoch {
            self.seed_cursor_from_us(start_pos_us);
            self.was_playing = true;
            self.last_seek_epoch = seek_epoch;
        }

        if output_muted {
            for sample in data.iter_mut() {
                *sample = T::EQUILIBRIUM;
            }
            self.meters.decay_to_silence();
            if self.device_rate == TARGET_SAMPLE_RATE && self.sample_48k_rem == 0 {
                self.sample_48k_int += total_dev_frames;
            } else {
                let dev_rate = self.device_rate as u128;
                let tgt_rate = TARGET_SAMPLE_RATE as u128;
                let end_num = self.sample_48k_rem + (total_dev_frames as u128) * tgt_rate;
                self.sample_48k_int += (end_num / dev_rate) as usize;
                self.sample_48k_rem = end_num % dev_rate;
            }
        } else if self.device_rate == TARGET_SAMPLE_RATE && self.sample_48k_rem == 0 {
            let mut written = 0usize;
            while written < total_dev_frames {
                let chunk = (total_dev_frames - written).min(SCRATCH_48K_FRAMES);
                let scratch_slice = &mut self.scratch[..chunk * TARGET_CHANNELS];
                mix_window(
                    &self.tracks,
                    self.sample_48k_int + written,
                    chunk,
                    scratch_slice,
                );
                self.meters.update_from_interleaved(scratch_slice);
                write_interleaved_chunk(
                    scratch_slice,
                    &mut data[written * self.channels..(written + chunk) * self.channels],
                    self.channels,
                );
                written += chunk;
            }
            self.sample_48k_int += total_dev_frames;
        } else {
            let dev_rate = self.device_rate as u128;
            let tgt_rate = TARGET_SAMPLE_RATE as u128;
            let max_dev_chunk =
                (((SCRATCH_48K_FRAMES - 3) as u128 * dev_rate) / tgt_rate).max(1) as usize;

            let mut dev_written = 0usize;
            while dev_written < total_dev_frames {
                let chunk_dev = (total_dev_frames - dev_written).min(max_dev_chunk);
                let first_num = self.sample_48k_rem + (dev_written as u128) * tgt_rate;
                let last_num =
                    self.sample_48k_rem + ((dev_written + chunk_dev - 1) as u128) * tgt_rate;

                let base_48k = self.sample_48k_int + (first_num / dev_rate) as usize;
                let last_idx1 = self.sample_48k_int + (last_num / dev_rate) as usize + 1;
                // saturating_sub: a wrapped cursor must not underflow into a panic on the
                // real-time thread. cpal aborts the process if this callback panics.
                let needed_48k = resample_source_frames(base_48k, last_idx1);

                let scratch_slice = &mut self.scratch[..needed_48k * TARGET_CHANNELS];
                mix_window(&self.tracks, base_48k, needed_48k, scratch_slice);
                self.meters.update_from_interleaved(scratch_slice);

                let out_slice = &mut data
                    [dev_written * self.channels..(dev_written + chunk_dev) * self.channels];
                for j in 0..chunk_dev {
                    let num = self.sample_48k_rem + ((dev_written + j) as u128) * tgt_rate;
                    let abs_idx0 = self.sample_48k_int + (num / dev_rate) as usize;
                    let idx0 = (abs_idx0 - base_48k).min(needed_48k.saturating_sub(1));
                    let idx1 = (idx0 + 1).min(needed_48k.saturating_sub(1));
                    let frac = ((num % dev_rate) as f32) / (dev_rate as f32);

                    let l0 = scratch_slice[idx0 * 2];
                    let r0 = scratch_slice[idx0 * 2 + 1];
                    let l1 = scratch_slice[idx1 * 2];
                    let r1 = scratch_slice[idx1 * 2 + 1];
                    let l = l0 + (l1 - l0) * frac;
                    let r = r0 + (r1 - r0) * frac;
                    write_frame(
                        &mut out_slice[j * self.channels..(j + 1) * self.channels],
                        l,
                        r,
                    );
                }

                dev_written += chunk_dev;
            }

            let end_num = self.sample_48k_rem + (total_dev_frames as u128) * tgt_rate;
            self.sample_48k_int += (end_num / dev_rate) as usize;
            self.sample_48k_rem = end_num % dev_rate;
        }

        let total_num =
            (total_dev_frames as u128) * (MICROS_PER_SEC as u128) + self.clock_rem_num;
        let delta_us = (total_num / (self.device_rate as u128)) as u64;
        self.clock_rem_num = total_num % (self.device_rate as u128);
        let _ = self.clock.advance_if_playing(delta_us, seek_epoch);
    }
}

/// Number of 48 kHz source frames needed to resample the device chunk that starts at
/// `base_48k` and whose last source index is `last_idx1` (exclusive upper neighbor).
///
/// Always in `1..=SCRATCH_48K_FRAMES` so the callback scratch slice cannot panic.
fn resample_source_frames(base_48k: usize, last_idx1: usize) -> usize {
    last_idx1
        .saturating_sub(base_48k)
        .saturating_add(1)
        .clamp(1, SCRATCH_48K_FRAMES)
}

#[inline]
fn write_frame<T: Sample + FromSample<f32>>(frame_out: &mut [T], l: f32, r: f32) {
    match frame_out.len() {
        0 => {}
        1 => {
            frame_out[0] = T::from_sample(0.5 * (l + r));
        }
        _ => {
            frame_out[0] = T::from_sample(l);
            frame_out[1] = T::from_sample(r);
            for ch in &mut frame_out[2..] {
                *ch = T::EQUILIBRIUM;
            }
        }
    }
}

#[inline]
fn write_interleaved_chunk<T: Sample + FromSample<f32>>(
    stereo_48k: &[f32],
    out: &mut [T],
    channels: usize,
) {
    if channels == 2 {
        for (dst, &src) in out.iter_mut().zip(stereo_48k.iter()) {
            *dst = T::from_sample(src);
        }
        return;
    }

    let frames = stereo_48k.len() / TARGET_CHANNELS;
    for i in 0..frames {
        let l = stereo_48k[i * 2];
        let r = stereo_48k[i * 2 + 1];
        write_frame(&mut out[i * channels..(i + 1) * channels], l, r);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_typed_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tracks_slot: Arc<TracksSlot>,
    clock: MasterClock,
    meters: AudioMeters,
    scrub_slot: ScrubGrainSlot,
    output_muted: Arc<AtomicBool>,
    stream_broken: Arc<AtomicBool>,
    host_thread: thread::Thread,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let mut state = CallbackState::new(
        tracks_slot,
        clock,
        meters,
        scrub_slot,
        output_muted,
        config.sample_rate.0,
        config.channels as usize,
    );
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                // A panic inside a cpal callback aborts the process. Silence this buffer and
                // keep the stream alive so a bad mix cannot flash-quit the editor.
                let panicked = panic::catch_unwind(AssertUnwindSafe(|| {
                    state.render(data);
                }))
                .is_err();
                if panicked {
                    for sample in data.iter_mut() {
                        *sample = T::EQUILIBRIUM;
                    }
                    static LOGGED: AtomicBool = AtomicBool::new(false);
                    if !LOGGED.swap(true, Ordering::Relaxed) {
                        warn!("audio output callback panicked; output silenced to avoid abort");
                    }
                }
            },
            move |err| {
                warn!("cpal output stream error: {err}");
                if !stream_broken.swap(true, Ordering::AcqRel) {
                    host_thread.unpark();
                }
            },
            None,
        )
        .map_err(|e| format!("build_output_stream failed: {e}"))
}

fn try_start_cpal(
    tracks_slot: Arc<TracksSlot>,
    clock: MasterClock,
    meters: AudioMeters,
    scrub_slot: ScrubGrainSlot,
    output_muted: Arc<AtomicBool>,
    stream_broken: Arc<AtomicBool>,
    host_thread: thread::Thread,
) -> Result<(cpal::Stream, u32, u16, SampleFormat), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default output device".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("default_output_config failed: {e}"))?;

    let sample_format = supported.sample_format();
    let sample_rate = supported.sample_rate().0;
    let channels = supported.channels();
    let config: cpal::StreamConfig = supported.into();

    let stream = match sample_format {
        SampleFormat::F32 => build_typed_stream::<f32>(
            &device,
            &config,
            tracks_slot,
            clock,
            meters,
            scrub_slot,
            output_muted,
            stream_broken,
            host_thread,
        )?,
        SampleFormat::F64 => build_typed_stream::<f64>(
            &device,
            &config,
            tracks_slot,
            clock,
            meters,
            scrub_slot,
            output_muted,
            stream_broken,
            host_thread,
        )?,
        SampleFormat::I16 => build_typed_stream::<i16>(
            &device,
            &config,
            tracks_slot,
            clock,
            meters,
            scrub_slot,
            output_muted,
            stream_broken,
            host_thread,
        )?,
        SampleFormat::I32 => build_typed_stream::<i32>(
            &device,
            &config,
            tracks_slot,
            clock,
            meters,
            scrub_slot,
            output_muted,
            stream_broken,
            host_thread,
        )?,
        SampleFormat::U16 => build_typed_stream::<u16>(
            &device,
            &config,
            tracks_slot,
            clock,
            meters,
            scrub_slot,
            output_muted,
            stream_broken,
            host_thread,
        )?,
        other => return Err(format!("unsupported cpal sample format: {other}")),
    };

    stream
        .play()
        .map_err(|e| format!("stream.play failed: {e}"))?;

    Ok((stream, sample_rate, channels, sample_format))
}

/// Tracks consecutive rapid stream breaks to prevent indefinite flapping on broken devices.
/// Returns `true` when recovery should stop and fall back to the monotonic wall-clock driver.
fn record_stream_break(stream_uptime: Duration, consecutive_rapid_failures: &mut u32) -> bool {
    if stream_uptime >= STREAM_HEALTHY_UPTIME {
        *consecutive_rapid_failures = 0;
        false
    } else {
        *consecutive_rapid_failures += 1;
        *consecutive_rapid_failures > MAX_CONSECUTIVE_RAPID_STREAM_FAILURES
    }
}

fn run_audio_host(
    tracks_slot: Arc<TracksSlot>,
    clock: MasterClock,
    meters: AudioMeters,
    scrub_slot: ScrubGrainSlot,
    output_muted: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    ready_tx: mpsc::SyncSender<()>,
) {
    let host_thread = thread::current();
    let mut ready_tx = Some(ready_tx);
    let mut consecutive_rapid_failures = 0u32;

    while !stop_flag.load(Ordering::Acquire) {
        let stream_broken = Arc::new(AtomicBool::new(false));
        match try_start_cpal(
            Arc::clone(&tracks_slot),
            clock.clone(),
            meters.clone(),
            scrub_slot.clone(),
            Arc::clone(&output_muted),
            Arc::clone(&stream_broken),
            host_thread.clone(),
        ) {
            Ok((stream, sample_rate, channels, sample_format)) => {
                let started_at = Instant::now();
                info!(
                    sample_rate,
                    channels,
                    format = %sample_format,
                    "started cpal audio output stream"
                );
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(());
                }
                while !stop_flag.load(Ordering::Acquire) && !stream_broken.load(Ordering::Acquire) {
                    thread::park();
                }
                let uptime = started_at.elapsed();
                drop(stream);
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                if record_stream_break(uptime, &mut consecutive_rapid_failures) {
                    warn!(
                        consecutive_rapid_failures,
                        "cpal output stream broke repeatedly within 1s; falling back to monotonic wall-clock driver"
                    );
                    run_wall_clock_fallback(&clock, &stop_flag);
                    break;
                }
                warn!(
                    "cpal output stream interrupted; waiting {}ms before attempting recovery",
                    STREAM_RECOVERY_DELAY.as_millis()
                );
                let deadline = Instant::now() + STREAM_RECOVERY_DELAY;
                while !stop_flag.load(Ordering::Acquire) {
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    thread::park_timeout(remaining);
                }
            }
            Err(reason) => {
                warn!(
                    reason = %reason,
                    "cpal output unavailable; falling back to monotonic wall-clock driver"
                );
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(());
                }
                run_wall_clock_fallback(&clock, &stop_flag);
                break;
            }
        }
    }

    if let Some(tx) = ready_tx.take() {
        let _ = tx.send(());
    }
}

fn run_wall_clock_fallback(clock: &MasterClock, stop_flag: &AtomicBool) {
    let mut was_playing = false;
    let mut last_tick = Instant::now();
    let mut sub_us_nanos: u128 = 0;
    let (_, mut last_seek_epoch, _) = clock.snapshot();

    while !stop_flag.load(Ordering::Acquire) {
        thread::park_timeout(FALLBACK_TICK_INTERVAL);
        if stop_flag.load(Ordering::Acquire) {
            break;
        }

        let now = Instant::now();
        let (playing, seek_epoch, _) = clock.snapshot();
        if playing {
            if !was_playing || seek_epoch != last_seek_epoch {
                last_tick = now;
                sub_us_nanos = 0;
                last_seek_epoch = seek_epoch;
            } else {
                let elapsed_nanos = now.saturating_duration_since(last_tick).as_nanos();
                last_tick = now;
                let total_nanos = elapsed_nanos + sub_us_nanos;
                let delta_us = (total_nanos / 1_000) as u64;
                sub_us_nanos = total_nanos % 1_000;
                let _ = clock.advance_if_playing(delta_us, seek_epoch);
            }
        } else {
            last_tick = now;
            sub_us_nanos = 0;
        }
        was_playing = playing;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_source_frames_never_exceeds_scratch_or_underflows() {
        assert_eq!(resample_source_frames(0, 10), 11);
        assert_eq!(resample_source_frames(100, 100), 1);
        assert_eq!(resample_source_frames(50, 10), 1);
        assert_eq!(
            resample_source_frames(0, SCRATCH_48K_FRAMES + 100),
            SCRATCH_48K_FRAMES
        );
        assert!(resample_source_frames(usize::MAX - 2, 1) <= SCRATCH_48K_FRAMES);
    }

    fn make_ramp_slot(frame_count: usize) -> Arc<TracksSlot> {
        let mut samples = Vec::with_capacity(frame_count * 2);
        let scale = 1.0 / (frame_count as f32);
        for i in 0..frame_count {
            let v = (i as f32) * scale;
            samples.push(v);
            samples.push(-v);
        }
        Arc::new(TracksSlot::new(vec![AudioTrackSource {
            samples_48k_stereo: Arc::new(samples),
            offset_us: 0,
            source_start_us: 0,
            duration_us: None,
            speed: 1.0,
            gain: 1.0,
            fade_in_us: 0,
            fade_out_us: 0,
        }]))
    }

    #[test]
    fn callback_48khz_512_frame_buffers_have_no_duplication_or_drops() {
        let total_frames = 4096;
        let slot = make_ramp_slot(total_frames);
        let clock = MasterClock::new();
        clock.play();

        let mut state = CallbackState::new(
            Arc::clone(&slot),
            clock.clone(),
            AudioMeters::new(),
            ScrubGrainSlot::new(),
            Arc::new(AtomicBool::new(false)),
            48_000,
            2,
        );
        let mut buf = vec![0.0f32; 512 * 2];

        for cb in 0..6 {
            state.render(&mut buf);
            for i in 0..512 {
                let global_frame = cb * 512 + i;
                let expected = (global_frame as f32) / (total_frames as f32);
                assert!(
                    (buf[i * 2] - expected).abs() < 1e-6,
                    "48kHz discontinuity at cb={cb} frame={i}: got {}, expected {expected}",
                    buf[i * 2]
                );
                assert!(
                    (buf[i * 2 + 1] + expected).abs() < 1e-6,
                    "48kHz R-channel mismatch at cb={cb} frame={i}"
                );
            }
        }

        // Exact microseconds for 6 * 512 = 3072 frames at 48_000 Hz: 3072 * 1_000_000 / 48_000 = 64_000.
        assert_eq!(clock.position_us(), 64_000);
    }

    #[test]
    fn callback_44_1khz_512_frame_buffers_progress_monotonically_across_boundaries() {
        let total_frames = 8192;
        let slot = make_ramp_slot(total_frames);
        let clock = MasterClock::new();
        clock.play();

        let mut state = CallbackState::new(
            Arc::clone(&slot),
            clock.clone(),
            AudioMeters::new(),
            ScrubGrainSlot::new(),
            Arc::new(AtomicBool::new(false)),
            44_100,
            2,
        );
        let mut buf = vec![0.0f32; 512 * 2];

        let mut prev_l = -1.0f32;
        for cb in 0..6 {
            state.render(&mut buf);
            for i in 0..512 {
                let l = buf[i * 2];
                assert!(
                    l > prev_l,
                    "44.1kHz backward or flat phase jump at cb={cb} frame={i}: prev={prev_l}, cur={l}"
                );
                prev_l = l;
            }
        }
    }

    #[test]
    fn callback_re_seeds_cursor_only_on_seek_or_resume() {
        let total_frames = 100_000;
        let slot = make_ramp_slot(total_frames);
        let clock = MasterClock::new();
        clock.play();

        let mut state = CallbackState::new(
            Arc::clone(&slot),
            clock.clone(),
            AudioMeters::new(),
            ScrubGrainSlot::new(),
            Arc::new(AtomicBool::new(false)),
            48_000,
            2,
        );
        let mut buf = vec![0.0f32; 512 * 2];
        state.render(&mut buf);

        // Seek to 1_000_000 us == 48_000 frames.
        clock.seek(1_000_000);
        state.render(&mut buf);
        let expected_first = 48_000.0f32 / (total_frames as f32);
        assert!(
            (buf[0] - expected_first).abs() < 1e-6,
            "expected seek re-seed to frame 48000 ({expected_first}), got {}",
            buf[0]
        );
    }

    #[test]
    fn callback_state_output_muted_silences_buffer_while_advancing_clock() {
        let frame_count = 4_800;
        let mut samples = Vec::with_capacity(frame_count * 2);
        for i in 0..frame_count {
            let phase = (i as f32) * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0;
            let v = 0.8 * phase.sin();
            samples.push(v);
            samples.push(v);
        }
        let slot = Arc::new(TracksSlot::new(vec![AudioTrackSource {
            samples_48k_stereo: Arc::new(samples),
            offset_us: 0,
            source_start_us: 0,
            duration_us: None,
            speed: 1.0,
            gain: 1.0,
            fade_in_us: 0,
            fade_out_us: 0,
        }]));
        let clock = MasterClock::new();
        let output_muted = Arc::new(AtomicBool::new(true));
        clock.play();

        let mut state = CallbackState::new(
            slot,
            clock.clone(),
            AudioMeters::new(),
            ScrubGrainSlot::new(),
            output_muted,
            48_000,
            2,
        );
        let mut buf = vec![0.5f32; 480 * 2];
        state.render(&mut buf);

        assert!(
            buf.iter().all(|&s| s == 0.0),
            "muted output buffer must be completely silent"
        );
        assert_eq!(
            clock.position_us(),
            10_000,
            "MasterClock must still advance 480 frames @ 48 kHz = 10_000 us while muted"
        );
    }

    #[test]
    fn callback_state_output_muted_skips_paused_scrub_grain() {
        let slot = make_ramp_slot(4_800);
        let clock = MasterClock::new();
        let scrub_slot = ScrubGrainSlot::new();
        let output_muted = Arc::new(AtomicBool::new(true));

        let mut state = CallbackState::new(
            slot,
            clock,
            AudioMeters::new(),
            scrub_slot.clone(),
            output_muted,
            48_000,
            2,
        );
        scrub_slot.trigger(20_000);

        let mut buf = vec![0.25f32; 480 * 2];
        state.render(&mut buf);

        assert!(
            buf.iter().all(|&s| s == 0.0),
            "paused scrub grain must be silenced when output_muted is true"
        );
    }

    #[test]
    fn stream_recovery_flapping_guard_falls_back_after_three_rapid_breaks_and_resets_when_healthy()
    {
        let mut rapid_failures = 0u32;
        assert!(!record_stream_break(
            Duration::from_millis(20),
            &mut rapid_failures
        ));
        assert_eq!(rapid_failures, 1);
        assert!(!record_stream_break(
            Duration::from_millis(50),
            &mut rapid_failures
        ));
        assert_eq!(rapid_failures, 2);

        // Staying healthy >= 1s resets the consecutive rapid-failure counter.
        assert!(!record_stream_break(
            Duration::from_secs(1),
            &mut rapid_failures
        ));
        assert_eq!(rapid_failures, 0);

        // Three consecutive rapid failures still attempt recovery; the fourth falls back.
        for expected in 1..=3 {
            assert!(!record_stream_break(
                Duration::from_millis(100),
                &mut rapid_failures
            ));
            assert_eq!(rapid_failures, expected);
        }
        assert!(record_stream_break(
            Duration::from_millis(100),
            &mut rapid_failures
        ));
        assert_eq!(rapid_failures, 4);
    }
}
