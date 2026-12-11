use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mcp_server::{PlaybackCommand, SharedProjectHost, ToolContent, execute_tool, tool_definitions};
use project_model::time::MICROS_PER_SEC;
use project_model::{Clip, ClipId, ClipKind, Project, Rgba};
use serde_json::{Value, json};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "colliecut_{prefix}_{}_{}_{}",
            std::process::id(),
            n,
            nanos
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn parse_tool_json(res: &mcp_server::ToolResult) -> Value {
    assert!(
        !res.is_error,
        "expected tool success, got error: {:?}",
        res.content
    );
    match res.content.first() {
        Some(ToolContent::Text(txt)) => {
            serde_json::from_str(txt).expect("tool output must be valid JSON")
        }
        other => panic!("expected text JSON result, got {other:?}"),
    }
}

#[test]
fn mcp_list_and_render_template_tools_work_end_to_end() {
    let defs = tool_definitions();
    for expected in [
        "list_templates",
        "render_template",
        "add_template_clip",
        "update_clip_template",
    ] {
        assert!(
            defs.iter().any(|d| d.name == expected),
            "tool '{expected}' must be registered in tool_definitions()"
        );
    }

    let tmp = TempDirGuard::new("svg_tpl_list_render");
    let host = SharedProjectHost::in_memory(Project::new("TemplateListTest")).expect("host");

    // Create a project-local external template to verify project_path discovery.
    let ext_dir = tmp.path.join("templates");
    fs::create_dir_all(&ext_dir).expect("create templates dir");
    fs::write(
        ext_dir.join("badge_demo.json"),
        serde_json::to_string_pretty(&json!({
            "id": "badge_demo",
            "name": "Badge Demo",
            "kind": "overlay",
            "default_width": 640,
            "default_height": 360,
            "params": [
                { "name": "label", "type": "string", "label": "Label", "default": "DEMO" }
            ]
        }))
        .unwrap(),
    )
    .expect("write external template json");
    fs::write(
        ext_dir.join("badge_demo.svg"),
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360" viewBox="0 0 640 360"><rect width="640" height="360" fill="#111111"/><text x="320" y="180" fill="#FFFFFF" text-anchor="middle">{{label}}</text></svg>"##,
    )
    .expect("write external template svg");

    // 1. list_templates
    let list_res = execute_tool(
        &host,
        None,
        "list_templates",
        &json!({
            "project_path": tmp.path.to_string_lossy()
        }),
    );
    let list_json = parse_tool_json(&list_res);
    let templates = list_json["templates"]
        .as_array()
        .expect("templates must be an array");
    let ids: Vec<&str> = templates
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert!(ids.contains(&"cinema_frame"), "missing cinema_frame in {ids:?}");
    assert!(ids.contains(&"story_card"), "missing story_card in {ids:?}");
    assert!(ids.contains(&"badge_demo"), "missing external badge_demo in {ids:?}");

    // 2. render_template -> PNG
    let out_png = tmp.path.join("out").join("frame.png");
    let render_res = execute_tool(
        &host,
        None,
        "render_template",
        &json!({
            "template": "cinema_frame",
            "preset": "cream",
            "params": {
                "title": "夏风吹过",
                "subtitle": "CollieCut",
                "seal_text": "测试印章"
            },
            "width": 540,
            "height": 960,
            "out_path": out_png.to_string_lossy()
        }),
    );
    let render_json = parse_tool_json(&render_res);
    assert_eq!(render_json["width"], 540);
    assert_eq!(render_json["height"], 960);
    assert_eq!(
        Path::new(render_json["path"].as_str().expect("path")),
        out_png.as_path()
    );
    assert!(out_png.is_file(), "rendered PNG must exist on disk");

    let img = image::open(&out_png).expect("rendered output must be a valid PNG image");
    assert_eq!(img.width(), 540);
    assert_eq!(img.height(), 960);

    // 3. render_template -> SVG with external template
    let out_svg = tmp.path.join("out").join("badge.svg");
    let svg_res = execute_tool(
        &host,
        None,
        "render_template",
        &json!({
            "template": "badge_demo",
            "params": { "label": "Hello & <World>" },
            "out_path": out_svg.to_string_lossy(),
            "project_path": tmp.path.to_string_lossy()
        }),
    );
    let svg_json = parse_tool_json(&svg_res);
    assert_eq!(svg_json["width"], 640);
    assert_eq!(svg_json["height"], 360);
    let svg_text = fs::read_to_string(&out_svg).expect("read rendered svg");
    assert!(svg_text.contains("Hello &amp; &lt;World&gt;"));
}

#[test]
fn mcp_add_and_update_clip_template_bust_cache_and_undo_cleanly() {
    let tmp = TempDirGuard::new("svg_tpl_add_update");
    let project_file = tmp.path.join("demo.ccut.json");
    let sentinel = r#"{"sentinel":"do-not-overwrite"}"#;
    fs::write(&project_file, sentinel).expect("write sentinel project file");

    let mut proj = Project::new("PortraitTemplateEdit");
    proj.width = 1080;
    proj.height = 1920;

    let host = SharedProjectHost::in_memory(proj).expect("host");
    host.set_project_path(Some(project_file.clone()));

    // 1. add_template_clip
    let add_res = execute_tool(
        &host,
        None,
        "add_template_clip",
        &json!({
            "template": "cinema_frame",
            "preset": "cream",
            "params": {
                "title": "原标题",
                "seal_text": "测试印章"
            },
            "start": 2.0,
            "duration": 8.0,
            "fade_in": 0.4,
            "fade_out": 0.6
        }),
    );
    let add_json = parse_tool_json(&add_res);
    let clip_id_str = add_json["clip_id"]
        .as_str()
        .expect("clip_id string")
        .to_string();
    let old_asset_id = add_json["asset_id"]
        .as_str()
        .expect("asset_id string")
        .to_string();
    let old_path = PathBuf::from(add_json["path"].as_str().expect("svg path"));
    assert_eq!(add_json["track"], "V2");
    assert!(old_path.is_file(), "materialized SVG must exist");
    assert!(
        old_path.starts_with(tmp.path.join("cards")),
        "SVG should materialize into <project_dir>/cards, got {}",
        old_path.display()
    );
    assert_eq!(host.state().history.undo_len(), 1);
    let cmds = host.drain_playback_commands();
    assert!(
        cmds.contains(&PlaybackCommand::Seek(2 * MICROS_PER_SEC)),
        "add_template_clip must emit Seek(start), got {cmds:?}"
    );

    // 2. update_clip_template (partial merge + preset change + cache bust)
    let upd_res = execute_tool(
        &host,
        None,
        "update_clip_template",
        &json!({
            "clip_id": clip_id_str,
            "preset": "dark",
            "params": {
                "title": "新标题"
            }
        }),
    );
    let upd_json = parse_tool_json(&upd_res);
    let new_asset_id = upd_json["asset_id"]
        .as_str()
        .expect("updated asset_id")
        .to_string();
    let new_path = PathBuf::from(upd_json["path"].as_str().expect("updated svg path"));
    assert_ne!(
        new_asset_id, old_asset_id,
        "update_clip_template must assign a new asset_id to bust caches"
    );
    assert_ne!(
        new_path, old_path,
        "update_clip_template must materialize a new content-hashed SVG path"
    );
    assert!(new_path.is_file(), "updated SVG must exist on disk");
    let new_svg_contents = fs::read_to_string(&new_path).expect("read updated svg");
    assert!(new_svg_contents.contains("新标题"));

    // Verify in-memory project state & preserved params
    let snap = host.project_snapshot();
    let clip = snap
        .clip(&ClipId::from(clip_id_str.as_str()))
        .expect("updated clip exists");
    assert_eq!(
        clip.asset_id.as_ref().map(|id| id.as_str()),
        Some(new_asset_id.as_str())
    );
    let binding = clip
        .svg_template
        .as_ref()
        .expect("svg_template binding preserved");
    assert_eq!(binding.preset.as_deref(), Some("dark"));
    assert_eq!(binding.params.get("title"), Some(&json!("新标题")));
    assert_eq!(
        binding.params.get("seal_text"),
        Some(&json!("测试印章")),
        "unpatched params must be preserved during shallow merge"
    );

    // Verify Seek emitted and NO implicit disk overwrite of .ccut.json
    let cmds_after = host.drain_playback_commands();
    assert!(
        cmds_after.contains(&PlaybackCommand::Seek(2 * MICROS_PER_SEC)),
        "update_clip_template must emit Seek(clip.start_us), got {cmds_after:?}"
    );
    assert_eq!(
        fs::read_to_string(&project_file).expect("read sentinel"),
        sentinel,
        "update_clip_template must NOT implicitly overwrite .ccut.json on disk"
    );
    assert_eq!(host.state().history.undo_len(), 2);

    // 2b. No-op update_clip_template must NOT push a redundant Undo entry
    let noop_res = execute_tool(
        &host,
        None,
        "update_clip_template",
        &json!({
            "clip_id": clip_id_str,
            "preset": "dark",
            "params": {
                "title": "新标题"
            }
        }),
    );
    let _ = parse_tool_json(&noop_res);
    assert_eq!(
        host.state().history.undo_len(),
        2,
        "no-op update_clip_template must not create an empty undo entry"
    );

    // 3. Undo restores prior asset_id, preset, and "原标题" cleanly
    let undo_res = execute_tool(&host, None, "history", &json!({ "action": "undo" }));
    let _ = parse_tool_json(&undo_res);

    let snap_after_undo = host.project_snapshot();
    let restored_clip = snap_after_undo
        .clip(&ClipId::from(clip_id_str.as_str()))
        .expect("clip still present after single undo");
    assert_eq!(
        restored_clip.asset_id.as_ref().map(|id| id.as_str()),
        Some(old_asset_id.as_str())
    );
    let restored_binding = restored_clip
        .svg_template
        .as_ref()
        .expect("restored svg_template");
    assert_eq!(restored_binding.preset.as_deref(), Some("cream"));
    assert_eq!(restored_binding.params.get("title"), Some(&json!("原标题")));

    // 4. Second undo removes the added template clip cleanly
    let undo_res2 = execute_tool(&host, None, "history", &json!({ "action": "undo" }));
    let _ = parse_tool_json(&undo_res2);
    assert!(host.project_snapshot().clips.is_empty());
}

#[test]
fn mcp_update_clip_template_rejects_non_template_clip() {
    let mut proj = Project::new("RejectNonTemplate");
    let v1 = proj.video_tracks[0].id.clone();
    let mut solid = Clip::new(v1, ClipKind::Solid, None, 0, 3 * MICROS_PER_SEC);
    solid.color = Rgba::new(0.2, 0.3, 0.4, 1.0);
    let solid_id = solid.id.clone();
    proj.clips.push(solid);

    let host = SharedProjectHost::in_memory(proj).expect("host");
    let res = execute_tool(
        &host,
        None,
        "update_clip_template",
        &json!({
            "clip_id": solid_id.as_str(),
            "params": { "title": "Should Fail" }
        }),
    );
    assert!(
        res.is_error,
        "update_clip_template must fail on a plain non-template clip"
    );
    let err_text = match res.content.first() {
        Some(ToolContent::Text(t)) => t.as_str(),
        _ => "",
    };
    assert!(
        !err_text.to_ascii_lowercase().contains("unknown tool"),
        "tool must be registered, got: {err_text}"
    );
    assert!(
        err_text.to_ascii_lowercase().contains("svg_template")
            || err_text.to_ascii_lowercase().contains("not a"),
        "expected explicit non-template clip error message, got: {err_text}"
    );

    // Missing clip_id returns explicit error
    let missing_res = execute_tool(
        &host,
        None,
        "update_clip_template",
        &json!({
            "clip_id": "nonexistent-clip-id",
            "params": { "title": "Nope" }
        }),
    );
    assert!(missing_res.is_error);
}

#[test]
fn mcp_patch_clip_and_unsaved_project_template_fallback_work() {
    let tmp = TempDirGuard::new("svg_tpl_unsaved_patch");
    let mut proj = Project::new("UnsavedTemplateProj");
    proj.width = 1080;
    proj.height = 1920;

    let host = SharedProjectHost::in_memory(proj).expect("host");
    // Host has NO project_path set; override cache_dir so temp files stay inside tmp.
    host.set_cache_dir(Some(tmp.path.clone()));

    let add_res = execute_tool(
        &host,
        None,
        "add_template_clip",
        &json!({
            "template": "cinema_frame",
            "preset": "cream",
            "params": {
                "title": "缓存目录测试",
                "subtitle": "副标题"
            },
            "start": 1.0,
            "duration": 5.0
        }),
    );
    let add_json = parse_tool_json(&add_res);
    let clip_id = add_json["clip_id"].as_str().expect("clip_id").to_string();
    let asset1 = add_json["asset_id"].as_str().expect("asset_id").to_string();
    let path1 = PathBuf::from(add_json["path"].as_str().expect("path"));
    assert!(path1.starts_with(tmp.path.join("svg_templates")));

    // Patch via patch_clip (template_preset + template_params + clear subtitle via null)
    let patch_res = execute_tool(
        &host,
        None,
        "patch_clip",
        &json!({
            "clip_id": clip_id,
            "template_preset": "",
            "template_params": {
                "title": "补丁后标题",
                "subtitle": null
            }
        }),
    );
    let patch_json = parse_tool_json(&patch_res);
    let updated_fields = patch_json["updated_fields"]
        .as_array()
        .expect("updated_fields array");
    assert!(updated_fields.iter().any(|f| f == "template_preset"));
    assert!(updated_fields.iter().any(|f| f == "template_params"));

    let snap = host.project_snapshot();
    let clip = snap.clip(&ClipId::from(clip_id.as_str())).expect("clip");
    assert_ne!(
        clip.asset_id.as_ref().map(|id| id.as_str()),
        Some(asset1.as_str())
    );
    let binding = clip.svg_template.as_ref().expect("svg_template");
    assert_eq!(binding.preset, None, "empty preset string clears preset");
    assert_eq!(binding.params.get("title"), Some(&json!("补丁后标题")));
    assert!(
        !binding.params.contains_key("subtitle"),
        "null param value removes key during merge"
    );

    // 2. When host.project_path() is unset, patch_clip still prefers existing clip asset parent dir
    let custom_proj_file = tmp.path.join("custom_proj").join("demo.ccut.json");
    let ext_cards_dir = tmp.path.join("custom_proj").join("cards");
    fs::create_dir_all(&ext_cards_dir).expect("create custom_proj/cards");
    let mut proj2 = Project::new("NoPathPatch");
    proj2.width = 1080;
    proj2.height = 1920;
    let host_no_path = SharedProjectHost::in_memory(proj2).expect("host2");
    host_no_path.set_cache_dir(Some(tmp.path.join("other_cache")));
    host_no_path.set_project_path(Some(custom_proj_file));
    let added = execute_tool(
        &host_no_path,
        None,
        "add_template_clip",
        &json!({
            "template": "cinema_frame",
            "preset": "cream",
            "params": { "title": "旧卡片" },
            "start": 0.0,
            "duration": 3.0
        }),
    );
    host_no_path.set_project_path(None);
    let added_json = parse_tool_json(&added);
    let cid2 = added_json["clip_id"].as_str().unwrap().to_string();
    let p_initial = PathBuf::from(added_json["path"].as_str().unwrap());
    assert!(p_initial.starts_with(&ext_cards_dir));

    let patched2 = execute_tool(
        &host_no_path,
        None,
        "patch_clip",
        &json!({
            "clip_id": cid2,
            "template_params": { "title": "同目录补丁" }
        }),
    );
    assert!(!patched2.is_error, "patch_clip should succeed: {patched2:?}");
    let snap2 = host_no_path.project_snapshot();
    let c2 = snap2.clip(&ClipId::from(cid2.as_str())).unwrap();
    let a2 = snap2.asset(c2.asset_id.as_ref().unwrap()).unwrap();
    assert!(
        Path::new(&a2.path).starts_with(&ext_cards_dir),
        "patch_clip must keep existing clip asset parent dir when host project_path is unset, got {}",
        a2.path
    );
}
