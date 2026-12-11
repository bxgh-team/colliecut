use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::thread;

use mcp_server::{
    ENV_LIBRARY_DB, ENV_LIBRARY_DIR, SharedProjectHost, StoryboardSpec, ToolContent,
    compile_storyboard_into_project, execute_tool, tool_definitions,
};
use project_model::{ClipKind, DelogoMode, Project};
use serde_json::{Value, json};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct LibraryEnvGuard {
    _lock: MutexGuard<'static, ()>,
    prev_db: Option<std::ffi::OsString>,
    prev_dir: Option<std::ffi::OsString>,
}

impl LibraryEnvGuard {
    fn set(db_path: &Path, lib_dir: Option<&Path>) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_db = std::env::var_os(ENV_LIBRARY_DB);
        let prev_dir = std::env::var_os(ENV_LIBRARY_DIR);
        unsafe {
            std::env::set_var(ENV_LIBRARY_DB, db_path);
            match lib_dir {
                Some(dir) => std::env::set_var(ENV_LIBRARY_DIR, dir),
                None => std::env::remove_var(ENV_LIBRARY_DIR),
            }
        }
        Self {
            _lock: lock,
            prev_db,
            prev_dir,
        }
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

struct TempDir {
    path: PathBuf,
}

impl TempDir {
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
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn generate_video(path: &Path, width: u32, height: u32, color: &str, duration_s: u32) {
    let out = Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={color}:s={width}x{height}:r=24:d={duration_s}"),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            path.to_str().unwrap(),
        ])
        .output()
        .expect("ffmpeg must be installed");
    assert!(
        out.status.success(),
        "ffmpeg failed for {}:\n{}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn call_json(host: &SharedProjectHost, name: &str, args: Value) -> Value {
    let res = execute_tool(host, None, name, &args);
    assert!(
        !res.is_error,
        "tool '{name}' returned error: {:?}",
        res.content
    );
    for item in &res.content {
        if let ToolContent::Text(text) = item {
            return serde_json::from_str(text).unwrap_or_else(|e| {
                panic!("tool '{name}' returned invalid JSON: {e}\n{text}")
            });
        }
    }
    panic!("tool '{name}' returned no text content");
}

#[test]
fn mcp_tool_catalog_registers_all_5_library_tools_and_add_clip_inherit_delogo() {
    let defs = tool_definitions();
    assert!(
        defs.len() >= 73,
        "expected >= 73 MCP tools, got {}",
        defs.len()
    );

    for name in [
        "library_config",
        "library_add_root",
        "library_scan",
        "library_search",
        "library_remember",
    ] {
        let def = defs
            .iter()
            .find(|d| d.name == name)
            .unwrap_or_else(|| panic!("tool '{name}' must be registered in tool_definitions()"));
        assert!(!def.description.is_empty());
        assert_eq!(def.input_schema["type"], "object");
    }

    let add_clip = defs
        .iter()
        .find(|d| d.name == "add_clip")
        .expect("add_clip tool definition");
    assert_eq!(
        add_clip.input_schema["properties"]["inherit_delogo"]["type"],
        "boolean",
        "add_clip schema must declare inherit_delogo boolean property"
    );

    let download_media = defs
        .iter()
        .find(|d| d.name == "download_media")
        .expect("download_media tool definition");
    assert_eq!(
        download_media.input_schema["properties"]["output_dir"]["type"],
        "string",
        "download_media schema must declare optional output_dir string property"
    );
}

#[test]
fn mcp_library_config_scan_remember_and_search_end_to_end() {
    let tmp = TempDir::new("colliecut_lib_mcp_e2e");
    let db_path = tmp.path.join("asset_library.sqlite");
    let custom_default_dir = tmp.path.join("custom_default_lib");
    let zen_root = tmp.path.join("zen_footage");
    fs::create_dir_all(&zen_root).expect("create zen_footage");

    let _env = LibraryEnvGuard::set(&db_path, None);

    let bamboo_mp4 = zen_root.join("01_竹林微风.mp4");
    let neon_mp4 = zen_root.join("02_雨夜霓虹.mp4");
    generate_video(&bamboo_mp4, 1280, 720, "#114422", 2);
    generate_video(&neon_mp4, 720, 1280, "#221144", 3);

    let host = SharedProjectHost::in_memory(Project::new("Library MCP E2E"))
        .expect("in-memory host");

    // 1. library_config: set custom default_dir
    let cfg = call_json(
        &host,
        "library_config",
        json!({ "default_dir": custom_default_dir.to_string_lossy() }),
    );
    assert_eq!(cfg["source"], "custom");
    assert!(custom_default_dir.is_dir());
    assert!(
        cfg["roots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["path"].as_str().unwrap().contains("custom_default_lib")),
        "setting default_dir must auto-register it in roots: {cfg}"
    );

    // 2. library_add_root: register zen_footage with CJK label
    let root = call_json(
        &host,
        "library_add_root",
        json!({
            "path": zen_root.to_string_lossy(),
            "label": "禅意素材库"
        }),
    );
    assert_eq!(root["label"], "禅意素材库");

    // 3. library_scan (fast mode)
    let scan = call_json(&host, "library_scan", json!({ "fast": true }));
    assert!(
        scan["roots_scanned"].as_u64().unwrap() >= 2,
        "expected >= 2 roots scanned, got {scan}"
    );
    assert_eq!(scan["indexed_new_or_updated"].as_u64().unwrap(), 2);

    // 4. library_remember: attach CJK mood tags, notes, delogos, and favorite range to bamboo_mp4
    let mem = call_json(
        &host,
        "library_remember",
        json!({
            "path": bamboo_mp4.to_string_lossy(),
            "tags": ["禅意", "黑白", "竹林"],
            "notes": "空镜头竹林慢摇，右上角有平台角标",
            "delogos": [
                { "x": 0.80, "y": 0.04, "w": 0.16, "h": 0.08, "mode": "edge_inpaint" }
            ],
            "ranges": [
                { "start": 0.2, "end": 1.6, "label": "竹叶特写", "mood": "禅意" }
            ]
        }),
    );
    assert_eq!(mem["delogos"].as_array().unwrap().len(), 1);
    assert_eq!(mem["ranges"].as_array().unwrap().len(), 1);
    assert_eq!(mem["mood_tags"].as_array().unwrap().len(), 3);

    // 5. library_search: CJK mood tag + has_delogo + landscape
    let search_zen = call_json(
        &host,
        "library_search",
        json!({
            "query": "禅意",
            "tag": "竹林",
            "orientation": "landscape",
            "kind": "video",
            "has_delogo": true,
            "limit": 10
        }),
    );
    assert_eq!(search_zen["count"], 1, "expected 1 matching bamboo clip: {search_zen}");
    let item = &search_zen["items"][0];
    assert_eq!(item["name"], "01_竹林微风.mp4");
    assert_eq!(item["orientation"], "landscape");
    assert_eq!(item["delogos"].as_array().unwrap().len(), 1);
    assert_eq!(item["ranges"].as_array().unwrap().len(), 1);

    // 6. library_search: portrait filter returns only neon_mp4
    let search_portrait = call_json(
        &host,
        "library_search",
        json!({
            "orientation": "portrait",
            "min_duration": 2.5
        }),
    );
    assert_eq!(search_portrait["count"], 1, "expected 1 portrait clip: {search_portrait}");
    assert_eq!(search_portrait["items"][0]["name"], "02_雨夜霓虹.mp4");

    // 7. library_config: reset_default returns source to os_default
    let reset = call_json(&host, "library_config", json!({ "reset_default": true }));
    assert_eq!(reset["source"], "os_default");
}

#[test]
fn mcp_add_clip_inherits_remembered_delogos_and_supports_opt_out() {
    let tmp = TempDir::new("colliecut_lib_add_clip");
    let db_path = tmp.path.join("asset_library.sqlite");
    let lib_dir = tmp.path.join("library");
    fs::create_dir_all(&lib_dir).expect("create library dir");

    let _env = LibraryEnvGuard::set(&db_path, Some(&lib_dir));

    let original_mp4 = lib_dir.join("watermarked_source.mp4");
    generate_video(&original_mp4, 1280, 720, "#334455", 2);

    // Copy to a completely separate directory/filename to prove content-hash matching.
    let other_dir = tmp.path.join("another_project_media");
    fs::create_dir_all(&other_dir).expect("create other dir");
    let copied_mp4 = other_dir.join("reused_shot.mp4");
    fs::copy(&original_mp4, &copied_mp4).expect("copy mp4");

    let host = SharedProjectHost::in_memory(Project::new("AddClip Delogo Inheritance"))
        .expect("in-memory host");

    // Remember 2 delogo regions on the original path.
    let mem = call_json(
        &host,
        "library_remember",
        json!({
            "path": original_mp4.to_string_lossy(),
            "delogos": [
                { "x": 0.78, "y": 0.03, "w": 0.18, "h": 0.07, "feather": 0.012, "mode": "edge_inpaint" },
                { "x": 0.04, "y": 0.88, "w": 0.22, "h": 0.09, "feather": 0.02, "mode": "soft_blur" }
            ]
        }),
    );
    assert_eq!(mem["delogos"].as_array().unwrap().len(), 2);

    // Import the copied file from a different path.
    let imported = call_json(
        &host,
        "import_media",
        json!({ "paths": [copied_mp4.to_string_lossy()] }),
    );
    let asset_id = imported["imported"][0]["asset_id"]
        .as_str()
        .expect("imported asset_id")
        .to_string();

    // 1. Default add_clip (inherit_delogo defaults to true) -> inherits 2 delogos in 1 atomic Undo step.
    let added = call_json(
        &host,
        "add_clip",
        json!({ "asset_id": asset_id, "start": 0.0 }),
    );
    assert_eq!(added["inherited_delogos"], 2);

    {
        let project = host.project_snapshot();
        let vclips: Vec<_> = project
            .clips
            .iter()
            .filter(|c| c.kind == ClipKind::Video)
            .collect();
        assert_eq!(vclips.len(), 1);
        let delogos = vclips[0]
            .effects
            .expect("inherited ClipEffects must be present")
            .all_delogos();
        assert_eq!(delogos.len(), 2);
        assert_eq!(delogos[0].mode, DelogoMode::EdgeInpaint);
        assert_eq!(delogos[1].mode, DelogoMode::SoftBlur);
    }

    // Undo once -> clip (and inherited delogos) must be atomically removed in 1 step!
    let undo_res = call_json(&host, "history", json!({ "action": "undo" }));
    assert_eq!(undo_res["performed"], true);
    assert!(
        host.project_snapshot().clips.is_empty(),
        "single Undo must atomically remove clip and its inherited delogos"
    );

    // 2. Opt-out: add_clip with inherit_delogo: false -> 0 delogos.
    let added_opt_out = call_json(
        &host,
        "add_clip",
        json!({
            "asset_id": asset_id,
            "start": 0.0,
            "inherit_delogo": false
        }),
    );
    assert_eq!(added_opt_out["inherited_delogos"], 0);
    {
        let project = host.project_snapshot();
        let vclips: Vec<_> = project
            .clips
            .iter()
            .filter(|c| c.kind == ClipKind::Video)
            .collect();
        assert_eq!(vclips.len(), 1);
        assert!(
            vclips[0]
                .effects
                .is_none_or(|fx| fx.all_delogos().is_empty()),
            "inherit_delogo: false must leave clip with 0 delogos"
        );
    }
}

#[test]
fn mcp_download_media_defaults_to_library_downloads_and_indexes() {
    let tmp = TempDir::new("colliecut_lib_download");
    let db_path = tmp.path.join("asset_library.sqlite");
    let lib_dir = tmp.path.join("default_lib");
    fs::create_dir_all(&lib_dir).expect("create default_lib");

    let _env = LibraryEnvGuard::set(&db_path, Some(&lib_dir));

    let payload_mp4 = tmp.path.join("serve_source.mp4");
    generate_video(&payload_mp4, 640, 360, "#445566", 1);
    let bytes = fs::read(&payload_mp4).expect("read sample mp4");

    // Serve 2 sequential HTTP responses on a local ephemeral port.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
    let port = listener.local_addr().unwrap().port();
    let bytes_for_server = bytes.clone();
    let server_handle = thread::spawn(move || {
        for _ in 0..2 {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes_for_server.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&bytes_for_server);
                let _ = stream.flush();
            }
        }
    });

    // Host has cache_dir = None -> download_media must default to <effective_default_library_dir>/downloads.
    let host = SharedProjectHost::in_memory(Project::new("Download Default Dir"))
        .expect("in-memory host");

    let dl1 = call_json(
        &host,
        "download_media",
        json!({
            "url": format!("http://127.0.0.1:{port}/zen_stream.mp4")
        }),
    );
    let expected_default_dest = lib_dir.join("downloads").join("zen_stream.mp4");
    assert!(
        expected_default_dest.is_file(),
        "expected download at {}, got tool response: {dl1}",
        expected_default_dest.display()
    );

    // Best-effort single-file indexing should make it immediately searchable via library_search.
    let hits = call_json(
        &host,
        "library_search",
        json!({ "query": "zen_stream" }),
    );
    assert_eq!(
        hits["count"], 1,
        "downloaded media must be indexed in asset library: {hits}"
    );

    // Explicit output_dir override must take precedence over default library dir,
    // and must NOT pollute library_roots or auto-index into the library even when DB already exists.
    assert!(
        db_path.is_file(),
        "asset_library.sqlite must already exist before explicit output_dir download"
    );
    let explicit_dir = tmp.path.join("explicit_downloads");
    let dl2 = call_json(
        &host,
        "download_media",
        json!({
            "url": format!("http://127.0.0.1:{port}/custom_place.mp4"),
            "output_dir": explicit_dir.to_string_lossy()
        }),
    );
    let expected_explicit_dest = explicit_dir.join("custom_place.mp4");
    assert!(
        expected_explicit_dest.is_file(),
        "expected explicit output_dir download at {}, got: {dl2}",
        expected_explicit_dest.display()
    );

    let cfg_after_explicit = call_json(&host, "library_config", json!({}));
    let roots_after = cfg_after_explicit["roots"]
        .as_array()
        .expect("roots array");
    assert_eq!(
        roots_after.len(),
        1,
        "explicit output_dir must NOT add a new library_root: {cfg_after_explicit}"
    );
    assert!(
        roots_after
            .iter()
            .all(|r| !r["path"].as_str().unwrap_or("").contains("explicit_downloads")),
        "explicit_downloads must not be registered in library_roots: {cfg_after_explicit}"
    );
    let explicit_hits = call_json(
        &host,
        "library_search",
        json!({ "query": "custom_place" }),
    );
    assert_eq!(
        explicit_hits["count"], 0,
        "explicit output_dir download must not be indexed into asset library: {explicit_hits}"
    );

    let _ = server_handle.join();
}

#[test]
fn mcp_add_clip_and_search_without_db_do_not_create_empty_sqlite_file() {
    let tmp = TempDir::new("colliecut_lib_no_empty_db");
    let db_path = tmp.path.join("never_created.sqlite");
    let lib_dir = tmp.path.join("lib");
    let _env = LibraryEnvGuard::set(&db_path, Some(&lib_dir));

    let clip_mp4 = tmp.path.join("plain.mp4");
    generate_video(&clip_mp4, 640, 360, "#223344", 1);

    let host = SharedProjectHost::in_memory(Project::new("No Empty DB"))
        .expect("in-memory host");

    let empty_search = call_json(&host, "library_search", json!({ "query": "anything" }));
    assert_eq!(empty_search["count"], 0);
    assert!(
        !db_path.exists(),
        "library_search must not create an empty SQLite file when none exists"
    );

    let imported = call_json(
        &host,
        "import_media",
        json!({ "paths": [clip_mp4.to_string_lossy()] }),
    );
    let asset_id = imported["imported"][0]["asset_id"]
        .as_str()
        .expect("asset_id")
        .to_string();
    let added = call_json(&host, "add_clip", json!({ "asset_id": asset_id }));
    assert_eq!(added["inherited_delogos"], 0);
    assert!(
        !db_path.exists(),
        "add_clip must not create an empty SQLite file when library DB does not exist"
    );

    // Compiling a storyboard with library://missing.mp4 when DB does not exist must fail
    // AND must NOT create an empty asset_library.sqlite file.
    let spec: StoryboardSpec = serde_json::from_value(json!({
        "name": "Missing Library DB",
        "normalize_lufs": null,
        "beats": [{
            "duration": 1.0,
            "shots": [{ "path": "library://missing.mp4" }]
        }]
    }))
    .expect("valid storyboard spec");
    let mut project = Project::new("Missing Library URI");
    let err = compile_storyboard_into_project(&mut project, &spec, Some(&tmp.path), Some(&tmp.path))
        .expect_err("compiling library:// URI without existing DB must fail");
    assert!(
        err.contains("library://") || err.contains("asset library"),
        "expected clear missing-library error, got: {err}"
    );
    assert!(
        !db_path.exists(),
        "compiling library://missing.mp4 must not create an empty SQLite file when DB does not exist"
    );
}

#[test]
fn mcp_library_remember_rejects_non_string_range_label() {
    let tmp = TempDir::new("colliecut_lib_bad_range_label");
    let db_path = tmp.path.join("asset_library.sqlite");
    let lib_dir = tmp.path.join("lib");
    fs::create_dir_all(&lib_dir).expect("create lib dir");
    let _env = LibraryEnvGuard::set(&db_path, Some(&lib_dir));

    let clip_mp4 = lib_dir.join("sample.mp4");
    generate_video(&clip_mp4, 640, 360, "#224466", 1);

    let host = SharedProjectHost::in_memory(Project::new("Bad Range Label"))
        .expect("in-memory host");
    let res = execute_tool(
        &host,
        None,
        "library_remember",
        &json!({
            "path": clip_mp4.to_string_lossy(),
            "ranges": [
                { "start": 0.0, "end": 0.5, "label": 123 }
            ]
        }),
    );
    assert!(
        res.is_error,
        "non-string range label must be rejected with InvalidArg: {:?}",
        res.content
    );
    assert!(
        !db_path.exists(),
        "invalid argument must be rejected before opening/creating SQLite DB"
    );
}
