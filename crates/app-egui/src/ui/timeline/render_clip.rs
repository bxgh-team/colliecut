#[allow(unused_imports)]
use super::*;

/// Computes `(touching_left, touching_right)` flags per clip on each track so back-to-back
/// flush clips (e.g. after Close Gaps) render with sharp flush seams instead of rounded gap notches.
pub(super) fn compute_touching_clip_edges(project: &Project) -> HashMap<ClipId, (bool, bool)> {
    const FLUSH_TOLERANCE_US: Micros = 1_500; // 1.5ms tolerance for sub-frame rounding
    let mut by_track: HashMap<&TrackId, Vec<&Clip>> = HashMap::new();
    for c in &project.clips {
        by_track.entry(&c.track_id).or_default().push(c);
    }
    let mut out = HashMap::with_capacity(project.clips.len());
    for mut list in by_track.into_values() {
        list.sort_by_key(|c| (c.start_us, c.end_us()));
        for i in 0..list.len() {
            let touch_l = i > 0
                && (list[i].start_us - list[i - 1].end_us()).abs() <= FLUSH_TOLERANCE_US;
            let touch_r = i + 1 < list.len()
                && (list[i + 1].start_us - list[i].end_us()).abs() <= FLUSH_TOLERANCE_US;
            out.insert(list[i].id.clone(), (touch_l, touch_r));
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_clip(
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
    touching_left: bool,
    touching_right: bool,
) {
    let rounding = CornerRadius {
        nw: if touching_left { 0 } else { 4 },
        sw: if touching_left { 0 } else { 4 },
        ne: if touching_right { 0 } else { 4 },
        se: if touching_right { 0 } else { 4 },
    };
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
            // Glowing draggable transition-duration handle on right edge of tr_rect
            clip_painter.line_segment(
                [tr_rect.right_top(), tr_rect.right_bottom()],
                Stroke::new(2.0, Color32::from_rgba_unmultiplied(0xF2, 0x5C, 0x3B, 225)),
            );
            let grip_mid_y = tr_rect.center().y;
            let grip_rect = Rect::from_center_size(
                pos2(tr_rect.right(), grip_mid_y),
                Vec2::new(5.0, (tr_rect.height() * 0.42).clamp(8.0, 18.0)),
            );
            clip_painter.rect_filled(
                grip_rect,
                CornerRadius::same(2),
                Color32::from_rgb(0xFF, 0x8A, 0x65),
            );
            if tr_w >= 34.0 && tr_rect.height() >= 20.0 {
                let tr_tag = format!(
                    "{} {:.1}s",
                    tr_in.kind.slug().replace('_', " "),
                    tr_in.duration_us as f64 / MICROS_PER_SEC as f64
                );
                clip_painter.text(
                    pos2(tr_rect.min.x + 4.0, tr_rect.max.y - 3.0),
                    egui::Align2::LEFT_BOTTOM,
                    tr_tag,
                    egui::FontId::proportional(9.0),
                    Color32::from_rgb(0xFF, 0xE6, 0xDC),
                );
            }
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

    // 3b. Golden keyframe span rail & interactive diamonds along bottom edge for animated clips
    if let Some(ref kf) = clip.keyframes
        && clip_rect.width() > 12.0
    {
        let kf_times = kf.unique_timestamps();
        let kf_color = Color32::from_rgb(0xFB, 0xBF, 0x24);
        let kf_y = clip_rect.max.y - 6.0;
        if kf_times.len() >= 2 {
            let x_first = clip_rect.min.x
                + ((kf_times[0].clamp(0, clip.duration_us) as f64 / MICROS_PER_SEC as f64)
                    * zoom as f64) as f32;
            let x_last = clip_rect.min.x
                + ((*kf_times.last().unwrap_or(&0).clamp(&0, &clip.duration_us) as f64
                    / MICROS_PER_SEC as f64)
                    * zoom as f64) as f32;
            clip_painter.line_segment(
                [pos2(x_first, kf_y), pos2(x_last, kf_y)],
                Stroke::new(1.25, Color32::from_rgba_unmultiplied(0xFB, 0xBF, 0x24, 125)),
            );
        }
        for t_local in kf_times {
            let x = clip_rect.min.x
                + ((t_local.clamp(0, clip.duration_us) as f64 / MICROS_PER_SEC as f64) * zoom as f64)
                    as f32;
            if x >= clip_vis.min.x - 5.0 && x <= clip_vis.max.x + 5.0 {
                let r = 3.8_f32;
                clip_painter.add(Shape::convex_polygon(
                    vec![
                        pos2(x, kf_y - r),
                        pos2(x + r, kf_y),
                        pos2(x, kf_y + r),
                        pos2(x - r, kf_y),
                    ],
                    kf_color,
                    Stroke::new(1.0, theme::BG_APP),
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

    // 5. Crisp selection / linked border (flush seams use subtle 1px cut hairline instead of double capsule borders)
    if is_selected {
        painter.rect_stroke(
            clip_rect,
            rounding,
            Stroke::new(1.5, Color32::WHITE),
            egui::StrokeKind::Inside,
        );
        // Subtle vermilion inner accent edge on top of clip
        painter.line_segment(
            [
                pos2(clip_rect.min.x + 2.0, clip_rect.min.y + 1.0),
                pos2(clip_rect.max.x - 2.0, clip_rect.min.y + 1.0),
            ],
            Stroke::new(1.5, theme::ACCENT),
        );
    } else if is_linked_highlight {
        painter.rect_stroke(
            clip_rect,
            rounding,
            Stroke::new(1.2, LINKED_BORDER_COLOR),
            egui::StrokeKind::Inside,
        );
    } else {
        let subtle = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28));
        if !touching_left && !touching_right {
            painter.rect_stroke(clip_rect, rounding, subtle, egui::StrokeKind::Inside);
        } else {
            // Paint top/bottom & non-touching outer edges; touching seam gets a single subtle hairline
            painter.line_segment([clip_rect.left_top(), clip_rect.right_top()], subtle);
            painter.line_segment([clip_rect.left_bottom(), clip_rect.right_bottom()], subtle);
            if !touching_left {
                painter.line_segment([clip_rect.left_top(), clip_rect.left_bottom()], subtle);
            } else {
                painter.line_segment(
                    [clip_rect.left_top(), clip_rect.left_bottom()],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 120)),
                );
            }
            if !touching_right {
                painter.line_segment([clip_rect.right_top(), clip_rect.right_bottom()], subtle);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_playhead_and_snap_overlay(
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

pub(super) fn handle_timeline_scroll_zoom(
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

pub(super) fn render_horizontal_scrollbar(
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

pub(super) fn paint_magic_ghost_clip(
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

pub(super) fn paint_thinking_placeholders(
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

pub(super) fn marker_tint_color(tint: MarkerTint) -> Color32 {
    let hex = tint.hex();
    Color32::from_rgb(
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
    )
}
