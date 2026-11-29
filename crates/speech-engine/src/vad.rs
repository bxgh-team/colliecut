//! Pure-Rust RMS energy Voice Activity Detector (VAD) and silence/pause finder.
//!
//! Operates directly on 48 kHz stereo PCM decoded by `audio-engine` with zero external models
//! or network access, enabling instant talking-head silence removal on every platform.

use std::path::Path;

use project_model::{SpeechSpan, time::Micros};

use crate::SpeechError;

const SAMPLE_RATE_HZ: usize = 48_000;
const CHANNELS: usize = 2;

/// Tuning parameters for RMS energy Voice Activity Detection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadConfig {
    /// Analysis window duration in milliseconds (default: 20 ms).
    pub frame_ms: u32,
    /// Relative margin above adaptive noise floor in dB (default: 10 dB).
    pub margin_above_floor_db: f32,
    /// Absolute ceiling threshold in dBFS (speech must exceed `min(floor + margin, absolute_floor_db)`).
    pub silence_threshold_db: f32,
    /// Minimum pause duration to count as removable silence (default: 450 ms).
    pub min_silence_us: Micros,
    /// Minimum voiced island duration to reject single clicks/pops (default: 120 ms).
    pub min_speech_us: Micros,
    /// Natural breath padding kept on each side of a speech span (default: 80 ms).
    pub pad_us: Micros,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            frame_ms: 20,
            margin_above_floor_db: 10.0,
            silence_threshold_db: -34.0,
            min_silence_us: 450_000,
            min_speech_us: 120_000,
            pad_us: 80_000,
        }
    }
}

/// Output of energy-based speech/silence segmentation on an audio buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct VadReport {
    pub speech_spans: Vec<SpeechSpan>,
    pub silence_spans: Vec<SpeechSpan>,
    pub noise_floor_db: f32,
    pub duration_us: Micros,
}

/// Analyzes interleaved 48 kHz stereo PCM (`[-1.0, 1.0]`) and returns contiguous speech and
/// silence intervals.
pub fn analyze_pcm_vad(pcm_48k_stereo: &[f32], cfg: &VadConfig) -> VadReport {
    let total_frames = pcm_48k_stereo.len() / CHANNELS;
    if total_frames == 0 {
        return VadReport {
            speech_spans: Vec::new(),
            silence_spans: Vec::new(),
            noise_floor_db: -90.0,
            duration_us: 0,
        };
    }

    let duration_us = ((total_frames as i128 * 1_000_000) / SAMPLE_RATE_HZ as i128) as Micros;
    let win_frames = ((SAMPLE_RATE_HZ * cfg.frame_ms.max(5) as usize) / 1000).max(1);
    let win_us = ((win_frames as i128 * 1_000_000) / SAMPLE_RATE_HZ as i128) as Micros;

    let mut frame_dbs = Vec::with_capacity(total_frames.div_ceil(win_frames));
    for start_f in (0..total_frames).step_by(win_frames) {
        let end_f = (start_f + win_frames).min(total_frames);
        let mut sum_sq = 0.0_f64;
        for f in start_f..end_f {
            let l = pcm_48k_stereo[f * CHANNELS] as f64;
            let r = pcm_48k_stereo[f * CHANNELS + 1] as f64;
            let mono = 0.5 * (l + r);
            sum_sq += mono * mono;
        }
        let rms = (sum_sq / ((end_f - start_f).max(1) as f64)).sqrt();
        let db = if rms <= 1e-6 {
            -90.0_f32
        } else {
            (20.0 * rms.log10()) as f32
        };
        frame_dbs.push(db);
    }

    // Estimate noise floor from the 15th percentile energy frame (robust to short quiet dips).
    let mut sorted = frame_dbs.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p15_idx = ((sorted.len() as f32) * 0.15).floor() as usize;
    let noise_floor_db = sorted.get(p15_idx).copied().unwrap_or(-90.0);
    let active_threshold = (noise_floor_db + cfg.margin_above_floor_db)
        .max(cfg.silence_threshold_db)
        .min(-16.0);

    // Collect raw voiced intervals.
    let mut raw_speech: Vec<SpeechSpan> = Vec::new();
    let mut cur_start: Option<Micros> = None;
    for (idx, &db) in frame_dbs.iter().enumerate() {
        let t_start = (idx as Micros) * win_us;
        let t_end = (t_start + win_us).min(duration_us);
        if db >= active_threshold {
            if cur_start.is_none() {
                cur_start = Some(t_start);
            }
        } else if let Some(s) = cur_start.take()
            && t_start.saturating_sub(s) >= cfg.min_speech_us
        {
            raw_speech.push(SpeechSpan {
                start_us: s,
                end_us: t_start,
            });
        }
        if idx + 1 == frame_dbs.len()
            && let Some(s) = cur_start.take()
            && t_end.saturating_sub(s) >= cfg.min_speech_us
        {
            raw_speech.push(SpeechSpan {
                start_us: s,
                end_us: t_end,
            });
        }
    }

    // Apply breath padding and merge spans whose gap is shorter than `min_silence_us`.
    let mut speech_spans: Vec<SpeechSpan> = Vec::new();
    for span in raw_speech {
        let padded_start = span.start_us.saturating_sub(cfg.pad_us);
        let padded_end = span.end_us.saturating_add(cfg.pad_us).min(duration_us);
        if let Some(last) = speech_spans.last_mut()
            && padded_start.saturating_sub(last.end_us) < cfg.min_silence_us
        {
            last.end_us = last.end_us.max(padded_end);
        } else {
            speech_spans.push(SpeechSpan {
                start_us: padded_start,
                end_us: padded_end,
            });
        }
    }

    // Derive complementary silence intervals >= `min_silence_us`.
    let mut silence_spans: Vec<SpeechSpan> = Vec::new();
    let mut cursor = 0;
    for sp in &speech_spans {
        if sp.start_us.saturating_sub(cursor) >= cfg.min_silence_us {
            silence_spans.push(SpeechSpan {
                start_us: cursor,
                end_us: sp.start_us,
            });
        }
        cursor = cursor.max(sp.end_us);
    }
    if duration_us.saturating_sub(cursor) >= cfg.min_silence_us {
        silence_spans.push(SpeechSpan {
            start_us: cursor,
            end_us: duration_us,
        });
    }

    VadReport {
        speech_spans,
        silence_spans,
        noise_floor_db,
        duration_us,
    }
}

/// Decodes audio from `media_path` via `audio-engine` and runs [`analyze_pcm_vad`].
pub fn analyze_file_vad(media_path: &Path, cfg: &VadConfig) -> Result<VadReport, SpeechError> {
    if !media_path.is_file() {
        return Err(SpeechError::MissingFile(media_path.display().to_string()));
    }
    let pcm = audio_engine::decode_audio_48k_stereo(media_path)
        .map_err(|e| SpeechError::Audio(e.to_string()))?;
    Ok(analyze_pcm_vad(&pcm, cfg))
}
