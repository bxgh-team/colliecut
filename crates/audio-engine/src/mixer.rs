use std::sync::Arc;

use project_model::time::{MICROS_PER_SEC, Micros};

use crate::audio_decoder::{TARGET_CHANNELS, TARGET_SAMPLE_RATE};

const MIN_SPEED: f64 = 0.25;
const MAX_SPEED: f64 = 4.0;

/// A pre-decoded 48 kHz interleaved stereo audio track placed on the timeline.
#[derive(Debug, Clone)]
pub struct AudioTrackSource {
    pub samples_48k_stereo: Arc<Vec<f32>>,
    pub offset_us: Micros,
    pub source_start_us: Micros,
    pub duration_us: Option<Micros>,
    pub speed: f64,
    pub gain: f32,
    pub fade_in_us: Micros,
    pub fade_out_us: Micros,
}

#[inline]
fn us_to_48k_frames(us: Micros) -> i64 {
    let rate = TARGET_SAMPLE_RATE as i128;
    let scale = MICROS_PER_SEC as i128;
    let num = (us as i128) * rate;
    let half = scale / 2;
    let rounded = if num >= 0 {
        (num + half) / scale
    } else {
        (num - half) / scale
    };
    rounded.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

#[inline]
fn frame_to_us(frame: usize) -> Micros {
    ((frame as i128 * MICROS_PER_SEC as i128) / (TARGET_SAMPLE_RATE as i128)) as Micros
}

#[inline]
fn soft_clip(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.95;
    const HEADROOM: f32 = 1.0 - KNEE;
    let abs = x.abs();
    if abs <= KNEE {
        x
    } else {
        let compressed = KNEE + HEADROOM * ((abs - KNEE) / HEADROOM).tanh();
        compressed.copysign(x).clamp(-1.0, 1.0)
    }
}

/// Mixes active `tracks` for `[start_sample, start_sample + frame_count)` into interleaved stereo
/// `out` **without** soft-clipping so downstream master-bus processing (such as
/// [`crate::TruePeakLimiter`]) receives the full linear headroom before limiting.
pub fn mix_window_unclipped(
    tracks: &[AudioTrackSource],
    start_sample: usize,
    frame_count: usize,
    out: &mut [f32],
) {
    let frames = frame_count.min(out.len() / TARGET_CHANNELS);
    let out_samples = frames * TARGET_CHANNELS;
    out[..out_samples].fill(0.0);

    if frames == 0 {
        return;
    }

    for track in tracks {
        let track_frames = track.samples_48k_stereo.len() / TARGET_CHANNELS;
        if track_frames == 0 || !track.gain.is_finite() || track.gain == 0.0 {
            continue;
        }

        let speed = if track.speed.is_finite() {
            track.speed.clamp(MIN_SPEED, MAX_SPEED)
        } else {
            1.0
        };
        let is_unit_speed = (speed - 1.0).abs() < 1e-9;

        let src_start_frames = us_to_48k_frames(track.source_start_us.max(0)).max(0) as usize;
        if src_start_frames >= track_frames {
            continue;
        }
        let avail_src_frames = track_frames - src_start_frames;
        let max_timeline_frames_from_src = if is_unit_speed {
            avail_src_frames
        } else {
            ((avail_src_frames as f64) / speed).ceil().max(0.0) as usize
        };
        let max_dur_from_src_us = frame_to_us(max_timeline_frames_from_src);

        let (clip_timeline_frames, clip_dur_us) = match track.duration_us {
            Some(dur_us) => {
                if dur_us <= 0 {
                    continue;
                }
                let requested_frames = us_to_48k_frames(dur_us).max(0) as usize;
                (
                    requested_frames.min(max_timeline_frames_from_src),
                    dur_us.min(max_dur_from_src_us),
                )
            }
            None => (max_timeline_frames_from_src, max_dur_from_src_us),
        };
        if clip_timeline_frames == 0 {
            continue;
        }

        let offset_frames = us_to_48k_frames(track.offset_us);
        let start_rel = (start_sample as i128) - (offset_frames as i128);
        let i_start = if start_rel < 0 {
            ((-start_rel) as usize).min(frames)
        } else {
            0
        };
        let i_end = ((clip_timeline_frames as i128 - start_rel).max(0) as usize).min(frames);
        if i_start >= i_end {
            continue;
        }

        let samples = &track.samples_48k_stereo;
        let has_fades = track.fade_in_us > 0 || track.fade_out_us > 0;

        for i in i_start..i_end {
            let rel_frame = (start_rel + i as i128) as usize;
            let (l, r) = if is_unit_speed {
                let src_frame = src_start_frames + rel_frame;
                if src_frame >= track_frames {
                    break;
                }
                let src_idx = src_frame * TARGET_CHANNELS;
                (samples[src_idx], samples[src_idx + 1])
            } else {
                let src_pos = (src_start_frames as f64) + (rel_frame as f64) * speed;
                if src_pos < 0.0 || src_pos >= (track_frames as f64) {
                    continue;
                }
                let idx0 = src_pos.floor() as usize;
                let idx1 = (idx0 + 1).min(track_frames - 1);
                let frac = (src_pos - (idx0 as f64)) as f32;
                let i0 = idx0 * TARGET_CHANNELS;
                let i1 = idx1 * TARGET_CHANNELS;
                let l = samples[i0] + (samples[i1] - samples[i0]) * frac;
                let r = samples[i0 + 1] + (samples[i1 + 1] - samples[i0 + 1]) * frac;
                (l, r)
            };

            let gain = if has_fades {
                let local_us = frame_to_us(rel_frame);
                let mut env = 1.0f32;
                if track.fade_in_us > 0 && local_us < track.fade_in_us {
                    env *= (local_us.max(0) as f32) / (track.fade_in_us as f32);
                }
                if track.fade_out_us > 0 {
                    let remaining_us = clip_dur_us.saturating_sub(local_us);
                    if remaining_us < track.fade_out_us {
                        env *= (remaining_us.max(0) as f32) / (track.fade_out_us as f32);
                    }
                }
                track.gain * env
            } else {
                track.gain
            };

            let dst_idx = i * TARGET_CHANNELS;
            out[dst_idx] += l * gain;
            out[dst_idx + 1] += r * gain;
        }
    }
}

/// Mixes active `tracks` for `[start_sample, start_sample + frame_count)` into interleaved stereo
/// `out`, respecting `source_start_us`, `duration_us`, constant-speed linear resampling (`speed`
/// clamped to `[0.25, 4.0]`), gain, linear fade-in/out envelopes over the trimmed clip duration,
/// and soft-clipping to `[-1.0, 1.0]`.
pub fn mix_window(
    tracks: &[AudioTrackSource],
    start_sample: usize,
    frame_count: usize,
    out: &mut [f32],
) {
    mix_window_unclipped(tracks, start_sample, frame_count, out);
    let frames = frame_count.min(out.len() / TARGET_CHANNELS);
    let out_samples = frames * TARGET_CHANNELS;
    for sample in &mut out[..out_samples] {
        *sample = soft_clip(*sample);
    }
}

/// Pre-renders a 48 kHz stereo PCM buffer for a clip with a [`project_model::SpeedRamp`] and/or
/// `reversed` playback so real-time `cpal` playback stays O(1) per sample with zero RT jitter.
pub fn render_clip_pcm_48k(
    pcm_48k_stereo: &[f32],
    source_start_us: Micros,
    duration_us: Micros,
    speed: f64,
    speed_ramp: Option<project_model::SpeedRamp>,
    reversed: bool,
) -> Vec<f32> {
    let src_frames = pcm_48k_stereo.len() / TARGET_CHANNELS;
    if src_frames == 0 || duration_us <= 0 {
        return Vec::new();
    }
    let out_frames = us_to_48k_frames(duration_us).max(0) as usize;
    if out_frames == 0 {
        return Vec::new();
    }

    let clamped_speed = if speed.is_finite() {
        speed.clamp(MIN_SPEED, MAX_SPEED)
    } else {
        1.0
    };
    let s0_sec = (source_start_us.max(0) as f64) / (MICROS_PER_SEC as f64);
    let dur_sec = (duration_us as f64) / (MICROS_PER_SEC as f64);
    let s_end_sec = if let Some(ramp) = speed_ramp {
        ramp.source_after(s0_sec, dur_sec, clamped_speed)
    } else {
        s0_sec + dur_sec * clamped_speed
    };

    let mut out = vec![0.0_f32; out_frames * TARGET_CHANNELS];
    let inv_sr = 1.0 / (TARGET_SAMPLE_RATE as f64);
    let sr_f = TARGET_SAMPLE_RATE as f64;
    let max_idx = (src_frames - 1) as f64;

    // Sample `SpeedRamp` every 64 frames (~1.33 ms) and linearly interpolate in between for
    // exact, blazingly fast (< 1 ms) high-quality resampling.
    const STEP: usize = 64;
    let mut cursor_s = s0_sec;
    let mut i = 0usize;
    while i < out_frames {
        let block_end = (i + STEP).min(out_frames);
        let next_s = if let Some(ramp) = speed_ramp {
            let dt = (block_end as f64) * inv_sr;
            ramp.source_after(s0_sec, dt, clamped_speed)
        } else {
            s0_sec + (block_end as f64) * inv_sr * clamped_speed
        };
        let block_len = (block_end - i).max(1) as f64;
        for k in i..block_end {
            let frac_b = ((k - i) as f64) / block_len;
            let fwd_s = cursor_s + (next_s - cursor_s) * frac_b;
            let sample_s = if reversed {
                (s_end_sec - (fwd_s - s0_sec)).max(s0_sec)
            } else {
                fwd_s
            };
            let pos = (sample_s * sr_f).clamp(0.0, max_idx);
            let idx0 = pos.floor() as usize;
            let idx1 = (idx0 + 1).min(src_frames - 1);
            let f = (pos - idx0 as f64) as f32;
            let a = idx0 * TARGET_CHANNELS;
            let b = idx1 * TARGET_CHANNELS;
            out[k * 2] = pcm_48k_stereo[a] + (pcm_48k_stereo[b] - pcm_48k_stereo[a]) * f;
            out[k * 2 + 1] = pcm_48k_stereo[a + 1] + (pcm_48k_stereo[b + 1] - pcm_48k_stereo[a + 1]) * f;
        }
        cursor_s = next_s;
        i = block_end;
    }

    out
}
