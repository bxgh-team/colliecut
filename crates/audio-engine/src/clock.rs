use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use project_model::time::Micros;

const PLAYING_BIT: u64 = 1u64 << 63;
const POS_MASK: u64 = !PLAYING_BIT;

#[derive(Debug)]
struct ClockInner {
    /// Bit 63 encodes `is_playing`; bits 0..63 store non-negative timeline position in microseconds.
    state: AtomicU64,
    /// Incremented on every `seek` so drivers reset sub-microsecond phase accumulators.
    seek_epoch: AtomicU64,
}

/// Thread-safe, lock-free playback master clock shared between audio output and video/UI consumers.
#[derive(Debug, Clone)]
pub struct MasterClock {
    inner: Arc<ClockInner>,
}

impl Default for MasterClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MasterClock {
    /// Creates a paused `MasterClock` initialized at `0` microseconds.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ClockInner {
                state: AtomicU64::new(0),
                seek_epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Returns the current clock position in microseconds.
    pub fn position_us(&self) -> Micros {
        (self.inner.state.load(Ordering::Acquire) & POS_MASK) as Micros
    }

    /// Returns `true` if the clock is currently playing.
    pub fn is_playing(&self) -> bool {
        (self.inner.state.load(Ordering::Acquire) & PLAYING_BIT) != 0
    }

    /// Starts or resumes playback from the current position.
    pub fn play(&self) {
        self.inner.state.fetch_or(PLAYING_BIT, Ordering::AcqRel);
    }

    /// Pauses playback at the current position.
    pub fn pause(&self) {
        self.inner.state.fetch_and(!PLAYING_BIT, Ordering::AcqRel);
    }

    /// Seeks the clock to `us` microseconds (clamped to `>= 0`), preserving playing/paused state.
    pub fn seek(&self, us: Micros) {
        let clamped = (us.max(0) as u64) & POS_MASK;
        self.inner.seek_epoch.fetch_add(1, Ordering::Release);
        loop {
            let old = self.inner.state.load(Ordering::Acquire);
            let new = (old & PLAYING_BIT) | clamped;
            if self
                .inner
                .state
                .compare_exchange_weak(old, new, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
    }

    pub(crate) fn seek_epoch(&self) -> u64 {
        self.inner.seek_epoch.load(Ordering::Acquire)
    }

    /// Atomically advances the clock by `delta_us` only if still playing and un-interrupted.
    pub(crate) fn advance_if_playing(&self, delta_us: u64) -> Option<Micros> {
        if delta_us == 0 {
            return if self.is_playing() {
                Some(self.position_us())
            } else {
                None
            };
        }

        loop {
            let old = self.inner.state.load(Ordering::Acquire);
            if (old & PLAYING_BIT) == 0 {
                return None;
            }
            let old_pos = old & POS_MASK;
            let new_pos = old_pos.saturating_add(delta_us).min(POS_MASK);
            let new = PLAYING_BIT | new_pos;
            if self
                .inner
                .state
                .compare_exchange_weak(old, new, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(new_pos as Micros);
            }
        }
    }
}
