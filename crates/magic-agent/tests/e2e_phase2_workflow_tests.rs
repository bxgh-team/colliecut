use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use magic_agent::{
    MagicConfig, MagicMode, MagicPointers, MagicProgressEvent, ToolImageMode, run_magic_on_draft,
};
use mcp_server::{
    MCP_PROTOCOL_VERSION, McpHttpServer, MediaNotesStore, SharedProjectHost,
    run_stdio_bridge_to_http,
};
use media_engine::{DecodeBackend, probe_media};
use project_model::{AssetId, ClipKind, MediaAsset, MediaKind, Project, ProjectHistory};
use serde_json::{Value, json};
use tiny_http::{Header, Response, Server};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "colliecut_e2e_p2_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-fixtures")
        .join(name)
}

fn asset_from_probed_path(path: &Path) -> MediaAsset {
    let info = probe_media(path).expect("probe_media failed");
    MediaAsset {
        id: AssetId::new(),
        path: path.to_string_lossy().into_owned(),
        relative_path: None,
        name: path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("asset")
            .to_string(),
        kind: info.kind,
        duration_us: info.duration_us,
        width: info.width,
        height: info.height,
        fps: info.fps,
        has_audio: info.has_audio,
    }
}

/// Generates a 48 kHz 16-bit stereo WAV file with crisp percussive beats at `bpm`
/// and low-bass kick downbeats every 4 beats so `analyze_media` recovers the true tempo.
fn write_synthetic_beat_wav(path: &Path, duration_secs: f64, bpm: f64) {
    const SAMPLE_RATE: u32 = 48_000;
    const CHANNELS: u16 = 2;
    const BITS_PER_SAMPLE: u16 = 16;

    let sample_rate_f = f64::from(SAMPLE_RATE);
    let total_frames = (duration_secs * sample_rate_f).round() as usize;
    let mut mono = vec![0.0_f32; total_frames];
    let period_secs = 60.0 / bpm;
    let start_sec = 0.5;

    let mut beat_idx = 0usize;
    loop {
        let t0 = start_sec + (beat_idx as f64) * period_secs;
        if t0 >= duration_secs - 0.1 {
            break;
        }
        let is_downbeat = beat_idx.is_multiple_of(4);
        let start_frame = (t0 * sample_rate_f).round() as usize;
        let hit_len = (0.14 * sample_rate_f).round() as usize;

        for k in 0..hit_len {
            let idx = start_frame + k;
            if idx >= total_frames {
                break;
            }
            let dt = (k as f64) / sample_rate_f;

            // Broadband percussive click for sharp spectral-flux onset peaks.
            let click_env = (-dt * 75.0).exp();
            let click = click_env
                * (0.35 * (2.0 * std::f64::consts::PI * 1400.0 * dt).sin()
                    + 0.25 * (2.0 * std::f64::consts::PI * 2900.0 * dt).sin()
                    + 0.20 * (2.0 * std::f64::consts::PI * 4300.0 * dt).sin());

            // Low-bass kick (<150 Hz) strongly accented on every 4-beat bar downbeat.
            let bass_amp = if is_downbeat { 0.95 } else { 0.20 };
            let bass_env = (-dt * 18.0).exp();
            let bass_freq = 55.0 + 45.0 * (-dt * 35.0).exp();
            let bass = bass_amp * bass_env * (2.0 * std::f64::consts::PI * bass_freq * dt).sin();

            // Lift energy in the second half so AutoPlanner detects an energy-lift bar.
            let section_gain = if t0 >= 4.0 { 1.0 } else { 0.7 };
            mono[idx] = (mono[idx] + ((click + bass) * section_gain) as f32).clamp(-1.0, 1.0);
        }

        beat_idx += 1;
    }

    let data_bytes = (total_frames * usize::from(CHANNELS) * usize::from(BITS_PER_SAMPLE / 8)) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = SAMPLE_RATE * u32::from(CHANNELS) * u32::from(BITS_PER_SAMPLE / 8);
    let block_align = CHANNELS * (BITS_PER_SAMPLE / 8);

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    for s in mono {
        let pcm = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        let bytes = pcm.to_le_bytes();
        wav.extend_from_slice(&bytes);
        wav.extend_from_slice(&bytes);
    }

    fs::write(path, wav).expect("write synthetic 120 BPM WAV");
}

struct MockDeepSeekServer {
    base_url: String,
    server: Arc<Server>,
    stop: Arc<AtomicBool>,
    received_bodies: Arc<Mutex<Vec<Value>>>,
    join: Option<thread::JoinHandle<()>>,
}

impl MockDeepSeekServer {
    fn spawn<F>(expected_requests: usize, handler: F) -> Self
    where
        F: Fn(usize, &Value) -> (u16, Value) + Send + 'static,
    {
        let server = Arc::new(Server::http("127.0.0.1:0").expect("bind mock DeepSeek server"));
        let port = server.server_addr().to_ip().expect("ip addr").port();
        let base_url = format!("http://127.0.0.1:{port}/v1");
        let stop = Arc::new(AtomicBool::new(false));
        let received_bodies = Arc::new(Mutex::new(Vec::new()));

        let server_clone = Arc::clone(&server);
        let stop_clone = Arc::clone(&stop);
        let bodies_clone = Arc::clone(&received_bodies);

        let join = thread::spawn(move || {
            for idx in 0..expected_requests {
                if stop_clone.load(Ordering::Acquire) {
                    break;
                }
                let mut req = match server_clone.recv_timeout(Duration::from_secs(60)) {
                    Ok(Some(r)) => r,
                    _ => break,
                };
                if stop_clone.load(Ordering::Acquire) {
                    break;
                }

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
            join: Some(join),
        }
    }

    fn finish(mut self) -> Vec<Value> {
        self.stop.store(true, Ordering::Release);
        self.server.unblock();
        if let Some(j) = self.join.take() {
            j.join().expect("mock DeepSeek server thread");
        }
        self.received_bodies.lock().unwrap().clone()
    }
}

impl Drop for MockDeepSeekServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.server.unblock();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[test]
fn phase2_ai_multimodal_workflow_notes_atomic_undo_and_mcp_stdio_bridge() {
    let temp = TempDirGuard::new("workflow");
    let notes_db = temp.path().join("media_notes.sqlite");
    let cache_dir = temp.path().join("analyzer_cache");

    // 1. Real 4K H.264 & 4K HEVC fixtures + synthetic 120 BPM WAV music track.
    let h264_path = fixture_path("4k_h264_30.mp4");
    let hevc_path = fixture_path("4k_hevc_8bit_30.mp4");
    assert!(
        h264_path.is_file(),
        "missing real 4K H.264 fixture at {}",
        h264_path.display()
    );
    assert!(
        hevc_path.is_file(),
        "missing real 4K HEVC fixture at {}",
        hevc_path.display()
    );

    let music_path = temp.path().join("beat_120bpm.wav");
    write_synthetic_beat_wav(&music_path, 16.0, 120.0);

    let asset_h264 = asset_from_probed_path(&h264_path);
    let asset_hevc = asset_from_probed_path(&hevc_path);
    let asset_music = asset_from_probed_path(&music_path);

    assert_eq!(asset_h264.kind, MediaKind::Video);
    assert_eq!(asset_hevc.kind, MediaKind::Video);
    assert_eq!(asset_music.kind, MediaKind::Audio);
    assert!(asset_music.duration_us >= 15_000_000);

    let mut initial_project = Project::new("CollieCut Phase 2 E2E");
    let h264_id = initial_project.add_asset(asset_h264);
    let _hevc_id = initial_project.add_asset(asset_hevc);
    let music_id = initial_project.add_asset(asset_music);
    assert!(initial_project.clips.is_empty());

    let mut history = ProjectHistory::new(initial_project);
    let original_project_arc = Arc::clone(history.current());
    let original_project_snapshot = (**history.current()).clone();
    assert_eq!(history.undo_len(), 0);

    // 2. Spin up local mock DeepSeek V4.1 server driving the complete multi-turn multimodal loop.
    let reasoning_turn_1 = "第1轮思考：先调用 get_project 和 list_media 了解工程与3个真实素材。";
    let reasoning_turn_2 = "第2轮思考：分析120 BPM音乐节拍，并提取4K H.264视频接触表查看画面。";
    let reasoning_turn_3 = "第3轮思考：记录中英双语视觉笔记，调用 auto_edit 卡点粗剪，并叠加标题。";
    let reasoning_turn_4 = "第4轮思考：调用 get_frame 渲染时间线预览帧确认合成结果。";
    let final_zh_summary =
        "已完成120 BPM节拍卡点剪辑、保存4K素材双语视觉笔记并添加「CollieCut Magic」标题。";

    let h264_id_str = h264_id.as_str().to_string();
    let music_id_str = music_id.as_str().to_string();
    let note_text = "0-3s 4K 彩条测试画面 sunset";

    let mock_server = MockDeepSeekServer::spawn(5, move |req_idx, _body| match req_idx {
        // Turn 1: get_project + list_media
        0 => (
            200,
            json!({
                "id": "chatcmpl-p2-t1",
                "model": "deepseek-flash",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "reasoning_content": reasoning_turn_1,
                        "tool_calls": [
                            {
                                "id": "call_get_project",
                                "type": "function",
                                "function": { "name": "get_project", "arguments": "{}" }
                            },
                            {
                                "id": "call_list_media",
                                "type": "function",
                                "function": { "name": "list_media", "arguments": "{}" }
                            }
                        ]
                    }
                }]
            }),
        ),
        // Turn 2: analyze_media (120 BPM music) + look_at_media (real 4K H.264 contact sheet)
        1 => (
            200,
            json!({
                "id": "chatcmpl-p2-t2",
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
                                "id": "call_analyze_music",
                                "type": "function",
                                "function": {
                                    "name": "analyze_media",
                                    "arguments": json!({ "asset_id": music_id_str }).to_string()
                                }
                            },
                            {
                                "id": "call_look_h264",
                                "type": "function",
                                "function": {
                                    "name": "look_at_media",
                                    "arguments": json!({ "asset_id": h264_id_str, "frames": 4 }).to_string()
                                }
                            }
                        ]
                    }
                }]
            }),
        ),
        // Turn 3: note_media (bilingual ZH/EN) + auto_edit (beat-synced cut) + add_title
        2 => (
            200,
            json!({
                "id": "chatcmpl-p2-t3",
                "model": "deepseek-flash",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "reasoning_content": reasoning_turn_3,
                        "tool_calls": [
                            {
                                "id": "call_note_media",
                                "type": "function",
                                "function": {
                                    "name": "note_media",
                                    "arguments": json!({
                                        "asset_id": h264_id_str,
                                        "notes": note_text
                                    }).to_string()
                                }
                            },
                            {
                                "id": "call_auto_edit",
                                "type": "function",
                                "function": {
                                    "name": "auto_edit",
                                    "arguments": json!({
                                        "request": "快节奏卡点剪辑 6秒"
                                    }).to_string()
                                }
                            },
                            {
                                "id": "call_add_title",
                                "type": "function",
                                "function": {
                                    "name": "add_title",
                                    "arguments": json!({
                                        "text": "CollieCut Magic",
                                        "start": 0.5,
                                        "duration": 2.5,
                                        "track": "V2"
                                    }).to_string()
                                }
                            }
                        ]
                    }
                }]
            }),
        ),
        // Turn 4: get_frame (real headless Metal GPU frame JPEG)
        3 => (
            200,
            json!({
                "id": "chatcmpl-p2-t4",
                "model": "deepseek-flash",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "reasoning_content": reasoning_turn_4,
                        "tool_calls": [{
                            "id": "call_get_frame",
                            "type": "function",
                            "function": {
                                "name": "get_frame",
                                "arguments": json!({ "time": 1.0 }).to_string()
                            }
                        }]
                    }
                }]
            }),
        ),
        // Final completion after inspecting the rendered Metal frame JPEG
        _ => (
            200,
            json!({
                "id": "chatcmpl-p2-t5",
                "model": "deepseek-flash",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": {
                        "role": "assistant",
                        "content": final_zh_summary,
                        "reasoning_content": "预览帧清晰无误，输出一句话中文总结。"
                    }
                }]
            }),
        ),
    });

    let cfg = MagicConfig {
        base_url: mock_server.base_url.clone(),
        api_key: "sk-deepseek-v41-e2e".to_string(),
        tool_image_mode: ToolImageMode::FollowUpUserMessage,
        ..MagicConfig::default()
    };

    let cancel = AtomicBool::new(false);
    let mut progress_events = Vec::new();
    let outcome = run_magic_on_draft(
        history.current(),
        &MagicPointers::default(),
        "帮我用这几个4K素材和音乐做一个快节奏卡点剪辑，并加上标题 CollieCut Magic",
        MagicMode::AiAgent,
        &cfg,
        Some(&notes_db),
        Some(&cache_dir),
        DecodeBackend::Auto,
        true,
        &cancel,
        |ev| progress_events.push(ev),
    )
    .expect("Phase 2 E2E Magic Agent run succeeded");

    let bodies = mock_server.finish();
    assert_eq!(bodies.len(), 5, "expected 4 tool turns + 1 final summary turn");

    // 3. Verify DeepSeek V4.1 protocol invariants across all turns.
    // Turn 2 request must round-trip Turn 1's reasoning_content verbatim.
    let turn2_msgs = bodies[1]["messages"].as_array().expect("turn 2 messages");
    let assistant_t1 = turn2_msgs
        .iter()
        .find(|m| m["role"] == "assistant")
        .expect("assistant message from turn 1");
    assert_eq!(
        assistant_t1["reasoning_content"].as_str(),
        Some(reasoning_turn_1),
        "DeepSeek reasoning_content from Turn 1 must round-trip verbatim"
    );

    // Turn 3 request must contain real BPM ~120 from analyze_media AND real JPEG contact sheet
    // delivered via FollowUpUserMessage (`data:image/jpeg;base64,...`).
    let turn3_msgs = bodies[2]["messages"].as_array().expect("turn 3 messages");
    let analyze_msg = turn3_msgs
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == "call_analyze_music")
        .expect("analyze_media tool response");
    let analyze_json: Value = serde_json::from_str(
        analyze_msg["content"]
            .as_str()
            .expect("analyze_media text content"),
    )
    .expect("valid analyze_media JSON");
    let detected_bpm = analyze_json["bpm"].as_f64().expect("detected BPM float");
    assert!(
        (detected_bpm - 120.0).abs() <= 2.0,
        "expected ~120 BPM from synthetic WAV, got {detected_bpm}"
    );
    assert!(
        !analyze_json["beats"]
            .as_array()
            .expect("beats array")
            .is_empty(),
        "analyze_media must return detected beat timestamps"
    );

    let look_followup = turn3_msgs
        .last()
        .expect("follow-up user message after look_at_media");
    assert_eq!(look_followup["role"], "user");
    let look_parts = look_followup["content"]
        .as_array()
        .expect("multipart user content for contact sheet");
    let contact_sheet_uri = look_parts
        .iter()
        .find(|p| p["type"] == "image_url")
        .and_then(|p| p["image_url"]["url"].as_str())
        .expect("contact sheet image_url in follow-up user message");
    assert!(
        contact_sheet_uri.starts_with("data:image/jpeg;base64,/9j/"),
        "expected real JPEG base64 data URI from look_at_media, got prefix: {}",
        &contact_sheet_uri[..contact_sheet_uri.len().min(48)]
    );
    assert!(
        contact_sheet_uri.len() > 2_000,
        "expected non-trivial 4-frame contact sheet JPEG, len={}",
        contact_sheet_uri.len()
    );

    // Turn 4 request must confirm auto_edit produced beat-synced clips and note_media saved.
    let turn4_msgs = bodies[3]["messages"].as_array().expect("turn 4 messages");
    let auto_edit_msg = turn4_msgs
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == "call_auto_edit")
        .expect("auto_edit tool response");
    let auto_edit_json: Value = serde_json::from_str(
        auto_edit_msg["content"]
            .as_str()
            .expect("auto_edit content"),
    )
    .expect("valid auto_edit JSON");
    assert!(
        auto_edit_json["shot_count"].as_u64().unwrap_or(0) >= 1,
        "auto_edit must place at least one shot"
    );
    assert_eq!(auto_edit_json["has_music"], true);
    let auto_bpm = auto_edit_json["bpm"].as_f64().expect("auto_edit bpm");
    assert!((auto_bpm - 120.0).abs() <= 2.0);

    // Final request (Turn 5) must carry the real headless Metal GPU rendered frame JPEG from get_frame!
    let turn5_msgs = bodies[4]["messages"].as_array().expect("turn 5 messages");
    let get_frame_tool_msg = turn5_msgs
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == "call_get_frame")
        .expect("get_frame tool response");
    let get_frame_text = get_frame_tool_msg["content"]
        .as_str()
        .expect("get_frame text");
    assert!(
        get_frame_text.contains("\"layer_count\""),
        "get_frame text metadata missing: {get_frame_text}"
    );
    let frame_followup = turn5_msgs
        .last()
        .expect("follow-up user message after get_frame");
    assert_eq!(frame_followup["role"], "user");
    let frame_parts = frame_followup["content"]
        .as_array()
        .expect("multipart user content for rendered GPU frame");
    let frame_uri = frame_parts
        .iter()
        .find(|p| p["type"] == "image_url")
        .and_then(|p| p["image_url"]["url"].as_str())
        .expect("rendered frame image_url in follow-up user message");
    assert!(
        frame_uri.starts_with("data:image/jpeg;base64,/9j/"),
        "expected real Metal GPU rendered JPEG data URI from get_frame"
    );
    assert!(
        frame_uri.len() > 2_000,
        "expected non-trivial rendered GPU frame JPEG, len={}",
        frame_uri.len()
    );

    // 4. Verify Draft isolation and atomic 1-step ProjectHistory Undo / Redo.
    assert!(
        Arc::ptr_eq(history.current(), &original_project_arc),
        "ProjectHistory must never be mutated during draft execution"
    );
    assert_eq!(**history.current(), original_project_snapshot);
    assert!(history.current().clips.is_empty());

    assert!(outcome.changed);
    assert_eq!(outcome.tool_calls_used, 8);
    assert_eq!(outcome.summary, final_zh_summary);
    assert!(
        progress_events
            .iter()
            .any(|e| matches!(e, MagicProgressEvent::ToolCall { name, .. } if name == "get_frame"))
    );

    let ai_project = outcome
        .updated_project
        .expect("MagicOutcome must contain updated_project");
    assert!(
        ai_project.clips.iter().any(|c| c.kind == ClipKind::Video),
        "AI edit must place video clips"
    );
    assert!(
        ai_project.clips.iter().any(|c| c.kind == ClipKind::Audio),
        "AI edit must place beat-synced music/audio clips"
    );
    assert!(
        ai_project
            .clips
            .iter()
            .any(|c| c.kind == ClipKind::Text && c.text.text == "CollieCut Magic"),
        "AI edit must include CollieCut Magic title clip"
    );

    let ai_project_snapshot = ai_project.clone();
    history.commit(ai_project, "Magic AI Edit");
    assert_eq!(
        history.undo_len(),
        1,
        "entire multi-turn AI session must commit as exactly 1 atomic Undo step"
    );

    let undone = history.undo().expect("undo AI edit");
    assert_eq!(
        **undone, original_project_snapshot,
        "1 single undo must restore the original empty timeline completely"
    );
    assert!(history.current().clips.is_empty());

    let redone = history.redo().expect("redo AI edit");
    assert_eq!(
        **redone, ai_project_snapshot,
        "redo must restore the complete AI edit"
    );

    // 5. Re-open SQLite MediaNotesStore and verify bilingual CJK + English search + FTS5 integrity.
    let reopened_store = MediaNotesStore::open(&notes_db).expect("re-open SQLite MediaNotesStore");
    reopened_store
        .verify_fts_integrity()
        .expect("SQLite FTS5 integrity check must pass");

    let zh_hits = reopened_store
        .search_notes("彩条", 10)
        .expect("CJK search_notes");
    assert_eq!(zh_hits.len(), 1, "expected 1 hit for Chinese query '彩条'");
    assert_eq!(zh_hits[0].name, "4k_h264_30.mp4");
    assert_eq!(zh_hits[0].notes, note_text);

    let en_hits = reopened_store
        .search_notes("sunset", 10)
        .expect("English FTS5 search_notes");
    assert_eq!(
        en_hits.len(),
        1,
        "expected 1 hit for English FTS5 query 'sunset'"
    );
    assert_eq!(en_hits[0].name, "4k_h264_30.mp4");
    assert_eq!(en_hits[0].notes, note_text);

    // 6. Spin up real McpHttpServer backed by the committed project + notes DB, and run
    //    real run_stdio_bridge_to_http round-trip (initialize -> search_media -> get_project).
    let mcp_host = SharedProjectHost::new((**history.current()).clone(), reopened_store);
    let mut mcp_server =
        McpHttpServer::start(mcp_host.clone(), 0).expect("start ephemeral McpHttpServer");
    let mcp_endpoint = mcp_server.endpoint_url();

    let stdio_requests = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "phase2-e2e-bridge", "version": "1.0" }
            }
        })
        .to_string(),
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        })
        .to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "search_media",
                "arguments": { "query": "彩条" }
            }
        })
        .to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "get_project",
                "arguments": {}
            }
        })
        .to_string(),
    ]
    .join("\n")
        + "\n";

    let mut stdio_out = Vec::new();
    run_stdio_bridge_to_http(
        &mcp_endpoint,
        Cursor::new(stdio_requests.as_bytes()),
        &mut stdio_out,
    )
    .expect("stdio-to-HTTP MCP bridge round-trip");

    let rendered = String::from_utf8(stdio_out).expect("UTF-8 stdio bridge output");
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(
        lines.len(),
        3,
        "expected 3 JSON-RPC responses (initialize, search_media, get_project)"
    );

    let r_init: Value = serde_json::from_str(lines[0]).expect("init response JSON");
    assert_eq!(r_init["id"], 1);
    assert_eq!(r_init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
    assert_eq!(r_init["result"]["serverInfo"]["name"], "colliecut");

    let r_search: Value = serde_json::from_str(lines[1]).expect("search_media response JSON");
    assert_eq!(r_search["id"], 2);
    assert_eq!(r_search["result"]["isError"], false);
    let search_inner: Value = serde_json::from_str(
        r_search["result"]["content"][0]["text"]
            .as_str()
            .expect("search_media text"),
    )
    .expect("search_media inner JSON");
    assert_eq!(search_inner["count"], 1);
    let matched_asset = &search_inner["matches"][0];
    assert_eq!(matched_asset["asset_id"].as_str(), Some(h264_id.as_str()));
    assert_eq!(matched_asset["name"].as_str(), Some("4k_h264_30.mp4"));
    assert_eq!(matched_asset["matched_in"].as_str(), Some("notes"));
    assert_eq!(matched_asset["notes"].as_str(), Some(note_text));

    let r_proj: Value = serde_json::from_str(lines[2]).expect("get_project response JSON");
    assert_eq!(r_proj["id"], 3);
    assert_eq!(r_proj["result"]["isError"], false);
    let proj_inner: Value = serde_json::from_str(
        r_proj["result"]["content"][0]["text"]
            .as_str()
            .expect("get_project text"),
    )
    .expect("get_project inner JSON");
    let mcp_clips = proj_inner["clips"].as_array().expect("MCP clips array");
    assert_eq!(mcp_clips.len(), ai_project_snapshot.clips.len());
    assert!(
        mcp_clips.iter().any(|c| c["kind"] == "text"
            && c["text"]["text"].as_str() == Some("CollieCut Magic")),
        "MCP get_project must expose the CollieCut Magic title clip"
    );
    assert!(
        mcp_clips.iter().any(|c| c["kind"] == "video"),
        "MCP get_project must expose video clips"
    );

    // Cleanly stop McpHttpServer and verify it shuts down.
    let health_url = format!("http://127.0.0.1:{}/health", mcp_server.addr().port());
    mcp_server.stop();
    assert!(
        ureq::get(&health_url).call().is_err(),
        "stopped McpHttpServer must no longer accept requests"
    );
}
