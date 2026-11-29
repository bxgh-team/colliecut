use mcp_server::{SharedProjectHost, execute_tool, tool_definitions};
use project_model::time::MICROS_PER_SEC;
use project_model::{Clip, ClipKind, Project, Rgba};
use serde_json::json;

#[test]
fn phase8_ai_native_mcp_tools_visual_critique_auto_reframe_and_multi_agent_studio() {
    let defs = tool_definitions();
    assert!(
        defs.len() >= 56,
        "expected >= 56 MCP tools (43 Editroom parity + 13 CollieCut pro/AI-native), got {}",
        defs.len()
    );

    let mut proj = Project::new("Phase8Studio");
    let v1 = proj.video_tracks[0].id.clone();
    let v2 = proj.video_tracks[1].id.clone();

    let mut c1 = Clip::new(v1.clone(), ClipKind::Solid, None, 0, 2 * MICROS_PER_SEC);
    c1.color = Rgba::new(0.45, 0.50, 0.55, 1.0);
    proj.clips.push(c1);

    // Deliberate 1s gap on V1 so VisualCritic can detect and auto-repair it.
    let mut c2 = Clip::new(
        v1.clone(),
        ClipKind::Solid,
        None,
        3 * MICROS_PER_SEC,
        2 * MICROS_PER_SEC,
    );
    c2.color = Rgba::new(0.45, 0.50, 0.55, 1.0);
    proj.clips.push(c2);

    let mut title = Clip::new(v2, ClipKind::Text, None, 0, 2 * MICROS_PER_SEC);
    title.text.text = "CollieCut Studio Demo".to_string();
    title.text.size = 140.0;
    proj.clips.push(title);

    let host = SharedProjectHost::in_memory(proj).expect("host");

    // 1. visual_critique (audit only)
    let r = execute_tool(&host, None, "visual_critique", &json!({ "auto_fix": false, "samples": 4 }));
    assert!(!r.is_error, "{r:?}");

    // 2. auto_reframe to 9:16
    let r = execute_tool(
        &host,
        None,
        "auto_reframe",
        &json!({ "aspect": "9:16", "track_subject": true }),
    );
    assert!(!r.is_error, "{r:?}");
    let snap = host.project_snapshot();
    assert_eq!(snap.width, 1080);
    assert_eq!(snap.height, 1920);

    // 3. multi_agent_studio with all 5 specialist roles emitting live AgentPresence events!
    let r = execute_tool(
        &host,
        None,
        "multi_agent_studio",
        &json!({
            "brief": "电影感 加字幕 竖屏",
            "aspect": "9:16",
            "auto_fix": true
        }),
    );
    assert!(!r.is_error, "{r:?}");

    // Verify all 5 specialist roles emitted live AgentPresence cursor events!
    let events = host.presence_events_since(0);
    assert_eq!(events.len(), 5, "expected 5 studio specialist presence events, got {events:?}");
    let agents: Vec<&str> = events.iter().map(|e| e.agent_name.as_str()).collect();
    assert_eq!(agents, vec!["Director", "Colorist", "Captionist", "Mixer", "Critic"]);

    // Verify captions enabled and gap closed by VisualCritic!
    let final_snap = host.project_snapshot();
    assert!(final_snap.captions.is_some());
    assert_eq!(
        final_snap.duration_us(),
        4 * MICROS_PER_SEC,
        "1s V1 gap should be closed by VisualCritic"
    );
}
