use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Align, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, Vec2, pos2};
use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{AssetId, FolderId, MediaAsset, MediaFolder, MediaKind, Transcript};

use crate::file_dialog::parse_user_path;
use crate::i18n::{Lang, TextKey, tr};
use crate::state::{EditorState, MediaBinMode};
use crate::theme;
use crate::ui::UiActions;
use crate::ui::magic_show::UiLayoutAnchors;
use crate::ui::monitor::MonitorRenderer;

const THUMB_W: f32 = 64.0;
const THUMB_H: f32 = 36.0;

/// Filters `assets` case-insensitively by filename substring while preserving original order.
pub fn filter_assets<'a>(assets: &'a [MediaAsset], query: &str) -> Vec<&'a MediaAsset> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return assets.iter().collect();
    }
    assets
        .iter()
        .filter(|asset| asset.name.to_lowercase().contains(&q))
        .collect()
}

/// Filters `assets` by matching every whitespace-separated term in `query` (case-insensitively)
/// against either the asset's filename or its saved SQLite FTS5 visual note, preserving order.
pub fn filter_assets_with_notes<'a>(
    assets: &'a [MediaAsset],
    query: &str,
    notes_map: &HashMap<AssetId, String>,
) -> Vec<&'a MediaAsset> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return assets.iter().collect();
    }
    let terms: Vec<String> = trimmed
        .split_whitespace()
        .map(|part| part.to_lowercase())
        .collect();
    if terms.is_empty() {
        return assets.iter().collect();
    }

    assets
        .iter()
        .filter(|asset| {
            let name_lower = asset.name.to_lowercase();
            let note_lower = notes_map
                .get(&asset.id)
                .map(|n| n.to_lowercase())
                .unwrap_or_default();
            terms
                .iter()
                .all(|term| name_lower.contains(term) || note_lower.contains(term))
        })
        .collect()
}

/// Filters `assets` by matching `query` against filename, SQLite FTS5 visual notes, or spoken
/// transcript words (`asset_transcripts`), preserving order.
pub fn filter_assets_with_notes_and_transcripts<'a>(
    assets: &'a [MediaAsset],
    query: &str,
    notes_map: &HashMap<AssetId, String>,
    transcripts: &HashMap<AssetId, Transcript>,
) -> Vec<&'a MediaAsset> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return assets.iter().collect();
    }
    let terms: Vec<String> = trimmed
        .split_whitespace()
        .map(|part| part.to_lowercase())
        .collect();
    if terms.is_empty() {
        return assets.iter().collect();
    }

    assets
        .iter()
        .filter(|asset| {
            let name_lower = asset.name.to_lowercase();
            let note_lower = notes_map
                .get(&asset.id)
                .map(|n| n.to_lowercase())
                .unwrap_or_default();
            let text_match = terms
                .iter()
                .all(|term| name_lower.contains(term) || note_lower.contains(term));
            if text_match {
                return true;
            }
            transcripts
                .get(&asset.id)
                .is_some_and(|tr| tr.says(trimmed, true))
        })
        .collect()
}

/// Formats an asset duration in `mm:ss` (or `h:mm:ss` for clips >= 1 hour).
pub fn format_asset_duration(duration_us: Micros) -> String {
    let total_secs = (duration_us.max(0) / MICROS_PER_SEC) as u64;
    let ss = total_secs % 60;
    let mm = (total_secs / 60) % 60;
    let hh = total_secs / 3600;
    if hh > 0 {
        format!("{hh}:{mm:02}:{ss:02}")
    } else {
        format!("{mm:02}:{ss:02}")
    }
}

/// Formats concise resolution or audio metadata for a media card.
pub fn format_asset_metadata(lang: Lang, asset: &MediaAsset) -> String {
    match asset.kind {
        MediaKind::Audio => tr(lang, TextKey::BadgeAudio).to_string(),
        MediaKind::Video | MediaKind::Image => {
            if asset.width > 0 && asset.height > 0 {
                format!("{}×{}", asset.width, asset.height)
            } else if asset.kind == MediaKind::Image {
                tr(lang, TextKey::BadgeImage).to_string()
            } else {
                tr(lang, TextKey::BadgeVideo).to_string()
            }
        }
    }
}

/// Computes the interactive body region of a media card excluding the trailing `+` append button
/// so card click/drag hit-testing never occludes the `+` button.
pub fn card_body_interact_rect(card_rect: Rect, append_btn_rect: Rect) -> Rect {
    let right = (append_btn_rect.min.x - 4.0).clamp(card_rect.min.x, card_rect.max.x);
    Rect::from_min_max(card_rect.min, pos2(right, card_rect.max.y))
}

/// Renders the `Project | Library` segmented switcher at the top of the Media Bin panel.
pub fn show_mode_switch(ui: &mut egui::Ui, state: &mut EditorState) {
    let lang = state.lang;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let seg_w = ((ui.available_width() - 4.0) / 2.0).max(70.0);
        for (mode, key) in [
            (MediaBinMode::Project, TextKey::MediaBinTabProject),
            (MediaBinMode::Library, TextKey::MediaBinTabLibrary),
        ] {
            let active = state.media_bin_mode == mode;
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(tr(lang, key))
                            .size(11.0)
                            .strong()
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
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(4))
                    .min_size(Vec2::new(seg_w, 22.0)),
                )
                .clicked()
            {
                state.media_bin_mode = mode;
                if mode == MediaBinMode::Library && (!active || !state.library_loaded_once) {
                    state.library_needs_reload = true;
                }
            }
        }
    });
}

/// Renders the Global Asset Library tab inside the Media Bin panel.
///
/// Queries SQLite only when `state.library_needs_reload` or `!state.library_loaded_once` is set
/// (never on every 60fps egui frame).
pub fn show_library_tab(ui: &mut egui::Ui, state: &mut EditorState, actions: &mut UiActions) {
    let lang = state.lang;
    let busy = state.bg_task_running.is_some();

    if state.library_needs_reload || !state.library_loaded_once {
        state.reload_library_cache();
    }

    // Default library directory bar (truncated with hover tooltip showing full path)
    egui::Frame::new()
        .fill(theme::BG_SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new(format!("{}:", tr(lang, TextKey::LibraryDefaultDirLabel)))
                        .size(10.0)
                        .strong()
                        .color(theme::TEXT_MUTED),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(&state.library_default_dir)
                            .monospace()
                            .size(10.0)
                            .color(theme::TEXT_PRIMARY),
                    )
                    .truncate(),
                )
                .on_hover_text(&state.library_default_dir);
            });
        });

    ui.add_space(4.0);

    // Compact action buttons: Change Default Folder, + Add Folder, Refresh Scan
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::LibraryChangeDefaultDirBtn))
                        .size(10.5)
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .min_size(Vec2::new(0.0, 22.0)),
            )
            .clicked()
        {
            actions.library_change_default_dir = true;
        }
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::LibraryAddFolderBtn))
                        .size(10.5)
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .min_size(Vec2::new(0.0, 22.0)),
            )
            .clicked()
        {
            actions.library_add_folder = true;
        }
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::LibraryRefreshScanBtn))
                        .size(10.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::ACCENT))
                .min_size(Vec2::new(0.0, 22.0)),
            )
            .clicked()
        {
            actions.library_refresh_scan = true;
        }
    });

    ui.add_space(5.0);

    // Live search input + orientation pills (All / 16:9 / 9:16) + Has Delogo checkbox
    let mut filter_changed = false;
    if ui
        .add(
            egui::TextEdit::singleline(&mut state.library_search)
                .desired_width(f32::INFINITY)
                .hint_text(tr(lang, TextKey::LibrarySearchPlaceholder)),
        )
        .changed()
    {
        filter_changed = true;
    }

    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for (val, key) in [
            (None, TextKey::LibraryFilterAll),
            (Some("landscape"), TextKey::LibraryFilterLandscape),
            (Some("portrait"), TextKey::LibraryFilterPortrait),
        ] {
            let active = state.library_orientation_filter.as_deref() == val;
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(tr(lang, key))
                            .size(10.5)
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
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(10)),
                )
                .clicked()
                && !active
            {
                state.library_orientation_filter = val.map(str::to_string);
                filter_changed = true;
            }
        }
        if ui
            .checkbox(
                &mut state.library_has_delogo_only,
                RichText::new(tr(lang, TextKey::LibraryFilterHasDelogo)).size(10.5),
            )
            .changed()
        {
            filter_changed = true;
        }
    });

    if filter_changed {
        state.library_needs_reload = true;
        state.reload_library_cache();
    }

    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);

    let has_active_filter = !state.library_search.trim().is_empty()
        || state.library_orientation_filter.is_some()
        || state.library_has_delogo_only;

    if state.library_items.is_empty() {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            let hint_key = if has_active_filter {
                TextKey::LibraryNoMatchingHint
            } else {
                TextKey::LibraryEmptyHint
            };
            ui.label(
                RichText::new(tr(lang, hint_key))
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
            );
        });
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("media_bin_library_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for item in &state.library_items {
                let card_frame = egui::Frame::new()
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(6));

                card_frame.show(ui, |ui| {
                    ui.set_width((ui.available_width()).max(160.0));

                    // Row 1: filename + zero-copy "+ Import" button
                    ui.horizontal(|ui| {
                        let name_w = (ui.available_width() - 74.0).max(60.0);
                        let hover_info = if item.notes.trim().is_empty() {
                            item.path.clone()
                        } else {
                            format!("{}\n{}", item.path, item.notes)
                        };
                        ui.add_sized(
                            Vec2::new(name_w, 18.0),
                            egui::Label::new(
                                RichText::new(&item.name)
                                    .size(11.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .truncate(),
                        )
                        .on_hover_text(hover_info);

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, TextKey::LibraryImportToProjectBtn))
                                            .size(10.5)
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(theme::ACCENT)
                                    .corner_radius(CornerRadius::same(4))
                                    .min_size(Vec2::new(0.0, 20.0)),
                                )
                                .clicked()
                            {
                                actions.import_paths.push(PathBuf::from(&item.path));
                            }
                        });
                    });

                    ui.add_space(2.0);

                    // Row 2: root label badge + resolution + duration
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 3.0);
                        if !item.root_label.trim().is_empty() {
                            egui::Frame::new()
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::BORDER))
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(egui::Margin::symmetric(4, 1))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(&item.root_label)
                                            .size(9.5)
                                            .color(theme::TEXT_PRIMARY),
                                    );
                                });
                        }
                        let meta = if item.width > 0 && item.height > 0 {
                            format!("{}×{}", item.width, item.height)
                        } else {
                            item.media_kind.clone()
                        };
                        ui.label(
                            RichText::new(meta)
                                .size(10.0)
                                .color(theme::TEXT_MUTED),
                        );
                        if item.duration_sec > 0.0 {
                            let dur_us =
                                (item.duration_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                            ui.label(
                                RichText::new(format_asset_duration(dur_us))
                                    .monospace()
                                    .size(10.0)
                                    .color(theme::TEXT_MUTED),
                            );
                        }
                    });

                    // Row 3: Delogo / Ranges badges + mood/auto tags
                    let has_badges_or_tags = !item.delogos.is_empty()
                        || !item.ranges.is_empty()
                        || !item.mood_tags.is_empty()
                        || !item.auto_tags.is_empty();
                    if has_badges_or_tags {
                        ui.add_space(3.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                            if !item.delogos.is_empty() {
                                egui::Frame::new()
                                    .fill(Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 42))
                                    .stroke(Stroke::new(
                                        1.0,
                                        Color32::from_rgb(0xF5, 0x9E, 0x0B),
                                    ))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(egui::Margin::symmetric(4, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Delogo ({})",
                                                item.delogos.len()
                                            ))
                                            .size(9.5)
                                            .strong()
                                            .color(Color32::from_rgb(0xFB, 0xBF, 0x24)),
                                        );
                                    });
                            }
                            if !item.ranges.is_empty() {
                                egui::Frame::new()
                                    .fill(Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 36))
                                    .stroke(Stroke::new(
                                        1.0,
                                        Color32::from_rgb(0x34, 0xD3, 0x99),
                                    ))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(egui::Margin::symmetric(4, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Ranges ({})",
                                                item.ranges.len()
                                            ))
                                            .size(9.5)
                                            .strong()
                                            .color(Color32::from_rgb(0x6E, 0xE7, 0xB7)),
                                        );
                                    });
                            }
                            for tag in item.mood_tags.iter().take(4) {
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(egui::Margin::symmetric(4, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(tag)
                                                .size(9.5)
                                                .color(theme::ACCENT),
                                        );
                                    });
                            }
                            let remaining = 4usize.saturating_sub(item.mood_tags.len());
                            for tag in item.auto_tags.iter().take(remaining) {
                                egui::Frame::new()
                                    .fill(theme::BG_PANEL)
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(egui::Margin::symmetric(4, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(tag)
                                                .size(9.5)
                                                .color(theme::TEXT_MUTED),
                                        );
                                    });
                            }
                        });
                    }
                });
            }
        });
}

/// Renders the amber missing-media warning banner with compact dark-friendly relink buttons
/// designed to fit cleanly inside `LEFT_DOCK_MIN_WIDTH = 244.0` (`224px` inner width).
pub fn show_missing_media_banner(
    ui: &mut egui::Ui,
    lang: Lang,
    missing_count: usize,
    actions: &mut UiActions,
) {
    if missing_count == 0 {
        return;
    }
    let amber_bg = Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 28);
    let amber_border = Color32::from_rgb(0xD9, 0x77, 0x06);
    let amber_text = Color32::from_rgb(0xFB, 0xBF, 0x24);
    let primary_btn_fill = Color32::from_rgb(0x3B, 0x2A, 0x10);

    egui::Frame::new()
        .fill(amber_bg)
        .stroke(Stroke::new(1.0, amber_border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = match lang {
                Lang::ZhCn => format!("⚠ {missing_count} 个素材文件离线"),
                Lang::En => format!("⚠ {missing_count} missing media file(s)"),
            };
            ui.add(
                egui::Label::new(RichText::new(title).size(11.0).strong().color(amber_text)).wrap(),
            );
            ui.add_space(4.0);

            let avail_w = ui.available_width();
            let gap = 4.0_f32;
            let stacked = avail_w < 176.0;
            let btn_w = if stacked {
                avail_w.max(60.0)
            } else {
                ((avail_w - gap) / 2.0).max(60.0)
            };

            let render_auto_btn = |ui: &mut egui::Ui, w: f32, actions: &mut UiActions| {
                ui.scope(|ui| {
                    ui.spacing_mut().button_padding = Vec2::new(4.0, 3.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(lang, TextKey::RelinkAutoBtn))
                                    .size(10.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(primary_btn_fill)
                            .stroke(Stroke::new(1.0, amber_border))
                            .corner_radius(CornerRadius::same(4))
                            .min_size(Vec2::new(w, 22.0)),
                        )
                        .on_hover_text(tr(lang, TextKey::RelinkAutoTooltip))
                        .clicked()
                    {
                        actions.relink_missing_from_library = true;
                    }
                });
            };
            let render_folder_btn = |ui: &mut egui::Ui, w: f32, actions: &mut UiActions| {
                ui.scope(|ui| {
                    ui.spacing_mut().button_padding = Vec2::new(4.0, 3.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(lang, TextKey::RelinkLocateFolderBtn))
                                    .size(10.5)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(CornerRadius::same(4))
                            .min_size(Vec2::new(w, 22.0)),
                        )
                        .on_hover_text(tr(lang, TextKey::RelinkLocateFolderTooltip))
                        .clicked()
                    {
                        actions.relink_missing_pick_folder = true;
                    }
                });
            };

            if stacked {
                render_auto_btn(ui, btn_w, actions);
                ui.add_space(3.0);
                render_folder_btn(ui, btn_w, actions);
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    render_auto_btn(ui, btn_w, actions);
                    render_folder_btn(ui, btn_w, actions);
                });
            }
        });
}

/// Renders the left Media Library panel.
pub fn show(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    renderer: &mut MonitorRenderer,
    actions: &mut UiActions,
    anchors: &mut UiLayoutAnchors,
) {
    let lang = state.lang;

    // Top segmented switcher: Project | Library
    show_mode_switch(ui, state);
    ui.add_space(6.0);

    if state.media_bin_mode == MediaBinMode::Library {
        show_library_tab(ui, state, actions);
        return;
    }

    // Header row: MEDIA + Import action
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::MediaBinTitle))
                .size(12.0)
                .strong()
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("+ {}", tr(lang, TextKey::ImportMedia)))
                            .size(11.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    )
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .min_size(Vec2::new(0.0, 24.0)),
                )
                .clicked()
            {
                actions.import_media_dialog = true;
            }
            let has_assets = !state.active_project().assets.is_empty();
            let busy = state.bg_task_running.is_some();
            if has_assets
                && ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::GenerateProxiesBtn))
                                .size(10.5)
                                .color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BG_SURFACE)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .min_size(Vec2::new(0.0, 24.0)),
                    )
                    .clicked()
            {
                actions.generate_proxies = true;
            }
        });
    });

    ui.add_space(6.0);

    // Amber missing-media banner with one-click Auto-Relink & Locate Folder… when any asset is offline
    let missing_ids = state.missing_asset_ids().clone();
    if !missing_ids.is_empty() {
        show_missing_media_banner(ui, lang, missing_ids.len(), actions);
        ui.add_space(6.0);
    }

    // Dedicated full-width quick-create row (4 buttons wide, or 2×2 compact grid when narrow)
    // so "Aa 文字", "■ 纯色", "♪ 配音", and "● 录音" are always visible and unmistakable.
    let avail_w = ui.available_width();
    let vo_open = state.voiceover.open;
    let rec_fill = if vo_open {
        Color32::from_rgb(0x6E, 0x20, 0x25)
    } else {
        Color32::from_rgb(0x46, 0x22, 0x26)
    };
    let rec_stroke = if vo_open {
        Color32::from_rgb(0xE0, 0x3E, 0x3E)
    } else {
        theme::BORDER
    };

    let render_text_btn = |ui: &mut egui::Ui, w: f32, actions: &mut UiActions| {
        if ui
            .add(
                egui::Button::new(
                    RichText::new(format!("Aa {}", tr(lang, TextKey::AddTextClip)))
                        .size(11.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::CLIP_TEXT)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .min_size(Vec2::new(w, 26.0)),
            )
            .on_hover_text(tr(lang, TextKey::AddTextClip))
            .clicked()
        {
            actions.add_text_at_playhead = true;
        }
    };
    let render_solid_btn = |ui: &mut egui::Ui, w: f32, actions: &mut UiActions| {
        if ui
            .add(
                egui::Button::new(
                    RichText::new(format!("■ {}", tr(lang, TextKey::AddSolidClip)))
                        .size(11.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::CLIP_SOLID)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .min_size(Vec2::new(w, 26.0)),
            )
            .on_hover_text(tr(lang, TextKey::AddSolidClip))
            .clicked()
        {
            actions.add_solid_at_playhead = true;
        }
    };
    let render_tts_btn = |ui: &mut egui::Ui, w: f32, actions: &mut UiActions| {
        if ui
            .add(
                egui::Button::new(
                    RichText::new(format!("♪ {}", tr(lang, TextKey::AddVoiceover)))
                        .size(11.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::CLIP_AUDIO)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .min_size(Vec2::new(w, 26.0)),
            )
            .on_hover_text(tr(lang, TextKey::TtsTitle))
            .clicked()
        {
            actions.open_tts_modal = true;
        }
    };
    let render_rec_btn = |ui: &mut egui::Ui, w: f32, actions: &mut UiActions| {
        if ui
            .add(
                egui::Button::new(
                    RichText::new(format!("● {}", tr(lang, TextKey::RecordVoiceover)))
                        .size(11.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(rec_fill)
                .stroke(Stroke::new(1.0, rec_stroke))
                .min_size(Vec2::new(w, 26.0)),
            )
            .on_hover_text(tr(lang, TextKey::VoiceoverBarTitle))
            .clicked()
        {
            actions.toggle_voiceover_bar = true;
        }
    };

    if avail_w >= 276.0 {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let btn_w = ((avail_w - 12.0) / 4.0).max(52.0);
            render_text_btn(ui, btn_w, actions);
            render_solid_btn(ui, btn_w, actions);
            render_tts_btn(ui, btn_w, actions);
            render_rec_btn(ui, btn_w, actions);
        });
    } else {
        let btn_w = ((avail_w - 5.0) / 2.0).max(56.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            render_text_btn(ui, btn_w, actions);
            render_solid_btn(ui, btn_w, actions);
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            render_tts_btn(ui, btn_w, actions);
            render_rec_btn(ui, btn_w, actions);
        });
    }

    ui.add_space(6.0);

    // Search bar + toggle for manual path paste row
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let search_w = (ui.available_width() - 28.0).max(80.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.media_search)
                .desired_width(search_w)
                .hint_text(tr(lang, TextKey::SearchMediaPlaceholder)),
        );
        let paste_toggle = egui::Button::new(
            RichText::new("/")
                .monospace()
                .size(11.5)
                .color(if state.show_manual_import {
                    theme::ACCENT
                } else {
                    theme::TEXT_MUTED
                }),
        )
        .fill(theme::BG_SURFACE)
        .stroke(Stroke::new(
            1.0,
            if state.show_manual_import {
                theme::ACCENT
            } else {
                theme::BORDER
            },
        ))
        .min_size(Vec2::new(24.0, 22.0));
        if ui
            .add(paste_toggle)
            .on_hover_text(tr(lang, TextKey::ManualPathPlaceholder))
            .clicked()
        {
            state.show_manual_import = !state.show_manual_import;
        }
    });

    // Collapsible manual path paste row (always shown if user opened it or typed something)
    if state.show_manual_import || !state.manual_import_path.is_empty() {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let input_w = (ui.available_width() - 46.0).max(80.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.manual_import_path)
                    .desired_width(input_w)
                    .hint_text(tr(lang, TextKey::ManualPathPlaceholder)),
            );
            let submitted = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked_add = ui
                .add(
                    egui::Button::new(RichText::new(tr(lang, TextKey::ImportPathButton)).size(11.0))
                        .min_size(Vec2::new(40.0, 22.0)),
                )
                .clicked();

            if (submitted || clicked_add) && !state.manual_import_path.trim().is_empty() {
                let raw = state.manual_import_path.trim().to_string();
                if raw.starts_with("http://") || raw.starts_with("https://") {
                    actions.download_media_url = Some(raw);
                    state.manual_import_path.clear();
                } else {
                    let parsed = parse_user_path(&raw);
                    if !parsed.as_os_str().is_empty() {
                        actions.import_paths.push(parsed);
                        state.manual_import_path.clear();
                    }
                }
            }
        });
    }

    ui.add_space(6.0);

    // Phase 6: MediaFolders chip bar (`All` + user folders + `+ Folder`)
    let folders_snapshot: Vec<MediaFolder> = state.active_project().media_folders.clone();
    let mut folder_to_delete: Option<FolderId> = None;
    let mut folder_to_create: Option<String> = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        let all_active = state.active_media_folder.is_none();
        if ui
            .add(
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::AllMediaFolder))
                        .size(10.5)
                        .color(if all_active {
                            Color32::WHITE
                        } else {
                            theme::TEXT_MUTED
                        }),
                )
                .fill(if all_active {
                    theme::ACCENT
                } else {
                    theme::BG_SURFACE
                })
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(10)),
            )
            .clicked()
        {
            state.active_media_folder = None;
        }
        for folder in &folders_snapshot {
            let active = state.active_media_folder.as_ref() == Some(&folder.id);
            let label = format!("{} ({})", folder.name, folder.asset_ids.len());
            let resp = ui.add(
                egui::Button::new(
                    RichText::new(label)
                        .size(10.5)
                        .color(if active {
                            Color32::WHITE
                        } else {
                            theme::TEXT_PRIMARY
                        }),
                )
                .fill(if active {
                    theme::ACCENT
                } else {
                    theme::BG_SURFACE
                })
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(10)),
            );
            if resp.clicked() {
                state.active_media_folder = Some(folder.id.clone());
            }
            resp.context_menu(|ui| {
                if ui.button(tr(lang, TextKey::DeleteFolder)).clicked() {
                    folder_to_delete = Some(folder.id.clone());
                    ui.close_menu();
                }
            });
        }
        if ui
            .add(
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::NewFolderButton))
                        .size(10.5)
                        .color(theme::TEXT_MUTED),
                )
                .fill(theme::BG_PANEL)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(10)),
            )
            .clicked()
        {
            state.show_new_folder_input = !state.show_new_folder_input;
        }
    });
    if state.show_new_folder_input {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.new_folder_name)
                    .desired_width((ui.available_width() - 36.0).max(80.0))
                    .hint_text(tr(lang, TextKey::NewFolderHint)),
            );
            let submit = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ok_click = ui.small_button("✓").clicked();
            if (submit || ok_click) && !state.new_folder_name.trim().is_empty() {
                folder_to_create = Some(state.new_folder_name.trim().to_string());
                state.new_folder_name.clear();
                state.show_new_folder_input = false;
            }
        });
    }
    if let Some(name) = folder_to_create {
        state.create_media_folder(&name);
    }
    if let Some(fid) = folder_to_delete {
        state.delete_media_folder(&fid);
    }

    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);

    // Clone filtered assets to avoid borrowing `state` while mutating `state.selected_asset`.
    let assets_snapshot: Vec<MediaAsset> = state.active_project().assets.clone();
    let transcripts_snapshot = state.active_project().asset_transcripts.clone();
    let folders_for_filter: Vec<MediaFolder> = state.active_project().media_folders.clone();
    let active_folder_asset_ids: Option<std::collections::HashSet<AssetId>> =
        state.active_media_folder.as_ref().and_then(|fid| {
            folders_for_filter
                .iter()
                .find(|f| &f.id == fid)
                .map(|f| f.asset_ids.iter().cloned().collect())
        });
    let total_assets = assets_snapshot.len();
    let filtered: Vec<&MediaAsset> = filter_assets_with_notes_and_transcripts(
        &assets_snapshot,
        &state.media_search,
        &state.asset_notes_cache,
        &transcripts_snapshot,
    )
    .into_iter()
    .filter(|a| {
        active_folder_asset_ids
            .as_ref()
            .is_none_or(|set| set.contains(&a.id))
    })
    .collect();

    if total_assets == 0 {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(tr(lang, TextKey::MediaEmptyHint))
                    .size(12.0)
                    .color(theme::TEXT_MUTED),
            );
        });
        return;
    }

    if filtered.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(tr(lang, TextKey::NoMatchingMedia))
                    .size(12.0)
                    .color(theme::TEXT_MUTED),
            );
        });
        return;
    }

    let mut newly_selected: Option<AssetId> = None;
    let mut assign_folder_action: Option<(AssetId, Option<FolderId>)> = None;
    let mut hover_scrub_popover: Option<(Rect, egui::TextureId, Micros, f32, String)> = None;

    egui::ScrollArea::vertical()
        .id_salt("media_bin_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for asset in filtered {
                let is_selected = state.selected_asset.as_ref() == Some(&asset.id);
                let is_missing = missing_ids.contains(&asset.id);
                let peaks = state.asset_cache.waveforms.get(&asset.id);

                let card_frame = egui::Frame::new()
                    .fill(if is_selected {
                        theme::BG_ELEVATED
                    } else {
                        theme::BG_SURFACE
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if is_selected {
                            theme::ACCENT
                        } else if is_missing {
                            Color32::from_rgb(0xD9, 0x77, 0x06)
                        } else {
                            theme::BORDER
                        },
                    ))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(6));

                let mut append_clicked = false;
                let mut append_btn_rect = Rect::NOTHING;
                let frame_resp = card_frame.show(ui, |ui| {
                    ui.set_width((ui.available_width()).max(160.0));
                    ui.horizontal(|ui| {
                        // Thumbnail box with Phase 6 SourcePreview hover-scrubbing
                        let (thumb_rect, thumb_resp) =
                            ui.allocate_exact_size(Vec2::new(THUMB_W, THUMB_H), Sense::hover());
                        let mut scrub_frac: Option<f32> = None;
                        let thumb_tex = if asset.kind == MediaKind::Video
                            && asset.duration_us > 0
                            && let Some(pos) = thumb_resp.hover_pos()
                        {
                            let frac = ((pos.x - thumb_rect.left()) / thumb_rect.width().max(1.0))
                                .clamp(0.0, 0.999);
                            let target_us =
                                ((asset.duration_us as f64) * (frac as f64)).round() as Micros;
                            scrub_frac = Some(frac);
                            let tex = renderer.asset_scrub_thumbnail(
                                ui.ctx(),
                                asset,
                                &state.asset_cache,
                                target_us,
                            );
                            if let Some(tid) = tex {
                                hover_scrub_popover = Some((
                                    thumb_rect,
                                    tid,
                                    target_us,
                                    frac,
                                    asset.name.clone(),
                                ));
                            }
                            tex
                        } else {
                            renderer.asset_thumbnail(ui.ctx(), asset, &state.asset_cache)
                        };
                        paint_asset_thumb(
                            ui,
                            thumb_rect,
                            asset,
                            thumb_tex,
                            peaks.map(|v| v.as_slice()),
                            lang,
                        );
                        if let Some(frac) = scrub_frac {
                            let sx = thumb_rect.left() + thumb_rect.width() * frac;
                            ui.painter().line_segment(
                                [pos2(sx, thumb_rect.top()), pos2(sx, thumb_rect.bottom())],
                                Stroke::new(1.5, theme::ACCENT),
                            );
                        }

                        // Name & metadata column
                        let info_w = (ui.available_width() - 28.0).max(60.0);
                        ui.vertical(|ui| {
                            ui.set_max_width(info_w);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&asset.name)
                                        .size(12.0)
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .truncate(),
                            );
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(
                                    RichText::new(format_asset_duration(asset.duration_us))
                                        .monospace()
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                                ui.label(
                                    RichText::new(format_asset_metadata(lang, asset))
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                                if is_missing {
                                    ui.label(
                                        RichText::new(tr(lang, TextKey::MediaOfflineBadge))
                                            .size(9.5)
                                            .strong()
                                            .color(Color32::from_rgb(0xFB, 0xBF, 0x24)),
                                    )
                                    .on_hover_text(&asset.path);
                                }
                                if state.proxy_ready_assets.contains(&asset.id) {
                                    ui.label(
                                        RichText::new(tr(lang, TextKey::ProxyReadyBadge))
                                            .size(9.5)
                                            .strong()
                                            .color(Color32::from_rgb(0x4A, 0xDE, 0x80)),
                                    );
                                }
                                if let Some(note) = state.asset_notes_cache.get(&asset.id) {
                                    ui.label(
                                        RichText::new("✦")
                                            .size(10.5)
                                            .color(theme::ACCENT),
                                    )
                                    .on_hover_text(format!(
                                        "{}\n{note}",
                                        tr(lang, TextKey::MediaNoteLabel)
                                    ));
                                }
                            });
                        });

                        // Quick append `+` and manual note edit `✎` buttons
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            let btn_resp = ui
                                .add(
                                    egui::Button::new(RichText::new("+").strong().size(13.0))
                                        .fill(theme::BG_PANEL)
                                        .stroke(Stroke::new(1.0, theme::BORDER))
                                        .min_size(Vec2::new(22.0, 22.0)),
                                )
                                .on_hover_text(tr(lang, TextKey::AppendToTimeline));
                            let note_btn = ui
                                .add(
                                    egui::Button::new(RichText::new("✎").size(10.5))
                                        .fill(theme::BG_PANEL)
                                        .stroke(Stroke::new(1.0, theme::BORDER))
                                        .min_size(Vec2::new(20.0, 22.0)),
                                )
                                .on_hover_text(tr(lang, TextKey::EditNoteTip));
                            append_btn_rect = btn_resp.rect.union(note_btn.rect);
                            if btn_resp.clicked() {
                                append_clicked = true;
                            }
                            if note_btn.clicked() {
                                if state.editing_note_asset.as_ref() == Some(&asset.id) {
                                    state.editing_note_asset = None;
                                } else {
                                    state.editing_note_asset = Some(asset.id.clone());
                                    state.editing_note_text = state
                                        .asset_notes_cache
                                        .get(&asset.id)
                                        .cloned()
                                        .unwrap_or_default();
                                }
                            }
                        });
                    });
                });

                // Inline manual media note editor (persists to SQLite FTS5 MediaNotesStore)
                if state.editing_note_asset.as_ref() == Some(&asset.id) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let w = (ui.available_width() - 48.0).max(80.0);
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut state.editing_note_text)
                                .desired_width(w)
                                .hint_text(tr(lang, TextKey::NotePlaceholder)),
                        );
                        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if enter || ui.small_button(tr(lang, TextKey::SaveNoteBtn)).clicked() {
                            actions.save_asset_note =
                                Some((asset.id.clone(), state.editing_note_text.trim().to_string()));
                            state.editing_note_asset = None;
                        }
                    });
                }

                anchors
                    .asset_card_rects
                    .insert(asset.id.clone(), frame_resp.response.rect);

                let interact_rect = card_body_interact_rect(frame_resp.response.rect, append_btn_rect);
                let mut interact = ui.interact(
                    interact_rect,
                    ui.make_persistent_id(("media_card", &asset.id)),
                    Sense::click_and_drag(),
                );
                if let Some(note) = state.asset_notes_cache.get(&asset.id) {
                    interact = interact.on_hover_text(format!(
                        "{}\n{note}",
                        tr(lang, TextKey::MediaNoteLabel)
                    ));
                }

                if interact.clicked() {
                    newly_selected = Some(asset.id.clone());
                }
                if interact.double_clicked() || append_clicked {
                    newly_selected = Some(asset.id.clone());
                    actions.append_asset = Some(asset.id.clone());
                }
                if interact.dragged() {
                    egui::DragAndDrop::set_payload(ui.ctx(), asset.id.clone());
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    egui::show_tooltip_at_pointer(
                        ui.ctx(),
                        ui.layer_id(),
                        egui::Id::new("media_drag_preview"),
                        |ui| {
                            ui.label(
                                RichText::new(&asset.name)
                                    .size(11.5)
                                    .color(theme::TEXT_PRIMARY),
                            );
                        },
                    );
                }
                if !folders_for_filter.is_empty() {
                    interact.context_menu(|ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::MoveToFolder))
                                .size(11.0)
                                .color(theme::TEXT_MUTED),
                        );
                        for folder in &folders_for_filter {
                            if ui.button(&folder.name).clicked() {
                                assign_folder_action =
                                    Some((asset.id.clone(), Some(folder.id.clone())));
                                ui.close_menu();
                            }
                        }
                        if ui.button(tr(lang, TextKey::RemoveFromFolder)).clicked() {
                            assign_folder_action = Some((asset.id.clone(), None));
                            ui.close_menu();
                        }
                    });
                }
            }
        });

    if let Some((aid, fid)) = assign_folder_action {
        state.assign_asset_to_folder(&aid, fid.as_ref());
    }

    if let Some(id) = newly_selected {
        state.selected_asset = Some(id);
    }

    // Floating crisp SourcePreview popover while hover-scrubbing a video thumbnail.
    if let Some((anchor, tex_id, scrub_us, frac, name)) = hover_scrub_popover {
        let pop_w = 192.0;
        let pop_h = 108.0;
        let screen = ui.ctx().screen_rect();
        let x = (anchor.right() + 10.0).min(screen.right() - pop_w - 8.0);
        let y = (anchor.top() - 16.0).clamp(screen.top() + 8.0, screen.bottom() - pop_h - 28.0);
        egui::Area::new(egui::Id::new("media_source_preview_popover"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(pos2(x, y))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(theme::BG_APP)
                    .stroke(Stroke::new(1.0, theme::ACCENT))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        let (img_rect, _) =
                            ui.allocate_exact_size(Vec2::new(pop_w, pop_h), Sense::hover());
                        let p = ui.painter();
                        p.image(
                            tex_id,
                            img_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                        // Progress track & playhead hairline
                        let bar_y = img_rect.bottom() - 4.0;
                        p.line_segment(
                            [pos2(img_rect.left() + 4.0, bar_y), pos2(img_rect.right() - 4.0, bar_y)],
                            Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 255, 255, 70)),
                        );
                        let sx = img_rect.left() + 4.0 + (img_rect.width() - 8.0) * frac;
                        p.line_segment(
                            [pos2(img_rect.left() + 4.0, bar_y), pos2(sx, bar_y)],
                            Stroke::new(2.5, theme::ACCENT),
                        );
                        let secs = (scrub_us as f64) / (MICROS_PER_SEC as f64);
                        let tc = format!("{:02}:{:04.1}", (secs as u64) / 60, secs % 60.0);
                        p.text(
                            pos2(img_rect.right() - 6.0, img_rect.bottom() - 10.0),
                            egui::Align2::RIGHT_BOTTOM,
                            tc,
                            egui::FontId::monospace(10.0),
                            Color32::WHITE,
                        );
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(name).size(10.0).color(theme::TEXT_MUTED),
                            )
                            .truncate(),
                        );
                    });
            });
    }
}

fn paint_asset_thumb(
    ui: &egui::Ui,
    rect: Rect,
    asset: &MediaAsset,
    tex_id: Option<egui::TextureId>,
    waveform: Option<&[f32]>,
    lang: Lang,
) {
    let painter = ui.painter();
    let bg = match asset.kind {
        MediaKind::Audio => theme::CLIP_AUDIO,
        MediaKind::Video => theme::BG_APP,
        MediaKind::Image => theme::BG_APP,
    };
    painter.rect_filled(rect, CornerRadius::same(3), bg);

    if let Some(tid) = tex_id {
        painter.image(
            tid,
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else if asset.kind == MediaKind::Audio {
        // Stylized mini waveform inside audio card thumbnail
        let bars = 14usize;
        let pad_x = 6.0;
        let step = (rect.width() - pad_x * 2.0) / (bars as f32);
        let mid_y = rect.center().y;
        let max_half_h = rect.height() * 0.36;
        for i in 0..bars {
            let amp = if let Some(peaks) = waveform
                && !peaks.is_empty()
            {
                let idx = (i * peaks.len()) / bars;
                peaks[idx].clamp(0.15, 1.0)
            } else {
                // Clean deterministic placeholder bars while waveform loads
                let phase = ((i as f32) * 0.9).sin().abs();
                0.25 + 0.65 * phase
            };
            let x = rect.min.x + pad_x + (i as f32 + 0.5) * step;
            let h = (amp * max_half_h).max(2.0);
            painter.line_segment(
                [pos2(x, mid_y - h), pos2(x, mid_y + h)],
                Stroke::new(2.0, Color32::from_rgb(0x6C, 0xC0, 0x8B)),
            );
        }
    } else {
        let badge = match asset.kind {
            MediaKind::Video => tr(lang, TextKey::BadgeVideo),
            MediaKind::Image => tr(lang, TextKey::BadgeImage),
            MediaKind::Audio => tr(lang, TextKey::BadgeAudio),
        };
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            badge,
            egui::FontId::proportional(10.0),
            theme::TEXT_MUTED,
        );
    }

    painter.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::MediaBinMode;
    use mcp_server::{LibraryClipRange, LibraryItem};
    use project_model::{DelogoMode, DelogoRegion};

    #[test]
    fn media_bin_library_tab_renders_cleanly_in_both_languages() {
        let mut state = EditorState::new();
        state.media_bin_mode = MediaBinMode::Library;
        state.library_default_dir = "/Users/demo/Movies/CollieCut/Library".to_string();
        state.library_loaded_once = true;
        state.library_needs_reload = false;
        state.library_items = vec![LibraryItem {
            id: 1,
            path: "/Users/demo/Movies/CollieCut/Library/05_竹叶水滴微距慢镜.mp4".to_string(),
            root_label: "禅意素材库".to_string(),
            content_hash: "0123456789abcdef0123456789abcdef".to_string(),
            name: "05_竹叶水滴微距慢镜.mp4".to_string(),
            media_kind: "video".to_string(),
            width: 1920,
            height: 1080,
            duration_sec: 12.5,
            fps: 30.0,
            orientation: "landscape".to_string(),
            auto_tags: vec!["竹叶".to_string(), "微距".to_string()],
            mood_tags: vec!["禅意".to_string(), "安静".to_string()],
            notes: "竹叶水滴特写".to_string(),
            delogos: vec![DelogoRegion {
                x: 0.78,
                y: 0.04,
                w: 0.18,
                h: 0.08,
                mode: DelogoMode::EdgeInpaint,
                feather: 0.01,
                ..DelogoRegion::default()
            }],
            ranges: vec![LibraryClipRange {
                start: 2.0,
                end: 7.5,
                label: "水滴落下".to_string(),
                mood: Some("克制".to_string()),
            }],
            missing: false,
        }];

        for lang in [Lang::ZhCn, Lang::En] {
            state.lang = lang;
            let ctx = egui::Context::default();
            let mut actions = UiActions::default();
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::SidePanel::left(egui::Id::new(("test_media_bin_lib", lang)))
                    .default_width(260.0)
                    .show(ctx, |ui| {
                        show_mode_switch(ui, &mut state);
                        ui.add_space(6.0);
                        show_library_tab(ui, &mut state, &mut actions);
                    });
            });
            assert!(
                !out.shapes.is_empty(),
                "expected non-empty egui shapes for Library tab in {lang:?}"
            );
            assert!(actions.import_paths.is_empty());
        }
    }

    #[test]
    fn switching_project_to_library_tab_marks_library_for_reload() {
        let mut state = EditorState::new();
        state.media_bin_mode = MediaBinMode::Project;
        state.library_loaded_once = true;
        state.library_needs_reload = false;

        let ctx = egui::Context::default();
        let screen = Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(300.0, 200.0)));
        let mut switch_rect = Rect::NOTHING;

        // Pass 1: lay out mode switcher inside a bounded panel to get its exact rect.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_mode_switch(ui, &mut state);
                    switch_rect = ui.min_rect();
                });
            },
        );

        let click_pos = pos2(
            switch_rect.left() + switch_rect.width() * 0.75,
            switch_rect.top() + 11.0,
        );

        // Pass 2: hover over the Library segment.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(click_pos)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_mode_switch(ui, &mut state);
                });
            },
        );

        // Pass 3: press primary button.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_mode_switch(ui, &mut state);
                });
            },
        );

        // Pass 4: release primary button -> triggers `.clicked()`.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_mode_switch(ui, &mut state);
                });
            },
        );

        assert_eq!(state.media_bin_mode, MediaBinMode::Library);
        assert!(
            state.library_needs_reload,
            "transitioning from Project -> Library must mark library_needs_reload even when already loaded once"
        );
    }

    #[test]
    fn missing_media_banner_fits_min_dock_width_and_emits_actions_bilingually() {
        use crate::ui::review_panel::{LEFT_DOCK_INNER_MARGIN, LEFT_DOCK_MIN_WIDTH};

        let min_inner_w = LEFT_DOCK_MIN_WIDTH - (LEFT_DOCK_INNER_MARGIN as f32) * 2.0;
        let screen = Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(min_inner_w, 320.0)));

        for lang in [Lang::ZhCn, Lang::En] {
            let ctx = egui::Context::default();
            theme::configure_fonts_and_style(&ctx);

            let mut observed_max_x = 0.0_f32;
            let mut banner_rect = Rect::NOTHING;
            let mut actions = UiActions::default();

            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: screen,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            let resp = ui.scope(|ui| {
                                show_missing_media_banner(ui, lang, 3, &mut actions);
                            });
                            banner_rect = resp.response.rect;
                            observed_max_x = banner_rect.max.x;
                        });
                },
            );

            assert!(
                observed_max_x <= min_inner_w + 0.5,
                "missing-media banner overflowed min inner dock width {min_inner_w}px in {lang:?}: max_x={observed_max_x}"
            );

            // Click left button (Auto-Relink)
            let left_btn = pos2(banner_rect.left() + banner_rect.width() * 0.25, banner_rect.bottom() - 15.0);
            for events in [
                vec![egui::Event::PointerMoved(left_btn)],
                vec![
                    egui::Event::PointerMoved(left_btn),
                    egui::Event::PointerButton {
                        pos: left_btn,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                vec![
                    egui::Event::PointerMoved(left_btn),
                    egui::Event::PointerButton {
                        pos: left_btn,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            ] {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: screen,
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |ui| {
                                show_missing_media_banner(ui, lang, 3, &mut actions);
                            });
                    },
                );
            }
            assert!(
                actions.relink_missing_from_library,
                "clicking Auto-Relink button should set actions.relink_missing_from_library in {lang:?}"
            );

            // Click right button (Locate Folder…)
            actions = UiActions::default();
            let right_btn = pos2(banner_rect.left() + banner_rect.width() * 0.75, banner_rect.bottom() - 15.0);
            for events in [
                vec![egui::Event::PointerMoved(right_btn)],
                vec![
                    egui::Event::PointerMoved(right_btn),
                    egui::Event::PointerButton {
                        pos: right_btn,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                vec![
                    egui::Event::PointerMoved(right_btn),
                    egui::Event::PointerButton {
                        pos: right_btn,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            ] {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: screen,
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |ui| {
                                show_missing_media_banner(ui, lang, 3, &mut actions);
                            });
                    },
                );
            }
            assert!(
                actions.relink_missing_pick_folder,
                "clicking Locate Folder button should set actions.relink_missing_pick_folder in {lang:?}"
            );
        }
    }
}
