//! Shared V1 atomic editing tool catalog, JSON schemas (MCP + OpenAI/DeepSeek), and executor.
//!
//! Single source of truth used by both external MCP clients (direct live timeline edits or
//! explicit `?draft=` sessions) and the internal `magic-agent` (always draft-isolated).

#![allow(unused_imports)]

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
    AspectPreset, AssetId, AudioEnhance, AudioEqPreset, BlendMode, CaptionFix, CaptionPreset,
    CaptionStyle, Clip, ClipEffects, ClipId, ClipKeyframes, ClipKind, ColorPipeline, DelogoMode,
    DelogoRegion, EasingKind, KeyframeChannel, LinkId, LogProfile, MarkerId, MarkerTint,
    MediaAsset, MediaKind, Project, ProjectHistory, Rgba, SpeedRamp, TrackId, TrackKind,
    Transition, TransitionKind, ZoomMode, ZoomMove, derive_caption_blocks, export_ass, export_edl,
    export_fcpxml, export_srt, parse_srt, save_project as save_project_file,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use speech_engine::{
    PluginCategory, TalkingHeadCutOptions, TranscriptCache, TtsProvider, TtsRequest, VadConfig,
    all_plugins, analyze_file_vad, default_plugins_dir, default_tts_output_path,
    plan_talking_head_cut, plugin_search_dirs, plugins_by_category, synthesize_tts,
    transcribe_file,
};
use thiserror::Error;
use timeline_engine::{
    ProjectExportConfig, TimelineDecoderPool, apply_self_critique_fixes,
    audit_project_visual_and_audio, export_project, render_resolved_offscreen_rgba,
};
use tracing::warn;

use crate::base64::encode_base64;
use crate::draft::DraftStore;
use crate::library::{
    AssetLibraryStore, AssetMemoryUpdate, LibraryClipRange, LibrarySearchQuery,
    default_library_db_path, effective_library_dir_readonly, normalize_library_path,
};
use crate::notes::{MediaNotesStore, NotesError};
use crate::storyboard::{StoryboardSpec, compile_storyboard_into_project};
use crate::surgical::AudioEnhanceSpec;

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


mod handlers_media;
mod handlers_pro;
mod handlers_timeline;
mod helpers;
mod host;
mod schema;

use handlers_media::*;
use handlers_pro::*;
use handlers_timeline::*;
use helpers::*;
pub use host::{
    AgentPresenceEvent, ExportJobStatus, HostState, McpToolError, PlaybackCommand,
    SharedProjectHost, ToolContent, ToolResult,
};
use host::{mutate_active, snapshot_active};
pub use schema::{ToolDefinition, tool_definitions, tool_definitions_mcp, tool_definitions_openai};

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
        "prepare_publish_kit" => tool_prepare_publish_kit(host, args),
        "publish_video" => tool_publish_video(args),
        "list_templates" => tool_list_templates(host, args),
        "render_template" => tool_render_template(host, args),
        "add_template_clip" => tool_add_template_clip(host, draft_token, args),
        "update_clip_template" => tool_update_clip_template(host, draft_token, args),
        "library_config" => tool_library_config(args),
        "library_add_root" => tool_library_add_root(args),
        "library_scan" => tool_library_scan(args),
        "library_search" => tool_library_search(args),
        "library_remember" => tool_library_remember(args),
        "get_review_pins" => tool_get_review_pins(host, draft_token, args),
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

