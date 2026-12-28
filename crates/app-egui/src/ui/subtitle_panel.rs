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

    // 1. Primary action (+ Add Subtitle) on left; compact SRT import/export utility tools on right
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        let add_lbl = if zh { "+ 添加字幕" } else { "+ Add" };
        if ui
            .add(
                egui::Button::new(RichText::new(add_lbl).size(11.5).color(Color32::WHITE))
                    .fill(theme::ACCENT)
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text(if zh {
                "在当前播放头位置添加一条字幕到所选字幕轨（自动继承该轨字体与样式）"
            } else {
                "Insert a new subtitle at the playhead on the active text track (inherits track style)"
            })
            .clicked()
        {
            state.add_subtitle_at_playhead();
        }

        if ui
            .small_button(if zh { "生成拼音" } else { "Pinyin" })
            .on_hover_text(if zh {
                "为当前列表未手动锁定的字幕批量生成离线拼音（已手动修改多音字的条目保持不变）"
            } else {
                "Generate offline pinyin for unlocked subtitles in this list (preserves manual overrides)"
            })
            .clicked()
        {
            let filter = state.subtitle_track_filter.clone();
            let n = state.generate_pinyin_for_subtitles(filter.as_ref());
            state.status_message = Some(if n > 0 {
                if zh {
                    format!("已为 {n} 条未锁定字幕生成拼音")
                } else {
                    format!("Generated pinyin for {n} unlocked subtitle(s)")
                }
            } else if zh {
                "没有需要生成拼音的未锁定字幕".to_string()
            } else {
                "No unlocked subtitles needed pinyin generation".to_string()
            });
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let exp_lbl = if zh { "导出" } else { "Export" };
            if ui
                .small_button(exp_lbl)
                .on_hover_text(if zh {
                    "将时间线字幕导出为 .srt 文件（自动包含双行副文本）"
                } else {
                    "Export timeline subtitles to a .srt file (includes sub-lines when dual mode is enabled)"
                })
                .clicked()
            {
                actions.export_timeline_srt = true;
            }
            let imp_lbl = if zh { "导入 SRT" } else { "Import SRT" };
            if ui
                .small_button(imp_lbl)
                .on_hover_text(if zh {
                    "从 .srt 歌词/字幕文件导入到独立字幕轨（双行 SRT 自动拆为主行+副行）"
                } else {
                    "Import cues from a .srt file onto a dedicated subtitle track (2-line cues split into main + sub)"
                })
                .clicked()
            {
                actions.import_timeline_srt = true;
            }
        });
    });

    ui.add_space(5.0);

    // 1b. Track filter pills (shown when 2+ tracks hold text/subtitle clips so lyrics & prologue never mix)
    let all_items = state.subtitle_clips_sorted();
    let mut track_order: Vec<(project_model::TrackId, String, usize)> = Vec::new();
    {
        let p = state.active_project();
        for (_, _, _, _, tid) in &all_items {
            if let Some(entry) = track_order.iter_mut().find(|(id, _, _)| id == tid) {
                entry.2 += 1;
            } else {
                let lbl = p.track_label(tid).unwrap_or_else(|| "T?".to_string());
                track_order.push((tid.clone(), lbl, 1));
            }
        }
    }
    if let Some(ref active_f) = state.subtitle_track_filter
        && !track_order.iter().any(|(id, _, _)| id == active_f)
    {
        state.subtitle_track_filter = None;
    }
    if track_order.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
            let all_active = state.subtitle_track_filter.is_none();
            let all_lbl = if zh {
                format!("全部({})", all_items.len())
            } else {
                format!("All({})", all_items.len())
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(all_lbl).size(10.0).color(if all_active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_MUTED
                    }))
                    .fill(if all_active {
                        theme::ACCENT
                    } else {
                        theme::BG_SURFACE
                    })
                    .corner_radius(CornerRadius::same(4)),
                )
                .clicked()
            {
                state.subtitle_track_filter = None;
            }
            for (tid, lbl, cnt) in &track_order {
                let active = state.subtitle_track_filter.as_ref() == Some(tid);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("{lbl}({cnt})"))
                                .size(10.0)
                                .monospace()
                                .color(if active {
                                    Color32::WHITE
                                } else {
                                    theme::TEXT_MUTED
                                }),
                        )
                        .fill(if active {
                            theme::ACCENT
                        } else {
                            theme::BG_SURFACE
                        })
                        .corner_radius(CornerRadius::same(4)),
                    )
                    .clicked()
                {
                    state.subtitle_track_filter = Some(tid.clone());
                }
            }
        });
        ui.add_space(5.0);
    }

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.checkbox(
            &mut state.subtitle_srt_split_dual_line,
            RichText::new(if zh { "双行SRT拆副行" } else { "Split 2-line SRT" })
                .size(10.0)
                .color(theme::TEXT_MUTED),
        );
        ui.checkbox(
            &mut state.subtitle_srt_export_dual_line,
            RichText::new(if zh { "导出含副行" } else { "Export sub-line" })
                .size(10.0)
                .color(theme::TEXT_MUTED),
        );
    });

    ui.add_space(4.0);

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

    // 3. Timing batch tool (Shift ±ms for the active track filter); style & font editing live exclusively in Right Inspector
    let active_filter = state.subtitle_track_filter.clone();
    let items: Vec<_> = all_items
        .into_iter()
        .filter(|(_, _, _, _, tid)| active_filter.as_ref().is_none_or(|f| f == tid))
        .collect();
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
                            "当前列表字幕提前 100 毫秒"
                        } else {
                            "Shift visible subtitles earlier by 100ms"
                        })
                        .clicked()
                    {
                        state.shift_subtitles_on_track_ms(active_filter.as_ref(), -100);
                    }
                    if ui
                        .small_button("+0.1s")
                        .on_hover_text(if zh {
                            "当前列表字幕延后 100 毫秒"
                        } else {
                            "Shift visible subtitles later by 100ms"
                        })
                        .clicked()
                    {
                        state.shift_subtitles_on_track_ms(active_filter.as_ref(), 100);
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut state.subtitle_shift_ms_input)
                            .desired_width(42.0)
                            .hint_text("ms"),
                    );
                    if ui
                        .small_button(if zh { "应用" } else { "Go" })
                        .on_hover_text(if zh {
                            "按输入的毫秒数整体移动当前列表字幕（负数提前，正数延后）"
                        } else {
                            "Shift visible subtitles by custom milliseconds (negative = earlier)"
                        })
                        .clicked()
                        && let Ok(ms) = state.subtitle_shift_ms_input.trim().parse::<i64>()
                    {
                        let n = state.shift_subtitles_on_track_ms(active_filter.as_ref(), ms);
                        if n > 0 {
                            state.status_message = Some(if zh {
                                format!("已将 {n} 条字幕整体偏移 {ms}ms")
                            } else {
                                format!("Shifted {n} subtitles by {ms}ms")
                            });
                        }
                    }
                });
            });
        ui.add_space(4.0);
        ui.label(
            RichText::new(if zh {
                "提示：选中任意字幕后，在右侧属性栏统一调整字体、字号、颜色与动效"
            } else {
                "Tip: Select any cue to adjust font, size, color & animation in the right Inspector"
            })
            .size(9.5)
            .color(theme::TEXT_MUTED),
        );
        ui.add_space(4.0);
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
                let sub_info: Option<(String, bool)> = state
                    .active_project()
                    .clip(clip_id)
                    .and_then(|c| c.text.sub_line.as_ref())
                    .map(|s| (s.text.clone(), s.manual_override));
                if !query_lower.is_empty()
                    && !text.to_lowercase().contains(&query_lower)
                    && !sub_info
                        .as_ref()
                        .is_some_and(|(st, _)| st.to_lowercase().contains(&query_lower))
                {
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

                        // Inline text editor: updates live preview immediately via coalesced drag
                        // preview and commits atomically on blur / Enter / focus handoff / Save.
                        let owner = format!("subtitle_panel_text:{}", clip_id.as_str());
                        let mut local_buf = text.clone();
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut local_buf)
                                .id_salt(("sub_edit", clip_id.as_str()))
                                .desired_width(ui.available_width()),
                        );
                        if resp.gained_focus() {
                            state.select_clip(clip_id, false, false);
                            state.begin_drag_edit_for(&owner);
                        }
                        if resp.changed() {
                            if resp.lost_focus() && state.drag_owner() != Some(owner.as_str()) {
                                // Focus moved to an earlier widget in the same frame while this
                                // row also delivered a final edit / IME commit on blur.
                                state.update_subtitle_text(clip_id, local_buf.clone());
                            } else {
                                let cid = clip_id.clone();
                                let next_text = local_buf.clone();
                                state.update_drag_edit_for(&owner, |p| {
                                    if let Some(c) = p.clip_mut(&cid) {
                                        c.text.text = next_text;
                                    }
                                });
                            }
                        }
                        if resp.lost_focus() {
                            state.finish_drag_edit_for(&owner, "Edit Subtitle Text");
                        }

                        // Compact secondary line (pinyin / translation) editor when sub_line is active
                        if let Some((sub_text, is_locked)) = sub_info {
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                let sub_owner = format!("subtitle_panel_sub:{}", clip_id.as_str());
                                let mut sub_buf = sub_text;
                                let field_w = (ui.available_width() - 48.0).max(60.0);
                                let sub_resp = ui.add(
                                    egui::TextEdit::singleline(&mut sub_buf)
                                        .id_salt(("sub_line_edit", clip_id.as_str()))
                                        .font(egui::TextStyle::Small)
                                        .hint_text(if zh { "副行 / 拼音..." } else { "Sub-line / Pinyin..." })
                                        .desired_width(field_w),
                                );
                                if sub_resp.gained_focus() {
                                    state.select_clip(clip_id, false, false);
                                    state.begin_drag_edit_for(&sub_owner);
                                }
                                if sub_resp.changed() {
                                    if sub_resp.lost_focus()
                                        && state.drag_owner() != Some(sub_owner.as_str())
                                    {
                                        state.update_subtitle_sub_text(clip_id, sub_buf.clone());
                                    } else {
                                        let cid = clip_id.clone();
                                        let next_sub = sub_buf.clone();
                                        state.update_drag_edit_for(&sub_owner, |p| {
                                            if let Some(c) = p.clip_mut(&cid)
                                                && let Some(ref mut s) = c.text.sub_line
                                            {
                                                s.text = next_sub;
                                                s.manual_override = true;
                                            }
                                        });
                                    }
                                }
                                if sub_resp.lost_focus() {
                                    state.finish_drag_edit_for(&sub_owner, "Edit Subtitle Sub-Line");
                                }

                                let lock_lbl = if is_locked {
                                    if zh { "锁" } else { "L" }
                                } else if zh {
                                    "自"
                                } else {
                                    "A"
                                };
                                let lock_color = if is_locked {
                                    Color32::from_rgb(235, 175, 70)
                                } else {
                                    theme::TEXT_MUTED
                                };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(lock_lbl).size(9.5).color(lock_color),
                                        )
                                        .small(),
                                    )
                                    .on_hover_text(if is_locked {
                                        if zh {
                                            "已人工锁定（批量生成拼音时跳过）；点击解锁"
                                        } else {
                                            "Manually locked (skipped by batch pinyin); click to unlock"
                                        }
                                    } else if zh {
                                        "自动模式（批量生成拼音可刷新）；点击锁定"
                                    } else {
                                        "Auto mode; click to lock against batch pinyin"
                                    })
                                    .clicked()
                                {
                                    state.toggle_subtitle_manual_override(clip_id);
                                }

                                if ui
                                    .small_button("↻")
                                    .on_hover_text(if zh {
                                        "按主行重新生成本句拼音"
                                    } else {
                                        "Regenerate pinyin from main line"
                                    })
                                    .clicked()
                                {
                                    state.regenerate_pinyin_for_clip(clip_id);
                                }
                            });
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
