use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use project_model::AspectPreset;

use crate::i18n::{Lang, TextKey, tr};
use crate::state::EditorState;
use crate::theme;
use crate::ui::UiActions;
use crate::ui::magic_show::UiLayoutAnchors;

const SAVED_DOT_COLOR: Color32 = Color32::from_rgb(0x6C, 0xC0, 0x8B);

/// Localized label for a standard [`AspectPreset`].
pub fn aspect_preset_label(lang: Lang, preset: AspectPreset) -> &'static str {
    match preset {
        AspectPreset::Widescreen16x9 => tr(lang, TextKey::Aspect16x9_1080p),
        AspectPreset::Widescreen4K => tr(lang, TextKey::Aspect16x9_4k),
        AspectPreset::Vertical9x16 => tr(lang, TextKey::Aspect9x16),
        AspectPreset::Square1x1 => tr(lang, TextKey::Aspect1x1),
        AspectPreset::Portrait4x5 => tr(lang, TextKey::Aspect4x5),
    }
}

/// Human-readable canvas resolution label for `(width, height)`, matching a preset if exact.
pub fn current_canvas_label(lang: Lang, width: u32, height: u32) -> String {
    match AspectPreset::from_dimensions(width, height) {
        Some(preset) => aspect_preset_label(lang, preset).to_string(),
        None => format!("{width}×{height}"),
    }
}

/// Applies `preset` to the active project as a single Undo step if dimensions change.
pub fn apply_aspect_preset(state: &mut EditorState, preset: AspectPreset) -> bool {
    let (target_w, target_h) = preset.dimensions();
    let cur = state.active_project();
    if cur.width == target_w && cur.height == target_h {
        return false;
    }
    state.commit_edit("Change Canvas", |p| {
        p.apply_aspect_preset(preset);
    });
    true
}

/// Renders the compact 40px minimalist top bar.
pub fn show(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    actions: &mut UiActions,
    anchors: &mut UiLayoutAnchors,
) {
    let lang = state.lang;

    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;

        // Far-left: Cached 22x22 CollieCut Border Collie brand icon
        if let Some(brand_tex) = theme::ensure_brand_icon_texture(ui.ctx()) {
            let icon = egui::Image::new((brand_tex.id(), Vec2::splat(22.0)))
                .corner_radius(CornerRadius::same(4));
            ui.add(icon).on_hover_text(tr(lang, TextKey::AppTitle));
            ui.add_space(2.0);
        }

        // Left: File & History actions
        if subtle_button(ui, tr(lang, TextKey::NewProject)).clicked() {
            actions.new_project = true;
        }
        if subtle_button(ui, tr(lang, TextKey::OpenProject)).clicked() {
            actions.open_project_dialog = true;
        }
        let zh = lang == Lang::ZhCn;
        let recent_label = if zh { "最近 ▾" } else { "Recent ▾" };
        ui.menu_button(
            RichText::new(recent_label)
                .size(11.5)
                .color(theme::TEXT_PRIMARY),
            |ui| {
                ui.set_min_width(220.0);
                if state.recent_projects.is_empty() {
                    ui.label(
                        RichText::new(if zh {
                            "暂无最近打开的工程"
                        } else {
                            "No recent projects"
                        })
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                    );
                } else {
                    let recents = state.recent_projects.clone();
                    for path in recents {
                        let exists = path.is_file();
                        let file_name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("project.ccut.json");
                        let display = file_name
                            .strip_suffix(".ccut.json")
                            .unwrap_or(file_name);
                        let parent_hint = path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("");
                        let label = if parent_hint.is_empty() {
                            display.to_string()
                        } else {
                            format!("{display}  ({parent_hint})")
                        };
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(11.5)
                                .color(if exists {
                                    theme::TEXT_PRIMARY
                                } else {
                                    theme::TEXT_MUTED
                                }),
                        );
                        if ui
                            .add_enabled(exists, btn)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            actions.open_recent_project = Some(path);
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    if ui
                        .button(
                            RichText::new(if zh {
                                "清除最近记录"
                            } else {
                                "Clear Recent Projects"
                            })
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                        )
                        .clicked()
                    {
                        state.clear_recent_projects();
                        ui.close_menu();
                    }
                }
            },
        );
        if subtle_button(ui, tr(lang, TextKey::SaveProject)).clicked() {
            actions.save_project = true;
        }
        if subtle_button(ui, tr(lang, TextKey::SaveProjectAs)).clicked() {
            actions.save_project_as = true;
        }

        ui.separator();

        let can_undo = state.history.can_undo();
        let undo_tip = match state.history.undo_label() {
            Some(label) => format!("{}: {label}", tr(lang, TextKey::Undo)),
            None => tr(lang, TextKey::Undo).to_string(),
        };
        if ui
            .add_enabled(
                can_undo,
                egui::Button::new(tr(lang, TextKey::Undo))
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .on_hover_text(undo_tip)
            .clicked()
        {
            actions.undo = true;
        }

        let can_redo = state.history.can_redo();
        let redo_tip = match state.history.redo_label() {
            Some(label) => format!("{}: {label}", tr(lang, TextKey::Redo)),
            None => tr(lang, TextKey::Redo).to_string(),
        };
        if ui
            .add_enabled(
                can_redo,
                egui::Button::new(tr(lang, TextKey::Redo))
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .on_hover_text(redo_tip)
            .clicked()
        {
            actions.redo = true;
        }

        ui.separator();

        // Center-left: Inline editable project name + Saved / Modified status dot
        let mut name_buf = state.active_project().name.clone();
        let name_resp = ui.add(
            egui::TextEdit::singleline(&mut name_buf)
                .desired_width(150.0)
                .frame(false)
                .font(egui::TextStyle::Body)
                .text_color(theme::TEXT_PRIMARY),
        );
        if name_resp.gained_focus() {
            state.begin_drag_edit_for("top_bar_project_name");
        }
        if name_resp.changed() {
            state.update_drag_edit_for("top_bar_project_name", |p| {
                p.name = name_buf.clone();
            });
        }
        if name_resp.lost_focus() {
            state.finish_drag_edit_for("top_bar_project_name", "Rename Project");
        }

        let is_dirty = state.history.is_dirty();
        let dot_color = if is_dirty {
            theme::ACCENT
        } else {
            SAVED_DOT_COLOR
        };
        let dot_tip = if is_dirty {
            tr(lang, TextKey::UnsavedBadge)
        } else {
            tr(lang, TextKey::SavedBadge)
        };
        let (dot_rect, dot_resp) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), 3.5, dot_color);
        dot_resp.on_hover_text(dot_tip);

        ui.add_space(4.0);

        // Canvas aspect/resolution dropdown
        let (cur_w, cur_h) = {
            let p = state.active_project();
            (p.width, p.height)
        };
        let selected_label = current_canvas_label(lang, cur_w, cur_h);
        let mut chosen_preset: Option<AspectPreset> = None;
        egui::ComboBox::from_id_salt("top_bar_canvas_preset")
            .selected_text(RichText::new(selected_label).size(12.0))
            .width(135.0)
            .show_ui(ui, |ui| {
                let current_preset = AspectPreset::from_dimensions(cur_w, cur_h);
                for preset in AspectPreset::ALL {
                    let is_sel = current_preset == Some(preset);
                    if ui
                        .selectable_label(is_sel, aspect_preset_label(lang, preset))
                        .clicked()
                    {
                        chosen_preset = Some(preset);
                    }
                }
            });
        if let Some(preset) = chosen_preset {
            apply_aspect_preset(state, preset);
        }

        // Right: Export pill, Settings, Magic, HUD toggle, Language toggle (right-to-left order)
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let export_btn = egui::Button::new(
                RichText::new(tr(lang, TextKey::ExportButton))
                    .color(theme::BG_APP)
                    .strong()
                    .size(12.5),
            )
            .fill(Color32::WHITE)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(14))
            .min_size(Vec2::new(72.0, 26.0));
            if ui.add(export_btn).clicked() {
                actions.open_export_modal = true;
            }

            let settings_active = state.settings_modal_open;
            let settings_btn = egui::Button::new(
                RichText::new("⚙")
                    .size(13.5)
                    .color(if settings_active {
                        theme::ACCENT
                    } else {
                        theme::TEXT_PRIMARY
                    }),
            )
            .fill(if settings_active {
                theme::BG_ELEVATED
            } else {
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if settings_active {
                    theme::ACCENT
                } else {
                    theme::BORDER
                },
            ))
            .corner_radius(CornerRadius::same(13))
            .min_size(Vec2::new(28.0, 26.0));
            if ui
                .add(settings_btn)
                .on_hover_text(tr(lang, TextKey::SettingsTitle))
                .clicked()
            {
                actions.open_settings_modal = true;
            }

            let help_active = state.help_modal_open;
            let help_btn = egui::Button::new(
                RichText::new("?")
                    .size(13.0)
                    .strong()
                    .color(if help_active {
                        theme::ACCENT
                    } else {
                        theme::TEXT_PRIMARY
                    }),
            )
            .fill(if help_active {
                theme::BG_ELEVATED
            } else {
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if help_active {
                    theme::ACCENT
                } else {
                    theme::BORDER
                },
            ))
            .corner_radius(CornerRadius::same(13))
            .min_size(Vec2::new(28.0, 26.0));
            if ui
                .add(help_btn)
                .on_hover_text(tr(lang, TextKey::HelpButtonTooltip))
                .clicked()
            {
                state.help_modal_open = !state.help_modal_open;
            }

            let magic_active =
                state.magic_panel_open || state.magic_running || state.magic_show_active;
            let magic_label = if state.magic_show_active {
                tr(lang, TextKey::MagicButtonEditing)
            } else if state.magic_running {
                tr(lang, TextKey::MagicButtonThinking)
            } else {
                tr(lang, TextKey::MagicButton)
            };
            let magic_btn = egui::Button::new(
                RichText::new(magic_label)
                    .size(12.0)
                    .strong()
                    .color(if magic_active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_PRIMARY
                    }),
            )
            .fill(if magic_active {
                theme::MAGIC_ACCENT
            } else {
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if magic_active {
                    theme::MAGIC_ACCENT
                } else {
                    Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, 115)
                },
            ))
            .corner_radius(CornerRadius::same(14))
            .min_size(Vec2::new(74.0, 26.0));
            let magic_resp = ui
                .add(magic_btn)
                .on_hover_text(tr(lang, TextKey::MagicTitle));
            anchors.magic_button_rect = Some(magic_resp.rect);
            if magic_resp.clicked() && !state.magic_show_active {
                state.magic_panel_open = !state.magic_panel_open;
            }

            // Plugin Center button with live installed plugin count badge
            let plugins_active = state.plugins_modal_open;
            let plugin_count = state.installed_plugins.len();
            let plugins_label = if plugin_count > 0 {
                format!("{} ({plugin_count})", tr(lang, TextKey::TopBarPluginsBtn))
            } else {
                tr(lang, TextKey::TopBarPluginsBtn).to_string()
            };
            let plugins_btn = egui::Button::new(
                RichText::new(plugins_label)
                    .size(11.5)
                    .strong()
                    .color(if plugins_active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_PRIMARY
                    }),
            )
            .fill(if plugins_active {
                theme::ACCENT
            } else {
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if plugins_active {
                    theme::ACCENT
                } else {
                    theme::BORDER
                },
            ))
            .corner_radius(CornerRadius::same(13))
            .min_size(Vec2::new(66.0, 26.0));
            if ui
                .add(plugins_btn)
                .on_hover_text(tr(lang, TextKey::PluginsCenterTitle))
                .clicked()
            {
                actions.open_plugins_modal = true;
            }

            // Quick GPU Delogo (Watermark Removal) toggle button
            let delogo_active = crate::ui::inspector::inspected_clip_id(state)
                .and_then(|cid| state.active_project().clip(&cid))
                .and_then(|c| c.effects)
                .is_some_and(|e| !e.all_delogos().is_empty());
            let delogo_btn = egui::Button::new(
                RichText::new(tr(lang, TextKey::TopBarDelogoBtn))
                    .size(11.5)
                    .color(if delogo_active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_PRIMARY
                    }),
            )
            .fill(if delogo_active {
                Color32::from_rgb(0x2B, 0x6F, 0x5B)
            } else {
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if delogo_active {
                    Color32::from_rgb(0x34, 0xD3, 0x99)
                } else {
                    theme::BORDER
                },
            ))
            .corner_radius(CornerRadius::same(13))
            .min_size(Vec2::new(56.0, 26.0));
            if ui
                .add(delogo_btn)
                .on_hover_text(tr(lang, TextKey::DelogoToggle))
                .clicked()
            {
                actions.quick_delogo = true;
            }

            // Quick Voiceover (Pluggable TTS) button
            let tts_active = state.tts_modal_open;
            let tts_btn = egui::Button::new(
                RichText::new(tr(lang, TextKey::TopBarTtsBtn))
                    .size(11.5)
                    .color(if tts_active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_PRIMARY
                    }),
            )
            .fill(if tts_active {
                theme::ACCENT
            } else {
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if tts_active {
                    theme::ACCENT
                } else {
                    theme::BORDER
                },
            ))
            .corner_radius(CornerRadius::same(13))
            .min_size(Vec2::new(48.0, 26.0));
            if ui
                .add(tts_btn)
                .on_hover_text(tr(lang, TextKey::TtsTitle))
                .clicked()
            {
                actions.open_tts_modal = true;
            }

            let hud_active = state.show_telemetry_hud;
            let hud_btn = egui::Button::new(
                RichText::new(tr(lang, TextKey::TelemetryHud))
                    .size(11.5)
                    .color(if hud_active {
                        theme::ACCENT
                    } else {
                        theme::TEXT_MUTED
                    }),
            )
            .fill(if hud_active {
                theme::BG_ELEVATED
            } else {
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if hud_active {
                    theme::ACCENT
                } else {
                    theme::BORDER
                },
            ));
            if ui.add(hud_btn).clicked() {
                state.show_telemetry_hud = !state.show_telemetry_hud;
            }

            let lang_btn = egui::Button::new(
                RichText::new(state.lang.toggle_label())
                    .size(11.5)
                    .color(theme::TEXT_PRIMARY),
            )
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER));
            if ui
                .add(lang_btn)
                .on_hover_text(tr(lang, TextKey::LangToggle))
                .clicked()
            {
                state.lang = state.lang.toggle();
            }
        });
    });
}

fn subtle_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.0).color(theme::TEXT_PRIMARY))
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER)),
    )
}
