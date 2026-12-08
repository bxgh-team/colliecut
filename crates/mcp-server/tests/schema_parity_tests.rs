//! Architectural guardrail tests preventing schema / control-plane drift between
//! `project-model`, `schemas/storyboard.schema.json`, `storyboard.rs`, `surgical.rs`, and MCP tools.

use std::path::PathBuf;

use mcp_server::tools::tool_definitions;
use project_model::{TextAnimation, TransitionKind};
use serde_json::Value;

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
