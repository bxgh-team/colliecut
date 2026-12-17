#[allow(unused_imports)]
use super::*;

#[derive(Clone, Copy)]
pub(super) enum TrackToggleKind {
    Hide,
    Mute,
    Solo,
    Lock,
}

pub(super) fn render_toolbar(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    lane_viewport_w: f32,
    actions: &mut UiActions,
) {
    let lang = state.lang;
    let voiceover_locked = !matches!(state.voiceover.phase, VoiceoverBarPhase::Idle);
    let can_edit = !voiceover_locked;
    let has_selection = !state.selected_clips.is_empty();
    let duration_us = state.active_project().duration_us();

    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), TOOLBAR_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            // Left: Select (V) / Blade (B) / Snap (N)
            ui.add_enabled_ui(can_edit, |ui| {
                let is_select = state.tool == EditTool::Select;
                if toolbar_toggle_btn(ui, tr(lang, TextKey::ToolSelect), is_select, false).clicked()
                {
                    state.tool = EditTool::Select;
                }
                if toolbar_toggle_btn(ui, tr(lang, TextKey::ToolBlade), !is_select, false).clicked()
                {
                    state.tool = EditTool::Blade;
                }

                // Snap (N) with vermilion indicator dot when active
                if toolbar_toggle_btn(ui, tr(lang, TextKey::SnapToggle), state.snap_enabled, true)
                    .clicked()
                {
                    state.snap_enabled = !state.snap_enabled;
                }
            });

            ui.separator();

            // Editing operations
            if toolbar_btn(ui, tr(lang, TextKey::SplitAtPlayhead), can_edit).clicked() {
                state.split_at_playhead();
            }
            if toolbar_btn(ui, tr(lang, TextKey::DeleteClips), can_edit && has_selection).clicked()
            {
                state.delete_selected(false);
            }
            if toolbar_btn(
                ui,
                tr(lang, TextKey::RippleDelete),
                can_edit && has_selection,
            )
            .clicked()
            {
                state.delete_selected(true);
            }
            if toolbar_btn(ui, tr(lang, TextKey::CloseGaps), can_edit).clicked() {
                state.close_gaps_for_selected_or_all();
            }
            if toolbar_btn(
                ui,
                tr(lang, TextKey::DetachAudio),
                can_edit && has_selection,
            )
            .clicked()
            {
                state.detach_audio_for_selected();
            }
            if toolbar_btn(
                ui,
                tr(lang, TextKey::DuplicateClips),
                can_edit && has_selection,
            )
            .clicked()
            {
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

                let vo_open = state.voiceover.open;
                let vo_recording =
                    matches!(state.voiceover.phase, VoiceoverBarPhase::Recording { .. });
                let rec_fill = if vo_recording {
                    Color32::from_rgb(0xC6, 0x28, 0x28)
                } else if vo_open {
                    Color32::from_rgb(0x4A, 0x1A, 0x1D)
                } else {
                    theme::BG_SURFACE
                };
                let rec_stroke = if vo_open {
                    Color32::from_rgb(0xE0, 0x3E, 0x3E)
                } else {
                    theme::BORDER
                };
                let rec_text_color = if vo_recording {
                    Color32::WHITE
                } else if vo_open {
                    Color32::from_rgb(0xFF, 0x80, 0x80)
                } else {
                    theme::TEXT_PRIMARY
                };
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("● {}", tr(lang, TextKey::RecordVoiceover)))
                                .size(11.0)
                                .color(rec_text_color),
                        )
                        .fill(rec_fill)
                        .stroke(Stroke::new(1.0, rec_stroke))
                        .min_size(Vec2::new(0.0, 22.0)),
                    )
                    .on_hover_text(tr(lang, TextKey::VoiceoverBarTitle))
                    .clicked()
                    && can_edit
                {
                    actions.toggle_voiceover_bar = true;
                }

                if toolbar_btn(ui, tr(lang, TextKey::AddAudioTrack), can_edit).clicked() {
                    state.commit_edit("Add Audio Track", |p| {
                        p.add_track(TrackKind::Audio);
                    });
                }
                if toolbar_btn(ui, tr(lang, TextKey::AddVideoTrack), can_edit).clicked() {
                    state.commit_edit("Add Video Track", |p| {
                        p.add_track(TrackKind::Video);
                    });
                }
                if toolbar_btn(ui, tr(lang, TextKey::AddTextTrack), can_edit).clicked() {
                    state.commit_edit("Add Subtitle Track", |p| {
                        p.add_track(TrackKind::Text);
                    });
                }
                if toolbar_btn(
                    ui,
                    &format!("Aa {}", tr(lang, TextKey::AddTextClip)),
                    can_edit,
                )
                .clicked()
                {
                    state.add_text_at_playhead();
                }
                let captions_on = state
                    .active_project()
                    .captions
                    .as_ref()
                    .is_some_and(|t| !t.hidden);
                ui.add_enabled_ui(can_edit, |ui| {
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
                });

                // BPM Beat Auto-Markers from active/first audio clip or asset
                let has_audio_for_bpm = state
                    .active_project()
                    .clips
                    .iter()
                    .any(|c| c.kind == ClipKind::Audio && c.asset_id.is_some());
                if toolbar_btn(
                    ui,
                    tr(lang, TextKey::BeatMarkersBtn),
                    can_edit && has_audio_for_bpm,
                )
                .clicked()
                {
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
                        can_edit,
                    )
                    .clicked()
                {
                    state.editing_marker_id = None;
                    state.editing_marker_name.clear();
                    state.review_editing_pin_id = None;
                    state.review_editing_buf.clear();
                    state.commit_edit("Clear All Markers", |p| {
                        p.markers.clear();
                    });
                }
            });
        },
    );
}

pub(super) fn toolbar_toggle_btn(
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

pub(super) fn toolbar_btn(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(11.0))
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .min_size(Vec2::new(0.0, 22.0)),
    )
}

pub(super) fn compact_icon_btn(ui: &mut egui::Ui, glyph: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(glyph).monospace().size(12.0))
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .min_size(Vec2::new(22.0, 22.0)),
    )
}

pub(super) fn paint_ruler_corner(
    ui: &egui::Ui,
    rect: Rect,
    t_count: usize,
    v_count: usize,
    a_count: usize,
) {
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, theme::BG_PANEL);
    let summary = if t_count > 0 {
        format!("{t_count}T / {v_count}V / {a_count}A")
    } else {
        format!("{v_count}V / {a_count}A")
    };
    painter.text(
        pos2(rect.min.x + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        summary,
        FontId::monospace(10.0),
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
pub(super) fn render_ruler(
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
    let voiceover_locked = !matches!(state.voiceover.phase, VoiceoverBarPhase::Idle);

    let ruler_resp = ui.interact(
        ruler_rect,
        ui.make_persistent_id("timeline_ruler"),
        if voiceover_locked {
            Sense::hover()
        } else {
            Sense::click_and_drag()
        },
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
        if !voiceover_locked
            && let Some(pos) = interact_pos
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

    // Ruler scrubbing (primary button only; deduplicates stationary pointer seeks; locked during voiceover)
    if voiceover_locked {
        state.is_scrubbing = false;
        return;
    }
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

fn render_track_label_or_rename(
    ui: &mut egui::Ui,
    row: &LaneRowMeta,
    state: &mut EditorState,
    label_color: Color32,
    btns_w: f32,
    allow_rename: bool,
    deferred_rename: &mut Option<(TrackId, Option<String>)>,
) -> bool {
    let lang = state.lang;
    let is_renaming =
        allow_rename && state.renaming_track_id.as_ref() == Some(&row.track.id);

    if is_renaming {
        ui.label(
            RichText::new(&row.label)
                .monospace()
                .strong()
                .size(11.0)
                .color(label_color),
        );
        let edit_w = ui.available_width().max(48.0);
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.renaming_track_buf)
                .id(ui.make_persistent_id(("track_rename_input", &row.track.id)))
                .desired_width(edit_w)
                .font(FontId::proportional(11.0))
                .hint_text(tr(lang, TextKey::TrackRenameHint)),
        );
        let just_requested_focus = state.renaming_track_focus;
        if state.renaming_track_focus {
            resp.request_focus();
            state.renaming_track_focus = false;
        }
        let escape = (resp.has_focus() || resp.lost_focus())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let enter = !escape
            && (resp.has_focus() || resp.lost_focus())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        if escape {
            state.clear_track_rename_state();
        } else if !just_requested_focus && (enter || resp.lost_focus()) {
            *deferred_rename = Some((row.track.id.clone(), Some(state.renaming_track_buf.clone())));
            state.clear_track_rename_state();
        }
        return true;
    }

    let label_w = (ui.available_width() - btns_w).max(24.0);
    let display_text = match row.track.name.as_deref() {
        Some(custom) if !custom.is_empty() => format!("{} {custom}", row.label),
        _ => row.label.clone(),
    };
    let full_name = match row.track.name.as_deref() {
        Some(custom) if !custom.is_empty() => format!("{} · {custom}", row.label),
        _ => row.label.clone(),
    };
    let tooltip = if allow_rename {
        format!("{full_name}\n{}", tr(lang, TextKey::TrackDoubleClickRenameTip))
    } else {
        full_name
    };

    let label_resp = ui
        .allocate_ui_with_layout(
            Vec2::new(label_w, 18.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_max_width(label_w);
                ui.add(
                    egui::Label::new(
                        RichText::new(display_text)
                            .monospace()
                            .strong()
                            .size(11.0)
                            .color(label_color),
                    )
                    .truncate()
                    .sense(if allow_rename {
                        Sense::click()
                    } else {
                        Sense::hover()
                    }),
                )
            },
        )
        .inner
        .on_hover_text(tooltip);

    if allow_rename && label_resp.double_clicked() {
        state.renaming_track_id = Some(row.track.id.clone());
        state.renaming_track_buf = row.track.name.clone().unwrap_or_default();
        state.renaming_track_focus = true;
        ui.ctx().request_repaint();
    }

    false
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_track_header(
    ui: &mut egui::Ui,
    rect: Rect,
    row: &LaneRowMeta,
    state: &mut EditorState,
    allow_rename: bool,
    deferred_toggle: &mut Option<(TrackId, TrackToggleKind)>,
    deferred_remove: &mut Option<TrackId>,
    deferred_rename: &mut Option<(TrackId, Option<String>)>,
) {
    let lang = state.lang;
    let voiceover_locked = !matches!(state.voiceover.phase, VoiceoverBarPhase::Idle);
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
        TrackKind::Text => {
            let btns_count = 2 + usize::from(row.can_remove);
            let btns_w = (btns_count as f32) * 19.0 + ((btns_count - 1) as f32) * 3.0 + 4.0;
            let label_color = if row.track.hidden {
                theme::TEXT_MUTED
            } else {
                Color32::from_rgb(0xE8, 0xB8, 0x6D)
            };
            child.horizontal(|ui| {
                let renaming = render_track_label_or_rename(
                    ui,
                    row,
                    state,
                    label_color,
                    btns_w,
                    allow_rename,
                    deferred_rename,
                );
                if !renaming {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if voiceover_locked {
                            ui.disable();
                        }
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
                            *deferred_toggle =
                                Some((row.track.id.clone(), TrackToggleKind::Lock));
                        }
                        if header_tiny_btn(
                            ui,
                            if row.track.hidden { "—" } else { "◉" },
                            row.track.hidden,
                            tr(lang, TextKey::TrackHide),
                        )
                        .clicked()
                        {
                            *deferred_toggle =
                                Some((row.track.id.clone(), TrackToggleKind::Hide));
                        }
                    });
                }
            });
        }
        TrackKind::Video => {
            let btns_count = 2 + usize::from(row.can_remove);
            let btns_w = (btns_count as f32) * 19.0 + ((btns_count - 1) as f32) * 3.0 + 4.0;
            let label_color = if row.track.hidden {
                theme::TEXT_MUTED
            } else {
                theme::TEXT_PRIMARY
            };
            child.horizontal(|ui| {
                let renaming = render_track_label_or_rename(
                    ui,
                    row,
                    state,
                    label_color,
                    btns_w,
                    allow_rename,
                    deferred_rename,
                );
                if !renaming {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if voiceover_locked {
                            ui.disable();
                        }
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
                            *deferred_toggle =
                                Some((row.track.id.clone(), TrackToggleKind::Lock));
                        }
                        if header_tiny_btn(
                            ui,
                            if row.track.hidden { "—" } else { "◉" },
                            row.track.hidden,
                            tr(lang, TextKey::TrackHide),
                        )
                        .clicked()
                        {
                            *deferred_toggle =
                                Some((row.track.id.clone(), TrackToggleKind::Hide));
                        }
                    });
                }
            });
        }
        TrackKind::Audio => {
            let btns_count = 3 + usize::from(row.can_remove);
            let btns_w = (btns_count as f32) * 19.0 + ((btns_count - 1) as f32) * 2.0 + 4.0;
            let label_color = if row.track.muted {
                theme::TEXT_MUTED
            } else {
                theme::TEXT_PRIMARY
            };
            child.horizontal(|ui| {
                let renaming = render_track_label_or_rename(
                    ui,
                    row,
                    state,
                    label_color,
                    btns_w,
                    allow_rename,
                    deferred_rename,
                );
                if !renaming {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if voiceover_locked {
                            ui.disable();
                        }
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
                            *deferred_toggle =
                                Some((row.track.id.clone(), TrackToggleKind::Lock));
                        }
                        if header_tiny_btn(
                            ui,
                            "S",
                            row.track.solo,
                            tr(lang, TextKey::TrackSolo),
                        )
                        .clicked()
                        {
                            *deferred_toggle =
                                Some((row.track.id.clone(), TrackToggleKind::Solo));
                        }
                        if header_tiny_btn(
                            ui,
                            "M",
                            row.track.muted,
                            tr(lang, TextKey::TrackMute),
                        )
                        .clicked()
                        {
                            *deferred_toggle =
                                Some((row.track.id.clone(), TrackToggleKind::Mute));
                        }
                    });
                }
            });

            // Compact Gain dB DragValue with clean drag coalescing
            child.horizontal(|ui| {
                if voiceover_locked {
                    ui.disable();
                }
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

pub(super) fn header_tiny_btn(ui: &mut egui::Ui, label: &str, active: bool, tip: &str) -> egui::Response {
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

