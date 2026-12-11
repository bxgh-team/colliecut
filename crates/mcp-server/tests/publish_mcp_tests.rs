use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use mcp_server::{SharedProjectHost, execute_tool, tool_definitions};
use project_model::Project;
use serde_json::{Value, json};
use speech_engine::publish::{
    PUBLISH_SCHEMA_VERSION, PublishCompliance, PublishManifest, PublishPlatform, PublishVideoInfo,
    default_platform_spec,
};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "colliecut_publish_mcp_{label}_{}_{id}",
            std::process::id()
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
    assert!(!res.is_error, "expected Ok tool result, got error: {res:?}");
    let text = res
        .content
        .iter()
        .find_map(|c| match c {
            mcp_server::ToolContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .expect("expected text content in ToolResult");
    serde_json::from_str(text).expect("tool text content should be valid JSON")
}

fn error_text(res: &mcp_server::ToolResult) -> String {
    assert!(res.is_error, "expected error ToolResult, got Ok: {res:?}");
    res.content
        .iter()
        .filter_map(|c| match c {
            mcp_server::ToolContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn generate_tiny_mp4(path: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=#203040:s=360x640:r=15:d=0.6",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(path)
        .status()
        .expect("spawn ffmpeg to generate tiny mp4");
    assert!(status.success(), "ffmpeg failed generating {}", path.display());
}

#[test]
fn publish_tools_and_list_plugins_publish_category_are_registered_in_schema() {
    let defs = tool_definitions();

    let prep = defs
        .iter()
        .find(|d| d.name == "prepare_publish_kit")
        .expect("prepare_publish_kit must be registered in tool_definitions()");
    assert_eq!(prep.input_schema["type"], "object");
    let prep_props = prep.input_schema["properties"]
        .as_object()
        .expect("prepare_publish_kit properties");
    for key in [
        "project_path",
        "video_path",
        "out_dir",
        "platforms",
        "overwrite",
        "cover_at_sec",
        "cover_crop_anchor",
    ] {
        assert!(
            prep_props.contains_key(key),
            "prepare_publish_kit schema missing property '{key}'"
        );
    }
    assert!(!prep.read_only);

    let pub_tool = defs
        .iter()
        .find(|d| d.name == "publish_video")
        .expect("publish_video must be registered in tool_definitions()");
    assert_eq!(pub_tool.input_schema["type"], "object");
    let pub_props = pub_tool.input_schema["properties"]
        .as_object()
        .expect("publish_video properties");
    for key in [
        "manifest_path",
        "platforms",
        "platform_overrides",
        "plugin_id",
        "chrome_profile",
        "skip_check",
    ] {
        assert!(
            pub_props.contains_key(key),
            "publish_video schema missing property '{key}'"
        );
    }
    assert_eq!(pub_tool.input_schema["required"], json!(["manifest_path"]));
    assert!(!pub_tool.read_only);

    let list_plugins = defs
        .iter()
        .find(|d| d.name == "list_plugins")
        .expect("list_plugins must be registered in tool_definitions()");
    let cat_enum = list_plugins.input_schema["properties"]["category"]["enum"]
        .as_array()
        .expect("list_plugins category enum");
    assert!(
        cat_enum.iter().any(|v| v == "publish"),
        "list_plugins category enum must document 'publish', got {cat_enum:?}"
    );
}

#[test]
fn list_plugins_accepts_publish_category_filter() {
    let host = SharedProjectHost::in_memory(Project::new("PublishPluginFilter")).unwrap();
    let res = execute_tool(
        &host,
        None,
        "list_plugins",
        &json!({ "category": "publish" }),
    );
    let payload = parse_tool_json(&res);
    assert!(payload["plugins"].is_array());
    assert!(payload["plugins_dir"].is_string());
    assert_eq!(
        payload["count"].as_u64().unwrap() as usize,
        payload["plugins"].as_array().unwrap().len()
    );
}

#[test]
fn prepare_publish_kit_tool_requires_path_or_uses_host_project_path() {
    let host = SharedProjectHost::in_memory(Project::new("PublishKitMcp")).unwrap();

    // Missing project_path & video_path on a host with no open project_path -> InvalidArg error
    let err_res = execute_tool(&host, None, "prepare_publish_kit", &json!({}));
    let msg = error_text(&err_res);
    assert!(
        msg.contains("project_path"),
        "expected clear project_path error, got: {msg}"
    );

    // Prepare real project dir with MP4 + SRT + host.set_project_path
    let dir = TempDirGuard::new("prep_host_path");
    let mp4 = dir.path.join("demo_MV.mp4");
    generate_tiny_mp4(&mp4);
    fs::write(
        dir.path.join("lyrics.srt"),
        "1\n00:00:00,000 --> 00:00:00,500\n风从街角吹过\n",
    )
    .unwrap();
    let sb_path = dir.path.join("storyboard.json");
    fs::write(
        &sb_path,
        r#"{"name":"晚风测试","subtitles":{"path":"lyrics.srt"}}"#,
    )
    .unwrap();
    host.set_project_path(Some(sb_path));

    let ok_res = execute_tool(
        &host,
        None,
        "prepare_publish_kit",
        &json!({
            "platforms": ["douyin", "xiaohongshu"],
            "cover_crop_anchor": "top"
        }),
    );
    let out = parse_tool_json(&ok_res);

    let manifest_path = PathBuf::from(out["manifest_path"].as_str().expect("manifest_path"));
    let summary_path = PathBuf::from(out["summary_path"].as_str().expect("summary_path"));
    assert!(manifest_path.is_file(), "publish.json must exist");
    assert!(summary_path.is_file(), "publish_summary.md must exist");
    assert_eq!(out["reused_existing_copy"], false);
    assert!(out["lyrics_excerpt"].as_str().unwrap().contains("风从街角吹过"));
    assert!(out["covers"]["9:16"].is_string());
    assert!(out["covers"]["3:4"].is_string());
    assert!(out["covers"]["16:9"].is_string());
    assert_eq!(out["compliance"]["passed"], true);
    assert!(out["platforms"]["douyin"].is_object());
    assert!(out["platforms"]["xiaohongshu"].is_object());
    assert!(out["platforms"].get("bilibili").is_none());
}

#[test]
fn publish_video_blocks_forbidden_short_drama_token_and_persists_manifest() {
    let dir = TempDirGuard::new("publish_compliance_block");
    let video_path = dir.path.join("clip_MV.mp4");
    fs::write(&video_path, b"dummy mp4").unwrap();

    let covers_dir = dir.path.join("publish").join("covers");
    fs::create_dir_all(&covers_dir).unwrap();
    let c9 = covers_dir.join("cover_9x16.jpg");
    let c3 = covers_dir.join("cover_3x4.jpg");
    let c16 = covers_dir.join("cover_16x9.jpg");
    fs::write(&c9, b"jpg").unwrap();
    fs::write(&c3, b"jpg").unwrap();
    fs::write(&c16, b"jpg").unwrap();

    let mut covers = BTreeMap::new();
    covers.insert("9:16".to_string(), c9.to_string_lossy().into_owned());
    covers.insert("3:4".to_string(), c3.to_string_lossy().into_owned());
    covers.insert("16:9".to_string(), c16.to_string_lossy().into_owned());

    let mut platforms = BTreeMap::new();
    for &p in PublishPlatform::all() {
        platforms.insert(
            p.as_str().to_string(),
            default_platform_spec(p, "晚风里的歌", "正常文案", false),
        );
    }

    let manifest = PublishManifest {
        schema_version: PUBLISH_SCHEMA_VERSION.to_string(),
        title: "晚风里的歌".to_string(),
        project_dir: dir.path.to_string_lossy().into_owned(),
        video: PublishVideoInfo {
            path: video_path.to_string_lossy().into_owned(),
            width: 1080,
            height: 1920,
            duration_sec: 45.0,
            size_bytes: 9,
        },
        covers,
        compliance: PublishCompliance {
            passed: true,
            errors: Vec::new(),
            warnings: Vec::new(),
        },
        platforms,
    };
    let manifest_path = dir.path.join("publish").join("publish.json");
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let host = SharedProjectHost::in_memory(Project::new("PublishBlock")).unwrap();
    let res = execute_tool(
        &host,
        None,
        "publish_video",
        &json!({
            "manifest_path": manifest_path.to_string_lossy(),
            "plugin_id": "must_never_spawn_plugin",
            "platforms": ["douyin"],
            "platform_overrides": {
                "douyin": {
                    "title": "卷一 晚风再起",
                    "tags": ["原声"]
                }
            }
        }),
    );

    let err = error_text(&res);
    assert!(
        err.contains("卷一") && !err.contains("must_never_spawn_plugin"),
        "expected compliance error mentioning '卷一' without invoking plugin, got: {err}"
    );

    let updated_raw = fs::read_to_string(&manifest_path).expect("read updated publish.json");
    let updated: PublishManifest = serde_json::from_str(&updated_raw).expect("parse publish.json");
    assert_eq!(updated.platforms["douyin"].title, "卷一 晚风再起");
    assert_eq!(updated.platforms["douyin"].tags, vec!["原声".to_string()]);
    assert!(!updated.compliance.passed);
    assert!(updated.compliance.errors.iter().any(|e| e.contains("卷一")));
}

#[test]
fn publish_video_rejects_unknown_platforms_before_writing_and_supports_skip_check() {
    let dir = TempDirGuard::new("publish_unknown_and_skip");
    let video_path = dir.path.join("clip_MV.mp4");
    fs::write(&video_path, b"dummy mp4").unwrap();

    let covers_dir = dir.path.join("publish").join("covers");
    fs::create_dir_all(&covers_dir).unwrap();
    let c9 = covers_dir.join("cover_9x16.jpg");
    let c3 = covers_dir.join("cover_3x4.jpg");
    let c16 = covers_dir.join("cover_16x9.jpg");
    fs::write(&c9, b"jpg").unwrap();
    fs::write(&c3, b"jpg").unwrap();
    fs::write(&c16, b"jpg").unwrap();

    let mut covers = BTreeMap::new();
    covers.insert("9:16".to_string(), c9.to_string_lossy().into_owned());
    covers.insert("3:4".to_string(), c3.to_string_lossy().into_owned());
    covers.insert("16:9".to_string(), c16.to_string_lossy().into_owned());

    let mut platforms = BTreeMap::new();
    for &p in PublishPlatform::all() {
        platforms.insert(
            p.as_str().to_string(),
            default_platform_spec(p, "晚风里的歌", "正常文案", false),
        );
    }

    let manifest = PublishManifest {
        schema_version: PUBLISH_SCHEMA_VERSION.to_string(),
        title: "晚风里的歌".to_string(),
        project_dir: dir.path.to_string_lossy().into_owned(),
        video: PublishVideoInfo {
            path: video_path.to_string_lossy().into_owned(),
            width: 1080,
            height: 1920,
            duration_sec: 45.0,
            size_bytes: 9,
        },
        covers,
        compliance: PublishCompliance {
            passed: true,
            errors: Vec::new(),
            warnings: Vec::new(),
        },
        platforms,
    };
    let manifest_path = dir.path.join("publish").join("publish.json");
    let original_json = serde_json::to_string_pretty(&manifest).unwrap();
    fs::write(&manifest_path, &original_json).unwrap();

    let host = SharedProjectHost::in_memory(Project::new("PublishUnknownSkip")).unwrap();

    // 1. Unknown platform typos ("duoyin", "xhs") must be rejected before modifying publish.json
    for typo in ["duoyin", "xhs"] {
        let res = execute_tool(
            &host,
            None,
            "publish_video",
            &json!({
                "manifest_path": manifest_path.to_string_lossy(),
                "platforms": [typo],
                "platform_overrides": {
                    "douyin": { "title": "不应被写入" }
                }
            }),
        );
        let err = error_text(&res);
        assert!(
            err.contains("unknown platform") && err.contains(typo),
            "expected invalid-arg error for typo '{typo}', got: {err}"
        );
        assert_eq!(
            fs::read_to_string(&manifest_path).unwrap(),
            original_json,
            "publish.json must remain untouched after rejecting unknown platform '{typo}'"
        );
    }

    // 2. skip_check: true bypasses compliance failure and proceeds to plugin dispatch
    let skip_res = execute_tool(
        &host,
        None,
        "publish_video",
        &json!({
            "manifest_path": manifest_path.to_string_lossy(),
            "plugin_id": "nonexistent_skip_check_probe_plugin",
            "platforms": ["douyin"],
            "skip_check": true,
            "platform_overrides": {
                "douyin": { "title": "第一幕 跳过预检测试" }
            }
        }),
    );
    let skip_err = error_text(&skip_res);
    assert!(
        skip_err.contains("nonexistent_skip_check_probe_plugin")
            && !skip_err.contains("publish compliance check failed"),
        "expected skip_check=true to bypass compliance block and reach plugin lookup, got: {skip_err}"
    );

    // Compliance result must still be persisted in publish.json even when skip_check=true
    let updated: PublishManifest =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert!(!updated.compliance.passed);
    assert!(updated.compliance.errors.iter().any(|e| e.contains("第一幕")));
}
