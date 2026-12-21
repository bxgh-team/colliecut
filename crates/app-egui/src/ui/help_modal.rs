use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};

use crate::i18n::{Lang, TextKey, tr};
use crate::state::EditorState;
use crate::theme;

/// Platform-aware primary modifier glyph (`"⌘"` on macOS, `"Ctrl"` on Windows/Linux).
pub const fn primary_mod_label() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "⌘"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Ctrl"
    }
}

/// A single shortcut keycap + localized description entry in the Help modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutEntry {
    pub keys: String,
    pub description: &'static str,
    pub accent_magic: bool,
}

/// A titled group card of related keyboard shortcuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutGroup {
    pub title: &'static str,
    pub entries: Vec<ShortcutEntry>,
}

fn mod_prefix() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "⌘"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Ctrl+"
    }
}

fn shift_label() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "⇧"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Shift+"
    }
}

fn alt_label() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "⌥"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Alt+"
    }
}

/// Builds the 4 localized shortcut cheatsheet groups rendered inside the Help modal.
pub fn shortcut_help_groups(lang: Lang) -> Vec<ShortcutGroup> {
    let m = mod_prefix();
    let sh = shift_label();
    let alt = alt_label();

    vec![
        ShortcutGroup {
            title: tr(lang, TextKey::HelpGroupPlayback),
            entries: vec![
                ShortcutEntry {
                    keys: "Space".to_string(),
                    description: tr(lang, TextKey::HelpPlayPause),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "F / Esc".to_string(),
                    description: match lang {
                        Lang::ZhCn => "放大预览 / 返回剪辑",
                        Lang::En => "Expand preview / Return to editor",
                    },
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "J / K / L".to_string(),
                    description: tr(lang, TextKey::HelpShuttleJkl),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "← / →".to_string(),
                    description: tr(lang, TextKey::HelpStepFrames),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "↑ / ↓".to_string(),
                    description: tr(lang, TextKey::HelpJumpEdits),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "Home / End".to_string(),
                    description: tr(lang, TextKey::HelpJumpStartEnd),
                    accent_magic: false,
                },
            ],
        },
        ShortcutGroup {
            title: tr(lang, TextKey::HelpGroupEditing),
            entries: vec![
                ShortcutEntry {
                    keys: "V / B".to_string(),
                    description: tr(lang, TextKey::HelpSelectBlade),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "S / N".to_string(),
                    description: tr(lang, TextKey::HelpSplitSnap),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "Q".to_string(),
                    description: tr(lang, TextKey::HelpRippleTrimStart),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "W".to_string(),
                    description: tr(lang, TextKey::HelpRippleTrimEnd),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("Del / {sh}Del"),
                    description: tr(lang, TextKey::HelpDeleteRipple),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("{m}D"),
                    description: tr(lang, TextKey::HelpDuplicate),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("I / O / {alt}X"),
                    description: tr(lang, TextKey::HelpInOutRange),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: "M".to_string(),
                    description: tr(lang, TextKey::HelpAddMarker),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("{sh}M"),
                    description: tr(lang, TextKey::HelpQuickReviewPin),
                    accent_magic: false,
                },
            ],
        },
        ShortcutGroup {
            title: tr(lang, TextKey::HelpGroupZoom),
            entries: vec![
                ShortcutEntry {
                    keys: format!("{m}+ / {m}-"),
                    description: tr(lang, TextKey::HelpZoomInOut),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("{m}0"),
                    description: tr(lang, TextKey::HelpZoomFit),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("{} + Scroll", primary_mod_label()),
                    description: tr(lang, TextKey::HelpZoomScroll),
                    accent_magic: false,
                },
            ],
        },
        ShortcutGroup {
            title: tr(lang, TextKey::HelpGroupProjectAi),
            entries: vec![
                ShortcutEntry {
                    keys: format!("{m}N / {m}O / {m}I"),
                    description: tr(lang, TextKey::HelpFileOps),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("{m}S / {m}{sh}S / {m}E"),
                    description: tr(lang, TextKey::HelpSaveExport),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("{m}Z / {m}{sh}Z"),
                    description: tr(lang, TextKey::HelpUndoRedo),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("{m}K"),
                    description: tr(lang, TextKey::HelpToggleMagic),
                    accent_magic: true,
                },
                ShortcutEntry {
                    keys: format!("{m},"),
                    description: tr(lang, TextKey::HelpOpenSettings),
                    accent_magic: false,
                },
                ShortcutEntry {
                    keys: format!("? / F1 / {m}/"),
                    description: tr(lang, TextKey::HelpToggleHelp),
                    accent_magic: false,
                },
            ],
        },
    ]
}

/// Renders the centered, dark Editroom-styled interactive Keyboard Shortcuts cheatsheet modal.
pub fn show(ctx: &egui::Context, state: &mut EditorState) {
    if !state.help_modal_open {
        return;
    }

    let lang = state.lang;
    let groups = shortcut_help_groups(lang);
    let mut open = state.help_modal_open;
    let mut close_clicked = false;

    egui::Window::new(tr(lang, TextKey::HelpTitle))
        .id(egui::Id::new("help_modal_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(660.0, 0.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);

            // Top row: Playback & Navigation | Editing & Tools
            ui.columns(2, |cols| {
                render_group_card(&mut cols[0], &groups[0]);
                render_group_card(&mut cols[1], &groups[1]);
            });

            // Bottom row: Timeline Zoom | Project & AI
            ui.columns(2, |cols| {
                render_group_card(&mut cols[0], &groups[2]);
                render_group_card(&mut cols[1], &groups[3]);
            });

            ui.separator();

            // Footer: subtle dismiss hint on left, Close pill on right
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::HelpSubtitle))
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let close_btn = egui::Button::new(
                        RichText::new(tr(lang, TextKey::Close))
                            .color(theme::BG_APP)
                            .strong()
                            .size(12.0),
                    )
                    .fill(Color32::WHITE)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(14))
                    .min_size(Vec2::new(72.0, 26.0));
                    if ui.add(close_btn).clicked() {
                        close_clicked = true;
                    }
                });
            });
        });

    state.help_modal_open = open && !close_clicked;
}

fn render_group_card(ui: &mut egui::Ui, group: &ShortcutGroup) {
    egui::Frame::new()
        .fill(theme::BG_PANEL)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;

            ui.label(
                RichText::new(group.title)
                    .size(11.5)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            ui.add_space(2.0);

            for entry in &group.entries {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(entry.description)
                            .size(11.5)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        render_keycap_pill(ui, &entry.keys, entry.accent_magic);
                    });
                });
            }
        });
}

fn render_keycap_pill(ui: &mut egui::Ui, keys: &str, accent_magic: bool) {
    let (fill, stroke_color, text_color) = if accent_magic {
        (
            Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, 42),
            theme::MAGIC_ACCENT,
            theme::TEXT_PRIMARY,
        )
    } else {
        (theme::BG_ELEVATED, theme::BORDER, theme::TEXT_PRIMARY)
    };

    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke_color))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(keys)
                    .monospace()
                    .size(10.5)
                    .color(text_color),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_modal_editing_group_lists_q_and_w_ripple_trim_shortcuts() {
        for lang in [Lang::ZhCn, Lang::En] {
            let groups = shortcut_help_groups(lang);
            let editing = groups
                .iter()
                .find(|g| g.title == tr(lang, TextKey::HelpGroupEditing))
                .expect("editing shortcut group");
            assert!(
                editing
                    .entries
                    .iter()
                    .any(|e| e.keys == "Q" && e.description == tr(lang, TextKey::HelpRippleTrimStart)),
                "missing Q Ripple Trim Start entry for {lang:?}"
            );
            assert!(
                editing
                    .entries
                    .iter()
                    .any(|e| e.keys == "W" && e.description == tr(lang, TextKey::HelpRippleTrimEnd)),
                "missing W Ripple Trim End entry for {lang:?}"
            );
        }
    }
}
