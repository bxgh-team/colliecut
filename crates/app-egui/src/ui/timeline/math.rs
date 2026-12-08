#[allow(unused_imports)]
use super::*;

/// Converts a timeline timestamp in microseconds to screen X coordinate.
pub fn us_to_x(us: Micros, lane_left_x: f32, scroll_x_px: f32, zoom_px_per_sec: f32) -> f32 {
    lane_left_x + ((us as f64) / (MICROS_PER_SEC as f64) * (zoom_px_per_sec as f64)) as f32
        - scroll_x_px
}

/// Converts a screen X coordinate to a non-negative timeline timestamp in microseconds.
pub fn x_to_us(x: f32, lane_left_x: f32, scroll_x_px: f32, zoom_px_per_sec: f32) -> Micros {
    let zoom = zoom_px_per_sec.max(1.0) as f64;
    let sec = ((x - lane_left_x + scroll_x_px) as f64) / zoom;
    (sec * (MICROS_PER_SEC as f64)).round().max(0.0) as Micros
}

/// Zooms `current_zoom` by `factor` while keeping the timeline timestamp under `cursor_local_x`
/// anchored in place, returning `(new_zoom_px_per_sec, new_scroll_x_px)`.
pub fn zoom_around_x(
    current_zoom: f32,
    current_scroll_x: f32,
    factor: f32,
    cursor_local_x: f32,
) -> (f32, f32) {
    let safe_zoom = current_zoom.clamp(MIN_ZOOM_PX_PER_SEC, MAX_ZOOM_PX_PER_SEC);
    let safe_factor = if factor.is_finite() && factor > 0.0 {
        factor
    } else {
        1.0
    };
    let anchor_sec = ((cursor_local_x + current_scroll_x) / safe_zoom).max(0.0);
    let new_zoom = (safe_zoom * safe_factor).clamp(MIN_ZOOM_PX_PER_SEC, MAX_ZOOM_PX_PER_SEC);
    let new_scroll = (anchor_sec * new_zoom - cursor_local_x).max(0.0);
    (new_zoom, new_scroll)
}

/// Computes a zoom level (`px/sec`) that fits `duration_us` comfortably inside ~92% of
/// `lane_width_px`, leaving subtle right-side breathing room, clamped to
/// `[MIN_ZOOM_PX_PER_SEC, MAX_ZOOM_PX_PER_SEC]`.
/// Returns [`DEFAULT_ZOOM_PX_PER_SEC`] when `duration_us <= 0` or `lane_width_px <= 0.0`.
pub fn compute_zoom_fit_px_per_sec(duration_us: Micros, lane_width_px: f32) -> f32 {
    if duration_us <= 0 || !lane_width_px.is_finite() || lane_width_px <= 0.0 {
        return DEFAULT_ZOOM_PX_PER_SEC;
    }
    let dur_sec = (duration_us as f64) / (MICROS_PER_SEC as f64);
    let usable_w = (lane_width_px as f64) * 0.92;
    (usable_w / dur_sec).clamp(MIN_ZOOM_PX_PER_SEC as f64, MAX_ZOOM_PX_PER_SEC as f64) as f32
}

/// Computes a zoom level that fits `duration_us` comfortably inside `viewport_width_px`.
pub fn fit_zoom_for_duration(duration_us: Micros, viewport_width_px: f32) -> f32 {
    compute_zoom_fit_px_per_sec(duration_us, viewport_width_px)
}

/// Snaps `raw_us` to the closest candidate timestamp within `threshold_px` screen pixels.
pub fn snap_time_us(
    raw_us: Micros,
    candidates: &[Micros],
    lane_left_x: f32,
    scroll_x_px: f32,
    zoom_px_per_sec: f32,
    threshold_px: f32,
) -> SnapResult {
    let raw_x = us_to_x(raw_us, lane_left_x, scroll_x_px, zoom_px_per_sec);
    let mut best: Option<(Micros, f32, f32)> = None;
    for &cand in candidates {
        let cx = us_to_x(cand, lane_left_x, scroll_x_px, zoom_px_per_sec);
        let dist = (cx - raw_x).abs();
        if dist <= threshold_px && best.is_none_or(|(_, _, best_d)| dist < best_d) {
            best = Some((cand, cx, dist));
        }
    }
    match best {
        Some((t, gx, _)) => SnapResult {
            time_us: t,
            snapped: true,
            guide_us: Some(t),
            guide_x: Some(gx),
        },
        None => SnapResult {
            time_us: raw_us,
            snapped: false,
            guide_us: None,
            guide_x: None,
        },
    }
}

/// Snaps either the head (`raw_start_us`) or tail (`raw_start_us + duration_us`) of a moved clip
/// against `candidates` within `threshold_px`, returning the adjusted start timestamp + snap guide.
pub fn snap_clip_span_us(
    raw_start_us: Micros,
    duration_us: Micros,
    candidates: &[Micros],
    lane_left_x: f32,
    scroll_x_px: f32,
    zoom_px_per_sec: f32,
    threshold_px: f32,
) -> SnapResult {
    let head = snap_time_us(
        raw_start_us,
        candidates,
        lane_left_x,
        scroll_x_px,
        zoom_px_per_sec,
        threshold_px,
    );
    let raw_end_us = raw_start_us.saturating_add(duration_us);
    let tail = snap_time_us(
        raw_end_us,
        candidates,
        lane_left_x,
        scroll_x_px,
        zoom_px_per_sec,
        threshold_px,
    );

    match (head.snapped, tail.snapped) {
        (true, true) => {
            let head_err = (head.time_us - raw_start_us).abs();
            let tail_err = (tail.time_us - raw_end_us).abs();
            if head_err <= tail_err {
                head
            } else {
                SnapResult {
                    time_us: tail.time_us.saturating_sub(duration_us).max(0),
                    snapped: true,
                    guide_us: tail.guide_us,
                    guide_x: tail.guide_x,
                }
            }
        }
        (true, false) => head,
        (false, true) => SnapResult {
            time_us: tail.time_us.saturating_sub(duration_us).max(0),
            snapped: true,
            guide_us: tail.guide_us,
            guide_x: tail.guide_x,
        },
        (false, false) => head,
    }
}

/// Selects readable major/minor ruler tick intervals in microseconds based on `zoom_px_per_sec`.
pub fn select_ruler_tick_interval(zoom_px_per_sec: f32, fps: FrameRate) -> RulerTickSpec {
    let zoom = zoom_px_per_sec.max(1.0);
    let frame_us = fps.frame_duration_us().max(1);
    let min_major_px = 75.0_f32;

    if zoom >= 300.0 {
        return RulerTickSpec {
            major_us: 500_000,
            minor_us: frame_us.min(100_000),
        };
    }

    const CANDIDATES: [(Micros, Micros); 8] = [
        (500_000, 100_000),
        (1_000_000, 200_000),
        (2_000_000, 500_000),
        (5_000_000, 1_000_000),
        (10_000_000, 2_000_000),
        (30_000_000, 5_000_000),
        (60_000_000, 10_000_000),
        (300_000_000, 60_000_000),
    ];

    for (major_us, minor_us) in CANDIDATES {
        let major_px = (major_us as f64 / MICROS_PER_SEC as f64) as f32 * zoom;
        if major_px >= min_major_px {
            return RulerTickSpec { major_us, minor_us };
        }
    }

    RulerTickSpec {
        major_us: 300_000_000,
        minor_us: 60_000_000,
    }
}

/// Formats a ruler major tick timestamp cleanly (`0:00`, `0:05`, `1:05`, or `0:00:15` sub-second).
pub fn format_ruler_label(time_us: Micros, major_us: Micros, fps: FrameRate) -> String {
    let clamped = time_us.max(0);
    let total_secs = (clamped / MICROS_PER_SEC) as u64;
    let rem_us = clamped % MICROS_PER_SEC;
    let ss = total_secs % 60;
    let mm = (total_secs / 60) % 60;
    let hh = total_secs / 3600;

    if major_us < MICROS_PER_SEC && rem_us > 0 {
        let fps_num = fps.num.max(1) as i128;
        let fps_den = fps.den.max(1) as i128;
        let denom = (MICROS_PER_SEC as i128) * fps_den;
        let ff = (((rem_us as i128) * fps_num + denom / 2) / denom).max(0) as u64;
        if hh > 0 {
            format!("{hh}:{mm:02}:{ss:02}:{ff:02}")
        } else {
            format!("{mm}:{ss:02}:{ff:02}")
        }
    } else if hh > 0 {
        format!("{hh}:{mm:02}:{ss:02}")
    } else {
        format!("{mm}:{ss:02}")
    }
}

/// Computes the bucket index range inside a full-asset waveform peak array corresponding to a
/// trimmed, split, or speed-retimed audio clip.
pub fn waveform_slice_range(
    source_start_us: Micros,
    duration_us: Micros,
    speed: f64,
    asset_duration_us: Micros,
    total_buckets: usize,
) -> Range<usize> {
    if total_buckets == 0 || duration_us <= 0 {
        return 0..0;
    }
    if asset_duration_us <= 0 {
        return 0..total_buckets;
    }
    let effective_speed = if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        1.0
    };
    let start_f = (source_start_us.max(0) as f64) / (asset_duration_us as f64);
    let end_source =
        (source_start_us.max(0) as f64) + (duration_us.max(0) as f64) * effective_speed;
    let end_f = end_source / (asset_duration_us as f64);

    let start_idx = ((start_f.clamp(0.0, 1.0) * (total_buckets as f64)).floor() as usize)
        .min(total_buckets.saturating_sub(1));
    let end_idx = ((end_f.clamp(0.0, 1.0) * (total_buckets as f64)).ceil() as usize)
        .clamp(start_idx + 1, total_buckets);
    start_idx..end_idx
}

/// Classifies pointer X within `clip_rect` into `HeadTrim`, `TailTrim`, or `Body`.
pub fn classify_clip_hit_zone(clip_rect: Rect, pointer_x: f32) -> ClipHitZone {
    let width = clip_rect.width();
    if width <= 2.0 {
        return ClipHitZone::Body;
    }
    let edge = TRIM_EDGE_PX.min(width * 0.25);
    if pointer_x <= clip_rect.min.x + edge {
        ClipHitZone::HeadTrim
    } else if pointer_x >= clip_rect.max.x - edge {
        ClipHitZone::TailTrim
    } else {
        ClipHitZone::Body
    }
}

/// Deduplicates stationary ruler scrub seeks: emits `Some(scrub_us)` only when `force_emit` is
/// set (e.g., initial click / drag start) or when `scrub_us != current_playhead_us`.
pub fn compute_ruler_scrub_seek(
    scrub_us: Micros,
    current_playhead_us: Micros,
    force_emit: bool,
) -> Option<Micros> {
    if force_emit || scrub_us != current_playhead_us {
        Some(scrub_us)
    } else {
        None
    }
}

/// Computes the screen rectangle for the live coral-orange scrub timecode pill beside the
/// playhead flag on the timeline ruler. Places the pill to the right of `playhead_x` when room
/// allows, and flips cleanly to the left of `playhead_x` near the right edge of `ruler_rect`
/// so the badge never clips outside `ruler_rect`.
pub fn scrub_readout_pill_rect(playhead_x: f32, ruler_rect: Rect, pill_width: f32) -> Rect {
    let gap = 7.0_f32;
    let pad_x = 3.0_f32;
    let max_w = (ruler_rect.width() - pad_x * 2.0).max(1.0);
    let w = pill_width.clamp(1.0, max_w);
    let h = (ruler_rect.height() - 6.0).clamp(12.0, 18.0);
    let min_y = ruler_rect.min.y + ((ruler_rect.height() - h) * 0.5).max(1.0);

    let min_x_bound = ruler_rect.min.x + pad_x;
    let max_x_bound = (ruler_rect.max.x - pad_x - w).max(min_x_bound);
    let right_x = playhead_x + gap;
    let x = if right_x + w <= ruler_rect.max.x - pad_x {
        right_x.clamp(min_x_bound, max_x_bound)
    } else {
        let left_x = playhead_x - gap - w;
        left_x.clamp(min_x_bound, max_x_bound)
    };

    Rect::from_min_size(pos2(x, min_y), vec2(w, h))
}

/// Resolves the target track for dropping a Media Bin asset of `needed_kind`.
/// - If hovering over a locked track, rejects the drop cleanly (`None`) instead of redirecting.
/// - If hovering over an unlocked track of `needed_kind`, selects it.
/// - Otherwise (hovering empty space or an unlocked track of the opposite kind), prefers the
///   lowest-index unlocked track of `needed_kind` (`V1` / `A1` first).
pub fn resolve_media_drop_track(
    project: &Project,
    needed_kind: TrackKind,
    hovered_track: Option<&TrackId>,
) -> Option<TrackId> {
    if let Some(tid) = hovered_track
        && let Some(track) = project.track(tid)
    {
        if track.locked {
            return None;
        }
        if track.kind == needed_kind {
            return Some(track.id.clone());
        }
    }
    project
        .tracks(needed_kind)
        .iter()
        .find(|t| !t.locked)
        .map(|t| t.id.clone())
}

/// Atomically validates a vertical multi-clip shift of `track_delta` lanes along `anchor_kind`.
/// Returns `Some(target_map)` only when EVERY dragged clip of `anchor_kind` maps to an in-bounds,
/// unlocked track (avoiding partial clamping that would overlap clips on the same lane).
pub fn resolve_vertical_move_tracks(
    project: &Project,
    anchor_kind: TrackKind,
    track_offsets: &HashMap<ClipId, (TrackKind, usize)>,
    track_delta: isize,
) -> Option<HashMap<ClipId, TrackId>> {
    if track_delta == 0 {
        return Some(HashMap::new());
    }
    let tracks = project.tracks(anchor_kind);
    let mut target_tracks = HashMap::new();
    for (cid, &(kind, orig_idx)) in track_offsets {
        if kind != anchor_kind {
            continue;
        }
        let next_idx = (orig_idx as isize) + track_delta;
        if next_idx < 0 || (next_idx as usize) >= tracks.len() {
            return None;
        }
        let dest = &tracks[next_idx as usize];
        if dest.locked {
            return None;
        }
        target_tracks.insert(cid.clone(), dest.id.clone());
    }
    Some(target_tracks)
}

// ============================================================================
// Main Timeline Panel UI
// ============================================================================

