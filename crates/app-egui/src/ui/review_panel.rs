use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use project_model::{ClipKind, MarkerTint};

use crate::i18n::{Lang, TextKey, tr};
use crate::state::{EditorState, LeftPanelTab, ReviewPinFilter};
use crate::theme;
use crate::ui::UiActions;

/// Default & minimum outer width (px) of the Left Dock (`Media / FX / Sub / Review`).
pub const LEFT_DOCK_DEFAULT_WIDTH: f32 = 272.0;
pub const LEFT_DOCK_MIN_WIDTH: f32 = 256.0;
pub const LEFT_DOCK_INNER_MARGIN: i8 = 10;

/// Renders the compact 4-tab Left Dock header (`Media` / `FX` / `Sub(N)` / `Review(N)`)
/// using tight horizontal padding so all 4 tabs fit strictly within [`LEFT_DOCK_MIN_WIDTH`]
/// even with double/triple-digit badge counts.
pub fn show_left_dock_tabs(ui: &mut egui::Ui, state: &mut EditorState) {
    let sub_count = state
        .active_project()
        .clips
        .iter()
        .filter(|c| c.kind == ClipKind::Text)
        .count();
    let open_pin_count = state.open_review_pin_count();
    let lang = state.lang;
    let zh = lang == Lang::ZhCn;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.spacing_mut().button_padding = Vec2::new(2.0, 3.0);
        let avail = ui.available_width();
        let tab_w = ((avail - 6.0) / 4.0).max(36.0);
        let media_active = state.left_panel_tab == LeftPanelTab::Media;
        let fx_active = state.left_panel_tab == LeftPanelTab::Effects;
        let sub_active = state.left_panel_tab == LeftPanelTab::Subtitles;
        let review_active = state.left_panel_tab == LeftPanelTab::Review;

        if ui
            .add(
                egui::Button::new(
                    RichText::new(if zh { "素材" } else { "Media" })
                        .size(10.0)
                        .color(if media_active {
                            Color32::WHITE
                        } else {
                            theme::TEXT_MUTED
                        }),
                )
                .min_size(Vec2::new(tab_w, 24.0))
                .fill(if media_active {
                    theme::ACCENT
                } else {
                    theme::BG_SURFACE
                })
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(5)),
            )
            .clicked()
        {
            state.flush_pending_edits();
            state.left_panel_tab = LeftPanelTab::Media;
        }

        if ui
            .add(
                egui::Button::new(
                    RichText::new(if zh { "特效" } else { "FX" })
                        .size(10.0)
                        .color(if fx_active {
                            Color32::WHITE
                        } else {
                            theme::TEXT_MUTED
                        }),
                )
                .min_size(Vec2::new(tab_w, 24.0))
                .fill(if fx_active {
                    theme::ACCENT
                } else {
                    theme::BG_SURFACE
                })
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(5)),
            )
            .clicked()
        {
            state.flush_pending_edits();
            state.left_panel_tab = LeftPanelTab::Effects;
        }

        let sub_label = if zh {
            if sub_count > 0 {
                format!("字幕({sub_count})")
            } else {
                "字幕".to_string()
            }
        } else if sub_count > 0 {
            format!("Sub({sub_count})")
        } else {
            "Sub".to_string()
        };
        if ui
            .add(
                egui::Button::new(RichText::new(sub_label).size(10.0).color(if sub_active {
                    Color32::WHITE
                } else {
                    theme::TEXT_MUTED
                }))
                .min_size(Vec2::new(tab_w, 24.0))
                .fill(if sub_active {
                    theme::ACCENT
                } else {
                    theme::BG_SURFACE
                })
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(5)),
            )
            .clicked()
        {
            state.flush_pending_edits();
            state.left_panel_tab = LeftPanelTab::Subtitles;
        }

        let review_label = if zh {
            if open_pin_count > 0 {
                format!("AI批注({open_pin_count})")
            } else {
                tr(lang, TextKey::ReviewTabLabel).to_string()
            }
        } else if open_pin_count > 0 {
            format!("AI({open_pin_count})")
        } else {
            tr(lang, TextKey::ReviewTabLabel).to_string()
        };
        if ui
            .add(
                egui::Button::new(RichText::new(review_label).size(10.0).color(
                    if review_active {
                        Color32::WHITE
                    } else if open_pin_count > 0 {
                        Color32::from_rgb(255, 210, 64)
                    } else {
                        theme::TEXT_MUTED
                    },
                ))
                .min_size(Vec2::new(tab_w, 24.0))
                .fill(if review_active {
                    theme::ACCENT
                } else {
                    theme::BG_SURFACE
                })
                .stroke(Stroke::new(
                    1.0,
                    if !review_active && open_pin_count > 0 {
                        Color32::from_rgb(175, 138, 42)
                    } else {
                        theme::BORDER
                    },
                ))
                .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text(tr(lang, TextKey::ReviewTabTooltip))
            .clicked()
        {
            state.flush_pending_edits();
            state.left_panel_tab = LeftPanelTab::Review;
        }
    });
}

fn tint_color(tint: MarkerTint) -> Color32 {
    let rgb = tint.hex();
    Color32::from_rgb(
        ((rgb >> 16) & 0xFF) as u8,
        ((rgb >> 8) & 0xFF) as u8,
        (rgb & 0xFF) as u8,
    )
}

fn tint_label(lang: Lang, tint: MarkerTint) -> &'static str {
    match tint {
        MarkerTint::Red => tr(lang, TextKey::ReviewTintIssue),
        MarkerTint::Yellow => tr(lang, TextKey::ReviewTintNote),
        MarkerTint::Green => tr(lang, TextKey::ReviewTintResolved),
        _ => tr(lang, TextKey::ReviewTintNote),
    }
}

/// Renders the Left Dock frame-by-frame Review Pins panel:
/// - Playhead timecode + frame index composer with Red/Yellow/Green tint selector and Enter-to-add
/// - Filter pills (`All` / `Open` / `Resolved`)
/// - Chronological pin list with click-to-seek, resolve toggle, inline note editing, and delete (all Undoable)
/// - Export action bar (Copy Markdown with JPEG frame snapshots + Export `.review.json`)
pub fn show(ui: &mut egui::Ui, state: &mut EditorState, actions: &mut UiActions) {
    let lang = state.lang;
    let fps = state.active_project().fps;
    let cur_tc = EditorState::format_timecode(state.playhead_us, fps);
    let cur_frame = EditorState::frame_index_at(state.playhead_us, fps);

    // 1. Composer card at current playhead
    egui::Frame::new()
        .fill(theme::BG_SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            // Header: current playhead TC + frame badge + severity tint dots
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new(&cur_tc)
                        .monospace()
                        .strong()
                        .size(11.0)
                        .color(Color32::from_rgb(255, 210, 64)),
                );
                ui.label(
                    RichText::new(format!("#{cur_frame}"))
                        .monospace()
                        .size(9.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding = Vec2::new(2.0, 1.0);
                    for tint in [MarkerTint::Green, MarkerTint::Yellow, MarkerTint::Red] {
                        let active = state.review_pin_tint == tint;
                        let col = tint_color(tint);
                        let btn = egui::Button::new(RichText::new("●").size(10.5).color(col))
                            .fill(if active {
                                theme::BG_ELEVATED
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if active {
                                Stroke::new(1.0, col)
                            } else {
                                Stroke::new(1.0, theme::BORDER)
                            })
                            .corner_radius(CornerRadius::same(4))
                            .min_size(Vec2::new(18.0, 18.0));
                        if ui
                            .add(btn)
                            .on_hover_text(tint_label(lang, tint))
                            .clicked()
                        {
                            state.review_pin_tint = tint;
                        }
                    }
                });
            });

            ui.add_space(5.0);

            // Input + Add Pin button
            let mut submit_pin = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
                let btn_w = 50.0;
                let input_w = (ui.available_width() - btn_w - 14.0).max(60.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.review_pin_draft)
                        .id(egui::Id::new("review_panel_composer_input"))
                        .desired_width(input_w)
                        .hint_text(tr(lang, TextKey::ReviewPinHint)),
                );
                if state.review_focus_input {
                    resp.request_focus();
                    state.review_focus_input = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit_pin = true;
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::ReviewPinAddBtn))
                                .size(10.5)
                                .color(Color32::WHITE),
                        )
                        .fill(theme::ACCENT)
                        .corner_radius(CornerRadius::same(4))
                        .min_size(Vec2::new(btn_w, 22.0)),
                    )
                    .clicked()
                {
                    submit_pin = true;
                }
            });

            if submit_pin {
                let note = state.review_pin_draft.clone();
                let tint = state.review_pin_tint;
                state.add_review_pin_at_playhead_with_tint(&note, tint);
                state.review_pin_draft.clear();
                state.set_status(if lang == Lang::ZhCn {
                    format!("已在 {cur_tc} (#{cur_frame}) 添加审片批注")
                } else {
                    format!("Added review pin at {cur_tc} (#{cur_frame})")
                });
            }
        });

    ui.add_space(6.0);

    // 2. Collect sorted pins & counts
    let mut markers = state.active_project().markers.clone();
    markers.sort_by(|a, b| a.time_us.cmp(&b.time_us).then_with(|| a.id.as_str().cmp(b.id.as_str())));
    let total_count = markers.len();
    let resolved_count = markers
        .iter()
        .filter(|m| EditorState::is_marker_resolved(m.tint))
        .count();
    let open_count = total_count.saturating_sub(resolved_count);

    // 3. Filter bar: All / Open / Resolved
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.spacing_mut().button_padding = Vec2::new(3.0, 2.0);
        let pill_w = ((ui.available_width() - 6.0) / 3.0).max(48.0);
        for (filter, label, count) in [
            (
                ReviewPinFilter::All,
                tr(lang, TextKey::ReviewFilterAll),
                total_count,
            ),
            (
                ReviewPinFilter::Open,
                tr(lang, TextKey::ReviewFilterOpen),
                open_count,
            ),
            (
                ReviewPinFilter::Resolved,
                tr(lang, TextKey::ReviewFilterResolved),
                resolved_count,
            ),
        ] {
            let active = state.review_filter == filter;
            let text = format!("{label}({count})");
            if ui
                .add(
                    egui::Button::new(RichText::new(text).size(10.0).color(if active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_PRIMARY
                    }))
                    .fill(if active {
                        theme::ACCENT
                    } else {
                        theme::BG_SURFACE
                    })
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(4))
                    .min_size(Vec2::new(pill_w, 22.0)),
                )
                .clicked()
            {
                state.review_filter = filter;
            }
        }
    });

    ui.add_space(6.0);

    // 4. Export bar (Copy Markdown with JPEG snapshots + Export .review.json)
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
        let btn_w = ((ui.available_width() - 4.0) * 0.5).max(76.0);
        let has_pins = total_count > 0;
        if ui
            .add_enabled(
                has_pins,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::ReviewPinCopyBtn))
                        .size(10.5)
                        .color(if has_pins {
                            Color32::from_rgb(255, 210, 64)
                        } else {
                            theme::TEXT_MUTED
                        }),
                )
                .fill(if has_pins {
                    Color32::from_rgb(44, 38, 22)
                } else {
                    theme::BG_SURFACE
                })
                .stroke(Stroke::new(
                    1.0,
                    if has_pins {
                        Color32::from_rgb(175, 138, 42)
                    } else {
                        theme::BORDER
                    },
                ))
                .corner_radius(CornerRadius::same(4))
                .min_size(Vec2::new(btn_w, 24.0)),
            )
            .clicked()
        {
            let proj_dir = state.project_dir().map(std::path::Path::to_path_buf);
            let md = EditorState::export_review_pins_markdown_with_snapshots(
                state.active_project(),
                proj_dir.as_deref(),
            );
            ui.ctx().copy_text(md);
            state.set_status(match (lang, proj_dir.is_some()) {
                (Lang::ZhCn, true) => {
                    format!("已复制 {total_count} 条审片批注（含截图路径与镜头文件名），可直接粘贴给 AI 返工")
                }
                (Lang::ZhCn, false) => {
                    format!("已复制 {total_count} 条审片批注（未保存工程，未生成帧截图），可直接粘贴给 AI 返工")
                }
                (Lang::En, true) => {
                    format!("Copied {total_count} review pins (with frame snapshots) for AI Agent")
                }
                (Lang::En, false) => {
                    format!("Copied {total_count} review pins (save project to include frame snapshots) for AI Agent")
                }
            });
        }

        if ui
            .add_enabled(
                has_pins,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::ReviewPinExportJsonBtn))
                        .size(10.5)
                        .color(if has_pins {
                            theme::TEXT_PRIMARY
                        } else {
                            theme::TEXT_MUTED
                        }),
                )
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(4))
                .min_size(Vec2::new(btn_w, 24.0)),
            )
            .clicked()
        {
            let json_str = EditorState::export_review_pins_json(state.active_project());
            let out_path = state.default_review_pins_path();
            match std::fs::write(&out_path, json_str.as_bytes()) {
                Ok(()) => state.set_status(if lang == Lang::ZhCn {
                    format!("已导出审片批注：{}", out_path.display())
                } else {
                    format!("Exported review pins: {}", out_path.display())
                }),
                Err(err) => state.set_status(format!("Export review JSON failed: {err}")),
            }
        }
    });

    ui.add_space(6.0);
    ui.separator();
    ui.add_space(4.0);

    // 5. Filtered chronological pin list
    let filtered: Vec<_> = markers
        .into_iter()
        .filter(|m| match state.review_filter {
            ReviewPinFilter::All => true,
            ReviewPinFilter::Open => !EditorState::is_marker_resolved(m.tint),
            ReviewPinFilter::Resolved => EditorState::is_marker_resolved(m.tint),
        })
        .collect();

    if total_count == 0 {
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr(lang, TextKey::ReviewPinEmptyHint))
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    if filtered.is_empty() {
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr(lang, TextKey::ReviewPinFilterEmpty))
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    // Snapshot active-clip context strings for each visible pin before mutating state
    let clip_contexts: Vec<String> = {
        let proj = state.active_project();
        let dur_us = proj.duration_us().max(0);
        filtered
            .iter()
            .map(|m| {
                let descs: Vec<String> = proj
                    .clips
                    .iter()
                    .filter(|c| {
                        let end_us = c.end_us();
                        m.time_us >= c.start_us
                            && (m.time_us < end_us
                                || (m.time_us == dur_us && end_us == dur_us && c.duration_us > 0))
                    })
                    .take(2)
                    .map(|c| {
                        let trk = proj
                            .track_label(&c.track_id)
                            .unwrap_or_else(|| "?".to_string());
                        let name = match c.kind {
                            ClipKind::Text => {
                                let t = c.text.text.trim();
                                if t.is_empty() {
                                    "Text".to_string()
                                } else {
                                    t.chars().take(16).collect()
                                }
                            }
                            _ => proj.clip_name(c),
                        };
                        format!("{trk}:{name}")
                    })
                    .collect();
                descs.join(" · ")
            })
            .collect()
    };

    egui::ScrollArea::vertical()
        .id_salt("review_pins_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for (idx, m) in filtered.iter().enumerate() {
                let resolved = EditorState::is_marker_resolved(m.tint);
                let col = tint_color(m.tint);
                let tc = EditorState::format_timecode(m.time_us, fps);
                let frame_idx = EditorState::frame_index_at(m.time_us, fps);
                let at_playhead = (state.playhead_us - m.time_us).abs() <= 20_000;
                let border_col = if at_playhead {
                    theme::ACCENT
                } else {
                    theme::BORDER
                };

                egui::Frame::new()
                    .fill(if resolved {
                        theme::BG_PANEL
                    } else {
                        theme::BG_SURFACE
                    })
                    .stroke(Stroke::new(1.0, border_col))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(6, 5))
                    .show(ui, |ui| {
                        // Top row: tint dot, clickable timecode + frame, right-aligned resolve / edit / delete
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
                            ui.label(RichText::new("●").size(10.0).color(col));

                            let tc_text = format!("{tc} #{frame_idx}");
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tc_text)
                                            .monospace()
                                            .size(10.0)
                                            .color(if resolved {
                                                theme::TEXT_MUTED
                                            } else {
                                                Color32::from_rgb(255, 210, 64)
                                            }),
                                    )
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER))
                                    .corner_radius(CornerRadius::same(4))
                                    .min_size(Vec2::new(0.0, 19.0)),
                                )
                                .on_hover_text(tr(lang, TextKey::ReviewPinSeekTooltip))
                                .clicked()
                            {
                                state.playhead_us = m.time_us;
                                actions.seek_to_us = Some(m.time_us);
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 1.0;
                                ui.spacing_mut().button_padding = Vec2::new(2.0, 1.0);
                                // Delete button
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("×")
                                                .size(11.0)
                                                .color(theme::TEXT_MUTED),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(Vec2::new(18.0, 18.0)),
                                    )
                                    .on_hover_text(tr(lang, TextKey::ReviewPinDeleteTooltip))
                                    .clicked()
                                {
                                    state.delete_review_pin(&m.id);
                                }

                                // Inline edit toggle button
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("✎")
                                                .size(10.0)
                                                .color(theme::TEXT_MUTED),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(Vec2::new(18.0, 18.0)),
                                    )
                                    .on_hover_text(tr(lang, TextKey::ReviewPinEditTooltip))
                                    .clicked()
                                {
                                    state.review_editing_pin_id = Some(m.id.clone());
                                    state.review_editing_buf = m.name.clone();
                                    state.review_editing_focus = true;
                                    ui.ctx().request_repaint();
                                }

                                // Resolve / Reopen toggle button
                                let (res_glyph, res_col, res_tip) = if resolved {
                                    (
                                        "✓",
                                        tint_color(MarkerTint::Green),
                                        tr(lang, TextKey::ReviewPinReopen),
                                    )
                                } else {
                                    (
                                        "○",
                                        theme::TEXT_PRIMARY,
                                        tr(lang, TextKey::ReviewPinMarkResolved),
                                    )
                                };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(res_glyph).size(10.5).color(res_col),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(Vec2::new(18.0, 18.0)),
                                    )
                                    .on_hover_text(res_tip)
                                    .clicked()
                                {
                                    state.toggle_review_pin_resolved(&m.id);
                                }
                            });
                        });

                        ui.add_space(3.0);

                        // Body: inline editor or clickable note label
                        let is_editing = state.review_editing_pin_id.as_ref() == Some(&m.id);
                        if is_editing {
                            let any_modal_open = state.help_modal_open
                                || state.export_modal_open
                                || state.settings_modal_open
                                || state.tts_modal_open
                                || state.plugins_modal_open
                                || state.update_modal_open
                                || state.magic_show_active;
                            let mut save_edit = false;
                            let mut cancel_edit = false;
                            let edit_resp = ui.add(
                                egui::TextEdit::singleline(&mut state.review_editing_buf)
                                    .id(egui::Id::new(("review_pin_edit", m.id.as_str())))
                                    .desired_width((ui.available_width() - 8.0).max(60.0)),
                            );
                            if state.review_editing_focus {
                                if !any_modal_open {
                                    edit_resp.request_focus();
                                    ui.ctx().request_repaint();
                                }
                                state.review_editing_focus = false;
                            }
                            let has_or_lost = edit_resp.has_focus() || edit_resp.lost_focus();
                            if !any_modal_open
                                && has_or_lost
                                && ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                })
                            {
                                cancel_edit = true;
                            } else if !any_modal_open
                                && has_or_lost
                                && ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                                })
                            {
                                save_edit = true;
                            }
                            ui.add_space(3.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(tr(lang, TextKey::ReviewPinSaveBtn))
                                                .size(10.0)
                                                .color(Color32::WHITE),
                                        )
                                        .fill(theme::ACCENT)
                                        .corner_radius(CornerRadius::same(4)),
                                    )
                                    .clicked()
                                {
                                    save_edit = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(tr(lang, TextKey::ReviewPinCancelBtn))
                                                .size(10.0)
                                                .color(theme::TEXT_PRIMARY),
                                        )
                                        .fill(theme::BG_ELEVATED)
                                        .stroke(Stroke::new(1.0, theme::BORDER))
                                        .corner_radius(CornerRadius::same(4)),
                                    )
                                    .clicked()
                                {
                                    cancel_edit = true;
                                }
                            });
                            if save_edit {
                                let updated = state.review_editing_buf.clone();
                                state.update_review_pin_note(&m.id, &updated);
                                state.review_editing_pin_id = None;
                                state.review_editing_buf.clear();
                                state.review_editing_focus = false;
                            } else if cancel_edit {
                                state.review_editing_pin_id = None;
                                state.review_editing_buf.clear();
                                state.review_editing_focus = false;
                            }
                        } else {
                            let mut note_rt = RichText::new(m.name.trim()).size(11.5).color(
                                if resolved {
                                    theme::TEXT_MUTED
                                } else {
                                    theme::TEXT_PRIMARY
                                },
                            );
                            if resolved {
                                note_rt = note_rt.strikethrough();
                            }
                            let note_resp = ui.add(
                                egui::Label::new(note_rt)
                                    .wrap()
                                    .sense(egui::Sense::click()),
                            );
                            if note_resp.double_clicked() {
                                state.review_editing_pin_id = Some(m.id.clone());
                                state.review_editing_buf = m.name.clone();
                                state.review_editing_focus = true;
                                ui.ctx().request_repaint();
                            } else if note_resp.clicked() {
                                state.playhead_us = m.time_us;
                                actions.seek_to_us = Some(m.time_us);
                            }
                        }

                        // Subtle active clip context subtitle if overlapping any clip
                        if let Some(ctx_str) = clip_contexts.get(idx)
                            && !ctx_str.is_empty()
                        {
                            ui.add_space(2.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(ctx_str)
                                        .size(9.5)
                                        .color(theme::TEXT_MUTED),
                                )
                                .wrap(),
                            );
                        }
                    });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;
    use crate::state::{LeftPanelTab, ReviewPinFilter};
    use egui::{Pos2, Rect, Vec2};
    use project_model::{MarkerTint, Project, ProjectHistory, time::FrameRate};

    fn render_panel_once(state: &mut EditorState) -> (egui::FullOutput, UiActions) {
        let ctx = egui::Context::default();
        let mut actions = UiActions::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, 640.0))),
            ..Default::default()
        };
        let out = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show(ui, state, &mut actions);
            });
        });
        (out, actions)
    }

    #[test]
    fn review_panel_renders_and_filters_pins_bilingually() {
        for lang in [Lang::ZhCn, Lang::En] {
            let mut proj = Project::new("Review Panel UI Test");
            proj.fps = FrameRate { num: 30, den: 1 };
            let mut state = EditorState::new();
            state.history = ProjectHistory::new(proj);
            state.lang = lang;
            state.left_panel_tab = LeftPanelTab::Review;
            state.playhead_us = 1_500_000;
            state.review_focus_input = true;

            // 1. Empty state renders widgets and consumes review_focus_input
            let (empty_out, _) = render_panel_once(&mut state);
            assert!(
                !state.review_focus_input,
                "review_panel::show must consume review_focus_input after focusing input ({lang:?})"
            );
            assert!(
                !empty_out.shapes.is_empty(),
                "empty review panel should draw composer and empty hint ({lang:?})"
            );

            // 2. Populate Red, Yellow, and Green pins
            state.commit_project_edit("Seed Pins", |p| {
                p.add_marker(500_000, "Fix framing", MarkerTint::Red);
                p.add_marker(1_500_000, "Soften BGM", MarkerTint::Yellow);
                p.add_marker(2_500_000, "Logo removed", MarkerTint::Green);
            });
            assert_eq!(state.open_review_pin_count(), 2);

            // All filter shows all 3 pins
            state.review_filter = ReviewPinFilter::All;
            let (all_out, _) = render_panel_once(&mut state);
            let all_shapes = all_out.shapes.len();

            // Open filter hides the Green resolved pin (fewer shapes than All)
            state.review_filter = ReviewPinFilter::Open;
            let (open_out, _) = render_panel_once(&mut state);
            let open_shapes = open_out.shapes.len();

            // Resolved filter shows only the Green pin (fewer shapes than Open)
            state.review_filter = ReviewPinFilter::Resolved;
            let (resolved_out, _) = render_panel_once(&mut state);
            let resolved_shapes = resolved_out.shapes.len();

            assert!(
                all_shapes > open_shapes && open_shapes > resolved_shapes,
                "filter switching should change rendered pin cards (All={all_shapes}, Open={open_shapes}, Resolved={resolved_shapes}, lang={lang:?})"
            );

            // 3. Verify resolve toggle, note update, and delete are atomic Undoable edits
            let first_id = state.active_project().markers[0].id.clone();
            assert!(state.toggle_review_pin_resolved(&first_id));
            assert_eq!(state.open_review_pin_count(), 1);
            assert!(state.undo());
            assert_eq!(state.open_review_pin_count(), 2);

            assert!(state.update_review_pin_note(&first_id, "Tighten opening cut"));
            assert_eq!(state.active_project().markers[0].name, "Tighten opening cut");
            assert!(state.undo());
            assert_eq!(state.active_project().markers[0].name, "Fix framing");

            assert!(state.delete_review_pin(&first_id));
            assert_eq!(state.active_project().markers.len(), 2);
            assert!(state.undo());
            assert_eq!(state.active_project().markers.len(), 3);
        }
    }

    #[test]
    fn left_dock_tabs_and_review_panel_never_overflow_at_min_width_bilingually() {
        let min_inner_w = LEFT_DOCK_MIN_WIDTH - (LEFT_DOCK_INNER_MARGIN as f32) * 2.0;
        let panel_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(min_inner_w, 640.0));

        for lang in [Lang::ZhCn, Lang::En] {
            let mut proj = Project::new("Narrow Dock Overflow Test");
            proj.fps = FrameRate { num: 30, den: 1 };
            let t1 = proj.add_track(project_model::TrackKind::Text);
            // Seed 120 subtitle clips so `Sub(120)` / `字幕(120)` tests triple-digit tab badge
            for i in 0..120 {
                let mut tc = project_model::Clip::new(
                    t1.clone(),
                    ClipKind::Text,
                    None,
                    (i as i64) * 500_000,
                    400_000,
                );
                tc.text.text = format!("Sub {i}");
                proj.clips.push(tc);
            }
            // Seed 12 open + 12 resolved pins with 5-digit frame indices (#12345..#22649)
            for i in 0..12 {
                // 411.5s * 30fps = 12345 frames; 754.967s * 30fps = 22649 frames
                let t_open = 411_500_000 + (i as i64) * 1_000_000;
                let t_res = 754_966_667 + (i as i64) * 1_000_000;
                proj.add_marker(t_open, format!("Tighten pacing #{i}"), MarkerTint::Red);
                proj.add_marker(t_res, format!("Fixed framing #{i}"), MarkerTint::Green);
            }

            let mut state = EditorState::new();
            state.history = ProjectHistory::new(proj);
            state.lang = lang;
            state.left_panel_tab = LeftPanelTab::Review;
            state.playhead_us = 754_966_667; // 00:12:34:29 #22649
            assert_eq!(EditorState::frame_index_at(state.playhead_us, FrameRate { num: 30, den: 1 }), 22649);
            assert_eq!(state.open_review_pin_count(), 12);
            // Also exercise inline note editor on the first pin to ensure edit mode fits too
            state.review_editing_pin_id = Some(state.active_project().markers[0].id.clone());
            state.review_editing_buf = "Inline edit check".to_string();

            let ctx = egui::Context::default();
            // Use real production Editroom theme (`button_padding = (8, 4)`, OS CJK font)
            theme::configure_fonts_and_style(&ctx);

            let mut actions = UiActions::default();
            let mut observed_tabs_max_x = 0.0_f32;
            let mut observed_panel_max_x = 0.0_f32;
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(min_inner_w, 640.0))),
                ..Default::default()
            };
            let _ = ctx.run(raw_input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let tabs_resp = ui.scope(|ui| {
                            show_left_dock_tabs(ui, &mut state);
                        });
                        observed_tabs_max_x = tabs_resp.response.rect.max.x;
                        ui.add_space(6.0);
                        show(ui, &mut state, &mut actions);
                        observed_panel_max_x = ui.min_rect().max.x;
                    });
            });

            assert!(
                observed_tabs_max_x <= panel_rect.max.x + 1.0,
                "4-tab Left Dock header overflowed min inner width ({min_inner_w}px) in {lang:?}: max_x={observed_tabs_max_x:.2} > {:.2}",
                panel_rect.max.x + 1.0
            );
            assert!(
                observed_panel_max_x <= panel_rect.max.x + 1.0,
                "Review Panel overflowed min inner width ({min_inner_w}px) in {lang:?}: max_x={observed_panel_max_x:.2} > {:.2}",
                panel_rect.max.x + 1.0
            );
        }
    }

    #[test]
    fn review_panel_inline_edit_consumes_escape_and_respects_modals() {
        use crate::shortcuts::handle_shortcuts;
        use crate::state::EditTool;
        use crate::ui::timeline::TimelineInteraction;

        let mut proj = Project::new("Inline Edit Escape Guard");
        proj.fps = FrameRate { num: 30, den: 1 };
        let v1 = proj.video_tracks[0].id.clone();
        let clip = project_model::Clip::new(v1, ClipKind::Solid, None, 0, 2_000_000);
        let clip_id = clip.id.clone();
        proj.clips.push(clip);
        proj.add_marker(500_000, "Original note", MarkerTint::Red);
        let pin_id = proj.markers[0].id.clone();

        let mut state = EditorState::new();
        state.history = ProjectHistory::new(proj);
        state.left_panel_tab = LeftPanelTab::Review;
        state.selected_clips.insert(clip_id.clone());
        state.tool = EditTool::Blade;
        state.review_editing_pin_id = Some(pin_id.clone());
        state.review_editing_buf = "Edited draft".to_string();
        state.review_editing_focus = true;

        let ctx = egui::Context::default();
        let mut timeline = TimelineInteraction::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, 640.0));

        // Frame 1: mount inline editor -> consumes review_editing_focus and focuses TextEdit.
        let mut actions = UiActions::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(ui, &mut state, &mut actions);
                });
            },
        );
        assert!(
            !state.review_editing_focus,
            "one-shot review_editing_focus must be cleared after requesting focus"
        );
        assert!(
            ctx.wants_keyboard_input(),
            "inline pin TextEdit should hold keyboard focus after mount"
        );

        // Frame 2: with a modal open, Escape must NOT cancel inline pin editing behind the modal;
        // instead handle_shortcuts receives Escape and closes the modal.
        state.help_modal_open = true;
        let esc_event = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut actions2 = UiActions::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                events: vec![esc_event.clone()],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(ui, &mut state, &mut actions2);
                });
                handle_shortcuts(ctx, &mut state, &mut timeline, &mut actions2);
            },
        );
        assert_eq!(
            state.review_editing_pin_id.as_ref(),
            Some(&pin_id),
            "Escape while a modal is open must not cancel inline pin editing behind it"
        );
        assert!(
            !state.help_modal_open,
            "Escape must still reach global shortcuts to close the open modal"
        );

        // Frame 3: re-focus inline TextEdit with no modal open.
        state.review_editing_focus = true;
        let mut actions3 = UiActions::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(ui, &mut state, &mut actions3);
                });
            },
        );
        assert!(ctx.wants_keyboard_input());

        // Frame 4: press Escape while inline-editing -> cancels inline edit AND consumes Escape
        // so handle_shortcuts does NOT fire ShortcutEvent::Escape (selection & Blade tool preserved).
        let mut actions4 = UiActions::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                events: vec![esc_event],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(ui, &mut state, &mut actions4);
                });
                handle_shortcuts(ctx, &mut state, &mut timeline, &mut actions4);
            },
        );
        assert!(
            state.review_editing_pin_id.is_none(),
            "Escape while focused in inline pin editor must cancel editing"
        );
        assert!(state.review_editing_buf.is_empty());
        assert_eq!(
            state.active_project().markers[0].name,
            "Original note",
            "cancelling inline edit must not modify the pin note"
        );
        assert!(
            state.selected_clips.contains(&clip_id),
            "consumed Escape must not leak into ShortcutEvent::Escape and clear clip selection"
        );
        assert_eq!(
            state.tool,
            EditTool::Blade,
            "consumed Escape must not leak into ShortcutEvent::Escape and reset active tool"
        );
    }
}
