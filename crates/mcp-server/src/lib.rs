//! Shared V1 atomic editing tool registry, SQLite FTS5 visual notes store, Draft sessions,
//! and local Streamable HTTP / stdio MCP server.

pub mod base64;
pub mod draft;
pub mod http;
pub mod notes;
pub mod protocol;
pub mod stdio;
pub mod storyboard;
pub mod studio;
pub mod tools;

pub use base64::encode_base64;
pub use draft::{DraftEntry, DraftStore};
pub use http::{MAX_REQUEST_BODY_BYTES, McpHttpServer};
pub use notes::{MediaNotesStore, NoteHit, NotesError, default_notes_db_path};
pub use protocol::{
    DEFAULT_MCP_PORT, MCP_PROTOCOL_VERSION, handle_jsonrpc_message,
    handle_jsonrpc_message_with_agent, parse_draft_query,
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
pub use tools::{
    AgentPresenceEvent, ExportJobStatus, HostState, McpToolError, PlaybackCommand,
    SERVER_INSTRUCTIONS, SharedProjectHost, ToolContent, ToolDefinition, ToolResult, execute_tool,
    tool_definitions, tool_definitions_mcp, tool_definitions_openai,
};
