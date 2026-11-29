use std::collections::HashMap;

use egui::{Align, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, Vec2, pos2};
use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{AssetId, MediaAsset, MediaKind, Transcript};

use crate::file_dialog::parse_user_path;
use crate::i18n::{Lang, TextKey, tr};
use crate::state::EditorState;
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

/// Renders the left Media Library panel.
pub fn show(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    renderer: &mut MonitorRenderer,
    actions: &mut UiActions,
    anchors: &mut UiLayoutAnchors,
) {
    let lang = state.lang;

    // Header row: MEDIA + Import action
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::MediaBinTitle))
                .size(12.0)
                .strong()
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
        });
    });

    ui.add_space(6.0);

    // Dedicated full-width quick-create row so "Aa 文字" and "■ 纯色" are always visible and unmistakable.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let btn_w = ((ui.available_width() - 6.0) * 0.5).max(70.0);
        if ui
            .add(
                egui::Button::new(
                    RichText::new(format!("Aa  {}", tr(lang, TextKey::AddTextClip)))
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::CLIP_TEXT)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .min_size(Vec2::new(btn_w, 26.0)),
            )
            .on_hover_text(tr(lang, TextKey::AddTextClip))
            .clicked()
        {
            actions.add_text_at_playhead = true;
        }

        if ui
            .add(
                egui::Button::new(
                    RichText::new(format!("■  {}", tr(lang, TextKey::AddSolidClip)))
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::CLIP_SOLID)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .min_size(Vec2::new(btn_w, 26.0)),
            )
            .on_hover_text(tr(lang, TextKey::AddSolidClip))
            .clicked()
        {
            actions.add_solid_at_playhead = true;
        }
    });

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
                let parsed = parse_user_path(&state.manual_import_path);
                if !parsed.as_os_str().is_empty() {
                    actions.import_paths.push(parsed);
                    state.manual_import_path.clear();
                }
            }
        });
    }

    ui.add_space(6.0);
    ui.separator();
    ui.add_space(4.0);

    // Clone filtered assets to avoid borrowing `state` while mutating `state.selected_asset`.
    let assets_snapshot: Vec<MediaAsset> = state.active_project().assets.clone();
    let transcripts_snapshot = state.active_project().asset_transcripts.clone();
    let total_assets = assets_snapshot.len();
    let filtered: Vec<&MediaAsset> = filter_assets_with_notes_and_transcripts(
        &assets_snapshot,
        &state.media_search,
        &state.asset_notes_cache,
        &transcripts_snapshot,
    );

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

    egui::ScrollArea::vertical()
        .id_salt("media_bin_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for asset in filtered {
                let is_selected = state.selected_asset.as_ref() == Some(&asset.id);
                let thumb_tex = renderer.asset_thumbnail(ui.ctx(), asset, &state.asset_cache);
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
                        // Thumbnail box
                        let (thumb_rect, _) =
                            ui.allocate_exact_size(Vec2::new(THUMB_W, THUMB_H), Sense::hover());
                        paint_asset_thumb(ui, thumb_rect, asset, thumb_tex, peaks.map(|v| v.as_slice()), lang);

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

                        // Quick append `+` button
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let btn_resp = ui
                                .add(
                                    egui::Button::new(RichText::new("+").strong().size(13.0))
                                        .fill(theme::BG_PANEL)
                                        .stroke(Stroke::new(1.0, theme::BORDER))
                                        .min_size(Vec2::new(22.0, 22.0)),
                                )
                                .on_hover_text(tr(lang, TextKey::AppendToTimeline));
                            append_btn_rect = btn_resp.rect;
                            if btn_resp.clicked() {
                                append_clicked = true;
                            }
                        });
                    });
                });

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
            }
        });

    if let Some(id) = newly_selected {
        state.selected_asset = Some(id);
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
