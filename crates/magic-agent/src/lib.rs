//! DeepSeek V4.1 multimodal & OpenAI-compatible Magic Agent with Draft isolation and `@` context.

pub mod agent;
pub mod client;
pub mod config;
pub mod mentions;

use thiserror::Error;

pub use agent::{
    MagicMode, MagicOutcome, MagicProgressEvent, run_magic_on_draft,
};
pub use client::{
    ChatMessage, ChatTurnResponse, ContentPart, MessageContent, OpenAiCompatClient, ProbeReport,
    ToolCallRequest, probe_provider_contract,
};
pub use config::{
    DEFAULT_MAX_TURNS, DEFAULT_MCP_PORT, DEFAULT_TIMEOUT_SECS, MagicConfig, ProviderPreset,
    ToolImageMode, default_config_path, load_config, save_config,
};
pub use mentions::{
    ClipLabel, MagicPointers, MarkerLabel, Mention, TimeSpan, TypedTime,
    build_editor_system_prompt, build_user_brief, clip_labels, marker_labels, parse_mentions,
    parse_time_span, parse_times,
};

/// Errors produced by `magic-agent` configuration, provider HTTP calls, or agent execution.
#[derive(Debug, Error)]
pub enum MagicError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("provider HTTP error ({status}): {message}")]
    ProviderHttp { status: u16, message: String },

    #[error("network/transport error: {0}")]
    Transport(String),

    #[error("invalid provider response: {0}")]
    InvalidResponse(String),

    #[error("magic run cancelled")]
    Cancelled,

    #[error("tool execution failed: {0}")]
    ToolFailed(String),

    #[error("notes store error: {0}")]
    Notes(#[from] mcp_server::NotesError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}
