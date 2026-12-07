use egui::{Color32, CornerRadius, RichText, Stroke, Vec2};
use project_model::time::{MICROS_PER_SEC, Micros};

use crate::i18n::Lang;
use crate::state::EditorState;
use crate::theme;
use crate::ui::UiActions;

const NUDGE_STEP_US: Micros = 100_000; // 0.1s surgical nudge

fn fmt_mm_ss_t(us: Micros) -> String {
    let tenths = (us.max(0) / 100_000) as u64;
    let t = tenths % 10;
    let total_s = tenths / 10;
    let s = total_s % 60;
    let m = total_s / 60;
    format!("{m:02}:{s:02}.{t}")
}

/// Renders the manual Subtitle Editor panel inside the left dock, providing
/// click-to-seek navigation, inline text editing, playhead in/out snapping,
/// batch time-shifting, style syncing across all subtitles, and `.srt` import/export.
pub fn show(ui: &mut egui::Ui, state: &mut EditorState, actions: &mut UiActions) {
    let zh = state.lang == Lang::ZhCn;

    // 1. Primary actions row: + Add | Import SRT | Export SRT
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        let add_lbl = if zh { "+ 添加字幕" } else { "+ Add" };
        if ui
            .add(
                egui::Button::new(RichText::new(add_lbl).size(11.5).color(Color32::WHITE))
                    .fill(theme::ACCENT)
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text(if zh {
                "在当前播放头位置添加一条字幕（继承现有样式）"
            } else {
                "Insert a new subtitle at the playhead (inherits existing style)"
            })
            .clicked()
        {
            state.add_subtitle_at_playhead();
        }

        let imp_lbl = if zh { "导入 SRT" } else { "Import SRT" };
        if ui
            .add(
                egui::Button::new(RichText::new(imp_lbl).size(11.0).color(theme::TEXT_PRIMARY))
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text(if zh {
                "从外部 .srt 文件导入字幕到时间线"
            } else {
                "Import cues from an external .srt file onto the timeline"
            })
            .clicked()
        {
            actions.import_timeline_srt = true;
        }

        let exp_lbl = if zh { "导出 SRT" } else { "Export SRT" };
        if ui
            .add(
                egui::Button::new(RichText::new(exp_lbl).size(11.0).color(theme::TEXT_PRIMARY))
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text(if zh {
                "将时间线全部字幕导出为标准 .srt 文件"
            } else {
                "Export all timeline subtitles to a standard .srt file"
            })
            .clicked()
        {
            actions.export_timeline_srt = true;
        }
    });

    ui.add_space(6.0);

    // 2. Search filter
    ui.horizontal(|ui| {
        let hint = if zh {
            "搜索字幕内容..."
        } else {
            "Filter subtitles..."
        };
        let w = (ui.available_width() - 24.0).max(80.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.subtitle_search_query)
                .desired_width(w)
                .hint_text(hint),
        );
        if !state.subtitle_search_query.is_empty() && ui.small_button("×").clicked() {
            state.subtitle_search_query.clear();
        }
    });

    ui.add_space(6.0);

    // 3. Batch tools: Shift All ±ms + Sync Style to All
    let items = state.subtitle_clips_sorted();
    let total_count = items.len();
    if total_count > 0 {
        egui::Frame::new()
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(6, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(
                        RichText::new(if zh { "整体偏移" } else { "Shift" })
                            .size(10.5)
                            .color(theme::TEXT_MUTED),
                    );
                    if ui
                        .small_button("-0.1s")
                        .on_hover_text(if zh {
                            "全部字幕提前 100 毫秒"
                        } else {
                            "Shift all subtitles earlier by 100ms"
                        })
                        .clicked()
                    {
                        state.shift_all_subtitles_ms(-100);
                    }
                    if ui
                        .small_button("+0.1s")
                        .on_hover_text(if zh {
                            "全部字幕延后 100 毫秒"
                        } else {
                            "Shift all subtitles later by 100ms"
                        })
                        .clicked()
                    {
                        state.shift_all_subtitles_ms(100);
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut state.subtitle_shift_ms_input)
                            .desired_width(42.0)
                            .hint_text("ms"),
                    );
                    if ui
                        .small_button(if zh { "应用" } else { "Go" })
                        .on_hover_text(if zh {
                            "按输入的毫秒数整体移动全部字幕（负数提前，正数延后）"
                        } else {
                            "Shift all subtitles by custom milliseconds (negative = earlier)"
                        })
                        .clicked()
                        && let Ok(ms) = state.subtitle_shift_ms_input.trim().parse::<i64>()
                    {
                        let n = state.shift_all_subtitles_ms(ms);
                        if n > 0 {
                            state.status_message = Some(if zh {
                                format!("已将 {n} 条字幕整体偏移 {ms}ms")
                            } else {
                                format!("Shifted {n} subtitles by {ms}ms")
                            });
                        }
                    }
                });

                // Sync selected subtitle's style to all other subtitle clips
                let selected_text_id = state.selected_clips.iter().find_map(|id| {
                    state
                        .active_project()
                        .clip(id)
                        .filter(|c| c.kind == project_model::ClipKind::Text)
                        .map(|c| c.id.clone())
                });
                if let Some(src_id) = selected_text_id
                    && total_count > 1
                {
                    ui.add_space(3.0);
                    let sync_lbl = if zh {
                        format!("同步选中样式到全部 ({total_count} 条)")
                    } else {
                        format!("Sync Selected Style to All ({total_count})")
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(sync_lbl).size(10.5).color(theme::TEXT_PRIMARY),
                            )
                            .min_size(Vec2::new(ui.available_width(), 20.0))
                            .fill(theme::BG_PANEL)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(CornerRadius::same(4)),
                        )
                        .on_hover_text(if zh {
                            "将当前选中字幕的字体、字号、颜色、位置与淡入淡出同步到所有字幕"
                        } else {
                            "Copy font, size, color, position & fades from selected subtitle to all"
                        })
                        .clicked()
                    {
                        let n = state.sync_subtitle_style_to_all(&src_id);
                        if n > 0 {
                            state.status_message = Some(if zh {
                                format!("已将样式同步到其余 {n} 条字幕")
                            } else {
                                format!("Synced style to {n} other subtitles")
                            });
                        }
                    }
                }
            });
        ui.add_space(6.0);
    }

    // 4. Empty state
    if items.is_empty() {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(if zh {
                    "当前时间线还没有字幕"
                } else {
                    "No subtitles on timeline yet"
                })
                .size(12.0)
                .color(theme::TEXT_MUTED),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(if zh {
                    "点击上方「+ 添加字幕」或「导入 SRT」即可逐句精修"
                } else {
                    "Click \"+ Add\" or \"Import SRT\" above to start editing"
                })
                .size(10.5)
                .color(theme::TEXT_MUTED),
            );
        });
        return;
    }

    // 5. Scrollable subtitle list
    let query_lower = state.subtitle_search_query.trim().to_lowercase();
    let playhead = state.playhead_us;

    egui::ScrollArea::vertical()
        .id_salt("subtitle_editor_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (idx, (clip_id, start_us, dur_us, text, _track_id)) in items.iter().enumerate() {
                if !query_lower.is_empty() && !text.to_lowercase().contains(&query_lower) {
                    continue;
                }
                let end_us = *start_us + *dur_us;
                let is_playing_here = playhead >= *start_us && playhead < end_us;
                let is_selected = state.selected_clips.contains(clip_id);

                let border_color = if is_selected {
                    theme::ACCENT
                } else if is_playing_here {
                    Color32::from_rgb(94, 180, 140)
                } else {
                    theme::BORDER
                };
                let fill_color = if is_selected {
                    Color32::from_rgba_unmultiplied(88, 128, 255, 22)
                } else if is_playing_here {
                    Color32::from_rgba_unmultiplied(64, 175, 130, 18)
                } else {
                    theme::BG_SURFACE
                };

                egui::Frame::new()
                    .fill(fill_color)
                    .stroke(Stroke::new(if is_selected { 1.4 } else { 1.0 }, border_color))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(6, 5))
                    .show(ui, |ui| {
                        // Top row: #index + clickable timestamp pill + delete button
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let time_label = format!(
                                "#{}  {} → {}",
                                idx + 1,
                                fmt_mm_ss_t(*start_us),
                                fmt_mm_ss_t(end_us)
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(time_label)
                                            .size(10.5)
                                            .monospace()
                                            .color(if is_playing_here {
                                                Color32::from_rgb(130, 225, 180)
                                            } else {
                                                theme::TEXT_MUTED
                                            }),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text(if zh {
                                    "点击跳转到该句开头并选中（右侧可调样式）"
                                } else {
                                    "Click to seek playhead here and select clip"
                                })
                                .clicked()
                            {
                                state.select_clip(clip_id, false, true);
                                actions.seek_to_us = Some(*start_us);
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .small_button("×")
                                    .on_hover_text(if zh {
                                        "删除此字幕"
                                    } else {
                                        "Delete subtitle"
                                    })
                                    .clicked()
                                {
                                    state.delete_subtitle_clip(clip_id);
                                }
                                let dur_s = *dur_us as f64 / MICROS_PER_SEC as f64;
                                ui.label(
                                    RichText::new(format!("{dur_s:.1}s"))
                                        .size(9.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            });
                        });

                        // Inline text editor (commits atomically on Enter / blur)
                        let is_editing = state.subtitle_editing_clip.as_ref() == Some(clip_id);
                        let mut local_buf = if is_editing {
                            state.subtitle_editing_buf.clone()
                        } else {
                            text.clone()
                        };
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut local_buf)
                                .id_salt(("sub_edit", clip_id.as_str()))
                                .desired_width(ui.available_width()),
                        );
                        if resp.gained_focus() {
                            state.subtitle_editing_clip = Some(clip_id.clone());
                            state.subtitle_editing_buf = text.clone();
                            state.select_clip(clip_id, false, false);
                        }
                        if resp.has_focus() {
                            state.subtitle_editing_buf = local_buf.clone();
                        }
                        let enter_pressed =
                            resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (resp.lost_focus() || enter_pressed)
                            && state.subtitle_editing_clip.as_ref() == Some(clip_id)
                        {
                            let committed = state.subtitle_editing_buf.clone();
                            state.update_subtitle_text(clip_id, committed);
                            state.subtitle_editing_clip = None;
                            state.subtitle_editing_buf.clear();
                        }

                        // Surgical timing controls (expanded for selected or active row)
                        if is_selected || is_playing_here {
                            ui.add_space(3.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                ui.label(
                                    RichText::new(if zh { "入" } else { "In" })
                                        .size(10.0)
                                        .color(theme::TEXT_MUTED),
                                );
                                if ui.small_button("−").on_hover_text("-0.1s").clicked() {
                                    state.nudge_subtitle_timing(clip_id, -NUDGE_STEP_US, 0);
                                }
                                if ui
                                    .small_button("[")
                                    .on_hover_text(if zh {
                                        "将开始时间设为当前播放头"
                                    } else {
                                        "Snap start time to playhead"
                                    })
                                    .clicked()
                                {
                                    state.set_subtitle_start_to_playhead(clip_id);
                                }
                                if ui.small_button("+").on_hover_text("+0.1s").clicked() {
                                    state.nudge_subtitle_timing(clip_id, NUDGE_STEP_US, 0);
                                }

                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(if zh { "出" } else { "Out" })
                                        .size(10.0)
                                        .color(theme::TEXT_MUTED),
                                );
                                if ui.small_button("−").on_hover_text("-0.1s").clicked() {
                                    state.nudge_subtitle_timing(clip_id, 0, -NUDGE_STEP_US);
                                }
                                if ui
                                    .small_button("]")
                                    .on_hover_text(if zh {
                                        "将结束时间设为当前播放头"
                                    } else {
                                        "Snap end time to playhead"
                                    })
                                    .clicked()
                                {
                                    state.set_subtitle_end_to_playhead(clip_id);
                                }
                                if ui.small_button("+").on_hover_text("+0.1s").clicked() {
                                    state.nudge_subtitle_timing(clip_id, 0, NUDGE_STEP_US);
                                }
                            });
                        }
                    });
                ui.add_space(4.0);
            }
        });
}
