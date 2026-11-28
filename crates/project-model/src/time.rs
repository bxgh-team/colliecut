use serde::{Deserialize, Serialize};

/// Signed integer microseconds used for all timeline and media timestamps.
pub type Micros = i64;

/// Number of microseconds in one second.
pub const MICROS_PER_SEC: Micros = 1_000_000;

/// Rational number representing a stream timebase (`num / den` seconds per tick).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rational {
    pub num: i64,
    pub den: i64,
}

/// Rational frame rate (`num / den` frames per second).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

impl FrameRate {
    /// Duration of a single frame rounded to the nearest microsecond.
    /// Returns `0` if either numerator or denominator is zero.
    pub fn frame_duration_us(&self) -> Micros {
        if self.num == 0 || self.den == 0 {
            return 0;
        }
        let num = self.num as i128;
        let den_us = (MICROS_PER_SEC as i128) * (self.den as i128);
        ((den_us + num / 2) / num) as Micros
    }

    /// Snaps a timestamp to the nearest frame boundary using exact `i128` rational math.
    /// Negative timestamps are clamped to `0`.
    pub fn snap_frame(&self, t: Micros) -> Micros {
        if t <= 0 {
            return 0;
        }
        if self.num == 0 || self.den == 0 {
            return t;
        }
        let num = self.num as i128;
        let den_us = (MICROS_PER_SEC as i128) * (self.den as i128);
        let frame_idx = ((t as i128) * num + den_us / 2) / den_us;
        let snapped = (frame_idx * den_us + num / 2) / num;
        snapped.clamp(0, Micros::MAX as i128) as Micros
    }
}

/// Half-open microsecond time range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: Micros,
    pub end: Micros,
}

impl TimeRange {
    /// Creates a new `[start, end)` time range.
    pub fn new(start: Micros, end: Micros) -> Self {
        Self { start, end }
    }

    /// Non-negative duration of the range in microseconds.
    pub fn duration(&self) -> Micros {
        self.end.saturating_sub(self.start).max(0)
    }

    /// Returns `true` when `end <= start`.
    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    /// Returns `true` if `t` lies within `[start, end)`.
    pub fn contains(&self, t: Micros) -> bool {
        t >= self.start && t < self.end
    }
}

/// Converts a stream PTS tick value to microseconds using `i128` intermediate math.
/// Returns `None` when `time_base.den <= 0` or the result overflows `i64`.
pub fn pts_to_micros(pts: i64, time_base: Rational) -> Option<Micros> {
    if time_base.den <= 0 {
        return None;
    }
    let num = (pts as i128) * (time_base.num as i128) * (MICROS_PER_SEC as i128);
    let den = time_base.den as i128;
    let half = den / 2;
    let rounded = if num >= 0 {
        (num + half) / den
    } else {
        (num - half) / den
    };
    Micros::try_from(rounded).ok()
}

/// Converts microseconds to the nearest stream PTS tick for `time_base`.
/// Returns `0` when `time_base.num <= 0` or `time_base.den <= 0`.
pub fn micros_to_pts(us: Micros, time_base: Rational) -> i64 {
    if time_base.num <= 0 || time_base.den <= 0 {
        return 0;
    }
    let num = (us as i128) * (time_base.den as i128);
    let den = (time_base.num as i128) * (MICROS_PER_SEC as i128);
    let half = den / 2;
    let rounded = if num >= 0 {
        (num + half) / den
    } else {
        (num - half) / den
    };
    rounded.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// Snaps a microsecond timestamp to the nearest frame boundary for `fps`.
pub fn snap_to_frame(t: Micros, fps: FrameRate) -> Micros {
    fps.snap_frame(t)
}
