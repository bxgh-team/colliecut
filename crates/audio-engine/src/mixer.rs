use std::sync::Arc;

use project_model::time::{MICROS_PER_SEC, Micros};

use crate::audio_decoder::{TARGET_CHANNELS, TARGET_SAMPLE_RATE};

/// A pre-decoded 48 kHz interleaved stereo audio track placed on the timeline.
#[derive(Debug, Clone)]
pub struct AudioTrackSource {
    pub samples_48k_stereo: Arc<Vec<f32>>,
    pub offset_us: Micros,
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
/// `out`, applying gain, linear fade-in/out envelopes, and soft-clipping to `[-1.0, 1.0]`.
pub fn mix_window(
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
        if track_frames == 0 || track.gain == 0.0 {
            continue;
        }

        let offset_frames = us_to_48k_frames(track.offset_us);
        let start_rel = (start_sample as i128) - (offset_frames as i128);
        let i_start = if start_rel < 0 {
            ((-start_rel) as usize).min(frames)
        } else {
            0
        };
        let i_end = ((track_frames as i128 - start_rel).max(0) as usize).min(frames);
        if i_start >= i_end {
            continue;
        }

        let samples = &track.samples_48k_stereo;
        let has_fades = track.fade_in_us > 0 || track.fade_out_us > 0;
        let track_duration_us = if has_fades {
            frame_to_us(track_frames)
        } else {
            0
        };

        for i in i_start..i_end {
            let src_frame = (start_rel + i as i128) as usize;
            let gain = if has_fades {
                let local_us = frame_to_us(src_frame);
                let mut env = 1.0f32;
                if track.fade_in_us > 0 && local_us < track.fade_in_us {
                    env *= (local_us.max(0) as f32) / (track.fade_in_us as f32);
                }
                if track.fade_out_us > 0 {
                    let remaining_us = track_duration_us.saturating_sub(local_us);
                    if remaining_us < track.fade_out_us {
                        env *= (remaining_us.max(0) as f32) / (track.fade_out_us as f32);
                    }
                }
                track.gain * env
            } else {
                track.gain
            };

            let src_idx = src_frame * TARGET_CHANNELS;
            let dst_idx = i * TARGET_CHANNELS;
            out[dst_idx] += samples[src_idx] * gain;
            out[dst_idx + 1] += samples[src_idx + 1] * gain;
        }
    }

    for sample in &mut out[..out_samples] {
        *sample = soft_clip(*sample);
    }
}
