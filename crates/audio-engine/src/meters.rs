//! Lock-free real-time stereo VU peak/RMS meters and Hann-windowed audio scrub grain trigger.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};

use project_model::time::Micros;

const SILENCE_DB: f32 = -60.0;
/// Duration of one audio scrub grain (~65 ms @ 48 kHz = 3,120 stereo frames).
pub const SCRUB_GRAIN_FRAMES_48K: usize = 3_120;

/// Stereo peak & RMS level readout in dBFS (`[-60.0, 0.0]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StereoLevels {
    pub left_peak_db: f32,
    pub right_peak_db: f32,
    pub left_rms_db: f32,
    pub right_rms_db: f32,
}

impl Default for StereoLevels {
    fn default() -> Self {
        Self {
            left_peak_db: SILENCE_DB,
            right_peak_db: SILENCE_DB,
            left_rms_db: SILENCE_DB,
            right_rms_db: SILENCE_DB,
        }
    }
}

struct MetersInner {
    left_peak: AtomicU32,
    right_peak: AtomicU32,
    left_rms: AtomicU32,
    right_rms: AtomicU32,
}

/// Lock-free stereo level meter shared between the real-time audio callback and the UI thread.
#[derive(Clone)]
pub struct AudioMeters {
    inner: Arc<MetersInner>,
}

impl Default for AudioMeters {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioMeters {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(MetersInner {
                left_peak: AtomicU32::new(0.0_f32.to_bits()),
                right_peak: AtomicU32::new(0.0_f32.to_bits()),
                left_rms: AtomicU32::new(0.0_f32.to_bits()),
                right_rms: AtomicU32::new(0.0_f32.to_bits()),
            }),
        }
    }

    /// Updates peak and RMS levels from interleaved stereo `f32` samples with smooth release decay.
    pub fn update_from_interleaved(&self, stereo: &[f32]) {
        let frames = stereo.len() / 2;
        if frames == 0 {
            self.decay_to_silence();
            return;
        }
        let mut lp = 0.0_f32;
        let mut rp = 0.0_f32;
        let mut lsq = 0.0_f64;
        let mut rsq = 0.0_f64;
        for i in 0..frames {
            let l = stereo[i * 2].abs();
            let r = stereo[i * 2 + 1].abs();
            if l > lp {
                lp = l;
            }
            if r > rp {
                rp = r;
            }
            lsq += (l as f64) * (l as f64);
            rsq += (r as f64) * (r as f64);
        }
        let lr = (lsq / frames as f64).sqrt() as f32;
        let rr = (rsq / frames as f64).sqrt() as f32;

        // Fast attack, smooth ballistics decay for readable VU meters.
        let prev_lp = f32::from_bits(self.inner.left_peak.load(Ordering::Relaxed));
        let prev_rp = f32::from_bits(self.inner.right_peak.load(Ordering::Relaxed));
        let next_lp = lp.max(prev_lp * 0.82);
        let next_rp = rp.max(prev_rp * 0.82);

        self.inner
            .left_peak
            .store(next_lp.to_bits(), Ordering::Relaxed);
        self.inner
            .right_peak
            .store(next_rp.to_bits(), Ordering::Relaxed);
        self.inner.left_rms.store(lr.to_bits(), Ordering::Relaxed);
        self.inner.right_rms.store(rr.to_bits(), Ordering::Relaxed);
    }

    /// Smoothly decays meter needles back toward `-60 dBFS` when paused or silent.
    pub fn decay_to_silence(&self) {
        for slot in [
            &self.inner.left_peak,
            &self.inner.right_peak,
            &self.inner.left_rms,
            &self.inner.right_rms,
        ] {
            let prev = f32::from_bits(slot.load(Ordering::Relaxed));
            let next = if prev < 0.0005 { 0.0 } else { prev * 0.75 };
            slot.store(next.to_bits(), Ordering::Relaxed);
        }
    }

    /// Reads the current stereo peak and RMS levels in dBFS (`[-60.0, 0.0]`).
    pub fn snapshot_db(&self) -> StereoLevels {
        let lp = f32::from_bits(self.inner.left_peak.load(Ordering::Relaxed));
        let rp = f32::from_bits(self.inner.right_peak.load(Ordering::Relaxed));
        let lr = f32::from_bits(self.inner.left_rms.load(Ordering::Relaxed));
        let rr = f32::from_bits(self.inner.right_rms.load(Ordering::Relaxed));
        StereoLevels {
            left_peak_db: linear_to_db(lp),
            right_peak_db: linear_to_db(rp),
            left_rms_db: linear_to_db(lr),
            right_rms_db: linear_to_db(rr),
        }
    }
}

#[inline]
fn linear_to_db(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.001 {
        SILENCE_DB
    } else {
        (20.0 * v.log10()).clamp(SILENCE_DB, 0.0)
    }
}

struct ScrubInner {
    pos_us: AtomicI64,
    epoch: AtomicU64,
}

/// Lock-free audio scrub-grain trigger shared between timeline scrubbing and the RT audio callback.
#[derive(Clone)]
pub struct ScrubGrainSlot {
    inner: Arc<ScrubInner>,
}

impl Default for ScrubGrainSlot {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrubGrainSlot {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ScrubInner {
                pos_us: AtomicI64::new(0),
                epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Triggers a crisp ~65 ms Hann-windowed audio scrub grain centered at `pos_us`.
    pub fn trigger(&self, pos_us: Micros) {
        self.inner.pos_us.store(pos_us.max(0), Ordering::Relaxed);
        self.inner.epoch.fetch_add(1, Ordering::Release);
    }

    /// Checks whether a newer scrub grain was requested since `last_epoch`.
    pub fn poll(&self, last_epoch: &mut u64) -> Option<Micros> {
        let cur = self.inner.epoch.load(Ordering::Acquire);
        if cur != *last_epoch {
            *last_epoch = cur;
            Some(self.inner.pos_us.load(Ordering::Relaxed))
        } else {
            None
        }
    }
}

/// Applies a smooth Hann envelope `[0, 1, 0]` across a scrub grain slice to guarantee zero clicks.
#[inline]
pub fn hann_window(sample_idx: usize, total_samples: usize) -> f32 {
    if total_samples <= 1 {
        return 0.0;
    }
    let phase = (sample_idx as f32) / ((total_samples - 1) as f32);
    0.5 * (1.0 - (std::f32::consts::TAU * phase).cos())
}
