//! Pure-Rust Voice Cleanup (high-pass rumble filter + smooth RMS noise gate) and 3-band RBJ EQ
//! operating at 48 kHz interleaved stereo with zero external DSP dependencies.

use std::f64::consts::{FRAC_1_SQRT_2, TAU};

use project_model::AudioEnhance;

use crate::audio_decoder::TARGET_SAMPLE_RATE;

const LOW_SHELF_HZ: f64 = 120.0;
const MID_PEAK_HZ: f64 = 2_500.0;
const MID_PEAK_Q: f64 = 1.0;
const HIGH_SHELF_HZ: f64 = 8_000.0;
const SHELF_SLOPE: f64 = 1.0;

const GATE_RMS_TAU_SECS: f64 = 0.008;
const GATE_ATTACK_SECS: f64 = 0.005;
const GATE_RELEASE_SECS: f64 = 0.060;
/// Gentle -24 dB floor attenuation when below threshold so speech tails sound natural.
const GATE_FLOOR_DB: f64 = -24.0;

/// Normalized 2nd-order Direct Form II Transposed Biquad filter for a stereo pair.
#[derive(Debug, Clone, Copy)]
struct StereoBiquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1_l: f64,
    z2_l: f64,
    z1_r: f64,
    z2_r: f64,
}

impl StereoBiquad {
    fn from_coeffs(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        let inv_a0 = 1.0 / a0;
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    /// RBJ 2nd-order Butterworth high-pass filter (`Q = 1/sqrt(2)`).
    fn highpass(freq_hz: f64, sample_rate: f64) -> Self {
        let w0 = TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * FRAC_1_SQRT_2);

        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        Self::from_coeffs(b0, b1, b2, a0, a1, a2)
    }

    /// RBJ low-shelf filter.
    fn low_shelf(freq_hz: f64, gain_db: f64, slope: f64, sample_rate: f64) -> Self {
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let inner = ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0);
        let alpha = 0.5 * sin_w0 * inner.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self::from_coeffs(b0, b1, b2, a0, a1, a2)
    }

    /// RBJ peaking EQ filter.
    fn peaking(freq_hz: f64, gain_db: f64, q: f64, sample_rate: f64) -> Self {
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self::from_coeffs(b0, b1, b2, a0, a1, a2)
    }

    /// RBJ high-shelf filter.
    fn high_shelf(freq_hz: f64, gain_db: f64, slope: f64, sample_rate: f64) -> Self {
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let inner = ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0);
        let alpha = 0.5 * sin_w0 * inner.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self::from_coeffs(b0, b1, b2, a0, a1, a2)
    }

    #[inline]
    fn process_stereo(&mut self, l: f64, r: f64) -> (f64, f64) {
        let yl = self.b0 * l + self.z1_l;
        self.z1_l = self.b1 * l - self.a1 * yl + self.z2_l;
        self.z2_l = self.b2 * l - self.a2 * yl;

        let yr = self.b0 * r + self.z1_r;
        self.z1_r = self.b1 * r - self.a1 * yr + self.z2_r;
        self.z2_r = self.b2 * r - self.a2 * yr;

        (yl, yr)
    }
}

/// Stereo-linked smooth RMS noise gate with gentle -24 dB floor attenuation.
#[derive(Debug, Clone, Copy)]
struct StereoNoiseGate {
    thresh_sq: f64,
    floor_gain: f64,
    rms_coeff: f64,
    attack_coeff: f64,
    release_coeff: f64,
    rms_sq: f64,
    gain: f64,
}

impl StereoNoiseGate {
    fn new(threshold_db: f64, sample_rate: f64) -> Self {
        let floor_gain = 10.0_f64.powf(GATE_FLOOR_DB / 20.0);
        Self {
            thresh_sq: 10.0_f64.powf(threshold_db / 10.0),
            floor_gain,
            rms_coeff: (-1.0 / (GATE_RMS_TAU_SECS * sample_rate)).exp(),
            attack_coeff: (-1.0 / (GATE_ATTACK_SECS * sample_rate)).exp(),
            release_coeff: (-1.0 / (GATE_RELEASE_SECS * sample_rate)).exp(),
            rms_sq: 0.0,
            gain: floor_gain,
        }
    }

    #[inline]
    fn process_stereo(&mut self, l: f64, r: f64) -> (f64, f64) {
        let power = 0.5 * (l * l + r * r);
        self.rms_sq = self.rms_coeff * self.rms_sq + (1.0 - self.rms_coeff) * power;
        let target = if self.rms_sq >= self.thresh_sq {
            1.0
        } else {
            self.floor_gain
        };
        let coeff = if target > self.gain {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.gain = coeff * self.gain + (1.0 - coeff) * target;
        (l * self.gain, r * self.gain)
    }
}

/// Processes an interleaved 48 kHz stereo PCM buffer in place with non-destructive
/// Voice Cleanup (2nd-order Butterworth high-pass, smooth RMS noise gate) and 3-band RBJ EQ.
///
/// Non-finite input samples (`NaN`/`Inf`) and out-of-range parameters are sanitized so outputs
/// are guaranteed 100% finite and numerically stable.
pub fn process_audio_enhance_48k_stereo(samples: &mut [f32], enhance: &AudioEnhance) {
    if samples.is_empty() {
        return;
    }

    let s = enhance.sanitized();
    if s.is_identity() {
        for sample in samples.iter_mut() {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        return;
    }

    let fs = TARGET_SAMPLE_RATE as f64;
    let mut hpf = (s.highpass_hz >= 20.0).then(|| StereoBiquad::highpass(s.highpass_hz as f64, fs));
    let mut gate = (s.noise_gate_db > -79.5).then(|| StereoNoiseGate::new(s.noise_gate_db as f64, fs));
    let mut low = (s.low_db.abs() >= 1e-4)
        .then(|| StereoBiquad::low_shelf(LOW_SHELF_HZ, s.low_db as f64, SHELF_SLOPE, fs));
    let mut mid = (s.mid_db.abs() >= 1e-4)
        .then(|| StereoBiquad::peaking(MID_PEAK_HZ, s.mid_db as f64, MID_PEAK_Q, fs));
    let mut high = (s.high_db.abs() >= 1e-4)
        .then(|| StereoBiquad::high_shelf(HIGH_SHELF_HZ, s.high_db as f64, SHELF_SLOPE, fs));

    let frames = samples.len() / 2;
    for frame in 0..frames {
        let idx = frame * 2;
        let raw_l = samples[idx];
        let raw_r = samples[idx + 1];
        let mut l = if raw_l.is_finite() { raw_l as f64 } else { 0.0 };
        let mut r = if raw_r.is_finite() { raw_r as f64 } else { 0.0 };

        if let Some(ref mut f) = hpf {
            (l, r) = f.process_stereo(l, r);
        }
        if let Some(ref mut g) = gate {
            (l, r) = g.process_stereo(l, r);
        }
        if let Some(ref mut f) = low {
            (l, r) = f.process_stereo(l, r);
        }
        if let Some(ref mut f) = mid {
            (l, r) = f.process_stereo(l, r);
        }
        if let Some(ref mut f) = high {
            (l, r) = f.process_stereo(l, r);
        }

        let out_l = l as f32;
        let out_r = r as f32;
        samples[idx] = if out_l.is_finite() { out_l } else { 0.0 };
        samples[idx + 1] = if out_r.is_finite() { out_r } else { 0.0 };
    }

    // Defensively sanitize a trailing odd sample if caller passed non-stereo-aligned length.
    if samples.len() % 2 == 1 && !samples[samples.len() - 1].is_finite() {
        samples[samples.len() - 1] = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use project_model::AudioEnhance;

    use crate::audio_decoder::TARGET_SAMPLE_RATE;

    use super::process_audio_enhance_48k_stereo;

    fn sine_48k_stereo(freq_hz: f64, amplitude: f64, duration_secs: f64) -> Vec<f32> {
        let frames = (TARGET_SAMPLE_RATE as f64 * duration_secs).round() as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = (i as f64) / (TARGET_SAMPLE_RATE as f64);
            let s = (amplitude * (TAU * freq_hz * t).sin()) as f32;
            out.push(s);
            out.push(s);
        }
        out
    }

    fn rms_db(samples: &[f32], start_frame: usize, end_frame: usize) -> f64 {
        let s0 = start_frame * 2;
        let s1 = (end_frame * 2).min(samples.len());
        let slice = &samples[s0..s1];
        let sum_sq: f64 = slice.iter().map(|&x| (x as f64) * (x as f64)).sum();
        let mean_sq = sum_sq / (slice.len().max(1) as f64);
        10.0 * mean_sq.max(1e-24).log10()
    }

    #[test]
    fn dsp_highpass_attenuates_40hz_rumble_and_preserves_1khz_voice() {
        let enhance = AudioEnhance {
            highpass_hz: 100.0,
            ..AudioEnhance::default()
        };

        let mut rumble = sine_48k_stereo(40.0, 0.5, 1.0);
        let rumble_in_db = rms_db(&rumble, 12_000, 48_000);
        process_audio_enhance_48k_stereo(&mut rumble, &enhance);
        let rumble_out_db = rms_db(&rumble, 12_000, 48_000);
        let rumble_atten_db = rumble_in_db - rumble_out_db;
        assert!(
            rumble_atten_db > 10.0,
            "expected > 10 dB attenuation at 40 Hz with 100 Hz HPF, got {rumble_atten_db:.2} dB"
        );

        let mut voice = sine_48k_stereo(1000.0, 0.5, 1.0);
        let voice_in_db = rms_db(&voice, 12_000, 48_000);
        process_audio_enhance_48k_stereo(&mut voice, &enhance);
        let voice_out_db = rms_db(&voice, 12_000, 48_000);
        let voice_loss_db = (voice_in_db - voice_out_db).abs();
        assert!(
            voice_loss_db < 1.0,
            "expected < 1 dB loss at 1000 Hz with 100 Hz HPF, got {voice_loss_db:.2} dB"
        );
    }

    #[test]
    fn dsp_3band_eq_boosts_2500hz_presence_and_cuts_mid() {
        let boost = AudioEnhance {
            mid_db: 6.0,
            ..AudioEnhance::default()
        };
        let mut boosted = sine_48k_stereo(2500.0, 0.25, 0.5);
        let in_db = rms_db(&boosted, 6_000, 24_000);
        process_audio_enhance_48k_stereo(&mut boosted, &boost);
        let boosted_out_db = rms_db(&boosted, 6_000, 24_000);
        let boost_delta = boosted_out_db - in_db;
        assert!(
            boost_delta > 4.0,
            "expected > 4 dB boost at 2500 Hz for mid_db=+6, got {boost_delta:.2} dB"
        );

        let cut = AudioEnhance {
            mid_db: -6.0,
            ..AudioEnhance::default()
        };
        let mut cut_buf = sine_48k_stereo(2500.0, 0.25, 0.5);
        let cut_in_db = rms_db(&cut_buf, 6_000, 24_000);
        process_audio_enhance_48k_stereo(&mut cut_buf, &cut);
        let cut_out_db = rms_db(&cut_buf, 6_000, 24_000);
        let cut_atten = cut_in_db - cut_out_db;
        assert!(
            cut_atten > 4.0,
            "expected > 4 dB cut at 2500 Hz for mid_db=-6, got {cut_atten:.2} dB"
        );

        // Verify low-shelf (120 Hz) and high-shelf (8000 Hz) shelves respond accurately too.
        let low_boost = AudioEnhance {
            low_db: 6.0,
            ..AudioEnhance::default()
        };
        let mut bass = sine_48k_stereo(60.0, 0.25, 0.5);
        let bass_in = rms_db(&bass, 6_000, 24_000);
        process_audio_enhance_48k_stereo(&mut bass, &low_boost);
        let bass_delta = rms_db(&bass, 6_000, 24_000) - bass_in;
        assert!(
            bass_delta > 4.0,
            "expected > 4 dB boost at 60 Hz for low_db=+6, got {bass_delta:.2} dB"
        );

        let high_cut = AudioEnhance {
            high_db: -6.0,
            ..AudioEnhance::default()
        };
        let mut air = sine_48k_stereo(12_000.0, 0.25, 0.5);
        let air_in = rms_db(&air, 6_000, 24_000);
        process_audio_enhance_48k_stereo(&mut air, &high_cut);
        let air_atten = air_in - rms_db(&air, 6_000, 24_000);
        assert!(
            air_atten > 4.0,
            "expected > 4 dB attenuation at 12 kHz for high_db=-6, got {air_atten:.2} dB"
        );
    }

    #[test]
    fn dsp_noise_gate_silences_quiet_floor_and_passes_speech() {
        let enhance = AudioEnhance {
            noise_gate_db: -42.0,
            ..AudioEnhance::default()
        };

        // Build a 1.5s stereo signal: 0.5s quiet (-55 dBFS) -> 0.5s speech (-12 dBFS) -> 0.5s quiet (-55 dBFS).
        let amp_quiet = 10.0_f64.powf(-55.0 / 20.0);
        let amp_speech = 10.0_f64.powf(-12.0 / 20.0);
        let mut buf = sine_48k_stereo(440.0, amp_quiet, 0.5);
        buf.extend(sine_48k_stereo(440.0, amp_speech, 0.5));
        buf.extend(sine_48k_stereo(440.0, amp_quiet, 0.5));

        let quiet1_in = rms_db(&buf, 4_800, 24_000);
        let speech_in = rms_db(&buf, 28_800, 48_000);
        let quiet2_in = rms_db(&buf, 62_400, 72_000);

        process_audio_enhance_48k_stereo(&mut buf, &enhance);

        let quiet1_out = rms_db(&buf, 4_800, 24_000);
        let speech_out = rms_db(&buf, 28_800, 48_000);
        let quiet2_out = rms_db(&buf, 62_400, 72_000);

        let quiet1_atten = quiet1_in - quiet1_out;
        let speech_diff = (speech_in - speech_out).abs();
        let quiet2_atten = quiet2_in - quiet2_out;

        assert!(
            quiet1_atten > 15.0,
            "expected > 15 dB attenuation on leading quiet floor, got {quiet1_atten:.2} dB"
        );
        assert!(
            speech_diff < 1.0,
            "expected speech at -12 dBFS to pass within 1 dB, got {speech_diff:.2} dB diff"
        );
        assert!(
            quiet2_atten > 15.0,
            "expected > 15 dB attenuation on trailing quiet floor after release, got {quiet2_atten:.2} dB"
        );
    }

    #[test]
    fn dsp_sanitizes_nan_and_extreme_params_without_instability() {
        let extreme = AudioEnhance {
            highpass_hz: 99_999.0,
            noise_gate_db: 500.0,
            low_db: 999.0,
            mid_db: -999.0,
            high_db: f32::INFINITY,
        };
        let mut samples = sine_48k_stereo(1000.0, 0.5, 0.1);
        samples[0] = f32::NAN;
        samples[1] = f32::INFINITY;
        samples[10] = f32::NEG_INFINITY;
        samples[11] = f32::NAN;

        process_audio_enhance_48k_stereo(&mut samples, &extreme);

        assert!(
            samples.iter().all(|s| s.is_finite()),
            "expected 100% finite output samples after sanitizing NaN/Inf and extreme params"
        );
    }
}
