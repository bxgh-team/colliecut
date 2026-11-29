use std::collections::HashSet;

use mcp_server::{
    PlaybackCommand, SharedProjectHost, execute_tool, handle_jsonrpc_message_with_agent,
    tool_definitions,
};
use project_model::{Clip, ClipKind, MarkerTint, Project, Rgba, time::MICROS_PER_SEC};
use serde_json::json;

#[test]
fn tool_catalog_achieves_full_43_plus_editroom_parity() {
    let defs = tool_definitions();
    let names: HashSet<&str> = defs.iter().map(|d| d.name).collect();
    assert!(
        names.len() >= 47,
        "expected >= 47 MCP tools, got {}",
        names.len()
    );

    let required_parity_tools = [
        "get_project",
        "list_media",
        "list_looks",
        "import_media",
        "download_media",
        "analyze_media",
        "get_transcript",
        "look_at_media",
        "note_media",
        "get_frame",
        "add_clip",
        "add_title",
        "add_solid",
        "move_clip",
        "trim_clip",
        "set_speed",
        "set_captions",
        "set_speed_ramp",
        "split_clip",
        "delete_clips",
        "set_grade",
        "set_audio",
        "set_transition",
        "add_track",
        "set_sequence",
        "playback",
        "history",
        "auto_edit",
        "save_project",
        "export_video",
        "export_status",
        "search_media",
        "set_marker",
        "delete_markers",
        "set_in_out",
        "set_transform",
        "set_title_style",
        "freeze_frame",
        "reverse_clip",
        "detach_audio",
        "duplicate_clip",
        "set_track",
        "set_solid_color",
        // CollieCut extras
        "cut_silences",
        "normalize_loudness",
    ];
    for tool in required_parity_tools {
        assert!(names.contains(tool), "missing parity MCP tool '{tool}'");
    }
}

#[test]
fn phase6_mcp_tools_and_agent_presence_bus_work_end_to_end() {
    let mut proj = Project::new("Phase6MCP");
    let v1 = proj.video_tracks[0].id.clone();

    let mut title = Clip::new(v1.clone(), ClipKind::Text, None, 0, 2 * MICROS_PER_SEC);
    title.text.text = "Old".to_string();
    let title_id = title.id.clone();
    proj.clips.push(title);

    let mut solid = Clip::new(
        v1.clone(),
        ClipKind::Solid,
        None,
        2 * MICROS_PER_SEC,
        2 * MICROS_PER_SEC,
    );
    solid.color = Rgba::BLACK;
    let solid_id = solid.id.clone();
    proj.clips.push(solid);

    let m1 = proj.add_marker(MICROS_PER_SEC, "M1", MarkerTint::Yellow);
    let _m2 = proj.add_marker(3 * MICROS_PER_SEC, "M2", MarkerTint::Red);

    let host = SharedProjectHost::in_memory(proj).expect("in-memory host");

    // 1. set_title_style
    let r = execute_tool(
        &host,
        None,
        "set_title_style",
        &json!({
            "clip_id": title_id.as_str(),
            "text": "CollieCut Pro",
            "size": 128.0,
            "color": "#FFD447",
            "y": 0.82
        }),
    );
    assert!(!r.is_error, "{r:?}");
    let snap = host.project_snapshot();
    assert_eq!(snap.clip(&title_id).unwrap().text.text, "CollieCut Pro");

    // 2. set_solid_color
    let r = execute_tool(
        &host,
        None,
        "set_solid_color",
        &json!({ "clip_id": solid_id.as_str(), "color": "#3366FF" }),
    );
    assert!(!r.is_error, "{r:?}");
    assert!((host.project_snapshot().clip(&solid_id).unwrap().color.b - 1.0).abs() < 0.01);

    // 3. duplicate_clip
    let r = execute_tool(
        &host,
        None,
        "duplicate_clip",
        &json!({ "clip_id": solid_id.as_str() }),
    );
    assert!(!r.is_error, "{r:?}");
    assert_eq!(host.project_snapshot().clips.len(), 3);

    // 4. set_track by label
    let r = execute_tool(
        &host,
        None,
        "set_track",
        &json!({ "track": "A1", "muted": true, "gain_db": -6.0 }),
    );
    assert!(!r.is_error, "{r:?}");
    let snap = host.project_snapshot();
    assert!(snap.audio_tracks[0].muted);
    assert!((snap.audio_tracks[0].gain_db - (-6.0)).abs() < 1e-4);

    // 5. playback transport queue
    let r = execute_tool(&host, None, "playback", &json!({ "action": "seek", "time": 1.5 }));
    assert!(!r.is_error, "{r:?}");
    let r = execute_tool(&host, None, "playback", &json!({ "action": "play" }));
    assert!(!r.is_error, "{r:?}");
    let cmds = host.drain_playback_commands();
    assert_eq!(
        cmds,
        vec![PlaybackCommand::Seek(1_500_000), PlaybackCommand::Play]
    );

    // 6. export_status
    let r = execute_tool(&host, None, "export_status", &json!({}));
    assert!(!r.is_error, "{r:?}");

    // 7. save_project to temp file
    let tmp_proj = std::env::temp_dir().join("colliecut_phase6_test.colliecut");
    let r = execute_tool(
        &host,
        None,
        "save_project",
        &json!({ "path": tmp_proj.to_string_lossy() }),
    );
    assert!(!r.is_error, "{r:?}");
    assert!(tmp_proj.exists());
    let _ = std::fs::remove_file(&tmp_proj);

    // 8. delete_markers (by ID, then all)
    let r = execute_tool(
        &host,
        None,
        "delete_markers",
        &json!({ "marker_ids": [m1.as_str()] }),
    );
    assert!(!r.is_error, "{r:?}");
    assert_eq!(host.project_snapshot().markers.len(), 1);
    let r = execute_tool(&host, None, "delete_markers", &json!({ "all": true }));
    assert!(!r.is_error, "{r:?}");
    assert!(host.project_snapshot().markers.is_empty());

    // 9. AgentPresence via initialize + live JSON-RPC tools/call
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": { "name": "claude-code", "version": "1.0.0" }
        }
    })
    .to_string();
    assert!(handle_jsonrpc_message_with_agent(&host, None, None, &init_req).is_some());
    assert_eq!(host.last_client_name().as_deref(), Some("Claude"));

    let call_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "set_solid_color",
            "arguments": { "clip_id": solid_id.as_str(), "color": "#AA22CC" }
        }
    })
    .to_string();
    assert!(handle_jsonrpc_message_with_agent(&host, None, None, &call_req).is_some());
    let events = host.presence_events_since(0);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].agent_name, "Claude");
    assert_eq!(events[0].tool_name, "set_solid_color");
    assert_eq!(events[0].clip_id.as_ref(), Some(&solid_id));
}
