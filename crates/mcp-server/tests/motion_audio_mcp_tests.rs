use mcp_server::{MediaNotesStore, SharedProjectHost, execute_tool};
use project_model::{AssetId, ClipKind, MediaAsset, MediaKind, Project, time::FrameRate};
use serde_json::{Value, json};

fn parse_json(res: &mcp_server::ToolResult) -> Value {
    assert!(!res.is_error, "tool error: {:?}", res.content);
    let txt = res
        .content
        .iter()
        .find_map(|c| match c {
            mcp_server::ToolContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .unwrap();
    serde_json::from_str(txt).unwrap()
}

#[test]
fn mcp_zoom_move_speed_ramp_reverse_and_freeze_frame_roundtrip() {
    let mut proj = Project::new("Phase5MCP");
    let aid = proj.add_asset(MediaAsset {
        id: AssetId::new(),
        path: "/tmp/action.mp4".into(),
        relative_path: Some("action.mp4".into()),
        name: "action.mp4".into(),
        kind: MediaKind::Video,
        duration_us: 4_000_000,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    });
    let ids = proj.append_asset(&aid);
    let vid = ids
        .into_iter()
        .find(|id| proj.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .unwrap();

    let host = SharedProjectHost::new(proj, MediaNotesStore::open_in_memory().unwrap());

    // 1. Animated zoom motion via set_transform
    let z = parse_json(&execute_tool(
        &host,
        None,
        "set_transform",
        &json!({ "clip_id": vid.as_str(), "scale": 1.35, "zoom_mode": "in_out" }),
    ));
    assert_eq!(z["transform"]["zoom"], "in_out");

    // 2. Hero slow-mo speed ramp
    let r = parse_json(&execute_tool(
        &host,
        None,
        "set_speed_ramp",
        &json!({ "clip_id": vid.as_str(), "preset": "hero_slowmo", "mid_speed": 0.5 }),
    ));
    assert_eq!(r["has_speed_ramp"], true);
    assert!(r["duration"].as_f64().unwrap() > 4.0);

    // Clear speed ramp back to 1.0x
    let r_clear = parse_json(&execute_tool(
        &host,
        None,
        "set_speed_ramp",
        &json!({ "clip_id": vid.as_str(), "preset": "none" }),
    ));
    assert_eq!(r_clear["has_speed_ramp"], false);

    // 3. Reverse clip toggle
    let rev = parse_json(&execute_tool(
        &host,
        None,
        "reverse_clip",
        &json!({ "clip_id": vid.as_str() }),
    ));
    assert_eq!(rev["reversed"], true);
    let rev_off = parse_json(&execute_tool(
        &host,
        None,
        "reverse_clip",
        &json!({ "clip_id": vid.as_str() }),
    ));
    assert_eq!(rev_off["reversed"], false);

    // 4. Freeze frame at 2.0s for 1.5s
    let frz = parse_json(&execute_tool(
        &host,
        None,
        "freeze_frame",
        &json!({ "clip_id": vid.as_str(), "at": 2.0, "duration": 1.5 }),
    ));
    assert_eq!(frz["duration"], 1.5);
    assert!(frz["timeline_duration_s"].as_f64().unwrap() > 5.0);

    // 5. Inspect via get_project
    let state = parse_json(&execute_tool(&host, None, "get_project", &json!({})));
    assert!(state["clips"].as_array().unwrap().len() >= 3);
}
