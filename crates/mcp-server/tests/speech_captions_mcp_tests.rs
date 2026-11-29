use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use mcp_server::{MediaNotesStore, SharedProjectHost, execute_tool};
use project_model::{AssetId, MediaAsset, MediaKind, Project, time::FrameRate};
use serde_json::{Value, json};

fn temp_dir(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "colliecut_mcp_speech_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn parse_tool_json(res: &mcp_server::ToolResult) -> Value {
    assert!(!res.is_error, "tool failed: {:?}", res.content);
    let text = res
        .content
        .iter()
        .find_map(|c| match c {
            mcp_server::ToolContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .expect("text json payload");
    serde_json::from_str(text).expect("valid json")
}

#[test]
fn mcp_transcript_captions_search_and_cut_silences_end_to_end() {
    let dir = temp_dir("e2e");
    let media_path = dir.join("talking.mp4");
    fs::write(&media_path, b"dummy-media").unwrap();

    let mut proj = Project::new("Podcast");
    let aid = proj.add_asset(MediaAsset {
        id: AssetId::new(),
        path: media_path.display().to_string(),
        relative_path: Some("talking.mp4".into()),
        name: "talking.mp4".into(),
        kind: MediaKind::Video,
        duration_us: 6_000_000,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    });
    proj.append_asset(&aid);

    let notes = MediaNotesStore::open_in_memory().unwrap();
    let host = SharedProjectHost::new(proj, notes);
    host.set_cache_dir(Some(dir.join("cache")));

    // 1. Attach SRT transcript via `get_transcript`
    let srt = "1\n00:00:00,100 --> 00:00:00,900\n大家好\n\n\
               2\n00:00:02,200 --> 00:00:02,500\n嗯\n\n\
               3\n00:00:03,400 --> 00:00:04,800\nCollieCut 非常聪明\n";
    let tr_res = execute_tool(
        &host,
        None,
        "get_transcript",
        &json!({
            "asset_id": aid.as_str(),
            "language": "zh",
            "srt_text": srt,
            "include_vad": false
        }),
    );
    let tr_json = parse_tool_json(&tr_res);
    assert_eq!(tr_json["has_transcript"], true);
    assert!(tr_json["word_count"].as_u64().unwrap() >= 3);

    // 2. Spoken-word `search_media` finds the clip via its transcript!
    let search_res = execute_tool(
        &host,
        None,
        "search_media",
        &json!({ "query": "非常聪明" }),
    );
    let search_json = parse_tool_json(&search_res);
    assert_eq!(search_json["count"], 1);
    assert_eq!(search_json["matches"][0]["matched_in"], "transcript");

    // 3. `set_captions` enables styling, applies a word fix, and exports SRT + ASS!
    let srt_out = dir.join("out.srt");
    let ass_out = dir.join("out.ass");
    let cap_res = execute_tool(
        &host,
        None,
        "set_captions",
        &json!({
            "enabled": true,
            "size": 72,
            "y": 0.80,
            "highlight": true,
            "highlight_color": "#FFD640",
            "export_srt_path": srt_out.display().to_string(),
            "export_ass_path": ass_out.display().to_string()
        }),
    );
    let cap_json = parse_tool_json(&cap_res);
    assert_eq!(cap_json["enabled"], true);
    assert!(cap_json["block_count"].as_u64().unwrap() >= 2);
    assert!(srt_out.is_file());
    assert!(ass_out.is_file());

    // 4. `auto_edit` talking-head shortcut ("去静音去气口加字幕") trims dead air & filler "嗯"
    // inside an isolated draft and commits atomically!
    let draft_res = execute_tool(&host, None, "begin_draft", &json!({}));
    let token = parse_tool_json(&draft_res)["draft_token"]
        .as_str()
        .unwrap()
        .to_string();

    let cut_res = execute_tool(
        &host,
        Some(&token),
        "auto_edit",
        &json!({ "request": "去静音去气口并加字幕" }),
    );
    let cut_json = parse_tool_json(&cut_res);
    assert_eq!(cut_json["mode"], "talking_head");
    assert_eq!(cut_json["removed_filler_count"], 1);
    assert!(cut_json["removed_silence_s"].as_f64().unwrap() > 2.0);
    assert!(cut_json["timeline_duration_s"].as_f64().unwrap() < 3.0);

    let commit_res = execute_tool(
        &host,
        None,
        "commit_draft",
        &json!({ "token": token, "label": "Talking head cut" }),
    );
    assert_eq!(parse_tool_json(&commit_res)["committed"], true);

    // 5. `get_project` exposes live captions summary
    let proj_json = parse_tool_json(&execute_tool(&host, None, "get_project", &json!({})));
    assert_eq!(proj_json["captions"]["enabled"], true);

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
fn generate_tts_mcp_synthesizes_voiceover_and_attaches_karaoke_captions() {
    let dir = std::env::temp_dir().join("colliecut_tts_mcp_e2e");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let host = SharedProjectHost::in_memory(Project::new("TtsMcpTest")).unwrap();
    host.set_cache_dir(Some(dir.clone()));
    let res = execute_tool(
        &host,
        None,
        "generate_tts",
        &json!({
            "text": "欢迎使用 CollieCut 智能配音！",
            "voice": "auto",
            "speed": 1.1,
            "enable_captions": true,
            "duck_bgm": true
        }),
    );
    let data = parse_tool_json(&res);
    assert!(data["duration"].as_f64().unwrap() > 0.5);
    assert!(data["word_count"].as_u64().unwrap() >= 4);
    assert_eq!(data["captions_enabled"], true);
    let wav_path = std::path::PathBuf::from(data["path"].as_str().unwrap());
    assert!(wav_path.is_file(), "expected synthesized wav at {wav_path:?}");

    let proj = host.project_snapshot();
    assert_eq!(proj.assets.len(), 1);
    assert_eq!(proj.clips.len(), 1);
    assert!(proj.captions.is_some());
    assert!(!proj.asset_transcripts.is_empty());

    let _ = fs::remove_dir_all(&dir);
}
