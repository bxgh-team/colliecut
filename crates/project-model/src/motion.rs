//! Dynamic clip motion (`ZoomMove`) and log-eased source-time speed ramping (`SpeedRamp`).
//!
//! Both models mirror Editroom's exact non-destructive semantics:
//! - [`ZoomMove`] animates smoothly between the full frame and a clip's zoomed [`ClipTransform`],
//!   shifting cleanly when a clip is trimmed or split.
//! - [`SpeedRamp`] parameterizes speed in source-footage seconds using log-space smoothstep easing
//!   and Simpson's rule integration, so trimming or splitting preserves the exact curve on each half.

use serde::{Deserialize, Serialize};

/// Direction of an animated [`ZoomMove`] over a clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZoomMode {
    /// Full frame -> zoomed framing.
    #[default]
    ZoomIn,
    /// Full frame -> zoomed framing -> hold -> back to full frame.
    InOut,
    /// Zoomed framing -> full frame.
    ZoomOut,
}

impl ZoomMode {
    pub const ALL: [Self; 3] = [Self::ZoomIn, Self::InOut, Self::ZoomOut];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZoomIn => "in",
            Self::InOut => "in_out",
            Self::ZoomOut => "out",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "in" | "zoom_in" | "zoomin" => Some(Self::ZoomIn),
            "in_out" | "inout" | "in-out" | "punch" => Some(Self::InOut),
            "out" | "zoom_out" | "zoomout" => Some(Self::ZoomOut),
            _ => None,
        }
    }
}

/// Animated zoom curve anchored in seconds from the clip's timeline start.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ZoomMove {
    #[serde(default)]
    pub mode: ZoomMode,
    /// Move-in start (seconds from clip start).
    #[serde(default)]
    pub p1: f64,
    /// Move-in end (seconds from clip start).
    #[serde(default)]
    pub p2: f64,
    /// Move-out start (seconds from clip start).
    #[serde(default)]
    pub p3: f64,
    /// Move-out end (seconds from clip start).
    #[serde(default)]
    pub p4: f64,
    /// Smoothstep easing at both ends when `true`, linear otherwise.
    #[serde(default = "default_true")]
    pub smooth: bool,
}

impl ZoomMove {
    /// Creates a balanced starter zoom for a clip of `length_secs`.
    pub fn starter(mode: ZoomMode, length_secs: f64) -> Self {
        let len = length_secs.max(0.0);
        let move_dur = (len * 0.25).clamp(0.5, 2.0).min(len * 0.5);
        match mode {
            ZoomMode::ZoomIn => Self {
                mode,
                p1: 0.0,
                p2: move_dur,
                p3: len,
                p4: len,
                smooth: true,
            },
            ZoomMode::ZoomOut => Self {
                mode,
                p1: 0.0,
                p2: 0.0,
                p3: (len - move_dur).max(0.0),
                p4: len,
                smooth: true,
            },
            ZoomMode::InOut => Self {
                mode,
                p1: 0.0,
                p2: move_dur,
                p3: (len - move_dur).max(move_dur),
                p4: len,
                smooth: true,
            },
        }
    }

    /// Evaluates zoom amount in `[0.0, 1.0]` at `u_secs` into the clip (`0` = full frame, `1` = zoomed).
    pub fn amount_at(&self, u_secs: f64) -> f64 {
        let u = if u_secs.is_finite() { u_secs } else { 0.0 };
        match self.mode {
            ZoomMode::ZoomIn => self.ramp(u, self.p1, self.p2),
            ZoomMode::ZoomOut => 1.0 - self.ramp(u, self.p3, self.p4),
            ZoomMode::InOut => {
                if u < self.p3 {
                    self.ramp(u, self.p1, self.p2)
                } else {
                    1.0 - self.ramp(u, self.p3, self.p4)
                }
            }
        }
    }

    fn ramp(&self, u: f64, a: f64, b: f64) -> f64 {
        if b - a <= 1e-6 {
            return if u >= a { 1.0 } else { 0.0 };
        }
        let k = ((u - a) / (b - a)).clamp(0.0, 1.0);
        if self.smooth {
            k * k * (3.0 - 2.0 * k)
        } else {
            k
        }
    }

    /// Clamps `p1 <= p2 <= p3 <= p4` inside `[0.0, length_secs]`.
    pub fn fit(&mut self, length_secs: f64) {
        let len = length_secs.max(0.0);
        self.p1 = self.p1.clamp(0.0, len);
        self.p2 = self.p2.clamp(self.p1, len);
        self.p3 = self.p3.clamp(self.p2, len);
        self.p4 = self.p4.clamp(self.p3, len);
    }

    /// Shifts zoom points earlier by `delta_secs` after a clip head trim so framing stays locked.
    pub fn shift(&mut self, delta_secs: f64, new_length_secs: f64) {
        self.p1 -= delta_secs;
        self.p2 -= delta_secs;
        self.p3 -= delta_secs;
        self.p4 -= delta_secs;
        self.fit(new_length_secs);
    }
}

/// Curated studio speed-ramp curves (inspired by CapCut / Final Cut Pro / Premiere Pro).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedRampPreset {
    /// Fast entry (2.5x) -> dramatic slow-mo hero middle (0.5x) -> fast exit (2.5x).
    HeroSlowmo,
    /// Normal (1.0x) -> deep bullet-time slow-mo middle (0.35x) -> normal (1.0x).
    BulletTime,
    /// Normal (1.0x) -> fast-forward skip middle (3.5x) -> normal (1.0x).
    FastMiddle,
    /// Gradual acceleration from 0.7x up to 2.5x.
    RampUp,
    /// Fast entry (2.5x) decelerating smoothly into 0.5x slow-mo.
    RampDown,
    /// Quick 3.0x whip-in settling into 1.0x normal playback.
    FlashIn,
}

impl SpeedRampPreset {
    pub const ALL: [Self; 6] = [
        Self::HeroSlowmo,
        Self::BulletTime,
        Self::FastMiddle,
        Self::RampUp,
        Self::RampDown,
        Self::FlashIn,
    ];

    /// Builds `(SpeedRamp, mid_speed)` spanning `[src_start_s, src_end_s]`.
    pub fn build(self, src_start_s: f64, src_end_s: f64) -> (SpeedRamp, f64) {
        let len = (src_end_s - src_start_s).max(0.2);
        match self {
            Self::HeroSlowmo => (SpeedRamp::hero_slowmo(src_start_s, src_end_s), 0.5),
            Self::BulletTime => {
                let seg_a = src_start_s + len * 0.28;
                let seg_b = src_start_s + len * 0.72;
                let ease = (len * 0.14).clamp(0.15, 0.8);
                (
                    SpeedRamp::segment_window(src_start_s, src_end_s, seg_a, seg_b, 1.0, 1.0, ease),
                    0.35,
                )
            }
            Self::FastMiddle => {
                let seg_a = src_start_s + len * 0.22;
                let seg_b = src_start_s + len * 0.78;
                let ease = (len * 0.12).clamp(0.15, 0.7);
                (
                    SpeedRamp::segment_window(src_start_s, src_end_s, seg_a, seg_b, 1.0, 1.0, ease),
                    3.5,
                )
            }
            Self::RampUp => (
                SpeedRamp {
                    in_from: src_start_s,
                    in_to: src_start_s + len * 0.65,
                    out_from: src_end_s,
                    out_to: src_end_s,
                    start_speed: 0.7,
                    end_speed: 2.5,
                },
                2.5,
            ),
            Self::RampDown => (
                SpeedRamp {
                    in_from: src_start_s,
                    in_to: src_start_s + len * 0.55,
                    out_from: src_end_s,
                    out_to: src_end_s,
                    start_speed: 2.5,
                    end_speed: 0.5,
                },
                0.5,
            ),
            Self::FlashIn => (SpeedRamp::ramp_in(src_start_s, src_end_s, 3.0), 1.0),
        }
    }
}

/// Source-time-parameterized speed curve with log-space smoothstep easing.
///
/// Playback moves from `start_speed`, eases into the clip's base `mid` speed over
/// `[in_from, in_to]`, holds `mid`, then eases out to `end_speed` over `[out_from, out_to]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpeedRamp {
    pub in_from: f64,
    pub in_to: f64,
    pub out_from: f64,
    pub out_to: f64,
    pub start_speed: f64,
    pub end_speed: f64,
}

impl SpeedRamp {
    pub const MIN_SPEED: f64 = 0.25;
    pub const MAX_SPEED: f64 = 8.0;

    /// Creates a ramp that runs at `start_speed` before `seg_start_s`, smoothly eases over `ease_s`
    /// into the clip's `mid` speed across `[seg_start_s, seg_end_s]`, and eases out to `end_speed`.
    pub fn segment_window(
        src_start_s: f64,
        src_end_s: f64,
        seg_start_s: f64,
        seg_end_s: f64,
        start_speed: f64,
        end_speed: f64,
        ease_s: f64,
    ) -> Self {
        let s0 = src_start_s.min(src_end_s);
        let s1 = src_end_s.max(s0 + 0.05);
        let a = seg_start_s.clamp(s0, s1);
        let b = seg_end_s.clamp(a, s1);
        let ease = ease_s.clamp(0.02, (s1 - s0) * 0.45);
        let in_to = a;
        let in_from = (a - ease).max(s0);
        let out_from = b.max(in_to);
        let out_to = (b + ease).min(s1);
        Self {
            in_from,
            in_to,
            out_from,
            out_to,
            start_speed: clamp_ramp_speed(start_speed),
            end_speed: clamp_ramp_speed(end_speed),
        }
    }

    /// Creates a classic "fast-in -> slow-mo hero -> fast-out" ramp spanning `[src_start_s, src_end_s]`.
    pub fn hero_slowmo(src_start_s: f64, src_end_s: f64) -> Self {
        let len = (src_end_s - src_start_s).max(0.2);
        let edge = (len * 0.28).min(1.2);
        Self {
            in_from: src_start_s,
            in_to: src_start_s + edge,
            out_from: (src_end_s - edge).max(src_start_s + edge),
            out_to: src_end_s,
            start_speed: 2.5,
            end_speed: 2.5,
        }
    }

    /// Creates a smooth "ease-in from `start_speed` to `mid`, then hold" ramp.
    pub fn ramp_in(src_start_s: f64, src_end_s: f64, start_speed: f64) -> Self {
        let len = (src_end_s - src_start_s).max(0.2);
        let edge = (len * 0.4).min(1.5);
        Self {
            in_from: src_start_s,
            in_to: src_start_s + edge,
            out_from: src_end_s,
            out_to: src_end_s,
            start_speed: clamp_ramp_speed(start_speed),
            end_speed: 1.0,
        }
    }

    /// Instantaneous playback speed at source timestamp `s` seconds.
    pub fn speed_at(&self, s: f64, mid: f64) -> f64 {
        let m = clamp_ramp_speed(mid);
        let ss = clamp_ramp_speed(self.start_speed);
        let es = clamp_ramp_speed(self.end_speed);
        if s < self.in_to {
            if s <= self.in_from || (self.in_to - self.in_from) <= 1e-9 {
                return ss;
            }
            return log_blend(ss, m, (s - self.in_from) / (self.in_to - self.in_from));
        }
        if s > self.out_from {
            if s >= self.out_to || (self.out_to - self.out_from) <= 1e-9 {
                return es;
            }
            return log_blend(m, es, (s - self.out_from) / (self.out_to - self.out_from));
        }
        m
    }

    /// Timeline seconds required to play source footage from `s0` to `s1` (signed).
    pub fn timeline_span(&self, s0: f64, s1: f64, mid: f64) -> f64 {
        if (s1 - s0).abs() < 1e-12 {
            return 0.0;
        }
        if s1 < s0 {
            return -self.timeline_span(s1, s0, mid);
        }
        let mut marks = [self.in_from, self.in_to, self.out_from, self.out_to];
        marks.sort_by(f64::total_cmp);
        let mut total = 0.0;
        let mut a = s0;
        for m in marks.into_iter().chain(std::iter::once(s1)) {
            if m > a {
                let b = m.min(s1);
                total += self.simpson_piece(a, b, mid);
                a = b;
                if a >= s1 - 1e-12 {
                    break;
                }
            }
        }
        total
    }

    /// Exact source timestamp reached after playing `dt_timeline` seconds starting from `s0`.
    pub fn source_after(&self, s0: f64, dt_timeline: f64, mid: f64) -> f64 {
        if dt_timeline.abs() < 1e-12 {
            return s0;
        }
        let sign = if dt_timeline > 0.0 { 1.0 } else { -1.0 };
        let target = dt_timeline.abs();

        // Bracket the root using an upper bound based on MAX_SPEED.
        let mut lo = 0.0_f64;
        let mut hi = (target * Self::MAX_SPEED).max(1e-6);
        while self.timeline_span(s0, s0 + sign * hi, mid).abs() < target && hi < 86_400.0 {
            hi *= 2.0;
        }

        // 42 bisection iterations yield < 1e-12 relative error (monotonic integrand since speed > 0).
        for _ in 0..42 {
            let mid_span = 0.5 * (lo + hi);
            let t = self.timeline_span(s0, s0 + sign * mid_span, mid).abs();
            if t < target {
                lo = mid_span;
            } else {
                hi = mid_span;
            }
        }
        (s0 + sign * 0.5 * (lo + hi)).max(0.0)
    }

    fn simpson_piece(&self, a: f64, b: f64, mid: f64) -> f64 {
        if b <= a {
            return 0.0;
        }
        let va = self.speed_at(a, mid);
        let vb = self.speed_at(b, mid);
        let vm = self.speed_at(0.5 * (a + b), mid);
        if (va - vb).abs() < 1e-12 && (va - vm).abs() < 1e-12 {
            return (b - a) / va;
        }
        let n = 24usize;
        let h = (b - a) / (n as f64);
        let mut sum = 1.0 / va + 1.0 / vb;
        for i in 1..n {
            let coeff = if i % 2 == 0 { 2.0 } else { 4.0 };
            sum += coeff / self.speed_at(a + (i as f64) * h, mid);
        }
        sum * h / 3.0
    }
}

fn clamp_ramp_speed(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(SpeedRamp::MIN_SPEED, SpeedRamp::MAX_SPEED)
    } else {
        1.0
    }
}

fn log_blend(a: f64, b: f64, u: f64) -> f64 {
    let k = u.clamp(0.0, 1.0);
    let e = k * k * (3.0 - 2.0 * k);
    (a.ln() + (b.ln() - a.ln()) * e).exp()
}

fn default_true() -> bool {
    true
}
