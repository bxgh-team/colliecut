use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, Pos2, Rect, RichText, Sense,
    Stroke, Vec2, pos2, vec2,
};
use gpu_compositor::{GpuCompositor, wgpu};
use media_engine::{PreviewScale, RgbaFrame};
use project_model::time::{FrameRate, Micros};
use project_model::{AssetId, ClipKind, MediaAsset, MediaKind, Project};
use timeline_engine::{PlaybackTelemetry, ResolvedFrame, render_resolved_to_texture};
use tracing::error;

use crate::i18n::{Lang, TextKey, tr};
use crate::state::{AssetRuntimeCache, EditorState, LeftPanelTab, ScaleMode, VoiceoverBarPhase};
use crate::theme;
use crate::ui::UiActions;

const MAX_CARD_THUMB_WIDTH: u32 = 320;
const TRANSPORT_HEIGHT: f32 = 46.0;

struct PreviewTexture {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    id: egui::TextureId,
    width: u32,
    height: u32,
}

/// Owns the shared `wgpu` `GpuCompositor`, `PreviewTexture` registered in `egui-wgpu`,
/// and lazy Media Bin thumbnail textures.
pub struct MonitorRenderer {
    render_state: egui_wgpu::RenderState,
    compositor: GpuCompositor,
    preview_target: Option<PreviewTexture>,
    asset_thumbnails: HashMap<AssetId, egui::TextureHandle>,
    scrub_preview_tex: Option<(AssetId, Micros, egui::TextureHandle)>,
    last_rendered_frame: Option<Arc<ResolvedFrame>>,
    rendered_empty: bool,
    last_render_size: (u32, u32),
    last_effective_scale: PreviewScale,
    fps_ema: f64,
    last_frame_instant: Option<Instant>,
    last_presented_pts: Option<Micros>,
}

impl MonitorRenderer {
    pub fn new(render_state: egui_wgpu::RenderState) -> anyhow::Result<Self> {
        let compositor = GpuCompositor::new_with_device(
            Arc::new(render_state.device.clone()),
            Arc::new(render_state.queue.clone()),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        )?;
        Ok(Self {
            render_state,
            compositor,
            preview_target: None,
            asset_thumbnails: HashMap::new(),
            scrub_preview_tex: None,
            last_rendered_frame: None,
            rendered_empty: false,
            last_render_size: (0, 0),
            last_effective_scale: PreviewScale::Full,
            fps_ema: 0.0,
            last_frame_instant: None,
            last_presented_pts: None,
        })
    }

    pub fn preview_texture_id(&self) -> Option<egui::TextureId> {
        self.preview_target.as_ref().map(|t| t.id)
    }

    pub fn fps_ema(&self) -> f64 {
        self.fps_ema
    }

    pub fn last_render_size(&self) -> (u32, u32) {
        self.last_render_size
    }

    pub fn last_effective_scale(&self) -> PreviewScale {
        self.last_effective_scale
    }

    pub fn clear_thumbnails(&mut self) {
        self.asset_thumbnails.clear();
        self.scrub_preview_tex = None;
    }

    /// Prunes cached thumbnail textures whose asset is no longer present in `assets`
    /// (for example after Undo of an import or asset removal).
    pub fn retain_thumbnails(&mut self, assets: &[MediaAsset]) {
        let active: HashSet<&AssetId> = assets.iter().map(|a| &a.id).collect();
        self.asset_thumbnails.retain(|id, _| active.contains(id));
    }

    pub fn invalidate_preview(&mut self) {
        self.last_rendered_frame = None;
        self.rendered_empty = false;
    }

    /// Releases GPU-registered preview texture and cached thumbnail handles on app shutdown.
    pub fn destroy(&mut self) {
        // A final preview submission can still be running when the window closes.
        // Wait only at shutdown, never on the playback or project-switch path.
        if self.preview_target.is_some() {
            self.render_state.device.poll(wgpu::Maintain::Wait);
        }
        self.clear_thumbnails();
        if let Some(old) = self.preview_target.take() {
            self.render_state.renderer.write().free_texture(&old.id);
        }
        self.last_rendered_frame = None;
        self.rendered_empty = false;
    }

    fn ensure_preview_texture(&mut self, width: u32, height: u32) {
        let needs_recreate = self
            .preview_target
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height);

        if !needs_recreate {
            return;
        }

        let texture = self
            .render_state
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("colliecut-preview-texture"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut renderer = self.render_state.renderer.write();
        let id = match self.preview_target.take() {
            Some(old) => {
                renderer.update_egui_texture_from_wgpu_texture(
                    &self.render_state.device,
                    &view,
                    wgpu::FilterMode::Linear,
                    old.id,
                );
                old.id
            }
            None => renderer.register_native_texture(
                &self.render_state.device,
                &view,
                wgpu::FilterMode::Linear,
            ),
        };
        self.preview_target = Some(PreviewTexture {
            _texture: texture,
            view,
            id,
            width,
            height,
        });
        self.last_rendered_frame = None;
        self.rendered_empty = false;
    }

    /// Uploads and composites `frame` into the `wgpu` preview texture only when the resolved frame
    /// or target dimensions actually changed, avoiding redundant GPU submits while paused.
    pub fn update_preview(
        &mut self,
        frame: Option<Arc<ResolvedFrame>>,
        width: u32,
        height: u32,
        scale: PreviewScale,
    ) {
        let max_dimension = self.render_state.device.limits().max_texture_dimension_2d;
        let (target_w, target_h) = clamp_preview_extent(max_dimension, width.max(2), height.max(2));
        self.last_effective_scale = scale;

        self.ensure_preview_texture(target_w, target_h);

        let same_size = self.last_render_size == (target_w, target_h);
        match frame {
            Some(resolved) => {
                if same_size
                    && self
                        .last_rendered_frame
                        .as_ref()
                        .is_some_and(|prev| Arc::ptr_eq(prev, &resolved))
                {
                    return;
                }
                if let Some(ref target) = self.preview_target
                    && let Err(err) = render_resolved_to_texture(
                        &mut self.compositor,
                        &target.view,
                        target_w,
                        target_h,
                        &resolved,
                    )
                {
                    error!(error = %err, "monitor preview render_resolved_to_texture failed");
                    return;
                }
                let pts = resolved.timeline_pts_us;
                self.last_rendered_frame = Some(resolved);
                self.rendered_empty = false;
                self.last_render_size = (target_w, target_h);

                let now = Instant::now();
                if self.last_presented_pts != Some(pts) {
                    if let Some(prev) = self.last_frame_instant {
                        let dt = now.duration_since(prev).as_secs_f64();
                        if dt > 0.0005 && dt < 1.0 {
                            let inst_fps = 1.0 / dt;
                            self.fps_ema = if self.fps_ema <= 0.0 {
                                inst_fps
                            } else {
                                0.85 * self.fps_ema + 0.15 * inst_fps
                            };
                        }
                    }
                    self.last_frame_instant = Some(now);
                    self.last_presented_pts = Some(pts);
                }
            }
            None => {
                if same_size && self.rendered_empty {
                    return;
                }
                let empty = ResolvedFrame {
                    timeline_pts_us: 0,
                    layers: Vec::new(),
                    primary_backend: None,
                };
                if let Some(ref target) = self.preview_target
                    && let Err(err) = render_resolved_to_texture(
                        &mut self.compositor,
                        &target.view,
                        target_w,
                        target_h,
                        &empty,
                    )
                {
                    error!(error = %err, "monitor empty canvas render failed");
                    return;
                }
                self.last_rendered_frame = None;
                self.rendered_empty = true;
                self.last_render_size = (target_w, target_h);
            }
        }
    }

    /// Lazily uploads a Media Bin card thumbnail texture from `AssetRuntimeCache` and returns its
    /// `egui::TextureId`.
    pub fn asset_thumbnail(
        &mut self,
        ctx: &egui::Context,
        asset: &MediaAsset,
        cache: &AssetRuntimeCache,
    ) -> Option<egui::TextureId> {
        if let Some(handle) = self.asset_thumbnails.get(&asset.id) {
            return Some(handle.id());
        }

        let image = match asset.kind {
            MediaKind::Video => {
                let thumb = cache.scrub_caches.get(&asset.id)?.nearest(0)?;
                if thumb.width == 0
                    || thumb.height == 0
                    || thumb.rgba.len() != (thumb.width as usize) * (thumb.height as usize) * 4
                {
                    return None;
                }
                egui::ColorImage::from_rgba_unmultiplied(
                    [thumb.width as usize, thumb.height as usize],
                    &thumb.rgba,
                )
            }
            MediaKind::Image => {
                let frame = cache.still_thumbs.get(&asset.id)?;
                rgba_frame_to_thumb_image(frame, MAX_CARD_THUMB_WIDTH)?
            }
            MediaKind::Audio => return None,
        };

        let handle = ctx.load_texture(
            format!("media-thumb-{}", asset.id),
            image,
            egui::TextureOptions::LINEAR,
        );
        let id = handle.id();
        self.asset_thumbnails.insert(asset.id.clone(), handle);
        Some(id)
    }

    /// Returns a live hover-scrub preview texture (`SourcePreview`) for `asset` at `target_us`
    /// using the 16-frame background-decoded `ScrubCache`, reusing a single GPU texture handle.
    pub fn asset_scrub_thumbnail(
        &mut self,
        ctx: &egui::Context,
        asset: &MediaAsset,
        cache: &AssetRuntimeCache,
        target_us: Micros,
    ) -> Option<egui::TextureId> {
        if asset.kind != MediaKind::Video {
            return self.asset_thumbnail(ctx, asset, cache);
        }
        let thumb = cache.scrub_caches.get(&asset.id)?.nearest(target_us)?;
        if thumb.width == 0
            || thumb.height == 0
            || thumb.rgba.len() != (thumb.width as usize) * (thumb.height as usize) * 4
        {
            return self.asset_thumbnail(ctx, asset, cache);
        }
        let snapped_pts = thumb.pts_us;
        if let Some((ref cur_id, cur_pts, ref handle)) = self.scrub_preview_tex
            && cur_id == &asset.id
            && cur_pts == snapped_pts
        {
            return Some(handle.id());
        }
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [thumb.width as usize, thumb.height as usize],
            &thumb.rgba,
        );
        if let Some((ref mut cur_id, ref mut cur_pts, ref mut handle)) = self.scrub_preview_tex {
            handle.set(image, egui::TextureOptions::LINEAR);
            *cur_id = asset.id.clone();
            *cur_pts = snapped_pts;
            return Some(handle.id());
        }
        let handle = ctx.load_texture(
            "media-source-scrub-preview",
            image,
            egui::TextureOptions::LINEAR,
        );
        let id = handle.id();
        self.scrub_preview_tex = Some((asset.id.clone(), snapped_pts, handle));
        Some(id)
    }
}

fn rgba_frame_to_thumb_image(frame: &RgbaFrame, max_width: u32) -> Option<egui::ColorImage> {
    if frame.width == 0
        || frame.height == 0
        || frame.rgba.len() != (frame.width as usize) * (frame.height as usize) * 4
    {
        return None;
    }
    if frame.width <= max_width {
        return Some(egui::ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            &frame.rgba,
        ));
    }

    let dst_w = max_width.max(1) as usize;
    let dst_h = ((frame.height as u64 * dst_w as u64 + frame.width as u64 / 2)
        / frame.width as u64)
        .max(1) as usize;
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let mut downscaled = vec![0u8; dst_w * dst_h * 4];
    for dy in 0..dst_h {
        let sy = ((dy * src_h) / dst_h).min(src_h - 1);
        for dx in 0..dst_w {
            let sx = ((dx * src_w) / dst_w).min(src_w - 1);
            let src_i = (sy * src_w + sx) * 4;
            let dst_i = (dy * dst_w + dx) * 4;
            downscaled[dst_i..dst_i + 4].copy_from_slice(&frame.rgba[src_i..src_i + 4]);
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [dst_w, dst_h],
        &downscaled,
    ))
}

/// Clamps a preview texture to the device's 2D limit so `create_texture` cannot panic.
fn clamp_preview_extent(max_dimension: u32, width: u32, height: u32) -> (u32, u32) {
    let max_dimension = max_dimension.max(2);
    (width.clamp(2, max_dimension), height.clamp(2, max_dimension))
}

/// Computes target preview render dimensions from project canvas size and [`PreviewScale`].
/// Caps long edge to 1920px in `Half` mode while preserving aspect ratio (supports 16:9, 9:16, 1:1, 4:5).
pub fn compute_preview_render_size(
    project_w: u32,
    project_h: u32,
    scale: PreviewScale,
) -> (u32, u32) {
    let (w, h) = scale.target_size(project_w.max(2), project_h.max(2));
    (w.max(2), h.max(2))
}

/// Fits a `(canvas_w, canvas_h)` viewport centered inside `available`, preserving exact aspect ratio.
pub fn fit_aspect_rect(available: Rect, canvas_w: u32, canvas_h: u32) -> Rect {
    let avail_w = available.width().max(1.0);
    let avail_h = available.height().max(1.0);
    let aspect = (canvas_w.max(1) as f32) / (canvas_h.max(1) as f32);

    let (w, h) = if avail_w / avail_h > aspect {
        (avail_h * aspect, avail_h)
    } else {
        (avail_w, avail_w / aspect)
    };
    Rect::from_center_size(available.center(), Vec2::new(w, h))
}

/// Returns the previous edit point (clip edge, marker, or `0`) strictly before `playhead_us`.
pub fn prev_edit_point(project: &Project, playhead_us: Micros) -> Micros {
    let tol = (project.fps.frame_duration_us() / 4).max(1);
    let threshold = playhead_us.saturating_sub(tol);
    project
        .edit_points()
        .into_iter()
        .rev()
        .find(|&pt| pt < threshold)
        .unwrap_or(0)
}

/// Returns the next edit point (clip edge or marker) strictly after `playhead_us`.
pub fn next_edit_point(project: &Project, playhead_us: Micros) -> Micros {
    let tol = (project.fps.frame_duration_us() / 4).max(1);
    let threshold = playhead_us.saturating_add(tol);
    let duration = project.duration_us().max(0);
    project
        .edit_points()
        .into_iter()
        .find(|&pt| pt > threshold)
        .unwrap_or(duration)
}

/// Steps `playhead_us` by `delta_frames` frames, snapped to project frame boundaries and clamped
/// to `[0, duration_us]`.
pub fn step_playhead_frames(
    playhead_us: Micros,
    delta_frames: i64,
    fps: FrameRate,
    duration_us: Micros,
) -> Micros {
    let frame_dur = fps.frame_duration_us().max(1);
    let raw = playhead_us.saturating_add(frame_dur.saturating_mul(delta_frames));
    let snapped = project_model::time::snap_to_frame(raw.max(0), fps);
    snapped.clamp(0, duration_us.max(0))
}

/// Returns `true` when the project has no media assets and zero clips on any track,
/// indicating that the Editroom-style first-launch empty canvas drop hero should be shown.
pub fn should_show_empty_canvas_hero(project: &Project) -> bool {
    project.assets.is_empty() && project.clips.is_empty()
}

/// Renders the center video monitor viewport + Editroom-style bottom transport bar.
pub fn show(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    renderer: &MonitorRenderer,
    telemetry: PlaybackTelemetry,
    actions: &mut UiActions,
) {
    let lang = state.lang;
    let project = state.active_project();
    let canvas_w = project.width.max(2);
    let canvas_h = project.height.max(2);
    let fps = project.fps;
    let duration_us = project.duration_us();
    let is_empty = project.clips.is_empty();
    let show_hero = should_show_empty_canvas_hero(project);
    let has_in = project.in_point_us.is_some();
    let has_out = project.out_point_us.is_some();

    let total_rect = ui.available_rect_before_wrap();
    let expanded = state.preview_expanded;
    let seek_height = if expanded { 16.0 } else { 0.0 };
    let viewport_h = (total_rect.height() - TRANSPORT_HEIGHT - seek_height).max(1.0);

    // Top area: Matte dark viewport canvas
    let (viewport_rect, _) =
        ui.allocate_exact_size(Vec2::new(total_rect.width(), viewport_h), Sense::hover());
    {
        let painter = ui.painter();
        painter.rect_filled(viewport_rect, CornerRadius::ZERO, theme::BG_APP);
        theme::paint_top_specular_hairline(painter, viewport_rect);
    }

    let padded = viewport_rect.shrink(if expanded { 0.0 } else { 12.0 });
    if padded.width() > 8.0 && padded.height() > 8.0 {
        let fitted = fit_aspect_rect(padded, canvas_w, canvas_h);
        {
            let painter = ui.painter();
            painter.rect_filled(fitted, CornerRadius::ZERO, Color32::BLACK);

            if !show_hero && let Some(tex_id) = renderer.preview_texture_id() {
                painter.image(
                    tex_id,
                    fitted,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }

        if show_hero {
            paint_empty_canvas_hero(ui, fitted, lang, &state.recent_projects, actions);
        } else if is_empty && !state.magic_show_active {
            ui.painter().text(
                fitted.center(),
                Align2::CENTER_CENTER,
                tr(lang, TextKey::EmptyPreviewHint),
                FontId::proportional(13.0),
                theme::TEXT_MUTED,
            );
        } else if !expanded
            && !state.magic_show_active
            && matches!(state.voiceover.phase, VoiceoverBarPhase::Idle)
        {
            paint_and_interact_canvas_gizmo(ui, fitted, state);
        }

        let painter = ui.painter();
        painter.rect_stroke(
            fitted,
            CornerRadius::ZERO,
            Stroke::new(1.0, theme::BORDER),
            egui::StrokeKind::Outside,
        );
        theme::paint_top_specular_hairline(painter, fitted);

        if let VoiceoverBarPhase::Countdown { remaining_secs } = state.voiceover.phase {
            paint_voiceover_countdown_badge(painter, fitted, remaining_secs);
        }
    }

    // Optional top-left telemetry HUD
    if !expanded && state.show_telemetry_hud {
        paint_telemetry_hud(ui, viewport_rect, renderer, telemetry, lang);
    }

    // Live stereo dB VU meter along the right edge of the monitor when timeline has clips
    if !expanded && !is_empty && viewport_rect.width() > 200.0 && viewport_rect.height() > 100.0 {
        paint_stereo_vu_meter(ui, viewport_rect, telemetry.stereo_levels);
    }

    if expanded && duration_us > 0 && viewport_rect.width() > 32.0 {
        let track = Rect::from_min_size(
            viewport_rect.left_bottom() + vec2(12.0, 0.0),
            vec2(viewport_rect.width() - 24.0, seek_height),
        );
        let seek = ui
            .interact(track, ui.id().with("preview_seek"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        if (seek.clicked() || seek.dragged())
            && let Some(pos) = seek.interact_pointer_pos()
        {
            let fraction = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
            actions.seek_to_us = Some((fraction as f64 * duration_us as f64).round() as Micros);
        }
        let t = actions
            .seek_to_us
            .unwrap_or(state.playhead_us)
            .clamp(0, duration_us);
        let knob = track.left_center() + vec2(track.width() * (t as f32 / duration_us as f32), 0.0);
        let painter = ui.painter();
        painter.line_segment(
            [track.left_center(), track.right_center()],
            Stroke::new(3.0, theme::BORDER),
        );
        painter.line_segment([track.left_center(), knob], Stroke::new(3.0, theme::ACCENT));
        painter.circle_filled(
            knob,
            if seek.hovered() || seek.dragged() {
                6.0
            } else {
                4.0
            },
            theme::ACCENT,
        );
    }

    // Bottom area: Editroom-style transport strip
    let transport_rect = Rect::from_min_size(
        pos2(viewport_rect.min.x, viewport_rect.max.y + seek_height),
        Vec2::new(viewport_rect.width(), TRANSPORT_HEIGHT),
    );
    {
        let painter = ui.painter();
        painter.rect_filled(transport_rect, CornerRadius::ZERO, theme::BG_PANEL);
        painter.line_segment(
            [transport_rect.left_top(), transport_rect.right_top()],
            Stroke::new(1.0, theme::BORDER),
        );
        theme::paint_top_specular_hairline(painter, transport_rect);
    }

    let inner = transport_rect.shrink2(Vec2::new(12.0, 0.0));
    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    render_transport_bar(
        &mut child_ui,
        state,
        fps,
        duration_us,
        has_in,
        has_out,
        actions,
    );

    if state.quick_ai_note_open {
        render_quick_ai_note_popover(ui.ctx(), transport_rect, state, fps);
    }
}

/// Lightweight floating AI-annotation composer anchored directly above the monitor transport bar
/// so users can leave frame-accurate instructions for AI while watching without switching left tabs.
fn render_quick_ai_note_popover(
    ctx: &egui::Context,
    transport_rect: Rect,
    state: &mut EditorState,
    fps: FrameRate,
) {
    let lang = state.lang;
    let zh = lang == Lang::ZhCn;
    let cur_tc = EditorState::format_timecode(state.playhead_us, fps);
    let cur_frame = EditorState::frame_index_at(state.playhead_us, fps);
    let open_pins = state.open_review_pin_count();
    let total_pins = state.active_project().markers.len();

    let pop_w = (transport_rect.width() - 32.0).clamp(320.0, 560.0);
    let pop_h = 84.0;
    let pos = pos2(
        (transport_rect.center().x - pop_w * 0.5).max(transport_rect.left() + 8.0),
        (transport_rect.top() - pop_h - 10.0).max(48.0),
    );
    let amber = Color32::from_rgb(0xFF, 0xD2, 0x40);

    egui::Area::new(egui::Id::new("quick_ai_note_popover"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0x18, 0x1A, 0x20, 245))
                .stroke(Stroke::new(1.5, amber))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(pop_w - 24.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if zh { "📌 给 AI 留修改提醒" } else { "📌 Note for AI" })
                                .size(12.0)
                                .strong()
                                .color(amber),
                        );
                        ui.label(
                            RichText::new(format!("{cur_tc}  #{cur_frame}"))
                                .monospace()
                                .size(11.0)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("×").size(12.5).color(theme::TEXT_MUTED),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                state.quick_ai_note_open = false;
                            }
                            let list_lbl = if zh {
                                format!("全部({total_pins})")
                            } else {
                                format!("All({total_pins})")
                            };
                            if ui
                                .small_button(list_lbl)
                                .on_hover_text(tr(lang, TextKey::ReviewTabTooltip))
                                .clicked()
                            {
                                state.left_panel_tab = LeftPanelTab::Review;
                                state.quick_ai_note_open = false;
                            }
                            if open_pins > 0 {
                                let cp_lbl = if zh {
                                    format!("发给AI({open_pins})")
                                } else {
                                    format!("Copy({open_pins})")
                                };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(cp_lbl).size(10.5).strong().color(amber),
                                        )
                                        .fill(Color32::from_rgb(44, 38, 22))
                                        .stroke(Stroke::new(1.0, Color32::from_rgb(175, 138, 42)))
                                        .corner_radius(CornerRadius::same(5)),
                                    )
                                    .clicked()
                                {
                                    let proj_dir =
                                        state.project_dir().map(std::path::Path::to_path_buf);
                                    let md = EditorState::export_review_pins_markdown_with_snapshots(
                                        state.active_project(),
                                        proj_dir.as_deref(),
                                    );
                                    ctx.copy_text(md);
                                    state.set_status(if zh {
                                        format!("已复制 {total_pins} 条 AI 批注，可直接粘贴给 AI 返工")
                                    } else {
                                        format!("Copied {total_pins} AI notes to clipboard")
                                    });
                                }
                            }
                            for tint in [
                                project_model::MarkerTint::Green,
                                project_model::MarkerTint::Yellow,
                                project_model::MarkerTint::Red,
                            ] {
                                let rgb = tint.hex();
                                let col = Color32::from_rgb(
                                    ((rgb >> 16) & 0xFF) as u8,
                                    ((rgb >> 8) & 0xFF) as u8,
                                    (rgb & 0xFF) as u8,
                                );
                                let active = state.review_pin_tint == tint;
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("●").size(11.0).color(col))
                                            .fill(if active {
                                                theme::BG_ELEVATED
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .stroke(if active {
                                                Stroke::new(1.0, col)
                                            } else {
                                                Stroke::NONE
                                            })
                                            .corner_radius(CornerRadius::same(4)),
                                    )
                                    .clicked()
                                {
                                    state.review_pin_tint = tint;
                                }
                            }
                        });
                    });

                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        let hint = if zh {
                            "输入给 AI 的修改意见（如：这里切太慢 / 字幕遮脸），回车添加，Esc 关闭…"
                        } else {
                            "Leave an edit note for AI at this frame (Enter to add, Esc to close)…"
                        };
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut state.review_pin_draft)
                                .id_salt("quick_ai_note_input")
                                .hint_text(hint)
                                .desired_width((ui.available_width() - 62.0).max(160.0)),
                        );
                        if state.review_focus_input {
                            resp.request_focus();
                            state.review_focus_input = false;
                        }
                        let submitted = resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let esc_pressed = ui.input(|i| i.key_pressed(egui::Key::Escape));
                        let add_clicked = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(if zh { "添加" } else { "Add" })
                                        .size(11.5)
                                        .strong()
                                        .color(Color32::from_rgb(0x18, 0x16, 0x12)),
                                )
                                .fill(amber)
                                .corner_radius(CornerRadius::same(5))
                                .min_size(Vec2::new(52.0, 24.0)),
                            )
                            .clicked();
                        if submitted || add_clicked {
                            let draft = state.review_pin_draft.trim().to_string();
                            if !draft.is_empty() {
                                state.add_review_pin_at_playhead(&draft);
                                state.review_pin_draft.clear();
                                state.quick_ai_note_open = false;
                            }
                        } else if esc_pressed {
                            state.quick_ai_note_open = false;
                        }
                    });
                });
        });
}

fn paint_voiceover_countdown_badge(painter: &egui::Painter, fitted: Rect, remaining_secs: u8) {
    let radius = (fitted.width().min(fitted.height()) * 0.16).clamp(30.0, 64.0);
    let center = fitted.center();
    painter.circle_filled(
        center,
        radius,
        Color32::from_rgba_unmultiplied(0x11, 0x11, 0x13, 210),
    );
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(2.5, Color32::from_rgb(0xF2, 0xB3, 0x3D)),
    );
    let font_size = (radius * 1.15).clamp(32.0, 72.0);
    painter.text(
        center,
        Align2::CENTER_CENTER,
        remaining_secs.to_string(),
        FontId::proportional(font_size),
        Color32::WHITE,
    );
}

fn paint_telemetry_hud(
    ui: &egui::Ui,
    viewport_rect: Rect,
    renderer: &MonitorRenderer,
    telemetry: PlaybackTelemetry,
    lang: Lang,
) {
    let backend_str = telemetry
        .backend
        .map(|b| format!("{b:?}"))
        .unwrap_or_else(|| "Auto".to_string());
    let (rw, rh) = renderer.last_render_size();
    let scale_tag = match renderer.last_effective_scale() {
        PreviewScale::Half => tr(lang, TextKey::ScaleHalf),
        PreviewScale::Full => tr(lang, TextKey::ScaleFull),
    };
    let lines = [
        format!("{}: {backend_str}", tr(lang, TextKey::BackendLabel)),
        format!("{}: {rw}×{rh} ({scale_tag})", tr(lang, TextKey::ScaleModeLabel)),
        format!("FPS: {:.1}", renderer.fps_ema()),
        format!("{}: {}", tr(lang, TextKey::DroppedFrames), telemetry.dropped_frames),
        format!(
            "{}: {:.1} ms",
            tr(lang, TextKey::ScrubLatency),
            telemetry.last_scrub_ms
        ),
        format!(
            "{}: {:+.1} ms",
            tr(lang, TextKey::AvDrift),
            telemetry.av_drift_ms
        ),
    ];

    let hud_pos = viewport_rect.min + Vec2::new(12.0, 12.0);
    let hud_rect = Rect::from_min_size(hud_pos, Vec2::new(205.0, 108.0));
    let painter = ui.painter();
    painter.rect_filled(
        hud_rect,
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(17, 17, 19, 210),
    );
    painter.rect_stroke(
        hud_rect,
        CornerRadius::same(4),
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );

    for (idx, line) in lines.iter().enumerate() {
        painter.text(
            hud_pos + Vec2::new(8.0, 8.0 + (idx as f32) * 16.0),
            egui::Align2::LEFT_TOP,
            line,
            egui::FontId::monospace(11.0),
            theme::TEXT_PRIMARY,
        );
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct TransportBarMetrics {
    left_used: Rect,
    center_used: Rect,
    right_used: Rect,
    play_btn: Rect,
    vu_meter: Option<Rect>,
}

#[derive(Debug, Clone, Copy)]
struct TransportBarLayout {
    left_rect: Rect,
    center_rect: Rect,
    right_rect: Rect,
    show_vu: bool,
    show_duration: bool,
    show_copy_pins: bool,
    show_mark_buttons: bool,
}

fn measure_single_line_width(ui: &egui::Ui, text: &str, font: FontId) -> f32 {
    ui.fonts(|f| f.layout_no_wrap(text.to_string(), font, Color32::WHITE).size().x)
}

#[allow(clippy::too_many_arguments)]
fn compute_transport_bar_layout(
    total_rect: Rect,
    cur_tc_w: f32,
    dur_tc_w: f32,
    vu_slot_w: f32,
    center_w: f32,
    scale_w: f32,
    mark_buttons_w: f32,
    copy_pins_w: f32,
) -> TransportBarLayout {
    let total_w = total_rect.width().max(0.0);
    let zone_gap = 8.0_f32;

    let mut show_vu = true;
    let mut show_duration = true;
    let mut show_copy_pins = copy_pins_w > 0.0;
    let mut show_mark_buttons = true;

    let calc_widths = |show_dur: bool, show_v: bool, show_pins: bool, show_marks: bool| {
        let left_w = cur_tc_w
            + if show_dur { dur_tc_w } else { 0.0 }
            + if show_v { vu_slot_w } else { 0.0 };
        let right_w = scale_w
            + if show_marks { mark_buttons_w } else { 0.0 }
            + if show_pins { copy_pins_w } else { 0.0 };
        (left_w, right_w)
    };

    let fits = |show_dur: bool, show_v: bool, show_pins: bool, show_marks: bool| {
        let (lw, rw) = calc_widths(show_dur, show_v, show_pins, show_marks);
        lw + center_w + rw + zone_gap * 2.0 <= total_w
    };

    // Shed lower-priority / redundant items gracefully before letting zones crowd or clip.
    // Keep the VU meter before the duration suffix (also available in the tooltip).
    if !fits(show_duration, show_vu, show_copy_pins, show_mark_buttons) {
        show_duration = false;
    }
    if !fits(show_duration, show_vu, show_copy_pins, show_mark_buttons) {
        show_vu = false;
    }
    // 3. Review pin copy pill
    if show_copy_pins && !fits(show_duration, show_vu, show_copy_pins, show_mark_buttons) {
        show_copy_pins = false;
    }
    // 4. Compact In/Out/Marker buttons on very narrow monitor panes (< ~460px)
    if !fits(show_duration, show_vu, show_copy_pins, show_mark_buttons) {
        show_mark_buttons = false;
    }

    let (left_w, right_w) = calc_widths(show_duration, show_vu, show_copy_pins, show_mark_buttons);
    let min_center_x = total_rect.min.x + left_w + zone_gap;
    let max_center_x = total_rect.max.x - right_w - zone_gap - center_w;

    let (left_rect, center_rect, right_rect) = if min_center_x <= max_center_x {
        // Keep transport buttons dead-center whenever room allows, otherwise slide cleanly into
        // available space between Left and Right without overlapping either side.
        let ideal_center_x = total_rect.center().x - center_w * 0.5;
        let center_min_x = ideal_center_x.clamp(min_center_x, max_center_x);
        let center_max_x = center_min_x + center_w;
        (
            Rect::from_min_max(
                pos2(total_rect.min.x, total_rect.min.y),
                pos2((center_min_x - zone_gap).max(total_rect.min.x), total_rect.max.y),
            ),
            Rect::from_min_max(
                pos2(center_min_x, total_rect.min.y),
                pos2(center_max_x, total_rect.max.y),
            ),
            Rect::from_min_max(
                pos2((center_max_x + zone_gap).min(total_rect.max.x), total_rect.min.y),
                pos2(total_rect.max.x, total_rect.max.y),
            ),
        )
    } else {
        // Extreme narrow fallback: partition total_rect into strictly disjoint slices.
        let rem = (total_w - center_w).max(0.0);
        let left_slice = (rem * 0.5).min(left_w);
        let gap = if rem > 8.0 { 4.0 } else { 0.0 };
        let center_min_x = (total_rect.min.x + left_slice + gap).min(total_rect.max.x);
        let center_max_x = (center_min_x + center_w).min(total_rect.max.x);
        (
            Rect::from_min_max(
                pos2(total_rect.min.x, total_rect.min.y),
                pos2((center_min_x - gap).max(total_rect.min.x), total_rect.max.y),
            ),
            Rect::from_min_max(
                pos2(center_min_x, total_rect.min.y),
                pos2(center_max_x, total_rect.max.y),
            ),
            Rect::from_min_max(
                pos2((center_max_x + gap).min(total_rect.max.x), total_rect.min.y),
                pos2(total_rect.max.x, total_rect.max.y),
            ),
        )
    };

    TransportBarLayout {
        left_rect,
        center_rect,
        right_rect,
        show_vu,
        show_duration,
        show_copy_pins,
        show_mark_buttons,
    }
}

fn render_transport_bar(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    fps: FrameRate,
    duration_us: Micros,
    has_in: bool,
    has_out: bool,
    actions: &mut UiActions,
) -> TransportBarMetrics {
    let lang = state.lang;
    let total_rect = ui.max_rect();

    let cur_tc = EditorState::format_timecode(state.playhead_us, fps);
    let dur_tc = EditorState::format_timecode(duration_us, fps);
    let dur_suffix = format!(" / {dur_tc}");
    let scale_label = scale_mode_label(lang, state.scale_mode);
    let pin_count = state.active_project().markers.len();
    let copy_lbl = if pin_count > 0 {
        Some(if lang == Lang::ZhCn {
            format!("发给AI({pin_count})")
        } else {
            format!("Copy AI({pin_count})")
        })
    } else {
        None
    };

    // Measure actual glyph widths so the 3 zones stay strictly non-overlapping in any language.
    let cur_tc_w = measure_single_line_width(ui, &cur_tc, FontId::monospace(12.5)) + 2.0;
    let dur_tc_w = measure_single_line_width(ui, &dur_suffix, FontId::monospace(12.0)) + 4.0;
    let vu_slot_w = 66.0 + 8.0; // 66px meter + 8px gap after timecode
    let center_w = 28.0 * 4.0 + 30.0 + 6.0 * 4.0; // 4 icon buttons + 30px play button + 4 gaps = 166px
    let scale_w = (measure_single_line_width(ui, scale_label, FontId::proportional(11.5)) + 34.0)
        .max(76.0);
    let expand_label = match (lang, state.preview_expanded) {
        (Lang::ZhCn, false) => "放大预览  F",
        (Lang::ZhCn, true) => "返回剪辑  Esc",
        (Lang::En, false) => "Expand  F",
        (Lang::En, true) => "Back  Esc",
    };
    let compact = total_rect.width() < 800.0 && (pin_count > 0 || total_rect.width() < 480.0);
    let expand_w = if compact { 28.0 } else { 96.0 };
    let show_scale = total_rect.width() >= 400.0;
    let mark_buttons_w = 24.0 * 5.0 + 4.0 * 5.0; // [, ], ×, M, Pin + 5 item spacings = 140px
    let copy_pins_w = copy_lbl.as_ref().map_or(0.0, |lbl| {
        let text_w = measure_single_line_width(ui, lbl, FontId::proportional(10.5));
        (text_w + ui.spacing().button_padding.x * 2.0 + 4.0).max(66.0) + 4.0
    });

    let layout = compute_transport_bar_layout(
        total_rect,
        cur_tc_w,
        dur_tc_w,
        vu_slot_w,
        center_w,
        expand_w + if show_scale { scale_w + 4.0 } else { 0.0 },
        mark_buttons_w,
        copy_pins_w,
    );

    // Left: Monospace SMPTE timecode (+ balanced Live Audio VU Level Meter when room permits)
    let mut vu_meter = None;
    let mut left_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(layout.left_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    left_ui.set_clip_rect(left_ui.clip_rect().intersect(layout.left_rect));
    left_ui.spacing_mut().item_spacing.x = 2.0;
    let cur_tc_resp = left_ui.label(
        RichText::new(&cur_tc)
            .monospace()
            .size(12.5)
            .color(theme::TEXT_PRIMARY),
    );
    if !layout.show_duration {
        cur_tc_resp.on_hover_text(format!("{cur_tc}{dur_suffix}"));
    } else {
        left_ui.label(
            RichText::new(&dur_suffix)
                .monospace()
                .size(12.0)
                .color(theme::TEXT_MUTED),
        );
    }
    if layout.show_vu {
        left_ui.add_space(6.0);
        vu_meter = Some(paint_live_vu_meter(&mut left_ui, state));
    }
    let left_used = left_ui.min_rect();

    // Center: Transport buttons centered horizontally across the bar (clamped to avoid overlap)
    let mut center_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(layout.center_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    center_ui.set_clip_rect(center_ui.clip_rect().intersect(layout.center_rect));
    center_ui.spacing_mut().item_spacing.x = 6.0;

    if transport_icon_btn(&mut center_ui, "|<", tr(lang, TextKey::PrevEdit)).clicked() {
        actions.jump_prev_edit = true;
    }
    if transport_icon_btn(&mut center_ui, "<", tr(lang, TextKey::StepBack)).clicked() {
        actions.step_frames -= 1;
    }
    let play_resp = circular_play_button(&mut center_ui, state.playing, lang);
    if play_resp.clicked() {
        actions.toggle_play = true;
    }
    if transport_icon_btn(&mut center_ui, ">", tr(lang, TextKey::StepForward)).clicked() {
        actions.step_frames += 1;
    }
    if transport_icon_btn(&mut center_ui, ">|", tr(lang, TextKey::NextEdit)).clicked() {
        actions.jump_next_edit = true;
    }
    let center_used = center_ui.min_rect();

    // Right: ScaleMode selector, Review Pin Copy, Marker, Clear I/O, In/Out
    let mut right_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(layout.right_rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    right_ui.set_clip_rect(right_ui.clip_rect().intersect(layout.right_rect));
    right_ui.spacing_mut().item_spacing.x = 4.0;

    let label = if compact { "" } else { expand_label };
    let can_toggle = !state.magic_show_active
        && matches!(state.voiceover.phase, VoiceoverBarPhase::Idle)
        && !state.is_dragging_edit()
        && !state.is_scrubbing;
    let expand = right_ui
        .add_enabled(
            can_toggle,
            egui::Button::new(RichText::new(label).size(12.0).color(theme::TEXT_PRIMARY))
                .min_size(vec2(expand_w, 26.0))
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::BORDER)),
        )
        .on_hover_text(expand_label);
    if compact {
        let center = expand.rect.center();
        let stroke = Stroke::new(1.6, if can_toggle { theme::TEXT_PRIMARY } else { theme::TEXT_MUTED });
        for x in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                let (r, d) = if state.preview_expanded { (2.0, 4.0) } else { (6.0, -4.0) };
                let corner = center + vec2(x, y) * r;
                right_ui.painter().line_segment([corner, corner + vec2(x * d, 0.0)], stroke);
                right_ui.painter().line_segment([corner, corner + vec2(0.0, y * d)], stroke);
            }
        }
    }
    if expand.clicked() {
        state.preview_expanded = !state.preview_expanded;
        ui.ctx().request_repaint();
    }

    if show_scale {
        egui::ComboBox::from_id_salt("monitor_scale_mode")
            .selected_text(RichText::new(scale_label).size(11.5))
            .width(72.0)
            .show_ui(&mut right_ui, |ui| {
                for mode in ScaleMode::ALL {
                    if ui
                        .selectable_label(state.scale_mode == mode, scale_mode_label(lang, mode))
                        .clicked()
                    {
                        state.scale_mode = mode;
                    }
                }
            });
    }

    if layout.show_copy_pins
        && let Some(lbl) = copy_lbl
        && right_ui
            .add(
                egui::Button::new(
                    RichText::new(lbl)
                        .size(10.5)
                        .color(Color32::from_rgb(255, 210, 64)),
                )
                .fill(Color32::from_rgb(44, 38, 22))
                .stroke(Stroke::new(1.0, Color32::from_rgb(175, 138, 42)))
                .min_size(Vec2::new(64.0, 24.0)),
            )
            .on_hover_text(tr(lang, TextKey::ReviewPinCopyBtn))
            .clicked()
    {
        let proj_dir = state.project_dir().map(std::path::Path::to_path_buf);
        let md = EditorState::export_review_pins_markdown_with_snapshots(
            state.active_project(),
            proj_dir.as_deref(),
        );
        right_ui.ctx().copy_text(md);
        state.set_status(match (lang, proj_dir.is_some()) {
            (Lang::ZhCn, true) => {
                format!("已复制 {pin_count} 条审片批注（含截图路径与镜头文件名），可直接粘贴给 AI 返工")
            }
            (Lang::ZhCn, false) => {
                format!("已复制 {pin_count} 条审片批注（未保存工程，未生成帧截图），可直接粘贴给 AI 返工")
            }
            (Lang::En, true) => {
                format!("Copied {pin_count} review pins (with frame snapshots) for AI Agent")
            }
            (Lang::En, false) => {
                format!("Copied {pin_count} review pins (save project to include frame snapshots) for AI Agent")
            }
        });
    }

    if layout.show_mark_buttons {
        let review_active =
            state.quick_ai_note_open || state.left_panel_tab == LeftPanelTab::Review;
        if quick_review_pin_btn(
            &mut right_ui,
            review_active,
            tr(lang, TextKey::ReviewQuickPinTooltip),
        )
        .clicked()
        {
            if state.quick_ai_note_open {
                state.quick_ai_note_open = false;
            } else {
                actions.quick_review_pin = true;
            }
        }
        if compact_mark_btn(&mut right_ui, "M", false, tr(lang, TextKey::AddMarker)).clicked() {
            actions.add_marker = true;
        }

        let clear_resp = right_ui
            .add_enabled(
                has_in || has_out,
                egui::Button::new(RichText::new("×").size(12.0))
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .min_size(Vec2::new(24.0, 24.0)),
            )
            .on_hover_text(tr(lang, TextKey::ClearInOut));
        if clear_resp.clicked() {
            actions.clear_in_out = true;
        }

        if compact_mark_btn(&mut right_ui, "]", has_out, tr(lang, TextKey::SetOutPoint)).clicked() {
            actions.set_out_point = true;
        }
        if compact_mark_btn(&mut right_ui, "[", has_in, tr(lang, TextKey::SetInPoint)).clicked() {
            actions.set_in_point = true;
        }
    }
    let right_used = right_ui.min_rect();

    TransportBarMetrics {
        left_used,
        center_used,
        right_used,
        play_btn: play_resp.rect,
        vu_meter,
    }
}

/// Computes instantaneous audible mix level in `[0.0, 1.2]` at `state.playhead_us` using cached
/// waveform envelopes × clip gain × fade envelope across all unmuted audible audio clips.
fn compute_live_audio_level(state: &EditorState) -> f32 {
    let project = state.active_project();
    let t_us = state.playhead_us;
    let mut combined: f32 = 0.0;
    for active in project.audible_audio_clips() {
        if t_us < active.start_us || t_us >= active.start_us.saturating_add(active.duration_us) {
            continue;
        }
        let Some(asset) = project.asset(&active.asset_id) else {
            continue;
        };
        let Some(peaks) = state.asset_cache.waveforms.get(&active.asset_id) else {
            continue;
        };
        if peaks.is_empty() || asset.duration_us <= 0 {
            continue;
        }
        let local_us = t_us.saturating_sub(active.start_us);
        let src_t = active
            .source_start_us
            .saturating_add(((local_us as f64) * active.speed).round() as Micros);
        let frac = (src_t.clamp(0, asset.duration_us) as f64) / (asset.duration_us as f64);
        let idx = ((frac * (peaks.len() as f64)) as usize).min(peaks.len() - 1);
        let mut fade_mul = 1.0_f32;
        if active.fade_in_us > 0 && local_us < active.fade_in_us {
            fade_mul *= (local_us as f32 / active.fade_in_us as f32).clamp(0.0, 1.0);
        }
        let rem_us = active.duration_us.saturating_sub(local_us);
        if active.fade_out_us > 0 && rem_us < active.fade_out_us {
            fade_mul *= (rem_us as f32 / active.fade_out_us as f32).clamp(0.0, 1.0);
        }
        let sample_amp = peaks[idx] * active.gain_linear * fade_mul;
        combined = (combined * combined + sample_amp * sample_amp).sqrt();
    }
    combined.clamp(0.0, 1.25)
}

fn paint_live_vu_meter(ui: &mut egui::Ui, state: &EditorState) -> Rect {
    let level = compute_live_audio_level(state);
    let db = if level > 1e-4 {
        (20.0 * level.log10()).clamp(-60.0, 6.0)
    } else {
        -60.0
    };
    let norm = ((db + 48.0) / 48.0).clamp(0.0, 1.0);
    let segments = 12usize;
    let lit = ((norm * segments as f32).round() as usize).min(segments);

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(66.0, 12.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(18, 19, 24));
    let seg_gap = 1.5;
    let inner = rect.shrink2(Vec2::new(2.0, 2.0));
    let seg_w = ((inner.width() - seg_gap * (segments as f32 - 1.0)) / segments as f32).max(2.0);
    for i in 0..segments {
        let x0 = inner.min.x + i as f32 * (seg_w + seg_gap);
        let seg_rect = Rect::from_min_size(pos2(x0, inner.min.y), Vec2::new(seg_w, inner.height()));
        let active = i < lit;
        let col = if !active {
            Color32::from_rgb(38, 40, 48)
        } else if i >= segments - 2 {
            Color32::from_rgb(235, 78, 72) // Red peak / clip zone (> -6 dBFS)
        } else if i >= segments - 5 {
            Color32::from_rgb(240, 186, 62) // Amber (-16..-6 dBFS)
        } else {
            Color32::from_rgb(68, 204, 130) // Green nominal
        };
        painter.rect_filled(seg_rect, CornerRadius::same(1), col);
    }
    let tip = if state.lang == Lang::ZhCn {
        format!("实时音频电平：{db:.1} dBFS")
    } else {
        format!("Live Audio Level: {db:.1} dBFS")
    };
    resp.on_hover_text(tip);
    rect
}

fn scale_mode_label(lang: Lang, mode: ScaleMode) -> &'static str {
    match mode {
        ScaleMode::Auto => tr(lang, TextKey::ScaleAuto),
        ScaleMode::Half => tr(lang, TextKey::ScaleHalf),
        ScaleMode::Full => tr(lang, TextKey::ScaleFull),
    }
}

fn transport_icon_btn(ui: &mut egui::Ui, glyph: &str, tip: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(glyph).monospace().size(12.0))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .min_size(Vec2::new(28.0, 28.0)),
    )
    .on_hover_text(tip)
}

fn compact_mark_btn(ui: &mut egui::Ui, label: &str, active: bool, tip: &str) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .monospace()
                .size(11.5)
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
        .min_size(Vec2::new(24.0, 24.0)),
    )
    .on_hover_text(tip)
}

/// Crisp custom-painted pushpin icon button (24x24) immune to missing OS emoji glyphs.
fn quick_review_pin_btn(ui: &mut egui::Ui, active: bool, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(24.0, 24.0), Sense::click());
    let fill = if active || resp.hovered() {
        theme::BG_ELEVATED
    } else {
        theme::BG_SURFACE
    };
    let border = if active {
        theme::ACCENT
    } else if resp.hovered() {
        Color32::from_rgb(0x42, 0x42, 0x4C)
    } else {
        theme::BORDER
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(4),
        fill,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );

    // Draw a crisp geometric map/pushpin icon centered in `rect`
    let c = rect.center();
    let pin_col = if active || resp.hovered() {
        theme::ACCENT
    } else {
        Color32::from_rgb(0xF0, 0x50, 0x3C)
    };
    // Pin head circle
    let head_c = pos2(c.x, c.y - 3.0);
    painter.circle_filled(head_c, 3.6, pin_col);
    painter.circle_filled(head_c, 1.3, fill);
    // Tapered pin needle pointing down
    let tip_pts = vec![
        pos2(c.x - 2.3, c.y - 0.5),
        pos2(c.x + 2.3, c.y - 0.5),
        pos2(c.x, c.y + 6.5),
    ];
    painter.add(egui::Shape::convex_polygon(tip_pts, pin_col, Stroke::NONE));

    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip)
}

fn circular_play_button(ui: &mut egui::Ui, playing: bool, lang: Lang) -> egui::Response {
    let diameter = 30.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click());
    let fill = if resp.hovered() {
        Color32::from_rgb(0xF5, 0xF5, 0xF2)
    } else {
        Color32::WHITE
    };
    let painter = ui.painter();
    let c = rect.center();
    painter.circle_filled(c, diameter * 0.5, fill);

    if playing {
        // Two crisp pause bars
        let bar_w = 3.0;
        let bar_h = 10.0;
        let gap = 2.5;
        painter.rect_filled(
            Rect::from_center_size(Pos2::new(c.x - gap - bar_w * 0.5, c.y), Vec2::new(bar_w, bar_h)),
            CornerRadius::same(1),
            theme::BG_APP,
        );
        painter.rect_filled(
            Rect::from_center_size(Pos2::new(c.x + gap + bar_w * 0.5, c.y), Vec2::new(bar_w, bar_h)),
            CornerRadius::same(1),
            theme::BG_APP,
        );
    } else {
        // Right-pointing play triangle optically centered
        let pts = vec![
            Pos2::new(c.x - 3.5, c.y - 5.5),
            Pos2::new(c.x - 3.5, c.y + 5.5),
            Pos2::new(c.x + 6.0, c.y),
        ];
        painter.add(egui::Shape::convex_polygon(pts, theme::BG_APP, Stroke::NONE));
    }

    resp.on_hover_text(if playing {
        tr(lang, TextKey::Pause)
    } else {
        tr(lang, TextKey::Play)
    })
}

fn paint_empty_canvas_hero(
    ui: &mut egui::Ui,
    canvas_rect: Rect,
    lang: Lang,
    recent_projects: &[std::path::PathBuf],
    actions: &mut UiActions,
) {
    let existing_recent: Vec<&std::path::PathBuf> = recent_projects
        .iter()
        .filter(|p| p.is_file())
        .take(4)
        .collect();
    let show_recent_strip = !existing_recent.is_empty() && canvas_rect.height() >= 250.0;
    let strip_reserve = if show_recent_strip { 46.0 } else { 0.0 };

    let max_w = (canvas_rect.width() - 24.0).max(80.0);
    let max_h = (canvas_rect.height() - 24.0 - strip_reserve).max(80.0);
    let box_w = (canvas_rect.width() * 0.62).clamp(220.0, 520.0).min(max_w);
    let box_h = (canvas_rect.height() * 0.56).clamp(130.0, 240.0).min(max_h);
    let drop_center = pos2(
        canvas_rect.center().x,
        canvas_rect.center().y - strip_reserve * 0.45,
    );
    let drop_rect = Rect::from_center_size(drop_center, vec2(box_w, box_h));

    let resp = ui.interact(
        drop_rect,
        ui.make_persistent_id("empty_canvas_drop_hero"),
        Sense::click(),
    );
    let hovered = resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.clicked() {
        actions.import_media_dialog = true;
    }

    let painter = ui.painter().with_clip_rect(canvas_rect);

    // Subtle interior lift on hover
    let fill = if hovered {
        Color32::from_rgba_unmultiplied(255, 255, 255, 10)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 3)
    };
    painter.rect_filled(drop_rect, CornerRadius::same(12), fill);

    // Editroom-style dashed rounded border
    let border_color = if hovered {
        Color32::from_rgba_unmultiplied(237, 237, 234, 130)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 50)
    };
    paint_dashed_rounded_rect(&painter, drop_rect, 12.0, 5.0, 4.0, Stroke::new(1.25, border_color));

    // Centered filmstrip + down-arrow vector icon
    let center = drop_rect.center();
    let icon_color = if hovered {
        theme::TEXT_PRIMARY
    } else {
        Color32::from_rgb(0x9C, 0x9C, 0xA4)
    };
    paint_filmstrip_import_icon(&painter, pos2(center.x, center.y - 30.0), icon_color);

    // Bilingual primary prompt
    let title_y = center.y + 12.0;
    painter.text(
        pos2(center.x, title_y),
        Align2::CENTER_CENTER,
        tr(lang, TextKey::EmptyHeroTitle),
        FontId::proportional(14.5),
        theme::TEXT_PRIMARY,
    );

    // Bilingual subtitle wrapped cleanly inside drop well
    let wrap_w = (drop_rect.width() - 32.0).max(80.0);
    let sub_galley = painter.layout(
        tr(lang, TextKey::EmptyHeroSubtitle).to_string(),
        FontId::proportional(11.0),
        theme::TEXT_MUTED,
        wrap_w,
    );
    let sub_pos = pos2(center.x - sub_galley.size().x * 0.5, title_y + 16.0);
    painter.galley(sub_pos, sub_galley, theme::TEXT_MUTED);

    // Quick-open recent projects strip below the drop well
    if show_recent_strip {
        let strip_rect = Rect::from_min_max(
            pos2(canvas_rect.min.x + 12.0, drop_rect.max.y + 10.0),
            pos2(canvas_rect.max.x - 12.0, canvas_rect.max.y - 6.0),
        );
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(strip_rect), |ui| {
            ui.vertical_centered(|ui| {
                ui.horizontal_wrapped(|ui| {
                    let zh = lang == Lang::ZhCn;
                    ui.label(
                        RichText::new(if zh { "最近工程:" } else { "Recent:" })
                            .size(10.5)
                            .color(theme::TEXT_MUTED),
                    );
                    for path in existing_recent {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("project");
                        let short = name.strip_suffix(".ccut.json").unwrap_or(name);
                        let resp = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(short)
                                        .size(10.5)
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 10))
                                .stroke(Stroke::new(
                                    1.0,
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 28),
                                ))
                                .corner_radius(CornerRadius::same(10)),
                            )
                            .on_hover_text(path.display().to_string());
                        if resp.clicked() {
                            actions.open_recent_project = Some(path.clone());
                        }
                    }
                });
            });
        });
    }
}

fn paint_filmstrip_import_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    let body = Rect::from_center_size(center, vec2(44.0, 30.0));
    painter.rect_stroke(body, CornerRadius::same(3), stroke, egui::StrokeKind::Middle);

    // Top and bottom sprocket rails
    let rail_h = 6.5;
    let top_rail_y = body.min.y + rail_h;
    let bot_rail_y = body.max.y - rail_h;
    painter.line_segment([pos2(body.min.x, top_rail_y), pos2(body.max.x, top_rail_y)], stroke);
    painter.line_segment([pos2(body.min.x, bot_rail_y), pos2(body.max.x, bot_rail_y)], stroke);

    // Sprocket hole vertical dividers (5 holes top & bottom)
    let segments = 5usize;
    let step = body.width() / (segments as f32);
    for i in 1..segments {
        let sx = body.min.x + (i as f32) * step;
        painter.line_segment([pos2(sx, body.min.y), pos2(sx, top_rail_y)], stroke);
        painter.line_segment([pos2(sx, bot_rail_y), pos2(sx, body.max.y)], stroke);
    }

    // Crisp down-arrow anchored cleanly at the top-right corner
    let arrow_x = body.max.x + 2.5;
    let arrow_top = body.min.y - 6.0;
    let arrow_tip = body.min.y + 8.5;
    let cutout = Rect::from_min_max(
        pos2(arrow_x - 6.5, arrow_top - 1.0),
        pos2(arrow_x + 6.5, arrow_tip + 2.5),
    );
    painter.rect_filled(cutout, CornerRadius::same(2), Color32::BLACK);

    painter.line_segment([pos2(arrow_x, arrow_top), pos2(arrow_x, arrow_tip)], stroke);
    painter.line_segment(
        [pos2(arrow_x - 4.5, arrow_tip - 4.5), pos2(arrow_x, arrow_tip)],
        stroke,
    );
    painter.line_segment(
        [pos2(arrow_x + 4.5, arrow_tip - 4.5), pos2(arrow_x, arrow_tip)],
        stroke,
    );
}

fn paint_stereo_vu_meter(
    ui: &egui::Ui,
    viewport_rect: Rect,
    levels: timeline_engine::audio_engine::StereoLevels,
) {
    let meter_w = 18.0;
    let meter_h = (viewport_rect.height() * 0.56).clamp(80.0, 220.0);
    let rect = Rect::from_min_size(
        pos2(
            viewport_rect.max.x - meter_w - 8.0,
            viewport_rect.center().y - meter_h * 0.5,
        ),
        vec2(meter_w, meter_h),
    );
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(16, 16, 20, 210),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink2(vec2(3.0, 4.0));
    let bar_w = ((inner.width() - 2.0) * 0.5).max(3.0);
    let channels = [
        (inner.min.x, levels.left_rms_db, levels.left_peak_db),
        (inner.min.x + bar_w + 2.0, levels.right_rms_db, levels.right_peak_db),
    ];

    for (x, rms_db, peak_db) in channels {
        let track = Rect::from_min_max(pos2(x, inner.min.y), pos2(x + bar_w, inner.max.y));
        painter.rect_filled(track, CornerRadius::same(1), Color32::from_rgb(0x1C, 0x1C, 0x22));

        let rms_frac = ((rms_db + 60.0) / 60.0).clamp(0.0, 1.0);
        if rms_frac > 0.005 {
            let fill_h = track.height() * rms_frac;
            let fill = Rect::from_min_max(
                pos2(track.min.x, track.max.y - fill_h),
                track.max,
            );
            let col = if rms_db > -3.0 {
                Color32::from_rgb(0xEF, 0x44, 0x44)
            } else if rms_db > -12.0 {
                Color32::from_rgb(0xFB, 0xBF, 0x24)
            } else {
                Color32::from_rgb(0x34, 0xD3, 0x99)
            };
            painter.rect_filled(fill, CornerRadius::same(1), col);
        }

        let peak_frac = ((peak_db + 60.0) / 60.0).clamp(0.0, 1.0);
        if peak_frac > 0.01 {
            let py = track.max.y - track.height() * peak_frac;
            let pcol = if peak_db > -1.0 {
                Color32::from_rgb(0xFF, 0x4D, 0x4D)
            } else {
                Color32::from_rgb(0xE8, 0xE8, 0xF0)
            };
            painter.line_segment(
                [pos2(track.min.x, py), pos2(track.max.x, py)],
                Stroke::new(1.5, pcol),
            );
        }
    }
}

fn paint_dashed_rounded_rect(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    dash_len: f32,
    gap_len: f32,
    stroke: Stroke,
) {
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5).max(0.0);
    let mut pts = Vec::with_capacity(40);
    let corner_steps = 6usize;

    // Sample rounded rectangle perimeter clockwise starting at top-left arc end
    let corners = [
        (pos2(rect.max.x - r, rect.min.y + r), -std::f32::consts::FRAC_PI_2, 0.0_f32),
        (pos2(rect.max.x - r, rect.max.y - r), 0.0_f32, std::f32::consts::FRAC_PI_2),
        (pos2(rect.min.x + r, rect.max.y - r), std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
        (
            pos2(rect.min.x + r, rect.min.y + r),
            std::f32::consts::PI,
            std::f32::consts::PI * 1.5,
        ),
    ];

    for (center, start_a, end_a) in corners {
        for s in 0..=corner_steps {
            let t = (s as f32) / (corner_steps as f32);
            let a = start_a + (end_a - start_a) * t;
            pts.push(pos2(center.x + r * a.cos(), center.y + r * a.sin()));
        }
    }
    if let Some(&first) = pts.first() {
        pts.push(first);
    }

    let pattern = (dash_len + gap_len).max(1.0);
    let mut dist = 0.0_f32;
    for pair in pts.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        let seg = p1 - p0;
        let seg_len = seg.length();
        if seg_len <= 1e-4 {
            continue;
        }
        let dir = seg / seg_len;
        let mut cursor = 0.0_f32;
        while cursor < seg_len {
            let phase = (dist + cursor) % pattern;
            if phase < dash_len {
                let remain_dash = dash_len - phase;
                let step = remain_dash.min(seg_len - cursor);
                let a = p0 + dir * cursor;
                let b = p0 + dir * (cursor + step);
                painter.line_segment([a, b], stroke);
                cursor += step;
            } else {
                let remain_gap = pattern - phase;
                cursor += remain_gap.min(seg_len - cursor);
            }
        }
        dist += seg_len;
    }
}

/// Interactive Monitor Canvas Gizmo for directly dragging & resizing GPU Delogo boxes
/// or repositioning Text Title clips right on top of the live 60fps preview.
fn paint_and_interact_canvas_gizmo(ui: &mut egui::Ui, fitted: Rect, state: &mut EditorState) {
    if fitted.width() < 40.0 || fitted.height() < 40.0 {
        return;
    }
    let playhead = state.playhead_us;
    let selected_id = state.selected_clips.iter().next().cloned();
    let Some(clip_id) = selected_id else {
        return;
    };

    enum GizmoTarget {
        Delogos(Vec<(usize, f32, f32, f32, f32)>),
        Title {
            x: f32,
            y: f32,
        },
        VisualFrame {
            scale: f32,
            fill_mul: f32,
            fit_w: f32,
            fit_h: f32,
            x: f32,
            y: f32,
            crop_l: f32,
            crop_r: f32,
            crop_t: f32,
            crop_b: f32,
        },
    }

    let target = {
        let proj = state.active_project();
        let Some(clip) = proj.clip(&clip_id) else {
            return;
        };
        if playhead < clip.start_us || playhead >= clip.end_us() {
            return;
        }
        if clip.kind == ClipKind::Text {
            Some(GizmoTarget::Title {
                x: clip.text.x,
                y: clip.text.y,
            })
        } else {
            let delogo_slots = clip.effects.as_ref().and_then(|fx| {
                let mut slots = Vec::with_capacity(4);
                if let Some(d) = fx.delogo {
                    slots.push((0usize, d.x, d.y, d.w, d.h));
                }
                for (i, opt) in fx.extra_delogos.iter().enumerate() {
                    if let Some(d) = opt {
                        slots.push((i + 1, d.x, d.y, d.w, d.h));
                    }
                }
                (!slots.is_empty()).then_some(GizmoTarget::Delogos(slots))
            });
            if delogo_slots.is_some() {
                delogo_slots
            } else if matches!(clip.kind, ClipKind::Video | ClipKind::Image)
                && clip
                    .svg_template
                    .as_ref()
                    .is_none_or(|tpl| tpl.template != "cinema_frame")
            {
                let (src_w, src_h) = clip
                    .asset_id
                    .as_ref()
                    .and_then(|aid| proj.asset(aid))
                    .map(|a| (a.width.max(1) as f32, a.height.max(1) as f32))
                    .unwrap_or((proj.width.max(1) as f32, proj.height.max(1) as f32));
                let src_aspect = src_w / src_h;
                let dst_aspect = (proj.width.max(1) as f32) / (proj.height.max(1) as f32);
                let (fit_w, fit_h) = if src_aspect > dst_aspect {
                    (1.0_f32, dst_aspect / src_aspect)
                } else if src_aspect < dst_aspect {
                    (src_aspect / dst_aspect, 1.0_f32)
                } else {
                    (1.0_f32, 1.0_f32)
                };
                let fx = clip.effects.unwrap_or_default();
                let fill_mul = if fx.fit_mode == project_model::FitMode::Fill {
                    (1.0 / fit_w).max(1.0 / fit_h)
                } else {
                    1.0
                };
                let tr = clip.transform.unwrap_or_default();
                let cr = fx.sanitized_crop_rect();
                Some(GizmoTarget::VisualFrame {
                    scale: tr.scale.clamp(0.1, 8.0),
                    fill_mul,
                    fit_w,
                    fit_h,
                    x: tr.x,
                    y: tr.y,
                    crop_l: cr[0],
                    crop_r: (1.0 - cr[2]).clamp(0.0, 0.96),
                    crop_t: cr[1],
                    crop_b: (1.0 - cr[3]).clamp(0.0, 0.96),
                })
            } else {
                None
            }
        }
    };

    let Some(target) = target else {
        return;
    };

    match target {
        GizmoTarget::Delogos(slots) => {
            let active_slot = state.active_delogo_slot.min(3);
            for (slot, x, y, w, h) in slots {
                let is_active = slot == active_slot;
                let box_rect = Rect::from_min_size(
                    pos2(
                        fitted.min.x + x * fitted.width(),
                        fitted.min.y + y * fitted.height(),
                    ),
                    vec2(
                        (w * fitted.width()).max(14.0),
                        (h * fitted.height()).max(14.0),
                    ),
                );
                let handle_size = 12.0;
                let handle_rect =
                    Rect::from_center_size(box_rect.max, vec2(handle_size, handle_size));

                // 1. Bottom-right resize knob (takes hit priority over move box)
                let resize_resp = ui.interact(
                    handle_rect.expand(4.0),
                    ui.id().with(("monitor_delogo_resize", &clip_id, slot)),
                    Sense::drag(),
                );
                if resize_resp.hovered() || resize_resp.dragged() {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
                }
                if resize_resp.drag_started() {
                    state.active_delogo_slot = slot;
                    state.begin_drag_edit_for("monitor_delogo_resize");
                }
                if resize_resp.dragged() {
                    let delta = resize_resp.drag_delta();
                    let dw = delta.x / fitted.width();
                    let dh = delta.y / fitted.height();
                    let cid = clip_id.clone();
                    state.update_drag_edit(|proj| {
                        if let Some(c) = proj.clip_mut(&cid)
                            && let Some(ref mut fx) = c.effects
                        {
                            let slot_ref = if slot == 0 {
                                fx.delogo.as_mut()
                            } else {
                                fx.extra_delogos.get_mut(slot - 1).and_then(Option::as_mut)
                            };
                            if let Some(d) = slot_ref {
                                d.w = (d.w + dw).clamp(0.01, (1.0 - d.x).max(0.01));
                                d.h = (d.h + dh).clamp(0.01, (1.0 - d.y).max(0.01));
                            }
                        }
                    });
                }
                if resize_resp.drag_stopped() {
                    state.finish_drag_edit("Resize Delogo");
                }

                // 2. Box body drag to move (x, y) or click to focus this slot
                let move_resp = ui.interact(
                    box_rect,
                    ui.id().with(("monitor_delogo_move", &clip_id, slot)),
                    Sense::click_and_drag(),
                );
                if move_resp.clicked() {
                    state.active_delogo_slot = slot;
                }
                if !resize_resp.hovered() && (move_resp.hovered() || move_resp.dragged()) {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                }
                if move_resp.drag_started() {
                    state.active_delogo_slot = slot;
                    state.begin_drag_edit_for("monitor_delogo_move");
                }
                if move_resp.dragged() {
                    let delta = move_resp.drag_delta();
                    let dx = delta.x / fitted.width();
                    let dy = delta.y / fitted.height();
                    let cid = clip_id.clone();
                    state.update_drag_edit(|proj| {
                        if let Some(c) = proj.clip_mut(&cid)
                            && let Some(ref mut fx) = c.effects
                        {
                            let slot_ref = if slot == 0 {
                                fx.delogo.as_mut()
                            } else {
                                fx.extra_delogos.get_mut(slot - 1).and_then(Option::as_mut)
                            };
                            if let Some(d) = slot_ref {
                                d.x = (d.x + dx).clamp(0.0, (1.0 - d.w).max(0.0));
                                d.y = (d.y + dy).clamp(0.0, (1.0 - d.h).max(0.0));
                            }
                        }
                    });
                }
                if move_resp.drag_stopped() {
                    state.finish_drag_edit("Move Delogo");
                }

                // Paint amber (active) or cyan (secondary) Delogo box + knob + UV readout
                let stroke_col = if is_active {
                    Color32::from_rgb(255, 210, 64)
                } else {
                    Color32::from_rgb(92, 225, 230)
                };
                let fill_col = if is_active {
                    Color32::from_rgba_unmultiplied(255, 210, 64, 28)
                } else {
                    Color32::from_rgba_unmultiplied(92, 225, 230, 18)
                };
                let painter = ui.painter();
                painter.rect_filled(box_rect, CornerRadius::same(2), fill_col);
                paint_dashed_rounded_rect(
                    painter,
                    box_rect,
                    2.0,
                    5.0,
                    3.0,
                    Stroke::new(if is_active { 1.6 } else { 1.2 }, stroke_col),
                );
                painter.rect_filled(handle_rect, CornerRadius::same(2), stroke_col);
                painter.rect_stroke(
                    handle_rect,
                    CornerRadius::same(2),
                    Stroke::new(1.0, Color32::BLACK),
                    egui::StrokeKind::Inside,
                );

                let label = format!("Delogo #{} ({x:.2}, {y:.2}) {w:.2}×{h:.2}", slot + 1);
                let pill_pos = pos2(
                    box_rect.min.x.clamp(fitted.min.x + 4.0, fitted.max.x - 180.0),
                    (box_rect.min.y - 18.0).max(fitted.min.y + 4.0),
                );
                let pill_rect = Rect::from_min_size(pill_pos, vec2(176.0, 15.0));
                painter.rect_filled(
                    pill_rect,
                    CornerRadius::same(3),
                    Color32::from_rgba_unmultiplied(15, 15, 18, 215),
                );
                painter.text(
                    pill_rect.left_center() + vec2(4.0, 0.0),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::monospace(10.0),
                    stroke_col,
                );
            }
        }
        GizmoTarget::Title { x, y } => {
            let anchor = pos2(
                fitted.min.x + x * fitted.width(),
                fitted.min.y + y * fitted.height(),
            );
            let hit_rect = Rect::from_center_size(anchor, vec2(32.0, 32.0));
            let resp = ui.interact(
                hit_rect,
                ui.id().with(("monitor_title_move", &clip_id)),
                Sense::drag(),
            );
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            if resp.drag_started() {
                state.begin_drag_edit_for("monitor_title_move");
            }
            if resp.dragged() {
                let delta = resp.drag_delta();
                let dx = delta.x / fitted.width();
                let dy = delta.y / fitted.height();
                let cid = clip_id.clone();
                state.update_drag_edit(|proj| {
                    if let Some(c) = proj.clip_mut(&cid) {
                        c.text.x = (c.text.x + dx).clamp(0.02, 0.98);
                        c.text.y = (c.text.y + dy).clamp(0.02, 0.98);
                    }
                });
            }
            if resp.drag_stopped() {
                state.finish_drag_edit("Move Title");
            }

            let cyan = Color32::from_rgb(96, 225, 255);
            let painter = ui.painter();
            painter.circle_filled(anchor, 6.0, Color32::from_rgba_unmultiplied(96, 225, 255, 64));
            painter.circle_stroke(anchor, 7.0, Stroke::new(1.5, cyan));
            painter.line_segment(
                [anchor - vec2(11.0, 0.0), anchor + vec2(11.0, 0.0)],
                Stroke::new(1.0, cyan),
            );
            painter.line_segment(
                [anchor - vec2(0.0, 11.0), anchor + vec2(0.0, 11.0)],
                Stroke::new(1.0, cyan),
            );
            let label = format!("Title ({x:.2}, {y:.2})");
            let pill_pos = pos2(
                (anchor.x + 12.0).min(fitted.max.x - 108.0),
                (anchor.y - 8.0).clamp(fitted.min.y + 4.0, fitted.max.y - 20.0),
            );
            let pill_rect = Rect::from_min_size(pill_pos, vec2(104.0, 15.0));
            painter.rect_filled(
                pill_rect,
                CornerRadius::same(3),
                Color32::from_rgba_unmultiplied(15, 15, 18, 210),
            );
            painter.text(
                pill_rect.left_center() + vec2(4.0, 0.0),
                Align2::LEFT_CENTER,
                label,
                FontId::monospace(10.0),
                cyan,
            );
        }
        GizmoTarget::VisualFrame {
            scale,
            fill_mul,
            fit_w,
            fit_h,
            x,
            y,
            crop_l,
            crop_r,
            crop_t,
            crop_b,
        } => {
            let eff_scale = (scale * fill_mul).max(0.05);
            let full_w_px = (fit_w * eff_scale * fitted.width()).max(16.0);
            let full_h_px = (fit_h * eff_scale * fitted.height()).max(16.0);
            let cx_px = fitted.min.x + (0.5 + x) * fitted.width();
            let cy_px = fitted.min.y + (0.5 + y) * fitted.height();
            let full_rect = Rect::from_center_size(pos2(cx_px, cy_px), vec2(full_w_px, full_h_px));
            let vis_rect = Rect::from_min_max(
                pos2(
                    full_rect.min.x + crop_l * full_w_px,
                    full_rect.min.y + crop_t * full_h_px,
                ),
                pos2(
                    full_rect.max.x - crop_r * full_w_px,
                    full_rect.max.y - crop_b * full_h_px,
                ),
            );
            // Clamp visible handle box gently near the viewport so zoomed clips stay controllable.
            let handle_rect = Rect::from_min_max(
                pos2(
                    vis_rect.min.x.clamp(fitted.min.x - 10.0, fitted.max.x - 16.0),
                    vis_rect.min.y.clamp(fitted.min.y - 10.0, fitted.max.y - 16.0),
                ),
                pos2(
                    vis_rect.max.x.clamp(fitted.min.x + 16.0, fitted.max.x + 10.0),
                    vis_rect.max.y.clamp(fitted.min.y + 16.0, fitted.max.y + 10.0),
                ),
            );

            let mut any_handle_active = false;
            let mut snap_x_active = false;
            let mut snap_y_active = false;

            // 1. Four Corner Handles -> Proportional Scale
            let corners = [
                ("tl", handle_rect.left_top(), -1.0_f32, -1.0_f32, CursorIcon::ResizeNwSe),
                ("tr", handle_rect.right_top(), 1.0_f32, -1.0_f32, CursorIcon::ResizeNeSw),
                ("bl", handle_rect.left_bottom(), -1.0_f32, 1.0_f32, CursorIcon::ResizeNeSw),
                ("br", handle_rect.right_bottom(), 1.0_f32, 1.0_f32, CursorIcon::ResizeNwSe),
            ];
            let base_half_diag =
                ((fit_w * fill_mul * fitted.width()).hypot(fit_h * fill_mul * fitted.height()) * 0.5)
                    .max(24.0);
            for (tag, pt, sx, sy, cursor) in corners {
                let hr = Rect::from_center_size(pt, vec2(16.0, 16.0));
                let resp = ui.interact(
                    hr,
                    ui.id().with(("monitor_clip_scale", &clip_id, tag)),
                    Sense::drag(),
                );
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(cursor);
                    any_handle_active = true;
                }
                if resp.drag_started() {
                    state.begin_drag_edit_for("monitor_clip_scale");
                }
                if resp.dragged() {
                    let d = resp.drag_delta();
                    let radial = (d.x * sx + d.y * sy) * std::f32::consts::FRAC_1_SQRT_2;
                    let d_scale = radial / base_half_diag;
                    let cid = clip_id.clone();
                    state.update_drag_edit(|proj| {
                        if let Some(c) = proj.clip_mut(&cid) {
                            let mut tr = c.transform.unwrap_or_default();
                            tr.scale = (tr.scale + d_scale).clamp(0.1, 8.0);
                            c.transform = Some(tr);
                        }
                    });
                }
                if resp.drag_stopped() {
                    state.finish_drag_edit("Scale Clip");
                }
            }

            // 2. Four Edge Midpoint Handles -> Non-Destructive 4-Edge Crop
            let edges = [
                (
                    "left",
                    pos2(handle_rect.min.x, handle_rect.center().y),
                    vec2(14.0, 28.0),
                    CursorIcon::ResizeHorizontal,
                ),
                (
                    "right",
                    pos2(handle_rect.max.x, handle_rect.center().y),
                    vec2(14.0, 28.0),
                    CursorIcon::ResizeHorizontal,
                ),
                (
                    "top",
                    pos2(handle_rect.center().x, handle_rect.min.y),
                    vec2(28.0, 14.0),
                    CursorIcon::ResizeVertical,
                ),
                (
                    "bottom",
                    pos2(handle_rect.center().x, handle_rect.max.y),
                    vec2(28.0, 14.0),
                    CursorIcon::ResizeVertical,
                ),
            ];
            for (tag, pt, hit_sz, cursor) in edges {
                let hr = Rect::from_center_size(pt, hit_sz);
                let resp = ui.interact(
                    hr,
                    ui.id().with(("monitor_clip_crop", &clip_id, tag)),
                    Sense::drag(),
                );
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(cursor);
                    any_handle_active = true;
                }
                if resp.drag_started() {
                    state.begin_drag_edit_for("monitor_clip_crop");
                }
                if resp.dragged() {
                    let d = resp.drag_delta();
                    let cid = clip_id.clone();
                    state.update_drag_edit(|proj| {
                        if let Some(c) = proj.clip_mut(&cid) {
                            let mut fx = c.effects.unwrap_or_default();
                            match tag {
                                "left" => {
                                    let max_l = (0.96 - fx.crop_right).max(0.0);
                                    fx.crop_left = (fx.crop_left + d.x / full_w_px).clamp(0.0, max_l);
                                }
                                "right" => {
                                    let max_r = (0.96 - fx.crop_left).max(0.0);
                                    fx.crop_right =
                                        (fx.crop_right - d.x / full_w_px).clamp(0.0, max_r);
                                }
                                "top" => {
                                    let max_t = (0.96 - fx.crop_bottom).max(0.0);
                                    fx.crop_top = (fx.crop_top + d.y / full_h_px).clamp(0.0, max_t);
                                }
                                _ => {
                                    let max_b = (0.96 - fx.crop_top).max(0.0);
                                    fx.crop_bottom =
                                        (fx.crop_bottom - d.y / full_h_px).clamp(0.0, max_b);
                                }
                            }
                            c.effects = if fx.is_identity() { None } else { Some(fx) };
                        }
                    });
                }
                if resp.drag_stopped() {
                    state.finish_drag_edit("Crop Clip");
                }
            }

            // 3. Body Drag -> Pan (X, Y) with Magnetic Center Snap Guides
            let body_rect = handle_rect.shrink(9.0);
            if body_rect.width() > 8.0 && body_rect.height() > 8.0 {
                let move_resp = ui.interact(
                    body_rect,
                    ui.id().with(("monitor_clip_move", &clip_id)),
                    Sense::drag(),
                );
                if !any_handle_active && (move_resp.hovered() || move_resp.dragged()) {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                }
                if move_resp.drag_started() {
                    state.begin_drag_edit_for("monitor_clip_move");
                }
                if move_resp.dragged() {
                    let d = move_resp.drag_delta();
                    let dx = d.x / fitted.width();
                    let dy = d.y / fitted.height();
                    let cid = clip_id.clone();
                    let snap_enabled = state.snap_enabled;
                    state.update_drag_edit(|proj| {
                        if let Some(c) = proj.clip_mut(&cid) {
                            let mut tr = c.transform.unwrap_or_default();
                            let mut nx = (tr.x + dx).clamp(-2.0, 2.0);
                            let mut ny = (tr.y + dy).clamp(-2.0, 2.0);
                            if snap_enabled && nx.abs() < 0.012 {
                                nx = 0.0;
                            }
                            if snap_enabled && ny.abs() < 0.012 {
                                ny = 0.0;
                            }
                            tr.x = nx;
                            tr.y = ny;
                            c.transform = Some(tr);
                        }
                    });
                    let updated = state
                        .active_project()
                        .clip(&clip_id)
                        .and_then(|c| c.transform)
                        .unwrap_or_default();
                    snap_x_active = updated.x.abs() < 1e-4;
                    snap_y_active = updated.y.abs() < 1e-4;
                    any_handle_active = true;
                }
                if move_resp.drag_stopped() {
                    state.finish_drag_edit("Move Clip");
                }
            }

            // 4. Visual Gizmo Painting (Cropped Frame + Faint Uncropped Outline + 8 Handles + Center Guides)
            let painter = ui.painter().with_clip_rect(fitted.expand(14.0));
            let has_crop = crop_l > 0.002 || crop_r > 0.002 || crop_t > 0.002 || crop_b > 0.002;
            if has_crop {
                paint_dashed_rounded_rect(
                    &painter,
                    full_rect.intersect(fitted),
                    0.0,
                    5.0,
                    4.0,
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(220, 226, 238, 110)),
                );
            }

            let frame_col = Color32::from_rgba_unmultiplied(96, 220, 255, 220);
            painter.rect_stroke(
                handle_rect,
                CornerRadius::ZERO,
                Stroke::new(1.5, frame_col),
                egui::StrokeKind::Inside,
            );

            // Magnetic center snap hairlines
            let guide_col = Color32::from_rgba_unmultiplied(255, 206, 72, 220);
            if snap_x_active {
                painter.line_segment(
                    [
                        pos2(fitted.center().x, fitted.min.y),
                        pos2(fitted.center().x, fitted.max.y),
                    ],
                    Stroke::new(1.2, guide_col),
                );
            }
            if snap_y_active {
                painter.line_segment(
                    [
                        pos2(fitted.min.x, fitted.center().y),
                        pos2(fitted.max.x, fitted.center().y),
                    ],
                    Stroke::new(1.2, guide_col),
                );
            }

            // Draw 4 corner scale squares
            let dark_stroke = Stroke::new(1.2, Color32::from_rgb(16, 18, 22));
            for pt in [
                handle_rect.left_top(),
                handle_rect.right_top(),
                handle_rect.left_bottom(),
                handle_rect.right_bottom(),
            ] {
                let sq = Rect::from_center_size(pt, vec2(9.0, 9.0));
                painter.rect_filled(sq, CornerRadius::same(2), Color32::WHITE);
                painter.rect_stroke(sq, CornerRadius::same(2), dark_stroke, egui::StrokeKind::Outside);
            }

            // Draw 4 edge midpoint crop pill bars
            for (pt, sz) in [
                (pos2(handle_rect.min.x, handle_rect.center().y), vec2(5.0, 20.0)),
                (pos2(handle_rect.max.x, handle_rect.center().y), vec2(5.0, 20.0)),
                (pos2(handle_rect.center().x, handle_rect.min.y), vec2(20.0, 5.0)),
                (pos2(handle_rect.center().x, handle_rect.max.y), vec2(20.0, 5.0)),
            ] {
                let pill = Rect::from_center_size(pt, sz);
                painter.rect_filled(pill, CornerRadius::same(2), Color32::WHITE);
                painter.rect_stroke(pill, CornerRadius::same(2), dark_stroke, egui::StrokeKind::Outside);
            }

            // Compact live HUD pill when cropped or actively interacting
            if has_crop || any_handle_active || (scale - 1.0).abs() > 0.01 || x.abs() > 0.005 || y.abs() > 0.005 {
                let label = if has_crop {
                    format!(
                        "{:.0}%  Crop L{:.0} R{:.0} T{:.0} B{:.0}%",
                        scale * 100.0,
                        crop_l * 100.0,
                        crop_r * 100.0,
                        crop_t * 100.0,
                        crop_b * 100.0
                    )
                } else {
                    format!("{:.0}%  ({x:+.2}, {y:+.2})", scale * 100.0)
                };
                let pill_w = if has_crop { 208.0 } else { 132.0 };
                let pill_pos = pos2(
                    handle_rect.min.x.clamp(fitted.min.x + 4.0, (fitted.max.x - pill_w).max(fitted.min.x + 4.0)),
                    (handle_rect.min.y - 20.0).max(fitted.min.y + 4.0),
                );
                let pill_rect = Rect::from_min_size(pill_pos, vec2(pill_w, 16.0));
                painter.rect_filled(
                    pill_rect,
                    CornerRadius::same(3),
                    Color32::from_rgba_unmultiplied(15, 16, 20, 215),
                );
                painter.text(
                    pill_rect.left_center() + vec2(5.0, 0.0),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::monospace(10.0),
                    frame_col,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::Marker;

    #[test]
    fn preview_extent_is_clamped_to_the_device_limit() {
        assert_eq!(clamp_preview_extent(8192, 1920, 1080), (1920, 1080));
        assert_eq!(clamp_preview_extent(8192, 1, 1), (2, 2));
        assert_eq!(clamp_preview_extent(4096, 7680, 4320), (4096, 4096));
        assert_eq!(clamp_preview_extent(0, 100, 80), (2, 2));
    }

    fn run_transport_bar_frame(
        width: f32,
        pin_count: usize,
        lang: Lang,
        scale_mode: ScaleMode,
    ) -> TransportBarMetrics {
        let ctx = egui::Context::default();
        let mut proj = Project::default();
        for i in 0..pin_count {
            proj.markers.push(Marker {
                id: format!("m{i}").into(),
                time_us: (i as i64) * 1_000_000,
                name: format!("Mark {i}"),
                tint: Default::default(),
            });
        }
        let mut state = EditorState::new();
        state.history = project_model::ProjectHistory::new(proj);
        state.lang = lang;
        state.scale_mode = scale_mode;
        let mut actions = UiActions::default();
        let mut captured = None;
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width + 40.0, 120.0))),
            ..Default::default()
        };
        let _ = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    let bar_rect = Rect::from_min_size(pos2(12.0, 10.0), vec2(width, TRANSPORT_HEIGHT));
                    let mut child_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(bar_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    captured = Some(render_transport_bar(
                        &mut child_ui,
                        &mut state,
                        FrameRate { num: 30, den: 1 },
                        180_000_000,
                        true,
                        true,
                        &mut actions,
                    ));
                });
        });
        captured.expect("transport bar should render")
    }

    #[test]
    fn transport_bar_zones_never_overlap_across_widths_and_pin_counts() {
        for lang in [Lang::En, Lang::ZhCn] {
            for scale_mode in ScaleMode::ALL {
                for pin_count in [0usize, 20usize, 999usize] {
                    for width in [380.0_f32, 480.0, 580.0, 680.0, 740.0, 860.0, 1040.0] {
                        let m = run_transport_bar_frame(width, pin_count, lang, scale_mode);
                        let bar_min_x = 12.0_f32;
                        let bar_max_x = 12.0 + width;
                        assert!(
                            m.left_used.min.x >= bar_min_x - 0.5,
                            "left spilled before bar start: {:?}",
                            m.left_used
                        );
                        assert!(
                            m.right_used.max.x <= bar_max_x + 0.5,
                            "right spilled past bar end ({bar_max_x}): {:?}",
                            m.right_used
                        );
                        assert!(
                            m.left_used.max.x <= m.center_used.min.x + 0.5,
                            "left ({:.1}..{:.1}) overlapped center ({:.1}..{:.1}) at width={width}, pins={pin_count}, lang={lang:?}, scale={scale_mode:?}",
                            m.left_used.min.x,
                            m.left_used.max.x,
                            m.center_used.min.x,
                            m.center_used.max.x,
                        );
                        assert!(
                            m.center_used.max.x <= m.right_used.min.x + 0.5,
                            "center ({:.1}..{:.1}) overlapped right ({:.1}..{:.1}) at width={width}, pins={pin_count}, lang={lang:?}, scale={scale_mode:?}",
                            m.center_used.min.x,
                            m.center_used.max.x,
                            m.right_used.min.x,
                            m.right_used.max.x,
                        );
                        if let Some(vu) = m.vu_meter {
                            assert!(
                                !vu.intersects(m.center_used),
                                "VU meter ({vu:?}) intersected center ({:?}) at width={width}, pins={pin_count}, lang={lang:?}",
                                m.center_used
                            );
                            assert!(
                                !vu.intersects(m.play_btn),
                                "VU meter ({vu:?}) intersected play button ({:?}) at width={width}, pins={pin_count}, lang={lang:?}",
                                m.play_btn
                            );
                            assert!(
                                !vu.intersects(m.right_used),
                                "VU meter ({vu:?}) intersected right ({:?}) at width={width}, pins={pin_count}, lang={lang:?}",
                                m.right_used
                            );
                        }
                    }
                }
            }
        }

        // At wide viewport widths, the circular play button stays dead-center and VU meter is shown.
        let wide = run_transport_bar_frame(1040.0, 20, Lang::En, ScaleMode::Auto);
        let bar_center_x = 12.0 + 1040.0 * 0.5;
        assert!(
            (wide.play_btn.center().x - bar_center_x).abs() <= 1.0,
            "play button center {:.1} drifted from bar center {:.1}",
            wide.play_btn.center().x,
            bar_center_x
        );
        assert!(
            wide.vu_meter.is_some(),
            "VU meter should be visible on wide transport bar"
        );

        // At typical 740px monitor bar width with 20 pins, VU meter also fits cleanly without overlap.
        let typical = run_transport_bar_frame(740.0, 20, Lang::En, ScaleMode::Auto);
        assert!(
            typical.vu_meter.is_some(),
            "VU meter should still fit at typical 740px bar width with 20 pins"
        );

        // Extreme narrow widths must never panic or produce inverted rects.
        let tiny = run_transport_bar_frame(240.0, 20, Lang::ZhCn, ScaleMode::Half);
        assert!(tiny.left_used.width() >= 0.0 && tiny.center_used.width() >= 0.0 && tiny.right_used.width() >= 0.0);
    }
}
