//! Lock-free real-time microphone capture (`cpal`) and streaming 16-bit PCM WAV writer.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use project_model::time::{MICROS_PER_SEC, Micros};
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use thiserror::Error;
use tracing::{info, warn};

const SILENCE_DB: f32 = -60.0;
/// Peak linear threshold below which a recording is treated as effectively silent
/// (~ -80 dBFS, catching macOS TCC-denied all-zero streams and hardware-muted inputs
/// without false-flagging quiet real microphones).
const SILENCE_PEAK_THRESHOLD: f32 = 1e-4;
const RINGBUF_DURATION_SECS: usize = 4;
const MIN_RINGBUF_CAPACITY: usize = 16_384;
const WRITER_POLL_INTERVAL: Duration = Duration::from_millis(15);
const STOP_SETTLE_DELAY: Duration = Duration::from_millis(5);
const DRAIN_CHUNK_SAMPLES: usize = 4096;
const WAV_HEADER_BYTES: usize = 44;
const MAX_WAV_DATA_BYTES: u64 = (u32::MAX as u64) - 36;

/// Metadata describing an available audio input device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioInputDeviceInfo {
    pub id: String,
    pub name: String,
    pub channels: u16,
    pub is_default: bool,
}

/// Deterministic channel routing for mono voiceover capture from mono or multi-channel interfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputChannelMode {
    #[default]
    MonoMix,
    LeftOnly,
    RightOnly,
}

impl InputChannelMode {
    #[inline]
    fn to_u8(self) -> u8 {
        match self {
            Self::MonoMix => 0,
            Self::LeftOnly => 1,
            Self::RightOnly => 2,
        }
    }

    #[inline]
    fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::LeftOnly,
            2 => Self::RightOnly,
            _ => Self::MonoMix,
        }
    }
}

/// Live microphone input level snapshot for UI VU metering and silent-input detection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputLevels {
    pub rms_db: f32,
    pub peak_db: f32,
    pub peak_linear: f32,
}

impl Default for InputLevels {
    fn default() -> Self {
        Self {
            rms_db: SILENCE_DB,
            peak_db: SILENCE_DB,
            peak_linear: 0.0,
        }
    }
}

/// Finalized voiceover recording artifact metadata returned by [`AudioRecorder::stop_recording`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedAudio {
    pub path: PathBuf,
    pub duration_us: Micros,
    pub sample_rate: u32,
    pub dropped_samples: u64,
    pub all_silent: bool,
}

/// Errors produced during input device discovery, stream initialization, or WAV writing.
#[derive(Debug, Error)]
pub enum RecorderError {
    #[error("no audio input device available")]
    NoInputDevice,

    #[error("audio input device not found: {0}")]
    DeviceNotFound(String),

    #[error("failed to open audio input stream: {0}")]
    StreamOpen(String),

    #[error("recorder is already recording")]
    AlreadyRecording,

    #[error("recorder is not currently recording")]
    NotRecording,

    #[error("recording I/O error: {0}")]
    Io(String),
}

/// Downmixes a single interleaved audio frame into a mono sample according to `mode`.
///
/// - Empty frame -> `0.0`.
/// - Mono (`len == 1`) -> `frame[0]` regardless of `mode`.
/// - Multi-channel (`len >= 2`):
///   - `MonoMix`: arithmetic mean across all channels.
///   - `LeftOnly`: `frame[0]`.
///   - `RightOnly`: `frame[1]`.
#[inline]
pub fn downmix_frame(frame: &[f32], mode: InputChannelMode) -> f32 {
    match frame.len() {
        0 => 0.0,
        1 => frame[0],
        n => match mode {
            InputChannelMode::MonoMix => {
                let mut sum = 0.0_f32;
                for &s in frame {
                    sum += s;
                }
                sum / (n as f32)
            }
            InputChannelMode::LeftOnly => frame[0],
            InputChannelMode::RightOnly => frame[1],
        },
    }
}

/// Returns `true` when the recorded peak linear amplitude is effectively silent
/// (e.g., macOS TCC-denied zero buffers or a hardware-muted microphone).
#[inline]
pub fn is_recording_silent(max_peak_linear: f32) -> bool {
    !max_peak_linear.is_finite() || max_peak_linear < SILENCE_PEAK_THRESHOLD
}

#[inline]
fn linear_to_db(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.001 {
        SILENCE_DB
    } else {
        (20.0 * v.log10()).clamp(SILENCE_DB, 0.0)
    }
}

#[inline]
fn frames_to_micros(frames: u64, sample_rate: u32) -> Micros {
    if sample_rate == 0 {
        return 0;
    }
    ((frames as u128 * MICROS_PER_SEC as u128) / (sample_rate as u128)) as Micros
}

/// Assigns stable disambiguated IDs (`"<name>"`, `"<name>#2"`, ...) and moves the default device
/// to index 0 while preserving the relative order of remaining devices.
fn build_disambiguated_device_list<T>(
    raw: Vec<(String, u16, T)>,
    default_name: Option<&str>,
) -> Vec<(AudioInputDeviceInfo, T)> {
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    let mut default_assigned = false;
    let mut entries = Vec::with_capacity(raw.len());

    for (name, channels, payload) in raw {
        let count = name_counts.entry(name.clone()).or_insert(0);
        *count += 1;
        let id = if *count == 1 {
            name.clone()
        } else {
            format!("{name}#{count}")
        };
        let is_default = if !default_assigned && default_name == Some(name.as_str()) {
            default_assigned = true;
            true
        } else {
            false
        };
        entries.push((
            AudioInputDeviceInfo {
                id,
                name,
                channels,
                is_default,
            },
            payload,
        ));
    }

    if let Some(default_idx) = entries.iter().position(|(info, _)| info.is_default)
        && default_idx > 0
    {
        let default_entry = entries.remove(default_idx);
        entries.insert(0, default_entry);
    }

    entries
}

fn resolve_device_input_config(device: &cpal::Device) -> Option<cpal::SupportedStreamConfig> {
    if let Ok(cfg) = device.default_input_config() {
        return Some(cfg);
    }
    device
        .supported_input_configs()
        .ok()
        .and_then(|configs| {
            configs
                .into_iter()
                .max_by_key(|range| range.max_sample_rate().0)
                .map(|range| range.with_max_sample_rate())
        })
}

fn enumerate_cpal_input_devices() -> Vec<(AudioInputDeviceInfo, cpal::Device)> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|d| d.name().ok());
    let mut raw: Vec<(String, u16, cpal::Device)> = Vec::new();

    if let Ok(devices) = host.input_devices() {
        for (idx, device) in devices.enumerate() {
            let Some(cfg) = resolve_device_input_config(&device) else {
                continue;
            };
            let name = device
                .name()
                .unwrap_or_else(|_| format!("Input Device {}", idx + 1));
            raw.push((name, cfg.channels(), device));
        }
    }

    if raw.is_empty()
        && let Some(device) = host.default_input_device()
        && let Some(cfg) = resolve_device_input_config(&device)
    {
        let name = device
            .name()
            .unwrap_or_else(|_| "Default Input Device".to_string());
        raw.push((name, cfg.channels(), device));
    }

    build_disambiguated_device_list(raw, default_name.as_deref())
}

/// Lists available OS audio input devices with the system default listed first (`is_default == true`).
pub fn list_input_devices() -> Vec<AudioInputDeviceInfo> {
    enumerate_cpal_input_devices()
        .into_iter()
        .map(|(info, _)| info)
        .collect()
}

fn select_input_device(
    device_id: Option<&str>,
) -> Result<(AudioInputDeviceInfo, cpal::Device), RecorderError> {
    let devices = enumerate_cpal_input_devices();
    match device_id {
        None => devices
            .into_iter()
            .next()
            .ok_or(RecorderError::NoInputDevice),
        Some(target_id) => devices
            .into_iter()
            .find(|(info, _)| info.id == target_id)
            .ok_or_else(|| RecorderError::DeviceNotFound(target_id.to_string())),
    }
}

fn encode_wav_header(sample_rate: u32, data_bytes: u32) -> [u8; WAV_HEADER_BYTES] {
    let mut hdr = [0u8; WAV_HEADER_BYTES];
    let riff_size = 36u32.saturating_add(data_bytes);
    let num_channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let block_align: u16 = num_channels * (bits_per_sample / 8);
    let byte_rate: u32 = sample_rate.saturating_mul(block_align as u32);

    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&riff_size.to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    hdr[22..24].copy_from_slice(&num_channels.to_le_bytes());
    hdr[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    hdr[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    hdr[32..34].copy_from_slice(&block_align.to_le_bytes());
    hdr[34..36].copy_from_slice(&bits_per_sample.to_le_bytes());
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    hdr
}

/// Incremental 16-bit mono PCM RIFF/WAVE writer that patches exact header sizes on [`finish`](Self::finish).
pub struct StreamingWavWriter {
    path: PathBuf,
    writer: BufWriter<File>,
    frames_written: u64,
}

impl StreamingWavWriter {
    /// Creates `path` (creating missing parent directories) and writes a 44-byte placeholder WAV header.
    pub fn create(path: &Path, sample_rate: u32) -> io::Result<Self> {
        if sample_rate == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "WAV sample rate must be greater than 0",
            ));
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        let placeholder = encode_wav_header(sample_rate, 0);
        writer.write_all(&placeholder)?;
        Ok(Self {
            path: path.to_path_buf(),
            writer,
            frames_written: 0,
        })
    }

    /// Appends mono `f32` samples clamped to `[-1.0, 1.0]` as little-endian 16-bit PCM.
    pub fn write_samples(&mut self, mono_f32: &[f32]) -> io::Result<()> {
        if mono_f32.is_empty() {
            return Ok(());
        }
        let next_frames = self
            .frames_written
            .checked_add(mono_f32.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "WAV frame count overflow"))?;
        let next_bytes = next_frames
            .checked_mul(2)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "WAV byte length overflow"))?;
        if next_bytes > MAX_WAV_DATA_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WAV file exceeds 4 GiB RIFF limit",
            ));
        }

        let mut byte_buf = [0u8; 2048];
        for chunk in mono_f32.chunks(byte_buf.len() / 2) {
            let mut offset = 0usize;
            for &sample in chunk {
                let clean = if sample.is_nan() {
                    0.0
                } else {
                    sample.clamp(-1.0, 1.0)
                };
                let pcm = (clean * (i16::MAX as f32)).round() as i16;
                let le = pcm.to_le_bytes();
                byte_buf[offset] = le[0];
                byte_buf[offset + 1] = le[1];
                offset += 2;
            }
            self.writer.write_all(&byte_buf[..offset])?;
            self.frames_written += chunk.len() as u64;
        }
        Ok(())
    }

    /// Returns the total number of mono frames written so far.
    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// Flushes PCM data, patches RIFF and `data` chunk lengths in the header, and returns total frames written.
    pub fn finish(mut self) -> io::Result<u64> {
        self.writer.flush()?;
        let data_bytes_u64 = self.frames_written.saturating_mul(2);
        let data_bytes = u32::try_from(data_bytes_u64).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "WAV data size exceeds 32-bit RIFF limit",
            )
        })?;
        let riff_size = 36u32.checked_add(data_bytes).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "WAV RIFF chunk size exceeds 32-bit limit",
            )
        })?;

        self.writer.seek(SeekFrom::Start(4))?;
        self.writer.write_all(&riff_size.to_le_bytes())?;
        self.writer.seek(SeekFrom::Start(40))?;
        self.writer.write_all(&data_bytes.to_le_bytes())?;
        self.writer.flush()?;
        Ok(self.frames_written)
    }

    /// Closes the file handle and deletes the partial WAV file from disk.
    pub fn abort(self) {
        let path = self.path;
        drop(self.writer);
        let _ = fs::remove_file(path);
    }
}

struct RecorderShared {
    channel_mode: AtomicU8,
    is_recording: AtomicBool,
    meter_rms: AtomicU32,
    meter_peak: AtomicU32,
    written_frames: AtomicU64,
    dropped_samples: AtomicU64,
    live_peaks: Mutex<Vec<f32>>,
    stream_error: Mutex<Option<String>>,
}

impl RecorderShared {
    fn new(channel_mode: InputChannelMode) -> Self {
        Self {
            channel_mode: AtomicU8::new(channel_mode.to_u8()),
            is_recording: AtomicBool::new(false),
            meter_rms: AtomicU32::new(0.0_f32.to_bits()),
            meter_peak: AtomicU32::new(0.0_f32.to_bits()),
            written_frames: AtomicU64::new(0),
            dropped_samples: AtomicU64::new(0),
            live_peaks: Mutex::new(Vec::new()),
            stream_error: Mutex::new(None),
        }
    }

    fn levels(&self) -> InputLevels {
        let peak_linear = f32::from_bits(self.meter_peak.load(Ordering::Relaxed));
        let rms_linear = f32::from_bits(self.meter_rms.load(Ordering::Relaxed));
        InputLevels {
            rms_db: linear_to_db(rms_linear),
            peak_db: linear_to_db(peak_linear),
            peak_linear,
        }
    }
}

/// Strictly lock-free, allocation-free real-time input callback body.
///
/// Converts interleaved `cpal` samples into mono `f32`, updates lock-free RMS/peak meter atomics,
/// and pushes mono samples into `prod` while `shared.is_recording` is active.
fn process_input_buffer<T>(
    data: &[T],
    channels: usize,
    frame_scratch: &mut [f32],
    shared: &RecorderShared,
    prod: &mut HeapProd<f32>,
) where
    T: Sample,
    f32: FromSample<T>,
{
    let ch = channels.max(1);
    let frames = data.len() / ch;
    if frames == 0 || frame_scratch.len() < ch {
        return;
    }

    let mode = InputChannelMode::from_u8(shared.channel_mode.load(Ordering::Relaxed));
    let recording = shared.is_recording.load(Ordering::Acquire);
    let scratch = &mut frame_scratch[..ch];

    let mut max_abs = 0.0_f32;
    let mut sum_sq = 0.0_f64;
    let mut dropped = 0u64;

    for frame in data.chunks_exact(ch) {
        for (dst, &src) in scratch.iter_mut().zip(frame.iter()) {
            *dst = src.to_sample::<f32>();
        }
        let raw_mono = downmix_frame(scratch, mode);
        let mono = if raw_mono.is_finite() { raw_mono } else { 0.0 };
        let abs = mono.abs();
        if abs > max_abs {
            max_abs = abs;
        }
        sum_sq += (mono as f64) * (mono as f64);

        if recording && prod.try_push(mono).is_err() {
            dropped += 1;
        }
    }

    if dropped > 0 {
        shared.dropped_samples.fetch_add(dropped, Ordering::Relaxed);
    }

    let rms = (sum_sq / (frames as f64)).sqrt() as f32;
    let prev_peak = f32::from_bits(shared.meter_peak.load(Ordering::Relaxed));
    let decayed_peak = if prev_peak < 1e-5 {
        0.0
    } else {
        prev_peak * 0.82
    };
    let next_peak = max_abs.max(decayed_peak);

    shared
        .meter_peak
        .store(next_peak.to_bits(), Ordering::Relaxed);
    shared.meter_rms.store(rms.to_bits(), Ordering::Relaxed);
}

fn build_typed_input_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: Arc<RecorderShared>,
    mut prod: HeapProd<f32>,
) -> Result<cpal::Stream, RecorderError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = (config.channels as usize).max(1);
    let mut frame_scratch = vec![0.0_f32; channels];
    let data_shared = Arc::clone(&shared);
    let err_shared = shared;

    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                // cpal aborts the process if the input callback panics.
                if panic::catch_unwind(AssertUnwindSafe(|| {
                    process_input_buffer(
                        data,
                        channels,
                        &mut frame_scratch,
                        &data_shared,
                        &mut prod,
                    );
                }))
                .is_err()
                {
                    static LOGGED: AtomicBool = AtomicBool::new(false);
                    if !LOGGED.swap(true, Ordering::Relaxed) {
                        warn!("audio input callback panicked; dropping buffer to avoid abort");
                    }
                }
            },
            move |err| {
                let msg = err.to_string();
                warn!("cpal input stream error: {msg}");
                let mut guard = err_shared
                    .stream_error
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if guard.is_none() {
                    *guard = Some(msg);
                }
            },
            None,
        )
        .map_err(|e| RecorderError::StreamOpen(format!("build_input_stream failed: {e}")))
}

fn open_input_stream(
    device: &cpal::Device,
    shared: Arc<RecorderShared>,
) -> Result<(cpal::Stream, u32, u16, SampleFormat, HeapCons<f32>), RecorderError> {
    let supported = resolve_device_input_config(device).ok_or_else(|| {
        RecorderError::StreamOpen("input device reported no supported stream config".to_string())
    })?;
    let sample_format = supported.sample_format();
    let sample_rate = supported.sample_rate().0;
    let channels = supported.channels();
    let config: cpal::StreamConfig = supported.into();

    let rb_capacity = (sample_rate as usize)
        .saturating_mul(RINGBUF_DURATION_SECS)
        .max(MIN_RINGBUF_CAPACITY);
    let (prod, cons) = HeapRb::<f32>::new(rb_capacity).split();

    let stream = match sample_format {
        SampleFormat::F32 => build_typed_input_stream::<f32>(device, &config, shared, prod)?,
        SampleFormat::F64 => build_typed_input_stream::<f64>(device, &config, shared, prod)?,
        SampleFormat::I16 => build_typed_input_stream::<i16>(device, &config, shared, prod)?,
        SampleFormat::I32 => build_typed_input_stream::<i32>(device, &config, shared, prod)?,
        SampleFormat::U16 => build_typed_input_stream::<u16>(device, &config, shared, prod)?,
        other => {
            return Err(RecorderError::StreamOpen(format!(
                "unsupported cpal input sample format: {other}"
            )));
        }
    };

    stream
        .play()
        .map_err(|e| RecorderError::StreamOpen(format!("input stream.play failed: {e}")))?;

    Ok((stream, sample_rate, channels, sample_format, cons))
}

struct ActiveRecording {
    writer: StreamingWavWriter,
    path: PathBuf,
    max_peak_linear: f32,
    peak_window_frames: usize,
    current_window_count: usize,
    current_window_peak: f32,
    io_error: Option<String>,
}

impl ActiveRecording {
    fn new(writer: StreamingWavWriter, path: PathBuf, sample_rate: u32) -> Self {
        Self {
            writer,
            path,
            max_peak_linear: 0.0,
            peak_window_frames: ((sample_rate as usize) / 25).max(1),
            current_window_count: 0,
            current_window_peak: 0.0,
            io_error: None,
        }
    }

    fn ingest_samples(
        &mut self,
        samples: &[f32],
        shared: &RecorderShared,
        pending_peaks: &mut Vec<f32>,
    ) {
        if samples.is_empty() {
            return;
        }
        if self.io_error.is_none()
            && let Err(err) = self.writer.write_samples(samples)
        {
            self.io_error = Some(err.to_string());
        }
        shared
            .written_frames
            .store(self.writer.frames_written(), Ordering::Release);

        pending_peaks.clear();
        for &s in samples {
            let abs = if s.is_finite() { s.abs() } else { 0.0 };
            if abs > self.max_peak_linear {
                self.max_peak_linear = abs;
            }
            if abs > self.current_window_peak {
                self.current_window_peak = abs;
            }
            self.current_window_count += 1;
            if self.current_window_count >= self.peak_window_frames {
                pending_peaks.push(self.current_window_peak.min(1.0));
                self.current_window_count = 0;
                self.current_window_peak = 0.0;
            }
        }
        if !pending_peaks.is_empty() {
            let mut guard = shared
                .live_peaks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.extend_from_slice(pending_peaks);
        }
    }
}

fn drain_consumer(
    cons: &mut HeapCons<f32>,
    active: &mut Option<ActiveRecording>,
    shared: &RecorderShared,
    drain_buf: &mut [f32],
    pending_peaks: &mut Vec<f32>,
) {
    if let Some(rec) = active.as_mut() {
        loop {
            let popped = cons.pop_slice(drain_buf);
            if popped == 0 {
                break;
            }
            rec.ingest_samples(&drain_buf[..popped], shared, pending_peaks);
        }
    } else {
        cons.clear();
    }
}

fn finalize_active_recording(
    rec: ActiveRecording,
    shared: &RecorderShared,
    sample_rate: u32,
) -> Result<RecordedAudio, RecorderError> {
    if let Some(io_err) = rec.io_error {
        rec.writer.abort();
        return Err(RecorderError::Io(io_err));
    }
    let path = rec.path.clone();
    match rec.writer.finish() {
        Ok(frames) => {
            shared.written_frames.store(frames, Ordering::Release);
            Ok(RecordedAudio {
                path: rec.path,
                duration_us: frames_to_micros(frames, sample_rate),
                sample_rate,
                dropped_samples: shared.dropped_samples.load(Ordering::Acquire),
                all_silent: is_recording_silent(rec.max_peak_linear),
            })
        }
        Err(err) => {
            let _ = std::fs::remove_file(&path);
            Err(RecorderError::Io(err.to_string()))
        }
    }
}

enum RecorderCmd {
    Start(PathBuf, mpsc::SyncSender<Result<(), RecorderError>>),
    Stop(mpsc::SyncSender<Result<RecordedAudio, RecorderError>>),
    Cancel(mpsc::SyncSender<()>),
    Shutdown,
}

fn run_recorder_host(
    device_id: Option<String>,
    shared: Arc<RecorderShared>,
    cmd_rx: mpsc::Receiver<RecorderCmd>,
    init_tx: mpsc::SyncSender<Result<(AudioInputDeviceInfo, u32), RecorderError>>,
) {
    let (mut device_info, device) = match select_input_device(device_id.as_deref()) {
        Ok(pair) => pair,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let (stream, sample_rate, channels, sample_format, mut cons) =
        match open_input_stream(&device, Arc::clone(&shared)) {
            Ok(opened) => opened,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };

    device_info.channels = channels;
    info!(
        device = %device_info.name,
        sample_rate,
        channels,
        format = %sample_format,
        "started cpal audio input stream"
    );

    if init_tx.send(Ok((device_info, sample_rate))).is_err() {
        drop(stream);
        return;
    }

    let mut active: Option<ActiveRecording> = None;
    let mut drain_buf = vec![0.0_f32; DRAIN_CHUNK_SAMPLES];
    let mut pending_peaks = Vec::with_capacity(64);

    loop {
        match cmd_rx.recv_timeout(WRITER_POLL_INTERVAL) {
            Ok(RecorderCmd::Start(path, reply)) => {
                if active.is_some() {
                    let _ = reply.send(Err(RecorderError::AlreadyRecording));
                    continue;
                }
                match StreamingWavWriter::create(&path, sample_rate) {
                    Ok(writer) => {
                        shared.is_recording.store(false, Ordering::Release);
                        cons.clear();
                        shared.written_frames.store(0, Ordering::Release);
                        shared.dropped_samples.store(0, Ordering::Release);
                        shared
                            .live_peaks
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clear();
                        active = Some(ActiveRecording::new(writer, path, sample_rate));
                        shared.is_recording.store(true, Ordering::Release);
                        let _ = reply.send(Ok(()));
                    }
                    Err(err) => {
                        let _ = reply.send(Err(RecorderError::Io(err.to_string())));
                    }
                }
            }
            Ok(RecorderCmd::Stop(reply)) => {
                shared.is_recording.store(false, Ordering::Release);
                if active.is_some() {
                    drain_consumer(
                        &mut cons,
                        &mut active,
                        &shared,
                        &mut drain_buf,
                        &mut pending_peaks,
                    );
                    thread::sleep(STOP_SETTLE_DELAY);
                    drain_consumer(
                        &mut cons,
                        &mut active,
                        &shared,
                        &mut drain_buf,
                        &mut pending_peaks,
                    );
                    let rec = active.take().expect("active checked above");
                    let _ = reply.send(finalize_active_recording(rec, &shared, sample_rate));
                } else {
                    let _ = reply.send(Err(RecorderError::NotRecording));
                }
            }
            Ok(RecorderCmd::Cancel(reply)) => {
                shared.is_recording.store(false, Ordering::Release);
                if let Some(rec) = active.take() {
                    rec.writer.abort();
                }
                cons.clear();
                shared.written_frames.store(0, Ordering::Release);
                shared.dropped_samples.store(0, Ordering::Release);
                shared
                    .live_peaks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                let _ = reply.send(());
            }
            Ok(RecorderCmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                shared.is_recording.store(false, Ordering::Release);
                if let Some(rec) = active.take() {
                    rec.writer.abort();
                }
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                drain_consumer(
                    &mut cons,
                    &mut active,
                    &shared,
                    &mut drain_buf,
                    &mut pending_peaks,
                );
            }
        }
    }

    drop(stream);
}

/// Real-time microphone monitor and streaming WAV recorder backed by a dedicated host/writer thread.
pub struct AudioRecorder {
    device_info: AudioInputDeviceInfo,
    sample_rate: u32,
    shared: Arc<RecorderShared>,
    cmd_tx: mpsc::Sender<RecorderCmd>,
    host_thread: Option<JoinHandle<()>>,
}

impl AudioRecorder {
    /// Opens an audio input stream for `device_id` (or the system default when `None`)
    /// in Monitoring mode so input meters respond immediately before recording starts.
    pub fn open(
        device_id: Option<&str>,
        channel_mode: InputChannelMode,
    ) -> Result<Self, RecorderError> {
        let shared = Arc::new(RecorderShared::new(channel_mode));
        let (cmd_tx, cmd_rx) = mpsc::channel::<RecorderCmd>();
        let (init_tx, init_rx) =
            mpsc::sync_channel::<Result<(AudioInputDeviceInfo, u32), RecorderError>>(1);
        let thread_shared = Arc::clone(&shared);
        let owned_id = device_id.map(str::to_string);

        let host_thread = thread::Builder::new()
            .name("audio-recorder-host".to_string())
            .spawn(move || {
                run_recorder_host(owned_id, thread_shared, cmd_rx, init_tx);
            })
            .map_err(|e| RecorderError::StreamOpen(format!("failed to spawn recorder thread: {e}")))?;

        match init_rx.recv() {
            Ok(Ok((device_info, sample_rate))) => Ok(Self {
                device_info,
                sample_rate,
                shared,
                cmd_tx,
                host_thread: Some(host_thread),
            }),
            Ok(Err(err)) => {
                let _ = host_thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = host_thread.join();
                Err(RecorderError::StreamOpen(
                    "recorder host thread terminated during initialization".to_string(),
                ))
            }
        }
    }

    /// Returns metadata for the opened input device.
    pub fn device_info(&self) -> &AudioInputDeviceInfo {
        &self.device_info
    }

    /// Returns the native capture sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Updates channel routing mode atomically without reopening the input stream.
    pub fn set_channel_mode(&self, mode: InputChannelMode) {
        self.shared
            .channel_mode
            .store(mode.to_u8(), Ordering::Relaxed);
    }

    /// Reads the latest lock-free RMS/peak input meter levels.
    pub fn levels(&self) -> InputLevels {
        self.shared.levels()
    }

    /// Returns `true` while actively writing audio samples to disk.
    pub fn is_recording(&self) -> bool {
        self.shared.is_recording.load(Ordering::Acquire)
    }

    /// Returns the duration of audio written so far for the active (or just-finished) take.
    pub fn recorded_duration_us(&self) -> Micros {
        let frames = self.shared.written_frames.load(Ordering::Acquire);
        frames_to_micros(frames, self.sample_rate)
    }

    /// Returns a cloned snapshot of live 40 ms waveform peak buckets (`[0.0, 1.0]`).
    pub fn live_peaks_snapshot(&self) -> Vec<f32> {
        self.shared
            .live_peaks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Takes the most recent stream error reported by the `cpal` error callback, if any.
    pub fn take_stream_error(&self) -> Option<String> {
        self.shared
            .stream_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Begins streaming mono 16-bit PCM WAV recording to `output_path`.
    pub fn start_recording(&mut self, output_path: PathBuf) -> Result<(), RecorderError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(RecorderCmd::Start(output_path, reply_tx))
            .map_err(|_| RecorderError::StreamOpen("recorder host thread stopped".to_string()))?;
        reply_rx
            .recv()
            .map_err(|_| RecorderError::StreamOpen("recorder host thread stopped".to_string()))?
    }

    /// Stops recording, drains buffered audio, finalizes the WAV header, and returns metadata.
    pub fn stop_recording(&mut self) -> Result<RecordedAudio, RecorderError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(RecorderCmd::Stop(reply_tx))
            .map_err(|_| RecorderError::StreamOpen("recorder host thread stopped".to_string()))?;
        reply_rx
            .recv()
            .map_err(|_| RecorderError::StreamOpen("recorder host thread stopped".to_string()))?
    }

    /// Cancels any active recording and deletes the partial WAV file from disk.
    pub fn cancel_recording(&mut self) {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self.cmd_tx.send(RecorderCmd::Cancel(reply_tx)).is_ok() {
            let _ = reply_rx.recv();
        }
    }
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(RecorderCmd::Shutdown);
        if let Some(handle) = self.host_thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_decoder::{TARGET_SAMPLE_RATE, decode_audio_48k_stereo};
    use std::f32::consts::TAU;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_wav(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "colliecut_recorder_{label}_{}_{nanos}.wav",
            std::process::id()
        ))
    }

    #[test]
    fn downmix_frame_handles_mono_and_multichannel_modes() {
        assert!((downmix_frame(&[0.6], InputChannelMode::MonoMix) - 0.6).abs() < 1e-6);
        assert!((downmix_frame(&[0.6], InputChannelMode::LeftOnly) - 0.6).abs() < 1e-6);
        assert!((downmix_frame(&[0.6], InputChannelMode::RightOnly) - 0.6).abs() < 1e-6);

        assert!((downmix_frame(&[0.8, 0.0], InputChannelMode::MonoMix) - 0.4).abs() < 1e-6);
        assert!((downmix_frame(&[0.8, 0.0], InputChannelMode::LeftOnly) - 0.8).abs() < 1e-6);
        assert!((downmix_frame(&[0.8, 0.0], InputChannelMode::RightOnly) - 0.0).abs() < 1e-6);

        assert_eq!(downmix_frame(&[], InputChannelMode::MonoMix), 0.0);
        assert_eq!(downmix_frame(&[], InputChannelMode::LeftOnly), 0.0);
        assert_eq!(downmix_frame(&[], InputChannelMode::RightOnly), 0.0);
    }

    #[test]
    fn streaming_wav_writer_roundtrip_and_clamping_across_sample_rates() {
        for rate in [16_000u32, 44_100, 48_000] {
            let path = unique_temp_wav(&format!("roundtrip_{rate}"));
            let sine_frames = (rate / 4) as usize; // 250 ms
            let mut samples = Vec::with_capacity(sine_frames + 2);
            for i in 0..sine_frames {
                let t = (i as f32) / (rate as f32);
                samples.push(0.5 * (TAU * 440.0 * t).sin());
            }
            samples.push(2.5);
            samples.push(-2.5);

            let mut writer = StreamingWavWriter::create(&path, rate).expect("create wav writer");
            writer.write_samples(&samples).expect("write samples");
            let written_frames = writer.finish().expect("finish wav writer");
            assert_eq!(written_frames, samples.len() as u64);

            let bytes = std::fs::read(&path).expect("read wav bytes");
            assert!(bytes.len() >= 44, "WAV file must have at least 44-byte header");
            assert_eq!(&bytes[0..4], b"RIFF");
            assert_eq!(&bytes[8..12], b"WAVE");
            assert_eq!(&bytes[12..16], b"fmt ");
            assert_eq!(&bytes[36..40], b"data");

            let riff_chunk_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            let data_chunk_size = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
            let expected_data_bytes = (written_frames * 2) as u32;
            assert_eq!(data_chunk_size, expected_data_bytes);
            assert_eq!(riff_chunk_size, 36 + expected_data_bytes);
            assert_eq!(bytes.len(), 44 + expected_data_bytes as usize);

            // Verify clipped samples clamped cleanly to +i16::MAX and -i16::MAX.
            let last_two_offset = bytes.len() - 4;
            let pos_clipped =
                i16::from_le_bytes(bytes[last_two_offset..last_two_offset + 2].try_into().unwrap());
            let neg_clipped = i16::from_le_bytes(
                bytes[last_two_offset + 2..last_two_offset + 4]
                    .try_into()
                    .unwrap(),
            );
            assert_eq!(pos_clipped, i16::MAX);
            assert_eq!(neg_clipped, -i16::MAX);

            let decoded = decode_audio_48k_stereo(&path).expect("decode wav via ffmpeg");
            assert!(!decoded.is_empty(), "decoded PCM should be non-empty for rate {rate}");
            assert!(
                decoded.iter().all(|s| s.is_finite()),
                "all decoded samples must be finite for rate {rate}"
            );

            let decoded_frames_48k = decoded.len() / 2;
            let decoded_secs = (decoded_frames_48k as f64) / (TARGET_SAMPLE_RATE as f64);
            let expected_secs = (samples.len() as f64) / (rate as f64);
            assert!(
                (decoded_secs - expected_secs).abs() < 0.03,
                "duration mismatch for rate {rate}: decoded={decoded_secs:.4}s expected={expected_secs:.4}s"
            );

            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn streaming_wav_writer_abort_removes_partial_file() {
        let path = unique_temp_wav("abort");
        let mut writer = StreamingWavWriter::create(&path, 48_000).expect("create wav writer");
        writer
            .write_samples(&vec![0.25f32; 100])
            .expect("write partial samples");
        assert!(path.exists(), "partial file should exist before abort");
        writer.abort();
        assert!(!path.exists(), "partial file should be removed after abort");
    }

    #[test]
    fn silence_detection_flags_all_zero_vs_audible_buffers() {
        assert!(is_recording_silent(0.0));
        assert!(is_recording_silent(1e-6));
        assert!(!is_recording_silent(0.005));
    }

    #[test]
    fn disambiguate_devices_moves_default_first_and_suffixes_duplicates() {
        let raw = vec![
            ("Built-in Mic".to_string(), 1u16, 10usize),
            ("USB Audio".to_string(), 2, 20),
            ("USB Audio".to_string(), 2, 30),
        ];
        let list = build_disambiguated_device_list(raw, Some("USB Audio"));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].0.id, "USB Audio");
        assert!(list[0].0.is_default);
        assert_eq!(list[0].1, 20);
        assert_eq!(list[1].0.id, "Built-in Mic");
        assert!(!list[1].0.is_default);
        assert_eq!(list[2].0.id, "USB Audio#2");
        assert!(!list[2].0.is_default);
        assert_eq!(list[2].1, 30);
    }

    #[test]
    fn rt_callback_meters_ringbuf_and_overflow_accounting() {
        let shared = RecorderShared::new(InputChannelMode::LeftOnly);
        let (mut prod, mut cons) = HeapRb::<f32>::new(4).split();
        let mut scratch = vec![0.0_f32; 2];

        // While monitoring (not recording), meter updates but ringbuf receives nothing.
        let stereo_monitor = [0.5_f32, 0.0, 0.5, 0.0];
        process_input_buffer(&stereo_monitor, 2, &mut scratch, &shared, &mut prod);
        let lv = shared.levels();
        assert!((lv.peak_linear - 0.5).abs() < 1e-5);
        assert!(lv.peak_db > -7.0 && lv.peak_db < -5.0);
        let mut drained = [0.0_f32; 8];
        assert_eq!(cons.pop_slice(&mut drained), 0);

        // When recording with capacity 4 and 6 frames, 4 are queued and 2 are counted as dropped.
        shared.is_recording.store(true, Ordering::Release);
        let stereo_rec = [0.25_f32, 0.9, 0.5, 0.9, 0.75, 0.9, 1.0, 0.9, 0.1, 0.9, 0.2, 0.9];
        process_input_buffer(&stereo_rec, 2, &mut scratch, &shared, &mut prod);
        assert_eq!(shared.dropped_samples.load(Ordering::Acquire), 2);
        assert_eq!(cons.pop_slice(&mut drained), 4);
        assert_eq!(&drained[..4], &[0.25, 0.5, 0.75, 1.0]);
    }

    #[test]
    fn active_recording_accumulates_40ms_peaks_and_written_frames() {
        let path = unique_temp_wav("peaks");
        let sample_rate = 1_000u32; // 40ms bucket = 40 frames
        let writer = StreamingWavWriter::create(&path, sample_rate).expect("create wav");
        let shared = RecorderShared::new(InputChannelMode::MonoMix);
        let mut active = ActiveRecording::new(writer, path.clone(), sample_rate);
        let mut pending = Vec::new();

        let mut buf = vec![0.2_f32; 40];
        buf.extend(std::iter::repeat_n(0.8_f32, 40));
        active.ingest_samples(&buf, &shared, &mut pending);

        assert_eq!(shared.written_frames.load(Ordering::Acquire), 80);
        let peaks = shared.live_peaks.lock().unwrap().clone();
        assert_eq!(peaks.len(), 2);
        assert!((peaks[0] - 0.2).abs() < 1e-6);
        assert!((peaks[1] - 0.8).abs() < 1e-6);
        assert!(!is_recording_silent(active.max_peak_linear));

        active.writer.abort();
        assert!(!path.exists());
    }

    #[test]
    fn rt_callback_converts_i16_u16_i32_and_f64_sample_formats() {
        let shared = RecorderShared::new(InputChannelMode::MonoMix);
        shared.is_recording.store(true, Ordering::Release);
        let (mut prod, mut cons) = HeapRb::<f32>::new(16).split();
        let mut scratch = vec![0.0_f32; 1];

        let i16_buf = [i16::MAX / 2, -(i16::MAX / 2)];
        process_input_buffer(&i16_buf, 1, &mut scratch, &shared, &mut prod);

        // u16 equilibrium is 32768 (0.0); 49152 is +0.5
        let u16_buf = [32768u16, 49152u16];
        process_input_buffer(&u16_buf, 1, &mut scratch, &shared, &mut prod);

        let i32_buf = [i32::MAX / 2];
        process_input_buffer(&i32_buf, 1, &mut scratch, &shared, &mut prod);

        let f64_buf = [0.25_f64, -0.75_f64];
        process_input_buffer(&f64_buf, 1, &mut scratch, &shared, &mut prod);

        let mut out = [0.0_f32; 16];
        let count = cons.pop_slice(&mut out);
        assert_eq!(count, 7);
        assert!((out[0] - 0.5).abs() < 1e-3);
        assert!((out[1] + 0.5).abs() < 1e-3);
        assert!(out[2].abs() < 1e-3);
        assert!((out[3] - 0.5).abs() < 1e-3);
        assert!((out[4] - 0.5).abs() < 1e-3);
        assert!((out[5] - 0.25).abs() < 1e-6);
        assert!((out[6] + 0.75).abs() < 1e-6);
    }

    #[test]
    fn streaming_wav_writer_creates_missing_parent_directories() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let nested_dir = std::env::temp_dir().join(format!(
            "colliecut_recorder_nested_{}_{nanos}",
            std::process::id()
        ));
        let path = nested_dir.join("sub").join("take.wav");
        assert!(!nested_dir.exists());

        let mut writer = StreamingWavWriter::create(&path, 48_000).expect("create nested wav");
        writer.write_samples(&[0.1, -0.1]).expect("write samples");
        let frames = writer.finish().expect("finish wav");
        assert_eq!(frames, 2);
        assert!(path.exists());

        let _ = std::fs::remove_dir_all(&nested_dir);
    }

    #[test]
    fn finalize_active_recording_removes_orphan_wav_on_finish_error() {
        let path = unique_temp_wav("finish_err_cleanup");
        let mut writer = StreamingWavWriter::create(&path, 48_000).expect("create wav");
        writer.write_samples(&[0.25_f32; 16]).expect("write samples");
        // Force finish() to fail with 32-bit RIFF size overflow while the partial file exists.
        writer.frames_written = u64::from(u32::MAX);
        assert!(path.exists(), "partial file should exist before finish");

        let shared = RecorderShared::new(InputChannelMode::MonoMix);
        let active = ActiveRecording::new(writer, path.clone(), 48_000);
        let res = finalize_active_recording(active, &shared, 48_000);
        assert!(
            matches!(res, Err(RecorderError::Io(_))),
            "expected Io error when WAV finish fails, got {res:?}"
        );
        assert!(
            !path.exists(),
            "orphan unfinalized WAV file must be deleted when finish() returns Err"
        );
    }

    #[test]
    fn streaming_wav_writer_updates_frames_written_across_multiple_chunks() {
        let path = unique_temp_wav("multi_chunk_count");
        let mut writer = StreamingWavWriter::create(&path, 48_000).expect("create wav");
        // 2500 samples spans 3 internal 1024-sample chunks (1024 + 1024 + 452).
        let samples = vec![0.1_f32; 2500];
        writer.write_samples(&samples).expect("write multi-chunk");
        assert_eq!(writer.frames_written(), 2500);
        let total = writer.finish().expect("finish wav");
        assert_eq!(total, 2500);
        let _ = std::fs::remove_file(&path);
    }
}
