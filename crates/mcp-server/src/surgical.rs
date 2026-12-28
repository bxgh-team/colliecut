//! Surgical timestamp inspection, strongly-typed clip patching, and live-GUI focus handoff.
//!
//! Enables AI agents and users to target an exact second on an existing timeline
//! (`inspect_at(139.0)` -> `patch_clip(...)`) without re-compiling or re-synthesizing unaffected
//! beats, and signals any watching CollieCut GUI window to seek straight to the modified moment.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use media_engine::svg_templates::materialize_template_svg;
use project_model::keyframes::{ClipKeyframes, EasingKind};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{
    AssetId, AudioEnhance, AudioEqPreset, BlendMode, ClipId, ClipKind, DelogoMode, DelogoRegion,
    FitMode, MediaAsset, MediaKind, Project, SubtitleStylePreset, TextLayoutMode, TextSubLine,
    TrackKind, Transition, TransitionKind, ZoomMode, ZoomMove, active_caption_at,
    join_spoken_tokens,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn us_to_s(us: Micros) -> f64 {
    ((us as f64) / (MICROS_PER_SEC as f64) * 1000.0).round() / 1000.0
}

fn s_to_us(s: f64) -> Micros {
    (s.max(0.0) * (MICROS_PER_SEC as f64)).round() as Micros
}

/// Sidecar focus instruction written alongside a `.ccut.json` file so a running
/// `colliecut --watch` review window automatically jumps its playhead to the edited moment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchFocusSignal {
    pub seek_us: Micros,
    pub updated_ms: u128,
    #[serde(default)]
    pub note: String,
}

/// Returns the sidecar focus file path (`<project>.focus.json`) for a `.ccut.json` project path.
pub fn focus_sidecar_path(project_path: &Path) -> PathBuf {
    let mut os = project_path.as_os_str().to_os_string();
    os.push(".focus.json");
    PathBuf::from(os)
}

/// Atomically writes a [`WatchFocusSignal`] sidecar next to `project_path`.
pub fn write_focus_sidecar(project_path: &Path, seek_us: Micros, note: &str) -> Result<PathBuf, String> {
    let path = focus_sidecar_path(project_path);
    let updated_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let sig = WatchFocusSignal {
        seek_us: seek_us.max(0),
        updated_ms,
        note: note.to_string(),
    };
    let text = serde_json::to_string_pretty(&sig)
        .map_err(|e| format!("failed to serialize focus sidecar: {e}"))?;
    std::fs::write(&path, text)
        .map_err(|e| format!("failed to write focus sidecar '{}': {e}", path.display()))?;
    Ok(path)
}

/// Reads a [`WatchFocusSignal`] sidecar if present and valid.
pub fn read_focus_sidecar(project_path: &Path) -> Option<WatchFocusSignal> {
    let path = focus_sidecar_path(project_path);
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Formats a track label (`V1`, `V2`, `A1`, `A2`, ...) for a track ID.
pub fn track_label_for_id(project: &Project, track_id: &project_model::TrackId) -> Option<(String, bool, bool)> {
    if let Some((idx, t)) = project
        .video_tracks
        .iter()
        .enumerate()
        .find(|(_, t)| t.id == *track_id)
    {
        return Some((format!("V{}", idx + 1), t.muted, t.hidden));
    }
    if let Some((idx, t)) = project
        .text_tracks
        .iter()
        .enumerate()
        .find(|(_, t)| t.id == *track_id)
    {
        return Some((format!("T{}", idx + 1), t.muted, t.hidden));
    }
    if let Some((idx, t)) = project
        .audio_tracks
        .iter()
        .enumerate()
        .find(|(_, t)| t.id == *track_id)
    {
        return Some((format!("A{}", idx + 1), t.muted, t.hidden));
    }
    None
}

/// Inspects every active clip, chapter marker, and caption at `time_s` on `project`.
pub fn inspect_project_at(project: &Project, time_s: f64) -> Value {
    let dur_us = project.duration_us().max(0);
    let time_us = s_to_us(time_s).clamp(0, dur_us);
    let fps_f = if project.fps.den > 0 {
        f64::from(project.fps.num) / f64::from(project.fps.den)
    } else {
        30.0
    };
    let frame_index = ((time_us as f64 / MICROS_PER_SEC as f64) * fps_f).round() as u64;

    // Enclosing chapter marker
    let mut sorted_markers = project.markers.clone();
    sorted_markers.sort_by_key(|m| m.time_us);
    let mut active_marker = Value::Null;
    for (i, m) in sorted_markers.iter().enumerate() {
        if m.time_us <= time_us {
            let next_s = sorted_markers.get(i + 1).map(|nm| us_to_s(nm.time_us));
            active_marker = json!({
                "name": m.name,
                "start_s": us_to_s(m.time_us),
                "next_marker_s": next_s,
            });
        }
    }

    // Active karaoke caption
    let active_caption = active_caption_at(project, time_us).map(|ac| {
        let active_word = ac.lit_word.and_then(|wi| ac.words.get(wi)).cloned();
        let text = join_spoken_tokens(ac.words.iter().map(String::as_str));
        json!({
            "text": text,
            "active_word": active_word,
            "lit_word_index": ac.lit_word,
        })
    });

    // Active clips covering `time_us`
    let mut clips_json = Vec::new();
    for clip in &project.clips {
        let end_us = clip.end_us();
        let covers = clip.start_us <= time_us
            && (time_us < end_us || (time_us == dur_us && end_us == dur_us && clip.duration_us > 0));
        if !covers {
            continue;
        }
        let (track_label, track_muted, track_hidden) = track_label_for_id(project, &clip.track_id)
            .unwrap_or_else(|| ("?".to_string(), false, false));
        let asset = clip.asset_id.as_ref().and_then(|aid| project.asset(aid));
        let offset_us = time_us.saturating_sub(clip.start_us);
        let src_time_us = clip.source_start_us.saturating_add(
            ((offset_us as f64) * clip.clamped_speed()).round() as Micros,
        );
        let tr = clip.transform.unwrap_or_default();
        let fx = clip.effects.unwrap_or_default();
        let kind_str = match clip.kind {
            ClipKind::Video => "video",
            ClipKind::Audio => "audio",
            ClipKind::Image => "image",
            ClipKind::Solid => "solid",
            ClipKind::Text => "text",
        };
        clips_json.push(json!({
            "clip_id": clip.id.as_str(),
            "track": track_label,
            "track_muted": track_muted,
            "track_hidden": track_hidden,
            "kind": kind_str,
            "name": project.clip_name(clip),
            "asset_path": asset.map(|a| a.path.as_str()),
            "asset_width": asset.map(|a| a.width),
            "asset_height": asset.map(|a| a.height),
            "start_s": us_to_s(clip.start_us),
            "end_s": us_to_s(end_us),
            "duration_s": us_to_s(clip.duration_us),
            "source_start_s": us_to_s(clip.source_start_us),
            "source_time_s": us_to_s(src_time_us),
            "speed": clip.speed,
            "preserve_pitch": clip.preserve_pitch,
            "gain_db": clip.gain_db,
            "audio_enhance": clip.audio_enhance,
            "captioned": clip.captioned,
            "transform": {
                "scale": tr.scale,
                "x": tr.x,
                "y": tr.y,
                "has_zoom": tr.zoom.is_some(),
            },
            "effects": {
                "fit_mode": fx.fit_mode.as_str(),
                "blend_mode": fx.blend_mode.as_str(),
                "blur_radius": fx.blur_radius,
                "corner_radius": fx.corner_radius,
                "vignette": fx.vignette,
                "film_grain": fx.film_grain,
                "rotation_deg": fx.rotation_deg,
                "delogo_count": fx.all_delogos().len(),
            },
            "transition_in": clip.transition_in.map(|t| json!({
                "kind": format!("{:?}", t.kind),
                "duration_s": us_to_s(t.duration_us),
            })),
            "svg_template": clip.svg_template,
        }));
    }

    json!({
        "time_s": us_to_s(time_us),
        "time_us": time_us,
        "frame_index": frame_index,
        "duration_s": us_to_s(dur_us),
        "canvas": {
            "width": project.width,
            "height": project.height,
            "fps": (fps_f * 1000.0).round() / 1000.0,
        },
        "active_marker": active_marker,
        "active_caption": active_caption,
        "clips": clips_json,
    })
}

/// Declarative Voice Cleanup & 3-band EQ specification shared by Storyboard, Surgical Patch,
/// and MCP tools. Accepts either a preset string (`"off"`, `"clear_voice"`, `"warm_podcast"`,
/// `"background_music"`) or a structured object `{ enabled?, preset?, highpass_hz?, noise_gate_db?,
/// low_db?, mid_db?, high_db? }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AudioEnhanceSpec {
    Preset(String),
    Custom {
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default, alias = "eq_preset")]
        preset: Option<String>,
        #[serde(default)]
        highpass_hz: Option<f32>,
        #[serde(default)]
        noise_gate_db: Option<f32>,
        #[serde(default)]
        low_db: Option<f32>,
        #[serde(default)]
        mid_db: Option<f32>,
        #[serde(default)]
        high_db: Option<f32>,
    },
}

impl AudioEnhanceSpec {
    /// Resolves this spec against `base` (either `AudioEnhance::default()` for new clips or the
    /// clip's existing `AudioEnhance` for surgical patches), validating preset names and clamping
    /// numeric DSP parameters to safe model bounds.
    pub fn resolve(&self, base: AudioEnhance) -> Result<AudioEnhance, String> {
        match self {
            Self::Preset(raw) => {
                let preset = AudioEqPreset::from_str_loose(raw).ok_or_else(|| {
                    format!(
                        "unknown audio_enhance preset '{raw}' (use off, clear_voice, warm_podcast, or background_music)"
                    )
                })?;
                Ok(preset.to_enhance().sanitized())
            }
            Self::Custom {
                enabled,
                preset,
                highpass_hz,
                noise_gate_db,
                low_db,
                mid_db,
                high_db,
            } => {
                if *enabled == Some(false) {
                    return Ok(AudioEnhance::default());
                }
                let mut out = if let Some(p) = preset {
                    AudioEqPreset::from_str_loose(p)
                        .ok_or_else(|| {
                            format!(
                                "unknown audio_enhance preset '{p}' (use off, clear_voice, warm_podcast, or background_music)"
                            )
                        })?
                        .to_enhance()
                } else {
                    base
                };
                if let Some(v) = highpass_hz {
                    if !v.is_finite() {
                        return Err("audio_enhance.highpass_hz must be finite".to_string());
                    }
                    out.highpass_hz = *v;
                }
                if let Some(v) = noise_gate_db {
                    if !v.is_finite() {
                        return Err("audio_enhance.noise_gate_db must be finite".to_string());
                    }
                    out.noise_gate_db = *v;
                }
                if let Some(v) = low_db {
                    if !v.is_finite() {
                        return Err("audio_enhance.low_db must be finite".to_string());
                    }
                    out.low_db = *v;
                }
                if let Some(v) = mid_db {
                    if !v.is_finite() {
                        return Err("audio_enhance.mid_db must be finite".to_string());
                    }
                    out.mid_db = *v;
                }
                if let Some(v) = high_db {
                    if !v.is_finite() {
                        return Err("audio_enhance.high_db must be finite".to_string());
                    }
                    out.high_db = *v;
                }
                Ok(out.sanitized())
            }
        }
    }
}

/// Optional Delogo box inside a [`ClipPatchSpec`].
#[derive(Debug, Clone, Deserialize)]
pub struct PatchDelogoSpec {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default = "default_feather")]
    pub feather: f32,
    #[serde(default)]
    pub mode: Option<DelogoMode>,
}

fn default_feather() -> f32 {
    0.016
}

/// Strongly-typed surgical patch targeting a single clip by `clip_id` or `(time_s, track)`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClipPatchSpec {
    #[serde(default)]
    pub clip_id: Option<String>,
    /// Alternative selector: find the clip covering `time_s` on `track` (defaults to `V1`).
    #[serde(default)]
    pub time_s: Option<f64>,
    #[serde(default)]
    pub track: Option<String>,
    #[serde(default)]
    pub scale: Option<f32>,
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    /// `"in"`, `"out"`, `"in_out"`, or `"none"`.
    #[serde(default)]
    pub zoom: Option<String>,
    /// `"fit"`, `"fill"`, or `"contain_blurred_bg"`.
    #[serde(default)]
    pub fit_mode: Option<String>,
    /// `"normal"`, `"multiply"`, `"screen"`, or `"add"`.
    #[serde(default)]
    pub blend_mode: Option<String>,
    #[serde(default)]
    pub blur_radius: Option<f32>,
    #[serde(default)]
    pub corner_radius: Option<f32>,
    #[serde(default)]
    pub vignette: Option<f32>,
    #[serde(default)]
    pub film_grain: Option<f32>,
    #[serde(default)]
    pub bloom: Option<f32>,
    #[serde(default)]
    pub chromatic_aberration: Option<f32>,
    #[serde(default)]
    pub glitch: Option<f32>,
    #[serde(default)]
    pub light_leak: Option<f32>,
    #[serde(default)]
    pub camera_shake: Option<f32>,
    #[serde(default)]
    pub vhs: Option<f32>,
    #[serde(default)]
    pub text_animation: Option<String>,
    #[serde(default)]
    pub rotation_deg: Option<f32>,
    #[serde(default)]
    pub source_start_s: Option<f64>,
    #[serde(default)]
    pub start_s: Option<f64>,
    #[serde(default)]
    pub duration_s: Option<f64>,
    #[serde(default)]
    pub speed: Option<f32>,
    #[serde(default)]
    pub preserve_pitch: Option<bool>,
    #[serde(default)]
    pub gain_db: Option<f32>,
    #[serde(default)]
    pub audio_enhance: Option<AudioEnhanceSpec>,
    #[serde(default)]
    pub fade_in_s: Option<f64>,
    #[serde(default)]
    pub fade_out_s: Option<f64>,
    #[serde(default)]
    pub captioned: Option<bool>,
    #[serde(default)]
    pub opacity: Option<f32>,
    /// `"dissolve"`, `"whip_pan"`, `"zoom_blur"`, or `"none"`.
    #[serde(default)]
    pub transition_in: Option<String>,
    #[serde(default)]
    pub transition_duration_s: Option<f64>,
    #[serde(default)]
    pub delogos: Option<Vec<PatchDelogoSpec>>,
    /// Optional SVG template preset override (e.g. `"cream"`, `"dark"`, `"paper_prologue"`, `"cinema_scrim"`).
    #[serde(default)]
    pub template_preset: Option<String>,
    /// Optional partial parameter map merged into `clip.svg_template.params` before regenerating `.svg`.
    #[serde(default)]
    pub template_params: Option<BTreeMap<String, Value>>,
    /// Styled subtitle / text clip fields for surgical patching on `T1..Tn` clips.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub sub_text: Option<String>,
    #[serde(default)]
    pub manual_override: Option<bool>,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub sub_font: Option<String>,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub sub_size: Option<f32>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub sub_color: Option<String>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub shadow_opacity: Option<f32>,
    #[serde(default)]
    pub letter_spacing: Option<f32>,
    #[serde(default)]
    pub stroke_color: Option<String>,
    #[serde(default)]
    pub stroke_width: Option<f32>,
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub column_gap: Option<f32>,
    #[serde(default)]
    pub sub_gap: Option<f32>,
    #[serde(default)]
    pub style_preset: Option<String>,
    #[serde(default)]
    pub bg_band: Option<crate::storyboard::StoryboardBgBandSpec>,
    #[serde(default)]
    pub clear_bg_band: Option<bool>,
    #[serde(default)]
    pub note: Option<String>,
}

/// Summary returned after applying [`apply_clip_patch`].
#[derive(Debug, Clone, Serialize)]
pub struct ClipPatchResult {
    pub clip_id: String,
    pub track: String,
    pub start_s: f64,
    pub end_s: f64,
    pub seek_s: f64,
    pub seek_us: Micros,
    pub updated_fields: Vec<String>,
}

pub(crate) fn resolve_target_clip_id(project: &Project, patch: &ClipPatchSpec) -> Result<ClipId, String> {
    if let Some(ref cid) = patch.clip_id
        && !cid.trim().is_empty()
    {
        let id = ClipId::from(cid.trim());
        if project.clip(&id).is_some() {
            return Ok(id);
        }
        return Err(format!("clip_id '{}' not found in project", cid.trim()));
    }

    let Some(time_s) = patch.time_s else {
        return Err("patch_clip requires either 'clip_id' or 'time_s'".to_string());
    };
    let time_us = s_to_us(time_s);

    let desired_track_id = if let Some(ref raw_tr) = patch.track {
        let up = raw_tr.trim().to_ascii_uppercase();
        let (kind, idx_str) = if let Some(rest) = up.strip_prefix('V') {
            (TrackKind::Video, rest)
        } else if let Some(rest) = up.strip_prefix('A') {
            (TrackKind::Audio, rest)
        } else if let Some(rest) = up.strip_prefix('T') {
            (TrackKind::Text, rest)
        } else {
            return Err(format!(
                "invalid track selector '{raw_tr}' (use V1, T1, A1, ...)"
            ));
        };
        let idx1: usize = idx_str
            .parse()
            .map_err(|_| format!("invalid track index in '{raw_tr}'"))?;
        if idx1 == 0 {
            return Err(format!("track index must be >= 1 in '{raw_tr}'"));
        }
        let tracks = project.tracks(kind);
        tracks
            .get(idx1 - 1)
            .map(|t| t.id.clone())
            .ok_or_else(|| format!("track '{raw_tr}' does not exist"))?
    } else {
        project
            .video_tracks
            .first()
            .map(|t| t.id.clone())
            .ok_or_else(|| "project has no video tracks".to_string())?
    };

    project
        .clips
        .iter()
        .find(|c| c.track_id == desired_track_id && c.start_us <= time_us && time_us < c.end_us())
        .map(|c| c.id.clone())
        .ok_or_else(|| {
            format!(
                "no clip found on {} at {:.3}s",
                patch.track.as_deref().unwrap_or("V1"),
                time_s
            )
        })
}

const DEFAULT_TEMPLATE_IMAGE_DURATION_US: Micros = 5 * MICROS_PER_SEC;
const DEFAULT_TEMPLATE_MEDIA_FPS: FrameRate = FrameRate { num: 30, den: 1 };

/// Registers or reuses a [`MediaAsset`] in `project.assets` for a materialized `.svg` template file.
pub fn register_or_reuse_svg_template_asset(
    project: &mut Project,
    svg_path: &Path,
    width: u32,
    height: u32,
) -> AssetId {
    let target_canon = svg_path
        .canonicalize()
        .unwrap_or_else(|_| svg_path.to_path_buf());
    if let Some(existing) = project.assets.iter().find(|a| {
        let ap = Path::new(&a.path);
        ap == svg_path
            || ap == target_canon
            || ap
                .canonicalize()
                .map(|c| c == target_canon)
                .unwrap_or(false)
    }) {
        return existing.id.clone();
    }

    let name = svg_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "template.svg".to_string());
    let w = if width > 0 { width } else { project.width.max(1) };
    let h = if height > 0 { height } else { project.height.max(1) };
    let fps = if project.fps.num > 0 && project.fps.den > 0 {
        project.fps
    } else {
        DEFAULT_TEMPLATE_MEDIA_FPS
    };
    let asset = MediaAsset {
        id: AssetId::new(),
        path: svg_path.to_string_lossy().into_owned(),
        relative_path: None,
        name,
        kind: MediaKind::Image,
        duration_us: DEFAULT_TEMPLATE_IMAGE_DURATION_US,
        width: w,
        height: h,
        fps,
        has_audio: false,
    };
    let id = asset.id.clone();
    project.assets.push(asset);
    id
}

/// Updates an existing parametric SVG template clip in `project` by merging `preset` and
/// `params_patch`, materializing a fresh content-hashed `.svg` file into `cards_dir`
/// (guaranteeing cache invalidation across GPU compositor & Smart Render), registering/reusing
/// its [`MediaAsset`], and updating `clip.asset_id` + `clip.svg_template`.
pub fn apply_template_update_to_project(
    project: &mut Project,
    clip_id: &ClipId,
    preset: Option<String>,
    params_patch: Option<&BTreeMap<String, Value>>,
    cards_dir: &Path,
    project_dir: Option<&Path>,
) -> Result<(PathBuf, Vec<String>), String> {
    let existing_binding = {
        let clip = project
            .clip(clip_id)
            .ok_or_else(|| format!("clip '{}' not found in project", clip_id.as_str()))?;
        clip.svg_template.clone().ok_or_else(|| {
            format!(
                "clip '{}' is not a parametric SVG template clip (missing svg_template binding)",
                clip_id.as_str()
            )
        })?
    };

    let mut updated_binding = existing_binding;
    if let Some(p) = preset {
        let trimmed = p.trim();
        updated_binding.preset = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    if let Some(patch_map) = params_patch {
        for (k, v) in patch_map {
            if v.is_null() {
                updated_binding.params.remove(k);
            } else {
                updated_binding.params.insert(k.clone(), v.clone());
            }
        }
    }
    if updated_binding.width == 0 {
        updated_binding.width = project.width;
    }
    if updated_binding.height == 0 {
        updated_binding.height = project.height;
    }

    let (svg_path, warnings) =
        materialize_template_svg(&updated_binding, cards_dir, project_dir).map_err(|e| {
            format!(
                "failed to render SVG template '{}': {e}",
                updated_binding.template
            )
        })?;

    let asset_id = register_or_reuse_svg_template_asset(
        project,
        &svg_path,
        updated_binding.width,
        updated_binding.height,
    );

    let clip = project
        .clip_mut(clip_id)
        .ok_or_else(|| format!("clip '{}' disappeared", clip_id.as_str()))?;
    clip.asset_id = Some(asset_id);
    clip.svg_template = Some(updated_binding);

    Ok((svg_path, warnings))
}

/// Returns the effective base [`AudioEnhance`] for resolving a partial [`AudioEnhanceSpec`] on
/// `clip_id`. When targeting a `Video` clip whose own `audio_enhance` is still identity (default),
/// seeds from any linked `Audio` partner with a non-identity `audio_enhance` so prior edits
/// applied directly to `A1` (via GUI Inspector, `set_audio`, or `patch_clip`) are preserved
/// instead of clobbered by a partial tweak on `V1`.
pub(crate) fn effective_audio_enhance_base(project: &Project, clip_id: &ClipId) -> AudioEnhance {
    let Some(clip) = project.clip(clip_id) else {
        return AudioEnhance::default();
    };
    if !clip.audio_enhance.is_identity() {
        return clip.audio_enhance;
    }
    if clip.kind == ClipKind::Video
        && let Some(link) = clip.link_id.as_ref()
        && let Some(audio_partner) = project.clips.iter().find(|c| {
            c.id != *clip_id
                && c.kind == ClipKind::Audio
                && c.link_id.as_ref() == Some(link)
                && !c.audio_enhance.is_identity()
        })
    {
        return audio_partner.audio_enhance;
    }
    clip.audio_enhance
}

/// Applies a strongly-typed partial [`ClipPatchSpec`] to a single clip in `project`.
pub fn apply_clip_patch(
    project: &mut Project,
    patch: &ClipPatchSpec,
) -> Result<ClipPatchResult, String> {
    apply_clip_patch_with_context(project, patch, None, None)
}

/// Applies a strongly-typed partial [`ClipPatchSpec`] to a single clip in `project`, using
/// optional `cards_dir` and `project_dir` when regenerating parametric SVG templates.
pub fn apply_clip_patch_with_context(
    project: &mut Project,
    patch: &ClipPatchSpec,
    cards_dir: Option<&Path>,
    project_dir: Option<&Path>,
) -> Result<ClipPatchResult, String> {
    let cid = resolve_target_clip_id(project, patch)?;
    let (target_track_id, orig_duration_us, is_template_clip) = {
        let clip = project
            .clip(&cid)
            .ok_or_else(|| format!("clip '{}' not found in project", cid.as_str()))?;
        (
            clip.track_id.clone(),
            clip.duration_us,
            clip.svg_template.is_some(),
        )
    };
    if project.is_track_locked(&target_track_id) {
        let label = track_label_for_id(project, &target_track_id)
            .map(|(l, _, _)| l)
            .unwrap_or_else(|| target_track_id.as_str().to_string());
        return Err(format!("track '{label}' is locked"));
    }

    let has_template_patch = patch.template_preset.is_some() || patch.template_params.is_some();
    if has_template_patch && !is_template_clip {
        return Err(format!(
            "clip '{}' is not a parametric SVG template clip (missing svg_template binding)",
            cid.as_str()
        ));
    }

    // Pre-validate all enum/spec fields BEFORE mutating `&mut Project` so callers never observe
    // partial mutations on `Err`.
    let base_audio_enhance = effective_audio_enhance_base(project, &cid);
    let resolved_audio_enhance = match patch.audio_enhance {
        Some(ref ae_spec) => Some(ae_spec.resolve(base_audio_enhance)?),
        None => None,
    };

    let effective_duration_us = patch
        .duration_s
        .map(|dur| s_to_us(dur.max(0.05)))
        .unwrap_or(orig_duration_us);
    let parsed_zoom: Option<Option<ZoomMove>> = match patch.zoom {
        Some(ref zraw) => {
            let dur_s = (effective_duration_us as f64) / (MICROS_PER_SEC as f64);
            let zm = match zraw.trim().to_ascii_lowercase().as_str() {
                "none" | "off" | "" => None,
                "in" | "zoom_in" => Some(ZoomMove {
                    mode: ZoomMode::ZoomIn,
                    p1: 0.0,
                    p2: (dur_s * 0.25).min(dur_s),
                    p3: dur_s,
                    p4: dur_s,
                    smooth: true,
                }),
                "out" | "zoom_out" => Some(ZoomMove {
                    mode: ZoomMode::ZoomOut,
                    p1: 0.0,
                    p2: (dur_s * 0.25).min(dur_s),
                    p3: dur_s,
                    p4: dur_s,
                    smooth: true,
                }),
                "in_out" | "in-out" => {
                    ZoomMode::from_name("in_out").map(|mode| ZoomMove::starter(mode, dur_s))
                }
                other => {
                    return Err(format!(
                        "unknown zoom mode '{other}' (use in, out, in_out, or none)"
                    ));
                }
            };
            Some(zm)
        }
        None => None,
    };

    let parsed_fit_mode = match patch.fit_mode {
        Some(ref fm) => Some(FitMode::from_str_loose(fm).ok_or_else(|| {
            format!("unknown fit_mode '{fm}' (use fit, fill, or contain_blurred_bg)")
        })?),
        None => None,
    };

    let parsed_blend_mode = match patch.blend_mode {
        Some(ref bm) => Some(BlendMode::from_str_loose(bm).ok_or_else(|| {
            format!("unknown blend_mode '{bm}' (use normal, multiply, screen, or add)")
        })?),
        None => None,
    };

    let parsed_text_animation = match patch.text_animation {
        Some(ref anim_raw) => Some(
            project_model::TextAnimation::from_slug(anim_raw).ok_or_else(|| {
                format!(
                    "unknown text_animation '{anim_raw}' (use none, fade_up, pop_bounce, slide_left, blur_reveal, or zoom_in)"
                )
            })?,
        ),
        None => None,
    };

    let parsed_style_preset = match patch.style_preset {
        Some(ref raw) => Some(SubtitleStylePreset::from_slug(raw).ok_or_else(|| {
            format!(
                "unknown style_preset '{raw}' (use default, retro_poster_1964, bilingual_cinema, or editorial_minimal)"
            )
        })?),
        None => None,
    };

    let parsed_text_layout = match patch.layout {
        Some(ref raw) => Some(TextLayoutMode::from_slug(raw).ok_or_else(|| {
            format!("unknown layout '{raw}' (use centered or split_columns)")
        })?),
        None => None,
    };

    let parsed_text_color = match patch.color {
        Some(ref hex) => Some(
            crate::storyboard::parse_hex_color(hex)
                .ok_or_else(|| format!("invalid color '{hex}'"))?,
        ),
        None => None,
    };

    let parsed_sub_color = match patch.sub_color {
        Some(ref hex) => Some(
            crate::storyboard::parse_hex_color(hex)
                .ok_or_else(|| format!("invalid sub_color '{hex}'"))?,
        ),
        None => None,
    };

    let parsed_stroke_color: Option<Option<project_model::Rgba>> = match patch.stroke_color {
        Some(ref hex) if hex.trim().is_empty() || hex.trim().eq_ignore_ascii_case("none") => {
            Some(None)
        }
        Some(ref hex) => Some(Some(
            crate::storyboard::parse_hex_color(hex)
                .ok_or_else(|| format!("invalid stroke_color '{hex}'"))?,
        )),
        None => None,
    };

    let parsed_bg_band = match patch.bg_band {
        Some(ref bs) => Some(bs.to_model("patch_clip")?),
        None => None,
    };

    let parsed_transition_in: Option<Option<Transition>> = match patch.transition_in {
        Some(ref tr_in) => {
            let dur_us = s_to_us(patch.transition_duration_s.unwrap_or(0.35).clamp(0.05, 3.0));
            let tr_norm = tr_in.trim().to_ascii_lowercase();
            let tr = if matches!(tr_norm.as_str(), "none" | "off" | "") {
                None
            } else if let Some(kind) = TransitionKind::from_slug(&tr_norm) {
                Some(Transition {
                    kind,
                    duration_us: dur_us,
                })
            } else {
                return Err(format!(
                    "unknown transition_in '{tr_in}' (use dissolve, whip_pan, zoom_blur, flash_white, dip_to_black, slide_left, slide_up, glitch_cut, light_leak, circle_reveal, or none)"
                ));
            };
            Some(tr)
        }
        None => None,
    };

    // Perform potentially-fallible SVG template regeneration before mutating scalar fields.
    if has_template_patch {
        let existing_asset_parent = project
            .clip(&cid)
            .and_then(|c| c.asset_id.as_ref())
            .and_then(|aid| project.asset(aid))
            .and_then(|a| Path::new(&a.path).parent().map(Path::to_path_buf))
            .filter(|p| !p.as_os_str().is_empty());

        let eff_cards_dir = cards_dir
            .map(Path::to_path_buf)
            .or_else(|| existing_asset_parent.clone())
            .or_else(|| project_dir.map(|d| d.join("cards")))
            .unwrap_or_else(|| std::env::temp_dir().join("colliecut_svg_templates"));
        let eff_project_dir = project_dir.map(Path::to_path_buf).or_else(|| {
            existing_asset_parent.as_deref().and_then(|p| {
                (p.file_name().and_then(|n| n.to_str()) == Some("cards"))
                    .then(|| p.parent().map(Path::to_path_buf))
                    .flatten()
            })
        });

        apply_template_update_to_project(
            project,
            &cid,
            patch.template_preset.clone(),
            patch.template_params.as_ref(),
            &eff_cards_dir,
            eff_project_dir.as_deref(),
        )?;
    }

    let mut updated = Vec::new();

    let (track_id, start_us, end_us, mirror_audio) = {
        let clip = project
            .clip_mut(&cid)
            .ok_or_else(|| format!("clip '{}' disappeared", cid.as_str()))?;

        if let Some(ss) = patch.source_start_s {
            clip.source_start_us = s_to_us(ss);
            updated.push("source_start_s".to_string());
        }
        if let Some(st) = patch.start_s {
            clip.start_us = s_to_us(st);
            updated.push("start_s".to_string());
        }
        if let Some(dur) = patch.duration_s {
            clip.duration_us = s_to_us(dur.max(0.05));
            updated.push("duration_s".to_string());
        }
        if let Some(sp) = patch.speed {
            clip.speed = f64::from(sp).clamp(0.1, 8.0);
            updated.push("speed".to_string());
        }
        if let Some(pp) = patch.preserve_pitch {
            clip.preserve_pitch = pp;
            updated.push("preserve_pitch".to_string());
        }
        if let Some(g) = patch.gain_db {
            clip.gain_db = g.clamp(-60.0, 12.0);
            updated.push("gain_db".to_string());
        }
        if let Some(resolved) = resolved_audio_enhance {
            clip.audio_enhance = resolved;
            updated.push("audio_enhance".to_string());
        }
        if let Some(fi) = patch.fade_in_s {
            clip.fade_in_us = s_to_us(fi);
            updated.push("fade_in_s".to_string());
        }
        if let Some(fo) = patch.fade_out_s {
            clip.fade_out_us = s_to_us(fo);
            updated.push("fade_out_s".to_string());
        }
        clip.clamp_fades();

        if let Some(cap) = patch.captioned {
            clip.captioned = cap;
            updated.push("captioned".to_string());
        }

        if clip.kind == ClipKind::Text {
            if let Some(preset) = parsed_style_preset {
                clip.text.apply_preset(preset);
                updated.push("style_preset".to_string());
            }
            if let Some(x) = patch.x {
                clip.text.x = x.clamp(0.0, 1.0);
                updated.push("x".to_string());
            }
            if let Some(y) = patch.y {
                clip.text.y = y.clamp(0.0, 1.0);
                updated.push("y".to_string());
            }
            if let Some(ref txt) = patch.text {
                clip.text.text = txt.clone();
                updated.push("text".to_string());
            }
            if let Some(ref f) = patch.font {
                clip.text.font_name = f.trim().to_string();
                updated.push("font".to_string());
            }
            if let Some(sz) = patch.size {
                clip.text.size = sz.clamp(12.0, 240.0);
                updated.push("size".to_string());
            }
            if let Some(col) = parsed_text_color {
                clip.text.color = col;
                updated.push("color".to_string());
            }
            if let Some(b) = patch.bold {
                clip.text.bold = b;
                updated.push("bold".to_string());
            }
            if let Some(sh) = patch.shadow_opacity {
                clip.text.shadow_opacity = sh.clamp(0.0, 1.0);
                updated.push("shadow_opacity".to_string());
            }
            if let Some(ls) = patch.letter_spacing {
                clip.text.letter_spacing = ls.clamp(-8.0, 48.0);
                updated.push("letter_spacing".to_string());
            }
            if let Some(sc) = parsed_stroke_color {
                clip.text.stroke_color = sc;
                updated.push("stroke_color".to_string());
            }
            if let Some(sw) = patch.stroke_width {
                clip.text.stroke_width = sw.clamp(0.0, 16.0);
                updated.push("stroke_width".to_string());
            }
            if let Some(lay) = parsed_text_layout {
                clip.text.layout = lay;
                updated.push("layout".to_string());
            }
            if let Some(cg) = patch.column_gap {
                clip.text.column_gap = cg.clamp(0.0, 240.0);
                updated.push("column_gap".to_string());
            }
            if patch.clear_bg_band == Some(true) {
                clip.text.bg_band = None;
                updated.push("bg_band".to_string());
            } else if let Some(ref band) = parsed_bg_band {
                clip.text.bg_band = Some(band.clone());
                updated.push("bg_band".to_string());
            }
            if patch.sub_text.is_some()
                || patch.sub_font.is_some()
                || patch.sub_size.is_some()
                || parsed_sub_color.is_some()
                || patch.sub_gap.is_some()
                || patch.manual_override.is_some()
            {
                let sub = clip.text.sub_line.get_or_insert_with(TextSubLine::default);
                if let Some(ref st) = patch.sub_text {
                    sub.text = st.clone();
                    sub.manual_override = patch.manual_override.unwrap_or(true);
                    updated.push("sub_text".to_string());
                } else if let Some(mo) = patch.manual_override {
                    sub.manual_override = mo;
                    updated.push("manual_override".to_string());
                }
                if let Some(ref sf) = patch.sub_font {
                    sub.font_name = sf.trim().to_string();
                    updated.push("sub_font".to_string());
                }
                if let Some(ssz) = patch.sub_size {
                    sub.size = ssz.clamp(10.0, 160.0);
                    updated.push("sub_size".to_string());
                }
                if let Some(scol) = parsed_sub_color {
                    sub.color = scol;
                    updated.push("sub_color".to_string());
                }
                if let Some(sg) = patch.sub_gap {
                    sub.gap = sg.clamp(0.0, 120.0);
                    updated.push("sub_gap".to_string());
                }
            }
        } else if patch.scale.is_some()
            || patch.x.is_some()
            || patch.y.is_some()
            || parsed_zoom.is_some()
        {
            let mut tr = clip.transform.unwrap_or_default();
            if let Some(sc) = patch.scale {
                tr.scale = sc.clamp(0.05, 8.0);
                updated.push("scale".to_string());
            }
            if let Some(x) = patch.x {
                tr.x = x.clamp(-2.0, 2.0);
                updated.push("x".to_string());
            }
            if let Some(y) = patch.y {
                tr.y = y.clamp(-2.0, 2.0);
                updated.push("y".to_string());
            }
            if let Some(zm) = parsed_zoom {
                tr.zoom = zm;
                updated.push("zoom".to_string());
            }
            clip.transform = if tr.is_identity() && tr.zoom.is_none() {
                None
            } else {
                Some(tr)
            };
        }

        if parsed_fit_mode.is_some()
            || parsed_blend_mode.is_some()
            || patch.blur_radius.is_some()
            || patch.corner_radius.is_some()
            || patch.vignette.is_some()
            || patch.film_grain.is_some()
            || patch.bloom.is_some()
            || patch.chromatic_aberration.is_some()
            || patch.glitch.is_some()
            || patch.light_leak.is_some()
            || patch.camera_shake.is_some()
            || patch.vhs.is_some()
            || patch.rotation_deg.is_some()
            || patch.delogos.is_some()
        {
            let mut fx = clip.effects.unwrap_or_default();
            if let Some(parsed) = parsed_fit_mode {
                fx.fit_mode = parsed;
                updated.push("fit_mode".to_string());
            }
            if let Some(parsed) = parsed_blend_mode {
                fx.blend_mode = parsed;
                updated.push("blend_mode".to_string());
            }
            if let Some(br) = patch.blur_radius {
                fx.blur_radius = br.clamp(0.0, 1.0);
                updated.push("blur_radius".to_string());
            }
            if let Some(cr) = patch.corner_radius {
                fx.corner_radius = cr.clamp(0.0, 0.5);
                updated.push("corner_radius".to_string());
            }
            if let Some(v) = patch.vignette {
                fx.vignette = v.clamp(0.0, 1.0);
                updated.push("vignette".to_string());
            }
            if let Some(fg) = patch.film_grain {
                fx.film_grain = fg.clamp(0.0, 1.0);
                updated.push("film_grain".to_string());
            }
            if let Some(v) = patch.bloom {
                fx.bloom = v.clamp(0.0, 1.0);
                updated.push("bloom".to_string());
            }
            if let Some(v) = patch.chromatic_aberration {
                fx.chromatic_aberration = v.clamp(0.0, 1.0);
                updated.push("chromatic_aberration".to_string());
            }
            if let Some(v) = patch.glitch {
                fx.glitch = v.clamp(0.0, 1.0);
                updated.push("glitch".to_string());
            }
            if let Some(v) = patch.light_leak {
                fx.light_leak = v.clamp(0.0, 1.0);
                updated.push("light_leak".to_string());
            }
            if let Some(v) = patch.camera_shake {
                fx.camera_shake = v.clamp(0.0, 1.0);
                updated.push("camera_shake".to_string());
            }
            if let Some(v) = patch.vhs {
                fx.vhs = v.clamp(0.0, 1.0);
                updated.push("vhs".to_string());
            }
            if let Some(rot) = patch.rotation_deg {
                fx.rotation_deg = rot.clamp(-360.0, 360.0);
                updated.push("rotation_deg".to_string());
            }
            if let Some(ref dls) = patch.delogos {
                let regions: Vec<DelogoRegion> = dls
                    .iter()
                    .take(4)
                    .map(|d| DelogoRegion {
                        x: d.x.clamp(0.0, 0.99),
                        y: d.y.clamp(0.0, 0.99),
                        w: d.w.clamp(0.01, 1.0),
                        h: d.h.clamp(0.01, 1.0),
                        feather: d.feather.clamp(0.0, 0.1),
                        mode: d.mode.unwrap_or(DelogoMode::EdgeInpaint),
                    })
                    .collect();
                fx.set_delogos(&regions);
                updated.push("delogos".to_string());
            }
            clip.effects = if fx.is_identity() { None } else { Some(fx) };
        }

        if let Some(parsed) = parsed_text_animation {
            clip.text.animation = parsed;
            updated.push("text_animation".to_string());
        }

        if let Some(op) = patch.opacity {
            let clamped = op.clamp(0.0, 1.0);
            let kf = clip.keyframes.get_or_insert_with(ClipKeyframes::default);
            kf.opacity.set_point(0, clamped, EasingKind::Linear);
            updated.push("opacity".to_string());
        }

        if let Some(tr) = parsed_transition_in {
            clip.transition_in = tr;
            updated.push("transition_in".to_string());
        }

        let mirror = matches!(clip.kind, ClipKind::Video | ClipKind::Audio)
            .then(|| clip.link_id.clone())
            .flatten()
            .map(|link| (link, clip.kind, patch.preserve_pitch, resolved_audio_enhance));
        (clip.track_id.clone(), clip.start_us, clip.end_us(), mirror)
    };

    if let Some((link, source_kind, mirror_pp, mirror_ae)) = mirror_audio
        && (mirror_pp.is_some() || mirror_ae.is_some())
    {
        let partner_kind = match source_kind {
            ClipKind::Video => ClipKind::Audio,
            ClipKind::Audio => ClipKind::Video,
            _ => unreachable!(),
        };
        let linked_partner_ids: Vec<ClipId> = project
            .clips
            .iter()
            .filter(|c| {
                c.id != cid
                    && c.kind == partner_kind
                    && c.link_id.as_ref() == Some(&link)
                    && !project.is_track_locked(&c.track_id)
            })
            .map(|c| c.id.clone())
            .collect();
        for pid in linked_partner_ids {
            if let Some(pc) = project.clip_mut(&pid) {
                if let Some(pp) = mirror_pp {
                    pc.preserve_pitch = pp;
                }
                if let Some(ae) = mirror_ae {
                    pc.audio_enhance = ae;
                }
            }
        }
    }

    if patch.template_preset.is_some() {
        updated.push("template_preset".to_string());
    }
    if patch.template_params.is_some() {
        updated.push("template_params".to_string());
    }

    let track_label = track_label_for_id(project, &track_id)
        .map(|(l, _, _)| l)
        .unwrap_or_else(|| "?".to_string());
    let seek_us = patch
        .time_s
        .map(s_to_us)
        .unwrap_or(start_us)
        .clamp(start_us, end_us.max(start_us));

    Ok(ClipPatchResult {
        clip_id: cid.as_str().to_string(),
        track: track_label,
        start_s: us_to_s(start_us),
        end_s: us_to_s(end_us),
        seek_s: us_to_s(seek_us),
        seek_us,
        updated_fields: updated,
    })
}

/// Computes the earliest timeline timestamp where two projects differ (for smart watch auto-seek).
pub fn first_changed_clip_start_us(prev: &Project, next: &Project) -> Option<Micros> {
    let prev_map: std::collections::HashMap<&str, &project_model::Clip> = prev
        .clips
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    let mut earliest: Option<Micros> = None;
    for clip in &next.clips {
        let changed = match prev_map.get(clip.id.as_str()) {
            Some(old) => *old != clip,
            None => true,
        };
        if changed {
            earliest = Some(match earliest {
                Some(cur) => cur.min(clip.start_us),
                None => clip.start_us,
            });
        }
    }
    earliest
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::{AssetId, Clip, MarkerTint, MediaAsset, MediaKind, time::FrameRate};

    fn sample_project() -> Project {
        let mut p = Project::new("SurgicalTest");
        let v1 = p.video_tracks[0].id.clone();
        let aid = AssetId::new();
        p.assets.push(MediaAsset {
            id: aid.clone(),
            path: "/tmp/mv.mp4".into(),
            relative_path: None,
            name: "mv.mp4".into(),
            kind: MediaKind::Video,
            duration_us: 30 * MICROS_PER_SEC,
            width: 1920,
            height: 1080,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: true,
        });
        let c1 = Clip::new(v1.clone(), ClipKind::Video, Some(aid.clone()), 0, 10 * MICROS_PER_SEC);
        let c2 = Clip::new(v1, ClipKind::Video, Some(aid), 10 * MICROS_PER_SEC, 10 * MICROS_PER_SEC);
        p.clips.push(c1);
        p.clips.push(c2);
        p.add_marker(0, "Beat 1", MarkerTint::Purple);
        p.add_marker(10 * MICROS_PER_SEC, "Beat 2", MarkerTint::Yellow);
        p
    }

    #[test]
    fn inspect_at_and_patch_clip_by_timestamp_work_surgically() {
        let mut proj = sample_project();
        let snap = inspect_project_at(&proj, 14.5);
        assert_eq!(snap["active_marker"]["name"], "Beat 2");
        let clips = snap["clips"].as_array().unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0]["track"], "V1");
        assert_eq!(clips[0]["source_time_s"], 4.5);

        let before = proj.clone();
        let patch = ClipPatchSpec {
            time_s: Some(14.5),
            track: Some("V1".into()),
            scale: Some(0.94),
            fit_mode: Some("contain_blurred_bg".into()),
            corner_radius: Some(0.04),
            ..Default::default()
        };
        let res = apply_clip_patch(&mut proj, &patch).unwrap();
        assert_eq!(res.track, "V1");
        assert_eq!(res.start_s, 10.0);
        assert!(res.updated_fields.contains(&"scale".to_string()));
        assert!(res.updated_fields.contains(&"fit_mode".to_string()));

        // Auto-diff detects the exact changed clip at t=10.0s!
        assert_eq!(first_changed_clip_start_us(&before, &proj), Some(10 * MICROS_PER_SEC));

        let snap2 = inspect_project_at(&proj, 14.5);
        assert!((snap2["clips"][0]["transform"]["scale"].as_f64().unwrap() - 0.94).abs() < 1e-4);
        assert_eq!(snap2["clips"][0]["effects"]["fit_mode"], "contain_blurred_bg");
    }

    #[test]
    fn surgical_patch_updates_clip_template_params_and_regenerates_svg() {
        use std::collections::BTreeMap;
        use media_engine::svg_templates::materialize_template_svg;
        use project_model::SvgTemplateBinding;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "colliecut_surgical_tpl_{}_{}",
            std::process::id(),
            nanos
        ));
        let cards_dir = dir.join("cards");
        std::fs::create_dir_all(&cards_dir).expect("create cards dir");

        let mut proj = Project::new("SurgicalTemplateTest");
        proj.width = 1080;
        proj.height = 1920;
        let v2 = proj.video_tracks[1].id.clone();

        let mut init_params = BTreeMap::new();
        init_params.insert("title".to_string(), json!("初版标题"));
        init_params.insert("seal_text".to_string(), json!("测试印章"));
        let init_binding = SvgTemplateBinding {
            template: "cinema_frame".to_string(),
            preset: Some("cream".to_string()),
            width: 1080,
            height: 1920,
            params: init_params,
        };
        let (old_svg_path, _) =
            materialize_template_svg(&init_binding, &cards_dir, Some(&dir)).expect("materialize");
        let old_asset_id = AssetId::new();
        proj.assets.push(MediaAsset {
            id: old_asset_id.clone(),
            path: old_svg_path.to_string_lossy().into_owned(),
            relative_path: None,
            name: old_svg_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            kind: MediaKind::Image,
            duration_us: 5 * MICROS_PER_SEC,
            width: 1080,
            height: 1920,
            fps: proj.fps,
            has_audio: false,
        });
        let mut clip = Clip::new(
            v2,
            ClipKind::Image,
            Some(old_asset_id.clone()),
            0,
            10 * MICROS_PER_SEC,
        );
        clip.svg_template = Some(init_binding);
        let clip_id = clip.id.clone();
        proj.clips.push(clip);

        let mut patch_params = BTreeMap::new();
        patch_params.insert("title".to_string(), json!("修订标题"));
        let patch = ClipPatchSpec {
            clip_id: Some(clip_id.as_str().to_string()),
            template_preset: Some("dark".to_string()),
            template_params: Some(patch_params),
            ..Default::default()
        };

        let res = apply_clip_patch(&mut proj, &patch).expect("apply template surgical patch");
        assert!(res.updated_fields.contains(&"template_preset".to_string()));
        assert!(res.updated_fields.contains(&"template_params".to_string()));

        let updated_clip = proj.clip(&clip_id).expect("clip exists");
        let new_asset_id = updated_clip.asset_id.clone().expect("asset_id set");
        assert_ne!(
            new_asset_id, old_asset_id,
            "surgical template patch must produce a fresh asset_id"
        );
        let new_asset = proj.asset(&new_asset_id).expect("new asset registered");
        let new_svg_path = PathBuf::from(&new_asset.path);
        assert_ne!(new_svg_path, old_svg_path);
        assert!(new_svg_path.is_file(), "regenerated SVG must exist on disk");
        let svg_text = std::fs::read_to_string(&new_svg_path).expect("read regenerated svg");
        assert!(svg_text.contains("修订标题"));

        let updated_binding = updated_clip
            .svg_template
            .as_ref()
            .expect("svg_template preserved");
        assert_eq!(updated_binding.preset.as_deref(), Some("dark"));
        assert_eq!(updated_binding.params.get("title"), Some(&json!("修订标题")));
        assert_eq!(
            updated_binding.params.get("seal_text"),
            Some(&json!("测试印章")),
            "unpatched params must be preserved"
        );

        // Plain non-template clip rejects template_params without mutating other fields
        let mut plain_proj = sample_project();
        let plain_cid = plain_proj.clips[0].id.clone();
        let bad_patch = ClipPatchSpec {
            clip_id: Some(plain_cid.as_str().to_string()),
            scale: Some(1.5),
            template_params: Some(BTreeMap::from([("title".to_string(), json!("Bad"))])),
            ..Default::default()
        };
        let err = apply_clip_patch(&mut plain_proj, &bad_patch)
            .expect_err("plain clip must reject template_params");
        assert!(err.contains("svg_template"));
        assert!(
            plain_proj.clip(&plain_cid).unwrap().transform.is_none(),
            "failed template patch must not partially mutate transform"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_clip_patch_rejects_locked_track_and_prevalidates_enums_atomically() {
        // 1. Locked target track must be rejected without mutating the project.
        let mut locked_proj = sample_project();
        let cid = locked_proj.clips[0].id.clone();
        locked_proj.video_tracks[0].locked = true;
        let before_locked = locked_proj.clone();
        let patch = ClipPatchSpec {
            clip_id: Some(cid.as_str().to_string()),
            scale: Some(1.5),
            speed: Some(1.5),
            ..Default::default()
        };
        let err = apply_clip_patch(&mut locked_proj, &patch)
            .expect_err("locked track must reject patch_clip");
        assert!(
            err.contains("locked"),
            "expected locked track error, got: {err}"
        );
        assert_eq!(
            locked_proj, before_locked,
            "rejected patch on locked track must leave project untouched"
        );

        // 2. Invalid enum/spec fields must fail before ANY mutation occurs on &mut Project.
        let bad_patches = vec![
            ClipPatchSpec {
                clip_id: Some(cid.as_str().to_string()),
                speed: Some(2.0),
                gain_db: Some(-3.0),
                scale: Some(1.25),
                blend_mode: Some("bogus_blend".to_string()),
                ..Default::default()
            },
            ClipPatchSpec {
                clip_id: Some(cid.as_str().to_string()),
                speed: Some(2.0),
                scale: Some(1.25),
                blend_mode: Some("screen".to_string()),
                transition_in: Some("bogus_transition".to_string()),
                ..Default::default()
            },
            ClipPatchSpec {
                clip_id: Some(cid.as_str().to_string()),
                speed: Some(2.0),
                zoom: Some("bogus_zoom".to_string()),
                ..Default::default()
            },
            ClipPatchSpec {
                clip_id: Some(cid.as_str().to_string()),
                speed: Some(2.0),
                fit_mode: Some("bogus_fit".to_string()),
                ..Default::default()
            },
            ClipPatchSpec {
                clip_id: Some(cid.as_str().to_string()),
                speed: Some(2.0),
                text_animation: Some("bogus_anim".to_string()),
                ..Default::default()
            },
            ClipPatchSpec {
                clip_id: Some(cid.as_str().to_string()),
                speed: Some(2.0),
                audio_enhance: Some(AudioEnhanceSpec::Preset("bogus_eq".to_string())),
                ..Default::default()
            },
        ];

        for bad in bad_patches {
            let mut proj = sample_project();
            let before = proj.clone();
            assert!(
                apply_clip_patch(&mut proj, &bad).is_err(),
                "invalid enum patch should return Err: {bad:?}"
            );
            assert_eq!(
                proj, before,
                "failed patch must never leave partial mutations on &mut Project: {bad:?}"
            );
        }
    }

    #[test]
    fn patch_clip_updates_dual_line_subtitle_style_and_bg_band() {
        let mut proj = Project::new("sub-patch");
        let tid = proj.add_track(TrackKind::Text);
        let cid = proj
            .insert_text_clip("唐长老", Some(&tid), 1_000_000, 2_000_000)
            .expect("insert text clip");

        let patch: ClipPatchSpec = serde_json::from_value(json!({
            "track": "T1",
            "time_s": 1.5,
            "style_preset": "retro_poster_1964",
            "sub_text": "TANG ZHANG LAO",
            "y": 0.613,
            "shadow_opacity": 0.0,
            "layout": "split_columns",
            "bg_band": {
                "color": "#ECE4D1",
                "mode": "full_width",
                "fixed_y_range": [0.5865, 0.6583]
            }
        }))
        .expect("deserialize subtitle patch");

        let res = apply_clip_patch(&mut proj, &patch).expect("apply subtitle patch");
        assert_eq!(res.clip_id, cid.as_str());
        let clip = proj.clip(&cid).unwrap();
        assert_eq!(clip.text.y, 0.613);
        assert_eq!(clip.text.shadow_opacity, 0.0);
        assert_eq!(clip.text.layout, TextLayoutMode::SplitColumns);
        let sub = clip.text.sub_line.as_ref().expect("sub_line created");
        assert_eq!(sub.text, "TANG ZHANG LAO");
        assert!(sub.manual_override);
        assert_eq!(
            clip.text.bg_band.as_ref().unwrap().fixed_y_range,
            Some((0.5865, 0.6583))
        );
    }
}
