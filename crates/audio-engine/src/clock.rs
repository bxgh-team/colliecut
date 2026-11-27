use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use project_model::time::Micros;

const PLAYING_BIT: u64 = 1u64 << 63;
const EPOCH_SHIFT: u32 = 48;
const EPOCH_BITS_MASK: u64 = 0x7FFF;
const EPOCH_MASK: u64 = EPOCH_BITS_MASK << EPOCH_SHIFT;
const POS_MASK: u64 = (1u64 << EPOCH_SHIFT) - 1;

#[derive(Debug)]
struct ClockInner {
    /// Bit 63 encodes `is_playing`; bits 48..63 store 15-bit `seek_epoch`;
    /// bits 0..48 store non-negative timeline position in microseconds.
    state: AtomicU64,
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

    /// Seeks the clock to `us` microseconds (clamped to `[0, POS_MASK]`), atomically incrementing
    /// the seek epoch while preserving the playing/paused state.
    pub fn seek(&self, us: Micros) {
        let clamped = (us.max(0) as u64).min(POS_MASK);
        loop {
            let old = self.inner.state.load(Ordering::Acquire);
            let next_epoch =
                (((old & EPOCH_MASK) >> EPOCH_SHIFT).wrapping_add(1) & EPOCH_BITS_MASK)
                    << EPOCH_SHIFT;
            let new = (old & PLAYING_BIT) | next_epoch | clamped;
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

    /// Atomically reads `(is_playing, seek_epoch, position_us)` in a single load.
    pub(crate) fn snapshot(&self) -> (bool, u64, Micros) {
        let raw = self.inner.state.load(Ordering::Acquire);
        let playing = (raw & PLAYING_BIT) != 0;
        let epoch = (raw & EPOCH_MASK) >> EPOCH_SHIFT;
        let pos = (raw & POS_MASK) as Micros;
        (playing, epoch, pos)
    }

    /// Atomically advances the clock by `delta_us` only if still playing and `seek_epoch` matches
    /// `expected_seek_epoch`.
    pub(crate) fn advance_if_playing(
        &self,
        delta_us: u64,
        expected_seek_epoch: u64,
    ) -> Option<Micros> {
        loop {
            let old = self.inner.state.load(Ordering::Acquire);
            if (old & PLAYING_BIT) == 0 {
                return None;
            }
            let cur_epoch = (old & EPOCH_MASK) >> EPOCH_SHIFT;
            if cur_epoch != expected_seek_epoch {
                return None;
            }
            let old_pos = old & POS_MASK;
            if delta_us == 0 {
                return Some(old_pos as Micros);
            }
            let new_pos = old_pos.saturating_add(delta_us).min(POS_MASK);
            let new = (old & (PLAYING_BIT | EPOCH_MASK)) | new_pos;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_if_playing_rejects_stale_epoch_after_concurrent_seek() {
        let clock = MasterClock::new();
        clock.play();

        let (playing, epoch_before_seek, pos_before) = clock.snapshot();
        assert!(playing);
        assert_eq!(pos_before, 0);

        // Simulate concurrent seek while callback is rendering.
        clock.seek(1_250_000);

        // Stale epoch must be rejected without mutating the sought position.
        assert_eq!(clock.advance_if_playing(10_666, epoch_before_seek), None);
        assert_eq!(clock.position_us(), 1_250_000);

        // Fresh epoch from a new snapshot advances normally.
        let (_, epoch_after_seek, _) = clock.snapshot();
        assert_ne!(epoch_after_seek, epoch_before_seek);
        assert_eq!(
            clock.advance_if_playing(10_666, epoch_after_seek),
            Some(1_260_666)
        );
    }
}
