//! Persistent configuration and provider presets for Magic AI and the local MCP server.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::MagicError;

/// Default maximum agentic tool-calling turns per Magic run.
pub const DEFAULT_MAX_TURNS: usize = 16;
/// Minimum allowed `max_turns`.
pub const MIN_MAX_TURNS: usize = 1;
/// Maximum allowed `max_turns`.
pub const MAX_MAX_TURNS: usize = 32;
/// Default per-request HTTP timeout in seconds.
pub const DEFAULT_TIMEOUT_SECS: u64 = 90;
/// Default localhost MCP server port.
pub const DEFAULT_MCP_PORT: u16 = 17865;

/// Built-in OpenAI-compatible AI provider presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPreset {
    #[default]
    DeepSeekV41,
    OpenAI,
    QwenVl,
    GeminiOpenAi,
    Ollama,
    Custom,
}

impl ProviderPreset {
    pub const ALL: [ProviderPreset; 6] = [
        ProviderPreset::DeepSeekV41,
        ProviderPreset::OpenAI,
        ProviderPreset::QwenVl,
        ProviderPreset::GeminiOpenAi,
        ProviderPreset::Ollama,
        ProviderPreset::Custom,
    ];

    /// Default OpenAI-compatible API base URL for this preset.
    pub const fn default_base_url(self) -> &'static str {
        match self {
            ProviderPreset::DeepSeekV41 => "https://api.deepseek.com/v1",
            ProviderPreset::OpenAI => "https://api.openai.com/v1",
            ProviderPreset::QwenVl => "https://dashscope.aliyuncs.com/compatible-mode/v1",
            ProviderPreset::GeminiOpenAi => {
                "https://generativelanguage.googleapis.com/v1beta/openai"
            }
            ProviderPreset::Ollama => "http://127.0.0.1:11434/v1",
            ProviderPreset::Custom => "",
        }
    }

    /// Default model identifier for this preset.
    pub const fn default_model(self) -> &'static str {
        match self {
            ProviderPreset::DeepSeekV41 => "deepseek-flash",
            ProviderPreset::OpenAI => "gpt-4o",
            ProviderPreset::QwenVl => "qwen-vl-max",
            ProviderPreset::GeminiOpenAi => "gemini-2.5-flash",
            ProviderPreset::Ollama => "llama3.2-vision",
            ProviderPreset::Custom => "",
        }
    }

    /// Human-readable display name.
    pub const fn display_name(self) -> &'static str {
        match self {
            ProviderPreset::DeepSeekV41 => "DeepSeek V4.1",
            ProviderPreset::OpenAI => "OpenAI",
            ProviderPreset::QwenVl => "Qwen-VL (DashScope)",
            ProviderPreset::GeminiOpenAi => "Gemini (OpenAI Compat)",
            ProviderPreset::Ollama => "Ollama (Local)",
            ProviderPreset::Custom => "Custom OpenAI-Compatible",
        }
    }

    /// Whether this preset normally requires a non-empty API key.
    pub const fn requires_api_key(self) -> bool {
        !matches!(self, ProviderPreset::Ollama)
    }

    /// Environment variable name(s) allowed as API key fallback strictly for this preset.
    pub const fn env_api_key_vars(self) -> &'static [&'static str] {
        match self {
            ProviderPreset::DeepSeekV41 => &["DEEPSEEK_API_KEY"],
            ProviderPreset::OpenAI => &["OPENAI_API_KEY"],
            ProviderPreset::QwenVl => &["DASHSCOPE_API_KEY"],
            ProviderPreset::GeminiOpenAi => &["GEMINI_API_KEY"],
            ProviderPreset::Ollama | ProviderPreset::Custom => &[],
        }
    }
}

/// Strategy for delivering visual tool results (`look_at_media`, `get_frame`) to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolImageMode {
    /// Universal mode: text summary in `role: "tool"`, followed by a synthetic `role: "user"`
    /// message containing `image_url` data URI(s). Works across DeepSeek V4.1 / OpenAI / Qwen /
    /// Gemini / Ollama.
    #[default]
    FollowUpUserMessage,
    /// Embeds `image_url` parts directly inside the `role: "tool"` content array.
    InlineToolContent,
    /// Text-only graceful degradation: disables vision tools and strips image bytes cleanly.
    TextOnly,
}

impl ToolImageMode {
    pub const ALL: [ToolImageMode; 3] = [
        ToolImageMode::FollowUpUserMessage,
        ToolImageMode::InlineToolContent,
        ToolImageMode::TextOnly,
    ];

    /// Whether multimodal image inspection is enabled in this mode.
    pub const fn supports_vision(self) -> bool {
        !matches!(self, ToolImageMode::TextOnly)
    }
}

/// Persisted user configuration for Magic AI & local MCP Server.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MagicConfig {
    #[serde(default)]
    pub preset: ProviderPreset,
    #[serde(default = "default_base_url")]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub tool_image_mode: ToolImageMode,
    #[serde(default = "default_max_turns")]
    pub max_turns: usize,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub mcp_enabled: bool,
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
}

impl fmt::Debug for MagicConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key_display = if self.api_key.trim().is_empty() {
            "<empty>"
        } else {
            "<redacted>"
        };
        f.debug_struct("MagicConfig")
            .field("preset", &self.preset)
            .field("base_url", &self.base_url)
            .field("api_key", &key_display)
            .field("model", &self.model)
            .field("tool_image_mode", &self.tool_image_mode)
            .field("max_turns", &self.max_turns)
            .field("timeout_secs", &self.timeout_secs)
            .field("mcp_enabled", &self.mcp_enabled)
            .field("mcp_port", &self.mcp_port)
            .finish()
    }
}

impl Default for MagicConfig {
    fn default() -> Self {
        let preset = ProviderPreset::DeepSeekV41;
        Self {
            preset,
            base_url: preset.default_base_url().to_string(),
            api_key: String::new(),
            model: preset.default_model().to_string(),
            tool_image_mode: ToolImageMode::FollowUpUserMessage,
            max_turns: DEFAULT_MAX_TURNS,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            mcp_enabled: false,
            mcp_port: DEFAULT_MCP_PORT,
        }
    }
}

impl MagicConfig {
    /// Switches to `preset` and updates `base_url` / `model` for built-in presets.
    pub fn apply_preset(&mut self, preset: ProviderPreset) {
        self.preset = preset;
        if preset != ProviderPreset::Custom {
            self.base_url = preset.default_base_url().to_string();
            self.model = preset.default_model().to_string();
        }
    }

    /// Returns `max_turns` clamped to `1..=32`.
    pub fn effective_max_turns(&self) -> usize {
        self.max_turns.clamp(MIN_MAX_TURNS, MAX_MAX_TURNS)
    }

    /// Returns `timeout_secs` clamped to a sensible `[5, 600]` second range.
    pub fn effective_timeout_secs(&self) -> u64 {
        self.timeout_secs.clamp(5, 600)
    }

    /// Returns `base_url` trimmed of surrounding whitespace and trailing slashes.
    pub fn normalized_base_url(&self) -> String {
        self.base_url.trim().trim_end_matches('/').to_string()
    }

    /// Sanitizes loaded/edited numeric bounds in place.
    pub fn normalize(&mut self) {
        self.max_turns = self.effective_max_turns();
        self.timeout_secs = self.effective_timeout_secs();
        self.base_url = self.normalized_base_url();
        self.model = self.model.trim().to_string();
    }
}

fn default_base_url() -> String {
    ProviderPreset::DeepSeekV41.default_base_url().to_string()
}

fn default_model() -> String {
    ProviderPreset::DeepSeekV41.default_model().to_string()
}

fn default_max_turns() -> usize {
    DEFAULT_MAX_TURNS
}

fn default_timeout_secs() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

/// Returns the default OS config file path (`CollieCut/config.json`).
pub fn default_config_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join("Library/Application Support/CollieCut/config.json");
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(app_data) = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()))
        {
            return PathBuf::from(app_data).join("CollieCut").join("config.json");
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("CollieCut/config.json");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join(".config/CollieCut/config.json");
        }
    }

    std::env::temp_dir().join("CollieCut/config.json")
}

/// Loads [`MagicConfig`] from `path` (or [`default_config_path`]), falling back to [`MagicConfig::default`]
/// and the preset-specific environment variable when `api_key` is empty.
pub fn load_config(path: Option<&Path>) -> MagicConfig {
    let target = path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);

    let mut cfg = match fs::read_to_string(&target) {
        Ok(text) => serde_json::from_str::<MagicConfig>(&text).unwrap_or_default(),
        Err(_) => MagicConfig::default(),
    };

    cfg.normalize();

    if cfg.api_key.trim().is_empty() {
        for var in cfg.preset.env_api_key_vars() {
            if let Ok(val) = std::env::var(var)
                && !val.trim().is_empty()
            {
                cfg.api_key = val.trim().to_string();
                break;
            }
        }
    }

    cfg
}

/// Atomically persists [`MagicConfig`] to `path` (or [`default_config_path`]) via a sibling temp file,
/// setting `0o600` permissions on Unix because the file may contain an API key.
pub fn save_config(config: &MagicConfig, path: Option<&Path>) -> Result<(), MagicError> {
    let target = path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);

    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut to_write = config.clone();
    to_write.normalize();
    let payload = serde_json::to_string_pretty(&to_write)?;

    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.json");
    let tmp_path = target.with_file_name(format!(
        ".{file_name}.tmp.{}.{seq}",
        std::process::id()
    ));

    let write_res = (|| -> Result<(), MagicError> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(payload.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);

        fs::rename(&tmp_path, &target)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }

    write_res
}
