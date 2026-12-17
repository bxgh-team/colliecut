pub mod agent_presence;
pub mod effects_panel;
pub mod export_modal;
pub mod help_modal;
pub mod inspector;
pub mod magic_panel;
pub mod magic_show;
pub mod media_bin;
pub mod monitor;
pub mod plugins_modal;
pub mod review_panel;
pub mod settings_modal;
pub mod subtitle_panel;
pub mod timeline;
pub mod top_bar;
pub mod tts_modal;
pub mod update_modal;
pub mod voiceover_bar;

use std::collections::BTreeMap;
use std::path::PathBuf;

use audio_engine::InputChannelMode;
use project_model::{AssetId, ClipId, time::Micros};

/// Deferred SVG template edit submitted from the Inspector's in-place template editor.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyClipTemplateAction {
    pub clip_id: ClipId,
    pub preset: Option<String>,
    pub params_patch: BTreeMap<String, serde_json::Value>,
}

/// Deferred side-effecting intents emitted by UI panels for `CollieCutApp` to execute cleanly.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct UiActions {
    pub new_project: bool,
    pub open_project_dialog: bool,
    pub open_recent_project: Option<PathBuf>,
    pub save_project: bool,
    pub save_project_as: bool,
    pub undo: bool,
    pub redo: bool,
    pub import_media_dialog: bool,
    pub import_paths: Vec<PathBuf>,
    pub append_asset: Option<AssetId>,
    pub add_text_at_playhead: bool,
    pub add_solid_at_playhead: bool,
    pub open_tts_modal: bool,
    pub tts_preview: bool,
    pub tts_stop_preview: bool,
    pub tts_generate_insert: bool,
    pub pick_tts_ref_audio: bool,
    pub open_plugins_modal: bool,
    pub open_plugins_folder: bool,
    pub import_plugin_dialog: bool,
    pub sync_publish_plugin: bool,
    pub open_publish_extension_folder: bool,
    pub quick_delogo: bool,
    pub transcribe_selected_clip: bool,
    pub separate_vocals_for_clip: Option<ClipId>,
    pub import_srt_for_selected: bool,
    pub import_timeline_srt: bool,
    pub export_timeline_srt: bool,
    pub pick_font_for_clips: Vec<ClipId>,
    pub download_whisper_model: bool,
    pub generate_proxies: bool,
    pub download_media_url: Option<String>,
    pub save_asset_note: Option<(AssetId, String)>,
    pub toggle_play: bool,
    pub start_playback: bool,
    pub pause_playback: bool,
    pub seek_to_us: Option<Micros>,
    pub step_frames: i64,
    pub jump_prev_edit: bool,
    pub jump_next_edit: bool,
    pub set_in_point: bool,
    pub set_out_point: bool,
    pub clear_in_out: bool,
    pub add_marker: bool,
    pub quick_review_pin: bool,
    pub ripple_trim_start: bool,
    pub ripple_trim_end: bool,
    pub open_export_modal: bool,
    pub start_export: bool,
    pub switch_export_to_h264_and_retry: bool,
    pub browse_export_path: bool,
    pub open_export_folder: Option<PathBuf>,
    pub publish_export_video: Option<PathBuf>,
    pub start_magic: bool,
    pub stop_magic: bool,
    pub skip_magic_show: bool,
    pub dismiss_magic_toast: bool,
    pub open_settings_modal: bool,
    pub save_settings: bool,
    pub test_magic_connection: bool,
    pub apply_clip_template: Option<ApplyClipTemplateAction>,
    pub library_change_default_dir: bool,
    pub library_add_folder: bool,
    pub library_refresh_scan: bool,
    pub relink_missing_from_library: bool,
    pub relink_missing_pick_folder: bool,
    pub save_clip_delogo_to_library: Option<ClipId>,
    pub check_for_updates: bool,
    pub toggle_auto_update: Option<bool>,
    pub open_update_url: Option<String>,
    pub skip_update_version: Option<String>,
    pub toggle_voiceover_bar: bool,
    pub close_voiceover_bar: bool,
    pub voiceover_refresh_devices: bool,
    pub voiceover_select_device: Option<String>,
    pub voiceover_set_channel_mode: Option<InputChannelMode>,
    pub voiceover_start_record: bool,
    pub voiceover_stop_record: bool,
    pub voiceover_discard_record: bool,
}
