use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use audio_engine::{apply_dialogue_ducking, decode_audio_48k_stereo};
use magic_agent::{MagicConfig, MagicMode, MagicOutcome, MagicPointers, ProbeReport};
use mcp_server::{
    LibraryItem, MediaNotesStore, StoryboardSpec, apply_template_update_to_project,
    compile_storyboard_into_project,
};
use media_engine::svg_templates::{SvgTemplateDescriptor, TemplateParamType, list_templates};
use media_engine::{
    DecodeBackend, ExportCodec, ExportQuality, ExportReport, PreviewScale, RgbaFrame, ScrubCache,
    extract_waveform_peaks, load_image_rgba, probe_media,
};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{
    AspectPreset, AssetId, ClipId, ClipKind, EasingKind, FolderId, MarkerId, MarkerTint,
    MediaAsset, MediaKind, Project, ProjectHistory, ProjectIoError, Rgba, SvgTemplateBinding,
    TrackId, TrackKind,
};
use speech_engine::{
    ColliePluginManifest, TtsOutput, TtsProvider, TtsVoiceInfo, all_plugins,
    is_edge_neural_available, list_local_voices,
};
use tracing::warn;

use crate::i18n::{Lang, TextKey, tr};
use crate::state_library::{apply_inherited_delogos_to_clips, lookup_remembered_delogos_for_asset};
pub use crate::state_library::*;
pub use crate::state_voiceover::*;
use crate::ui::plugins_modal::PluginFilterTab;
use crate::update_check::{ReleaseUpdateInfo, UpdatePrefs};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateCheckUiStatus {
    #[default]
    Idle,
    Checking,
    UpToDate(String),
    UpdateFound(String),
    Error(String),
}

const DEFAULT_OVERLAY_DURATION_US: Micros = 3_000_000;
const DEFAULT_SCRUB_THUMBS: usize = 16;
const DEFAULT_WAVEFORM_BUCKETS: usize = 256;
pub const DEFAULT_ZOOM_PX_PER_SEC: f32 = 80.0;
pub const MIN_ZOOM_PX_PER_SEC: f32 = 10.0;
pub const MAX_ZOOM_PX_PER_SEC: f32 = 600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditTool {
    Select,
    Blade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftPanelTab {
    Media,
    Effects,
    Subtitles,
    Review,
}

/// Filter mode for the Left Dock frame-by-frame Review Pins panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReviewPinFilter {
    #[default]
    All,
    Open,
    Resolved,
}

/// Active category tab inside the right Inspector panel for visual clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    Basic,
    Color,
    Audio,
    Effects,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectsFilterTab {
    All,
    Transitions,
    Atmosphere,
    TextAnim,
}

/// Reusable visual/style attributes captured on Copy (`Cmd+C`) for one-click Paste Attributes (`Cmd+Shift+V`).
#[derive(Debug, Clone)]
pub struct CopiedStyleAttributes {
    pub grade: Option<project_model::ColorGrade>,
    pub effects: Option<project_model::ClipEffects>,
    pub color_pipeline: Option<project_model::ColorPipeline>,
    pub transform: Option<project_model::ClipTransform>,
    pub transition_in: Option<project_model::Transition>,
    pub fade_in_us: Micros,
    pub fade_out_us: Micros,
    pub text_style: Option<project_model::TextStyle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    Auto,
    Half,
    Full,
}

impl ScaleMode {
    pub const ALL: [ScaleMode; 3] = [ScaleMode::Auto, ScaleMode::Half, ScaleMode::Full];

    pub fn resolve(self, playing: bool, scrubbing: bool) -> PreviewScale {
        match self {
            ScaleMode::Auto => {
                if playing || scrubbing {
                    PreviewScale::Half
                } else {
                    PreviewScale::Full
                }
            }
            ScaleMode::Half => PreviewScale::Half,
            ScaleMode::Full => PreviewScale::Full,
        }
    }
}

#[derive(Default)]
pub struct AssetRuntimeCache {
    pub audio_pcm: HashMap<AssetId, Arc<Vec<f32>>>,
    pub waveforms: HashMap<AssetId, Arc<Vec<f32>>>,
    pub scrub_caches: HashMap<AssetId, ScrubCache>,
    pub still_thumbs: HashMap<AssetId, Arc<RgbaFrame>>,
}

impl AssetRuntimeCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.audio_pcm.clear();
        self.waveforms.clear();
        self.scrub_caches.clear();
        self.still_thumbs.clear();
    }

    /// Populates cached thumbnails, scrub strip, audio PCM, and waveform peaks for `asset`.
    pub fn load_asset_extras(&mut self, asset: &MediaAsset) {
        let path = Path::new(&asset.path);
        if !path.exists() {
            return;
        }

        match asset.kind {
            MediaKind::Image => {
                if !self.still_thumbs.contains_key(&asset.id) {
                    match load_image_rgba(path) {
                        Ok(frame) => {
                            self.still_thumbs.insert(asset.id.clone(), Arc::new(frame));
                        }
                        Err(err) => {
                            warn!(path = %asset.path, error = %err, "failed to load still thumbnail");
                        }
                    }
                }
            }
            MediaKind::Video => {
                if !self.scrub_caches.contains_key(&asset.id) {
                    self.scrub_caches.insert(
                        asset.id.clone(),
                        ScrubCache::spawn(path.to_path_buf(), DEFAULT_SCRUB_THUMBS),
                    );
                }
            }
            MediaKind::Audio => {}
        }

        if (asset.has_audio || asset.kind == MediaKind::Audio)
            && !self.audio_pcm.contains_key(&asset.id)
        {
            match decode_audio_48k_stereo(path) {
                Ok(pcm) => {
                    let peaks = extract_waveform_peaks(&pcm, DEFAULT_WAVEFORM_BUCKETS);
                    self.audio_pcm.insert(asset.id.clone(), Arc::new(pcm));
                    self.waveforms.insert(asset.id.clone(), Arc::new(peaks));
                }
                Err(err) => {
                    warn!(path = %asset.path, error = %err, "failed to decode asset audio extras");
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum ExportUiState {
    Idle,
    Running { started: Instant, progress: f32 },
    Done {
        report: ExportReport,
        last_export_path: Option<PathBuf>,
    },
    HevcUnavailable(String),
    Failed(String),
}

/// Lightweight Inspector form draft for in-place editing of a clip's `SvgTemplateBinding`.
///
/// Keyed by `(clip_id, binding_signature)` so typing never pushes per-keystroke Undo entries,
/// while switching clips or running Undo/Redo automatically resyncs the form cleanly.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateEditorDraft {
    pub clip_id: ClipId,
    pub template: String,
    pub binding_signature: String,
    pub preset: String,
    pub string_fields: BTreeMap<String, String>,
    pub bool_fields: BTreeMap<String, bool>,
    pub number_fields: BTreeMap<String, f64>,
    pub descriptor: Option<SvgTemplateDescriptor>,
    pub dirty: bool,
}

impl TemplateEditorDraft {
    pub fn signature_for(binding: &SvgTemplateBinding) -> String {
        serde_json::to_string(binding).unwrap_or_default()
    }

    pub fn from_binding(
        clip_id: ClipId,
        binding: &SvgTemplateBinding,
        project_dir: Option<&Path>,
    ) -> Self {
        let descriptor = list_templates(project_dir)
            .into_iter()
            .find(|d| d.id == binding.template);
        let binding_signature = Self::signature_for(binding);
        let preset = binding
            .preset
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| match binding.template.as_str() {
                "cinema_frame" => "cream".to_string(),
                "story_card" => "paper_prologue".to_string(),
                _ => String::new(),
            });

        let mut string_fields = BTreeMap::new();
        let mut bool_fields = BTreeMap::new();
        let mut number_fields = BTreeMap::new();

        let preset_defaults = descriptor.as_ref().and_then(|d| d.presets.get(&preset));

        match binding.template.as_str() {
            "cinema_frame" => {
                let default_theme = if preset == "cream" { "cream" } else { "dark" };
                let default_sparkles = preset == "cream";
                let theme = binding
                    .params
                    .get("theme")
                    .map(json_val_to_string)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| default_theme.to_string());
                string_fields.insert("theme".to_string(), theme);
                for key in ["eyebrow", "title", "subtitle", "motto", "seal_text"] {
                    let val = binding
                        .params
                        .get(key)
                        .map(json_val_to_string)
                        .unwrap_or_default();
                    string_fields.insert(key.to_string(), val);
                }
                let sparkles = binding
                    .params
                    .get("sparkles")
                    .and_then(json_val_to_bool)
                    .unwrap_or(default_sparkles);
                bool_fields.insert("sparkles".to_string(), sparkles);
            }
            "story_card" => {
                let default_theme = if preset == "cinema_scrim" {
                    "dark"
                } else {
                    "cream"
                };
                let theme = binding
                    .params
                    .get("theme")
                    .map(json_val_to_string)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| default_theme.to_string());
                let default_sparkles = preset != "cinema_scrim" && theme == "cream";
                string_fields.insert("theme".to_string(), theme);
                for key in ["eyebrow", "seal_text", "motto"] {
                    let val = binding
                        .params
                        .get(key)
                        .map(json_val_to_string)
                        .unwrap_or_default();
                    string_fields.insert(key.to_string(), val);
                }
                let lines = binding
                    .params
                    .get("lines")
                    .or_else(|| binding.params.get("body"))
                    .map(json_val_to_string)
                    .unwrap_or_default();
                string_fields.insert("lines".to_string(), lines);
                let sparkles = binding
                    .params
                    .get("sparkles")
                    .and_then(json_val_to_bool)
                    .unwrap_or(default_sparkles);
                bool_fields.insert("sparkles".to_string(), sparkles);
                let scrim_opacity = binding
                    .params
                    .get("scrim_opacity")
                    .and_then(json_val_to_f64)
                    .unwrap_or(0.58)
                    .clamp(0.0, 1.0);
                number_fields.insert("scrim_opacity".to_string(), scrim_opacity);
            }
            _ => {
                if let Some(ref desc) = descriptor {
                    for spec in &desc.params {
                        let initial = binding
                            .params
                            .get(&spec.name)
                            .or_else(|| preset_defaults.and_then(|m| m.get(&spec.name)))
                            .or(spec.default.as_ref());
                        match spec.kind {
                            TemplateParamType::String
                            | TemplateParamType::Multiline
                            | TemplateParamType::Color => {
                                string_fields.insert(
                                    spec.name.clone(),
                                    initial.map(json_val_to_string).unwrap_or_default(),
                                );
                            }
                            TemplateParamType::Bool => {
                                bool_fields.insert(
                                    spec.name.clone(),
                                    initial.and_then(json_val_to_bool).unwrap_or(false),
                                );
                            }
                            TemplateParamType::Number => {
                                number_fields.insert(
                                    spec.name.clone(),
                                    initial.and_then(json_val_to_f64).unwrap_or(0.0),
                                );
                            }
                        }
                    }
                } else {
                    for (k, v) in &binding.params {
                        match v {
                            serde_json::Value::Bool(b) => {
                                bool_fields.insert(k.clone(), *b);
                            }
                            serde_json::Value::Number(n) => {
                                number_fields.insert(k.clone(), n.as_f64().unwrap_or(0.0));
                            }
                            _ => {
                                string_fields.insert(k.clone(), json_val_to_string(v));
                            }
                        }
                    }
                }
            }
        }

        Self {
            clip_id,
            template: binding.template.clone(),
            binding_signature,
            preset,
            string_fields,
            bool_fields,
            number_fields,
            descriptor,
            dirty: false,
        }
    }

    pub fn apply_preset_selection(&mut self, new_preset: &str) {
        self.preset = new_preset.to_string();
        self.dirty = true;
        match self.template.as_str() {
            "cinema_frame" => {
                let is_cream = new_preset == "cream";
                self.string_fields.insert(
                    "theme".to_string(),
                    if is_cream { "cream" } else { "dark" }.to_string(),
                );
                self.bool_fields.insert("sparkles".to_string(), is_cream);
            }
            "story_card" => {
                let is_scrim = new_preset == "cinema_scrim";
                self.string_fields.insert(
                    "theme".to_string(),
                    if is_scrim { "dark" } else { "cream" }.to_string(),
                );
                self.bool_fields.insert("sparkles".to_string(), !is_scrim);
            }
            _ => {
                if let Some(preset_map) = self
                    .descriptor
                    .as_ref()
                    .and_then(|d| d.presets.get(new_preset))
                    .cloned()
                {
                    for (k, v) in preset_map {
                        if let Some(slot) = self.bool_fields.get_mut(&k) {
                            if let Some(b) = json_val_to_bool(&v) {
                                *slot = b;
                            }
                        } else if let Some(slot) = self.number_fields.get_mut(&k) {
                            if let Some(n) = json_val_to_f64(&v) {
                                *slot = n;
                            }
                        } else if let Some(slot) = self.string_fields.get_mut(&k) {
                            *slot = json_val_to_string(&v);
                        }
                    }
                }
            }
        }
    }

    pub fn build_params_patch(&self) -> (Option<String>, BTreeMap<String, serde_json::Value>) {
        let mut params = BTreeMap::new();
        match self.template.as_str() {
            "cinema_frame" => {
                for key in ["theme", "eyebrow", "title", "subtitle", "motto", "seal_text"] {
                    let val = self.string_fields.get(key).cloned().unwrap_or_default();
                    params.insert(key.to_string(), serde_json::Value::String(val));
                }
                let sparkles = self.bool_fields.get("sparkles").copied().unwrap_or(false);
                params.insert("sparkles".to_string(), serde_json::Value::Bool(sparkles));
            }
            "story_card" => {
                for key in ["theme", "eyebrow", "seal_text", "motto"] {
                    let val = self.string_fields.get(key).cloned().unwrap_or_default();
                    params.insert(key.to_string(), serde_json::Value::String(val));
                }
                let raw_lines = self.string_fields.get("lines").cloned().unwrap_or_default();
                let line_values: Vec<serde_json::Value> = if raw_lines.is_empty() {
                    Vec::new()
                } else {
                    raw_lines
                        .split('\n')
                        .map(|l| serde_json::Value::String(l.trim_end_matches('\r').to_string()))
                        .collect()
                };
                params.insert("lines".to_string(), serde_json::Value::Array(line_values));
                // Clear legacy `body` key so edited `lines` is authoritative.
                params.insert("body".to_string(), serde_json::Value::Null);
                let scrim = self
                    .number_fields
                    .get("scrim_opacity")
                    .copied()
                    .unwrap_or(0.58)
                    .clamp(0.0, 1.0);
                let rounded = (scrim * 100.0).round() / 100.0;
                params.insert("scrim_opacity".to_string(), serde_json::json!(rounded));
                let sparkles = self.bool_fields.get("sparkles").copied().unwrap_or(false);
                params.insert("sparkles".to_string(), serde_json::Value::Bool(sparkles));
            }
            _ => {
                if let Some(ref desc) = self.descriptor {
                    for spec in &desc.params {
                        match spec.kind {
                            TemplateParamType::String => {
                                let val =
                                    self.string_fields.get(&spec.name).cloned().unwrap_or_default();
                                params.insert(spec.name.clone(), serde_json::Value::String(val));
                            }
                            TemplateParamType::Color => {
                                let val = self
                                    .string_fields
                                    .get(&spec.name)
                                    .map(|s| s.trim().to_string())
                                    .unwrap_or_default();
                                if val.is_empty() {
                                    params.insert(spec.name.clone(), serde_json::Value::Null);
                                } else {
                                    params.insert(
                                        spec.name.clone(),
                                        serde_json::Value::String(val),
                                    );
                                }
                            }
                            TemplateParamType::Multiline => {
                                let raw =
                                    self.string_fields.get(&spec.name).cloned().unwrap_or_default();
                                if spec.name == "lines" {
                                    let arr: Vec<serde_json::Value> = if raw.is_empty() {
                                        Vec::new()
                                    } else {
                                        raw.split('\n')
                                            .map(|l| {
                                                serde_json::Value::String(
                                                    l.trim_end_matches('\r').to_string(),
                                                )
                                            })
                                            .collect()
                                    };
                                    params.insert(spec.name.clone(), serde_json::Value::Array(arr));
                                } else {
                                    params
                                        .insert(spec.name.clone(), serde_json::Value::String(raw));
                                }
                            }
                            TemplateParamType::Bool => {
                                let b = self.bool_fields.get(&spec.name).copied().unwrap_or(false);
                                params.insert(spec.name.clone(), serde_json::Value::Bool(b));
                            }
                            TemplateParamType::Number => {
                                let n = self.number_fields.get(&spec.name).copied().unwrap_or(0.0);
                                params.insert(spec.name.clone(), serde_json::json!(n));
                            }
                        }
                    }
                } else {
                    for (k, v) in &self.string_fields {
                        params.insert(k.clone(), serde_json::Value::String(v.clone()));
                    }
                    for (k, v) in &self.bool_fields {
                        params.insert(k.clone(), serde_json::Value::Bool(*v));
                    }
                    for (k, v) in &self.number_fields {
                        params.insert(k.clone(), serde_json::json!(*v));
                    }
                }
            }
        }
        (Some(self.preset.clone()), params)
    }
}

fn json_val_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(arr) => arr
            .iter()
            .map(json_val_to_string)
            .collect::<Vec<_>>()
            .join("\n"),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn json_val_to_bool(v: &serde_json::Value) -> Option<bool> {
    match v {
        serde_json::Value::Bool(b) => Some(*b),
        serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn json_val_to_f64(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

pub struct EditorState {
    pub history: ProjectHistory,
    pub project_path: Option<PathBuf>,
    pub selected_clips: HashSet<ClipId>,
    pub tool: EditTool,
    pub snap_enabled: bool,
    pub playhead_us: Micros,
    pub playing: bool,
    pub is_scrubbing: bool,
    pub zoom_px_per_sec: f32,
    pub scroll_x_px: f32,
    pub last_timeline_lane_width: f32,
    pub lang: Lang,
    pub scale_mode: ScaleMode,
    pub decode_backend: DecodeBackend,
    pub show_inspector: bool,
    pub preview_expanded: bool,
    pub show_telemetry_hud: bool,
    pub media_search: String,
    pub active_media_folder: Option<FolderId>,
    pub show_new_folder_input: bool,
    pub new_folder_name: String,
    pub manual_import_path: String,
    pub show_manual_import: bool,
    pub selected_asset: Option<AssetId>,
    pub asset_cache: AssetRuntimeCache,
    pub project_revision_synced: u64,
    pub asset_paths_revision: u64,
    live_revision: u64,
    drag_baseline: Option<Arc<Project>>,
    drag_preview: Option<Project>,
    drag_owner: Option<String>,
    pub export_modal_open: bool,
    pub export_path: PathBuf,
    pub export_codec: ExportCodec,
    pub export_quality: ExportQuality,
    pub export_use_in_out: bool,
    pub export_state: ExportUiState,
    pub export_publish_status: Option<Result<String, String>>,
    pub status_message: Option<String>,

    // Phase 2: Magic AI, Settings & MCP
    pub magic_config: MagicConfig,
    pub magic_panel_open: bool,
    pub magic_mode: MagicMode,
    pub magic_prompt: String,
    pub magic_running: bool,
    pub magic_status: Option<String>,
    pub magic_steps: Vec<String>,
    pub magic_last_summary: Option<String>,
    pub magic_last_tool_calls: usize,
    pub magic_last_changed: bool,
    pub magic_last_error: Option<String>,
    pub magic_show_enabled: bool,
    pub magic_show_active: bool,
    pub magic_completion_toast_visible: bool,
    pub settings_modal_open: bool,
    pub help_modal_open: bool,
    pub settings_draft: MagicConfig,
    pub settings_show_api_key: bool,
    pub settings_probe_running: bool,
    pub settings_probe_report: Option<ProbeReport>,
    pub settings_probe_error: Option<String>,
    pub settings_copied_until: Option<Instant>,
    pub mcp_status_url: Option<String>,
    pub mcp_error: Option<String>,
    pub asset_notes_cache: HashMap<AssetId, String>,

    // Built-in & Pluggable Text-to-Speech (TTS / Voiceover)
    pub tts_modal_open: bool,
    pub tts_text: String,
    pub tts_provider: TtsProvider,
    pub tts_voice: String,
    pub tts_cloud_voice: String,
    pub tts_cloud_model: String,
    pub tts_api_key_override: String,
    pub tts_base_url_override: String,
    pub tts_plugin_id: String,
    pub tts_instruct: String,
    pub tts_reference_audio: Option<PathBuf>,
    pub tts_speed: f32,
    pub tts_auto_captions: bool,
    pub tts_auto_duck_bgm: bool,
    pub tts_running: bool,
    pub tts_preview_playing: bool,
    pub tts_status: Option<String>,
    pub tts_error: Option<String>,
    pub tts_local_voices: Vec<TtsVoiceInfo>,
    pub installed_plugins: Vec<ColliePluginManifest>,
    pub plugins_modal_open: bool,
    pub plugins_filter_tab: PluginFilterTab,

    // Full GUI Parity state (CaptionFix, Notes, Reframe Aspect, Keyframe Easing, Markers, BG Jobs)
    pub caption_fix_word_idx: usize,
    pub caption_fix_replace: String,
    pub editing_note_asset: Option<AssetId>,
    pub editing_note_text: String,
    pub reframe_aspect: AspectPreset,
    pub keyframe_easing: EasingKind,
    pub editing_marker_id: Option<MarkerId>,
    pub editing_marker_name: String,
    pub active_delogo_slot: usize,
    pub review_pin_draft: String,
    pub review_pin_tint: MarkerTint,
    pub review_filter: ReviewPinFilter,
    pub review_focus_input: bool,
    /// When `true`, shows the quick floating AI-note composer above the monitor transport bar.
    pub quick_ai_note_open: bool,
    pub review_editing_pin_id: Option<MarkerId>,
    pub review_editing_buf: String,
    pub review_editing_focus: bool,
    /// Cross-project user-saved effect / subtitle / caption presets (`~/.colliecut/presets.json`).
    pub user_presets: Vec<project_model::UserPreset>,
    pub user_preset_name_draft: String,
    pub bg_task_running: Option<String>,
    pub proxy_ready_assets: HashSet<AssetId>,

    // Left-panel tab & Manual Subtitle Editor state
    pub left_panel_tab: LeftPanelTab,
    pub inspector_tab: InspectorTab,
    pub effects_filter_tab: EffectsFilterTab,
    pub subtitle_search_query: String,
    pub subtitle_track_filter: Option<TrackId>,
    pub font_search_query: String,
    pub subtitle_shift_ms_input: String,
    pub subtitle_editing_clip: Option<ClipId>,
    pub subtitle_editing_buf: String,
    pub subtitle_srt_split_dual_line: bool,
    pub subtitle_srt_export_dual_line: bool,
    pub group_speed_factor: f32,

    // Timeline clipboard (Cmd+C / Cmd+V / Paste Attributes)
    pub clipboard_clips: Vec<project_model::Clip>,
    pub clipboard_attrs: Option<CopiedStyleAttributes>,

    // Persisted MRU list of recently opened or saved projects (`.ccut.json` / `storyboard.json`)
    pub recent_projects: Vec<PathBuf>,

    // Inspector in-place parametric SVG template form draft (keyed by clip_id + binding signature)
    pub template_editor_draft: Option<TemplateEditorDraft>,

    // Global Asset Library Media Bin tab state (cached — never queries SQLite on every 60fps frame)
    pub media_bin_mode: MediaBinMode,
    pub library_items: Vec<LibraryItem>,
    pub library_default_dir: String,
    pub library_search: String,
    pub library_orientation_filter: Option<String>,
    pub library_has_delogo_only: bool,
    pub library_needs_reload: bool,
    pub library_loaded_once: bool,

    // Cached missing-media asset IDs (refreshed on live_revision change or 1s TTL)
    pub(crate) missing_assets_cache: HashSet<AssetId>,
    pub(crate) missing_assets_cache_rev: u64,
    pub(crate) missing_assets_checked_at: Option<Instant>,

    // Inline double-click timeline track renaming state
    pub renaming_track_id: Option<TrackId>,
    pub renaming_track_buf: String,
    pub renaming_track_focus: bool,

    // Automatic & manual GitHub Releases update checker
    pub update_prefs: UpdatePrefs,
    pub available_update: Option<ReleaseUpdateInfo>,
    pub update_modal_open: bool,
    pub update_status: UpdateCheckUiStatus,

    // Inline timeline voiceover recording state
    pub voiceover: VoiceoverUiState,
}

impl Default for EditorState {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorState {
    pub fn new() -> Self {
        Self {
            history: ProjectHistory::new(Project::default()),
            project_path: None,
            selected_clips: HashSet::new(),
            tool: EditTool::Select,
            snap_enabled: true,
            playhead_us: 0,
            playing: false,
            is_scrubbing: false,
            zoom_px_per_sec: DEFAULT_ZOOM_PX_PER_SEC,
            scroll_x_px: 0.0,
            last_timeline_lane_width: 800.0,
            lang: Lang::detect_system(),
            scale_mode: ScaleMode::Auto,
            decode_backend: DecodeBackend::Auto,
            show_inspector: false,
            preview_expanded: false,
            show_telemetry_hud: false,
            media_search: String::new(),
            active_media_folder: None,
            show_new_folder_input: false,
            new_folder_name: String::new(),
            manual_import_path: String::new(),
            show_manual_import: false,
            selected_asset: None,
            asset_cache: AssetRuntimeCache::new(),
            project_revision_synced: u64::MAX,
            asset_paths_revision: 0,
            live_revision: 0,
            drag_baseline: None,
            drag_preview: None,
            drag_owner: None,
            export_modal_open: false,
            export_path: crate::file_dialog::default_export_dir(None).join("export.mp4"),
            export_codec: ExportCodec::H264,
            export_quality: ExportQuality::High,
            export_use_in_out: false,
            export_state: ExportUiState::Idle,
            export_publish_status: None,
            status_message: None,
            magic_config: MagicConfig::default(),
            magic_panel_open: false,
            magic_mode: MagicMode::AiAgent,
            magic_prompt: String::new(),
            magic_running: false,
            magic_status: None,
            magic_steps: Vec::new(),
            magic_last_summary: None,
            magic_last_tool_calls: 0,
            magic_last_changed: false,
            magic_last_error: None,
            magic_show_enabled: true,
            magic_show_active: false,
            magic_completion_toast_visible: false,
            settings_modal_open: false,
            help_modal_open: false,
            settings_draft: MagicConfig::default(),
            settings_show_api_key: false,
            settings_probe_running: false,
            settings_probe_report: None,
            settings_probe_error: None,
            settings_copied_until: None,
            mcp_status_url: None,
            mcp_error: None,
            asset_notes_cache: HashMap::new(),
            tts_modal_open: false,
            tts_text: String::new(),
            tts_provider: if is_edge_neural_available() {
                TtsProvider::EdgeNeural
            } else {
                TtsProvider::LocalSystem
            },
            tts_voice: "auto".to_string(),
            tts_cloud_voice: "nova".to_string(),
            tts_cloud_model: "tts-1".to_string(),
            tts_api_key_override: String::new(),
            tts_base_url_override: String::new(),
            tts_plugin_id: String::new(),
            tts_instruct: String::new(),
            tts_reference_audio: None,
            tts_speed: 1.0,
            tts_auto_captions: true,
            tts_auto_duck_bgm: true,
            tts_running: false,
            tts_preview_playing: false,
            tts_status: None,
            tts_error: None,
            tts_local_voices: Vec::new(),
            installed_plugins: all_plugins(),
            plugins_modal_open: false,
            plugins_filter_tab: PluginFilterTab::All,
            caption_fix_word_idx: 0,
            caption_fix_replace: String::new(),
            editing_note_asset: None,
            editing_note_text: String::new(),
            reframe_aspect: AspectPreset::Vertical9x16,
            keyframe_easing: EasingKind::EaseInOut,
            editing_marker_id: None,
            editing_marker_name: String::new(),
            active_delogo_slot: 0,
            review_pin_draft: String::new(),
            review_pin_tint: MarkerTint::Red,
            review_filter: ReviewPinFilter::All,
            review_focus_input: false,
            quick_ai_note_open: false,
            review_editing_pin_id: None,
            review_editing_buf: String::new(),
            review_editing_focus: false,
            user_presets: project_model::load_user_presets(),
            user_preset_name_draft: String::new(),
            bg_task_running: None,
            proxy_ready_assets: HashSet::new(),
            left_panel_tab: LeftPanelTab::Media,
            inspector_tab: InspectorTab::Basic,
            effects_filter_tab: EffectsFilterTab::All,
            subtitle_search_query: String::new(),
            subtitle_track_filter: None,
            font_search_query: String::new(),
            subtitle_shift_ms_input: "100".to_string(),
            subtitle_editing_clip: None,
            subtitle_editing_buf: String::new(),
            subtitle_srt_split_dual_line: true,
            subtitle_srt_export_dual_line: true,
            group_speed_factor: 1.5,
            clipboard_clips: Vec::new(),
            clipboard_attrs: None,
            recent_projects: Vec::new(),
            template_editor_draft: None,
            media_bin_mode: MediaBinMode::Project,
            library_items: Vec::new(),
            library_default_dir: String::new(),
            library_search: String::new(),
            library_orientation_filter: None,
            library_has_delogo_only: false,
            library_needs_reload: false,
            library_loaded_once: false,
            missing_assets_cache: HashSet::new(),
            missing_assets_cache_rev: u64::MAX,
            missing_assets_checked_at: None,
            renaming_track_id: None,
            renaming_track_buf: String::new(),
            renaming_track_focus: false,
            update_prefs: UpdatePrefs::default(),
            available_update: None,
            update_modal_open: false,
            update_status: UpdateCheckUiStatus::Idle,
            voiceover: VoiceoverUiState::default(),
        }
    }

    pub const MAX_RECENT_PROJECTS: usize = 10;

    /// Returns the OS-appropriate persisted path for CollieCut's recent projects list.
    pub fn default_recent_projects_path() -> PathBuf {
        magic_agent::default_config_path().with_file_name("recent_projects.json")
    }

    /// Reads, deduplicates, and caps a recent-projects JSON array from `path`.
    pub fn load_recent_projects_from(path: &Path) -> Vec<PathBuf> {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        let Ok(entries) = serde_json::from_str::<Vec<String>>(&raw) else {
            return Vec::new();
        };
        let mut out: Vec<PathBuf> = Vec::new();
        for s in entries {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
            }
            let pb = PathBuf::from(trimmed);
            if !out.contains(&pb) {
                out.push(pb);
                if out.len() >= Self::MAX_RECENT_PROJECTS {
                    break;
                }
            }
        }
        out
    }

    /// Atomically persists `paths` as a JSON array to `store_path`.
    pub fn save_recent_projects_to(store_path: &Path, paths: &[PathBuf]) -> std::io::Result<()> {
        if let Some(parent) = store_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let strings: Vec<String> = paths
            .iter()
            .take(Self::MAX_RECENT_PROJECTS)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let json = serde_json::to_string_pretty(&strings).unwrap_or_else(|_| "[]".to_string());
        let tmp = store_path.with_extension("json.tmp");
        std::fs::write(&tmp, format!("{json}\n"))?;
        std::fs::rename(&tmp, store_path)
    }

    /// Moves `path` to the front of `self.recent_projects` (deduplicated, capped at 10)
    /// and optionally persists to `store_path`.
    pub fn record_recent_project_to(&mut self, path: &Path, store_path: Option<&Path>) {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.recent_projects.retain(|p| p != &canonical && p != path);
        self.recent_projects.insert(0, canonical);
        self.recent_projects.truncate(Self::MAX_RECENT_PROJECTS);
        if let Some(sp) = store_path {
            let _ = Self::save_recent_projects_to(sp, &self.recent_projects);
        }
    }

    /// Records `path` in MRU recent projects and persists to the default OS store (skipped under unit tests).
    pub fn record_recent_project(&mut self, path: &Path) {
        #[cfg(not(test))]
        {
            let store = Self::default_recent_projects_path();
            self.record_recent_project_to(path, Some(&store));
        }
        #[cfg(test)]
        {
            self.record_recent_project_to(path, None);
        }
    }

    /// Clears the recent projects list and persists the empty list to disk.
    pub fn clear_recent_projects(&mut self) {
        self.recent_projects.clear();
        #[cfg(not(test))]
        {
            let store = Self::default_recent_projects_path();
            let _ = Self::save_recent_projects_to(&store, &self.recent_projects);
        }
    }

    /// Loads persisted Magic AI, MCP, and Recent Projects settings from the user config directory.
    pub fn load_persisted_config(&mut self) {
        let cfg = magic_agent::load_config(None);
        self.magic_config = cfg.clone();
        self.settings_draft = cfg;
        let mut recent = Self::load_recent_projects_from(&Self::default_recent_projects_path());
        recent.retain(|p| p.is_file());
        self.recent_projects = recent;
        self.update_prefs = crate::update_check::load_update_prefs(
            &crate::update_check::default_update_prefs_path(),
        );
        if let Some(lang) = crate::i18n::load_ui_lang(&Self::default_ui_lang_path()) {
            self.lang = lang;
        }
    }

    /// Persisted UI language, colocated with `recent_projects.json` and `update_state.json`.
    pub fn default_ui_lang_path() -> PathBuf {
        magic_agent::default_config_path().with_file_name("ui_lang.json")
    }

    /// Switches between Simplified Chinese and English and persists the choice.
    pub fn toggle_lang(&mut self) {
        self.lang = self.lang.toggle();
        self.persist_ui_lang();
    }

    fn persist_ui_lang(&self) {
        #[cfg(not(test))]
        {
            let _ = crate::i18n::save_ui_lang(&Self::default_ui_lang_path(), self.lang);
        }
    }

    /// Opens the Settings modal populated with the current persisted `magic_config`.
    pub fn open_settings_modal(&mut self) {
        self.settings_draft = self.magic_config.clone();
        self.settings_show_api_key = false;
        self.settings_probe_report = None;
        self.settings_probe_error = None;
        self.settings_modal_open = true;
    }

    /// Opens the built-in Text-to-Speech (Voiceover) modal and refreshes voice/plugin discovery.
    pub fn open_tts_modal(&mut self) {
        if self.tts_local_voices.is_empty() {
            self.tts_local_voices = list_local_voices();
        }
        self.refresh_plugins();
        // Auto-prefer installed Qwen3-TTS local SOTA plugin on first open if runtime is ready.
        if self.tts_plugin_id.is_empty()
            && let Some(qwen) = self
                .installed_plugins
                .iter()
                .find(|p| p.id == "qwen3_tts_mlx" && p.transport.is_some())
            && std::env::var_os("HOME").is_some_and(|h| {
                PathBuf::from(h)
                    .join("Library/Application Support/CollieCut/runtimes/mlx-audio-venv/bin/python")
                    .is_file()
            })
        {
            self.tts_provider = TtsProvider::CustomPlugin;
            self.tts_plugin_id = qwen.id.clone();
            if let Some(first) = qwen.voices.first() {
                self.tts_voice = first.id.clone();
            }
            if self.tts_instruct.is_empty()
                && let Some(ref inst) = qwen.default_instruct
            {
                self.tts_instruct = inst.clone();
            }
        }
        self.tts_error = None;
        self.tts_modal_open = true;
    }

    /// Refreshes the cached built-in + user-imported TTS and Delogo plugin registry.
    pub fn refresh_plugins(&mut self) {
        self.installed_plugins = all_plugins();
    }

    /// Opens the visual Plugin Center modal and refreshes plugin discovery.
    pub fn open_plugins_modal(&mut self) {
        self.refresh_plugins();
        self.plugins_modal_open = true;
    }

    /// Inserts a synthesized TTS voiceover clip at `self.playhead_us` as 1 atomic Undo step,
    /// attaching its timed transcript, optionally enabling karaoke captions & auto-ducking BGM.
    pub fn insert_tts_voiceover(
        &mut self,
        tts_out: &TtsOutput,
        enable_captions: bool,
        duck_bgm: bool,
    ) -> Result<ClipId, String> {
        let info = probe_media(&tts_out.path)
            .map_err(|e| format!("failed to probe TTS wav: {e}"))?;
        let name = tts_out
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "voiceover.wav".to_string());
        let asset = MediaAsset {
            id: AssetId::new(),
            path: tts_out.path.to_string_lossy().into_owned(),
            relative_path: None,
            name,
            kind: info.kind,
            duration_us: tts_out.duration_us.max(info.duration_us),
            width: info.width,
            height: info.height,
            fps: info.fps,
            has_audio: true,
        };
        let asset_for_cache = asset.clone();
        let start_us = self.playhead_us.max(0);
        let mut created_clip_id: Option<ClipId> = None;

        self.commit_edit("Add TTS Voiceover", |project| {
            let end_us = start_us.saturating_add(asset.duration_us.max(1));
            let target_track = project
                .audio_tracks
                .iter()
                .find(|t| {
                    !t.locked
                        && !project.clips.iter().any(|c| {
                            c.track_id == t.id
                                && c.start_us < end_us
                                && c.end_us() > start_us
                        })
                })
                .map(|t| t.id.clone())
                .unwrap_or_else(|| project.add_track(TrackKind::Audio));

            let asset_id = asset.id.clone();
            project.assets.push(asset);
            project.set_asset_transcript(asset_id.clone(), tts_out.transcript.clone());

            let inserted = project.insert_asset_at(&asset_id, Some(&target_track), start_us);
            created_clip_id = inserted.first().cloned();

            if enable_captions {
                if project.captions.is_none() {
                    project.enable_captions(None);
                }
                if let Some(cap) = project.captions.as_mut() {
                    cap.style.y = if project.width < project.height {
                        0.76
                    } else {
                        0.84
                    };
                }
            }
            if duck_bgm {
                let _ = apply_dialogue_ducking(project, -9.0);
            }
        });

        let clip_id = created_clip_id
            .ok_or_else(|| "failed to place generated voiceover clip on timeline".to_string())?;
        self.asset_cache.load_asset_extras(&asset_for_cache);
        self.select_clip(&clip_id, false, false);
        let dur_s = tts_out.duration_us as f64 / MICROS_PER_SEC as f64;
        self.status_message = Some(match self.lang {
            Lang::ZhCn => format!("已生成配音并插入时间线 ({dur_s:.1}s)"),
            Lang::En => format!("Voiceover generated & inserted ({dur_s:.1}s)"),
        });
        Ok(clip_id)
    }

    /// Captures current playhead, selection, and In/Out pointers for a Magic AI run.
    pub fn magic_pointers(&self) -> MagicPointers {
        MagicPointers {
            playhead_us: self.playhead_us,
            selected_clips: self.selected_clips.iter().cloned().collect(),
            in_out: self.active_project().play_range_us(),
        }
    }

    /// Commits an isolated Magic draft project into `self.history` as **1 atomic Undo step**,
    /// refreshing asset runtime extras and pruning stale selections.
    pub fn commit_magic_project(
        &mut self,
        updated_project: Project,
        label: impl Into<String>,
    ) -> bool {
        self.cancel_drag_edit();
        if &updated_project == self.history.current().as_ref() {
            return false;
        }
        let prev_asset_paths = self.snapshot_asset_paths();
        self.history.commit(updated_project, label);
        self.reconcile_asset_paths_after_transition(&prev_asset_paths);
        let assets = self.history.current().assets.clone();
        for asset in &assets {
            self.asset_cache.load_asset_extras(asset);
        }
        self.prune_selection();
        let dur = self.active_project().duration_us().max(0);
        self.playhead_us = self.playhead_us.clamp(0, dur);
        self.bump_live_revision();
        true
    }

    /// Applies a finished [`MagicOutcome`] to editor state, committing any project mutation as
    /// 1 single Undo step and refreshing cached SQLite visual notes.
    pub fn apply_magic_outcome(&mut self, outcome: MagicOutcome) -> bool {
        self.magic_running = false;
        self.magic_status = None;
        self.magic_last_error = None;
        self.magic_last_summary = Some(outcome.summary);
        self.magic_last_tool_calls = outcome.tool_calls_used;

        let label = match outcome.mode {
            MagicMode::AiAgent => "Magic AI Edit",
            MagicMode::FastBeatCut => "Magic Beat Cut",
        };

        let committed = match outcome.updated_project {
            Some(updated) => self.commit_magic_project(updated, label),
            None => false,
        };
        self.magic_last_changed = committed;
        self.refresh_asset_notes_from_default();
        committed
    }

    /// Populates `asset_notes_cache` from an explicit [`MediaNotesStore`].
    pub fn refresh_asset_notes_from_store(&mut self, store: &MediaNotesStore) {
        let assets = self.active_project().assets.clone();
        let mut next = HashMap::new();
        for asset in &assets {
            if let Ok(Some(note)) = store.get_note(&asset.path) {
                let trimmed = note.trim();
                if !trimmed.is_empty() {
                    next.insert(asset.id.clone(), trimmed.to_string());
                }
            }
        }
        self.asset_notes_cache = next;
    }

    /// Refreshes `asset_notes_cache` from the default OS SQLite notes database if available.
    pub fn refresh_asset_notes_from_default(&mut self) {
        if self.active_project().assets.is_empty() {
            self.asset_notes_cache.clear();
            return;
        }
        if let Ok(store) = MediaNotesStore::open_default() {
            self.refresh_asset_notes_from_store(&store);
        }
    }

    /// Replaces `history` with a newer snapshot mutated externally by a live MCP client,
    /// reloading asset extras, clamping playhead, and bumping the live revision.
    pub fn sync_from_external_history(&mut self, next_history: ProjectHistory) {
        self.cancel_drag_edit();
        self.subtitle_editing_clip = None;
        self.subtitle_editing_buf.clear();
        let prev_asset_paths = self.snapshot_asset_paths();
        self.history = next_history;
        self.reconcile_asset_paths_after_transition(&prev_asset_paths);
        let assets = self.history.current().assets.clone();
        for asset in &assets {
            self.asset_cache.load_asset_extras(asset);
        }
        self.prune_selection();
        let dur = self.active_project().duration_us().max(0);
        self.playhead_us = self.playhead_us.clamp(0, dur);
        self.bump_live_revision();
    }

    /// Active project snapshot, returning the live drag preview while a drag edit is in progress.
    pub fn active_project(&self) -> &Project {
        self.drag_preview
            .as_ref()
            .unwrap_or_else(|| self.history.current().as_ref())
    }

    pub fn is_dragging_edit(&self) -> bool {
        self.drag_preview.is_some()
    }

    /// Returns `true` when the active coalesced edit belongs to a text input (Subtitle Panel,
    /// Inspector Text Content, or Top Bar project name) rather than a pointer/timeline drag.
    pub fn is_text_drag_edit(&self) -> bool {
        self.drag_owner.as_deref().is_some_and(|owner| {
            owner == "inspector_text_content"
                || owner.starts_with("inspector_text_content:")
                || owner.starts_with("subtitle_panel_text:")
                || owner == "top_bar_project_name"
        })
    }

    /// Returns `true` when either committed history is dirty or an in-progress live edit /
    /// SVG template draft differs from the last saved snapshot.
    pub fn has_unsaved_changes(&self) -> bool {
        self.history.is_dirty()
            || self
                .drag_preview
                .as_ref()
                .is_some_and(|p| p != self.history.current().as_ref())
            || self.subtitle_editing_clip.is_some()
            || self
                .template_editor_draft
                .as_ref()
                .is_some_and(|d| d.dirty)
    }

    pub fn needs_new_project_confirmation(&self) -> bool {
        self.has_unsaved_changes()
            || self.history.can_redo()
            || !self.active_project().clips.is_empty()
            || !self.active_project().assets.is_empty()
    }

    /// Commits any pending inline subtitle buffer or active coalesced drag preview to history.
    pub fn flush_pending_edits(&mut self) -> bool {
        let mut flushed = false;
        if let Some(cid) = self.subtitle_editing_clip.take() {
            let committed = std::mem::take(&mut self.subtitle_editing_buf);
            if self.update_subtitle_text(&cid, committed) {
                flushed = true;
            }
        }
        if self.is_dragging_edit() {
            let label = match self.drag_owner.as_deref() {
                Some(o) if o.starts_with("subtitle_panel_text:") => "Edit Subtitle Text",
                Some(o)
                    if o == "inspector_text_content"
                        || o.starts_with("inspector_text_content:") =>
                {
                    "Edit Text"
                }
                Some("top_bar_project_name") => "Rename Project",
                _ => "Edit",
            };
            if self.finish_drag_edit(label) {
                flushed = true;
            }
        }
        flushed
    }

    /// Applies any dirty parametric SVG template draft in place so saving or exporting never
    /// drops uncommitted title/subtitle/prologue edits.
    pub fn flush_dirty_template_draft(&mut self) -> bool {
        let Some((clip_id, preset, params_patch)) = self
            .template_editor_draft
            .as_ref()
            .filter(|d| d.dirty)
            .map(|d| {
                let (preset, params_patch) = d.build_params_patch();
                (d.clip_id.clone(), preset, params_patch)
            })
        else {
            return false;
        };
        self.apply_clip_template_update(&clip_id, preset, &params_patch)
            .is_ok()
    }

    pub fn drag_owner(&self) -> Option<&str> {
        self.drag_owner.as_deref()
    }

    /// Monotonic revision counter bumped on every committed edit, undo/redo, project load, or
    /// live drag-preview update so playback controllers can sync without polling deep equality.
    pub fn live_revision(&self) -> u64 {
        self.live_revision
    }

    fn bump_live_revision(&mut self) {
        self.live_revision = self.live_revision.wrapping_add(1);
    }

    /// Starts a coalesced drag-edit session from the current committed project snapshot.
    pub fn begin_drag_edit(&mut self) {
        if self.drag_preview.is_none() {
            let baseline = Arc::clone(self.history.current());
            self.drag_preview = Some((*baseline).clone());
            self.drag_baseline = Some(baseline);
            self.drag_owner = None;
        }
    }

    /// Starts a coalesced drag-edit session owned by `owner`. If a different widget currently
    /// owns an active drag session, that prior session is cleanly committed first so edits are
    /// never merged across unrelated controls or lost on focus handoff.
    pub fn begin_drag_edit_for(&mut self, owner: impl Into<String>) {
        let owner = owner.into();
        if self.drag_preview.is_some() && self.drag_owner.as_deref() != Some(owner.as_str()) {
            self.finish_drag_edit("Edit");
        }
        if self.drag_preview.is_none() {
            let baseline = Arc::clone(self.history.current());
            self.drag_preview = Some((*baseline).clone());
            self.drag_baseline = Some(baseline);
            self.drag_owner = Some(owner);
        }
    }

    /// Mutates the provisional drag-preview project without pushing to the undo stack.
    pub fn update_drag_edit(&mut self, f: impl FnOnce(&mut Project)) {
        if self.drag_preview.is_none() {
            self.begin_drag_edit();
        }
        if let Some(preview) = self.drag_preview.as_mut() {
            f(preview);
            self.bump_live_revision();
        }
    }

    /// Mutates the provisional drag-preview project owned by `owner`.
    pub fn update_drag_edit_for(&mut self, owner: impl Into<String>, f: impl FnOnce(&mut Project)) {
        let owner = owner.into();
        if self.drag_preview.is_none() || self.drag_owner.as_deref() != Some(owner.as_str()) {
            self.begin_drag_edit_for(owner);
        }
        if let Some(preview) = self.drag_preview.as_mut() {
            f(preview);
            self.bump_live_revision();
        }
    }

    /// Recomputes the provisional drag-preview project from the unmodified drag baseline,
    /// preventing cumulative rounding drift or irreversible ripple shifts during continuous drags
    /// (such as speed retiming).
    pub fn update_drag_edit_from_baseline(&mut self, f: impl FnOnce(&mut Project)) {
        if self.drag_baseline.is_none() {
            self.begin_drag_edit();
        }
        if let Some(baseline) = self.drag_baseline.as_ref() {
            let mut preview = (**baseline).clone();
            f(&mut preview);
            self.drag_preview = Some(preview);
            self.bump_live_revision();
        }
    }

    /// Recomputes the provisional drag-preview project owned by `owner` from its drag baseline.
    pub fn update_drag_edit_from_baseline_for(
        &mut self,
        owner: impl Into<String>,
        f: impl FnOnce(&mut Project),
    ) {
        let owner = owner.into();
        if self.drag_baseline.is_none() || self.drag_owner.as_deref() != Some(owner.as_str()) {
            self.begin_drag_edit_for(owner);
        }
        if let Some(baseline) = self.drag_baseline.as_ref() {
            let mut preview = (**baseline).clone();
            f(&mut preview);
            self.drag_preview = Some(preview);
            self.bump_live_revision();
        }
    }

    /// Commits a coalesced drag-edit session as a single Undo step if the project changed.
    pub fn finish_drag_edit(&mut self, label: impl Into<String>) -> bool {
        let baseline = self.drag_baseline.take();
        let preview = self.drag_preview.take();
        self.drag_owner = None;
        if let (Some(base), Some(next)) = (baseline, preview)
            && next != *base
        {
            self.history.commit(next, label);
            self.prune_selection();
            self.bump_live_revision();
            return true;
        }
        false
    }

    /// Commits a coalesced drag-edit session only if `owner` still owns it, preventing a
    /// previous widget's delayed `lost_focus` from prematurely finishing a newly started drag.
    pub fn finish_drag_edit_for(&mut self, owner: &str, label: impl Into<String>) -> bool {
        if self.drag_owner.as_deref() != Some(owner) {
            return false;
        }
        self.finish_drag_edit(label)
    }

    /// Discards any in-progress drag preview and restores the committed project state.
    pub fn cancel_drag_edit(&mut self) {
        let had_preview = self.drag_preview.is_some();
        self.drag_baseline = None;
        self.drag_preview = None;
        self.drag_owner = None;
        if had_preview {
            self.bump_live_revision();
        }
    }

    pub fn set_zoom(&mut self, px_per_sec: f32) {
        if px_per_sec.is_finite() {
            self.zoom_px_per_sec = px_per_sec.clamp(MIN_ZOOM_PX_PER_SEC, MAX_ZOOM_PX_PER_SEC);
        }
    }

    /// Clears transient review pin / marker editing state so drafts or inline editors never
    /// leak across project switches, storyboards, or modal interrupts.
    pub fn clear_review_edit_state(&mut self) {
        self.review_pin_draft.clear();
        self.review_editing_pin_id = None;
        self.review_editing_buf.clear();
        self.review_editing_focus = false;
        self.review_focus_input = false;
        self.quick_ai_note_open = false;
        self.editing_marker_id = None;
        self.editing_marker_name.clear();
    }

    pub fn clear_track_rename_state(&mut self) {
        self.renaming_track_id = None;
        self.renaming_track_buf.clear();
        self.renaming_track_focus = false;
    }

    pub fn invalidate_missing_assets_cache(&mut self) {
        self.missing_assets_cache_rev = u64::MAX;
        self.missing_assets_checked_at = None;
    }

    pub(crate) fn bump_asset_paths_revision(&mut self) {
        self.asset_paths_revision = self.asset_paths_revision.wrapping_add(1);
    }

    pub(crate) fn evict_asset_runtime_caches(&mut self, asset_id: &AssetId) {
        self.asset_cache.audio_pcm.remove(asset_id);
        self.asset_cache.waveforms.remove(asset_id);
        self.asset_cache.scrub_caches.remove(asset_id);
        self.asset_cache.still_thumbs.remove(asset_id);
        self.proxy_ready_assets.remove(asset_id);
    }

    fn snapshot_asset_paths(&self) -> HashMap<AssetId, (String, Option<String>)> {
        self.history
            .current()
            .assets
            .iter()
            .map(|a| (a.id.clone(), (a.path.clone(), a.relative_path.clone())))
            .collect()
    }

    fn reconcile_asset_paths_after_transition(
        &mut self,
        prev_paths: &HashMap<AssetId, (String, Option<String>)>,
    ) {
        let current_assets = self.history.current().assets.clone();
        let current_ids: HashSet<AssetId> = current_assets.iter().map(|a| a.id.clone()).collect();
        let mut any_changed = false;

        for prev_id in prev_paths.keys() {
            if !current_ids.contains(prev_id) {
                self.evict_asset_runtime_caches(prev_id);
                any_changed = true;
            }
        }

        for asset in &current_assets {
            let changed_or_restored = match prev_paths.get(&asset.id) {
                Some((prev_path, prev_rel)) => {
                    *prev_path != asset.path || *prev_rel != asset.relative_path
                }
                None => true,
            };
            if changed_or_restored {
                self.evict_asset_runtime_caches(&asset.id);
                self.asset_cache.load_asset_extras(asset);
                any_changed = true;
            }
        }

        if any_changed {
            self.invalidate_missing_assets_cache();
            self.bump_asset_paths_revision();
        }
    }

    pub fn rename_track_atomic(&mut self, track_id: &TrackId, name: Option<String>) -> bool {
        self.commit_project_edit("Rename Track", |p| p.rename_track(track_id, name))
    }

    pub fn new_project(&mut self) {
        self.cancel_drag_edit();
        self.subtitle_editing_clip = None;
        self.subtitle_editing_buf.clear();
        self.clear_review_edit_state();
        self.clear_track_rename_state();
        self.invalidate_missing_assets_cache();
        self.history = ProjectHistory::new(Project::default());
        self.project_path = None;
        self.selected_clips.clear();
        self.playhead_us = 0;
        self.playing = false;
        self.preview_expanded = false;
        self.is_scrubbing = false;
        self.scroll_x_px = 0.0;
        self.show_inspector = false;
        self.selected_asset = None;
        self.asset_cache.clear();
        self.proxy_ready_assets.clear();
        self.asset_notes_cache.clear();
        self.template_editor_draft = None;
        self.magic_last_summary = None;
        self.magic_last_changed = false;
        self.magic_last_error = None;
        self.project_revision_synced = u64::MAX;
        self.bump_asset_paths_revision();
        self.bump_live_revision();
        self.status_message = Some(tr(self.lang, TextKey::StatusProjectCreated).to_string());
    }

    pub fn open_project(&mut self, path: &Path) -> Result<(), ProjectIoError> {
        let loaded = project_model::load_project(path)?;
        self.cancel_drag_edit();
        self.subtitle_editing_clip = None;
        self.subtitle_editing_buf.clear();
        self.clear_review_edit_state();
        self.clear_track_rename_state();
        self.invalidate_missing_assets_cache();
        self.history = ProjectHistory::new(loaded.project);
        self.project_path = Some(path.to_path_buf());
        self.selected_clips.clear();
        self.playhead_us = 0;
        self.playing = false;
        self.preview_expanded = false;
        self.is_scrubbing = false;
        self.scroll_x_px = 0.0;
        self.show_inspector = false;
        self.selected_asset = None;
        self.asset_cache.clear();
        self.proxy_ready_assets.clear();
        self.template_editor_draft = None;

        let assets = self.history.current().assets.clone();
        for asset in &assets {
            self.asset_cache.load_asset_extras(asset);
        }
        self.refresh_asset_notes_from_default();
        self.project_revision_synced = u64::MAX;
        self.bump_asset_paths_revision();
        self.bump_live_revision();
        self.record_recent_project(path);

        self.status_message = Some(if !loaded.missing_assets.is_empty() {
            format!(
                "{} ({})",
                tr(self.lang, TextKey::StatusMissingAssetsWarning),
                loaded.missing_assets.len()
            )
        } else if !loaded.relocated_assets.is_empty() {
            format!(
                "{} ({})",
                tr(self.lang, TextKey::StatusRelocatedAssets),
                loaded.relocated_assets.len()
            )
        } else {
            tr(self.lang, TextKey::StatusProjectOpened).to_string()
        });
        Ok(())
    }

    /// Compiles a declarative `storyboard.json` into a timeline and opens it in the editor.
    pub fn open_storyboard(&mut self, path: &Path) -> Result<(), String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("Failed to read storyboard '{}': {e}", path.display()))?;
        let spec: StoryboardSpec = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid storyboard JSON '{}': {e}", path.display()))?;
        let base_dir = path.parent();
        let tts_cache = base_dir
            .unwrap_or_else(|| Path::new("."))
            .join(".colliecut_tts_cache");
        let mut project = Project::new("CollieCut Storyboard");
        compile_storyboard_into_project(&mut project, &spec, base_dir, Some(&tts_cache))?;

        self.cancel_drag_edit();
        self.subtitle_editing_clip = None;
        self.subtitle_editing_buf.clear();
        self.clear_review_edit_state();
        self.clear_track_rename_state();
        self.invalidate_missing_assets_cache();
        self.history = ProjectHistory::new(project);
        self.project_path = None;
        self.selected_clips.clear();
        self.playhead_us = 0;
        self.playing = false;
        self.preview_expanded = false;
        self.is_scrubbing = false;
        self.scroll_x_px = 0.0;
        self.show_inspector = false;
        self.selected_asset = None;
        self.asset_cache.clear();
        self.proxy_ready_assets.clear();
        self.template_editor_draft = None;

        let assets = self.history.current().assets.clone();
        for asset in &assets {
            self.asset_cache.load_asset_extras(asset);
        }
        self.refresh_asset_notes_from_default();
        self.project_revision_synced = u64::MAX;
        self.bump_asset_paths_revision();
        self.bump_live_revision();
        self.record_recent_project(path);
        self.status_message = Some(tr(self.lang, TextKey::StatusProjectOpened).to_string());
        Ok(())
    }

    /// Opens either a `.ccut.json` CollieCut project or a declarative `storyboard.json` file.
    pub fn open_project_or_storyboard(&mut self, path: &Path) -> Result<(), String> {
        match self.open_project(path) {
            Ok(()) => Ok(()),
            Err(proj_err) => {
                let is_json = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"));
                if is_json {
                    self.open_storyboard(path)
                        .map_err(|sb_err| format!("{proj_err}; {sb_err}"))
                } else {
                    Err(proj_err.to_string())
                }
            }
        }
    }

    /// Saves to `self.project_path` if already set; returns `Ok(false)` when a Save As path is needed.
    pub fn save_project(&mut self) -> Result<bool, ProjectIoError> {
        self.flush_pending_edits();
        let Some(path) = self.project_path.clone() else {
            return Ok(false);
        };
        self.save_project_as(&path)?;
        Ok(true)
    }

    pub fn save_project_as(&mut self, path: &Path) -> Result<(), ProjectIoError> {
        self.flush_pending_edits();
        if self
            .template_editor_draft
            .as_ref()
            .is_some_and(|d| d.dirty)
        {
            let prev_path = self.project_path.clone();
            if self.project_path.is_none() {
                self.project_path = Some(path.to_path_buf());
            }
            let _ = self.flush_dirty_template_draft();
            if prev_path.is_none() {
                self.project_path = prev_path;
            }
        }
        project_model::save_project(self.history.current(), path)?;
        self.history.mark_saved();
        self.project_path = Some(path.to_path_buf());
        self.record_recent_project(path);
        self.status_message = Some(tr(self.lang, TextKey::StatusProjectSaved).to_string());
        Ok(())
    }

    pub fn import_media_paths(&mut self, paths: &[PathBuf]) -> usize {
        if paths.is_empty() {
            return 0;
        }
        let mut seen_paths: HashSet<PathBuf> = self
            .active_project()
            .assets
            .iter()
            .map(|a| normalize_media_path(Path::new(&a.path)))
            .collect();

        let mut new_assets = Vec::new();
        let mut had_probe_error = false;
        for path in paths {
            let norm = normalize_media_path(path);
            if !seen_paths.insert(norm) {
                continue;
            }
            match probe_media(path) {
                Ok(info) => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.to_string_lossy().into_owned());
                    let asset = MediaAsset {
                        id: AssetId::new(),
                        path: path.to_string_lossy().into_owned(),
                        relative_path: None,
                        name,
                        kind: info.kind,
                        duration_us: info.duration_us,
                        width: info.width,
                        height: info.height,
                        fps: info.fps,
                        has_audio: info.has_audio,
                    };
                    self.asset_cache.load_asset_extras(&asset);
                    new_assets.push(asset);
                }
                Err(err) => {
                    had_probe_error = true;
                    warn!(path = %path.display(), error = %err, "failed to probe media file");
                }
            }
        }

        let count = new_assets.len();
        if count > 0 {
            let active_folder = self.active_media_folder.clone();
            let backend = self.decode_backend;
            // Phase 6: generate local SceneTags for newly imported assets into SQLite FTS5.
            if let Ok(store) = MediaNotesStore::open_default() {
                for asset in &new_assets {
                    if store.get_note(&asset.path).ok().flatten().is_none()
                        && let Ok(report) = media_analyzer::tag_media_file(
                            Path::new(&asset.path),
                            asset.kind,
                            asset.duration_us,
                            asset.width,
                            asset.height,
                            backend,
                        )
                    {
                        let _ = store.upsert_note(&asset.path, &asset.name, &report.summary_note);
                    }
                }
            }
            self.commit_edit("Import Media", |p| {
                for asset in new_assets {
                    let aid = asset.id.clone();
                    p.add_asset(asset);
                    if let Some(ref fid) = active_folder {
                        p.assign_asset_to_folder(&aid, Some(fid));
                    }
                }
            });
            self.refresh_asset_notes_from_default();
            self.status_message = Some(format!(
                "{} ({count})",
                tr(self.lang, TextKey::StatusImportedCount)
            ));
        } else if had_probe_error {
            self.status_message = Some(tr(self.lang, TextKey::StatusImportFailed).to_string());
        }
        count
    }

    /// Creates a new Media Library folder and selects it.
    pub fn create_media_folder(&mut self, name: &str) -> Option<FolderId> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let label = trimmed.to_string();
        let fid = self.commit_project_edit("Create Media Folder", |p| p.create_media_folder(label));
        self.active_media_folder = Some(fid.clone());
        Some(fid)
    }

    /// Deletes a Media Library folder (assets remain in library).
    pub fn delete_media_folder(&mut self, folder_id: &FolderId) {
        let fid = folder_id.clone();
        self.commit_edit("Delete Media Folder", |p| {
            p.delete_media_folder(&fid);
        });
        if self.active_media_folder.as_ref() == Some(folder_id) {
            self.active_media_folder = None;
        }
    }

    /// Assigns an imported asset to `folder_id` (or removes it from any folder when `None`).
    pub fn assign_asset_to_folder(&mut self, asset_id: &AssetId, folder_id: Option<&FolderId>) {
        let aid = asset_id.clone();
        let fid = folder_id.cloned();
        self.commit_edit("Move Asset to Folder", |p| {
            p.assign_asset_to_folder(&aid, fid.as_ref());
        });
    }

    pub fn append_asset_to_timeline(&mut self, asset_id: &AssetId) -> Vec<ClipId> {
        let inherited_delogos = lookup_remembered_delogos_for_asset(self.active_project(), asset_id);
        let asset_id = asset_id.clone();
        let inserted = self.commit_project_edit("Append Clip", |p| {
            let ids = p.append_asset(&asset_id);
            apply_inherited_delogos_to_clips(p, &ids, &inherited_delogos);
            ids
        });
        if !inserted.is_empty() {
            self.selected_clips = inserted.iter().cloned().collect();
            self.show_inspector = true;
        }
        inserted
    }

    pub fn insert_asset_on_track(
        &mut self,
        asset_id: &AssetId,
        track_id: Option<&TrackId>,
        start_us: Micros,
    ) -> Vec<ClipId> {
        let inherited_delogos = lookup_remembered_delogos_for_asset(self.active_project(), asset_id);
        let asset_id = asset_id.clone();
        let track_id = track_id.cloned();
        let inserted = self.commit_project_edit("Insert Clip", |p| {
            let ids = p.insert_asset_at(&asset_id, track_id.as_ref(), start_us);
            apply_inherited_delogos_to_clips(p, &ids, &inherited_delogos);
            ids
        });
        if !inserted.is_empty() {
            self.selected_clips = inserted.iter().cloned().collect();
            self.show_inspector = true;
        }
        inserted
    }

    pub fn add_text_at_playhead(&mut self) -> Option<ClipId> {
        let t_us = self.playhead_us.max(0);
        let default_text = match self.lang {
            Lang::ZhCn => "标题文字",
            Lang::En => "Title",
        };
        let created = self.commit_project_edit("Add Text", |p| {
            p.insert_text_clip(default_text, None, t_us, DEFAULT_OVERLAY_DURATION_US)
        });
        if let Some(ref cid) = created {
            self.selected_clips.clear();
            self.selected_clips.insert(cid.clone());
            self.show_inspector = true;
        }
        created
    }

    /// Returns all `ClipKind::Text` clips sorted chronologically by `(start_us, id)`.
    pub fn subtitle_clips_sorted(&self) -> Vec<(ClipId, Micros, Micros, String, TrackId)> {
        let mut items: Vec<(ClipId, Micros, Micros, String, TrackId)> = self
            .active_project()
            .clips
            .iter()
            .filter(|c| c.kind == project_model::ClipKind::Text)
            .map(|c| {
                (
                    c.id.clone(),
                    c.start_us,
                    c.duration_us,
                    c.text.text.clone(),
                    c.track_id.clone(),
                )
            })
            .collect();
        items.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.as_str().cmp(b.0.as_str())));
        items
    }

    /// Updates a subtitle clip's text content as an atomic Undo step (no-op if unchanged).
    pub fn update_subtitle_text(&mut self, clip_id: &ClipId, new_text: String) -> bool {
        let unchanged = self
            .active_project()
            .clip(clip_id)
            .is_some_and(|c| c.text.text == new_text);
        if unchanged {
            return false;
        }
        let cid = clip_id.clone();
        self.commit_edit("Edit Subtitle Text", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.text = new_text;
            }
        });
        true
    }

    /// Updates a subtitle clip's secondary line text (`sub_line.text`) and marks
    /// `manual_override = true` so batch auto-pinyin will not overwrite manual corrections.
    pub fn update_subtitle_sub_text(&mut self, clip_id: &ClipId, new_sub_text: String) -> bool {
        let unchanged = self
            .active_project()
            .clip(clip_id)
            .and_then(|c| c.text.sub_line.as_ref())
            .is_some_and(|s| s.text == new_sub_text && s.manual_override);
        if unchanged {
            return false;
        }
        let cid = clip_id.clone();
        self.commit_edit("Edit Subtitle Sub-Line", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                let sub = c
                    .text
                    .sub_line
                    .get_or_insert_with(project_model::TextSubLine::default);
                sub.text = new_sub_text;
                sub.manual_override = true;
            }
        });
        true
    }

    /// Toggles `sub_line.manual_override` on a subtitle clip as an atomic Undo step.
    pub fn toggle_subtitle_manual_override(&mut self, clip_id: &ClipId) -> bool {
        let Some(current) = self
            .active_project()
            .clip(clip_id)
            .and_then(|c| c.text.sub_line.as_ref())
            .map(|s| s.manual_override)
        else {
            return false;
        };
        let cid = clip_id.clone();
        self.commit_edit("Toggle Sub-Line Lock", |p| {
            if let Some(c) = p.clip_mut(&cid)
                && let Some(ref mut sub) = c.text.sub_line
            {
                sub.manual_override = !current;
            }
        });
        true
    }

    /// Regenerates offline pinyin for a single subtitle clip (clears `manual_override` explicitly).
    pub fn regenerate_pinyin_for_clip(&mut self, clip_id: &ClipId) -> bool {
        let Some((main_text, split_by_clause, flat_print)) = self
            .active_project()
            .clip(clip_id)
            .filter(|c| c.kind == project_model::ClipKind::Text)
            .map(|c| {
                (
                    c.text.text.clone(),
                    c.text.layout == project_model::TextLayoutMode::SplitColumns,
                    c.text.shadow_opacity <= 1e-4,
                )
            })
        else {
            return false;
        };
        let py = project_model::hanzi_to_pinyin(
            &main_text,
            &project_model::PinyinOptions {
                case: project_model::PinyinCase::Upper,
                split_by_clause,
                overrides: std::collections::HashMap::new(),
            },
        );
        let cid = clip_id.clone();
        self.commit_edit("Regenerate Pinyin", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                let sub = c.text.sub_line.get_or_insert_with(|| {
                    if flat_print {
                        project_model::SubtitleStylePreset::RetroPoster1964
                            .to_style()
                            .sub_line
                            .unwrap_or_default()
                    } else {
                        project_model::TextSubLine::default()
                    }
                });
                sub.text = py;
                sub.manual_override = false;
            }
        });
        true
    }

    /// Generates offline pinyin for all unlocked `ClipKind::Text` clips matching `track_filter`,
    /// skipping any clip whose `sub_line.manual_override` is `true`. Returns updated count.
    pub fn generate_pinyin_for_subtitles(&mut self, track_filter: Option<&TrackId>) -> usize {
        let filter = track_filter.cloned();
        let updates: Vec<(ClipId, String, bool)> = self
            .active_project()
            .clips
            .iter()
            .filter(|c| {
                c.kind == project_model::ClipKind::Text
                    && filter.as_ref().is_none_or(|tid| &c.track_id == tid)
                    && !self.active_project().is_track_locked(&c.track_id)
                    && !c
                        .text
                        .sub_line
                        .as_ref()
                        .is_some_and(|s| s.manual_override)
            })
            .filter_map(|c| {
                let split_by_clause = c.text.layout == project_model::TextLayoutMode::SplitColumns;
                let py = project_model::hanzi_to_pinyin(
                    &c.text.text,
                    &project_model::PinyinOptions {
                        case: project_model::PinyinCase::Upper,
                        split_by_clause,
                        overrides: std::collections::HashMap::new(),
                    },
                );
                if py.is_empty() {
                    None
                } else {
                    Some((c.id.clone(), py, c.text.shadow_opacity <= 1e-4))
                }
            })
            .collect();

        if updates.is_empty() {
            return 0;
        }
        let count = updates.len();
        self.commit_edit("Generate Pinyin", |p| {
            for (cid, py, flat_print) in updates {
                if let Some(c) = p.clip_mut(&cid) {
                    let sub = c.text.sub_line.get_or_insert_with(|| {
                        if flat_print {
                            project_model::SubtitleStylePreset::RetroPoster1964
                                .to_style()
                                .sub_line
                                .unwrap_or_default()
                        } else {
                            project_model::TextSubLine::default()
                        }
                    });
                    sub.text = py;
                    sub.manual_override = false;
                }
            }
        });
        count
    }

    /// Applies a built-in [`project_model::SubtitleStylePreset`] to `clip_ids` in one Undo step,
    /// preserving each clip's main text, secondary text, and manual override lock.
    pub fn apply_subtitle_preset(
        &mut self,
        clip_ids: &[ClipId],
        preset: project_model::SubtitleStylePreset,
    ) -> usize {
        let targets: Vec<ClipId> = clip_ids
            .iter()
            .filter(|id| {
                self.active_project()
                    .clip(id)
                    .is_some_and(|c| {
                        c.kind == project_model::ClipKind::Text
                            && !self.active_project().is_track_locked(&c.track_id)
                    })
            })
            .cloned()
            .collect();
        if targets.is_empty() {
            return 0;
        }
        let count = targets.len();
        self.commit_edit("Apply Subtitle Preset", |p| {
            for cid in &targets {
                if let Some(c) = p.clip_mut(cid) {
                    c.text.apply_preset(preset);
                }
            }
        });
        count
    }

    /// Nudges a subtitle clip's start and/or end timestamp (clamped to `start >= 0`, `dur >= 0.1s`),
    /// syncing any unlocked linked partner clips via `linked_clip_ids`.
    pub fn nudge_subtitle_timing(
        &mut self,
        clip_id: &ClipId,
        delta_start_us: Micros,
        delta_end_us: Micros,
    ) -> bool {
        const MIN_SUB_DUR_US: Micros = 100_000;
        let Some((old_start, old_dur, locked)) = self
            .active_project()
            .clip(clip_id)
            .map(|c| {
                (
                    c.start_us,
                    c.duration_us,
                    self.active_project().is_track_locked(&c.track_id),
                )
            })
        else {
            return false;
        };
        if locked {
            return false;
        }
        let old_end = old_start + old_dur;
        let new_start = (old_start + delta_start_us).max(0);
        let new_end = (old_end + delta_end_us).max(new_start + MIN_SUB_DUR_US);
        let new_dur = new_end - new_start;
        if new_start == old_start && new_dur == old_dur {
            return false;
        }
        let applied_ds = new_start - old_start;
        let applied_de = new_end - old_end;
        let cid = clip_id.clone();
        self.commit_edit("Adjust Subtitle Timing", |p| {
            let targets = p.unlocked_clip_ids(&p.linked_clip_ids(&HashSet::from([cid])));
            for tid in targets {
                if let Some(c) = p.clip_mut(&tid) {
                    let s = (c.start_us + applied_ds).max(0);
                    let e = (c.start_us + c.duration_us + applied_de).max(s + MIN_SUB_DUR_US);
                    c.start_us = s;
                    c.duration_us = e - s;
                }
            }
        });
        true
    }

    /// Snaps a subtitle clip's start time to the current playhead, syncing unlocked linked clips.
    pub fn set_subtitle_start_to_playhead(&mut self, clip_id: &ClipId) -> bool {
        const MIN_SUB_DUR_US: Micros = 100_000;
        let playhead = self.playhead_us.max(0);
        let Some((old_start, old_dur, locked)) = self
            .active_project()
            .clip(clip_id)
            .map(|c| {
                (
                    c.start_us,
                    c.duration_us,
                    self.active_project().is_track_locked(&c.track_id),
                )
            })
        else {
            return false;
        };
        if locked {
            return false;
        }
        let old_end = old_start + old_dur;
        let (new_start, new_dur) = if playhead + MIN_SUB_DUR_US <= old_end {
            (playhead, old_end - playhead)
        } else {
            (playhead, old_dur.max(MIN_SUB_DUR_US))
        };
        if new_start == old_start && new_dur == old_dur {
            return false;
        }
        let applied_ds = new_start - old_start;
        let applied_de = (new_start + new_dur) - old_end;
        let cid = clip_id.clone();
        self.commit_edit("Snap Subtitle Start to Playhead", |p| {
            let targets = p.unlocked_clip_ids(&p.linked_clip_ids(&HashSet::from([cid])));
            for tid in targets {
                if let Some(c) = p.clip_mut(&tid) {
                    let s = (c.start_us + applied_ds).max(0);
                    let e = (c.start_us + c.duration_us + applied_de).max(s + MIN_SUB_DUR_US);
                    c.start_us = s;
                    c.duration_us = e - s;
                }
            }
        });
        true
    }

    /// Snaps a subtitle clip's end time to the current playhead (when playhead is after start + 0.1s),
    /// syncing unlocked linked partner clips.
    pub fn set_subtitle_end_to_playhead(&mut self, clip_id: &ClipId) -> bool {
        const MIN_SUB_DUR_US: Micros = 100_000;
        let playhead = self.playhead_us.max(0);
        let Some((old_start, old_dur, locked)) = self
            .active_project()
            .clip(clip_id)
            .map(|c| {
                (
                    c.start_us,
                    c.duration_us,
                    self.active_project().is_track_locked(&c.track_id),
                )
            })
        else {
            return false;
        };
        if locked || playhead < old_start + MIN_SUB_DUR_US {
            return false;
        }
        let new_dur = playhead - old_start;
        if new_dur == old_dur {
            return false;
        }
        let applied_de = new_dur - old_dur;
        let cid = clip_id.clone();
        self.commit_edit("Snap Subtitle End to Playhead", |p| {
            let targets = p.unlocked_clip_ids(&p.linked_clip_ids(&HashSet::from([cid])));
            for tid in targets {
                if let Some(c) = p.clip_mut(&tid) {
                    c.duration_us = (c.duration_us + applied_de).max(MIN_SUB_DUR_US);
                }
            }
        });
        true
    }

    /// Shifts `ClipKind::Text` clips (optionally limited to `track_filter`) by `delta_ms` in one
    /// atomic Undo step.
    pub fn shift_subtitles_on_track_ms(
        &mut self,
        track_filter: Option<&TrackId>,
        delta_ms: i64,
    ) -> usize {
        if delta_ms == 0 {
            return 0;
        }
        let delta_us = delta_ms.saturating_mul(1_000);
        let filter = track_filter.cloned();
        let count = self
            .active_project()
            .clips
            .iter()
            .filter(|c| {
                c.kind == project_model::ClipKind::Text
                    && filter.as_ref().is_none_or(|tid| &c.track_id == tid)
            })
            .count();
        if count == 0 {
            return 0;
        }
        self.commit_edit("Shift Subtitles", |p| {
            for c in &mut p.clips {
                if c.kind == project_model::ClipKind::Text
                    && filter.as_ref().is_none_or(|tid| &c.track_id == tid)
                {
                    c.start_us = (c.start_us + delta_us).max(0);
                }
            }
        });
        count
    }

    /// Shifts every `ClipKind::Text` clip on the timeline by `delta_ms` in one atomic Undo step.
    pub fn shift_all_subtitles_ms(&mut self, delta_ms: i64) -> usize {
        self.shift_subtitles_on_track_ms(None, delta_ms)
    }

    /// Copies typography, color, position, animation, and fade timing from `source_clip_id` to
    /// all other `ClipKind::Text` clips ON THE SAME TRACK in one atomic Undo step.
    pub fn sync_text_style_to_track(&mut self, source_clip_id: &ClipId) -> usize {
        let Some((track_id, template_style, fade_in, fade_out)) = self
            .active_project()
            .clip(source_clip_id)
            .filter(|c| c.kind == project_model::ClipKind::Text)
            .map(|c| (c.track_id.clone(), c.text.clone(), c.fade_in_us, c.fade_out_us))
        else {
            return 0;
        };
        let other_count = self
            .active_project()
            .clips
            .iter()
            .filter(|c| {
                c.kind == project_model::ClipKind::Text
                    && c.track_id == track_id
                    && c.id != *source_clip_id
            })
            .count();
        if other_count == 0 {
            return 0;
        }
        let src_id = source_clip_id.clone();
        self.commit_edit("Sync Text Style to Track", |p| {
            for c in &mut p.clips {
                if c.kind == project_model::ClipKind::Text
                    && c.track_id == track_id
                    && c.id != src_id
                {
                    c.text.apply_style_from(&template_style);
                    c.fade_in_us = fade_in;
                    c.fade_out_us = fade_out;
                    c.clamp_fades();
                }
            }
        });
        other_count
    }

    /// Copies typography, dual-line style, background band, layout, and fade timing from
    /// `source_clip_id` to all other currently selected `ClipKind::Text` clips (preserving each
    /// target clip's main/sub text & manual override lock) in one atomic Undo step.
    pub fn sync_text_style_to_selection(&mut self, source_clip_id: &ClipId) -> usize {
        let Some((template_style, fade_in, fade_out)) = self
            .active_project()
            .clip(source_clip_id)
            .filter(|c| c.kind == project_model::ClipKind::Text)
            .map(|c| (c.text.clone(), c.fade_in_us, c.fade_out_us))
        else {
            return 0;
        };
        let targets: Vec<ClipId> = self
            .selected_clips
            .iter()
            .filter(|id| {
                *id != source_clip_id
                    && self.active_project().clip(id).is_some_and(|c| {
                        c.kind == project_model::ClipKind::Text
                            && !self.active_project().is_track_locked(&c.track_id)
                    })
            })
            .cloned()
            .collect();
        if targets.is_empty() {
            return 0;
        }
        let count = targets.len();
        self.commit_edit("Sync Text Style to Selection", |p| {
            for tid in &targets {
                if let Some(c) = p.clip_mut(tid) {
                    c.text.apply_style_from(&template_style);
                    c.fade_in_us = fade_in;
                    c.fade_out_us = fade_out;
                    c.clamp_fades();
                }
            }
        });
        count
    }

    /// Copies typography, color, position, and fade timing from `source_clip_id` to all other
    /// `ClipKind::Text` clips in one atomic Undo step.
    pub fn sync_subtitle_style_to_all(&mut self, source_clip_id: &ClipId) -> usize {
        let Some((template_style, fade_in, fade_out)) = self
            .active_project()
            .clip(source_clip_id)
            .filter(|c| c.kind == project_model::ClipKind::Text)
            .map(|c| (c.text.clone(), c.fade_in_us, c.fade_out_us))
        else {
            return 0;
        };
        let other_count = self
            .active_project()
            .clips
            .iter()
            .filter(|c| c.kind == project_model::ClipKind::Text && c.id != *source_clip_id)
            .count();
        if other_count == 0 {
            return 0;
        }
        let src_id = source_clip_id.clone();
        self.commit_edit("Sync Subtitle Style to All", |p| {
            for c in &mut p.clips {
                if c.kind == project_model::ClipKind::Text && c.id != src_id {
                    c.text.apply_style_from(&template_style);
                    c.fade_in_us = fade_in;
                    c.fade_out_us = fade_out;
                    c.clamp_fades();
                }
            }
        });
        other_count
    }

    /// Saves the currently selected visual/text clip (or active caption track style if no visual/text
    /// clip is selected) as a reusable cross-project [`project_model::UserPreset`].
    pub fn save_selected_as_user_preset(&mut self, name: &str) -> Result<String, String> {
        let trimmed = name.trim();
        let zh = self.lang == crate::i18n::Lang::ZhCn;
        if trimmed.is_empty() {
            return Err(if zh {
                "请先输入预设名称".to_string()
            } else {
                "Please enter a preset name".to_string()
            });
        }
        let preset = {
            let p = self.active_project();
            let picked = self
                .selected_clips
                .iter()
                .find_map(|id| {
                    p.clip(id)
                        .filter(|c| c.kind != project_model::ClipKind::Audio)
                })
                .and_then(|c| project_model::UserPreset::from_clip(trimmed, c));
            picked.or_else(|| {
                p.captions.as_ref().and_then(|t| {
                    project_model::UserPreset::from_caption_style(trimmed, t.style.clone())
                })
            })
        };
        let Some(preset) = preset else {
            return Err(if zh {
                "请先在时间线选中一个画面或字幕片段（或开启 AI 动态字幕）".to_string()
            } else {
                "Select a visual or subtitle clip first (or enable AI captions)".to_string()
            });
        };
        let saved_name = preset.name.clone();
        self.user_presets.insert(0, preset);
        if let Err(err) = project_model::save_user_presets(&self.user_presets) {
            self.set_status(if zh {
                format!("预设已添加到当前列表，但写入磁盘失败：{err}")
            } else {
                format!("Preset added in memory, but failed to write disk: {err}")
            });
        } else {
            self.set_status(if zh {
                format!("已保存预设「{saved_name}」，下次打开任何工程都可复用")
            } else {
                format!("Saved preset \"{saved_name}\" for reuse across projects")
            });
        }
        Ok(saved_name)
    }

    /// Applies the saved [`project_model::UserPreset`] identified by `preset_id` to matching
    /// selected clips (or the sequence caption track) in one atomic Undo step.
    pub fn apply_user_preset(&mut self, preset_id: &str) -> usize {
        let Some(preset) = self.user_presets.iter().find(|p| p.id == preset_id).cloned() else {
            return 0;
        };
        let ids: Vec<ClipId> = self.selected_clips.iter().cloned().collect();
        let label = format!("Apply Preset: {}", preset.name);
        let mut applied = 0usize;
        self.commit_edit(&label, |p| {
            applied = preset.apply_to_project(p, &ids);
        });
        let zh = self.lang == crate::i18n::Lang::ZhCn;
        if applied > 0 {
            self.set_status(if zh {
                format!("已将预设「{}」套用到 {applied} 个目标", preset.name)
            } else {
                format!("Applied preset \"{}\" to {applied} target(s)", preset.name)
            });
        } else {
            self.set_status(if zh {
                format!("请先选中对应类型的片段再套用「{}」", preset.name)
            } else {
                format!("Select a matching clip first to apply \"{}\"", preset.name)
            });
        }
        applied
    }

    /// Removes a saved user preset and persists the updated library to disk.
    pub fn delete_user_preset(&mut self, preset_id: &str) -> bool {
        let before = self.user_presets.len();
        self.user_presets.retain(|p| p.id != preset_id);
        if self.user_presets.len() < before {
            let _ = project_model::save_user_presets(&self.user_presets);
            true
        } else {
            false
        }
    }

    /// Adds a new subtitle clip at the current playhead on the active/filtered Text track
    /// (creating `T1` automatically if no Text track exists), inheriting style from that track.
    pub fn add_subtitle_at_playhead(&mut self) -> Option<ClipId> {
        let start = self.playhead_us.max(0);
        let filtered_tid = self.subtitle_track_filter.clone().filter(|tid| {
            self.active_project()
                .track(tid)
                .is_some_and(|t| !t.locked && project_model::ClipKind::Text.is_compatible_with(t.kind))
        });
        let template = self
            .selected_clips
            .iter()
            .find_map(|id| {
                self.active_project()
                    .clip(id)
                    .filter(|c| {
                        c.kind == project_model::ClipKind::Text
                            && filtered_tid.as_ref().is_none_or(|tid| &c.track_id == tid)
                    })
            })
            .or_else(|| {
                self.active_project().clips.iter().find(|c| {
                    c.kind == project_model::ClipKind::Text
                        && filtered_tid.as_ref().is_none_or(|tid| &c.track_id == tid)
                })
            })
            .map(|c| (c.track_id.clone(), c.text.clone(), c.fade_in_us, c.fade_out_us));

        let preferred_track = filtered_tid
            .or_else(|| template.as_ref().map(|t| t.0.clone()))
            .or_else(|| {
                self.active_project()
                    .tracks(TrackKind::Text)
                    .iter()
                    .rev()
                    .find(|t| !t.locked)
                    .map(|t| t.id.clone())
            });

        let default_label = match self.lang {
            Lang::ZhCn => "新字幕",
            Lang::En => "New subtitle",
        };
        let mut clip_id = None;
        self.commit_edit("Add Subtitle", |p| {
            let target_track = preferred_track.unwrap_or_else(|| p.add_track(TrackKind::Text));
            let mut clip = project_model::Clip::new(
                target_track,
                project_model::ClipKind::Text,
                None,
                start,
                2_500_000,
            );
            if let Some((_, mut style, fi, fo)) = template {
                if let Some(ref mut sub) = style.sub_line {
                    sub.text.clear();
                    sub.manual_override = false;
                }
                clip.text = style;
                clip.fade_in_us = fi;
                clip.fade_out_us = fo;
            } else {
                clip.text.size = 44.0;
                clip.text.x = 0.5;
                clip.text.y = 0.85;
            }
            clip.text.text = default_label.to_string();
            clip_id = Some(clip.id.clone());
            p.clips.push(clip);
        });
        if let Some(ref cid) = clip_id {
            self.select_clip(cid, false, true);
        }
        clip_id
    }

    /// Deletes a single subtitle clip by ID as an atomic Undo step.
    pub fn delete_subtitle_clip(&mut self, clip_id: &ClipId) -> bool {
        if self.active_project().clip(clip_id).is_none() {
            return false;
        }
        let cid = clip_id.clone();
        self.commit_edit("Delete Subtitle", |p| {
            p.clips.retain(|c| c.id != cid);
        });
        if self.subtitle_editing_clip.as_ref() == Some(clip_id) {
            self.subtitle_editing_clip = None;
            self.subtitle_editing_buf.clear();
        }
        true
    }

    /// Parses standard `.srt` cues and inserts them as editable `ClipKind::Text` clips onto a
    /// dedicated `TrackKind::Text` subtitle track in one atomic Undo step.
    pub fn import_srt_as_text_clips(&mut self, srt_content: &str) -> usize {
        let cues = parse_srt_cues_lossless(srt_content);
        if cues.is_empty() {
            return 0;
        }
        let template = self
            .active_project()
            .clips
            .iter()
            .find(|c| c.kind == project_model::ClipKind::Text)
            .map(|c| (c.text.clone(), c.fade_in_us, c.fade_out_us));

        // Reuse an empty unlocked Text track if one exists; otherwise create a dedicated new Text track
        // so imported subtitles never collide with existing title/prologue tracks.
        let existing_empty_text_track = self
            .active_project()
            .tracks(TrackKind::Text)
            .iter()
            .find(|t| {
                !t.locked
                    && !self
                        .active_project()
                        .clips
                        .iter()
                        .any(|c| c.track_id == t.id)
            })
            .map(|t| t.id.clone());

        let split_dual = self.subtitle_srt_split_dual_line;
        let imported = cues.len();
        let mut created_track_id: Option<TrackId> = None;
        self.commit_edit("Import SRT Subtitles", |p| {
            let track_id = existing_empty_text_track
                .unwrap_or_else(|| p.add_track(TrackKind::Text));
            created_track_id = Some(track_id.clone());
            for (start_us, end_us, text) in cues {
                let dur = (end_us - start_us).max(100_000);
                let mut clip = project_model::Clip::new(
                    track_id.clone(),
                    project_model::ClipKind::Text,
                    None,
                    start_us.max(0),
                    dur,
                );
                if let Some((ref style, fi, fo)) = template {
                    clip.text = style.clone();
                    if let Some(ref mut sub) = clip.text.sub_line {
                        sub.text.clear();
                        sub.manual_override = false;
                    }
                    clip.fade_in_us = fi;
                    clip.fade_out_us = fo;
                } else {
                    clip.text.size = 44.0;
                    clip.text.x = 0.5;
                    clip.text.y = 0.85;
                }
                let non_empty_lines: Vec<&str> = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect();
                if split_dual && non_empty_lines.len() == 2 {
                    clip.text.text = non_empty_lines[0].to_string();
                    let sub = clip
                        .text
                        .sub_line
                        .get_or_insert_with(project_model::TextSubLine::default);
                    sub.text = non_empty_lines[1].to_string();
                    sub.manual_override = true;
                } else {
                    clip.text.text = text;
                }
                p.clips.push(clip);
            }
        });
        if created_track_id.is_some() {
            self.subtitle_track_filter = created_track_id;
        }
        imported
    }

    /// Serializes all timeline `ClipKind::Text` clips chronologically to standard `.srt` format
    /// (including `sub_line.text` as a second cue line when `subtitle_srt_export_dual_line` is enabled).
    pub fn export_text_clips_as_srt(&self) -> String {
        let items = self.subtitle_clips_sorted();
        let include_sub = self.subtitle_srt_export_dual_line;
        let mut out = String::new();
        for (idx, (clip_id, start_us, dur_us, text, _)) in items.iter().enumerate() {
            let end_us = *start_us + (*dur_us).max(100_000);
            let sub_text = if include_sub {
                self.active_project()
                    .clip(clip_id)
                    .and_then(|c| c.text.sub_line.as_ref())
                    .map(|s| s.text.trim())
                    .filter(|s| !s.is_empty())
            } else {
                None
            };
            let body = if let Some(sub) = sub_text {
                format!("{}\n{}", text.trim(), sub)
            } else {
                text.trim().to_string()
            };
            out.push_str(&format!(
                "{}\n{} --> {}\n{}\n\n",
                idx + 1,
                format_srt_timestamp(*start_us),
                format_srt_timestamp(end_us),
                body
            ));
        }
        out
    }

    pub fn add_solid_at_playhead(&mut self) -> Option<ClipId> {
        let t_us = self.playhead_us.max(0);
        let created = self.commit_project_edit("Add Solid", |p| {
            p.insert_solid_clip(Rgba::DEFAULT_SOLID, None, t_us, DEFAULT_OVERLAY_DURATION_US)
        });
        if let Some(ref cid) = created {
            self.selected_clips.clear();
            self.selected_clips.insert(cid.clone());
            self.show_inspector = true;
        }
        created
    }

    pub fn commit_project_edit<R>(
        &mut self,
        label: impl Into<String>,
        f: impl FnOnce(&mut Project) -> R,
    ) -> R {
        self.flush_pending_edits();
        let mut next = (**self.history.current()).clone();
        let result = f(&mut next);
        if &next != self.history.current().as_ref() {
            self.history.commit(next, label);
            self.prune_selection();
            self.bump_live_revision();
        }
        result
    }

    pub fn commit_edit(&mut self, label: impl Into<String>, f: impl FnOnce(&mut Project)) {
        self.commit_project_edit(label, f);
    }

    /// Returns the parent directory of the currently open `.ccut.json` project, if saved on disk.
    /// Bare relative filenames (e.g. `"demo.ccut.json"`) resolve to `"."`.
    pub fn project_dir(&self) -> Option<&Path> {
        self.project_path.as_deref().map(|p| match p.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        })
    }

    /// Atomically updates an existing parametric SVG template clip inside a single Undo step:
    /// writes the content-hashed `.svg` into `<project_dir>/cards/` (or a temp cache dir for
    /// unsaved projects), updates the clip's `asset_id` + `svg_template`, refreshes still-image
    /// thumbnail cache, bumps `live_revision`, and updates `status_message`.
    pub fn apply_clip_template_update(
        &mut self,
        clip_id: &ClipId,
        preset: Option<String>,
        params_patch: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(PathBuf, Vec<String>), String> {
        if self.is_dragging_edit() {
            self.finish_drag_edit("Edit");
        }
        let project_dir = self.project_dir().map(Path::to_path_buf);
        let cards_dir = project_dir
            .as_deref()
            .map(|d| d.join("cards"))
            .unwrap_or_else(|| std::env::temp_dir().join("colliecut_svg_templates"));

        let mut next = (**self.history.current()).clone();
        let (svg_path, warnings) = apply_template_update_to_project(
            &mut next,
            clip_id,
            preset,
            Some(params_patch),
            &cards_dir,
            project_dir.as_deref(),
        )
        .map_err(|err| {
            self.status_message = Some(format!(
                "{}: {err}",
                tr(self.lang, TextKey::TemplateStatusUpdateFailed)
            ));
            err
        })?;

        if &next != self.history.current().as_ref() {
            self.history.commit(next, "Update SVG Template");
            if let Some(asset) = self
                .history
                .current()
                .clip(clip_id)
                .and_then(|c| c.asset_id.as_ref())
                .and_then(|aid| self.history.current().asset(aid))
                .cloned()
            {
                self.asset_cache.still_thumbs.remove(&asset.id);
                self.asset_cache.load_asset_extras(&asset);
            }
            self.prune_selection();
            self.bump_live_revision();
        }

        self.template_editor_draft = None;
        let base_msg = tr(self.lang, TextKey::TemplateStatusUpdated);
        self.status_message = Some(if let Some(first_warn) = warnings.first() {
            format!("{base_msg} ({first_warn})")
        } else {
            base_msg.to_string()
        });
        Ok((svg_path, warnings))
    }

    fn prune_template_editor_draft(&mut self) {
        if let Some(ref draft) = self.template_editor_draft {
            let project = self.active_project();
            let still_active = self.selected_clips.len() == 1
                && self.selected_clips.contains(&draft.clip_id)
                && project
                    .clip(&draft.clip_id)
                    .is_some_and(|c| c.svg_template.is_some());
            if !still_active {
                self.template_editor_draft = None;
            }
        }
    }

    fn prune_selection(&mut self) {
        let current = self.history.current();
        self.selected_clips.retain(|cid| current.clip(cid).is_some());
        if self.selected_clips.is_empty() {
            self.show_inspector = false;
        }
        if let Some(ref aid) = self.selected_asset
            && current.asset(aid).is_none()
        {
            self.selected_asset = None;
        }
        if let Some(ref mid) = self.review_editing_pin_id
            && !current.markers.iter().any(|m| &m.id == mid)
        {
            self.review_editing_pin_id = None;
            self.review_editing_buf.clear();
            self.review_editing_focus = false;
        }
        if let Some(ref mid) = self.editing_marker_id
            && !current.markers.iter().any(|m| &m.id == mid)
        {
            self.editing_marker_id = None;
            self.editing_marker_name.clear();
        }
        if let Some(ref tid) = self.renaming_track_id
            && current.track(tid).is_none()
        {
            self.renaming_track_id = None;
            self.renaming_track_buf.clear();
            self.renaming_track_focus = false;
        }
        self.prune_template_editor_draft();
    }

    pub fn undo(&mut self) -> bool {
        if self.is_text_drag_edit() || self.subtitle_editing_clip.is_some() {
            self.flush_pending_edits();
        } else {
            self.cancel_drag_edit();
        }
        let prev_asset_paths = self.snapshot_asset_paths();
        if self.history.undo().is_some() {
            self.reconcile_asset_paths_after_transition(&prev_asset_paths);
            self.prune_selection();
            self.bump_live_revision();
            self.status_message = Some(tr(self.lang, TextKey::StatusUndone).to_string());
            true
        } else {
            self.status_message = Some(tr(self.lang, TextKey::StatusNothingToUndo).to_string());
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        self.cancel_drag_edit();
        let prev_asset_paths = self.snapshot_asset_paths();
        if self.history.redo().is_some() {
            self.reconcile_asset_paths_after_transition(&prev_asset_paths);
            self.prune_selection();
            self.bump_live_revision();
            self.status_message = Some(tr(self.lang, TextKey::StatusRedone).to_string());
            true
        } else {
            self.status_message = Some(tr(self.lang, TextKey::StatusNothingToRedo).to_string());
            false
        }
    }

    pub fn select_clip(&mut self, id: &ClipId, additive: bool, include_linked: bool) {
        // Commit any pending text edit belonging to a different clip before switching selection
        // so Inspector/Subtitle Panel unmount or focus handoff never orphans typed text.
        let editing_other_text = self.subtitle_editing_clip.as_ref().is_some_and(|c| c != id)
            || (self.is_text_drag_edit()
                && !self.drag_owner.as_deref().is_some_and(|o| {
                    o.strip_prefix("inspector_text_content:") == Some(id.as_str())
                        || o.strip_prefix("subtitle_panel_text:") == Some(id.as_str())
                }));
        if editing_other_text {
            self.flush_pending_edits();
        }
        if self.active_project().clip(id).is_none() {
            return;
        }
        let target_set = {
            let project = self.active_project();
            let base = HashSet::from([id.clone()]);
            if include_linked {
                project.linked_clip_ids(&base)
            } else {
                base
            }
        };

        if !additive {
            self.selected_clips = target_set;
        } else if self.selected_clips.contains(id) {
            for cid in &target_set {
                self.selected_clips.remove(cid);
            }
        } else {
            self.selected_clips.extend(target_set);
        }
        self.show_inspector = !self.selected_clips.is_empty();
        self.prune_template_editor_draft();
    }

    pub fn clear_selection(&mut self) {
        if self.is_text_drag_edit() || self.subtitle_editing_clip.is_some() {
            self.flush_pending_edits();
        }
        self.selected_clips.clear();
        self.show_inspector = false;
        self.template_editor_draft = None;
    }

    pub fn split_at_playhead(&mut self) -> Vec<ClipId> {
        let t_us = self.playhead_us;
        let targets: HashSet<ClipId> = {
            let project = self.active_project();
            if self.selected_clips.is_empty() {
                // No clip selected -> standard NLE "Split All" across unlocked tracks spanning playhead.
                project
                    .clips
                    .iter()
                    .filter(|c| c.start_us < t_us && c.end_us() > t_us)
                    .map(|c| c.id.clone())
                    .collect()
            } else {
                let expanded = project.linked_clip_ids(&self.selected_clips);
                let selected_spanning: HashSet<ClipId> = project
                    .clips
                    .iter()
                    .filter(|c| expanded.contains(&c.id) && c.start_us < t_us && c.end_us() > t_us)
                    .map(|c| c.id.clone())
                    .collect();

                if !selected_spanning.is_empty() {
                    selected_spanning
                } else {
                    // Selection is non-empty (e.g. right half after a prior split) but playhead
                    // moved onto another clip on the SAME track(s): only split clips spanning t_us
                    // on the selected track(s), NEVER silently slicing unrelated tracks!
                    let selected_tracks: HashSet<&TrackId> = self
                        .selected_clips
                        .iter()
                        .filter_map(|cid| project.clip(cid).map(|c| &c.track_id))
                        .collect();
                    let same_track_seeds: HashSet<ClipId> = project
                        .clips
                        .iter()
                        .filter(|c| {
                            selected_tracks.contains(&c.track_id)
                                && c.start_us < t_us
                                && c.end_us() > t_us
                        })
                        .map(|c| c.id.clone())
                        .collect();
                    project.linked_clip_ids(&same_track_seeds)
                }
            }
        };

        if targets.is_empty() {
            if !self.selected_clips.is_empty() {
                self.status_message = Some(match self.lang {
                    Lang::ZhCn => "播放头未落在当前所选轨道的片段上".to_string(),
                    Lang::En => "Playhead is not over a clip on the selected track".to_string(),
                });
            }
            return Vec::new();
        }

        let created = self.commit_project_edit("Split", |p| p.split_clips_at(&targets, t_us));
        if !created.is_empty() {
            let count = created.len();
            self.selected_clips = created.iter().cloned().collect();
            self.show_inspector = true;
            self.status_message = Some(match self.lang {
                Lang::ZhCn => format!("{} ({count} 处)", tr(self.lang, TextKey::StatusSplitDone)),
                Lang::En => format!("{} ({count})", tr(self.lang, TextKey::StatusSplitDone)),
            });
        }
        created
    }

    /// Performs a Premiere/Resolve-style `Q` (`trim_head = true`) or `W` (`trim_head = false`)
    /// ripple trim to the current playhead as 1 atomic Undo step.
    ///
    /// Updates `self.playhead_us` and sets a concise bilingual status toast on success, and returns
    /// `false` without pushing a no-op Undo entry when no clip can be validly ripple-trimmed.
    pub fn ripple_trim_at_playhead(&mut self, trim_head: bool) -> bool {
        let playhead_us = self.playhead_us;
        let selected = self.selected_clips.clone();
        let label = if trim_head {
            "Ripple Trim Start"
        } else {
            "Ripple Trim End"
        };
        let new_pos = self.commit_project_edit(label, |p| {
            p.ripple_trim_to_playhead(playhead_us, &selected, trim_head)
        });
        if let Some(pos_us) = new_pos {
            self.playhead_us = pos_us;
            self.status_message = Some(
                tr(
                    self.lang,
                    if trim_head {
                        TextKey::StatusRippleTrimStart
                    } else {
                        TextKey::StatusRippleTrimEnd
                    },
                )
                .to_string(),
            );
            true
        } else {
            false
        }
    }

    pub fn delete_selected(&mut self, ripple: bool) -> usize {
        if self.selected_clips.is_empty() {
            return 0;
        }
        let ids = self.selected_clips.clone();
        let label = if ripple { "Ripple Delete" } else { "Delete" };
        let deleted = self.commit_project_edit(label, |p| {
            if ripple {
                p.ripple_delete_clips(&ids)
            } else {
                p.delete_clips(&ids)
            }
        });
        if deleted > 0 {
            self.prune_selection();
            self.status_message = Some(format!(
                "{} ({deleted})",
                tr(self.lang, TextKey::StatusDeletedClips)
            ));
        }
        deleted
    }

    pub fn close_gaps_for_selected_or_all(&mut self) -> bool {
        let track_ids: Vec<TrackId> = {
            let project = self.active_project();
            if self.selected_clips.is_empty() {
                project
                    .video_tracks
                    .iter()
                    .chain(project.text_tracks.iter())
                    .chain(project.audio_tracks.iter())
                    .map(|t| t.id.clone())
                    .collect()
            } else {
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                for cid in &self.selected_clips {
                    if let Some(clip) = project.clip(cid)
                        && seen.insert(clip.track_id.clone())
                    {
                        out.push(clip.track_id.clone());
                    }
                }
                out
            }
        };

        let closed = self.commit_project_edit("Close Gaps", |p| {
            let mut changed = false;
            for tid in &track_ids {
                if p.close_gaps(tid) {
                    changed = true;
                }
            }
            changed
        });
        self.status_message = Some(if closed {
            match self.lang {
                Lang::ZhCn => "已消除所选轨道间隙（相邻片段已无缝衔接）".to_string(),
                Lang::En => "Closed gaps (adjacent clips snapped flush)".to_string(),
            }
        } else {
            match self.lang {
                Lang::ZhCn => "当前轨道没有可消除的间隙".to_string(),
                Lang::En => "No gaps to close on selected track(s)".to_string(),
            }
        });
        closed
    }

    pub fn detach_audio_for_selected(&mut self) -> Vec<ClipId> {
        if self.selected_clips.is_empty() {
            return Vec::new();
        }
        let ids: Vec<ClipId> = self.selected_clips.iter().cloned().collect();
        let detached = self.commit_project_edit("Detach Audio", |p| {
            let mut out = Vec::new();
            for cid in &ids {
                if let Some(audio_id) = p.detach_audio(cid) {
                    out.push(audio_id);
                }
            }
            out
        });
        if !detached.is_empty() {
            self.status_message = Some(tr(self.lang, TextKey::StatusAudioDetached).to_string());
        }
        detached
    }

    pub fn duplicate_selected(&mut self) -> Vec<ClipId> {
        if self.selected_clips.is_empty() {
            return Vec::new();
        }
        let ids = self.selected_clips.clone();
        let dupes = self.commit_project_edit("Duplicate", |p| p.duplicate_clips(&ids));
        if !dupes.is_empty() {
            self.selected_clips = dupes.iter().cloned().collect();
            self.show_inspector = true;
            self.status_message = Some(tr(self.lang, TextKey::StatusDuplicated).to_string());
        }
        dupes
    }

    /// Selects every clip on unlocked tracks (`Cmd+A`) and opens the Inspector for batch operations.
    pub fn select_all_clips(&mut self) -> usize {
        let ids: HashSet<ClipId> = self
            .active_project()
            .clips
            .iter()
            .filter(|c| !self.active_project().is_track_locked(&c.track_id))
            .map(|c| c.id.clone())
            .collect();
        let count = ids.len();
        self.selected_clips = ids;
        if count > 0 {
            self.show_inspector = true;
        }
        count
    }

    /// Selects every clip on unlocked tracks from the current playhead forward (`A` shortcut).
    pub fn select_clips_from_playhead_forward(&mut self) -> usize {
        let ph = self.playhead_us;
        let ids: HashSet<ClipId> = self
            .active_project()
            .clips
            .iter()
            .filter(|c| !self.active_project().is_track_locked(&c.track_id) && c.end_us() > ph)
            .map(|c| c.id.clone())
            .collect();
        let count = ids.len();
        self.selected_clips = ids;
        if count > 0 {
            self.show_inspector = true;
        }
        count
    }

    /// Copies the currently selected clips (normalized to their group's earliest start) AND captures
    /// the primary clip's visual/FX/text style attributes for Paste Attributes (`Cmd+Shift+V`).
    pub fn copy_selected_clips(&mut self) -> usize {
        if self.selected_clips.is_empty() {
            return 0;
        }
        let project = self.active_project();
        let expanded = project.linked_clip_ids(&self.selected_clips);
        let mut clips: Vec<project_model::Clip> = project
            .clips
            .iter()
            .filter(|c| expanded.contains(&c.id))
            .cloned()
            .collect();
        if clips.is_empty() {
            return 0;
        }
        clips.sort_by_key(|c| c.start_us);
        let origin = clips.iter().map(|c| c.start_us).min().unwrap_or(0);
        if let Some(src) = clips
            .iter()
            .find(|c| c.kind != project_model::ClipKind::Audio)
            .or_else(|| clips.first())
        {
            self.clipboard_attrs = Some(CopiedStyleAttributes {
                grade: src.grade.clone(),
                effects: src.effects,
                color_pipeline: src.color_pipeline.clone(),
                transform: src.transform,
                transition_in: src.transition_in,
                fade_in_us: src.fade_in_us,
                fade_out_us: src.fade_out_us,
                text_style: (src.kind == project_model::ClipKind::Text).then(|| src.text.clone()),
            });
        }
        for c in &mut clips {
            c.start_us = c.start_us.saturating_sub(origin);
        }
        let count = clips.len();
        self.clipboard_clips = clips;
        self.status_message = Some(match self.lang {
            Lang::ZhCn => format!("已复制 {count} 个片段及属性"),
            Lang::En => format!("Copied {count} clip(s) & attributes"),
        });
        count
    }

    /// Pastes clipboard clips at the current playhead with fresh IDs and preserved V+A links.
    pub fn paste_clipboard_at_playhead(&mut self) -> Vec<ClipId> {
        if self.clipboard_clips.is_empty() {
            return Vec::new();
        }
        let base_start = self.playhead_us.max(0);
        let template_clips = self.clipboard_clips.clone();
        let created = self.commit_project_edit("Paste Clips", |p| {
            let mut link_map: HashMap<project_model::LinkId, project_model::LinkId> =
                HashMap::new();
            let mut new_ids = Vec::with_capacity(template_clips.len());
            let mut new_set = HashSet::with_capacity(template_clips.len());
            for mut clip in template_clips {
                let track_ok = p.track(&clip.track_id).is_some_and(|t| !t.locked);
                if !track_ok {
                    let want_kind = clip.kind.track_kind();
                    let fallback = p
                        .tracks(want_kind)
                        .iter()
                        .find(|t| !t.locked)
                        .map(|t| t.id.clone())
                        .or_else(|| {
                            if want_kind == TrackKind::Text {
                                Some(p.add_track(TrackKind::Text))
                            } else {
                                None
                            }
                        });
                    let Some(fallback) = fallback else {
                        continue;
                    };
                    clip.track_id = fallback;
                }
                clip.id = ClipId::new();
                clip.start_us = p.snap_frame_us(base_start.saturating_add(clip.start_us));
                if let Some(old_link) = clip.link_id.as_ref() {
                    let new_link = link_map.entry(old_link.clone()).or_default().clone();
                    clip.link_id = Some(new_link);
                }
                new_ids.push(clip.id.clone());
                new_set.insert(clip.id.clone());
                p.clips.push(clip);
            }
            p.resolve_overlaps(&new_set);
            new_ids
        });
        if !created.is_empty() {
            self.selected_clips = created.iter().cloned().collect();
            self.show_inspector = true;
            self.status_message = Some(match self.lang {
                Lang::ZhCn => format!("已在播放头粘贴 {} 个片段", created.len()),
                Lang::En => format!("Pasted {} clip(s) at playhead", created.len()),
            });
        }
        created
    }

    /// Applies previously copied visual/FX/color/text style attributes onto all currently selected clips.
    pub fn paste_attributes_to_selected(&mut self) -> usize {
        let Some(attrs) = self.clipboard_attrs.clone() else {
            return 0;
        };
        if self.selected_clips.is_empty() {
            return 0;
        }
        let ids = self.selected_clips.clone();
        let count = self.commit_project_edit("Paste Attributes", |p| {
            let unlocked = p.unlocked_clip_ids(&ids);
            let mut n = 0usize;
            for cid in unlocked {
                if let Some(c) = p.clip_mut(&cid) {
                    if matches!(
                        c.kind,
                        project_model::ClipKind::Video
                            | project_model::ClipKind::Image
                            | project_model::ClipKind::Solid
                    ) {
                        c.grade = attrs.grade.clone();
                        c.effects = attrs.effects;
                        c.color_pipeline = attrs.color_pipeline.clone();
                        c.transform = attrs.transform;
                        c.transition_in = attrs.transition_in;
                        c.fade_in_us = attrs.fade_in_us;
                        c.fade_out_us = attrs.fade_out_us;
                        c.clamp_fades();
                        n += 1;
                    } else if c.kind == project_model::ClipKind::Text
                        && let Some(ref ts) = attrs.text_style
                    {
                        c.text.apply_style_from(ts);
                        c.fade_in_us = attrs.fade_in_us;
                        c.fade_out_us = attrs.fade_out_us;
                        c.clamp_fades();
                        n += 1;
                    }
                }
            }
            n
        });
        if count > 0 {
            self.status_message = Some(match self.lang {
                Lang::ZhCn => format!("已将特效/样式属性粘贴到 {count} 个片段"),
                Lang::En => format!("Pasted attributes to {count} clip(s)"),
            });
        }
        count
    }

    pub fn set_in_point(&mut self) {
        let t = self.playhead_us.max(0);
        self.commit_edit("Set In Point", |p| {
            p.in_point_us = Some(t);
        });
    }

    pub fn set_out_point(&mut self) {
        let t = self.playhead_us.max(0);
        self.commit_edit("Set Out Point", |p| {
            p.out_point_us = Some(t);
        });
    }

    pub fn clear_in_out(&mut self) {
        self.commit_edit("Clear In/Out", |p| {
            p.in_point_us = None;
            p.out_point_us = None;
        });
    }

    /// Sets the bottom status bar feedback message.
    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status_message = Some(msg.into());
    }

    pub fn add_marker_at_playhead(&mut self) -> MarkerId {
        let t = self.playhead_us.max(0);
        let default_name = tr(self.lang, TextKey::MarkerDefaultName).to_string();
        self.commit_project_edit("Add Marker", |p| {
            p.add_marker(t, default_name, MarkerTint::Yellow)
        })
    }

    /// Returns `true` when `tint` represents a resolved review pin (`MarkerTint::Green`).
    pub const fn is_marker_resolved(tint: MarkerTint) -> bool {
        matches!(tint, MarkerTint::Green)
    }

    /// Toggles a marker tint between resolved (`Green`) and open (`Red`).
    pub const fn toggled_review_tint(tint: MarkerTint) -> MarkerTint {
        if Self::is_marker_resolved(tint) {
            MarkerTint::Red
        } else {
            MarkerTint::Green
        }
    }

    /// Number of unresolved (`tint != Green`) review pins in the active project.
    pub fn open_review_pin_count(&self) -> usize {
        self.active_project()
            .markers
            .iter()
            .filter(|m| !Self::is_marker_resolved(m.tint))
            .count()
    }

    /// Adds a timestamped Review Pin at the current playhead with reviewer `note` and `tint`.
    pub fn add_review_pin_at_playhead_with_tint(
        &mut self,
        note: &str,
        tint: MarkerTint,
    ) -> MarkerId {
        let t = self.playhead_us.max(0);
        let label = {
            let trimmed = note.trim();
            if trimmed.is_empty() {
                tr(self.lang, TextKey::MarkerDefaultName).to_string()
            } else {
                trimmed.to_string()
            }
        };
        self.commit_project_edit("Add Review Pin", |p| p.add_marker(t, label, tint))
    }

    /// Adds a timestamped Review Pin at the current playhead with reviewer `note`.
    pub fn add_review_pin_at_playhead(&mut self, note: &str) -> MarkerId {
        self.add_review_pin_at_playhead_with_tint(note, MarkerTint::Red)
    }

    /// Toggles a review pin between Resolved (`Green`) and Open (`Red`) as 1 atomic Undo step.
    pub fn toggle_review_pin_resolved(&mut self, marker_id: &MarkerId) -> bool {
        let mid = marker_id.clone();
        let exists = self.active_project().markers.iter().any(|m| m.id == mid);
        if !exists {
            return false;
        }
        self.commit_project_edit("Toggle Review Pin Resolved", |p| {
            if let Some(m) = p.markers.iter_mut().find(|m| m.id == mid) {
                m.tint = Self::toggled_review_tint(m.tint);
                true
            } else {
                false
            }
        })
    }

    /// Updates a review pin's note text as 1 atomic Undo step.
    pub fn update_review_pin_note(&mut self, marker_id: &MarkerId, note: &str) -> bool {
        let trimmed = note.trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        let mid = marker_id.clone();
        let unchanged = self
            .active_project()
            .markers
            .iter()
            .find(|m| m.id == mid)
            .is_none_or(|m| m.name.trim() == trimmed);
        if unchanged {
            return false;
        }
        self.commit_project_edit("Edit Review Pin", |p| {
            if let Some(m) = p.markers.iter_mut().find(|m| m.id == mid) {
                m.name = trimmed;
                true
            } else {
                false
            }
        })
    }

    /// Removes a review pin by ID as 1 atomic Undo step.
    pub fn delete_review_pin(&mut self, marker_id: &MarkerId) -> bool {
        let mid = marker_id.clone();
        if self.review_editing_pin_id.as_ref() == Some(&mid) {
            self.review_editing_pin_id = None;
            self.review_editing_buf.clear();
        }
        if self.editing_marker_id.as_ref() == Some(&mid) {
            self.editing_marker_id = None;
            self.editing_marker_name.clear();
        }
        self.commit_project_edit("Delete Review Pin", |p| p.remove_marker(&mid))
    }

    /// Default destination path for exporting structured `.review.json` pins for an AI Agent.
    pub fn default_review_pins_path(&self) -> PathBuf {
        if let Some(ref proj_path) = self.project_path {
            let stem = proj_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("project");
            let clean_stem = stem.strip_suffix(".ccut").unwrap_or(stem);
            if let Some(parent) = proj_path.parent() {
                return parent.join(format!("{clean_stem}.review.json"));
            }
        }
        std::env::temp_dir().join("colliecut_review_pins.review.json")
    }

    /// Formats all timeline markers as an AI-Agent-ready Markdown review checklist with exact
    /// SMPTE timecodes, seconds (`t_s`), active clip filenames & IDs under each pin, and reviewer comments.
    pub fn export_review_pins_markdown(project: &Project) -> String {
        Self::export_review_pins_markdown_inner(project, None)
    }

    /// Formats all timeline markers as Markdown and saves a crisp JPEG frame snapshot for each
    /// pin into `<project_dir>/review_pins/` so AI Agents can visually inspect exact flagged frames.
    pub fn export_review_pins_markdown_with_snapshots(
        project: &Project,
        project_dir: Option<&Path>,
    ) -> String {
        Self::export_review_pins_markdown_inner(project, project_dir)
    }

    fn export_review_pins_markdown_inner(
        project: &Project,
        snapshot_project_dir: Option<&Path>,
    ) -> String {
        let mut markers = project.markers.clone();
        markers.sort_by_key(|m| m.time_us);
        let mut out = format!(
            "# CollieCut Review Pins — {}\n\n- Canvas: {}x{} @ {}/{} fps\n- Total Pins: {}\n\n",
            project.name,
            project.width,
            project.height,
            project.fps.num,
            project.fps.den,
            markers.len()
        );
        if markers.is_empty() {
            out.push_str("_No review pins recorded._\n");
            return out;
        }
        let snap_dir = snapshot_project_dir.map(|d| d.join("review_pins"));
        if let Some(ref sd) = snap_dir {
            let _ = std::fs::create_dir_all(sd);
        }

        let dur_us = project.duration_us().max(0);
        for (idx, m) in markers.iter().enumerate() {
            let tc = Self::format_timecode(m.time_us, project.fps);
            let t_s = (m.time_us as f64) / (MICROS_PER_SEC as f64);
            let active_desc: Vec<String> = project
                .clips
                .iter()
                .filter(|c| {
                    let end_us = c.end_us();
                    m.time_us >= c.start_us
                        && (m.time_us < end_us
                            || (m.time_us == dur_us && end_us == dur_us && c.duration_us > 0))
                })
                .map(|c| {
                    let trk = project
                        .track_label(&c.track_id)
                        .unwrap_or_else(|| "?".to_string());
                    let label = c
                        .asset_id
                        .as_ref()
                        .and_then(|aid| project.asset(aid))
                        .map(|a| a.name.clone())
                        .unwrap_or_else(|| match c.kind {
                            ClipKind::Text => format!("\"{}\"", c.text.text.trim()),
                            ClipKind::Solid => "Solid".to_string(),
                            _ => c.id.as_str().to_string(),
                        });
                    format!("{trk}:{label} ({})", c.id.as_str())
                })
                .collect();
            let clips_str = if active_desc.is_empty() {
                "none".to_string()
            } else {
                active_desc.join(", ")
            };

            let mut snap_suffix = String::new();
            if let (Some(proj_dir), Some(sd)) = (snapshot_project_dir, snap_dir.as_ref())
                && let Some(frame) =
                    mcp_server::publish_kit::sample_v1_landscape_hero(project, proj_dir, t_s)
            {
                let snap_path = sd.join(format!("pin_{:02}_{:.2}s.jpg", idx + 1, t_s));
                if image::DynamicImage::ImageRgba8(frame)
                    .to_rgb8()
                    .save(&snap_path)
                    .is_ok()
                {
                    snap_suffix = format!(" — frame: `{}`", snap_path.display());
                }
            }

            out.push_str(&format!(
                "{}. **[{tc} / {t_s:.2}s]** — {} _(clips: `{clips_str}`)_{snap_suffix}\n",
                idx + 1,
                m.name.trim(),
            ));
        }
        out
    }

    /// Formats all timeline markers as structured JSON for automated AI Agent review pipelines.
    pub fn export_review_pins_json(project: &Project) -> String {
        let mut markers = project.markers.clone();
        markers.sort_by_key(|m| m.time_us);
        let dur_us = project.duration_us().max(0);
        let pins: Vec<serde_json::Value> = markers
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                let tc = Self::format_timecode(m.time_us, project.fps);
                let t_s = ((m.time_us as f64) / (MICROS_PER_SEC as f64) * 1000.0).round() / 1000.0;
                let active_clip_ids: Vec<&str> = project
                    .clips
                    .iter()
                    .filter(|c| {
                        let end_us = c.end_us();
                        m.time_us >= c.start_us
                            && (m.time_us < end_us
                                || (m.time_us == dur_us && end_us == dur_us && c.duration_us > 0))
                    })
                    .map(|c| c.id.as_str())
                    .collect();
                serde_json::json!({
                    "index": idx + 1,
                    "marker_id": m.id.as_str(),
                    "timecode": tc,
                    "time_s": t_s,
                    "note": m.name.trim(),
                    "active_clip_ids": active_clip_ids,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "schema": "colliecut.review_pins.v1",
            "project_name": project.name,
            "width": project.width,
            "height": project.height,
            "fps": { "num": project.fps.num, "den": project.fps.den },
            "pins": pins,
        });
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
    }

    /// Computes the rounded 0-based frame index for `us` at `fps`.
    pub fn frame_index_at(us: Micros, fps: FrameRate) -> u64 {
        let clamped_us = us.max(0) as i128;
        let fps_num = fps.num.max(1) as i128;
        let fps_den = fps.den.max(1) as i128;
        let denom = (MICROS_PER_SEC as i128) * fps_den;
        ((clamped_us * fps_num + denom / 2) / denom).max(0) as u64
    }

    /// Formats `us` as SMPTE-style `HH:MM:SS:FF` for `fps`.
    pub fn format_timecode(us: Micros, fps: FrameRate) -> String {
        let fps_num = fps.num.max(1) as i128;
        let fps_den = fps.den.max(1) as i128;
        let nominal_fps = ((fps_num as f64) / (fps_den as f64)).round().max(1.0) as u64;
        let total_frames = Self::frame_index_at(us, fps);

        let ff = total_frames % nominal_fps;
        let total_secs = total_frames / nominal_fps;
        let ss = total_secs % 60;
        let mm = (total_secs / 60) % 60;
        let hh = total_secs / 3600;
        format!("{hh:02}:{mm:02}:{ss:02}:{ff:02}")
    }
}

fn normalize_media_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn parse_srt_ts_us(raw: &str) -> Option<Micros> {
    let clean = raw.trim().replace('.', ",");
    let (hms, ms_str) = clean.split_once(',')?;
    let mut parts = hms.split(':');
    let h: i64 = parts.next()?.trim().parse().ok()?;
    let m: i64 = parts.next()?.trim().parse().ok()?;
    let s: i64 = parts.next()?.trim().parse().ok()?;
    let ms: i64 = ms_str
        .trim()
        .chars()
        .take(3)
        .collect::<String>()
        .parse()
        .ok()?;
    Some(((h * 3600 + m * 60 + s) * 1_000 + ms) * 1_000)
}

/// Parses `.srt` blocks losslessly into `(start_us, end_us, text)` tuples.
pub fn parse_srt_cues_lossless(content: &str) -> Vec<(Micros, Micros, String)> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let Some(arrow_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let Some((lhs, rhs)) = lines[arrow_idx].split_once("-->") else {
            continue;
        };
        let Some(start_us) = parse_srt_ts_us(lhs) else {
            continue;
        };
        let Some(end_us) = parse_srt_ts_us(rhs.split_whitespace().next().unwrap_or(rhs)) else {
            continue;
        };
        let text = lines[arrow_idx + 1..].join("\n").trim().to_string();
        if !text.is_empty() {
            out.push((start_us, end_us.max(start_us + 100_000), text));
        }
    }
    out
}

/// Formats microseconds as `HH:MM:SS,mmm` for `.srt` export.
pub fn format_srt_timestamp(us: Micros) -> String {
    let total_ms = (us.max(0) / 1_000) as u64;
    let ms = total_ms % 1_000;
    let total_s = total_ms / 1_000;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

/// Resolved intent when the user drags and drops files or folders onto the CollieCut window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DroppedAction {
    /// Open a `.ccut.json` project or `storyboard.json` file (either dropped directly or found inside a dropped project folder).
    OpenProject(PathBuf),
    /// Import an `.srt` subtitle file directly onto the timeline as editable subtitle clips.
    ImportSrt(PathBuf),
    /// Import one or more media files (expanded from any dropped non-project media folders).
    ImportMedia(Vec<PathBuf>),
    /// Nothing openable or importable was found.
    None,
}

fn is_ccut_project_file(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".ccut.json"))
}

fn is_json_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
}

fn is_media_extension(path: &Path) -> bool {
    const MEDIA_EXTS: &[&str] = &[
        "mp4", "mov", "mkv", "webm", "m4v", "avi", "ts", "mts", "m2ts", "flv", "wmv",
        "mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "aiff", "aif",
        "png", "jpg", "jpeg", "svg", "svgz", "webp", "bmp", "gif", "tif", "tiff",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| MEDIA_EXTS.iter().any(|ext| e.eq_ignore_ascii_case(ext)))
}

fn collect_media_in_dir(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 2 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for entry in entries {
        if entry
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.'))
        {
            continue;
        }
        if entry.is_dir() {
            collect_media_in_dir(&entry, depth + 1, out);
        } else if entry.is_file() && is_media_extension(&entry) {
            out.push(entry);
        }
    }
}

/// Classifies dropped paths so `.ccut.json` files, `storyboard.json` files, and project folders
/// open directly as projects, while media files and media folders import cleanly into the bin.
pub fn classify_dropped_paths(paths: &[PathBuf]) -> DroppedAction {
    if paths.is_empty() {
        return DroppedAction::None;
    }

    // 1. Explicit `.ccut.json` project file takes top priority.
    if let Some(proj) = paths.iter().find(|p| is_ccut_project_file(p)) {
        return DroppedAction::OpenProject(proj.clone());
    }

    // 2. Any dropped `.json` file (e.g., `storyboard.json` or renamed project JSON).
    if let Some(json) = paths.iter().find(|p| is_json_file(p)) {
        return DroppedAction::OpenProject(json.clone());
    }

    // 2b. Dropped `.srt` subtitle file imports directly onto the timeline.
    if let Some(srt) = paths.iter().find(|p| {
        p.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("srt"))
    }) {
        return DroppedAction::ImportSrt(srt.clone());
    }

    // 3. Dropped directory containing a `.ccut.json` project or `storyboard.json`.
    for dir in paths.iter().filter(|p| p.is_dir()) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
            entries.sort();
            if let Some(proj) = entries.iter().find(|p| is_ccut_project_file(p)) {
                return DroppedAction::OpenProject(proj.clone());
            }
            if let Some(sb) = entries.iter().find(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case("storyboard.json"))
            }) {
                return DroppedAction::OpenProject(sb.clone());
            }
        }
    }

    // 4. Otherwise expand dropped media folders and collect regular media files.
    let mut media = Vec::new();
    for path in paths {
        if path.is_dir() {
            collect_media_in_dir(path, 0, &mut media);
        } else if path.is_file() {
            media.push(path.clone());
        }
    }

    if media.is_empty() {
        DroppedAction::None
    } else {
        DroppedAction::ImportMedia(media)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::Rgba;

    /// Minimal valid 1x1 white RGBA PNG (70 bytes).
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn scale_mode_resolves_preview_scale() {
        assert_eq!(ScaleMode::Auto.resolve(false, false), PreviewScale::Full);
        assert_eq!(ScaleMode::Auto.resolve(true, false), PreviewScale::Half);
        assert_eq!(ScaleMode::Auto.resolve(false, true), PreviewScale::Half);
        assert_eq!(ScaleMode::Half.resolve(false, false), PreviewScale::Half);
        assert_eq!(ScaleMode::Full.resolve(true, true), PreviewScale::Full);
    }

    #[test]
    fn format_timecode_renders_hh_mm_ss_ff() {
        let fps30 = FrameRate { num: 30, den: 1 };
        assert_eq!(EditorState::format_timecode(0, fps30), "00:00:00:00");
        assert_eq!(EditorState::format_timecode(-500, fps30), "00:00:00:00");
        assert_eq!(EditorState::format_timecode(500_000, fps30), "00:00:00:15");
        assert_eq!(EditorState::format_timecode(1_000_000, fps30), "00:00:01:00");
        assert_eq!(
            EditorState::format_timecode(3_661_000_000 + 100_000, fps30),
            "01:01:01:03"
        );
    }

    #[test]
    fn drag_coalescing_produces_single_undo_step_and_cancel_reverts() {
        let mut state = EditorState::new();
        let solid_id = state.add_solid_at_playhead().expect("solid clip added");
        assert_eq!(state.history.undo_len(), 1);

        state.begin_drag_edit();
        for alpha in [0.8_f32, 0.6, 0.4, 0.25] {
            state.update_drag_edit(|p| {
                if let Some(c) = p.clip_mut(&solid_id) {
                    c.color.a = alpha;
                }
            });
        }
        assert!((state.active_project().clip(&solid_id).unwrap().color.a - 0.25).abs() < 1e-6);
        assert_eq!(state.history.undo_len(), 1);

        assert!(state.finish_drag_edit("Change Solid Alpha"));
        assert_eq!(state.history.undo_len(), 2);
        assert!((state.active_project().clip(&solid_id).unwrap().color.a - 0.25).abs() < 1e-6);

        // Undo reverts all coalesced drag updates in a single step.
        assert!(state.undo());
        assert!((state.active_project().clip(&solid_id).unwrap().color.a - 1.0).abs() < 1e-6);

        // Redo restores final drag value.
        assert!(state.redo());
        assert!((state.active_project().clip(&solid_id).unwrap().color.a - 0.25).abs() < 1e-6);

        // Cancel drag edit leaves history untouched.
        state.begin_drag_edit();
        state.update_drag_edit(|p| {
            if let Some(c) = p.clip_mut(&solid_id) {
                c.color = Rgba::BLACK;
            }
        });
        state.cancel_drag_edit();
        assert!((state.active_project().clip(&solid_id).unwrap().color.a - 0.25).abs() < 1e-6);
        assert_eq!(state.history.undo_len(), 2);
    }

    #[test]
    fn split_at_playhead_with_selection_never_slices_unrelated_tracks() {
        let mut state = EditorState::new();
        let (v1, a1, a2) = {
            let p = state.active_project();
            (
                p.video_tracks[0].id.clone(),
                p.audio_tracks[0].id.clone(),
                p.audio_tracks[1].id.clone(),
            )
        };
        let mut v_cid = None;
        let mut a1_cid = None;
        let mut a2_cid = None;
        state.commit_edit("Seed Multi-Track Clips", |p| {
            v_cid = p.insert_solid_clip(Rgba::BLACK, Some(&v1), 0, 10_000_000);
            let c1 = project_model::Clip::new(a1.clone(), ClipKind::Audio, None, 0, 10_000_000);
            a1_cid = Some(c1.id.clone());
            p.clips.push(c1);
            let c2 = project_model::Clip::new(a2.clone(), ClipKind::Audio, None, 0, 10_000_000);
            a2_cid = Some(c2.id.clone());
            p.clips.push(c2);
        });
        let v_cid = v_cid.unwrap();
        let a1_cid = a1_cid.unwrap();
        let a2_cid = a2_cid.unwrap();

        // Select only A2 clip and split at 6s -> only A2 splits (right half [6..10s] auto-selected).
        state.select_clip(&a2_cid, false, true);
        state.playhead_us = 6_000_000;
        let cut1 = state.split_at_playhead();
        assert_eq!(cut1.len(), 1);
        assert_eq!(
            state.active_project().clips.iter().filter(|c| c.track_id == v1).count(),
            1,
            "V1 must not be split"
        );
        assert_eq!(
            state.active_project().clips.iter().filter(|c| c.track_id == a1).count(),
            1,
            "A1 must not be split"
        );
        assert_eq!(
            state.active_project().clips.iter().filter(|c| c.track_id == a2).count(),
            2
        );

        // Now move playhead to 2s (on the LEFT half of A2 while right half [6..10s] is still selected!)
        // Previously this silently fell back to splitting V1, A1, and A2 simultaneously!
        state.playhead_us = 2_000_000;
        let cut2 = state.split_at_playhead();
        assert_eq!(cut2.len(), 1, "must only split A2 left half");
        assert_eq!(
            state.active_project().clips.iter().filter(|c| c.track_id == v1).count(),
            1,
            "V1 must remain intact"
        );
        assert_eq!(
            state.active_project().clips.iter().filter(|c| c.track_id == a1).count(),
            1,
            "A1 must remain intact"
        );
        assert_eq!(
            state.active_project().clips.iter().filter(|c| c.track_id == a2).count(),
            3
        );
        let _ = (v_cid, a1_cid);
    }

    #[test]
    fn new_project_after_import_undo_requires_confirmation_before_losing_redo() {
        let dir = std::env::temp_dir().join(format!("colliecut_new_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("still.png");
        std::fs::write(&path, TINY_PNG).unwrap();
        let mut state = EditorState::new();
        assert!(!state.needs_new_project_confirmation());
        assert_eq!(state.import_media_paths(&[path]), 1);
        assert!(state.needs_new_project_confirmation());
        assert!(state.undo());
        assert!(state.active_project().assets.is_empty());
        assert!(!state.has_unsaved_changes());
        assert!(state.history.can_redo());
        assert!(state.needs_new_project_confirmation());
        assert!(state.redo());
        assert_eq!(state.active_project().assets.len(), 1);
        state.new_project();
        assert!(!state.history.can_redo());
        assert!(!state.needs_new_project_confirmation());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn import_append_text_solid_and_editing_actions_work_with_undo_redo() {
        let dir = std::env::temp_dir().join(format!("colliecut_state_import_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img_path = dir.join("still.png");
        std::fs::write(&img_path, TINY_PNG).unwrap();

        let mut state = EditorState::new();
        let imported = state.import_media_paths(&[img_path.clone(), dir.join("missing.png")]);
        assert_eq!(imported, 1);
        assert_eq!(state.active_project().assets.len(), 1);
        let asset_id = state.active_project().assets[0].id.clone();
        assert!(state.asset_cache.still_thumbs.contains_key(&asset_id));

        let appended = state.append_asset_to_timeline(&asset_id);
        assert_eq!(appended.len(), 1);
        assert_eq!(state.active_project().clips.len(), 1);
        assert!(state.selected_clips.contains(&appended[0]));
        assert!(state.show_inspector);

        state.playhead_us = 1_000_000;
        let text_id = state.add_text_at_playhead().expect("text clip added");
        state.playhead_us = 6_000_000;
        let solid_id = state.add_solid_at_playhead().expect("solid clip added");
        assert_eq!(state.active_project().clips.len(), 3);
        assert_eq!(state.active_project().clip(&text_id).unwrap().kind, ClipKind::Text);
        assert_eq!(state.active_project().clip(&solid_id).unwrap().kind, ClipKind::Solid);

        // Split the appended 5s image clip at 2s.
        state.select_clip(&appended[0], false, true);
        state.playhead_us = 2_000_000;
        let created = state.split_at_playhead();
        assert_eq!(created.len(), 1);
        assert_eq!(state.active_project().clips.len(), 4);

        // Duplicate, delete, markers, and I/O points.
        state.select_clip(&text_id, false, true);
        let dupes = state.duplicate_selected();
        assert_eq!(dupes.len(), 1);
        assert_eq!(state.delete_selected(false), 1);

        state.set_in_point();
        state.playhead_us = 3_000_000;
        state.set_out_point();
        assert_eq!(
            state.active_project().play_range_us(),
            Some((2_000_000, 3_000_000))
        );
        state.clear_in_out();
        assert_eq!(state.active_project().play_range_us(), None);

        let _marker_id = state.add_marker_at_playhead();
        assert_eq!(state.active_project().markers.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_load_project_roundtrip() {
        let dir = std::env::temp_dir().join(format!("colliecut_state_io_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img_path = dir.join("frame.png");
        std::fs::write(&img_path, TINY_PNG).unwrap();
        let proj_path = dir.join("demo.ccut.json");

        let mut state = EditorState::new();
        assert!(!state.save_project().unwrap());
        assert_eq!(state.import_media_paths(&[img_path]), 1);
        let asset_id = state.active_project().assets[0].id.clone();
        state.append_asset_to_timeline(&asset_id);
        state.commit_edit("Rename", |p| p.name = "测试项目".to_string());
        assert!(state.history.is_dirty());

        state.save_project_as(&proj_path).unwrap();
        assert!(!state.history.is_dirty());
        assert_eq!(state.project_path.as_deref(), Some(proj_path.as_path()));

        let mut reloaded = EditorState::new();
        reloaded.open_project(&proj_path).unwrap();
        assert_eq!(reloaded.active_project().name, "测试项目");
        assert_eq!(reloaded.active_project().assets.len(), 1);
        assert_eq!(reloaded.active_project().clips.len(), 1);
        assert!(!reloaded.history.is_dirty());
        assert!(
            reloaded
                .asset_cache
                .still_thumbs
                .contains_key(&reloaded.active_project().assets[0].id)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_media_paths_deduplicates_existing_and_batch_duplicates() {
        let dir = std::env::temp_dir().join(format!("colliecut_state_dedup_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img_path = dir.join("dup.png");
        std::fs::write(&img_path, TINY_PNG).unwrap();
        let alias_path = dir.join(".").join("dup.png");

        let mut state = EditorState::new();
        // Same file repeated twice in one batch should import only once.
        let count1 = state.import_media_paths(&[img_path.clone(), alias_path.clone()]);
        assert_eq!(count1, 1);
        assert_eq!(state.active_project().assets.len(), 1);

        // Re-importing the already-present file in a later call should skip it.
        let count2 = state.import_media_paths(&[img_path, alias_path]);
        assert_eq!(count2, 0);
        assert_eq!(state.active_project().assets.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_clip_ignores_unknown_id_and_edits_prune_stale_selection() {
        let mut state = EditorState::new();
        let bogus = ClipId::new();
        state.select_clip(&bogus, false, true);
        assert!(state.selected_clips.is_empty());
        assert!(!state.show_inspector);

        let c1 = state.add_solid_at_playhead().expect("solid clip 1");
        assert!(state.selected_clips.contains(&c1));
        assert!(state.show_inspector);

        // Removing the clip via commit_edit prunes stale selection.
        state.commit_edit("Remove clip", |p| p.clips.clear());
        assert!(state.selected_clips.is_empty());
        assert!(!state.show_inspector);

        // Removing the clip via drag edit + finish_drag_edit also prunes stale selection.
        let c2 = state.add_solid_at_playhead().expect("solid clip 2");
        assert!(state.selected_clips.contains(&c2));
        state.begin_drag_edit();
        state.update_drag_edit(|p| p.clips.clear());
        assert!(state.finish_drag_edit("Drag remove clip"));
        assert!(state.selected_clips.is_empty());
        assert!(!state.show_inspector);
    }

    #[test]
    fn review_pins_export_sorted_markdown_and_json_with_active_clips() {
        let mut state = EditorState::new();
        let clip_id = state.add_solid_at_playhead().expect("solid clip");
        state.playhead_us = 2_000_000;
        state.add_review_pin_at_playhead("Tighten cut 0.4s");
        state.playhead_us = 500_000;
        state.add_review_pin_at_playhead("Erase top-right corner logo");

        let md = EditorState::export_review_pins_markdown(state.active_project());
        assert!(md.contains("Total Pins: 2"));
        let idx_logo = md.find("Erase top-right corner logo").expect("logo pin");
        let idx_cut = md.find("Tighten cut 0.4s").expect("cut pin");
        assert!(idx_logo < idx_cut, "pins must be sorted chronologically");
        assert!(md.contains(clip_id.as_str()));

        let json_str = EditorState::export_review_pins_json(state.active_project());
        let val: serde_json::Value = serde_json::from_str(&json_str).expect("valid review json");
        assert_eq!(val["schema"], "colliecut.review_pins.v1");
        assert_eq!(val["pins"].as_array().unwrap().len(), 2);
        assert_eq!(val["pins"][0]["time_s"], 0.5);
        assert_eq!(val["pins"][1]["time_s"], 2.0);
    }

    #[test]
    fn classify_dropped_paths_handles_projects_storyboards_and_folders() {
        let base = std::env::temp_dir().join(format!("colliecut_drop_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let proj_dir = base.join("my_mv");
        let sb_dir = base.join("sb_only");
        let media_dir = base.join("footage");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::create_dir_all(&sb_dir).unwrap();
        std::fs::create_dir_all(&media_dir).unwrap();

        let ccut = proj_dir.join("demo.ccut.json");
        let sb_in_proj = proj_dir.join("storyboard.json");
        let sb_only = sb_dir.join("storyboard.json");
        let img = media_dir.join("frame.png");
        let ignored = media_dir.join("notes.txt");

        std::fs::write(&ccut, "{}").unwrap();
        std::fs::write(&sb_in_proj, "{}").unwrap();
        std::fs::write(&sb_only, "{}").unwrap();
        std::fs::write(&img, TINY_PNG).unwrap();
        std::fs::write(&ignored, "hello").unwrap();

        // 1. Direct `.ccut.json` file opens as project
        assert_eq!(
            classify_dropped_paths(std::slice::from_ref(&ccut)),
            DroppedAction::OpenProject(ccut.clone())
        );

        // 2. Direct `storyboard.json` file opens as project/storyboard
        assert_eq!(
            classify_dropped_paths(std::slice::from_ref(&sb_only)),
            DroppedAction::OpenProject(sb_only.clone())
        );

        // 3. Dropped project folder prefers `.ccut.json` over `storyboard.json`
        assert_eq!(
            classify_dropped_paths(std::slice::from_ref(&proj_dir)),
            DroppedAction::OpenProject(ccut.clone())
        );

        // 4. Dropped folder with only `storyboard.json` opens it
        assert_eq!(
            classify_dropped_paths(std::slice::from_ref(&sb_dir)),
            DroppedAction::OpenProject(sb_only.clone())
        );

        // 5. Dropped media-only folder expands to media files (skipping non-media `.txt`)
        assert_eq!(
            classify_dropped_paths(std::slice::from_ref(&media_dir)),
            DroppedAction::ImportMedia(vec![img.clone()])
        );

        // 6. `open_project_or_storyboard` compiles and opens a real `storyboard.json`
        let real_sb = sb_dir.join("valid_storyboard.json");
        std::fs::write(
            &real_sb,
            format!(
                r#"{{
                    "name": "Dropped Storyboard",
                    "aspect": "16:9",
                    "fps": 24,
                    "beats": [{{
                        "duration": 2.0,
                        "shots": [{{ "path": "{}" }}]
                    }}]
                }}"#,
                img.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        let mut state = EditorState::new();
        state
            .open_project_or_storyboard(&real_sb)
            .expect("storyboard should compile and open");
        assert_eq!(state.active_project().name, "Dropped Storyboard");
        assert!(!state.active_project().clips.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn subtitle_editor_roundtrip_timing_shift_style_sync_and_srt_export() {
        let mut state = EditorState::new();
        let srt = "1\n00:00:01,000 --> 00:00:03,500\n你看我的房间有多大\n\n2\n00:00:04,000 --> 00:00:06,200\n能把整个世界都装下\n";
        assert_eq!(state.import_srt_as_text_clips(srt), 2);

        let list = state.subtitle_clips_sorted();
        assert_eq!(list.len(), 2);
        let id1 = list[0].0.clone();
        let id2 = list[1].0.clone();
        assert_eq!(list[0].1, 1_000_000);
        assert_eq!(list[0].2, 2_500_000);
        assert_eq!(list[0].3, "你看我的房间有多大");

        // Inline text edit
        assert!(state.update_subtitle_text(&id1, "你看我的房间有多大呀".to_string()));
        assert_eq!(
            state.active_project().clip(&id1).unwrap().text.text,
            "你看我的房间有多大呀"
        );

        // Nudge start +0.1s and snap end to playhead (3.0s)
        assert!(state.nudge_subtitle_timing(&id1, 100_000, 0));
        assert_eq!(state.active_project().clip(&id1).unwrap().start_us, 1_100_000);
        state.playhead_us = 3_000_000;
        assert!(state.set_subtitle_end_to_playhead(&id1));
        assert_eq!(
            state.active_project().clip(&id1).unwrap().duration_us,
            1_900_000
        );

        // Batch shift all subtitles by +200ms
        assert_eq!(state.shift_all_subtitles_ms(200), 2);
        assert_eq!(state.active_project().clip(&id1).unwrap().start_us, 1_300_000);
        assert_eq!(state.active_project().clip(&id2).unwrap().start_us, 4_200_000);

        // Sync style from clip 1 to clip 2
        let id1_c = id1.clone();
        state.commit_edit("Style Sub 1", |p| {
            let c = p.clip_mut(&id1_c).unwrap();
            c.text.size = 56.0;
            c.text.y = 0.88;
        });
        assert_eq!(state.sync_subtitle_style_to_all(&id1), 1);
        let c2 = state.active_project().clip(&id2).unwrap();
        assert!((c2.text.size - 56.0).abs() < 1e-4);
        assert!((c2.text.y - 0.88).abs() < 1e-4);
        assert_eq!(c2.text.text, "能把整个世界都装下");

        // Export SRT preserves updated text and timestamps
        let exported = state.export_text_clips_as_srt();
        assert!(exported.contains("00:00:01,300 --> 00:00:03,200"));
        assert!(exported.contains("你看我的房间有多大呀"));
        assert!(exported.contains("00:00:04,200 --> 00:00:06,400"));
        assert!(exported.contains("能把整个世界都装下"));

        // Delete & undo
        assert!(state.delete_subtitle_clip(&id2));
        assert_eq!(state.subtitle_clips_sorted().len(), 1);
        assert!(state.undo());
        assert_eq!(state.subtitle_clips_sorted().len(), 2);
    }

    #[test]
    fn subtitle_timing_syncs_linked_clips_respects_locks_and_pinyin_manual_override() {
        let mut state = EditorState::new();
        let srt = "1\n00:00:01,000 --> 00:00:03,000\n唐长老\n\n2\n00:00:04,000 --> 00:00:06,000\n多喝牛奶，多补钙\n";
        assert_eq!(state.import_srt_as_text_clips(srt), 2);
        let list = state.subtitle_clips_sorted();
        let id1 = list[0].0.clone();
        let id2 = list[1].0.clone();

        // Apply 1964 poster preset and generate pinyin
        assert_eq!(
            state.apply_subtitle_preset(
                &[id1.clone(), id2.clone()],
                project_model::SubtitleStylePreset::RetroPoster1964
            ),
            2
        );
        assert_eq!(state.generate_pinyin_for_subtitles(None), 2);
        assert_eq!(
            state
                .active_project()
                .clip(&id1)
                .unwrap()
                .text
                .sub_line
                .as_ref()
                .unwrap()
                .text,
            "TANG ZHANG LAO"
        );
        assert_eq!(
            state
                .active_project()
                .clip(&id2)
                .unwrap()
                .text
                .sub_line
                .as_ref()
                .unwrap()
                .text,
            "DUO HE NIU NAI|DUO BU GAI"
        );

        // Manually override id1 sub_text; subsequent batch pinyin must NOT overwrite id1.
        assert!(state.update_subtitle_sub_text(&id1, "TANG CHANG LAO".to_string()));
        assert!(
            state
                .active_project()
                .clip(&id1)
                .unwrap()
                .text
                .sub_line
                .as_ref()
                .unwrap()
                .manual_override
        );
        assert_eq!(state.generate_pinyin_for_subtitles(None), 1);
        assert_eq!(
            state
                .active_project()
                .clip(&id1)
                .unwrap()
                .text
                .sub_line
                .as_ref()
                .unwrap()
                .text,
            "TANG CHANG LAO"
        );

        // Dual-line SRT export & re-import preserves both lines and sets manual_override on imported dual lines.
        let dual_srt = state.export_text_clips_as_srt();
        assert!(dual_srt.contains("唐长老\nTANG CHANG LAO"));
        assert!(dual_srt.contains("多喝牛奶，多补钙\nDUO HE NIU NAI|DUO BU GAI"));

        let mut state2 = EditorState::new();
        assert_eq!(state2.import_srt_as_text_clips(&dual_srt), 2);
        let imported_first = &state2.subtitle_clips_sorted()[0].0;
        let sub = state2
            .active_project()
            .clip(imported_first)
            .unwrap()
            .text
            .sub_line
            .as_ref()
            .expect("imported dual line");
        assert_eq!(sub.text, "TANG CHANG LAO");
        assert!(sub.manual_override);

        // Linked clips sync across nudge / snap start / snap end while respecting track locks.
        let link = project_model::LinkId::new();
        let t2 = state.commit_project_edit("Add Linked Track", |p| {
            let tid = p.add_track(TrackKind::Text);
            let mut partner = project_model::Clip::new(
                tid.clone(),
                project_model::ClipKind::Text,
                None,
                1_000_000,
                2_000_000,
            );
            partner.link_id = Some(link.clone());
            let pid = partner.id.clone();
            p.clips.push(partner);
            p.clip_mut(&id1).unwrap().link_id = Some(link.clone());
            (tid, pid)
        });
        let (partner_track, partner_id) = t2;

        assert!(state.nudge_subtitle_timing(&id1, 200_000, 100_000));
        assert_eq!(state.active_project().clip(&id1).unwrap().start_us, 1_200_000);
        assert_eq!(
            state.active_project().clip(&partner_id).unwrap().start_us,
            1_200_000
        );
        assert_eq!(
            state.active_project().clip(&partner_id).unwrap().duration_us,
            1_900_000
        );

        state.playhead_us = 1_500_000;
        assert!(state.set_subtitle_start_to_playhead(&id1));
        assert_eq!(
            state.active_project().clip(&partner_id).unwrap().start_us,
            1_500_000
        );

        state.playhead_us = 2_800_000;
        assert!(state.set_subtitle_end_to_playhead(&id1));
        assert_eq!(
            state.active_project().clip(&partner_id).unwrap().duration_us,
            1_300_000
        );

        // Lock partner track: nudging id1 must NOT move locked partner.
        let pt = partner_track.clone();
        state.commit_edit("Lock Partner Track", |p| {
            p.track_mut(&pt).unwrap().locked = true;
        });
        assert!(state.nudge_subtitle_timing(&id1, 100_000, 0));
        assert_eq!(state.active_project().clip(&id1).unwrap().start_us, 1_600_000);
        assert_eq!(
            state.active_project().clip(&partner_id).unwrap().start_us,
            1_500_000
        );
    }

    #[test]
    fn clipboard_copy_paste_attributes_and_segment_selection_work_atomically() {
        let mut state = EditorState::new();
        state.playhead_us = 0;
        let s1 = state.add_solid_at_playhead().expect("solid 1");
        state.playhead_us = 4_000_000;
        let s2 = state.add_solid_at_playhead().expect("solid 2");

        let s1_c = s1.clone();
        state.commit_edit("Style s1", |p| {
            let fx = project_model::ClipEffects {
                bloom: 0.6,
                light_leak: 0.4,
                ..Default::default()
            };
            p.clip_mut(&s1_c).unwrap().effects = Some(fx);
        });

        state.select_clip(&s1, false, false);
        assert_eq!(state.copy_selected_clips(), 1);
        state.select_clip(&s2, false, false);
        assert_eq!(state.paste_attributes_to_selected(), 1);
        let s2_fx = state.active_project().clip(&s2).unwrap().effects.unwrap();
        assert!((s2_fx.bloom - 0.6).abs() < 1e-4);
        assert!((s2_fx.light_leak - 0.4).abs() < 1e-4);

        state.playhead_us = 10_000_000;
        let pasted = state.paste_clipboard_at_playhead();
        assert_eq!(pasted.len(), 1);
        assert_eq!(
            state.active_project().clip(&pasted[0]).unwrap().start_us,
            10_000_000
        );

        state.playhead_us = 3_500_000;
        assert_eq!(state.select_clips_from_playhead_forward(), 2);
        assert!(!state.selected_clips.contains(&s1));
        assert!(state.selected_clips.contains(&s2));
        assert!(state.selected_clips.contains(&pasted[0]));

        assert_eq!(state.select_all_clips(), 3);
    }

    #[test]
    fn recent_projects_mru_dedup_cap_and_roundtrip_persistence() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "colliecut_recent_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let store_path = tmp_dir.join("recent_projects.json");

        let mut state = EditorState::new();
        for i in 0..12 {
            let p = tmp_dir.join(format!("proj_{i:02}.ccut.json"));
            std::fs::write(&p, "{}").unwrap();
            state.record_recent_project_to(&p, Some(&store_path));
        }

        assert_eq!(state.recent_projects.len(), EditorState::MAX_RECENT_PROJECTS);
        assert!(state.recent_projects[0].ends_with("proj_11.ccut.json"));
        assert!(state.recent_projects[9].ends_with("proj_02.ccut.json"));

        // Re-recording an existing entry promotes it to index 0 without creating duplicates
        let promoted = tmp_dir.join("proj_05.ccut.json");
        state.record_recent_project_to(&promoted, Some(&store_path));
        assert_eq!(state.recent_projects.len(), EditorState::MAX_RECENT_PROJECTS);
        assert!(state.recent_projects[0].ends_with("proj_05.ccut.json"));
        let count_05 = state
            .recent_projects
            .iter()
            .filter(|p| p.ends_with("proj_05.ccut.json"))
            .count();
        assert_eq!(count_05, 1);

        // Reloading from disk matches exact persisted MRU list
        let reloaded = EditorState::load_recent_projects_from(&store_path);
        assert_eq!(reloaded, state.recent_projects);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn template_editor_draft_story_card_sparkles_matches_theme() {
        let mut dark_params = BTreeMap::new();
        dark_params.insert("theme".to_string(), serde_json::json!("dark"));
        let dark_binding = project_model::SvgTemplateBinding {
            template: "story_card".to_string(),
            preset: Some("paper_prologue".to_string()),
            width: 1080,
            height: 1920,
            params: dark_params,
        };
        let dark_draft = TemplateEditorDraft::from_binding(ClipId::new(), &dark_binding, None);
        assert_eq!(dark_draft.bool_fields.get("sparkles").copied(), Some(false));

        let mut cream_params = BTreeMap::new();
        cream_params.insert("theme".to_string(), serde_json::json!("cream"));
        let cream_binding = project_model::SvgTemplateBinding {
            template: "story_card".to_string(),
            preset: Some("paper_prologue".to_string()),
            width: 1080,
            height: 1920,
            params: cream_params,
        };
        let cream_draft = TemplateEditorDraft::from_binding(ClipId::new(), &cream_binding, None);
        assert_eq!(cream_draft.bool_fields.get("sparkles").copied(), Some(true));
    }

    #[test]
    fn ripple_trim_at_playhead_commits_single_undo_and_updates_playhead() {
        let mut state = EditorState::new();
        let mut project = Project::new("Ripple Trim State Test");
        let v1 = project.video_tracks[0].id.clone();

        let mut clip1 = project_model::Clip::new(v1.clone(), ClipKind::Video, None, 1_000_000, 4_000_000);
        clip1.source_start_us = 0;
        let c1_id = clip1.id.clone();
        let clip2 = project_model::Clip::new(v1, ClipKind::Video, None, 5_000_000, 3_000_000);
        let c2_id = clip2.id.clone();
        project.clips.push(clip1);
        project.clips.push(clip2);
        state.history = ProjectHistory::new(project);
        state.select_clip(&c1_id, false, false);

        // Playhead outside any clip: must return false and push zero Undo entries.
        state.playhead_us = 0;
        assert!(!state.ripple_trim_at_playhead(true));
        assert_eq!(state.history.undo_len(), 0);
        assert_eq!(state.playhead_us, 0);

        // Q (trim_head = true) at 2.5s inside clip1 [1s..5s]: trims head by 1.5s, moves playhead to 1s.
        state.playhead_us = 2_500_000;
        assert!(state.ripple_trim_at_playhead(true));
        assert_eq!(state.history.undo_len(), 1);
        assert_eq!(state.playhead_us, 1_000_000);
        assert!(state.status_message.is_some());
        {
            let p = state.active_project();
            let c1 = p.clip(&c1_id).unwrap();
            assert_eq!(c1.start_us, 1_000_000);
            assert_eq!(c1.duration_us, 2_500_000);
            assert_eq!(c1.source_start_us, 1_500_000);
            assert_eq!(p.clip(&c2_id).unwrap().start_us, 3_500_000);
        }

        // Single Undo restores original clip1 + clip2.
        assert!(state.undo());
        {
            let p = state.active_project();
            assert_eq!(p.clip(&c1_id).unwrap().duration_us, 4_000_000);
            assert_eq!(p.clip(&c1_id).unwrap().source_start_us, 0);
            assert_eq!(p.clip(&c2_id).unwrap().start_us, 5_000_000);
        }

        // W (trim_head = false) at 3.0s inside clip1 [1s..5s]: trims tail to 3s, pulls clip2 to 3s.
        state.playhead_us = 3_000_000;
        assert!(state.ripple_trim_at_playhead(false));
        assert_eq!(state.history.undo_len(), 1);
        assert_eq!(state.playhead_us, 3_000_000);
        {
            let p = state.active_project();
            assert_eq!(p.clip(&c1_id).unwrap().duration_us, 2_000_000);
            assert_eq!(p.clip(&c2_id).unwrap().start_us, 3_000_000);
        }
    }

    #[test]
    fn new_project_clears_review_draft_and_inline_marker_edit_state() {
        let mut state = EditorState::new();
        let mid = state.add_review_pin_at_playhead("Check lighting");
        state.review_pin_draft = "Unsent draft note".to_string();
        state.review_editing_pin_id = Some(mid.clone());
        state.review_editing_buf = "Half-edited pin".to_string();
        state.review_focus_input = true;
        state.editing_marker_id = Some(mid);
        state.editing_marker_name = "Half-edited marker".to_string();

        state.new_project();

        assert!(state.review_pin_draft.is_empty());
        assert!(state.review_editing_pin_id.is_none());
        assert!(state.review_editing_buf.is_empty());
        assert!(!state.review_focus_input);
        assert!(state.editing_marker_id.is_none());
        assert!(state.editing_marker_name.is_empty());
    }

    #[test]
    fn undo_and_prune_selection_clear_stale_review_and_marker_edit_state() {
        let mut state = EditorState::new();
        let mid = state.add_review_pin_at_playhead("Tighten cut");
        state.review_editing_pin_id = Some(mid.clone());
        state.review_editing_buf = "Tighten cut 0.5s".to_string();
        state.editing_marker_id = Some(mid.clone());
        state.editing_marker_name = "Ruler rename".to_string();

        // Undo removes the newly added marker -> prune_selection must clear both edit states
        assert!(state.undo());
        assert!(
            state.review_editing_pin_id.is_none(),
            "undoing pin creation must clear review_editing_pin_id"
        );
        assert!(
            state.review_editing_buf.is_empty(),
            "undoing pin creation must clear review_editing_buf"
        );
        assert!(
            state.editing_marker_id.is_none(),
            "undoing pin creation must clear editing_marker_id"
        );
        assert!(
            state.editing_marker_name.is_empty(),
            "undoing pin creation must clear editing_marker_name"
        );

        // Redo brings marker back; simulate editing it, then deleting via commit_edit (e.g. ruler delete)
        assert!(state.redo());
        assert!(state.active_project().markers.iter().any(|m| m.id == mid));
        state.review_editing_pin_id = Some(mid.clone());
        state.review_editing_buf = "Stale inline edit".to_string();
        state.commit_edit("Remove Marker", |p| {
            p.remove_marker(&mid);
        });
        assert!(state.review_editing_pin_id.is_none());
        assert!(state.review_editing_buf.is_empty());
    }
}
