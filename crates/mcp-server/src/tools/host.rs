#[allow(unused_imports)]
use super::*;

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


pub(super) fn snapshot_active(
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

pub(super) fn mutate_active<R, F>(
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
