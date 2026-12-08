//! General-purpose Bezier keyframe curves (`KeyframeTrack` & `ClipKeyframes`).
//!
//! Surpasses fixed motion templates by supporting arbitrary multi-point keyframe curves with
//! Linear, Hold, EaseIn, EaseOut, EaseInOut, and custom CubicBezier `(x1, y1, x2, y2)` easing
//! for scale, position X/Y, rotation, opacity, and audio volume (dB).

use project_model_time_helpers::clamp_time;
use serde::{Deserialize, Serialize};

use crate::time::Micros;

mod project_model_time_helpers {
    use crate::time::Micros;
    #[inline]
    pub fn clamp_time(t: Micros) -> Micros {
        t.max(0)
    }
}

/// Interpolation easing curve between a keyframe and its successor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EasingKind {
    Linear,
    Hold,
    EaseIn,
    EaseOut,
    #[default]
    EaseInOut,
    CubicBezier {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    },
}

impl EasingKind {
    /// Evaluates eased progress `y(u)` for normalized segment time `u ∈ [0, 1]`.
    pub fn evaluate(self, u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        match self {
            EasingKind::Linear => u,
            EasingKind::Hold => {
                if u >= 1.0 {
                    1.0
                } else {
                    0.0
                }
            }
            EasingKind::EaseIn => cubic_bezier_y(0.42, 0.0, 1.0, 1.0, u),
            EasingKind::EaseOut => cubic_bezier_y(0.0, 0.0, 0.58, 1.0, u),
            EasingKind::EaseInOut => cubic_bezier_y(0.42, 0.0, 0.58, 1.0, u),
            EasingKind::CubicBezier { x1, y1, x2, y2 } => {
                cubic_bezier_y(x1.clamp(0.0, 1.0), y1, x2.clamp(0.0, 1.0), y2, u)
            }
        }
    }
}

/// Evaluates `y(t)` for a standard CSS/NLE cubic Bezier `(0,0) -> (x1,y1) -> (x2,y2) -> (1,1)`
/// at horizontal progress `x ∈ [0, 1]` via Newton-Raphson + bisection fallback.
pub fn cubic_bezier_y(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let bx = |t: f64| -> f64 {
        let mt = 1.0 - t;
        3.0 * mt * mt * t * f64::from(x1) + 3.0 * mt * t * t * f64::from(x2) + t * t * t
    };
    let dbx = |t: f64| -> f64 {
        let mt = 1.0 - t;
        3.0 * mt * mt * f64::from(x1)
            + 6.0 * mt * t * (f64::from(x2) - f64::from(x1))
            + 3.0 * t * t * (1.0 - f64::from(x2))
    };
    let by = |t: f64| -> f64 {
        let mt = 1.0 - t;
        3.0 * mt * mt * t * f64::from(y1) + 3.0 * mt * t * t * f64::from(y2) + t * t * t
    };

    let target = f64::from(x);
    let mut t = target;
    for _ in 0..8 {
        let err = bx(t) - target;
        if err.abs() < 1e-6 {
            break;
        }
        let d = dbx(t);
        if d.abs() < 1e-6 {
            break;
        }
        t = (t - err / d).clamp(0.0, 1.0);
    }

    // Bisection refinement guarantees monotonic accuracy even for steep S-curves.
    if (bx(t) - target).abs() > 1e-5 {
        let mut lo = 0.0_f64;
        let mut hi = 1.0_f64;
        for _ in 0..24 {
            let mid = 0.5 * (lo + hi);
            if bx(mid) < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        t = 0.5 * (lo + hi);
    }

    by(t) as f32
}

/// A single keyframe point anchored at clip-local offset `time_us` (microseconds from clip start).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    pub time_us: Micros,
    pub value: f32,
    #[serde(default)]
    pub easing: EasingKind,
}

/// Sorted list of keyframes for one scalar parameter.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct KeyframeTrack {
    #[serde(default)]
    pub points: Vec<Keyframe>,
}

impl KeyframeTrack {
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Inserts or replaces a keyframe within `tolerance_us` (default 15ms) of `time_us`.
    pub fn set_point(&mut self, time_us: Micros, value: f32, easing: EasingKind) {
        if !value.is_finite() {
            return;
        }
        let t = clamp_time(time_us);
        const MERGE_TOL_US: Micros = 15_000;
        if let Some(existing) = self
            .points
            .iter_mut()
            .find(|k| (k.time_us - t).abs() <= MERGE_TOL_US)
        {
            existing.time_us = t;
            existing.value = value;
            existing.easing = easing;
        } else {
            self.points.push(Keyframe {
                time_us: t,
                value,
                easing,
            });
            self.points.sort_by_key(|k| k.time_us);
        }
    }

    /// Removes any keyframe within `tolerance_us` of `time_us`.
    pub fn remove_near(&mut self, time_us: Micros, tolerance_us: Micros) -> bool {
        let before = self.points.len();
        self.points
            .retain(|k| (k.time_us - time_us).abs() > tolerance_us.max(0));
        self.points.len() != before
    }

    /// Moves the closest keyframe within `tolerance_us` of `from_us` to `to_us`, keeping points sorted.
    pub fn move_point_near(
        &mut self,
        from_us: Micros,
        to_us: Micros,
        tolerance_us: Micros,
    ) -> bool {
        let tol = tolerance_us.max(0);
        let target = clamp_time(to_us);
        let best_idx = self
            .points
            .iter()
            .enumerate()
            .filter(|(_, k)| (k.time_us - from_us).abs() <= tol)
            .min_by_key(|(_, k)| (k.time_us - from_us).abs())
            .map(|(i, _)| i);
        let Some(idx) = best_idx else {
            return false;
        };
        self.points[idx].time_us = target;
        self.points.sort_by_key(|k| k.time_us);
        true
    }

    /// Evaluates the interpolated scalar value at clip-local `time_us`, or `None` if empty.
    pub fn evaluate(&self, time_us: Micros) -> Option<f32> {
        let first = self.points.first()?;
        if self.points.len() == 1 || time_us <= first.time_us {
            return Some(first.value);
        }
        let last = self.points.last()?;
        if time_us >= last.time_us {
            return Some(last.value);
        }
        for pair in self.points.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if time_us >= a.time_us && time_us <= b.time_us {
                let span = (b.time_us - a.time_us).max(1) as f32;
                let u = ((time_us - a.time_us) as f32 / span).clamp(0.0, 1.0);
                let e = a.easing.evaluate(u);
                return Some(a.value + (b.value - a.value) * e);
            }
        }
        Some(last.value)
    }

    /// Splits the keyframe track at clip-local `split_us` into `(left, right_shifted)` while
    /// preserving continuity across the cut by sampling the interpolated boundary point.
    pub fn split_at(&self, split_us: Micros) -> (Self, Self) {
        if self.points.is_empty() {
            return (Self::default(), Self::default());
        }
        let boundary_val = self.evaluate(split_us).unwrap_or(0.0);
        let mut left = KeyframeTrack::default();
        let mut right = KeyframeTrack::default();
        for &kf in &self.points {
            if kf.time_us <= split_us {
                left.points.push(kf);
            }
            if kf.time_us >= split_us {
                right.points.push(Keyframe {
                    time_us: kf.time_us - split_us,
                    value: kf.value,
                    easing: kf.easing,
                });
            }
        }
        if !left.points.is_empty() && left.points.last().is_some_and(|k| k.time_us < split_us) {
            left.set_point(split_us, boundary_val, EasingKind::Linear);
        }
        if !right.points.is_empty() && right.points.first().is_some_and(|k| k.time_us > 0) {
            right.set_point(0, boundary_val, EasingKind::EaseInOut);
        }
        (left, right)
    }
}

/// Named parameter channel for [`ClipKeyframes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyframeChannel {
    Scale,
    X,
    Y,
    RotationDeg,
    Opacity,
    VolumeDb,
}

/// Optional per-clip multi-channel Bezier keyframe container.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ClipKeyframes {
    #[serde(default)]
    pub scale: KeyframeTrack,
    #[serde(default)]
    pub x: KeyframeTrack,
    #[serde(default)]
    pub y: KeyframeTrack,
    #[serde(default)]
    pub rotation_deg: KeyframeTrack,
    #[serde(default)]
    pub opacity: KeyframeTrack,
    #[serde(default)]
    pub volume_db: KeyframeTrack,
}

impl ClipKeyframes {
    pub fn is_empty(&self) -> bool {
        self.scale.is_empty()
            && self.x.is_empty()
            && self.y.is_empty()
            && self.rotation_deg.is_empty()
            && self.opacity.is_empty()
            && self.volume_db.is_empty()
    }

    /// Returns sorted, deduplicated (within 15ms) clip-local keyframe timestamps across all channels.
    pub fn unique_timestamps(&self) -> Vec<Micros> {
        let mut raw: Vec<Micros> = Vec::new();
        for track in [
            &self.scale,
            &self.x,
            &self.y,
            &self.rotation_deg,
            &self.opacity,
            &self.volume_db,
        ] {
            for pt in &track.points {
                raw.push(pt.time_us);
            }
        }
        raw.sort_unstable();
        const MERGE_TOL_US: Micros = 15_000;
        let mut out: Vec<Micros> = Vec::with_capacity(raw.len());
        for t in raw {
            if out.last().is_none_or(|&prev| (t - prev).abs() > MERGE_TOL_US) {
                out.push(t);
            }
        }
        out
    }

    /// Moves all keyframe points within ±15ms of `from_us` across all channels to `to_us.clamp(0, max_us)`.
    pub fn move_timestamp(&mut self, from_us: Micros, to_us: Micros, max_us: Micros) -> bool {
        const TOL_US: Micros = 15_000;
        let clamped = to_us.clamp(0, max_us.max(0));
        let mut moved = false;
        for track in [
            &mut self.scale,
            &mut self.x,
            &mut self.y,
            &mut self.rotation_deg,
            &mut self.opacity,
            &mut self.volume_db,
        ] {
            if track.move_point_near(from_us, clamped, TOL_US) {
                moved = true;
            }
        }
        moved
    }

    pub fn track(&self, channel: KeyframeChannel) -> &KeyframeTrack {
        match channel {
            KeyframeChannel::Scale => &self.scale,
            KeyframeChannel::X => &self.x,
            KeyframeChannel::Y => &self.y,
            KeyframeChannel::RotationDeg => &self.rotation_deg,
            KeyframeChannel::Opacity => &self.opacity,
            KeyframeChannel::VolumeDb => &self.volume_db,
        }
    }

    pub fn track_mut(&mut self, channel: KeyframeChannel) -> &mut KeyframeTrack {
        match channel {
            KeyframeChannel::Scale => &mut self.scale,
            KeyframeChannel::X => &mut self.x,
            KeyframeChannel::Y => &mut self.y,
            KeyframeChannel::RotationDeg => &mut self.rotation_deg,
            KeyframeChannel::Opacity => &mut self.opacity,
            KeyframeChannel::VolumeDb => &mut self.volume_db,
        }
    }

    pub fn split_at(&self, split_us: Micros) -> (Self, Self) {
        let (sl, sr) = self.scale.split_at(split_us);
        let (xl, xr) = self.x.split_at(split_us);
        let (yl, yr) = self.y.split_at(split_us);
        let (rl, rr) = self.rotation_deg.split_at(split_us);
        let (ol, or) = self.opacity.split_at(split_us);
        let (vl, vr) = self.volume_db.split_at(split_us);
        (
            Self {
                scale: sl,
                x: xl,
                y: yl,
                rotation_deg: rl,
                opacity: ol,
                volume_db: vl,
            },
            Self {
                scale: sr,
                x: xr,
                y: yr,
                rotation_deg: rr,
                opacity: or,
                volume_db: vr,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_timestamps_sorts_and_deduplicates_within_tolerance() {
        let mut kf = ClipKeyframes::default();
        kf.scale.set_point(2_000_000, 1.2, EasingKind::EaseInOut);
        kf.opacity.set_point(2_005_000, 0.5, EasingKind::Linear); // within 15ms of 2.0s
        kf.x.set_point(0, -10.0, EasingKind::Linear);
        kf.volume_db.set_point(1_000_000, -3.0, EasingKind::Linear);

        assert_eq!(kf.unique_timestamps(), vec![0, 1_000_000, 2_000_000]);
    }

    #[test]
    fn move_timestamp_retimes_all_channels_and_clamps() {
        let mut kf = ClipKeyframes::default();
        kf.scale.set_point(0, 1.0, EasingKind::Linear);
        kf.scale.set_point(1_000_000, 1.5, EasingKind::EaseInOut);
        kf.opacity.set_point(1_004_000, 0.8, EasingKind::Linear);
        kf.scale.set_point(3_000_000, 1.0, EasingKind::Linear);

        assert!(kf.move_timestamp(1_000_000, 2_250_000, 3_000_000));
        assert_eq!(kf.scale.points[1].time_us, 2_250_000);
        assert_eq!(kf.opacity.points[0].time_us, 2_250_000);

        // Moving past clip duration clamps cleanly to max_us
        assert!(kf.move_timestamp(2_250_000, 9_999_999, 3_000_000));
        assert_eq!(kf.opacity.points[0].time_us, 3_000_000);

        // Moving nonexistent timestamp returns false
        assert!(!kf.move_timestamp(500_000, 750_000, 3_000_000));
    }
}
