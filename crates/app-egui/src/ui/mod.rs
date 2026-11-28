pub mod export_modal;
pub mod inspector;
pub mod media_bin;
pub mod monitor;
pub mod timeline;
pub mod top_bar;

use std::path::PathBuf;

use project_model::{AssetId, time::Micros};

/// Deferred side-effecting intents emitted by UI panels for `CollieCutApp` to execute cleanly.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct UiActions {
    pub new_project: bool,
    pub open_project_dialog: bool,
    pub save_project: bool,
    pub save_project_as: bool,
    pub undo: bool,
    pub redo: bool,
    pub import_media_dialog: bool,
    pub import_paths: Vec<PathBuf>,
    pub append_asset: Option<AssetId>,
    pub add_text_at_playhead: bool,
    pub add_solid_at_playhead: bool,
    pub toggle_play: bool,
    pub seek_to_us: Option<Micros>,
    pub step_frames: i64,
    pub jump_prev_edit: bool,
    pub jump_next_edit: bool,
    pub set_in_point: bool,
    pub set_out_point: bool,
    pub clear_in_out: bool,
    pub add_marker: bool,
    pub open_export_modal: bool,
    pub start_export: bool,
    pub switch_export_to_h264_and_retry: bool,
    pub browse_export_path: bool,
}
