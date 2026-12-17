//! Architectural guardrail tests preventing schema / control-plane drift between
//! `project-model`, `schemas/storyboard.schema.json`, `storyboard.rs`, `surgical.rs`, and MCP tools.

use std::path::PathBuf;

use mcp_server::storyboard::{StoryboardSpec, compile_storyboard_into_project};
use mcp_server::surgical::{ClipPatchSpec, apply_clip_patch, inspect_project_at};
use mcp_server::tools::{SharedProjectHost, execute_tool, tool_definitions};
use project_model::{
    AudioEnhance, AudioEqPreset, BlendMode, Clip, ClipId, ClipKind, LinkId, Project,
    TextAnimation, TransitionKind,
};
use serde_json::{Value, json};

fn load_storyboard_schema() -> Value {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let schema_path = manifest_dir
        .join("..")
        .join("..")
        .join("schemas")
        .join("storyboard.schema.json");
    let raw = std::fs::read_to_string(&schema_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", schema_path.display()));
    serde_json::from_str(&raw).expect("storyboard.schema.json must be valid JSON")
}

#[test]
fn transition_kinds_stay_in_sync_across_model_schema_and_mcp() {
    let schema = load_storyboard_schema();
    let sb_enum: Vec<&str> = schema["definitions"]["transition"]["properties"]["kind"]["enum"]
        .as_array()
        .expect("storyboard transition enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    let defs = tool_definitions();
    let tr_tool = defs
        .iter()
        .find(|d| d.name == "set_transition")
        .expect("set_transition MCP tool");
    let mcp_enum: Vec<&str> = tr_tool.input_schema["properties"]["kind"]["enum"]
        .as_array()
        .expect("set_transition kind enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    for &kind in &TransitionKind::ALL {
        let slug = kind.slug();
        assert_eq!(
            TransitionKind::from_slug(slug),
            Some(kind),
            "TransitionKind::from_slug roundtrip failed for '{slug}'"
        );
        assert!(
            sb_enum.contains(&slug),
            "schemas/storyboard.schema.json missing transition '{slug}'"
        );
        assert!(
            mcp_enum.contains(&slug),
            "MCP set_transition schema missing transition '{slug}'"
        );
    }
}

#[test]
fn text_animations_and_atmosphere_fx_stay_in_sync_across_schema_and_mcp() {
    let schema = load_storyboard_schema();
    let anim_enum: Vec<&str> = schema["definitions"]["textAnimation"]["enum"]
        .as_array()
        .expect("storyboard textAnimation enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    let defs = tool_definitions();
    let title_tool = defs
        .iter()
        .find(|d| d.name == "set_title_style")
        .expect("set_title_style MCP tool");
    let mcp_anim_enum: Vec<&str> = title_tool.input_schema["properties"]["animation"]["enum"]
        .as_array()
        .expect("set_title_style animation enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    for &anim in &TextAnimation::ALL {
        let slug = anim.slug();
        assert_eq!(TextAnimation::from_slug(slug), Some(anim));
        assert!(
            anim_enum.contains(&slug),
            "schemas/storyboard.schema.json missing textAnimation '{slug}'"
        );
        assert!(
            mcp_anim_enum.contains(&slug),
            "MCP set_title_style schema missing animation '{slug}'"
        );
    }

    let shot_props = schema["definitions"]["shot"]["properties"]
        .as_object()
        .expect("shot properties");
    let fx_tool = defs
        .iter()
        .find(|d| d.name == "set_effects")
        .expect("set_effects MCP tool");
    let mcp_fx_props = fx_tool.input_schema["properties"]
        .as_object()
        .expect("set_effects properties");

    for field in [
        "bloom",
        "chromatic_aberration",
        "glitch",
        "light_leak",
        "camera_shake",
        "vhs",
        "blur_radius",
        "vignette",
        "film_grain",
    ] {
        assert!(
            shot_props.contains_key(field),
            "schemas/storyboard.schema.json shot missing FX '{field}'"
        );
        assert!(
            mcp_fx_props.contains_key(field),
            "MCP set_effects schema missing FX '{field}'"
        );
    }
}

#[test]
fn blend_modes_and_audio_eq_presets_stay_in_sync_across_model_schema_and_mcp() {
    let schema = load_storyboard_schema();
    let defs = tool_definitions();
    assert_eq!(defs.len(), 74, "MCP tool catalog must remain 74 tools");

    // 1. BlendMode parity across project-model, storyboard.schema.json, set_effects, and patch_clip
    let sb_blend_enum: Vec<&str> = schema["definitions"]["blendMode"]["enum"]
        .as_array()
        .expect("storyboard definitions.blendMode.enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    let fx_tool = defs
        .iter()
        .find(|d| d.name == "set_effects")
        .expect("set_effects MCP tool");
    let mcp_fx_blend_enum: Vec<&str> = fx_tool.input_schema["properties"]["blend_mode"]["enum"]
        .as_array()
        .expect("MCP set_effects blend_mode enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    let patch_tool = defs
        .iter()
        .find(|d| d.name == "patch_clip")
        .expect("patch_clip MCP tool");
    let mcp_patch_blend_enum: Vec<&str> =
        patch_tool.input_schema["properties"]["blend_mode"]["enum"]
            .as_array()
            .expect("MCP patch_clip blend_mode enum")
            .iter()
            .filter_map(Value::as_str)
            .collect();

    assert_eq!(sb_blend_enum.len(), BlendMode::ALL.len());
    assert_eq!(mcp_fx_blend_enum.len(), BlendMode::ALL.len());
    assert_eq!(mcp_patch_blend_enum.len(), BlendMode::ALL.len());

    for &mode in &BlendMode::ALL {
        let slug = mode.as_str();
        let serde_name = serde_json::to_value(mode)
            .expect("serialize BlendMode")
            .as_str()
            .expect("BlendMode serde string")
            .to_string();
        assert_eq!(slug, serde_name);
        assert_eq!(BlendMode::from_str_loose(slug), Some(mode));
        assert!(
            sb_blend_enum.contains(&slug),
            "storyboard.schema.json missing blendMode '{slug}'"
        );
        assert!(
            mcp_fx_blend_enum.contains(&slug),
            "MCP set_effects missing blend_mode '{slug}'"
        );
        assert!(
            mcp_patch_blend_enum.contains(&slug),
            "MCP patch_clip missing blend_mode '{slug}'"
        );
    }

    for layer_def in ["shot", "overlay", "title", "subtitles", "titleCard", "brandFrame"] {
        let props = schema["definitions"][layer_def]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("storyboard definition '{layer_def}' properties"));
        assert!(
            props.contains_key("blend_mode"),
            "storyboard.schema.json definitions.{layer_def} missing blend_mode"
        );
    }

    // 2. AudioEqPreset & preserve_pitch parity across project-model, storyboard.schema.json,
    //    set_audio, set_speed, and patch_clip
    let sb_eq_enum: Vec<&str> = schema["definitions"]["audioEqPreset"]["enum"]
        .as_array()
        .expect("storyboard definitions.audioEqPreset.enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    let audio_tool = defs
        .iter()
        .find(|d| d.name == "set_audio")
        .expect("set_audio MCP tool");
    let audio_props = audio_tool.input_schema["properties"]
        .as_object()
        .expect("set_audio properties");
    assert!(
        audio_props.contains_key("preserve_pitch"),
        "MCP set_audio missing preserve_pitch"
    );
    let mcp_audio_eq_enum: Vec<&str> = audio_props["audio_enhance"]["oneOf"][0]["enum"]
        .as_array()
        .expect("MCP set_audio audio_enhance string preset enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mcp_audio_obj_eq_enum: Vec<&str> =
        audio_props["audio_enhance"]["oneOf"][1]["properties"]["preset"]["enum"]
            .as_array()
            .expect("MCP set_audio audio_enhance object preset enum")
            .iter()
            .filter_map(Value::as_str)
            .collect();

    let speed_tool = defs
        .iter()
        .find(|d| d.name == "set_speed")
        .expect("set_speed MCP tool");
    assert!(
        speed_tool.input_schema["properties"]
            .as_object()
            .expect("set_speed properties")
            .contains_key("preserve_pitch"),
        "MCP set_speed missing preserve_pitch"
    );

    let patch_props = patch_tool.input_schema["properties"]
        .as_object()
        .expect("patch_clip properties");
    assert!(
        patch_props.contains_key("preserve_pitch"),
        "MCP patch_clip missing preserve_pitch"
    );
    let mcp_patch_eq_enum: Vec<&str> = patch_props["audio_enhance"]["oneOf"][0]["enum"]
        .as_array()
        .expect("MCP patch_clip audio_enhance string preset enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mcp_patch_obj_eq_enum: Vec<&str> =
        patch_props["audio_enhance"]["oneOf"][1]["properties"]["preset"]["enum"]
            .as_array()
            .expect("MCP patch_clip audio_enhance object preset enum")
            .iter()
            .filter_map(Value::as_str)
            .collect();

    assert_eq!(sb_eq_enum.len(), AudioEqPreset::ALL.len());
    assert_eq!(mcp_audio_eq_enum.len(), AudioEqPreset::ALL.len());
    assert_eq!(mcp_audio_obj_eq_enum.len(), AudioEqPreset::ALL.len());
    assert_eq!(mcp_patch_eq_enum.len(), AudioEqPreset::ALL.len());
    assert_eq!(mcp_patch_obj_eq_enum.len(), AudioEqPreset::ALL.len());

    for &preset in &AudioEqPreset::ALL {
        let slug = preset.as_str();
        let serde_name = serde_json::to_value(preset)
            .expect("serialize AudioEqPreset")
            .as_str()
            .expect("AudioEqPreset serde string")
            .to_string();
        assert_eq!(slug, serde_name);
        assert_eq!(AudioEqPreset::from_str_loose(slug), Some(preset));
        assert!(
            sb_eq_enum.contains(&slug),
            "storyboard.schema.json missing audioEqPreset '{slug}'"
        );
        assert!(
            mcp_audio_eq_enum.contains(&slug),
            "MCP set_audio missing audio_enhance preset '{slug}'"
        );
        assert!(
            mcp_audio_obj_eq_enum.contains(&slug),
            "MCP set_audio object missing audio_enhance.preset '{slug}'"
        );
        assert!(
            mcp_patch_eq_enum.contains(&slug),
            "MCP patch_clip missing audio_enhance preset '{slug}'"
        );
        assert!(
            mcp_patch_obj_eq_enum.contains(&slug),
            "MCP patch_clip object missing audio_enhance.preset '{slug}'"
        );
    }

    for audio_def in ["shot", "bgm", "sfx", "ttsConfig", "beat"] {
        let props = schema["definitions"][audio_def]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("storyboard definition '{audio_def}' properties"));
        assert!(
            props.contains_key("audio_enhance"),
            "storyboard.schema.json definitions.{audio_def} missing audio_enhance"
        );
        assert!(
            props.contains_key("preserve_pitch"),
            "storyboard.schema.json definitions.{audio_def} missing preserve_pitch"
        );
    }
    let vo_obj_props = schema["definitions"]["beat"]["properties"]["voiceover"]["oneOf"][1]
        ["properties"]
        .as_object()
        .expect("beat.voiceover object properties");
    assert!(vo_obj_props.contains_key("audio_enhance"));
    assert!(vo_obj_props.contains_key("preserve_pitch"));
}

#[test]
fn storyboard_and_patch_clip_apply_blend_mode_audio_enhance_and_preserve_pitch() {
    let dir = std::env::temp_dir().join(format!(
        "colliecut_parity_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // Generate a 1.5s 48kHz stereo WAV for BGM testing
    let bgm_path = dir.join("bgm.wav");
    let pcm = vec![0.05_f32; 48_000 * 2 * 2];
    speech_engine::write_canonical_wav_48k_stereo(&bgm_path, &pcm).unwrap();

    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360"><rect width="640" height="360" fill="#223344"/></svg>"##;

    let sb_json = json!({
        "name": "Parity Test",
        "aspect": "16:9",
        "fps": 30,
        "normalize_lufs": null,
        "bgm": {
            "path": "bgm.wav",
            "audio_enhance": "background_music",
            "preserve_pitch": false
        },
        "title_cards": [
            {
                "start": 0.0,
                "end": 1.5,
                "text": "Blend Title",
                "blend_mode": "add"
            }
        ],
        "beats": [
            {
                "duration": 2.0,
                "overlays": [
                    {
                        "svg": svg,
                        "blend_mode": "multiply"
                    }
                ],
                "shots": [
                    {
                        "svg": svg,
                        "speed": 1.5,
                        "blend_mode": "screen",
                        "preserve_pitch": false,
                        "audio_enhance": "clear_voice"
                    },
                    {
                        "svg": svg,
                        "audio_enhance": {
                            "highpass_hz": 95.0,
                            "noise_gate_db": -38.0,
                            "low_db": 2.0,
                            "mid_db": 1.5,
                            "high_db": -1.0
                        }
                    }
                ]
            }
        ]
    });

    let spec: StoryboardSpec = serde_json::from_value(sb_json).expect("deserialize StoryboardSpec");
    let mut project = Project::default();
    let report = compile_storyboard_into_project(&mut project, &spec, Some(&dir), Some(&dir))
        .expect("compile storyboard");

    let shot1_id = project_model::ClipId::from(report.beats[0].shot_clip_ids[0].as_str());
    let shot2_id = project_model::ClipId::from(report.beats[0].shot_clip_ids[1].as_str());

    let shot1 = project.clip(&shot1_id).expect("shot 1");
    assert_eq!(
        shot1.effects.expect("shot 1 effects").blend_mode,
        BlendMode::Screen
    );
    assert!(!shot1.preserve_pitch, "shot 1 preserve_pitch=false");
    assert_eq!(shot1.audio_enhance, AudioEqPreset::ClearVoice.to_enhance());

    let shot2 = project.clip(&shot2_id).expect("shot 2");
    assert!(shot2.preserve_pitch, "shot 2 preserve_pitch defaults true");
    assert_eq!(
        shot2.audio_enhance,
        AudioEnhance {
            highpass_hz: 95.0,
            noise_gate_db: -38.0,
            low_db: 2.0,
            mid_db: 1.5,
            high_db: -1.0,
        }
    );

    let overlay = project
        .clips
        .iter()
        .find(|c| c.effects.is_some_and(|e| e.blend_mode == BlendMode::Multiply))
        .expect("overlay clip with Multiply blend mode");
    assert_eq!(overlay.effects.unwrap().blend_mode, BlendMode::Multiply);

    let title_card = project
        .clips
        .iter()
        .find(|c| c.kind == project_model::ClipKind::Text && c.text.text == "Blend Title")
        .expect("title card clip");
    assert_eq!(
        title_card.effects.expect("title card effects").blend_mode,
        BlendMode::Add
    );

    let bgm_clip = project
        .clips
        .iter()
        .find(|c| c.kind == project_model::ClipKind::Audio)
        .expect("BGM audio clip");
    assert_eq!(
        bgm_clip.audio_enhance,
        AudioEqPreset::BackgroundMusic.to_enhance()
    );
    assert!(!bgm_clip.preserve_pitch, "BGM preserve_pitch=false");

    // Invalid blend_mode in storyboard must fail cleanly (no silent fallback)
    let bad_blend_sb: StoryboardSpec = serde_json::from_value(json!({
        "normalize_lufs": null,
        "beats": [{
            "duration": 1.0,
            "shots": [{ "svg": svg, "blend_mode": "hard_light_typo" }]
        }]
    }))
    .unwrap();
    let mut bad_proj = Project::default();
    assert!(
        compile_storyboard_into_project(&mut bad_proj, &bad_blend_sb, Some(&dir), Some(&dir))
            .is_err(),
        "unknown storyboard blend_mode must error"
    );

    // Invalid audio_enhance preset in storyboard must fail cleanly
    let bad_ae_sb: StoryboardSpec = serde_json::from_value(json!({
        "normalize_lufs": null,
        "beats": [{
            "duration": 1.0,
            "shots": [{ "svg": svg, "audio_enhance": "nonexistent_preset" }]
        }]
    }))
    .unwrap();
    assert!(
        compile_storyboard_into_project(&mut bad_proj, &bad_ae_sb, Some(&dir), Some(&dir)).is_err(),
        "unknown storyboard audio_enhance preset must error"
    );

    // Surgical patch_clip + inspect_project_at
    let patch: ClipPatchSpec = serde_json::from_value(json!({
        "clip_id": shot2_id.as_str(),
        "blend_mode": "multiply",
        "preserve_pitch": false,
        "audio_enhance": "warm_podcast"
    }))
    .expect("deserialize ClipPatchSpec");
    let res = apply_clip_patch(&mut project, &patch).expect("apply_clip_patch");
    assert!(res.updated_fields.contains(&"blend_mode".to_string()));
    assert!(res.updated_fields.contains(&"preserve_pitch".to_string()));
    assert!(res.updated_fields.contains(&"audio_enhance".to_string()));

    let patched = project.clip(&shot2_id).unwrap();
    assert_eq!(patched.effects.unwrap().blend_mode, BlendMode::Multiply);
    assert!(!patched.preserve_pitch);
    assert_eq!(patched.audio_enhance, AudioEqPreset::WarmPodcast.to_enhance());

    // Patch custom clamping + enabled: false reset
    let clamp_patch: ClipPatchSpec = serde_json::from_value(json!({
        "clip_id": shot2_id.as_str(),
        "audio_enhance": { "highpass_hz": 900.0, "low_db": 40.0 }
    }))
    .unwrap();
    apply_clip_patch(&mut project, &clamp_patch).unwrap();
    let clamped = project.clip(&shot2_id).unwrap().audio_enhance;
    assert_eq!(clamped.highpass_hz, 400.0);
    assert_eq!(clamped.low_db, 12.0);
    // Unspecified fields preserved from WarmPodcast
    assert_eq!(clamped.noise_gate_db, -45.0);

    let disable_patch: ClipPatchSpec = serde_json::from_value(json!({
        "clip_id": shot2_id.as_str(),
        "audio_enhance": { "enabled": false }
    }))
    .unwrap();
    apply_clip_patch(&mut project, &disable_patch).unwrap();
    assert!(project.clip(&shot2_id).unwrap().audio_enhance.is_identity());

    // Invalid patch values must error
    let bad_patch: ClipPatchSpec = serde_json::from_value(json!({
        "clip_id": shot2_id.as_str(),
        "blend_mode": "not_a_mode"
    }))
    .unwrap();
    assert!(apply_clip_patch(&mut project, &bad_patch).is_err());

    // inspect_project_at returns blend_mode, preserve_pitch, audio_enhance
    let inspected = inspect_project_at(&project, 0.2);
    let clips = inspected["clips"].as_array().expect("inspected clips");
    let inspected_shot1 = clips
        .iter()
        .find(|c| c["clip_id"].as_str() == Some(shot1_id.as_str()))
        .expect("shot1 in inspect_project_at");
    assert_eq!(inspected_shot1["effects"]["blend_mode"].as_str(), Some("screen"));
    assert_eq!(inspected_shot1["preserve_pitch"].as_bool(), Some(false));
    assert_eq!(
        inspected_shot1["audio_enhance"]["highpass_hz"].as_f64(),
        Some(85.0)
    );

    // MCP tools: set_effects, set_audio, set_speed, get_project
    let host = SharedProjectHost::in_memory(project).expect("in-memory host");

    let fx_res = execute_tool(
        &host,
        None,
        "set_effects",
        &json!({ "clip_id": shot1_id.as_str(), "blend_mode": "add" }),
    );
    assert!(!fx_res.is_error, "set_effects blend_mode failed: {:?}", fx_res);

    let bad_fx = execute_tool(
        &host,
        None,
        "set_effects",
        &json!({ "clip_id": shot1_id.as_str(), "blend_mode": "invalid" }),
    );
    assert!(bad_fx.is_error, "set_effects must reject unknown blend_mode");

    let audio_res = execute_tool(
        &host,
        None,
        "set_audio",
        &json!({
            "clip_id": shot2_id.as_str(),
            "audio_enhance": { "preset": "clear_voice", "low_db": 1.0 },
            "preserve_pitch": true
        }),
    );
    assert!(!audio_res.is_error, "set_audio failed: {:?}", audio_res);

    let bad_audio = execute_tool(
        &host,
        None,
        "set_audio",
        &json!({
            "clip_id": shot2_id.as_str(),
            "audio_enhance": "bogus_preset"
        }),
    );
    assert!(bad_audio.is_error, "set_audio must reject unknown audio_enhance preset");

    let speed_res = execute_tool(
        &host,
        None,
        "set_speed",
        &json!({
            "clip_id": shot2_id.as_str(),
            "speed": 1.25,
            "preserve_pitch": false
        }),
    );
    assert!(!speed_res.is_error, "set_speed failed: {:?}", speed_res);

    let proj_res = execute_tool(&host, None, "get_project", &json!({}));
    assert!(!proj_res.is_error);
    let proj_text = match &proj_res.content[0] {
        mcp_server::tools::ToolContent::Text(s) => s,
        _ => panic!("expected text"),
    };
    let proj_val: Value = serde_json::from_str(proj_text).unwrap();
    let clips_arr = proj_val["clips"].as_array().unwrap();
    let s1 = clips_arr
        .iter()
        .find(|c| c["clip_id"].as_str() == Some(shot1_id.as_str()))
        .unwrap();
    assert_eq!(s1["effects"]["blend_mode"].as_str(), Some("add"));
    let s2 = clips_arr
        .iter()
        .find(|c| c["clip_id"].as_str() == Some(shot2_id.as_str()))
        .unwrap();
    assert_eq!(s2["preserve_pitch"].as_bool(), Some(false));
    assert_eq!(s2["audio_enhance"]["highpass_hz"].as_f64(), Some(85.0));
    assert_eq!(s2["audio_enhance"]["low_db"].as_f64(), Some(1.0));

    // Verify eq_preset alias + enabled:false reset via MCP set_audio
    let alias_res = execute_tool(
        &host,
        None,
        "set_audio",
        &json!({
            "clip_id": shot2_id.as_str(),
            "audio_enhance": { "eq_preset": "warm_podcast" }
        }),
    );
    assert!(!alias_res.is_error, "eq_preset alias failed: {:?}", alias_res);
    assert_eq!(
        host.project_snapshot().clip(&shot2_id).unwrap().audio_enhance,
        AudioEqPreset::WarmPodcast.to_enhance()
    );

    let reset_ae_res = execute_tool(
        &host,
        None,
        "set_audio",
        &json!({
            "clip_id": shot2_id.as_str(),
            "audio_enhance": { "enabled": false }
        }),
    );
    assert!(!reset_ae_res.is_error);
    assert!(
        host.project_snapshot()
            .clip(&shot2_id)
            .unwrap()
            .audio_enhance
            .is_identity()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

fn make_linked_av_project() -> (Project, ClipId, ClipId) {
    let mut project = Project::default();
    let v_track = project.video_tracks[0].id.clone();
    let a_track = project.audio_tracks[0].id.clone();
    let link_id = LinkId::new();

    let mut video_clip = Clip::new(v_track, ClipKind::Video, None, 0, 5_000_000);
    video_clip.link_id = Some(link_id.clone());
    let video_id = video_clip.id.clone();

    let mut audio_clip = Clip::new(a_track, ClipKind::Audio, None, 0, 5_000_000);
    audio_clip.link_id = Some(link_id);
    let audio_id = audio_clip.id.clone();

    project.clips.push(video_clip);
    project.clips.push(audio_clip);
    (project, video_id, audio_id)
}

#[test]
fn set_speed_preserve_pitch_respects_track_locks() {
    let (mut project, video_id, audio_id) = make_linked_av_project();
    project.audio_tracks[0].locked = true;
    let host = SharedProjectHost::in_memory(project).expect("in-memory host");

    // 1. Single-clip set_speed(clip_id=unlocked_video_id, preserve_pitch=false)
    //    when linked audio track is locked -> video updates, locked audio stays true.
    let single_res = execute_tool(
        &host,
        None,
        "set_speed",
        &json!({
            "clip_id": video_id.as_str(),
            "preserve_pitch": false
        }),
    );
    assert!(
        !single_res.is_error,
        "single-clip set_speed failed: {:?}",
        single_res
    );
    let snap = host.project_snapshot();
    assert!(!snap.clip(&video_id).unwrap().preserve_pitch);
    assert!(
        snap.clip(&audio_id).unwrap().preserve_pitch,
        "locked linked audio clip must remain preserve_pitch == true"
    );

    // 2. Group set_speed(clip_ids=[locked_audio_id], preserve_pitch=false)
    //    -> locked clip (and its unlocked partner) remain untouched, changed == false.
    {
        let mut guard = host.state();
        let mut p = (**guard.history.current()).clone();
        p.clip_mut(&video_id).unwrap().preserve_pitch = true;
        guard.history.commit(p, "Reset V1 preserve_pitch");
    }
    let group_locked_res = execute_tool(
        &host,
        None,
        "set_speed",
        &json!({
            "clip_ids": [audio_id.as_str()],
            "preserve_pitch": false
        }),
    );
    assert!(
        !group_locked_res.is_error,
        "group set_speed failed: {:?}",
        group_locked_res
    );
    let group_val: Value = match &group_locked_res.content[0] {
        mcp_server::tools::ToolContent::Text(s) => serde_json::from_str(s).unwrap(),
        _ => panic!("expected text"),
    };
    assert_eq!(group_val["changed"].as_bool(), Some(false));
    let snap = host.project_snapshot();
    assert!(
        snap.clip(&audio_id).unwrap().preserve_pitch,
        "locked clip in clip_ids must stay untouched"
    );
    assert!(
        snap.clip(&video_id).unwrap().preserve_pitch,
        "unlocked partner must not be mutated when only locked clips are selected"
    );

    // 3. Group set_speed(clip_ids=[unlocked_video_id], preserve_pitch=false)
    //    -> unlocked video updates, locked linked audio stays untouched.
    let group_unlocked_res = execute_tool(
        &host,
        None,
        "set_speed",
        &json!({
            "clip_ids": [video_id.as_str()],
            "preserve_pitch": false
        }),
    );
    assert!(!group_unlocked_res.is_error);
    let snap = host.project_snapshot();
    assert!(!snap.clip(&video_id).unwrap().preserve_pitch);
    assert!(
        snap.clip(&audio_id).unwrap().preserve_pitch,
        "locked linked audio clip must stay untouched in group set_speed"
    );
}

#[test]
fn linked_av_audio_enhance_and_preserve_pitch_sync_bidirectionally_without_clobbering() {
    let clear_voice = AudioEqPreset::ClearVoice.to_enhance();
    let expected_tweaked = AudioEnhance {
        low_db: 2.0,
        ..clear_voice
    };

    // --- Part 1: MCP set_audio bidirectional sync & partial-update base seeding ---
    {
        let (project, video_id, audio_id) = make_linked_av_project();
        let host = SharedProjectHost::in_memory(project).expect("in-memory host");

        // Apply "clear_voice" to A1 via set_audio -> mirrors to unlocked V1
        let r1 = execute_tool(
            &host,
            None,
            "set_audio",
            &json!({ "clip_id": audio_id.as_str(), "audio_enhance": "clear_voice" }),
        );
        assert!(!r1.is_error, "set_audio A1 clear_voice failed: {:?}", r1);
        let snap = host.project_snapshot();
        assert_eq!(snap.clip(&audio_id).unwrap().audio_enhance, clear_voice);
        assert_eq!(snap.clip(&video_id).unwrap().audio_enhance, clear_voice);

        // Apply partial { "low_db": 2.0 } on V1 -> preserves clear_voice fields on both V1 & A1
        let r2 = execute_tool(
            &host,
            None,
            "set_audio",
            &json!({ "clip_id": video_id.as_str(), "audio_enhance": { "low_db": 2.0 } }),
        );
        assert!(!r2.is_error, "set_audio V1 partial failed: {:?}", r2);
        let snap = host.project_snapshot();
        assert_eq!(snap.clip(&video_id).unwrap().audio_enhance, expected_tweaked);
        assert_eq!(snap.clip(&audio_id).unwrap().audio_enhance, expected_tweaked);

        // Simulate GUI Inspector editing A1 directly (leaving V1.audio_enhance at default/identity)
        {
            let mut guard = host.state();
            let mut p = (**guard.history.current()).clone();
            p.clip_mut(&video_id).unwrap().audio_enhance = AudioEnhance::default();
            p.clip_mut(&audio_id).unwrap().audio_enhance = clear_voice;
            guard.history.commit(p, "Simulate GUI Inspector A1 edit");
        }
        let r3 = execute_tool(
            &host,
            None,
            "set_audio",
            &json!({ "clip_id": video_id.as_str(), "audio_enhance": { "low_db": 2.0 } }),
        );
        assert!(!r3.is_error, "set_audio V1 seeded partial failed: {:?}", r3);
        let snap = host.project_snapshot();
        assert_eq!(
            snap.clip(&video_id).unwrap().audio_enhance,
            expected_tweaked,
            "set_audio partial on V1 must seed from linked A1 instead of clobbering"
        );
        assert_eq!(
            snap.clip(&audio_id).unwrap().audio_enhance,
            expected_tweaked,
            "linked A1 must preserve highpass/gate/mid/high and update low_db"
        );
    }

    // --- Part 2: surgical patch_clip bidirectional sync, base seeding, & track lock respect ---
    {
        let (mut project, video_id, audio_id) = make_linked_av_project();

        // Apply "clear_voice" to A1 via patch_clip -> mirrors to unlocked V1
        let p1: ClipPatchSpec = serde_json::from_value(json!({
            "clip_id": audio_id.as_str(),
            "audio_enhance": "clear_voice"
        }))
        .unwrap();
        apply_clip_patch(&mut project, &p1).expect("patch_clip A1 clear_voice");
        assert_eq!(project.clip(&audio_id).unwrap().audio_enhance, clear_voice);
        assert_eq!(project.clip(&video_id).unwrap().audio_enhance, clear_voice);

        // Apply partial { "low_db": 2.0 } on V1 via patch_clip -> preserves fields on both V1 & A1
        let p2: ClipPatchSpec = serde_json::from_value(json!({
            "clip_id": video_id.as_str(),
            "audio_enhance": { "low_db": 2.0 }
        }))
        .unwrap();
        apply_clip_patch(&mut project, &p2).expect("patch_clip V1 partial");
        assert_eq!(project.clip(&video_id).unwrap().audio_enhance, expected_tweaked);
        assert_eq!(project.clip(&audio_id).unwrap().audio_enhance, expected_tweaked);

        // Simulate GUI Inspector editing A1 directly (V1 still identity) then partial patch on V1
        project.clip_mut(&video_id).unwrap().audio_enhance = AudioEnhance::default();
        project.clip_mut(&audio_id).unwrap().audio_enhance = clear_voice;
        apply_clip_patch(&mut project, &p2).expect("patch_clip V1 seeded partial");
        assert_eq!(
            project.clip(&video_id).unwrap().audio_enhance,
            expected_tweaked,
            "patch_clip partial on V1 must seed from linked A1 instead of clobbering"
        );
        assert_eq!(
            project.clip(&audio_id).unwrap().audio_enhance,
            expected_tweaked,
            "linked A1 must preserve highpass/gate/mid/high and update low_db via patch_clip"
        );

        // Applying preserve_pitch: false on A1 via patch_clip mirrors to unlocked linked V1
        let pp_false: ClipPatchSpec = serde_json::from_value(json!({
            "clip_id": audio_id.as_str(),
            "preserve_pitch": false
        }))
        .unwrap();
        apply_clip_patch(&mut project, &pp_false).expect("patch_clip A1 preserve_pitch=false");
        assert!(!project.clip(&audio_id).unwrap().preserve_pitch);
        assert!(
            !project.clip(&video_id).unwrap().preserve_pitch,
            "patch_clip preserve_pitch on A1 must mirror to unlocked linked V1"
        );

        // Locking V1 prevents A1 patch_clip from mutating V1's preserve_pitch or audio_enhance
        project.video_tracks[0].locked = true;
        let pp_true_warm: ClipPatchSpec = serde_json::from_value(json!({
            "clip_id": audio_id.as_str(),
            "preserve_pitch": true,
            "audio_enhance": "warm_podcast"
        }))
        .unwrap();
        apply_clip_patch(&mut project, &pp_true_warm).expect("patch_clip A1 while V1 locked");
        assert!(project.clip(&audio_id).unwrap().preserve_pitch);
        assert_eq!(
            project.clip(&audio_id).unwrap().audio_enhance,
            AudioEqPreset::WarmPodcast.to_enhance()
        );
        assert!(
            !project.clip(&video_id).unwrap().preserve_pitch,
            "locked linked V1 preserve_pitch must stay untouched"
        );
        assert_eq!(
            project.clip(&video_id).unwrap().audio_enhance,
            expected_tweaked,
            "locked linked V1 audio_enhance must stay untouched"
        );
    }
}

#[test]
fn storyboard_validates_tts_audio_enhance_eagerly_and_get_project_exposes_track_names() {
    // 1. Invalid tts.audio_enhance fails eagerly even when no beat synthesizes voiceover.
    let tmp = std::env::temp_dir().join(format!(
        "colliecut_eager_tts_enhance_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("create temp dir");
    let shot_img = tmp.join("frame.png");
    image::RgbImage::from_pixel(16, 16, image::Rgb([40, 80, 120]))
        .save(&shot_img)
        .expect("write test png");
    let spec: StoryboardSpec = serde_json::from_value(json!({
        "name": "Eager TTS Enhance Validation",
        "tts": {
            "audio_enhance": "nonexistent_preset"
        },
        "beats": [
            {
                "name": "Silent beat",
                "duration": 1.0,
                "shots": [{ "path": shot_img.to_string_lossy() }]
            }
        ]
    }))
    .expect("parse storyboard spec");
    let mut proj = Project::new("EagerTest");
    let err = compile_storyboard_into_project(&mut proj, &spec, Some(&tmp), Some(&tmp))
        .expect_err("invalid tts.audio_enhance must fail eagerly even without VO beats");
    assert!(
        err.contains("tts.audio_enhance"),
        "expected tts.audio_enhance error, got: {err}"
    );
    let _ = std::fs::remove_dir_all(&tmp);

    // 2. MCP get_project exposes custom track names (and null when unset).
    let mut named_proj = Project::new("TrackNameMcp");
    named_proj.video_tracks[0].name = Some("Main Cam".to_string());
    named_proj.audio_tracks[0].name = Some("Voiceover".to_string());
    let t1 = named_proj.add_track(project_model::TrackKind::Text);
    named_proj.rename_track(&t1, Some("Lyrics".to_string()));
    let host = SharedProjectHost::in_memory(named_proj).expect("in-memory host");
    let res = execute_tool(&host, None, "get_project", &json!({}));
    assert!(!res.is_error, "get_project failed: {:?}", res.content);
    let body = match res.content.first() {
        Some(mcp_server::ToolContent::Text(s)) => s.as_str(),
        other => panic!("expected text content from get_project, got {other:?}"),
    };
    let parsed: Value = serde_json::from_str(body).expect("parse get_project JSON");
    let tracks = parsed["tracks"].as_array().expect("tracks array");
    let find_track = |label: &str| {
        tracks
            .iter()
            .find(|t| t["label"].as_str() == Some(label))
            .unwrap_or_else(|| panic!("missing track {label}"))
    };
    assert_eq!(find_track("V1")["name"], json!("Main Cam"));
    assert_eq!(find_track("V2")["name"], Value::Null);
    assert_eq!(find_track("A1")["name"], json!("Voiceover"));
    assert_eq!(find_track("T1")["name"], json!("Lyrics"));
}
