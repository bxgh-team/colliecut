//! Shared V1 atomic editing tool catalog, JSON schemas (MCP + OpenAI/DeepSeek), and executor.
//!
//! Single source of truth used by both external MCP clients (direct live timeline edits or
//! explicit `?draft=` sessions) and the internal `magic-agent` (always draft-isolated).

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use audio_engine::{
    apply_dialogue_ducking, decode_audio_48k_stereo, normalize_project_loudness,
};
use auto_planner::{AutoPlanner, MusicPref, apply_decision_to_project, build_scorer, parse_recipe};
use gpu_compositor::{GpuCompositor, LookId};
use image::ColorType;
use image::codecs::jpeg::JpegEncoder;
use media_analyzer::{
    ClipAnalysis, MusicAnalysis, analyze_clip, analyze_music, auto_reframe_project,
    file_fingerprint_hash, make_contact_sheet_with_grid, tag_media_file,
};
use media_engine::{
    DecodeBackend, ExportCodec, ExportQuality, generate_720p_proxy, needs_proxy, probe_media,
};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{
    AspectPreset, AssetId, CaptionFix, CaptionPreset, CaptionStyle, Clip, ClipEffects, ClipId,
    ClipKeyframes, ClipKind, ColorPipeline, DelogoMode, DelogoRegion, EasingKind, KeyframeChannel,
    LinkId, LogProfile, MarkerId, MarkerTint, MediaAsset, MediaKind, Project, ProjectHistory, Rgba,
    SpeedRamp, TrackId, TrackKind, Transition, TransitionKind, ZoomMode, ZoomMove,
    derive_caption_blocks, export_ass, export_edl, export_fcpxml, export_srt, parse_srt,
    save_project as save_project_file,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use speech_engine::{
    PluginCategory, TalkingHeadCutOptions, TranscriptCache, TtsProvider, TtsRequest, VadConfig,
    all_plugins, analyze_file_vad, default_plugins_dir, default_tts_output_path,
    plan_talking_head_cut, plugins_by_category, synthesize_tts, transcribe_file,
};
use thiserror::Error;
use timeline_engine::{
    ProjectExportConfig, TimelineDecoderPool, apply_self_critique_fixes,
    audit_project_visual_and_audio, export_project, render_resolved_offscreen_rgba,
};
use tracing::warn;

use crate::base64::encode_base64;
use crate::draft::DraftStore;
use crate::notes::{MediaNotesStore, NotesError};
use crate::storyboard::{StoryboardSpec, compile_storyboard_into_project};

const DEFAULT_IMAGE_DURATION_US: Micros = 5 * MICROS_PER_SEC;
const DEFAULT_TITLE_DURATION_US: Micros = 3 * MICROS_PER_SEC;
const DEFAULT_SOLID_DURATION_US: Micros = 3 * MICROS_PER_SEC;
const DEFAULT_TRANSITION_DURATION_US: Micros = 500_000;
const FRAME_PREVIEW_MAX_SIDE: u32 = 640;
const FRAME_JPEG_QUALITY: u8 = 80;
const MAX_TRACK_INDEX: usize = 32;
const MAX_IMPORT_WALK_DEPTH: usize = 8;
const MAX_TIMELINE_SECS: f64 = 86_400.0 * 365.0;

/// High-level editor instructions returned during MCP `initialize` and shared with `magic-agent`.
pub const SERVER_INSTRUCTIONS: &str = "CollieCut is an AI-native programmable video editing engine. \
Times are in seconds. Video tracks are V1, V2, ... (V1 is the bottom; higher tracks cover lower ones) \
and audio tracks are A1, A2, .... A video with sound is placed as a linked pair: moving, trimming, or \
deleting either affects both. Placing, moving, or trimming a clip, title, or solid over another on the \
same track overwrites what is underneath. For full multi-track edits with voiceover, GPU delogo, \
transitions, color grading, BGM ducking, and karaoke captions, prefer apply_storyboard (declarative \
storyboard.json compiler with guaranteed zero voiceover overlap). Use look_at_media with grid=true \
to inspect clips with a 0.1 normalized UV coordinate grid for exact Delogo and title placement, \
get_frame to inspect the rendered timeline, visual_critique to verify quality, and export_video \
to deliver MP4 or WAV.";

/// Errors returned internally by tool handlers and [`DraftStore`].
#[derive(Debug, Error)]
pub enum McpToolError {
    #[error("missing required argument '{0}'")]
    MissingArg(&'static str),

    #[error("invalid argument '{name}': {message}")]
    InvalidArg { name: &'static str, message: String },

    #[error("draft session '{0}' not found")]
    DraftNotFound(String),

    #[error("asset '{0}' not found")]
    AssetNotFound(String),

    #[error("clip '{0}' not found")]
    ClipNotFound(String),

    #[error("operation failed: {0}")]
    OperationFailed(String),

    #[error("notes store error: {0}")]
    Notes(#[from] NotesError),
}

/// Live external MCP agent presence event consumed by `app-egui`'s multi-cursor overlay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPresenceEvent {
    pub seq: u64,
    pub agent_name: String,
    pub tool_name: String,
    pub clip_id: Option<ClipId>,
    pub time_us: Option<Micros>,
    pub timestamp_ms: u64,
}

/// Playback transport command requested by an external MCP agent (`playback` tool).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackCommand {
    Play,
    Pause,
    Seek(Micros),
}

/// Snapshot of the latest or active video/audio export job (`export_status` tool).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportJobStatus {
    pub state: String,
    pub progress: f32,
    pub output_path: Option<String>,
    pub error: Option<String>,
    pub frames_written: u64,
    pub output_bytes: u64,
}

impl Default for ExportJobStatus {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            progress: 0.0,
            output_path: None,
            error: None,
            frames_written: 0,
            output_bytes: 0,
        }
    }
}

/// Shared mutable host state synchronized across GUI, MCP server, and Magic agent.
pub struct HostState {
    pub history: ProjectHistory,
    pub playhead_us: Micros,
    pub decode_backend: DecodeBackend,
    pub notes: MediaNotesStore,
    pub drafts: DraftStore,
    pub cache_dir: Option<PathBuf>,
    pub project_path: Option<PathBuf>,
    pub playback_commands: Vec<PlaybackCommand>,
    pub export_status: ExportJobStatus,
    pub presence_events: Vec<AgentPresenceEvent>,
    pub next_presence_seq: u64,
    pub last_client_name: Option<String>,
}

/// Thread-safe handle to CollieCut's live project, playhead, SQLite visual notes, and draft store.
#[derive(Clone)]
pub struct SharedProjectHost {
    inner: Arc<Mutex<HostState>>,
}

impl SharedProjectHost {
    /// Creates a new shared host wrapping `project` and `notes`.
    pub fn new(project: Project, notes: MediaNotesStore) -> Self {
        Self::with_history(ProjectHistory::new(project), notes)
    }

    /// Creates a new shared host from an existing [`ProjectHistory`] and [`MediaNotesStore`].
    pub fn with_history(history: ProjectHistory, notes: MediaNotesStore) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HostState {
                history,
                playhead_us: 0,
                decode_backend: DecodeBackend::Auto,
                notes,
                drafts: DraftStore::new(),
                cache_dir: None,
                project_path: None,
                playback_commands: Vec::new(),
                export_status: ExportJobStatus::default(),
                presence_events: Vec::new(),
                next_presence_seq: 1,
                last_client_name: None,
            })),
        }
    }

    /// Creates a shared host backed by an in-memory SQLite notes database.
    pub fn in_memory(project: Project) -> Result<Self, NotesError> {
        Ok(Self::new(project, MediaNotesStore::open_in_memory()?))
    }

    /// Acquires the host state mutex (recovering cleanly from lock poison if needed).
    pub fn state(&self) -> MutexGuard<'_, HostState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Overrides the `media-analyzer` disk cache directory (useful for isolated tests).
    pub fn set_cache_dir(&self, dir: Option<PathBuf>) {
        self.state().cache_dir = dir;
    }

    /// Updates the active on-disk project file path used by `save_project`.
    pub fn set_project_path(&self, path: Option<PathBuf>) {
        self.state().project_path = path;
    }

    /// Returns the active on-disk project file path, if known.
    pub fn project_path(&self) -> Option<PathBuf> {
        self.state().project_path.clone()
    }

    /// Queues a playback transport command from MCP `playback` for the GUI player to execute.
    pub fn push_playback_command(&self, cmd: PlaybackCommand) {
        let mut guard = self.state();
        if let PlaybackCommand::Seek(t) = cmd {
            guard.playhead_us = t.max(0);
        }
        guard.playback_commands.push(cmd);
    }

    /// Drains all queued MCP playback commands in FIFO order.
    pub fn drain_playback_commands(&self) -> Vec<PlaybackCommand> {
        std::mem::take(&mut self.state().playback_commands)
    }

    /// Returns the latest export job status snapshot.
    pub fn export_status(&self) -> ExportJobStatus {
        self.state().export_status.clone()
    }

    /// Updates the latest export job status snapshot.
    pub fn set_export_status(&self, status: ExportJobStatus) {
        self.state().export_status = status;
    }

    /// Records the most recently connected MCP client's display name (from `initialize`).
    pub fn set_last_client_name(&self, name: impl Into<String>) {
        let trimmed = name.into().trim().to_string();
        if !trimmed.is_empty() {
            self.state().last_client_name = Some(trimmed);
        }
    }

    /// Returns the most recently connected MCP client's display name, if any.
    pub fn last_client_name(&self) -> Option<String> {
        self.state().last_client_name.clone()
    }

    /// Appends a live external-agent presence event into a bounded 64-entry ring buffer.
    pub fn record_agent_presence(
        &self,
        agent_name: impl Into<String>,
        tool_name: impl Into<String>,
        clip_id: Option<ClipId>,
        time_us: Option<Micros>,
    ) {
        let mut guard = self.state();
        let seq = guard.next_presence_seq;
        guard.next_presence_seq = seq.saturating_add(1);
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        guard.presence_events.push(AgentPresenceEvent {
            seq,
            agent_name: agent_name.into(),
            tool_name: tool_name.into(),
            clip_id,
            time_us,
            timestamp_ms,
        });
        if guard.presence_events.len() > 64 {
            let overflow = guard.presence_events.len() - 64;
            guard.presence_events.drain(0..overflow);
        }
    }

    /// Returns all presence events strictly newer than `after_seq`.
    pub fn presence_events_since(&self, after_seq: u64) -> Vec<AgentPresenceEvent> {
        self.state()
            .presence_events
            .iter()
            .filter(|e| e.seq > after_seq)
            .cloned()
            .collect()
    }

    /// Updates the current playhead position in microseconds.
    pub fn set_playhead_us(&self, t_us: Micros) {
        self.state().playhead_us = t_us.max(0);
    }

    /// Returns the current playhead position in microseconds.
    pub fn playhead_us(&self) -> Micros {
        self.state().playhead_us
    }

    /// Sets the preferred FFmpeg decode backend (`Auto` / `Software` / hardware).
    pub fn set_decode_backend(&self, backend: DecodeBackend) {
        self.state().decode_backend = backend;
    }

    /// Returns a cheap `Arc<Project>` snapshot of the live project.
    pub fn project_snapshot(&self) -> Arc<Project> {
        Arc::clone(self.state().history.current())
    }

    /// Returns a cheap `Arc<Project>` snapshot of an active draft session, if present.
    pub fn draft_project_snapshot(&self, token: &str) -> Option<Arc<Project>> {
        self.state()
            .drafts
            .get(token)
            .map(|entry| Arc::clone(entry.history.current()))
    }

    /// Begins a new isolated draft cloned from the current live project.
    pub fn begin_draft(&self, token: Option<String>) -> String {
        let mut guard = self.state();
        let live = Arc::clone(guard.history.current());
        let rev = guard.history.current_revision();
        guard.drafts.begin_draft(token, &live, rev)
    }

    /// Commits a draft into the live [`ProjectHistory`] as 1 atomic Undo step.
    pub fn commit_draft(&self, token: &str, label: &str) -> Result<bool, McpToolError> {
        let mut guard = self.state();
        let HostState {
            history, drafts, ..
        } = &mut *guard;
        drafts.commit_draft(token, history, label)
    }

    /// Discards an active draft without modifying the live project.
    pub fn discard_draft(&self, token: &str) -> bool {
        self.state().drafts.discard_draft(token)
    }
}

/// Content item returned by a tool call (text JSON/message or base64-encoded image).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolContent {
    Text(String),
    Image { base64: String, mime_type: String },
}

impl ToolContent {
    /// Serializes this content item into the MCP `tools/call` wire format.
    pub fn to_mcp_json(&self) -> Value {
        match self {
            ToolContent::Text(text) => json!({
                "type": "text",
                "text": text,
            }),
            ToolContent::Image { base64, mime_type } => json!({
                "type": "image",
                "data": base64,
                "mimeType": mime_type,
            }),
        }
    }
}

/// Result returned by [`execute_tool`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResult {
    pub content: Vec<ToolContent>,
    pub is_error: bool,
}

impl ToolResult {
    /// Creates a successful plain-text tool result.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![ToolContent::Text(text.into())],
            is_error: false,
        }
    }

    /// Creates a successful JSON tool result serialized cleanly as text.
    pub fn json(value: &Value) -> Self {
        let rendered = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
        Self::text(rendered)
    }

    /// Creates an error tool result.
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            content: vec![ToolContent::Text(message.into())],
            is_error: true,
        }
    }

    /// Serializes this result into the MCP JSON-RPC `tools/call` result object.
    pub fn to_mcp_json(&self) -> Value {
        json!({
            "content": self.content.iter().map(ToolContent::to_mcp_json).collect::<Vec<_>>(),
            "isError": self.is_error,
        })
    }
}

/// Canonical schema definition for a single V1 editing tool.
#[derive(Debug, Clone)]
pub struct ToolDefinition {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub read_only: bool,
}

fn schema_obj(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

/// Returns the single source of truth catalog of all V1 CollieCut tools.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        // ---- Read / Inspect ----
        ToolDefinition {
            name: "get_project",
            title: "Get project",
            description: "Returns the sequence settings (width, height, fps, duration, playhead, in/out), tracks (V1..Vn, A1..An), all clips with timing/grade/transform/transition/audio/text details, and markers.",
            input_schema: schema_obj(json!({}), &[]),
            read_only: true,
        },
        ToolDefinition {
            name: "list_media",
            title: "List media",
            description: "Lists all imported media assets in the library with asset_id, name, kind, path, duration_s, width, height, fps, has_audio, and any saved AI visual notes.",
            input_schema: schema_obj(json!({}), &[]),
            read_only: true,
        },
        ToolDefinition {
            name: "search_media",
            title: "Search media",
            description: "Searches project media assets by filename and saved visual notes (supports English full-text and Chinese/CJK queries).",
            input_schema: schema_obj(
                json!({
                    "query": { "type": "string", "description": "Search keywords (English or Chinese)." },
                    "limit": { "type": "integer", "description": "Maximum results to return (default 20)." }
                }),
                &["query"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "analyze_media",
            title: "Analyze media",
            description: "Analyzes a video/photo for its top scored moments (sharpness, exposure, color, steadiness) or an audio file for BPM, beats, bar starts, and per-beat energy. Results are disk-cached.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Media asset ID from list_media." },
                    "moment_length": { "type": "number", "description": "Target moment length in seconds for video clips (default 2.0)." }
                }),
                &["asset_id"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "look_at_media",
            title: "Look at media",
            description: "Returns a JPEG preview of a photo or a timestamped 1-12 frame contact sheet of a video so you can inspect its visual content before editing. Pass grid=true to overlay a 0.1 normalized UV coordinate grid for exact Delogo/title placement.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Video or image asset ID." },
                    "frames": { "type": "integer", "description": "Number of evenly spaced frames for a video (default 6, max 12)." },
                    "times": {
                        "type": "array",
                        "items": { "type": "number" },
                        "description": "Optional explicit timestamps in seconds inside the video (max 12)."
                    },
                    "grid": {
                        "type": "boolean",
                        "description": "Overlay a 0.1-step normalized [0..1] UV coordinate grid with .2/.4/.6/.8 ticks for exact Delogo and title placement (default false)."
                    }
                }),
                &["asset_id"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "note_media",
            title: "Note media",
            description: "Saves concise AI visual notes for an asset in the local SQLite notes store (never modifying project JSON) so future list_media/search_media calls return what is in the clip.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Media asset ID." },
                    "notes": { "type": "string", "description": "Visual summary with timestamps, subject, setting, light, and best moments." }
                }),
                &["asset_id", "notes"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "get_frame",
            title: "Get frame",
            description: "Renders the composited timeline at a timestamp (default: playhead) at up to 640px on its longer side and returns it as a JPEG image.",
            input_schema: schema_obj(
                json!({
                    "time": { "type": "number", "description": "Timeline time in seconds (defaults to playhead)." }
                }),
                &[],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "list_looks",
            title: "List looks",
            description: "Lists all 8 built-in film looks supported by set_grade.",
            input_schema: schema_obj(json!({}), &[]),
            read_only: true,
        },
        // ---- Timeline Mutations ----
        ToolDefinition {
            name: "import_media",
            title: "Import media",
            description: "Imports video, audio, or image files (or directories of media files) into the project library.",
            input_schema: schema_obj(
                json!({
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Absolute paths to media files or folders."
                    },
                    "folder": {
                        "type": "string",
                        "description": "Optional Media Library folder name to assign imported assets into."
                    }
                }),
                &["paths"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_clip",
            title: "Add clip",
            description: "Places a library asset onto the timeline. Video with sound also places a linked audio clip on a free audio track.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Media asset ID." },
                    "track": { "type": "string", "description": "Track label such as V1, V2, A1, A2 (defaults to first unlocked compatible track)." },
                    "start": { "type": "number", "description": "Timeline start in seconds (defaults to end of target track)." },
                    "source_start": { "type": "number", "description": "Source start offset in seconds (default 0)." },
                    "duration": { "type": "number", "description": "Clip duration in seconds (defaults to remaining asset duration, or 5s for images)." }
                }),
                &["asset_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_title",
            title: "Add title",
            description: "Adds a text title clip on a video track.",
            input_schema: schema_obj(
                json!({
                    "text": { "type": "string", "description": "Title text content." },
                    "start": { "type": "number", "description": "Start time in seconds (default 0)." },
                    "duration": { "type": "number", "description": "Duration in seconds (default 3)." },
                    "track": { "type": "string", "description": "Video track label like V2 (defaults to a free video track)." },
                    "size": { "type": "number", "description": "Font size relative to 1080p frame (default 110)." },
                    "bold": { "type": "boolean", "description": "Bold weight (default true)." },
                    "x": { "type": "number", "description": "Normalized horizontal center 0..1 (default 0.5)." },
                    "y": { "type": "number", "description": "Normalized vertical center 0..1 (default 0.5)." }
                }),
                &["text"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_solid",
            title: "Add solid",
            description: "Adds a solid color matte clip onto a video track.",
            input_schema: schema_obj(
                json!({
                    "start": { "type": "number", "description": "Start time in seconds (default 0)." },
                    "duration": { "type": "number", "description": "Duration in seconds (default 3)." },
                    "track": { "type": "string", "description": "Video track label (defaults to a free video track)." },
                    "r": { "type": "number", "description": "Red channel 0..1." },
                    "g": { "type": "number", "description": "Green channel 0..1." },
                    "b": { "type": "number", "description": "Blue channel 0..1." },
                    "a": { "type": "number", "description": "Alpha channel 0..1 (default 1)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "move_clip",
            title: "Move clip",
            description: "Moves a clip (and any linked audio/video partner) to a new start time and optionally another track of the same kind.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "start": { "type": "number", "description": "New timeline start in seconds." },
                    "track": { "type": "string", "description": "Optional destination track label (V1..Vn or A1..An)." }
                }),
                &["clip_id", "start"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "trim_clip",
            title: "Trim clip",
            description: "Trims a clip's start and/or end edge on the timeline (along with any linked clip). Trimming the start edge shifts source_start accordingly.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "start": { "type": "number", "description": "Optional new start edge in seconds." },
                    "end": { "type": "number", "description": "Optional new end edge in seconds." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "split_clip",
            title: "Split clip",
            description: "Splits a clip (and any linked clip) into two pieces at a timeline timestamp.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "at": { "type": "number", "description": "Timeline timestamp in seconds inside the clip." }
                }),
                &["clip_id", "at"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "delete_clips",
            title: "Delete clips",
            description: "Deletes one or more clips (and linked partners). Set ripple=true to close gaps left behind.",
            input_schema: schema_obj(
                json!({
                    "clip_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Clip IDs to delete."
                    },
                    "ripple": { "type": "boolean", "description": "Close gaps on affected tracks (default false)." }
                }),
                &["clip_ids"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "detach_audio",
            title: "Detach audio",
            description: "Unlinks a video clip's linked audio clip (or extracts a standalone audio clip onto a free audio track).",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Video (or linked audio) clip ID." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_speed",
            title: "Set speed",
            description: "Changes playback speed of a clip (and linked partner) in [0.25, 4.0], keeping the same source span and adjusting duration.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "speed": { "type": "number", "description": "Playback speed multiplier 0.25..4.0 (1.0 is normal)." }
                }),
                &["clip_id", "speed"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_transform",
            title: "Set transform and zoom motion",
            description: "Adjusts scale, normalized pan (x, y), and optional animated zoom motion (in, in_out, out, or none) on a visual clip, or resets transform to identity.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Visual clip ID." },
                    "scale": { "type": "number", "description": "Uniform scale multiplier 0.1..10.0 (default 1.0)." },
                    "x": { "type": "number", "description": "Normalized horizontal offset -2..2 (default 0.0)." },
                    "y": { "type": "number", "description": "Normalized vertical offset -2..2 (default 0.0)." },
                    "zoom_mode": { "type": "string", "enum": ["in", "in_out", "out", "none"], "description": "Optional animated Ken Burns / push-in zoom mode." },
                    "zoom_smooth": { "type": "boolean", "description": "Use smoothstep easing for zoom motion (default true)." },
                    "reset": { "type": "boolean", "description": "Reset transform & zoom to identity." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_speed_ramp",
            title: "Set clip speed ramp",
            description: "Applies or clears a log-eased source-time speed ramp curve (hero_slowmo, ramp_in, or none) on a video/audio clip and its linked partner.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Video or audio clip ID." },
                    "preset": { "type": "string", "enum": ["hero_slowmo", "ramp_in", "none"], "description": "Preset curve or \"none\" to clear." },
                    "start_speed": { "type": "number", "description": "Starting speed multiplier (0.25..8.0)." },
                    "mid_speed": { "type": "number", "description": "Middle hold speed multiplier (0.25..4.0)." },
                    "end_speed": { "type": "number", "description": "Ending speed multiplier (0.25..8.0)." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "reverse_clip",
            title: "Reverse clip playback",
            description: "Toggles reverse playback on a video/audio clip (and any linked A/V partner).",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Video or audio clip ID." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "freeze_frame",
            title: "Insert freeze frame",
            description: "Splits a video clip at a timestamp and inserts a frozen-frame hold clip, shifting trailing clips cleanly.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Video clip ID." },
                    "at": { "type": "number", "description": "Timeline timestamp in seconds where the frame should freeze." },
                    "duration": { "type": "number", "description": "Freeze hold duration in seconds (default 2.0)." }
                }),
                &["clip_id", "at"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "normalize_loudness",
            title: "Normalize audio loudness (LUFS)",
            description: "Measures ITU-R BS.1770 integrated loudness (LUFS) on audio clips and normalizes them to target_lufs (default -14.0 LUFS), with optional BGM auto-ducking.",
            input_schema: schema_obj(
                json!({
                    "target_lufs": { "type": "number", "description": "Target integrated loudness in LUFS (default -14.0)." },
                    "duck_bgm_db": { "type": "number", "description": "Optional attenuation in dB (e.g. -14.0) to duck secondary BGM tracks under A1 dialogue." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_grade",
            title: "Set grade",
            description: "Applies a built-in film look and/or exposure (EV), contrast (1.0 = neutral), saturation (1.0 = neutral, 0.0 = B&W) to visual clips.",
            input_schema: schema_obj(
                json!({
                    "clip_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Visual clip IDs to grade."
                    },
                    "look": { "type": "string", "description": "Look name or ID from list_looks, or \"none\"." },
                    "exposure": { "type": "number", "description": "Exposure offset in EV stops (-4..4, 0 = neutral)." },
                    "contrast": { "type": "number", "description": "Contrast multiplier (0..3, 1.0 = neutral)." },
                    "saturation": { "type": "number", "description": "Saturation multiplier (0..3, 1.0 = neutral, 0.0 = mono)." },
                    "reset": { "type": "boolean", "description": "Clear grade back to neutral." }
                }),
                &["clip_ids"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_audio",
            title: "Set audio and fades",
            description: "Sets a clip's gain in dB (-60..12) and fade-in / fade-out durations in seconds. For a video clip with linked audio, gain_db also updates the linked audio clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "gain_db": { "type": "number", "description": "Audio gain in dB (-60..12)." },
                    "fade_in": { "type": "number", "description": "Fade-in duration in seconds." },
                    "fade_out": { "type": "number", "description": "Fade-out duration in seconds." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_transition",
            title: "Set transition",
            description: "Sets or removes an incoming transition at the start of a visual clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Incoming visual clip ID." },
                    "kind": { "type": "string", "enum": ["dissolve", "whip_pan", "zoom_blur", "none"], "description": "Transition type." },
                    "duration": { "type": "number", "description": "Transition duration in seconds (default 0.5)." }
                }),
                &["clip_id", "kind"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_track",
            title: "Add track",
            description: "Appends a new empty video or audio track.",
            input_schema: schema_obj(
                json!({
                    "kind": { "type": "string", "enum": ["video", "audio"], "description": "Track kind." }
                }),
                &["kind"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_sequence",
            title: "Set sequence",
            description: "Updates sequence resolution, aspect preset (16:9, 9:16, 1:1, 4:5), and/or frame rate.",
            input_schema: schema_obj(
                json!({
                    "width": { "type": "integer", "description": "Even pixel width (e.g. 1920, 1080, 3840)." },
                    "height": { "type": "integer", "description": "Even pixel height (e.g. 1080, 1920, 2160)." },
                    "fps": { "type": "number", "description": "Frame rate (e.g. 23.976, 24, 25, 29.97, 30, 50, 59.94, 60)." },
                    "aspect": { "type": "string", "enum": ["16:9", "9:16", "1:1", "4:5"], "description": "Standard aspect/resolution preset." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_marker",
            title: "Set marker",
            description: "Adds or removes a named timeline marker.",
            input_schema: schema_obj(
                json!({
                    "action": { "type": "string", "enum": ["add", "remove"], "description": "Add or remove a marker." },
                    "time": { "type": "number", "description": "Marker timestamp in seconds (defaults to playhead for add; removes nearest marker within 0.1s if marker_id omitted)." },
                    "name": { "type": "string", "description": "Marker label for add." },
                    "tint": { "type": "string", "enum": ["white", "yellow", "green", "blue", "purple", "red"], "description": "Marker color tint (default yellow)." },
                    "marker_id": { "type": "string", "description": "Marker ID for remove." }
                }),
                &["action"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_in_out",
            title: "Set In/Out range",
            description: "Sets or clears the timeline In and Out work-area range.",
            input_schema: schema_obj(
                json!({
                    "in": { "type": "number", "description": "In point in seconds." },
                    "out": { "type": "number", "description": "Out point in seconds." },
                    "clear": { "type": "boolean", "description": "Clear both In and Out points." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "history",
            title: "Undo or redo",
            description: "Undoes or redoes the previous edit step on the active timeline (or active draft).",
            input_schema: schema_obj(
                json!({
                    "action": { "type": "string", "enum": ["undo", "redo"], "description": "History action." }
                }),
                &["action"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "auto_edit",
            title: "Auto edit",
            description: "Analyzes the media library and deterministically builds a complete beat-synced rough cut (honoring optional English or Chinese request preferences such as duration, pace, look, aspect ratio, music, title, removing silences/fillers, and enabling captions).",
            input_schema: schema_obj(
                json!({
                    "request": { "type": "string", "description": "Optional natural-language editing instructions in English or Chinese." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "get_transcript",
            title: "Get or transcribe media speech",
            description: "Returns word-level speech transcript, sentences, and speech/silence spans for a media asset. Uses project transcripts, disk cache, sidecar .srt, local whisper-cli/whisperkit-cli, or optional supplied srt_text.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Media asset ID." },
                    "language": { "type": "string", "description": "Optional BCP-47/ISO language hint (e.g. \"zh\", \"en\", \"auto\")." },
                    "srt_text": { "type": "string", "description": "Optional raw SRT subtitle text to attach directly as this asset's word-level transcript." },
                    "include_vad": { "type": "boolean", "description": "Also compute pure-Rust PCM voice-activity speech/silence spans when available (default true)." }
                }),
                &["asset_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_captions",
            title: "Configure sequence captions",
            description: "Enables, hides, styles, or disables the transcript-derived sequence caption track, applies per-word typo fixes, or exports .srt / .ass subtitles.",
            input_schema: schema_obj(
                json!({
                    "enabled": { "type": "boolean", "description": "Enable or disable sequence captions." },
                    "hidden": { "type": "boolean", "description": "Hide or show the caption track without clearing settings." },
                    "preset": {
                        "type": "string",
                        "enum": ["default", "cinema_minimal", "viral_pop", "clean_box", "editorial_gold"],
                        "description": "Curated studio caption preset applied before any explicit field overrides."
                    },
                    "size": { "type": "number", "description": "Caption font size relative to 1080px short edge (28..140, default 64)." },
                    "y": { "type": "number", "description": "Normalized vertical center down the frame (0.08..0.94, default 0.78)." },
                    "highlight": { "type": "boolean", "description": "Highlight the currently spoken word (default true)." },
                    "text_color": { "type": "string", "description": "Hex color for normal caption text (e.g. \"#FFFFFF\")." },
                    "highlight_color": { "type": "string", "description": "Hex color for the currently spoken word (e.g. \"#FFD640\")." },
                    "outline": { "type": "boolean", "description": "Render dark outline around letters (default true)." },
                    "outline_color": { "type": "string", "description": "Hex color for glyph outline (e.g. \"#000000\")." },
                    "clip_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional list of specific clip IDs to enable captions on." },
                    "fix": {
                        "type": "object",
                        "description": "Optional per-word typo correction or deletion (empty text deletes the word).",
                        "properties": {
                            "asset_id": { "type": "string" },
                            "source_start_s": { "type": "number" },
                            "text": { "type": "string" },
                            "merged": { "type": "boolean" }
                        }
                    },
                    "export_srt_path": { "type": "string", "description": "Optional absolute destination path to write derived .srt subtitles." },
                    "export_ass_path": { "type": "string", "description": "Optional absolute destination path to write styled .ass subtitles." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "cut_silences",
            title: "Cut talking-head silences and fillers",
            description: "Automatically trims dead-air pauses and Chinese/English verbal fillers (um, uh, 嗯, 啊, 呃) from talking clips using transcripts or local PCM VAD, keeping linked video/audio synced and optionally enabling captions.",
            input_schema: schema_obj(
                json!({
                    "remove_silences": { "type": "boolean", "description": "Remove dead-air pauses longer than min_silence_s (default true)." },
                    "remove_fillers": { "type": "boolean", "description": "Remove verbal fillers when transcripts are present (default true)." },
                    "min_silence_s": { "type": "number", "description": "Minimum pause duration in seconds to remove (default 0.45)." },
                    "pad_s": { "type": "number", "description": "Natural breath padding kept around speech in seconds (default 0.08)." },
                    "enable_captions": { "type": "boolean", "description": "Also enable sequence captions after cutting (default false)." },
                    "keep_phrase": { "type": "string", "description": "Optional spoken phrase filter: keep only segments where this phrase is said." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "export_video",
            title: "Export video",
            description: "Renders and exports the timeline to an MP4 (H.264/HEVC) or WAV file.",
            input_schema: schema_obj(
                json!({
                    "output_path": { "type": "string", "description": "Absolute destination file path (.mp4 or .wav)." },
                    "codec": { "type": "string", "enum": ["h264", "hevc", "wav"], "description": "Output codec (default h264)." },
                    "quality": { "type": "string", "enum": ["high", "web"], "description": "Quality tier (default high)." },
                    "use_in_out": { "type": "boolean", "description": "Export only the active In/Out range when set (default false)." }
                }),
                &["output_path"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "export_status",
            title: "Get export status",
            description: "Returns the state, progress (0..1), output path, and error of the active or most recent export job.",
            input_schema: schema_obj(json!({}), &[]),
            read_only: true,
        },
        ToolDefinition {
            name: "download_media",
            title: "Download media from URL",
            description: "Downloads a remote media file (HTTP/HTTPS or file://) into the local cache and imports it into the project library with automatic local SceneTags.",
            input_schema: schema_obj(
                json!({
                    "url": { "type": "string", "description": "HTTP/HTTPS URL or file:// URI to download." },
                    "filename": { "type": "string", "description": "Optional filename override (e.g. \"bgm.mp3\")." },
                    "folder": { "type": "string", "description": "Optional Media Library folder name to assign the asset into." }
                }),
                &["url"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_title_style",
            title: "Style a text title clip",
            description: "Updates text content, font, bold weight, size, RGBA/hex color, and normalized x/y position on an existing text clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target text clip ID." },
                    "text": { "type": "string", "description": "Updated title text." },
                    "font_name": { "type": "string", "description": "Font family name." },
                    "bold": { "type": "boolean", "description": "Bold weight toggle." },
                    "size": { "type": "number", "description": "Point size relative to 1080p frame (12..400)." },
                    "color": { "type": "string", "description": "Hex color (#RRGGBB or #RRGGBBAA)." },
                    "x": { "type": "number", "description": "Normalized horizontal center (0..1)." },
                    "y": { "type": "number", "description": "Normalized vertical center (0..1)." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "duplicate_clip",
            title: "Duplicate clip(s)",
            description: "Duplicates one or more clips immediately after their bounding span, preserving linked audio pairs.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Single clip ID to duplicate." },
                    "clip_ids": { "type": "array", "items": { "type": "string" }, "description": "Multiple clip IDs to duplicate together." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_track",
            title: "Configure track flags",
            description: "Updates visibility (hidden), mute, solo, lock, or track gain_db on a video or audio track.",
            input_schema: schema_obj(
                json!({
                    "track_id": { "type": "string", "description": "Track UUID (or pass track label like \"V1\" / \"A2\")." },
                    "track": { "type": "string", "description": "Track label such as \"V1\", \"V2\", \"A1\", \"A2\"." },
                    "hidden": { "type": "boolean", "description": "Hide video track." },
                    "muted": { "type": "boolean", "description": "Mute audio track." },
                    "solo": { "type": "boolean", "description": "Solo audio track." },
                    "locked": { "type": "boolean", "description": "Lock track against edits." },
                    "gain_db": { "type": "number", "description": "Track gain in dB (-60..18)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_solid_color",
            title: "Set solid clip color",
            description: "Changes the fill color of an existing solid-color clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target solid clip ID." },
                    "color": { "type": "string", "description": "Hex color (#RRGGBB or #RRGGBBAA)." }
                }),
                &["clip_id", "color"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "playback",
            title: "Control playback transport",
            description: "Controls CollieCut's live player: play, pause, or seek to a timestamp in seconds.",
            input_schema: schema_obj(
                json!({
                    "action": { "type": "string", "enum": ["play", "pause", "seek"], "description": "Transport command." },
                    "time": { "type": "number", "description": "Target timestamp in seconds (required when action is \"seek\")." }
                }),
                &["action"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "save_project",
            title: "Save project file",
            description: "Saves the project to disk as a .colliecut JSON file at the given path (or the currently active project path).",
            input_schema: schema_obj(
                json!({
                    "path": { "type": "string", "description": "Optional target .colliecut file path." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "delete_markers",
            title: "Delete timeline markers",
            description: "Deletes timeline markers by explicit IDs, time range (start_s..end_s), or all markers when all=true.",
            input_schema: schema_obj(
                json!({
                    "marker_ids": { "type": "array", "items": { "type": "string" }, "description": "Specific marker IDs to delete." },
                    "start_s": { "type": "number", "description": "Inclusive range start in seconds." },
                    "end_s": { "type": "number", "description": "Inclusive range end in seconds." },
                    "all": { "type": "boolean", "description": "Delete all markers when true." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_keyframes",
            title: "Set Bezier keyframes",
            description: "Sets or clears multi-point Bezier keyframe curves on a clip for scale, x, y, rotation_deg, opacity, or volume_db.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target clip ID." },
                    "channel": { "type": "string", "enum": ["scale", "x", "y", "rotation_deg", "opacity", "volume_db"], "description": "Animated parameter channel." },
                    "points": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "time_s": { "type": "number" },
                                "value": { "type": "number" },
                                "easing": { "type": "string", "enum": ["linear", "hold", "ease_in", "ease_out", "ease_in_out"] }
                            },
                            "required": ["time_s", "value"]
                        },
                        "description": "Keyframe points in clip-local seconds."
                    },
                    "clear": { "type": "boolean", "description": "Clear the channel (or all channels when channel is omitted)." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_effects",
            title: "Configure WGSL GPU effects & Delogo",
            description: "Configures creative WGSL GPU effects on a visual clip: rotation_deg, vignette, film_grain, corner_radius (rounded PiP), Chroma Key green/blue screen matting, and real-time GPU watermark/logo removal (delogo).",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target visual clip ID." },
                    "rotation_deg": { "type": "number", "description": "Rotation angle in degrees." },
                    "vignette": { "type": "number", "description": "Vignette strength (0..1)." },
                    "film_grain": { "type": "number", "description": "Film grain strength (0..1)." },
                    "corner_radius": { "type": "number", "description": "Rounded PiP corner radius (0..0.5)." },
                    "chroma_key_enabled": { "type": "boolean", "description": "Enable green/blue screen chroma key." },
                    "chroma_key_color": { "type": "string", "description": "Key color hex (#RRGGBB, default #00B140)." },
                    "chroma_key_tolerance": { "type": "number", "description": "Key tolerance (0.02..0.8)." },
                    "chroma_key_softness": { "type": "number", "description": "Edge softness (0.01..0.4)." },
                    "delogo": {
                        "type": "object",
                        "description": "Real-time GPU watermark/logo removal region in normalized source UV coordinates [0..1].",
                        "properties": {
                            "enabled": { "type": "boolean", "description": "Set false to remove delogo." },
                            "x": { "type": "number", "description": "Left edge in [0..1]." },
                            "y": { "type": "number", "description": "Top edge in [0..1]." },
                            "w": { "type": "number", "description": "Width in (0..1]." },
                            "h": { "type": "number", "description": "Height in (0..1]." },
                            "feather": { "type": "number", "description": "Edge feather in [0.001..0.08] (default 0.012)." },
                            "mode": { "type": "string", "enum": ["edge_inpaint", "soft_blur", "mosaic"], "description": "Removal mode (default edge_inpaint)." }
                        }
                    },
                    "delogos": {
                        "type": "array",
                        "maxItems": 4,
                        "description": "Up to 4 simultaneous real-time GPU watermark/logo removal regions in normalized source UV coordinates [0..1]. Pass [] to clear all delogo regions.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "x": { "type": "number", "description": "Left edge in [0..1]." },
                                "y": { "type": "number", "description": "Top edge in [0..1]." },
                                "w": { "type": "number", "description": "Width in (0..1]." },
                                "h": { "type": "number", "description": "Height in (0..1]." },
                                "feather": { "type": "number", "description": "Edge feather in [0.001..0.08] (default 0.012)." },
                                "mode": { "type": "string", "enum": ["edge_inpaint", "soft_blur", "mosaic"], "description": "Removal mode (default edge_inpaint)." }
                            },
                            "required": ["x", "y", "w", "h"]
                        }
                    },
                    "delogo_enabled": { "type": "boolean", "description": "Shorthand toggle for GPU delogo." },
                    "delogo_x": { "type": "number", "description": "Shorthand delogo left edge [0..1]." },
                    "delogo_y": { "type": "number", "description": "Shorthand delogo top edge [0..1]." },
                    "delogo_w": { "type": "number", "description": "Shorthand delogo width (0..1]." },
                    "delogo_h": { "type": "number", "description": "Shorthand delogo height (0..1]." },
                    "delogo_feather": { "type": "number", "description": "Shorthand delogo feather [0.001..0.08]." },
                    "delogo_mode": { "type": "string", "enum": ["edge_inpaint", "soft_blur", "mosaic"], "description": "Shorthand delogo mode." },
                    "clear": { "type": "boolean", "description": "Reset all creative effects on this clip." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_lut",
            title: "Configure Log IDT & .cube 3D LUT",
            description: "Sets a camera Log-to-Rec.709 profile (apple_log, sony_slog3, dji_dlog_m) and/or external .cube 3D LUT file with blend intensity on a visual clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target visual clip ID." },
                    "log_profile": { "type": "string", "enum": ["none", "apple_log", "sony_slog3", "dji_dlog_m"], "description": "Camera Log input profile." },
                    "custom_lut_path": { "type": "string", "description": "Path to external .cube 3D LUT file (empty to clear)." },
                    "lut_intensity": { "type": "number", "description": "3D LUT blend intensity (0..1)." },
                    "clear": { "type": "boolean", "description": "Clear custom LUT and Log profile." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "export_interchange",
            title: "Export FCPXML or CMX 3600 EDL",
            description: "Exports the active timeline as FCPXML v1.10 or CMX 3600 EDL for seamless handoff into DaVinci Resolve, Final Cut Pro, or Premiere Pro.",
            input_schema: schema_obj(
                json!({
                    "format": { "type": "string", "enum": ["fcpxml", "edl"], "description": "Interchange format (fcpxml or edl)." },
                    "output_path": { "type": "string", "description": "Destination file path (.fcpxml or .edl)." }
                }),
                &["format", "output_path"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "generate_proxies",
            title: "Generate 720p editing proxies",
            description: "Generates cached 720p H.264 editing proxies for high-resolution (>720p) video assets so live multi-track playback stays 60fps while export always uses original masters.",
            input_schema: schema_obj(
                json!({
                    "asset_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional specific asset IDs (default: all >720p video assets)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "visual_critique",
            title: "Visual & Audio Self-Critique Loop",
            description: "Renders sampled GPU frames across the timeline to audit black frames, exposure extremes, timeline gaps, vertical title/caption overflow, and LUFS loudness; optionally auto-fixes detected issues.",
            input_schema: schema_obj(
                json!({
                    "auto_fix": { "type": "boolean", "description": "Automatically repair fixable visual/audio issues (default false)." },
                    "samples": { "type": "integer", "description": "Number of timeline frames to audit (1..16, default 6)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "auto_reframe",
            title: "Smart Subject-Tracking Auto-Reframe",
            description: "Reframes the timeline to 9:16, 16:9, 1:1, or 4:5 by tracking visual subject saliency and generating smooth Bezier X/Y pan keyframes plus safe-zone title & caption sizing.",
            input_schema: schema_obj(
                json!({
                    "aspect": { "type": "string", "enum": ["9:16", "16:9", "1:1", "4:5"], "description": "Target aspect ratio preset." },
                    "track_subject": { "type": "boolean", "description": "Track visual subject saliency into smooth Bezier keyframes (default true)." }
                }),
                &["aspect"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "multi_agent_studio",
            title: "Multi-Agent Studio 5-Role Pipeline",
            description: "Runs CollieCut's 5-specialist Multi-Agent Studio (Director, Colorist, Captionist, Mixer, VisualCritic) with live AgentPresence cursors and before/after Visual Self-Critique scoring.",
            input_schema: schema_obj(
                json!({
                    "brief": { "type": "string", "description": "Creative direction / editing brief (bilingual ZH/EN)." },
                    "aspect": { "type": "string", "enum": ["9:16", "16:9", "1:1", "4:5"], "description": "Optional target aspect ratio for Smart Auto-Reframe." },
                    "auto_fix": { "type": "boolean", "description": "Let VisualCritic automatically repair detected issues (default true)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "generate_tts",
            title: "Generate Text-to-Speech voiceover",
            description: "Synthesizes a 48kHz stereo WAV voiceover from text (using free offline local OS voices or an OpenAI-compatible /v1/audio/speech API), imports it into the timeline, attaches word-timed karaoke captions, and optionally auto-ducks overlapping BGM.",
            input_schema: schema_obj(
                json!({
                    "text": { "type": "string", "description": "Voiceover script text (Chinese, English, or mixed)." },
                    "voice": { "type": "string", "description": "Voice name (e.g. 'auto', 'Tingting', 'Samantha', 'nova'). Defaults to 'auto'." },
                    "speed": { "type": "number", "description": "Speaking rate multiplier in [0.5, 2.0] (default 1.0)." },
                    "provider": { "type": "string", "enum": ["edge_neural", "aliyun_dashscope", "local_neural", "openai_compat", "local_system", "local", "custom_plugin"], "description": "TTS engine plugin ('custom_plugin' for installed SOTA open-source plugins like qwen3_tts_mlx / kokoro_tts_mlx / cosyvoice_local / indextts2_local / fish_speech_local, or built-in 'edge_neural' / 'aliyun_dashscope' / 'local_neural' / 'openai_compat' / 'local_system')." },
                    "plugin_id": { "type": "string", "description": "Plugin ID from list_plugins when provider='custom_plugin' (e.g. 'qwen3_tts_mlx', 'kokoro_tts_mlx', 'cosyvoice_local', 'indextts2_local', 'fish_speech_local')." },
                    "instruct": { "type": "string", "description": "Optional natural-language emotion/style prompt (e.g. '充满活力的商业广告男声，节奏明快') for expressive models like Qwen3-TTS / CosyVoice / IndexTTS2." },
                    "reference_audio": { "type": "string", "description": "Optional path to a 3-10s reference audio clip for zero-shot voice cloning plugins." },
                    "start": { "type": "number", "description": "Timeline insertion time in seconds (defaults to current playhead)." },
                    "track": { "type": "string", "description": "Optional audio track label (e.g. A1, A2)." },
                    "enable_captions": { "type": "boolean", "description": "Enable dynamic karaoke captions from generated voiceover (default true)." },
                    "duck_bgm": { "type": "boolean", "description": "Auto-duck overlapping BGM clips by -9 dB (default true)." },
                    "base_url": { "type": "string", "description": "Optional API base URL for cloud providers." },
                    "api_key": { "type": "string", "description": "Optional Bearer API key (falls back to DASHSCOPE_API_KEY / OPENAI_API_KEY)." },
                    "model": { "type": "string", "description": "Optional TTS model name (e.g. 'cosyvoice-v2', 'tts-1')." }
                }),
                &["text"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "list_plugins",
            title: "List TTS & Delogo plugins",
            description: "Lists all built-in and user-installed TTS (Text-to-Speech) and Delogo (Watermark Removal) plugins along with availability, voices, and the user plugins directory.",
            input_schema: schema_obj(
                json!({
                    "category": { "type": "string", "enum": ["tts", "delogo"], "description": "Optional plugin category filter." }
                }),
                &[],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "apply_storyboard",
            title: "Compile declarative storyboard.json into timeline",
            description: "Compiles a declarative storyboard JSON (either inline via 'storyboard' or on disk via 'storyboard_path') into a complete multi-track timeline with voiceover-first zero-overlap timing, GPU Delogo, color grading, transitions, titles, BGM ducking, karaoke captions, and -14 LUFS loudness normalization in 1 atomic Undo step.",
            input_schema: schema_obj(
                json!({
                    "storyboard": {
                        "type": "object",
                        "description": "Inline StoryboardSpec JSON object with name, aspect, fps, look, tts, bgm, captions, normalize_lufs, duck_bgm_db, and beats[]."
                    },
                    "storyboard_path": {
                        "type": "string",
                        "description": "Absolute path to a storyboard.json file on disk (relative media paths inside the JSON resolve against this file's directory)."
                    }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "inspect_at",
            title: "Inspect all active layers, captions & markers at an exact timestamp",
            description: "Returns every active video/audio clip, transform, fit_mode, effects, source timestamp, active chapter marker, and active caption covering 'time_s'. Use this before 'patch_clip' when the user asks to modify a specific timestamp.",
            input_schema: schema_obj(
                json!({
                    "time_s": { "type": "number", "description": "Timeline timestamp in seconds to inspect." },
                    "render_frame": { "type": "boolean", "description": "When true, also renders the exact WYSIWYG composited JPEG frame at time_s." }
                }),
                &["time_s"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "patch_clip",
            title: "Surgically patch a single clip by clip_id or (time_s, track)",
            description: "Atomically updates only the specified properties (scale, x, y, zoom, fit_mode, blur_radius, corner_radius, source_start_s, start_s, duration_s, speed, gain_db, captioned, transition_in, delogos) on one clip without rebuilding unaffected beats, and seeks any open CollieCut GUI window to that timestamp.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target clip ID (optional if time_s is given)." },
                    "time_s": { "type": "number", "description": "Timeline timestamp in seconds used to select the clip on 'track' (defaults to V1)." },
                    "track": { "type": "string", "description": "Track selector such as V1, V2, A2, A4 (used with time_s)." },
                    "scale": { "type": "number" },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "zoom": { "type": "string", "enum": ["in", "out", "in_out", "none"] },
                    "fit_mode": { "type": "string", "enum": ["fit", "fill", "contain_blurred_bg"] },
                    "blur_radius": { "type": "number" },
                    "corner_radius": { "type": "number" },
                    "vignette": { "type": "number" },
                    "film_grain": { "type": "number" },
                    "rotation_deg": { "type": "number" },
                    "source_start_s": { "type": "number" },
                    "start_s": { "type": "number" },
                    "duration_s": { "type": "number" },
                    "speed": { "type": "number" },
                    "gain_db": { "type": "number" },
                    "fade_in_s": { "type": "number" },
                    "fade_out_s": { "type": "number" },
                    "captioned": { "type": "boolean" },
                    "opacity": { "type": "number" },
                    "transition_in": { "type": "string", "enum": ["dissolve", "whip_pan", "zoom_blur", "none"] },
                    "transition_duration_s": { "type": "number" },
                    "note": { "type": "string", "description": "Short note displayed in the live review GUI banner." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "preview_range",
            title: "Fast localized MP4 export for a short [start_s, end_s] range",
            description: "Renders only the requested [start_s, end_s] slice of the timeline to a fast preview MP4 so edits at a specific second can be verified in 2-3 seconds without full-timeline export.",
            input_schema: schema_obj(
                json!({
                    "start_s": { "type": "number", "description": "Range start in seconds." },
                    "end_s": { "type": "number", "description": "Range end in seconds." },
                    "output_path": { "type": "string", "description": "Output MP4 file path." },
                    "quality": { "type": "string", "enum": ["high", "web"], "description": "Encoding quality preset (default web for fastest preview)." }
                }),
                &["start_s", "end_s", "output_path"],
            ),
            read_only: true,
        },
        // ---- Explicit Draft Session Tools (External MCP Clients) ----
        ToolDefinition {
            name: "begin_draft",
            title: "Begin draft session",
            description: "Starts an isolated draft timeline cloned from the live project. Pass the returned draft_token via ?draft=<token> so edits stay isolated until commit_draft.",
            input_schema: schema_obj(
                json!({
                    "token": { "type": "string", "description": "Optional custom draft token." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "commit_draft",
            title: "Commit draft session",
            description: "Commits an isolated draft session into the live timeline as 1 atomic Undo step.",
            input_schema: schema_obj(
                json!({
                    "token": { "type": "string", "description": "Draft token from begin_draft." },
                    "label": { "type": "string", "description": "Undo step label (default \"MCP draft\")." }
                }),
                &["token"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "discard_draft",
            title: "Discard draft session",
            description: "Discards an isolated draft session without modifying the live timeline.",
            input_schema: schema_obj(
                json!({
                    "token": { "type": "string", "description": "Draft token from begin_draft." }
                }),
                &["token"],
            ),
            read_only: false,
        },
    ]
}

/// Exports the tool catalog in MCP `tools/list` JSON format.
pub fn tool_definitions_mcp() -> Vec<Value> {
    tool_definitions()
        .into_iter()
        .map(|def| {
            json!({
                "name": def.name,
                "title": def.title,
                "description": def.description,
                "inputSchema": def.input_schema,
                "annotations": {
                    "readOnlyHint": def.read_only,
                    "destructiveHint": false,
                    "openWorldHint": false,
                },
            })
        })
        .collect()
}

/// Exports the tool catalog in OpenAI / DeepSeek function-calling JSON format.
///
/// Omits explicit external draft-session tools (`begin_draft`/`commit_draft`/`discard_draft`)
/// because `magic-agent` runs inside its own managed draft automatically, and omits vision tools
/// (`look_at_media`, `get_frame`) when `include_vision_tools == false` for text-only fallback.
pub fn tool_definitions_openai(include_vision_tools: bool) -> Vec<Value> {
    tool_definitions()
        .into_iter()
        .filter(|def| {
            !matches!(def.name, "begin_draft" | "commit_draft" | "discard_draft")
                && (include_vision_tools || !matches!(def.name, "look_at_media" | "get_frame"))
        })
        .map(|def| {
            json!({
                "type": "function",
                "function": {
                    "name": def.name,
                    "description": def.description,
                    "parameters": def.input_schema,
                }
            })
        })
        .collect()
}

/// Executes any V1 CollieCut tool against either the live [`ProjectHistory`] (`draft_token = None`)
/// or an isolated draft inside [`DraftStore`] (`draft_token = Some(token)`).
pub fn execute_tool(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    name: &str,
    args: &Value,
) -> ToolResult {
    let outcome = match name {
        "get_project" => tool_get_project(host, draft_token),
        "list_media" => tool_list_media(host, draft_token),
        "search_media" => tool_search_media(host, draft_token, args),
        "analyze_media" => tool_analyze_media(host, draft_token, args),
        "look_at_media" => tool_look_at_media(host, draft_token, args),
        "note_media" => tool_note_media(host, draft_token, args),
        "get_frame" => tool_get_frame(host, draft_token, args),
        "list_looks" => Ok(tool_list_looks()),
        "import_media" => tool_import_media(host, draft_token, args),
        "add_clip" => tool_add_clip(host, draft_token, args),
        "add_title" => tool_add_title(host, draft_token, args),
        "add_solid" => tool_add_solid(host, draft_token, args),
        "move_clip" => tool_move_clip(host, draft_token, args),
        "trim_clip" => tool_trim_clip(host, draft_token, args),
        "split_clip" => tool_split_clip(host, draft_token, args),
        "delete_clips" => tool_delete_clips(host, draft_token, args),
        "detach_audio" => tool_detach_audio(host, draft_token, args),
        "set_speed" => tool_set_speed(host, draft_token, args),
        "set_speed_ramp" => tool_set_speed_ramp(host, draft_token, args),
        "reverse_clip" => tool_reverse_clip(host, draft_token, args),
        "freeze_frame" => tool_freeze_frame(host, draft_token, args),
        "normalize_loudness" => tool_normalize_loudness(host, draft_token, args),
        "set_transform" => tool_set_transform(host, draft_token, args),
        "set_grade" => tool_set_grade(host, draft_token, args),
        "set_audio" => tool_set_audio(host, draft_token, args),
        "set_transition" => tool_set_transition(host, draft_token, args),
        "add_track" => tool_add_track(host, draft_token, args),
        "set_sequence" => tool_set_sequence(host, draft_token, args),
        "set_marker" => tool_set_marker(host, draft_token, args),
        "set_in_out" => tool_set_in_out(host, draft_token, args),
        "history" => tool_history(host, draft_token, args),
        "auto_edit" => tool_auto_edit(host, draft_token, args),
        "get_transcript" => tool_get_transcript(host, draft_token, args),
        "set_captions" => tool_set_captions(host, draft_token, args),
        "cut_silences" => tool_cut_silences(host, draft_token, args),
        "export_video" | "export" => tool_export_video(host, draft_token, args),
        "export_status" => tool_export_status(host),
        "download_media" => tool_download_media(host, draft_token, args),
        "set_title_style" => tool_set_title_style(host, draft_token, args),
        "duplicate_clip" => tool_duplicate_clip(host, draft_token, args),
        "set_track" => tool_set_track(host, draft_token, args),
        "set_solid_color" => tool_set_solid_color(host, draft_token, args),
        "playback" => tool_playback(host, args),
        "save_project" => tool_save_project(host, draft_token, args),
        "delete_markers" => tool_delete_markers(host, draft_token, args),
        "set_keyframes" => tool_set_keyframes(host, draft_token, args),
        "set_effects" => tool_set_effects(host, draft_token, args),
        "set_lut" => tool_set_lut(host, draft_token, args),
        "export_interchange" => tool_export_interchange(host, draft_token, args),
        "generate_proxies" => tool_generate_proxies(host, draft_token, args),
        "visual_critique" => tool_visual_critique(host, draft_token, args),
        "auto_reframe" => tool_auto_reframe(host, draft_token, args),
        "multi_agent_studio" => tool_multi_agent_studio(host, draft_token, args),
        "generate_tts" => tool_generate_tts(host, draft_token, args),
        "list_plugins" => tool_list_plugins(args),
        "apply_storyboard" => tool_apply_storyboard(host, draft_token, args),
        "inspect_at" => tool_inspect_at(host, draft_token, args),
        "patch_clip" => tool_patch_clip(host, draft_token, args),
        "preview_range" => tool_preview_range(host, draft_token, args),
        "begin_draft" => tool_begin_draft(host, args),
        "commit_draft" => tool_commit_draft(host, draft_token, args),
        "discard_draft" => tool_discard_draft(host, draft_token, args),
        other => return ToolResult::error(format!("unknown tool '{other}'")),
    };

    match outcome {
        Ok(result) => result,
        Err(err) => ToolResult::error(err.to_string()),
    }
}

// =============================================================================
// Shared Helpers (Snapshot, Mutation, Arg Parsing, Track Resolution)
// =============================================================================

struct ActiveContext {
    project: Arc<Project>,
    playhead_us: Micros,
    decode_backend: DecodeBackend,
    cache_dir: Option<PathBuf>,
}

fn snapshot_active(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
) -> Result<ActiveContext, McpToolError> {
    let mut guard = host.state();
    let project = match draft_token {
        Some(tok) => {
            let entry = guard
                .drafts
                .get_mut(tok)
                .ok_or_else(|| McpToolError::DraftNotFound(tok.to_string()))?;
            entry.calls += 1;
            Arc::clone(entry.history.current())
        }
        None => Arc::clone(guard.history.current()),
    };
    Ok(ActiveContext {
        project,
        playhead_us: guard.playhead_us,
        decode_backend: guard.decode_backend,
        cache_dir: guard.cache_dir.clone(),
    })
}

fn mutate_active<R, F>(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    label: &str,
    f: F,
) -> Result<R, McpToolError>
where
    F: FnOnce(&mut Project, Micros) -> Result<(bool, R), McpToolError>,
{
    let mut guard = host.state();
    let playhead_us = guard.playhead_us;
    let history = match draft_token {
        Some(tok) => {
            let entry = guard
                .drafts
                .get_mut(tok)
                .ok_or_else(|| McpToolError::DraftNotFound(tok.to_string()))?;
            entry.calls += 1;
            &mut entry.history
        }
        None => &mut guard.history,
    };

    let mut next = (**history.current()).clone();
    let (changed, result) = f(&mut next, playhead_us)?;
    if changed {
        history.commit(next, label);
    }
    Ok(result)
}

#[inline]
fn us_to_secs(us: Micros) -> f64 {
    ((us as f64) / (MICROS_PER_SEC as f64) * 1_000_000.0).round() / 1_000_000.0
}

fn secs_to_us(name: &'static str, secs: f64) -> Result<Micros, McpToolError> {
    if !secs.is_finite() {
        return Err(McpToolError::InvalidArg {
            name,
            message: "must be a finite number".to_string(),
        });
    }
    if secs.abs() > MAX_TIMELINE_SECS {
        return Err(McpToolError::InvalidArg {
            name,
            message: format!("exceeds maximum allowed duration ({MAX_TIMELINE_SECS}s)"),
        });
    }
    Ok((secs * (MICROS_PER_SEC as f64)).round() as Micros)
}

fn non_neg_secs_to_us(name: &'static str, secs: f64) -> Result<Micros, McpToolError> {
    if !secs.is_finite() {
        return Err(McpToolError::InvalidArg {
            name,
            message: "must be a finite number".to_string(),
        });
    }
    if secs < 0.0 {
        return Err(McpToolError::InvalidArg {
            name,
            message: "must be non-negative".to_string(),
        });
    }
    secs_to_us(name, secs)
}

fn req_str<'a>(args: &'a Value, name: &'static str) -> Result<&'a str, McpToolError> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or(McpToolError::MissingArg(name))
}

fn opt_str<'a>(args: &'a Value, name: &'static str) -> Result<Option<&'a str>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected string".to_string(),
            }),
    }
}

fn req_f64(args: &Value, name: &'static str) -> Result<f64, McpToolError> {
    let val = args
        .get(name)
        .and_then(Value::as_f64)
        .ok_or(McpToolError::MissingArg(name))?;
    if !val.is_finite() {
        return Err(McpToolError::InvalidArg {
            name,
            message: "must be a finite number".to_string(),
        });
    }
    Ok(val)
}

fn opt_f64(args: &Value, name: &'static str) -> Result<Option<f64>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let val = v.as_f64().ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected number".to_string(),
            })?;
            if !val.is_finite() {
                return Err(McpToolError::InvalidArg {
                    name,
                    message: "must be a finite number".to_string(),
                });
            }
            Ok(Some(val))
        }
    }
}

fn opt_bool(args: &Value, name: &'static str) -> Result<Option<bool>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_bool()
            .map(Some)
            .ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected boolean".to_string(),
            }),
    }
}

fn opt_u64(args: &Value, name: &'static str) -> Result<Option<u64>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected non-negative integer".to_string(),
            }),
    }
}

fn req_string_array(args: &Value, name: &'static str) -> Result<Vec<String>, McpToolError> {
    let arr = args
        .get(name)
        .and_then(Value::as_array)
        .ok_or(McpToolError::MissingArg(name))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| McpToolError::InvalidArg {
            name,
            message: "all items must be strings".to_string(),
        })?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn track_label(project: &Project, track_id: &TrackId) -> String {
    if let Some(i) = project.video_tracks.iter().position(|t| &t.id == track_id) {
        return format!("V{}", i + 1);
    }
    if let Some(i) = project.audio_tracks.iter().position(|t| &t.id == track_id) {
        return format!("A{}", i + 1);
    }
    track_id.as_str().to_string()
}

fn track_sort_key(project: &Project, track_id: &TrackId) -> (u8, usize) {
    if let Some(i) = project.video_tracks.iter().position(|t| &t.id == track_id) {
        return (0, i);
    }
    if let Some(i) = project.audio_tracks.iter().position(|t| &t.id == track_id) {
        return (1, i);
    }
    (2, usize::MAX)
}

fn resolve_track(
    project: &mut Project,
    spec: &str,
    expected_kind: TrackKind,
    auto_create: bool,
) -> Result<TrackId, McpToolError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "track",
            message: "track name cannot be empty".to_string(),
        });
    }

    // Allow passing an existing raw TrackId directly.
    let direct_id = TrackId::from_string(trimmed);
    if let Some(track) = project.track(&direct_id) {
        if track.kind != expected_kind {
            return Err(McpToolError::InvalidArg {
                name: "track",
                message: format!("track '{trimmed}' has wrong kind (expected {expected_kind:?})"),
            });
        }
        if track.locked {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &direct_id)
            )));
        }
        return Ok(direct_id);
    }

    let mut chars = trimmed.chars();
    let prefix = chars.next().unwrap();
    let kind = match prefix {
        'V' | 'v' => TrackKind::Video,
        'A' | 'a' => TrackKind::Audio,
        _ => {
            return Err(McpToolError::InvalidArg {
                name: "track",
                message: format!("invalid track label '{trimmed}' (use V1..Vn or A1..An)"),
            });
        }
    };
    if kind != expected_kind {
        return Err(McpToolError::InvalidArg {
            name: "track",
            message: format!("track '{trimmed}' is not a {expected_kind:?} track"),
        });
    }

    let num_str: String = chars.collect();
    let index_1based: usize = num_str.parse().map_err(|_| McpToolError::InvalidArg {
        name: "track",
        message: format!("invalid track index in '{trimmed}'"),
    })?;
    if index_1based == 0 || index_1based > MAX_TRACK_INDEX {
        return Err(McpToolError::InvalidArg {
            name: "track",
            message: format!("track index must be between 1 and {MAX_TRACK_INDEX}"),
        });
    }

    let idx = index_1based - 1;
    let current_len = project.tracks(kind).len();
    if idx >= current_len {
        if !auto_create {
            return Err(McpToolError::InvalidArg {
                name: "track",
                message: format!("track '{trimmed}' does not exist"),
            });
        }
        while project.tracks(kind).len() <= idx {
            project.add_track(kind);
        }
    }

    let track = &project.tracks(kind)[idx];
    if track.locked {
        return Err(McpToolError::OperationFailed(format!(
            "track '{trimmed}' is locked"
        )));
    }
    Ok(track.id.clone())
}

fn fps_as_f64(fps: FrameRate) -> f64 {
    if fps.den == 0 {
        0.0
    } else {
        ((f64::from(fps.num) / f64::from(fps.den)) * 1000.0).round() / 1000.0
    }
}

fn media_kind_str(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "video",
        MediaKind::Audio => "audio",
        MediaKind::Image => "image",
    }
}

fn clip_kind_str(kind: ClipKind) -> &'static str {
    match kind {
        ClipKind::Video => "video",
        ClipKind::Audio => "audio",
        ClipKind::Image => "image",
        ClipKind::Solid => "solid",
        ClipKind::Text => "text",
    }
}

fn marker_tint_str(tint: MarkerTint) -> &'static str {
    match tint {
        MarkerTint::White => "white",
        MarkerTint::Yellow => "yellow",
        MarkerTint::Green => "green",
        MarkerTint::Blue => "blue",
        MarkerTint::Purple => "purple",
        MarkerTint::Red => "red",
    }
}

fn parse_marker_tint(s: &str) -> Result<MarkerTint, McpToolError> {
    match s.trim().to_ascii_lowercase().as_str() {
        "white" => Ok(MarkerTint::White),
        "yellow" => Ok(MarkerTint::Yellow),
        "green" => Ok(MarkerTint::Green),
        "blue" => Ok(MarkerTint::Blue),
        "purple" => Ok(MarkerTint::Purple),
        "red" => Ok(MarkerTint::Red),
        other => Err(McpToolError::InvalidArg {
            name: "tint",
            message: format!("unknown tint '{other}'"),
        }),
    }
}

// =============================================================================
// Read / Inspect Tools
// =============================================================================

fn tool_get_project(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let p = &ctx.project;

    let mut tracks = Vec::with_capacity(p.video_tracks.len() + p.audio_tracks.len());
    for (i, t) in p.video_tracks.iter().enumerate() {
        tracks.push(json!({
            "label": format!("V{}", i + 1),
            "id": t.id.as_str(),
            "kind": "video",
            "hidden": t.hidden,
            "muted": t.muted,
            "solo": t.solo,
            "locked": t.locked,
            "gain_db": t.gain_db,
        }));
    }
    for (i, t) in p.audio_tracks.iter().enumerate() {
        tracks.push(json!({
            "label": format!("A{}", i + 1),
            "id": t.id.as_str(),
            "kind": "audio",
            "hidden": t.hidden,
            "muted": t.muted,
            "solo": t.solo,
            "locked": t.locked,
            "gain_db": t.gain_db,
        }));
    }

    let mut sorted_clips: Vec<&Clip> = p.clips.iter().collect();
    sorted_clips.sort_by_key(|c| (track_sort_key(p, &c.track_id), c.start_us));

    let clips: Vec<Value> = sorted_clips
        .into_iter()
        .map(|c| {
            let grade = c.grade.as_ref().map(|g| {
                json!({
                    "look": g.look,
                    "exposure": g.exposure,
                    "contrast": g.contrast,
                    "saturation": g.saturation,
                })
            });
            let transform = c.transform.as_ref().map(|t| {
                json!({
                    "scale": t.scale,
                    "x": t.x,
                    "y": t.y,
                    "zoom": t.zoom.map(|z| json!({
                        "mode": z.mode.as_str(),
                        "p1": z.p1,
                        "p2": z.p2,
                        "p3": z.p3,
                        "p4": z.p4,
                        "smooth": z.smooth,
                    })),
                })
            });
            let transition_in = c.transition_in.as_ref().map(|tr| {
                json!({
                    "kind": match tr.kind {
                        TransitionKind::CrossDissolve => "dissolve",
                        TransitionKind::WhipPan => "whip_pan",
                        TransitionKind::ZoomBlur => "zoom_blur",
                    },
                    "duration": us_to_secs(tr.duration_us),
                })
            });
            let text = (c.kind == ClipKind::Text).then(|| {
                json!({
                    "text": c.text.text,
                    "size": c.text.size,
                    "bold": c.text.bold,
                    "x": c.text.x,
                    "y": c.text.y,
                })
            });
            let color = (c.kind == ClipKind::Solid).then(|| {
                json!({
                    "r": c.color.r,
                    "g": c.color.g,
                    "b": c.color.b,
                    "a": c.color.a,
                })
            });

            json!({
                "clip_id": c.id.as_str(),
                "name": p.clip_name(c),
                "kind": clip_kind_str(c.kind),
                "track": track_label(p, &c.track_id),
                "track_id": c.track_id.as_str(),
                "asset_id": c.asset_id.as_ref().map(AssetId::as_str),
                "link_id": c.link_id.as_ref().map(LinkId::as_str),
                "start": us_to_secs(c.start_us),
                "end": us_to_secs(c.end_us()),
                "duration": us_to_secs(c.duration_us),
                "source_start": us_to_secs(c.source_start_us),
                "speed": c.clamped_speed(),
                "gain_db": c.gain_db,
                "fade_in": us_to_secs(c.fade_in_us),
                "fade_out": us_to_secs(c.fade_out_us),
                "grade": grade,
                "transform": transform,
                "transition_in": transition_in,
                "text": text,
                "color": color,
                "captioned": c.captioned,
                "reversed": c.reversed,
                "has_speed_ramp": c.speed_ramp.is_some(),
                "freeze_frame_s": c.freeze_frame_us.map(us_to_secs),
            })
        })
        .collect();

    let markers: Vec<Value> = p
        .markers
        .iter()
        .map(|m| {
            json!({
                "marker_id": m.id.as_str(),
                "time": us_to_secs(m.time_us),
                "name": m.name,
                "tint": marker_tint_str(m.tint),
            })
        })
        .collect();

    let captions_info = p.captions.as_ref().map(|tr| {
        let blocks = derive_caption_blocks(p);
        json!({
            "enabled": true,
            "hidden": tr.hidden,
            "block_count": blocks.len(),
            "style": {
                "size": tr.style.size,
                "y": tr.style.y,
                "highlight": tr.style.highlight,
                "outline": tr.style.outline,
            }
        })
    });

    Ok(ToolResult::json(&json!({
        "name": p.name,
        "sequence": {
            "width": p.width,
            "height": p.height,
            "fps": fps_as_f64(p.fps),
            "fps_num": p.fps.num,
            "fps_den": p.fps.den,
            "duration_s": us_to_secs(p.duration_us()),
            "playhead_s": us_to_secs(ctx.playhead_us),
            "in_s": p.in_point_us.map(us_to_secs),
            "out_s": p.out_point_us.map(us_to_secs),
        },
        "tracks": tracks,
        "clips": clips,
        "markers": markers,
        "captions": captions_info,
    })))
}

fn tool_list_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let keys: Vec<String> = ctx
        .project
        .assets
        .iter()
        .map(|a| file_fingerprint_hash(Path::new(&a.path)))
        .collect();

    let notes_by_idx: Vec<Option<String>> = {
        let guard = host.state();
        let mut out = Vec::with_capacity(keys.len());
        for key in &keys {
            out.push(guard.notes.get_note_by_key(key)?);
        }
        out
    };

    let assets: Vec<Value> = ctx
        .project
        .assets
        .iter()
        .zip(notes_by_idx)
        .map(|(a, note)| {
            json!({
                "asset_id": a.id.as_str(),
                "name": a.name,
                "kind": media_kind_str(a.kind),
                "path": a.path,
                "duration_s": us_to_secs(a.duration_us),
                "width": a.width,
                "height": a.height,
                "fps": fps_as_f64(a.fps),
                "has_audio": a.has_audio,
                "notes": note,
            })
        })
        .collect();

    Ok(ToolResult::json(&json!({
        "count": assets.len(),
        "assets": assets,
    })))
}

fn tool_search_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let query = req_str(args, "query")?.trim();
    if query.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "query",
            message: "query cannot be empty".to_string(),
        });
    }
    let limit = opt_u64(args, "limit")?.unwrap_or(20).clamp(1, 200) as usize;

    let ctx = snapshot_active(host, draft_token)?;
    let query_terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();

    // Compute filesystem fingerprints and filename matches outside the host mutex.
    let asset_keys: Vec<String> = ctx
        .project
        .assets
        .iter()
        .map(|a| file_fingerprint_hash(Path::new(&a.path)))
        .collect();
    let name_matches: Vec<bool> = ctx
        .project
        .assets
        .iter()
        .map(|asset| {
            let haystack = format!("{} {}", asset.name.to_lowercase(), asset.path.to_lowercase());
            !query_terms.is_empty() && query_terms.iter().all(|term| haystack.contains(term))
        })
        .collect();

    // Briefly acquire the host mutex ONLY for SQLite queries.
    let (hit_by_key, extra_notes) = {
        let guard = host.state();
        let note_hits = guard.notes.search_notes(query, limit.saturating_mul(4))?;
        let mut hit_by_key: HashMap<String, (String, String)> = HashMap::new();
        for h in note_hits {
            hit_by_key.insert(h.file_key, (h.notes, h.snippet));
        }

        let mut extra_notes: HashMap<usize, Option<String>> = HashMap::new();
        for (idx, &is_name_match) in name_matches.iter().enumerate() {
            if is_name_match && !hit_by_key.contains_key(&asset_keys[idx]) {
                extra_notes.insert(idx, guard.notes.get_note_by_key(&asset_keys[idx])?);
            }
        }
        (hit_by_key, extra_notes)
    };

    let mut matches = Vec::new();
    for (idx, asset) in ctx.project.assets.iter().enumerate() {
        let key = &asset_keys[idx];
        let note_match = hit_by_key.get(key);
        let name_match = name_matches[idx];
        let transcript_snippet = ctx
            .project
            .asset_transcripts
            .get(&asset.id)
            .and_then(|tr| tr.snippet(query, true))
            .map(|s| format!("{} [{}] {}", s.before, s.matched, s.after).trim().to_string());

        if note_match.is_none() && !name_match && transcript_snippet.is_none() {
            continue;
        }

        let (matched_in, notes, snippet): (&'static str, Option<String>, String) =
            match (name_match, note_match, transcript_snippet) {
                (true, Some((n, s)), _) => {
                    let lower_note = n.to_lowercase();
                    let in_notes = query_terms.iter().any(|term| lower_note.contains(term));
                    let label = if in_notes { "both" } else { "name" };
                    (label, Some(n.clone()), s.clone())
                }
                (false, Some((n, s)), _) => ("notes", Some(n.clone()), s.clone()),
                (true, None, _) => {
                    let existing_note = extra_notes.get(&idx).cloned().flatten();
                    let snip = existing_note.clone().unwrap_or_else(|| asset.name.clone());
                    ("name", existing_note, snip)
                }
                (false, None, Some(tr_snip)) => ("transcript", None, tr_snip),
                (false, None, None) => continue,
            };

        matches.push(json!({
            "asset_id": asset.id.as_str(),
            "name": asset.name,
            "kind": media_kind_str(asset.kind),
            "path": asset.path,
            "duration_s": us_to_secs(asset.duration_us),
            "matched_in": matched_in,
            "notes": notes,
            "snippet": snippet,
        }));

        if matches.len() >= limit {
            break;
        }
    }

    Ok(ToolResult::json(&json!({
        "query": query,
        "count": matches.len(),
        "matches": matches,
    })))
}

fn tool_analyze_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id = AssetId::from_string(req_str(args, "asset_id")?);
    let moment_length_s = opt_f64(args, "moment_length")?.unwrap_or(2.0).clamp(0.25, 30.0);

    let ctx = snapshot_active(host, draft_token)?;
    let asset = ctx
        .project
        .asset(&asset_id)
        .cloned()
        .ok_or_else(|| McpToolError::AssetNotFound(asset_id.to_string()))?;

    match asset.kind {
        MediaKind::Audio => {
            let music = analyze_music(Path::new(&asset.path), ctx.cache_dir.as_deref())
                .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;
            match music {
                Some(m) => {
                    let beats: Vec<f64> = m.beats_us.iter().copied().map(us_to_secs).collect();
                    let bar_starts: Vec<f64> = m
                        .beats_us
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| m.is_bar_start(*i))
                        .map(|(_, &t)| us_to_secs(t))
                        .collect();
                    Ok(ToolResult::json(&json!({
                        "asset_id": asset.id.as_str(),
                        "name": asset.name,
                        "kind": "audio",
                        "duration_s": us_to_secs(m.duration_us),
                        "bpm": (m.bpm * 100.0).round() / 100.0,
                        "bar_phase": m.bar_phase,
                        "beats": beats,
                        "bar_starts": bar_starts,
                        "energy": m.energy,
                    })))
                }
                None => Ok(ToolResult::json(&json!({
                    "asset_id": asset.id.as_str(),
                    "name": asset.name,
                    "kind": "audio",
                    "duration_s": us_to_secs(asset.duration_us),
                    "bpm": null,
                    "beats": [],
                    "bar_starts": [],
                    "energy": [],
                    "message": "audio clip is too short (< 6s) or has no clear beat",
                }))),
            }
        }
        MediaKind::Video | MediaKind::Image => {
            let analysis = analyze_clip(
                Path::new(&asset.path),
                asset.kind,
                ctx.decode_backend,
                ctx.cache_dir.as_deref(),
            )
            .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

            let moments = extract_top_moments(&analysis, asset.kind, moment_length_s, 5);
            Ok(ToolResult::json(&json!({
                "asset_id": asset.id.as_str(),
                "name": asset.name,
                "kind": media_kind_str(asset.kind),
                "duration_s": us_to_secs(analysis.duration_us),
                "sample_count": analysis.samples.len(),
                "moment_length": moment_length_s,
                "moments": moments,
            })))
        }
    }
}

fn extract_top_moments(
    analysis: &ClipAnalysis,
    kind: MediaKind,
    moment_length_s: f64,
    max_moments: usize,
) -> Vec<Value> {
    if analysis.samples.is_empty() {
        return Vec::new();
    }
    let scorer = build_scorer(&analysis.samples);
    let scores: Vec<f64> = analysis.samples.iter().map(&scorer).collect();

    if kind == MediaKind::Image || analysis.samples.len() == 1 {
        let s = &analysis.samples[0];
        return vec![json!({
            "start": 0.0,
            "end": us_to_secs(analysis.duration_us),
            "duration": us_to_secs(analysis.duration_us),
            "score": round3(scores[0]),
            "luma": round3(s.luma),
            "sharpness": round3(s.sharpness),
            "motion": round3(s.motion),
            "color": round3(s.color),
        })];
    }

    let dur_s = us_to_secs(analysis.duration_us);
    let win_s = moment_length_s.min(dur_s).max(0.25);

    let mut candidates: Vec<(f64, f64, f64, f64, f64, f64, f64)> = Vec::new();
    let step = 0.25_f64;
    let mut start = 0.0_f64;
    while start + win_s <= dur_s + 0.01 {
        let end = (start + win_s).min(dur_s);
        let mut sc_sum = 0.0;
        let mut sc_min = f64::INFINITY;
        let mut luma_sum = 0.0;
        let mut sharp_sum = 0.0;
        let mut motion_sum = 0.0;
        let mut color_sum = 0.0;
        let mut count = 0usize;

        for (i, sample) in analysis.samples.iter().enumerate() {
            let t = us_to_secs(sample.time_us);
            if t >= start && t <= end {
                let sc = scores[i];
                sc_sum += sc;
                sc_min = sc_min.min(sc);
                luma_sum += sample.luma;
                sharp_sum += sample.sharpness;
                motion_sum += sample.motion;
                color_sum += sample.color;
                count += 1;
            }
        }
        if count > 0 {
            let c = count as f64;
            let combined = (sc_sum / c) * 0.75 + sc_min * 0.25;
            candidates.push((
                start,
                end,
                combined,
                luma_sum / c,
                sharp_sum / c,
                motion_sum / c,
                color_sum / c,
            ));
        }
        start += step;
    }

    // Fallback if clip is shorter than window or samples sparse.
    if candidates.is_empty() {
        let best_idx = scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let s = &analysis.samples[best_idx];
        return vec![json!({
            "start": 0.0,
            "end": dur_s,
            "duration": dur_s,
            "score": round3(scores[best_idx]),
            "luma": round3(s.luma),
            "sharpness": round3(s.sharpness),
            "motion": round3(s.motion),
            "color": round3(s.color),
        })];
    }

    candidates.sort_by(|a, b| b.2.total_cmp(&a.2));

    let mut picked: Vec<(f64, f64)> = Vec::new();
    let mut out = Vec::new();
    for (s, e, score, luma, sharp, motion, color) in candidates {
        let overlaps = picked.iter().any(|&(ps, pe)| s < pe && e > ps);
        if overlaps {
            continue;
        }
        picked.push((s, e));
        out.push(json!({
            "start": round3(s),
            "end": round3(e),
            "duration": round3(e - s),
            "score": round3(score),
            "luma": round3(luma),
            "sharpness": round3(sharp),
            "motion": round3(motion),
            "color": round3(color),
        }));
        if out.len() >= max_moments {
            break;
        }
    }
    out
}

#[inline]
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn tool_look_at_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id = AssetId::from_string(req_str(args, "asset_id")?);
    let frames = opt_u64(args, "frames")?.unwrap_or(6).clamp(1, 12) as usize;
    let grid = opt_bool(args, "grid")?.unwrap_or(false);
    let explicit_times_us: Option<Vec<Micros>> = match args.get("times") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| McpToolError::InvalidArg {
                name: "times",
                message: "expected array of numbers".to_string(),
            })?;
            let mut ts = Vec::with_capacity(arr.len().min(12));
            for item in arr.iter().take(12) {
                let s = item.as_f64().ok_or_else(|| McpToolError::InvalidArg {
                    name: "times",
                    message: "all times must be numbers".to_string(),
                })?;
                ts.push(non_neg_secs_to_us("times", s)?);
            }
            Some(ts)
        }
    };

    let ctx = snapshot_active(host, draft_token)?;
    let asset = ctx
        .project
        .asset(&asset_id)
        .cloned()
        .ok_or_else(|| McpToolError::AssetNotFound(asset_id.to_string()))?;

    if asset.kind == MediaKind::Audio {
        return Err(McpToolError::InvalidArg {
            name: "asset_id",
            message: "look_at_media supports video and image assets, not audio".to_string(),
        });
    }

    let sheet = make_contact_sheet_with_grid(
        Path::new(&asset.path),
        asset.kind,
        frames,
        explicit_times_us.as_deref(),
        ctx.decode_backend,
        grid,
    )
    .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

    let times_s: Vec<f64> = sheet.times_us.iter().copied().map(us_to_secs).collect();
    let meta = json!({
        "asset_id": asset.id.as_str(),
        "name": asset.name,
        "kind": media_kind_str(asset.kind),
        "width": sheet.width,
        "height": sheet.height,
        "grid": grid,
        "times": times_s,
    });
    let base64 = encode_base64(&sheet.jpeg);

    Ok(ToolResult {
        content: vec![
            ToolContent::Text(serde_json::to_string_pretty(&meta).unwrap_or_default()),
            ToolContent::Image {
                base64,
                mime_type: "image/jpeg".to_string(),
            },
        ],
        is_error: false,
    })
}

fn tool_note_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id = AssetId::from_string(req_str(args, "asset_id")?);
    let notes = req_str(args, "notes")?;

    let mut guard = host.state();
    let project = match draft_token {
        Some(tok) => {
            let entry = guard
                .drafts
                .get_mut(tok)
                .ok_or_else(|| McpToolError::DraftNotFound(tok.to_string()))?;
            entry.calls += 1;
            Arc::clone(entry.history.current())
        }
        None => Arc::clone(guard.history.current()),
    };

    let asset = project
        .asset(&asset_id)
        .ok_or_else(|| McpToolError::AssetNotFound(asset_id.to_string()))?;
    let file_key = guard.notes.upsert_note(&asset.path, &asset.name, notes)?;

    Ok(ToolResult::json(&json!({
        "asset_id": asset.id.as_str(),
        "name": asset.name,
        "file_key": file_key,
        "notes": notes.trim(),
        "saved": true,
    })))
}

fn tool_get_frame(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let time_us = match opt_f64(args, "time")? {
        Some(s) => non_neg_secs_to_us("time", s)?,
        None => ctx.playhead_us.max(0),
    };

    let src_w = ctx.project.width.max(2);
    let src_h = ctx.project.height.max(2);
    let longest = src_w.max(src_h);
    let (render_w, render_h) = if longest <= FRAME_PREVIEW_MAX_SIDE {
        (src_w, src_h)
    } else {
        let scale = f64::from(FRAME_PREVIEW_MAX_SIDE) / f64::from(longest);
        (
            (f64::from(src_w) * scale).round().max(2.0) as u32,
            (f64::from(src_h) * scale).round().max(2.0) as u32,
        )
    };

    let mut pool = TimelineDecoderPool::new(ctx.decode_backend);
    let resolved = pool
        .resolve_frame_at(&ctx.project, time_us, render_w, render_h, false)
        .map_err(|e| McpToolError::OperationFailed(format!("frame resolve failed: {e}")))?;

    let mut compositor = GpuCompositor::new_headless()
        .map_err(|e| McpToolError::OperationFailed(format!("GPU compositor init failed: {e}")))?;
    let rgba = render_resolved_offscreen_rgba(&mut compositor, render_w, render_h, &resolved)
        .map_err(|e| McpToolError::OperationFailed(format!("GPU render failed: {e}")))?;

    let mut rgb = Vec::with_capacity((render_w as usize) * (render_h as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }

    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, FRAME_JPEG_QUALITY);
    encoder
        .encode(&rgb, render_w, render_h, ColorType::Rgb8.into())
        .map_err(|e| McpToolError::OperationFailed(format!("JPEG encode failed: {e}")))?;

    let meta = json!({
        "time_s": us_to_secs(time_us),
        "width": render_w,
        "height": render_h,
        "layer_count": resolved.layers.len(),
    });
    let base64 = encode_base64(&jpeg);

    Ok(ToolResult {
        content: vec![
            ToolContent::Text(serde_json::to_string_pretty(&meta).unwrap_or_default()),
            ToolContent::Image {
                base64,
                mime_type: "image/jpeg".to_string(),
            },
        ],
        is_error: false,
    })
}

fn tool_list_looks() -> ToolResult {
    let looks: Vec<Value> = LookId::ALL
        .into_iter()
        .filter(|&look| look != LookId::None)
        .map(|look| {
            json!({
                "id": look.id_str(),
                "display_name": look.display_name(),
            })
        })
        .collect();
    ToolResult::json(&json!({ "looks": looks }))
}

// =============================================================================
// Timeline Mutation Tools
// =============================================================================

fn collect_import_paths(raw_paths: &[String]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for raw in raw_paths {
        let path = PathBuf::from(raw);
        if path.is_dir() {
            walk_dir_files(&path, 0, &mut files);
        } else {
            files.push(path);
        }
    }
    files
}

fn walk_dir_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_IMPORT_WALK_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.'))
        })
        .collect();
    children.sort();
    for child in children {
        if child.is_dir() {
            walk_dir_files(&child, depth + 1, out);
        } else if child.is_file() {
            out.push(child);
        }
    }
}

fn normalized_path_key(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn tool_import_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_paths = req_string_array(args, "paths")?;
    if raw_paths.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "paths",
            message: "paths list cannot be empty".to_string(),
        });
    }

    // Validate draft exists before probing files outside lock.
    let ctx = snapshot_active(host, draft_token)?;
    let existing_keys: HashMap<String, AssetId> = ctx
        .project
        .assets
        .iter()
        .map(|a| (normalized_path_key(Path::new(&a.path)), a.id.clone()))
        .collect();

    let candidates = collect_import_paths(&raw_paths);
    let mut probed_new: Vec<MediaAsset> = Vec::new();
    let mut seen_new: HashSet<String> = HashSet::new();
    let mut already_present: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();

    for path in candidates {
        let key = normalized_path_key(&path);
        if let Some(existing_id) = existing_keys.get(&key) {
            already_present.push(json!({
                "asset_id": existing_id.as_str(),
                "path": path.to_string_lossy(),
            }));
            continue;
        }
        if !seen_new.insert(key) {
            continue;
        }
        match probe_media(&path) {
            Ok(info) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                probed_new.push(MediaAsset {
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
                });
            }
            Err(err) => {
                errors.push(json!({
                    "path": path.to_string_lossy(),
                    "error": err.to_string(),
                }));
            }
        }
    }

    if probed_new.is_empty() && already_present.is_empty() {
        return Err(McpToolError::OperationFailed(format!(
            "failed to import any media: {}",
            errors
                .first()
                .and_then(|e| e["error"].as_str())
                .unwrap_or("no supported files found")
        )));
    }

    let folder_opt = opt_str(args, "folder")?.map(str::to_string);
    let decode_backend = host.state().decode_backend;
    let auto_tags: Vec<(MediaAsset, Option<String>)> = probed_new
        .into_iter()
        .map(|asset| {
            let note = tag_media_file(
                Path::new(&asset.path),
                asset.kind,
                asset.duration_us,
                asset.width,
                asset.height,
                decode_backend,
            )
            .ok()
            .map(|r| r.summary_note);
            (asset, note)
        })
        .collect();

    type ImportBatchResult = (Vec<Value>, Vec<Value>, Vec<(String, String, String)>);
    let (imported_json, concurrent_existing, notes_to_save): ImportBatchResult =
        mutate_active(host, draft_token, "Import media", |project, _| {
        let mut current_keys: HashMap<String, AssetId> = project
            .assets
            .iter()
            .map(|a| (normalized_path_key(Path::new(&a.path)), a.id.clone()))
            .collect();
        let target_folder = folder_opt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|name| project.create_media_folder(name));
        let mut added = Vec::new();
        let mut concurrent_dups = Vec::new();
        let mut new_notes = Vec::new();
        for (asset, tag_note) in auto_tags {
            let key = normalized_path_key(Path::new(&asset.path));
            if let Some(existing_id) = current_keys.get(&key) {
                concurrent_dups.push(json!({
                    "asset_id": existing_id.as_str(),
                    "path": asset.path,
                }));
                continue;
            }
            current_keys.insert(key, asset.id.clone());
            if let Some(note) = tag_note {
                new_notes.push((asset.path.clone(), asset.name.clone(), note));
            }
            let asset_id = asset.id.clone();
            added.push(json!({
                "asset_id": asset.id.as_str(),
                "name": asset.name,
                "kind": media_kind_str(asset.kind),
                "duration_s": us_to_secs(asset.duration_us),
            }));
            project.add_asset(asset);
            if let Some(ref fid) = target_folder {
                project.assign_asset_to_folder(&asset_id, Some(fid));
            }
        }
        Ok((!added.is_empty(), (added, concurrent_dups, new_notes)))
    })?;
    already_present.extend(concurrent_existing);

    // Persist automatic local SceneTags into SQLite FTS5 when no user note exists yet.
    if !notes_to_save.is_empty() {
        let guard = host.state();
        for (path_str, name, note) in notes_to_save {
            if guard.notes.get_note(&path_str).ok().flatten().is_none() {
                let _ = guard.notes.upsert_note(&path_str, &name, &note);
            }
        }
    }

    Ok(ToolResult::json(&json!({
        "imported": imported_json,
        "existing": already_present,
        "errors": errors,
    })))
}

fn tool_add_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id = AssetId::from_string(req_str(args, "asset_id")?);
    let track_spec = opt_str(args, "track")?.map(str::to_string);
    let req_start_us = opt_f64(args, "start")?
        .map(|s| non_neg_secs_to_us("start", s))
        .transpose()?;
    let req_source_start_us = opt_f64(args, "source_start")?
        .map(|s| non_neg_secs_to_us("source_start", s))
        .transpose()?;
    let req_duration_us = opt_f64(args, "duration")?
        .map(|s| secs_to_us("duration", s))
        .transpose()?;

    if let Some(d) = req_duration_us
        && d <= 0
    {
        return Err(McpToolError::InvalidArg {
            name: "duration",
            message: "duration must be positive".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Add clip", |project, _| {
        let asset = project
            .asset(&asset_id)
            .cloned()
            .ok_or_else(|| McpToolError::AssetNotFound(asset_id.to_string()))?;

        let track_kind = match asset.kind {
            MediaKind::Audio => TrackKind::Audio,
            MediaKind::Video | MediaKind::Image => TrackKind::Video,
        };

        let target_track = match track_spec.as_deref() {
            Some(spec) => resolve_track(project, spec, track_kind, true)?,
            None => project
                .tracks(track_kind)
                .iter()
                .find(|t| !t.locked)
                .map(|t| t.id.clone())
                .ok_or_else(|| {
                    McpToolError::OperationFailed(format!(
                        "no unlocked {track_kind:?} track available"
                    ))
                })?,
        };

        let start_us = match req_start_us {
            Some(s) => s.max(0),
            None => project
                .clips
                .iter()
                .filter(|c| c.track_id == target_track)
                .map(Clip::end_us)
                .max()
                .unwrap_or(0),
        };

        let min_dur = project.min_clip_duration_us();
        let (source_start_us, duration_us) = match asset.kind {
            MediaKind::Image => {
                let default_dur = if asset.duration_us > 0 {
                    asset.duration_us
                } else {
                    DEFAULT_IMAGE_DURATION_US
                };
                (0, req_duration_us.unwrap_or(default_dur).max(min_dur))
            }
            MediaKind::Video | MediaKind::Audio => {
                let max_src = asset.duration_us.max(0);
                let src_start = req_source_start_us.unwrap_or(0).max(0);
                if max_src > 0 && src_start >= max_src {
                    return Err(McpToolError::InvalidArg {
                        name: "source_start",
                        message: format!(
                            "source_start ({:.3}s) exceeds asset duration ({:.3}s)",
                            us_to_secs(src_start),
                            us_to_secs(max_src)
                        ),
                    });
                }
                let avail = if max_src > 0 {
                    max_src.saturating_sub(src_start)
                } else {
                    req_duration_us.unwrap_or(min_dur)
                };
                let dur = match req_duration_us {
                    Some(d) if max_src > 0 => d.min(avail).max(min_dur.min(avail).max(1)),
                    Some(d) => d.max(min_dur),
                    None => avail.max(min_dur),
                };
                (src_start, dur)
            }
        };

        let mut inserted: Vec<ClipId> = Vec::with_capacity(2);
        match asset.kind {
            MediaKind::Video => {
                let mut vclip = Clip::new(
                    target_track.clone(),
                    ClipKind::Video,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                vclip.source_start_us = source_start_us;
                let vid = vclip.id.clone();

                if asset.has_audio {
                    let link_id = LinkId::new();
                    vclip.link_id = Some(link_id.clone());
                    let audio_track = project
                        .free_track(TrackKind::Audio, start_us, duration_us)
                        .unwrap_or_else(|| project.add_track(TrackKind::Audio));
                    let mut aclip = Clip::new(
                        audio_track,
                        ClipKind::Audio,
                        Some(asset.id.clone()),
                        start_us,
                        duration_us,
                    );
                    aclip.source_start_us = source_start_us;
                    aclip.link_id = Some(link_id);
                    let aid = aclip.id.clone();
                    project.clips.push(vclip);
                    project.clips.push(aclip);
                    inserted.push(vid.clone());
                    inserted.push(aid);
                } else {
                    project.clips.push(vclip);
                    inserted.push(vid.clone());
                }

                let keeping: HashSet<ClipId> = inserted.iter().cloned().collect();
                project.resolve_overlaps(&keeping);
            }
            MediaKind::Image => {
                let clip = Clip::new(
                    target_track.clone(),
                    ClipKind::Image,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                let cid = clip.id.clone();
                project.clips.push(clip);
                project.resolve_overlaps(&HashSet::from([cid.clone()]));
                inserted.push(cid);
            }
            MediaKind::Audio => {
                let mut clip = Clip::new(
                    target_track.clone(),
                    ClipKind::Audio,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                clip.source_start_us = source_start_us;
                let cid = clip.id.clone();
                project.clips.push(clip);
                project.resolve_overlaps(&HashSet::from([cid.clone()]));
                inserted.push(cid);
            }
        }

        let primary = inserted[0].as_str().to_string();
        let clip_ids: Vec<&str> = inserted.iter().map(ClipId::as_str).collect();
        Ok((
            true,
            json!({
                "primary_clip_id": primary,
                "clip_ids": clip_ids,
                "track": track_label(project, &target_track),
                "start": us_to_secs(start_us),
                "end": us_to_secs(start_us.saturating_add(duration_us)),
                "duration": us_to_secs(duration_us),
                "source_start": us_to_secs(source_start_us),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_add_title(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let text = req_str(args, "text")?.to_string();
    let start_us = match opt_f64(args, "start")? {
        Some(s) => non_neg_secs_to_us("start", s)?,
        None => 0,
    };
    let dur_us = match opt_f64(args, "duration")? {
        Some(d) => {
            let us = secs_to_us("duration", d)?;
            if us <= 0 {
                return Err(McpToolError::InvalidArg {
                    name: "duration",
                    message: "duration must be positive".to_string(),
                });
            }
            us
        }
        None => DEFAULT_TITLE_DURATION_US,
    };
    let track_spec = opt_str(args, "track")?.map(str::to_string);
    let size = opt_f64(args, "size")?;
    let bold = opt_bool(args, "bold")?;
    let x = opt_f64(args, "x")?;
    let y = opt_f64(args, "y")?;

    let out = mutate_active(host, draft_token, "Add title", |project, _| {
        let track_id = track_spec
            .as_deref()
            .map(|spec| resolve_track(project, spec, TrackKind::Video, true))
            .transpose()?;
        let cid = project
            .insert_text_clip(text.clone(), track_id.as_ref(), start_us, dur_us)
            .ok_or_else(|| {
                McpToolError::OperationFailed("no unlocked video track available".to_string())
            })?;
        if let Some(clip) = project.clip_mut(&cid) {
            if let Some(sz) = size {
                clip.text.size = (sz as f32).clamp(8.0, 400.0);
            }
            if let Some(b) = bold {
                clip.text.bold = b;
            }
            if let Some(nx) = x {
                clip.text.x = (nx as f32).clamp(0.0, 1.0);
            }
            if let Some(ny) = y {
                clip.text.y = (ny as f32).clamp(0.0, 1.0);
            }
        }
        let clip = project.clip(&cid).expect("inserted title clip exists");
        Ok((
            true,
            json!({
                "clip_id": cid.as_str(),
                "track": track_label(project, &clip.track_id),
                "start": us_to_secs(clip.start_us),
                "end": us_to_secs(clip.end_us()),
                "duration": us_to_secs(clip.duration_us),
                "text": clip.text.text,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_add_solid(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let start_us = match opt_f64(args, "start")? {
        Some(s) => non_neg_secs_to_us("start", s)?,
        None => 0,
    };
    let dur_us = match opt_f64(args, "duration")? {
        Some(d) => {
            let us = secs_to_us("duration", d)?;
            if us <= 0 {
                return Err(McpToolError::InvalidArg {
                    name: "duration",
                    message: "duration must be positive".to_string(),
                });
            }
            us
        }
        None => DEFAULT_SOLID_DURATION_US,
    };
    let track_spec = opt_str(args, "track")?.map(str::to_string);
    let r = opt_f64(args, "r")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let g = opt_f64(args, "g")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let b = opt_f64(args, "b")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let a = opt_f64(args, "a")?.map(|v| (v as f32).clamp(0.0, 1.0));

    let color = Rgba::new(
        r.unwrap_or(Rgba::DEFAULT_SOLID.r),
        g.unwrap_or(Rgba::DEFAULT_SOLID.g),
        b.unwrap_or(Rgba::DEFAULT_SOLID.b),
        a.unwrap_or(1.0),
    );

    let out = mutate_active(host, draft_token, "Add solid", |project, _| {
        let track_id = track_spec
            .as_deref()
            .map(|spec| resolve_track(project, spec, TrackKind::Video, true))
            .transpose()?;
        let cid = project
            .insert_solid_clip(color, track_id.as_ref(), start_us, dur_us)
            .ok_or_else(|| {
                McpToolError::OperationFailed("no unlocked video track available".to_string())
            })?;
        let clip = project.clip(&cid).expect("inserted solid clip exists");
        Ok((
            true,
            json!({
                "clip_id": cid.as_str(),
                "track": track_label(project, &clip.track_id),
                "start": us_to_secs(clip.start_us),
                "end": us_to_secs(clip.end_us()),
                "duration": us_to_secs(clip.duration_us),
                "color": { "r": color.r, "g": color.g, "b": color.b, "a": color.a },
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_move_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let new_start_us = non_neg_secs_to_us("start", req_f64(args, "start")?)?;
    let track_spec = opt_str(args, "track")?.map(str::to_string);

    let out = mutate_active(host, draft_token, "Move clip", |project, _| {
        let clip = project
            .clip(&clip_id)
            .cloned()
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        if project.is_track_locked(&clip.track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &clip.track_id)
            )));
        }

        let mut target_tracks = HashMap::new();
        if let Some(spec) = track_spec.as_deref() {
            let dest = resolve_track(project, spec, clip.kind.track_kind(), true)?;
            target_tracks.insert(clip_id.clone(), dest);
        }

        let linked = project.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let delta_us = new_start_us.saturating_sub(clip.start_us);
        let changed = project.move_clips(&linked, delta_us, &target_tracks);
        let updated = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        let moved_ids: Vec<&str> = linked.iter().map(ClipId::as_str).collect();
        Ok((
            changed,
            json!({
                "clip_id": updated.id.as_str(),
                "moved_clip_ids": moved_ids,
                "track": track_label(project, &updated.track_id),
                "start": us_to_secs(updated.start_us),
                "end": us_to_secs(updated.end_us()),
                "changed": changed,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_trim_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let req_start = opt_f64(args, "start")?
        .map(|s| non_neg_secs_to_us("start", s))
        .transpose()?;
    let req_end = opt_f64(args, "end")?
        .map(|s| non_neg_secs_to_us("end", s))
        .transpose()?;

    if req_start.is_none() && req_end.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "start",
            message: "provide at least one of 'start' or 'end'".to_string(),
        });
    }
    if let (Some(s), Some(e)) = (req_start, req_end)
        && s >= e
    {
        return Err(McpToolError::InvalidArg {
            name: "end",
            message: "end must be greater than start".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Trim clip", |project, _| {
        let clip = project
            .clip(&clip_id)
            .cloned()
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        if project.is_track_locked(&clip.track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &clip.track_id)
            )));
        }

        let linked = project.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let mut any_changed = false;
        let tail_first = req_start.is_some_and(|s| s >= clip.end_us());

        for cid in &linked {
            if tail_first {
                if let Some(e) = req_end {
                    any_changed |= project.trim_clip_tail(cid, e);
                }
                if let Some(s) = req_start {
                    any_changed |= project.trim_clip_head(cid, s);
                }
            } else {
                if let Some(s) = req_start {
                    any_changed |= project.trim_clip_head(cid, s);
                }
                if let Some(e) = req_end {
                    any_changed |= project.trim_clip_tail(cid, e);
                }
            }
        }

        let updated = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        Ok((
            any_changed,
            json!({
                "clip_id": updated.id.as_str(),
                "start": us_to_secs(updated.start_us),
                "end": us_to_secs(updated.end_us()),
                "duration": us_to_secs(updated.duration_us),
                "source_start": us_to_secs(updated.source_start_us),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_split_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let at_us = non_neg_secs_to_us("at", req_f64(args, "at")?)?;

    let out = mutate_active(host, draft_token, "Split clip", |project, _| {
        let clip = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        if project.is_track_locked(&clip.track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &clip.track_id)
            )));
        }
        let linked = project.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let created = project.split_clips_at(&linked, at_us);
        if created.is_empty() {
            return Err(McpToolError::OperationFailed(format!(
                "split point {:.3}s is outside clip bounds",
                us_to_secs(at_us)
            )));
        }
        let new_ids: Vec<&str> = created.iter().map(ClipId::as_str).collect();
        Ok((
            true,
            json!({
                "clip_id": clip_id.as_str(),
                "split_at": us_to_secs(at_us),
                "new_clip_ids": new_ids,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_delete_clips(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_ids = req_string_array(args, "clip_ids")?;
    let ripple = opt_bool(args, "ripple")?.unwrap_or(false);
    if raw_ids.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "clip_ids",
            message: "clip_ids cannot be empty".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Delete clips", |project, _| {
        let seeds: HashSet<ClipId> = raw_ids.iter().map(ClipId::from_string).collect();
        let linked = project.linked_clip_ids(&seeds);
        let deleted = if ripple {
            project.ripple_delete_clips(&linked)
        } else {
            project.delete_clips(&linked)
        };
        if deleted == 0 {
            return Err(McpToolError::OperationFailed(
                "no matching unlocked clips found to delete".to_string(),
            ));
        }
        Ok((
            true,
            json!({
                "deleted_count": deleted,
                "ripple": ripple,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_detach_audio(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);

    let out = mutate_active(host, draft_token, "Detach audio", |project, _| {
        if project.clip(&clip_id).is_none() {
            return Err(McpToolError::ClipNotFound(clip_id.to_string()));
        }
        let audio_id = project.detach_audio(&clip_id).ok_or_else(|| {
            McpToolError::OperationFailed(
                "cannot detach audio (track locked or clip has no audio)".to_string(),
            )
        })?;
        Ok((
            true,
            json!({
                "clip_id": clip_id.as_str(),
                "audio_clip_id": audio_id.as_str(),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_set_speed(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let speed = req_f64(args, "speed")?;
    if speed <= 0.0 {
        return Err(McpToolError::InvalidArg {
            name: "speed",
            message: "speed must be positive".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set speed", |project, _| {
        let clip = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        if !clip.kind.uses_source() {
            return Err(McpToolError::OperationFailed(
                "speed applies only to video and audio clips".to_string(),
            ));
        }
        if project.is_track_locked(&clip.track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &clip.track_id)
            )));
        }
        let linked = project.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let changed = project.set_clips_speed(&linked, speed);
        let updated = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        Ok((
            changed,
            json!({
                "clip_id": updated.id.as_str(),
                "speed": updated.clamped_speed(),
                "start": us_to_secs(updated.start_us),
                "end": us_to_secs(updated.end_us()),
                "duration": us_to_secs(updated.duration_us),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_set_transform(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let reset = opt_bool(args, "reset")?.unwrap_or(false);
    let scale = opt_f64(args, "scale")?;
    let x = opt_f64(args, "x")?;
    let y = opt_f64(args, "y")?;
    let zoom_mode_str = opt_str(args, "zoom_mode")?.map(str::to_string);
    let zoom_smooth = opt_bool(args, "zoom_smooth")?;

    if !reset && scale.is_none() && x.is_none() && y.is_none() && zoom_mode_str.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "scale",
            message: "provide at least one of scale, x, y, zoom_mode, or reset=true".to_string(),
        });
    }
    if let Some(s) = scale
        && s <= 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "scale",
            message: "scale must be positive".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set transform", |project, _| {
        let track_id = {
            let clip = project
                .clip(&clip_id)
                .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
            if !clip.kind.is_transformable() {
                return Err(McpToolError::OperationFailed(
                    "transform applies only to video, image, and solid clips".to_string(),
                ));
            }
            clip.track_id.clone()
        };
        if project.is_track_locked(&track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &track_id)
            )));
        }

        let clip = project.clip_mut(&clip_id).expect("clip exists");
        let prev = clip.transform;
        let clip_len_s = us_to_secs(clip.duration_us);
        if reset {
            clip.transform = None;
        } else {
            let mut t = clip.transform.unwrap_or_default();
            if let Some(s) = scale {
                t.scale = (s as f32).clamp(0.1, 10.0);
            }
            if let Some(nx) = x {
                t.x = (nx as f32).clamp(-2.0, 2.0);
            }
            if let Some(ny) = y {
                t.y = (ny as f32).clamp(-2.0, 2.0);
            }
            if let Some(ref zm_str) = zoom_mode_str {
                if zm_str.eq_ignore_ascii_case("none") {
                    t.zoom = None;
                } else {
                    let mode = ZoomMode::from_name(zm_str).ok_or_else(|| McpToolError::InvalidArg {
                        name: "zoom_mode",
                        message: format!("unknown zoom_mode '{zm_str}' (use in, in_out, out, or none)"),
                    })?;
                    let mut zm = ZoomMove::starter(mode, clip_len_s);
                    if let Some(sm) = zoom_smooth {
                        zm.smooth = sm;
                    }
                    if (t.scale - 1.0).abs() < 1e-4 {
                        t.scale = 1.25;
                    }
                    t.zoom = Some(zm);
                }
            } else if let Some(sm) = zoom_smooth
                && let Some(ref mut zm) = t.zoom
            {
                zm.smooth = sm;
            }
            clip.transform = (!t.is_identity() || t.zoom.is_some()).then_some(t);
        }

        let changed = clip.transform != prev;
        let final_t = clip.transform.unwrap_or_default();
        Ok((
            changed,
            json!({
                "clip_id": clip_id.as_str(),
                "changed": changed,
                "transform": {
                    "scale": final_t.scale,
                    "x": final_t.x,
                    "y": final_t.y,
                    "zoom": final_t.zoom.map(|z| z.mode.as_str()),
                }
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_set_speed_ramp(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let preset = opt_str(args, "preset")?.unwrap_or("hero_slowmo").to_ascii_lowercase();
    let start_speed = opt_f64(args, "start_speed")?;
    let mid_speed = opt_f64(args, "mid_speed")?;
    let end_speed = opt_f64(args, "end_speed")?;

    let out = mutate_active(host, draft_token, "Set speed ramp", |project, _| {
        let clip = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?
            .clone();
        if !clip.kind.uses_source() {
            return Err(McpToolError::OperationFailed(
                "speed_ramp applies only to video and audio clips".to_string(),
            ));
        }
        let s0 = us_to_secs(clip.source_start_us);
        let s1 = us_to_secs(clip.source_start_us.saturating_add(clip.source_span_us()));
        let (ramp, mid) = match preset.as_str() {
            "none" | "off" | "clear" => (None, mid_speed.or(Some(1.0))),
            "ramp_in" => {
                let mut r = SpeedRamp::ramp_in(s0, s1, start_speed.unwrap_or(2.5));
                if let Some(es) = end_speed {
                    r.end_speed = es.clamp(SpeedRamp::MIN_SPEED, SpeedRamp::MAX_SPEED);
                }
                (Some(r), mid_speed.or(Some(1.0)))
            }
            _ => {
                let mut r = SpeedRamp::hero_slowmo(s0, s1);
                if let Some(ss) = start_speed {
                    r.start_speed = ss.clamp(SpeedRamp::MIN_SPEED, SpeedRamp::MAX_SPEED);
                }
                if let Some(es) = end_speed {
                    r.end_speed = es.clamp(SpeedRamp::MIN_SPEED, SpeedRamp::MAX_SPEED);
                }
                (Some(r), mid_speed.or(Some(0.5)))
            }
        };
        let changed = project.set_clip_speed_ramp(&clip_id, ramp, mid);
        let updated = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        Ok((
            changed,
            json!({
                "clip_id": updated.id.as_str(),
                "has_speed_ramp": updated.speed_ramp.is_some(),
                "mid_speed": updated.clamped_speed(),
                "duration": us_to_secs(updated.duration_us),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_reverse_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let out = mutate_active(host, draft_token, "Reverse clip", |project, _| {
        let exists = project.clip(&clip_id).is_some();
        if !exists {
            return Err(McpToolError::ClipNotFound(clip_id.to_string()));
        }
        let changed = project.reverse_clip(&clip_id);
        let updated = project.clip(&clip_id).expect("clip exists");
        Ok((
            changed,
            json!({
                "clip_id": updated.id.as_str(),
                "reversed": updated.reversed,
            }),
        ))
    })?;
    Ok(ToolResult::json(&out))
}

fn tool_freeze_frame(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let at_s = req_f64(args, "at")?;
    let dur_s = opt_f64(args, "duration")?.unwrap_or(2.0);
    let at_us = non_neg_secs_to_us("at", at_s)?;
    let dur_us = non_neg_secs_to_us("duration", dur_s)?;

    let out = mutate_active(host, draft_token, "Insert freeze frame", |project, _| {
        let freeze_id = project
            .insert_freeze_frame(&clip_id, at_us, dur_us)
            .ok_or_else(|| {
                McpToolError::OperationFailed(
                    "freeze_frame failed (clip not found, locked, or not a video clip)".into(),
                )
            })?;
        let fc = project.clip(&freeze_id).expect("freeze clip exists");
        Ok((
            true,
            json!({
                "freeze_clip_id": fc.id.as_str(),
                "start": us_to_secs(fc.start_us),
                "duration": us_to_secs(fc.duration_us),
                "frozen_source_s": fc.freeze_frame_us.map(us_to_secs),
                "timeline_duration_s": us_to_secs(project.duration_us()),
            }),
        ))
    })?;
    Ok(ToolResult::json(&out))
}

fn tool_normalize_loudness(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let target_lufs = opt_f64(args, "target_lufs")?.unwrap_or(-14.0) as f32;
    let duck_bgm_db = opt_f64(args, "duck_bgm_db")?.map(|v| v as f32);

    let ctx = snapshot_active(host, draft_token)?;
    let mut pcm_map: HashMap<AssetId, Arc<Vec<f32>>> = HashMap::new();
    for asset in &ctx.project.assets {
        if (asset.has_audio || asset.kind == MediaKind::Audio)
            && Path::new(&asset.path).is_file()
            && let Ok(pcm) = decode_audio_48k_stereo(Path::new(&asset.path))
        {
            pcm_map.insert(asset.id.clone(), Arc::new(pcm));
        }
    }

    let out = mutate_active(host, draft_token, "Normalize loudness", |project, _| {
        let report = normalize_project_loudness(project, &pcm_map, target_lufs);
        let ducked = duck_bgm_db
            .map(|db| apply_dialogue_ducking(project, db))
            .unwrap_or(0);
        let changed = !report.adjusted_clips.is_empty() || ducked > 0;
        Ok((
            changed,
            json!({
                "target_lufs": report.target_lufs,
                "adjusted_count": report.adjusted_clips.len(),
                "silent_count": report.silent_clips,
                "ducked_bgm_count": ducked,
            }),
        ))
    })?;
    Ok(ToolResult::json(&out))
}

fn tool_set_grade(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_ids = req_string_array(args, "clip_ids")?;
    if raw_ids.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "clip_ids",
            message: "clip_ids cannot be empty".to_string(),
        });
    }
    let reset = opt_bool(args, "reset")?.unwrap_or(false);
    let look_arg = opt_str(args, "look")?.map(str::to_string);
    let exposure = opt_f64(args, "exposure")?;
    let contrast = opt_f64(args, "contrast")?;
    let saturation = opt_f64(args, "saturation")?;

    if !reset
        && look_arg.is_none()
        && exposure.is_none()
        && contrast.is_none()
        && saturation.is_none()
    {
        return Err(McpToolError::InvalidArg {
            name: "look",
            message: "provide at least one of look, exposure, contrast, saturation, or reset=true"
                .to_string(),
        });
    }
    if let Some(c) = contrast
        && c < 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "contrast",
            message: "contrast must be non-negative".to_string(),
        });
    }
    if let Some(s) = saturation
        && s < 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "saturation",
            message: "saturation must be non-negative".to_string(),
        });
    }

    let resolved_look: Option<String> = if let Some(ref raw) = look_arg {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            Some(String::new())
        } else {
            let parsed = LookId::from_name(trimmed);
            if parsed == LookId::None {
                return Err(McpToolError::InvalidArg {
                    name: "look",
                    message: format!(
                        "unknown look '{trimmed}'; call list_looks to see valid looks"
                    ),
                });
            }
            Some(parsed.display_name().to_string())
        }
    } else {
        None
    };

    let out = mutate_active(host, draft_token, "Set grade", |project, _| {
        let mut updated = Vec::new();
        let mut any_changed = false;
        for raw in &raw_ids {
            let cid = ClipId::from_string(raw);
            let track_id = {
                let clip = project
                    .clip(&cid)
                    .ok_or_else(|| McpToolError::ClipNotFound(raw.clone()))?;
                if clip.kind == ClipKind::Audio {
                    return Err(McpToolError::OperationFailed(format!(
                        "cannot grade audio clip '{raw}'"
                    )));
                }
                clip.track_id.clone()
            };
            if project.is_track_locked(&track_id) {
                return Err(McpToolError::OperationFailed(format!(
                    "track '{}' is locked",
                    track_label(project, &track_id)
                )));
            }

            let clip = project.clip_mut(&cid).expect("clip exists");
            let prev = clip.grade.clone();
            if reset {
                clip.grade = None;
            } else {
                let mut g = clip.grade.clone().unwrap_or_default();
                if let Some(ref l) = resolved_look {
                    g.look = l.clone();
                }
                if let Some(e) = exposure {
                    g.exposure = (e as f32).clamp(-4.0, 4.0);
                }
                if let Some(c) = contrast {
                    g.contrast = (c as f32).clamp(0.0, 3.0);
                }
                if let Some(s) = saturation {
                    g.saturation = (s as f32).clamp(0.0, 3.0);
                }
                clip.grade = (!g.is_identity()).then_some(g);
            }
            if clip.grade != prev {
                any_changed = true;
            }
            updated.push(raw.clone());
        }
        Ok((
            any_changed,
            json!({
                "updated_clip_ids": updated,
                "changed": any_changed,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_set_audio(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let gain_db = opt_f64(args, "gain_db")?.map(|v| (v as f32).clamp(-60.0, 12.0));
    let fade_in_us = opt_f64(args, "fade_in")?
        .map(|s| non_neg_secs_to_us("fade_in", s))
        .transpose()?;
    let fade_out_us = opt_f64(args, "fade_out")?
        .map(|s| non_neg_secs_to_us("fade_out", s))
        .transpose()?;

    if gain_db.is_none() && fade_in_us.is_none() && fade_out_us.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "gain_db",
            message: "provide at least one of gain_db, fade_in, or fade_out".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set audio", |project, _| {
        let (track_id, link_id, kind) = {
            let clip = project
                .clip(&clip_id)
                .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
            (clip.track_id.clone(), clip.link_id.clone(), clip.kind)
        };
        if project.is_track_locked(&track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &track_id)
            )));
        }

        if let Some(clip) = project.clip_mut(&clip_id) {
            if let Some(db) = gain_db {
                clip.gain_db = db;
            }
            if let Some(fi) = fade_in_us {
                clip.fade_in_us = fi;
            }
            if let Some(fo) = fade_out_us {
                clip.fade_out_us = fo;
            }
            clip.clamp_fades();
        }

        // If adjusting gain on a linked video clip, mirror gain onto its unlocked linked audio clip.
        if kind == ClipKind::Video
            && let (Some(db), Some(link)) = (gain_db, link_id)
        {
            let linked_audio_ids: Vec<ClipId> = project
                .clips
                .iter()
                .filter(|c| {
                    c.kind == ClipKind::Audio
                        && c.link_id.as_ref() == Some(&link)
                        && !project.is_track_locked(&c.track_id)
                })
                .map(|c| c.id.clone())
                .collect();
            for aid in linked_audio_ids {
                if let Some(ac) = project.clip_mut(&aid) {
                    ac.gain_db = db;
                }
            }
        }

        let updated = project.clip(&clip_id).expect("clip exists");
        Ok((
            true,
            json!({
                "clip_id": updated.id.as_str(),
                "gain_db": updated.gain_db,
                "fade_in": us_to_secs(updated.fade_in_us),
                "fade_out": us_to_secs(updated.fade_out_us),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_set_transition(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let kind_raw = req_str(args, "kind")?.trim().to_ascii_lowercase();
    let req_dur = opt_f64(args, "duration")?
        .map(|s| secs_to_us("duration", s))
        .transpose()?;

    if let Some(d) = req_dur
        && d <= 0
    {
        return Err(McpToolError::InvalidArg {
            name: "duration",
            message: "transition duration must be positive".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set transition", |project, _| {
        let min_dur = project.min_clip_duration_us();
        let track_id = {
            let clip = project
                .clip(&clip_id)
                .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
            if clip.kind == ClipKind::Audio {
                return Err(McpToolError::OperationFailed(
                    "transitions apply only to visual clips".to_string(),
                ));
            }
            clip.track_id.clone()
        };
        if project.is_track_locked(&track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &track_id)
            )));
        }

        let new_transition = match kind_raw.as_str() {
            "none" => None,
            "dissolve" | "cross_dissolve" => Some(Transition {
                kind: TransitionKind::CrossDissolve,
                duration_us: req_dur.unwrap_or(DEFAULT_TRANSITION_DURATION_US).max(min_dur),
            }),
            "whip_pan" | "whip" => Some(Transition {
                kind: TransitionKind::WhipPan,
                duration_us: req_dur.unwrap_or(400_000).max(min_dur),
            }),
            "zoom_blur" | "zoom" => Some(Transition {
                kind: TransitionKind::ZoomBlur,
                duration_us: req_dur.unwrap_or(400_000).max(min_dur),
            }),
            other => {
                return Err(McpToolError::InvalidArg {
                    name: "kind",
                    message: format!(
                        "unsupported transition kind '{other}' (use dissolve, whip_pan, zoom_blur, or none)"
                    ),
                });
            }
        };

        let clip = project.clip_mut(&clip_id).expect("clip exists");
        clip.transition_in = new_transition;

        let tr_json = clip.transition_in.map(|tr| {
            let kind_str = match tr.kind {
                TransitionKind::CrossDissolve => "dissolve",
                TransitionKind::WhipPan => "whip_pan",
                TransitionKind::ZoomBlur => "zoom_blur",
            };
            json!({
                "kind": kind_str,
                "duration": us_to_secs(tr.duration_us),
            })
        });
        Ok((
            true,
            json!({
                "clip_id": clip_id.as_str(),
                "transition_in": tr_json,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_add_track(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let kind = match req_str(args, "kind")?.trim().to_ascii_lowercase().as_str() {
        "video" => TrackKind::Video,
        "audio" => TrackKind::Audio,
        other => {
            return Err(McpToolError::InvalidArg {
                name: "kind",
                message: format!("expected 'video' or 'audio', got '{other}'"),
            });
        }
    };

    let out = mutate_active(host, draft_token, "Add track", |project, _| {
        let tid = project.add_track(kind);
        let label = track_label(project, &tid);
        Ok((
            true,
            json!({
                "track_id": tid.as_str(),
                "label": label,
                "kind": match kind {
                    TrackKind::Video => "video",
                    TrackKind::Audio => "audio",
                },
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn parse_fps_rational(fps: f64) -> Result<FrameRate, McpToolError> {
    if !fps.is_finite() || fps <= 0.0 || fps > 240.0 {
        return Err(McpToolError::InvalidArg {
            name: "fps",
            message: "fps must be in (0, 240]".to_string(),
        });
    }
    let ntsc = [
        (23.976, FrameRate { num: 24_000, den: 1001 }),
        (29.97, FrameRate { num: 30_000, den: 1001 }),
        (59.94, FrameRate { num: 60_000, den: 1001 }),
        (119.88, FrameRate { num: 120_000, den: 1001 }),
    ];
    for (val, rate) in ntsc {
        if (fps - val).abs() < 0.015 {
            return Ok(rate);
        }
    }
    let rounded = fps.round();
    if (fps - rounded).abs() < 0.001 && rounded >= 1.0 {
        return Ok(FrameRate {
            num: rounded as u32,
            den: 1,
        });
    }
    Ok(FrameRate {
        num: (fps * 1000.0).round().max(1.0) as u32,
        den: 1000,
    })
}

fn tool_set_sequence(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let aspect = opt_str(args, "aspect")?.map(str::to_string);
    let width = opt_u64(args, "width")?;
    let height = opt_u64(args, "height")?;
    let fps = opt_f64(args, "fps")?;

    if aspect.is_none() && width.is_none() && height.is_none() && fps.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "aspect",
            message: "provide at least one of aspect, width, height, or fps".to_string(),
        });
    }

    let preset = if let Some(ref a) = aspect {
        match a.trim().to_ascii_lowercase().as_str() {
            "16:9" | "widescreen" | "landscape" => Some(AspectPreset::Widescreen16x9),
            "4k" | "uhd" => Some(AspectPreset::Widescreen4K),
            "9:16" | "vertical" | "portrait" => Some(AspectPreset::Vertical9x16),
            "1:1" | "square" => Some(AspectPreset::Square1x1),
            "4:5" => Some(AspectPreset::Portrait4x5),
            other => {
                return Err(McpToolError::InvalidArg {
                    name: "aspect",
                    message: format!("unsupported aspect '{other}' (use 16:9, 9:16, 1:1, 4:5)"),
                });
            }
        }
    } else {
        None
    };

    if let Some(w) = width
        && (!(2..=7680).contains(&w) || !w.is_multiple_of(2))
    {
        return Err(McpToolError::InvalidArg {
            name: "width",
            message: "width must be an even integer in [2, 7680]".to_string(),
        });
    }
    if let Some(h) = height
        && (!(2..=7680).contains(&h) || !h.is_multiple_of(2))
    {
        return Err(McpToolError::InvalidArg {
            name: "height",
            message: "height must be an even integer in [2, 7680]".to_string(),
        });
    }

    let parsed_fps = fps.map(parse_fps_rational).transpose()?;

    let out = mutate_active(host, draft_token, "Set sequence", |project, _| {
        if let Some(p) = preset {
            project.apply_aspect_preset(p);
        }
        if let Some(w) = width {
            project.width = w as u32;
        }
        if let Some(h) = height {
            project.height = h as u32;
        }
        if let Some(rate) = parsed_fps {
            project.fps = rate;
        }
        Ok((
            true,
            json!({
                "width": project.width,
                "height": project.height,
                "fps": fps_as_f64(project.fps),
                "fps_num": project.fps.num,
                "fps_den": project.fps.den,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_set_marker(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let action = req_str(args, "action")?.trim().to_ascii_lowercase();
    let req_time = opt_f64(args, "time")?
        .map(|s| non_neg_secs_to_us("time", s))
        .transpose()?;
    let name = opt_str(args, "name")?.map(str::to_string);
    let tint = opt_str(args, "tint")?.map(parse_marker_tint).transpose()?;
    let marker_id = opt_str(args, "marker_id")?.map(MarkerId::from_string);

    let out = mutate_active(host, draft_token, "Set marker", |project, playhead_us| {
        match action.as_str() {
            "add" => {
                let time_us = req_time.unwrap_or(playhead_us.max(0));
                let label = name.clone().unwrap_or_else(|| "Marker".to_string());
                let chosen_tint = tint.unwrap_or(MarkerTint::Yellow);
                let id = project.add_marker(time_us, label.clone(), chosen_tint);
                Ok((
                    true,
                    json!({
                        "action": "add",
                        "marker_id": id.as_str(),
                        "time": us_to_secs(time_us),
                        "name": label,
                        "tint": marker_tint_str(chosen_tint),
                    }),
                ))
            }
            "remove" => {
                let target_id = if let Some(ref mid) = marker_id {
                    mid.clone()
                } else if let Some(t_us) = req_time {
                    project
                        .markers
                        .iter()
                        .filter(|m| (m.time_us - t_us).abs() <= 100_000)
                        .min_by_key(|m| (m.time_us - t_us).abs())
                        .map(|m| m.id.clone())
                        .ok_or_else(|| {
                            McpToolError::OperationFailed(format!(
                                "no marker found near {:.3}s",
                                us_to_secs(t_us)
                            ))
                        })?
                } else {
                    return Err(McpToolError::InvalidArg {
                        name: "marker_id",
                        message: "provide marker_id or time to remove a marker".to_string(),
                    });
                };

                if !project.remove_marker(&target_id) {
                    return Err(McpToolError::OperationFailed(format!(
                        "marker '{}' not found",
                        target_id.as_str()
                    )));
                }
                Ok((
                    true,
                    json!({
                        "action": "remove",
                        "marker_id": target_id.as_str(),
                    }),
                ))
            }
            other => Err(McpToolError::InvalidArg {
                name: "action",
                message: format!("expected 'add' or 'remove', got '{other}'"),
            }),
        }
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_set_in_out(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clear = opt_bool(args, "clear")?.unwrap_or(false);
    let in_us = opt_f64(args, "in")?
        .map(|s| non_neg_secs_to_us("in", s))
        .transpose()?;
    let out_us = opt_f64(args, "out")?
        .map(|s| non_neg_secs_to_us("out", s))
        .transpose()?;

    if !clear && in_us.is_none() && out_us.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "in",
            message: "provide in, out, or clear=true".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set In/Out", |project, _| {
        if clear {
            project.in_point_us = None;
            project.out_point_us = None;
        } else {
            if let Some(i) = in_us {
                project.in_point_us = Some(i);
            }
            if let Some(o) = out_us {
                project.out_point_us = Some(o);
            }
        }
        Ok((
            true,
            json!({
                "in_s": project.in_point_us.map(us_to_secs),
                "out_s": project.out_point_us.map(us_to_secs),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_history(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let action = req_str(args, "action")?.trim().to_ascii_lowercase();
    let mut guard = host.state();
    let history = match draft_token {
        Some(tok) => {
            let entry = guard
                .drafts
                .get_mut(tok)
                .ok_or_else(|| McpToolError::DraftNotFound(tok.to_string()))?;
            entry.calls += 1;
            &mut entry.history
        }
        None => &mut guard.history,
    };

    let performed = match action.as_str() {
        "undo" => history.undo().is_some(),
        "redo" => history.redo().is_some(),
        other => {
            return Err(McpToolError::InvalidArg {
                name: "action",
                message: format!("expected 'undo' or 'redo', got '{other}'"),
            });
        }
    };

    Ok(ToolResult::json(&json!({
        "action": action,
        "performed": performed,
        "can_undo": history.can_undo(),
        "can_redo": history.can_redo(),
        "undo_len": history.undo_len(),
        "redo_len": history.redo_len(),
    })))
}

fn tool_auto_edit(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let request = opt_str(args, "request")?.unwrap_or("").to_string();
    let ctx = snapshot_active(host, draft_token)?;
    let recipe = parse_recipe(&request, &ctx.project);

    // Direct talking-head cleanup shortcut when user asks to remove silences/fillers or add
    // captions on an already-assembled timeline without asking for a visual recut.
    let talking_head_only = (recipe.remove_silences || recipe.remove_fillers || recipe.captions)
        && !ctx.project.clips.is_empty()
        && recipe.target_duration_us.is_none()
        && recipe.look.is_none()
        && recipe.music == MusicPref::Unchanged
        && recipe.title.is_none()
        && recipe.shots.is_none()
        && !recipe.every_clip
        && recipe.keep_only.is_empty()
        && recipe.take_out.is_empty();
    if talking_head_only {
        let th_opts = TalkingHeadCutOptions {
            remove_silences: recipe.remove_silences,
            remove_fillers: recipe.remove_fillers,
            enable_captions: recipe.captions,
            ..TalkingHeadCutOptions::default()
        };
        let (report, dur_us) = mutate_active(host, draft_token, "Auto talking-head edit", |project, _| {
            let vad_cfg = VadConfig::default();
            let rep = plan_talking_head_cut(
                project,
                &th_opts,
                Some(|p: &Path| analyze_file_vad(p, &vad_cfg).ok()),
            );
            Ok((true, (rep, project.duration_us())))
        })?;
        return Ok(ToolResult::json(&json!({
            "mode": "talking_head",
            "removed_silence_s": us_to_secs(report.removed_silence_us),
            "removed_filler_count": report.removed_filler_count,
            "kept_segments": report.kept_segments,
            "captions_enabled": report.captions_enabled,
            "timeline_duration_s": us_to_secs(dur_us),
            "recipe_summary": recipe.summary(),
        })));
    }

    let mut analyzed_clips: Vec<(MediaAsset, ClipAnalysis)> = Vec::new();
    for asset in &ctx.project.assets {
        if asset.kind == MediaKind::Audio {
            continue;
        }
        if !recipe.keep_only.is_empty() && !recipe.keep_only.contains(&asset.id) {
            continue;
        }
        if recipe.take_out.contains(&asset.id) {
            continue;
        }
        match analyze_clip(
            Path::new(&asset.path),
            asset.kind,
            ctx.decode_backend,
            ctx.cache_dir.as_deref(),
        ) {
            Ok(analysis) => analyzed_clips.push((asset.clone(), analysis)),
            Err(err) => {
                warn!(
                    asset = %asset.name,
                    error = %err,
                    "skipping clip that failed analysis during auto_edit"
                );
            }
        }
    }

    if analyzed_clips.is_empty() {
        return Err(McpToolError::OperationFailed(
            "no usable video or image clips in the media library for auto_edit".to_string(),
        ));
    }

    let mut analyzed_music: Option<(MediaAsset, MusicAnalysis)> = None;
    if recipe.music != MusicPref::Off {
        for asset in &ctx.project.assets {
            if asset.kind != MediaKind::Audio || recipe.take_out.contains(&asset.id) {
                continue;
            }
            match analyze_music(Path::new(&asset.path), ctx.cache_dir.as_deref()) {
                Ok(Some(m)) => {
                    analyzed_music = Some((asset.clone(), m));
                    break;
                }
                Ok(None) => {}
                Err(err) => {
                    warn!(
                        asset = %asset.name,
                        error = %err,
                        "failed to analyze audio track during auto_edit"
                    );
                }
            }
        }
    }

    let decision = AutoPlanner::decide(
        &ctx.project,
        &analyzed_clips,
        analyzed_music.as_ref(),
        &recipe,
    )
    .ok_or_else(|| {
        McpToolError::OperationFailed(
            "could not build an auto-edit cut from the current media library".to_string(),
        )
    })?;

    let summary = mutate_active(host, draft_token, "Auto edit", |project, _| {
        let applied = apply_decision_to_project(project, &decision);
        if recipe.remove_silences || recipe.remove_fillers {
            let vad_cfg = VadConfig::default();
            let _ = plan_talking_head_cut(
                project,
                &TalkingHeadCutOptions {
                    remove_silences: recipe.remove_silences,
                    remove_fillers: recipe.remove_fillers,
                    enable_captions: recipe.captions,
                    ..TalkingHeadCutOptions::default()
                },
                Some(|p: &Path| analyze_file_vad(p, &vad_cfg).ok()),
            );
        } else if recipe.captions {
            project.enable_captions(None);
        }
        Ok((true, applied))
    })?;

    Ok(ToolResult::json(&json!({
        "shot_count": summary.shot_count,
        "timeline_duration_s": us_to_secs(summary.timeline_duration_us),
        "has_music": summary.has_music,
        "has_title": summary.has_title,
        "captions_enabled": recipe.captions,
        "look_applied": summary.look_applied,
        "bpm": decision.bpm.map(|b| (b * 100.0).round() / 100.0),
        "recipe_summary": recipe.summary(),
    })))
}

fn parse_optional_hex_color(
    args: &Value,
    name: &'static str,
) -> Result<Option<Rgba>, McpToolError> {
    let Some(raw) = opt_str(args, name)? else {
        return Ok(None);
    };
    let s = raw.trim().trim_start_matches('#');
    if s.len() != 6 && s.len() != 8 {
        return Err(McpToolError::InvalidArg {
            name,
            message: format!("expected #RRGGBB or #RRGGBBAA hex color, got '{raw}'"),
        });
    }
    let parse_byte = |i: usize| -> Result<f32, McpToolError> {
        u8::from_str_radix(&s[i..i + 2], 16)
            .map(|b| b as f32 / 255.0)
            .map_err(|_| McpToolError::InvalidArg {
                name,
                message: format!("invalid hex color '{raw}'"),
            })
    };
    let r = parse_byte(0)?;
    let g = parse_byte(2)?;
    let b = parse_byte(4)?;
    let a = if s.len() == 8 { parse_byte(6)? } else { 1.0 };
    Ok(Some(Rgba::new(r, g, b, a)))
}

fn tool_get_transcript(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id_str = req_str(args, "asset_id")?.trim();
    let asset_id = AssetId::from(asset_id_str.to_string());
    let language = opt_str(args, "language")?.map(str::to_string);
    let srt_text = opt_str(args, "srt_text")?.map(str::to_string);
    let include_vad = opt_bool(args, "include_vad")?.unwrap_or(true);

    let ctx = snapshot_active(host, draft_token)?;
    let asset = ctx
        .project
        .asset(&asset_id)
        .ok_or_else(|| McpToolError::OperationFailed(format!("asset '{asset_id_str}' not found")))?
        .clone();

    let cache = match ctx.cache_dir.as_ref() {
        Some(dir) => TranscriptCache::at_dir(dir.join("transcripts")),
        None => TranscriptCache::default_location(),
    };

    let (transcript_opt, asr_note) = if let Some(raw_srt) = srt_text {
        let tr = parse_srt(&raw_srt, language.as_deref().unwrap_or("auto"));
        if Path::new(&asset.path).is_file() {
            let _ = cache.put_for_file(Path::new(&asset.path), &tr);
        }
        (Some(tr), None)
    } else if let Some(existing) = ctx.project.asset_transcripts.get(&asset_id)
        && !existing.is_empty()
    {
        (Some(existing.clone()), None)
    } else {
        match transcribe_file(Path::new(&asset.path), language.as_deref(), &cache, None) {
            Ok(tr) => (Some(tr), None),
            Err(err) => (None, Some(err.to_string())),
        }
    };

    if let Some(ref tr) = transcript_opt {
        mutate_active(host, draft_token, "Attach transcript", |project, _| {
            project.set_asset_transcript(asset_id.clone(), tr.clone());
            Ok((true, ()))
        })?;
    }

    let vad = if include_vad && Path::new(&asset.path).is_file() {
        analyze_file_vad(Path::new(&asset.path), &VadConfig::default()).ok()
    } else {
        None
    };

    let (lang, full_text, words_json, sentences_json, speech_spans_json) =
        if let Some(ref tr) = transcript_opt {
            let words: Vec<Value> = tr
                .words
                .iter()
                .map(|w| {
                    json!({
                        "start": us_to_secs(w.start_us),
                        "end": us_to_secs(w.end_us),
                        "text": w.text,
                    })
                })
                .collect();
            let sentences: Vec<Value> = tr
                .sentences(750_000)
                .into_iter()
                .map(|s| {
                    json!({
                        "start": us_to_secs(s.start_us),
                        "end": us_to_secs(s.end_us),
                        "text": s.text,
                    })
                })
                .collect();
            let spans: Vec<Value> = tr
                .speech_spans(450_000)
                .into_iter()
                .map(|sp| {
                    json!({
                        "start": us_to_secs(sp.start_us),
                        "end": us_to_secs(sp.end_us),
                    })
                })
                .collect();
            (tr.language.clone(), tr.full_text(), words, sentences, spans)
        } else {
            (String::new(), String::new(), Vec::new(), Vec::new(), Vec::new())
        };

    let vad_silences: Vec<Value> = vad
        .as_ref()
        .map(|v| {
            v.silence_spans
                .iter()
                .map(|s| json!({ "start": us_to_secs(s.start_us), "end": us_to_secs(s.end_us) }))
                .collect()
        })
        .unwrap_or_default();

    Ok(ToolResult::json(&json!({
        "asset_id": asset.id.as_str(),
        "name": asset.name,
        "has_transcript": transcript_opt.is_some(),
        "language": lang,
        "full_text": full_text,
        "word_count": words_json.len(),
        "words": words_json,
        "sentences": sentences_json,
        "speech_spans": speech_spans_json,
        "vad_silences": vad_silences,
        "asr_note": asr_note,
    })))
}

fn tool_set_captions(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let enabled = opt_bool(args, "enabled")?;
    let hidden = opt_bool(args, "hidden")?;
    let preset = match opt_str(args, "preset")? {
        Some(raw) => Some(CaptionPreset::from_name(raw).ok_or_else(|| McpToolError::InvalidArg {
            name: "preset",
            message: format!(
                "unknown caption preset '{raw}' (supported: default, cinema_minimal, viral_pop, clean_box, editorial_gold)"
            ),
        })?),
        None => None,
    };
    let size = opt_f64(args, "size")?;
    let y = opt_f64(args, "y")?;
    let highlight = opt_bool(args, "highlight")?;
    let outline = opt_bool(args, "outline")?;
    let text_color = parse_optional_hex_color(args, "text_color")?;
    let highlight_color = parse_optional_hex_color(args, "highlight_color")?;
    let outline_color = parse_optional_hex_color(args, "outline_color")?;
    let export_srt_path = opt_str(args, "export_srt_path")?.map(PathBuf::from);
    let export_ass_path = opt_str(args, "export_ass_path")?.map(PathBuf::from);
    let clip_ids_arg: Option<Vec<ClipId>> = args
        .get("clip_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| ClipId::from(s.to_string()))
                .collect()
        });

    let fix_arg = if let Some(fix_obj) = args.get("fix") {
        let aid = req_str(fix_obj, "asset_id")?.trim().to_string();
        let start_s = req_f64(fix_obj, "source_start_s")?;
        let text = opt_str(fix_obj, "text")?.unwrap_or("").to_string();
        let merged = opt_bool(fix_obj, "merged")?.unwrap_or(false);
        Some((
            AssetId::from(aid),
            CaptionFix {
                source_start_us: non_neg_secs_to_us("fix.source_start_s", start_s)?,
                text,
                merged,
            },
        ))
    } else {
        None
    };

    let (enabled_out, hidden_out, blocks, style_out, width, height) =
        mutate_active(host, draft_token, "Set captions", |project, _| {
            if let Some((aid, fix)) = fix_arg.clone() {
                project.set_caption_fix(aid, fix);
            }
            if enabled == Some(false) {
                project.disable_captions();
            } else {
                let any_style = preset.is_some()
                    || size.is_some()
                    || y.is_some()
                    || highlight.is_some()
                    || outline.is_some()
                    || text_color.is_some()
                    || highlight_color.is_some()
                    || outline_color.is_some();
                if enabled == Some(true) || (project.captions.is_none() && (any_style || hidden.is_some() || clip_ids_arg.is_some())) {
                    project.enable_captions(None);
                }
                if let Some(ref mut track) = project.captions {
                    if let Some(p) = preset {
                        track.style = CaptionStyle::from_preset(p);
                    }
                    if let Some(h) = hidden {
                        track.hidden = h;
                    }
                    if let Some(sz) = size {
                        track.style.size = sz as f32;
                    }
                    if let Some(yv) = y {
                        track.style.y = yv as f32;
                    }
                    if let Some(hl) = highlight {
                        track.style.highlight = hl;
                    }
                    if let Some(ol) = outline {
                        track.style.outline = ol;
                    }
                    if let Some(tc) = text_color {
                        track.style.text_color = tc;
                    }
                    if let Some(hc) = highlight_color {
                        track.style.highlight_color = hc;
                    }
                    if let Some(oc) = outline_color {
                        track.style.outline_color = oc;
                    }
                    track.style = track.style.clamped();
                }
                if let Some(ref cids) = clip_ids_arg {
                    let set: HashSet<&ClipId> = cids.iter().collect();
                    for c in &mut project.clips {
                        c.captioned = set.contains(&c.id);
                    }
                }
            }
            let blocks = derive_caption_blocks(project);
            let tr = project.captions.clone();
            Ok((
                true,
                (
                    tr.is_some(),
                    tr.as_ref().is_some_and(|t| t.hidden),
                    blocks,
                    tr.map(|t| t.style).unwrap_or_default(),
                    project.width,
                    project.height,
                ),
            ))
        })?;

    let mut srt_exported = None;
    if let Some(path) = export_srt_path {
        let srt = export_srt(&blocks);
        std::fs::write(&path, srt).map_err(|e| {
            McpToolError::OperationFailed(format!("failed to write SRT {}: {e}", path.display()))
        })?;
        srt_exported = Some(path.display().to_string());
    }
    let mut ass_exported = None;
    if let Some(path) = export_ass_path {
        let ass = export_ass(&blocks, &style_out, width, height);
        std::fs::write(&path, ass).map_err(|e| {
            McpToolError::OperationFailed(format!("failed to write ASS {}: {e}", path.display()))
        })?;
        ass_exported = Some(path.display().to_string());
    }

    let preview: Vec<Value> = blocks
        .iter()
        .take(20)
        .map(|b| {
            json!({
                "id": b.id,
                "start": us_to_secs(b.start_us),
                "end": us_to_secs(b.end_us),
                "text": b.text(),
            })
        })
        .collect();

    Ok(ToolResult::json(&json!({
        "enabled": enabled_out,
        "hidden": hidden_out,
        "block_count": blocks.len(),
        "blocks_preview": preview,
        "srt_exported": srt_exported,
        "ass_exported": ass_exported,
    })))
}

fn tool_cut_silences(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let remove_silences = opt_bool(args, "remove_silences")?.unwrap_or(true);
    let remove_fillers = opt_bool(args, "remove_fillers")?.unwrap_or(true);
    let min_silence_s = opt_f64(args, "min_silence_s")?.unwrap_or(0.45);
    let pad_s = opt_f64(args, "pad_s")?.unwrap_or(0.08);
    let enable_captions = opt_bool(args, "enable_captions")?.unwrap_or(false);
    let keep_phrase = opt_str(args, "keep_phrase")?.map(str::to_string);

    let opts = TalkingHeadCutOptions {
        remove_silences,
        remove_fillers,
        min_silence_us: non_neg_secs_to_us("min_silence_s", min_silence_s)?,
        pad_us: non_neg_secs_to_us("pad_s", pad_s)?,
        enable_captions,
        keep_phrase,
    };

    let (report, dur_us) = mutate_active(host, draft_token, "Cut silences", |project, _| {
        let vad_cfg = VadConfig {
            min_silence_us: opts.min_silence_us,
            pad_us: opts.pad_us,
            ..VadConfig::default()
        };
        let rep = plan_talking_head_cut(
            project,
            &opts,
            Some(|p: &Path| analyze_file_vad(p, &vad_cfg).ok()),
        );
        Ok((true, (rep, project.duration_us())))
    })?;

    Ok(ToolResult::json(&json!({
        "removed_silence_s": us_to_secs(report.removed_silence_us),
        "removed_filler_count": report.removed_filler_count,
        "kept_segments": report.kept_segments,
        "captions_enabled": report.captions_enabled,
        "timeline_duration_s": us_to_secs(dur_us),
    })))
}

fn tool_export_video(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_output = req_str(args, "output_path")?.trim();
    if raw_output.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "output_path",
            message: "output_path cannot be empty".to_string(),
        });
    }
    let output_path = PathBuf::from(raw_output);
    let codec_str = opt_str(args, "codec")?.unwrap_or("h264").to_ascii_lowercase();
    let quality_str = opt_str(args, "quality")?.unwrap_or("high").to_ascii_lowercase();
    let use_in_out = opt_bool(args, "use_in_out")?.unwrap_or(false);

    let codec = match codec_str.as_str() {
        "h264" => ExportCodec::H264,
        "hevc" => ExportCodec::Hevc,
        "wav" => ExportCodec::Wav,
        other => {
            return Err(McpToolError::InvalidArg {
                name: "codec",
                message: format!("unsupported codec '{other}' (use h264, hevc, or wav)"),
            });
        }
    };

    let quality = match quality_str.as_str() {
        "high" => ExportQuality::High,
        "web" => ExportQuality::Web,
        other => {
            return Err(McpToolError::InvalidArg {
                name: "quality",
                message: format!("unsupported quality '{other}' (use high or web)"),
            });
        }
    };

    let ctx = snapshot_active(host, draft_token)?;
    let cfg = ProjectExportConfig {
        output_path: output_path.clone(),
        codec,
        quality,
        use_in_out,
        backend: ctx.decode_backend,
    };

    host.set_export_status(ExportJobStatus {
        state: "running".to_string(),
        progress: 0.0,
        output_path: Some(output_path.to_string_lossy().into_owned()),
        error: None,
        frames_written: 0,
        output_bytes: 0,
    });

    let report = match export_project(&ctx.project, &cfg, |p| {
        let mut guard = host.state();
        guard.export_status.progress = p.clamp(0.0, 1.0);
    }) {
        Ok(report) => {
            host.set_export_status(ExportJobStatus {
                state: "done".to_string(),
                progress: 1.0,
                output_path: Some(output_path.to_string_lossy().into_owned()),
                error: None,
                frames_written: report.frames_written,
                output_bytes: report.output_bytes,
            });
            report
        }
        Err(e) => {
            host.set_export_status(ExportJobStatus {
                state: "error".to_string(),
                progress: 0.0,
                output_path: Some(output_path.to_string_lossy().into_owned()),
                error: Some(e.to_string()),
                frames_written: 0,
                output_bytes: 0,
            });
            return Err(McpToolError::OperationFailed(format!("export failed: {e}")));
        }
    };

    Ok(ToolResult::json(&json!({
        "output_path": output_path.to_string_lossy(),
        "encoder_name": report.encoder_name,
        "frames_written": report.frames_written,
        "output_bytes": report.output_bytes,
        "codec": codec_str,
        "quality": quality_str,
    })))
}

// =============================================================================
// Phase 6 Parity Tools (48/48 Total — 100% Editroom Parity + CollieCut Extras)
// =============================================================================

fn tool_export_status(host: &SharedProjectHost) -> Result<ToolResult, McpToolError> {
    let status = host.export_status();
    Ok(ToolResult::json(&json!({
        "state": status.state,
        "progress": status.progress,
        "output_path": status.output_path,
        "error": status.error,
        "frames_written": status.frames_written,
        "output_bytes": status.output_bytes,
    })))
}

fn tool_download_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    const MAX_DOWNLOAD_BYTES: u64 = 250 * 1024 * 1024;
    let url = req_str(args, "url")?.trim();
    if url.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "url",
            message: "url cannot be empty".to_string(),
        });
    }
    let folder_opt = opt_str(args, "folder")?.map(str::to_string);

    let local_path: PathBuf = if let Some(file_path) = url.strip_prefix("file://") {
        let decoded = file_path.replace("%20", " ");
        let p = PathBuf::from(decoded);
        if !p.exists() {
            return Err(McpToolError::OperationFailed(format!(
                "local file '{}' does not exist",
                p.display()
            )));
        }
        p
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let base_dir = host
            .state()
            .cache_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("colliecut_downloads"))
            .join("downloads");
        std::fs::create_dir_all(&base_dir).map_err(|e| {
            McpToolError::OperationFailed(format!("failed to create download dir: {e}"))
        })?;
        let raw_name = opt_str(args, "filename")?
            .map(str::to_string)
            .or_else(|| {
                url.split('?')
                    .next()
                    .and_then(|u| u.rsplit('/').next())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "downloaded_media.mp4".to_string());
        let safe_name: String = raw_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dest = base_dir.join(if safe_name.is_empty() {
            "downloaded_media.mp4".to_string()
        } else {
            safe_name
        });

        let resp = ureq::get(url)
            .call()
            .map_err(|e| McpToolError::OperationFailed(format!("download failed: {e}")))?;
        let mut reader = resp.into_reader().take(MAX_DOWNLOAD_BYTES + 1);
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .map_err(|e| McpToolError::OperationFailed(format!("read download failed: {e}")))?;
        if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
            return Err(McpToolError::OperationFailed(
                "downloaded file exceeds 250 MiB limit".to_string(),
            ));
        }
        std::fs::write(&dest, &bytes)
            .map_err(|e| McpToolError::OperationFailed(format!("failed to save download: {e}")))?;
        dest
    } else {
        return Err(McpToolError::InvalidArg {
            name: "url",
            message: "url must start with http://, https://, or file://".to_string(),
        });
    };

    let mut import_args = json!({
        "paths": [local_path.to_string_lossy()],
    });
    if let Some(folder) = folder_opt {
        import_args["folder"] = json!(folder);
    }
    tool_import_media(host, draft_token, &import_args)
}

fn tool_set_title_style(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let text = opt_str(args, "text")?.map(str::to_string);
    let font_name = opt_str(args, "font_name")?.map(str::to_string);
    let bold = opt_bool(args, "bold")?;
    let size = opt_f64(args, "size")?.map(|v| v as f32);
    let color = match opt_str(args, "color")? {
        Some(hex) => Some(parse_hex_rgba(hex).ok_or_else(|| McpToolError::InvalidArg {
            name: "color",
            message: format!("invalid hex color '{hex}'"),
        })?),
        None => None,
    };
    let x = opt_f64(args, "x")?.map(|v| v as f32);
    let y = opt_f64(args, "y")?.map(|v| v as f32);

    let updated = mutate_active(host, draft_token, "Style title", |project, _| {
        let ok = project.set_title_style(
            &clip_id,
            text.clone(),
            font_name.clone(),
            bold,
            size,
            color,
            x,
            y,
        );
        if !ok {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        }
        Ok((true, ok))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "updated": updated,
    })))
}

fn tool_duplicate_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let mut ids = HashSet::new();
    if let Some(single) = opt_str(args, "clip_id")? {
        ids.insert(ClipId::from_string(single));
    }
    if let Some(arr) = args.get("clip_ids").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                ids.insert(ClipId::from_string(s));
            }
        }
    }
    if ids.is_empty() {
        return Err(McpToolError::MissingArg("clip_id"));
    }

    let created = mutate_active(host, draft_token, "Duplicate clip", |project, _| {
        let linked = project.linked_clip_ids(&ids);
        let new_ids = project.duplicate_clips(&linked);
        if new_ids.is_empty() {
            return Err(McpToolError::OperationFailed(
                "no unlocked matching clips to duplicate".to_string(),
            ));
        }
        Ok((true, new_ids))
    })?;

    let id_strings: Vec<&str> = created.iter().map(ClipId::as_str).collect();
    Ok(ToolResult::json(&json!({
        "created_clip_ids": id_strings,
        "count": id_strings.len(),
    })))
}

fn tool_set_track(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let hidden = opt_bool(args, "hidden")?;
    let muted = opt_bool(args, "muted")?;
    let solo = opt_bool(args, "solo")?;
    let locked = opt_bool(args, "locked")?;
    let gain_db = opt_f64(args, "gain_db")?.map(|v| v as f32);

    let raw_id = opt_str(args, "track_id")?;
    let raw_label = opt_str(args, "track")?;
    if raw_id.is_none() && raw_label.is_none() {
        return Err(McpToolError::MissingArg("track_id"));
    }

    let resolved_id = mutate_active(host, draft_token, "Configure track", |project, _| {
        let tid = if let Some(id_str) = raw_id {
            let candidate = TrackId::from_string(id_str);
            if project.track(&candidate).is_some() {
                candidate
            } else {
                resolve_track_label_id(project, id_str)?
            }
        } else {
            resolve_track_label_id(project, raw_label.unwrap_or_default())?
        };
        if !project.set_track_flags(&tid, hidden, muted, solo, locked, gain_db) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' not found",
                tid.as_str()
            )));
        }
        Ok((true, tid))
    })?;

    Ok(ToolResult::json(&json!({
        "track_id": resolved_id.as_str(),
        "updated": true,
    })))
}

fn resolve_track_label_id(project: &Project, label: &str) -> Result<TrackId, McpToolError> {
    let trimmed = label.trim().to_ascii_uppercase();
    if let Some(rest) = trimmed.strip_prefix('V')
        && let Ok(n) = rest.parse::<usize>()
        && n >= 1
        && n <= project.video_tracks.len()
    {
        return Ok(project.video_tracks[n - 1].id.clone());
    }
    if let Some(rest) = trimmed.strip_prefix('A')
        && let Ok(n) = rest.parse::<usize>()
        && n >= 1
        && n <= project.audio_tracks.len()
    {
        return Ok(project.audio_tracks[n - 1].id.clone());
    }
    Err(McpToolError::InvalidArg {
        name: "track",
        message: format!("unknown track '{label}' (expected V1..Vn, A1..An, or track UUID)"),
    })
}

fn tool_set_solid_color(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let hex = req_str(args, "color")?;
    let color = parse_hex_rgba(hex).ok_or_else(|| McpToolError::InvalidArg {
        name: "color",
        message: format!("invalid hex color '{hex}' (use #RRGGBB or #RRGGBBAA)"),
    })?;

    mutate_active(host, draft_token, "Set solid color", |project, _| {
        if !project.set_solid_color(&clip_id, color) {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        }
        Ok((true, ()))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "color": hex,
    })))
}

fn tool_playback(host: &SharedProjectHost, args: &Value) -> Result<ToolResult, McpToolError> {
    let action = req_str(args, "action")?.trim().to_ascii_lowercase();
    match action.as_str() {
        "play" => {
            host.push_playback_command(PlaybackCommand::Play);
            Ok(ToolResult::json(&json!({
                "action": "play",
                "playhead_s": us_to_secs(host.playhead_us()),
            })))
        }
        "pause" => {
            host.push_playback_command(PlaybackCommand::Pause);
            Ok(ToolResult::json(&json!({
                "action": "pause",
                "playhead_s": us_to_secs(host.playhead_us()),
            })))
        }
        "seek" => {
            let secs = opt_f64(args, "time")?
                .ok_or(McpToolError::MissingArg("time"))?
                .max(0.0);
            let t_us = secs_to_us("time", secs)?;
            host.push_playback_command(PlaybackCommand::Seek(t_us));
            Ok(ToolResult::json(&json!({
                "action": "seek",
                "playhead_s": us_to_secs(t_us),
            })))
        }
        other => Err(McpToolError::InvalidArg {
            name: "action",
            message: format!("unsupported playback action '{other}' (use play, pause, or seek)"),
        }),
    }
}

fn tool_save_project(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let target_path = match opt_str(args, "path")? {
        Some(p) if !p.trim().is_empty() => PathBuf::from(p.trim()),
        _ => host.project_path().ok_or_else(|| {
            McpToolError::OperationFailed(
                "no active project path; pass 'path' argument to save_project".to_string(),
            )
        })?,
    };
    save_project_file(&ctx.project, &target_path)
        .map_err(|e| McpToolError::OperationFailed(format!("failed to save project: {e}")))?;
    if draft_token.is_none() {
        host.set_project_path(Some(target_path.clone()));
    }
    Ok(ToolResult::json(&json!({
        "saved": true,
        "path": target_path.to_string_lossy(),
    })))
}

fn tool_delete_markers(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let delete_all = opt_bool(args, "all")?.unwrap_or(false);
    let mut id_set = HashSet::new();
    if let Some(arr) = args.get("marker_ids").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str() {
                id_set.insert(MarkerId::from_string(s));
            }
        }
    }
    let start_opt = opt_f64(args, "start_s")?;
    let end_opt = opt_f64(args, "end_s")?;
    let range_us = match (start_opt, end_opt) {
        (Some(s), Some(e)) => Some((secs_to_us("start_s", s)?, secs_to_us("end_s", e)?)),
        (Some(s), None) => Some((secs_to_us("start_s", s)?, Micros::MAX / 4)),
        (None, Some(e)) => Some((0, secs_to_us("end_s", e)?)),
        (None, None) => None,
    };

    if !delete_all && id_set.is_empty() && range_us.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "marker_ids",
            message: "specify marker_ids, start_s/end_s range, or all=true".to_string(),
        });
    }

    let removed = mutate_active(host, draft_token, "Delete markers", |project, _| {
        let count = if delete_all {
            project.delete_markers(None, None)
        } else {
            let ids_arg = (!id_set.is_empty()).then_some(&id_set);
            project.delete_markers(ids_arg, range_us)
        };
        Ok((count > 0, count))
    })?;

    Ok(ToolResult::json(&json!({
        "deleted_count": removed,
    })))
}

fn parse_hex_rgba(raw: &str) -> Option<Rgba> {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Rgba::new(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            1.0,
        ))
    } else if hex.len() == 8 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
        Some(Rgba::new(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            f32::from(a) / 255.0,
        ))
    } else {
        None
    }
}

// =============================================================================
// Phase 7 Pro NLE Tools (Keyframes, WGSL Effects, Log/.cube LUT, FCPXML/EDL, Proxy)
// =============================================================================

fn tool_set_keyframes(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let clear = opt_bool(args, "clear")?.unwrap_or(false);
    let channel_opt = match opt_str(args, "channel")? {
        Some(ch) => Some(match ch.trim().to_ascii_lowercase().as_str() {
            "scale" => KeyframeChannel::Scale,
            "x" => KeyframeChannel::X,
            "y" => KeyframeChannel::Y,
            "rotation" | "rotation_deg" => KeyframeChannel::RotationDeg,
            "opacity" => KeyframeChannel::Opacity,
            "volume" | "volume_db" => KeyframeChannel::VolumeDb,
            other => {
                return Err(McpToolError::InvalidArg {
                    name: "channel",
                    message: format!("unknown keyframe channel '{other}'"),
                });
            }
        }),
        None => None,
    };

    let mut parsed_points: Vec<(Micros, f32, EasingKind)> = Vec::new();
    if let Some(arr) = args.get("points").and_then(Value::as_array) {
        for item in arr {
            let t_s = item
                .get("time_s")
                .and_then(Value::as_f64)
                .ok_or(McpToolError::MissingArg("points[].time_s"))?;
            let val = item
                .get("value")
                .and_then(Value::as_f64)
                .ok_or(McpToolError::MissingArg("points[].value"))? as f32;
            let easing = match item
                .get("easing")
                .and_then(Value::as_str)
                .unwrap_or("ease_in_out")
            {
                "linear" => EasingKind::Linear,
                "hold" => EasingKind::Hold,
                "ease_in" => EasingKind::EaseIn,
                "ease_out" => EasingKind::EaseOut,
                _ => EasingKind::EaseInOut,
            };
            parsed_points.push((secs_to_us("time_s", t_s)?, val, easing));
        }
    }

    let count = mutate_active(host, draft_token, "Set keyframes", |project, _| {
        let Some(clip) = project.clip_mut(&clip_id) else {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        };
        if clear {
            if let Some(ch) = channel_opt {
                if let Some(kf) = clip.keyframes.as_mut() {
                    kf.track_mut(ch).points.clear();
                    if kf.is_empty() {
                        clip.keyframes = None;
                    }
                }
            } else {
                clip.keyframes = None;
            }
            return Ok((true, 0usize));
        }
        let ch = channel_opt.ok_or(McpToolError::MissingArg("channel"))?;
        let kf = clip.keyframes.get_or_insert_with(ClipKeyframes::default);
        let track = kf.track_mut(ch);
        for &(t_us, val, easing) in &parsed_points {
            track.set_point(t_us, val, easing);
        }
        Ok((true, track.points.len()))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "point_count": count,
    })))
}

fn tool_set_effects(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let clear = opt_bool(args, "clear")?.unwrap_or(false);
    let rotation_deg = opt_f64(args, "rotation_deg")?.map(|v| v as f32);
    let vignette = opt_f64(args, "vignette")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let film_grain = opt_f64(args, "film_grain")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let corner_radius = opt_f64(args, "corner_radius")?.map(|v| (v as f32).clamp(0.0, 0.5));
    let chroma_enabled = opt_bool(args, "chroma_key_enabled")?;
    let chroma_color = match opt_str(args, "chroma_key_color")? {
        Some(hex) => Some(parse_hex_rgba(hex).ok_or_else(|| McpToolError::InvalidArg {
            name: "chroma_key_color",
            message: format!("invalid hex color '{hex}'"),
        })?),
        None => None,
    };
    let chroma_tol = opt_f64(args, "chroma_key_tolerance")?.map(|v| (v as f32).clamp(0.02, 0.8));
    let chroma_soft = opt_f64(args, "chroma_key_softness")?.map(|v| (v as f32).clamp(0.01, 0.4));

    // Support multi-region `delogos: [{ x, y, w, h, feather?, mode? }, ...]` (up to 4 simultaneous
    // GPU watermark removal boxes per clip).
    let delogos_list: Option<Vec<DelogoRegion>> = match args.get("delogos") {
        Some(Value::Array(arr)) => {
            let mut regions = Vec::with_capacity(arr.len().min(4));
            for item in arr.iter().take(4) {
                let Some(obj) = item.as_object() else {
                    return Err(McpToolError::InvalidArg {
                        name: "delogos",
                        message: "each element of 'delogos' must be an object".to_string(),
                    });
                };
                let mut reg = DelogoRegion::default();
                if let Some(v) = obj.get("x").and_then(Value::as_f64) {
                    reg.x = (v as f32).clamp(0.0, 0.995);
                }
                if let Some(v) = obj.get("y").and_then(Value::as_f64) {
                    reg.y = (v as f32).clamp(0.0, 0.995);
                }
                if let Some(v) = obj.get("w").and_then(Value::as_f64) {
                    reg.w = (v as f32).clamp(0.004, 1.0);
                }
                if let Some(v) = obj.get("h").and_then(Value::as_f64) {
                    reg.h = (v as f32).clamp(0.004, 1.0);
                }
                if let Some(v) = obj.get("feather").and_then(Value::as_f64) {
                    reg.feather = (v as f32).clamp(0.001, 0.08);
                }
                if let Some(m) = obj.get("mode").and_then(Value::as_str) {
                    reg.mode = DelogoMode::from_name(m);
                }
                regions.push(reg);
            }
            Some(regions)
        }
        Some(Value::Null) | None => None,
        Some(_) => {
            return Err(McpToolError::InvalidArg {
                name: "delogos",
                message: "'delogos' must be an array of delogo region objects".to_string(),
            });
        }
    };

    // Support both nested `delogo: { enabled, x, y, w, h, feather, mode }` and flat `delogo_*` args.
    let delogo_obj = args.get("delogo").and_then(Value::as_object);
    let delogo_enabled = delogo_obj
        .and_then(|o| o.get("enabled").and_then(Value::as_bool))
        .or(opt_bool(args, "delogo_enabled")?);
    let delogo_x = delogo_obj
        .and_then(|o| o.get("x").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_x")?)
        .map(|v| (v as f32).clamp(0.0, 0.995));
    let delogo_y = delogo_obj
        .and_then(|o| o.get("y").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_y")?)
        .map(|v| (v as f32).clamp(0.0, 0.995));
    let delogo_w = delogo_obj
        .and_then(|o| o.get("w").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_w")?)
        .map(|v| (v as f32).clamp(0.004, 1.0));
    let delogo_h = delogo_obj
        .and_then(|o| o.get("h").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_h")?)
        .map(|v| (v as f32).clamp(0.004, 1.0));
    let delogo_feather = delogo_obj
        .and_then(|o| o.get("feather").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_feather")?)
        .map(|v| (v as f32).clamp(0.001, 0.08));
    let delogo_mode = delogo_obj
        .and_then(|o| o.get("mode").and_then(Value::as_str))
        .or(opt_str(args, "delogo_mode")?)
        .map(DelogoMode::from_name);
    let has_delogo_geom = delogo_x.is_some()
        || delogo_y.is_some()
        || delogo_w.is_some()
        || delogo_h.is_some()
        || delogo_feather.is_some()
        || delogo_mode.is_some();

    let delogo_count = mutate_active(host, draft_token, "Set GPU effects", |project, _| {
        let Some(clip) = project.clip_mut(&clip_id) else {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        };
        if clear {
            clip.effects = None;
            return Ok((true, 0usize));
        }
        let fx = clip.effects.get_or_insert_with(ClipEffects::default);
        if let Some(v) = rotation_deg {
            fx.rotation_deg = v;
        }
        if let Some(v) = vignette {
            fx.vignette = v;
        }
        if let Some(v) = film_grain {
            fx.film_grain = v;
        }
        if let Some(v) = corner_radius {
            fx.corner_radius = v;
        }
        if let Some(v) = chroma_enabled {
            fx.chroma_key_enabled = v;
        }
        if let Some(c) = chroma_color {
            fx.chroma_key_color = c;
        }
        if let Some(v) = chroma_tol {
            fx.chroma_key_tolerance = v;
        }
        if let Some(v) = chroma_soft {
            fx.chroma_key_softness = v;
        }
        if let Some(ref regions) = delogos_list {
            fx.set_delogos(regions);
        } else if delogo_enabled == Some(false) {
            fx.set_delogos(&[]);
        } else if delogo_enabled == Some(true) || has_delogo_geom {
            let region = fx.delogo.get_or_insert_with(DelogoRegion::default);
            if let Some(v) = delogo_x {
                region.x = v;
            }
            if let Some(v) = delogo_y {
                region.y = v;
            }
            if let Some(v) = delogo_w {
                region.w = v;
            }
            if let Some(v) = delogo_h {
                region.h = v;
            }
            if let Some(v) = delogo_feather {
                region.feather = v;
            }
            if let Some(m) = delogo_mode {
                region.mode = m;
            }
        }
        let count = fx.all_delogos().len();
        if fx.is_identity() {
            clip.effects = None;
        }
        Ok((true, count))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "updated": true,
        "delogo_count": delogo_count,
    })))
}

fn tool_set_lut(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let clear = opt_bool(args, "clear")?.unwrap_or(false);
    let log_profile = opt_str(args, "log_profile")?.map(LogProfile::from_name);
    let custom_lut_path = opt_str(args, "custom_lut_path")?.map(|s| s.trim().to_string());
    let lut_intensity = opt_f64(args, "lut_intensity")?.map(|v| (v as f32).clamp(0.0, 1.0));

    if let Some(ref p) = custom_lut_path
        && !p.is_empty()
    {
        gpu_compositor::load_cube_lut_file(Path::new(p)).map_err(|e| {
            McpToolError::InvalidArg {
                name: "custom_lut_path",
                message: e,
            }
        })?;
    }

    mutate_active(host, draft_token, "Set LUT / Log profile", |project, _| {
        let Some(clip) = project.clip_mut(&clip_id) else {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        };
        if clear {
            clip.color_pipeline = None;
            return Ok((true, ()));
        }
        let cp = clip.color_pipeline.get_or_insert_with(ColorPipeline::default);
        if let Some(lp) = log_profile {
            cp.log_profile = lp;
        }
        if let Some(ref p) = custom_lut_path {
            cp.custom_lut_path = (!p.is_empty()).then(|| p.clone());
        }
        if let Some(intensity) = lut_intensity {
            cp.lut_intensity = intensity;
        }
        if cp.is_identity() {
            clip.color_pipeline = None;
        }
        Ok((true, ()))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "updated": true,
    })))
}

fn tool_export_interchange(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let fmt = req_str(args, "format")?.trim().to_ascii_lowercase();
    let out_raw = req_str(args, "output_path")?.trim();
    if out_raw.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "output_path",
            message: "output_path cannot be empty".to_string(),
        });
    }
    let ctx = snapshot_active(host, draft_token)?;
    let content = match fmt.as_str() {
        "fcpxml" => export_fcpxml(&ctx.project),
        "edl" => export_edl(&ctx.project),
        other => {
            return Err(McpToolError::InvalidArg {
                name: "format",
                message: format!("unsupported interchange format '{other}' (use fcpxml or edl)"),
            });
        }
    };
    let out_path = PathBuf::from(out_raw);
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&out_path, content.as_bytes())
        .map_err(|e| McpToolError::OperationFailed(format!("failed to write {fmt}: {e}")))?;

    Ok(ToolResult::json(&json!({
        "format": fmt,
        "output_path": out_path.to_string_lossy(),
        "bytes": content.len(),
    })))
}

fn tool_generate_proxies(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let filter_ids: Option<HashSet<String>> = args
        .get("asset_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        });

    let proxy_dir = host.state().cache_dir.as_ref().map(|d| d.join("proxies"));
    let mut generated = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();

    for asset in &ctx.project.assets {
        if asset.kind != MediaKind::Video {
            continue;
        }
        if let Some(ref set) = filter_ids
            && !set.contains(asset.id.as_str())
        {
            continue;
        }
        if !needs_proxy(asset.width, asset.height) {
            skipped.push(json!({
                "asset_id": asset.id.as_str(),
                "reason": "already <= 720p",
            }));
            continue;
        }
        match generate_720p_proxy(Path::new(&asset.path), proxy_dir.as_deref()) {
            Ok(proxy_path) => generated.push(json!({
                "asset_id": asset.id.as_str(),
                "proxy_path": proxy_path.to_string_lossy(),
            })),
            Err(e) => errors.push(json!({
                "asset_id": asset.id.as_str(),
                "error": e.to_string(),
            })),
        }
    }

    Ok(ToolResult::json(&json!({
        "generated": generated,
        "skipped": skipped,
        "errors": errors,
    })))
}

// =============================================================================
// Phase 8 AI-Native Platform Tools (Visual Critique, Auto-Reframe, Multi-Agent Studio)
// =============================================================================

fn parse_aspect_arg(raw: &str) -> Result<AspectPreset, McpToolError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "9:16" | "vertical" | "portrait" => Ok(AspectPreset::Vertical9x16),
        "16:9" | "widescreen" | "landscape" | "horizontal" => Ok(AspectPreset::Widescreen16x9),
        "1:1" | "square" => Ok(AspectPreset::Square1x1),
        "4:5" => Ok(AspectPreset::Portrait4x5),
        other => Err(McpToolError::InvalidArg {
            name: "aspect",
            message: format!("unsupported aspect '{other}' (use 9:16, 16:9, 1:1, or 4:5)"),
        }),
    }
}

fn tool_visual_critique(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let auto_fix = opt_bool(args, "auto_fix")?.unwrap_or(false);
    let samples = args
        .get("samples")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(6)
        .clamp(1, 16);

    let ctx = snapshot_active(host, draft_token)?;
    let mut pcm_map: HashMap<AssetId, Arc<Vec<f32>>> = HashMap::new();
    for ac in ctx.project.audible_audio_clips() {
        if pcm_map.contains_key(&ac.asset_id) {
            continue;
        }
        if let Some(asset) = ctx.project.asset(&ac.asset_id)
            && let Ok(pcm) = decode_audio_48k_stereo(Path::new(&asset.path))
        {
            pcm_map.insert(ac.asset_id.clone(), Arc::new(pcm));
        }
    }
    let pcm_opt = (!pcm_map.is_empty()).then_some(&pcm_map);
    let before = audit_project_visual_and_audio(&ctx.project, pcm_opt, ctx.decode_backend, samples)
        .map_err(|e| McpToolError::OperationFailed(format!("visual critique failed: {e}")))?;

    if !auto_fix || before.issues.is_empty() {
        return Ok(ToolResult::json(&json!({
            "score": before.score,
            "sampled_frames": before.sampled_frames,
            "integrated_lufs": before.integrated_lufs,
            "issues": before.issues,
            "summary": before.summary,
            "auto_fixed": false,
        })));
    }

    let repairs = mutate_active(host, draft_token, "Visual self-critique repair", |project, _| {
        let actions = apply_self_critique_fixes(project, &before, pcm_opt);
        Ok((!actions.is_empty(), actions))
    })?;

    let after_ctx = snapshot_active(host, draft_token)?;
    let after =
        audit_project_visual_and_audio(&after_ctx.project, pcm_opt, after_ctx.decode_backend, samples)
            .unwrap_or_else(|_| before.clone());

    Ok(ToolResult::json(&json!({
        "score_before": before.score,
        "score_after": after.score,
        "repairs": repairs,
        "issues_remaining": after.issues,
        "summary": after.summary,
        "auto_fixed": !repairs.is_empty(),
    })))
}

fn tool_auto_reframe(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let aspect = parse_aspect_arg(req_str(args, "aspect")?)?;
    let track_subject = opt_bool(args, "track_subject")?.unwrap_or(true);
    let backend = host.state().decode_backend;

    let report = mutate_active(host, draft_token, "Smart Auto-Reframe", |project, _| {
        let rep = auto_reframe_project(project, aspect, track_subject, backend);
        Ok((true, rep))
    })?;

    Ok(ToolResult::json(&json!({
        "target_width": report.target_width,
        "target_height": report.target_height,
        "reframed_clip_count": report.reframed_clips.len(),
        "total_keyframes_created": report.total_keyframes_created,
        "titles_adjusted": report.titles_adjusted,
        "captions_adjusted": report.captions_adjusted,
    })))
}

fn tool_multi_agent_studio(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let brief = opt_str(args, "brief")?.unwrap_or("").to_string();
    let target_aspect = opt_str(args, "aspect")?.map(parse_aspect_arg).transpose()?;
    let auto_fix = opt_bool(args, "auto_fix")?.unwrap_or(true);
    let ctx = snapshot_active(host, draft_token)?;
    let presence_host = draft_token.is_none().then_some(host);

    // Run outside the host mutex so each specialist emits live AgentPresence cursors without deadlock.
    let mut working = (*ctx.project).clone();
    let report = crate::studio::run_multi_agent_studio(
        &mut working,
        &brief,
        target_aspect,
        auto_fix,
        ctx.decode_backend,
        presence_host,
    );

    if report.changed {
        mutate_active(host, draft_token, "Multi-Agent Studio", |project, _| {
            *project = working.clone();
            Ok((true, ()))
        })?;
    }

    Ok(ToolResult::json(&json!({
        "changed": report.changed,
        "critique_before": report.critique_before,
        "critique_after": report.critique_after,
        "steps": report.steps,
        "summary_en": report.summary_en,
        "summary_zh": report.summary_zh,
    })))
}

// =============================================================================
// Explicit Draft Session Tools
// =============================================================================

fn tool_begin_draft(host: &SharedProjectHost, args: &Value) -> Result<ToolResult, McpToolError> {
    let token_opt = opt_str(args, "token")?.map(str::to_string);
    let mut guard = host.state();
    let live = Arc::clone(guard.history.current());
    let base_rev = guard.history.current_revision();
    let token = guard.drafts.begin_draft(token_opt, &live, base_rev);

    Ok(ToolResult::json(&json!({
        "draft_token": token,
        "base_revision": base_rev,
    })))
}

fn tool_commit_draft(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let token = opt_str(args, "token")?
        .or(draft_token)
        .ok_or(McpToolError::MissingArg("token"))?
        .to_string();
    let label = opt_str(args, "label")?.unwrap_or("MCP draft").to_string();

    let mut guard = host.state();
    let HostState {
        history, drafts, ..
    } = &mut *guard;
    let changed = drafts.commit_draft(&token, history, &label)?;
    let rev = history.current_revision();

    Ok(ToolResult::json(&json!({
        "draft_token": token,
        "committed": true,
        "changed": changed,
        "revision": rev,
    })))
}

fn tool_discard_draft(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let token = opt_str(args, "token")?
        .or(draft_token)
        .ok_or(McpToolError::MissingArg("token"))?
        .to_string();
    let discarded = host.discard_draft(&token);

    Ok(ToolResult::json(&json!({
        "draft_token": token,
        "discarded": discarded,
    })))
}

fn tool_generate_tts(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let text = req_str(args, "text")?.trim().to_string();
    if text.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "text",
            message: "voiceover text cannot be empty".to_string(),
        });
    }
    let voice = opt_str(args, "voice")?.unwrap_or("auto").trim().to_string();
    let speed = opt_f64(args, "speed")?.unwrap_or(1.0).clamp(0.5, 2.0) as f32;
    let provider_str = opt_str(args, "provider")?
        .unwrap_or("local_system")
        .trim()
        .to_ascii_lowercase();
    let provider = match provider_str.as_str() {
        "local" | "local_system" | "system" => TtsProvider::LocalSystem,
        "edge" | "edge_neural" | "edge_tts" => TtsProvider::EdgeNeural,
        "aliyun" | "aliyun_dashscope" | "dashscope" | "cosyvoice" => TtsProvider::AliyunDashScope,
        "local_neural" | "kokoro" | "sherpa" | "piper" => TtsProvider::LocalNeural,
        "openai_compat" | "openai" | "cloud" => TtsProvider::OpenAiCompat,
        "custom" | "custom_plugin" | "plugin" => TtsProvider::CustomPlugin,
        other => {
            return Err(McpToolError::InvalidArg {
                name: "provider",
                message: format!(
                    "unsupported provider '{other}' (use 'edge_neural', 'aliyun_dashscope', 'local_neural', 'openai_compat', 'local_system', or 'custom_plugin')"
                ),
            });
        }
    };
    let plugin_id = opt_str(args, "plugin_id")?.map(str::to_string);
    let instruct = opt_str(args, "instruct")?.map(str::to_string);
    let reference_audio = opt_str(args, "reference_audio")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let start_override_us = match opt_f64(args, "start")? {
        Some(s) => Some(non_neg_secs_to_us("start", s)?),
        None => None,
    };
    let track_spec = opt_str(args, "track")?.map(str::to_string);
    let enable_captions = opt_bool(args, "enable_captions")?.unwrap_or(true);
    let duck_bgm = opt_bool(args, "duck_bgm")?.unwrap_or(true);
    let cloud_base_url = opt_str(args, "base_url")?.map(str::to_string);
    let cloud_api_key = opt_str(args, "api_key")?.map(str::to_string);
    let cloud_model = opt_str(args, "model")?.map(str::to_string);

    let ctx = snapshot_active(host, draft_token)?;
    let output_path = match ctx.cache_dir.as_ref() {
        Some(dir) => {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            dir.join("tts").join(format!("tts_{ts}.wav"))
        }
        None => default_tts_output_path(&text),
    };

    let req = TtsRequest {
        text,
        provider,
        voice,
        speed,
        output_path,
        cloud_base_url,
        cloud_api_key,
        cloud_model,
        plugin_id,
        instruct,
        reference_audio,
    };
    let tts_out =
        synthesize_tts(&req).map_err(|e| McpToolError::OperationFailed(e.to_string()))?;
    let probed = probe_media(&tts_out.path)
        .map_err(|e| McpToolError::OperationFailed(format!("failed to probe TTS wav: {e}")))?;

    let out = mutate_active(host, draft_token, "Generate TTS voiceover", |project, playhead_us| {
        let start_us = start_override_us.unwrap_or(playhead_us.max(0));
        let target_track = if let Some(ref spec) = track_spec {
            resolve_track(project, spec, TrackKind::Audio, true)?
        } else {
            // Find an unlocked audio track with no overlap at [start_us, start_us + dur],
            // or append a new audio track so we never overwrite existing dialogue/BGM.
            let end_us = start_us.saturating_add(tts_out.duration_us.max(1));
            let free = project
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
                .map(|t| t.id.clone());
            match free {
                Some(tid) => tid,
                None => project.add_track(TrackKind::Audio),
            }
        };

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
            kind: probed.kind,
            duration_us: tts_out.duration_us.max(probed.duration_us),
            width: probed.width,
            height: probed.height,
            fps: probed.fps,
            has_audio: true,
        };
        let asset_id = asset.id.clone();
        project.assets.push(asset);
        project.set_asset_transcript(asset_id.clone(), tts_out.transcript.clone());

        let inserted = project.insert_asset_at(&asset_id, Some(&target_track), start_us);
        let clip_id = inserted.first().cloned().ok_or_else(|| {
            McpToolError::OperationFailed("failed to place generated TTS clip on timeline".into())
        })?;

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
        let ducked = if duck_bgm {
            apply_dialogue_ducking(project, -9.0)
        } else {
            0
        };

        Ok((
            true,
            json!({
                "asset_id": asset_id.as_str(),
                "clip_id": clip_id.as_str(),
                "path": tts_out.path.to_string_lossy(),
                "duration": us_to_secs(tts_out.duration_us),
                "track": track_label(project, &target_track),
                "start": us_to_secs(start_us),
                "voice": tts_out.voice_used,
                "word_count": tts_out.transcript.words.len(),
                "captions_enabled": project.captions.is_some(),
                "ducked_bgm_clips": ducked,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

fn tool_list_plugins(args: &Value) -> Result<ToolResult, McpToolError> {
    let category = match opt_str(args, "category")? {
        None => None,
        Some(s) => match s.trim().to_ascii_lowercase().as_str() {
            "tts" => Some(PluginCategory::Tts),
            "delogo" | "watermark" => Some(PluginCategory::Delogo),
            "media_search" | "media" | "stock" => Some(PluginCategory::MediaSearch),
            "audio_separate" | "vocals" | "denoise" => Some(PluginCategory::AudioSeparate),
            "motion_render" | "motion" | "remotion" => Some(PluginCategory::MotionRender),
            other => {
                return Err(McpToolError::InvalidArg {
                    name: "category",
                    message: format!("expected 'tts' or 'delogo', got '{other}'"),
                });
            }
        },
    };
    let plugins = match category {
        Some(cat) => plugins_by_category(cat),
        None => all_plugins(),
    };
    let dir = default_plugins_dir();
    Ok(ToolResult::json(&json!({
        "plugins_dir": dir.to_string_lossy(),
        "count": plugins.len(),
        "plugins": plugins,
    })))
}

fn tool_apply_storyboard(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let (spec, base_dir): (StoryboardSpec, Option<PathBuf>) =
        if let Some(path_str) = opt_str(args, "storyboard_path")? {
            let p = PathBuf::from(path_str);
            let raw = std::fs::read_to_string(&p).map_err(|e| {
                McpToolError::OperationFailed(format!(
                    "failed to read storyboard '{}': {e}",
                    p.display()
                ))
            })?;
            let parsed: StoryboardSpec = serde_json::from_str(&raw).map_err(|e| {
                McpToolError::InvalidArg {
                    name: "storyboard_path",
                    message: format!("invalid storyboard JSON in '{}': {e}", p.display()),
                }
            })?;
            let dir = p.parent().map(Path::to_path_buf);
            (parsed, dir)
        } else if let Some(obj) = args.get("storyboard").filter(|v| !v.is_null()) {
            let parsed: StoryboardSpec = serde_json::from_value(obj.clone()).map_err(|e| {
                McpToolError::InvalidArg {
                    name: "storyboard",
                    message: format!("invalid storyboard JSON: {e}"),
                }
            })?;
            (parsed, None)
        } else {
            return Err(McpToolError::MissingArg("storyboard or storyboard_path"));
        };

    let ctx = snapshot_active(host, draft_token)?;
    let tts_cache_dir = ctx.cache_dir.map(|d| d.join("tts"));

    let report = mutate_active(host, draft_token, "Apply storyboard", |project, _| {
        let rep = compile_storyboard_into_project(
            project,
            &spec,
            base_dir.as_deref(),
            tts_cache_dir.as_deref(),
        )
        .map_err(McpToolError::OperationFailed)?;
        Ok((true, rep))
    })?;

    let report_val = serde_json::to_value(&report)
        .map_err(|e| McpToolError::OperationFailed(format!("failed to serialize report: {e}")))?;
    Ok(ToolResult::json(&report_val))
}

fn tool_inspect_at(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let time_s = req_f64(args, "time_s")?;
    let render_frame = opt_bool(args, "render_frame")?.unwrap_or(false);
    let ctx = snapshot_active(host, draft_token)?;
    let mut info = crate::surgical::inspect_project_at(&ctx.project, time_s);

    if render_frame {
        let time_us = (time_s.max(0.0) * (MICROS_PER_SEC as f64)).round() as Micros;
        let out_w = ctx.project.width.clamp(160, 1280);
        let out_h = ((u64::from(out_w) * u64::from(ctx.project.height.max(1)))
            / u64::from(ctx.project.width.max(1)))
        .clamp(90, 1280) as u32;
        let mut pool = TimelineDecoderPool::new(DecodeBackend::Auto);
        let mut compositor = GpuCompositor::new_headless()
            .map_err(|e| McpToolError::OperationFailed(format!("GPU init failed: {e}")))?;
        let resolved = pool
            .resolve_frame_at(&ctx.project, time_us, out_w, out_h, true)
            .map_err(|e| McpToolError::OperationFailed(format!("frame resolve failed: {e}")))?;
        let rgba = render_resolved_offscreen_rgba(&mut compositor, out_w, out_h, &resolved)
            .map_err(|e| McpToolError::OperationFailed(format!("GPU render failed: {e}")))?;
        let mut rgb = Vec::with_capacity((out_w as usize) * (out_h as usize) * 3);
        for px in rgba.chunks_exact(4) {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        }
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, FRAME_JPEG_QUALITY);
        encoder
            .encode(&rgb, out_w, out_h, ColorType::Rgb8.into())
            .map_err(|e| McpToolError::OperationFailed(format!("JPEG encode failed: {e}")))?;
        if let Some(obj) = info.as_object_mut() {
            obj.insert("rendered_frame_width".into(), json!(out_w));
            obj.insert("rendered_frame_height".into(), json!(out_h));
        }
        return Ok(ToolResult {
            content: vec![
                ToolContent::Text(serde_json::to_string_pretty(&info).unwrap_or_default()),
                ToolContent::Image {
                    mime_type: "image/jpeg".to_string(),
                    base64: crate::encode_base64(&jpeg),
                },
            ],
            is_error: false,
        });
    }

    Ok(ToolResult::json(&info))
}

fn tool_patch_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let patch: crate::surgical::ClipPatchSpec = serde_json::from_value(args.clone())
        .map_err(|e| McpToolError::InvalidArg {
            name: "patch_clip",
            message: format!("invalid clip patch payload: {e}"),
        })?;

    let res = mutate_active(host, draft_token, "Patch clip", |project, _| {
        let out = crate::surgical::apply_clip_patch(project, &patch)
            .map_err(McpToolError::OperationFailed)?;
        Ok((true, out))
    })?;

    // Seek any open live CollieCut GUI playhead straight to the modified timestamp.
    if draft_token.is_none() {
        host.push_playback_command(PlaybackCommand::Seek(res.seek_us));
    }

    let val = serde_json::to_value(&res)
        .map_err(|e| McpToolError::OperationFailed(format!("failed to serialize patch result: {e}")))?;
    Ok(ToolResult::json(&val))
}

fn tool_preview_range(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let start_s = req_f64(args, "start_s")?;
    let end_s = req_f64(args, "end_s")?;
    let output_path = PathBuf::from(req_str(args, "output_path")?);
    let quality = match opt_str(args, "quality")?.unwrap_or("web") {
        "high" => ExportQuality::High,
        _ => ExportQuality::Web,
    };

    let ctx = snapshot_active(host, draft_token)?;
    let start_us = (start_s.max(0.0) * (MICROS_PER_SEC as f64)).round() as Micros;
    let end_us = (end_s.max(0.0) * (MICROS_PER_SEC as f64)).round() as Micros;
    let cfg = ProjectExportConfig {
        output_path: output_path.clone(),
        codec: ExportCodec::H264,
        quality,
        use_in_out: false,
        backend: DecodeBackend::Auto,
    };
    let report = timeline_engine::export_project_range(&ctx.project, start_us, end_us, &cfg, |_| {})
        .map_err(|e| McpToolError::OperationFailed(format!("preview_range export failed: {e}")))?;

    Ok(ToolResult::json(&json!({
        "output_path": output_path.to_string_lossy(),
        "start_s": start_s,
        "end_s": end_s,
        "duration_s": (end_us.saturating_sub(start_us) as f64) / (MICROS_PER_SEC as f64),
        "frames": report.frames_written,
        "bytes": report.output_bytes,
    })))
}
