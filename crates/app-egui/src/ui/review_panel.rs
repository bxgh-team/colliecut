use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use project_model::{ClipKind, MarkerTint};

use crate::i18n::{Lang, TextKey, tr};
use crate::state::{EditorState, ReviewPinFilter};
use crate::theme;
use crate::ui::UiActions;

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
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            // Header: current playhead TC + frame badge + severity tint dots
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(
                    RichText::new(&cur_tc)
                        .monospace()
                        .strong()
                        .size(11.5)
                        .color(Color32::from_rgb(255, 210, 64)),
                );
                ui.label(
                    RichText::new(format!("#{cur_frame}"))
                        .monospace()
                        .size(10.0)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for tint in [MarkerTint::Green, MarkerTint::Yellow, MarkerTint::Red] {
                        let active = state.review_pin_tint == tint;
                        let col = tint_color(tint);
                        let btn = egui::Button::new(RichText::new("●").size(11.5).color(col))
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
                            .min_size(Vec2::new(22.0, 20.0));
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
                let input_w = (ui.available_width() - 62.0).max(90.0);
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
                                .size(11.0)
                                .color(Color32::WHITE),
                        )
                        .fill(theme::ACCENT)
                        .corner_radius(CornerRadius::same(4))
                        .min_size(Vec2::new(56.0, 22.0)),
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
        ui.spacing_mut().item_spacing.x = 4.0;
        let pill_w = ((ui.available_width() - 8.0) / 3.0).max(54.0);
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
            let text = format!("{label} ({count})");
            if ui
                .add(
                    egui::Button::new(RichText::new(text).size(10.5).color(if active {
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
        let btn_w = ((ui.available_width() - 4.0) * 0.5).max(80.0);
        let has_pins = total_count > 0;
        if ui
            .add_enabled(
                has_pins,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::ReviewPinCopyBtn))
                        .size(11.0)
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
            let proj_dir = state.project_path.as_deref().and_then(|p| p.parent());
            let md = EditorState::export_review_pins_markdown_with_snapshots(
                state.active_project(),
                proj_dir,
            );
            ui.ctx().copy_text(md);
            state.set_status(if lang == Lang::ZhCn {
                format!("已复制 {total_count} 条审片批注（含截图路径与镜头文件名），可直接粘贴给 AI 返工")
            } else {
                format!("Copied {total_count} review pins (with frame snapshots) for AI Agent")
            });
        }

        if ui
            .add_enabled(
                has_pins,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::ReviewPinExportJsonBtn))
                        .size(11.0)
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
        filtered
            .iter()
            .map(|m| {
                let descs: Vec<String> = proj
                    .clips
                    .iter()
                    .filter(|c| m.time_us >= c.start_us && m.time_us < c.end_us())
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
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        // Top row: tint dot, clickable timecode + frame, right-aligned resolve / edit / delete
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(RichText::new("●").size(11.0).color(col));

                            let tc_text = format!("{tc} #{frame_idx}");
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tc_text)
                                            .monospace()
                                            .size(10.5)
                                            .color(if resolved {
                                                theme::TEXT_MUTED
                                            } else {
                                                Color32::from_rgb(255, 210, 64)
                                            }),
                                    )
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER))
                                    .corner_radius(CornerRadius::same(4))
                                    .min_size(Vec2::new(0.0, 20.0)),
                                )
                                .on_hover_text(tr(lang, TextKey::ReviewPinSeekTooltip))
                                .clicked()
                            {
                                state.playhead_us = m.time_us;
                                actions.seek_to_us = Some(m.time_us);
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                // Delete button
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("×")
                                                .size(11.5)
                                                .color(theme::TEXT_MUTED),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(Vec2::new(20.0, 20.0)),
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
                                                .size(10.5)
                                                .color(theme::TEXT_MUTED),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(Vec2::new(20.0, 20.0)),
                                    )
                                    .on_hover_text(tr(lang, TextKey::ReviewPinEditTooltip))
                                    .clicked()
                                {
                                    state.review_editing_pin_id = Some(m.id.clone());
                                    state.review_editing_buf = m.name.clone();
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
                                            RichText::new(res_glyph).size(11.0).color(res_col),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(Vec2::new(20.0, 20.0)),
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
                            let mut save_edit = false;
                            let mut cancel_edit = false;
                            let edit_resp = ui.add(
                                egui::TextEdit::singleline(&mut state.review_editing_buf)
                                    .id(egui::Id::new(("review_pin_edit", m.id.as_str())))
                                    .desired_width(ui.available_width()),
                            );
                            if edit_resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                save_edit = true;
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                cancel_edit = true;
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
                            } else if cancel_edit {
                                state.review_editing_pin_id = None;
                                state.review_editing_buf.clear();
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
                            ui.label(
                                RichText::new(ctx_str)
                                    .size(9.5)
                                    .color(theme::TEXT_MUTED),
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
}
