//! OpenAI-compatible & DeepSeek V4.1 multimodal Chat Completions HTTP client (`ureq`)
//! with verbatim `reasoning_content` preservation and live provider contract probing.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::MagicError;
use crate::config::{MagicConfig, ToolImageMode};

/// Minimal valid 1x1 baseline JPEG encoded as base64 for lightweight vision contract probing.
const PROBE_1X1_JPEG_BASE64: &str = "\
/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/\
2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/\
wAARCAABAAEDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAn/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/\
8QAFQEBAQAAAAAAAAAAAAAAAAAAAAb/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oADAMBAAIRAxEAPwCdAB//2Q==";

/// A single multimodal content part inside a Chat Completions message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentPart {
    Text { text: String },
    ImageUrl { url: String },
}

impl ContentPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn image_data_uri(mime_type: &str, base64: &str) -> Self {
        Self::ImageUrl {
            url: format!("data:{mime_type};base64,{base64}"),
        }
    }

    pub fn to_openai_json(&self) -> Value {
        match self {
            ContentPart::Text { text } => json!({
                "type": "text",
                "text": text,
            }),
            ContentPart::ImageUrl { url } => json!({
                "type": "image_url",
                "image_url": { "url": url },
            }),
        }
    }
}

/// Message content payload: either plain text string or a multimodal parts array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

impl MessageContent {
    pub fn to_openai_json(&self) -> Value {
        match self {
            MessageContent::Text(s) => Value::String(s.clone()),
            MessageContent::Parts(parts) => {
                Value::Array(parts.iter().map(ContentPart::to_openai_json).collect())
            }
        }
    }
}

/// A function tool call requested by the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments_json: String,
}

/// OpenAI / DeepSeek V4.1 Chat Completions message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: Option<MessageContent>,
    pub tool_calls: Vec<ToolCallRequest>,
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
    /// Preserved verbatim on assistant turns for DeepSeek V4.1 / R1 multi-turn tool calling.
    pub reasoning_content: Option<String>,
}

impl ChatMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: Some(MessageContent::Text(text.into())),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            reasoning_content: None,
        }
    }

    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(MessageContent::Text(text.into())),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            reasoning_content: None,
        }
    }

    pub fn user_parts(parts: Vec<ContentPart>) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(MessageContent::Parts(parts)),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            reasoning_content: None,
        }
    }

    pub fn assistant(
        content: impl Into<String>,
        tool_calls: Vec<ToolCallRequest>,
        reasoning_content: Option<String>,
    ) -> Self {
        Self {
            role: "assistant".to_string(),
            content: Some(MessageContent::Text(content.into())),
            tool_calls,
            tool_call_id: None,
            name: None,
            reasoning_content,
        }
    }

    pub fn tool_text(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(MessageContent::Text(content.into())),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
            reasoning_content: None,
        }
    }

    pub fn tool_parts(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        parts: Vec<ContentPart>,
    ) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(MessageContent::Parts(parts)),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
            reasoning_content: None,
        }
    }

    /// Serializes this message to OpenAI / DeepSeek Chat Completions JSON, preserving
    /// `reasoning_content` verbatim whenever present.
    pub fn to_openai_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("role".to_string(), Value::String(self.role.clone()));

        match &self.content {
            Some(c) => {
                obj.insert("content".to_string(), c.to_openai_json());
            }
            None => {
                obj.insert("content".to_string(), Value::String(String::new()));
            }
        }

        if self.role == "assistant"
            && let Some(ref rc) = self.reasoning_content
        {
            obj.insert("reasoning_content".to_string(), Value::String(rc.clone()));
        }

        if !self.tool_calls.is_empty() {
            let calls: Vec<Value> = self
                .tool_calls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {
                            "name": c.name,
                            "arguments": c.arguments_json,
                        }
                    })
                })
                .collect();
            obj.insert("tool_calls".to_string(), Value::Array(calls));
        }

        if let Some(ref id) = self.tool_call_id {
            obj.insert("tool_call_id".to_string(), Value::String(id.clone()));
        }

        if let Some(ref name) = self.name {
            obj.insert("name".to_string(), Value::String(name.clone()));
        }

        Value::Object(obj)
    }
}

/// Parsed single-turn response from `/chat/completions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTurnResponse {
    pub content: String,
    pub reasoning_content: Option<String>,
    pub tool_calls: Vec<ToolCallRequest>,
    pub finish_reason: Option<String>,
    pub model: Option<String>,
}

/// Blocking OpenAI-compatible HTTP client backed by `ureq`.
#[derive(Clone)]
pub struct OpenAiCompatClient {
    base_url: String,
    api_key: String,
    model: String,
    timeout: Duration,
    agent: ureq::Agent,
}

impl fmt::Debug for OpenAiCompatClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key_display = if self.api_key.trim().is_empty() {
            "<empty>"
        } else {
            "<redacted>"
        };
        f.debug_struct("OpenAiCompatClient")
            .field("base_url", &self.base_url)
            .field("api_key", &key_display)
            .field("model", &self.model)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl OpenAiCompatClient {
    /// Builds a client from [`MagicConfig`], validating required endpoint fields.
    pub fn new(config: &MagicConfig) -> Result<Self, MagicError> {
        let base_url = config.normalized_base_url();
        if base_url.is_empty() {
            return Err(MagicError::InvalidConfig(
                "base_url cannot be empty".to_string(),
            ));
        }
        let model = config.model.trim().to_string();
        if model.is_empty() {
            return Err(MagicError::InvalidConfig(
                "model cannot be empty".to_string(),
            ));
        }
        let api_key = config.api_key.trim().to_string();
        if config.preset.requires_api_key() && api_key.is_empty() {
            return Err(MagicError::InvalidConfig(format!(
                "API key is required for {}",
                config.preset.display_name()
            )));
        }

        let timeout = Duration::from_secs(config.effective_timeout_secs());
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();

        Ok(Self {
            base_url,
            api_key,
            model,
            timeout,
            agent,
        })
    }

    /// Sends a Chat Completions request with optional OpenAI tool definitions.
    pub fn chat_completion(
        &self,
        messages: &[ChatMessage],
        tools: &[Value],
    ) -> Result<ChatTurnResponse, MagicError> {
        self.chat_completion_with_options(messages, tools, None)
    }

    /// Sends a Chat Completions request with an optional `max_tokens` cap (used by probing).
    pub fn chat_completion_with_options(
        &self,
        messages: &[ChatMessage],
        tools: &[Value],
        max_tokens: Option<u32>,
    ) -> Result<ChatTurnResponse, MagicError> {
        let url = format!("{}/chat/completions", self.base_url);

        let mut payload = Map::new();
        payload.insert("model".to_string(), Value::String(self.model.clone()));
        payload.insert(
            "messages".to_string(),
            Value::Array(messages.iter().map(ChatMessage::to_openai_json).collect()),
        );
        if !tools.is_empty() {
            payload.insert("tools".to_string(), Value::Array(tools.to_vec()));
            payload.insert("tool_choice".to_string(), Value::String("auto".to_string()));
        }
        if let Some(limit) = max_tokens {
            payload.insert("max_tokens".to_string(), json!(limit));
        }

        let mut req = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json");
        if !self.api_key.is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", self.api_key));
        }

        let response = match req.send_json(Value::Object(payload)) {
            Ok(resp) => resp,
            Err(ureq::Error::Status(status, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                let message = extract_provider_error_message(&body, status);
                return Err(MagicError::ProviderHttp { status, message });
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(MagicError::Transport(err.to_string()));
            }
        };

        let raw_body = response
            .into_string()
            .map_err(|e| MagicError::Transport(e.to_string()))?;
        let parsed: Value = serde_json::from_str(&raw_body)
            .map_err(|e| MagicError::InvalidResponse(format!("non-JSON body: {e}")))?;

        parse_chat_completion_response(&parsed)
    }
}

fn extract_provider_error_message(body: &str, status: u16) -> String {
    if let Ok(json) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = json
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return msg.trim().to_string();
        }
        if let Some(msg) = json
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return msg.trim().to_string();
        }
        if let Some(msg) = json
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return msg.trim().to_string();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("HTTP {status}")
    } else {
        trimmed.chars().take(300).collect()
    }
}

fn parse_chat_completion_response(root: &Value) -> Result<ChatTurnResponse, MagicError> {
    let model = root.get("model").and_then(Value::as_str).map(str::to_string);
    let choice = root
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| MagicError::InvalidResponse("missing choices[0] in response".to_string()))?;

    let finish_reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = choice
        .get("message")
        .ok_or_else(|| MagicError::InvalidResponse("missing choices[0].message".to_string()))?;

    let content = match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            let mut joined = Vec::new();
            for p in parts {
                if let Some(t) = p.get("text").and_then(Value::as_str) {
                    joined.push(t);
                }
            }
            joined.join("\n")
        }
        _ => String::new(),
    };

    let reasoning_content = message
        .get("reasoning_content")
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut tool_calls = Vec::new();
    if let Some(arr) = message.get("tool_calls").and_then(Value::as_array) {
        for (idx, item) in arr.iter().enumerate() {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{idx}"));
            let func = item.get("function").ok_or_else(|| {
                MagicError::InvalidResponse("tool_call missing function object".to_string())
            })?;
            let name = func
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    MagicError::InvalidResponse("tool_call missing function.name".to_string())
                })?
                .to_string();
            let arguments_json = match func.get("arguments") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Null) | None => "{}".to_string(),
                Some(other) => other.to_string(),
            };
            tool_calls.push(ToolCallRequest {
                id,
                name,
                arguments_json,
            });
        }
    }

    Ok(ChatTurnResponse {
        content,
        reasoning_content,
        tool_calls,
        finish_reason,
        model,
    })
}

/// Result of [`probe_provider_contract`] verifying connectivity, tool calling, and vision support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub ok: bool,
    pub model_replied: String,
    pub supports_tools: bool,
    pub supports_vision: bool,
    pub suggested_image_mode: ToolImageMode,
    pub detail: String,
}

/// Sends a minimal low-token contract probe against the configured provider to test connectivity,
/// authentication, OpenAI tool-calling support, and (unless `TextOnly`) multimodal image input.
pub fn probe_provider_contract(config: &MagicConfig) -> Result<ProbeReport, MagicError> {
    let client = OpenAiCompatClient::new(config)?;

    let ping_tool = json!({
        "type": "function",
        "function": {
            "name": "ping_editor",
            "description": "Connectivity check tool; do not call unless asked.",
            "parameters": {
                "type": "object",
                "properties": {},
                "required": []
            }
        }
    });

    let step1_messages = vec![ChatMessage::user_text("Reply with OK.")];
    let step1 = client.chat_completion_with_options(&step1_messages, &[ping_tool], Some(16))?;
    let model_replied = step1
        .model
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| config.model.trim().to_string());

    if config.tool_image_mode == ToolImageMode::TextOnly {
        return Ok(ProbeReport {
            ok: true,
            model_replied,
            supports_tools: true,
            supports_vision: false,
            suggested_image_mode: ToolImageMode::TextOnly,
            detail: "Connected with tool calling enabled (TextOnly mode selected).".to_string(),
        });
    }

    let step2_messages = vec![ChatMessage::user_parts(vec![
        ContentPart::text("Reply with OK."),
        ContentPart::image_data_uri("image/jpeg", PROBE_1X1_JPEG_BASE64),
    ])];

    match client.chat_completion_with_options(&step2_messages, &[], Some(16)) {
        Ok(_) => Ok(ProbeReport {
            ok: true,
            model_replied,
            supports_tools: true,
            supports_vision: true,
            suggested_image_mode: config.tool_image_mode,
            detail: "Connected: tools and multimodal vision input both succeeded.".to_string(),
        }),
        Err(MagicError::ProviderHttp { status, message })
            if matches!(status, 400 | 404 | 415 | 422) =>
        {
            Ok(ProbeReport {
                ok: true,
                model_replied,
                supports_tools: true,
                supports_vision: false,
                suggested_image_mode: ToolImageMode::TextOnly,
                detail: format!(
                    "Connected with tools, but vision input was rejected (HTTP {status}: {message}). Switch to TextOnly mode."
                ),
            })
        }
        Err(err) => Err(err),
    }
}
