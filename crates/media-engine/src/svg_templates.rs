//! Hybrid Dual-Track Parametric SVG Template Engine.
//!
//! Combines:
//! 1. Built-in Rust-driven parametric layout templates (`cinema_frame`, `story_card`) backed by
//!    real OpenType/CJK glyph measurement (`measure_svg_text_width`) for pixel-exact centering,
//!    adaptive title sizing, and auto-wrapped multi-line typography.
//! 2. External user-authored `<id>.json` + `<id>.svg` templates loaded from
//!    `<project_dir>/templates`, `default_templates_dir()`, or bundled `<resources>/templates`,
//!    with strict XML escaping, ID validation, and reserved built-in ID protection.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use project_model::SvgTemplateBinding;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::probe::MediaError;
use crate::svg_loader::{MAX_SVG_DIMENSION, measure_svg_text_width, render_svg_to_png};

/// Reserved built-in template identifiers that cannot be shadowed by external template files.
pub const BUILTIN_TEMPLATE_IDS: &[&str] = &[
    "cinema_frame",
    "cinema_frame_horizontal",
    "story_card",
];

const DEFAULT_WIDTH: u32 = 1080;
const DEFAULT_HEIGHT: u32 = 1920;
const DEFAULT_HORIZONTAL_WIDTH: u32 = 1920;
const DEFAULT_HORIZONTAL_HEIGHT: u32 = 1080;
const DEFAULT_FONT: &str = "Songti SC";
const DEFAULT_SCRIM_OPACITY: f32 = 0.58;

/// Parameter input type exposed in template manifests, CLI listings, and GUI inspector forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateParamType {
    String,
    Multiline,
    Bool,
    Color,
    Number,
}

/// Declarative specification of a single template parameter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TemplateParamSpec {
    pub name: String,
    #[serde(rename = "type", alias = "kind")]
    pub kind: TemplateParamType,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub required: bool,
}

/// Metadata describing an available built-in or external SVG template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SvgTemplateDescriptor {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_zh: Option<String>,
    #[serde(default)]
    pub description: String,
    pub kind: String,
    #[serde(default)]
    pub builtin: bool,
    pub default_width: u32,
    pub default_height: u32,
    #[serde(default)]
    pub presets: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    pub params: Vec<TemplateParamSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<PathBuf>,
}

/// Result of rendering a parametric SVG template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedTemplate {
    pub svg: String,
    pub width: u32,
    pub height: u32,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThemeKind {
    Cream,
    Dark,
}

#[derive(Debug, Clone)]
struct ThemePalette {
    matte: String,
    hairline: String,
    divider: String,
    eyebrow: String,
    title: String,
    subtitle: String,
    motto: String,
    seal: String,
    sparkle: String,
    scrim_fill: String,
}

impl ThemePalette {
    fn for_theme(theme: ThemeKind) -> Self {
        match theme {
            ThemeKind::Cream => Self {
                matte: "#FAF6EE".to_string(),
                hairline: "#E4DAC9".to_string(),
                divider: "#E2D6C3".to_string(),
                eyebrow: "#947D63".to_string(),
                title: "#3C2F23".to_string(),
                subtitle: "#BE5B34".to_string(),
                motto: "#9E8C75".to_string(),
                seal: "#C84B31".to_string(),
                sparkle: "#C9B596".to_string(),
                scrim_fill: "#FAF6EE".to_string(),
            },
            ThemeKind::Dark => Self {
                matte: "#080808".to_string(),
                hairline: "#383530".to_string(),
                divider: "#574F45".to_string(),
                eyebrow: "#9E968A".to_string(),
                title: "#F5EFE4".to_string(),
                subtitle: "#C9BDA8".to_string(),
                motto: "#8F877A".to_string(),
                seal: "#C84B31".to_string(),
                sparkle: "#7A7062".to_string(),
                scrim_fill: "#000000".to_string(),
            },
        }
    }
}

#[derive(Debug, Deserialize)]
struct ExternalTemplateManifest {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    name_zh: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default = "default_external_kind")]
    kind: String,
    #[serde(default = "default_width_u32")]
    default_width: u32,
    #[serde(default = "default_height_u32")]
    default_height: u32,
    #[serde(default)]
    presets: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    params: Vec<TemplateParamSpec>,
}

fn default_external_kind() -> String {
    "overlay".to_string()
}

fn default_width_u32() -> u32 {
    DEFAULT_WIDTH
}

fn default_height_u32() -> u32 {
    DEFAULT_HEIGHT
}

struct LoadedExternalTemplate {
    descriptor: SvgTemplateDescriptor,
    svg_path: PathBuf,
}

fn template_error(template_id: &str, message: impl Into<String>) -> MediaError {
    MediaError::ImageFailed {
        path: PathBuf::from(template_id),
        message: message.into(),
    }
}

/// Returns `true` when `id` is a valid template identifier containing only `[A-Za-z0-9_-]`.
fn is_valid_template_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_builtin_template_id(id: &str) -> bool {
    BUILTIN_TEMPLATE_IDS.contains(&id)
}

/// Validates `#RGB`, `#RRGGBB`, or `#RRGGBBAA` hex color strings.
fn is_valid_hex_color(value: &str) -> bool {
    let Some(hex) = value.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_optional_color(
    template_id: &str,
    params: &BTreeMap<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, MediaError> {
    let Some(val) = params.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = val.as_str() else {
        return Err(template_error(
            template_id,
            format!("parameter '{key}' must be a hex color string (#RGB, #RRGGBB, or #RRGGBBAA)"),
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !is_valid_hex_color(trimmed) {
        return Err(template_error(
            template_id,
            format!(
                "invalid hex color '{trimmed}' for '{key}'; expected #RGB, #RRGGBB, or #RRGGBBAA"
            ),
        ));
    }
    Ok(Some(trimmed.to_string()))
}

fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn validate_dimensions(template_id: &str, width: u32, height: u32) -> Result<(), MediaError> {
    if width == 0 || height == 0 || width > MAX_SVG_DIMENSION || height > MAX_SVG_DIMENSION {
        return Err(template_error(
            template_id,
            format!(
                "invalid template dimensions {width}x{height}; each side must be in 1..={MAX_SVG_DIMENSION}"
            ),
        ));
    }
    Ok(())
}

/// Returns the user-level templates directory (`COLLIECUT_TEMPLATES_DIR` override or OS config dir).
pub fn default_templates_dir() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("COLLIECUT_TEMPLATES_DIR") {
        let p = PathBuf::from(override_dir);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("CollieCut")
            .join("templates");
    }
    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA").or_else(|| std::env::var_os("LOCALAPPDATA"))
    {
        return PathBuf::from(appdata).join("CollieCut").join("templates");
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("colliecut").join("templates");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("colliecut")
            .join("templates");
    }
    std::env::temp_dir().join("colliecut-templates")
}

/// Returns ordered template search directories (highest to lowest priority).
fn template_search_dirs(project_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(proj) = project_dir {
        dirs.push(proj.join("templates"));
    }
    let user_dir = default_templates_dir();
    if !dirs.contains(&user_dir) {
        dirs.push(user_dir);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        if let Some(contents_dir) = exe_dir.parent() {
            // macOS CollieCut.app/Contents/Resources/templates
            let mac_res = contents_dir.join("Resources").join("templates");
            if mac_res.is_dir() && !dirs.contains(&mac_res) {
                dirs.push(mac_res);
            }
            // Linux / tarball layout bin/colliecut -> ../templates
            let sibling_res = contents_dir.join("templates");
            if sibling_res.is_dir() && !dirs.contains(&sibling_res) {
                dirs.push(sibling_res);
            }
        }
        let local_res = exe_dir.join("templates");
        if local_res.is_dir() && !dirs.contains(&local_res) {
            dirs.push(local_res);
        }
    }
    dirs
}

fn builtin_cinema_frame_descriptor() -> SvgTemplateDescriptor {
    let mut presets = BTreeMap::new();
    presets.insert(
        "cream".to_string(),
        BTreeMap::from([
            ("theme".to_string(), json!("cream")),
            ("sparkles".to_string(), json!(true)),
        ]),
    );
    presets.insert(
        "dark".to_string(),
        BTreeMap::from([
            ("theme".to_string(), json!("dark")),
            ("sparkles".to_string(), json!(false)),
        ]),
    );
    presets.insert(
        "minimal".to_string(),
        BTreeMap::from([
            ("theme".to_string(), json!("dark")),
            ("sparkles".to_string(), json!(false)),
        ]),
    );

    SvgTemplateDescriptor {
        id: "cinema_frame".to_string(),
        name: "Cinema Frame".to_string(),
        name_zh: Some("电影画框".to_string()),
        description: "Portrait cinema letterbox frame with transparent video window, adaptive title + optional 2x2 stamp seal, eyebrow, subtitle, and bottom motto.".to_string(),
        kind: "brand_frame".to_string(),
        builtin: true,
        default_width: DEFAULT_WIDTH,
        default_height: DEFAULT_HEIGHT,
        presets,
        params: vec![
            TemplateParamSpec {
                name: "theme".to_string(),
                kind: TemplateParamType::String,
                label: "Theme / 主题 (cream | dark)".to_string(),
                default: Some(json!("cream")),
                required: false,
            },
            TemplateParamSpec {
                name: "eyebrow".to_string(),
                kind: TemplateParamType::String,
                label: "Eyebrow / 眉题".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "title".to_string(),
                kind: TemplateParamType::String,
                label: "Title / 主标题".to_string(),
                default: Some(json!("")),
                required: true,
            },
            TemplateParamSpec {
                name: "subtitle".to_string(),
                kind: TemplateParamType::String,
                label: "Subtitle / 副标题".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "motto".to_string(),
                kind: TemplateParamType::String,
                label: "Motto / 底部金句".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "seal_text".to_string(),
                kind: TemplateParamType::String,
                label: "Seal Text (optional, up to 4 chars) / 印章文字".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "font".to_string(),
                kind: TemplateParamType::String,
                label: "Font / 字体".to_string(),
                default: Some(json!(DEFAULT_FONT)),
                required: false,
            },
            TemplateParamSpec {
                name: "sparkles".to_string(),
                kind: TemplateParamType::Bool,
                label: "Sparkles / 装饰星芒".to_string(),
                default: Some(json!(true)),
                required: false,
            },
            TemplateParamSpec {
                name: "window_aspect".to_string(),
                kind: TemplateParamType::String,
                label: "Window Aspect / 画窗比例 (16:9 | 4:3 | 1:1)".to_string(),
                default: Some(json!("16:9")),
                required: false,
            },
            TemplateParamSpec {
                name: "bg_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Background Color / 底色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "title_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Title Color / 标题色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "subtitle_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Subtitle Color / 副标题色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "seal_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Seal Color / 印章色".to_string(),
                default: None,
                required: false,
            },
        ],
        source_path: None,
    }
}

fn builtin_cinema_frame_horizontal_descriptor() -> SvgTemplateDescriptor {
    let mut presets = BTreeMap::new();
    presets.insert(
        "dark".to_string(),
        BTreeMap::from([
            ("theme".to_string(), json!("dark")),
            ("sparkles".to_string(), json!(false)),
        ]),
    );
    presets.insert(
        "cream".to_string(),
        BTreeMap::from([
            ("theme".to_string(), json!("cream")),
            ("sparkles".to_string(), json!(true)),
        ]),
    );
    presets.insert(
        "minimal".to_string(),
        BTreeMap::from([
            ("theme".to_string(), json!("dark")),
            ("sparkles".to_string(), json!(false)),
        ]),
    );

    SvgTemplateDescriptor {
        id: "cinema_frame_horizontal".to_string(),
        name: "Cinema Frame Horizontal".to_string(),
        name_zh: Some("横屏电影封面框".to_string()),
        description: "Landscape 16:9 cover overlay matching cinema_frame typography: full-bleed dark obsidian gradient poster or warm cream picture-book matte frame with adaptive title, optional 2x2 stamp seal, and subtitle.".to_string(),
        kind: "cover_frame".to_string(),
        builtin: true,
        default_width: DEFAULT_HORIZONTAL_WIDTH,
        default_height: DEFAULT_HORIZONTAL_HEIGHT,
        presets,
        params: vec![
            TemplateParamSpec {
                name: "theme".to_string(),
                kind: TemplateParamType::String,
                label: "Theme / 主题 (dark | cream)".to_string(),
                default: Some(json!("dark")),
                required: false,
            },
            TemplateParamSpec {
                name: "title".to_string(),
                kind: TemplateParamType::String,
                label: "Title / 主标题".to_string(),
                default: Some(json!("")),
                required: true,
            },
            TemplateParamSpec {
                name: "subtitle".to_string(),
                kind: TemplateParamType::String,
                label: "Subtitle / 副标题".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "seal_text".to_string(),
                kind: TemplateParamType::String,
                label: "Seal Text (optional, up to 4 chars) / 印章文字".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "font".to_string(),
                kind: TemplateParamType::String,
                label: "Font / 字体".to_string(),
                default: Some(json!(DEFAULT_FONT)),
                required: false,
            },
            TemplateParamSpec {
                name: "sparkles".to_string(),
                kind: TemplateParamType::Bool,
                label: "Sparkles / 装饰星芒".to_string(),
                default: Some(json!(false)),
                required: false,
            },
            TemplateParamSpec {
                name: "bg_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Background Color / 底色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "title_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Title Color / 标题色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "subtitle_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Subtitle Color / 副标题色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "seal_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Seal Color / 印章色".to_string(),
                default: None,
                required: false,
            },
        ],
        source_path: None,
    }
}

fn builtin_story_card_descriptor() -> SvgTemplateDescriptor {
    let mut presets = BTreeMap::new();
    presets.insert(
        "paper_prologue".to_string(),
        BTreeMap::from([
            ("theme".to_string(), json!("cream")),
            ("sparkles".to_string(), json!(true)),
        ]),
    );
    presets.insert(
        "cinema_scrim".to_string(),
        BTreeMap::from([
            ("theme".to_string(), json!("dark")),
            ("sparkles".to_string(), json!(false)),
            ("scrim_opacity".to_string(), json!(DEFAULT_SCRIM_OPACITY)),
        ]),
    );

    SvgTemplateDescriptor {
        id: "story_card".to_string(),
        name: "Story Card".to_string(),
        name_zh: Some("序言 / 故事卡".to_string()),
        description: "Multi-line prologue or transition card in full-bleed paper letterpress (paper_prologue, any aspect) or portrait translucent cinema scrim (cinema_scrim).".to_string(),
        kind: "story_card".to_string(),
        builtin: true,
        default_width: DEFAULT_WIDTH,
        default_height: DEFAULT_HEIGHT,
        presets,
        params: vec![
            TemplateParamSpec {
                name: "theme".to_string(),
                kind: TemplateParamType::String,
                label: "Theme / 主题 (cream | dark)".to_string(),
                default: Some(json!("cream")),
                required: false,
            },
            TemplateParamSpec {
                name: "eyebrow".to_string(),
                kind: TemplateParamType::String,
                label: "Eyebrow / 眉题".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "lines".to_string(),
                kind: TemplateParamType::Multiline,
                label: "Lines / 正文多行".to_string(),
                default: Some(json!("")),
                required: true,
            },
            TemplateParamSpec {
                name: "seal_text".to_string(),
                kind: TemplateParamType::String,
                label: "Seal Text (optional, up to 4 chars) / 底部印章".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "motto".to_string(),
                kind: TemplateParamType::String,
                label: "Motto / 底部落款".to_string(),
                default: Some(json!("")),
                required: false,
            },
            TemplateParamSpec {
                name: "font".to_string(),
                kind: TemplateParamType::String,
                label: "Font / 字体".to_string(),
                default: Some(json!(DEFAULT_FONT)),
                required: false,
            },
            TemplateParamSpec {
                name: "scrim_opacity".to_string(),
                kind: TemplateParamType::Number,
                label: "Scrim Opacity / 暗幕透明度 (0.0-1.0)".to_string(),
                default: Some(json!(DEFAULT_SCRIM_OPACITY)),
                required: false,
            },
            TemplateParamSpec {
                name: "transparent_matte".to_string(),
                kind: TemplateParamType::Bool,
                label: "Transparent Matte / 透明上下留白 (搭配 brand_frame)".to_string(),
                default: Some(json!(false)),
                required: false,
            },
            TemplateParamSpec {
                name: "scrim_gradient".to_string(),
                kind: TemplateParamType::Bool,
                label: "Gradient Scrim / 垂直渐变暗纱".to_string(),
                default: Some(json!(false)),
                required: false,
            },
            TemplateParamSpec {
                name: "text_stroke".to_string(),
                kind: TemplateParamType::Color,
                label: "Text Stroke / 正文描边色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "sparkles".to_string(),
                kind: TemplateParamType::Bool,
                label: "Sparkles / 装饰星芒".to_string(),
                default: Some(json!(true)),
                required: false,
            },
            TemplateParamSpec {
                name: "window_aspect".to_string(),
                kind: TemplateParamType::String,
                label: "Window Aspect / 画窗比例 (16:9 | 4:3 | 1:1)".to_string(),
                default: Some(json!("16:9")),
                required: false,
            },
            TemplateParamSpec {
                name: "bg_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Background Color / 底色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "title_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Text Color / 正文色".to_string(),
                default: None,
                required: false,
            },
            TemplateParamSpec {
                name: "seal_color".to_string(),
                kind: TemplateParamType::Color,
                label: "Seal Color / 印章色".to_string(),
                default: None,
                required: false,
            },
        ],
        source_path: None,
    }
}

fn discover_external_templates(project_dir: Option<&Path>) -> Vec<LoadedExternalTemplate> {
    let mut found = Vec::new();
    let mut seen_ids: HashSet<String> = BUILTIN_TEMPLATE_IDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    for dir in template_search_dirs(project_dir) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut json_paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            })
            .collect();
        json_paths.sort();

        for json_path in json_paths {
            let Some(stem) = json_path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_valid_template_id(stem) {
                tracing::warn!(
                    path = %json_path.display(),
                    "skipping external SVG template with invalid id '{stem}'"
                );
                continue;
            }
            if is_builtin_template_id(stem) {
                tracing::warn!(
                    path = %json_path.display(),
                    "skipping external SVG template '{stem}': shadows reserved built-in template"
                );
                continue;
            }
            if seen_ids.contains(stem) {
                continue;
            }
            let svg_path = json_path.with_extension("svg");
            if !svg_path.is_file() {
                tracing::warn!(
                    path = %json_path.display(),
                    "skipping external SVG template '{stem}': missing paired .svg file"
                );
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&json_path) else {
                tracing::warn!(path = %json_path.display(), "failed to read external template manifest");
                continue;
            };
            let manifest: ExternalTemplateManifest = match serde_json::from_str(&raw) {
                Ok(m) => m,
                Err(err) => {
                    tracing::warn!(
                        path = %json_path.display(),
                        error = %err,
                        "skipping invalid external template manifest"
                    );
                    continue;
                }
            };
            if let Some(ref declared_id) = manifest.id
                && (declared_id != stem || is_builtin_template_id(declared_id))
            {
                tracing::warn!(
                    path = %json_path.display(),
                    declared_id = %declared_id,
                    stem = %stem,
                    "skipping external template manifest with mismatched or reserved id"
                );
                continue;
            }

            let descriptor = SvgTemplateDescriptor {
                id: stem.to_string(),
                name: manifest.name.unwrap_or_else(|| stem.to_string()),
                name_zh: manifest.name_zh,
                description: manifest.description,
                kind: manifest.kind,
                builtin: false,
                default_width: manifest.default_width.clamp(1, MAX_SVG_DIMENSION),
                default_height: manifest.default_height.clamp(1, MAX_SVG_DIMENSION),
                presets: manifest.presets,
                params: manifest.params,
                source_path: Some(svg_path.clone()),
            };
            seen_ids.insert(stem.to_string());
            found.push(LoadedExternalTemplate {
                descriptor,
                svg_path,
            });
        }
    }

    found
}

/// Lists all built-in templates and valid external templates discovered across search paths.
pub fn list_templates(project_dir: Option<&Path>) -> Vec<SvgTemplateDescriptor> {
    let mut out = vec![
        builtin_cinema_frame_descriptor(),
        builtin_cinema_frame_horizontal_descriptor(),
        builtin_story_card_descriptor(),
    ];
    for ext in discover_external_templates(project_dir) {
        out.push(ext.descriptor);
    }
    out
}

/// Renders a built-in or external SVG template into an SVG XML document.
pub fn render_template_svg(
    template_id: &str,
    preset: Option<&str>,
    params: &BTreeMap<String, serde_json::Value>,
    width: Option<u32>,
    height: Option<u32>,
    project_dir: Option<&Path>,
) -> Result<RenderedTemplate, MediaError> {
    if !is_valid_template_id(template_id) {
        return Err(template_error(
            template_id,
            format!(
                "invalid template id '{template_id}'; only ASCII letters, digits, '_' and '-' are allowed"
            ),
        ));
    }

    match template_id {
        "cinema_frame" => {
            let w = width.unwrap_or(DEFAULT_WIDTH);
            let h = height.unwrap_or(DEFAULT_HEIGHT);
            validate_dimensions(template_id, w, h)?;
            render_cinema_frame(preset, params, w, h)
        }
        "cinema_frame_horizontal" => {
            let w = width.unwrap_or(DEFAULT_HORIZONTAL_WIDTH);
            let h = height.unwrap_or(DEFAULT_HORIZONTAL_HEIGHT);
            validate_dimensions(template_id, w, h)?;
            render_cinema_frame_horizontal(preset, params, w, h)
        }
        "story_card" => {
            let w = width.unwrap_or(DEFAULT_WIDTH);
            let h = height.unwrap_or(DEFAULT_HEIGHT);
            validate_dimensions(template_id, w, h)?;
            render_story_card(preset, params, w, h)
        }
        _ => {
            let ext = discover_external_templates(project_dir)
                .into_iter()
                .find(|t| t.descriptor.id == template_id)
                .ok_or_else(|| {
                    template_error(
                        template_id,
                        format!("SVG template '{template_id}' not found"),
                    )
                })?;
            let w = width.unwrap_or(ext.descriptor.default_width);
            let h = height.unwrap_or(ext.descriptor.default_height);
            validate_dimensions(template_id, w, h)?;
            render_external_template(&ext, preset, params, w, h)
        }
    }
}

/// Renders a template and writes either an `.svg` file or a rasterized `.png` file to `out_path`.
pub fn render_template_to_file(
    template_id: &str,
    preset: Option<&str>,
    params: &BTreeMap<String, serde_json::Value>,
    width: Option<u32>,
    height: Option<u32>,
    out_path: &Path,
    project_dir: Option<&Path>,
) -> Result<(u32, u32, Vec<String>), MediaError> {
    let rendered = render_template_svg(template_id, preset, params, width, height, project_dir)?;
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let ext = out_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => {
            let (pw, ph) = render_svg_to_png(
                &rendered.svg,
                out_path,
                Some(rendered.width),
                Some(rendered.height),
            )?;
            Ok((pw, ph, rendered.warnings))
        }
        Some("svg") => {
            std::fs::write(out_path, rendered.svg.as_bytes())?;
            Ok((rendered.width, rendered.height, rendered.warnings))
        }
        other => Err(MediaError::ImageFailed {
            path: out_path.to_path_buf(),
            message: format!(
                "unsupported template output extension {:?}; expected '.svg' or '.png'",
                other.unwrap_or_default()
            ),
        }),
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x00000100000001b3;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Renders a binding to SVG and materializes it to a deterministic content-hashed `.svg` file in `out_dir`.
pub fn materialize_template_svg(
    binding: &SvgTemplateBinding,
    out_dir: &Path,
    project_dir: Option<&Path>,
) -> Result<(PathBuf, Vec<String>), MediaError> {
    let width = (binding.width > 0).then_some(binding.width);
    let height = (binding.height > 0).then_some(binding.height);
    let rendered = render_template_svg(
        &binding.template,
        binding.preset.as_deref(),
        &binding.params,
        width,
        height,
        project_dir,
    )?;

    let hash_hex = format!("{:016x}", fnv1a_64(rendered.svg.as_bytes()));
    let hash12 = &hash_hex[..12];
    let file_name = format!("tpl_{}_{hash12}.svg", binding.template);
    let out_path = out_dir.join(file_name);

    std::fs::create_dir_all(out_dir)?;
    if !out_path.exists() {
        std::fs::write(&out_path, rendered.svg.as_bytes())?;
    }

    Ok((out_path, rendered.warnings))
}

// ---------------------------------------------------------------------------
// Shared parameter & geometry helpers
// ---------------------------------------------------------------------------

fn param_str(params: &BTreeMap<String, serde_json::Value>, key: &str) -> Option<String> {
    params.get(key).and_then(|v| match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    })
}

fn param_bool(params: &BTreeMap<String, serde_json::Value>, key: &str) -> Option<bool> {
    params.get(key).and_then(|v| match v {
        serde_json::Value::Bool(b) => Some(*b),
        serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    })
}

fn param_f32(
    template_id: &str,
    params: &BTreeMap<String, serde_json::Value>,
    key: &str,
) -> Result<Option<f32>, MediaError> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let parsed = match v {
        serde_json::Value::Number(n) => n.as_f64().map(|x| x as f32),
        serde_json::Value::String(s) if !s.trim().is_empty() => s.trim().parse::<f32>().ok(),
        _ => None,
    };
    match parsed {
        Some(num) if num.is_finite() => Ok(Some(num)),
        _ => Err(template_error(
            template_id,
            format!("parameter '{key}' must be a finite number"),
        )),
    }
}

fn parse_theme(
    template_id: &str,
    params: &BTreeMap<String, serde_json::Value>,
    default_theme: ThemeKind,
) -> Result<ThemeKind, MediaError> {
    let Some(raw) = param_str(params, "theme") else {
        return Ok(default_theme);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => Ok(default_theme),
        "cream" => Ok(ThemeKind::Cream),
        "dark" => Ok(ThemeKind::Dark),
        other => Err(template_error(
            template_id,
            format!("unknown theme '{other}'; expected 'cream' or 'dark'"),
        )),
    }
}

fn compute_portrait_window(
    template_id: &str,
    width: u32,
    height: u32,
    window_aspect: &str,
) -> Result<(u32, u32, u32), MediaError> {
    let win_h = match window_aspect.trim() {
        "" | "16:9" => ((width as f64) * 9.0 / 16.0).round() as u32,
        "4:3" => ((width as f64) * 3.0 / 4.0).round() as u32,
        "1:1" => width,
        other => {
            return Err(template_error(
                template_id,
                format!("unsupported window_aspect '{other}'; expected '16:9', '4:3', or '1:1'"),
            ));
        }
    };

    let margin_h = height.saturating_sub(win_h);
    if height <= width || (margin_h as f64) < (height as f64) * 0.25 {
        return Err(template_error(
            template_id,
            format!(
                "'{template_id}' requires a portrait canvas with sufficient top/bottom matte area (got {width}x{height} with window_aspect '{window_aspect}'); use a portrait canvas (e.g. 9:16 or 4:5) or switch to 'story_card' preset 'paper_prologue'"
            ),
        ));
    }

    let top_h = margin_h / 2;
    let win_bottom = top_h + win_h;
    Ok((top_h, win_h, win_bottom))
}

/// Renders a 4-point editorial star sparkle centered at `(cx, cy)`.
fn push_sparkle(svg: &mut String, cx: f32, cy: f32, r: f32, color: &str, opacity: f32) {
    let _ = writeln!(
        svg,
        r#"  <path d="M {cx:.2} {:.2} Q {cx:.2} {cy:.2} {:.2} {cy:.2} Q {cx:.2} {cy:.2} {cx:.2} {:.2} Q {cx:.2} {cy:.2} {:.2} {cy:.2} Q {cx:.2} {cy:.2} {cx:.2} {:.2} Z" fill="{color}" fill-opacity="{opacity:.2}"/>"#,
        cy - r,
        cx + r,
        cy + r,
        cx - r,
        cy - r,
    );
}

/// Renders an optional stamp seal box (`2x2` grid for 4 chars, single centered line for 1-3 chars).
/// Truncates strings longer than 4 chars with a warning. Never renders when `seal_text` is empty.
#[allow(clippy::too_many_arguments)]
fn push_seal(
    svg: &mut String,
    seal_text: &str,
    sx: f32,
    sy: f32,
    size: f32,
    rx: f32,
    stroke_w: f32,
    color: &str,
    font_escaped: &str,
    warnings: &mut Vec<String>,
) {
    let trimmed = seal_text.trim();
    if trimmed.is_empty() {
        return;
    }
    let mut chars: Vec<char> = trimmed.chars().collect();
    if chars.len() > 4 {
        warnings.push(format!(
            "seal_text '{trimmed}' has {} characters; truncated to first 4 characters",
            chars.len()
        ));
        chars.truncate(4);
    }

    let _ = writeln!(
        svg,
        r#"  <rect id="seal-box" x="{sx:.2}" y="{sy:.2}" width="{size:.2}" height="{size:.2}" rx="{rx:.2}" fill="none" stroke="{color}" stroke-width="{stroke_w:.2}"/>"#
    );

    let unit = size / 60.0;
    match chars.len() {
        4 => {
            let char_fs = 22.0 * unit;
            let baseline_shift = char_fs * 0.35;
            let cols = [sx + size * 0.29, sx + size * 0.71];
            let rows = [
                sy + size * 0.29 + baseline_shift,
                sy + size * 0.71 + baseline_shift,
            ];
            let coords = [
                (cols[0], rows[0], chars[0]),
                (cols[1], rows[0], chars[1]),
                (cols[0], rows[1], chars[2]),
                (cols[1], rows[1], chars[3]),
            ];
            for (x, y, ch) in coords {
                let escaped = escape_xml(&ch.to_string());
                let _ = writeln!(
                    svg,
                    r#"  <text x="{x:.2}" y="{y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{char_fs:.2}" font-weight="700" fill="{color}">{escaped}</text>"#
                );
            }
        }
        1 => {
            let char_fs = 30.0 * unit;
            let x = sx + size * 0.5;
            let y = sy + size * 0.5 + char_fs * 0.35;
            let escaped = escape_xml(&chars[0].to_string());
            let _ = writeln!(
                svg,
                r#"  <text x="{x:.2}" y="{y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{char_fs:.2}" font-weight="700" fill="{color}">{escaped}</text>"#
            );
        }
        2 => {
            let char_fs = 22.0 * unit;
            let spacing = 2.0 * unit;
            let x = sx + size * 0.5;
            let y = sy + size * 0.5 + char_fs * 0.35;
            let text: String = chars.into_iter().collect();
            let escaped = escape_xml(&text);
            let _ = writeln!(
                svg,
                r#"  <text x="{x:.2}" y="{y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{char_fs:.2}" font-weight="700" letter-spacing="{spacing:.2}" fill="{color}">{escaped}</text>"#
            );
        }
        _ => {
            // 3 chars single-line centered
            let char_fs = 16.5 * unit;
            let spacing = 0.5 * unit;
            let x = sx + size * 0.5;
            let y = sy + size * 0.5 + char_fs * 0.35;
            let text: String = chars.into_iter().collect();
            let escaped = escape_xml(&text);
            let _ = writeln!(
                svg,
                r#"  <text x="{x:.2}" y="{y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{char_fs:.2}" font-weight="700" letter-spacing="{spacing:.2}" fill="{color}">{escaped}</text>"#
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Built-in Template 1: cinema_frame
// ---------------------------------------------------------------------------

fn render_cinema_frame(
    preset: Option<&str>,
    params: &BTreeMap<String, serde_json::Value>,
    width: u32,
    height: u32,
) -> Result<RenderedTemplate, MediaError> {
    let preset_name = preset.unwrap_or("cream").trim();
    let (default_theme, default_sparkles, is_minimal) = match preset_name {
        "" | "cream" => (ThemeKind::Cream, true, false),
        "dark" => (ThemeKind::Dark, false, false),
        "minimal" => (ThemeKind::Dark, false, true),
        other => {
            return Err(template_error(
                "cinema_frame",
                format!(
                    "unknown cinema_frame preset '{other}'; expected 'cream', 'dark', or 'minimal'"
                ),
            ));
        }
    };

    let theme = parse_theme("cinema_frame", params, default_theme)?;
    let mut palette = ThemePalette::for_theme(theme);

    if let Some(c) = validate_optional_color("cinema_frame", params, "bg_color")? {
        palette.matte = c;
    }
    if let Some(c) = validate_optional_color("cinema_frame", params, "title_color")? {
        palette.title = c;
    }
    if let Some(c) = validate_optional_color("cinema_frame", params, "subtitle_color")? {
        palette.subtitle = c;
    }
    if let Some(c) = validate_optional_color("cinema_frame", params, "seal_color")? {
        palette.seal = c;
    }
    if let Some(c) = validate_optional_color("cinema_frame", params, "eyebrow_color")? {
        palette.eyebrow = c;
    }
    if let Some(c) = validate_optional_color("cinema_frame", params, "motto_color")? {
        palette.motto = c;
    }

    let window_aspect = param_str(params, "window_aspect").unwrap_or_else(|| "16:9".to_string());
    let (top_h, _win_h, win_bottom) =
        compute_portrait_window("cinema_frame", width, height, &window_aspect)?;
    let bottom_h = height - win_bottom;

    let eyebrow = param_str(params, "eyebrow")
        .unwrap_or_default()
        .trim()
        .to_string();
    let title = param_str(params, "title")
        .unwrap_or_default()
        .trim()
        .to_string();
    let subtitle = param_str(params, "subtitle")
        .unwrap_or_default()
        .trim()
        .to_string();
    let motto = param_str(params, "motto")
        .unwrap_or_default()
        .trim()
        .to_string();
    let seal_text = param_str(params, "seal_text")
        .unwrap_or_default()
        .trim()
        .to_string();
    let font = param_str(params, "font")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FONT.to_string());
    let font_escaped = escape_xml(font.trim());
    let sparkles = param_bool(params, "sparkles").unwrap_or(default_sparkles);

    let wf = width as f32;
    let top_hf = top_h as f32;
    let bot_hf = bottom_h as f32;
    let sx = wf / 1080.0;
    let sy_bar = top_hf / 656.0;
    let ui_scale = sx.min(sy_bar.max(0.55));
    let cx = wf * 0.5;

    let mut warnings = Vec::new();
    let mut svg = String::with_capacity(2048);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">"#
    );

    // Top and bottom opaque matte bars (center window y=top_h..win_bottom stays strictly transparent!)
    let _ = writeln!(
        svg,
        r#"  <rect id="matte-top" x="0" y="0" width="{width}" height="{top_h}" fill="{}"/>"#,
        palette.matte
    );
    let _ = writeln!(
        svg,
        r#"  <rect id="matte-bottom" x="0" y="{win_bottom}" width="{width}" height="{bottom_h}" fill="{}"/>"#,
        palette.matte
    );

    // Subtle hairlines sitting strictly inside the top and bottom matte edges
    let hairline_h = (2.0 * sx).max(1.0);
    let top_hairline_y = (top_hf - hairline_h).max(0.0);
    let _ = writeln!(
        svg,
        r#"  <rect x="0" y="{top_hairline_y:.2}" width="{width}" height="{hairline_h:.2}" fill="{}"/>"#,
        palette.hairline
    );
    let _ = writeln!(
        svg,
        r#"  <rect x="0" y="{win_bottom}" width="{width}" height="{hairline_h:.2}" fill="{}"/>"#,
        palette.hairline
    );

    // Eyebrow
    if !eyebrow.is_empty() {
        let eyebrow_fs = 25.0 * ui_scale;
        let eyebrow_ls = 4.5 * ui_scale;
        let eyebrow_y = top_hf * 0.442;
        let _ = writeln!(
            svg,
            r#"  <text id="eyebrow" x="{cx:.2}" y="{eyebrow_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{eyebrow_fs:.2}" font-weight="400" letter-spacing="{eyebrow_ls:.2}" fill="{}">{}</text>"#,
            palette.eyebrow,
            escape_xml(&eyebrow)
        );
    }

    // Adaptive [Title + Gap + Seal] horizontal centering
    let has_seal = !seal_text.is_empty();
    let title_center_y = top_hf * 0.568;
    let seal_size = 60.0 * ui_scale;
    let seal_rx = 9.0 * ui_scale;
    let seal_stroke = 2.4 * ui_scale;
    let seal_gap = 20.0 * ui_scale;
    let safe_margin = 48.0 * sx;
    let max_safe_width = (wf - 2.0 * safe_margin).max(120.0);

    if !title.is_empty() {
        let char_count = title.chars().count();
        let (mut font_size, mut letter_spacing) = if char_count <= 6 {
            (84.0 * ui_scale, 10.0 * ui_scale)
        } else if char_count <= 10 {
            (72.0 * ui_scale, 5.0 * ui_scale)
        } else {
            (62.0 * ui_scale, 3.0 * ui_scale)
        };
        let min_font_size = 42.0 * ui_scale;
        let seal_extra = if has_seal { seal_gap + seal_size } else { 0.0 };

        let mut title_w =
            measure_svg_text_width(&title, font.trim(), font_size, true, letter_spacing);
        let mut group_w = title_w + seal_extra;

        for _ in 0..4 {
            if group_w <= max_safe_width || font_size <= min_font_size + 0.05 {
                break;
            }
            let avail_title_w = (max_safe_width - seal_extra).max(1.0);
            let ratio = (avail_title_w / title_w.max(1.0)).clamp(0.25, 0.99);
            font_size = (font_size * ratio * 0.985).max(min_font_size);
            letter_spacing = (letter_spacing * ratio).max(0.0);
            title_w = measure_svg_text_width(&title, font.trim(), font_size, true, letter_spacing);
            group_w = title_w + seal_extra;
        }

        if group_w > max_safe_width {
            warnings.push(format!(
                "title '{title}' remains wider than safe margin ({group_w:.1}px > {max_safe_width:.1}px) at minimum font size {min_font_size:.1}px"
            ));
        }

        let title_x = ((wf - group_w) * 0.5).max(safe_margin);
        let title_baseline_y = title_center_y + font_size * 0.36;
        let _ = writeln!(
            svg,
            r#"  <text id="title" x="{title_x:.2}" y="{title_baseline_y:.2}" text-anchor="start" font-family="{font_escaped}" font-size="{font_size:.2}" font-weight="700" letter-spacing="{letter_spacing:.2}" fill="{}">{}</text>"#,
            palette.title,
            escape_xml(&title)
        );

        if has_seal {
            let max_seal_x = (wf - safe_margin - seal_size).max(title_x + 4.0);
            let seal_x = (title_x + title_w + seal_gap).min(max_seal_x);
            let seal_y = title_center_y - seal_size * 0.5;
            push_seal(
                &mut svg,
                &seal_text,
                seal_x,
                seal_y,
                seal_size,
                seal_rx,
                seal_stroke,
                &palette.seal,
                &font_escaped,
                &mut warnings,
            );
        }
    } else if has_seal {
        let seal_x = cx - seal_size * 0.5;
        let seal_y = title_center_y - seal_size * 0.5;
        push_seal(
            &mut svg,
            &seal_text,
            seal_x,
            seal_y,
            seal_size,
            seal_rx,
            seal_stroke,
            &palette.seal,
            &font_escaped,
            &mut warnings,
        );
    }

    // Subtle divider between title and subtitle (omitted in `minimal` preset)
    if !is_minimal && (!title.is_empty() || !subtitle.is_empty()) {
        let div_w = 180.0 * ui_scale;
        let div_x = cx - div_w * 0.5;
        let div_y = top_hf * 0.695;
        let div_h = (1.5 * ui_scale).max(1.0);
        let _ = writeln!(
            svg,
            r#"  <rect id="divider" x="{div_x:.2}" y="{div_y:.2}" width="{div_w:.2}" height="{div_h:.2}" fill="{}"/>"#,
            palette.divider
        );
    }

    // Subtitle
    if !subtitle.is_empty() {
        let sub_fs = 33.0 * ui_scale;
        let sub_ls = 8.0 * ui_scale;
        let sub_y = top_hf * 0.793;
        let _ = writeln!(
            svg,
            r#"  <text id="subtitle" x="{cx:.2}" y="{sub_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{sub_fs:.2}" font-weight="400" letter-spacing="{sub_ls:.2}" fill="{}">{}</text>"#,
            palette.subtitle,
            escape_xml(&subtitle)
        );
    }

    // Optional decorative 4-point star sparkles in bottom matte:
    // Anchored at (118, 1418) and (958, 1554) on 1080x1920.
    if sparkles {
        let bot_scale_y = bot_hf / 656.0;
        let sp1_x = 118.0 * sx;
        let sp1_y = (win_bottom as f32) + 154.0 * bot_scale_y;
        let sp2_x = 958.0 * sx;
        let sp2_y = (win_bottom as f32) + 290.0 * bot_scale_y;
        push_sparkle(&mut svg, sp1_x, sp1_y, 14.0 * ui_scale, &palette.sparkle, 0.75);
        push_sparkle(&mut svg, sp2_x, sp2_y, 11.0 * ui_scale, &palette.sparkle, 0.65);
    }

    // Bottom motto (auto-wrapped in `·  <motto>  ·` unless already flanked by `·`)
    if !motto.is_empty() {
        let formatted_motto = if motto.starts_with('·') && motto.ends_with('·') {
            motto.clone()
        } else {
            format!("·  {motto}  ·")
        };
        let motto_fs = 23.0 * ui_scale;
        let motto_ls = 5.5 * ui_scale;
        let motto_y = (win_bottom as f32) + bot_hf * 0.604;
        let _ = writeln!(
            svg,
            r#"  <text id="motto" x="{cx:.2}" y="{motto_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{motto_fs:.2}" font-weight="400" letter-spacing="{motto_ls:.2}" fill="{}">{}</text>"#,
            palette.motto,
            escape_xml(&formatted_motto)
        );
    }

    svg.push_str("</svg>\n");
    Ok(RenderedTemplate {
        svg,
        width,
        height,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Built-in Template 1b: cinema_frame_horizontal (16:9 widescreen dual-theme cover)
// ---------------------------------------------------------------------------

/// Returns the inner transparent artwork cutout `(x, y, w, h)` for the `cream` preset of
/// `cinema_frame_horizontal` so cover compositors can frame the hero image inside the matte border.
pub fn cinema_frame_horizontal_cream_window(width: u32, height: u32) -> (u32, u32, u32, u32) {
    let sx = (width as f64) / 1920.0;
    let sy = (height as f64) / 1080.0;
    let margin_x = (56.0 * sx).round().max(1.0) as u32;
    let top_pad = (44.0 * sy).round().max(1.0) as u32;
    let bottom_band = (214.0 * sy).round().max(1.0) as u32;
    let win_w = width.saturating_sub(margin_x.saturating_mul(2)).max(1);
    let win_h = height
        .saturating_sub(top_pad.saturating_add(bottom_band))
        .max(1);
    (margin_x, top_pad, win_w, win_h)
}

fn render_cinema_frame_horizontal(
    preset: Option<&str>,
    params: &BTreeMap<String, serde_json::Value>,
    width: u32,
    height: u32,
) -> Result<RenderedTemplate, MediaError> {
    if width <= height {
        return Err(template_error(
            "cinema_frame_horizontal",
            format!(
                "'cinema_frame_horizontal' requires a landscape canvas (width > height, got {width}x{height}); use 'cinema_frame' for portrait layouts"
            ),
        ));
    }

    let preset_name = preset.unwrap_or("dark").trim();
    let (default_theme, default_sparkles, is_minimal) = match preset_name {
        "" | "dark" => (ThemeKind::Dark, false, false),
        "cream" => (ThemeKind::Cream, true, false),
        "minimal" => (ThemeKind::Dark, false, true),
        other => {
            return Err(template_error(
                "cinema_frame_horizontal",
                format!(
                    "unknown cinema_frame_horizontal preset '{other}'; expected 'dark', 'cream', or 'minimal'"
                ),
            ));
        }
    };

    let theme = parse_theme("cinema_frame_horizontal", params, default_theme)?;
    let mut palette = ThemePalette::for_theme(theme);

    if let Some(c) = validate_optional_color("cinema_frame_horizontal", params, "bg_color")? {
        palette.matte = c;
    }
    if let Some(c) = validate_optional_color("cinema_frame_horizontal", params, "title_color")? {
        palette.title = c;
    }
    if let Some(c) = validate_optional_color("cinema_frame_horizontal", params, "subtitle_color")? {
        palette.subtitle = c;
    }
    if let Some(c) = validate_optional_color("cinema_frame_horizontal", params, "seal_color")? {
        palette.seal = c;
    }

    let title = param_str(params, "title")
        .unwrap_or_default()
        .trim()
        .to_string();
    let subtitle = param_str(params, "subtitle")
        .unwrap_or_default()
        .trim()
        .to_string();
    let seal_text = param_str(params, "seal_text")
        .unwrap_or_default()
        .trim()
        .to_string();
    let font = param_str(params, "font")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FONT.to_string());
    let font_escaped = escape_xml(font.trim());
    let sparkles = param_bool(params, "sparkles").unwrap_or(default_sparkles);

    let wf = width as f32;
    let hf = height as f32;
    let sx = wf / 1920.0;
    let sy = hf / 1080.0;
    let ui_scale = sx.min(sy);
    let cx = wf * 0.5;
    let has_seal = !seal_text.is_empty();

    let mut warnings = Vec::new();
    let mut svg = String::with_capacity(2560);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">"#
    );

    if theme == ThemeKind::Cream {
        let (wx, wy, ww, wh) = cinema_frame_horizontal_cream_window(width, height);
        let right_x = wx + ww;
        let right_w = width.saturating_sub(right_x);
        let bottom_y = wy + wh;
        let bottom_h = height.saturating_sub(bottom_y);

        // Four outer matte rects keep the artwork cutout (wx, wy, ww, wh) strictly transparent.
        let _ = writeln!(
            svg,
            r#"  <rect id="matte-top" x="0" y="0" width="{width}" height="{wy}" fill="{}"/>"#,
            palette.matte
        );
        let _ = writeln!(
            svg,
            r#"  <rect id="matte-bottom" x="0" y="{bottom_y}" width="{width}" height="{bottom_h}" fill="{}"/>"#,
            palette.matte
        );
        let _ = writeln!(
            svg,
            r#"  <rect id="matte-left" x="0" y="{wy}" width="{wx}" height="{wh}" fill="{}"/>"#,
            palette.matte
        );
        let _ = writeln!(
            svg,
            r#"  <rect id="matte-right" x="{right_x}" y="{wy}" width="{right_w}" height="{wh}" fill="{}"/>"#,
            palette.matte
        );
        let stroke_w = (2.0 * ui_scale).max(1.0);
        let _ = writeln!(
            svg,
            r#"  <rect id="window-border" x="{wx}" y="{wy}" width="{ww}" height="{wh}" fill="none" stroke="{}" stroke-width="{stroke_w:.2}"/>"#,
            palette.hairline
        );

        let seal_size = 68.0 * ui_scale;
        let seal_rx = 11.0 * ui_scale;
        let seal_stroke = 2.8 * ui_scale;
        let seal_gap = 24.0 * ui_scale;
        let safe_margin = 72.0 * sx;
        let max_safe_width = (wf - 2.0 * safe_margin).max(160.0);
        let title_center_y = (bottom_y as f32) + (bottom_h as f32) * 0.37;

        if !title.is_empty() {
            let char_count = title.chars().count();
            let (mut font_size, mut letter_spacing) = if char_count <= 8 {
                (74.0 * ui_scale, 5.5 * ui_scale)
            } else if char_count <= 12 {
                (64.0 * ui_scale, 3.5 * ui_scale)
            } else {
                (54.0 * ui_scale, 2.0 * ui_scale)
            };
            let min_font_size = 36.0 * ui_scale;
            let seal_extra = if has_seal { seal_gap + seal_size } else { 0.0 };

            let mut title_w =
                measure_svg_text_width(&title, font.trim(), font_size, true, letter_spacing);
            let mut group_w = title_w + seal_extra;
            for _ in 0..4 {
                if group_w <= max_safe_width || font_size <= min_font_size + 0.05 {
                    break;
                }
                let avail_title_w = (max_safe_width - seal_extra).max(1.0);
                let ratio = (avail_title_w / title_w.max(1.0)).clamp(0.25, 0.99);
                font_size = (font_size * ratio * 0.985).max(min_font_size);
                letter_spacing = (letter_spacing * ratio).max(0.0);
                title_w =
                    measure_svg_text_width(&title, font.trim(), font_size, true, letter_spacing);
                group_w = title_w + seal_extra;
            }
            if group_w > max_safe_width {
                warnings.push(format!(
                    "title '{title}' remains wider than safe margin ({group_w:.1}px > {max_safe_width:.1}px) at minimum font size {min_font_size:.1}px"
                ));
            }

            let title_x = ((wf - group_w) * 0.5).max(safe_margin);
            let title_baseline_y = title_center_y + font_size * 0.35;
            let _ = writeln!(
                svg,
                r#"  <text id="title" x="{title_x:.2}" y="{title_baseline_y:.2}" text-anchor="start" font-family="{font_escaped}" font-size="{font_size:.2}" font-weight="700" letter-spacing="{letter_spacing:.2}" fill="{}">{}</text>"#,
                palette.title,
                escape_xml(&title)
            );
            if has_seal {
                let max_seal_x = (wf - safe_margin - seal_size).max(title_x + 4.0);
                let seal_x = (title_x + title_w + seal_gap).min(max_seal_x);
                let seal_y = title_center_y - seal_size * 0.5;
                push_seal(
                    &mut svg,
                    &seal_text,
                    seal_x,
                    seal_y,
                    seal_size,
                    seal_rx,
                    seal_stroke,
                    &palette.seal,
                    &font_escaped,
                    &mut warnings,
                );
            }
        } else if has_seal {
            let seal_x = cx - seal_size * 0.5;
            let seal_y = title_center_y - seal_size * 0.5;
            push_seal(
                &mut svg,
                &seal_text,
                seal_x,
                seal_y,
                seal_size,
                seal_rx,
                seal_stroke,
                &palette.seal,
                &font_escaped,
                &mut warnings,
            );
        }

        if !subtitle.is_empty() {
            let sub_fs = 29.0 * ui_scale;
            let sub_ls = 4.5 * ui_scale;
            let sub_y = (bottom_y as f32) + (bottom_h as f32) * 0.78;
            let _ = writeln!(
                svg,
                r#"  <text id="subtitle" x="{cx:.2}" y="{sub_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{sub_fs:.2}" font-weight="400" letter-spacing="{sub_ls:.2}" fill="{}">{}</text>"#,
                palette.subtitle,
                escape_xml(&subtitle)
            );
        }

        if sparkles {
            let sp_y = (bottom_y as f32) + (bottom_h as f32) * 0.50;
            push_sparkle(
                &mut svg,
                112.0 * sx,
                sp_y,
                13.0 * ui_scale,
                &palette.sparkle,
                0.78,
            );
            push_sparkle(
                &mut svg,
                wf - 112.0 * sx,
                sp_y,
                11.0 * ui_scale,
                &palette.sparkle,
                0.68,
            );
        }
    } else {
        // Dark theatrical full-bleed poster: upper hero zone stays transparent,
        // smooth bottom obsidian gradient grounds title + seal + subtitle.
        let grad_top = hf * 0.57;
        let grad_h = hf - grad_top;
        let _ = writeln!(
            svg,
            r##"  <defs>
    <linearGradient id="bottom-scrim" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="{matte}" stop-opacity="0.00"/>
      <stop offset="32%" stop-color="{matte}" stop-opacity="0.36"/>
      <stop offset="64%" stop-color="{matte}" stop-opacity="0.82"/>
      <stop offset="100%" stop-color="{matte}" stop-opacity="0.95"/>
    </linearGradient>
  </defs>
  <rect id="scrim-bottom" x="0" y="{grad_top:.2}" width="{width}" height="{grad_h:.2}" fill="url(#bottom-scrim)"/>"##,
            matte = palette.matte
        );

        if !is_minimal {
            let inset = 24.0 * ui_scale;
            let bw = (wf - 2.0 * inset).max(1.0);
            let bh = (hf - 2.0 * inset).max(1.0);
            let sw = (2.0 * ui_scale).max(1.0);
            let _ = writeln!(
                svg,
                r#"  <rect id="cinema-border" x="{inset:.2}" y="{inset:.2}" width="{bw:.2}" height="{bh:.2}" fill="none" stroke="{}" stroke-opacity="0.55" stroke-width="{sw:.2}"/>"#,
                palette.hairline
            );
        }

        let seal_size = 82.0 * ui_scale;
        let seal_rx = 13.0 * ui_scale;
        let seal_stroke = 3.4 * ui_scale;
        let seal_gap = 28.0 * ui_scale;
        let safe_margin = 84.0 * sx;
        let max_safe_width = (wf - 2.0 * safe_margin).max(180.0);
        let title_center_y = hf * 0.822;

        if !title.is_empty() {
            let char_count = title.chars().count();
            let (mut font_size, mut letter_spacing) = if char_count <= 7 {
                (94.0 * ui_scale, 7.0 * ui_scale)
            } else if char_count <= 10 {
                (84.0 * ui_scale, 5.0 * ui_scale)
            } else {
                (70.0 * ui_scale, 3.0 * ui_scale)
            };
            let min_font_size = 44.0 * ui_scale;
            let seal_extra = if has_seal { seal_gap + seal_size } else { 0.0 };

            let mut title_w =
                measure_svg_text_width(&title, font.trim(), font_size, true, letter_spacing);
            let mut group_w = title_w + seal_extra;
            for _ in 0..4 {
                if group_w <= max_safe_width || font_size <= min_font_size + 0.05 {
                    break;
                }
                let avail_title_w = (max_safe_width - seal_extra).max(1.0);
                let ratio = (avail_title_w / title_w.max(1.0)).clamp(0.25, 0.99);
                font_size = (font_size * ratio * 0.985).max(min_font_size);
                letter_spacing = (letter_spacing * ratio).max(0.0);
                title_w =
                    measure_svg_text_width(&title, font.trim(), font_size, true, letter_spacing);
                group_w = title_w + seal_extra;
            }
            if group_w > max_safe_width {
                warnings.push(format!(
                    "title '{title}' remains wider than safe margin ({group_w:.1}px > {max_safe_width:.1}px) at minimum font size {min_font_size:.1}px"
                ));
            }

            let title_x = ((wf - group_w) * 0.5).max(safe_margin);
            let title_baseline_y = title_center_y + font_size * 0.35;
            let shadow_dy = 3.0 * ui_scale;
            let title_xml = escape_xml(&title);
            let _ = writeln!(
                svg,
                r##"  <text x="{title_x:.2}" y="{:.2}" text-anchor="start" font-family="{font_escaped}" font-size="{font_size:.2}" font-weight="700" letter-spacing="{letter_spacing:.2}" fill="#000000" fill-opacity="0.72">{title_xml}</text>"##,
                title_baseline_y + shadow_dy
            );
            let _ = writeln!(
                svg,
                r#"  <text id="title" x="{title_x:.2}" y="{title_baseline_y:.2}" text-anchor="start" font-family="{font_escaped}" font-size="{font_size:.2}" font-weight="700" letter-spacing="{letter_spacing:.2}" fill="{}">{title_xml}</text>"#,
                palette.title
            );

            if has_seal {
                let max_seal_x = (wf - safe_margin - seal_size).max(title_x + 4.0);
                let seal_x = (title_x + title_w + seal_gap).min(max_seal_x);
                let seal_y = title_center_y - seal_size * 0.5;
                let _ = writeln!(
                    svg,
                    r##"  <rect x="{seal_x:.2}" y="{seal_y:.2}" width="{seal_size:.2}" height="{seal_size:.2}" rx="{seal_rx:.2}" fill="#0A0909" fill-opacity="0.62"/>"##
                );
                push_seal(
                    &mut svg,
                    &seal_text,
                    seal_x,
                    seal_y,
                    seal_size,
                    seal_rx,
                    seal_stroke,
                    &palette.seal,
                    &font_escaped,
                    &mut warnings,
                );
            }
        } else if has_seal {
            let seal_x = cx - seal_size * 0.5;
            let seal_y = title_center_y - seal_size * 0.5;
            let _ = writeln!(
                svg,
                r##"  <rect x="{seal_x:.2}" y="{seal_y:.2}" width="{seal_size:.2}" height="{seal_size:.2}" rx="{seal_rx:.2}" fill="#0A0909" fill-opacity="0.62"/>"##
            );
            push_seal(
                &mut svg,
                &seal_text,
                seal_x,
                seal_y,
                seal_size,
                seal_rx,
                seal_stroke,
                &palette.seal,
                &font_escaped,
                &mut warnings,
            );
        }

        if !is_minimal && (!title.is_empty() || !subtitle.is_empty()) {
            let div_w = 340.0 * ui_scale;
            let div_x = cx - div_w * 0.5;
            let div_y = hf * 0.888;
            let div_h = (1.5 * ui_scale).max(1.0);
            let _ = writeln!(
                svg,
                r#"  <rect id="divider" x="{div_x:.2}" y="{div_y:.2}" width="{div_w:.2}" height="{div_h:.2}" fill="{}" fill-opacity="0.55"/>"#,
                palette.subtitle
            );
        }

        if !subtitle.is_empty() {
            let sub_fs = 34.0 * ui_scale;
            let sub_ls = 5.5 * ui_scale;
            let sub_y = hf * 0.942;
            let sub_xml = escape_xml(&subtitle);
            let _ = writeln!(
                svg,
                r##"  <text x="{cx:.2}" y="{:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{sub_fs:.2}" font-weight="400" letter-spacing="{sub_ls:.2}" fill="#000000" fill-opacity="0.72">{sub_xml}</text>"##,
                sub_y + 2.0 * ui_scale
            );
            let _ = writeln!(
                svg,
                r#"  <text id="subtitle" x="{cx:.2}" y="{sub_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{sub_fs:.2}" font-weight="400" letter-spacing="{sub_ls:.2}" fill="{}">{sub_xml}</text>"#,
                palette.subtitle
            );
        }
    }

    svg.push_str("</svg>\n");
    Ok(RenderedTemplate {
        svg,
        width,
        height,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Built-in Template 2: story_card (paper_prologue & cinema_scrim)
// ---------------------------------------------------------------------------

fn extract_story_lines(params: &BTreeMap<String, serde_json::Value>) -> Vec<String> {
    if let Some(val) = params.get("lines") {
        match val {
            serde_json::Value::Array(items) => {
                let mut out = Vec::new();
                for item in items {
                    if let Some(s) = item.as_str() {
                        for part in s.split('\n') {
                            out.push(part.trim_end().to_string());
                        }
                    }
                }
                if !out.is_empty() {
                    return out;
                }
            }
            serde_json::Value::String(s) if !s.trim().is_empty() => {
                return s.split('\n').map(|l| l.trim_end().to_string()).collect();
            }
            _ => {}
        }
    }
    if let Some(body) = param_str(params, "body")
        && !body.trim().is_empty()
    {
        return body.split('\n').map(|l| l.trim_end().to_string()).collect();
    }
    Vec::new()
}

fn is_cjk_break_after(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '）'
            | '》'
            | '」'
            | '』'
            | '”'
            | '’'
            | '】'
            | '〉'
            | ')'
            | ']'
            | ','
            | '.'
            | ';'
            | '!'
            | '?'
    )
}

fn wrap_text_lines(
    raw_lines: &[String],
    font: &str,
    font_size: f32,
    letter_spacing: f32,
    max_width: f32,
) -> Vec<String> {
    let mut wrapped = Vec::new();
    for raw in raw_lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            wrapped.push(String::new());
            continue;
        }
        if measure_svg_text_width(trimmed, font, font_size, false, letter_spacing) <= max_width {
            wrapped.push(trimmed.to_string());
            continue;
        }

        let chars: Vec<char> = trimmed.chars().collect();
        let mut start = 0usize;
        while start < chars.len() {
            while start < chars.len() && chars[start].is_whitespace() {
                start += 1;
            }
            if start >= chars.len() {
                break;
            }

            let mut end = start + 1;
            let mut last_soft_break: Option<usize> = None;
            let mut current = String::new();
            current.push(chars[start]);

            while end < chars.len() {
                let ch = chars[end];
                current.push(ch);
                let w = measure_svg_text_width(&current, font, font_size, false, letter_spacing);
                if w > max_width {
                    current.pop();
                    break;
                }
                if ch.is_whitespace() || is_cjk_break_after(ch) {
                    last_soft_break = Some(end + 1);
                }
                end += 1;
            }

            let mut break_at = if end < chars.len()
                && let Some(soft) = last_soft_break
                && soft > start + (end - start) / 2
            {
                soft
            } else {
                end
            };

            // Avoid CJK widow/orphan lines (1-2 chars + punctuation) and never start a line
            // with closing/trailing punctuation (避头点).
            if break_at < chars.len() {
                let remaining = chars.len() - break_at;
                if remaining <= 3 && break_at - start >= 6 {
                    let pull = (4 - remaining).min(break_at - start - 4);
                    break_at -= pull;
                }
                while break_at > start + 2 && is_cjk_break_after(chars[break_at]) {
                    break_at -= 1;
                }
            }

            let piece: String = chars[start..break_at].iter().collect();
            wrapped.push(piece.trim().to_string());
            start = break_at;
        }
    }
    wrapped
}

fn render_story_card(
    preset: Option<&str>,
    params: &BTreeMap<String, serde_json::Value>,
    width: u32,
    height: u32,
) -> Result<RenderedTemplate, MediaError> {
    let preset_name = preset.unwrap_or("paper_prologue").trim();
    match preset_name {
        "" | "paper_prologue" => render_story_card_paper_prologue(params, width, height),
        "cinema_scrim" => render_story_card_cinema_scrim(params, width, height),
        other => Err(template_error(
            "story_card",
            format!(
                "unknown story_card preset '{other}'; expected 'paper_prologue' or 'cinema_scrim'"
            ),
        )),
    }
}

fn render_story_card_paper_prologue(
    params: &BTreeMap<String, serde_json::Value>,
    width: u32,
    height: u32,
) -> Result<RenderedTemplate, MediaError> {
    let theme = parse_theme("story_card", params, ThemeKind::Cream)?;
    let mut palette = ThemePalette::for_theme(theme);

    if let Some(c) = validate_optional_color("story_card", params, "bg_color")? {
        palette.matte = c;
    }
    if let Some(c) = validate_optional_color("story_card", params, "title_color")?
        .or(validate_optional_color("story_card", params, "text_color")?)
    {
        palette.title = c;
    }
    if let Some(c) = validate_optional_color("story_card", params, "eyebrow_color")? {
        palette.eyebrow = c;
    }
    if let Some(c) = validate_optional_color("story_card", params, "seal_color")? {
        palette.seal = c;
    }

    let eyebrow = param_str(params, "eyebrow")
        .unwrap_or_default()
        .trim()
        .to_string();
    let raw_lines = extract_story_lines(params);
    let seal_text = param_str(params, "seal_text")
        .unwrap_or_default()
        .trim()
        .to_string();
    let motto = param_str(params, "motto")
        .unwrap_or_default()
        .trim()
        .to_string();
    let font = param_str(params, "font")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FONT.to_string());
    let font_escaped = escape_xml(font.trim());
    let default_sparkles = theme == ThemeKind::Cream;
    let sparkles = param_bool(params, "sparkles").unwrap_or(default_sparkles);

    let wf = width as f32;
    let hf = height as f32;
    let min_dim = wf.min(hf);
    let scale = min_dim / 1080.0;
    let cx = wf * 0.5;
    let inset = (72.0 * scale).round().max(16.0);
    let inner_w = (wf - 2.0 * inset).max(100.0);
    let inner_h = (hf - 2.0 * inset).max(100.0);

    let mut warnings = Vec::new();
    let mut svg = String::with_capacity(2048);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">"#
    );

    // Full-bleed opaque paper background
    let _ = writeln!(
        svg,
        r#"  <rect id="paper-bg" x="0" y="0" width="{width}" height="{height}" fill="{}"/>"#,
        palette.matte
    );

    // Thin inner border
    let border_rx = 6.0 * scale;
    let border_sw = (1.5 * scale).max(1.0);
    let _ = writeln!(
        svg,
        r#"  <rect id="inner-border" x="{inset:.2}" y="{inset:.2}" width="{inner_w:.2}" height="{inner_h:.2}" rx="{border_rx:.2}" fill="none" stroke="{}" stroke-width="{border_sw:.2}"/>"#,
        palette.hairline
    );

    // Optional diagonal corner sparkles inside the frame
    if sparkles {
        let sp_pad = 44.0 * scale;
        push_sparkle(
            &mut svg,
            wf - inset - sp_pad,
            inset + sp_pad,
            13.0 * scale,
            &palette.sparkle,
            0.75,
        );
        push_sparkle(
            &mut svg,
            inset + sp_pad,
            hf - inset - sp_pad,
            11.0 * scale,
            &palette.sparkle,
            0.65,
        );
    }

    // Header region (eyebrow + short hairline divider)
    let mut content_top = inset + (inner_h * 0.12).clamp(36.0 * scale, 160.0 * scale);
    if !eyebrow.is_empty() {
        let eyebrow_fs = 26.0 * scale;
        let eyebrow_ls = 5.0 * scale;
        let eyebrow_y = inset + (inner_h * 0.11).clamp(48.0 * scale, 180.0 * scale);
        let _ = writeln!(
            svg,
            r#"  <text id="eyebrow" x="{cx:.2}" y="{eyebrow_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{eyebrow_fs:.2}" font-weight="400" letter-spacing="{eyebrow_ls:.2}" fill="{}">{}</text>"#,
            palette.eyebrow,
            escape_xml(&eyebrow)
        );
        let div_w = 96.0 * scale;
        let div_y = eyebrow_y + 28.0 * scale;
        let div_h = (1.5 * scale).max(1.0);
        let _ = writeln!(
            svg,
            r#"  <rect id="divider" x="{:.2}" y="{div_y:.2}" width="{div_w:.2}" height="{div_h:.2}" fill="{}"/>"#,
            cx - div_w * 0.5,
            palette.divider
        );
        content_top = div_y + 44.0 * scale;
    }

    // Footer region (optional centered seal + optional motto)
    let has_seal = !seal_text.is_empty();
    let has_motto = !motto.is_empty();
    let seal_size = 56.0 * scale;
    let footer_pad = (inner_h * 0.08).clamp(32.0 * scale, 120.0 * scale);
    let mut content_bottom = hf - inset - footer_pad;

    if has_motto {
        let formatted_motto = if motto.starts_with('·') && motto.ends_with('·') {
            motto.clone()
        } else {
            format!("·  {motto}  ·")
        };
        let motto_fs = 22.0 * scale;
        let motto_ls = 4.5 * scale;
        let motto_y = hf - inset - (footer_pad * 0.65).max(28.0 * scale);
        let _ = writeln!(
            svg,
            r#"  <text id="motto" x="{cx:.2}" y="{motto_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{motto_fs:.2}" font-weight="400" letter-spacing="{motto_ls:.2}" fill="{}">{}</text>"#,
            palette.motto,
            escape_xml(&formatted_motto)
        );
        content_bottom = motto_y - 44.0 * scale;
    }

    if has_seal {
        let seal_y = if has_motto {
            content_bottom - seal_size - 16.0 * scale
        } else {
            hf - inset - footer_pad - seal_size
        };
        let seal_x = cx - seal_size * 0.5;
        push_seal(
            &mut svg,
            &seal_text,
            seal_x,
            seal_y,
            seal_size,
            8.5 * scale,
            2.2 * scale,
            &palette.seal,
            &font_escaped,
            &mut warnings,
        );
        content_bottom = seal_y - 36.0 * scale;
    }

    // Auto-wrapped vertically-centered multi-line body text
    if !raw_lines.is_empty() {
        let max_text_w = (inner_w - 112.0 * scale).max(inner_w * 0.65);
        let avail_h = (content_bottom - content_top).max(80.0 * scale);
        let is_landscape = width > height;
        let mut font_size = if is_landscape {
            if raw_lines.len() <= 5 {
                38.0 * scale
            } else if raw_lines.len() <= 8 {
                32.0 * scale
            } else {
                28.0 * scale
            }
        } else if raw_lines.len() <= 5 {
            42.0 * scale
        } else if raw_lines.len() <= 8 {
            36.0 * scale
        } else {
            32.0 * scale
        };
        let min_fs = 20.0 * scale;
        let mut letter_spacing = 3.0 * scale;
        let mut wrapped =
            wrap_text_lines(&raw_lines, font.trim(), font_size, letter_spacing, max_text_w);

        for _ in 0..4 {
            let line_h = font_size * 1.78;
            let total_h = (wrapped.len().saturating_sub(1) as f32) * line_h + font_size;
            if total_h <= avail_h || font_size <= min_fs + 0.1 {
                break;
            }
            let ratio = (avail_h / total_h.max(1.0)).clamp(0.5, 0.96);
            font_size = (font_size * ratio).max(min_fs);
            letter_spacing = (letter_spacing * ratio).max(0.0);
            wrapped =
                wrap_text_lines(&raw_lines, font.trim(), font_size, letter_spacing, max_text_w);
        }

        let line_h = font_size * 1.78;
        let block_h = (wrapped.len().saturating_sub(1) as f32) * line_h + font_size;
        let start_center_y =
            content_top + ((avail_h - block_h) * 0.5).max(0.0) + font_size * 0.5;
        let baseline_offset = font_size * 0.35;

        let _ = writeln!(svg, r#"  <g id="story-lines">"#);
        for (idx, line) in wrapped.iter().enumerate() {
            if line.is_empty() {
                continue;
            }
            let y = start_center_y + (idx as f32) * line_h + baseline_offset;
            let _ = writeln!(
                svg,
                r#"    <text x="{cx:.2}" y="{y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{font_size:.2}" font-weight="400" letter-spacing="{letter_spacing:.2}" fill="{}">{}</text>"#,
                palette.title,
                escape_xml(line)
            );
        }
        let _ = writeln!(svg, "  </g>");
    }

    svg.push_str("</svg>\n");
    Ok(RenderedTemplate {
        svg,
        width,
        height,
        warnings,
    })
}

fn render_story_card_cinema_scrim(
    params: &BTreeMap<String, serde_json::Value>,
    width: u32,
    height: u32,
) -> Result<RenderedTemplate, MediaError> {
    let theme = parse_theme("story_card", params, ThemeKind::Dark)?;
    let mut palette = ThemePalette::for_theme(theme);
    if theme == ThemeKind::Dark {
        // Warm champagne gold eyebrow & hairline read crisply over the translucent dark scrim.
        palette.eyebrow = "#DFC89E".to_string();
        palette.divider = "#B8A27A".to_string();
    }

    if let Some(c) = validate_optional_color("story_card", params, "bg_color")? {
        palette.matte = c.clone();
        palette.scrim_fill = c;
    }
    if let Some(c) = validate_optional_color("story_card", params, "title_color")?
        .or(validate_optional_color("story_card", params, "text_color")?)
    {
        palette.title = c;
    }
    if let Some(c) = validate_optional_color("story_card", params, "eyebrow_color")? {
        palette.eyebrow = c;
    }
    if let Some(c) = validate_optional_color("story_card", params, "seal_color")? {
        palette.seal = c;
    }

    let scrim_opacity = param_f32("story_card", params, "scrim_opacity")?
        .unwrap_or(DEFAULT_SCRIM_OPACITY);
    if !(0.0..=1.0).contains(&scrim_opacity) {
        return Err(template_error(
            "story_card",
            format!("scrim_opacity {scrim_opacity} out of range; expected 0.0..=1.0"),
        ));
    }
    let transparent_matte = param_bool(params, "transparent_matte").unwrap_or(false);
    let scrim_gradient = param_bool(params, "scrim_gradient").unwrap_or(false);
    let text_stroke = validate_optional_color("story_card", params, "text_stroke")?;

    let window_aspect = param_str(params, "window_aspect").unwrap_or_else(|| "16:9".to_string());
    let (top_h, win_h, win_bottom) =
        compute_portrait_window("story_card", width, height, &window_aspect)?;
    let bottom_h = height - win_bottom;

    let eyebrow = param_str(params, "eyebrow")
        .unwrap_or_default()
        .trim()
        .to_string();
    let raw_lines = extract_story_lines(params);
    let seal_text = param_str(params, "seal_text")
        .unwrap_or_default()
        .trim()
        .to_string();
    let motto = param_str(params, "motto")
        .unwrap_or_default()
        .trim()
        .to_string();
    let font = param_str(params, "font")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FONT.to_string());
    let font_escaped = escape_xml(font.trim());

    let wf = width as f32;
    let cx = wf * 0.5;
    let sx = wf / 1080.0;
    let win_hf = win_h as f32;
    let win_scale = (win_hf / 608.0).min(sx);
    let top_hf = top_h as f32;
    let bot_hf = bottom_h as f32;

    let mut warnings = Vec::new();
    let mut svg = String::with_capacity(2048);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">"#
    );

    // Opaque top & bottom matte bars (skipped when `transparent_matte` is true so an underlying
    // warm-cream or dark `brand_frame` shows through untouched)
    if !transparent_matte {
        let _ = writeln!(
            svg,
            r#"  <rect id="matte-top" x="0" y="0" width="{width}" height="{top_h}" fill="{}"/>"#,
            palette.matte
        );
        let _ = writeln!(
            svg,
            r#"  <rect id="matte-bottom" x="0" y="{win_bottom}" width="{width}" height="{bottom_h}" fill="{}"/>"#,
            palette.matte
        );
    }

    // Semi-transparent scrim over the center cinema window (solid or vertical gradient)
    if scrim_gradient {
        let mid_op = scrim_opacity.clamp(0.0, 1.0);
        let edge_op = (mid_op * 0.5625).clamp(0.0, mid_op);
        let _ = writeln!(
            svg,
            r#"  <defs><linearGradient id="cinema-scrim-grad" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="{c}" stop-opacity="{edge_op:.3}"/><stop offset="50%" stop-color="{c}" stop-opacity="{mid_op:.3}"/><stop offset="100%" stop-color="{c}" stop-opacity="{edge_op:.3}"/></linearGradient></defs>"#,
            c = palette.scrim_fill
        );
        let _ = writeln!(
            svg,
            r#"  <rect id="cinema-scrim" x="0" y="{top_h}" width="{width}" height="{win_h}" fill="url(#cinema-scrim-grad)"/>"#
        );
    } else {
        let _ = writeln!(
            svg,
            r#"  <rect id="cinema-scrim" x="0" y="{top_h}" width="{width}" height="{win_h}" fill="{}" fill-opacity="{scrim_opacity:.3}"/>"#,
            palette.scrim_fill
        );
    }

    // Hairlines inside matte edges (only when rendering own opaque mattes)
    if !transparent_matte {
        let hairline_h = (2.0 * sx).max(1.0);
        let _ = writeln!(
            svg,
            r#"  <rect x="0" y="{:.2}" width="{width}" height="{hairline_h:.2}" fill="{}"/>"#,
            (top_hf - hairline_h).max(0.0),
            palette.hairline
        );
        let _ = writeln!(
            svg,
            r#"  <rect x="0" y="{win_bottom}" width="{width}" height="{hairline_h:.2}" fill="{}"/>"#,
            palette.hairline
        );
    }

    // Vertically centered eyebrow + wrapped multi-line body inside the cinema window
    let pad_y = 40.0 * win_scale;
    let max_text_w = (wf - 120.0 * sx).max(wf * 0.72);
    let avail_h = (win_hf - 2.0 * pad_y).max(120.0 * win_scale);

    let has_eyebrow = !eyebrow.is_empty();
    let eyebrow_fs = 24.0 * win_scale;
    let eyebrow_ls = 5.0 * win_scale;
    let eyebrow_block_h = if has_eyebrow {
        eyebrow_fs + 48.0 * win_scale
    } else {
        0.0
    };

    let body_avail_h = (avail_h - eyebrow_block_h).max(60.0 * win_scale);
    let mut font_size = if raw_lines.len() <= 3 {
        40.0 * win_scale
    } else if raw_lines.len() <= 5 {
        35.0 * win_scale
    } else if raw_lines.len() <= 7 {
        30.0 * win_scale
    } else {
        26.0 * win_scale
    };
    let min_fs = 18.0 * win_scale;
    let single_line_fit_floor = 27.0 * win_scale;
    let mut letter_spacing = 2.5 * win_scale;

    // Preserve author-intended poetic line breaks when a mild font-size adjustment keeps
    // every line within `max_text_w` (prevents ugly 1-2 char wraps on ~24-28 CJK char lines).
    let max_raw_w = raw_lines
        .iter()
        .map(|l| measure_svg_text_width(l.trim(), font.trim(), font_size, false, letter_spacing))
        .fold(0.0_f32, f32::max);
    if max_raw_w > max_text_w {
        let ratio = (max_text_w / max_raw_w).clamp(0.5, 0.99);
        let candidate_fs = font_size * ratio * 0.985;
        if candidate_fs >= single_line_fit_floor {
            font_size = candidate_fs;
            letter_spacing = (letter_spacing * ratio).max(1.2 * win_scale);
        }
    }

    let mut wrapped =
        wrap_text_lines(&raw_lines, font.trim(), font_size, letter_spacing, max_text_w);

    for _ in 0..4 {
        let line_h = font_size * 1.65;
        let body_h = if wrapped.is_empty() {
            0.0
        } else {
            (wrapped.len().saturating_sub(1) as f32) * line_h + font_size
        };
        if body_h <= body_avail_h || font_size <= min_fs + 0.1 {
            break;
        }
        let ratio = (body_avail_h / body_h.max(1.0)).clamp(0.5, 0.96);
        font_size = (font_size * ratio).max(min_fs);
        letter_spacing = (letter_spacing * ratio).max(0.0);
        wrapped =
            wrap_text_lines(&raw_lines, font.trim(), font_size, letter_spacing, max_text_w);
    }

    let line_h = font_size * 1.65;
    let body_h = if wrapped.is_empty() {
        0.0
    } else {
        (wrapped.len().saturating_sub(1) as f32) * line_h + font_size
    };
    let total_block_h = eyebrow_block_h + body_h;
    let mut cursor_y = (top_h as f32) + pad_y + ((avail_h - total_block_h) * 0.5).max(0.0);

    let stroke_attr = if let Some(ref sc) = text_stroke {
        let sw = (1.6 * win_scale).max(1.0);
        format!(r#" stroke="{sc}" stroke-width="{sw:.2}" paint-order="stroke fill""#)
    } else {
        String::new()
    };

    if has_eyebrow {
        let eyebrow_y = cursor_y + eyebrow_fs * 0.85;
        let _ = writeln!(
            svg,
            r#"  <text id="eyebrow" x="{cx:.2}" y="{eyebrow_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{eyebrow_fs:.2}" font-weight="400" letter-spacing="{eyebrow_ls:.2}" fill="{}"{stroke_attr}>{}</text>"#,
            palette.eyebrow,
            escape_xml(&eyebrow)
        );
        let div_w = 88.0 * win_scale;
        let div_y = eyebrow_y + 20.0 * win_scale;
        let div_h = (1.5 * win_scale).max(1.0);
        let _ = writeln!(
            svg,
            r#"  <rect id="divider" x="{:.2}" y="{div_y:.2}" width="{div_w:.2}" height="{div_h:.2}" fill="{}"/>"#,
            cx - div_w * 0.5,
            palette.divider
        );
        cursor_y += eyebrow_block_h;
    }

    if !wrapped.is_empty() {
        let baseline_offset = font_size * 0.85;
        let _ = writeln!(svg, r#"  <g id="story-lines">"#);
        for (idx, line) in wrapped.iter().enumerate() {
            if line.is_empty() {
                continue;
            }
            let y = cursor_y + (idx as f32) * line_h + baseline_offset;
            let _ = writeln!(
                svg,
                r#"    <text x="{cx:.2}" y="{y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{font_size:.2}" font-weight="400" letter-spacing="{letter_spacing:.2}" fill="{}"{stroke_attr}>{}</text>"#,
                palette.title,
                escape_xml(line)
            );
        }
        let _ = writeln!(svg, "  </g>");
    }

    // Optional seal / motto in bottom matte if explicitly provided
    let bot_scale = sx.min((bot_hf / 656.0).max(0.55));
    if !seal_text.is_empty() {
        let seal_size = 56.0 * bot_scale;
        let seal_x = cx - seal_size * 0.5;
        let seal_y = (win_bottom as f32) + bot_hf * 0.42 - seal_size * 0.5;
        push_seal(
            &mut svg,
            &seal_text,
            seal_x,
            seal_y,
            seal_size,
            8.5 * bot_scale,
            2.2 * bot_scale,
            &palette.seal,
            &font_escaped,
            &mut warnings,
        );
    }
    if !motto.is_empty() {
        let formatted_motto = if motto.starts_with('·') && motto.ends_with('·') {
            motto.clone()
        } else {
            format!("·  {motto}  ·")
        };
        let motto_fs = 23.0 * bot_scale;
        let motto_ls = 5.5 * bot_scale;
        let motto_y = (win_bottom as f32) + bot_hf * 0.62;
        let _ = writeln!(
            svg,
            r#"  <text id="motto" x="{cx:.2}" y="{motto_y:.2}" text-anchor="middle" font-family="{font_escaped}" font-size="{motto_fs:.2}" font-weight="400" letter-spacing="{motto_ls:.2}" fill="{}">{}</text>"#,
            palette.motto,
            escape_xml(&formatted_motto)
        );
    }

    svg.push_str("</svg>\n");
    Ok(RenderedTemplate {
        svg,
        width,
        height,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// External Template Renderer
// ---------------------------------------------------------------------------

fn json_value_to_plain_string(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(arr) => arr
            .iter()
            .filter_map(|v| match v {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Number(n) => Some(n.to_string()),
                serde_json::Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        serde_json::Value::Object(_) => String::new(),
    }
}

fn expand_lines_tspan(
    template_id: &str,
    spec_args: &str,
    merged: &BTreeMap<String, serde_json::Value>,
) -> Result<String, MediaError> {
    let mut x_val: f32 = 0.0;
    let mut dy_val: f32 = 48.0;
    let mut param_name = "lines";

    for part in spec_args.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((k, v)) = part.split_once('=') else {
            return Err(template_error(
                template_id,
                format!("malformed lines_tspan option '{part}'; expected key=value"),
            ));
        };
        let k = k.trim();
        let v = v.trim();
        match k {
            "x" => {
                x_val = v.parse::<f32>().ok().filter(|n| n.is_finite()).ok_or_else(|| {
                    template_error(template_id, format!("invalid x value '{v}' in lines_tspan"))
                })?;
            }
            "dy" => {
                dy_val = v.parse::<f32>().ok().filter(|n| n.is_finite()).ok_or_else(|| {
                    template_error(template_id, format!("invalid dy value '{v}' in lines_tspan"))
                })?;
            }
            "param" => {
                param_name = v;
            }
            _ => {}
        }
    }

    let lines: Vec<String> = if let Some(val) = merged.get(param_name) {
        match val {
            serde_json::Value::Array(arr) => arr
                .iter()
                .flat_map(|v| {
                    json_value_to_plain_string(v)
                        .split('\n')
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                })
                .collect(),
            _ => {
                let s = json_value_to_plain_string(val);
                if s.is_empty() {
                    Vec::new()
                } else {
                    s.split('\n').map(|l| l.to_string()).collect()
                }
            }
        }
    } else if param_name == "lines" {
        extract_story_lines(merged)
    } else {
        Vec::new()
    };

    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        let escaped = escape_xml(line.trim_end_matches('\r'));
        let dy_attr = if idx == 0 {
            "0".to_string()
        } else {
            format_compact_f32(dy_val)
        };
        let x_attr = format_compact_f32(x_val);
        let _ = write!(out, r#"<tspan x="{x_attr}" dy="{dy_attr}">{escaped}</tspan>"#);
    }
    Ok(out)
}

fn format_compact_f32(v: f32) -> String {
    if (v - v.round()).abs() < 1e-4 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.2}")
    }
}

fn render_external_template(
    ext: &LoadedExternalTemplate,
    preset: Option<&str>,
    params: &BTreeMap<String, serde_json::Value>,
    width: u32,
    height: u32,
) -> Result<RenderedTemplate, MediaError> {
    let template_id = &ext.descriptor.id;
    let mut warnings = Vec::new();

    // 1. Seed defaults from manifest params
    let mut merged: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for spec in &ext.descriptor.params {
        if let Some(ref def) = spec.default {
            merged.insert(spec.name.clone(), def.clone());
        }
    }

    // 2. Apply flat preset overrides
    if let Some(preset_name) = preset.map(str::trim).filter(|s| !s.is_empty()) {
        let preset_map = ext.descriptor.presets.get(preset_name).ok_or_else(|| {
            let valid: Vec<&str> = ext.descriptor.presets.keys().map(String::as_str).collect();
            template_error(
                template_id,
                format!(
                    "unknown preset '{preset_name}' for template '{template_id}'; available presets: {valid:?}"
                ),
            )
        })?;
        for (k, v) in preset_map {
            merged.insert(k.clone(), v.clone());
        }
    }

    // 3. Apply caller overrides (null skips overwriting preset/manifest default)
    for (k, v) in params {
        if !v.is_null() {
            merged.insert(k.clone(), v.clone());
        }
    }

    // 4. Validate color params and warn on missing required params
    for spec in &ext.descriptor.params {
        if spec.kind == TemplateParamType::Color {
            let _ = validate_optional_color(template_id, &merged, &spec.name)?;
        }
        if spec.required {
            let empty = merged
                .get(&spec.name)
                .map(|v| json_value_to_plain_string(v).trim().is_empty())
                .unwrap_or(true);
            if empty {
                warnings.push(format!(
                    "required parameter '{}' for template '{}' is empty",
                    spec.name, template_id
                ));
            }
        }
    }

    // Expose width/height as fallback variables if not explicitly overridden
    merged
        .entry("width".to_string())
        .or_insert_with(|| json!(width));
    merged
        .entry("height".to_string())
        .or_insert_with(|| json!(height));

    let template_svg = std::fs::read_to_string(&ext.svg_path)?;
    let mut out = String::with_capacity(template_svg.len() + 256);
    let mut rest = template_svg.as_str();

    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            out.push_str("{{");
            rest = after_open;
            break;
        };
        let token = after_open[..close].trim();
        if let Some(args) = token.strip_prefix("lines_tspan:") {
            let expanded = expand_lines_tspan(template_id, args, &merged)?;
            out.push_str(&expanded);
        } else if token == "lines_tspan" {
            let expanded = expand_lines_tspan(template_id, "", &merged)?;
            out.push_str(&expanded);
        } else if let Some(val) = merged.get(token) {
            let raw = json_value_to_plain_string(val);
            out.push_str(&escape_xml(&raw));
        } else {
            warnings.push(format!(
                "template '{template_id}' placeholder '{{{{{token}}}}}' had no value; substituted empty string"
            ));
        }
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);

    Ok(RenderedTemplate {
        svg: out,
        width,
        height,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::svg_loader::render_svg_str_rgba;
    use serde_json::json;

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "colliecut_svg_tpl_{label}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn extract_attr_f32(svg: &str, id: &str, attr: &str) -> f32 {
        let needle = format!(r#"id="{id}""#);
        let pos = svg
            .find(&needle)
            .unwrap_or_else(|| panic!("element {needle} not found in SVG:\n{svg}"));
        let tag_end = svg[pos..].find('>').expect("closing >") + pos;
        let tag = &svg[pos..tag_end];
        let attr_needle = format!(r#"{attr}=""#);
        let attr_pos = tag
            .find(&attr_needle)
            .unwrap_or_else(|| panic!("attr {attr} not found in tag: {tag}"))
            + attr_needle.len();
        let val_end = tag[attr_pos..].find('"').expect("closing quote") + attr_pos;
        tag[attr_pos..val_end]
            .parse::<f32>()
            .unwrap_or_else(|e| panic!("failed to parse {attr} as f32 in {tag}: {e}"))
    }

    #[test]
    fn cinema_frame_renders_cream_and_dark_with_transparent_16x9_cutout_and_optional_seal() {
        let mut params = BTreeMap::new();
        params.insert("eyebrow".to_string(), json!("低速滑行  ·  夏日热血摇滚"));
        params.insert("title".to_string(), json!("生日快乐"));
        params.insert("subtitle".to_string(), json!("一脚油门，一起浪到天涯"));
        params.insert("motto".to_string(), json!("夏风吹过篱笆，笑声挂满枝桠"));
        params.insert("seal_text".to_string(), json!("低速滑行"));

        let rendered_with_seal = render_template_svg(
            "cinema_frame",
            Some("cream"),
            &params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("cream cinema_frame with seal should render");
        assert_eq!(
            (rendered_with_seal.width, rendered_with_seal.height),
            (1080, 1920)
        );
        assert!(rendered_with_seal.svg.contains(r#"id="seal-box""#));

        let frame = render_svg_str_rgba(&rendered_with_seal.svg, None, None)
            .expect("cream SVG should rasterize");
        assert_eq!((frame.width, frame.height), (1080, 1920));

        // Top and bottom matte are opaque warm cream (#FAF6EE)
        let top_px = (20 * 1080 + 20) * 4;
        assert_eq!(frame.rgba[top_px + 3], 255);
        assert!(
            frame.rgba[top_px] > 240
                && frame.rgba[top_px + 1] > 235
                && frame.rgba[top_px + 2] > 225
        );

        let bot_px = (1900 * 1080 + 20) * 4;
        assert_eq!(frame.rgba[bot_px + 3], 255);
        assert!(
            frame.rgba[bot_px] > 240
                && frame.rgba[bot_px + 1] > 235
                && frame.rgba[bot_px + 2] > 225
        );

        // Center 16:9 cutout y=656..1264 has strictly alpha == 0
        for y in (656..1264).step_by(8) {
            for x in (0..1080).step_by(18) {
                let idx = (y * 1080 + x) * 4;
                assert_eq!(
                    frame.rgba[idx + 3],
                    0,
                    "expected alpha == 0 inside 16:9 window at ({x}, {y})"
                );
            }
        }
        // Check exact boundary rows y=656 and y=1263
        for &y in &[656usize, 1263usize] {
            for x in (0..1080).step_by(20) {
                let idx = (y * 1080 + x) * 4;
                assert_eq!(
                    frame.rgba[idx + 3],
                    0,
                    "window boundary ({x}, {y}) must be transparent"
                );
            }
        }

        // Red seal pixels (#C84B31 -> ~200, 75, 49) present in title/seal band y=300..440
        let count_red_seal_pixels = |rgba: &[u8]| -> usize {
            let mut count = 0usize;
            for y in 300..440 {
                for x in 48..1032 {
                    let idx = (y * 1080 + x) * 4;
                    if rgba[idx] > 170
                        && rgba[idx + 1] < 105
                        && rgba[idx + 2] < 85
                        && rgba[idx + 3] > 200
                    {
                        count += 1;
                    }
                }
            }
            count
        };
        let red_with_seal = count_red_seal_pixels(&frame.rgba);
        assert!(
            red_with_seal > 200,
            "expected visible red seal pixels when seal_text is set, got {red_with_seal}"
        );

        // Render WITHOUT seal_text (omitted) -> zero seal elements and zero red seal pixels
        let mut no_seal_params = BTreeMap::new();
        no_seal_params.insert("title".to_string(), json!("生日快乐"));
        no_seal_params.insert("subtitle".to_string(), json!("一脚油门，一起浪到天涯"));
        let rendered_no_seal = render_template_svg(
            "cinema_frame",
            Some("cream"),
            &no_seal_params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("cream cinema_frame without seal should render");
        assert!(!rendered_no_seal.svg.contains(r#"id="seal-box""#));
        assert!(
            !rendered_no_seal.svg.contains("低速滑行"),
            "must never hardcode personal brand name when seal_text is omitted"
        );
        let frame_no_seal = render_svg_str_rgba(&rendered_no_seal.svg, None, None)
            .expect("no-seal SVG should rasterize");
        assert_eq!(
            count_red_seal_pixels(&frame_no_seal.rgba),
            0,
            "expected zero red seal pixels when seal_text is omitted"
        );

        // Dark preset check
        let rendered_dark = render_template_svg(
            "cinema_frame",
            Some("dark"),
            &no_seal_params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("dark cinema_frame should render");
        let frame_dark =
            render_svg_str_rgba(&rendered_dark.svg, None, None).expect("dark SVG should rasterize");
        assert_eq!(frame_dark.rgba[top_px + 3], 255);
        assert!(
            frame_dark.rgba[top_px] < 20
                && frame_dark.rgba[top_px + 1] < 20
                && frame_dark.rgba[top_px + 2] < 20
        );
        let mid_px = (960 * 1080 + 540) * 4;
        assert_eq!(frame_dark.rgba[mid_px + 3], 0);
    }

    #[test]
    fn cinema_frame_scales_ultra_long_title_so_seal_never_clips_or_overlaps() {
        let titles = ["我", "生日快乐", "我在朋友的梦里开车去他家一起浪"];
        let mut font_sizes = Vec::new();

        for title in titles {
            let mut params = BTreeMap::new();
            params.insert("title".to_string(), json!(title));
            params.insert("seal_text".to_string(), json!("低速滑行"));

            let rendered = render_template_svg(
                "cinema_frame",
                Some("cream"),
                &params,
                Some(1080),
                Some(1920),
                None,
            )
            .expect("cinema_frame render");

            let title_x = extract_attr_f32(&rendered.svg, "title", "x");
            let title_fs = extract_attr_f32(&rendered.svg, "title", "font-size");
            let title_ls = extract_attr_f32(&rendered.svg, "title", "letter-spacing");
            let seal_x = extract_attr_f32(&rendered.svg, "seal-box", "x");
            let seal_size = extract_attr_f32(&rendered.svg, "seal-box", "width");
            let measured_w = measure_svg_text_width(title, DEFAULT_FONT, title_fs, true, title_ls);

            assert!(
                title_x >= 48.0 - 0.1,
                "title '{title}' left edge {title_x} < 48.0"
            );
            assert!(
                seal_x > title_x,
                "title '{title}' seal_x ({seal_x}) must be > title_x ({title_x})"
            );
            assert!(
                seal_x >= title_x + measured_w,
                "title '{title}' right edge ({}) overlaps seal_x ({seal_x})",
                title_x + measured_w
            );
            assert!(
                seal_x + seal_size <= 1032.0 + 0.1,
                "title '{title}' seal right edge {} > 1032.0",
                seal_x + seal_size
            );
            assert!(
                title_fs >= 42.0 - 0.1,
                "title '{title}' font-size {title_fs} fell below floor 42.0"
            );

            // Rasterize to confirm valid SVG
            let frame = render_svg_str_rgba(&rendered.svg, None, None).expect("rasterize");
            assert_eq!((frame.width, frame.height), (1080, 1920));
            font_sizes.push(title_fs);
        }

        assert!(
            font_sizes[2] < font_sizes[1],
            "expected 15-char title font size ({}) to shrink below 4-char title ({})",
            font_sizes[2],
            font_sizes[1]
        );
    }

    #[test]
    fn cinema_frame_and_cinema_scrim_reject_landscape_and_square_while_paper_prologue_accepts_all() {
        let mut params = BTreeMap::new();
        params.insert("title".to_string(), json!("测试标题"));
        params.insert("lines".to_string(), json!(["第一行诗句", "第二行诗句"]));

        // cinema_frame rejects landscape & square
        assert!(
            render_template_svg(
                "cinema_frame",
                Some("cream"),
                &params,
                Some(1920),
                Some(1080),
                None
            )
            .is_err()
        );
        assert!(
            render_template_svg(
                "cinema_frame",
                Some("cream"),
                &params,
                Some(1080),
                Some(1080),
                None
            )
            .is_err()
        );
        // cinema_frame accepts 4:5 portrait
        let portrait_4x5 = render_template_svg(
            "cinema_frame",
            Some("cream"),
            &params,
            Some(1080),
            Some(1350),
            None,
        )
        .expect("cinema_frame should support 4:5 portrait");
        assert_eq!((portrait_4x5.width, portrait_4x5.height), (1080, 1350));

        // story_card cinema_scrim rejects landscape & square
        assert!(
            render_template_svg(
                "story_card",
                Some("cinema_scrim"),
                &params,
                Some(1920),
                Some(1080),
                None,
            )
            .is_err()
        );
        assert!(
            render_template_svg(
                "story_card",
                Some("cinema_scrim"),
                &params,
                Some(1080),
                Some(1080),
                None,
            )
            .is_err()
        );

        // story_card paper_prologue accepts landscape, square, and portrait and rasterizes cleanly
        for (w, h) in [(1920, 1080), (1080, 1080), (1080, 1920)] {
            let rendered = render_template_svg(
                "story_card",
                Some("paper_prologue"),
                &params,
                Some(w),
                Some(h),
                None,
            )
            .unwrap_or_else(|e| panic!("paper_prologue failed on {w}x{h}: {e}"));
            let frame = render_svg_str_rgba(&rendered.svg, None, None)
                .unwrap_or_else(|e| panic!("paper_prologue rasterize failed on {w}x{h}: {e}"));
            assert_eq!((frame.width, frame.height), (w, h));
        }
    }

    #[test]
    fn story_card_cinema_scrim_has_translucent_center_and_opaque_bars() {
        let mut params = BTreeMap::new();
        params.insert("eyebrow".to_string(), json!("序  ·  深夜剧场"));
        params.insert(
            "lines".to_string(),
            json!([
                "城市灯火熄灭以后，",
                "屏幕里的微光仍然亮着，",
                "把没有说完的话留在这一帧。"
            ]),
        );

        let rendered = render_template_svg(
            "story_card",
            Some("cinema_scrim"),
            &params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("cinema_scrim render");
        let frame = render_svg_str_rgba(&rendered.svg, None, None).expect("cinema_scrim rasterize");

        // Top & bottom bars are opaque (alpha == 255)
        let top_idx = (100 * 1080 + 100) * 4;
        assert_eq!(frame.rgba[top_idx + 3], 255);
        let bot_idx = (1800 * 1080 + 100) * 4;
        assert_eq!(frame.rgba[bot_idx + 3], 255);

        // Background pixel inside center 16:9 scrim (far left edge at y=960) has alpha ~148 (0.58 * 255 +/- 15)
        let bg_idx = (960 * 1080 + 24) * 4;
        let alpha = frame.rgba[bg_idx + 3] as i32;
        assert!(
            (alpha - 148).abs() <= 15,
            "expected translucent scrim alpha near 148, got {alpha}"
        );

        // Multi-line text renders visible ivory pixels inside the 16:9 window
        let mut ivory_pixels = 0usize;
        for y in 700..1220 {
            for x in 120..960 {
                let idx = (y * 1080 + x) * 4;
                if frame.rgba[idx] > 210
                    && frame.rgba[idx + 1] > 205
                    && frame.rgba[idx + 2] > 190
                    && frame.rgba[idx + 3] > 200
                {
                    ivory_pixels += 1;
                }
            }
        }
        assert!(
            ivory_pixels > 500,
            "expected visible ivory text pixels inside cinema_scrim window, got {ivory_pixels}"
        );
    }

    #[test]
    fn xml_special_chars_in_builtin_and_external_templates_escape_cleanly() {
        let special = r#"Rock & Roll <Live> "2026" 'A'"#;

        // 1. Built-in cinema_frame
        let mut builtin_params = BTreeMap::new();
        builtin_params.insert("eyebrow".to_string(), json!(special));
        builtin_params.insert("title".to_string(), json!(special));
        builtin_params.insert("subtitle".to_string(), json!(special));
        builtin_params.insert("motto".to_string(), json!(special));

        let rendered_builtin = render_template_svg(
            "cinema_frame",
            Some("cream"),
            &builtin_params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("builtin template should escape XML chars");
        assert!(!rendered_builtin.svg.contains("<Live>"));
        render_svg_str_rgba(&rendered_builtin.svg, None, None)
            .expect("escaped builtin SVG should parse and rasterize");

        // 2. External template with both {{title}} and {{lines_tspan:x=540,dy=68}}
        let project_dir = make_temp_dir("xml_escape");
        let tpl_dir = project_dir.join("templates");
        std::fs::create_dir_all(&tpl_dir).expect("create templates dir");

        let manifest = json!({
            "id": "custom_card",
            "name": "Custom Card",
            "kind": "overlay",
            "default_width": 1080,
            "default_height": 1920,
            "params": [
                { "name": "title", "type": "string", "label": "Title", "default": "" },
                { "name": "lines", "type": "multiline", "label": "Lines", "default": "" }
            ]
        });
        std::fs::write(
            tpl_dir.join("custom_card.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let svg_tpl = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1080" height="1920" viewBox="0 0 1080 1920">
  <rect width="1080" height="1920" fill="#101010"/>
  <text x="540" y="300" text-anchor="middle" font-size="48" fill="#FFFFFF">{{title}}</text>
  <text x="540" y="600" text-anchor="middle" font-size="36" fill="#EEEEEE">{{lines_tspan:x=540,dy=68}}</text>
</svg>"##;
        std::fs::write(tpl_dir.join("custom_card.svg"), svg_tpl).unwrap();

        let mut ext_params = BTreeMap::new();
        ext_params.insert("title".to_string(), json!(special));
        ext_params.insert("lines".to_string(), json!([special, "Line 2 & <End>"]));

        let rendered_ext = render_template_svg(
            "custom_card",
            None,
            &ext_params,
            None,
            None,
            Some(&project_dir),
        )
        .expect("external template should escape XML chars");
        assert!(!rendered_ext.svg.contains("<Live>"));
        assert!(rendered_ext.svg.contains("&amp;"));
        assert!(rendered_ext.svg.contains(r#"<tspan x="540" dy="68">"#));
        render_svg_str_rgba(&rendered_ext.svg, None, None)
            .expect("escaped external SVG should parse and rasterize");

        let _ = std::fs::remove_dir_all(&project_dir);
    }

    #[test]
    fn external_template_rejects_builtin_shadowing_and_path_traversal() {
        let project_dir = make_temp_dir("shadowing");
        let tpl_dir = project_dir.join("templates");
        std::fs::create_dir_all(&tpl_dir).expect("create templates dir");

        // Attempt to shadow built-in `cinema_frame`
        let shadow_manifest = json!({
            "id": "cinema_frame",
            "name": "Evil Shadow",
            "kind": "overlay",
            "default_width": 1080,
            "default_height": 1920
        });
        std::fs::write(
            tpl_dir.join("cinema_frame.json"),
            serde_json::to_string_pretty(&shadow_manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(
            tpl_dir.join("cinema_frame.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1080" height="1920"><text>SHADOWED</text></svg>"#,
        )
        .unwrap();

        let listed = list_templates(Some(&project_dir));
        let cinema_entries: Vec<_> = listed.iter().filter(|d| d.id == "cinema_frame").collect();
        assert_eq!(cinema_entries.len(), 1);
        assert!(
            cinema_entries[0].builtin,
            "built-in cinema_frame must not be shadowed"
        );

        let mut params = BTreeMap::new();
        params.insert("title".to_string(), json!("测试"));
        let rendered = render_template_svg(
            "cinema_frame",
            Some("cream"),
            &params,
            Some(1080),
            Some(1920),
            Some(&project_dir),
        )
        .expect("builtin cinema_frame should still render");
        assert!(
            !rendered.svg.contains("SHADOWED"),
            "external file must never shadow built-in template"
        );

        // Path traversal IDs must fail
        for bad_id in ["../evil", "..\\evil", "sub/tpl", "", "bad.id"] {
            assert!(
                render_template_svg(bad_id, None, &params, None, None, Some(&project_dir)).is_err(),
                "expected template ID '{bad_id}' to be rejected"
            );
        }

        let _ = std::fs::remove_dir_all(&project_dir);
    }

    #[test]
    fn hex_color_validation_and_seal_truncation_and_materialization_work() {
        // Invalid hex color rejected
        let mut bad_color = BTreeMap::new();
        bad_color.insert("title".to_string(), json!("测试"));
        bad_color.insert("bg_color".to_string(), json!(r##"#FFF" onclick="evil()"##));
        assert!(
            render_template_svg(
                "cinema_frame",
                Some("cream"),
                &bad_color,
                Some(1080),
                Some(1920),
                None,
            )
            .is_err()
        );

        // >4 char seal truncates to 4 with warning
        let mut long_seal = BTreeMap::new();
        long_seal.insert("title".to_string(), json!("测试"));
        long_seal.insert("seal_text".to_string(), json!("一二三四五六"));
        let rendered = render_template_svg(
            "cinema_frame",
            Some("cream"),
            &long_seal,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("long seal should render with truncation warning");
        assert!(
            !rendered.warnings.is_empty(),
            "expected truncation warning for >4 char seal_text"
        );

        // materialize_template_svg is deterministic & idempotent
        let out_dir = make_temp_dir("materialize");
        let mut params = BTreeMap::new();
        params.insert("title".to_string(), json!("测试歌名"));
        let binding = SvgTemplateBinding {
            template: "cinema_frame".to_string(),
            preset: Some("dark".to_string()),
            width: 1080,
            height: 1920,
            params,
        };
        let (path1, _) = materialize_template_svg(&binding, &out_dir, None).expect("materialize 1");
        assert!(path1.is_file());
        let name = path1.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("tpl_cinema_frame_") && name.ends_with(".svg"));
        let (path2, _) = materialize_template_svg(&binding, &out_dir, None).expect("materialize 2");
        assert_eq!(path1, path2);

        // render_template_to_file writes both .svg and .png
        let out_svg = out_dir.join("out.svg");
        let out_png = out_dir.join("out.png");
        let (sw, sh, _) = render_template_to_file(
            "cinema_frame",
            Some("cream"),
            &binding.params,
            Some(1080),
            Some(1920),
            &out_svg,
            None,
        )
        .expect("write svg");
        assert_eq!((sw, sh), (1080, 1920));
        assert!(out_svg.is_file());

        let (pw, ph, _) = render_template_to_file(
            "cinema_frame",
            Some("cream"),
            &binding.params,
            Some(540),
            Some(960),
            &out_png,
            None,
        )
        .expect("write png");
        assert_eq!((pw, ph), (540, 960));
        assert!(out_png.is_file());
        let png_bytes = std::fs::read(&out_png).unwrap();
        assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");

        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn minimal_preset_paper_wrapping_and_external_presets_work() {
        // minimal preset: no sparkles, no divider, no seal, respects theme override
        let mut minimal_params = BTreeMap::new();
        minimal_params.insert("theme".to_string(), json!("cream"));
        minimal_params.insert("title".to_string(), json!("极简画框"));
        let min_svg = render_template_svg(
            "cinema_frame",
            Some("minimal"),
            &minimal_params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("minimal cinema_frame");
        assert!(!min_svg.svg.contains(r#"id="divider""#));
        assert!(!min_svg.svg.contains(r#"id="seal-box""#));
        assert!(!min_svg.svg.contains("<path "));
        assert!(min_svg.svg.contains("#FAF6EE"));

        // paper_prologue auto-wraps an overly long single line into multiple <text> lines
        let mut long_line_params = BTreeMap::new();
        long_line_params.insert("eyebrow".to_string(), json!("序言"));
        long_line_params.insert(
            "body".to_string(),
            json!(
                "这是一段非常非常长的中文序言句子，用来验证故事卡在没有任何手动换行符的情况下也会按真实字形宽度自动折行并保持居中。"
            ),
        );
        let wrapped_card = render_template_svg(
            "story_card",
            Some("paper_prologue"),
            &long_line_params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("wrapped paper_prologue");
        let story_group = wrapped_card
            .svg
            .split(r#"id="story-lines""#)
            .nth(1)
            .expect("story-lines group");
        let text_line_count = story_group.matches("<text ").count();
        assert!(
            text_line_count >= 2,
            "expected overly wide single line to auto-wrap into >=2 <text> elements, got {text_line_count}"
        );
        render_svg_str_rgba(&wrapped_card.svg, None, None).expect("wrapped card rasterizes");

        // External template preset override
        let project_dir = make_temp_dir("ext_preset");
        let tpl_dir = project_dir.join("templates");
        std::fs::create_dir_all(&tpl_dir).unwrap();
        let manifest = json!({
            "id": "badge_demo",
            "name": "Badge Demo",
            "kind": "overlay",
            "default_width": 640,
            "default_height": 360,
            "presets": {
                "night": { "bg_color": "#112233", "label": "Night Mode" }
            },
            "params": [
                { "name": "bg_color", "type": "color", "label": "BG", "default": "#FFFFFF" },
                { "name": "label", "type": "string", "label": "Label", "default": "Default" }
            ]
        });
        std::fs::write(
            tpl_dir.join("badge_demo.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(
            tpl_dir.join("badge_demo.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{{width}}" height="{{height}}"><rect width="{{width}}" height="{{height}}" fill="{{bg_color}}"/><text x="320" y="180">{{label}}</text></svg>"#,
        )
        .unwrap();

        let rendered = render_template_svg(
            "badge_demo",
            Some("night"),
            &BTreeMap::new(),
            None,
            None,
            Some(&project_dir),
        )
        .expect("external preset render");
        assert!(rendered.svg.contains("#112233"));
        assert!(rendered.svg.contains("Night Mode"));
        assert_eq!((rendered.width, rendered.height), (640, 360));
        render_svg_str_rgba(&rendered.svg, None, None).expect("external preset rasterizes");

        let _ = std::fs::remove_dir_all(&project_dir);
    }

    #[test]
    fn cinema_scrim_preserves_long_poetic_lines_and_champagne_eyebrow_without_widows() {
        let mut params = BTreeMap::new();
        params.insert("theme".to_string(), json!("dark"));
        params.insert("eyebrow".to_string(), json!("序  ·  照亮破碎之心"));
        params.insert(
            "lines".to_string(),
            json!([
                "最近在看一本书《照亮破碎之心》，",
                "是今年诺贝尔医学奖得主、光遗传学之父写的一本临床案例。",
                "书中描写了作者真实诊疗的病例——",
                "抑郁症、躁狂症、边缘型人格障碍、精神分裂症等，",
                "从光遗传学的角度，分析这些病例诱发的脑神经机制。"
            ]),
        );

        let rendered = render_template_svg(
            "story_card",
            Some("cinema_scrim"),
            &params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("cinema_scrim should render");

        // Warm champagne gold eyebrow over translucent dark scrim
        assert!(
            rendered.svg.contains(r##"fill="#DFC89E""##),
            "expected champagne gold eyebrow fill in dark cinema_scrim"
        );
        // All 5 author-intended lines stay on 5 clean single lines (no 2-char widow wrap)
        let story_group = rendered
            .svg
            .split(r#"id="story-lines""#)
            .nth(1)
            .expect("story-lines group");
        assert_eq!(
            story_group.matches("<text ").count(),
            5,
            "expected 5 intact lines without widow wrap:\n{story_group}"
        );

        // Widow / 避头点 guard in wrap_text_lines when wrapping IS required
        let wrapped = wrap_text_lines(
            &["一二三四五六七八九十甲乙丙丁戊己庚辛壬。".to_string()],
            DEFAULT_FONT,
            36.0,
            2.0,
            680.0,
        );
        assert!(wrapped.len() >= 2, "expected forced wrap: {wrapped:?}");
        for line in &wrapped {
            assert!(
                line.chars().count() >= 3,
                "wrapped line should not be a 1-2 char widow: {wrapped:?}"
            );
            if let Some(first) = line.chars().next() {
                assert!(
                    !is_cjk_break_after(first),
                    "wrapped line must not start with closing punctuation: {wrapped:?}"
                );
            }
        }
    }

    #[test]
    fn external_template_null_param_keeps_default_and_crlf_is_stripped() {
        let project_dir = make_temp_dir("ext_null_crlf");
        let tpl_dir = project_dir.join("templates");
        std::fs::create_dir_all(&tpl_dir).unwrap();

        let manifest = json!({
            "id": "null_crlf_card",
            "name": "Null CRLF Card",
            "kind": "overlay",
            "default_width": 1080,
            "default_height": 1920,
            "params": [
                { "name": "bg_color", "type": "color", "label": "BG", "default": "#FAF6EE" },
                { "name": "lines", "type": "multiline", "label": "Lines", "default": "" }
            ]
        });
        std::fs::write(
            tpl_dir.join("null_crlf_card.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let svg_tpl = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1080" height="1920" viewBox="0 0 1080 1920">
  <rect width="1080" height="1920" fill="{{bg_color}}"/>
  <text x="540" y="600">{{lines_tspan:x=540,dy=68}}</text>
</svg>"##;
        std::fs::write(tpl_dir.join("null_crlf_card.svg"), svg_tpl).unwrap();

        let mut params = BTreeMap::new();
        params.insert("bg_color".to_string(), serde_json::Value::Null);
        params.insert("lines".to_string(), json!("第一行\r\n第二行\r"));

        let rendered = render_template_svg(
            "null_crlf_card",
            None,
            &params,
            Some(1080),
            Some(1920),
            Some(&project_dir),
        )
        .expect("external template with null color and CRLF lines should render");

        assert!(
            rendered.svg.contains(r##"fill="#FAF6EE""##),
            "null bg_color should keep manifest default instead of fill=\"\":\n{}",
            rendered.svg
        );
        assert!(
            !rendered.svg.contains('\r'),
            "expand_lines_tspan should strip trailing \\r:\n{}",
            rendered.svg
        );
        for ch in ['”', '’', ')', ']', '】', '〉'] {
            assert!(
                is_cjk_break_after(ch),
                "is_cjk_break_after should include {ch:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&project_dir);
    }

    #[test]
    fn cinema_frame_horizontal_renders_dark_and_cream_and_rejects_portrait() {
        let mut params = BTreeMap::new();
        params.insert("title".to_string(), json!("再吃俺老孙一棒"));
        params.insert(
            "subtitle".to_string(),
            json!("写给正处黑暗中的兄弟，你是大圣，定会归来"),
        );
        params.insert("seal_text".to_string(), json!("低速滑行"));

        let dark = render_template_svg(
            "cinema_frame_horizontal",
            Some("dark"),
            &params,
            None,
            None,
            None,
        )
        .expect("dark horizontal cover should render");
        assert_eq!((dark.width, dark.height), (1920, 1080));
        assert!(dark.svg.contains(r#"id="scrim-bottom""#));
        assert!(dark.svg.contains(r#"id="seal-box""#));
        let dark_rgba = crate::svg_loader::render_svg_str_rgba(&dark.svg, Some(960), Some(540))
            .expect("dark horizontal cover should rasterize");
        let top_mid = ((100 * 960 + 480) * 4) as usize;
        assert_eq!(dark_rgba.rgba[top_mid + 3], 0);
        let bot_mid = ((530 * 960 + 480) * 4) as usize;
        assert!(dark_rgba.rgba[bot_mid + 3] > 200);

        let cream = render_template_svg(
            "cinema_frame_horizontal",
            Some("cream"),
            &params,
            None,
            None,
            None,
        )
        .expect("cream horizontal cover should render");
        assert_eq!((cream.width, cream.height), (1920, 1080));
        assert!(cream.svg.contains(r#"id="window-border""#));
        let cream_rgba = crate::svg_loader::render_svg_str_rgba(&cream.svg, Some(960), Some(540))
            .expect("cream horizontal cover should rasterize");
        let win_mid = ((220 * 960 + 480) * 4) as usize;
        assert_eq!(cream_rgba.rgba[win_mid + 3], 0);
        let cream_bot = ((520 * 960 + 480) * 4) as usize;
        assert_eq!(cream_rgba.rgba[cream_bot + 3], 255);

        assert!(
            render_template_svg(
                "cinema_frame_horizontal",
                Some("dark"),
                &params,
                Some(1080),
                Some(1920),
                None,
            )
            .is_err()
        );
        assert!(
            render_template_svg(
                "cinema_frame_horizontal",
                Some("dark"),
                &params,
                Some(1080),
                Some(1080),
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn story_card_cinema_scrim_transparent_matte_leaves_bars_transparent_and_supports_gradient() {
        let mut params = BTreeMap::new();
        params.insert("eyebrow".to_string(), json!("序言"));
        params.insert("lines".to_string(), json!(["有一天起床翻身", "整个房间开始天旋地转"]));
        params.insert("transparent_matte".to_string(), json!(true));
        params.insert("scrim_gradient".to_string(), json!(true));
        params.insert("scrim_opacity".to_string(), json!(0.64));
        params.insert("text_stroke".to_string(), json!("#101010"));

        let rendered = render_template_svg(
            "story_card",
            Some("cinema_scrim"),
            &params,
            Some(1080),
            Some(1920),
            None,
        )
        .expect("cinema_scrim transparent_matte render");
        assert!(!rendered.svg.contains(r#"id="matte-top""#));
        assert!(!rendered.svg.contains(r#"id="matte-bottom""#));
        assert!(rendered.svg.contains(r#"id="cinema-scrim-grad""#));
        assert!(rendered.svg.contains(r##"stroke="#101010""##));

        let frame = render_svg_str_rgba(&rendered.svg, Some(270), Some(480))
            .expect("cinema_scrim transparent_matte rasterize");
        // Top and bottom matte regions must stay 100% transparent (alpha == 0)
        let top_idx = (30 * 270 + 135) * 4;
        let bot_idx = (450 * 270 + 135) * 4;
        assert_eq!(frame.rgba[top_idx + 3], 0, "top matte must be transparent");
        assert_eq!(frame.rgba[bot_idx + 3], 0, "bottom matte must be transparent");
        // Center cinema window must have translucent gradient scrim (middle darker than top edge)
        let edge_idx = (170 * 270 + 10) * 4;
        let mid_idx = (240 * 270 + 10) * 4;
        assert!(frame.rgba[edge_idx + 3] > 60 && frame.rgba[edge_idx + 3] < 130);
        assert!(
            frame.rgba[mid_idx + 3] > frame.rgba[edge_idx + 3] + 30,
            "gradient scrim should be denser at center ({}) than top edge ({})",
            frame.rgba[mid_idx + 3],
            frame.rgba[edge_idx + 3]
        );
    }
}
