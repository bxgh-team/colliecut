//! Pure-Rust spectral-flux BPM, beat-grid, bar-phase, and per-beat energy detector.
//!
//! Faithful port of Editroom's `MediaAnalyzer.beats`.

use std::path::{Path, PathBuf};

use audio_engine::decode_audio_48k_stereo;
use project_model::time::{MICROS_PER_SEC, Micros};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::AnalyzerError;
use crate::cache::{ANALYSIS_CACHE_VERSION, default_cache_dir, load_cached, store_cached};
use crate::fft::{hann_window, real_fft_magnitudes_into};

const FFT_SIZE: usize = 1024;
const HOP_SIZE: usize = 512;
const ANALYSIS_SAMPLE_RATE: f64 = 22_050.0;
const SOURCE_SAMPLE_RATE: f64 = 48_000.0;

/// Detected tempo, beat timestamps, 4-beat bar phase, and per-beat normalized loudness.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MusicAnalysis {
    pub duration_us: Micros,
    pub bpm: f64,
    pub beats_us: Vec<Micros>,
    /// Index into `beats_us` (mod 4) where 4-beat bars begin (strongest low-bass energy).
    pub bar_phase: usize,
    /// Normalized RMS loudness in `[0.0, 1.0]` for each beat in `beats_us`.
    pub energy: Vec<f32>,
}

impl MusicAnalysis {
    /// Average beat period in microseconds (`60 / bpm * 1_000_000`).
    pub fn period_us(&self) -> Micros {
        if self.bpm <= 0.0 || !self.bpm.is_finite() {
            return 500_000;
        }
        ((60.0 / self.bpm) * (MICROS_PER_SEC as f64)).round() as Micros
    }

    /// Returns `true` when `beat_idx` falls on the first beat of a 4-beat bar.
    pub fn is_bar_start(&self, beat_idx: usize) -> bool {
        beat_idx % 4 == self.bar_phase % 4
    }
}

/// Downsamples interleaved 48 kHz stereo `f32` PCM to 22,050 Hz mono via box-filter averaging.
pub fn downsample_stereo_48k_to_mono_22050(stereo_48k: &[f32]) -> Vec<f32> {
    let in_frames = stereo_48k.len() / 2;
    if in_frames == 0 {
        return Vec::new();
    }

    let ratio = SOURCE_SAMPLE_RATE / ANALYSIS_SAMPLE_RATE;
    let out_len = ((in_frames as f64) / ratio).floor() as usize;
    if out_len == 0 {
        return Vec::new();
    }

    let mut mono = Vec::with_capacity(out_len);
    for j in 0..out_len {
        let start = (j as f64) * ratio;
        let end = (((j + 1) as f64) * ratio).min(in_frames as f64);
        let i0 = start.floor() as usize;
        let i1 = (end.ceil() as usize).min(in_frames);
        let mut weighted_sum = 0.0_f64;
        let mut weight_total = 0.0_f64;
        for i in i0..i1 {
            let seg_lo = (i as f64).max(start);
            let seg_hi = ((i + 1) as f64).min(end);
            let w = (seg_hi - seg_lo).max(0.0);
            if w > 0.0 {
                let sample = 0.5 * (f64::from(stereo_48k[i * 2]) + f64::from(stereo_48k[i * 2 + 1]));
                weighted_sum += sample * w;
                weight_total += w;
            }
        }
        mono.push(if weight_total > 0.0 {
            (weighted_sum / weight_total) as f32
        } else {
            0.0
        });
    }
    mono
}

/// Detects tempo, beat timestamps, bar phase, and per-beat energy from mono `f32` PCM.
///
/// Returns `None` for clips shorter than 6 seconds (or invalid sample rate / insufficient frames).
pub fn analyze_music_pcm(mono: &[f32], sample_rate: f64) -> Option<MusicAnalysis> {
    if sample_rate <= 0.0
        || !sample_rate.is_finite()
        || mono.len() <= FFT_SIZE * 8
        || (mono.len() as f64) <= sample_rate * 6.0
        || !mono.iter().all(|s| s.is_finite())
    {
        return None;
    }

    let window = hann_window(FFT_SIZE);
    let frames = (mono.len() - FFT_SIZE) / HOP_SIZE;
    if frames < 4 {
        return None;
    }

    let half = FFT_SIZE / 2;
    let low_bins = ((150.0 / (sample_rate / (FFT_SIZE as f64))) as usize)
        .max(2)
        .min(half);

    let mut prev = vec![0.0_f32; half];
    let mut flux = vec![0.0_f32; frames];
    let mut low = vec![0.0_f32; frames];
    let mut rms = vec![0.0_f32; frames];
    let mut frame = vec![0.0_f32; FFT_SIZE];
    let mut mag = vec![0.0_f32; half];
    let mut fft_scratch = Vec::with_capacity(FFT_SIZE);

    for f in 0..frames {
        let base = f * HOP_SIZE;
        let mut sq_sum = 0.0_f64;
        for i in 0..FFT_SIZE {
            let v = mono[base + i] * window[i];
            frame[i] = v;
            sq_sum += f64::from(v) * f64::from(v);
        }
        rms[f] = (sq_sum / (FFT_SIZE as f64)).sqrt() as f32;

        real_fft_magnitudes_into(&frame, &mut fft_scratch, &mut mag);

        let mut total = 0.0_f32;
        let mut bass = 0.0_f32;
        for k in 1..half {
            let v = (100.0 * mag[k]).ln_1p();
            let d = v - prev[k];
            if d > 0.0 {
                total += d;
                if k < low_bins {
                    bass += d;
                }
            }
            prev[k] = v;
        }
        flux[f] = total;
        low[f] = bass;
    }

    if rms.iter().copied().fold(0.0_f32, f32::max) <= 1e-6 {
        return None;
    }

    let fps = sample_rate / (HOP_SIZE as f64);
    let env = detrend_envelope(&flux, fps);
    let bass_env = detrend_envelope(&low, fps);

    let env_raw_max = env.iter().copied().fold(0.0_f32, f32::max);
    let bass_raw_max = bass_env.iter().copied().fold(0.0_f32, f32::max);
    if env_raw_max <= 1e-6 && bass_raw_max <= 1e-6 {
        return None;
    }

    // Light 3-tap triangular smoothing for tempo autocorrelation avoids integer-lag bias
    // when sharp percussive onsets span a single analysis frame (e.g. 120 BPM -> lag 21.53).
    let env_ac: Vec<f32> = (0..env.len())
        .map(|i| {
            let prev_v = if i > 0 { env[i - 1] } else { 0.0 };
            let next_v = if i + 1 < env.len() { env[i + 1] } else { 0.0 };
            0.25 * prev_v + 0.5 * env[i] + 0.25 * next_v
        })
        .collect();

    // Tempo estimation via lag autocorrelation in [70.0..=180.0] BPM (step 0.2),
    // combining 1x and 2x beat lags and Gaussian-weighted in log-octave space around 120 BPM.
    let mut best_bpm = 120.0_f64;
    let mut best_score = f64::NEG_INFINITY;
    for bpm_x10 in (700..=1800).step_by(2) {
        let bpm = (bpm_x10 as f64) / 10.0;
        let lag1 = 60.0 / bpm * fps;
        let ac1 = autocorr_at_lag(&env_ac, lag1);
        let ac2 = autocorr_at_lag(&env_ac, lag1 * 2.0);
        let combined = ac1 + 0.5 * ac2;
        let octave = (bpm / 120.0).log2();
        let weight = (-0.5 * octave * octave / (0.9 * 0.9)).exp();
        let weighted = combined * weight;
        if weighted > best_score {
            best_score = weighted;
            best_bpm = bpm;
        }
    }

    let period = 60.0 / best_bpm * fps;

    // Beat-grid phase search combining full-band onset strength and low-bass kick strength.
    let env_top = env_raw_max.max(1e-6);
    let bass_top = bass_raw_max.max(1e-6);
    let pulse: Vec<f32> = env
        .iter()
        .zip(bass_env.iter())
        .map(|(&e, &b)| e / env_top + b / bass_top)
        .collect();

    let mut phase = 0.0_f64;
    let mut phase_score = -1.0_f32;
    let mut p = 0.0_f64;
    while p < period {
        let mut s = 0.0_f32;
        let mut t = p;
        loop {
            let idx = t.round() as usize;
            if idx >= pulse.len() {
                break;
            }
            s += pulse[idx];
            t += period;
        }
        if s > phase_score {
            phase_score = s;
            phase = p;
        }
        p += 0.5;
    }

    // Track beats forward, nudging up to ±8% toward local onset peaks.
    let mut beat_frames = vec![phase];
    let mut t = phase;
    loop {
        let predicted = t + period;
        if (predicted as usize) >= pulse.len().saturating_sub(1) {
            break;
        }
        let lo = (predicted - period * 0.08).max(0.0) as usize;
        let hi = ((predicted + period * 0.08) as usize).min(pulse.len() - 1);
        let mut at = predicted;
        let mut top = 0.0_f32;
        for (i, &val) in pulse.iter().enumerate().take(hi + 1).skip(lo) {
            if val > top {
                top = val;
                at = i as f64;
            }
        }
        t = if top > 0.0 {
            predicted + (at - predicted) * 0.5
        } else {
            predicted
        };
        beat_frames.push(t);
    }

    // Straight-grid linear regression fit for steady tempos (residual < 0.03s),
    // otherwise light 3-tap smoothing for live/drifting tempos.
    if beat_frames.len() > 8 {
        let k = beat_frames.len() as f64;
        let mean_i = (k - 1.0) * 0.5;
        let mean_t = beat_frames.iter().sum::<f64>() / k;
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for (i, &b) in beat_frames.iter().enumerate() {
            let di = (i as f64) - mean_i;
            num += di * (b - mean_t);
            den += di * di;
        }
        if den > 0.0 {
            let slope = num / den;
            let intercept = mean_t - slope * mean_i;
            let fitted: Vec<f64> = (0..beat_frames.len())
                .map(|i| intercept + slope * (i as f64))
                .collect();
            let residual_secs = (beat_frames
                .iter()
                .zip(fitted.iter())
                .map(|(&a, &b)| (a - b) * (a - b))
                .sum::<f64>()
                / k)
                .sqrt()
                / fps;
            if residual_secs < 0.03 {
                beat_frames = fitted.into_iter().filter(|&b| b >= 0.0).collect();
            } else {
                let len = beat_frames.len();
                beat_frames = (0..len)
                    .map(|i| {
                        let lo = i.saturating_sub(1);
                        let hi = (i + 1).min(len - 1);
                        let slice = &beat_frames[lo..=hi];
                        slice.iter().sum::<f64>() / (slice.len() as f64)
                    })
                    .collect();
            }
        }
    }

    if beat_frames.is_empty() {
        return None;
    }

    let bpm = if beat_frames.len() > 1 {
        let first = beat_frames[0];
        let last = beat_frames[beat_frames.len() - 1];
        let avg_beat_secs = (last - first) / ((beat_frames.len() - 1) as f64) / fps;
        if avg_beat_secs > 1e-6 {
            60.0 / avg_beat_secs
        } else {
            best_bpm
        }
    } else {
        best_bpm
    };

    // 4-beat bar phase where bass energy lands hardest (normalized against `bass_top`/`env_top`
    // so 511 full-band bins don't drown out the <150 Hz bass bins, checking ±1 frame around each
    // beat so sub-frame rounding never misses a kick drum transient).
    let mut bar_phase = 0usize;
    let mut bar_score = -1.0_f32;
    let last_frame_idx = (bass_env.len() - 1) as isize;
    for m in 0..4 {
        let mut s = 0.0_f32;
        for (i, &b) in beat_frames.iter().enumerate() {
            if i % 4 == m {
                let k = (b.round() as isize).clamp(0, last_frame_idx) as usize;
                let lo = k.saturating_sub(1);
                let hi = (k + 1).min(bass_env.len() - 1);
                let mut local_peak = 0.0_f32;
                for j in lo..=hi {
                    let score = bass_env[j] / bass_top + 0.25 * (env[j] / env_top);
                    local_peak = local_peak.max(score);
                }
                s += local_peak;
            }
        }
        if s > bar_score {
            bar_score = s;
            bar_phase = m;
        }
    }

    // Per-beat normalized RMS loudness.
    let mut energy = Vec::with_capacity(beat_frames.len());
    for (i, &b) in beat_frames.iter().enumerate() {
        let lo = (b.max(0.0) as usize).min(rms.len());
        let next_b = if i + 1 < beat_frames.len() {
            beat_frames[i + 1]
        } else {
            b + period
        };
        let hi = (next_b.max(0.0) as usize).min(rms.len());
        if hi > lo {
            let sum: f32 = rms[lo..hi].iter().sum();
            energy.push(sum / ((hi - lo) as f32));
        } else {
            energy.push(0.0);
        }
    }
    let energy_top = energy.iter().copied().fold(0.0_f32, f32::max);
    if energy_top > 0.0 {
        for e in &mut energy {
            *e /= energy_top;
        }
    }

    // Window centers correspond to +FFT_SIZE/2 samples.
    let offset_secs = ((FFT_SIZE / 2) as f64) / sample_rate;
    let beats_us: Vec<Micros> = beat_frames
        .iter()
        .map(|&b| ((b / fps + offset_secs) * (MICROS_PER_SEC as f64)).round() as Micros)
        .collect();
    let duration_us = ((mono.len() as f64) / sample_rate * (MICROS_PER_SEC as f64)).round() as Micros;

    if !bpm.is_finite()
        || bpm <= 0.0
        || !energy.iter().all(|e| e.is_finite())
        || !beats_us.windows(2).all(|w| w[1] > w[0])
    {
        return None;
    }

    Some(MusicAnalysis {
        duration_us,
        bpm,
        beats_us,
        bar_phase,
        energy,
    })
}

fn autocorr_at_lag(env: &[f32], lag: f64) -> f64 {
    let l0 = lag as usize;
    if l0 + 1 >= env.len() {
        return 0.0;
    }
    let frac = (lag - (l0 as f64)) as f32;
    let limit = env.len() - l0 - 1;
    let mut s = 0.0_f64;
    for i in 0..limit {
        let v = env[i + l0] * (1.0 - frac) + env[i + l0 + 1] * frac;
        s += f64::from(env[i]) * f64::from(v);
    }
    s / (limit.max(1) as f64)
}

fn detrend_envelope(values: &[f32], fps: f64) -> Vec<f32> {
    let n = values.len();
    let r = ((fps * 0.25) as usize).max(1);
    let mut prefix = vec![0.0_f64; n + 1];
    let mut run = 0.0_f64;
    for (i, &v) in values.iter().enumerate() {
        run += f64::from(v);
        prefix[i + 1] = run;
    }

    let mut out = vec![0.0_f32; n];
    for i in 0..n {
        let lo = i.saturating_sub(r);
        let hi = (i + r + 1).min(n);
        let mean = ((prefix[hi] - prefix[lo]) / ((hi - lo) as f64)) as f32;
        out[i] = (values[i] - mean).max(0.0);
    }
    out
}

/// Decodes `path`'s audio stream, detects BPM/beats/bar phase, and caches the result on disk.
///
/// Returns `Ok(None)` when the file has no audio stream or is shorter than 6 seconds.
pub fn analyze_music(
    path: &Path,
    cache_dir: Option<&Path>,
) -> Result<Option<MusicAnalysis>, AnalyzerError> {
    let resolved_cache_dir: PathBuf = cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_cache_dir);

    if let Some(hit) =
        load_cached::<MusicAnalysis>(&resolved_cache_dir, path, "beat", ANALYSIS_CACHE_VERSION)
    {
        return Ok(Some(hit));
    }

    let stereo_48k = decode_audio_48k_stereo(path)?;
    if stereo_48k.is_empty() {
        return Ok(None);
    }
    let mono = downsample_stereo_48k_to_mono_22050(&stereo_48k);
    let Some(analysis) = analyze_music_pcm(&mono, ANALYSIS_SAMPLE_RATE) else {
        return Ok(None);
    };

    if let Err(err) = store_cached(
        &resolved_cache_dir,
        path,
        "beat",
        ANALYSIS_CACHE_VERSION,
        &analysis,
    ) {
        warn!(
            path = %path.display(),
            error = %err,
            "failed to persist music analysis cache"
        );
    }

    Ok(Some(analysis))
}
