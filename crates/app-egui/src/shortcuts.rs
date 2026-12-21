use egui::{Key, Modifiers};

use crate::state::{EditTool, EditorState, ExportUiState};
use crate::ui::UiActions;
use crate::ui::timeline::{
    TimelineInteraction, compute_zoom_fit_px_per_sec, zoom_around_x,
};

/// Pure modifier snapshot decoupled from `egui::InputState` for deterministic unit testing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShortcutModifiers {
    pub command: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl ShortcutModifiers {
    pub fn from_egui(mods: Modifiers) -> Self {
        Self {
            command: mods.command,
            ctrl: mods.ctrl,
            shift: mods.shift,
            alt: mods.alt,
        }
    }

    pub const fn primary(self) -> bool {
        self.command || self.ctrl
    }

    pub const fn none(self) -> bool {
        !self.command && !self.ctrl && !self.shift && !self.alt
    }
}

/// High-level editor command resolved from a global keyboard shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutEvent {
    TogglePlay,
    TogglePreview,
    StepFrame(i64),
    JumpPrevEdit,
    JumpNextEdit,
    JumpStart,
    JumpEnd,
    ShuttleBack,
    ShuttlePause,
    ShuttleForward,
    SetToolSelect,
    SetToolBlade,
    ToggleSnap,
    SplitAtPlayhead,
    RippleTrimStart,
    RippleTrimEnd,
    SetInPoint,
    SetOutPoint,
    ClearInOut,
    AddMarker,
    QuickReviewPin,
    DeleteSelected { ripple: bool },
    Undo,
    Redo,
    SelectAll,
    SelectForwardFromPlayhead,
    CopySelected,
    PasteAtPlayhead,
    PasteAttributes,
    DuplicateSelected,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    ImportMedia,
    NewProject,
    SaveProject,
    SaveProjectAs,
    OpenProject,
    OpenExportModal,
    ToggleMagic,
    OpenSettings,
    ToggleHelpModal,
    Escape,
}

impl ShortcutEvent {
    /// Whether holding down the key should continuously repeat this shortcut.
    pub const fn allows_repeat(self) -> bool {
        matches!(
            self,
            ShortcutEvent::StepFrame(_)
                | ShortcutEvent::Undo
                | ShortcutEvent::Redo
                | ShortcutEvent::ZoomIn
                | ShortcutEvent::ZoomOut
                | ShortcutEvent::ShuttleBack
        )
    }
}

/// Resolves a single key press to a [`ShortcutEvent`], strictly gated on `!wants_keyboard_input`
/// (except `Escape` canceling an active non-text drag, and `Cmd/Ctrl+S` / `Cmd/Ctrl+Shift+S`
/// saving the project so pressing Save while editing subtitles always commits and saves).
pub fn resolve_shortcut_key(
    key: Key,
    modifiers: ShortcutModifiers,
    wants_keyboard_input: bool,
    has_active_drag: bool,
) -> Option<ShortcutEvent> {
    if key == Key::Escape {
        if has_active_drag || !wants_keyboard_input {
            return Some(ShortcutEvent::Escape);
        }
        return None;
    }

    if modifiers.primary() && !modifiers.alt && key == Key::S {
        return Some(if modifiers.shift {
            ShortcutEvent::SaveProjectAs
        } else {
            ShortcutEvent::SaveProject
        });
    }

    if wants_keyboard_input {
        return None;
    }

    // Primary modifier shortcuts (Cmd on macOS, Ctrl on Windows/Linux)
    if modifiers.primary() && !modifiers.alt {
        return match key {
            Key::Z if modifiers.shift => Some(ShortcutEvent::Redo),
            Key::Z => Some(ShortcutEvent::Undo),
            Key::Y if !modifiers.shift => Some(ShortcutEvent::Redo),
            Key::A if !modifiers.shift => Some(ShortcutEvent::SelectAll),
            Key::C if !modifiers.shift => Some(ShortcutEvent::CopySelected),
            Key::V if modifiers.shift => Some(ShortcutEvent::PasteAttributes),
            Key::V => Some(ShortcutEvent::PasteAtPlayhead),
            Key::D if !modifiers.shift => Some(ShortcutEvent::DuplicateSelected),
            Key::I if !modifiers.shift => Some(ShortcutEvent::ImportMedia),
            Key::N if !modifiers.shift => Some(ShortcutEvent::NewProject),
            Key::K if !modifiers.shift => Some(ShortcutEvent::ToggleMagic),
            Key::M if modifiers.shift => Some(ShortcutEvent::ToggleMagic),
            Key::Comma if !modifiers.shift => Some(ShortcutEvent::OpenSettings),
            Key::Equals | Key::Plus => Some(ShortcutEvent::ZoomIn),
            Key::Minus if !modifiers.shift => Some(ShortcutEvent::ZoomOut),
            Key::Num0 if !modifiers.shift => Some(ShortcutEvent::ZoomFit),
            Key::Slash => Some(ShortcutEvent::ToggleHelpModal),
            Key::S if modifiers.shift => Some(ShortcutEvent::SaveProjectAs),
            Key::S => Some(ShortcutEvent::SaveProject),
            Key::O if !modifiers.shift => Some(ShortcutEvent::OpenProject),
            Key::E if !modifiers.shift => Some(ShortcutEvent::OpenExportModal),
            _ => None,
        };
    }

    // Alt shortcuts
    if modifiers.alt && !modifiers.primary() && !modifiers.shift {
        return match key {
            Key::X => Some(ShortcutEvent::ClearInOut),
            _ => None,
        };
    }

    // Delete / Backspace (optional Shift for Ripple Delete) and `?` / `Shift+/` Help toggle
    if !modifiers.primary() && !modifiers.alt {
        match key {
            Key::Backspace | Key::Delete => {
                return Some(ShortcutEvent::DeleteSelected {
                    ripple: modifiers.shift,
                });
            }
            Key::Questionmark => return Some(ShortcutEvent::ToggleHelpModal),
            Key::Slash if modifiers.shift => return Some(ShortcutEvent::ToggleHelpModal),
            Key::M if modifiers.shift => return Some(ShortcutEvent::QuickReviewPin),
            _ => {}
        }
    }

    // Unmodified single-key shortcuts
    if modifiers.none() {
        return match key {
            Key::F => Some(ShortcutEvent::TogglePreview),
            Key::Space => Some(ShortcutEvent::TogglePlay),
            Key::ArrowLeft => Some(ShortcutEvent::StepFrame(-1)),
            Key::ArrowRight => Some(ShortcutEvent::StepFrame(1)),
            Key::ArrowUp => Some(ShortcutEvent::JumpPrevEdit),
            Key::ArrowDown => Some(ShortcutEvent::JumpNextEdit),
            Key::Home => Some(ShortcutEvent::JumpStart),
            Key::End => Some(ShortcutEvent::JumpEnd),
            Key::J => Some(ShortcutEvent::ShuttleBack),
            Key::K => Some(ShortcutEvent::ShuttlePause),
            Key::L => Some(ShortcutEvent::ShuttleForward),
            Key::F1 => Some(ShortcutEvent::ToggleHelpModal),
            Key::V => Some(ShortcutEvent::SetToolSelect),
            Key::A => Some(ShortcutEvent::SelectForwardFromPlayhead),
            Key::B => Some(ShortcutEvent::SetToolBlade),
            Key::N => Some(ShortcutEvent::ToggleSnap),
            Key::Q => Some(ShortcutEvent::RippleTrimStart),
            Key::W => Some(ShortcutEvent::RippleTrimEnd),
            Key::S => Some(ShortcutEvent::SplitAtPlayhead),
            Key::I => Some(ShortcutEvent::SetInPoint),
            Key::O => Some(ShortcutEvent::SetOutPoint),
            Key::M => Some(ShortcutEvent::AddMarker),
            _ => None,
        };
    }

    None
}

/// Returns whether `event` is permitted to fire given currently open modal overlays.
///
/// - When `MagicShow` choreography is active, suppresses all shortcuts except `Escape`
///   (which skips the animation and commits cleanly).
/// - When Help modal is open, suppresses all background timeline/project shortcuts while still
///   allowing `Escape` and `ToggleHelpModal` (`F1`, `?`, `Cmd/Ctrl+/`) to dismiss it.
/// - When Export or Settings modal is open, suppresses all shortcuts except `Escape`.
pub fn is_shortcut_allowed_with_modals(event: ShortcutEvent, state: &EditorState) -> bool {
    if state.magic_show_active {
        return event == ShortcutEvent::Escape;
    }
    if state.help_modal_open {
        return matches!(event, ShortcutEvent::Escape | ShortcutEvent::ToggleHelpModal);
    }
    if state.export_modal_open || state.settings_modal_open {
        return event == ShortcutEvent::Escape;
    }
    if state.preview_expanded {
        // Never edit an invisible timeline with Delete, ripple trim, etc.
        return matches!(
            event,
            ShortcutEvent::TogglePreview
                | ShortcutEvent::Escape
                | ShortcutEvent::TogglePlay
                | ShortcutEvent::StepFrame(_)
                | ShortcutEvent::JumpPrevEdit
                | ShortcutEvent::JumpNextEdit
                | ShortcutEvent::JumpStart
                | ShortcutEvent::JumpEnd
                | ShortcutEvent::ShuttleBack
                | ShortcutEvent::ShuttlePause
                | ShortcutEvent::ShuttleForward
                | ShortcutEvent::AddMarker
                | ShortcutEvent::QuickReviewPin
                | ShortcutEvent::SaveProject
                | ShortcutEvent::ToggleHelpModal
        );
    }
    true
}

/// Applies a resolved [`ShortcutEvent`] to `state`, `timeline`, and `actions`.
pub fn apply_shortcut(
    event: ShortcutEvent,
    state: &mut EditorState,
    timeline: &mut TimelineInteraction,
    actions: &mut UiActions,
) {
    match event {
        ShortcutEvent::TogglePlay => actions.toggle_play = true,
        ShortcutEvent::TogglePreview => {
            if !timeline.is_dragging() && !state.is_dragging_edit() && !state.is_scrubbing {
                state.preview_expanded = !state.preview_expanded;
            }
        }
        ShortcutEvent::StepFrame(delta) => actions.step_frames += delta,
        ShortcutEvent::JumpPrevEdit => actions.jump_prev_edit = true,
        ShortcutEvent::JumpNextEdit => actions.jump_next_edit = true,
        ShortcutEvent::JumpStart => actions.seek_to_us = Some(0),
        ShortcutEvent::JumpEnd => {
            actions.seek_to_us = Some(state.active_project().duration_us().max(0));
        }
        ShortcutEvent::ShuttleBack => actions.step_frames -= 10,
        ShortcutEvent::ShuttlePause => actions.pause_playback = true,
        ShortcutEvent::ShuttleForward => actions.start_playback = true,
        ShortcutEvent::SetToolSelect => state.tool = EditTool::Select,
        ShortcutEvent::SetToolBlade => state.tool = EditTool::Blade,
        ShortcutEvent::ToggleSnap => state.snap_enabled = !state.snap_enabled,
        ShortcutEvent::SplitAtPlayhead => {
            state.split_at_playhead();
        }
        ShortcutEvent::RippleTrimStart => actions.ripple_trim_start = true,
        ShortcutEvent::RippleTrimEnd => actions.ripple_trim_end = true,
        ShortcutEvent::SetInPoint => actions.set_in_point = true,
        ShortcutEvent::SetOutPoint => actions.set_out_point = true,
        ShortcutEvent::ClearInOut => actions.clear_in_out = true,
        ShortcutEvent::AddMarker => actions.add_marker = true,
        ShortcutEvent::QuickReviewPin => actions.quick_review_pin = true,
        ShortcutEvent::DeleteSelected { ripple } => {
            state.delete_selected(ripple);
        }
        ShortcutEvent::Undo => actions.undo = true,
        ShortcutEvent::Redo => actions.redo = true,
        ShortcutEvent::SelectAll => {
            state.select_all_clips();
        }
        ShortcutEvent::SelectForwardFromPlayhead => {
            state.select_clips_from_playhead_forward();
        }
        ShortcutEvent::CopySelected => {
            state.copy_selected_clips();
        }
        ShortcutEvent::PasteAtPlayhead => {
            state.paste_clipboard_at_playhead();
        }
        ShortcutEvent::PasteAttributes => {
            state.paste_attributes_to_selected();
        }
        ShortcutEvent::DuplicateSelected => {
            state.duplicate_selected();
        }
        ShortcutEvent::ZoomIn => {
            let (nz, ns) = zoom_around_x(
                state.zoom_px_per_sec,
                state.scroll_x_px,
                1.25,
                state.last_timeline_lane_width * 0.5,
            );
            state.set_zoom(nz);
            state.scroll_x_px = ns;
        }
        ShortcutEvent::ZoomOut => {
            let (nz, ns) = zoom_around_x(
                state.zoom_px_per_sec,
                state.scroll_x_px,
                1.0 / 1.25,
                state.last_timeline_lane_width * 0.5,
            );
            state.set_zoom(nz);
            state.scroll_x_px = ns;
        }
        ShortcutEvent::ZoomFit => {
            let dur = state.active_project().duration_us();
            let fit = compute_zoom_fit_px_per_sec(dur, state.last_timeline_lane_width);
            state.set_zoom(fit);
            state.scroll_x_px = 0.0;
        }
        ShortcutEvent::ImportMedia => actions.import_media_dialog = true,
        ShortcutEvent::NewProject => actions.new_project = true,
        ShortcutEvent::SaveProject => actions.save_project = true,
        ShortcutEvent::SaveProjectAs => actions.save_project_as = true,
        ShortcutEvent::OpenProject => actions.open_project_dialog = true,
        ShortcutEvent::OpenExportModal => actions.open_export_modal = true,
        ShortcutEvent::ToggleMagic => state.magic_panel_open = !state.magic_panel_open,
        ShortcutEvent::OpenSettings => actions.open_settings_modal = true,
        ShortcutEvent::ToggleHelpModal => state.help_modal_open = !state.help_modal_open,
        ShortcutEvent::Escape => {
            if timeline.is_dragging() {
                timeline.cancel_drag(state);
            } else if state.is_text_drag_edit() {
                // Never discard typed text/subtitle edits on Escape; commit them cleanly.
                state.flush_pending_edits();
            } else if state.is_dragging_edit() {
                timeline.cancel_drag(state);
            } else if state.magic_show_active {
                actions.skip_magic_show = true;
            } else if state.help_modal_open {
                state.help_modal_open = false;
            } else if state.settings_modal_open {
                state.settings_modal_open = false;
            } else if state.export_modal_open {
                if !matches!(state.export_state, ExportUiState::Running { .. }) {
                    state.export_modal_open = false;
                }
            } else if state.preview_expanded {
                state.preview_expanded = false;
            } else if state.magic_completion_toast_visible {
                actions.dismiss_magic_toast = true;
            } else if state.magic_panel_open && !state.magic_running {
                state.magic_panel_open = false;
            } else {
                state.tool = EditTool::Select;
                state.clear_selection();
            }
        }
    }
}

/// Reads pressed keys from `ctx` and dispatches global shortcuts when no text widget wants focus.
pub fn handle_shortcuts(
    ctx: &egui::Context,
    state: &mut EditorState,
    timeline: &mut TimelineInteraction,
    actions: &mut UiActions,
) {
    let wants_keyboard_input = ctx.wants_keyboard_input();
    let has_active_drag = timeline.is_dragging()
        || (state.is_dragging_edit() && !state.is_text_drag_edit())
        || state.magic_show_active;

    let pressed_keys: Vec<(Key, ShortcutModifiers, bool)> = ctx.input(|i| {
        i.events
            .iter()
            .filter_map(|ev| match ev {
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } => Some((*key, ShortcutModifiers::from_egui(*modifiers), *repeat)),
                _ => None,
            })
            .collect()
    });

    for (key, mods, repeat) in pressed_keys {
        let Some(event) = resolve_shortcut_key(key, mods, wants_keyboard_input, has_active_drag)
        else {
            continue;
        };
        if repeat && !event.allows_repeat() {
            continue;
        }
        if !is_shortcut_allowed_with_modals(event, state) {
            continue;
        }
        apply_shortcut(event, state, timeline, actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q_and_w_resolve_to_ripple_trim_start_and_end() {
        let none = ShortcutModifiers::default();
        assert_eq!(
            resolve_shortcut_key(Key::Q, none, false, false),
            Some(ShortcutEvent::RippleTrimStart)
        );
        assert_eq!(
            resolve_shortcut_key(Key::W, none, false, false),
            Some(ShortcutEvent::RippleTrimEnd)
        );

        // Suppressed when a text field has keyboard focus.
        assert_eq!(resolve_shortcut_key(Key::Q, none, true, false), None);
        assert_eq!(resolve_shortcut_key(Key::W, none, true, false), None);

        // Suppressed when modifier keys are held.
        let cmd = ShortcutModifiers {
            command: true,
            ..Default::default()
        };
        assert_eq!(resolve_shortcut_key(Key::Q, cmd, false, false), None);
        assert_eq!(resolve_shortcut_key(Key::W, cmd, false, false), None);

        assert!(!ShortcutEvent::RippleTrimStart.allows_repeat());
        assert!(!ShortcutEvent::RippleTrimEnd.allows_repeat());

        let mut state = EditorState::default();
        let mut timeline = TimelineInteraction::default();
        let mut actions = UiActions::default();

        apply_shortcut(
            ShortcutEvent::RippleTrimStart,
            &mut state,
            &mut timeline,
            &mut actions,
        );
        assert!(actions.ripple_trim_start);
        assert!(!actions.ripple_trim_end);

        let mut actions_end = UiActions::default();
        apply_shortcut(
            ShortcutEvent::RippleTrimEnd,
            &mut state,
            &mut timeline,
            &mut actions_end,
        );
        assert!(!actions_end.ripple_trim_start);
        assert!(actions_end.ripple_trim_end);
    }

    #[test]
    fn shift_m_resolves_to_quick_review_pin_without_colliding_with_m() {
        let none = ShortcutModifiers::default();
        let shift = ShortcutModifiers {
            shift: true,
            ..Default::default()
        };
        let cmd_shift = ShortcutModifiers {
            command: true,
            shift: true,
            ..Default::default()
        };

        assert_eq!(
            resolve_shortcut_key(Key::M, none, false, false),
            Some(ShortcutEvent::AddMarker)
        );
        assert_eq!(
            resolve_shortcut_key(Key::M, shift, false, false),
            Some(ShortcutEvent::QuickReviewPin)
        );
        assert_eq!(
            resolve_shortcut_key(Key::M, cmd_shift, false, false),
            Some(ShortcutEvent::ToggleMagic)
        );
        // Suppressed when typing in a text input
        assert_eq!(resolve_shortcut_key(Key::M, shift, true, false), None);
        assert!(!ShortcutEvent::QuickReviewPin.allows_repeat());

        let mut state = EditorState::default();
        let mut timeline = TimelineInteraction::default();
        let mut actions = UiActions::default();
        apply_shortcut(
            ShortcutEvent::QuickReviewPin,
            &mut state,
            &mut timeline,
            &mut actions,
        );
        assert!(actions.quick_review_pin);
        assert!(!actions.add_marker);
    }
}
