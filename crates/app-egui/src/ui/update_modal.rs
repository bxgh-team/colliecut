use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};

use crate::i18n::Lang;
use crate::state::EditorState;
use crate::theme;
use crate::ui::UiActions;

const UPDATE_EMERALD: Color32 = Color32::from_rgb(0x4E, 0xC9, 0x8B);
const UPDATE_EMERALD_BG: Color32 = Color32::from_rgb(0x18, 0x35, 0x28);

/// Extracts a clean `YYYY-MM-DD` date prefix from an ISO-8601 GitHub `published_at` timestamp.
fn format_published_date(published_at: Option<&str>) -> Option<&str> {
    let raw = published_at?.trim();
    if raw.len() >= 10 {
        Some(&raw[..10])
    } else if !raw.is_empty() {
        Some(raw)
    } else {
        None
    }
}

/// Renders the centered GitHub Release update notification modal.
pub fn show(ctx: &egui::Context, state: &mut EditorState, actions: &mut UiActions) {
    if !state.update_modal_open {
        return;
    }
    let Some(info) = state.available_update.clone() else {
        state.update_modal_open = false;
        return;
    };

    let is_zh = state.lang == Lang::ZhCn;
    let title = if is_zh {
        "发现 CollieCut 新版本"
    } else {
        "CollieCut Update Available"
    };

    let mut open = state.update_modal_open;
    let mut close_clicked = false;

    egui::Window::new(title)
        .id(egui::Id::new("update_modal_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(470.0, 0.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;

            // Header badge: current -> latest + publish date
            egui::Frame::new()
                .fill(UPDATE_EMERALD_BG)
                .stroke(Stroke::new(1.0, UPDATE_EMERALD))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "v{}  →  v{}",
                                info.current_version, info.latest_version
                            ))
                            .size(15.0)
                            .strong()
                            .color(UPDATE_EMERALD),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let Some(date) = format_published_date(info.published_at.as_deref())
                            {
                                ui.label(
                                    RichText::new(date)
                                        .size(11.0)
                                        .monospace()
                                        .color(theme::TEXT_MUTED),
                                );
                            }
                        });
                    });
                    if !info.title.is_empty() && info.title != info.tag_name {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(&info.title)
                                .size(12.0)
                                .color(theme::TEXT_PRIMARY),
                        );
                    }
                });

            // Release notes preview
            ui.label(
                RichText::new(if is_zh {
                    "更新内容（GitHub Release）"
                } else {
                    "Release Notes (GitHub Release)"
                })
                .size(11.5)
                .strong()
                .color(theme::TEXT_MUTED),
            );
            egui::Frame::new()
                .fill(theme::BG_PANEL)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(5))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let notes_text = if info.release_notes.trim().is_empty() {
                                if is_zh {
                                    "请点击下方按钮前往 GitHub Release 查看完整更新日志并下载安装包。"
                                } else {
                                    "Open the GitHub Release page below to view full release notes and download."
                                }
                            } else {
                                info.release_notes.as_str()
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(notes_text)
                                        .size(11.5)
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .wrap(),
                            );
                        });
                });

            ui.separator();

            // Footer actions
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(if is_zh {
                                "忽略此版本"
                            } else {
                                "Skip Version"
                            })
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    actions.skip_update_version = Some(info.latest_version.clone());
                    close_clicked = true;
                }

                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(if is_zh {
                                "查看 Release 页"
                            } else {
                                "Release Page"
                            })
                            .size(11.5)
                            .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .on_hover_text(&info.release_url)
                    .clicked()
                {
                    actions.open_update_url = Some(info.release_url.clone());
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let dl_btn = egui::Button::new(
                        RichText::new(if is_zh { "前往下载" } else { "Download" })
                            .size(12.0)
                            .strong()
                            .color(theme::BG_APP),
                    )
                    .fill(UPDATE_EMERALD)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(14))
                    .min_size(Vec2::new(88.0, 28.0));
                    if ui
                        .add(dl_btn)
                        .on_hover_text(&info.download_url)
                        .clicked()
                    {
                        actions.open_update_url = Some(info.download_url.clone());
                        close_clicked = true;
                    }

                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(if is_zh { "稍后提醒" } else { "Later" })
                                    .size(11.5)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .min_size(Vec2::new(68.0, 28.0)),
                        )
                        .clicked()
                    {
                        close_clicked = true;
                    }
                });
            });
        });

    state.update_modal_open = open && !close_clicked;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update_check::ReleaseUpdateInfo;

    #[test]
    fn update_modal_renders_cleanly_in_zh_and_en() {
        for lang in [Lang::ZhCn, Lang::En] {
            let ctx = egui::Context::default();
            let mut state = EditorState::new();
            state.lang = lang;
            state.update_modal_open = true;
            state.available_update = Some(ReleaseUpdateInfo {
                current_version: "0.8.1".to_string(),
                latest_version: "0.9.0".to_string(),
                tag_name: "v0.9.0".to_string(),
                title: "CollieCut v0.9.0".to_string(),
                release_url: "https://github.com/bxgh-team/colliecut/releases/tag/v0.9.0"
                    .to_string(),
                download_url: "https://github.com/bxgh-team/colliecut/releases/download/v0.9.0/CollieCut-macos-arm64.dmg"
                    .to_string(),
                release_notes: "## Highlights\n- New features".to_string(),
                published_at: Some("2026-12-20T08:00:00Z".to_string()),
            });
            let mut actions = UiActions::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                show(ctx, &mut state, &mut actions);
            });
            assert!(state.update_modal_open);
        }
    }
}
