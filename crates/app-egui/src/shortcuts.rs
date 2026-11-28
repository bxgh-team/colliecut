use egui::{Key, Modifiers};

use crate::state::{EditTool, EditorState, ExportUiState};
use crate::ui::UiActions;
use crate::ui::timeline::TimelineInteraction;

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
    StepFrame(i64),
    JumpPrevEdit,
    JumpNextEdit,
    SetToolSelect,
    SetToolBlade,
    ToggleSnap,
    SplitAtPlayhead,
    SetInPoint,
    SetOutPoint,
    ClearInOut,
    AddMarker,
    DeleteSelected { ripple: bool },
    Undo,
    Redo,
    DuplicateSelected,
    SaveProject,
    SaveProjectAs,
    OpenProject,
    OpenExportModal,
    Escape,
}

impl ShortcutEvent {
    /// Whether holding down the key should continuously repeat this shortcut.
    pub const fn allows_repeat(self) -> bool {
        matches!(
            self,
            ShortcutEvent::StepFrame(_) | ShortcutEvent::Undo | ShortcutEvent::Redo
        )
    }
}

/// Resolves a single key press to a [`ShortcutEvent`], strictly gated on `!wants_keyboard_input`
/// (with the single exception of `Escape` canceling an active timeline drag).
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

    if wants_keyboard_input {
        return None;
    }

    // Primary modifier shortcuts (Cmd on macOS, Ctrl on Windows/Linux)
    if modifiers.primary() && !modifiers.alt {
        return match key {
            Key::Z if modifiers.shift => Some(ShortcutEvent::Redo),
            Key::Z => Some(ShortcutEvent::Undo),
            Key::Y if !modifiers.shift => Some(ShortcutEvent::Redo),
            Key::D if !modifiers.shift => Some(ShortcutEvent::DuplicateSelected),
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

    // Delete / Backspace (optional Shift for Ripple Delete)
    if !modifiers.primary() && !modifiers.alt {
        match key {
            Key::Backspace | Key::Delete => {
                return Some(ShortcutEvent::DeleteSelected {
                    ripple: modifiers.shift,
                });
            }
            _ => {}
        }
    }

    // Unmodified single-key shortcuts
    if modifiers.none() {
        return match key {
            Key::Space => Some(ShortcutEvent::TogglePlay),
            Key::ArrowLeft => Some(ShortcutEvent::StepFrame(-1)),
            Key::ArrowRight => Some(ShortcutEvent::StepFrame(1)),
            Key::ArrowUp => Some(ShortcutEvent::JumpPrevEdit),
            Key::ArrowDown => Some(ShortcutEvent::JumpNextEdit),
            Key::V => Some(ShortcutEvent::SetToolSelect),
            Key::B => Some(ShortcutEvent::SetToolBlade),
            Key::N => Some(ShortcutEvent::ToggleSnap),
            Key::S => Some(ShortcutEvent::SplitAtPlayhead),
            Key::I => Some(ShortcutEvent::SetInPoint),
            Key::O => Some(ShortcutEvent::SetOutPoint),
            Key::M => Some(ShortcutEvent::AddMarker),
            _ => None,
        };
    }

    None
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
        ShortcutEvent::StepFrame(delta) => actions.step_frames += delta,
        ShortcutEvent::JumpPrevEdit => actions.jump_prev_edit = true,
        ShortcutEvent::JumpNextEdit => actions.jump_next_edit = true,
        ShortcutEvent::SetToolSelect => state.tool = EditTool::Select,
        ShortcutEvent::SetToolBlade => state.tool = EditTool::Blade,
        ShortcutEvent::ToggleSnap => state.snap_enabled = !state.snap_enabled,
        ShortcutEvent::SplitAtPlayhead => {
            state.split_at_playhead();
        }
        ShortcutEvent::SetInPoint => actions.set_in_point = true,
        ShortcutEvent::SetOutPoint => actions.set_out_point = true,
        ShortcutEvent::ClearInOut => actions.clear_in_out = true,
        ShortcutEvent::AddMarker => actions.add_marker = true,
        ShortcutEvent::DeleteSelected { ripple } => {
            state.delete_selected(ripple);
        }
        ShortcutEvent::Undo => actions.undo = true,
        ShortcutEvent::Redo => actions.redo = true,
        ShortcutEvent::DuplicateSelected => {
            state.duplicate_selected();
        }
        ShortcutEvent::SaveProject => actions.save_project = true,
        ShortcutEvent::SaveProjectAs => actions.save_project_as = true,
        ShortcutEvent::OpenProject => actions.open_project_dialog = true,
        ShortcutEvent::OpenExportModal => actions.open_export_modal = true,
        ShortcutEvent::Escape => {
            if timeline.is_dragging() || state.is_dragging_edit() {
                timeline.cancel_drag(state);
            } else if state.settings_modal_open {
                state.settings_modal_open = false;
            } else if state.export_modal_open {
                if !matches!(state.export_state, ExportUiState::Running { .. }) {
                    state.export_modal_open = false;
                }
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
    let has_active_drag = timeline.is_dragging() || state.is_dragging_edit();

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
        // When Export or Settings modal is open, suppress background timeline editing shortcuts.
        if (state.export_modal_open || state.settings_modal_open) && event != ShortcutEvent::Escape
        {
            continue;
        }
        apply_shortcut(event, state, timeline, actions);
    }
}
