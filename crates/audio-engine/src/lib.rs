pub mod audio_decoder;
pub mod clock;
pub mod mixer;

pub use audio_decoder::{AudioError, decode_audio_48k_stereo};
pub use clock::MasterClock;
pub use mixer::{AudioTrackSource, mix_window};
pub use project_model;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use project_model::time::MICROS_PER_SEC;
use tracing::{info, warn};

use crate::audio_decoder::{TARGET_CHANNELS, TARGET_SAMPLE_RATE};

const FALLBACK_TICK_INTERVAL: Duration = Duration::from_millis(2);
const SCRATCH_48K_FRAMES: usize = 2048;

pub fn crate_ready() -> bool {
    true
}

/// Real-time audio playback engine driving [`MasterClock`] via `cpal` or a monotonic wall-clock
/// fallback when no audio output device is available.
pub struct AudioEngine {
    clock: MasterClock,
    stop_flag: Arc<AtomicBool>,
    host_thread: Option<JoinHandle<()>>,
}

impl AudioEngine {
    /// Starts the audio engine for `tracks`, opening the default `cpal` output stream if available
    /// and falling back cleanly to a monotonic `Instant` driver thread otherwise.
    pub fn start(tracks: Vec<AudioTrackSource>) -> Self {
        let clock = MasterClock::new();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);

        let thread_clock = clock.clone();
        let thread_stop = Arc::clone(&stop_flag);
        let tracks = Arc::new(tracks);

        let host_thread = thread::Builder::new()
            .name("audio-engine-host".to_string())
            .spawn(move || {
                run_audio_host(tracks, thread_clock, thread_stop, ready_tx);
            })
            .expect("failed to spawn audio-engine-host thread");

        let _ = ready_rx.recv();

        Self {
            clock,
            stop_flag,
            host_thread: Some(host_thread),
        }
    }

    /// Returns a cloneable handle to the shared [`MasterClock`].
    pub fn clock(&self) -> MasterClock {
        self.clock.clone()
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
    tracks: Arc<Vec<AudioTrackSource>>,
    clock: MasterClock,
    device_rate: u32,
    channels: usize,
    rem_num: u128,
    last_seek_epoch: u64,
}

impl CallbackState {
    fn new(
        tracks: Arc<Vec<AudioTrackSource>>,
        clock: MasterClock,
        device_rate: u32,
        channels: usize,
    ) -> Self {
        let last_seek_epoch = clock.seek_epoch();
        Self {
            tracks,
            clock,
            device_rate: device_rate.max(1),
            channels: channels.max(1),
            rem_num: 0,
            last_seek_epoch,
        }
    }

    fn render<T: Sample + FromSample<f32>>(&mut self, data: &mut [T]) {
        let total_dev_frames = data.len() / self.channels;
        if total_dev_frames == 0 {
            return;
        }

        if !self.clock.is_playing() {
            for sample in data.iter_mut() {
                *sample = T::EQUILIBRIUM;
            }
            self.rem_num = 0;
            return;
        }

        let seek_epoch = self.clock.seek_epoch();
        if seek_epoch != self.last_seek_epoch {
            self.rem_num = 0;
            self.last_seek_epoch = seek_epoch;
        }

        let start_pos_us = self.clock.position_us();
        let mut scratch = [0.0f32; SCRATCH_48K_FRAMES * TARGET_CHANNELS];

        if self.device_rate == TARGET_SAMPLE_RATE {
            let mut written = 0usize;
            let start_48k = us_to_48k_floor(start_pos_us);
            while written < total_dev_frames {
                let chunk = (total_dev_frames - written).min(SCRATCH_48K_FRAMES);
                mix_window(
                    &self.tracks,
                    start_48k + written,
                    chunk,
                    &mut scratch[..chunk * TARGET_CHANNELS],
                );
                write_interleaved_chunk(
                    &scratch[..chunk * TARGET_CHANNELS],
                    &mut data[written * self.channels..(written + chunk) * self.channels],
                    self.channels,
                );
                written += chunk;
            }
        } else {
            let rate_ratio = TARGET_SAMPLE_RATE as f64 / self.device_rate as f64;
            let max_dev_chunk = ((SCRATCH_48K_FRAMES - 2) as f64 / rate_ratio)
                .floor()
                .max(1.0) as usize;
            let start_48k_f = (start_pos_us as f64) * (TARGET_SAMPLE_RATE as f64)
                / (MICROS_PER_SEC as f64);

            let mut dev_written = 0usize;
            while dev_written < total_dev_frames {
                let chunk_dev = (total_dev_frames - dev_written).min(max_dev_chunk);
                let chunk_start_48k_f = start_48k_f + (dev_written as f64) * rate_ratio;
                let chunk_end_48k_f =
                    start_48k_f + ((dev_written + chunk_dev) as f64) * rate_ratio;

                let base_48k = chunk_start_48k_f.floor().max(0.0) as usize;
                let end_48k = (chunk_end_48k_f.ceil().max(0.0) as usize) + 1;
                let needed_48k = (end_48k.saturating_sub(base_48k) + 1).min(SCRATCH_48K_FRAMES);

                mix_window(
                    &self.tracks,
                    base_48k,
                    needed_48k,
                    &mut scratch[..needed_48k * TARGET_CHANNELS],
                );

                let out_slice =
                    &mut data[dev_written * self.channels..(dev_written + chunk_dev) * self.channels];
                for j in 0..chunk_dev {
                    let pos_48k = start_48k_f + ((dev_written + j) as f64) * rate_ratio;
                    let rel = (pos_48k - base_48k as f64).max(0.0);
                    let idx0 = (rel.floor() as usize).min(needed_48k.saturating_sub(1));
                    let idx1 = (idx0 + 1).min(needed_48k.saturating_sub(1));
                    let frac = (rel - idx0 as f64) as f32;

                    let l0 = scratch[idx0 * 2];
                    let r0 = scratch[idx0 * 2 + 1];
                    let l1 = scratch[idx1 * 2];
                    let r1 = scratch[idx1 * 2 + 1];
                    let l = l0 + (l1 - l0) * frac;
                    let r = r0 + (r1 - r0) * frac;
                    write_frame(&mut out_slice[j * self.channels..(j + 1) * self.channels], l, r);
                }

                dev_written += chunk_dev;
            }
        }

        let total_num =
            (total_dev_frames as u128) * (MICROS_PER_SEC as u128) + self.rem_num;
        let delta_us = (total_num / (self.device_rate as u128)) as u64;
        self.rem_num = total_num % (self.device_rate as u128);
        let _ = self.clock.advance_if_playing(delta_us);
    }
}

#[inline]
fn us_to_48k_floor(us: i64) -> usize {
    if us <= 0 {
        return 0;
    }
    ((us as u128 * TARGET_SAMPLE_RATE as u128) / (MICROS_PER_SEC as u128)) as usize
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

fn build_typed_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tracks: Arc<Vec<AudioTrackSource>>,
    clock: MasterClock,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let mut state = CallbackState::new(
        tracks,
        clock,
        config.sample_rate.0,
        config.channels as usize,
    );
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                state.render(data);
            },
            |err| {
                warn!("cpal output stream error: {err}");
            },
            None,
        )
        .map_err(|e| format!("build_output_stream failed: {e}"))
}

fn try_start_cpal(
    tracks: Arc<Vec<AudioTrackSource>>,
    clock: MasterClock,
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
        SampleFormat::F32 => build_typed_stream::<f32>(&device, &config, tracks, clock)?,
        SampleFormat::F64 => build_typed_stream::<f64>(&device, &config, tracks, clock)?,
        SampleFormat::I16 => build_typed_stream::<i16>(&device, &config, tracks, clock)?,
        SampleFormat::I32 => build_typed_stream::<i32>(&device, &config, tracks, clock)?,
        SampleFormat::U16 => build_typed_stream::<u16>(&device, &config, tracks, clock)?,
        other => return Err(format!("unsupported cpal sample format: {other}")),
    };

    stream
        .play()
        .map_err(|e| format!("stream.play failed: {e}"))?;

    Ok((stream, sample_rate, channels, sample_format))
}

fn run_audio_host(
    tracks: Arc<Vec<AudioTrackSource>>,
    clock: MasterClock,
    stop_flag: Arc<AtomicBool>,
    ready_tx: mpsc::SyncSender<()>,
) {
    match try_start_cpal(tracks, clock.clone()) {
        Ok((stream, sample_rate, channels, sample_format)) => {
            info!(
                sample_rate,
                channels,
                format = %sample_format,
                "started cpal audio output stream"
            );
            let _ = ready_tx.send(());
            while !stop_flag.load(Ordering::Acquire) {
                thread::park();
            }
            drop(stream);
        }
        Err(reason) => {
            warn!(
                reason = %reason,
                "cpal output unavailable; falling back to monotonic wall-clock driver"
            );
            let _ = ready_tx.send(());
            run_wall_clock_fallback(&clock, &stop_flag);
        }
    }
}

fn run_wall_clock_fallback(clock: &MasterClock, stop_flag: &AtomicBool) {
    let mut was_playing = false;
    let mut last_tick = Instant::now();
    let mut sub_us_nanos: u128 = 0;
    let mut last_seek_epoch = clock.seek_epoch();

    while !stop_flag.load(Ordering::Acquire) {
        thread::park_timeout(FALLBACK_TICK_INTERVAL);
        if stop_flag.load(Ordering::Acquire) {
            break;
        }

        let now = Instant::now();
        let playing = clock.is_playing();
        if playing {
            let seek_epoch = clock.seek_epoch();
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
                let _ = clock.advance_if_playing(delta_us);
            }
        } else {
            last_tick = now;
            sub_us_nanos = 0;
        }
        was_playing = playing;
    }
}
