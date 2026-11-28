//! Shared V1 atomic editing tool registry, SQLite FTS5 visual notes store, Draft sessions,
//! and local Streamable HTTP / stdio MCP server.

pub mod base64;
pub mod draft;
pub mod notes;
pub mod tools;

pub use base64::encode_base64;
pub use draft::{DraftEntry, DraftStore};
pub use notes::{MediaNotesStore, NoteHit, NotesError, default_notes_db_path};
pub use tools::{
    HostState, McpToolError, SERVER_INSTRUCTIONS, SharedProjectHost, ToolContent, ToolDefinition,
    ToolResult, execute_tool, tool_definitions, tool_definitions_mcp, tool_definitions_openai,
};
