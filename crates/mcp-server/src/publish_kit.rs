//! Multi-aspect cover derivation and shared publish kit engine (`prepare_publish_kit`,
//! `execute_publish`, `derive_publish_covers_from_images`).
//!
//! Purely consumes already-rendered video assets and optional `.ccut.json` / `storyboard.json`
//! metadata (read-only). Never invokes storyboard compilation or TTS synthesis.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, RgbImage, RgbaImage};
use media_engine::{
    ColorSpace, DecodeBackend, DecodedFrame, PixelLayout, VideoDecoder,
    cinema_frame_horizontal_cream_window, probe_media, render_svg_str_rgba, render_template_svg,
};
use project_model::{ClipKind, MediaKind, Project, load_project};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use speech_engine::publish::{
    PUBLISH_SCHEMA_VERSION, PlatformPublishSpec, PublishCompliance, PublishManifest,
    PublishPlatform, PublishVideoInfo, default_platform_spec, lint_publish_manifest,
    lint_publish_manifest_for_platforms, load_custom_blocklist, merge_publish_manifest,
    render_publish_summary_md,
};
use speech_engine::run_publish_plugin;

use crate::storyboard::StoryboardSpec;

const COVER_9X16_W: u32 = 1080;
const COVER_9X16_H: u32 = 1920;
const COVER_3X4_W: u32 = 1080;
const COVER_3X4_H: u32 = 1440;
const COVER_16X9_W: u32 = 1920;
const COVER_16X9_H: u32 = 1080;
const JPEG_QUALITY: u8 = 92;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverCropAnchor {
    #[default]
    Smart,
    Top,
    Center,
}

impl CoverCropAnchor {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Smart => "smart",
            Self::Top => "top",
            Self::Center => "center",
        }
    }

    pub fn parse_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "smart" => Some(Self::Smart),
            "top" => Some(Self::Top),
            "center" => Some(Self::Center),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PreparePublishKitOptions {
    pub input_path: PathBuf,
    pub video_path: Option<PathBuf>,
    pub out_dir: Option<PathBuf>,
    pub platforms: Vec<PublishPlatform>,
    pub overwrite: bool,
    pub cover_at_sec: Option<f64>,
    pub cover_crop_anchor: CoverCropAnchor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishKitReport {
    pub manifest_path: PathBuf,
    pub summary_path: PathBuf,
    pub manifest: PublishManifest,
    pub lyrics_excerpt: Option<String>,
    pub reused_existing_copy: bool,
}

#[derive(Debug, Clone)]
pub struct ExecutePublishOptions {
    pub manifest_path: PathBuf,
    pub plugin_id: Option<String>,
    pub platforms: Vec<String>,
    pub platform_overrides: Option<BTreeMap<String, serde_json::Value>>,
    pub chrome_profile: Option<String>,
    pub skip_check: bool,
}

#[derive(Debug)]
struct ResolvedKitInputs {
    project_dir: PathBuf,
    video_path: PathBuf,
    ccut_path: Option<PathBuf>,
    storyboard_path: Option<PathBuf>,
    sibling_cover_path: Option<PathBuf>,
    srt_path: Option<PathBuf>,
}

/// Brand typography metadata used to style derived 16:9 horizontal covers via
/// `cinema_frame_horizontal`.
#[derive(Debug, Clone, PartialEq)]
pub struct HorizontalCoverBrand {
    pub preset: Option<String>,
    pub params: BTreeMap<String, serde_json::Value>,
}

/// Extracts `cinema_frame` / `cinema_frame_horizontal` brand parameters from a compiled
/// [`Project`] or [`StoryboardSpec`] so horizontal covers inherit matching title, red seal,
/// subtitle, and theme styling.
pub fn extract_horizontal_cover_brand(
    project: Option<&Project>,
    storyboard: Option<&StoryboardSpec>,
) -> Option<HorizontalCoverBrand> {
    if let Some(bf) = storyboard.and_then(|s| s.brand_frame.as_ref())
        && matches!(
            bf.template.as_str(),
            "cinema_frame" | "cinema_frame_horizontal"
        )
    {
        return Some(HorizontalCoverBrand {
            preset: bf.preset.clone(),
            params: bf.params.clone(),
        });
    }
    if let Some(proj) = project {
        for clip in &proj.clips {
            if let Some(tpl) = clip.svg_template.as_ref()
                && matches!(
                    tpl.template.as_str(),
                    "cinema_frame" | "cinema_frame_horizontal"
                )
            {
                return Some(HorizontalCoverBrand {
                    preset: tpl.preset.clone(),
                    params: tpl.params.clone(),
                });
            }
        }
    }
    None
}

fn horizontal_brand_is_cream(brand: &HorizontalCoverBrand) -> bool {
    if let Some(theme) = brand.params.get("theme").and_then(|v| v.as_str()) {
        return theme.trim().eq_ignore_ascii_case("cream");
    }
    brand
        .preset
        .as_deref()
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("cream"))
}

/// Alpha-blends straight-RGBA `overlay` onto `base` (both same dimensions).
fn alpha_blend_rgba(base: &mut RgbaImage, overlay: &[u8]) {
    let dst = base.as_mut();
    for (d, s) in dst.chunks_exact_mut(4).zip(overlay.chunks_exact(4)) {
        let sa = u32::from(s[3]);
        if sa == 0 {
            continue;
        }
        if sa == 255 {
            d.copy_from_slice(s);
            continue;
        }
        let inv = 255 - sa;
        d[0] = ((u32::from(s[0]) * sa + u32::from(d[0]) * inv + 127) / 255) as u8;
        d[1] = ((u32::from(s[1]) * sa + u32::from(d[1]) * inv + 127) / 255) as u8;
        d[2] = ((u32::from(s[2]) * sa + u32::from(d[2]) * inv + 127) / 255) as u8;
        d[3] = 255;
    }
}

/// Composites a styled `1920×1080` horizontal cover from `hero` using the built-in
/// `cinema_frame_horizontal` Rust SVG template (`dark` full-bleed theatrical gradient or `cream`
/// framed picture-book card).
pub fn compose_styled_cover_16x9(
    hero: &RgbaImage,
    brand: &HorizontalCoverBrand,
) -> Result<RgbaImage, String> {
    let rendered = render_template_svg(
        "cinema_frame_horizontal",
        brand.preset.as_deref(),
        &brand.params,
        Some(COVER_16X9_W),
        Some(COVER_16X9_H),
        None,
    )
    .map_err(|e| format!("cinema_frame_horizontal render failed: {e}"))?;
    let overlay = render_svg_str_rgba(&rendered.svg, Some(COVER_16X9_W), Some(COVER_16X9_H))
        .map_err(|e| format!("cinema_frame_horizontal rasterize failed: {e}"))?;

    let mut canvas = if horizontal_brand_is_cream(brand) {
        let (wx, wy, ww, wh) = cinema_frame_horizontal_cream_window(COVER_16X9_W, COVER_16X9_H);
        let framed = if hero.width() >= hero.height() {
            resize_cover_crop(hero, ww, wh)
        } else {
            compose_blurred_bg(hero, ww, wh)
        };
        let mut bg = RgbaImage::from_pixel(COVER_16X9_W, COVER_16X9_H, image::Rgba([250, 246, 238, 255]));
        imageops::replace(&mut bg, &framed, i64::from(wx), i64::from(wy));
        bg
    } else if hero.width() >= hero.height() {
        resize_cover_crop(hero, COVER_16X9_W, COVER_16X9_H)
    } else {
        compose_blurred_bg(hero, COVER_16X9_W, COVER_16X9_H)
    };

    alpha_blend_rgba(&mut canvas, &overlay.rgba);
    Ok(canvas)
}

/// Renders a matched `1920×1080` horizontal cover directly from a compiled [`Project`] at
/// `hero_sec` using the project's clean landscape `V1` hero frame and `cinema_frame_horizontal`
/// brand overlay, saving JPEG/PNG to `out_path`.
pub fn render_horizontal_cover_from_project(
    project: &Project,
    storyboard: Option<&StoryboardSpec>,
    project_dir: &Path,
    hero_sec: f64,
    out_path: &Path,
) -> Result<(), String> {
    let hero = sample_v1_landscape_hero(project, project_dir, hero_sec)
        .ok_or_else(|| "no landscape V1 hero frame available for horizontal cover".to_string())?;
    let composed = if let Some(brand) = extract_horizontal_cover_brand(Some(project), storyboard) {
        compose_styled_cover_16x9(&hero, &brand)?
    } else {
        resize_cover_crop(&hero, COVER_16X9_W, COVER_16X9_H)
    };
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create horizontal cover dir: {e}"))?;
    }
    let ext = out_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("jpg")
        .to_ascii_lowercase();
    if ext == "png" {
        composed
            .save(out_path)
            .map_err(|e| format!("failed to save horizontal cover PNG '{}': {e}", out_path.display()))
    } else {
        save_rgba_as_jpeg(&composed, out_path)
    }
}

/// Derives `cover_9x16.jpg` (`1080×1920`), `cover_3x4.jpg` (`1080×1440`), and `cover_16x9.jpg`
/// (`1920×1080`) into `out_covers_dir` from a primary `source_cover` and optional landscape
/// `clean_hero_frame`.
pub fn derive_publish_covers_from_images(
    source_cover: &RgbaImage,
    clean_hero_frame: Option<&RgbaImage>,
    out_covers_dir: &Path,
    anchor: CoverCropAnchor,
) -> Result<BTreeMap<String, String>, String> {
    derive_publish_covers_with_brand(source_cover, clean_hero_frame, None, out_covers_dir, anchor)
}

/// Same as [`derive_publish_covers_from_images`], additionally applying an optional
/// [`HorizontalCoverBrand`] (`cinema_frame_horizontal`) to `cover_16x9.jpg`.
pub fn derive_publish_covers_with_brand(
    source_cover: &RgbaImage,
    clean_hero_frame: Option<&RgbaImage>,
    horizontal_brand: Option<&HorizontalCoverBrand>,
    out_covers_dir: &Path,
    anchor: CoverCropAnchor,
) -> Result<BTreeMap<String, String>, String> {
    if source_cover.width() == 0 || source_cover.height() == 0 {
        return Err("source_cover has zero dimensions".to_string());
    }
    fs::create_dir_all(out_covers_dir).map_err(|e| {
        format!(
            "failed to create covers directory '{}': {e}",
            out_covers_dir.display()
        )
    })?;

    let valid_hero = clean_hero_frame.filter(|h| h.width() > 0 && h.height() > 0);
    let cover_9x16 = derive_cover_9x16(source_cover);
    let cover_3x4 = derive_cover_3x4(source_cover, anchor);
    let cover_16x9 = match (valid_hero, horizontal_brand) {
        (Some(hero), Some(brand)) => compose_styled_cover_16x9(hero, brand)
            .unwrap_or_else(|_| derive_cover_16x9(source_cover, Some(hero))),
        (None, Some(brand)) if source_cover.width() >= source_cover.height() => {
            compose_styled_cover_16x9(source_cover, brand)
                .unwrap_or_else(|_| derive_cover_16x9(source_cover, None))
        }
        _ => derive_cover_16x9(source_cover, valid_hero),
    };

    let path_9x16 = out_covers_dir.join("cover_9x16.jpg");
    let path_3x4 = out_covers_dir.join("cover_3x4.jpg");
    let path_16x9 = out_covers_dir.join("cover_16x9.jpg");

    save_rgba_as_jpeg(&cover_9x16, &path_9x16)?;
    save_rgba_as_jpeg(&cover_3x4, &path_3x4)?;
    save_rgba_as_jpeg(&cover_16x9, &path_16x9)?;

    let mut covers = BTreeMap::new();
    covers.insert("9:16".to_string(), path_9x16.to_string_lossy().into_owned());
    covers.insert("3:4".to_string(), path_3x4.to_string_lossy().into_owned());
    covers.insert("16:9".to_string(), path_16x9.to_string_lossy().into_owned());
    Ok(covers)
}

/// Prepares a complete publish kit (`publish/publish.json`, `publish/publish_summary.md`, and
/// `publish/covers/cover_{9x16,3x4,16x9}.jpg`) from a project directory, `.ccut.json`, or
/// `storyboard.json`.
///
/// Fails fast when no rendered MP4 is available; never triggers storyboard compilation or TTS.
pub fn prepare_publish_kit(opts: &PreparePublishKitOptions) -> Result<PublishKitReport, String> {
    let inputs = resolve_kit_inputs(&opts.input_path, opts.video_path.as_deref())?;

    let probe = probe_media(&inputs.video_path).map_err(|e| {
        format!(
            "failed to probe video '{}': {e}",
            inputs.video_path.display()
        )
    })?;
    let size_bytes = fs::metadata(&inputs.video_path)
        .map(|m| m.len())
        .map_err(|e| {
            format!(
                "failed to stat video '{}': {e}",
                inputs.video_path.display()
            )
        })?;
    let duration_sec = (probe.duration_us.max(0) as f64) / 1_000_000.0;

    let video_info = PublishVideoInfo {
        path: inputs.video_path.to_string_lossy().into_owned(),
        width: probe.width,
        height: probe.height,
        duration_sec,
        size_bytes,
    };

    // Load optional read-only metadata from .ccut.json and storyboard.json (never compile!)
    let loaded_project: Option<Project> = inputs
        .ccut_path
        .as_deref()
        .and_then(|p| load_project(p).ok().map(|lr| lr.project));
    let loaded_storyboard: Option<StoryboardSpec> = inputs
        .storyboard_path
        .as_deref()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|raw| serde_json::from_str::<StoryboardSpec>(&raw).ok());

    let srt_text: Option<String> = inputs
        .srt_path
        .as_deref()
        .and_then(|p| fs::read_to_string(p).ok());
    let lyrics_excerpt = srt_text.as_deref().and_then(extract_lyrics_excerpt);

    let out_dir = match opts.out_dir {
        Some(ref dir) if dir.is_absolute() => dir.clone(),
        Some(ref dir) => std::env::current_dir()
            .map(|cwd| cwd.join(dir))
            .unwrap_or_else(|_| dir.clone()),
        None => inputs.project_dir.join("publish"),
    };
    let manifest_path = out_dir.join("publish.json");
    let summary_path = out_dir.join("publish_summary.md");
    let covers_dir = out_dir.join("covers");

    let existing_manifest: Option<PublishManifest> = if manifest_path.is_file() && !opts.overwrite {
        let raw = fs::read_to_string(&manifest_path).map_err(|e| {
            format!(
                "failed to read existing publish manifest '{}': {e} (fix the file or re-run with overwrite=true)",
                manifest_path.display()
            )
        })?;
        let parsed = serde_json::from_str::<PublishManifest>(&raw).map_err(|e| {
            format!(
                "failed to parse existing publish manifest '{}': {e} (fix the JSON syntax or re-run with overwrite=true to regenerate)",
                manifest_path.display()
            )
        })?;
        Some(parsed)
    } else {
        None
    };
    let reused_existing_copy = existing_manifest.is_some();

    let default_hero_sec = loaded_storyboard
        .as_ref()
        .and_then(|s| s.cover.as_ref())
        .and_then(|c| c.at)
        .unwrap_or_else(|| (duration_sec * 0.2).min(6.0));
    let hero_sec = opts
        .cover_at_sec
        .unwrap_or(default_hero_sec)
        .clamp(0.0, (duration_sec - 0.05).max(0.0));

    let source_cover = if let Some(ref cover_path) = inputs.sibling_cover_path {
        load_rgba_image(cover_path)?
    } else {
        decode_video_frame_rgba(&inputs.video_path, hero_sec)?
    };

    let clean_hero_frame = loaded_project
        .as_ref()
        .and_then(|proj| sample_v1_landscape_hero(proj, &inputs.project_dir, hero_sec));
    let horizontal_brand =
        extract_horizontal_cover_brand(loaded_project.as_ref(), loaded_storyboard.as_ref());

    let covers = derive_publish_covers_with_brand(
        &source_cover,
        clean_hero_frame.as_ref(),
        horizontal_brand.as_ref(),
        &covers_dir,
        opts.cover_crop_anchor,
    )?;

    let title = infer_title(
        loaded_storyboard.as_ref(),
        loaded_project.as_ref(),
        &inputs.video_path,
        &inputs.project_dir,
    );
    let summary_hint = infer_subtitle_or_summary(
        loaded_storyboard.as_ref(),
        lyrics_excerpt.as_deref(),
    );
    let declared_ai = false;

    let target_platforms: Vec<PublishPlatform> = if opts.platforms.is_empty() {
        PublishPlatform::all().to_vec()
    } else {
        opts.platforms.clone()
    };

    let mut platforms = BTreeMap::new();
    for platform in target_platforms {
        platforms.insert(
            platform.as_str().to_string(),
            default_platform_spec(platform, &title, &summary_hint, declared_ai),
        );
    }

    let fresh_manifest = PublishManifest {
        schema_version: PUBLISH_SCHEMA_VERSION.to_string(),
        title,
        project_dir: inputs.project_dir.to_string_lossy().into_owned(),
        video: video_info,
        covers,
        compliance: PublishCompliance::default(),
        platforms,
    };

    let mut manifest =
        merge_publish_manifest(existing_manifest.as_ref(), fresh_manifest, opts.overwrite);

    let extra_blocklist = load_custom_blocklist(None);
    lint_publish_manifest(&mut manifest, srt_text.as_deref(), &extra_blocklist);

    persist_manifest_and_summary(&manifest, &manifest_path, &summary_path)?;

    Ok(PublishKitReport {
        manifest_path,
        summary_path,
        manifest,
        lyrics_excerpt,
        reused_existing_copy,
    })
}

/// Loads `publish.json`, merges optional `platform_overrides`, runs compliance linting,
/// persists updated `publish.json` + `publish_summary.md`, blocks if compliance fails
/// (unless `skip_check` is true), and finally invokes the registered publish plugin.
pub fn execute_publish(opts: &ExecutePublishOptions) -> Result<Value, String> {
    if !opts.manifest_path.is_file() {
        return Err(format!(
            "publish manifest not found: '{}'",
            opts.manifest_path.display()
        ));
    }

    let raw = fs::read_to_string(&opts.manifest_path).map_err(|e| {
        format!(
            "failed to read publish manifest '{}': {e}",
            opts.manifest_path.display()
        )
    })?;
    let mut manifest: PublishManifest = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "failed to parse publish manifest '{}': {e}",
            opts.manifest_path.display()
        )
    })?;

    // Validate explicitly requested platforms BEFORE applying overrides or writing publish.json.
    let requested_platforms: Vec<String> = if opts.platforms.is_empty() {
        Vec::new()
    } else {
        let mut normalized = Vec::with_capacity(opts.platforms.len());
        for raw_plat in &opts.platforms {
            let trimmed = raw_plat.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = if let Some(known) = PublishPlatform::parse_key(trimmed) {
                known.as_str().to_string()
            } else if let Some(existing_key) = manifest
                .platforms
                .keys()
                .find(|k| k.eq_ignore_ascii_case(trimmed))
            {
                existing_key.clone()
            } else {
                return Err(format!(
                    "unknown platform '{trimmed}' (expected one of: douyin, xiaohongshu, weixin_channels, bilibili)"
                ));
            };
            if !normalized.contains(&key) {
                normalized.push(key);
            }
        }
        if normalized.is_empty() {
            return Err(
                "platforms argument contained no valid platform names (expected one of: douyin, xiaohongshu, weixin_channels, bilibili)"
                    .to_string(),
            );
        }
        normalized
    };

    if let Some(ref overrides) = opts.platform_overrides {
        apply_platform_overrides(&mut manifest, overrides)?;
    }

    let target_platforms: Vec<String> = if !requested_platforms.is_empty() {
        for plat in &requested_platforms {
            if !manifest.platforms.contains_key(plat) {
                return Err(format!(
                    "requested platform '{plat}' is not configured in '{}'",
                    opts.manifest_path.display()
                ));
            }
        }
        requested_platforms
    } else {
        manifest
            .platforms
            .iter()
            .filter(|(_, spec)| spec.enabled)
            .map(|(k, _)| k.clone())
            .collect()
    };

    if target_platforms.is_empty() {
        return Err(format!(
            "no target platforms enabled or specified in '{}'; enable at least one platform or pass explicit platforms",
            opts.manifest_path.display()
        ));
    }

    let project_dir = Path::new(&manifest.project_dir);
    let srt_text = if project_dir.is_dir() {
        find_sibling_srt(project_dir, None, Path::new(&manifest.video.path))
            .and_then(|p| fs::read_to_string(p).ok())
    } else {
        None
    };

    let extra_blocklist = load_custom_blocklist(None);
    let compliance = lint_publish_manifest_for_platforms(
        &mut manifest,
        srt_text.as_deref(),
        &extra_blocklist,
        &target_platforms,
    );

    let summary_path = opts.manifest_path.with_file_name("publish_summary.md");
    persist_manifest_and_summary(&manifest, &opts.manifest_path, &summary_path)?;

    if !compliance.passed && !opts.skip_check {
        return Err(format!(
            "publish compliance check failed ({} error(s)): {}",
            compliance.errors.len(),
            compliance.errors.join("; ")
        ));
    }

    let canonical_manifest_path =
        fs::canonicalize(&opts.manifest_path).unwrap_or_else(|_| opts.manifest_path.clone());

    let report = run_publish_plugin(
        opts.plugin_id.as_deref(),
        &canonical_manifest_path,
        &target_platforms,
        opts.chrome_profile.as_deref(),
    )
    .map_err(|e| e.to_string())?;

    Ok(json!({
        "manifest_path": opts.manifest_path.to_string_lossy(),
        "summary_path": summary_path.to_string_lossy(),
        "compliance": compliance,
        "platforms": target_platforms,
        "plugin_report": report,
    }))
}

fn persist_manifest_and_summary(
    manifest: &PublishManifest,
    manifest_path: &Path,
    summary_path: &Path,
) -> Result<(), String> {
    if let Some(parent) = manifest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create publish directory '{}': {e}",
                parent.display()
            )
        })?;
    }
    let manifest_json = serde_json::to_string_pretty(manifest)
        .map_err(|e| format!("failed to serialize publish manifest: {e}"))?;
    fs::write(manifest_path, manifest_json).map_err(|e| {
        format!(
            "failed to write publish manifest '{}': {e}",
            manifest_path.display()
        )
    })?;

    let summary_md = render_publish_summary_md(manifest);
    fs::write(summary_path, summary_md).map_err(|e| {
        format!(
            "failed to write publish summary '{}': {e}",
            summary_path.display()
        )
    })?;
    Ok(())
}

fn deep_merge_json(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (k, v) in patch_map {
                if let Some(existing) = base_map.get_mut(k) {
                    deep_merge_json(existing, v);
                } else {
                    base_map.insert(k.clone(), v.clone());
                }
            }
        }
        (base_slot, patch_val) => {
            *base_slot = patch_val.clone();
        }
    }
}

fn apply_platform_overrides(
    manifest: &mut PublishManifest,
    overrides: &BTreeMap<String, Value>,
) -> Result<(), String> {
    for (raw_key, patch) in overrides {
        let trimmed = raw_key.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = PublishPlatform::parse_key(trimmed)
            .map(|p| p.as_str())
            .unwrap_or(trimmed);
        let mut base_value = if let Some(existing) = manifest.platforms.get(key) {
            serde_json::to_value(existing).map_err(|e| {
                format!("failed to serialize existing platform spec '{key}': {e}")
            })?
        } else if let Some(known) = PublishPlatform::parse_key(key) {
            let def = default_platform_spec(known, &manifest.title, "", false);
            serde_json::to_value(def).map_err(|e| {
                format!("failed to serialize default platform spec '{key}': {e}")
            })?
        } else {
            json!({})
        };

        deep_merge_json(&mut base_value, patch);

        let merged_spec: PlatformPublishSpec = serde_json::from_value(base_value).map_err(|e| {
            format!("invalid platform_overrides for '{key}': {e}")
        })?;
        manifest.platforms.insert(key.to_string(), merged_spec);
    }
    Ok(())
}

fn resolve_kit_inputs(
    input_path: &Path,
    explicit_video: Option<&Path>,
) -> Result<ResolvedKitInputs, String> {
    if !input_path.exists() {
        return Err(format!(
            "input path does not exist: '{}'",
            input_path.display()
        ));
    }

    let mut ccut_path: Option<PathBuf> = None;
    let mut storyboard_path: Option<PathBuf> = None;
    let mut input_video_candidate: Option<PathBuf> = None;

    let project_dir = if input_path.is_dir() {
        input_path.to_path_buf()
    } else {
        let file_name = input_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if file_name.ends_with(".ccut.json") {
            ccut_path = Some(input_path.to_path_buf());
        } else if file_name.ends_with(".json") {
            storyboard_path = Some(input_path.to_path_buf());
        } else if is_video_extension(input_path) {
            input_video_candidate = Some(input_path.to_path_buf());
        }
        input_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    };

    if ccut_path.is_none() {
        ccut_path = find_newest_matching_file(&project_dir, |name| {
            name.to_ascii_lowercase().ends_with(".ccut.json")
        });
    }
    if storyboard_path.is_none() {
        let exact = project_dir.join("storyboard.json");
        if exact.is_file() {
            storyboard_path = Some(exact);
        } else {
            storyboard_path = find_newest_matching_file(&project_dir, |name| {
                let lower = name.to_ascii_lowercase();
                lower.ends_with("storyboard.json") && !lower.ends_with(".ccut.json")
            });
        }
    }

    let video_path = if let Some(explicit) = explicit_video {
        if !explicit.is_file() {
            return Err(format!(
                "explicit --video file does not exist: '{}'",
                explicit.display()
            ));
        }
        explicit.to_path_buf()
    } else if let Some(vid) = input_video_candidate {
        vid
    } else if let Some(mv_mp4) = find_newest_matching_file(&project_dir, |name| {
        name.to_ascii_lowercase().ends_with("_mv.mp4")
    }) {
        mv_mp4
    } else if let Some(any_mp4) = find_newest_matching_file(&project_dir, |name| {
        name.to_ascii_lowercase().ends_with(".mp4")
    }) {
        any_mp4
    } else {
        return Err(format!(
            "no rendered MP4 found in '{}'; please render the video first or pass --video <path.mp4> (storyboard compilation and TTS are never invoked by prepare_publish_kit)",
            project_dir.display()
        ));
    };

    let project_dir = fs::canonicalize(&project_dir).unwrap_or(project_dir);
    let video_path = fs::canonicalize(&video_path).unwrap_or(video_path);

    let sb_spec: Option<StoryboardSpec> = storyboard_path
        .as_deref()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|raw| serde_json::from_str::<StoryboardSpec>(&raw).ok());

    let sibling_cover_path = find_sibling_cover(&project_dir, sb_spec.as_ref(), &video_path);
    let srt_path = find_sibling_srt(&project_dir, sb_spec.as_ref(), &video_path);

    Ok(ResolvedKitInputs {
        project_dir,
        video_path,
        ccut_path,
        storyboard_path,
        sibling_cover_path,
        srt_path,
    })
}

fn is_video_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "mp4" | "mov" | "mkv" | "m4v"))
        .unwrap_or(false)
}

fn find_newest_matching_file<F>(dir: &Path, predicate: F) -> Option<PathBuf>
where
    F: Fn(&str) -> bool,
{
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(SystemTime, String, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !predicate(name) {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let replace = match &best {
            None => true,
            Some((best_t, best_name, _)) => mtime > *best_t || (mtime == *best_t && name < best_name.as_str()),
        };
        if replace {
            best = Some((mtime, name.to_string(), path));
        }
    }
    best.map(|(_, _, p)| p)
}

fn find_sibling_cover(
    project_dir: &Path,
    storyboard: Option<&StoryboardSpec>,
    video_path: &Path,
) -> Option<PathBuf> {
    if let Some(stem) = video_path.file_stem().and_then(|s| s.to_str()) {
        for ext in ["cover.jpg", "cover.jpeg", "cover.png"] {
            let candidate = project_dir.join(format!("{stem}.{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(out_str) = storyboard
        .and_then(|sb| sb.cover.as_ref())
        .and_then(|c| c.out.as_deref())
    {
        let p = PathBuf::from(out_str);
        let resolved = if p.is_absolute() {
            p
        } else {
            project_dir.join(p)
        };
        if resolved.is_file() {
            return Some(resolved);
        }
    }
    find_newest_matching_file(project_dir, |name| {
        let lower = name.to_ascii_lowercase();
        lower.ends_with(".cover.jpg")
            || lower.ends_with(".cover.jpeg")
            || lower.ends_with(".cover.png")
    })
}

fn find_sibling_srt(
    project_dir: &Path,
    storyboard: Option<&StoryboardSpec>,
    video_path: &Path,
) -> Option<PathBuf> {
    if let Some(sub_str) = storyboard
        .and_then(|sb| sb.subtitles.as_ref())
        .map(|s| s.path.as_str())
    {
        let p = PathBuf::from(sub_str);
        let resolved = if p.is_absolute() {
            p
        } else {
            project_dir.join(p)
        };
        if resolved.is_file()
            && resolved
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("srt"))
        {
            return Some(resolved);
        }
    }
    let lyrics_srt = project_dir.join("lyrics.srt");
    if lyrics_srt.is_file() {
        return Some(lyrics_srt);
    }
    if let Some(stem) = video_path.file_stem().and_then(|s| s.to_str()) {
        let matching = project_dir.join(format!("{stem}.srt"));
        if matching.is_file() {
            return Some(matching);
        }
    }
    find_newest_matching_file(project_dir, |name| {
        name.to_ascii_lowercase().ends_with(".srt")
    })
}

fn extract_lyrics_excerpt(srt_text: &str) -> Option<String> {
    let normalized = srt_text.replace("\r\n", "\n");
    let mut lines = Vec::new();
    let mut total_chars = 0usize;

    for raw_line in normalized.lines() {
        let trimmed = raw_line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty()
            || trimmed.contains("-->")
            || trimmed.chars().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        if lines.last().is_some_and(|prev: &String| prev == trimmed) {
            continue;
        }
        let line_chars = trimmed.chars().count();
        if !lines.is_empty() && (lines.len() >= 8 || total_chars + line_chars > 320) {
            break;
        }
        total_chars += line_chars;
        lines.push(trimmed.to_string());
    }

    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn infer_title(
    storyboard: Option<&StoryboardSpec>,
    project: Option<&Project>,
    video_path: &Path,
    project_dir: &Path,
) -> String {
    if let Some(sb) = storyboard {
        if let Some(t) = sb
            .cover
            .as_ref()
            .and_then(|c| c.title.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return t.to_string();
        }
        if let Some(t) = sb
            .brand_frame
            .as_ref()
            .and_then(|bf| bf.params.get("title"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return t.to_string();
        }
        if let Some(t) = sb
            .title_cards
            .iter()
            .filter(|tc| {
                !tc.track
                    .as_deref()
                    .is_some_and(|tr| tr.trim().eq_ignore_ascii_case("prologue"))
            })
            .find_map(|tc| {
                let s = tc.text.trim();
                (!s.is_empty() && !s.contains('\n')).then_some(s)
            })
        {
            return t.to_string();
        }
        if let Some(t) = sb.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return t.to_string();
        }
    }
    if let Some(proj) = project {
        let name = proj.name.trim();
        if !name.is_empty() && name != "Untitled Project" {
            return name.to_string();
        }
    }
    if let Some(stem) = video_path.file_stem().and_then(|s| s.to_str()) {
        let cleaned = stem
            .strip_suffix("_MV")
            .or_else(|| stem.strip_suffix("_mv"))
            .unwrap_or(stem)
            .trim();
        if !cleaned.is_empty() {
            return cleaned.to_string();
        }
    }
    project_dir
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled")
        .to_string()
}

fn infer_subtitle_or_summary(
    storyboard: Option<&StoryboardSpec>,
    lyrics_excerpt: Option<&str>,
) -> String {
    if let Some(sb) = storyboard {
        if let Some(sub) = sb
            .cover
            .as_ref()
            .and_then(|c| c.subtitle.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return sub.to_string();
        }
        if let Some(sub) = sb
            .brand_frame
            .as_ref()
            .and_then(|bf| bf.params.get("subtitle"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return sub.to_string();
        }
        if let Some(sub) = sb
            .title_cards
            .first()
            .and_then(|tc| tc.subtitle.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return sub.to_string();
        }
    }
    if let Some(excerpt) = lyrics_excerpt {
        let summary: Vec<&str> = excerpt.lines().take(2).collect();
        if !summary.is_empty() {
            return summary.join(" / ");
        }
    }
    String::new()
}

fn load_rgba_image(path: &Path) -> Result<RgbaImage, String> {
    let img = image::open(path)
        .map_err(|e| format!("failed to open image '{}': {e}", path.display()))?;
    Ok(img.to_rgba8())
}

fn resolve_asset_file_path(
    asset: &project_model::MediaAsset,
    project_dir: &Path,
) -> Option<PathBuf> {
    let p = PathBuf::from(&asset.path);
    if p.is_absolute() {
        if p.is_file() {
            return Some(p);
        }
    } else {
        let from_project = project_dir.join(&p);
        if from_project.is_file() {
            return Some(from_project);
        }
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(ref rel) = asset.relative_path {
        let joined = project_dir.join(rel);
        if joined.is_file() {
            return Some(joined);
        }
    }
    None
}

fn sample_clip_landscape_frame(
    clip: &project_model::Clip,
    project: &Project,
    project_dir: &Path,
    hero_us: i64,
) -> Option<RgbaImage> {
    let asset = clip.asset_id.as_ref().and_then(|aid| project.asset(aid))?;
    if asset.width <= asset.height {
        return None;
    }
    let asset_path = resolve_asset_file_path(asset, project_dir)?;

    let sampled = if clip.kind == ClipKind::Image || asset.kind == MediaKind::Image {
        load_rgba_image(&asset_path).ok()
    } else {
        let offset_us = hero_us.saturating_sub(clip.start_us).max(0);
        let speed = if clip.speed.is_finite() && clip.speed > 0.0 {
            clip.speed
        } else {
            1.0
        };
        let src_us = clip.freeze_frame_us.unwrap_or_else(|| {
            clip.source_start_us
                .saturating_add(((offset_us as f64) * speed).round() as i64)
        });
        let src_sec = (src_us.max(0) as f64) / 1_000_000.0;
        decode_video_frame_rgba(&asset_path, src_sec).ok()
    };

    sampled.filter(|img| img.width() >= img.height())
}

pub fn sample_v1_landscape_hero(
    project: &Project,
    project_dir: &Path,
    hero_sec: f64,
) -> Option<RgbaImage> {
    let hero_us = (hero_sec.max(0.0) * 1_000_000.0).round() as i64;

    let visible_track_clips: Vec<Vec<&project_model::Clip>> = project
        .video_tracks
        .iter()
        .filter(|t| !t.hidden)
        .map(|track| {
            let mut clips: Vec<_> = project
                .clips
                .iter()
                .filter(|c| {
                    c.track_id == track.id
                        && matches!(c.kind, ClipKind::Video | ClipKind::Image)
                        && c.asset_id.is_some()
                })
                .collect();
            clips.sort_by_key(|c| c.start_us);
            clips
        })
        .collect();

    // Pass 1: check all visible tracks (V1 first, then V2+) for a landscape clip covering hero_us.
    for clips in &visible_track_clips {
        for &clip in clips {
            if clip.start_us <= hero_us
                && hero_us < clip.start_us.saturating_add(clip.duration_us)
                && let Some(img) = sample_clip_landscape_frame(clip, project, project_dir, hero_us)
            {
                return Some(img);
            }
        }
    }

    // Pass 2: fallback to the earliest decodable landscape clip across visible tracks.
    for clips in &visible_track_clips {
        for &clip in clips {
            if let Some(img) = sample_clip_landscape_frame(clip, project, project_dir, hero_us) {
                return Some(img);
            }
        }
    }

    None
}

pub(crate) fn decode_video_frame_rgba(video_path: &Path, time_sec: f64) -> Result<RgbaImage, String> {
    let mut decoder = VideoDecoder::open(video_path, DecodeBackend::Auto).map_err(|e| {
        format!(
            "failed to open video decoder for '{}': {e}",
            video_path.display()
        )
    })?;
    let target_us = (time_sec.max(0.0) * 1_000_000.0).round() as i64;
    let frame = match decoder.seek_exact(target_us) {
        Ok(Some(f)) => f,
        _ => match decoder.seek_exact(0) {
            Ok(Some(f)) => f,
            _ => decoder
                .next_frame()
                .map_err(|e| format!("failed to decode frame from '{}': {e}", video_path.display()))?
                .ok_or_else(|| {
                    format!("video '{}' yielded no decodable frames", video_path.display())
                })?,
        },
    };
    decoded_frame_to_rgba(&frame)
}

fn decoded_frame_to_rgba(frame: &DecodedFrame) -> Result<RgbaImage, String> {
    if frame.width == 0 || frame.height == 0 {
        return Err("decoded video frame has zero dimensions".to_string());
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let chroma_w = w.div_ceil(2);
    let chroma_h = h.div_ceil(2);
    let y_stride = frame.y_stride as usize;
    let uv_stride = frame.uv_stride as usize;

    let mut rgba = vec![255u8; w * h * 4];

    for sy in 0..h {
        let cy = (sy / 2).min(chroma_h - 1);
        let y_row_off = sy * y_stride;
        let uv_row_off = cy * uv_stride;

        match frame.layout {
            PixelLayout::Nv12 => {
                if y_row_off + w > frame.y_plane.len()
                    || uv_row_off + chroma_w * 2 > frame.uv_plane.len()
                {
                    return Err("decoded NV12 frame planes are truncated".to_string());
                }
                let y_row = &frame.y_plane[y_row_off..y_row_off + w];
                let uv_row = &frame.uv_plane[uv_row_off..uv_row_off + chroma_w * 2];
                for (sx, &y_val) in y_row.iter().enumerate() {
                    let cx = (sx / 2).min(chroma_w - 1);
                    let y_norm = (f32::from(y_val) - 16.0) / 219.0;
                    let cb = (f32::from(uv_row[cx * 2]) - 128.0) / 224.0;
                    let cr = (f32::from(uv_row[cx * 2 + 1]) - 128.0) / 224.0;
                    let [r, g, b] = yuv_to_srgb8(y_norm, cb, cr, frame.color_space);
                    let dst = (sy * w + sx) * 4;
                    rgba[dst] = r;
                    rgba[dst + 1] = g;
                    rgba[dst + 2] = b;
                    rgba[dst + 3] = 255;
                }
            }
            PixelLayout::P010 => {
                if y_row_off + w * 2 > frame.y_plane.len()
                    || uv_row_off + chroma_w * 4 > frame.uv_plane.len()
                {
                    return Err("decoded P010 frame planes are truncated".to_string());
                }
                let y_row = &frame.y_plane[y_row_off..y_row_off + w * 2];
                let uv_row = &frame.uv_plane[uv_row_off..uv_row_off + chroma_w * 4];
                for sx in 0..w {
                    let cx = (sx / 2).min(chroma_w - 1);
                    let y_u16 = u16::from_le_bytes([y_row[sx * 2], y_row[sx * 2 + 1]]);
                    let u_u16 = u16::from_le_bytes([uv_row[cx * 4], uv_row[cx * 4 + 1]]);
                    let v_u16 = u16::from_le_bytes([uv_row[cx * 4 + 2], uv_row[cx * 4 + 3]]);
                    let y_norm = (f32::from(y_u16) - 4096.0) / 56_064.0;
                    let cb = (f32::from(u_u16) - 32_768.0) / 57_344.0;
                    let cr = (f32::from(v_u16) - 32_768.0) / 57_344.0;
                    let [r, g, b] = yuv_to_srgb8(y_norm, cb, cr, frame.color_space);
                    let dst = (sy * w + sx) * 4;
                    rgba[dst] = r;
                    rgba[dst + 1] = g;
                    rgba[dst + 2] = b;
                    rgba[dst + 3] = 255;
                }
            }
        }
    }

    RgbaImage::from_raw(frame.width, frame.height, rgba)
        .ok_or_else(|| "failed to assemble RgbaImage from decoded frame".to_string())
}

#[inline]
fn yuv_to_srgb8(y_norm: f32, cb: f32, cr: f32, cs: ColorSpace) -> [u8; 3] {
    let (r, g, b) = match cs {
        ColorSpace::Bt2020Hlg | ColorSpace::Bt2020Pq => (
            (y_norm + 1.4746 * cr).clamp(0.0, 1.0),
            (y_norm - 0.164_553_13 * cb - 0.571_353_13 * cr).clamp(0.0, 1.0),
            (y_norm + 1.8814 * cb).clamp(0.0, 1.0),
        ),
        ColorSpace::Rec709 | ColorSpace::Unknown => (
            (y_norm + 1.5748 * cr).clamp(0.0, 1.0),
            (y_norm - 0.187_324_27 * cb - 0.468_124_27 * cr).clamp(0.0, 1.0),
            (y_norm + 1.8556 * cb).clamp(0.0, 1.0),
        ),
    };
    [
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    ]
}

fn derive_cover_9x16(source: &RgbaImage) -> RgbaImage {
    if source.dimensions() == (COVER_9X16_W, COVER_9X16_H) {
        return source.clone();
    }
    if source.width() > source.height() {
        compose_blurred_bg(source, COVER_9X16_W, COVER_9X16_H)
    } else {
        resize_cover_crop(source, COVER_9X16_W, COVER_9X16_H)
    }
}

fn derive_cover_3x4(source: &RgbaImage, anchor: CoverCropAnchor) -> RgbaImage {
    if source.dimensions() == (COVER_3X4_W, COVER_3X4_H) {
        return source.clone();
    }
    // Source wider than 3:4 -> scale to height 1440 and center-crop width to 1080
    if u64::from(source.width()) * u64::from(COVER_3X4_H)
        > u64::from(source.height()) * u64::from(COVER_3X4_W)
    {
        return resize_cover_crop(source, COVER_3X4_W, COVER_3X4_H);
    }

    // Source is 3:4 or taller (e.g., 9:16 1080x1920): normalize width to 1080 first
    let scaled = if source.width() == COVER_3X4_W {
        source.clone()
    } else {
        let new_h = ((f64::from(source.height()) * f64::from(COVER_3X4_W))
            / f64::from(source.width()))
        .round()
        .max(f64::from(COVER_3X4_H)) as u32;
        imageops::resize(source, COVER_3X4_W, new_h, FilterType::Lanczos3)
    };

    let excess = scaled.height().saturating_sub(COVER_3X4_H);
    let crop_y = match anchor {
        CoverCropAnchor::Top => 0,
        CoverCropAnchor::Center => excess / 2,
        CoverCropAnchor::Smart => smart_crop_y_for_3x4(&scaled, COVER_3X4_H),
    };

    imageops::crop_imm(&scaled, 0, crop_y, COVER_3X4_W, COVER_3X4_H).to_image()
}

fn derive_cover_16x9(source: &RgbaImage, clean_hero_frame: Option<&RgbaImage>) -> RgbaImage {
    let target = clean_hero_frame.unwrap_or(source);
    if target.dimensions() == (COVER_16X9_W, COVER_16X9_H) {
        return target.clone();
    }
    if target.width() >= target.height() {
        resize_cover_crop(target, COVER_16X9_W, COVER_16X9_H)
    } else {
        compose_blurred_bg(target, COVER_16X9_W, COVER_16X9_H)
    }
}

fn smart_crop_y_for_3x4(img: &RgbaImage, target_h: u32) -> u32 {
    let h = img.height();
    let excess = h.saturating_sub(target_h);
    if excess == 0 {
        return 0;
    }

    let bottom_ref = average_row_rgb(img, h - 1);
    let mut bottom_uniform_h = 0u32;
    for y in (0..h).rev() {
        if row_matches_uniform_color(img, y, bottom_ref, 8.0) {
            bottom_uniform_h += 1;
        } else {
            break;
        }
    }

    // Count top rows that are uniform AND share the exact same matte color as the bottom
    // (characteristic of matte-card templates like Disu Huaxing).
    let mut top_matching_matte_h = 0u32;
    for y in 0..h {
        if row_matches_uniform_color(img, y, bottom_ref, 8.0) {
            top_matching_matte_h += 1;
        } else {
            break;
        }
    }

    let default_top_margin = ((f64::from(h) * (80.0 / 1920.0)).round() as u32).min(excess);

    if bottom_uniform_h >= excess / 2 {
        let min_crop_y = excess.saturating_sub(bottom_uniform_h);
        let gentle_top_trim = top_matching_matte_h.min(default_top_margin);
        return min_crop_y.max(gentle_top_trim).min(excess);
    }

    // Fallback for full-bleed / grainy portrait covers: if the top third contains non-uniform
    // header/seal/subject content, anchor near the top (y = 80..1520 on 1080x1920) instead of center.
    if region_is_non_uniform(img, 0, (h / 3).max(1), 10.0) {
        default_top_margin
    } else {
        excess / 2
    }
}

fn average_row_rgb(img: &RgbaImage, y: u32) -> [f32; 3] {
    let w = img.width();
    let step = (w / 48).max(1);
    let mut r = 0.0f32;
    let mut g = 0.0f32;
    let mut b = 0.0f32;
    let mut count = 0.0f32;
    let mut x = 0;
    while x < w {
        let p = img.get_pixel(x, y);
        r += f32::from(p[0]);
        g += f32::from(p[1]);
        b += f32::from(p[2]);
        count += 1.0;
        x += step;
    }
    if count == 0.0 {
        [0.0, 0.0, 0.0]
    } else {
        [r / count, g / count, b / count]
    }
}

fn row_matches_uniform_color(img: &RgbaImage, y: u32, ref_rgb: [f32; 3], tol: f32) -> bool {
    let w = img.width();
    let step = (w / 48).max(1);
    let mut x = 0;
    while x < w {
        let p = img.get_pixel(x, y);
        let diff = (f32::from(p[0]) - ref_rgb[0]).abs()
            + (f32::from(p[1]) - ref_rgb[1]).abs()
            + (f32::from(p[2]) - ref_rgb[2]).abs();
        if diff > tol * 3.0 {
            return false;
        }
        x += step;
    }
    true
}

fn region_is_non_uniform(img: &RgbaImage, y_start: u32, y_end: u32, tol: f32) -> bool {
    if y_end <= y_start {
        return false;
    }
    let ref_rgb = average_row_rgb(img, y_start);
    let row_step = ((y_end - y_start) / 24).max(1);
    let mut y = y_start;
    while y < y_end {
        if !row_matches_uniform_color(img, y, ref_rgb, tol) {
            return true;
        }
        y += row_step;
    }
    false
}

pub(crate) fn resize_cover_crop(src: &RgbaImage, target_w: u32, target_h: u32) -> RgbaImage {
    let scale_x = f64::from(target_w) / f64::from(src.width());
    let scale_y = f64::from(target_h) / f64::from(src.height());
    let scale = scale_x.max(scale_y);

    let scaled_w = (f64::from(src.width()) * scale).round().max(f64::from(target_w)) as u32;
    let scaled_h = (f64::from(src.height()) * scale).round().max(f64::from(target_h)) as u32;

    let resized = imageops::resize(src, scaled_w, scaled_h, FilterType::Lanczos3);
    let crop_x = scaled_w.saturating_sub(target_w) / 2;
    let crop_y = scaled_h.saturating_sub(target_h) / 2;
    imageops::crop_imm(&resized, crop_x, crop_y, target_w, target_h).to_image()
}

fn compose_blurred_bg(src: &RgbaImage, target_w: u32, target_h: u32) -> RgbaImage {
    // 1. Build blurred cover-filled background via fast downscale -> Gaussian blur -> upscale
    let small_w = (target_w / 6).max(64);
    let small_h = (target_h / 6).max(64);
    let small_cover = resize_cover_crop(src, small_w, small_h);
    let mut blurred_small = imageops::blur(&small_cover, 8.0);
    for px in blurred_small.pixels_mut() {
        px[0] = (f32::from(px[0]) * 0.78).round() as u8;
        px[1] = (f32::from(px[1]) * 0.78).round() as u8;
        px[2] = (f32::from(px[2]) * 0.78).round() as u8;
        px[3] = 255;
    }
    let mut canvas = imageops::resize(&blurred_small, target_w, target_h, FilterType::Triangle);

    // 2. Contain-fit crisp foreground centered over the blurred backdrop
    let fit_scale = (f64::from(target_w) / f64::from(src.width()))
        .min(f64::from(target_h) / f64::from(src.height()));
    let fg_w = ((f64::from(src.width()) * fit_scale).round() as u32).clamp(1, target_w);
    let fg_h = ((f64::from(src.height()) * fit_scale).round() as u32).clamp(1, target_h);
    let fg = imageops::resize(src, fg_w, fg_h, FilterType::Lanczos3);

    let offset_x = i64::from(target_w.saturating_sub(fg_w) / 2);
    let offset_y = i64::from(target_h.saturating_sub(fg_h) / 2);
    imageops::overlay(&mut canvas, &fg, offset_x, offset_y);
    canvas
}

pub(crate) fn save_rgba_as_jpeg(img: &RgbaImage, path: &Path) -> Result<(), String> {
    let rgb: RgbImage = DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let file = File::create(path)
        .map_err(|e| format!("failed to create cover JPEG '{}': {e}", path.display()))?;
    let mut writer = BufWriter::new(file);
    let mut encoder = JpegEncoder::new_with_quality(&mut writer, JPEG_QUALITY);
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("failed to encode cover JPEG '{}': {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    use image::{ImageBuffer, Rgba, RgbaImage};
    use project_model::time::FrameRate;
    use project_model::{AssetId, Clip, ClipId, MediaAsset, Project, save_project};
    use speech_engine::publish::{
        PUBLISH_SCHEMA_VERSION, PublishCompliance, PublishVideoInfo, default_platform_spec,
    };

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "colliecut_publish_kit_test_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn find_ffmpeg_bin() -> &'static str {
        if Path::new("/opt/homebrew/opt/ffmpeg@8/bin/ffmpeg").is_file() {
            "/opt/homebrew/opt/ffmpeg@8/bin/ffmpeg"
        } else {
            "ffmpeg"
        }
    }

    fn generate_tiny_mp4(path: &Path, width: u32, height: u32) {
        let size = format!("{width}x{height}");
        let status = Command::new(find_ffmpeg_bin())
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=size={size}:rate=24:duration=0.5"),
                "-c:v",
                "mpeg4",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(path)
            .status()
            .expect("ffmpeg must be available to generate test mp4");
        assert!(status.success(), "ffmpeg failed to create synthetic mp4");
    }

    #[test]
    fn derive_covers_produces_exact_9x16_3x4_16x9_dimensions() {
        let dir = unique_temp_dir("derive_dims");
        let covers_dir = dir.join("covers");

        // Synthetic 1080x1920 source cover:
        // y=0..656: distinct crimson header with bright gold seal at y=160..260
        // y=656..1264: middle 16:9 blue cinema frame
        // y=1264..1920: plain warm cream bottom matte
        let source_cover: RgbaImage = ImageBuffer::from_fn(1080, 1920, |x, y| {
            if y < 656 {
                if (160..260).contains(&y) && (440..640).contains(&x) {
                    Rgba([245, 200, 40, 255])
                } else {
                    Rgba([205, 45, 45, 255])
                }
            } else if y < 1264 {
                Rgba([35, 115, 215, 255])
            } else {
                Rgba([244, 239, 229, 255])
            }
        });

        // Synthetic 1920x1080 clean hero frame (vibrant emerald green)
        let clean_hero: RgbaImage =
            ImageBuffer::from_fn(1920, 1080, |_x, _y| Rgba([40, 185, 95, 255]));

        let covers = derive_publish_covers_from_images(
            &source_cover,
            Some(&clean_hero),
            &covers_dir,
            CoverCropAnchor::Smart,
        )
        .expect("derive_publish_covers_from_images should succeed");

        let p_9x16 = PathBuf::from(covers.get("9:16").expect("missing 9:16 cover"));
        let p_3x4 = PathBuf::from(covers.get("3:4").expect("missing 3:4 cover"));
        let p_16x9 = PathBuf::from(covers.get("16:9").expect("missing 16:9 cover"));

        assert_eq!(p_9x16.file_name().unwrap(), "cover_9x16.jpg");
        assert_eq!(p_3x4.file_name().unwrap(), "cover_3x4.jpg");
        assert_eq!(p_16x9.file_name().unwrap(), "cover_16x9.jpg");

        let img_9x16 = image::open(&p_9x16).expect("open cover_9x16.jpg").to_rgb8();
        let img_3x4 = image::open(&p_3x4).expect("open cover_3x4.jpg").to_rgb8();
        let img_16x9 = image::open(&p_16x9).expect("open cover_16x9.jpg").to_rgb8();

        assert_eq!(img_9x16.dimensions(), (1080, 1920));
        assert_eq!(img_3x4.dimensions(), (1080, 1440));
        assert_eq!(img_16x9.dimensions(), (1920, 1080));

        // Verify Smart Top-Anchor Crop preserved the top crimson header & gold seal in cover_3x4.jpg
        let top_px = img_3x4.get_pixel(100, 50);
        assert!(
            top_px[0] > 170 && top_px[1] < 80 && top_px[2] < 80,
            "expected preserved crimson top header pixel at (100, 50), got {:?}",
            top_px
        );
        let seal_px = img_3x4.get_pixel(540, 210);
        assert!(
            seal_px[0] > 200 && seal_px[1] > 160 && seal_px[2] < 80,
            "expected preserved gold seal pixel at (540, 210), got {:?}",
            seal_px
        );
        let mid_px = img_3x4.get_pixel(540, 960);
        assert!(
            mid_px[2] > 170 && mid_px[0] < 80,
            "expected preserved blue middle cinema frame at (540, 960), got {:?}",
            mid_px
        );

        // Verify 16:9 used clean_hero_frame (emerald green)
        let hero_px = img_16x9.get_pixel(960, 540);
        assert!(
            hero_px[1] > 150 && hero_px[0] < 80,
            "expected clean green hero frame in cover_16x9.jpg, got {:?}",
            hero_px
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn derive_covers_16x9_uses_blurred_bg_when_no_landscape_hero() {
        let dir = unique_temp_dir("blurred_bg");
        let covers_dir = dir.join("covers");

        // Full-bleed colorful 1080x1920 portrait cover (no landscape hero)
        let portrait: RgbaImage = ImageBuffer::from_fn(1080, 1920, |x, y| {
            let r = (180 + ((x * 60) / 1080)) as u8;
            let g = (90 + ((y * 100) / 1920)) as u8;
            let b = (140 - ((x * 50) / 1080)) as u8;
            Rgba([r, g, b, 255])
        });

        let covers = derive_publish_covers_from_images(
            &portrait,
            None,
            &covers_dir,
            CoverCropAnchor::Smart,
        )
        .expect("derive covers without hero frame should succeed");

        let p_16x9 = PathBuf::from(covers.get("16:9").expect("missing 16:9 cover"));
        let img_16x9 = image::open(&p_16x9).expect("open cover_16x9.jpg").to_rgb8();
        assert_eq!(img_16x9.dimensions(), (1920, 1080));

        // Side fill regions (outside center 608px portrait pillar x=656..1264) must NOT be black
        let left_px = img_16x9.get_pixel(120, 540);
        let right_px = img_16x9.get_pixel(1800, 540);
        let left_sum = u32::from(left_px[0]) + u32::from(left_px[1]) + u32::from(left_px[2]);
        let right_sum = u32::from(right_px[0]) + u32::from(right_px[1]) + u32::from(right_px[2]);
        assert!(
            left_sum > 90,
            "expected non-black blurred left side fill, got {:?}",
            left_px
        );
        assert!(
            right_sum > 90,
            "expected non-black blurred right side fill, got {:?}",
            right_px
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn smart_crop_3x4_trims_matching_matte_margins_like_disu_huaxing() {
        // Real Disu Huaxing layout: cream matte top y=0..160, red seal y=200..320,
        // 16:9 cinema window y=656..1264, cream matte bottom y=1264..1920.
        let cream = Rgba([244, 239, 229, 255]);
        let img: RgbaImage = ImageBuffer::from_fn(1080, 1920, |x, y| {
            if (200..320).contains(&y) && (460..620).contains(&x) {
                Rgba([190, 35, 35, 255])
            } else if (656..1264).contains(&y) {
                Rgba([30, 90, 160, 255])
            } else {
                cream
            }
        });
        assert_eq!(smart_crop_y_for_3x4(&img, COVER_3X4_H), 80);
    }

    #[test]
    fn prepare_publish_kit_fails_fast_when_storyboard_has_no_mp4() {
        let dir = unique_temp_dir("no_mp4");
        let sb_path = dir.join("storyboard.json");
        fs::write(
            &sb_path,
            r#"{
                "name": "测试短片",
                "beats": [
                    {
                        "voiceover": "如果触发了 TTS 编译就错了",
                        "shots": []
                    }
                ]
            }"#,
        )
        .unwrap();

        let err = prepare_publish_kit(&PreparePublishKitOptions {
            input_path: sb_path,
            video_path: None,
            out_dir: None,
            platforms: PublishPlatform::all().to_vec(),
            overwrite: false,
            cover_at_sec: None,
            cover_crop_anchor: CoverCropAnchor::Smart,
        })
        .expect_err("expected fail-fast error when no rendered MP4 exists");

        let err_lower = err.to_lowercase();
        assert!(
            err.contains("--video") && err_lower.contains("render"),
            "expected error mentioning --video and render first, got: {err}"
        );
        assert!(
            !dir.join("publish").exists(),
            "publish directory should not be created on fail-fast error"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_publish_kit_preserves_authored_copy_on_rerun() {
        let dir = unique_temp_dir("preserve_copy");
        let video_path = dir.join("demo_MV.mp4");
        generate_tiny_mp4(&video_path, 360, 640);

        // Pre-existing sibling cover image
        let cover_src = dir.join("demo_MV.cover.jpg");
        let cover_img: RgbaImage = ImageBuffer::from_fn(1080, 1920, |_x, y| {
            if y < 656 {
                Rgba([200, 60, 60, 255])
            } else if y < 1264 {
                Rgba([60, 120, 200, 255])
            } else {
                Rgba([244, 240, 232, 255])
            }
        });
        image::DynamicImage::ImageRgba8(cover_img)
            .to_rgb8()
            .save(&cover_src)
            .unwrap();

        // Seed existing publish/publish.json with hand-crafted Xiaohongshu copy
        let publish_dir = dir.join("publish");
        fs::create_dir_all(&publish_dir).unwrap();
        let mut seeded_platforms = BTreeMap::new();
        let mut xhs = default_platform_spec(
            PublishPlatform::Xiaohongshu,
            "手工精修标题",
            "手工精修正文",
            false,
        );
        xhs.tags = vec!["原创音乐".to_string(), "低速滑行".to_string()];
        seeded_platforms.insert("xiaohongshu".to_string(), xhs);
        let seeded_manifest = PublishManifest {
            schema_version: PUBLISH_SCHEMA_VERSION.to_string(),
            title: "demo".to_string(),
            project_dir: dir.to_string_lossy().into_owned(),
            video: PublishVideoInfo::default(),
            covers: BTreeMap::new(),
            compliance: PublishCompliance::default(),
            platforms: seeded_platforms,
        };
        fs::write(
            publish_dir.join("publish.json"),
            serde_json::to_string_pretty(&seeded_manifest).unwrap(),
        )
        .unwrap();

        // Rerun with overwrite: false -> custom copy preserved, video & covers refreshed
        let report_keep = prepare_publish_kit(&PreparePublishKitOptions {
            input_path: dir.clone(),
            video_path: None,
            out_dir: None,
            platforms: PublishPlatform::all().to_vec(),
            overwrite: false,
            cover_at_sec: None,
            cover_crop_anchor: CoverCropAnchor::Smart,
        })
        .expect("prepare_publish_kit(overwrite=false) should succeed");

        assert!(report_keep.reused_existing_copy);
        assert_eq!(
            report_keep.manifest.platforms["xiaohongshu"].title,
            "手工精修标题"
        );
        assert_eq!(
            report_keep.manifest.platforms["xiaohongshu"].description,
            "手工精修正文"
        );
        assert_eq!(
            report_keep.manifest.platforms["xiaohongshu"].tags,
            vec!["原创音乐".to_string(), "低速滑行".to_string()]
        );
        assert_eq!(report_keep.manifest.video.width, 360);
        assert_eq!(report_keep.manifest.video.height, 640);
        assert!(report_keep.manifest.covers.contains_key("9:16"));
        assert!(report_keep.manifest.covers.contains_key("3:4"));
        assert!(report_keep.manifest.covers.contains_key("16:9"));
        assert!(report_keep.summary_path.is_file());

        // Rerun with overwrite: true -> custom copy reset
        let report_reset = prepare_publish_kit(&PreparePublishKitOptions {
            input_path: dir.clone(),
            video_path: None,
            out_dir: None,
            platforms: PublishPlatform::all().to_vec(),
            overwrite: true,
            cover_at_sec: None,
            cover_crop_anchor: CoverCropAnchor::Smart,
        })
        .expect("prepare_publish_kit(overwrite=true) should succeed");

        assert!(!report_reset.reused_existing_copy);
        assert_ne!(
            report_reset.manifest.platforms["xiaohongshu"].title,
            "手工精修标题"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_publish_kit_samples_v1_landscape_asset_from_ccut_for_16x9_cover() {
        let dir = unique_temp_dir("ccut_v1_hero");
        let video_path = dir.join("song_MV.mp4");
        generate_tiny_mp4(&video_path, 360, 640);

        // Portrait sibling cover (solid blue)
        let cover_src = dir.join("song_MV.cover.jpg");
        let blue_cover: RgbaImage =
            ImageBuffer::from_fn(1080, 1920, |_x, _y| Rgba([30, 80, 220, 255]));
        image::DynamicImage::ImageRgba8(blue_cover)
            .to_rgb8()
            .save(&cover_src)
            .unwrap();

        // Landscape V1 asset (solid emerald green) referenced by .ccut.json
        let hero_asset_path = dir.join("v1_landscape.png");
        let green_hero: RgbaImage =
            ImageBuffer::from_fn(1920, 1080, |_x, _y| Rgba([35, 200, 90, 255]));
        green_hero.save(&hero_asset_path).unwrap();

        let mut project = Project::new("晚风里的歌");
        project.width = 1080;
        project.height = 1920;
        let asset_id = AssetId::new();
        project.assets.push(MediaAsset {
            id: asset_id.clone(),
            path: hero_asset_path.to_string_lossy().into_owned(),
            relative_path: Some("v1_landscape.png".to_string()),
            name: "v1_landscape.png".to_string(),
            kind: MediaKind::Image,
            duration_us: 5_000_000,
            width: 1920,
            height: 1080,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: false,
        });
        let v1_track_id = project.video_tracks[0].id.clone();
        project.clips.push(Clip {
            id: ClipId::new(),
            track_id: v1_track_id,
            kind: ClipKind::Image,
            asset_id: Some(asset_id),
            start_us: 0,
            duration_us: 5_000_000,
            source_start_us: 0,
            speed: 1.0,
            preserve_pitch: true,
            fade_in_us: 0,
            fade_out_us: 0,
            fade_in_curve: Default::default(),
            fade_out_curve: Default::default(),
            gain_db: 0.0,
            link_id: None,
            color: Default::default(),
            text: Default::default(),
            grade: None,
            transform: None,
            transition_in: None,
            captioned: false,
            speed_ramp: None,
            reversed: false,
            freeze_frame_us: None,
            keyframes: None,
            effects: None,
            color_pipeline: None,
            svg_template: None,
            audio_enhance: Default::default(),
        });
        let ccut_path = dir.join("song.ccut.json");
        save_project(&project, &ccut_path).unwrap();

        let report = prepare_publish_kit(&PreparePublishKitOptions {
            input_path: ccut_path,
            video_path: None,
            out_dir: None,
            platforms: PublishPlatform::all().to_vec(),
            overwrite: true,
            cover_at_sec: Some(0.2),
            cover_crop_anchor: CoverCropAnchor::Smart,
        })
        .expect("prepare_publish_kit with .ccut.json should succeed");

        assert_eq!(report.manifest.title, "晚风里的歌");
        let cover_16x9 = image::open(&report.manifest.covers["16:9"])
            .unwrap()
            .to_rgb8();
        assert_eq!(cover_16x9.dimensions(), (1920, 1080));
        let px = cover_16x9.get_pixel(960, 540);
        assert!(
            px[1] > 160 && px[2] < 120,
            "expected 16:9 cover to sample V1 green landscape asset, got {:?}",
            px
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_publish_applies_overrides_and_blocks_on_compliance_error() {
        let dir = unique_temp_dir("exec_compliance");
        let video_path = dir.join("demo_MV.mp4");
        fs::write(&video_path, b"dummy mp4 bytes").unwrap();

        let covers_dir = dir.join("publish").join("covers");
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
            project_dir: dir.to_string_lossy().into_owned(),
            video: PublishVideoInfo {
                path: video_path.to_string_lossy().into_owned(),
                width: 1080,
                height: 1920,
                duration_sec: 120.0,
                size_bytes: 15,
            },
            covers,
            compliance: PublishCompliance {
                passed: true,
                errors: Vec::new(),
                warnings: Vec::new(),
            },
            platforms,
        };
        let manifest_path = dir.join("publish").join("publish.json");
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let mut overrides = BTreeMap::new();
        overrides.insert(
            "douyin".to_string(),
            serde_json::json!({
                "title": "第一幕 开头",
                "tags": ["测试标签"]
            }),
        );

        let err = execute_publish(&ExecutePublishOptions {
            manifest_path: manifest_path.clone(),
            plugin_id: Some("must-never-be-invoked".to_string()),
            platforms: vec!["douyin".to_string()],
            platform_overrides: Some(overrides),
            chrome_profile: None,
            skip_check: false,
        })
        .expect_err("execute_publish must block when compliance fails");

        assert!(
            err.contains("第一幕") && !err.contains("must-never-be-invoked"),
            "expected compliance rejection before plugin invocation, got: {err}"
        );

        // Verify publish.json was persisted with merged override fields & compliance result
        let updated_raw = fs::read_to_string(&manifest_path).unwrap();
        let updated: PublishManifest = serde_json::from_str(&updated_raw).unwrap();
        assert_eq!(updated.platforms["douyin"].title, "第一幕 开头");
        assert_eq!(
            updated.platforms["douyin"].tags,
            vec!["测试标签".to_string()]
        );
        assert!(!updated.compliance.passed);
        assert!(
            updated
                .compliance
                .errors
                .iter()
                .any(|e| e.contains("第一幕"))
        );

        let summary_path = manifest_path.with_file_name("publish_summary.md");
        assert!(
            summary_path.is_file(),
            "expected publish_summary.md to be updated"
        );
        let summary = fs::read_to_string(&summary_path).unwrap();
        assert!(summary.contains("FAILED") && summary.contains("第一幕 开头"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_publish_kit_decodes_mp4_hero_frame_and_extracts_lyrics_when_no_cover() {
        let dir = unique_temp_dir("decode_mp4_and_srt");
        let video_path = dir.join("night_ride_MV.mp4");
        generate_tiny_mp4(&video_path, 360, 640);

        fs::write(
            dir.join("lyrics.srt"),
            "1\n00:00:00,500 --> 00:00:03,000\n晚风吹过旧街口\n\n2\n00:00:03,200 --> 00:00:06,000\n路灯亮起的时候\n",
        )
        .unwrap();

        let report = prepare_publish_kit(&PreparePublishKitOptions {
            input_path: dir.clone(),
            video_path: None,
            out_dir: None,
            platforms: PublishPlatform::all().to_vec(),
            overwrite: false,
            cover_at_sec: Some(0.1),
            cover_crop_anchor: CoverCropAnchor::Smart,
        })
        .expect("prepare_publish_kit without sibling cover should decode MP4 hero frame");

        assert!(!report.reused_existing_copy);
        assert!(report.manifest.compliance.passed);
        assert_eq!(report.manifest.title, "night_ride");
        assert_eq!(
            report.lyrics_excerpt.as_deref(),
            Some("晚风吹过旧街口\n路灯亮起的时候")
        );

        let img_9x16 = image::open(&report.manifest.covers["9:16"])
            .unwrap()
            .to_rgb8();
        let img_3x4 = image::open(&report.manifest.covers["3:4"])
            .unwrap()
            .to_rgb8();
        let img_16x9 = image::open(&report.manifest.covers["16:9"])
            .unwrap()
            .to_rgb8();
        assert_eq!(img_9x16.dimensions(), (1080, 1920));
        assert_eq!(img_3x4.dimensions(), (1080, 1440));
        assert_eq!(img_16x9.dimensions(), (1920, 1080));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_publish_kit_errors_on_malformed_existing_manifest_unless_overwrite() {
        let dir = unique_temp_dir("malformed_existing_manifest");
        let video_path = dir.join("demo_MV.mp4");
        generate_tiny_mp4(&video_path, 360, 640);

        let cover_src = dir.join("demo_MV.cover.jpg");
        let cover_img: RgbaImage =
            ImageBuffer::from_fn(1080, 1920, |_x, _y| Rgba([180, 120, 90, 255]));
        image::DynamicImage::ImageRgba8(cover_img)
            .to_rgb8()
            .save(&cover_src)
            .unwrap();

        let publish_dir = dir.join("publish");
        fs::create_dir_all(&publish_dir).unwrap();
        let manifest_path = publish_dir.join("publish.json");
        let corrupt_json = r#"{ "title": "手工精修", }"#;
        fs::write(&manifest_path, corrupt_json).unwrap();

        // overwrite: false must fail with actionable error and NOT clobber the user's file
        let err = prepare_publish_kit(&PreparePublishKitOptions {
            input_path: dir.clone(),
            video_path: None,
            out_dir: None,
            platforms: PublishPlatform::all().to_vec(),
            overwrite: false,
            cover_at_sec: None,
            cover_crop_anchor: CoverCropAnchor::Smart,
        })
        .expect_err("expected error on malformed existing publish.json when overwrite=false");

        assert!(
            err.contains("parse") && err.contains("overwrite"),
            "expected actionable parse/overwrite error, got: {err}"
        );
        assert_eq!(
            fs::read_to_string(&manifest_path).unwrap(),
            corrupt_json,
            "malformed publish.json must remain untouched when overwrite=false"
        );

        // overwrite: true must succeed and regenerate valid publish.json
        let report = prepare_publish_kit(&PreparePublishKitOptions {
            input_path: dir.clone(),
            video_path: None,
            out_dir: None,
            platforms: PublishPlatform::all().to_vec(),
            overwrite: true,
            cover_at_sec: None,
            cover_crop_anchor: CoverCropAnchor::Smart,
        })
        .expect("overwrite=true should cleanly regenerate malformed publish.json");

        assert!(!report.reused_existing_copy);
        let parsed: PublishManifest =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(parsed.title, "demo");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_publish_normalizes_case_insensitive_platform_overrides() {
        let dir = unique_temp_dir("case_insensitive_override");
        let video_path = dir.join("demo_MV.mp4");
        fs::write(&video_path, b"dummy mp4").unwrap();

        let covers_dir = dir.join("publish").join("covers");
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
            let mut spec = default_platform_spec(p, "晚风里的歌", "正常简介", false);
            if p == PublishPlatform::Douyin {
                spec.description = "保留的抖音原简介".to_string();
            }
            platforms.insert(p.as_str().to_string(), spec);
        }

        let manifest = PublishManifest {
            schema_version: PUBLISH_SCHEMA_VERSION.to_string(),
            title: "晚风里的歌".to_string(),
            project_dir: dir.to_string_lossy().into_owned(),
            video: PublishVideoInfo {
                path: video_path.to_string_lossy().into_owned(),
                width: 1080,
                height: 1920,
                duration_sec: 120.0,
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
        let manifest_path = dir.join("publish").join("publish.json");
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        // Pass mixed-case "Douyin" override; must merge into canonical "douyin" without duplicating
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "Douyin".to_string(),
            serde_json::json!({
                "title": "第一幕 混合大小写测试"
            }),
        );

        let err = execute_publish(&ExecutePublishOptions {
            manifest_path: manifest_path.clone(),
            plugin_id: Some("must-never-run".to_string()),
            platforms: vec!["douyin".to_string()],
            platform_overrides: Some(overrides),
            chrome_profile: None,
            skip_check: false,
        })
        .expect_err("expected compliance rejection on forbidden token");
        assert!(err.contains("第一幕"));

        let updated: PublishManifest =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(
            updated.platforms.len(),
            4,
            "must not create duplicate platform entry, got keys: {:?}",
            updated.platforms.keys().collect::<Vec<_>>()
        );
        assert!(!updated.platforms.contains_key("Douyin"));
        assert_eq!(updated.platforms["douyin"].title, "第一幕 混合大小写测试");
        assert_eq!(
            updated.platforms["douyin"].description, "保留的抖音原简介",
            "existing non-overridden fields on 'douyin' must be preserved"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sample_v1_landscape_hero_prefers_v2_covering_hero_time_and_resolves_relative_path() {
        let dir = unique_temp_dir("hero_track_precedence");

        // V1 asset (red) placed later at t=30..35s
        let v1_path = dir.join("v1_late.png");
        let red: RgbaImage = ImageBuffer::from_fn(320, 180, |_x, _y| Rgba([220, 30, 30, 255]));
        red.save(&v1_path).unwrap();

        // V2 asset (green) covering t=0..5s, referenced via relative asset.path with relative_path=None
        let v2_path = dir.join("v2_hero.png");
        let green: RgbaImage = ImageBuffer::from_fn(320, 180, |_x, _y| Rgba([30, 210, 80, 255]));
        green.save(&v2_path).unwrap();

        let mut project = Project::new("track-precedence");
        let v1_asset_id = AssetId::new();
        let v2_asset_id = AssetId::new();
        project.assets.push(MediaAsset {
            id: v1_asset_id.clone(),
            path: v1_path.to_string_lossy().into_owned(),
            relative_path: None,
            name: "v1_late.png".to_string(),
            kind: MediaKind::Image,
            duration_us: 5_000_000,
            width: 320,
            height: 180,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: false,
        });
        project.assets.push(MediaAsset {
            id: v2_asset_id.clone(),
            path: "v2_hero.png".to_string(),
            relative_path: None,
            name: "v2_hero.png".to_string(),
            kind: MediaKind::Image,
            duration_us: 5_000_000,
            width: 320,
            height: 180,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: false,
        });

        let v1_track_id = project.video_tracks[0].id.clone();
        let v2_track_id = project.video_tracks[1].id.clone();
        project.clips.push(Clip {
            id: ClipId::new(),
            track_id: v1_track_id,
            kind: ClipKind::Image,
            asset_id: Some(v1_asset_id),
            start_us: 30_000_000,
            duration_us: 5_000_000,
            source_start_us: 0,
            speed: 1.0,
            preserve_pitch: true,
            fade_in_us: 0,
            fade_out_us: 0,
            fade_in_curve: Default::default(),
            fade_out_curve: Default::default(),
            gain_db: 0.0,
            link_id: None,
            color: Default::default(),
            text: Default::default(),
            grade: None,
            transform: None,
            transition_in: None,
            captioned: false,
            speed_ramp: None,
            reversed: false,
            freeze_frame_us: None,
            keyframes: None,
            effects: None,
            color_pipeline: None,
            svg_template: None,
            audio_enhance: Default::default(),
        });
        project.clips.push(Clip {
            id: ClipId::new(),
            track_id: v2_track_id,
            kind: ClipKind::Image,
            asset_id: Some(v2_asset_id),
            start_us: 0,
            duration_us: 5_000_000,
            source_start_us: 0,
            speed: 1.0,
            preserve_pitch: true,
            fade_in_us: 0,
            fade_out_us: 0,
            fade_in_curve: Default::default(),
            fade_out_curve: Default::default(),
            gain_db: 0.0,
            link_id: None,
            color: Default::default(),
            text: Default::default(),
            grade: None,
            transform: None,
            transition_in: None,
            captioned: false,
            speed_ramp: None,
            reversed: false,
            freeze_frame_us: None,
            keyframes: None,
            effects: None,
            color_pipeline: None,
            svg_template: None,
            audio_enhance: Default::default(),
        });

        let sampled = sample_v1_landscape_hero(&project, &dir, 1.0)
            .expect("expected V2 landscape clip covering t=1.0s to be sampled");
        let px = sampled.get_pixel(160, 90);
        assert!(
            px[1] > 180 && px[0] < 80,
            "expected green V2 frame covering t=1.0s, got {:?}",
            px
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_publish_fails_fast_on_empty_targets_unknown_platform_and_disabled_invalid_target() {
        let dir = unique_temp_dir("exec_target_guards");
        let video_path = dir.join("demo_MV.mp4");
        fs::write(&video_path, b"dummy mp4").unwrap();

        let covers_dir = dir.join("publish").join("covers");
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

        // All platforms disabled; xiaohongshu has an over-length title (> 20 chars)
        let mut platforms = BTreeMap::new();
        for &p in PublishPlatform::all() {
            let mut spec = default_platform_spec(p, "晚风里的歌", "正常简介", false);
            spec.enabled = false;
            if p == PublishPlatform::Xiaohongshu {
                spec.title = "超".repeat(25);
            }
            platforms.insert(p.as_str().to_string(), spec);
        }

        let manifest = PublishManifest {
            schema_version: PUBLISH_SCHEMA_VERSION.to_string(),
            title: "晚风里的歌".to_string(),
            project_dir: dir.to_string_lossy().into_owned(),
            video: PublishVideoInfo {
                path: video_path.to_string_lossy().into_owned(),
                width: 1080,
                height: 1920,
                duration_sec: 120.0,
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
        let manifest_path = dir.join("publish").join("publish.json");
        let original_json = serde_json::to_string_pretty(&manifest).unwrap();
        fs::write(&manifest_path, &original_json).unwrap();

        // 1. Unknown platform typo ("duoyin") must fail BEFORE mutating publish.json
        let mut overrides = BTreeMap::new();
        overrides.insert("douyin".to_string(), serde_json::json!({ "title": "不应被写入" }));
        let err_typo = execute_publish(&ExecutePublishOptions {
            manifest_path: manifest_path.clone(),
            plugin_id: Some("must-never-run".to_string()),
            platforms: vec!["duoyin".to_string()],
            platform_overrides: Some(overrides),
            chrome_profile: None,
            skip_check: false,
        })
        .expect_err("unknown platform typo must fail");
        assert!(
            err_typo.contains("unknown platform 'duoyin'"),
            "unexpected typo error: {err_typo}"
        );
        assert_eq!(
            fs::read_to_string(&manifest_path).unwrap(),
            original_json,
            "publish.json must remain untouched when unknown platform is rejected"
        );

        // 2. Empty target_platforms (all disabled and no explicit platforms) must fail fast
        let err_empty = execute_publish(&ExecutePublishOptions {
            manifest_path: manifest_path.clone(),
            plugin_id: Some("must-never-run".to_string()),
            platforms: Vec::new(),
            platform_overrides: None,
            chrome_profile: None,
            skip_check: false,
        })
        .expect_err("empty target_platforms must fail fast");
        assert!(
            err_empty.contains("no target platforms") && !err_empty.contains("must-never-run"),
            "expected empty target_platforms fail-fast, got: {err_empty}"
        );

        // 3. Targeting disabled xiaohongshu with invalid >20-char title must fail compliance
        let err_disabled = execute_publish(&ExecutePublishOptions {
            manifest_path: manifest_path.clone(),
            plugin_id: Some("must-never-run".to_string()),
            platforms: vec!["xiaohongshu".to_string()],
            platform_overrides: None,
            chrome_profile: None,
            skip_check: false,
        })
        .expect_err("targeting disabled platform with invalid copy must fail compliance");
        assert!(
            err_disabled.contains("xiaohongshu")
                && err_disabled.contains("20")
                && !err_disabled.contains("must-never-run"),
            "expected compliance rejection for targeted disabled platform, got: {err_disabled}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compose_styled_cover_16x9_renders_dark_and_cream_horizontal_posters() {
        let hero: RgbaImage =
            ImageBuffer::from_fn(1280, 720, |_x, _y| Rgba([40, 120, 200, 255]));
        let mut params = BTreeMap::new();
        params.insert("title".to_string(), json!("再吃俺老孙一棒"));
        params.insert("subtitle".to_string(), json!("你是大圣，定会归来"));
        params.insert("seal_text".to_string(), json!("低速滑行"));

        let dark_brand = HorizontalCoverBrand {
            preset: Some("dark".to_string()),
            params: params.clone(),
        };
        let dark_out = compose_styled_cover_16x9(&hero, &dark_brand).expect("dark horizontal cover");
        assert_eq!(dark_out.dimensions(), (1920, 1080));
        // Top hero pixel stays close to original blue hero color (unobstructed).
        let top_px = dark_out.get_pixel(960, 120);
        assert!(top_px[2] > 170 && top_px[0] < 70, "unexpected top pixel: {top_px:?}");
        // Bottom edge is darkened by obsidian gradient.
        let bot_px = dark_out.get_pixel(40, 1070);
        assert!(bot_px[2] < 40, "bottom edge should be darkened: {bot_px:?}");

        let cream_brand = HorizontalCoverBrand {
            preset: Some("cream".to_string()),
            params,
        };
        let cream_out =
            compose_styled_cover_16x9(&hero, &cream_brand).expect("cream horizontal cover");
        assert_eq!(cream_out.dimensions(), (1920, 1080));
        // Artwork window center keeps original hero blue.
        let win_px = cream_out.get_pixel(960, 400);
        assert!(win_px[2] > 170 && win_px[0] < 70, "unexpected cream window pixel: {win_px:?}");
        // Bottom cream bar is warm cream (#FAF6EE).
        let bar_px = cream_out.get_pixel(40, 1040);
        assert!(
            bar_px[0] > 235 && bar_px[1] > 230 && bar_px[2] > 220,
            "expected cream matte bar pixel, got {bar_px:?}"
        );
    }
}
