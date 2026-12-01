use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use audio_engine::{apply_dialogue_ducking, decode_audio_48k_stereo};
use magic_agent::{MagicConfig, MagicMode, MagicOutcome, MagicPointers, ProbeReport};
use mcp_server::MediaNotesStore;
use media_engine::{
    DecodeBackend, ExportCodec, ExportQuality, ExportReport, PreviewScale, RgbaFrame, ScrubCache,
    extract_waveform_peaks, load_image_rgba, probe_media,
};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{
    AspectPreset, AssetId, ClipId, EasingKind, FolderId, MarkerId, MarkerTint, MediaAsset,
    MediaKind, Project, ProjectHistory, ProjectIoError, Rgba, TrackId, TrackKind,
};
use speech_engine::{
    ColliePluginManifest, TtsOutput, TtsProvider, TtsVoiceInfo, all_plugins,
    is_edge_neural_available, list_local_voices,
};
use tracing::warn;

use crate::i18n::{Lang, TextKey, tr};
use crate::ui::plugins_modal::PluginFilterTab;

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
    Done(ExportReport),
    HevcUnavailable(String),
    Failed(String),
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
    pub bg_task_running: Option<String>,
    pub proxy_ready_assets: HashSet<AssetId>,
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
            live_revision: 0,
            drag_baseline: None,
            drag_preview: None,
            drag_owner: None,
            export_modal_open: false,
            export_path: PathBuf::from("export.mp4"),
            export_codec: ExportCodec::H264,
            export_quality: ExportQuality::High,
            export_use_in_out: false,
            export_state: ExportUiState::Idle,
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
            bg_task_running: None,
            proxy_ready_assets: HashSet::new(),
        }
    }

    /// Loads persisted Magic AI & MCP settings from the user config directory.
    pub fn load_persisted_config(&mut self) {
        let cfg = magic_agent::load_config(None);
        self.magic_config = cfg.clone();
        self.settings_draft = cfg;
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
        self.history.commit(updated_project, label);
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
        self.history = next_history;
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

    pub fn new_project(&mut self) {
        self.cancel_drag_edit();
        self.history = ProjectHistory::new(Project::default());
        self.project_path = None;
        self.selected_clips.clear();
        self.playhead_us = 0;
        self.playing = false;
        self.is_scrubbing = false;
        self.scroll_x_px = 0.0;
        self.show_inspector = false;
        self.selected_asset = None;
        self.asset_cache.clear();
        self.asset_notes_cache.clear();
        self.magic_last_summary = None;
        self.magic_last_changed = false;
        self.magic_last_error = None;
        self.project_revision_synced = u64::MAX;
        self.bump_live_revision();
        self.status_message = Some(tr(self.lang, TextKey::StatusProjectCreated).to_string());
    }

    pub fn open_project(&mut self, path: &Path) -> Result<(), ProjectIoError> {
        let loaded = project_model::load_project(path)?;
        self.cancel_drag_edit();
        self.history = ProjectHistory::new(loaded.project);
        self.project_path = Some(path.to_path_buf());
        self.selected_clips.clear();
        self.playhead_us = 0;
        self.playing = false;
        self.is_scrubbing = false;
        self.scroll_x_px = 0.0;
        self.show_inspector = false;
        self.selected_asset = None;
        self.asset_cache.clear();

        let assets = self.history.current().assets.clone();
        for asset in &assets {
            self.asset_cache.load_asset_extras(asset);
        }
        self.refresh_asset_notes_from_default();
        self.project_revision_synced = u64::MAX;
        self.bump_live_revision();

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

    /// Saves to `self.project_path` if already set; returns `Ok(false)` when a Save As path is needed.
    pub fn save_project(&mut self) -> Result<bool, ProjectIoError> {
        let Some(path) = self.project_path.clone() else {
            return Ok(false);
        };
        self.save_project_as(&path)?;
        Ok(true)
    }

    pub fn save_project_as(&mut self, path: &Path) -> Result<(), ProjectIoError> {
        project_model::save_project(self.history.current(), path)?;
        self.history.mark_saved();
        self.project_path = Some(path.to_path_buf());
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
        let asset_id = asset_id.clone();
        let inserted = self.commit_project_edit("Append Clip", |p| p.append_asset(&asset_id));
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
        let asset_id = asset_id.clone();
        let track_id = track_id.cloned();
        let inserted = self.commit_project_edit("Insert Clip", |p| {
            p.insert_asset_at(&asset_id, track_id.as_ref(), start_us)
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
        if self.is_dragging_edit() {
            self.finish_drag_edit("Edit");
        }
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
    }

    pub fn undo(&mut self) -> bool {
        self.cancel_drag_edit();
        if self.history.undo().is_some() {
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
        if self.history.redo().is_some() {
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
    }

    pub fn clear_selection(&mut self) {
        self.selected_clips.clear();
        self.show_inspector = false;
    }

    pub fn split_at_playhead(&mut self) -> Vec<ClipId> {
        let t_us = self.playhead_us;
        let targets: HashSet<ClipId> = {
            let project = self.active_project();
            let selected_spanning: HashSet<ClipId> = if self.selected_clips.is_empty() {
                HashSet::new()
            } else {
                let expanded = project.linked_clip_ids(&self.selected_clips);
                project
                    .clips
                    .iter()
                    .filter(|c| expanded.contains(&c.id) && c.start_us < t_us && c.end_us() > t_us)
                    .map(|c| c.id.clone())
                    .collect()
            };

            if !selected_spanning.is_empty() {
                selected_spanning
            } else {
                project
                    .clips
                    .iter()
                    .filter(|c| c.start_us < t_us && c.end_us() > t_us)
                    .map(|c| c.id.clone())
                    .collect()
            }
        };

        if targets.is_empty() {
            return Vec::new();
        }

        let created = self.commit_project_edit("Split", |p| p.split_clips_at(&targets, t_us));
        if !created.is_empty() {
            self.selected_clips = created.iter().cloned().collect();
            self.show_inspector = true;
            self.status_message = Some(tr(self.lang, TextKey::StatusSplitDone).to_string());
        }
        created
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

        self.commit_project_edit("Close Gaps", |p| {
            let mut changed = false;
            for tid in &track_ids {
                if p.close_gaps(tid) {
                    changed = true;
                }
            }
            changed
        })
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

    /// Adds a timestamped Review Pin at the current playhead with reviewer `note`.
    pub fn add_review_pin_at_playhead(&mut self, note: &str) -> MarkerId {
        let t = self.playhead_us.max(0);
        let label = {
            let trimmed = note.trim();
            if trimmed.is_empty() {
                tr(self.lang, TextKey::MarkerDefaultName).to_string()
            } else {
                trimmed.to_string()
            }
        };
        self.commit_project_edit("Add Review Pin", |p| {
            p.add_marker(t, label, MarkerTint::Red)
        })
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
    /// SMPTE timecodes, seconds (`t_s`), active clip IDs under each pin, and reviewer comments.
    pub fn export_review_pins_markdown(project: &Project) -> String {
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
        for (idx, m) in markers.iter().enumerate() {
            let tc = Self::format_timecode(m.time_us, project.fps);
            let t_s = (m.time_us as f64) / (MICROS_PER_SEC as f64);
            let active_ids: Vec<String> = project
                .clips
                .iter()
                .filter(|c| m.time_us >= c.start_us && m.time_us < c.end_us())
                .map(|c| c.id.as_str().to_string())
                .collect();
            let clips_str = if active_ids.is_empty() {
                "none".to_string()
            } else {
                active_ids.join(", ")
            };
            out.push_str(&format!(
                "{}. **[{tc} / {t_s:.2}s]** — {} _(clips: `{clips_str}`)_\n",
                idx + 1,
                m.name.trim()
            ));
        }
        out
    }

    /// Formats all timeline markers as structured JSON for automated AI Agent review pipelines.
    pub fn export_review_pins_json(project: &Project) -> String {
        let mut markers = project.markers.clone();
        markers.sort_by_key(|m| m.time_us);
        let pins: Vec<serde_json::Value> = markers
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                let tc = Self::format_timecode(m.time_us, project.fps);
                let t_s = ((m.time_us as f64) / (MICROS_PER_SEC as f64) * 1000.0).round() / 1000.0;
                let active_clip_ids: Vec<&str> = project
                    .clips
                    .iter()
                    .filter(|c| m.time_us >= c.start_us && m.time_us < c.end_us())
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

    /// Formats `us` as SMPTE-style `HH:MM:SS:FF` for `fps`.
    pub fn format_timecode(us: Micros, fps: FrameRate) -> String {
        let clamped_us = us.max(0) as i128;
        let fps_num = fps.num.max(1) as i128;
        let fps_den = fps.den.max(1) as i128;
        let nominal_fps = ((fps_num as f64) / (fps_den as f64)).round().max(1.0) as u64;
        let denom = (MICROS_PER_SEC as i128) * fps_den;
        let total_frames = ((clamped_us * fps_num + denom / 2) / denom).max(0) as u64;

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

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::{ClipKind, Rgba};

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
}
