use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use image::{ImageBuffer, Rgba};
use mcp_server::base64::encode_base64;
use mcp_server::draft::DraftStore;
use mcp_server::notes::MediaNotesStore;
use mcp_server::tools::{
    SharedProjectHost, ToolContent, execute_tool, tool_definitions_mcp, tool_definitions_openai,
};
use media_engine::DecodeBackend;
use project_model::{Project, ProjectHistory};
use serde_json::{Value, json};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "colliecut-mcp-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_test_png(path: &Path, width: u32, height: u32, r: u8, g: u8, b: u8) {
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(width, height, |x, y| {
        let checker = if ((x / 16) + (y / 16)) % 2 == 0 {
            24u8
        } else {
            0u8
        };
        Rgba([
            r.saturating_add(checker),
            g.saturating_add(checker),
            b.saturating_add(checker),
            255,
        ])
    });
    img.save(path).expect("save test png");
}

fn write_synthetic_120bpm_wav(path: &Path, duration_secs: usize) {
    let sample_rate = 48_000u32;
    let channels = 2u16;
    let total_frames = sample_rate as usize * duration_secs;
    let mut pcm_i16: Vec<i16> = Vec::with_capacity(total_frames * channels as usize);
    let beat_frames = (sample_rate as usize) / 2; // 120 BPM = 0.5s per beat

    for frame in 0..total_frames {
        let beat_idx = frame / beat_frames;
        let offset = frame % beat_frames;
        let t = (offset as f64) / (sample_rate as f64);
        let mut sample = 0.0_f64;
        if t < 0.08 {
            let env = (-t * 45.0).exp();
            let freq = if beat_idx.is_multiple_of(4) { 65.0 } else { 110.0 };
            let amp = if beat_idx.is_multiple_of(4) { 0.85 } else { 0.55 };
            sample += amp * env * (2.0 * std::f64::consts::PI * freq * t).sin();
            if t < 0.015 {
                sample += 0.25 * (-t * 250.0).exp() * (2.0 * std::f64::consts::PI * 1800.0 * t).sin();
            }
        }
        let s16 = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        pcm_i16.push(s16);
        pcm_i16.push(s16);
    }

    let data_bytes = (pcm_i16.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity((44 + data_bytes) as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * 2;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    let block_align = channels * 2;
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for s in pcm_i16 {
        out.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, out).expect("write test wav");
}

fn decode_base64_for_test(input: &str) -> Vec<u8> {
    fn val(b: u8) -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid base64 byte: {b}"),
        }
    }
    let bytes = input.as_bytes();
    assert_eq!(bytes.len() % 4, 0, "base64 length must be multiple of 4");
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0]);
        let b = val(chunk[1]);
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]);
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]);
                out.push((c << 6) | d);
            }
        }
    }
    out
}

fn first_json(res: &mcp_server::tools::ToolResult) -> Value {
    assert!(!res.is_error, "unexpected tool error: {:?}", res.content);
    let text = res
        .content
        .iter()
        .find_map(|c| match c {
            ToolContent::Text(s) => Some(s.as_str()),
            _ => None,
        })
        .expect("expected text content");
    serde_json::from_str(text).expect("valid JSON tool response")
}

fn test_fixture_video() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-fixtures/4k_h264_30.mp4")
}

#[test]
fn base64_encoder_matches_rfc4648_vectors() {
    assert_eq!(encode_base64(b""), "");
    assert_eq!(encode_base64(b"f"), "Zg==");
    assert_eq!(encode_base64(b"fo"), "Zm8=");
    assert_eq!(encode_base64(b"foo"), "Zm9v");
    assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
    assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
    assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    let jpeg_header = [0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
    let encoded = encode_base64(&jpeg_header);
    assert_eq!(decode_base64_for_test(&encoded), jpeg_header);
}

#[test]
fn media_notes_store_fts5_cjk_and_fingerprint_invalidation() {
    let dir = TempDirGuard::new("notes");
    let db_path = dir.path().join("media_notes.sqlite");
    let file_a = dir.path().join("beach_sunset.png");
    let file_b = dir.path().join("city_night.png");
    write_test_png(&file_a, 64, 64, 220, 140, 60);
    write_test_png(&file_b, 64, 64, 20, 40, 120);

    let store = MediaNotesStore::open(&db_path).expect("open sqlite notes");
    let key_a = store
        .upsert_note(
            file_a.to_str().unwrap(),
            "beach_sunset.png",
            "Golden sunset waves on the beach; 海边的日落与夕阳美景，海浪轻拍沙滩。",
        )
        .expect("upsert note A");
    let _key_b = store
        .upsert_note(
            file_b.to_str().unwrap(),
            "city_night.png",
            "Neon street traffic at night in Tokyo.",
        )
        .expect("upsert note B");

    assert!(store.get_note(file_a.to_str().unwrap()).unwrap().is_some());
    assert!(store.get_note_by_key(&key_a).unwrap().is_some());

    // English FTS5 search
    let en_hits = store.search_notes("sunset waves", 10).expect("en search");
    assert_eq!(en_hits.len(), 1);
    assert_eq!(en_hits[0].name, "beach_sunset.png");

    // FTS5 special chars / punctuation never error
    let special_hits = store
        .search_notes("sunset (waves) \"quoted\" OR NOT :* -+", 10)
        .expect("special chars search must not fail");
    assert!(special_hits.len() <= 2);

    // Chinese CJK multi-term search (without spaces between words in note)
    let zh_hits = store.search_notes("海边 夕阳", 10).expect("cjk search");
    assert_eq!(zh_hits.len(), 1);
    assert_eq!(zh_hits[0].name, "beach_sunset.png");

    // Updating a note refreshes FTS5 via trigger (old term no longer hits, new term hits)
    store
        .upsert_note(
            file_b.to_str().unwrap(),
            "city_night.png",
            "Quiet rain on cobblestones in Kyoto.",
        )
        .expect("update note B");
    assert!(store.search_notes("Tokyo", 10).unwrap().is_empty());
    let kyoto_hits = store.search_notes("Kyoto", 10).unwrap();
    assert_eq!(kyoto_hits.len(), 1);
    assert_eq!(kyoto_hits[0].name, "city_night.png");

    // Modifying file_a on disk changes its fingerprint and invalidates stale get_note
    write_test_png(&file_a, 128, 128, 100, 180, 220);
    assert_eq!(store.get_note(file_a.to_str().unwrap()).unwrap(), None);

    // Delete works cleanly
    assert!(store.delete_note(file_b.to_str().unwrap()).unwrap());
    assert_eq!(store.get_note(file_b.to_str().unwrap()).unwrap(), None);
}

#[test]
fn draft_store_isolates_edits_and_commits_as_single_undo_step() {
    let mut live = ProjectHistory::new(Project::new("Live"));
    let mut drafts = DraftStore::new();

    let token = drafts.begin_draft(None, live.current(), live.current_revision());
    assert!(drafts.get_mut(&token).is_some());

    // Mutate inside draft 3 times
    {
        let entry = drafts.get_mut(&token).unwrap();
        for i in 0..3 {
            let mut p = (**entry.history.current()).clone();
            p.insert_text_clip(format!("Title {i}"), None, i * 2_000_000, 1_500_000);
            entry.history.commit(p, format!("Add title {i}"));
            entry.calls += 1;
        }
        assert_eq!(entry.history.current().clips.len(), 3);
    }

    // Live project must remain completely untouched
    assert_eq!(live.current().clips.len(), 0);
    assert!(!live.can_undo());

    // Commit draft -> 1 atomic Undo step on live
    let changed = drafts
        .commit_draft(&token, &mut live, "Magic edit")
        .expect("commit draft");
    assert!(changed);
    assert_eq!(live.current().clips.len(), 3);
    assert_eq!(live.undo_len(), 1);
    assert_eq!(live.undo_label(), Some("Magic edit"));

    // 1 Undo reverts all 3 draft clips at once
    live.undo();
    assert_eq!(live.current().clips.len(), 0);
    assert!(!live.can_undo());

    // A draft opened before a newer live edit must not overwrite that edit.
    let token_stale = drafts.begin_draft(None, live.current(), live.current_revision());
    let mut newer = (**live.current()).clone();
    newer.name = "Edited while draft was open".to_string();
    live.commit(newer, "Concurrent edit");
    let stale = drafts.commit_draft(&token_stale, &mut live, "Stale draft");
    assert!(stale.is_err(), "stale draft commit must be refused");
    assert_eq!(live.current().name, "Edited while draft was open");
    assert!(drafts.contains(&token_stale));
    drafts.discard_draft(&token_stale);

    // Discard draft never touches live
    let token2 = drafts.begin_draft(Some("discard-me".into()), live.current(), live.current_revision());
    {
        let entry = drafts.get_mut(&token2).unwrap();
        let mut p = (**entry.history.current()).clone();
        p.insert_text_clip("Temp", None, 0, 1_000_000);
        entry.history.commit(p, "Temp");
    }
    assert!(drafts.discard_draft("discard-me"));
    assert!(!drafts.discard_draft("discard-me"));
    assert_eq!(live.current().clips.len(), 0);
}

#[test]
fn tool_definitions_single_source_of_truth_mcp_and_openai() {
    let mcp = tool_definitions_mcp();
    let openai_vision = tool_definitions_openai(true);
    let openai_text = tool_definitions_openai(false);

    let mcp_names: Vec<&str> = mcp
        .iter()
        .map(|v| v["name"].as_str().expect("mcp tool name"))
        .collect();
    assert!(mcp_names.contains(&"get_project"));
    assert!(mcp_names.contains(&"look_at_media"));
    assert!(mcp_names.contains(&"get_frame"));
    assert!(mcp_names.contains(&"get_review_pins"));
    assert_eq!(mcp_names.len(), 74, "expected 74 MCP tools");
    assert!(mcp_names.contains(&"begin_draft"));
    assert!(mcp_names.contains(&"commit_draft"));
    assert!(mcp_names.contains(&"discard_draft"));

    let vision_names: Vec<&str> = openai_vision
        .iter()
        .map(|v| {
            assert_eq!(v["type"], "function");
            v["function"]["name"].as_str().expect("openai fn name")
        })
        .collect();
    assert!(vision_names.contains(&"look_at_media"));
    assert!(vision_names.contains(&"get_frame"));
    assert!(!vision_names.contains(&"begin_draft"));
    assert!(!vision_names.contains(&"commit_draft"));
    assert!(!vision_names.contains(&"discard_draft"));
    assert!(!vision_names.contains(&"publish_video"));
    assert!(!vision_names.contains(&"save_project"));
    assert!(!vision_names.contains(&"download_media"));

    let text_names: Vec<&str> = openai_text
        .iter()
        .map(|v| v["function"]["name"].as_str().expect("openai fn name"))
        .collect();
    assert!(!text_names.contains(&"look_at_media"));
    assert!(!text_names.contains(&"get_frame"));
    assert!(text_names.contains(&"analyze_media"));
    assert!(text_names.contains(&"search_media"));
}

#[test]
fn core_editing_tools_live_and_draft_sessions() {
    let dir = TempDirGuard::new("core-tools");
    let img1 = dir.path().join("sunset_beach.png");
    let img2 = dir.path().join("mountain_lake.png");
    let wav = dir.path().join("beat_120.wav");
    write_test_png(&img1, 320, 180, 220, 120, 60);
    write_test_png(&img2, 320, 180, 40, 140, 210);
    write_synthetic_120bpm_wav(&wav, 12);

    let host = SharedProjectHost::in_memory(Project::new("ToolTest")).expect("host");
    host.set_cache_dir(Some(dir.path().join("cache")));

    // list_looks returns all 8 built-in film looks
    let looks = first_json(&execute_tool(&host, None, "list_looks", &json!({})));
    assert_eq!(looks["looks"].as_array().unwrap().len(), 8);

    // import_media imports images + wav
    let imported = first_json(&execute_tool(
        &host,
        None,
        "import_media",
        &json!({
            "paths": [
                img1.to_str().unwrap(),
                img2.to_str().unwrap(),
                wav.to_str().unwrap()
            ]
        }),
    ));
    assert_eq!(imported["imported"].as_array().unwrap().len(), 3);

    // list_media
    let media = first_json(&execute_tool(&host, None, "list_media", &json!({})));
    let assets = media["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 3);
    let img1_id = assets
        .iter()
        .find(|a| a["name"] == "sunset_beach.png")
        .unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let img2_id = assets
        .iter()
        .find(|a| a["name"] == "mountain_lake.png")
        .unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let wav_id = assets
        .iter()
        .find(|a| a["name"] == "beat_120.wav")
        .unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_string();

    // note_media must NOT touch ProjectHistory revision
    let rev_before_note = host.state().history.current_revision();
    let _ = first_json(&execute_tool(
        &host,
        None,
        "note_media",
        &json!({
            "asset_id": img1_id,
            "notes": "海边夕阳温暖金色光线，构图稳定。"
        }),
    ));
    assert_eq!(host.state().history.current_revision(), rev_before_note);

    // list_media returns saved notes, search_media finds it via CJK
    let media2 = first_json(&execute_tool(&host, None, "list_media", &json!({})));
    let note_val = media2["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["asset_id"] == img1_id)
        .unwrap()["notes"]
        .as_str()
        .unwrap();
    assert!(note_val.contains("海边夕阳"));

    let search = first_json(&execute_tool(
        &host,
        None,
        "search_media",
        &json!({ "query": "海边 夕阳" }),
    ));
    assert_eq!(search["matches"].as_array().unwrap().len(), 1);
    assert_eq!(search["matches"][0]["asset_id"], img1_id);

    // add_clip, split_clip, trim_clip, move_clip, set_grade, set_transform, set_transition, add_title, add_solid
    let c1 = first_json(&execute_tool(
        &host,
        None,
        "add_clip",
        &json!({ "asset_id": img1_id, "start": 0.0, "duration": 4.0, "track": "V1" }),
    ));
    let clip1_id = c1["primary_clip_id"].as_str().unwrap().to_string();

    let c2 = first_json(&execute_tool(
        &host,
        None,
        "add_clip",
        &json!({ "asset_id": img2_id, "start": 4.0, "duration": 4.0, "track": "V1" }),
    ));
    let clip2_id = c2["primary_clip_id"].as_str().unwrap().to_string();

    let split = first_json(&execute_tool(
        &host,
        None,
        "split_clip",
        &json!({ "clip_id": clip1_id, "at": 2.0 }),
    ));
    let right_id = split["new_clip_ids"][0].as_str().unwrap().to_string();

    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_grade",
        &json!({ "clip_ids": [clip1_id, right_id], "look": "Warm film", "exposure": 0.25 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_transform",
        &json!({ "clip_id": clip1_id, "scale": 1.2, "x": 0.05, "y": -0.05 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_transition",
        &json!({ "clip_id": clip2_id, "kind": "dissolve", "duration": 0.5 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "trim_clip",
        &json!({ "clip_id": clip2_id, "end": 7.0 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "move_clip",
        &json!({ "clip_id": clip2_id, "start": 4.5 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "add_title",
        &json!({ "text": "夏日海边", "start": 0.5, "duration": 2.5, "track": "V2", "size": 96.0 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "add_solid",
        &json!({ "start": 7.0, "duration": 1.0, "track": "V1", "r": 0.1, "g": 0.2, "b": 0.3, "a": 1.0 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "add_track",
        &json!({ "kind": "audio" }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_sequence",
        &json!({ "aspect": "9:16", "fps": 30 }),
    ));
    let marker = first_json(&execute_tool(
        &host,
        None,
        "set_marker",
        &json!({ "action": "add", "time": 2.0, "name": "Beat 1", "tint": "green" }),
    ));
    let marker_id = marker["marker_id"].as_str().unwrap().to_string();
    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_in_out",
        &json!({ "in": 1.0, "out": 5.0 }),
    ));

    // Audio clip + set_audio + set_speed
    let a1 = first_json(&execute_tool(
        &host,
        None,
        "add_clip",
        &json!({ "asset_id": wav_id, "start": 0.0, "duration": 6.0, "track": "A1" }),
    ));
    let audio_clip_id = a1["primary_clip_id"].as_str().unwrap().to_string();
    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_audio",
        &json!({ "clip_id": audio_clip_id, "gain_db": -6.0, "fade_in": 0.5, "fade_out": 1.0 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_speed",
        &json!({ "clip_id": audio_clip_id, "speed": 2.0 }),
    ));

    // Delete with ripple
    let _ = first_json(&execute_tool(
        &host,
        None,
        "delete_clips",
        &json!({ "clip_ids": [right_id], "ripple": true }),
    ));

    // Remove marker
    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_marker",
        &json!({ "action": "remove", "marker_id": marker_id }),
    ));

    // get_project reflects sequence 1080x1920, in/out, tracks, clips
    let proj_json = first_json(&execute_tool(&host, None, "get_project", &json!({})));
    assert_eq!(proj_json["sequence"]["width"], 1080);
    assert_eq!(proj_json["sequence"]["height"], 1920);
    assert_eq!(proj_json["sequence"]["in_s"], 1.0);
    assert_eq!(proj_json["sequence"]["out_s"], 5.0);
    assert!(proj_json["markers"].as_array().unwrap().is_empty());

    // history undo/redo on live timeline
    let undo_res = first_json(&execute_tool(&host, None, "history", &json!({ "action": "undo" })));
    assert_eq!(undo_res["performed"], true);
    let proj_after_undo = first_json(&execute_tool(&host, None, "get_project", &json!({})));
    assert_eq!(proj_after_undo["markers"].as_array().unwrap().len(), 1);
    let redo_res = first_json(&execute_tool(&host, None, "history", &json!({ "action": "redo" })));
    assert_eq!(redo_res["performed"], true);

    // analyze_media on music wav returns BPM around 120
    let music_analysis = first_json(&execute_tool(
        &host,
        None,
        "analyze_media",
        &json!({ "asset_id": wav_id }),
    ));
    let bpm = music_analysis["bpm"].as_f64().expect("bpm");
    assert!((bpm - 120.0).abs() < 3.0, "expected ~120 BPM, got {bpm}");

    // Draft session via tools: auto_edit + add_title inside draft does NOT modify live until commit_draft!
    let live_undo_before_draft = host.state().history.undo_len();
    let live_clips_before_draft = host.project_snapshot().clips.len();

    let draft_begin = first_json(&execute_tool(&host, None, "begin_draft", &json!({})));
    let draft_tok = draft_begin["draft_token"].as_str().unwrap().to_string();

    let auto_res = first_json(&execute_tool(
        &host,
        Some(&draft_tok),
        "auto_edit",
        &json!({ "request": "做个6秒竖屏暖色胶片视频，用所有素材，加标题「海风」" }),
    ));
    assert!(auto_res["shot_count"].as_u64().unwrap() >= 2);
    assert_eq!(auto_res["has_title"], true);

    let _ = first_json(&execute_tool(
        &host,
        Some(&draft_tok),
        "add_solid",
        &json!({ "start": 0.0, "duration": 1.0, "track": "V3" }),
    ));

    // Live project is STILL unchanged!
    assert_eq!(host.project_snapshot().clips.len(), live_clips_before_draft);
    assert_eq!(host.state().history.undo_len(), live_undo_before_draft);

    // Commit draft -> exactly 1 Undo step added to live
    let commit = first_json(&execute_tool(
        &host,
        None,
        "commit_draft",
        &json!({ "token": draft_tok, "label": "AI Magic Draft" }),
    ));
    assert_eq!(commit["changed"], true);
    assert_eq!(host.state().history.undo_len(), live_undo_before_draft + 1);
}

#[test]
fn look_at_media_get_frame_and_export_produce_valid_outputs() {
    let dir = TempDirGuard::new("media-visual");
    let img = dir.path().join("scene.png");
    let wav = dir.path().join("music.wav");
    write_test_png(&img, 640, 360, 200, 90, 50);
    write_synthetic_120bpm_wav(&wav, 8);

    let host = SharedProjectHost::in_memory(Project::new("VisualTest")).expect("host");
    host.set_cache_dir(Some(dir.path().join("cache")));
    host.set_decode_backend(DecodeBackend::Software);

    let mut paths = vec![img.to_str().unwrap().to_string(), wav.to_str().unwrap().to_string()];
    let video_fixture = test_fixture_video();
    let has_video = video_fixture.exists();
    if has_video {
        paths.push(video_fixture.to_str().unwrap().to_string());
    }

    let _ = first_json(&execute_tool(
        &host,
        None,
        "import_media",
        &json!({ "paths": paths }),
    ));
    let media = first_json(&execute_tool(&host, None, "list_media", &json!({})));
    let assets = media["assets"].as_array().unwrap();
    let img_id = assets
        .iter()
        .find(|a| a["name"] == "scene.png")
        .unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let wav_id = assets
        .iter()
        .find(|a| a["name"] == "music.wav")
        .unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_string();

    // look_at_media on image returns valid base64 JPEG
    let look_img = execute_tool(&host, None, "look_at_media", &json!({ "asset_id": img_id }));
    assert!(!look_img.is_error, "look_at_media image error: {:?}", look_img.content);
    let b64 = look_img
        .content
        .iter()
        .find_map(|c| match c {
            ToolContent::Image { base64, mime_type } => {
                assert_eq!(mime_type, "image/jpeg");
                Some(base64.as_str())
            }
            _ => None,
        })
        .expect("expected jpeg image content");
    let jpeg_bytes = decode_base64_for_test(b64);
    assert!(jpeg_bytes.len() > 100);
    assert_eq!(&jpeg_bytes[..2], &[0xFF, 0xD8]);

    // If real 4K fixture exists, test look_at_media + analyze_media + detach_audio on video!
    if has_video {
        let vid_id = assets
            .iter()
            .find(|a| a["name"] == "4k_h264_30.mp4")
            .unwrap()["asset_id"]
            .as_str()
            .unwrap()
            .to_string();
        let look_vid = execute_tool(
            &host,
            None,
            "look_at_media",
            &json!({ "asset_id": vid_id, "frames": 4 }),
        );
        assert!(!look_vid.is_error, "look_at_media video error: {:?}", look_vid.content);
        let meta = first_json(&look_vid);
        assert_eq!(meta["times"].as_array().unwrap().len(), 4);
        let vid_b64 = look_vid
            .content
            .iter()
            .find_map(|c| match c {
                ToolContent::Image { base64, .. } => Some(base64.as_str()),
                _ => None,
            })
            .expect("video contact sheet jpeg");
        let vid_jpeg = decode_base64_for_test(vid_b64);
        assert_eq!(&vid_jpeg[..2], &[0xFF, 0xD8]);

        let vid_analysis = first_json(&execute_tool(
            &host,
            None,
            "analyze_media",
            &json!({ "asset_id": vid_id, "moment_length": 1.5 }),
        ));
        assert!(!vid_analysis["moments"].as_array().unwrap().is_empty());

        let added_vid = first_json(&execute_tool(
            &host,
            None,
            "add_clip",
            &json!({ "asset_id": vid_id, "start": 0.0, "duration": 2.0 }),
        ));
        let vid_clip_id = added_vid["primary_clip_id"].as_str().unwrap().to_string();
        if added_vid["clip_ids"].as_array().unwrap().len() == 2 {
            let detached = first_json(&execute_tool(
                &host,
                None,
                "detach_audio",
                &json!({ "clip_id": vid_clip_id }),
            ));
            assert!(detached["audio_clip_id"].as_str().is_some());
        }
    } else {
        let _ = first_json(&execute_tool(
            &host,
            None,
            "add_clip",
            &json!({ "asset_id": img_id, "start": 0.0, "duration": 2.0 }),
        ));
    }

    // Add title & audio clip
    let _ = first_json(&execute_tool(
        &host,
        None,
        "add_title",
        &json!({ "text": "Hello CollieCut", "start": 0.0, "duration": 2.0 }),
    ));
    let _ = first_json(&execute_tool(
        &host,
        None,
        "add_clip",
        &json!({ "asset_id": wav_id, "start": 0.0, "duration": 2.0, "track": "A2" }),
    ));

    // get_frame renders actual timeline frame via headless GpuCompositor
    let frame_res = execute_tool(&host, None, "get_frame", &json!({ "time": 0.5 }));
    assert!(!frame_res.is_error, "get_frame error: {:?}", frame_res.content);
    let frame_meta = first_json(&frame_res);
    assert!(frame_meta["width"].as_u64().unwrap() <= 640);
    assert!(frame_meta["height"].as_u64().unwrap() <= 640);
    let frame_b64 = frame_res
        .content
        .iter()
        .find_map(|c| match c {
            ToolContent::Image { base64, mime_type } => {
                assert_eq!(mime_type, "image/jpeg");
                Some(base64.as_str())
            }
            _ => None,
        })
        .expect("expected frame jpeg");
    let frame_jpeg = decode_base64_for_test(frame_b64);
    assert!(frame_jpeg.len() > 200);
    assert_eq!(&frame_jpeg[..2], &[0xFF, 0xD8]);

    // export_video (WAV export for fast deterministic test)
    let out_wav = dir.path().join("exported.wav");
    let exp = first_json(&execute_tool(
        &host,
        None,
        "export_video",
        &json!({
            "output_path": out_wav.to_str().unwrap(),
            "codec": "wav",
            "quality": "web"
        }),
    ));
    assert!(exp["output_bytes"].as_u64().unwrap() > 1000);
    assert!(out_wav.exists());
}

#[test]
fn error_handling_resets_and_directory_import_dedup() {
    let dir = TempDirGuard::new("edge-cases");
    let sub = dir.path().join("media_folder");
    fs::create_dir_all(&sub).unwrap();
    let img = sub.join("alpha.png");
    write_test_png(&img, 160, 90, 80, 160, 200);

    let host = SharedProjectHost::in_memory(Project::new("EdgeTest")).expect("host");

    // Unknown tool & unknown draft token return is_error = true cleanly
    let unknown = execute_tool(&host, None, "does_not_exist", &json!({}));
    assert!(unknown.is_error);

    let bad_draft = execute_tool(&host, Some("missing-draft"), "get_project", &json!({}));
    assert!(bad_draft.is_error);

    // Invalid odd sequence dimensions & unknown look rejected cleanly
    assert!(
        execute_tool(&host, None, "set_sequence", &json!({ "width": 1921 })).is_error
    );

    // Import directory, then import same directory again -> deduplicated!
    let imp1 = first_json(&execute_tool(
        &host,
        None,
        "import_media",
        &json!({ "paths": [sub.to_str().unwrap()] }),
    ));
    assert_eq!(imp1["imported"].as_array().unwrap().len(), 1);
    let asset_id = imp1["imported"][0]["asset_id"].as_str().unwrap().to_string();

    let imp2 = first_json(&execute_tool(
        &host,
        None,
        "import_media",
        &json!({ "paths": [sub.to_str().unwrap()] }),
    ));
    assert_eq!(imp2["imported"].as_array().unwrap().len(), 0);
    assert_eq!(imp2["existing"].as_array().unwrap().len(), 1);

    // Add clip, test invalid look, valid grade + reset, transform + reset, transition + none, set_in_out clear
    let added = first_json(&execute_tool(
        &host,
        None,
        "add_clip",
        &json!({ "asset_id": asset_id, "start": 0.0, "duration": 3.0 }),
    ));
    let cid = added["primary_clip_id"].as_str().unwrap().to_string();

    assert!(
        execute_tool(
            &host,
            None,
            "set_grade",
            &json!({ "clip_ids": [cid], "look": "nonexistent_lut" }),
        )
        .is_error
    );

    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_grade",
        &json!({ "clip_ids": [cid], "look": "mono", "exposure": 0.5, "contrast": 1.2, "saturation": 0.8 }),
    ));
    assert!(host.project_snapshot().clips[0].grade.is_some());

    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_grade",
        &json!({ "clip_ids": [cid], "reset": true }),
    ));
    assert!(host.project_snapshot().clips[0].grade.is_none());

    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_transform",
        &json!({ "clip_id": cid, "scale": 1.5, "x": 0.1, "y": 0.2 }),
    ));
    assert!(host.project_snapshot().clips[0].transform.is_some());

    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_transform",
        &json!({ "clip_id": cid, "reset": true }),
    ));
    assert!(host.project_snapshot().clips[0].transform.is_none());

    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_transition",
        &json!({ "clip_id": cid, "kind": "dissolve", "duration": 0.4 }),
    ));
    assert!(host.project_snapshot().clips[0].transition_in.is_some());

    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_transition",
        &json!({ "clip_id": cid, "kind": "none" }),
    ));
    assert!(host.project_snapshot().clips[0].transition_in.is_none());

    let _ = first_json(&execute_tool(
        &host,
        None,
        "set_in_out",
        &json!({ "in": 0.5, "out": 2.5 }),
    ));
    let cleared = first_json(&execute_tool(
        &host,
        None,
        "set_in_out",
        &json!({ "clear": true }),
    ));
    assert!(cleared["in_s"].is_null());
    assert!(cleared["out_s"].is_null());

    // Name-based search_media returns saved notes too
    let _ = first_json(&execute_tool(
        &host,
        None,
        "note_media",
        &json!({ "asset_id": asset_id, "notes": "Blue studio backdrop" }),
    ));
    let by_name = first_json(&execute_tool(
        &host,
        None,
        "search_media",
        &json!({ "query": "alpha" }),
    ));
    assert_eq!(by_name["matches"].as_array().unwrap().len(), 1);
    assert_eq!(by_name["matches"][0]["matched_in"], "name");
    assert_eq!(by_name["matches"][0]["notes"], "Blue studio backdrop");
}

#[test]
fn notes_fts5_integrity_like_wildcards_and_unicode_case_expansion() {
    let dir = TempDirGuard::new("notes-hardening");
    let db_path = dir.path().join("notes.sqlite");
    let f1 = dir.path().join("wildcards.png");
    let f2 = dir.path().join("istanbul.png");
    write_test_png(&f1, 32, 32, 10, 20, 30);
    write_test_png(&f2, 32, 32, 40, 50, 60);

    let store = MediaNotesStore::open(&db_path).expect("open store");

    // Insert -> integrity-check
    store
        .upsert_note(
            f1.to_str().unwrap(),
            "wildcards.png",
            "Exposure 100% locked; tag a_b and path C:\\clips\\take1.",
        )
        .expect("insert f1");
    store.verify_fts_integrity().expect("integrity after insert");

    // ON CONFLICT update -> integrity-check
    store
        .upsert_note(
            f1.to_str().unwrap(),
            "wildcards.png",
            "Updated: 100% sharp; marker a_b; backslash \\ preserved.",
        )
        .expect("update f1");
    store.verify_fts_integrity().expect("integrity after upsert");

    // Unicode 'İ' (U+0130) expands from 1 char to 2 chars on to_lowercase();
    // repeated 'İ' pushes byte_pos / lower_src char count past source.chars().count()!
    let repeated_i = "İ".repeat(40);
    let unicode_note = format!("{repeated_i}海边尾标");
    store
        .upsert_note(f2.to_str().unwrap(), "istanbul.png", &unicode_note)
        .expect("insert unicode note");
    store.verify_fts_integrity().expect("integrity after unicode insert");

    let uni_hits = store
        .search_notes("海边尾标", 10)
        .expect("unicode snippet search must not panic");
    assert_eq!(uni_hits.len(), 1);
    assert_eq!(uni_hits[0].name, "istanbul.png");

    // LIKE wildcard characters must match literally, NOT as SQL wildcards
    let pct_hits = store.search_notes("100%", 10).expect("100% search");
    assert_eq!(pct_hits.len(), 1);
    assert_eq!(pct_hits[0].name, "wildcards.png");

    let under_hits = store.search_notes("a_b", 10).expect("a_b search");
    assert_eq!(under_hits.len(), 1);
    assert_eq!(under_hits[0].name, "wildcards.png");

    let slash_hits = store.search_notes("\\", 10).expect("backslash search");
    assert_eq!(slash_hits.len(), 1);
    assert_eq!(slash_hits[0].name, "wildcards.png");

    // Verify "100%" does NOT match a note containing only "1000"
    let f3 = dir.path().join("other.png");
    write_test_png(&f3, 32, 32, 70, 80, 90);
    store
        .upsert_note(f3.to_str().unwrap(), "other.png", "Frame rate 1000 and axby")
        .expect("insert f3");
    assert_eq!(store.search_notes("100%", 10).unwrap().len(), 1);
    assert_eq!(store.search_notes("a_b", 10).unwrap().len(), 1);

    // Delete -> integrity-check
    assert!(store.delete_note(f1.to_str().unwrap()).unwrap());
    store.verify_fts_integrity().expect("integrity after delete");
}

#[test]
fn rejects_negative_overflow_locked_track_noop_undo_and_stale_draft_tokens() {
    let dir = TempDirGuard::new("validation-hardening");
    let wav = dir.path().join("tone.wav");
    write_synthetic_120bpm_wav(&wav, 7);

    let host = SharedProjectHost::in_memory(Project::new("Validation")).expect("host");
    let imp = first_json(&execute_tool(
        &host,
        None,
        "import_media",
        &json!({ "paths": [wav.to_str().unwrap()] }),
    ));
    let wav_id = imp["imported"][0]["asset_id"].as_str().unwrap().to_string();

    // Negative & 1e20 overflow rejections
    assert!(execute_tool(&host, None, "add_title", &json!({ "text": "x", "start": -1.0 })).is_error);
    assert!(execute_tool(&host, None, "add_title", &json!({ "text": "x", "start": 1e20 })).is_error);
    assert!(execute_tool(&host, None, "add_title", &json!({ "text": "x", "duration": 1e-12 })).is_error);
    assert!(execute_tool(&host, None, "add_solid", &json!({ "start": -0.5 })).is_error);
    assert!(execute_tool(&host, None, "add_solid", &json!({ "duration": 1e-12 })).is_error);
    assert!(execute_tool(&host, None, "add_clip", &json!({ "asset_id": wav_id, "start": -1.0 })).is_error);
    assert!(execute_tool(&host, None, "add_clip", &json!({ "asset_id": wav_id, "source_start": -0.5 })).is_error);
    assert!(execute_tool(&host, None, "add_clip", &json!({ "asset_id": wav_id, "duration": 1e20 })).is_error);
    assert!(execute_tool(&host, None, "set_in_out", &json!({ "in": -1.0 })).is_error);
    assert!(execute_tool(&host, None, "set_in_out", &json!({ "out": 1e20 })).is_error);
    assert!(execute_tool(&host, None, "set_marker", &json!({ "action": "add", "time": -2.0 })).is_error);
    assert!(execute_tool(&host, None, "get_frame", &json!({ "time": -1.0 })).is_error);
    assert!(execute_tool(&host, None, "export_video", &json!({ "output_path": "   " })).is_error);

    // Add a solid and audio clip to test transform/grade/speed/fade validation
    let solid = first_json(&execute_tool(
        &host,
        None,
        "add_solid",
        &json!({ "start": 0.0, "duration": 3.0, "track": "V1" }),
    ));
    let solid_id = solid["clip_id"].as_str().unwrap().to_string();

    let audio = first_json(&execute_tool(
        &host,
        None,
        "add_clip",
        &json!({ "asset_id": wav_id, "start": 0.0, "duration": 4.0, "track": "A1" }),
    ));
    let audio_id = audio["primary_clip_id"].as_str().unwrap().to_string();

    assert!(execute_tool(&host, None, "move_clip", &json!({ "clip_id": solid_id, "start": -1.0 })).is_error);
    assert!(execute_tool(&host, None, "trim_clip", &json!({ "clip_id": solid_id, "start": -0.1 })).is_error);
    assert!(execute_tool(&host, None, "split_clip", &json!({ "clip_id": solid_id, "at": -0.5 })).is_error);
    assert!(execute_tool(&host, None, "set_audio", &json!({ "clip_id": audio_id, "fade_in": -0.2 })).is_error);
    assert!(execute_tool(&host, None, "set_audio", &json!({ "clip_id": audio_id, "fade_out": 1e20 })).is_error);
    assert!(execute_tool(&host, None, "set_transform", &json!({ "clip_id": solid_id })).is_error);
    assert!(execute_tool(&host, None, "set_transform", &json!({ "clip_id": solid_id, "scale": 0.0 })).is_error);
    assert!(execute_tool(&host, None, "set_transform", &json!({ "clip_id": solid_id, "scale": -1.0 })).is_error);
    assert!(execute_tool(&host, None, "set_grade", &json!({ "clip_ids": [solid_id] })).is_error);
    assert!(execute_tool(&host, None, "set_grade", &json!({ "clip_ids": [solid_id], "contrast": -0.1 })).is_error);
    assert!(execute_tool(&host, None, "set_grade", &json!({ "clip_ids": [solid_id], "saturation": -0.5 })).is_error);

    // No-op reset on already-default transform/grade must NOT push Undo steps
    let undo_before = host.state().history.undo_len();
    let t_noop = first_json(&execute_tool(
        &host,
        None,
        "set_transform",
        &json!({ "clip_id": solid_id, "reset": true }),
    ));
    assert_eq!(t_noop["changed"], false);
    let g_noop = first_json(&execute_tool(
        &host,
        None,
        "set_grade",
        &json!({ "clip_ids": [solid_id], "reset": true }),
    ));
    assert_eq!(g_noop["changed"], false);
    assert_eq!(host.state().history.undo_len(), undo_before);

    // Locked-track check in set_speed
    {
        let mut guard = host.state();
        let mut p = (**guard.history.current()).clone();
        p.audio_tracks[0].locked = true;
        guard.history.commit(p, "Lock A1");
    }
    let locked_speed = execute_tool(
        &host,
        None,
        "set_speed",
        &json!({ "clip_id": audio_id, "speed": 2.0 }),
    );
    assert!(locked_speed.is_error);

    // Nonexistent and discarded draft_token mutations must fail and leave live_history untouched
    let live_rev = host.state().history.current_revision();
    let live_clips = host.project_snapshot().clips.len();

    assert!(
        execute_tool(
            &host,
            Some("never-existed"),
            "add_title",
            &json!({ "text": "Ghost" }),
        )
        .is_error
    );

    let tok = host.begin_draft(Some("ephemeral-draft".into()));
    assert!(host.discard_draft(&tok));
    assert!(
        execute_tool(
            &host,
            Some(&tok),
            "add_title",
            &json!({ "text": "After discard" }),
        )
        .is_error
    );
    assert_eq!(host.state().history.current_revision(), live_rev);
    assert_eq!(host.project_snapshot().clips.len(), live_clips);
}

#[test]
fn mcp_get_review_pins_returns_sorted_pins_active_clips_and_filter() {
    let mut proj = Project::new("Review Pins Test");
    proj.fps = project_model::time::FrameRate { num: 30, den: 1 };
    let host = SharedProjectHost::in_memory(proj).expect("host");

    // Place a solid clip on V1 [0.0s, 4.0s] and a title clip on V2 [1.0s, 3.0s]
    let solid = first_json(&execute_tool(
        &host,
        None,
        "add_solid",
        &json!({ "start": 0.0, "duration": 4.0, "track": "V1", "color": "#1E293B" }),
    ));
    let solid_id = solid["clip_id"].as_str().expect("solid clip_id").to_string();

    let title = first_json(&execute_tool(
        &host,
        None,
        "add_title",
        &json!({ "text": "Hero Title", "start": 1.0, "duration": 2.0, "track": "V2" }),
    ));
    let title_id = title["clip_id"].as_str().expect("title clip_id").to_string();

    // Add markers out of chronological order: Green (resolved) at 2.5s, Red (open) at 1.5s, Yellow (open) at 0.5s
    let _m_green = first_json(&execute_tool(
        &host,
        None,
        "set_marker",
        &json!({ "action": "add", "time": 2.5, "name": "Already fixed", "tint": "green" }),
    ));
    let _m_red = first_json(&execute_tool(
        &host,
        None,
        "set_marker",
        &json!({ "action": "add", "time": 1.5, "name": "Tighten cut 0.5s", "tint": "red" }),
    ));
    let _m_yellow = first_json(&execute_tool(
        &host,
        None,
        "set_marker",
        &json!({ "action": "add", "time": 0.5, "name": "Check framing", "tint": "yellow" }),
    ));

    // Default call: include_resolved = true, render_snapshots = false
    let all_res = execute_tool(&host, None, "get_review_pins", &json!({}));
    assert!(!all_res.is_error, "get_review_pins failed: {:?}", all_res.content);
    let all_json = first_json(&all_res);
    assert_eq!(all_json["count"], 3);
    assert_eq!(all_json["open_count"], 2);
    assert_eq!(all_json["resolved_count"], 1);

    let pins = all_json["pins"].as_array().expect("pins array");
    assert_eq!(pins.len(), 3);
    // Sorted chronologically: 0.5s (15), 1.5s (45), 2.5s (75)
    assert_eq!(pins[0]["time_us"], 500_000);
    assert_eq!(pins[0]["timecode"], "00:00:00:15");
    assert_eq!(pins[0]["frame_index"], 15);
    assert_eq!(pins[0]["note"], "Check framing");
    assert_eq!(pins[0]["tint"], "yellow");
    assert_eq!(pins[0]["resolved"], false);
    assert!(pins[0].get("snapshot_path").is_none());

    // At 1.5s, both V1 solid and V2 title overlap
    assert_eq!(pins[1]["time_us"], 1_500_000);
    assert_eq!(pins[1]["timecode"], "00:00:01:15");
    assert_eq!(pins[1]["frame_index"], 45);
    assert_eq!(pins[1]["note"], "Tighten cut 0.5s");
    assert_eq!(pins[1]["tint"], "red");
    assert_eq!(pins[1]["resolved"], false);
    let active_15 = pins[1]["active_clips"].as_array().expect("active_clips");
    assert_eq!(active_15.len(), 2);
    assert!(
        active_15
            .iter()
            .any(|c| c["clip_id"] == solid_id && c["track"] == "V1" && c["clip_name"].is_string()),
        "expected V1 solid in active_clips: {active_15:?}"
    );
    assert!(
        active_15
            .iter()
            .any(|c| c["clip_id"] == title_id && c["track"] == "V2" && c["clip_name"].is_string()),
        "expected V2 title in active_clips: {active_15:?}"
    );

    // At 2.5s, green marker is marked resolved = true
    assert_eq!(pins[2]["time_us"], 2_500_000);
    assert_eq!(pins[2]["timecode"], "00:00:02:15");
    assert_eq!(pins[2]["frame_index"], 75);
    assert_eq!(pins[2]["tint"], "green");
    assert_eq!(pins[2]["resolved"], true);

    // Filter out resolved pins
    let open_res = execute_tool(
        &host,
        None,
        "get_review_pins",
        &json!({ "include_resolved": false }),
    );
    assert!(!open_res.is_error, "get_review_pins open filter failed: {:?}", open_res.content);
    let open_json = first_json(&open_res);
    assert_eq!(open_json["count"], 2);
    assert_eq!(open_json["open_count"], 2);
    assert_eq!(open_json["resolved_count"], 1);
    let open_pins = open_json["pins"].as_array().expect("open pins array");
    assert_eq!(open_pins.len(), 2);
    assert!(open_pins.iter().all(|p| p["resolved"] == false));

    // render_snapshots: true must never error or mutate project even when project_path is unsaved
    let snap_dir = TempDirGuard::new("review-pins-snaps");
    host.set_cache_dir(Some(snap_dir.path.clone()));
    let rev_before = host.state().history.current_revision();
    let snap_res = execute_tool(
        &host,
        None,
        "get_review_pins",
        &json!({ "include_resolved": false, "render_snapshots": true }),
    );
    assert!(!snap_res.is_error, "get_review_pins with render_snapshots failed: {:?}", snap_res.content);
    assert_eq!(host.state().history.current_revision(), rev_before);
    let snap_json = first_json(&snap_res);
    let snap_pins = snap_json["pins"].as_array().expect("snap pins array");
    assert_eq!(snap_pins.len(), 2);
    for p in snap_pins {
        if let Some(sp) = p.get("snapshot_path").and_then(|v| v.as_str()) {
            let bytes = std::fs::read(sp).expect("snapshot file readable");
            assert!(bytes.len() > 2 && bytes[0] == 0xFF && bytes[1] == 0xD8, "expected valid JPEG snapshot at {sp}");
        }
    }
}

#[test]
fn mcp_get_review_pins_black_gap_never_attaches_unrelated_clip_snapshot() {
    let dir = TempDirGuard::new("review-pins-gap-snapshot");
    let red_path = dir.path.join("red_clip.png");
    image::RgbImage::from_pixel(160, 90, image::Rgb([240, 10, 10]))
        .save(&red_path)
        .expect("save red png");
    let blue_path = dir.path.join("blue_clip.png");
    image::RgbImage::from_pixel(160, 90, image::Rgb([10, 10, 240]))
        .save(&blue_path)
        .expect("save blue png");

    let mut proj = Project::new("Black Gap Pin Test");
    proj.width = 320;
    proj.height = 180;
    proj.fps = project_model::time::FrameRate { num: 30, den: 1 };
    let v1_id = proj.video_tracks[0].id.clone();

    let red_aid = project_model::AssetId::from("asset-red-gap".to_string());
    proj.assets.push(project_model::MediaAsset {
        id: red_aid.clone(),
        path: red_path.to_string_lossy().to_string(),
        relative_path: None,
        name: "red_clip.png".to_string(),
        kind: project_model::MediaKind::Image,
        duration_us: project_model::time::MICROS_PER_SEC,
        width: 160,
        height: 90,
        fps: project_model::time::FrameRate { num: 30, den: 1 },
        has_audio: false,
    });

    let blue_aid = project_model::AssetId::from("asset-blue-gap".to_string());
    proj.assets.push(project_model::MediaAsset {
        id: blue_aid.clone(),
        path: blue_path.to_string_lossy().to_string(),
        relative_path: None,
        name: "blue_clip.png".to_string(),
        kind: project_model::MediaKind::Image,
        duration_us: project_model::time::MICROS_PER_SEC,
        width: 160,
        height: 90,
        fps: project_model::time::FrameRate { num: 30, den: 1 },
        has_audio: false,
    });

    // Clip 1: red [0s, 1s], black gap [1s, 3s], Clip 2: blue [3s, 4s]
    proj.clips.push(project_model::Clip::new(
        v1_id.clone(),
        project_model::ClipKind::Image,
        Some(red_aid),
        0,
        project_model::time::MICROS_PER_SEC,
    ));

    proj.clips.push(project_model::Clip::new(
        v1_id,
        project_model::ClipKind::Image,
        Some(blue_aid),
        3 * project_model::time::MICROS_PER_SEC,
        project_model::time::MICROS_PER_SEC,
    ));

    let host = SharedProjectHost::in_memory(proj).expect("host");
    host.set_cache_dir(Some(dir.path.clone()));

    // Pin in the black gap at 2.0s and at exact timeline end at 4.0s
    let _ = execute_tool(
        &host,
        None,
        "set_marker",
        &json!({ "action": "add", "time": 2.0, "name": "Black gap check", "tint": "red" }),
    );
    let _ = execute_tool(
        &host,
        None,
        "set_marker",
        &json!({ "action": "add", "time": 4.0, "name": "Final frame check", "tint": "yellow" }),
    );

    let res = execute_tool(
        &host,
        None,
        "get_review_pins",
        &json!({ "render_snapshots": true }),
    );
    assert!(!res.is_error, "get_review_pins failed: {:?}", res.content);
    let payload = first_json(&res);
    let pins = payload["pins"].as_array().expect("pins array");
    assert_eq!(pins.len(), 2);

    // Pin 0: 2.0s black gap -> active_clips must be empty, and if a snapshot was rendered via GPU
    // it MUST be pure black (never red or blue from unrelated clips).
    let gap_pin = &pins[0];
    assert_eq!(gap_pin["time_us"], 2_000_000);
    assert!(
        gap_pin["active_clips"]
            .as_array()
            .expect("active_clips")
            .is_empty()
    );
    if let Some(sp) = gap_pin.get("snapshot_path").and_then(|v| v.as_str()) {
        let img = image::open(sp).expect("decode gap snapshot").to_rgb8();
        let center = img.get_pixel(img.width() / 2, img.height() / 2);
        let corner = img.get_pixel(4, 4);
        assert!(
            center[0] <= 16 && center[1] <= 16 && center[2] <= 16,
            "black gap pin snapshot must be black, never an unrelated clip (center={:?})",
            center.0
        );
        assert!(
            corner[0] <= 16 && corner[1] <= 16 && corner[2] <= 16,
            "black gap pin snapshot must be black at corner too (corner={:?})",
            corner.0
        );
    }

    // Pin 1: 4.0s exact timeline end -> active_clips contains blue clip, and rendered snapshot must be blue
    let end_pin = &pins[1];
    assert_eq!(end_pin["time_us"], 4_000_000);
    assert_eq!(
        end_pin["active_clips"]
            .as_array()
            .expect("active_clips")
            .len(),
        1
    );
    if let Some(sp) = end_pin.get("snapshot_path").and_then(|v| v.as_str()) {
        let img = image::open(sp).expect("decode end snapshot").to_rgb8();
        let center = img.get_pixel(img.width() / 2, img.height() / 2);
        assert!(
            center[2] > 180 && center[0] < 50 && center[1] < 50,
            "end-of-timeline pin snapshot should capture ending blue clip (center={:?})",
            center.0
        );
    }
}
