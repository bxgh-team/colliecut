use mcp_server::{SharedProjectHost, execute_tool, tool_definitions};
use project_model::{Clip, ClipKind, LogProfile, Project, Rgba, TransitionKind, time::MICROS_PER_SEC};
use serde_json::json;

#[test]
fn phase7_pro_mcp_tools_surpass_editroom_with_53_tools() {
    let defs = tool_definitions();
    assert!(
        defs.len() >= 53,
        "expected >= 53 MCP tools (43 Editroom parity + 10 CollieCut pro), got {}",
        defs.len()
    );

    let mut proj = Project::new("Phase7Pro");
    let v1 = proj.video_tracks[0].id.clone();
    let mut c1 = Clip::new(v1.clone(), ClipKind::Solid, None, 0, 4 * MICROS_PER_SEC);
    c1.color = Rgba::new(0.2, 0.5, 0.8, 1.0);
    let c1_id = c1.id.clone();
    proj.clips.push(c1);

    let mut c2 = Clip::new(
        v1.clone(),
        ClipKind::Solid,
        None,
        4 * MICROS_PER_SEC,
        4 * MICROS_PER_SEC,
    );
    c2.color = Rgba::new(0.9, 0.3, 0.2, 1.0);
    let c2_id = c2.id.clone();
    proj.clips.push(c2);

    let host = SharedProjectHost::in_memory(proj).expect("host");

    // 1. set_keyframes
    let r = execute_tool(
        &host,
        None,
        "set_keyframes",
        &json!({
            "clip_id": c1_id.as_str(),
            "channel": "scale",
            "points": [
                { "time_s": 0.0, "value": 1.0, "easing": "ease_in_out" },
                { "time_s": 2.0, "value": 1.35, "easing": "linear" }
            ]
        }),
    );
    assert!(!r.is_error, "{r:?}");
    let snap = host.project_snapshot();
    assert_eq!(
        snap.clip(&c1_id).unwrap().keyframes.as_ref().unwrap().scale.points.len(),
        2
    );

    // 2. set_effects
    let r = execute_tool(
        &host,
        None,
        "set_effects",
        &json!({
            "clip_id": c1_id.as_str(),
            "rotation_deg": 12.0,
            "vignette": 0.4,
            "film_grain": 0.25,
            "corner_radius": 0.1,
            "chroma_key_enabled": true,
            "chroma_key_color": "#00B140"
        }),
    );
    assert!(!r.is_error, "{r:?}");
    let fx = host.project_snapshot().clip(&c1_id).unwrap().effects.unwrap();
    assert!((fx.vignette - 0.4).abs() < 1e-4);
    assert!(fx.chroma_key_enabled);

    // 3. set_lut with temp .cube file + Apple Log
    let tmp_cube = std::env::temp_dir().join("colliecut_test_identity.cube");
    std::fs::write(
        &tmp_cube,
        "TITLE \"Test\"\nLUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
    )
    .unwrap();
    let r = execute_tool(
        &host,
        None,
        "set_lut",
        &json!({
            "clip_id": c1_id.as_str(),
            "log_profile": "apple_log",
            "custom_lut_path": tmp_cube.to_string_lossy(),
            "lut_intensity": 0.75
        }),
    );
    assert!(!r.is_error, "{r:?}");
    let cp = host
        .project_snapshot()
        .clip(&c1_id)
        .unwrap()
        .color_pipeline
        .clone()
        .unwrap();
    assert_eq!(cp.log_profile, LogProfile::AppleLog);
    assert!((cp.lut_intensity - 0.75).abs() < 1e-4);
    let _ = std::fs::remove_file(&tmp_cube);

    // 4. Creative transition: zoom_blur
    let r = execute_tool(
        &host,
        None,
        "set_transition",
        &json!({ "clip_id": c2_id.as_str(), "kind": "zoom_blur", "duration": 0.4 }),
    );
    assert!(!r.is_error, "{r:?}");
    assert_eq!(
        host.project_snapshot().clip(&c2_id).unwrap().transition_in.unwrap().kind,
        TransitionKind::ZoomBlur
    );

    // 5. export_interchange (FCPXML + EDL)
    let tmp_xml = std::env::temp_dir().join("colliecut_phase7_test.fcpxml");
    let r = execute_tool(
        &host,
        None,
        "export_interchange",
        &json!({ "format": "fcpxml", "output_path": tmp_xml.to_string_lossy() }),
    );
    assert!(!r.is_error, "{r:?}");
    let xml = std::fs::read_to_string(&tmp_xml).unwrap();
    assert!(xml.contains("<fcpxml version=\"1.10\">"));
    let _ = std::fs::remove_file(&tmp_xml);

    let tmp_edl = std::env::temp_dir().join("colliecut_phase7_test.edl");
    let r = execute_tool(
        &host,
        None,
        "export_interchange",
        &json!({ "format": "edl", "output_path": tmp_edl.to_string_lossy() }),
    );
    assert!(!r.is_error, "{r:?}");
    let edl = std::fs::read_to_string(&tmp_edl).unwrap();
    assert!(edl.contains("TITLE: PHASE7PRO"));
    let _ = std::fs::remove_file(&tmp_edl);

    // 6. generate_proxies runs cleanly on empty video assets
    let r = execute_tool(&host, None, "generate_proxies", &json!({}));
    assert!(!r.is_error, "{r:?}");
}
