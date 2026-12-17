use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use mcp_server::{ENV_LIBRARY_DB, ENV_LIBRARY_DIR, McpHttpServer, SharedProjectHost};
use project_model::Project;
use serde_json::{Value, json};

struct LibraryEnvGuard {
    prev_db: Option<std::ffi::OsString>,
    prev_dir: Option<std::ffi::OsString>,
}

impl LibraryEnvGuard {
    fn set(db_path: &Path, lib_dir: &Path) -> Self {
        let prev_db = std::env::var_os(ENV_LIBRARY_DB);
        let prev_dir = std::env::var_os(ENV_LIBRARY_DIR);
        unsafe {
            std::env::set_var(ENV_LIBRARY_DB, db_path);
            std::env::set_var(ENV_LIBRARY_DIR, lib_dir);
        }
        Self { prev_db, prev_dir }
    }
}

impl Drop for LibraryEnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev_db {
                Some(v) => std::env::set_var(ENV_LIBRARY_DB, v),
                None => std::env::remove_var(ENV_LIBRARY_DB),
            }
            match &self.prev_dir {
                Some(v) => std::env::set_var(ENV_LIBRARY_DIR, v),
                None => std::env::remove_var(ENV_LIBRARY_DIR),
            }
        }
    }
}

struct TempQaDir {
    path: PathBuf,
}

impl TempQaDir {
    fn new(prefix: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "{prefix}_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp QA dir");
        Self { path }
    }
}

impl Drop for TempQaDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_ffmpeg(args: &[&str]) {
    let out = Command::new("ffmpeg")
        .args(args)
        .output()
        .expect("ffmpeg must be installed and runnable");
    assert!(
        out.status.success(),
        "ffmpeg {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn generate_test_assets(dir: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
    let media_dir = dir.join("media");
    fs::create_dir_all(&media_dir).expect("create media dir");

    let clip_a = media_dir.join("clip_a.mp4");
    let clip_b = media_dir.join("clip_b.mp4");
    let bgm = media_dir.join("bgm.wav");
    let cube = dir.join("warm_test.cube");
    let srt_a = media_dir.join("clip_a.srt");

    // 3s 1280x720 30fps H.264/AAC MP4 with blue backdrop, moving orange rectangle, and 440Hz tone.
    run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "color=c=#1D4ED8:s=1280x720:r=30:d=3",
        "-f",
        "lavfi",
        "-i",
        "color=c=#F97316:s=260x260:r=30:d=3",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=3",
        "-filter_complex",
        "[0:v][1:v]overlay=x='100+250*t':y=220:shortest=1[v]",
        "-map",
        "[v]",
        "-map",
        "2:a",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-shortest",
        clip_a.to_str().unwrap(),
    ]);

    // 3s 1280x720 30fps H.264/AAC MP4 with teal backdrop, moving yellow rectangle, and 660Hz tone.
    run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "color=c=#0F766E:s=1280x720:r=30:d=3",
        "-f",
        "lavfi",
        "-i",
        "color=c=#FACC15:s=240x240:r=30:d=3",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=660:sample_rate=48000:duration=3",
        "-filter_complex",
        "[0:v][1:v]overlay=x='850-220*t':y=240:shortest=1[v]",
        "-map",
        "[v]",
        "-map",
        "2:a",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-shortest",
        clip_b.to_str().unwrap(),
    ]);

    // 3s stereo 48kHz WAV BGM track (220Hz tone).
    run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=220:sample_rate=48000:duration=3",
        "-ac",
        "2",
        "-ar",
        "48000",
        "-c:a",
        "pcm_s16le",
        bgm.to_str().unwrap(),
    ]);

    // 2x2x2 .cube 3D LUT file (slightly warm-tinted identity cube).
    fs::write(
        &cube,
        "TITLE \"QA Warm 2x2x2\"\nLUT_3D_SIZE 2\n\
         0.02 0.00 0.00\n\
         1.00 0.02 0.00\n\
         0.02 1.00 0.00\n\
         1.00 1.00 0.02\n\
         0.00 0.00 0.95\n\
         1.00 0.02 0.95\n\
         0.02 1.00 0.95\n\
         1.00 1.00 0.98\n",
    )
    .expect("write .cube LUT");

    // Sidecar .srt for clip_a with a >0.6s pause and a verbal filler so cut_silences exercises both.
    fs::write(
        &srt_a,
        "1\n00:00:00,100 --> 00:00:00,900\n大家好\n\n\
         2\n00:00:01,600 --> 00:00:01,850\n嗯\n\n\
         3\n00:00:02,000 --> 00:00:02,850\nCollieCut 电影感剪辑\n",
    )
    .expect("write sidecar .srt");

    (clip_a, clip_b, bgm, cube, srt_a)
}

fn post_json(url: &str, body: &Value) -> (u16, String) {
    match ureq::post(url)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
    {
        Ok(resp) => (resp.status(), resp.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(status, resp)) => {
            (status, resp.into_string().unwrap_or_default())
        }
        Err(err) => panic!("HTTP POST to {url} failed: {err}"),
    }
}

fn call_tool(
    url: &str,
    req_id: &mut u64,
    called: &mut HashSet<String>,
    name: &str,
    arguments: Value,
) -> (Value, Vec<Value>) {
    *req_id += 1;
    let id = *req_id;
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
        }
    });
    let (status, raw) = post_json(url, &payload);
    assert_eq!(status, 200, "HTTP status for tool '{name}' was {status}: {raw}");

    let rpc: Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("invalid JSON-RPC response for '{name}': {e}\n{raw}"));
    assert!(
        rpc.get("error").is_none(),
        "JSON-RPC protocol error for '{name}': {rpc}"
    );
    let result = &rpc["result"];
    assert_eq!(
        result["isError"], false,
        "tool '{name}' returned isError=true: {result}"
    );

    called.insert(name.to_string());

    let content = result["content"]
        .as_array()
        .expect("result.content array")
        .clone();
    let text_json = content
        .iter()
        .find(|item| item["type"] == "text")
        .and_then(|item| item["text"].as_str())
        .map(|txt| {
            serde_json::from_str::<Value>(txt).unwrap_or_else(|e| {
                panic!("tool '{name}' text payload is not valid JSON: {e}\n{txt}")
            })
        })
        .unwrap_or_else(|| panic!("tool '{name}' returned no text JSON item: {content:?}"));

    (text_json, content)
}

#[test]
fn functional_all_56_mcp_tools_e2e_over_http_with_real_media() {
    let qa_dir = TempQaDir::new("colliecut_qa_56_e2e");
    let _lib_env = LibraryEnvGuard::set(
        &qa_dir.path.join("asset_library.sqlite"),
        &qa_dir.path.join("default_library"),
    );
    let (clip_a_path, clip_b_path, bgm_path, cube_path, _srt_a_path) =
        generate_test_assets(&qa_dir.path);

    let host = SharedProjectHost::in_memory(Project::new("QA All 56 Tools E2E"))
        .expect("create in-memory SharedProjectHost");
    host.set_cache_dir(Some(qa_dir.path.join("cache")));

    let mut server = McpHttpServer::start(host.clone(), 0).expect("start McpHttpServer on 127.0.0.1:0");
    let mcp_url = server.endpoint_url();

    let mut req_id = 0u64;
    let mut called_tools: HashSet<String> = HashSet::new();

    // 1. JSON-RPC initialize with clientInfo.name = "claude-code"
    req_id += 1;
    let (status, init_raw) = post_json(
        &mcp_url,
        &json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "claude-code", "version": "2.0.0" }
            }
        }),
    );
    assert_eq!(status, 200);
    let init_resp: Value = serde_json::from_str(&init_raw).expect("initialize json");
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "colliecut");
    assert_eq!(host.last_client_name().as_deref(), Some("Claude"));

    // notifications/initialized -> 202
    let (notif_status, _) = post_json(
        &mcp_url,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    );
    assert_eq!(notif_status, 202);

    // 2. tools/list -> >= 56 tools with valid schemas
    req_id += 1;
    let (list_status, list_raw) = post_json(
        &mcp_url,
        &json!({ "jsonrpc": "2.0", "id": req_id, "method": "tools/list" }),
    );
    assert_eq!(list_status, 200);
    let list_resp: Value = serde_json::from_str(&list_raw).expect("tools/list json");
    let tools_arr = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert!(
        tools_arr.len() >= 74,
        "expected >= 74 tools, got {}",
        tools_arr.len()
    );
    let mut catalog_names = HashSet::new();
    for t in tools_arr {
        let name = t["name"].as_str().expect("tool name");
        assert!(!name.is_empty());
        assert!(!t["description"].as_str().unwrap_or("").is_empty(), "empty description for {name}");
        assert_eq!(t["inputSchema"]["type"], "object", "invalid schema type for {name}");
        assert!(t["inputSchema"]["properties"].is_object(), "missing schema properties for {name}");
        catalog_names.insert(name.to_string());
    }

    // 3. import_media (with folder + auto-SceneTags)
    let (imp, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "import_media",
        json!({
            "paths": [
                clip_a_path.to_string_lossy(),
                clip_b_path.to_string_lossy(),
            ],
            "folder": "A-Roll"
        }),
    );
    assert_eq!(imp["imported"].as_array().unwrap().len(), 2);
    let asset_a = imp["imported"][0]["asset_id"].as_str().unwrap().to_string();
    let asset_b = imp["imported"][1]["asset_id"].as_str().unwrap().to_string();

    // 4. download_media via file:// URI
    let bgm_uri = format!("file://{}", bgm_path.to_string_lossy());
    let (dl, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "download_media",
        json!({
            "url": bgm_uri,
            "folder": "Music"
        }),
    );
    assert_eq!(dl["imported"].as_array().unwrap().len(), 1);
    let asset_bgm = dl["imported"][0]["asset_id"].as_str().unwrap().to_string();

    // 5. list_media (verify 3 assets and auto-SceneTags populated)
    let (media_list, _) = call_tool(&mcp_url, &mut req_id, &mut called_tools, "list_media", json!({}));
    assert_eq!(media_list["count"], 3);
    let has_auto_note = media_list["assets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["asset_id"] == asset_a && a["notes"].as_str().is_some_and(|n| !n.is_empty()));
    assert!(has_auto_note, "expected auto-SceneTags note on clip_a: {media_list}");

    // 6. note_media (EN + ZH notes)
    let (noted, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "note_media",
        json!({
            "asset_id": asset_a,
            "notes": "Hero shot moving orange rectangle 橙色方块 电影感测试"
        }),
    );
    assert_eq!(noted["saved"], true);

    // 7. search_media (EN & ZH)
    let (search_en, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "search_media",
        json!({ "query": "orange" }),
    );
    assert!(search_en["count"].as_u64().unwrap() >= 1);
    let (search_zh, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "search_media",
        json!({ "query": "橙色" }),
    );
    assert!(search_zh["count"].as_u64().unwrap() >= 1);

    // 8. list_looks
    let (looks, _) = call_tool(&mcp_url, &mut req_id, &mut called_tools, "list_looks", json!({}));
    let looks_arr = looks["looks"].as_array().unwrap();
    assert_eq!(looks_arr.len(), 8);
    let chosen_look_id = looks_arr[0]["id"].as_str().unwrap().to_string();

    // 9. analyze_media (video + audio)
    let (ana_v, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "analyze_media",
        json!({ "asset_id": asset_a, "moment_length": 1.5 }),
    );
    assert!(ana_v["sample_count"].as_u64().unwrap() > 0);
    let (_ana_a, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "analyze_media",
        json!({ "asset_id": asset_bgm }),
    );

    // 10. look_at_media (returns JPEG contact sheet, plus 0.1 UV grid overlay)
    let (look_meta, look_content) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "look_at_media",
        json!({ "asset_id": asset_a, "frames": 3, "grid": true }),
    );
    assert_eq!(look_meta["times"].as_array().unwrap().len(), 3);
    assert_eq!(look_meta["grid"], true);
    assert!(
        look_content
            .iter()
            .any(|c| c["type"] == "image" && c["mimeType"] == "image/jpeg"),
        "expected JPEG contact sheet from look_at_media"
    );

    // 11. add_track (video + audio)
    let (tr_v, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "add_track",
        json!({ "kind": "video" }),
    );
    assert_eq!(tr_v["kind"], "video");
    let (tr_a, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "add_track",
        json!({ "kind": "audio" }),
    );
    assert_eq!(tr_a["kind"], "audio");

    // 12. add_clip (clip_a on V1, clip_b on V1, bgm on A2)
    let (c_a, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "add_clip",
        json!({ "asset_id": asset_a, "track": "V1", "start": 0.0 }),
    );
    let clip_a_id = c_a["primary_clip_id"].as_str().unwrap().to_string();

    let (c_b, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "add_clip",
        json!({ "asset_id": asset_b, "track": "V1", "start": 3.0 }),
    );
    let clip_b_id = c_b["primary_clip_id"].as_str().unwrap().to_string();

    let (c_bgm, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "add_clip",
        json!({ "asset_id": asset_bgm, "track": "A2", "start": 0.0 }),
    );
    let bgm_clip_id = c_bgm["primary_clip_id"].as_str().unwrap().to_string();

    // 13. add_title & 14. set_title_style
    let (title_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "add_title",
        json!({ "text": "Initial Title", "start": 0.0, "duration": 2.0, "track": "V2" }),
    );
    let title_id = title_res["clip_id"].as_str().unwrap().to_string();

    let (title_styled, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_title_style",
        json!({
            "clip_id": title_id,
            "text": "CollieCut QA Title",
            "bold": true,
            "size": 88.0,
            "color": "#FFD640",
            "x": 0.5,
            "y": 0.22
        }),
    );
    assert_eq!(title_styled["updated"], true);

    // 15. add_solid & 16. set_solid_color
    let (solid_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "add_solid",
        json!({ "start": 0.0, "duration": 1.0, "track": "V3", "r": 0.1, "g": 0.2, "b": 0.3 }),
    );
    let solid_id = solid_res["clip_id"].as_str().unwrap().to_string();

    let (solid_col, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_solid_color",
        json!({ "clip_id": solid_id, "color": "#2563EB" }),
    );
    assert_eq!(solid_col["clip_id"], solid_id);

    // 17. duplicate_clip
    let (dup, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "duplicate_clip",
        json!({ "clip_id": solid_id }),
    );
    let dup_solid_id = dup["created_clip_ids"][0].as_str().unwrap().to_string();

    // 18. move_clip
    let (moved, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "move_clip",
        json!({ "clip_id": dup_solid_id, "start": 1.2, "track": "V3" }),
    );
    assert!((moved["start"].as_f64().unwrap() - 1.2).abs() < 0.01);

    // 19. trim_clip
    let (trimmed, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "trim_clip",
        json!({ "clip_id": dup_solid_id, "start": 1.3, "end": 2.1 }),
    );
    assert!((trimmed["duration"].as_f64().unwrap() - 0.8).abs() < 0.01);

    // 20. split_clip
    let (split_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "split_clip",
        json!({ "clip_id": dup_solid_id, "at": 1.7 }),
    );
    let split_piece_id = split_res["new_clip_ids"][0].as_str().unwrap().to_string();

    // 21. delete_clips (remove the temporary solid clips on V3 so V1 stays visible)
    let (del_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "delete_clips",
        json!({ "clip_ids": [solid_id, dup_solid_id, split_piece_id], "ripple": false }),
    );
    assert_eq!(del_res["deleted_count"], 3);

    // 22. detach_audio on clip_b
    let (det, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "detach_audio",
        json!({ "clip_id": clip_b_id }),
    );
    assert!(!det["audio_clip_id"].as_str().unwrap().is_empty());

    // 23. set_speed on clip_b
    let (spd, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_speed",
        json!({ "clip_id": clip_b_id, "speed": 1.25 }),
    );
    assert!((spd["speed"].as_f64().unwrap() - 1.25).abs() < 0.01);

    // 24. set_speed_ramp on clip_a (apply hero_slowmo then reset so source timing stays clean)
    let (ramp, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_speed_ramp",
        json!({ "clip_id": clip_a_id, "preset": "hero_slowmo", "mid_speed": 0.5 }),
    );
    assert_eq!(ramp["has_speed_ramp"], true);
    let (ramp_clear, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_speed_ramp",
        json!({ "clip_id": clip_a_id, "preset": "none" }),
    );
    assert_eq!(ramp_clear["has_speed_ramp"], false);

    // 25. reverse_clip on clip_b
    let (rev, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "reverse_clip",
        json!({ "clip_id": clip_b_id }),
    );
    assert_eq!(rev["reversed"], true);

    // 26. freeze_frame on clip_b at 4.0s for 0.6s
    let (frz, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "freeze_frame",
        json!({ "clip_id": clip_b_id, "at": 4.0, "duration": 0.6 }),
    );
    assert!((frz["duration"].as_f64().unwrap() - 0.6).abs() < 0.01);

    // 27. set_transform with animated zoom
    let (xf, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_transform",
        json!({ "clip_id": clip_a_id, "scale": 1.15, "zoom_mode": "in_out", "zoom_smooth": true }),
    );
    assert_eq!(xf["transform"]["zoom"], "in_out");

    // 28. set_keyframes
    let (kf, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_keyframes",
        json!({
            "clip_id": clip_a_id,
            "channel": "opacity",
            "points": [
                { "time_s": 0.0, "value": 0.9, "easing": "ease_in_out" },
                { "time_s": 1.5, "value": 1.0, "easing": "linear" }
            ]
        }),
    );
    assert_eq!(kf["point_count"], 2);

    // 29. set_grade
    let (gr, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_grade",
        json!({
            "clip_ids": [clip_a_id, clip_b_id],
            "look": chosen_look_id,
            "exposure": 0.15,
            "contrast": 1.08,
            "saturation": 1.12
        }),
    );
    assert_eq!(gr["updated_clip_ids"].as_array().unwrap().len(), 2);

    // 30. set_lut (.cube + Log IDT)
    let (lut, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_lut",
        json!({
            "clip_id": clip_b_id,
            "log_profile": "apple_log",
            "custom_lut_path": cube_path.to_string_lossy(),
            "lut_intensity": 0.5
        }),
    );
    assert_eq!(lut["updated"], true);

    // 31. set_effects (WGSL GPU effects + GPU Delogo)
    let (fx, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_effects",
        json!({
            "clip_id": clip_b_id,
            "rotation_deg": 2.0,
            "vignette": 0.25,
            "film_grain": 0.1,
            "corner_radius": 0.04,
            "delogo": {
                "enabled": true,
                "x": 0.78,
                "y": 0.04,
                "w": 0.18,
                "h": 0.08,
                "feather": 0.012,
                "mode": "edge_inpaint"
            }
        }),
    );
    assert_eq!(fx["updated"], true);

    // 32. set_audio & 33. normalize_loudness
    let (aud, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_audio",
        json!({ "clip_id": bgm_clip_id, "gain_db": -6.0, "fade_in": 0.2, "fade_out": 0.2 }),
    );
    assert!((aud["gain_db"].as_f64().unwrap() - (-6.0)).abs() < 0.01);

    let (norm, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "normalize_loudness",
        json!({ "target_lufs": -14.0, "duck_bgm_db": -10.0 }),
    );
    assert!((norm["target_lufs"].as_f64().unwrap() - (-14.0)).abs() < 0.01);

    // 34. set_transition with whip_pan & zoom_blur
    let (tr1, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_transition",
        json!({ "clip_id": clip_b_id, "kind": "whip_pan", "duration": 0.4 }),
    );
    assert_eq!(tr1["transition_in"]["kind"], "whip_pan");
    let (proj_whip, _) = call_tool(&mcp_url, &mut req_id, &mut called_tools, "get_project", json!({}));
    assert!(
        proj_whip["clips"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["clip_id"] == clip_b_id && c["transition_in"]["kind"] == "whip_pan"),
        "expected whip_pan transition in get_project"
    );

    let (tr2, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_transition",
        json!({ "clip_id": clip_b_id, "kind": "zoom_blur", "duration": 0.4 }),
    );
    assert_eq!(tr2["transition_in"]["kind"], "zoom_blur");

    // 35. set_track
    let (st_tr, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_track",
        json!({ "track": "A3", "muted": true, "gain_db": -12.0 }),
    );
    assert_eq!(st_tr["updated"], true);

    // 36. set_sequence
    let (seq, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_sequence",
        json!({ "aspect": "16:9", "fps": 30 }),
    );
    assert_eq!(seq["width"], 1920);
    assert_eq!(seq["height"], 1080);

    // 37. set_marker & 38. delete_markers
    let (m1, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_marker",
        json!({ "action": "add", "time": 1.0, "name": "Hook", "tint": "green" }),
    );
    let m1_id = m1["marker_id"].as_str().unwrap().to_string();
    let (m2, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_marker",
        json!({ "action": "add", "time": 2.5, "name": "TempMarker", "tint": "red" }),
    );
    let m2_id = m2["marker_id"].as_str().unwrap().to_string();
    let (dm, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "delete_markers",
        json!({ "marker_ids": [m2_id] }),
    );
    assert_eq!(dm["deleted_count"], 1);
    assert!(!m1_id.is_empty());

    // 39. set_in_out
    let (io_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_in_out",
        json!({ "in": 0.0, "out": 3.5 }),
    );
    assert_eq!(io_res["in_s"], 0.0);

    // 40. get_transcript (auto-discovers sidecar clip_a.srt!)
    let (tr_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "get_transcript",
        json!({ "asset_id": asset_a, "language": "zh", "include_vad": true }),
    );
    assert_eq!(tr_res["has_transcript"], true);
    assert!(tr_res["word_count"].as_u64().unwrap() >= 3);

    // 41. set_captions (enable + export SRT/ASS)
    let cap_srt = qa_dir.path.join("captions.srt");
    let cap_ass = qa_dir.path.join("captions.ass");
    let (cap_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_captions",
        json!({
            "enabled": true,
            "size": 68,
            "y": 0.80,
            "highlight": true,
            "highlight_color": "#FFD640",
            "export_srt_path": cap_srt.to_string_lossy(),
            "export_ass_path": cap_ass.to_string_lossy()
        }),
    );
    assert_eq!(cap_res["enabled"], true);
    assert!(cap_srt.is_file());
    assert!(cap_ass.is_file());

    // 42. cut_silences
    let (cs_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "cut_silences",
        json!({
            "remove_silences": true,
            "remove_fillers": true,
            "min_silence_s": 0.45,
            "enable_captions": true
        }),
    );
    assert!(cs_res["removed_filler_count"].as_u64().unwrap() >= 1);

    // 43. get_frame (GPU offscreen render -> JPEG)
    let (_frm_meta, frm_content) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "get_frame",
        json!({ "time": 0.3 }),
    );
    assert!(
        frm_content
            .iter()
            .any(|c| c["type"] == "image" && c["mimeType"] == "image/jpeg"),
        "expected JPEG frame from get_frame"
    );

    // 44. playback
    let (pb, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "playback",
        json!({ "action": "seek", "time": 0.5 }),
    );
    assert_eq!(pb["action"], "seek");
    assert!((pb["playhead_s"].as_f64().unwrap() - 0.5).abs() < 0.01);
    assert!(!host.drain_playback_commands().is_empty());

    // 45. history (undo + redo)
    let (undo_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "history",
        json!({ "action": "undo" }),
    );
    assert_eq!(undo_res["performed"], true);
    let (redo_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "history",
        json!({ "action": "redo" }),
    );
    assert_eq!(redo_res["performed"], true);

    // 46. visual_critique
    let (vc_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "visual_critique",
        json!({ "auto_fix": true, "samples": 4 }),
    );
    assert!(vc_res.get("score").is_some() || vc_res.get("score_after").is_some());

    // 47. auto_reframe
    let (ar_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "auto_reframe",
        json!({ "aspect": "9:16", "track_subject": true }),
    );
    assert_eq!(ar_res["target_width"], 1080);
    assert_eq!(ar_res["target_height"], 1920);

    // 48. multi_agent_studio
    let (studio_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "multi_agent_studio",
        json!({ "brief": "电影感 竖屏 加字幕", "aspect": "9:16", "auto_fix": true }),
    );
    assert_eq!(studio_res["steps"].as_array().unwrap().len(), 5);

    // 49. auto_edit
    let (ae_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "auto_edit",
        json!({ "request": "电影感 3秒 配乐 加字幕" }),
    );
    assert!(ae_res["timeline_duration_s"].as_f64().unwrap() > 0.5);

    // 50. begin_draft, 51. discard_draft, 52. commit_draft
    let (bd1, _) = call_tool(&mcp_url, &mut req_id, &mut called_tools, "begin_draft", json!({}));
    let tok1 = bd1["draft_token"].as_str().unwrap().to_string();
    let draft_url1 = format!("{mcp_url}?draft={tok1}");
    let (_d_title, _) = call_tool(
        &draft_url1,
        &mut req_id,
        &mut called_tools,
        "add_title",
        json!({ "text": "Discarded Draft Title", "start": 0.0, "duration": 1.0 }),
    );
    let (dd1, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "discard_draft",
        json!({ "token": tok1 }),
    );
    assert_eq!(dd1["discarded"], true);

    let (bd2, _) = call_tool(&mcp_url, &mut req_id, &mut called_tools, "begin_draft", json!({}));
    let tok2 = bd2["draft_token"].as_str().unwrap().to_string();
    let draft_url2 = format!("{mcp_url}?draft={tok2}");
    let (_c_title, _) = call_tool(
        &draft_url2,
        &mut req_id,
        &mut called_tools,
        "add_title",
        json!({ "text": "Committed Draft Title", "start": 0.0, "duration": 1.5, "track": "V2" }),
    );
    let (cd2, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "commit_draft",
        json!({ "token": tok2, "label": "QA draft title" }),
    );
    assert_eq!(cd2["committed"], true);
    assert_eq!(cd2["changed"], true);

    // 53. save_project
    let proj_file = qa_dir.path.join("qa_e2e_project.colliecut");
    let (sp_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "save_project",
        json!({ "path": proj_file.to_string_lossy() }),
    );
    assert_eq!(sp_res["saved"], true);
    assert!(proj_file.is_file());

    // 54. export_interchange (FCPXML + EDL)
    let fcpxml_file = qa_dir.path.join("qa_e2e.fcpxml");
    let (xml_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "export_interchange",
        json!({ "format": "fcpxml", "output_path": fcpxml_file.to_string_lossy() }),
    );
    assert!(xml_res["bytes"].as_u64().unwrap() > 100);
    let xml_txt = fs::read_to_string(&fcpxml_file).expect("read fcpxml");
    assert!(xml_txt.contains("<fcpxml version=\"1.10\">"));

    let edl_file = qa_dir.path.join("qa_e2e.edl");
    let (edl_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "export_interchange",
        json!({ "format": "edl", "output_path": edl_file.to_string_lossy() }),
    );
    assert!(edl_res["bytes"].as_u64().unwrap() > 20);
    let edl_txt = fs::read_to_string(&edl_file).expect("read edl");
    assert!(edl_txt.contains("TITLE:"));

    // 55. generate_proxies
    let (px_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "generate_proxies",
        json!({}),
    );
    assert!(px_res["errors"].as_array().unwrap().is_empty());

    // 55b. generate_tts (built-in voiceover synthesis + auto karaoke captions + BGM ducking)
    let (tts_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "generate_tts",
        json!({
            "text": "CollieCut built-in voiceover ready.",
            "voice": "auto",
            "speed": 1.15,
            "start": 0.0,
            "enable_captions": true,
            "duck_bgm": true
        }),
    );
    assert!(tts_res["duration"].as_f64().unwrap() > 0.3);
    assert_eq!(tts_res["captions_enabled"], true);

    // 55b. list_plugins (TTS + Delogo plugin catalog)
    let (plug_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "list_plugins",
        json!({}),
    );
    assert!(plug_res["count"].as_u64().unwrap() >= 8);
    assert!(
        plug_res["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "edge_neural")
    );
    assert!(
        plug_res["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "gpu_delogo")
    );

    // 56. export_video & 57(status). export_status
    let out_mp4 = qa_dir.path.join("qa_e2e_render.mp4");
    let (exp_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "export_video",
        json!({
            "output_path": out_mp4.to_string_lossy(),
            "codec": "h264",
            "quality": "web",
            "use_in_out": false
        }),
    );
    assert!(exp_res["frames_written"].as_u64().unwrap() > 0);
    assert!(exp_res["output_bytes"].as_u64().unwrap() > 1024);
    assert!(out_mp4.is_file());

    let (es_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "export_status",
        json!({}),
    );
    assert_eq!(es_res["state"], "done");
    assert!((es_res["progress"].as_f64().unwrap() - 1.0).abs() < 1e-6);

    // 59. apply_storyboard (declarative storyboard.json -> full zero-overlap timeline)
    let (sb_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "apply_storyboard",
        json!({
            "storyboard": {
                "name": "QA Declarative Storyboard",
                "aspect": "16:9",
                "fps": 30,
                "look": "golden_hour",
                "tts": { "provider": "local_system", "voice": "auto", "speed": 1.15 },
                "bgm": { "path": bgm_path.to_string_lossy(), "gain_db": -18.0 },
                "captions": { "enabled": true, "y": 0.85 },
                "beats": [
                    {
                        "marker": "Hook",
                        "voiceover": { "text": "Declarative storyboard one." },
                        "shots": [
                            {
                                "path": clip_a_path.to_string_lossy(),
                                "source_start": 0.0,
                                "delogo": { "x": 0.80, "y": 0.04, "w": 0.16, "h": 0.08 }
                            }
                        ],
                        "title": { "text": "CollieCut Storyboard", "y": 0.14 }
                    },
                    {
                        "marker": "Payoff",
                        "voiceover": { "text": "Zero overlap beat two." },
                        "shots": [
                            {
                                "path": clip_b_path.to_string_lossy(),
                                "source_start": 0.0,
                                "transition": { "kind": "whip_pan", "duration": 0.3 }
                            }
                        ]
                    }
                ]
            }
        }),
    );
    assert_eq!(sb_res["beat_count"], 2);
    assert_eq!(sb_res["shot_count"], 2);
    assert_eq!(sb_res["voiceover_count"], 2);
    assert_eq!(sb_res["delogo_count"], 1);
    assert_eq!(sb_res["title_count"], 1);

    // 60. inspect_at — inspect active clips/markers at t=0.5s
    let (insp_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "inspect_at",
        json!({ "time_s": 0.5 }),
    );
    assert!(
        insp_res["clips"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "inspect_at should report active clips at 0.5s"
    );

    // 61. patch_clip — surgically patch V1 clip at t=0.5s with new GPU atmosphere FX
    let (patch_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "patch_clip",
        json!({
            "time_s": 0.5,
            "track": "V1",
            "bloom": 0.45,
            "light_leak": 0.30
        }),
    );
    assert!(
        patch_res["updated_fields"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "bloom")),
        "patch_clip should report updated bloom field"
    );

    // 62. preview_range — fast localized 0.0..0.5s MP4 preview render
    let prev_path = out_mp4.parent().unwrap().join("preview_0_05.mp4");
    let (prev_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "preview_range",
        json!({
            "start_s": 0.0,
            "end_s": 0.5,
            "output_path": prev_path.to_string_lossy(),
            "quality": "web"
        }),
    );
    assert!(prev_res["frames"].as_u64().unwrap_or(0) > 0);
    assert!(prev_path.is_file());

    // 63. prepare_publish_kit — derive 9:16 / 3:4 / 16:9 covers + publish.json from rendered MP4
    let publish_out_dir = qa_dir.path.join("publish");
    let (prep_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "prepare_publish_kit",
        json!({
            "project_path": qa_dir.path.to_string_lossy(),
            "video_path": out_mp4.to_string_lossy(),
            "out_dir": publish_out_dir.to_string_lossy(),
            "cover_crop_anchor": "smart"
        }),
    );
    let manifest_path_str = prep_res["manifest_path"]
        .as_str()
        .expect("prepare_publish_kit manifest_path")
        .to_string();
    assert!(Path::new(&manifest_path_str).is_file());
    assert!(Path::new(prep_res["summary_path"].as_str().unwrap()).is_file());
    assert!(Path::new(prep_res["covers"]["9:16"].as_str().unwrap()).is_file());
    assert!(Path::new(prep_res["covers"]["3:4"].as_str().unwrap()).is_file());
    assert!(Path::new(prep_res["covers"]["16:9"].as_str().unwrap()).is_file());
    assert_eq!(prep_res["compliance"]["passed"], true);

    // 64. list_plugins(category="publish") + publish_video with mock publish plugin
    struct PluginsDirGuard {
        prev: Option<String>,
    }
    impl Drop for PluginsDirGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.prev {
                    Some(v) => std::env::set_var("COLLIECUT_PLUGINS_DIR", v),
                    None => std::env::remove_var("COLLIECUT_PLUGINS_DIR"),
                }
            }
        }
    }
    let _plugins_guard = PluginsDirGuard {
        prev: std::env::var("COLLIECUT_PLUGINS_DIR").ok(),
    };
    let mock_plugins_dir = qa_dir.path.join("mock_plugins");
    fs::create_dir_all(&mock_plugins_dir).expect("create mock plugins dir");
    let mock_plugin_json = json!({
        "id": "mock_chrome_publish",
        "name": "Mock Chrome Publish",
        "category": "publish",
        "version": "1.0.0",
        "runtime": "local_cli",
        "transport": {
            "kind": "cli",
            "command": "/bin/sh",
            "args": [
                "-c",
                "printf '{\"status\":\"session_accepted\",\"platforms_queued\":[\"douyin\"]}\\n'"
            ]
        }
    });
    fs::write(
        mock_plugins_dir.join("mock_chrome_publish.json"),
        serde_json::to_string_pretty(&mock_plugin_json).unwrap(),
    )
    .expect("write mock publish plugin manifest");
    unsafe {
        std::env::set_var("COLLIECUT_PLUGINS_DIR", &mock_plugins_dir);
    }

    let (pub_plug_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "list_plugins",
        json!({ "category": "publish" }),
    );
    assert!(
        pub_plug_res["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "mock_chrome_publish"),
        "list_plugins(category='publish') must list mock_chrome_publish"
    );

    let (pub_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "publish_video",
        json!({
            "manifest_path": manifest_path_str,
            "plugin_id": "mock_chrome_publish",
            "platforms": ["douyin"],
            "platform_overrides": {
                "douyin": {
                    "title": "E2E 自动发布验证",
                    "tags": ["测试"]
                }
            }
        }),
    );
    assert_eq!(pub_res["compliance"]["passed"], true);
    assert_eq!(pub_res["plugin_report"]["status"], "session_accepted");

    // 65-68. SVG brand/card template tools (list_templates, render_template, add_template_clip, update_clip_template)
    let (tpl_list_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "list_templates",
        json!({}),
    );
    let tpl_arr = tpl_list_res["templates"]
        .as_array()
        .expect("list_templates must return templates array");
    assert!(tpl_arr.iter().any(|t| t["id"] == "cinema_frame"));
    assert!(tpl_arr.iter().any(|t| t["id"] == "story_card"));

    let tpl_png = qa_dir.path.join("e2e_story_card.png");
    let (tpl_render_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "render_template",
        json!({
            "template": "story_card",
            "preset": "paper_prologue",
            "params": {
                "eyebrow": "E2E",
                "lines": ["第一行测试", "第二行测试"]
            },
            "width": 540,
            "height": 960,
            "out_path": tpl_png.to_string_lossy()
        }),
    );
    assert_eq!(tpl_render_res["width"], 540);
    assert_eq!(tpl_render_res["height"], 960);
    assert!(tpl_png.is_file());

    let (tpl_add_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "add_template_clip",
        json!({
            "template": "story_card",
            "preset": "paper_prologue",
            "params": {
                "eyebrow": "E2E",
                "lines": ["原始序言"]
            },
            "start": 0.0,
            "duration": 2.0,
            "track": "V3"
        }),
    );
    let tpl_clip_id = tpl_add_res["clip_id"]
        .as_str()
        .expect("add_template_clip clip_id")
        .to_string();
    let tpl_old_asset = tpl_add_res["asset_id"]
        .as_str()
        .expect("add_template_clip asset_id")
        .to_string();

    let (tpl_upd_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "update_clip_template",
        json!({
            "clip_id": tpl_clip_id,
            "params": {
                "lines": ["更新序言"]
            }
        }),
    );
    assert_ne!(
        tpl_upd_res["asset_id"].as_str().unwrap_or_default(),
        tpl_old_asset.as_str(),
        "update_clip_template must bust asset cache with a fresh content-hashed SVG"
    );

    // 69-73. Global Asset Library & Asset Memory tools (library_config, library_add_root, library_scan, library_remember, library_search)
    let (lib_cfg_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "library_config",
        json!({}),
    );
    assert_eq!(lib_cfg_res["source"], "env");

    let (lib_root_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "library_add_root",
        json!({
            "path": qa_dir.path.join("media").to_string_lossy(),
            "label": "E2E 素材库"
        }),
    );
    assert_eq!(lib_root_res["label"], "E2E 素材库");

    let (lib_scan_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "library_scan",
        json!({ "fast": true }),
    );
    assert!(
        lib_scan_res["indexed_new_or_updated"].as_u64().unwrap_or(0) >= 2,
        "library_scan must index media files: {lib_scan_res}"
    );

    let (lib_rem_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "library_remember",
        json!({
            "path": clip_a_path.to_string_lossy(),
            "tags": ["禅意", "测试"],
            "notes": "E2E 全局库记忆验证",
            "delogos": [
                { "x": 0.78, "y": 0.04, "w": 0.16, "h": 0.08, "mode": "edge_inpaint" }
            ],
            "ranges": [
                { "start": 0.2, "end": 1.4, "label": "高潮片段", "mood": "禅意" }
            ]
        }),
    );
    assert_eq!(lib_rem_res["delogos"].as_array().unwrap().len(), 1);

    let (lib_search_res, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "library_search",
        json!({
            "query": "禅意",
            "has_delogo": true,
            "orientation": "landscape"
        }),
    );
    assert_eq!(
        lib_search_res["count"], 1,
        "library_search must find remembered clip_a: {lib_search_res}"
    );

    // 74. Frame-by-frame Review Pins query (get_review_pins)
    let _ = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_marker",
        json!({ "action": "add", "time": 1.0, "name": "Tighten transition", "tint": "red" }),
    );
    let _ = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "set_marker",
        json!({ "action": "add", "time": 2.0, "name": "Logo clean", "tint": "green" }),
    );
    let (pins_all, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "get_review_pins",
        json!({ "include_resolved": true, "render_snapshots": false }),
    );
    assert!(
        pins_all["open_count"].as_u64().unwrap_or(0) >= 1
            && pins_all["resolved_count"].as_u64().unwrap_or(0) >= 1,
        "get_review_pins should report open and resolved pins: {pins_all}"
    );
    let (pins_open, _) = call_tool(
        &mcp_url,
        &mut req_id,
        &mut called_tools,
        "get_review_pins",
        json!({ "include_resolved": false }),
    );
    assert!(
        pins_open["pins"]
            .as_array()
            .expect("open pins")
            .iter()
            .all(|p| p["resolved"] == false),
        "include_resolved=false must omit green resolved pins: {pins_open}"
    );

    // Final check: every single tool in tools/list was exercised cleanly!
    let missing: Vec<String> = catalog_names.difference(&called_tools).cloned().collect();
    assert!(
        missing.is_empty(),
        "uncovered MCP tools from tools/list ({}/{}): {:?}",
        called_tools.len(),
        catalog_names.len(),
        missing
    );
    assert!(
        called_tools.len() >= 74,
        "expected >= 74 covered tools, got {}",
        called_tools.len()
    );

    // Check AgentPresenceEvent bus count (live HTTP tool calls + 5 studio specialist events)
    let presence = host.presence_events_since(0);
    assert!(
        presence.len() >= 56,
        "expected >= 56 AgentPresenceEvents, got {}",
        presence.len()
    );
    assert!(
        presence.iter().any(|e| e.agent_name == "Claude"),
        "expected normalized 'Claude' AgentPresenceEvent from clientInfo.name='claude-code'"
    );
    assert!(
        presence.iter().any(|e| e.agent_name == "Director"),
        "expected Multi-Agent Studio 'Director' AgentPresenceEvent"
    );

    server.stop();
}
