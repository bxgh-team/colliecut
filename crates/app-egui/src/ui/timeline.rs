use std::collections::{HashMap, HashSet};
use std::ops::Range;

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, Pos2, Rect, RichText, Sense,
    Shape, Stroke, Vec2, pos2, vec2,
};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{
    AssetId, Clip, ClipId, ClipKind, MarkerId, MarkerTint, MediaAsset, MediaKind, Project, Track,
    TrackId, TrackKind,
};

use crate::i18n::{Lang, TextKey, tr};
use crate::state::{
    AssetRuntimeCache, DEFAULT_ZOOM_PX_PER_SEC, EditTool, EditorState, MAX_ZOOM_PX_PER_SEC,
    MIN_ZOOM_PX_PER_SEC,
};
use crate::theme;
use crate::ui::UiActions;
use crate::ui::inspector::{CoalescedEvent, apply_coalesced_edit_for};
use crate::ui::magic_show::{MagicShowVisualMask, UiLayoutAnchors, paint_dashed_rect};

pub const HEADER_WIDTH: f32 = 132.0;
pub const TOOLBAR_HEIGHT: f32 = 32.0;
pub const RULER_HEIGHT: f32 = 24.0;
pub const VIDEO_TRACK_HEIGHT: f32 = 54.0;
pub const AUDIO_TRACK_HEIGHT: f32 = 46.0;
pub const TRACK_GAP: f32 = 2.0;
pub const DIVIDER_HEIGHT: f32 = 4.0;
pub const SNAP_THRESHOLD_PX: f32 = 8.0;
pub const TRIM_EDGE_PX: f32 = 6.0;
pub const TIMELINE_DRAG_OWNER: &str = "timeline_drag";
pub const MAX_FILMSTRIP_TEXTURES: usize = 256;
pub const MAX_STILL_TEXTURES: usize = 64;
const FILMSTRIP_BUCKETS: usize = 16;
const WAVEFORM_STROKE_COLOR: Color32 = Color32::from_rgb(0x88, 0xD8, 0xA5);
const SNAP_GUIDE_COLOR: Color32 = Color32::from_rgba_premultiplied(217, 217, 217, 217);
const LINKED_BORDER_COLOR: Color32 = Color32::from_rgb(0xA8, 0xC5, 0xE6);
const RULER_LABEL_COLOR: Color32 = Color32::from_rgb(0x6D, 0x6D, 0x74);
const RULER_MAJOR_TICK_COLOR: Color32 = Color32::from_rgb(0x4E, 0x4E, 0x56);
const RULER_MINOR_TICK_COLOR: Color32 = Color32::from_rgb(0x28, 0x28, 0x2F);
const FILMSTRIP_SEPARATOR_COLOR: Color32 = Color32::from_rgba_premultiplied(8, 8, 11, 210);

/// Hit-test region inside a timeline clip rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipHitZone {
    HeadTrim,
    TailTrim,
    Body,
}

/// Magnetic snapping outcome containing snapped timestamp and optional guide position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapResult {
    pub time_us: Micros,
    pub snapped: bool,
    pub guide_us: Option<Micros>,
    pub guide_x: Option<f32>,
}

/// Adaptive ruler tick spacing specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RulerTickSpec {
    pub major_us: Micros,
    pub minor_us: Micros,
}

/// Active timeline direct-manipulation drag state.
#[derive(Debug, Clone)]
pub enum ActiveTimelineDrag {
    Move {
        anchor_clip: ClipId,
        clip_ids: HashSet<ClipId>,
        origin_pointer_x: f32,
        origin_start_us: Micros,
        origin_duration_us: Micros,
        anchor_kind: TrackKind,
        anchor_track_index: usize,
        track_offsets: HashMap<ClipId, (TrackKind, usize)>,
    },
    TrimHead {
        clip_id: ClipId,
        linked_partner: Option<ClipId>,
        origin_pointer_x: f32,
        origin_start_us: Micros,
    },
    TrimTail {
        clip_id: ClipId,
        linked_partner: Option<ClipId>,
        origin_pointer_x: f32,
        origin_end_us: Micros,
    },
    /// Rectangular box selection dragged across empty timeline space.
    Marquee {
        origin: egui::Pos2,
        current: egui::Pos2,
        additive: bool,
        baseline_selection: HashSet<ClipId>,
    },
}

/// Transient UI interaction and bounded LRU GPU filmstrip/still texture cache for the timeline panel.
#[derive(Default)]
pub struct TimelineInteraction {
    pub active_drag: Option<ActiveTimelineDrag>,
    pub active_snap_guide_us: Option<Micros>,
    access_tick: u64,
    filmstrip_textures: HashMap<(AssetId, usize), (egui::TextureHandle, Micros, u64)>,
    still_textures: HashMap<AssetId, (egui::TextureHandle, u64)>,
}

impl TimelineInteraction {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_dragging(&self) -> bool {
        self.active_drag.is_some()
    }

    /// Cancels any active move/trim drag and restores the committed project snapshot cleanly.
    pub fn cancel_drag(&mut self, state: &mut EditorState) {
        self.active_drag = None;
        self.active_snap_guide_us = None;
        state.cancel_drag_edit();
    }

    /// Prunes cached filmstrip and still textures for assets no longer present in `assets`.
    pub fn retain_assets(&mut self, assets: &[MediaAsset]) {
        let active: HashSet<&AssetId> = assets.iter().map(|a| &a.id).collect();
        self.filmstrip_textures
            .retain(|(aid, _), _| active.contains(aid));
        self.still_textures.retain(|aid, _| active.contains(aid));
    }

    /// Releases all cached filmstrip and still texture handles (e.g. on project reset or `on_exit`).
    pub fn clear_textures(&mut self) {
        self.filmstrip_textures.clear();
        self.still_textures.clear();
        self.access_tick = 0;
    }

    fn next_tick(&mut self) -> u64 {
        self.access_tick = self.access_tick.wrapping_add(1);
        self.access_tick
    }

    fn filmstrip_texture(
        &mut self,
        ctx: &egui::Context,
        asset_id: &AssetId,
        asset_duration_us: Micros,
        source_time_us: Micros,
        cache: &AssetRuntimeCache,
    ) -> Option<egui::TextureId> {
        let scrub_cache = cache.scrub_caches.get(asset_id)?;
        let thumb = scrub_cache.nearest(source_time_us)?;
        if thumb.width == 0
            || thumb.height == 0
            || thumb.rgba.len() != (thumb.width as usize) * (thumb.height as usize) * 4
        {
            return None;
        }

        let bucket = if asset_duration_us > 0 {
            let frac = (thumb.pts_us.max(0) as f64 / asset_duration_us as f64).clamp(0.0, 0.9999);
            (frac * FILMSTRIP_BUCKETS as f64) as usize
        } else {
            0
        };
        let key = (asset_id.clone(), bucket);

        if let Some((handle, pts, last_used)) = self.filmstrip_textures.get_mut(&key)
            && *pts == thumb.pts_us
        {
            let tex_id = handle.id();
            self.access_tick = self.access_tick.wrapping_add(1);
            *last_used = self.access_tick;
            return Some(tex_id);
        }

        if self.filmstrip_textures.len() >= MAX_FILMSTRIP_TEXTURES
            && !self.filmstrip_textures.contains_key(&key)
            && let Some(lru_key) = self
                .filmstrip_textures
                .iter()
                .min_by_key(|(_, (_, _, tick))| *tick)
                .map(|(k, _)| k.clone())
        {
            self.filmstrip_textures.remove(&lru_key);
        }

        let image = egui::ColorImage::from_rgba_unmultiplied(
            [thumb.width as usize, thumb.height as usize],
            &thumb.rgba,
        );
        let handle = ctx.load_texture(
            format!("timeline-filmstrip-{}-{bucket}", asset_id),
            image,
            egui::TextureOptions::LINEAR,
        );
        let tex_id = handle.id();
        let tick = self.next_tick();
        self.filmstrip_textures
            .insert(key, (handle, thumb.pts_us, tick));
        Some(tex_id)
    }

    fn still_texture(
        &mut self,
        ctx: &egui::Context,
        asset_id: &AssetId,
        cache: &AssetRuntimeCache,
    ) -> Option<egui::TextureId> {
        if let Some((handle, last_used)) = self.still_textures.get_mut(asset_id) {
            let tex_id = handle.id();
            self.access_tick = self.access_tick.wrapping_add(1);
            *last_used = self.access_tick;
            return Some(tex_id);
        }
        let frame = cache.still_thumbs.get(asset_id)?;
        if frame.width == 0
            || frame.height == 0
            || frame.rgba.len() != (frame.width as usize) * (frame.height as usize) * 4
        {
            return None;
        }
        if self.still_textures.len() >= MAX_STILL_TEXTURES
            && let Some(lru_key) = self
                .still_textures
                .iter()
                .min_by_key(|(_, (_, tick))| *tick)
                .map(|(k, _)| k.clone())
        {
            self.still_textures.remove(&lru_key);
        }
        // Downscale wide still frames for fast timeline tiling.
        let max_w = 192u32;
        let image = if frame.width <= max_w {
            egui::ColorImage::from_rgba_unmultiplied(
                [frame.width as usize, frame.height as usize],
                &frame.rgba,
            )
        } else {
            let dst_w = max_w as usize;
            let dst_h = ((frame.height as u64 * dst_w as u64 + frame.width as u64 / 2)
                / frame.width as u64)
                .max(1) as usize;
            let src_w = frame.width as usize;
            let src_h = frame.height as usize;
            let mut down = vec![0u8; dst_w * dst_h * 4];
            for dy in 0..dst_h {
                let sy = ((dy * src_h) / dst_h).min(src_h - 1);
                for dx in 0..dst_w {
                    let sx = ((dx * src_w) / dst_w).min(src_w - 1);
                    let si = (sy * src_w + sx) * 4;
                    let di = (dy * dst_w + dx) * 4;
                    down[di..di + 4].copy_from_slice(&frame.rgba[si..si + 4]);
                }
            }
            egui::ColorImage::from_rgba_unmultiplied([dst_w, dst_h], &down)
        };
        let handle = ctx.load_texture(
            format!("timeline-still-{asset_id}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        let tex_id = handle.id();
        let tick = self.next_tick();
        self.still_textures
            .insert(asset_id.clone(), (handle, tick));
        Some(tex_id)
    }
}

// ============================================================================
// Pure Timeline Math & Geometry Helpers (Unit Tested)
// ============================================================================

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

#[derive(Clone)]
struct LaneRowMeta {
    track: Track,
    track_index: usize,
    label: String,
    y_min: f32,
    y_max: f32,
    can_remove: bool,
}

/// Renders the full Magnetic Multi-Track Timeline panel.
pub fn show(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    interaction: &mut TimelineInteraction,
    actions: &mut UiActions,
    anchors: &mut UiLayoutAnchors,
    magic_preview: Option<(&Project, &MagicShowVisualMask)>,
) {
    let total_rect = ui.available_rect_before_wrap();
    let lane_viewport_w = (total_rect.width() - HEADER_WIDTH).max(120.0);
    state.last_timeline_lane_width = lane_viewport_w;

    // 1. Compact Toolbar (32px)
    render_toolbar(ui, state, lane_viewport_w);

    ui.separator();

    // Snapshot key project metadata needed for ruler & lane layout
    let (fps, duration_us, in_point_us, out_point_us, markers, video_tracks, audio_tracks) = {
        let p = magic_preview
            .map(|(proj, _)| proj)
            .unwrap_or_else(|| state.active_project());
        (
            p.fps,
            p.duration_us(),
            p.in_point_us,
            p.out_point_us,
            p.markers.clone(),
            p.video_tracks.clone(),
            p.audio_tracks.clone(),
        )
    };

    // 2. Fixed Ruler Header Row (24px)
    let ruler_row_rect = ui
        .allocate_exact_size(Vec2::new(ui.available_width(), RULER_HEIGHT), Sense::hover())
        .0;
    let header_corner_rect = Rect::from_min_size(
        ruler_row_rect.min,
        Vec2::new(HEADER_WIDTH, RULER_HEIGHT),
    );
    let ruler_rect = Rect::from_min_max(
        pos2(ruler_row_rect.min.x + HEADER_WIDTH, ruler_row_rect.min.y),
        ruler_row_rect.max,
    );
    let lane_left_x = ruler_rect.min.x;

    paint_ruler_corner(ui, header_corner_rect, video_tracks.len(), audio_tracks.len());

    let mut remove_marker_id: Option<MarkerId> = None;
    render_ruler(
        ui,
        ruler_rect,
        state,
        fps,
        duration_us,
        in_point_us,
        out_point_us,
        &markers,
        actions,
        &mut remove_marker_id,
    );
    if let Some(mid) = remove_marker_id {
        if state.editing_marker_id.as_ref() == Some(&mid) {
            state.editing_marker_id = None;
        }
        state.commit_edit("Remove Marker", |p| {
            p.remove_marker(&mid);
        });
    }

    // Floating Marker Rename & Tint Editor (opened by double-clicking any marker flag)
    let marker_lang = state.lang;
    if let Some(edit_mid) = state.editing_marker_id.clone() {
        let marker_opt = state
            .active_project()
            .markers
            .iter()
            .find(|m| m.id == edit_mid)
            .cloned();
        if let Some(marker) = marker_opt {
            let mut open = true;
            egui::Window::new(tr(marker_lang, TextKey::AddMarker))
                .id(egui::Id::new("marker_editor_popover"))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ui.ctx(), |ui| {
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut state.editing_marker_name)
                                .desired_width(160.0)
                                .hint_text(tr(marker_lang, TextKey::MarkerRenameHint)),
                        );
                        let enter =
                            resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if enter || ui.small_button(tr(marker_lang, TextKey::SaveNoteBtn)).clicked()
                        {
                            let new_name = state.editing_marker_name.trim().to_string();
                            let mid_c = edit_mid.clone();
                            state.commit_edit("Rename Marker", |p| {
                                if let Some(m) = p.markers.iter_mut().find(|m| m.id == mid_c) {
                                    m.name = new_name;
                                }
                            });
                            state.editing_marker_id = None;
                        }
                    });
                    ui.horizontal(|ui| {
                        for tint in [
                            MarkerTint::White,
                            MarkerTint::Yellow,
                            MarkerTint::Green,
                            MarkerTint::Blue,
                            MarkerTint::Purple,
                            MarkerTint::Red,
                        ] {
                            let c = marker_tint_color(tint);
                            let selected = marker.tint == tint;
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("●").size(14.0).color(c))
                                        .fill(if selected {
                                            theme::BG_ELEVATED
                                        } else {
                                            theme::BG_SURFACE
                                        })
                                        .stroke(Stroke::new(
                                            if selected { 1.5 } else { 0.8 },
                                            if selected { theme::ACCENT } else { theme::BORDER },
                                        )),
                                )
                                .clicked()
                            {
                                let mid_c = edit_mid.clone();
                                state.commit_edit("Change Marker Color", |p| {
                                    if let Some(m) = p.markers.iter_mut().find(|m| m.id == mid_c) {
                                        m.tint = tint;
                                    }
                                });
                            }
                        }
                        if ui
                            .small_button(tr(marker_lang, TextKey::RemoveMarker))
                            .clicked()
                        {
                            let mid_c = edit_mid.clone();
                            state.commit_edit("Remove Marker", |p| {
                                p.remove_marker(&mid_c);
                            });
                            state.editing_marker_id = None;
                        }
                    });
                });
            if !open {
                state.editing_marker_id = None;
            }
        } else {
            state.editing_marker_id = None;
        }
    }

    // 3. Synchronized Scrollable Track Headers + Lanes
    let scrollbar_h = 12.0;
    let scroll_avail_h = (ui.available_height() - scrollbar_h).max(60.0);
    let content_rect_for_zoom = Rect::from_min_size(
        pos2(lane_left_x, ruler_rect.max.y),
        Vec2::new(ruler_rect.width(), scroll_avail_h),
    );

    // Handle Cmd/Ctrl + Scroll zoom and horizontal pan over ruler + lanes
    let full_timeline_canvas_rect = ruler_rect.union(content_rect_for_zoom);
    handle_timeline_scroll_zoom(ui, full_timeline_canvas_rect, lane_left_x, state);

    // Track mutations deferred until after row rendering
    let mut deferred_track_toggle: Option<(TrackId, TrackToggleKind)> = None;
    let mut deferred_remove_track: Option<TrackId> = None;
    let mut lanes_outer_rect = content_rect_for_zoom;

    egui::ScrollArea::vertical()
        .id_salt("timeline_tracks_vscroll")
        .max_height(scroll_avail_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Compute vertical layout of rows:
            // Optional C1 Caption track above video tracks
            // Video tracks top-to-bottom: Vn .. V1
            // Divider
            // Audio tracks top-to-bottom: A1 .. An
            let caption_src = magic_preview
                .map(|(p, _)| p)
                .unwrap_or_else(|| state.active_project());
            let caption_track_opt = caption_src.captions.clone();
            let caption_blocks = if caption_track_opt.is_some() {
                project_model::derive_caption_blocks(caption_src)
            } else {
                Vec::new()
            };
            let mut rows = Vec::with_capacity(video_tracks.len() + audio_tracks.len());
            let mut total_h = 0.0_f32;
            let caption_row_y: Option<(f32, f32)> = if caption_track_opt.is_some() {
                let y_min = total_h;
                let y_max = y_min + 28.0;
                total_h = y_max + TRACK_GAP;
                Some((y_min, y_max))
            } else {
                None
            };
            let v_count = video_tracks.len();
            for rev_i in (0..v_count).rev() {
                let y_min = total_h;
                let y_max = y_min + VIDEO_TRACK_HEIGHT;
                rows.push(LaneRowMeta {
                    track: video_tracks[rev_i].clone(),
                    track_index: rev_i,
                    label: format!("V{}", rev_i + 1),
                    y_min,
                    y_max,
                    can_remove: v_count > 1,
                });
                total_h = y_max + TRACK_GAP;
            }
            let divider_y_offset = total_h;
            total_h += DIVIDER_HEIGHT;

            let a_count = audio_tracks.len();
            for (idx, trk) in audio_tracks.iter().enumerate() {
                let y_min = total_h;
                let y_max = y_min + AUDIO_TRACK_HEIGHT;
                rows.push(LaneRowMeta {
                    track: trk.clone(),
                    track_index: idx,
                    label: format!("A{}", idx + 1),
                    y_min,
                    y_max,
                    can_remove: a_count > 1,
                });
                total_h = y_max + TRACK_GAP;
            }

            let row_w = ui.available_width().max(HEADER_WIDTH + 120.0);
            let (area_rect, _) =
                ui.allocate_exact_size(Vec2::new(row_w, total_h.max(scroll_avail_h)), Sense::hover());

            let lanes_rect = Rect::from_min_max(
                pos2(area_rect.min.x + HEADER_WIDTH, area_rect.min.y),
                area_rect.max,
            );
            lanes_outer_rect = lanes_rect;
            anchors.timeline_lanes_rect = Some(lanes_rect);

            // Paint lane backgrounds & horizontal grid dividers
            {
                let painter = ui.painter().with_clip_rect(lanes_rect);
                painter.rect_filled(lanes_rect, CornerRadius::ZERO, theme::BG_APP);
                if let Some((cy0, cy1)) = caption_row_y {
                    let cap_lane_rect = Rect::from_min_max(
                        pos2(lanes_rect.min.x, area_rect.min.y + cy0),
                        pos2(lanes_rect.max.x, area_rect.min.y + cy1),
                    );
                    painter.rect_filled(
                        cap_lane_rect,
                        CornerRadius::ZERO,
                        Color32::from_rgb(0x16, 0x15, 0x13),
                    );
                    painter.line_segment(
                        [cap_lane_rect.left_bottom(), cap_lane_rect.right_bottom()],
                        Stroke::new(1.0, Color32::from_rgb(0x2B, 0x26, 0x1C)),
                    );
                    let zoom_px = state.zoom_px_per_sec;
                    let scroll_px = state.scroll_x_px;
                    let muted_cap = caption_track_opt.as_ref().is_some_and(|t| t.hidden);
                    for blk in &caption_blocks {
                        let x0 = us_to_x(blk.start_us, lanes_rect.min.x, scroll_px, zoom_px);
                        let x1 = us_to_x(blk.end_us, lanes_rect.min.x, scroll_px, zoom_px)
                            .max(x0 + 6.0);
                        if x1 < lanes_rect.min.x || x0 > lanes_rect.max.x {
                            continue;
                        }
                        let pill = Rect::from_min_max(
                            pos2(x0.max(lanes_rect.min.x), cap_lane_rect.min.y + 3.0),
                            pos2(x1.min(lanes_rect.max.x), cap_lane_rect.max.y - 3.0),
                        );
                        let fill = if muted_cap {
                            Color32::from_rgba_unmultiplied(0x55, 0x48, 0x28, 120)
                        } else {
                            Color32::from_rgba_unmultiplied(0x9E, 0x76, 0x22, 185)
                        };
                        let border = if muted_cap {
                            Color32::from_rgb(0x70, 0x62, 0x40)
                        } else {
                            Color32::from_rgb(0xF2, 0xB3, 0x3D)
                        };
                        painter.rect_filled(pill, CornerRadius::same(4), fill);
                        painter.rect_stroke(
                            pill,
                            CornerRadius::same(4),
                            Stroke::new(1.0, border),
                            egui::StrokeKind::Inside,
                        );
                        if pill.width() > 26.0 {
                            let clip_painter = painter.with_clip_rect(pill.shrink2(vec2(4.0, 1.0)));
                            clip_painter.text(
                                pos2(pill.min.x + 5.0, pill.center().y),
                                Align2::LEFT_CENTER,
                                blk.text(),
                                FontId::proportional(10.5),
                                Color32::from_rgb(0xFF, 0xF8, 0xE6),
                            );
                        }
                    }
                }
                for (i, row) in rows.iter().enumerate() {
                    let row_rect = Rect::from_min_max(
                        pos2(lanes_rect.min.x, area_rect.min.y + row.y_min),
                        pos2(lanes_rect.max.x, area_rect.min.y + row.y_max),
                    );
                    let fill = if row.track.locked {
                        Color32::from_rgb(0x13, 0x13, 0x16)
                    } else if i % 2 == 0 {
                        theme::BG_APP
                    } else {
                        Color32::from_rgb(0x14, 0x14, 0x17)
                    };
                    painter.rect_filled(row_rect, CornerRadius::ZERO, fill);
                    painter.line_segment(
                        [row_rect.left_bottom(), row_rect.right_bottom()],
                        Stroke::new(1.0, Color32::from_rgb(0x20, 0x20, 0x26)),
                    );
                }

                // Video / Audio divider across lanes
                let div_y = area_rect.min.y + divider_y_offset + DIVIDER_HEIGHT * 0.5;
                painter.line_segment(
                    [pos2(lanes_rect.min.x, div_y), pos2(lanes_rect.max.x, div_y)],
                    Stroke::new(1.5, theme::BORDER),
                );
            }

            // Render Track Headers on the left (132px wide)
            let header_bg_rect = Rect::from_min_max(
                area_rect.min,
                pos2(area_rect.min.x + HEADER_WIDTH, area_rect.max.y),
            );
            ui.painter()
                .rect_filled(header_bg_rect, CornerRadius::ZERO, theme::BG_PANEL);

            if let (Some((cy0, cy1)), Some(cap_track)) = (caption_row_y, caption_track_opt.as_ref()) {
                let cap_hdr_rect = Rect::from_min_max(
                    pos2(area_rect.min.x, area_rect.min.y + cy0),
                    pos2(area_rect.min.x + HEADER_WIDTH, area_rect.min.y + cy1),
                );
                ui.painter().line_segment(
                    [cap_hdr_rect.left_bottom(), cap_hdr_rect.right_bottom()],
                    Stroke::new(1.0, Color32::from_rgb(0x2B, 0x26, 0x1C)),
                );
                let mut cap_child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(cap_hdr_rect.shrink2(vec2(6.0, 3.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                cap_child.label(
                    RichText::new("C1")
                        .monospace()
                        .strong()
                        .size(11.0)
                        .color(if cap_track.hidden {
                            theme::TEXT_MUTED
                        } else {
                            Color32::from_rgb(0xF2, 0xB3, 0x3D)
                        }),
                );
                cap_child.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let cap_lang = state.lang;
                    ui.spacing_mut().item_spacing.x = 3.0;
                    if header_tiny_btn(ui, "×", false, tr(cap_lang, TextKey::ToggleCaptions))
                        .clicked()
                    {
                        state.commit_edit("Disable Captions", |p| p.disable_captions());
                    }
                    if header_tiny_btn(
                        ui,
                        if cap_track.hidden { "—" } else { "◉" },
                        cap_track.hidden,
                        tr(cap_lang, TextKey::TrackHide),
                    )
                    .clicked()
                    {
                        state.commit_edit("Toggle Caption Visibility", |p| {
                            if let Some(ref mut t) = p.captions {
                                t.hidden = !t.hidden;
                            }
                        });
                    }
                });

                // Click any caption block on C1 to seek playhead directly to that spoken cue!
                let cap_lane_rect = Rect::from_min_max(
                    pos2(lanes_rect.min.x, area_rect.min.y + cy0),
                    pos2(lanes_rect.max.x, area_rect.min.y + cy1),
                );
                let cap_resp = ui.interact(
                    cap_lane_rect,
                    ui.make_persistent_id("timeline_caption_lane"),
                    Sense::click(),
                );
                if cap_resp.clicked()
                    && let Some(pos) = cap_resp.interact_pointer_pos()
                {
                    let clicked_us = x_to_us(
                        pos.x,
                        lanes_rect.min.x,
                        state.scroll_x_px,
                        state.zoom_px_per_sec,
                    );
                    let target_us = caption_blocks
                        .iter()
                        .find(|b| clicked_us >= b.start_us && clicked_us <= b.end_us)
                        .map(|b| b.start_us)
                        .unwrap_or(clicked_us);
                    actions.seek_to_us = Some(target_us);
                }
            }

            for row in &rows {
                let h_rect = Rect::from_min_max(
                    pos2(area_rect.min.x, area_rect.min.y + row.y_min),
                    pos2(area_rect.min.x + HEADER_WIDTH, area_rect.min.y + row.y_max),
                );
                render_track_header(
                    ui,
                    h_rect,
                    row,
                    state,
                    &mut deferred_track_toggle,
                    &mut deferred_remove_track,
                );
            }

            // Divider line across header column + right border separating headers from lanes
            let div_y = area_rect.min.y + divider_y_offset + DIVIDER_HEIGHT * 0.5;
            ui.painter().line_segment(
                [pos2(area_rect.min.x, div_y), pos2(area_rect.min.x + HEADER_WIDTH, div_y)],
                Stroke::new(1.5, theme::BORDER),
            );
            ui.painter().line_segment(
                [
                    pos2(area_rect.min.x + HEADER_WIDTH, area_rect.min.y),
                    pos2(area_rect.min.x + HEADER_WIDTH, area_rect.max.y),
                ],
                Stroke::new(1.0, theme::BORDER),
            );

            // Render clips & handle direct manipulation on lanes
            render_and_interact_lanes(
                ui,
                area_rect.min.y,
                lanes_rect,
                &rows,
                state,
                interaction,
                actions,
                anchors,
                magic_preview,
            );
        });

    // Apply deferred track header actions
    if let Some((tid, kind)) = deferred_track_toggle {
        match kind {
            TrackToggleKind::Hide => {
                state.commit_edit("Toggle Track Visibility", |p| {
                    if let Some(t) = p.track_mut(&tid) {
                        t.hidden = !t.hidden;
                    }
                });
            }
            TrackToggleKind::Mute => {
                state.commit_edit("Toggle Track Mute", |p| {
                    if let Some(t) = p.track_mut(&tid) {
                        t.muted = !t.muted;
                    }
                });
            }
            TrackToggleKind::Solo => {
                state.commit_edit("Toggle Track Solo", |p| {
                    if let Some(t) = p.track_mut(&tid) {
                        t.solo = !t.solo;
                    }
                });
            }
            TrackToggleKind::Lock => {
                state.commit_edit("Toggle Track Lock", |p| {
                    if let Some(t) = p.track_mut(&tid) {
                        t.locked = !t.locked;
                    }
                });
            }
        }
    }
    if let Some(tid) = deferred_remove_track {
        state.commit_edit("Remove Track", |p| {
            p.remove_track(&tid);
        });
    }

    // 4. Full-height Snap Guide + Playhead overlay spanning ruler through lanes
    let overlay_rect = Rect::from_min_max(
        pos2(lane_left_x, ruler_rect.min.y),
        pos2(ruler_rect.max.x, (ruler_rect.max.y + scroll_avail_h).min(lanes_outer_rect.max.y.max(ruler_rect.max.y + scroll_avail_h))),
    );
    let display_playhead_us = actions.seek_to_us.unwrap_or(state.playhead_us);
    paint_playhead_and_snap_overlay(
        ui,
        overlay_rect,
        ruler_rect,
        lane_left_x,
        state.scroll_x_px,
        state.zoom_px_per_sec,
        display_playhead_us,
        state.is_scrubbing,
        fps,
        interaction.active_snap_guide_us,
    );

    // 5. Compact Horizontal Scrollbar at bottom
    render_horizontal_scrollbar(ui, lane_left_x, ruler_rect.width(), duration_us, state);
}

#[derive(Clone, Copy)]
enum TrackToggleKind {
    Hide,
    Mute,
    Solo,
    Lock,
}

fn render_toolbar(ui: &mut egui::Ui, state: &mut EditorState, lane_viewport_w: f32) {
    let lang = state.lang;
    let has_selection = !state.selected_clips.is_empty();
    let duration_us = state.active_project().duration_us();

    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), TOOLBAR_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            // Left: Select (V) / Blade (B)
            let is_select = state.tool == EditTool::Select;
            if toolbar_toggle_btn(ui, tr(lang, TextKey::ToolSelect), is_select, false).clicked() {
                state.tool = EditTool::Select;
            }
            if toolbar_toggle_btn(ui, tr(lang, TextKey::ToolBlade), !is_select, false).clicked() {
                state.tool = EditTool::Blade;
            }

            // Snap (N) with vermilion indicator dot when active
            if toolbar_toggle_btn(ui, tr(lang, TextKey::SnapToggle), state.snap_enabled, true)
                .clicked()
            {
                state.snap_enabled = !state.snap_enabled;
            }

            ui.separator();

            // Editing operations
            if toolbar_btn(ui, tr(lang, TextKey::SplitAtPlayhead), true).clicked() {
                state.split_at_playhead();
            }
            if toolbar_btn(ui, tr(lang, TextKey::DeleteClips), has_selection).clicked() {
                state.delete_selected(false);
            }
            if toolbar_btn(ui, tr(lang, TextKey::RippleDelete), has_selection).clicked() {
                state.delete_selected(true);
            }
            if toolbar_btn(ui, tr(lang, TextKey::CloseGaps), true).clicked() {
                state.close_gaps_for_selected_or_all();
            }
            if toolbar_btn(ui, tr(lang, TextKey::DetachAudio), has_selection).clicked() {
                state.detach_audio_for_selected();
            }
            if toolbar_btn(ui, tr(lang, TextKey::DuplicateClips), has_selection).clicked() {
                state.duplicate_selected();
            }

            // Right: +V, +A, Zoom -, Slider, +, Fit (laid out right-to-left)
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;

                if toolbar_btn(ui, tr(lang, TextKey::FitToView), true).clicked() {
                    let fit = compute_zoom_fit_px_per_sec(duration_us, lane_viewport_w);
                    state.set_zoom(fit);
                    state.scroll_x_px = 0.0;
                }

                if compact_icon_btn(ui, "+").clicked() {
                    let (nz, ns) = zoom_around_x(
                        state.zoom_px_per_sec,
                        state.scroll_x_px,
                        1.25,
                        lane_viewport_w * 0.5,
                    );
                    state.set_zoom(nz);
                    state.scroll_x_px = ns;
                }

                let prev_zoom = state.zoom_px_per_sec;
                let mut zoom = state.zoom_px_per_sec;
                ui.spacing_mut().slider_width = 92.0;
                let slider_resp = ui.add(
                    egui::Slider::new(&mut zoom, MIN_ZOOM_PX_PER_SEC..=MAX_ZOOM_PX_PER_SEC)
                        .logarithmic(true)
                        .show_value(false),
                );
                if slider_resp.changed() && prev_zoom > 0.0 {
                    let factor = zoom / prev_zoom;
                    let (nz, ns) = zoom_around_x(
                        prev_zoom,
                        state.scroll_x_px,
                        factor,
                        lane_viewport_w * 0.5,
                    );
                    state.set_zoom(nz);
                    state.scroll_x_px = ns;
                }

                if compact_icon_btn(ui, "-").clicked() {
                    let (nz, ns) = zoom_around_x(
                        state.zoom_px_per_sec,
                        state.scroll_x_px,
                        0.8,
                        lane_viewport_w * 0.5,
                    );
                    state.set_zoom(nz);
                    state.scroll_x_px = ns;
                }

                ui.separator();

                if toolbar_btn(ui, tr(lang, TextKey::AddAudioTrack), true).clicked() {
                    state.commit_edit("Add Audio Track", |p| {
                        p.add_track(TrackKind::Audio);
                    });
                }
                if toolbar_btn(ui, tr(lang, TextKey::AddVideoTrack), true).clicked() {
                    state.commit_edit("Add Video Track", |p| {
                        p.add_track(TrackKind::Video);
                    });
                }
                if toolbar_btn(ui, &format!("Aa {}", tr(lang, TextKey::AddTextClip)), true).clicked()
                {
                    state.add_text_at_playhead();
                }
                let captions_on = state
                    .active_project()
                    .captions
                    .as_ref()
                    .is_some_and(|t| !t.hidden);
                if toolbar_toggle_btn(ui, tr(lang, TextKey::ToggleCaptions), captions_on, true)
                    .clicked()
                {
                    if captions_on {
                        state.commit_edit("Hide Captions", |p| {
                            if let Some(ref mut t) = p.captions {
                                t.hidden = true;
                            }
                        });
                    } else {
                        state.commit_edit("Enable Captions", |p| {
                            p.enable_captions(None);
                        });
                    }
                }

                // BPM Beat Auto-Markers from active/first audio clip or asset
                let has_audio_for_bpm = state
                    .active_project()
                    .clips
                    .iter()
                    .any(|c| c.kind == ClipKind::Audio && c.asset_id.is_some());
                if toolbar_btn(ui, tr(lang, TextKey::BeatMarkersBtn), has_audio_for_bpm).clicked() {
                    let target = state
                        .active_project()
                        .clips
                        .iter()
                        .find(|c| {
                            c.kind == ClipKind::Audio
                                && c.asset_id.is_some()
                                && state.selected_clips.contains(&c.id)
                        })
                        .or_else(|| {
                            state
                                .active_project()
                                .clips
                                .iter()
                                .find(|c| c.kind == ClipKind::Audio && c.asset_id.is_some())
                        })
                        .and_then(|c| {
                            let aid = c.asset_id.as_ref()?;
                            let asset = state.active_project().asset(aid)?;
                            Some((
                                asset.path.clone(),
                                c.start_us,
                                c.source_start_us,
                                c.duration_us,
                                c.clamped_speed(),
                            ))
                        });
                    if let Some((path, clip_start_us, src_start_us, clip_dur_us, speed)) = target {
                        match media_analyzer::analyze_music(std::path::Path::new(&path), None) {
                            Ok(Some(analysis)) => {
                                let clip_end_us = clip_start_us.saturating_add(clip_dur_us);
                                let mut placed = 0usize;
                                state.commit_edit("Add Beat Markers", |p| {
                                    for (i, &src_us) in analysis.beats_us.iter().enumerate() {
                                        if src_us < src_start_us {
                                            continue;
                                        }
                                        let t_us = clip_start_us
                                            + (((src_us - src_start_us) as f64) / speed).round()
                                                as Micros;
                                        if t_us > clip_end_us {
                                            break;
                                        }
                                        p.add_marker(
                                            t_us,
                                            format!("Beat {}", i + 1),
                                            MarkerTint::Purple,
                                        );
                                        placed += 1;
                                        if placed >= 120 {
                                            break;
                                        }
                                    }
                                });
                                state.status_message = Some(match lang {
                                    Lang::ZhCn => format!(
                                        "检测到 {:.1} BPM，已添加 {placed} 个节拍标记",
                                        analysis.bpm
                                    ),
                                    Lang::En => format!(
                                        "Detected {:.1} BPM — added {placed} beat marker(s)",
                                        analysis.bpm
                                    ),
                                });
                            }
                            Ok(None) => {
                                state.status_message = Some(match lang {
                                    Lang::ZhCn => "未检测到明显音乐节拍".to_string(),
                                    Lang::En => "No clear musical beats detected".to_string(),
                                });
                            }
                            Err(err) => {
                                state.status_message = Some(format!("BPM analysis failed: {err}"));
                            }
                        }
                    }
                }

                // Clear all markers button when markers exist
                let marker_count = state.active_project().markers.len();
                if marker_count > 0
                    && toolbar_btn(
                        ui,
                        &format!("{} ({marker_count})", tr(lang, TextKey::ClearMarkersBtn)),
                        true,
                    )
                    .clicked()
                {
                    state.editing_marker_id = None;
                    state.commit_edit("Clear All Markers", |p| {
                        p.markers.clear();
                    });
                }
            });
        },
    );
}

fn toolbar_toggle_btn(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    show_dot: bool,
) -> egui::Response {
    let text = if show_dot && active {
        format!("● {label}")
    } else {
        label.to_string()
    };
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .size(11.0)
                .color(if active {
                    theme::ACCENT
                } else {
                    theme::TEXT_PRIMARY
                }),
        )
        .fill(if active {
            theme::BG_ELEVATED
        } else {
            theme::BG_SURFACE
        })
        .stroke(Stroke::new(
            1.0,
            if active { theme::ACCENT } else { theme::BORDER },
        ))
        .min_size(Vec2::new(0.0, 22.0)),
    )
}

fn toolbar_btn(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(11.0))
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .min_size(Vec2::new(0.0, 22.0)),
    )
}

fn compact_icon_btn(ui: &mut egui::Ui, glyph: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(glyph).monospace().size(12.0))
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .min_size(Vec2::new(22.0, 22.0)),
    )
}

fn paint_ruler_corner(ui: &egui::Ui, rect: Rect, v_count: usize, a_count: usize) {
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, theme::BG_PANEL);
    painter.text(
        pos2(rect.min.x + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        format!("{v_count}V / {a_count}A"),
        FontId::monospace(10.5),
        theme::TEXT_MUTED,
    );
    painter.line_segment(
        [rect.right_top(), rect.right_bottom()],
        Stroke::new(1.0, theme::BORDER),
    );
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, theme::BORDER),
    );
}

#[allow(clippy::too_many_arguments)]
fn render_ruler(
    ui: &mut egui::Ui,
    ruler_rect: Rect,
    state: &mut EditorState,
    fps: FrameRate,
    duration_us: Micros,
    in_point_us: Option<Micros>,
    out_point_us: Option<Micros>,
    markers: &[project_model::Marker],
    actions: &mut UiActions,
    remove_marker_id: &mut Option<MarkerId>,
) {
    let lane_left_x = ruler_rect.min.x;
    let zoom = state.zoom_px_per_sec;
    let scroll_x = state.scroll_x_px;

    let ruler_resp = ui.interact(
        ruler_rect,
        ui.make_persistent_id("timeline_ruler"),
        Sense::click_and_drag(),
    );

    let painter = ui.painter().with_clip_rect(ruler_rect);
    painter.rect_filled(ruler_rect, CornerRadius::ZERO, theme::BG_SURFACE);

    // Translucent vermilion In–Out range highlight bar
    if in_point_us.is_some() || out_point_us.is_some() {
        let a = in_point_us.unwrap_or(0).max(0);
        let b = out_point_us.unwrap_or(duration_us).max(0);
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let x0 = us_to_x(lo, lane_left_x, scroll_x, zoom).max(ruler_rect.min.x);
        let x1 = us_to_x(hi, lane_left_x, scroll_x, zoom).min(ruler_rect.max.x);
        if x1 > x0 {
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, ruler_rect.min.y), pos2(x1, ruler_rect.max.y)),
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(0xF2, 0x5C, 0x3B, 52),
            );
        }
        if let Some(in_us) = in_point_us {
            let ix = us_to_x(in_us, lane_left_x, scroll_x, zoom);
            if ix >= ruler_rect.min.x && ix <= ruler_rect.max.x {
                painter.line_segment(
                    [pos2(ix, ruler_rect.min.y), pos2(ix, ruler_rect.max.y)],
                    Stroke::new(2.0, theme::ACCENT),
                );
            }
        }
        if let Some(out_us) = out_point_us {
            let ox = us_to_x(out_us, lane_left_x, scroll_x, zoom);
            if ox >= ruler_rect.min.x && ox <= ruler_rect.max.x {
                painter.line_segment(
                    [pos2(ox, ruler_rect.min.y), pos2(ox, ruler_rect.max.y)],
                    Stroke::new(2.0, theme::ACCENT),
                );
            }
        }
    }

    // Adaptive major & minor ticks across visible time window
    let tick_spec = select_ruler_tick_interval(zoom, fps);
    let vis_start_us = x_to_us(ruler_rect.min.x, lane_left_x, scroll_x, zoom);
    let vis_end_us = x_to_us(ruler_rect.max.x, lane_left_x, scroll_x, zoom) + tick_spec.major_us;

    let first_minor = (vis_start_us / tick_spec.minor_us) * tick_spec.minor_us;
    let mut t = first_minor.max(0);
    let max_ticks = 2000usize;
    for _ in 0..max_ticks {
        if t > vis_end_us {
            break;
        }
        let x = us_to_x(t, lane_left_x, scroll_x, zoom);
        if x >= ruler_rect.min.x - 1.0 && x <= ruler_rect.max.x + 1.0 {
            let is_major = (t % tick_spec.major_us) == 0;
            let tick_h = if is_major { 8.5 } else { 4.0 };
            let tick_color = if is_major {
                RULER_MAJOR_TICK_COLOR
            } else {
                RULER_MINOR_TICK_COLOR
            };
            painter.line_segment(
                [
                    pos2(x, ruler_rect.max.y - tick_h),
                    pos2(x, ruler_rect.max.y),
                ],
                Stroke::new(1.0, tick_color),
            );
            if is_major {
                let lbl = format_ruler_label(t, tick_spec.major_us, fps);
                painter.text(
                    pos2(x + 3.0, ruler_rect.min.y + 3.0),
                    Align2::LEFT_TOP,
                    lbl,
                    FontId::monospace(10.0),
                    RULER_LABEL_COLOR,
                );
            }
        }
        t = t.saturating_add(tick_spec.minor_us);
    }

    // Bottom hairline
    painter.line_segment(
        [ruler_rect.left_bottom(), ruler_rect.right_bottom()],
        Stroke::new(1.0, theme::BORDER),
    );

    // Markers along the ruler (left-click jump, right-click delete)
    let mut marker_handled_click = false;
    let interact_pos = ruler_resp.interact_pointer_pos();
    let hover_pos = ruler_resp.hovered().then(|| ruler_resp.hover_pos()).flatten();
    let primary_clicked = ruler_resp.clicked_by(egui::PointerButton::Primary);
    let secondary_clicked = ruler_resp.secondary_clicked();

    for marker in markers {
        let mx = us_to_x(marker.time_us, lane_left_x, scroll_x, zoom);
        if mx < ruler_rect.min.x - 10.0 || mx > ruler_rect.max.x + 10.0 {
            continue;
        }
        let center = pos2(mx, ruler_rect.max.y - 6.0);
        let r = 4.5;
        let color = marker_tint_color(marker.tint);
        let diamond = vec![
            pos2(center.x, center.y - r),
            pos2(center.x + r, center.y),
            pos2(center.x, center.y + r),
            pos2(center.x - r, center.y),
        ];
        painter.add(Shape::convex_polygon(
            diamond,
            color,
            Stroke::new(1.0, theme::BG_APP),
        ));

        let hit_rect = Rect::from_center_size(center, Vec2::splat(14.0));
        if let Some(pos) = interact_pos
            && hit_rect.contains(pos)
        {
            if ruler_resp.double_clicked_by(egui::PointerButton::Primary) {
                state.editing_marker_id = Some(marker.id.clone());
                state.editing_marker_name = marker.name.clone();
                marker_handled_click = true;
            } else if primary_clicked {
                actions.seek_to_us = Some(marker.time_us);
                marker_handled_click = true;
            } else if secondary_clicked {
                *remove_marker_id = Some(marker.id.clone());
                marker_handled_click = true;
            }
        }
        if let Some(pos) = hover_pos
            && hit_rect.contains(pos)
        {
            egui::show_tooltip_at_pointer(
                ui.ctx(),
                ui.layer_id(),
                egui::Id::new(("marker_tip", &marker.id)),
                |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} ({})",
                            marker.name,
                            EditorState::format_timecode(marker.time_us, fps)
                        ))
                        .size(11.0),
                    );
                },
            );
        }
    }

    // Ruler scrubbing (primary button only; deduplicates stationary pointer seeks)
    let primary_drag_started = ruler_resp.drag_started_by(egui::PointerButton::Primary);
    let scrubbing_now = ruler_resp.dragged_by(egui::PointerButton::Primary);
    let scrub_stopped = ruler_resp.drag_stopped_by(egui::PointerButton::Primary);
    if !marker_handled_click {
        if scrubbing_now || primary_clicked {
            if state.playing {
                actions.toggle_play = true;
            }
            let scrub_pos = ruler_resp
                .interact_pointer_pos()
                .or_else(|| ui.ctx().pointer_latest_pos());
            if let Some(pos) = scrub_pos {
                let raw_us = x_to_us(pos.x, lane_left_x, scroll_x, zoom);
                let scrub_us = project_model::time::snap_to_frame(raw_us, fps)
                    .clamp(0, duration_us.max(0));
                state.is_scrubbing = scrubbing_now;
                if let Some(seek) = compute_ruler_scrub_seek(
                    scrub_us,
                    state.playhead_us,
                    primary_clicked || primary_drag_started,
                ) {
                    actions.seek_to_us = Some(seek);
                }
            }
        } else if scrub_stopped {
            state.is_scrubbing = false;
            let scrub_pos = ruler_resp
                .interact_pointer_pos()
                .or_else(|| ui.ctx().pointer_latest_pos());
            if let Some(pos) = scrub_pos {
                let raw_us = x_to_us(pos.x, lane_left_x, scroll_x, zoom);
                let scrub_us = project_model::time::snap_to_frame(raw_us, fps)
                    .clamp(0, duration_us.max(0));
                if let Some(seek) = compute_ruler_scrub_seek(scrub_us, state.playhead_us, false) {
                    actions.seek_to_us = Some(seek);
                }
            }
            ui.ctx().request_repaint();
        }
    }
    if state.is_scrubbing && !scrubbing_now {
        state.is_scrubbing = false;
    }
}

fn render_track_header(
    ui: &mut egui::Ui,
    rect: Rect,
    row: &LaneRowMeta,
    state: &mut EditorState,
    deferred_toggle: &mut Option<(TrackId, TrackToggleKind)>,
    deferred_remove: &mut Option<TrackId>,
) {
    let lang = state.lang;
    let painter = ui.painter();
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, Color32::from_rgb(0x20, 0x20, 0x26)),
    );

    let inner = rect.shrink2(vec2(6.0, 4.0));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::LEFT)),
    );
    child.spacing_mut().item_spacing = vec2(3.0, 2.0);

    match row.track.kind {
        TrackKind::Video => {
            child.horizontal(|ui| {
                ui.label(
                    RichText::new(&row.label)
                        .monospace()
                        .strong()
                        .size(11.5)
                        .color(if row.track.hidden {
                            theme::TEXT_MUTED
                        } else {
                            theme::TEXT_PRIMARY
                        }),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    if row.can_remove
                        && header_tiny_btn(
                            ui,
                            "×",
                            false,
                            tr(lang, TextKey::DeleteEmptyTrackTip),
                        )
                        .clicked()
                    {
                        *deferred_remove = Some(row.track.id.clone());
                    }
                    if header_tiny_btn(
                        ui,
                        "L",
                        row.track.locked,
                        tr(lang, TextKey::TrackLock),
                    )
                    .clicked()
                    {
                        *deferred_toggle = Some((row.track.id.clone(), TrackToggleKind::Lock));
                    }
                    if header_tiny_btn(
                        ui,
                        if row.track.hidden { "—" } else { "◉" },
                        row.track.hidden,
                        tr(lang, TextKey::TrackHide),
                    )
                    .clicked()
                    {
                        *deferred_toggle = Some((row.track.id.clone(), TrackToggleKind::Hide));
                    }
                });
            });
        }
        TrackKind::Audio => {
            child.horizontal(|ui| {
                ui.label(
                    RichText::new(&row.label)
                        .monospace()
                        .strong()
                        .size(11.5)
                        .color(if row.track.muted {
                            theme::TEXT_MUTED
                        } else {
                            theme::TEXT_PRIMARY
                        }),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if row.can_remove
                        && header_tiny_btn(
                            ui,
                            "×",
                            false,
                            tr(lang, TextKey::DeleteEmptyTrackTip),
                        )
                        .clicked()
                    {
                        *deferred_remove = Some(row.track.id.clone());
                    }
                    if header_tiny_btn(
                        ui,
                        "L",
                        row.track.locked,
                        tr(lang, TextKey::TrackLock),
                    )
                    .clicked()
                    {
                        *deferred_toggle = Some((row.track.id.clone(), TrackToggleKind::Lock));
                    }
                    if header_tiny_btn(
                        ui,
                        "S",
                        row.track.solo,
                        tr(lang, TextKey::TrackSolo),
                    )
                    .clicked()
                    {
                        *deferred_toggle = Some((row.track.id.clone(), TrackToggleKind::Solo));
                    }
                    if header_tiny_btn(
                        ui,
                        "M",
                        row.track.muted,
                        tr(lang, TextKey::TrackMute),
                    )
                    .clicked()
                    {
                        *deferred_toggle = Some((row.track.id.clone(), TrackToggleKind::Mute));
                    }
                });
            });

            // Compact Gain dB DragValue with clean drag coalescing
            child.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::TrackGain))
                        .size(9.5)
                        .color(theme::TEXT_MUTED),
                );
                let mut gain = row.track.gain_db;
                let resp = ui.add(
                    egui::DragValue::new(&mut gain)
                        .range(-60.0..=12.0)
                        .speed(0.2)
                        .max_decimals(1)
                        .suffix(" dB"),
                );
                let ev = CoalescedEvent::from_response(&resp);
                let tid = row.track.id.clone();
                let owner = format!("track_gain:{tid}");
                apply_coalesced_edit_for(
                    state,
                    &owner,
                    ev,
                    "Adjust Track Gain",
                    false,
                    move |p| {
                        if let Some(t) = p.track_mut(&tid) {
                            t.gain_db = gain;
                        }
                    },
                );
            });
        }
    }
}

fn header_tiny_btn(ui: &mut egui::Ui, label: &str, active: bool, tip: &str) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .monospace()
                .size(10.0)
                .color(if active {
                    theme::ACCENT
                } else {
                    theme::TEXT_MUTED
                }),
        )
        .fill(if active {
            theme::BG_ELEVATED
        } else {
            theme::BG_SURFACE
        })
        .stroke(Stroke::new(
            1.0,
            if active { theme::ACCENT } else { theme::BORDER },
        ))
        .min_size(Vec2::new(19.0, 18.0)),
    )
    .on_hover_text(tip)
}

#[allow(clippy::too_many_arguments)]
fn render_and_interact_lanes(
    ui: &mut egui::Ui,
    area_top_y: f32,
    lanes_rect: Rect,
    rows: &[LaneRowMeta],
    state: &mut EditorState,
    interaction: &mut TimelineInteraction,
    actions: &mut UiActions,
    anchors: &mut UiLayoutAnchors,
    magic_preview: Option<(&Project, &MagicShowVisualMask)>,
) {
    let lane_left_x = lanes_rect.min.x;
    let zoom = state.zoom_px_per_sec;
    let scroll_x = state.scroll_x_px;

    let lanes_resp = ui.interact(
        lanes_rect,
        ui.make_persistent_id("timeline_lanes_viewport"),
        Sense::click_and_drag(),
    );

    // Map TrackId -> row rect for O(1) clip layout & hit-testing
    let mut track_rects: HashMap<TrackId, Rect> = HashMap::with_capacity(rows.len());
    let mut track_meta_by_id: HashMap<TrackId, &LaneRowMeta> = HashMap::with_capacity(rows.len());
    for row in rows {
        let r = Rect::from_min_max(
            pos2(lanes_rect.min.x, area_top_y + row.y_min),
            pos2(lanes_rect.max.x, area_top_y + row.y_max),
        );
        track_rects.insert(row.track.id.clone(), r);
        track_meta_by_id.insert(row.track.id.clone(), row);
    }

    // MagicShow playback path: zero per-frame Project cloning, renders ghosts/pop-ins/highlights,
    // registers every clip Rect for incoming cursors, and temporarily disables direct editing.
    if let Some((preview_project, visual_mask)) = magic_preview {
        let painter = ui.painter().with_clip_rect(lanes_rect);
        for clip in &preview_project.clips {
            let Some(&row_rect) = track_rects.get(&clip.track_id) else {
                continue;
            };
            let x0 = us_to_x(clip.start_us, lane_left_x, scroll_x, zoom);
            let x1 = us_to_x(clip.end_us(), lane_left_x, scroll_x, zoom).max(x0 + 3.0);
            let clip_rect = Rect::from_min_max(
                pos2(x0, row_rect.min.y + 3.0),
                pos2(x1, row_rect.max.y - 3.0),
            );
            anchors.clip_rects.insert(clip.id.clone(), clip_rect);

            if x1 < lanes_rect.min.x || x0 > lanes_rect.max.x {
                continue;
            }

            if visual_mask.ghost_clips.contains(&clip.id) {
                let name = preview_project.clip_name(clip);
                paint_magic_ghost_clip(&painter, lanes_rect, clip_rect, &name);
                continue;
            }

            let is_locked = track_meta_by_id
                .get(&clip.track_id)
                .is_some_and(|m| m.track.locked);

            let (draw_rect, pop_glow) = if let Some(&pop_t) = visual_mask.popping_clips.get(&clip.id) {
                let inset = (1.0 - pop_t).clamp(0.0, 1.0) * 2.5;
                (clip_rect.shrink(inset), Some(pop_t))
            } else {
                (clip_rect, None)
            };

            paint_clip(
                ui.ctx(),
                &painter,
                lanes_rect,
                draw_rect,
                clip,
                preview_project,
                &state.asset_cache,
                interaction,
                lane_left_x,
                scroll_x,
                zoom,
                false,
                false,
                is_locked,
            );

            if let Some(pop_t) = pop_glow {
                let glow_a = ((1.0 - pop_t).clamp(0.0, 1.0) * 220.0).round() as u8;
                painter.rect_stroke(
                    draw_rect,
                    CornerRadius::same(4),
                    Stroke::new(
                        2.0,
                        Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, glow_a),
                    ),
                    egui::StrokeKind::Inside,
                );
            }

            if let Some(&glow_color) = visual_mask.highlight_clips.get(&clip.id) {
                painter.rect_filled(
                    draw_rect,
                    CornerRadius::same(4),
                    Color32::from_rgba_unmultiplied(glow_color.r(), glow_color.g(), glow_color.b(), 36),
                );
                painter.rect_stroke(
                    draw_rect,
                    CornerRadius::same(4),
                    Stroke::new(2.0, glow_color),
                    egui::StrokeKind::Inside,
                );
            }
        }
        return;
    }

    // Collect render snapshot of clips & assets so we can paint cleanly without borrow conflicts
    let project_snapshot = state.active_project().clone();
    let selected_links: HashSet<_> = project_snapshot
        .clips
        .iter()
        .filter(|c| state.selected_clips.contains(&c.id))
        .filter_map(|c| c.link_id.as_ref())
        .cloned()
        .collect();

    // While AI/AutoPlanner is thinking on an empty timeline, paint subtle pulsing dashed placeholders.
    if state.magic_running && project_snapshot.clips.is_empty() {
        let time_sec = ui.ctx().input(|i| i.time) as f32;
        paint_thinking_placeholders(&ui.painter().with_clip_rect(lanes_rect), lanes_rect, area_top_y, rows, time_sec);
    }

    // Build visible clip rects for painting & hit testing
    let mut visible_clips: Vec<(ClipId, Rect, TrackId)> = Vec::new();
    {
        let painter = ui.painter().with_clip_rect(lanes_rect);
        for clip in &project_snapshot.clips {
            let Some(&row_rect) = track_rects.get(&clip.track_id) else {
                continue;
            };
            let x0 = us_to_x(clip.start_us, lane_left_x, scroll_x, zoom);
            let x1 = us_to_x(clip.end_us(), lane_left_x, scroll_x, zoom).max(x0 + 3.0);
            let clip_rect = Rect::from_min_max(
                pos2(x0, row_rect.min.y + 3.0),
                pos2(x1, row_rect.max.y - 3.0),
            );
            anchors.clip_rects.insert(clip.id.clone(), clip_rect);
            if x1 < lanes_rect.min.x || x0 > lanes_rect.max.x {
                continue;
            }
            let is_selected = state.selected_clips.contains(&clip.id);
            let is_linked_highlight = !is_selected
                && clip
                    .link_id
                    .as_ref()
                    .is_some_and(|lid| selected_links.contains(lid));
            let is_locked = track_meta_by_id
                .get(&clip.track_id)
                .is_some_and(|m| m.track.locked);

            paint_clip(
                ui.ctx(),
                &painter,
                lanes_rect,
                clip_rect,
                clip,
                &project_snapshot,
                &state.asset_cache,
                interaction,
                lane_left_x,
                scroll_x,
                zoom,
                is_selected,
                is_linked_highlight,
                is_locked,
            );
            visible_clips.push((clip.id.clone(), clip_rect, clip.track_id.clone()));
        }
    }

    // ------------------------------------------------------------------------
    // Media Bin Drag-and-Drop Ghost Preview & Insertion
    // ------------------------------------------------------------------------
    let dnd_asset = egui::DragAndDrop::payload::<AssetId>(ui.ctx());
    if let Some(asset_id_arc) = dnd_asset
        && lanes_resp.contains_pointer()
        && let Some(pointer) = ui.ctx().pointer_hover_pos()
    {
        let asset_id = asset_id_arc.as_ref();
        if let Some(asset) = project_snapshot.asset(asset_id) {
            let needed_kind = match asset.kind {
                MediaKind::Audio => TrackKind::Audio,
                MediaKind::Video | MediaKind::Image => TrackKind::Video,
            };
            let hovered_row = row_at_y(rows, area_top_y, pointer.y);
            let target_track_id = resolve_media_drop_track(
                &project_snapshot,
                needed_kind,
                hovered_row.map(|r| &r.track.id),
            );
            let target_row = target_track_id
                .as_ref()
                .and_then(|tid| track_meta_by_id.get(tid).copied());

            if let Some(row) = target_row {
                let raw_us = x_to_us(pointer.x, lane_left_x, scroll_x, zoom);
                let drop_dur = asset.duration_us.max(project_snapshot.min_clip_duration_us());
                let drop_us = if state.snap_enabled {
                    let mut cands = project_snapshot.snap_targets(&HashSet::new());
                    cands.push(state.playhead_us);
                    let snap = snap_clip_span_us(
                        raw_us,
                        drop_dur,
                        &cands,
                        lane_left_x,
                        scroll_x,
                        zoom,
                        SNAP_THRESHOLD_PX,
                    );
                    interaction.active_snap_guide_us = snap.guide_us;
                    snap.time_us
                } else {
                    interaction.active_snap_guide_us = None;
                    project_snapshot.snap_frame_us(raw_us)
                };

                // Paint translucent ghost clip preview
                let gx0 = us_to_x(drop_us, lane_left_x, scroll_x, zoom);
                let gx1 = us_to_x(drop_us.saturating_add(drop_dur), lane_left_x, scroll_x, zoom)
                    .max(gx0 + 12.0);
                let ghost_rect = Rect::from_min_max(
                    pos2(gx0, area_top_y + row.y_min + 3.0),
                    pos2(gx1, area_top_y + row.y_max - 3.0),
                );
                let painter = ui.painter().with_clip_rect(lanes_rect);
                painter.rect_filled(
                    ghost_rect,
                    CornerRadius::same(4),
                    Color32::from_rgba_unmultiplied(0xF2, 0x5C, 0x3B, 72),
                );
                painter.rect_stroke(
                    ghost_rect,
                    CornerRadius::same(4),
                    Stroke::new(1.5, theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    pos2(ghost_rect.min.x + 6.0, ghost_rect.min.y + 5.0),
                    Align2::LEFT_TOP,
                    &asset.name,
                    FontId::proportional(11.0),
                    theme::TEXT_PRIMARY,
                );

                // Commit drop when pointer releases payload over lanes
                if lanes_resp.dnd_release_payload::<AssetId>().is_some() {
                    let tid = row.track.id.clone();
                    state.insert_asset_on_track(asset_id, Some(&tid), drop_us);
                    interaction.active_snap_guide_us = None;
                }
            } else {
                interaction.active_snap_guide_us = None;
                ui.ctx().set_cursor_icon(CursorIcon::NotAllowed);
            }
        }
        return;
    } else if interaction.active_drag.is_none() {
        interaction.active_snap_guide_us = None;
    }

    // ------------------------------------------------------------------------
    // Hover Cursor & Blade Cut Line Preview
    // ------------------------------------------------------------------------
    let hover_pos = lanes_resp.hover_pos();
    let hovered_clip = hover_pos.and_then(|pos| hit_test_clip(&visible_clips, pos));

    if interaction.active_drag.is_none() {
        match state.tool {
            EditTool::Blade => {
                if let (Some(pos), Some((cid, crect, tid))) = (hover_pos, hovered_clip.as_ref())
                    && !project_snapshot.is_track_locked(tid)
                {
                    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                    let raw_us = x_to_us(pos.x, lane_left_x, scroll_x, zoom);
                    let cut_us = if state.snap_enabled {
                        let mut cands = project_snapshot.snap_targets(&HashSet::new());
                        cands.push(state.playhead_us);
                        let snap = snap_time_us(
                            raw_us,
                            &cands,
                            lane_left_x,
                            scroll_x,
                            zoom,
                            SNAP_THRESHOLD_PX,
                        );
                        snap.time_us
                    } else {
                        project_snapshot.snap_frame_us(raw_us)
                    };
                    let cut_x = us_to_x(cut_us, lane_left_x, scroll_x, zoom);
                    if cut_x > crect.min.x && cut_x < crect.max.x {
                        let painter = ui.painter().with_clip_rect(lanes_rect);
                        painter.line_segment(
                            [pos2(cut_x, crect.min.y), pos2(cut_x, crect.max.y)],
                            Stroke::new(2.0, theme::ACCENT),
                        );
                    }
                    if lanes_resp.clicked() {
                        let alt = ui.input(|i| i.modifiers.alt);
                        let target_cid = cid.clone();
                        let created = {
                            let mut targets = HashSet::from([target_cid]);
                            if !alt {
                                targets = project_snapshot.linked_clip_ids(&targets);
                            }
                            let mut created_ids = Vec::new();
                            state.commit_edit("Blade Split", |p| {
                                created_ids = p.split_clips_at(&targets, cut_us);
                            });
                            created_ids
                        };
                        if !created.is_empty() {
                            state.selected_clips = created.into_iter().collect();
                            state.show_inspector = true;
                        }
                        return;
                    }
                } else if lanes_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                }
            }
            EditTool::Select => {
                if let (Some(pos), Some((_, crect, tid))) = (hover_pos, hovered_clip.as_ref())
                    && !project_snapshot.is_track_locked(tid)
                {
                    match classify_clip_hit_zone(*crect, pos.x) {
                        ClipHitZone::HeadTrim | ClipHitZone::TailTrim => {
                            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                        }
                        ClipHitZone::Body => {
                            ui.ctx().set_cursor_icon(CursorIcon::Grab);
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Select Mode Click, Move Drag & Trim Drag
    // ------------------------------------------------------------------------
    if state.tool == EditTool::Select {
        let (shift, alt) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt));

        if lanes_resp.clicked()
            && let Some(pos) = lanes_resp.interact_pointer_pos()
        {
            if let Some((cid, _, _)) = hit_test_clip(&visible_clips, pos) {
                state.select_clip(&cid, shift, !alt);
            } else {
                state.clear_selection();
                let raw_us = x_to_us(pos.x, lane_left_x, scroll_x, zoom);
                let target_us = project_snapshot
                    .snap_frame_us(raw_us)
                    .clamp(0, project_snapshot.duration_us().max(0));
                actions.seek_to_us = Some(target_us);
            }
        }

        if lanes_resp.drag_started_by(egui::PointerButton::Primary) {
            let press_pos = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| lanes_resp.interact_pointer_pos());
            if let Some(pos) = press_pos {
                if let Some((cid, crect, tid)) = hit_test_clip(&visible_clips, pos)
                    && !project_snapshot.is_track_locked(&tid)
                    && let Some(anchor) = project_snapshot.clip(&cid)
                {
                    match classify_clip_hit_zone(crect, pos.x) {
                        ClipHitZone::HeadTrim => {
                            if !state.selected_clips.contains(&cid) {
                                state.select_clip(&cid, false, !alt);
                            }
                            let linked_partner = (!alt)
                                .then(|| {
                                    find_matching_linked_partner(
                                        &project_snapshot,
                                        anchor,
                                        true,
                                    )
                                })
                                .flatten();
                            interaction.active_drag = Some(ActiveTimelineDrag::TrimHead {
                                clip_id: cid,
                                linked_partner,
                                origin_pointer_x: pos.x,
                                origin_start_us: anchor.start_us,
                            });
                            state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
                        }
                        ClipHitZone::TailTrim => {
                            if !state.selected_clips.contains(&cid) {
                                state.select_clip(&cid, false, !alt);
                            }
                            let linked_partner = (!alt)
                                .then(|| {
                                    find_matching_linked_partner(
                                        &project_snapshot,
                                        anchor,
                                        false,
                                    )
                                })
                                .flatten();
                            interaction.active_drag = Some(ActiveTimelineDrag::TrimTail {
                                clip_id: cid,
                                linked_partner,
                                origin_pointer_x: pos.x,
                                origin_end_us: anchor.end_us(),
                            });
                            state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
                        }
                        ClipHitZone::Body => {
                            if !state.selected_clips.contains(&cid) {
                                state.select_clip(&cid, shift, !alt);
                            }
                            let mut drag_set = state.selected_clips.clone();
                            drag_set.insert(cid.clone());
                            if !alt {
                                drag_set = project_snapshot.linked_clip_ids(&drag_set);
                            }
                            let movable = project_snapshot.unlocked_clip_ids(&drag_set);
                            if !movable.is_empty()
                                && let Some(anchor_meta) = track_meta_by_id.get(&anchor.track_id)
                            {
                                let mut track_offsets = HashMap::with_capacity(movable.len());
                                for mid in &movable {
                                    if let Some(mc) = project_snapshot.clip(mid)
                                        && let Some(mmeta) = track_meta_by_id.get(&mc.track_id)
                                    {
                                        track_offsets.insert(
                                            mid.clone(),
                                            (mmeta.track.kind, mmeta.track_index),
                                        );
                                    }
                                }
                                interaction.active_drag = Some(ActiveTimelineDrag::Move {
                                    anchor_clip: cid,
                                    clip_ids: movable,
                                    origin_pointer_x: pos.x,
                                    origin_start_us: anchor.start_us,
                                    origin_duration_us: anchor.duration_us,
                                    anchor_kind: anchor_meta.track.kind,
                                    anchor_track_index: anchor_meta.track_index,
                                    track_offsets,
                                });
                                state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
                            }
                        }
                    }
                } else {
                    // Drag started on empty timeline space -> rectangular Marquee Box Selection!
                    let baseline = if shift {
                        state.selected_clips.clone()
                    } else {
                        HashSet::new()
                    };
                    interaction.active_drag = Some(ActiveTimelineDrag::Marquee {
                        origin: pos,
                        current: pos,
                        additive: shift,
                        baseline_selection: baseline,
                    });
                }
            }
        }
    }

    // Right-click Context Menu on timeline clips / empty lane space
    if lanes_resp.secondary_clicked()
        && let Some(pos) = lanes_resp.interact_pointer_pos()
        && let Some((cid, _, _)) = hit_test_clip(&visible_clips, pos)
        && !state.selected_clips.contains(&cid)
    {
        state.select_clip(&cid, false, true);
    }
    lanes_resp.context_menu(|ui| {
        let zh = state.lang == Lang::ZhCn;
        let has_sel = !state.selected_clips.is_empty();
        let has_clip = !state.clipboard_clips.is_empty();
        let has_attrs = state.clipboard_attrs.is_some();

        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "在播放头分割 (S)" } else { "Split at Playhead (S)" }),
            )
            .clicked()
        {
            state.split_at_playhead();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "复制片段与属性 (⌘C)" } else { "Copy Clips & FX (⌘C)" }),
            )
            .clicked()
        {
            state.copy_selected_clips();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_clip,
                egui::Button::new(if zh { "粘贴到播放头 (⌘V)" } else { "Paste at Playhead (⌘V)" }),
            )
            .clicked()
        {
            state.paste_clipboard_at_playhead();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel && has_attrs,
                egui::Button::new(if zh {
                    "粘贴特效与调色属性 (⇧⌘V)"
                } else {
                    "Paste FX & Grade Attributes (⇧⌘V)"
                }),
            )
            .clicked()
        {
            state.paste_attributes_to_selected();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "原地复制 (⌘D)" } else { "Duplicate (⌘D)" }),
            )
            .clicked()
        {
            state.duplicate_selected();
            ui.close_menu();
        }

        ui.separator();
        if ui
            .button(if zh {
                "选择播放头之后全部片段 (A)"
            } else {
                "Select Forward from Playhead (A)"
            })
            .clicked()
        {
            state.select_clips_from_playhead_forward();
            ui.close_menu();
        }
        if ui
            .button(if zh { "全选全部片段 (⌘A)" } else { "Select All Clips (⌘A)" })
            .clicked()
        {
            state.select_all_clips();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "重置速度为 1.0x" } else { "Reset Speed to 1.0x" }),
            )
            .clicked()
        {
            let ids = state.selected_clips.clone();
            state.commit_edit("Reset Speed 1.0x", |p| {
                p.set_clips_speed(&ids, 1.0);
            });
            ui.close_menu();
        }

        ui.separator();
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "删除 (⌫)" } else { "Delete (⌫)" }),
            )
            .clicked()
        {
            state.delete_selected(false);
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "波纹删除 (⇧⌫)" } else { "Ripple Delete (⇧⌫)" }),
            )
            .clicked()
        {
            state.delete_selected(true);
            ui.close_menu();
        }
    });

    // Guard against stale active_drag if an external action (Undo/Redo/Shortcut) cancelled drag ownership
    if interaction.active_drag.is_some()
        && !matches!(interaction.active_drag, Some(ActiveTimelineDrag::Marquee { .. }))
        && state.drag_owner() != Some(TIMELINE_DRAG_OWNER)
    {
        interaction.active_drag = None;
        interaction.active_snap_guide_us = None;
    }

    // Active drag continuation & completion
    if let Some(drag_clone) = interaction.active_drag.clone() {
        let primary_down = ui.input(|i| i.pointer.primary_down());
        let dragged_primary = lanes_resp.dragged_by(egui::PointerButton::Primary);
        let stopped_primary = lanes_resp.drag_stopped_by(egui::PointerButton::Primary);
        if (dragged_primary || primary_down)
            && let Some(pointer) = ui.ctx().pointer_latest_pos()
        {
            match drag_clone {
                ActiveTimelineDrag::Move {
                    ref clip_ids,
                    origin_pointer_x,
                    origin_start_us,
                    origin_duration_us,
                    anchor_kind,
                    anchor_track_index,
                    ref track_offsets,
                    ..
                } => {
                    let dx = pointer.x - origin_pointer_x;
                    let delta_sec = (dx as f64) / (zoom.max(1.0) as f64);
                    let raw_delta_us = (delta_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                    let raw_start = origin_start_us.saturating_add(raw_delta_us).max(0);

                    let snap_enabled = state.snap_enabled;
                    let playhead_us = state.playhead_us;
                    let hovered_row = row_at_y(rows, area_top_y, pointer.y);
                    let hovered_locked = hovered_row.is_some_and(|r| r.track.locked);
                    let track_delta: isize = match hovered_row {
                        Some(r) if r.track.kind == anchor_kind => {
                            (r.track_index as isize) - (anchor_track_index as isize)
                        }
                        _ => 0,
                    };

                    let mut snap_guide: Option<Micros> = None;
                    let mut vertical_blocked = hovered_locked;
                    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
                        let snapped_start = if snap_enabled {
                            let mut cands = p.snap_targets(clip_ids);
                            cands.push(playhead_us);
                            let snap = snap_clip_span_us(
                                raw_start,
                                origin_duration_us,
                                &cands,
                                lane_left_x,
                                scroll_x,
                                zoom,
                                SNAP_THRESHOLD_PX,
                            );
                            snap_guide = snap.guide_us;
                            snap.time_us
                        } else {
                            p.snap_frame_us(raw_start)
                        };
                        let final_delta = snapped_start.saturating_sub(origin_start_us);

                        let target_tracks = match resolve_vertical_move_tracks(
                            p,
                            anchor_kind,
                            track_offsets,
                            track_delta,
                        ) {
                            Some(map) => map,
                            None => {
                                vertical_blocked = true;
                                HashMap::new()
                            }
                        };
                        p.move_clips(clip_ids, final_delta, &target_tracks);
                    });
                    ui.ctx().set_cursor_icon(if vertical_blocked {
                        CursorIcon::NotAllowed
                    } else {
                        CursorIcon::Grabbing
                    });
                    interaction.active_snap_guide_us = snap_guide;
                }
                ActiveTimelineDrag::TrimHead {
                    ref clip_id,
                    ref linked_partner,
                    origin_pointer_x,
                    origin_start_us,
                } => {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    let dx = pointer.x - origin_pointer_x;
                    let delta_sec = (dx as f64) / (zoom.max(1.0) as f64);
                    let raw_delta_us = (delta_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                    let raw_start = origin_start_us.saturating_add(raw_delta_us).max(0);
                    let snap_enabled = state.snap_enabled;
                    let playhead_us = state.playhead_us;
                    let mut excluding = HashSet::from([clip_id.clone()]);
                    if let Some(lp) = linked_partner {
                        excluding.insert(lp.clone());
                    }

                    let mut snap_guide: Option<Micros> = None;
                    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
                        let target_start = if snap_enabled {
                            let mut cands = p.snap_targets(&excluding);
                            cands.push(playhead_us);
                            let snap = snap_time_us(
                                raw_start,
                                &cands,
                                lane_left_x,
                                scroll_x,
                                zoom,
                                SNAP_THRESHOLD_PX,
                            );
                            snap_guide = snap.guide_us;
                            snap.time_us
                        } else {
                            p.snap_frame_us(raw_start)
                        };
                        let clamped_start = clamp_head_trim_for_pair(
                            p,
                            clip_id,
                            linked_partner.as_ref(),
                            target_start,
                        );
                        if clamped_start != target_start {
                            snap_guide = None;
                        }
                        p.trim_clip_head(clip_id, clamped_start);
                        if let Some(lp) = linked_partner {
                            p.trim_clip_head(lp, clamped_start);
                        }
                    });
                    interaction.active_snap_guide_us = snap_guide;
                }
                ActiveTimelineDrag::TrimTail {
                    ref clip_id,
                    ref linked_partner,
                    origin_pointer_x,
                    origin_end_us,
                } => {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    let dx = pointer.x - origin_pointer_x;
                    let delta_sec = (dx as f64) / (zoom.max(1.0) as f64);
                    let raw_delta_us = (delta_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                    let raw_end = origin_end_us.saturating_add(raw_delta_us).max(0);
                    let snap_enabled = state.snap_enabled;
                    let playhead_us = state.playhead_us;
                    let mut excluding = HashSet::from([clip_id.clone()]);
                    if let Some(lp) = linked_partner {
                        excluding.insert(lp.clone());
                    }

                    let mut snap_guide: Option<Micros> = None;
                    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
                        let target_end = if snap_enabled {
                            let mut cands = p.snap_targets(&excluding);
                            cands.push(playhead_us);
                            let snap = snap_time_us(
                                raw_end,
                                &cands,
                                lane_left_x,
                                scroll_x,
                                zoom,
                                SNAP_THRESHOLD_PX,
                            );
                            snap_guide = snap.guide_us;
                            snap.time_us
                        } else {
                            p.snap_frame_us(raw_end)
                        };
                        let clamped_end = clamp_tail_trim_for_pair(
                            p,
                            clip_id,
                            linked_partner.as_ref(),
                            target_end,
                        );
                        if clamped_end != target_end {
                            snap_guide = None;
                        }
                        p.trim_clip_tail(clip_id, clamped_end);
                        if let Some(lp) = linked_partner {
                            p.trim_clip_tail(lp, clamped_end);
                        }
                    });
                    interaction.active_snap_guide_us = snap_guide;
                }
                ActiveTimelineDrag::Marquee {
                    origin,
                    additive: _,
                    ref baseline_selection,
                    ..
                } => {
                    let marquee_rect = Rect::from_two_pos(origin, pointer);
                    let mut next_sel = baseline_selection.clone();
                    for (cid, crect, tid) in &visible_clips {
                        if !project_snapshot.is_track_locked(tid)
                            && crect.intersects(marquee_rect)
                        {
                            next_sel.insert(cid.clone());
                        }
                    }
                    let marquee_alt = ui.input(|i| i.modifiers.alt);
                    if !marquee_alt && !next_sel.is_empty() {
                        next_sel = project_snapshot.linked_clip_ids(&next_sel);
                    }
                    state.selected_clips = next_sel;
                    if !state.selected_clips.is_empty() {
                        state.show_inspector = true;
                    }
                    // Paint crisp translucent selection marquee overlay
                    let painter = ui.painter();
                    painter.rect_filled(
                        marquee_rect,
                        CornerRadius::same(2),
                        Color32::from_rgba_unmultiplied(88, 140, 255, 42),
                    );
                    painter.rect_stroke(
                        marquee_rect,
                        CornerRadius::same(2),
                        Stroke::new(1.5, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    if let Some(ActiveTimelineDrag::Marquee { current, .. }) =
                        interaction.active_drag.as_mut()
                    {
                        *current = pointer;
                    }
                }
            }
        }

        if stopped_primary || !primary_down {
            let finished = interaction.active_drag.take();
            interaction.active_snap_guide_us = None;
            if !matches!(finished, Some(ActiveTimelineDrag::Marquee { .. })) {
                let label = match finished {
                    Some(ActiveTimelineDrag::Move { .. }) => "Move Clip",
                    Some(ActiveTimelineDrag::TrimHead { .. })
                    | Some(ActiveTimelineDrag::TrimTail { .. }) => "Trim Clip",
                    _ => "Edit Clip",
                };
                state.finish_drag_edit_for(TIMELINE_DRAG_OWNER, label);
            }
        }
    }
}

fn find_matching_linked_partner(project: &Project, clip: &Clip, head: bool) -> Option<ClipId> {
    let link = clip.link_id.as_ref()?;
    let tol = (project.fps.frame_duration_us() / 2).max(1);
    project
        .clips
        .iter()
        .find(|other| {
            other.id != clip.id
                && other.link_id.as_ref() == Some(link)
                && !project.is_track_locked(&other.track_id)
                && if head {
                    (other.start_us - clip.start_us).abs() <= tol
                } else {
                    (other.end_us() - clip.end_us()).abs() <= tol
                }
        })
        .map(|other| other.id.clone())
}

fn clamp_head_trim_for_pair(
    project: &Project,
    clip_id: &ClipId,
    partner: Option<&ClipId>,
    desired_start: Micros,
) -> Micros {
    let Some(c) = project.clip(clip_id) else {
        return desired_start;
    };
    let Some((mut lo, mut hi)) = project.trim_limits(clip_id, true, &HashSet::new()) else {
        return desired_start;
    };
    if let Some(pid) = partner
        && let Some((plo, phi)) = project.trim_limits(pid, true, &HashSet::new())
    {
        lo = lo.max(plo);
        hi = hi.min(phi);
    }
    let delta = desired_start
        .saturating_sub(c.start_us)
        .clamp(lo.min(hi), hi);
    c.start_us.saturating_add(delta).max(0)
}

fn clamp_tail_trim_for_pair(
    project: &Project,
    clip_id: &ClipId,
    partner: Option<&ClipId>,
    desired_end: Micros,
) -> Micros {
    let Some(c) = project.clip(clip_id) else {
        return desired_end;
    };
    let Some((mut lo, mut hi)) = project.trim_limits(clip_id, false, &HashSet::new()) else {
        return desired_end;
    };
    if let Some(pid) = partner
        && let Some((plo, phi)) = project.trim_limits(pid, false, &HashSet::new())
    {
        lo = lo.max(plo);
        hi = hi.min(phi);
    }
    let current_end = c.end_us();
    let delta = desired_end
        .saturating_sub(current_end)
        .clamp(lo, hi.max(lo));
    current_end.saturating_add(delta)
}

fn hit_test_clip(
    visible_clips: &[(ClipId, Rect, TrackId)],
    pos: Pos2,
) -> Option<(ClipId, Rect, TrackId)> {
    visible_clips
        .iter()
        .rev()
        .find(|(_, r, _)| r.contains(pos))
        .cloned()
}

fn row_at_y(rows: &[LaneRowMeta], area_top_y: f32, pointer_y: f32) -> Option<&LaneRowMeta> {
    let local_y = pointer_y - area_top_y;
    rows.iter()
        .find(|r| local_y >= r.y_min && local_y <= r.y_max + TRACK_GAP)
}

#[allow(clippy::too_many_arguments)]
fn paint_clip(
    ctx: &egui::Context,
    painter: &egui::Painter,
    lanes_rect: Rect,
    clip_rect: Rect,
    clip: &Clip,
    project: &Project,
    asset_cache: &AssetRuntimeCache,
    interaction: &mut TimelineInteraction,
    lane_left_x: f32,
    scroll_x: f32,
    zoom: f32,
    is_selected: bool,
    is_linked_highlight: bool,
    is_locked: bool,
) {
    let rounding = CornerRadius::same(4);
    let base_fill = match clip.kind {
        ClipKind::Video | ClipKind::Image => theme::CLIP_VIDEO,
        ClipKind::Audio => theme::CLIP_AUDIO,
        ClipKind::Text => theme::CLIP_TEXT,
        ClipKind::Solid => theme::CLIP_SOLID,
    };
    painter.rect_filled(clip_rect, rounding, base_fill);

    let clip_vis = clip_rect.intersect(lanes_rect);
    if clip_vis.width() <= 0.5 || clip_vis.height() <= 0.5 {
        return;
    }
    let clip_painter = painter.with_clip_rect(clip_vis);

    // 1. Content background: Video filmstrip / Image tiles / Audio waveform / Solid swatch
    match clip.kind {
        ClipKind::Video => {
            if let Some(asset_id) = clip.asset_id.as_ref()
                && let Some(asset) = project.asset(asset_id)
            {
                let aspect = if asset.width > 0 && asset.height > 0 {
                    (asset.width as f32 / asset.height as f32).clamp(0.5, 2.4)
                } else {
                    16.0 / 9.0
                };
                let tile_h = clip_rect.height();
                let tile_w = (tile_h * aspect).clamp(32.0, 96.0);
                let first_tile =
                    ((clip_vis.min.x - clip_rect.min.x).max(0.0) / tile_w).floor() as usize;
                let last_tile =
                    ((clip_vis.max.x - clip_rect.min.x).max(0.0) / tile_w).ceil() as usize;
                for idx in first_tile..=last_tile {
                    let tx0 = clip_rect.min.x + (idx as f32) * tile_w;
                    if tx0 >= clip_rect.max.x {
                        break;
                    }
                    let tx1 = (tx0 + tile_w).min(clip_rect.max.x);
                    let tile_rect =
                        Rect::from_min_max(pos2(tx0, clip_rect.min.y), pos2(tx1, clip_rect.max.y));
                    let center_us = x_to_us(
                        (tx0 + tx1) * 0.5,
                        lane_left_x,
                        scroll_x,
                        zoom,
                    );
                    let src_us = clip.source_time_at_us(center_us);
                    if let Some(tex_id) = interaction.filmstrip_texture(
                        ctx,
                        asset_id,
                        asset.duration_us,
                        src_us,
                        asset_cache,
                    ) {
                        let u_max = ((tx1 - tx0) / tile_w).clamp(0.01, 1.0);
                        clip_painter.image(
                            tex_id,
                            tile_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(u_max, 1.0)),
                            Color32::from_rgba_unmultiplied(255, 255, 255, 222),
                        );
                        if idx > 0 && tx0 > clip_rect.min.x + 0.5 {
                            clip_painter.line_segment(
                                [pos2(tx0, clip_rect.min.y), pos2(tx0, clip_rect.max.y)],
                                Stroke::new(1.0, FILMSTRIP_SEPARATOR_COLOR),
                            );
                        }
                    }
                }
            }
        }
        ClipKind::Image => {
            if let Some(asset_id) = clip.asset_id.as_ref()
                && let Some(tex_id) = interaction.still_texture(ctx, asset_id, asset_cache)
            {
                let tile_w = (clip_rect.height() * 16.0 / 9.0).clamp(36.0, 96.0);
                let first_tile =
                    ((clip_vis.min.x - clip_rect.min.x).max(0.0) / tile_w).floor() as usize;
                let last_tile =
                    ((clip_vis.max.x - clip_rect.min.x).max(0.0) / tile_w).ceil() as usize;
                for idx in first_tile..=last_tile {
                    let tx0 = clip_rect.min.x + (idx as f32) * tile_w;
                    if tx0 >= clip_rect.max.x {
                        break;
                    }
                    let tx1 = (tx0 + tile_w).min(clip_rect.max.x);
                    let tile_rect =
                        Rect::from_min_max(pos2(tx0, clip_rect.min.y), pos2(tx1, clip_rect.max.y));
                    let u_max = ((tx1 - tx0) / tile_w).clamp(0.01, 1.0);
                    clip_painter.image(
                        tex_id,
                        tile_rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(u_max, 1.0)),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 215),
                    );
                    if idx > 0 && tx0 > clip_rect.min.x + 0.5 {
                        clip_painter.line_segment(
                            [pos2(tx0, clip_rect.min.y), pos2(tx0, clip_rect.max.y)],
                            Stroke::new(1.0, FILMSTRIP_SEPARATOR_COLOR),
                        );
                    }
                }
            }
        }
        ClipKind::Audio => {
            if let Some(asset_id) = clip.asset_id.as_ref()
                && let Some(peaks) = asset_cache.waveforms.get(asset_id)
                && !peaks.is_empty()
            {
                let asset_dur = project
                    .asset(asset_id)
                    .map(|a| a.duration_us)
                    .unwrap_or(clip.duration_us);
                let slice_range = waveform_slice_range(
                    clip.source_start_us,
                    clip.duration_us,
                    clip.clamped_speed(),
                    asset_dur,
                    peaks.len(),
                );
                let slice = &peaks[slice_range];
                if !slice.is_empty() {
                    let sample_step = 2.0_f32;
                    let total_w = clip_rect.width().max(1.0);
                    let body_top = clip_rect.min.y + 15.0;
                    let body_bot = clip_rect.max.y - 3.0;
                    let mid_y = (body_top + body_bot) * 0.5;
                    let half_h = ((body_bot - body_top) * 0.46).max(2.0);

                    let start_px = (clip_vis.min.x - clip_rect.min.x).max(0.0);
                    let end_px = (clip_vis.max.x - clip_rect.min.x).min(total_w);

                    // Subtle 1px center axis line
                    let axis_color = Color32::from_rgba_unmultiplied(0x88, 0xD8, 0xA5, 48);
                    let fill_color = Color32::from_rgba_unmultiplied(0x6C, 0xC0, 0x8B, 118);
                    clip_painter.line_segment(
                        [
                            pos2(clip_rect.min.x + start_px, mid_y),
                            pos2(clip_rect.min.x + end_px, mid_y),
                        ],
                        Stroke::new(1.0, axis_color),
                    );

                    // Build smoothed mirrored silhouette points
                    let mut upper = Vec::new();
                    let mut lower = Vec::new();
                    let mut px = (start_px / sample_step).floor() * sample_step;
                    let n_peaks = slice.len();
                    while px <= end_px + sample_step {
                        let clamped_px = px.clamp(0.0, total_w);
                        let frac = (clamped_px / total_w).clamp(0.0, 0.9999);
                        let center_idx = (frac * n_peaks as f32) as usize;
                        let i0 = center_idx.saturating_sub(1).min(n_peaks - 1);
                        let i1 = center_idx.min(n_peaks - 1);
                        let i2 = (center_idx + 1).min(n_peaks - 1);
                        let smoothed =
                            (0.25 * slice[i0] + 0.5 * slice[i1] + 0.25 * slice[i2]).clamp(0.04, 1.0);
                        let x = clip_rect.min.x + clamped_px;
                        let h = (smoothed * half_h).max(1.0);
                        upper.push(pos2(x, mid_y - h));
                        lower.push(pos2(x, mid_y + h));
                        if clamped_px >= end_px {
                            break;
                        }
                        px += sample_step;
                    }

                    if upper.len() >= 2 {
                        let mut mesh = egui::Mesh::default();
                        let white_uv = egui::epaint::WHITE_UV;
                        for i in 0..upper.len() {
                            mesh.vertices.push(egui::epaint::Vertex {
                                pos: upper[i],
                                uv: white_uv,
                                color: fill_color,
                            });
                            mesh.vertices.push(egui::epaint::Vertex {
                                pos: lower[i],
                                uv: white_uv,
                                color: fill_color,
                            });
                        }
                        for i in 0..(upper.len() - 1) {
                            let a = (i * 2) as u32;
                            let b = a + 1;
                            let c = a + 2;
                            let d = a + 3;
                            mesh.add_triangle(a, b, c);
                            mesh.add_triangle(b, d, c);
                        }
                        clip_painter.add(Shape::mesh(mesh));
                        clip_painter.add(Shape::line(upper, Stroke::new(1.0, WAVEFORM_STROKE_COLOR)));
                        clip_painter.add(Shape::line(lower, Stroke::new(1.0, WAVEFORM_STROKE_COLOR)));
                    } else if let (Some(&u), Some(&l)) = (upper.first(), lower.first()) {
                        clip_painter.line_segment([u, l], Stroke::new(1.5, WAVEFORM_STROKE_COLOR));
                    }
                }
            }
        }
        ClipKind::Solid => {
            let swatch = Color32::from_rgba_unmultiplied(
                (clip.color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
                (clip.color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
                (clip.color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
                255,
            );
            let swatch_rect = Rect::from_min_size(
                pos2(clip_rect.min.x + 6.0, clip_rect.min.y + 20.0),
                vec2(16.0, 16.0),
            );
            if clip_rect.width() > 28.0 {
                clip_painter.rect_filled(swatch_rect, CornerRadius::same(3), swatch);
                clip_painter.rect_stroke(
                    swatch_rect,
                    CornerRadius::same(3),
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 100)),
                    egui::StrokeKind::Inside,
                );
            }
        }
        ClipKind::Text => {}
    }

    // 2. Cross-Dissolve transition_in diagonal hatch overlay
    if let Some(tr_in) = clip.transition_in
        && tr_in.duration_us > 0
    {
        let tr_w = ((tr_in.duration_us.min(clip.duration_us) as f64 / MICROS_PER_SEC as f64)
            * zoom as f64) as f32;
        if tr_w > 2.0 {
            let tr_rect = Rect::from_min_max(
                clip_rect.min,
                pos2((clip_rect.min.x + tr_w).min(clip_rect.max.x), clip_rect.max.y),
            );
            clip_painter.rect_filled(
                tr_rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(0xF2, 0x5C, 0x3B, 36),
            );
            let step = 7.0;
            let h = tr_rect.height();
            let mut x = tr_rect.min.x - h;
            while x < tr_rect.max.x {
                let p0 = pos2(x, tr_rect.max.y);
                let p1 = pos2(x + h, tr_rect.min.y);
                clip_painter.line_segment(
                    [p0, p1],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(0xF2, 0x5C, 0x3B, 130)),
                );
                x += step;
            }
            clip_painter.line_segment(
                [tr_rect.right_top(), tr_rect.right_bottom()],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(0xF2, 0x5C, 0x3B, 170)),
            );
        }
    }

    // 3. Fade-in / Fade-out triangles
    if clip.fade_in_us > 0 {
        let fw = ((clip.fade_in_us as f64 / MICROS_PER_SEC as f64) * zoom as f64) as f32;
        if fw > 2.0 {
            let x_end = (clip_rect.min.x + fw).min(clip_rect.max.x);
            let tri = vec![
                clip_rect.left_top(),
                pos2(x_end, clip_rect.min.y),
                clip_rect.left_bottom(),
            ];
            clip_painter.add(Shape::convex_polygon(
                tri,
                Color32::from_rgba_unmultiplied(10, 10, 14, 135),
                Stroke::NONE,
            ));
            clip_painter.line_segment(
                [clip_rect.left_bottom(), pos2(x_end, clip_rect.min.y)],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(237, 237, 234, 140)),
            );
        }
    }
    if clip.fade_out_us > 0 {
        let fw = ((clip.fade_out_us as f64 / MICROS_PER_SEC as f64) * zoom as f64) as f32;
        if fw > 2.0 {
            let x_start = (clip_rect.max.x - fw).max(clip_rect.min.x);
            let tri = vec![
                pos2(x_start, clip_rect.min.y),
                clip_rect.right_top(),
                clip_rect.right_bottom(),
            ];
            clip_painter.add(Shape::convex_polygon(
                tri,
                Color32::from_rgba_unmultiplied(10, 10, 14, 135),
                Stroke::NONE,
            ));
            clip_painter.line_segment(
                [pos2(x_start, clip_rect.min.y), clip_rect.right_bottom()],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(237, 237, 234, 140)),
            );
        }
    }

    // 3b. Golden keyframe diamonds along bottom edge for animated clips
    if let Some(ref kf) = clip.keyframes
        && clip_rect.width() > 12.0
    {
        let mut kf_times: Vec<Micros> = Vec::new();
        for pts in [
            &kf.scale.points,
            &kf.x.points,
            &kf.y.points,
            &kf.rotation_deg.points,
            &kf.opacity.points,
            &kf.volume_db.points,
        ] {
            for pt in pts {
                if !kf_times.contains(&pt.time_us) {
                    kf_times.push(pt.time_us);
                }
            }
        }
        let kf_color = Color32::from_rgb(0xFB, 0xBF, 0x24);
        let kf_y = clip_rect.max.y - 6.0;
        for t_local in kf_times {
            let x = clip_rect.min.x
                + ((t_local.clamp(0, clip.duration_us) as f64 / MICROS_PER_SEC as f64) * zoom as f64)
                    as f32;
            if x >= clip_vis.min.x - 4.0 && x <= clip_vis.max.x + 4.0 {
                let r = 3.2_f32;
                clip_painter.add(Shape::convex_polygon(
                    vec![
                        pos2(x, kf_y - r),
                        pos2(x + r, kf_y),
                        pos2(x, kf_y + r),
                        pos2(x - r, kf_y),
                    ],
                    kf_color,
                    Stroke::new(0.8, theme::BG_APP),
                ));
            }
        }
    }

    // 4. Dark translucent title bar + clip name + optional Aa / speed badge
    if clip_rect.width() > 14.0 {
        let bar_h = 16.0_f32.min(clip_rect.height());
        let bar_rect = Rect::from_min_max(
            clip_rect.min,
            pos2(clip_rect.max.x, clip_rect.min.y + bar_h),
        );
        clip_painter.rect_filled(
            bar_rect,
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(14, 14, 17, 170),
        );

        let mut text_x = clip_rect.min.x + 5.0;
        if clip.kind == ClipKind::Text && clip_rect.width() > 36.0 {
            let badge_rect = Rect::from_min_size(pos2(text_x, clip_rect.min.y + 2.0), vec2(18.0, 12.0));
            clip_painter.rect_filled(
                badge_rect,
                CornerRadius::same(2),
                Color32::from_rgb(0x6D, 0x4E, 0x85),
            );
            clip_painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                "Aa",
                FontId::proportional(9.0),
                Color32::WHITE,
            );
            text_x += 22.0;
        }

        let speed = clip.clamped_speed();
        let show_speed = clip.kind.uses_source() && (speed - 1.0).abs() > 0.01 && clip_rect.width() > 64.0;
        let name = project.clip_name(clip);
        clip_painter.text(
            pos2(text_x, clip_rect.min.y + bar_h * 0.5),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(10.5),
            theme::TEXT_PRIMARY,
        );

        if show_speed {
            let pct = (speed * 100.0).round() as u32;
            let badge_w = 34.0;
            let badge_rect = Rect::from_min_size(
                pos2(clip_rect.max.x - badge_w - 4.0, clip_rect.min.y + 2.0),
                vec2(badge_w, 12.0),
            );
            clip_painter.rect_filled(badge_rect, CornerRadius::same(2), theme::ACCENT);
            clip_painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                format!("{pct}%"),
                FontId::monospace(8.5),
                Color32::WHITE,
            );
        }
    }

    // Dim locked track clips slightly
    if is_locked {
        clip_painter.rect_filled(
            clip_rect,
            rounding,
            Color32::from_rgba_unmultiplied(17, 17, 19, 100),
        );
    }

    // 5. Crisp selection / linked border
    let border_stroke = if is_selected {
        Stroke::new(1.5, Color32::WHITE)
    } else if is_linked_highlight {
        Stroke::new(1.2, LINKED_BORDER_COLOR)
    } else {
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28))
    };
    painter.rect_stroke(clip_rect, rounding, border_stroke, egui::StrokeKind::Inside);
    if is_selected {
        // Subtle vermilion inner accent edge on top of clip
        painter.line_segment(
            [
                pos2(clip_rect.min.x + 2.0, clip_rect.min.y + 1.0),
                pos2(clip_rect.max.x - 2.0, clip_rect.min.y + 1.0),
            ],
            Stroke::new(1.5, theme::ACCENT),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_playhead_and_snap_overlay(
    ui: &egui::Ui,
    overlay_rect: Rect,
    ruler_rect: Rect,
    lane_left_x: f32,
    scroll_x: f32,
    zoom: f32,
    playhead_us: Micros,
    is_scrubbing: bool,
    fps: FrameRate,
    snap_guide_us: Option<Micros>,
) {
    let painter = ui.painter().with_clip_rect(overlay_rect);

    // Crisp luminous white magnetic snap guide with 3.0px circular end dots
    if let Some(guide_us) = snap_guide_us {
        let gx = us_to_x(guide_us, lane_left_x, scroll_x, zoom);
        if gx >= overlay_rect.min.x && gx <= overlay_rect.max.x {
            let dot_r = 3.0_f32;
            let top_y = (ruler_rect.max.y + dot_r + 1.0).min(overlay_rect.max.y);
            let bot_y = (overlay_rect.max.y - dot_r - 1.0).max(top_y);
            painter.line_segment(
                [pos2(gx, top_y), pos2(gx, bot_y)],
                Stroke::new(1.0, SNAP_GUIDE_COLOR),
            );
            painter.circle_filled(pos2(gx, top_y), dot_r, SNAP_GUIDE_COLOR);
            painter.circle_filled(pos2(gx, bot_y), dot_r, SNAP_GUIDE_COLOR);
        }
    }

    // Full-height #F25C3B playhead needle + crisp coral-orange ruler flag
    let px = us_to_x(playhead_us, lane_left_x, scroll_x, zoom);
    if px >= overlay_rect.min.x - 8.0 && px <= overlay_rect.max.x + 8.0 {
        painter.line_segment(
            [pos2(px, ruler_rect.min.y + 6.0), pos2(px, overlay_rect.max.y)],
            Stroke::new(1.5, theme::ACCENT),
        );
        let flag_top = ruler_rect.min.y + 1.0;
        let flag_mid = ruler_rect.min.y + 9.0;
        let flag_tip = ruler_rect.min.y + 14.5;
        let flag = vec![
            pos2(px - 5.5, flag_top),
            pos2(px + 5.5, flag_top),
            pos2(px + 5.5, flag_mid),
            pos2(px, flag_tip),
            pos2(px - 5.5, flag_mid),
        ];
        painter.add(Shape::convex_polygon(flag, theme::ACCENT, Stroke::NONE));

        // Live scrub timecode pill badge beside the playhead flag
        if is_scrubbing {
            let tc = EditorState::format_timecode(playhead_us, fps);
            let font = FontId::monospace(10.0);
            let galley = painter.layout_no_wrap(tc, font, Color32::WHITE);
            let pill_w = (galley.size().x + 12.0).max(66.0);
            let pill_rect = scrub_readout_pill_rect(px, ruler_rect, pill_w);
            painter.rect_filled(pill_rect, CornerRadius::same(4), theme::ACCENT);
            let text_pos = pos2(
                pill_rect.center().x - galley.size().x * 0.5,
                pill_rect.center().y - galley.size().y * 0.5,
            );
            painter.galley(text_pos, galley, Color32::WHITE);
        }
    }
}

fn handle_timeline_scroll_zoom(
    ui: &egui::Ui,
    canvas_rect: Rect,
    lane_left_x: f32,
    state: &mut EditorState,
) {
    if state.export_modal_open {
        return;
    }
    let Some(pointer) = ui.ctx().pointer_hover_pos() else {
        return;
    };
    if !canvas_rect.contains(pointer) {
        return;
    }

    let (scroll_delta, mods, pinch_zoom) = ui.input(|i| {
        (i.smooth_scroll_delta, i.modifiers, i.zoom_delta())
    });

    let cursor_local_x = (pointer.x - lane_left_x).max(0.0);

    // Trackpad pinch or Cmd/Ctrl + vertical wheel zooms anchored at cursor X; consume handled axes
    // so zoom / horizontal pan never bleeds into the vertical track ScrollArea.
    if (pinch_zoom - 1.0).abs() > 0.001 {
        let (nz, ns) = zoom_around_x(
            state.zoom_px_per_sec,
            state.scroll_x_px,
            pinch_zoom,
            cursor_local_x,
        );
        state.set_zoom(nz);
        state.scroll_x_px = ns;
        ui.ctx().input_mut(|i| {
            i.smooth_scroll_delta = Vec2::ZERO;
            i.raw_scroll_delta = Vec2::ZERO;
        });
    } else if (mods.command || mods.ctrl) && scroll_delta.y.abs() > 0.01 {
        let factor = (1.0 + scroll_delta.y * 0.004).clamp(0.5, 2.0);
        let (nz, ns) = zoom_around_x(
            state.zoom_px_per_sec,
            state.scroll_x_px,
            factor,
            cursor_local_x,
        );
        state.set_zoom(nz);
        state.scroll_x_px = ns;
        ui.ctx().input_mut(|i| {
            i.smooth_scroll_delta.y = 0.0;
            i.raw_scroll_delta.y = 0.0;
        });
    } else if mods.shift && scroll_delta.y.abs() > 0.01 {
        state.scroll_x_px = (state.scroll_x_px - scroll_delta.y).max(0.0);
        ui.ctx().input_mut(|i| {
            i.smooth_scroll_delta.y = 0.0;
            i.raw_scroll_delta.y = 0.0;
        });
    } else if scroll_delta.x.abs() > 0.01 {
        state.scroll_x_px = (state.scroll_x_px - scroll_delta.x).max(0.0);
        ui.ctx().input_mut(|i| {
            i.smooth_scroll_delta.x = 0.0;
            i.raw_scroll_delta.x = 0.0;
        });
    }
}

fn render_horizontal_scrollbar(
    ui: &mut egui::Ui,
    lane_left_x: f32,
    viewport_w: f32,
    duration_us: Micros,
    state: &mut EditorState,
) {
    let bar_h = 10.0;
    let total_w = ui.available_width();
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, bar_h), Sense::hover());
    let track_rect = Rect::from_min_max(
        pos2(lane_left_x, row_rect.min.y + 1.0),
        pos2((lane_left_x + viewport_w).min(row_rect.max.x), row_rect.max.y - 1.0),
    );
    if track_rect.width() <= 20.0 {
        return;
    }

    let content_end_px = ((duration_us.max(10 * MICROS_PER_SEC) as f64 / MICROS_PER_SEC as f64)
        as f32
        * state.zoom_px_per_sec)
        + viewport_w * 0.5;
    let total_content_w = content_end_px.max(viewport_w).max(state.scroll_x_px + viewport_w);
    let max_scroll = (total_content_w - viewport_w).max(0.0);
    state.scroll_x_px = state.scroll_x_px.clamp(0.0, max_scroll);

    let thumb_frac = (viewport_w / total_content_w).clamp(0.08, 1.0);
    let thumb_w = (track_rect.width() * thumb_frac).max(24.0);
    let travel = (track_rect.width() - thumb_w).max(0.0);
    let thumb_offset = if max_scroll > 0.0 {
        (state.scroll_x_px / max_scroll) * travel
    } else {
        0.0
    };
    let thumb_rect = Rect::from_min_size(
        pos2(track_rect.min.x + thumb_offset, track_rect.min.y),
        vec2(thumb_w, track_rect.height()),
    );

    let resp = ui.interact(
        track_rect,
        ui.make_persistent_id("timeline_hscroll"),
        Sense::click_and_drag(),
    );
    if resp.dragged() && travel > 0.0 {
        let dx = resp.drag_delta().x;
        let next_scroll = state.scroll_x_px + (dx / travel) * max_scroll;
        state.scroll_x_px = next_scroll.clamp(0.0, max_scroll);
    } else if resp.clicked()
        && travel > 0.0
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let target = ((pos.x - track_rect.min.x - thumb_w * 0.5) / travel).clamp(0.0, 1.0);
        state.scroll_x_px = target * max_scroll;
    }

    let painter = ui.painter();
    if let Some(ref status) = state.status_message {
        let status_rect = Rect::from_min_max(
            row_rect.min,
            pos2((lane_left_x - 6.0).max(row_rect.min.x), row_rect.max.y),
        );
        if status_rect.width() > 20.0 {
            let status_painter = painter.with_clip_rect(status_rect);
            status_painter.text(
                pos2(status_rect.min.x + 4.0, status_rect.center().y),
                Align2::LEFT_CENTER,
                status,
                FontId::proportional(9.5),
                theme::TEXT_MUTED,
            );
        }
    }
    painter.rect_filled(track_rect, CornerRadius::same(3), theme::BG_APP);
    let thumb_color = if resp.dragged() || resp.hovered() {
        theme::TEXT_MUTED
    } else {
        theme::BG_ELEVATED
    };
    painter.rect_filled(thumb_rect, CornerRadius::same(3), thumb_color);
}

fn paint_magic_ghost_clip(
    painter: &egui::Painter,
    lanes_rect: Rect,
    clip_rect: Rect,
    label: &str,
) {
    let vis = clip_rect.intersect(lanes_rect);
    if vis.width() <= 0.5 || vis.height() <= 0.5 {
        return;
    }
    let clip_painter = painter.with_clip_rect(vis);
    clip_painter.rect_filled(
        clip_rect,
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, 18),
    );
    paint_dashed_rect(
        &clip_painter,
        clip_rect,
        Stroke::new(1.2, Color32::from_rgba_unmultiplied(0xC4, 0xA2, 0xFF, 115)),
        6.0,
        4.0,
    );
    if clip_rect.width() > 32.0 {
        clip_painter.text(
            pos2(clip_rect.min.x + 6.0, clip_rect.min.y + 8.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(10.0),
            Color32::from_rgba_unmultiplied(237, 237, 234, 72),
        );
    }
}

fn paint_thinking_placeholders(
    painter: &egui::Painter,
    lanes_rect: Rect,
    area_top_y: f32,
    rows: &[LaneRowMeta],
    time_sec: f32,
) {
    let v1 = rows
        .iter()
        .find(|r| r.track.kind == TrackKind::Video && r.track_index == 0);
    let a1 = rows
        .iter()
        .find(|r| r.track.kind == TrackKind::Audio && r.track_index == 0);

    let usable_w = (lanes_rect.width() - 24.0).max(160.0);
    let base_x = lanes_rect.min.x + 10.0;

    if let Some(row) = v1 {
        let blocks = [0.16_f32, 0.20, 0.14, 0.22, 0.18];
        let mut cursor_x = base_x;
        for (i, frac) in blocks.iter().enumerate() {
            let w = (usable_w * frac - 6.0).max(36.0);
            let r = Rect::from_min_max(
                pos2(cursor_x, area_top_y + row.y_min + 4.0),
                pos2((cursor_x + w).min(lanes_rect.max.x - 10.0), area_top_y + row.y_max - 4.0),
            );
            if r.width() > 16.0 {
                let wave = 0.5 + 0.5 * (time_sec * 3.2 - (i as f32) * 0.65).sin();
                let fill_a = (10.0 + wave * 18.0).round() as u8;
                let stroke_a = (55.0 + wave * 75.0).round() as u8;
                painter.rect_filled(
                    r,
                    CornerRadius::same(4),
                    Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, fill_a),
                );
                paint_dashed_rect(
                    painter,
                    r,
                    Stroke::new(1.1, Color32::from_rgba_unmultiplied(0xC4, 0xA2, 0xFF, stroke_a)),
                    6.0,
                    4.0,
                );
            }
            cursor_x += w + 6.0;
        }
    }

    if let Some(row) = a1 {
        let w = (usable_w * 0.88).max(80.0);
        let r = Rect::from_min_max(
            pos2(base_x, area_top_y + row.y_min + 4.0),
            pos2((base_x + w).min(lanes_rect.max.x - 10.0), area_top_y + row.y_max - 4.0),
        );
        if r.width() > 24.0 {
            let wave = 0.5 + 0.5 * (time_sec * 2.6 - 1.2).sin();
            let fill_a = (8.0 + wave * 14.0).round() as u8;
            let stroke_a = (45.0 + wave * 65.0).round() as u8;
            painter.rect_filled(
                r,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, fill_a),
            );
            paint_dashed_rect(
                painter,
                r,
                Stroke::new(1.1, Color32::from_rgba_unmultiplied(0x6C, 0xC0, 0x8B, stroke_a)),
                6.0,
                4.0,
            );
        }
    }
}

fn marker_tint_color(tint: MarkerTint) -> Color32 {
    let hex = tint.hex();
    Color32::from_rgb(
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
    )
}
