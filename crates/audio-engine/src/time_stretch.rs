//! Pure-Rust WSOLA (Waveform Similarity Overlap-Add) pitch-preserving stereo time-stretching
//! at 48 kHz.

use std::f64::consts::TAU;

use project_model::time::{MICROS_PER_SEC, Micros};

use crate::audio_decoder::{TARGET_CHANNELS, TARGET_SAMPLE_RATE};
use crate::mixer::render_clip_pcm_48k;

/// Analysis/synthesis Hann window length in stereo frames (40 ms @ 48 kHz).
const WIN: usize = 1_920;
/// Synthesis hop size in stereo frames (20 ms @ 48 kHz, 50% overlap -> exact COLA unity gain).
const HS: usize = WIN / 2;
/// Cross-correlation search radius around the nominal analysis cursor (±12 ms @ 48 kHz).
const DELTA: usize = 576;
const MIN_SPEED: f64 = 0.25;
const MAX_SPEED: f64 = 4.0;
const COARSE_CAND_STEP: usize = 4;
const COARSE_SAMPLE_STEP: usize = 2;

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
fn sanitize(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

fn periodic_hann_window() -> [f32; WIN] {
    let mut w = [0.0_f32; WIN];
    let inv_win = TAU / (WIN as f64);
    for (n, slot) in w.iter_mut().enumerate() {
        *slot = (0.5 * (1.0 - (inv_win * (n as f64)).cos())) as f32;
    }
    w
}

/// Computes normalized cross-correlation between `mono[ref_pos..ref_pos + HS]` and
/// `mono[cand..cand + HS]` with optional sample subsampling, plus a tiny distance tie-breaker
/// toward `target_pos` so periodic waveforms prefer the nearest phase-locked peak.
#[inline]
fn ncc_score(
    mono: &[f32],
    ref_pos: usize,
    cand: usize,
    target_pos: usize,
    inv_ref_norm: f32,
    sample_step: usize,
) -> f32 {
    let mut dot = 0.0_f32;
    let mut e_cand = 0.0_f32;
    let mut j = 0;
    while j < HS {
        let r = mono[ref_pos + j];
        let c = mono[cand + j];
        dot += r * c;
        e_cand += c * c;
        j += sample_step;
    }
    let corr = if e_cand > 1e-12 {
        (dot * inv_ref_norm) / e_cand.sqrt()
    } else {
        0.0
    };
    let dist_penalty = 1e-4 * (cand.abs_diff(target_pos) as f32) / (DELTA as f32);
    corr - dist_penalty
}

/// Finds the phase-coherent grain offset in `[target_pos - DELTA, target_pos + DELTA]`
/// (clamped to `[0, max_start]`) maximizing normalized cross-correlation against `ref_pos`.
fn find_best_offset(mono: &[f32], ref_pos: usize, target_pos: usize, max_start: usize) -> usize {
    let search_lo = target_pos.saturating_sub(DELTA);
    let search_hi = target_pos.saturating_add(DELTA).min(max_start);

    if search_lo >= search_hi {
        return search_lo;
    }

    let mut e_ref_coarse = 0.0_f32;
    let mut j = 0;
    while j < HS {
        let r = mono[ref_pos + j];
        e_ref_coarse += r * r;
        j += COARSE_SAMPLE_STEP;
    }
    if e_ref_coarse <= 1e-12 {
        return target_pos;
    }

    let inv_ref_coarse = e_ref_coarse.sqrt().recip();
    let mut coarse_best = target_pos.clamp(search_lo, search_hi);
    let mut coarse_score = f32::NEG_INFINITY;

    let mut cand = search_lo;
    while cand <= search_hi {
        let score = ncc_score(
            mono,
            ref_pos,
            cand,
            target_pos,
            inv_ref_coarse,
            COARSE_SAMPLE_STEP,
        );
        if score > coarse_score {
            coarse_score = score;
            coarse_best = cand;
        }
        cand = cand.saturating_add(COARSE_CAND_STEP);
    }
    // Ensure upper bound candidate is also evaluated when not aligned to step.
    if !(search_hi - search_lo).is_multiple_of(COARSE_CAND_STEP) {
        let score = ncc_score(
            mono,
            ref_pos,
            search_hi,
            target_pos,
            inv_ref_coarse,
            COARSE_SAMPLE_STEP,
        );
        if score > coarse_score {
            coarse_best = search_hi;
        }
    }

    // Fine search around coarse peak at full sample resolution.
    let mut e_ref_full = 0.0_f32;
    for j in 0..HS {
        let r = mono[ref_pos + j];
        e_ref_full += r * r;
    }
    let inv_ref_full = e_ref_full.max(1e-12).sqrt().recip();
    let fine_lo = coarse_best.saturating_sub(COARSE_CAND_STEP).max(search_lo);
    let fine_hi = coarse_best.saturating_add(COARSE_CAND_STEP).min(search_hi);
    let mut best = coarse_best;
    let mut best_score = f32::NEG_INFINITY;
    for cand in fine_lo..=fine_hi {
        let score = ncc_score(mono, ref_pos, cand, target_pos, inv_ref_full, 1);
        if score > best_score {
            best_score = score;
            best = cand;
        }
    }
    best
}

/// Pitch-preserving stereo time-stretch at 48 kHz using WSOLA (Waveform Similarity Overlap-Add).
///
/// - Uses a 40 ms (`1920`-frame) periodic Hann window with 50% (`960`-frame) synthesis hop for exact
///   COLA unity gain without boundary clicks or amplitude overshoot.
/// - Searches `±576` frames (±12 ms) via two-stage coarse-to-fine normalized cross-correlation on
///   a mono downmix, then overlap-adds the phase-locked stereo grain to preserve stereo imaging.
/// - Safely clamps `speed` to `[0.25, 4.0]`, sanitizes NaN/Inf inputs, and falls back cleanly on
///   short buffers (`avail_frames < 1920`).
pub fn time_stretch_wsola_48k_stereo(
    pcm_48k_stereo: &[f32],
    source_start_us: Micros,
    duration_us: Micros,
    speed: f64,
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

    let src_start = us_to_48k_frames(source_start_us.max(0)).max(0) as usize;
    if src_start >= src_frames {
        return vec![0.0_f32; out_frames * TARGET_CHANNELS];
    }

    // Unity speed pass-through with NaN/Inf sanitization.
    if (clamped_speed - 1.0).abs() < 1e-6 {
        let mut out = vec![0.0_f32; out_frames * TARGET_CHANNELS];
        let copy_frames = out_frames.min(src_frames - src_start);
        for i in 0..copy_frames {
            let s = (src_start + i) * TARGET_CHANNELS;
            let d = i * TARGET_CHANNELS;
            out[d] = sanitize(pcm_48k_stereo[s]);
            out[d + 1] = sanitize(pcm_48k_stereo[s + 1]);
        }
        return out;
    }

    let avail_frames = src_frames - src_start;
    if avail_frames < WIN {
        let mut fallback =
            render_clip_pcm_48k(pcm_48k_stereo, source_start_us, duration_us, clamped_speed, None, false);
        for s in &mut fallback {
            *s = sanitize(*s);
        }
        return fallback;
    }

    let num_hops = out_frames.div_ceil(HS);
    let last_nom = if num_hops > 0 {
        (((num_hops - 1) as f64) * (HS as f64) * clamped_speed).round() as usize
    } else {
        0
    };
    let mono_len = last_nom
        .saturating_add(DELTA)
        .saturating_add(WIN)
        .min(avail_frames)
        .max(WIN);
    let max_start = mono_len - WIN;

    // Build mono downmix only for the reachable source span to stay fast on long assets.
    let mut mono = Vec::with_capacity(mono_len);
    for i in 0..mono_len {
        let s = (src_start + i) * TARGET_CHANNELS;
        let l = sanitize(pcm_48k_stereo[s]);
        let r = sanitize(pcm_48k_stereo[s + 1]);
        mono.push(0.5 * (l + r));
    }

    let hann = periodic_hann_window();
    let mut out = vec![0.0_f32; out_frames * TARGET_CHANNELS];
    let mut prev_pos: usize = 0;

    for k in 0..num_hops {
        let out_pos = k * HS;
        let nom_pos = ((k as f64) * (HS as f64) * clamped_speed).round() as usize;
        if k > 0 && nom_pos >= avail_frames {
            // Reached end of source audio; previous grain's falling Hann tail fades smoothly.
            break;
        }

        let best_pos = if k == 0 {
            0
        } else {
            let ref_pos = prev_pos + HS;
            let target_pos = nom_pos.min(max_start);
            find_best_offset(&mono, ref_pos, target_pos, max_start)
        };

        let copy_len = WIN.min(out_frames - out_pos);
        for (j, &hann_w) in hann.iter().enumerate().take(copy_len) {
            // Flat unity gain on the un-overlapped opening half of grain 0; exact COLA Hann everywhere else.
            let w = if k == 0 && j < HS { 1.0 } else { hann_w };
            let s = (src_start + best_pos + j) * TARGET_CHANNELS;
            let d = (out_pos + j) * TARGET_CHANNELS;
            out[d] += sanitize(pcm_48k_stereo[s]) * w;
            out[d + 1] += sanitize(pcm_48k_stereo[s + 1]) * w;
        }
        prev_pos = best_pos;
    }

    out
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use project_model::time::MICROS_PER_SEC;

    use super::*;

    fn sine_48k_stereo(freq_hz: f64, duration_secs: f64) -> Vec<f32> {
        let frames = (48_000.0 * duration_secs).round() as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = (i as f64) / 48_000.0;
            let s = (0.7 * (TAU * freq_hz * t).sin()) as f32;
            out.push(s);
            out.push(s);
        }
        out
    }

    fn measure_zero_crossing_freq_hz(stereo: &[f32], start_frame: usize, end_frame: usize) -> f64 {
        let frames = stereo.len() / 2;
        let s0 = start_frame.min(frames);
        let s1 = end_frame.min(frames);
        assert!(s1 > s0 + 100, "measurement window too short: {s0}..{s1}");

        let mut crossings: Vec<f64> = Vec::new();
        for i in s0..(s1 - 1) {
            let a = stereo[i * 2];
            let b = stereo[(i + 1) * 2];
            if a <= 0.0 && b > 0.0 {
                let frac = (-a / (b - a)) as f64;
                crossings.push((i as f64) + frac);
            }
        }
        assert!(
            crossings.len() >= 10,
            "expected at least 10 upward zero crossings, got {}",
            crossings.len()
        );
        let periods = (crossings.len() - 1) as f64;
        let span_frames = crossings[crossings.len() - 1] - crossings[0];
        periods * 48_000.0 / span_frames
    }

    #[test]
    fn wsola_preserves_440hz_pitch_at_1_5x_and_0_75x_speed() {
        let src = sine_48k_stereo(440.0, 1.0);

        // 1.5x speed: 1.0s source -> 0.666667s output (32,000 frames)
        let dur_fast_us = (MICROS_PER_SEC as f64 / 1.5).round() as Micros;
        let fast = time_stretch_wsola_48k_stereo(&src, 0, dur_fast_us, 1.5);
        let expected_fast_frames = ((dur_fast_us as f64) * 48_000.0 / 1_000_000.0).round() as usize;
        assert_eq!(fast.len(), expected_fast_frames * 2);
        let fast_freq = measure_zero_crossing_freq_hz(&fast, 6_000, expected_fast_frames - 6_000);
        assert!(
            (425.0..=455.0).contains(&fast_freq),
            "expected 1.5x WSOLA pitch within [425, 455] Hz, got {fast_freq:.2} Hz"
        );

        // 0.75x speed: 1.0s source -> 1.333333s output (64,000 frames)
        let dur_slow_us = (MICROS_PER_SEC as f64 / 0.75).round() as Micros;
        let slow = time_stretch_wsola_48k_stereo(&src, 0, dur_slow_us, 0.75);
        let expected_slow_frames = ((dur_slow_us as f64) * 48_000.0 / 1_000_000.0).round() as usize;
        assert_eq!(slow.len(), expected_slow_frames * 2);
        let slow_freq = measure_zero_crossing_freq_hz(&slow, 12_000, expected_slow_frames - 12_000);
        assert!(
            (425.0..=455.0).contains(&slow_freq),
            "expected 0.75x WSOLA pitch within [425, 455] Hz, got {slow_freq:.2} Hz"
        );
    }

    #[test]
    fn wsola_handles_short_buffers_and_extreme_speeds_without_panicking() {
        // 0-frame buffer
        assert!(time_stretch_wsola_48k_stereo(&[], 0, MICROS_PER_SEC, 1.5).is_empty());

        // Zero / negative duration
        let src = sine_48k_stereo(440.0, 0.5);
        assert!(time_stretch_wsola_48k_stereo(&src, 0, 0, 1.5).is_empty());
        assert!(time_stretch_wsola_48k_stereo(&src, 0, -100, 1.5).is_empty());

        // 100-frame short buffer (< WIN=1920)
        let short_buf = vec![0.25_f32; 100 * 2];
        let short_out = time_stretch_wsola_48k_stereo(&short_buf, 0, 100_000, 1.5);
        assert_eq!(short_out.len(), 4_800 * 2);
        assert!(short_out.iter().all(|s| s.is_finite()));

        // Extreme speeds: 0.25x, 4.0x, out-of-range, NaN, Inf
        for spd in [0.25, 4.0, 0.05, 10.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let out = time_stretch_wsola_48k_stereo(&src, 0, 200_000, spd);
            assert_eq!(out.len(), 9_600 * 2, "speed {spd} should produce exact output length");
            assert!(
                out.iter().all(|s| s.is_finite()),
                "speed {spd} produced non-finite sample"
            );
        }

        // Source with NaN / Inf samples is sanitized cleanly
        let mut dirty = sine_48k_stereo(440.0, 0.25);
        dirty[100] = f32::NAN;
        dirty[200] = f32::INFINITY;
        let clean_out = time_stretch_wsola_48k_stereo(&dirty, 0, 150_000, 1.5);
        assert_eq!(clean_out.len(), 7_200 * 2);
        assert!(clean_out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn wsola_slow_mo_tail_is_phase_coherent_without_energy_drop_or_spike() {
        let src = sine_48k_stereo(440.0, 1.0);
        for speed in [0.5, 0.75] {
            let duration_us = (MICROS_PER_SEC as f64 / speed).round() as Micros;
            let out = time_stretch_wsola_48k_stereo(&src, 0, duration_us, speed);
            let out_frames = out.len() / 2;
            let tail_frames = 7_200; // final 150 ms @ 48 kHz
            let tail_start = out_frames - tail_frames;

            assert!(
                out[tail_start * 2..].iter().all(|s| s.is_finite()),
                "speed {speed} tail must be finite"
            );

            // Check 20 ms (960-frame) RMS windows across the final 150 ms:
            // 0.7 peak sine has theoretical RMS = 0.7 / sqrt(2) ~= 0.495.
            for win_start in (tail_start..out_frames).step_by(HS) {
                let win_end = (win_start + HS).min(out_frames);
                if win_end - win_start < HS / 2 {
                    continue;
                }
                let mut sum_sq = 0.0_f64;
                for f in win_start..win_end {
                    let s = f64::from(out[f * 2]);
                    sum_sq += s * s;
                }
                let rms = (sum_sq / ((win_end - win_start) as f64)).sqrt();
                assert!(
                    (0.42..=0.57).contains(&rms),
                    "speed {speed} tail window {win_start}..{win_end} RMS={rms:.4} out of [0.42, 0.57]"
                );
            }

            let tail_freq = measure_zero_crossing_freq_hz(&out, tail_start, out_frames);
            assert!(
                (425.0..=455.0).contains(&tail_freq),
                "expected {speed}x WSOLA tail pitch within [425, 455] Hz, got {tail_freq:.2} Hz"
            );
        }
    }
}
