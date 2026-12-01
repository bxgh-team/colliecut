//! Broadcast-grade 4× oversampled lookahead True-Peak Limiter (`-1.5 dBFS` default ceiling).
//!
//! Designed for CollieCut's master audio export bus (48 kHz interleaved stereo) so `-14 LUFS`
//! normalized voiceover + BGM + SFX mixes never suffer inter-sample clipping or harsh AAC
//! encoder overshoots while remaining bit-exact transparent for signals below ceiling.

use crate::audio_decoder::{TARGET_CHANNELS, TARGET_SAMPLE_RATE};
use crate::mixer::{AudioTrackSource, mix_window_unclipped};

/// Default broadcast true-peak ceiling in dBFS (`-1.5 dBFS`, ITU-R BS.1770 / streaming safe).
pub const DEFAULT_TRUE_PEAK_CEILING_DBFS: f32 = -1.5;

/// Default lookahead horizon in 48 kHz frames (`4.0 ms` = 192 frames).
pub const DEFAULT_LIMITER_LOOKAHEAD_FRAMES: usize = 192;

/// Default smooth release time constant in milliseconds (`80 ms`).
const DEFAULT_RELEASE_MS: f32 = 80.0;

/// Converts decibels (dBFS) to linear amplitude.
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Converts a positive linear amplitude to dBFS (clamped at `-120.0 dBFS` for silence).
#[inline]
pub fn linear_to_dbfs(amp: f32) -> f32 {
    if !amp.is_finite() || amp <= 1e-6 {
        -120.0
    } else {
        20.0 * amp.log10()
    }
}

/// Estimates the 4× oversampled inter-sample peak across the interval `[s1, s2]` using a
/// 4-point cubic Catmull-Rom spline through `(s0, s1, s2, s3)`.
#[inline]
fn catmull_rom_4x_peak(s0: f32, s1: f32, s2: f32, s3: f32) -> f32 {
    let mut peak = s1.abs().max(s2.abs());
    let a0 = -0.5 * s0 + 1.5 * s1 - 1.5 * s2 + 0.5 * s3;
    let a1 = s0 - 2.5 * s1 + 2.0 * s2 - 0.5 * s3;
    let a2 = -0.5 * s0 + 0.5 * s2;
    let a3 = s1;
    // Evaluate at sub-sample phases t = 0.25, 0.50, 0.75.
    for t in [0.25_f32, 0.5_f32, 0.75_f32] {
        let y = ((a0 * t + a1) * t + a2) * t + a3;
        peak = peak.max(y.abs());
    }
    peak
}

/// Measures the 4× oversampled true peak of an interleaved 48 kHz stereo buffer in dBFS.
pub fn measure_true_peak_dbfs(interleaved_stereo: &[f32]) -> f32 {
    let frames = interleaved_stereo.len() / TARGET_CHANNELS;
    if frames == 0 {
        return -120.0;
    }
    let mut max_peak = 0.0_f32;
    let sample_at = |frame: isize, ch: usize| -> f32 {
        let clamped = frame.clamp(0, (frames - 1) as isize) as usize;
        let v = interleaved_stereo[clamped * TARGET_CHANNELS + ch];
        if v.is_finite() { v } else { 0.0 }
    };
    for i in 0..frames {
        let idx = i as isize;
        let tp_l = catmull_rom_4x_peak(
            sample_at(idx - 1, 0),
            sample_at(idx, 0),
            sample_at(idx + 1, 0),
            sample_at(idx + 2, 0),
        );
        let tp_r = catmull_rom_4x_peak(
            sample_at(idx - 1, 1),
            sample_at(idx, 1),
            sample_at(idx + 1, 1),
            sample_at(idx + 2, 1),
        );
        max_peak = max_peak.max(tp_l).max(tp_r);
    }
    linear_to_dbfs(max_peak)
}

/// Stereo-linked 4× oversampled lookahead brickwall True-Peak Limiter.
///
/// Feed frames via [`Self::push_frame`] (or process a full slice with [`Self::limit_buffer_zero_delay`]).
/// For streaming export with exact 0-sample A/V sync latency, prime the limiter with
/// `lookahead_frames()` frames ahead of the output cursor, then read one limited frame per
/// pushed lookahead frame.
#[derive(Debug, Clone)]
pub struct TruePeakLimiter {
    ceiling_lin: f32,
    lookahead: usize,
    release_coeff: f32,
    /// Circular delay line storing dry `[L, R]` pairs.
    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    /// Circular buffer storing per-frame stereo-linked 4× true-peak estimates.
    peak_ring: Vec<f32>,
    write_pos: usize,
    /// Last 3 dry frames per channel for 4-point Catmull-Rom true-peak estimation.
    hist_l: [f32; 3],
    hist_r: [f32; 3],
    /// Smoothed current gain envelope in `(0.0, 1.0]`.
    gain: f32,
    /// Maximum gain reduction applied in dB (negative or `0.0`), useful for telemetry.
    max_gr_db: f32,
}

impl TruePeakLimiter {
    /// Creates a limiter with the broadcast default `-1.5 dBFS` ceiling and `4.0 ms` lookahead.
    pub fn broadcast_default() -> Self {
        Self::new(DEFAULT_TRUE_PEAK_CEILING_DBFS, DEFAULT_LIMITER_LOOKAHEAD_FRAMES)
    }

    /// Creates a limiter with a custom ceiling in dBFS (clamped to `[-12.0, -0.1]`) and
    /// lookahead in 48 kHz frames (clamped to `[1, 960]`).
    pub fn new(ceiling_dbfs: f32, lookahead_frames: usize) -> Self {
        let clamped_db = ceiling_dbfs.clamp(-12.0, -0.1);
        let ceiling_lin = db_to_linear(clamped_db);
        let lookahead = lookahead_frames.clamp(1, 960);
        let release_frames = (DEFAULT_RELEASE_MS * 0.001 * TARGET_SAMPLE_RATE as f32).max(1.0);
        let release_coeff = (-1.0_f32 / release_frames).exp();
        Self {
            ceiling_lin,
            lookahead,
            release_coeff,
            delay_l: vec![0.0; lookahead],
            delay_r: vec![0.0; lookahead],
            peak_ring: vec![0.0; lookahead],
            write_pos: 0,
            hist_l: [0.0; 3],
            hist_r: [0.0; 3],
            gain: 1.0,
            max_gr_db: 0.0,
        }
    }

    /// Lookahead delay in 48 kHz frames.
    pub fn lookahead_frames(&self) -> usize {
        self.lookahead
    }

    /// Linear ceiling amplitude (`<= 1.0`).
    pub fn ceiling_linear(&self) -> f32 {
        self.ceiling_lin
    }

    /// Deepest gain reduction applied so far in dB (`<= 0.0`).
    pub fn max_gain_reduction_db(&self) -> f32 {
        self.max_gr_db
    }

    /// Resets internal delay lines and envelope state.
    pub fn reset(&mut self) {
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.peak_ring.fill(0.0);
        self.write_pos = 0;
        self.hist_l = [0.0; 3];
        self.hist_r = [0.0; 3];
        self.gain = 1.0;
        self.max_gr_db = 0.0;
    }

    /// Pushes one stereo frame `(in_l, in_r)` into the lookahead delay line and returns the
    /// delayed limited output frame `(out_l, out_r)` from `lookahead_frames()` earlier.
    #[inline]
    pub fn push_frame(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let l = if in_l.is_finite() { in_l } else { 0.0 };
        let r = if in_r.is_finite() { in_r } else { 0.0 };

        // Estimate 4× oversampled true peak for the newly arriving sample pair.
        let tp_l = catmull_rom_4x_peak(self.hist_l[0], self.hist_l[1], self.hist_l[2], l);
        let tp_r = catmull_rom_4x_peak(self.hist_r[0], self.hist_r[1], self.hist_r[2], r);
        let frame_tp = tp_l.max(tp_r).max(l.abs()).max(r.abs());

        self.hist_l = [self.hist_l[1], self.hist_l[2], l];
        self.hist_r = [self.hist_r[1], self.hist_r[2], r];

        // Read the oldest dry sample before overwriting its ring slot.
        let out_dry_l = self.delay_l[self.write_pos];
        let out_dry_r = self.delay_r[self.write_pos];

        self.delay_l[self.write_pos] = l;
        self.delay_r[self.write_pos] = r;
        self.peak_ring[self.write_pos] = frame_tp;
        self.write_pos += 1;
        if self.write_pos == self.lookahead {
            self.write_pos = 0;
        }

        // Find the peak across the lookahead window (<= 192 floats, fits inside L1 cache).
        let mut window_peak = 0.0_f32;
        for &p in &self.peak_ring {
            if p > window_peak {
                window_peak = p;
            }
        }

        // Target gain required to keep the upcoming window strictly within ceiling.
        // Leave a tiny 0.04 dB safety margin for post-gain Catmull-Rom curvature.
        let safe_ceiling = self.ceiling_lin * 0.995;
        let target_gain = if window_peak > safe_ceiling {
            (safe_ceiling / window_peak).clamp(0.0, 1.0)
        } else {
            1.0
        };

        // Smooth ramp-down over lookahead (fast attack) vs smooth 80 ms release.
        if target_gain < self.gain {
            // Reach target_gain cleanly without step discontinuity; clamp immediately if current
            // dry sample itself would breach ceiling.
            let attack_step = (self.gain - target_gain) / (self.lookahead as f32 * 0.25).max(1.0);
            self.gain = (self.gain - attack_step).max(target_gain);
            let cur_abs = out_dry_l.abs().max(out_dry_r.abs());
            if cur_abs * self.gain > safe_ceiling && cur_abs > 1e-6 {
                self.gain = safe_ceiling / cur_abs;
            }
        } else {
            self.gain = target_gain - (target_gain - self.gain) * self.release_coeff;
            if self.gain > 0.999_95 {
                self.gain = 1.0;
            }
        }

        if self.gain < 0.9999 {
            let gr_db = linear_to_dbfs(self.gain);
            if gr_db < self.max_gr_db {
                self.max_gr_db = gr_db;
            }
        }

        let out_l = (out_dry_l * self.gain).clamp(-self.ceiling_lin, self.ceiling_lin);
        let out_r = (out_dry_r * self.gain).clamp(-self.ceiling_lin, self.ceiling_lin);
        (out_l, out_r)
    }

    /// Limits an entire interleaved 48 kHz stereo buffer in place with exact 0-sample latency
    /// (compensating the internal lookahead delay cleanly).
    pub fn limit_buffer_zero_delay(&mut self, interleaved_stereo: &mut [f32]) {
        let frames = interleaved_stereo.len() / TARGET_CHANNELS;
        if frames == 0 {
            return;
        }
        self.reset();
        let prefill = self.lookahead.min(frames);
        for i in 0..prefill {
            let idx = i * TARGET_CHANNELS;
            let _ = self.push_frame(interleaved_stereo[idx], interleaved_stereo[idx + 1]);
        }
        for i in prefill..frames {
            let in_idx = i * TARGET_CHANNELS;
            let out_idx = (i - prefill) * TARGET_CHANNELS;
            let (ol, or) = self.push_frame(interleaved_stereo[in_idx], interleaved_stereo[in_idx + 1]);
            interleaved_stereo[out_idx] = ol;
            interleaved_stereo[out_idx + 1] = or;
        }
        for i in (frames - prefill)..frames {
            let out_idx = i * TARGET_CHANNELS;
            let (ol, or) = self.push_frame(0.0, 0.0);
            interleaved_stereo[out_idx] = ol;
            interleaved_stereo[out_idx + 1] = or;
        }
    }
}

/// Zero-latency streaming master-bus mixer + `-1.5 dBFS` 4× oversampled [`TruePeakLimiter`]
/// for offline WAV and MP4/AAC exports.
#[derive(Debug, Clone)]
pub struct MasterBusMixer {
    limiter: TruePeakLimiter,
    primed: bool,
    prime_buf: Vec<f32>,
}

impl MasterBusMixer {
    /// Creates a broadcast-default (`-1.5 dBFS`, 4 ms lookahead) streaming master bus.
    pub fn broadcast_default() -> Self {
        let limiter = TruePeakLimiter::broadcast_default();
        let prime_len = limiter.lookahead_frames() * TARGET_CHANNELS;
        Self {
            limiter,
            primed: false,
            prime_buf: vec![0.0; prime_len],
        }
    }

    /// Deepest gain reduction applied across the export so far in dB (`<= 0.0`).
    pub fn max_gain_reduction_db(&self) -> f32 {
        self.limiter.max_gain_reduction_db()
    }

    /// Mixes `[start_sample, start_sample + frame_count)` clamped to `end_sample` and applies the
    /// lookahead [`TruePeakLimiter`] with exact 0-sample A/V sync latency.
    pub fn mix_limited_window(
        &mut self,
        tracks: &[AudioTrackSource],
        start_sample: usize,
        frame_count: usize,
        end_sample: usize,
        out: &mut [f32],
    ) {
        let frames = frame_count.min(out.len() / TARGET_CHANNELS);
        if frames == 0 {
            return;
        }
        let lookahead = self.limiter.lookahead_frames();

        if !self.primed {
            let avail_prime = end_sample.saturating_sub(start_sample).min(lookahead);
            self.prime_buf.fill(0.0);
            if avail_prime > 0 {
                mix_window_unclipped(
                    tracks,
                    start_sample,
                    avail_prime,
                    &mut self.prime_buf[..avail_prime * TARGET_CHANNELS],
                );
            }
            for frame in self.prime_buf.chunks_exact(TARGET_CHANNELS) {
                let _ = self.limiter.push_frame(frame[0], frame[1]);
            }
            self.primed = true;
        }

        // Read the lookahead-shifted raw mix into `out` (zero-padding anything past `end_sample`),
        // then feed each frame into `push_frame` to retrieve the exact 0-latency limited sample.
        let ahead_start = start_sample.saturating_add(lookahead);
        let ahead_avail = end_sample.saturating_sub(ahead_start).min(frames);
        let out_slice = &mut out[..frames * TARGET_CHANNELS];
        out_slice.fill(0.0);
        if ahead_avail > 0 {
            mix_window_unclipped(
                tracks,
                ahead_start,
                ahead_avail,
                &mut out_slice[..ahead_avail * TARGET_CHANNELS],
            );
        }
        for frame in out_slice.chunks_exact_mut(TARGET_CHANNELS) {
            let (ol, or) = self.limiter.push_frame(frame[0], frame[1]);
            frame[0] = ol;
            frame[1] = or;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_passes_sub_ceiling_signal_transparently() {
        let mut limiter = TruePeakLimiter::broadcast_default();
        let frames = 4800;
        let mut pcm = vec![0.0_f32; frames * 2];
        for (i, frame) in pcm.chunks_exact_mut(2).enumerate() {
            let t = (i as f32) / 48_000.0;
            let s = 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
            frame[0] = s;
            frame[1] = -s;
        }
        let orig = pcm.clone();
        limiter.limit_buffer_zero_delay(&mut pcm);
        for (idx, (&a, &b)) in orig.iter().zip(pcm.iter()).enumerate() {
            assert!(
                (a - b).abs() < 1e-6,
                "signal below -1.5 dBFS should pass bit-transparently at sample {idx}: {a} vs {b}"
            );
        }
        assert_eq!(limiter.max_gain_reduction_db(), 0.0);
    }

    #[test]
    fn limiter_brickwalls_hot_multitrack_mix_within_minus_1_5_dbfs_true_peak() {
        let mut limiter = TruePeakLimiter::broadcast_default();
        let frames = 24_000; // 0.5s @ 48 kHz
        let mut pcm = vec![0.0_f32; frames * 2];
        // Construct a nasty hot mix: 12 kHz high-frequency sine (creates large inter-sample peaks)
        // + 440 Hz tone summing to +6 dBFS (amplitude 2.0).
        for (i, frame) in pcm.chunks_exact_mut(2).enumerate() {
            let t = (i as f32) / 48_000.0;
            let hf = 1.2 * (2.0 * std::f32::consts::PI * 12_000.0 * t + 0.785).sin();
            let mid = 0.8 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            frame[0] = hf + mid;
            frame[1] = hf - mid * 0.5;
        }
        let before_tp = measure_true_peak_dbfs(&pcm);
        assert!(before_tp > 3.0, "expected hot input > +3 dBFS, got {before_tp:.2}");

        limiter.limit_buffer_zero_delay(&mut pcm);
        let after_tp = measure_true_peak_dbfs(&pcm);
        assert!(
            after_tp <= DEFAULT_TRUE_PEAK_CEILING_DBFS + 0.08,
            "expected limited true peak <= -1.42 dBFS, got {after_tp:.3} dBFS"
        );
        assert!(
            limiter.max_gain_reduction_db() < -4.0,
            "expected meaningful gain reduction telemetry, got {:.2} dB",
            limiter.max_gain_reduction_db()
        );
    }

    #[test]
    fn master_bus_streaming_chunks_match_zero_delay_buffer_and_hold_ceiling() {
        use std::sync::Arc;
        let frames = 10_000;
        let mut src = vec![0.0_f32; frames * 2];
        for (i, frame) in src.chunks_exact_mut(2).enumerate() {
            let t = (i as f32) / 48_000.0;
            // Impulse burst at frame 2000 + hot sine
            let burst = if (2000..2600).contains(&i) { 1.6 } else { 0.4 };
            let s = burst * (2.0 * std::f32::consts::PI * 3_500.0 * t).sin();
            frame[0] = s;
            frame[1] = s * 0.9;
        }
        let track = AudioTrackSource {
            samples_48k_stereo: Arc::new(src.clone()),
            offset_us: 0,
            source_start_us: 0,
            duration_us: None,
            speed: 1.0,
            gain: 1.0,
            fade_in_us: 0,
            fade_out_us: 0,
        };

        let mut expected = src;
        let mut ref_lim = TruePeakLimiter::broadcast_default();
        ref_lim.limit_buffer_zero_delay(&mut expected);

        let mut bus = MasterBusMixer::broadcast_default();
        let mut streamed = vec![0.0_f32; frames * 2];
        let mut cursor = 0usize;
        while cursor < frames {
            let chunk = (frames - cursor).min(1024);
            bus.mix_limited_window(
                std::slice::from_ref(&track),
                cursor,
                chunk,
                frames,
                &mut streamed[cursor * 2..(cursor + chunk) * 2],
            );
            cursor += chunk;
        }

        for (i, (&a, &b)) in expected.iter().zip(streamed.iter()).enumerate() {
            assert!(
                (a - b).abs() < 1e-6,
                "streaming master bus diverged from zero-delay reference at sample {i}: {a} vs {b}"
            );
        }
        assert!(measure_true_peak_dbfs(&streamed) <= DEFAULT_TRUE_PEAK_CEILING_DBFS + 0.08);
    }
}
