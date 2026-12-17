//! Shared V1 atomic editing tool registry, SQLite FTS5 visual notes store, Draft sessions,
//! and local Streamable HTTP / stdio MCP server.

pub mod base64;
pub mod draft;
pub mod http;
pub mod ingest;
pub mod library;
pub mod notes;
pub mod protocol;
pub mod publish_kit;
pub mod stdio;
pub mod storyboard;
pub mod studio;
pub mod surgical;
pub mod tools;

pub use base64::encode_base64;
pub use draft::{DraftEntry, DraftStore};
pub use http::{MAX_REQUEST_BODY_BYTES, McpHttpServer};
pub use ingest::{IngestAssetEntry, IngestOptions, IngestReport, run_ingest_clips};
pub use library::{
    AssetLibraryStore, AssetMemory, AssetMemoryUpdate, DefaultDirSource, ENV_LIBRARY_DB,
    ENV_LIBRARY_DIR, LibraryClipRange, LibraryConfigReport, LibraryError, LibraryItem,
    LibraryRoot, LibraryScanReport, LibrarySearchQuery, PlatformEnv, TargetPlatform,
    default_library_db_path, effective_library_dir_readonly, normalize_library_path,
    os_default_library_dir, os_default_library_dir_for,
};
pub use notes::{MediaNotesStore, NoteHit, NotesError, default_notes_db_path};
pub use protocol::{
    DEFAULT_MCP_PORT, MCP_PROTOCOL_VERSION, handle_jsonrpc_message,
    handle_jsonrpc_message_with_agent, parse_draft_query,
};
pub use publish_kit::{
    CoverCropAnchor, ExecutePublishOptions, PreparePublishKitOptions, PublishKitReport,
    derive_publish_covers_from_images, execute_publish, prepare_publish_kit,
};
pub use stdio::{run_stdio_bridge_to_http, run_stdio_cli, run_stdio_with_host};
pub use storyboard::{
    CompiledBeatSummary, StoryboardBeat, StoryboardBgm, StoryboardCaptions, StoryboardChromaKey,
    StoryboardCompileReport, StoryboardDelogo, StoryboardOverlay, StoryboardSfx, StoryboardShot,
    StoryboardSpec, StoryboardTitle, StoryboardTransition, StoryboardTtsConfig,
    compile_storyboard_into_project,
};
pub use studio::{
    MultiAgentStudioReport, StudioRole, StudioStepReport, run_multi_agent_studio,
};
pub use surgical::{
    AudioEnhanceSpec, ClipPatchResult, ClipPatchSpec, WatchFocusSignal, apply_clip_patch,
    apply_clip_patch_with_context, apply_template_update_to_project, first_changed_clip_start_us,
    focus_sidecar_path, inspect_project_at, read_focus_sidecar,
    register_or_reuse_svg_template_asset, write_focus_sidecar,
};
pub use tools::{
    AgentPresenceEvent, ExportJobStatus, HostState, McpToolError, PlaybackCommand,
    SERVER_INSTRUCTIONS, SharedProjectHost, ToolContent, ToolDefinition, ToolResult, execute_tool,
    tool_definitions, tool_definitions_mcp, tool_definitions_openai,
};
