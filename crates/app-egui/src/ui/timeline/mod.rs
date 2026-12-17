#![allow(unused_imports)]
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
    MIN_ZOOM_PX_PER_SEC, RecordingTimelineOverlay, VoiceoverBarPhase,
};
use crate::theme;
use crate::ui::UiActions;
use crate::ui::inspector::{CoalescedEvent, apply_coalesced_edit_for};
use crate::ui::magic_show::{MagicShowVisualMask, UiLayoutAnchors, paint_dashed_rect};

pub const HEADER_WIDTH: f32 = 132.0;
pub const TOOLBAR_HEIGHT: f32 = 32.0;
pub const RULER_HEIGHT: f32 = 24.0;
pub const TEXT_TRACK_HEIGHT: f32 = 36.0;
pub const VIDEO_TRACK_HEIGHT: f32 = 54.0;
pub const AUDIO_TRACK_HEIGHT: f32 = 46.0;
pub const TRACK_GAP: f32 = 2.0;
pub const DIVIDER_HEIGHT: f32 = 4.0;
pub const SNAP_THRESHOLD_PX: f32 = 8.0;
pub const TRIM_EDGE_PX: f32 = 6.0;
pub const TIMELINE_DRAG_OWNER: &str = "timeline_drag";
pub const MAX_FILMSTRIP_TEXTURES: usize = 256;
pub const MAX_STILL_TEXTURES: usize = 64;
pub(super) const FILMSTRIP_BUCKETS: usize = 16;
pub(super) const WAVEFORM_STROKE_COLOR: Color32 = Color32::from_rgb(0x88, 0xD8, 0xA5);
pub(super) const SNAP_GUIDE_COLOR: Color32 = Color32::from_rgba_premultiplied(217, 217, 217, 217);
pub(super) const LINKED_BORDER_COLOR: Color32 = Color32::from_rgb(0xA8, 0xC5, 0xE6);
pub(super) const RULER_LABEL_COLOR: Color32 = Color32::from_rgb(0x6D, 0x6D, 0x74);
pub(super) const RULER_MAJOR_TICK_COLOR: Color32 = Color32::from_rgb(0x4E, 0x4E, 0x56);
pub(super) const RULER_MINOR_TICK_COLOR: Color32 = Color32::from_rgb(0x28, 0x28, 0x2F);
pub(super) const FILMSTRIP_SEPARATOR_COLOR: Color32 = Color32::from_rgba_premultiplied(8, 8, 11, 210);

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
    /// Dragging the right-edge handle of an incoming clip transition to adjust its duration.
    ResizeTransition {
        clip_id: ClipId,
        origin_pointer_x: f32,
        origin_dur_us: Micros,
    },
    /// Dragging a gold keyframe diamond horizontally along a clip to retime all channels at that timestamp.
    MoveKeyframe {
        clip_id: ClipId,
        origin_kf_us: Micros,
        origin_pointer_x: f32,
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


mod lanes;
mod math;
mod render_clip;
mod toolbar_and_ruler;

use lanes::*;
pub use math::*;
use render_clip::*;
use toolbar_and_ruler::*;

#[derive(Clone)]
pub(super) struct LaneRowMeta {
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
    let voiceover_locked = !matches!(state.voiceover.phase, VoiceoverBarPhase::Idle);
    if voiceover_locked {
        if interaction.active_drag.is_some() {
            interaction.cancel_drag(state);
        }
        state.is_scrubbing = false;
        state.clear_track_rename_state();
    }

    // 1. Compact Toolbar (32px)
    render_toolbar(ui, state, lane_viewport_w, actions);

    ui.separator();

    // Snapshot key project metadata needed for ruler & lane layout
    let (fps, duration_us, in_point_us, out_point_us, markers, text_tracks, video_tracks, audio_tracks) = {
        let p = magic_preview
            .map(|(proj, _)| proj)
            .unwrap_or_else(|| state.active_project());
        (
            p.fps,
            p.duration_us(),
            p.in_point_us,
            p.out_point_us,
            p.markers.clone(),
            p.text_tracks.clone(),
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

    paint_ruler_corner(
        ui,
        header_corner_rect,
        text_tracks.len(),
        video_tracks.len(),
        audio_tracks.len(),
    );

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
    if !voiceover_locked && let Some(mid) = remove_marker_id {
        if state.editing_marker_id.as_ref() == Some(&mid) {
            state.editing_marker_id = None;
            state.editing_marker_name.clear();
        }
        if state.review_editing_pin_id.as_ref() == Some(&mid) {
            state.review_editing_pin_id = None;
            state.review_editing_buf.clear();
        }
        state.commit_edit("Remove Marker", |p| {
            p.remove_marker(&mid);
        });
    }

    // Floating Marker Rename & Tint Editor (opened by double-clicking any marker flag)
    let marker_lang = state.lang;
    if !voiceover_locked && let Some(edit_mid) = state.editing_marker_id.clone() {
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
                            if state.review_editing_pin_id.as_ref() == Some(&mid_c) {
                                state.review_editing_pin_id = None;
                                state.review_editing_buf.clear();
                            }
                            state.commit_edit("Remove Marker", |p| {
                                p.remove_marker(&mid_c);
                            });
                            state.editing_marker_id = None;
                            state.editing_marker_name.clear();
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
    let mut deferred_rename_track: Option<(TrackId, Option<String>)> = None;
    let allow_track_rename = !voiceover_locked && magic_preview.is_none();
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
            let mut rows =
                Vec::with_capacity(text_tracks.len() + video_tracks.len() + audio_tracks.len());
            let mut total_h = 0.0_f32;
            let caption_row_y: Option<(f32, f32)> = if caption_track_opt.is_some() {
                let y_min = total_h;
                let y_max = y_min + 28.0;
                total_h = y_max + TRACK_GAP;
                Some((y_min, y_max))
            } else {
                None
            };
            // Dedicated Text/Subtitle tracks stacked top-to-bottom: Tn .. T1 (above all video tracks)
            let t_count = text_tracks.len();
            for rev_i in (0..t_count).rev() {
                let y_min = total_h;
                let y_max = y_min + TEXT_TRACK_HEIGHT;
                rows.push(LaneRowMeta {
                    track: text_tracks[rev_i].clone(),
                    track_index: rev_i,
                    label: format!("T{}", rev_i + 1),
                    y_min,
                    y_max,
                    can_remove: true,
                });
                total_h = y_max + TRACK_GAP;
            }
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
                    if voiceover_locked {
                        ui.disable();
                    }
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
                    if voiceover_locked {
                        Sense::hover()
                    } else {
                        Sense::click()
                    },
                );
                if !voiceover_locked
                    && cap_resp.clicked()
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
                    allow_track_rename,
                    &mut deferred_track_toggle,
                    &mut deferred_remove_track,
                    &mut deferred_rename_track,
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

            // Live growing crimson recording clip overlay during active voiceover capture
            if let Some(ref overlay) = state.voiceover.active_overlay {
                paint_recording_timeline_overlay(
                    ui,
                    area_rect.min.y,
                    lanes_rect,
                    &rows,
                    overlay,
                    state.scroll_x_px,
                    state.zoom_px_per_sec,
                );
            }
        });

    // Apply deferred track header actions
    if !voiceover_locked && let Some((tid, kind)) = deferred_track_toggle {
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
    if !voiceover_locked && let Some(tid) = deferred_remove_track {
        state.commit_edit("Remove Track", |p| {
            p.remove_track(&tid);
        });
    }
    if allow_track_rename && let Some((tid, new_name)) = deferred_rename_track {
        state.rename_track_atomic(&tid, new_name);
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

fn paint_recording_timeline_overlay(
    ui: &egui::Ui,
    area_top_y: f32,
    lanes_rect: Rect,
    rows: &[LaneRowMeta],
    overlay: &RecordingTimelineOverlay,
    scroll_x: f32,
    zoom: f32,
) {
    let target_row = overlay
        .target_track_id
        .as_ref()
        .and_then(|tid| rows.iter().find(|r| &r.track.id == tid))
        .or_else(|| rows.iter().rev().find(|r| r.track.kind == TrackKind::Audio));

    let Some(row) = target_row else {
        return;
    };

    let lane_left_x = lanes_rect.min.x;
    let x0 = us_to_x(overlay.start_us, lane_left_x, scroll_x, zoom);
    let end_us = overlay.start_us.saturating_add(overlay.duration_us.max(0));
    let x1 = us_to_x(end_us, lane_left_x, scroll_x, zoom).max(x0 + 6.0);
    if x1 < lanes_rect.min.x || x0 > lanes_rect.max.x {
        return;
    }

    let clip_rect = Rect::from_min_max(
        pos2(x0, area_top_y + row.y_min + 3.0),
        pos2(x1, area_top_y + row.y_max - 3.0),
    );
    let lanes_vis = lanes_rect.intersect(ui.clip_rect());
    let clip_vis = clip_rect.intersect(lanes_vis);
    if clip_vis.width() <= 0.5 || clip_vis.height() <= 0.5 {
        return;
    }

    let painter = ui.painter().with_clip_rect(lanes_vis);
    let rounding = CornerRadius::same(4);
    painter.rect_filled(
        clip_rect,
        rounding,
        Color32::from_rgba_unmultiplied(0x8C, 0x1D, 0x24, 228),
    );

    let clip_painter = painter.with_clip_rect(clip_vis);

    if !overlay.peaks.is_empty() && clip_rect.width() > 4.0 {
        let body_top = clip_rect.min.y + 15.0;
        let body_bot = clip_rect.max.y - 3.0;
        if body_bot > body_top + 2.0 {
            let mid_y = (body_top + body_bot) * 0.5;
            let half_h = ((body_bot - body_top) * 0.46).max(2.0);
            let total_w = clip_rect.width().max(1.0);
            let start_px = (clip_vis.min.x - clip_rect.min.x).max(0.0);
            let end_px = (clip_vis.max.x - clip_rect.min.x).min(total_w);
            let step = 3.0_f32;
            let mut px = (start_px / step).floor() * step;
            let wave_color = Color32::from_rgba_unmultiplied(0xFF, 0xB3, 0xB3, 215);
            while px <= end_px {
                let frac = (px / total_w).clamp(0.0, 0.9999);
                let idx = ((frac * overlay.peaks.len() as f32) as usize)
                    .min(overlay.peaks.len() - 1);
                let amp = overlay.peaks[idx].clamp(0.0, 1.0);
                let h = (amp * half_h).max(1.5);
                let x = clip_rect.min.x + px + 1.0;
                clip_painter.line_segment(
                    [pos2(x, mid_y - h), pos2(x, mid_y + h)],
                    Stroke::new(1.5, wave_color),
                );
                px += step;
            }
        }
    }

    let elapsed = crate::ui::voiceover_bar::format_recording_elapsed(overlay.duration_us);
    clip_painter.text(
        pos2(clip_vis.min.x + 6.0, clip_rect.min.y + 3.0),
        Align2::LEFT_TOP,
        format!("● REC {elapsed}"),
        FontId::monospace(10.5),
        Color32::from_rgb(0xFF, 0xF0, 0xF0),
    );

    painter.rect_stroke(
        clip_rect,
        rounding,
        Stroke::new(1.5, Color32::from_rgb(0xF0, 0x48, 0x48)),
        egui::StrokeKind::Inside,
    );
}

