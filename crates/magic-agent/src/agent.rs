//! Draft-isolated Magic Agent execution supporting both DeepSeek V4.1 / OpenAI-compatible
//! multi-turn multimodal editing (`MagicMode::AiAgent`) and offline deterministic rough cuts
//! (`MagicMode::FastBeatCut`).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use mcp_server::{
    MediaNotesStore, SharedProjectHost, ToolContent, ToolResult, execute_tool,
    tool_definitions_openai,
};
use media_engine::DecodeBackend;
use project_model::Project;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::warn;

use crate::MagicError;
use crate::client::{ChatMessage, ContentPart, OpenAiCompatClient};
use crate::config::{MagicConfig, ToolImageMode};
use crate::mentions::{MagicPointers, build_editor_system_prompt, build_user_brief};

const MAGIC_DRAFT_TOKEN: &str = "magic-draft";

/// Execution mode for the Magic drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MagicMode {
    /// Multi-turn DeepSeek V4.1 / OpenAI-compatible multimodal tool-calling agent.
    #[default]
    AiAgent,
    /// Pure-Rust offline deterministic quality/beat-synced rough cut (`auto_edit`).
    FastBeatCut,
}

/// Live progress events emitted during [`run_magic_on_draft`].
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum MagicProgressEvent {
    Status(String),
    ToolCall { step: usize, name: String },
    Finished(MagicOutcome),
    Failed(String),
}

/// Final outcome returned by [`run_magic_on_draft`].
///
/// The caller commits `updated_project` (when `Some`) into `ProjectHistory` as **1 atomic Undo step**.
#[derive(Debug, Clone, PartialEq)]
pub struct MagicOutcome {
    pub updated_project: Option<Project>,
    pub summary: String,
    pub tool_calls_used: usize,
    pub changed: bool,
    pub mode: MagicMode,
}

fn open_notes_store(notes_db_path: Option<&Path>) -> Result<MediaNotesStore, MagicError> {
    match notes_db_path {
        Some(path) => Ok(MediaNotesStore::open(path)?),
        None => match MediaNotesStore::open_default() {
            Ok(store) => Ok(store),
            Err(err) => {
                warn!(
                    error = %err,
                    "failed to open default media notes database; falling back to in-memory store"
                );
                Ok(MediaNotesStore::open_in_memory()?)
            }
        },
    }
}

/// Runs Magic AI or Fast Beat Cut on an isolated cloned draft of `project`, NEVER mutating
/// the caller's `project`.
///
/// Returns [`MagicOutcome`] containing `updated_project: Some(final_project)` when the draft
/// changed, allowing the UI (`app-egui`) to commit the entire run as **1 atomic Undo step**.
#[allow(clippy::too_many_arguments)]
pub fn run_magic_on_draft(
    project: &Project,
    pointers: &MagicPointers,
    request: &str,
    mode: MagicMode,
    config: &MagicConfig,
    notes_db_path: Option<&Path>,
    cache_dir: Option<&Path>,
    backend: DecodeBackend,
    lang_is_zh: bool,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(MagicProgressEvent),
) -> Result<MagicOutcome, MagicError> {
    let result = match mode {
        MagicMode::FastBeatCut => run_fast_beat_cut(
            project,
            pointers,
            request,
            notes_db_path,
            cache_dir,
            backend,
            lang_is_zh,
            cancel,
            &mut on_progress,
        ),
        MagicMode::AiAgent => run_ai_agent(
            project,
            pointers,
            request,
            config,
            notes_db_path,
            cache_dir,
            backend,
            lang_is_zh,
            cancel,
            &mut on_progress,
        ),
    };

    match result {
        Ok(outcome) => {
            on_progress(MagicProgressEvent::Finished(outcome.clone()));
            Ok(outcome)
        }
        Err(err) => {
            on_progress(MagicProgressEvent::Failed(err.to_string()));
            Err(err)
        }
    }
}

fn build_isolated_host(
    project: &Project,
    pointers: &MagicPointers,
    notes_db_path: Option<&Path>,
    cache_dir: Option<&Path>,
    backend: DecodeBackend,
) -> Result<(SharedProjectHost, String), MagicError> {
    let notes = open_notes_store(notes_db_path)?;
    let host = SharedProjectHost::new(project.clone(), notes);
    host.set_playhead_us(pointers.playhead_us);
    host.set_decode_backend(backend);
    host.set_cache_dir(cache_dir.map(Path::to_path_buf));
    let draft_token = host.begin_draft(Some(MAGIC_DRAFT_TOKEN.to_string()));
    Ok((host, draft_token))
}

#[allow(clippy::too_many_arguments)]
fn run_fast_beat_cut(
    project: &Project,
    pointers: &MagicPointers,
    request: &str,
    notes_db_path: Option<&Path>,
    cache_dir: Option<&Path>,
    backend: DecodeBackend,
    lang_is_zh: bool,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(MagicProgressEvent),
) -> Result<MagicOutcome, MagicError> {
    if cancel.load(Ordering::Acquire) {
        return Err(MagicError::Cancelled);
    }

    // Phase 6: 50ms zero-token LocalBrain fast path for atomic editing intents.
    if !request.trim().is_empty() {
        let mut draft = project.clone();
        let brain_ctx = auto_planner::LocalBrainContext {
            playhead_us: pointers.playhead_us,
            selected_clips: pointers.selected_clips.clone(),
        };
        if let Some(res) = auto_planner::execute_local_brain(&mut draft, request, &brain_ctx)
            && res.changed
        {
            on_progress(MagicProgressEvent::ToolCall {
                step: 1,
                name: "local_brain".to_string(),
            });
            return Ok(MagicOutcome {
                updated_project: Some(draft),
                summary: if lang_is_zh {
                    res.summary_zh
                } else {
                    res.summary_en
                },
                tool_calls_used: 1,
                changed: true,
                mode: MagicMode::FastBeatCut,
            });
        }
    }

    let (host, draft_token) =
        build_isolated_host(project, pointers, notes_db_path, cache_dir, backend)?;

    on_progress(MagicProgressEvent::Status(if lang_is_zh {
        "正在离线分析素材画质与音乐节拍并生成粗剪...".to_string()
    } else {
        "Analyzing footage quality and music beats offline...".to_string()
    }));

    if cancel.load(Ordering::Acquire) {
        return Err(MagicError::Cancelled);
    }

    on_progress(MagicProgressEvent::ToolCall {
        step: 1,
        name: "auto_edit".to_string(),
    });

    if cancel.load(Ordering::Acquire) {
        return Err(MagicError::Cancelled);
    }

    let args = json!({ "request": request });
    let tool_res = execute_tool(&host, Some(&draft_token), "auto_edit", &args);

    if cancel.load(Ordering::Acquire) {
        return Err(MagicError::Cancelled);
    }

    let result_text = extract_plain_text(&tool_res);
    if tool_res.is_error {
        return Err(MagicError::ToolFailed(result_text));
    }

    let final_proj = (*host
        .draft_project_snapshot(&draft_token)
        .ok_or_else(|| MagicError::ToolFailed("draft session missing".to_string()))?)
    .clone();
    let changed = final_proj != *project;
    let summary = format_fast_beat_cut_summary(&result_text, lang_is_zh);

    Ok(MagicOutcome {
        updated_project: changed.then_some(final_proj),
        summary,
        tool_calls_used: 1,
        changed,
        mode: MagicMode::FastBeatCut,
    })
}

fn format_fast_beat_cut_summary(raw_json: &str, lang_is_zh: bool) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(raw_json) {
        let shots = val.get("shot_count").and_then(Value::as_u64).unwrap_or(0);
        let dur = val
            .get("timeline_duration_s")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let bpm = val.get("bpm").and_then(Value::as_f64);
        let look = val
            .get("look_applied")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());

        if lang_is_zh {
            let mut parts = vec![format!("已离线生成 {shots} 个镜头、总长 {dur:.1} 秒的粗剪")];
            if let Some(b) = bpm {
                parts.push(format!("踩点 {b:.0} BPM"));
            }
            if let Some(l) = look {
                parts.push(format!("胶片风格 {l}"));
            }
            return format!("{}。", parts.join("，"));
        } else {
            let mut parts = vec![format!(
                "Built an offline rough cut with {shots} shots ({dur:.1}s)"
            )];
            if let Some(b) = bpm {
                parts.push(format!("synced to {b:.0} BPM"));
            }
            if let Some(l) = look {
                parts.push(format!("graded with {l}"));
            }
            return format!("{}.", parts.join(", "));
        }
    }

    if lang_is_zh {
        "已完成快速离线踩点粗剪。".to_string()
    } else {
        "Finished fast offline beat-synced rough cut.".to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn run_ai_agent(
    project: &Project,
    pointers: &MagicPointers,
    request: &str,
    config: &MagicConfig,
    notes_db_path: Option<&Path>,
    cache_dir: Option<&Path>,
    backend: DecodeBackend,
    lang_is_zh: bool,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(MagicProgressEvent),
) -> Result<MagicOutcome, MagicError> {
    if cancel.load(Ordering::Acquire) {
        return Err(MagicError::Cancelled);
    }

    let client = OpenAiCompatClient::new(config)?;
    let (host, draft_token) =
        build_isolated_host(project, pointers, notes_db_path, cache_dir, backend)?;

    let include_vision = config.tool_image_mode.supports_vision();
    let tools = tool_definitions_openai(include_vision);
    let system_prompt = build_editor_system_prompt(lang_is_zh, include_vision);
    let user_brief = build_user_brief(request, project, pointers);

    let mut messages = vec![
        ChatMessage::system(system_prompt),
        ChatMessage::user_text(user_brief),
    ];

    let max_turns = config.effective_max_turns();
    let mut tool_calls_used = 0usize;
    let mut final_summary = String::new();
    let mut completed_naturally = false;

    for turn in 0..max_turns {
        if cancel.load(Ordering::Acquire) {
            return Err(MagicError::Cancelled);
        }

        on_progress(MagicProgressEvent::Status(if lang_is_zh {
            format!("AI 剪辑师思考中（第 {} 轮）...", turn + 1)
        } else {
            format!("AI editor thinking (turn {})...", turn + 1)
        }));

        if cancel.load(Ordering::Acquire) {
            return Err(MagicError::Cancelled);
        }

        let response = client.chat_completion(&messages, &tools)?;

        if cancel.load(Ordering::Acquire) {
            return Err(MagicError::Cancelled);
        }

        // Preserve reasoning_content verbatim on assistant turns for DeepSeek V4.1 / R1 models.
        messages.push(ChatMessage::assistant(
            response.content.clone(),
            response.tool_calls.clone(),
            response.reasoning_content.clone(),
        ));

        if response.tool_calls.is_empty() {
            final_summary = response.content.trim().to_string();
            completed_naturally = true;
            break;
        }

        let mut follow_up_images: Vec<(String, String, String)> = Vec::new();

        for call in &response.tool_calls {
            if cancel.load(Ordering::Acquire) {
                return Err(MagicError::Cancelled);
            }

            tool_calls_used += 1;
            on_progress(MagicProgressEvent::ToolCall {
                step: tool_calls_used,
                name: call.name.clone(),
            });

            if cancel.load(Ordering::Acquire) {
                return Err(MagicError::Cancelled);
            }

            let parsed_args = parse_tool_arguments(&call.arguments_json);
            let tool_res = match parsed_args {
                Ok(_)
                    if matches!(
                        call.name.as_str(),
                        "publish_video" | "save_project" | "download_media"
                    ) =>
                {
                    ToolResult::error(format!(
                        "tool '{}' is blocked for the Magic agent; publishing, saving, and downloads require an explicit user action",
                        call.name
                    ))
                }
                Ok(args_val) => execute_tool(&host, Some(&draft_token), &call.name, &args_val),
                Err(err_msg) => ToolResult::error(err_msg),
            };

            if cancel.load(Ordering::Acquire) {
                return Err(MagicError::Cancelled);
            }

            let tool_msg = build_tool_response_message(
                &call.id,
                &call.name,
                &tool_res,
                config.tool_image_mode,
                &mut follow_up_images,
            );
            messages.push(tool_msg);
        }

        if config.tool_image_mode == ToolImageMode::FollowUpUserMessage
            && !follow_up_images.is_empty()
        {
            let mut parts = Vec::with_capacity(follow_up_images.len() + 1);
            let names: Vec<&str> = follow_up_images
                .iter()
                .map(|(tool_name, _, _)| tool_name.as_str())
                .collect();
            parts.push(ContentPart::text(format!(
                "Attached visual inspection image(s) returned by {}.",
                names.join(", ")
            )));
            for (_, mime_type, base64) in follow_up_images {
                parts.push(ContentPart::image_data_uri(&mime_type, &base64));
            }
            messages.push(ChatMessage::user_parts(parts));
        }
    }

    if cancel.load(Ordering::Acquire) {
        return Err(MagicError::Cancelled);
    }

    let final_proj = (*host
        .draft_project_snapshot(&draft_token)
        .ok_or_else(|| MagicError::ToolFailed("draft session missing".to_string()))?)
    .clone();
    let changed = final_proj != *project;

    if final_summary.is_empty() {
        final_summary = if !completed_naturally {
            if lang_is_zh {
                format!("已达到最大轮次上限（{max_turns} 轮），已保留当前草稿结果。")
            } else {
                format!("Reached max turn limit ({max_turns}); kept the current draft edits.")
            }
        } else if changed {
            if lang_is_zh {
                "已完成时间线剪辑。".to_string()
            } else {
                "Finished editing the timeline.".to_string()
            }
        } else if lang_is_zh {
            "未对时间线做出更改。".to_string()
        } else {
            "No changes were made to the timeline.".to_string()
        };
    }

    Ok(MagicOutcome {
        updated_project: changed.then_some(final_proj),
        summary: final_summary,
        tool_calls_used,
        changed,
        mode: MagicMode::AiAgent,
    })
}

fn parse_tool_arguments(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str::<Value>(trimmed)
        .map_err(|e| format!("invalid JSON arguments for tool call: {e}"))
}

fn extract_plain_text(result: &ToolResult) -> String {
    let mut texts = Vec::new();
    for item in &result.content {
        if let ToolContent::Text(t) = item {
            texts.push(t.as_str());
        }
    }
    texts.join("\n")
}

fn build_tool_response_message(
    tool_call_id: &str,
    tool_name: &str,
    result: &ToolResult,
    image_mode: ToolImageMode,
    follow_up_images: &mut Vec<(String, String, String)>,
) -> ChatMessage {
    let mut text_chunks: Vec<String> = Vec::new();
    let mut images: Vec<(String, String)> = Vec::new();

    for item in &result.content {
        match item {
            ToolContent::Text(t) => text_chunks.push(t.clone()),
            ToolContent::Image { base64, mime_type } => {
                images.push((mime_type.clone(), base64.clone()));
            }
        }
    }

    let mut base_text = text_chunks.join("\n");
    if result.is_error && !base_text.starts_with("Error:") {
        base_text = format!("Error: {base_text}");
    }

    match image_mode {
        ToolImageMode::FollowUpUserMessage => {
            if !images.is_empty() {
                if !base_text.is_empty() {
                    base_text.push('\n');
                }
                base_text.push_str(
                    "[Image(s) attached in the immediately following user message.]",
                );
                for (mime_type, base64) in images {
                    follow_up_images.push((tool_name.to_string(), mime_type, base64));
                }
            }
            ChatMessage::tool_text(tool_call_id, tool_name, base_text)
        }
        ToolImageMode::InlineToolContent => {
            if images.is_empty() {
                ChatMessage::tool_text(tool_call_id, tool_name, base_text)
            } else {
                let mut parts = Vec::with_capacity(images.len() + 1);
                if !base_text.is_empty() {
                    parts.push(ContentPart::text(base_text));
                }
                for (mime_type, base64) in images {
                    parts.push(ContentPart::image_data_uri(&mime_type, &base64));
                }
                ChatMessage::tool_parts(tool_call_id, tool_name, parts)
            }
        }
        ToolImageMode::TextOnly => {
            if !images.is_empty() {
                if !base_text.is_empty() {
                    base_text.push('\n');
                }
                base_text.push_str(
                    "[Image omitted because TextOnly mode is enabled. Rely on metadata, analyze_media, and saved notes.]",
                );
            }
            ChatMessage::tool_text(tool_call_id, tool_name, base_text)
        }
    }
}
