use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use magic_agent::{
    MagicConfig, MagicError, MagicMode, MagicPointers, MagicProgressEvent, Mention,
    ProviderPreset, ToolImageMode, build_editor_system_prompt, build_user_brief, load_config,
    parse_mentions, probe_provider_contract, run_magic_on_draft, save_config,
};
use mcp_server::MediaNotesStore;
use media_engine::DecodeBackend;
use project_model::time::{FrameRate, MICROS_PER_SEC};
use project_model::{
    AssetId, Clip, ClipKind, MarkerTint, MediaAsset, MediaKind, Project, ProjectHistory,
};
use serde_json::{Value, json};
use tiny_http::{Header, Response, Server};

fn temp_test_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "colliecut-magic-agent-test-{tag}-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_test_png(path: &Path, r: u8, g: u8, b: u8) {
    let mut img = image::RgbImage::new(64, 36);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let checker = if ((x / 8) + (y / 8)) % 2 == 0 { 25 } else { 0 };
        *px = image::Rgb([
            r.saturating_add(checker),
            g.saturating_add(checker),
            b.saturating_add(checker),
        ]);
    }
    img.save(path).expect("save test png");
}

fn make_image_asset(path: &Path, name: &str) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: path.to_string_lossy().to_string(),
        relative_path: None,
        name: name.to_string(),
        kind: MediaKind::Image,
        duration_us: 5 * MICROS_PER_SEC,
        width: 64,
        height: 36,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: false,
    }
}

struct MockServerHandle {
    base_url: String,
    server: Arc<Server>,
    stop: Arc<AtomicBool>,
    received_bodies: Arc<Mutex<Vec<Value>>>,
    received_auth: Arc<Mutex<Vec<Option<String>>>>,
    join: Option<thread::JoinHandle<()>>,
}

impl MockServerHandle {
    fn spawn<F>(expected_requests: usize, handler: F) -> Self
    where
        F: Fn(usize, &Value) -> (u16, Value) + Send + 'static,
    {
        let server = Arc::new(Server::http("127.0.0.1:0").expect("bind mock OpenAI server"));
        let port = server.server_addr().to_ip().expect("ip addr").port();
        let base_url = format!("http://127.0.0.1:{port}/v1");
        let stop = Arc::new(AtomicBool::new(false));
        let received_bodies = Arc::new(Mutex::new(Vec::new()));
        let received_auth = Arc::new(Mutex::new(Vec::new()));

        let server_clone = Arc::clone(&server);
        let stop_clone = Arc::clone(&stop);
        let bodies_clone = Arc::clone(&received_bodies);
        let auth_clone = Arc::clone(&received_auth);

        let join = thread::spawn(move || {
            for idx in 0..expected_requests {
                if stop_clone.load(Ordering::Acquire) {
                    break;
                }
                let mut req = match server_clone.recv_timeout(std::time::Duration::from_secs(5)) {
                    Ok(Some(r)) => r,
                    _ => break,
                };
                if stop_clone.load(Ordering::Acquire) {
                    break;
                }
                let auth = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .map(|h| h.value.as_str().to_string());
                auth_clone.lock().unwrap().push(auth);

                let mut body_str = String::new();
                req.as_reader().read_to_string(&mut body_str).unwrap();
                let body_json: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                bodies_clone.lock().unwrap().push(body_json.clone());

                let (status, resp_json) = handler(idx, &body_json);
                let header = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..])
                    .expect("header");
                let response = Response::from_string(resp_json.to_string())
                    .with_status_code(status)
                    .with_header(header);
                let _ = req.respond(response);
            }
        });

        Self {
            base_url,
            server,
            stop,
            received_bodies,
            received_auth,
            join: Some(join),
        }
    }

    fn finish(mut self) -> (Vec<Value>, Vec<Option<String>>) {
        self.stop.store(true, Ordering::Release);
        self.server.unblock();
        if let Some(j) = self.join.take() {
            j.join().expect("mock server thread");
        }
        let bodies = self.received_bodies.lock().unwrap().clone();
        let auths = self.received_auth.lock().unwrap().clone();
        (bodies, auths)
    }
}

impl Drop for MockServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.server.unblock();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[test]
fn config_defaults_presets_and_atomic_save_load() {
    let def = MagicConfig::default();
    assert_eq!(def.preset, ProviderPreset::DeepSeekV41);
    assert_eq!(def.base_url, "https://api.deepseek.com/v1");
    assert_eq!(def.model, "deepseek-flash");
    assert_eq!(def.tool_image_mode, ToolImageMode::FollowUpUserMessage);
    assert_eq!(def.max_turns, 16);
    assert_eq!(def.timeout_secs, 90);
    assert!(!def.mcp_enabled);
    assert_eq!(def.mcp_port, 17865);

    let mut cfg = def.clone();
    cfg.apply_preset(ProviderPreset::OpenAI);
    assert_eq!(cfg.base_url, "https://api.openai.com/v1");
    assert_eq!(cfg.model, "gpt-4o");

    cfg.apply_preset(ProviderPreset::QwenVl);
    assert_eq!(cfg.base_url, "https://dashscope.aliyuncs.com/compatible-mode/v1");
    assert_eq!(cfg.model, "qwen-vl-max");

    cfg.apply_preset(ProviderPreset::GeminiOpenAi);
    assert_eq!(
        cfg.base_url,
        "https://generativelanguage.googleapis.com/v1beta/openai"
    );
    assert_eq!(cfg.model, "gemini-2.5-flash");

    cfg.apply_preset(ProviderPreset::Ollama);
    assert_eq!(cfg.base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(cfg.model, "llama3.2-vision");

    let dir = temp_test_dir("config");
    let cfg_path = dir.join("nested").join("config.json");
    let to_save = MagicConfig {
        api_key: "sk-test-secret-123".to_string(),
        max_turns: 99, // should clamp to 32 on load/effective
        mcp_enabled: true,
        mcp_port: 18001,
        ..MagicConfig::default()
    };

    save_config(&to_save, Some(&cfg_path)).expect("save config");
    assert!(cfg_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&cfg_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "config file holding API key must be 0o600");
    }

    let loaded = load_config(Some(&cfg_path));
    assert_eq!(loaded.api_key, "sk-test-secret-123");
    assert_eq!(loaded.max_turns, 32);
    assert!(loaded.mcp_enabled);
    assert_eq!(loaded.mcp_port, 18001);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mention_and_time_parser_and_brief_builder() {
    let mut project = Project::new("Beach Trip");
    let beach = MediaAsset {
        id: AssetId::new(),
        path: "/tmp/beach_sunset.mp4".to_string(),
        relative_path: None,
        name: "beach_sunset.mp4".to_string(),
        kind: MediaKind::Video,
        duration_us: 10 * MICROS_PER_SEC,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    };
    let intro = MediaAsset {
        id: AssetId::new(),
        path: "/tmp/intro.mov".to_string(),
        relative_path: None,
        name: "intro.mov".to_string(),
        kind: MediaKind::Video,
        duration_us: 4 * MICROS_PER_SEC,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: false,
    };
    project.assets.push(beach.clone());
    project.assets.push(intro.clone());

    let v1 = project.video_tracks[0].id.clone();
    let clip = Clip::new(
        v1,
        ClipKind::Video,
        Some(beach.id.clone()),
        0,
        6 * MICROS_PER_SEC,
    );
    let clip_id = clip.id.clone();
    project.clips.push(clip);

    let marker_id = project.add_marker(3 * MICROS_PER_SEC, "Drop".to_string(), MarkerTint::Red);

    let req = "At @playhead cut @selected in @in-out using @beach_sunset and @clip:beach_sunset.mp4 at @marker:Drop (ignore me@example.com and @introduction), from 0:02 to 0:05";
    let mentions = parse_mentions(req, &project);
    assert!(mentions.contains(&Mention::Playhead));
    assert!(mentions.contains(&Mention::Selected));
    assert!(mentions.contains(&Mention::InOut));
    assert!(mentions.contains(&Mention::Media(beach.id.clone())));
    assert!(mentions.contains(&Mention::Clip(clip_id.clone())));
    assert!(mentions.contains(&Mention::Marker(marker_id.clone())));
    assert!(
        !mentions.contains(&Mention::Media(intro.id.clone())),
        "@introduction must not falsely match @intro"
    );

    // Chinese aliases work even without trailing space
    let zh_req = "在@播放头切开@选中片段，范围@入出点，加入@beach_sunset.mp4";
    let zh_mentions = parse_mentions(zh_req, &project);
    assert!(zh_mentions.contains(&Mention::Playhead));
    assert!(zh_mentions.contains(&Mention::Selected));
    assert!(zh_mentions.contains(&Mention::InOut));
    assert!(zh_mentions.contains(&Mention::Media(beach.id.clone())));

    let pointers = MagicPointers {
        playhead_us: 2 * MICROS_PER_SEC,
        selected_clips: vec![clip_id.clone()],
        in_out: Some((MICROS_PER_SEC, 5 * MICROS_PER_SEC)),
    };
    let brief = build_user_brief(req, &project, &pointers);
    assert!(brief.contains("2.00s"));
    assert!(brief.contains(clip_id.as_str()));
    assert!(brief.contains(beach.id.as_str()));
    assert!(brief.contains("Drop"));
    assert!(brief.contains("0:02"));

    let sys_vision_en = build_editor_system_prompt(false, true);
    assert!(sys_vision_en.contains("look_at_media"));
    assert!(sys_vision_en.contains("get_frame"));
    assert!(sys_vision_en.contains("note_media"));

    let sys_text_zh = build_editor_system_prompt(true, false);
    assert!(sys_text_zh.contains("analyze_media"));
    assert!(!sys_text_zh.contains("get_frame("));
    assert!(sys_text_zh.contains("纯文本") || sys_text_zh.contains("视觉"));
}

#[test]
fn multi_turn_deepseek_v41_loop_preserves_reasoning_followup_image_notes_and_draft_isolation() {
    let dir = temp_test_dir("deepseek_loop");
    let png_path = dir.join("sunset.png");
    write_test_png(&png_path, 220, 120, 40);
    let notes_db = dir.join("notes.sqlite");

    let mut project = Project::new("Vlog");
    let asset = make_image_asset(&png_path, "sunset.png");
    let asset_id = asset.id.clone();
    project.assets.push(asset);
    let original_snapshot = project.clone();

    let asset_id_for_mock = asset_id.as_str().to_string();
    let reasoning_turn_0 = "Step 1: inspect project & media library first.";
    let reasoning_turn_1 = "Step 2: look at sunset.png contact sheet to see colors.";
    let reasoning_turn_2 = "Step 3: save visual note and add a title on V2.";

    let server = MockServerHandle::spawn(4, move |turn, _body| match turn {
        0 => (
            200,
            json!({
                "id": "chatcmpl-0",
                "model": "deepseek-flash",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "reasoning_content": reasoning_turn_0,
                        "tool_calls": [
                            {
                                "id": "call_1",
                                "type": "function",
                                "function": { "name": "get_project", "arguments": "{}" }
                            },
                            {
                                "id": "call_2",
                                "type": "function",
                                "function": { "name": "list_media", "arguments": "{}" }
                            }
                        ]
                    }
                }]
            }),
        ),
        1 => (
            200,
            json!({
                "id": "chatcmpl-1",
                "model": "deepseek-flash",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "reasoning_content": reasoning_turn_1,
                        "tool_calls": [{
                            "id": "call_3",
                            "type": "function",
                            "function": {
                                "name": "look_at_media",
                                "arguments": json!({ "asset_id": asset_id_for_mock }).to_string()
                            }
                        }]
                    }
                }]
            }),
        ),
        2 => (
            200,
            json!({
                "id": "chatcmpl-2",
                "model": "deepseek-flash",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "reasoning_content": reasoning_turn_2,
                        "tool_calls": [
                            {
                                "id": "call_4",
                                "type": "function",
                                "function": {
                                    "name": "note_media",
                                    "arguments": json!({
                                        "asset_id": asset_id_for_mock,
                                        "notes": "Warm golden sunset checkerboard test frame."
                                    }).to_string()
                                }
                            },
                            {
                                "id": "call_5",
                                "type": "function",
                                "function": {
                                    "name": "add_title",
                                    "arguments": json!({
                                        "text": "Golden Sunset",
                                        "start": 0.0,
                                        "duration": 3.0,
                                        "track": "V2"
                                    }).to_string()
                                }
                            }
                        ]
                    }
                }]
            }),
        ),
        _ => (
            200,
            json!({
                "id": "chatcmpl-3",
                "model": "deepseek-flash",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": {
                        "role": "assistant",
                        "content": "Inspected sunset.png, saved a visual note, and added the Golden Sunset title.",
                        "reasoning_content": "Done."
                    }
                }]
            }),
        ),
    });

    let cfg = MagicConfig {
        base_url: server.base_url.clone(),
        api_key: "sk-deepseek-mock".to_string(),
        tool_image_mode: ToolImageMode::FollowUpUserMessage,
        ..MagicConfig::default()
    };

    let cancel = AtomicBool::new(false);
    let mut events = Vec::new();
    let outcome = run_magic_on_draft(
        &project,
        &MagicPointers::default(),
        "Inspect sunset.png and add a title",
        MagicMode::AiAgent,
        &cfg,
        Some(&notes_db),
        Some(&dir),
        DecodeBackend::Software,
        false,
        &cancel,
        |ev| events.push(ev),
    )
    .expect("magic agent run succeeds");

    let (bodies, auths) = server.finish();
    assert_eq!(bodies.len(), 4);
    assert_eq!(auths[0].as_deref(), Some("Bearer sk-deepseek-mock"));

    // Verify turn 2 request preserved reasoning_content from turn 1 verbatim!
    let turn1_msgs = bodies[1]["messages"].as_array().unwrap();
    let assistant_0 = turn1_msgs
        .iter()
        .find(|m| m["role"] == "assistant")
        .expect("assistant msg from turn 0");
    assert_eq!(
        assistant_0["reasoning_content"].as_str(),
        Some(reasoning_turn_0)
    );

    // Verify turn 3 request includes FollowUpUserMessage with data:image/jpeg;base64,...
    let turn2_msgs = bodies[2]["messages"].as_array().unwrap();
    let tool_msg_look = turn2_msgs
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == "call_3")
        .expect("tool msg for look_at_media");
    assert!(
        tool_msg_look["content"].is_string(),
        "FollowUpUserMessage keeps role:tool content as string"
    );
    let followup_user = turn2_msgs.last().expect("follow-up user message");
    assert_eq!(followup_user["role"], "user");
    let parts = followup_user["content"]
        .as_array()
        .expect("multipart user content");
    assert!(
        parts.iter().any(|p| p["type"] == "image_url"
            && p["image_url"]["url"]
                .as_str()
                .is_some_and(|u| u.starts_with("data:image/jpeg;base64,"))),
        "follow-up user message must contain base64 JPEG data URI"
    );

    // Verify Draft isolation & atomic 1-step Undo commit
    assert_eq!(project, original_snapshot, "input Project must never be mutated");
    assert!(outcome.changed);
    assert_eq!(outcome.tool_calls_used, 5);
    assert_eq!(outcome.mode, MagicMode::AiAgent);
    assert!(outcome.summary.contains("Golden Sunset"));

    let updated = outcome.updated_project.expect("updated project");
    assert_eq!(updated.clips.len(), 1);
    assert_eq!(updated.clips[0].kind, ClipKind::Text);
    assert_eq!(updated.clips[0].text.text, "Golden Sunset");

    let mut history = ProjectHistory::new(original_snapshot.clone());
    history.commit(updated, "Magic AI");
    assert_eq!(history.undo_len(), 1);
    history.undo();
    assert_eq!(**history.current(), original_snapshot);

    // Verify note_media persisted to SQLite FTS store
    let store = MediaNotesStore::open(&notes_db).expect("open notes db");
    let saved_note = store
        .get_note(&png_path.to_string_lossy())
        .expect("get note")
        .expect("note saved");
    assert!(saved_note.contains("Warm golden sunset"));

    // Verify progress events fired
    assert!(events
        .iter()
        .any(|e| matches!(e, MagicProgressEvent::ToolCall { name, .. } if name == "look_at_media")));
    assert!(events
        .iter()
        .any(|e| matches!(e, MagicProgressEvent::Finished(_))));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inline_tool_content_and_text_only_modes() {
    let dir = temp_test_dir("image_modes");
    let png_path = dir.join("clip.png");
    write_test_png(&png_path, 40, 180, 220);

    let mut project = Project::new("Modes");
    let asset = make_image_asset(&png_path, "clip.png");
    let asset_id = asset.id.clone();
    project.assets.push(asset);

    // 1. InlineToolContent
    let id_inline = asset_id.as_str().to_string();
    let inline_server = MockServerHandle::spawn(2, move |turn, _body| match turn {
        0 => (
            200,
            json!({
                "model": "gpt-4o",
                "choices": [{
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{
                            "id": "call_img",
                            "type": "function",
                            "function": {
                                "name": "look_at_media",
                                "arguments": json!({ "asset_id": id_inline }).to_string()
                            }
                        }]
                    }
                }]
            }),
        ),
        _ => (
            200,
            json!({
                "model": "gpt-4o",
                "choices": [{
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "Looked at clip.png inline." }
                }]
            }),
        ),
    });

    let mut cfg = MagicConfig {
        base_url: inline_server.base_url.clone(),
        api_key: "sk-inline".to_string(),
        tool_image_mode: ToolImageMode::InlineToolContent,
        ..MagicConfig::default()
    };

    let cancel = AtomicBool::new(false);
    let notes_db = dir.join("notes_inline.sqlite");
    run_magic_on_draft(
        &project,
        &MagicPointers::default(),
        "Check clip.png",
        MagicMode::AiAgent,
        &cfg,
        Some(&notes_db),
        Some(&dir),
        DecodeBackend::Software,
        false,
        &cancel,
        |_| {},
    )
    .expect("inline run succeeds");

    let (inline_bodies, _) = inline_server.finish();
    let msgs = inline_bodies[1]["messages"].as_array().unwrap();
    let last_msg = msgs.last().unwrap();
    assert_eq!(
        last_msg["role"], "tool",
        "InlineToolContent must NOT append a synthetic user message"
    );
    let tool_parts = last_msg["content"].as_array().expect("tool content array");
    assert!(tool_parts.iter().any(|p| p["type"] == "image_url"
        && p["image_url"]["url"]
            .as_str()
            .is_some_and(|u| u.starts_with("data:image/jpeg;base64,"))));

    // 2. TextOnly mode
    let id_text = asset_id.as_str().to_string();
    let text_server = MockServerHandle::spawn(2, move |turn, _body| match turn {
        0 => (
            200,
            json!({
                "model": "deepseek-chat",
                "choices": [{
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{
                            "id": "call_img_textonly",
                            "type": "function",
                            "function": {
                                "name": "look_at_media",
                                "arguments": json!({ "asset_id": id_text }).to_string()
                            }
                        }]
                    }
                }]
            }),
        ),
        _ => (
            200,
            json!({
                "model": "deepseek-chat",
                "choices": [{
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "Done without images." }
                }]
            }),
        ),
    });

    cfg.base_url = text_server.base_url.clone();
    cfg.tool_image_mode = ToolImageMode::TextOnly;
    let notes_db2 = dir.join("notes_text.sqlite");
    run_magic_on_draft(
        &project,
        &MagicPointers::default(),
        "Check clip.png",
        MagicMode::AiAgent,
        &cfg,
        Some(&notes_db2),
        Some(&dir),
        DecodeBackend::Software,
        false,
        &cancel,
        |_| {},
    )
    .expect("text-only run succeeds");

    let (text_bodies, _) = text_server.finish();
    // Vision tools omitted from OpenAI tools schema in TextOnly mode
    let sent_tools = text_bodies[0]["tools"].as_array().unwrap();
    assert!(!sent_tools
        .iter()
        .any(|t| matches!(t["function"]["name"].as_str(), Some("look_at_media" | "get_frame"))));

    // Even if model calls look_at_media anyway, image bytes are stripped
    let turn1_str = text_bodies[1]["messages"].to_string();
    assert!(!turn1_str.contains("data:image/jpeg;base64,"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn probe_provider_contract_multimodal_text_only_and_auth_error() {
    // 1. Multimodal provider succeeds both steps
    let mm_server = MockServerHandle::spawn(2, |_turn, _body| {
        (
            200,
            json!({
                "model": "deepseek-flash",
                "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": "OK" } }]
            }),
        )
    });
    let mut cfg = MagicConfig {
        base_url: mm_server.base_url.clone(),
        api_key: "sk-ok".to_string(),
        ..MagicConfig::default()
    };

    let report = probe_provider_contract(&cfg).expect("multimodal probe");
    let (mm_bodies, _) = mm_server.finish();
    assert!(report.ok);
    assert_eq!(report.model_replied, "deepseek-flash");
    assert!(report.supports_tools);
    assert!(report.supports_vision);
    assert_eq!(report.suggested_image_mode, ToolImageMode::FollowUpUserMessage);
    assert_eq!(mm_bodies.len(), 2);
    // Verify the probe image payload is a valid data:image/jpeg URI
    let probe_img_url = mm_bodies[1]["messages"][0]["content"][1]["image_url"]["url"]
        .as_str()
        .expect("probe image_url");
    assert!(probe_img_url.starts_with("data:image/jpeg;base64,"));

    // 1b. Local Ollama preset omits Authorization header when api_key is empty
    let ollama_server = MockServerHandle::spawn(1, |_turn, _body| {
        (
            200,
            json!({
                "model": "llama3.2-vision",
                "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": "OK" } }]
            }),
        )
    });
    let ollama_cfg = MagicConfig {
        preset: ProviderPreset::Ollama,
        base_url: ollama_server.base_url.clone(),
        api_key: String::new(),
        model: "llama3.2-vision".to_string(),
        tool_image_mode: ToolImageMode::TextOnly,
        ..MagicConfig::default()
    };
    let ollama_report = probe_provider_contract(&ollama_cfg).expect("ollama probe");
    let (_, ollama_auths) = ollama_server.finish();
    assert!(ollama_report.ok);
    assert_eq!(ollama_auths, vec![None]);

    // 2. Text-only provider accepts step 0 (tools) and rejects step 1 (image_url) with 400
    let text_server = MockServerHandle::spawn(2, |turn, _body| {
        if turn == 0 {
            (
                200,
                json!({
                    "model": "deepseek-chat",
                    "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": "OK" } }]
                }),
            )
        } else {
            (
                400,
                json!({
                    "error": { "message": "image_url is not supported by this model" }
                }),
            )
        }
    });
    cfg.base_url = text_server.base_url.clone();
    let report = probe_provider_contract(&cfg).expect("text-only probe degrades cleanly");
    let _ = text_server.finish();
    assert!(report.ok);
    assert!(report.supports_tools);
    assert!(!report.supports_vision);
    assert_eq!(report.suggested_image_mode, ToolImageMode::TextOnly);

    // 3. Unauthorized error surfaces clean MagicError::ProviderHttp
    let err_server = MockServerHandle::spawn(1, |_turn, _body| {
        (
            401,
            json!({ "error": { "message": "Invalid API key provided" } }),
        )
    });
    cfg.base_url = err_server.base_url.clone();
    let err = probe_provider_contract(&cfg).expect_err("401 must fail");
    let _ = err_server.finish();
    match err {
        MagicError::ProviderHttp { status, message } => {
            assert_eq!(status, 401);
            assert!(message.contains("Invalid API key"));
        }
        other => panic!("expected ProviderHttp, got {other:?}"),
    }
}

#[test]
fn cancellation_stops_cleanly_and_leaves_project_untouched() {
    let dir = temp_test_dir("cancel");
    let notes_db = dir.join("notes.sqlite");
    let project = Project::new("CancelTest");

    let server = MockServerHandle::spawn(1, |_turn, _body| {
        (
            200,
            json!({
                "model": "deepseek-flash",
                "choices": [{
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "add_title",
                                "arguments": json!({ "text": "ShouldNotRun" }).to_string()
                            }
                        }]
                    }
                }]
            }),
        )
    });

    let cfg = MagicConfig {
        base_url: server.base_url.clone(),
        api_key: "sk-cancel".to_string(),
        ..MagicConfig::default()
    };

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_cb = Arc::clone(&cancel);
    let mut saw_failed = false;

    let res = run_magic_on_draft(
        &project,
        &MagicPointers::default(),
        "Add title",
        MagicMode::AiAgent,
        &cfg,
        Some(&notes_db),
        Some(&dir),
        DecodeBackend::Software,
        false,
        &cancel,
        |ev| {
            if matches!(ev, MagicProgressEvent::Status(_)) {
                // Cancel as soon as first status fires before tool call runs
            }
            if matches!(ev, MagicProgressEvent::ToolCall { .. }) {
                cancel_cb.store(true, Ordering::Release);
            }
            if matches!(ev, MagicProgressEvent::Failed(_)) {
                saw_failed = true;
            }
        },
    );

    let _ = server.finish();
    assert!(matches!(res, Err(MagicError::Cancelled)));
    assert!(saw_failed);
    assert!(project.clips.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fast_beat_cut_runs_offline_without_api_key_and_preserves_original_project() {
    let dir = temp_test_dir("fast_beat_cut");
    let img1 = dir.join("shot1.png");
    let img2 = dir.join("shot2.png");
    write_test_png(&img1, 200, 80, 60);
    write_test_png(&img2, 60, 140, 210);
    let notes_db = dir.join("notes.sqlite");

    let mut project = Project::new("OfflineBeatCut");
    project.assets.push(make_image_asset(&img1, "shot1.png"));
    project.assets.push(make_image_asset(&img2, "shot2.png"));
    let original = project.clone();

    // Deliberately empty API key + unreachable URL: FastBeatCut must never touch network!
    let mut cfg = MagicConfig::default();
    cfg.api_key.clear();
    cfg.base_url = "http://127.0.0.1:1/unreachable".to_string();

    let cancel = AtomicBool::new(false);
    let outcome = run_magic_on_draft(
        &project,
        &MagicPointers::default(),
        "做个10秒快节奏剪辑，加标题「周末」",
        MagicMode::FastBeatCut,
        &cfg,
        Some(&notes_db),
        Some(&dir),
        DecodeBackend::Software,
        true,
        &cancel,
        |_| {},
    )
    .expect("FastBeatCut must succeed offline");

    assert_eq!(project, original, "original project untouched");
    assert_eq!(outcome.mode, MagicMode::FastBeatCut);
    assert!(outcome.changed);
    assert_eq!(outcome.tool_calls_used, 1);
    let updated = outcome.updated_project.expect("updated project");
    assert!(!updated.clips.is_empty());
    assert!(
        updated
            .clips
            .iter()
            .any(|c| c.kind == ClipKind::Text && c.text.text == "周末")
    );

    let _ = std::fs::remove_dir_all(&dir);
}
