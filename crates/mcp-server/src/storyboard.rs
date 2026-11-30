//! Declarative Storyboard-to-Timeline Compiler (`storyboard.json` -> [`Project`]).
//!
//! Enables AI agents and developers to describe an entire multi-track edit — voiceover scripts
//! with emotion instructions, shot timings, GPU Delogo regions, color looks, transitions, BGM,
//! and karaoke captions — in a single Git-versionable JSON document and compile it
//! deterministically with guaranteed zero voiceover overlap.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use audio_engine::{
    apply_dialogue_ducking, decode_audio_48k_stereo, normalize_project_loudness,
};
use media_engine::probe_media;
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{
    AspectPreset, AssetId, ClipEffects, ClipId, ClipKind, ClipTransform, ColorGrade, DelogoMode,
    DelogoRegion, MarkerTint, MediaAsset, MediaKind, Project, Rgba, TrackKind, Transition,
    TransitionKind, ZoomMode, ZoomMove,
};
use serde::{Deserialize, Serialize};
use speech_engine::{TtsProvider, TtsRequest, default_tts_output_path, synthesize_tts};

/// Top-level declarative storyboard document compiled into a CollieCut [`Project`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardSpec {
    #[serde(default)]
    pub name: Option<String>,
    /// Canvas preset: `"16:9"`, `"16:9-4k"`, `"9:16"`, `"1:1"`, `"4:5"`.
    #[serde(default)]
    pub aspect: Option<String>,
    /// Sequence FPS (`24`, `25`, `30`, `60`). Defaults to `30` (or keeps existing).
    #[serde(default)]
    pub fps: Option<u32>,
    /// Clear existing clips/captions/markers before compiling (default `true`).
    #[serde(default = "default_true")]
    pub clear_existing: bool,
    /// Mute linked source camera audio on `A1` (defaults to `true` if any beat has voiceover).
    #[serde(default)]
    pub mute_source_audio: Option<bool>,
    /// Global film look applied to all shots unless overridden per shot.
    #[serde(default)]
    pub look: Option<String>,
    #[serde(default)]
    pub exposure: Option<f32>,
    #[serde(default)]
    pub contrast: Option<f32>,
    #[serde(default)]
    pub saturation: Option<f32>,
    /// Default TTS voiceover configuration shared across beats.
    #[serde(default)]
    pub tts: StoryboardTtsConfig,
    /// Optional background music bed placed on `A3`.
    #[serde(default)]
    pub bgm: Option<StoryboardBgm>,
    /// Karaoke caption styling & toggle.
    #[serde(default)]
    pub captions: Option<StoryboardCaptions>,
    /// Target integrated loudness in LUFS (e.g. `-14.0`). Set to `null` to skip loudness pass.
    #[serde(default = "default_lufs")]
    pub normalize_lufs: Option<f64>,
    /// BGM ducking attenuation under speech in dB (default `-10.0`).
    #[serde(default = "default_duck_db")]
    pub duck_bgm_db: f64,
    /// Ordered narrative beats compiled sequentially with zero overlap.
    pub beats: Vec<StoryboardBeat>,
}

fn default_true() -> bool {
    true
}

fn default_lufs() -> Option<f64> {
    Some(-14.0)
}

fn default_duck_db() -> f64 {
    -10.0
}

/// Shared TTS engine defaults for a storyboard.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoryboardTtsConfig {
    /// `"custom_plugin"`, `"edge_neural"`, `"aliyun_dashscope"`, `"local_neural"`, `"openai_compat"`, `"local_system"`.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub speed: Option<f32>,
    #[serde(default)]
    pub instruct: Option<String>,
    #[serde(default)]
    pub reference_audio: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

/// Background music bed specification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardBgm {
    pub path: String,
    #[serde(default)]
    pub source_start: f64,
    #[serde(default = "default_bgm_gain")]
    pub gain_db: f32,
    #[serde(default = "default_fade_in")]
    pub fade_in: f64,
    #[serde(default = "default_fade_out")]
    pub fade_out: f64,
    /// Extra BGM tail past the final visual shot in seconds (default `0.0`).
    #[serde(default)]
    pub tail_pad: f64,
}

fn default_bgm_gain() -> f32 {
    -11.0
}

fn default_fade_in() -> f64 {
    0.35
}

fn default_fade_out() -> f64 {
    1.2
}

/// Karaoke caption styling specification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardCaptions {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    #[serde(default)]
    pub highlight: Option<bool>,
    #[serde(default)]
    pub outline: Option<bool>,
}

/// Voiceover specification on a beat: accepts either a plain string (`"Hello world"`)
/// or a structured object (`{ "text": "...", "voice": "...", "instruct": "...", "speed": 1.05 }`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StoryboardVoiceover {
    Text(String),
    Detailed {
        text: String,
        #[serde(default)]
        voice: Option<String>,
        #[serde(default)]
        instruct: Option<String>,
        #[serde(default)]
        speed: Option<f32>,
    },
}

impl StoryboardVoiceover {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(s) => s.as_str(),
            Self::Detailed { text, .. } => text.as_str(),
        }
    }

    pub fn voice(&self) -> Option<&str> {
        match self {
            Self::Text(_) => None,
            Self::Detailed { voice, .. } => voice.as_deref(),
        }
    }

    pub fn instruct(&self) -> Option<&str> {
        match self {
            Self::Text(_) => None,
            Self::Detailed { instruct, .. } => instruct.as_deref(),
        }
    }

    pub fn speed(&self) -> Option<f32> {
        match self {
            Self::Text(_) => None,
            Self::Detailed { speed, .. } => *speed,
        }
    }
}

/// One narrative beat containing an optional voiceover line and one or more visual shots.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardBeat {
    #[serde(default)]
    pub voiceover: Option<StoryboardVoiceover>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub instruct: Option<String>,
    #[serde(default)]
    pub speed: Option<f32>,
    /// Silence before voiceover begins inside this beat (seconds, default `0.18`).
    #[serde(default = "default_lead_pad")]
    pub lead_pad: f64,
    /// Breathing room after voiceover finishes before the next beat (seconds, default `0.35`).
    #[serde(default = "default_tail_breath")]
    pub tail_breath: f64,
    /// Explicit minimum beat duration in seconds (used directly when `voiceover` is omitted).
    #[serde(default)]
    pub duration: Option<f64>,
    /// Optional timeline marker label at beat start.
    #[serde(default)]
    pub marker: Option<String>,
    /// Optional overlay title placed on `V2` for this beat.
    #[serde(default)]
    pub title: Option<StoryboardTitle>,
    /// One or more visual shots spanning this beat on `V1`.
    pub shots: Vec<StoryboardShot>,
}

fn default_lead_pad() -> f64 {
    0.18
}

fn default_tail_breath() -> f64 {
    0.35
}

/// Visual shot placed on `V1` inside a beat.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardShot {
    pub path: String,
    #[serde(default)]
    pub source_start: f64,
    /// Relative share of parent beat duration (defaults to equal split across sibling shots).
    #[serde(default)]
    pub fraction: Option<f64>,
    #[serde(default)]
    pub speed: Option<f32>,
    #[serde(default)]
    pub scale: Option<f32>,
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    /// `"in"`, `"out"`, `"in_out"`, or `"none"`.
    #[serde(default)]
    pub zoom: Option<String>,
    #[serde(default)]
    pub look: Option<String>,
    #[serde(default)]
    pub exposure: Option<f32>,
    #[serde(default)]
    pub contrast: Option<f32>,
    #[serde(default)]
    pub saturation: Option<f32>,
    #[serde(default)]
    pub vignette: Option<f32>,
    #[serde(default)]
    pub film_grain: Option<f32>,
    #[serde(default)]
    pub corner_radius: Option<f32>,
    #[serde(default)]
    pub rotation_deg: Option<f32>,
    #[serde(default)]
    pub delogo: Option<StoryboardDelogo>,
    #[serde(default)]
    pub transition: Option<StoryboardTransition>,
}

/// GPU watermark/logo removal region in normalized `[0, 1]` source UV space.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct StoryboardDelogo {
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

/// Incoming visual transition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardTransition {
    /// `"dissolve"`, `"whip_pan"`, `"zoom_blur"`.
    pub kind: String,
    #[serde(default = "default_transition_dur")]
    pub duration: f64,
}

fn default_transition_dur() -> f64 {
    0.35
}

/// Overlay title card on `V2`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardTitle {
    pub text: String,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub color: Option<String>,
}

/// Timing summary for one compiled beat.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledBeatSummary {
    pub index: usize,
    pub start_s: f64,
    pub duration_s: f64,
    pub voiceover_start_s: Option<f64>,
    pub voiceover_duration_s: Option<f64>,
    pub shot_clip_ids: Vec<String>,
}

/// Result report returned by [`compile_storyboard_into_project`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardCompileReport {
    pub project_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub total_duration_s: f64,
    pub beat_count: usize,
    pub shot_count: usize,
    pub voiceover_count: usize,
    pub delogo_count: usize,
    pub title_count: usize,
    pub normalized_lufs: Option<f64>,
    pub beats: Vec<CompiledBeatSummary>,
}

fn parse_provider(raw: &str) -> Result<TtsProvider, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "local" | "local_system" | "system" => Ok(TtsProvider::LocalSystem),
        "edge" | "edge_neural" | "edge_tts" => Ok(TtsProvider::EdgeNeural),
        "aliyun" | "aliyun_dashscope" | "dashscope" | "cosyvoice" => {
            Ok(TtsProvider::AliyunDashScope)
        }
        "local_neural" | "kokoro" | "sherpa" | "piper" => Ok(TtsProvider::LocalNeural),
        "openai_compat" | "openai" | "cloud" => Ok(TtsProvider::OpenAiCompat),
        "custom" | "custom_plugin" | "plugin" => Ok(TtsProvider::CustomPlugin),
        other => Err(format!("unsupported TTS provider '{other}'")),
    }
}

fn parse_aspect_preset(raw: &str) -> Option<AspectPreset> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "16:9" | "1080p" | "landscape" | "widescreen" => Some(AspectPreset::Widescreen16x9),
        "16:9-4k" | "4k" | "uhd" => Some(AspectPreset::Widescreen4K),
        "9:16" | "vertical" | "portrait" | "shorts" | "reels" => Some(AspectPreset::Vertical9x16),
        "1:1" | "square" => Some(AspectPreset::Square1x1),
        "4:5" => Some(AspectPreset::Portrait4x5),
        _ => None,
    }
}

fn parse_hex_color(hex: &str) -> Option<Rgba> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 && s.len() != 8 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    let a = if s.len() == 8 {
        u8::from_str_radix(&s[6..8], 16).ok()?
    } else {
        255
    };
    Some(Rgba::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        f32::from(a) / 255.0,
    ))
}

fn resolve_media_path(raw: &str, base_dir: Option<&Path>) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        p
    } else if let Some(base) = base_dir {
        base.join(p)
    } else {
        p
    }
}

fn ensure_imported_asset(
    project: &mut Project,
    path: &Path,
    cache: &mut HashMap<PathBuf, AssetId>,
) -> Result<AssetId, String> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if let Some(id) = cache.get(&canonical) {
        return Ok(id.clone());
    }
    if let Some(existing) = project
        .assets
        .iter()
        .find(|a| Path::new(&a.path) == canonical || Path::new(&a.path) == path)
    {
        let id = existing.id.clone();
        cache.insert(canonical, id.clone());
        return Ok(id);
    }
    if !path.is_file() {
        return Err(format!("media file not found: {}", path.display()));
    }
    let info = probe_media(path)
        .map_err(|e| format!("failed to probe media '{}': {e}", path.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "media".to_string());
    let asset = MediaAsset {
        id: AssetId::new(),
        path: canonical.to_string_lossy().into_owned(),
        relative_path: None,
        name,
        kind: info.kind,
        duration_us: info.duration_us,
        width: info.width,
        height: info.height,
        fps: info.fps,
        has_audio: info.has_audio,
    };
    let id = asset.id.clone();
    project.assets.push(asset);
    cache.insert(canonical, id.clone());
    Ok(id)
}

fn secs_to_us(secs: f64) -> Micros {
    (secs.max(0.0) * MICROS_PER_SEC as f64).round() as Micros
}

fn us_to_secs(us: Micros) -> f64 {
    (us as f64) / (MICROS_PER_SEC as f64)
}

/// Compiles a declarative [`StoryboardSpec`] into `project` using Voiceover-First non-overlapping
/// pacing, GPU Delogo, cohesive color grading, transitions, karaoke captions, and `-14 LUFS` mix.
pub fn compile_storyboard_into_project(
    project: &mut Project,
    spec: &StoryboardSpec,
    base_dir: Option<&Path>,
    tts_cache_dir: Option<&Path>,
) -> Result<StoryboardCompileReport, String> {
    if spec.beats.is_empty() {
        return Err("storyboard requires at least one beat".to_string());
    }
    for (idx, beat) in spec.beats.iter().enumerate() {
        if beat.shots.is_empty() {
            return Err(format!("storyboard beat #{} has zero shots", idx + 1));
        }
    }

    if spec.clear_existing {
        project.clips.clear();
        project.markers.clear();
        project.captions = None;
        project.in_point_us = None;
        project.out_point_us = None;
    }

    if let Some(ref name) = spec.name
        && !name.trim().is_empty()
    {
        project.name = name.trim().to_string();
    }
    if let Some(ref aspect_str) = spec.aspect {
        let preset = parse_aspect_preset(aspect_str)
            .ok_or_else(|| format!("unsupported aspect preset '{aspect_str}'"))?;
        project.apply_aspect_preset(preset);
    }
    if let Some(fps) = spec.fps {
        project.fps = match fps {
            24 => FrameRate { num: 24, den: 1 },
            25 => FrameRate { num: 25, den: 1 },
            60 => FrameRate { num: 60, den: 1 },
            _ => FrameRate { num: 30, den: 1 },
        };
    }

    // Ensure dedicated tracks: V1 (primary video), V2 (titles/overlays), A1 (source audio),
    // A2 (voiceover), A3 (BGM).
    while project.video_tracks.len() < 2 {
        project.add_track(TrackKind::Video);
    }
    while project.audio_tracks.len() < 3 {
        project.add_track(TrackKind::Audio);
    }
    let v1_id = project.video_tracks[0].id.clone();
    let v2_id = project.video_tracks[1].id.clone();
    let a2_id = project.audio_tracks[1].id.clone();
    let a3_id = project.audio_tracks[2].id.clone();

    let any_vo = spec
        .beats
        .iter()
        .any(|b| b.voiceover.as_ref().is_some_and(|vo| !vo.text().trim().is_empty()));
    let mute_source = spec.mute_source_audio.unwrap_or(any_vo);
    if let Some(a1) = project.audio_tracks.first_mut() {
        a1.muted = mute_source;
    }

    let default_provider = match spec.tts.provider.as_deref() {
        Some(p) => parse_provider(p)?,
        None if spec
            .tts
            .plugin_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()) =>
        {
            TtsProvider::CustomPlugin
        }
        None => TtsProvider::LocalSystem,
    };

    let mut asset_cache = HashMap::new();
    let mut cursor_us: Micros = if spec.clear_existing {
        0
    } else {
        project.duration_us()
    };

    let mut shot_count = 0usize;
    let mut voiceover_count = 0usize;
    let mut delogo_count = 0usize;
    let mut title_count = 0usize;
    let mut beat_summaries = Vec::with_capacity(spec.beats.len());

    for (idx, beat) in spec.beats.iter().enumerate() {
        let beat_start_us = cursor_us;
        let lead_pad_us = secs_to_us(beat.lead_pad.clamp(0.0, 5.0));
        let tail_breath_us = secs_to_us(beat.tail_breath.clamp(0.0, 5.0));

        // 1. Voiceover-First synthesis -> exact non-overlapping duration
        let (vo_start_opt, vo_dur_opt, beat_dur_us) = if let Some((vo_spec, vo_text)) = beat
            .voiceover
            .as_ref()
            .and_then(|vo| {
                let trimmed = vo.text().trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some((vo, trimmed))
                }
            })
        {
            let vo_start_us = beat_start_us.saturating_add(lead_pad_us);
            let output_path = match tts_cache_dir {
                Some(dir) => {
                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    dir.join(format!("sb_beat{}_{ts}.wav", idx + 1))
                }
                None => default_tts_output_path(vo_text),
            };
            let voice = vo_spec
                .voice()
                .map(str::to_string)
                .or_else(|| beat.voice.clone())
                .or_else(|| spec.tts.voice.clone())
                .unwrap_or_else(|| "auto".to_string());
            let speed = vo_spec
                .speed()
                .or(beat.speed)
                .or(spec.tts.speed)
                .unwrap_or(1.0)
                .clamp(0.5, 2.0);
            let instruct = vo_spec
                .instruct()
                .map(str::to_string)
                .or_else(|| beat.instruct.clone())
                .or_else(|| spec.tts.instruct.clone());
            let ref_audio = spec
                .tts
                .reference_audio
                .as_deref()
                .map(|p| resolve_media_path(p, base_dir));

            let req = TtsRequest {
                text: vo_text.to_string(),
                provider: default_provider,
                voice,
                speed,
                output_path,
                cloud_base_url: spec.tts.base_url.clone(),
                cloud_api_key: spec.tts.api_key.clone(),
                cloud_model: spec.tts.model.clone(),
                plugin_id: spec.tts.plugin_id.clone(),
                instruct,
                reference_audio: ref_audio,
            };
            let tts_out = synthesize_tts(&req)
                .map_err(|e| format!("beat #{} TTS synthesis failed: {e}", idx + 1))?;
            let probed = probe_media(&tts_out.path)
                .map_err(|e| format!("beat #{} failed to probe TTS wav: {e}", idx + 1))?;
            let vo_name = tts_out
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("beat_{}_vo.wav", idx + 1));
            let vo_asset = MediaAsset {
                id: AssetId::new(),
                path: tts_out.path.to_string_lossy().into_owned(),
                relative_path: None,
                name: vo_name,
                kind: probed.kind,
                duration_us: tts_out.duration_us.max(probed.duration_us),
                width: probed.width,
                height: probed.height,
                fps: probed.fps,
                has_audio: true,
            };
            let vo_asset_id = vo_asset.id.clone();
            project.assets.push(vo_asset);
            project.set_asset_transcript(vo_asset_id.clone(), tts_out.transcript);
            let inserted = project.insert_asset_at(&vo_asset_id, Some(&a2_id), vo_start_us);
            if inserted.is_empty() {
                return Err(format!("beat #{} failed to place TTS clip on A2", idx + 1));
            }
            voiceover_count += 1;

            let min_dur_us = beat.duration.map(secs_to_us).unwrap_or(0);
            let natural_us = lead_pad_us
                .saturating_add(tts_out.duration_us)
                .saturating_add(tail_breath_us);
            (
                Some(us_to_secs(vo_start_us)),
                Some(us_to_secs(tts_out.duration_us)),
                natural_us.max(min_dur_us).max(200_000),
            )
        } else {
            let dur_s = beat.duration.unwrap_or(3.0).max(0.25);
            (None, None, secs_to_us(dur_s))
        };

        // 2. Place visual shot(s) spanning [beat_start_us, beat_start_us + beat_dur_us]
        let weights: Vec<f64> = beat
            .shots
            .iter()
            .map(|s| s.fraction.unwrap_or(1.0).max(0.01))
            .collect();
        let weight_sum: f64 = weights.iter().sum::<f64>().max(0.01);

        let mut shot_cursor_us = beat_start_us;
        let beat_end_us = beat_start_us.saturating_add(beat_dur_us);
        let mut shot_clip_ids = Vec::with_capacity(beat.shots.len());

        for (s_idx, shot) in beat.shots.iter().enumerate() {
            let s_dur_us = if s_idx + 1 == beat.shots.len() {
                beat_end_us.saturating_sub(shot_cursor_us).max(100_000)
            } else {
                ((beat_dur_us as f64) * (weights[s_idx] / weight_sum))
                    .round()
                    .max(100_000.0) as Micros
            };
            let media_path = resolve_media_path(&shot.path, base_dir);
            let asset_id = ensure_imported_asset(project, &media_path, &mut asset_cache)?;
            let inserted = project.insert_asset_at(&asset_id, Some(&v1_id), shot_cursor_us);
            let Some(cid): Option<ClipId> = inserted.first().cloned() else {
                return Err(format!(
                    "beat #{} shot #{} failed to insert onto V1",
                    idx + 1,
                    s_idx + 1
                ));
            };

            let src_start_us = secs_to_us(shot.source_start);
            let speed = f64::from(shot.speed.unwrap_or(1.0).clamp(0.1, 8.0));
            let linked_audio_id = project.clip(&cid).and_then(|c| c.link_id.clone());

            if let Some(c) = project.clip_mut(&cid) {
                c.source_start_us = src_start_us;
                c.duration_us = s_dur_us;
                c.speed = speed;

                // Transform + optional ZoomMove
                let scale = shot.scale.unwrap_or(1.0).clamp(0.1, 8.0);
                let x = shot.x.unwrap_or(0.0).clamp(-2.0, 2.0);
                let y = shot.y.unwrap_or(0.0).clamp(-2.0, 2.0);
                let zoom = shot
                    .zoom
                    .as_deref()
                    .and_then(ZoomMode::from_name)
                    .map(|mode| ZoomMove::starter(mode, us_to_secs(s_dur_us)));
                let tr = ClipTransform { scale, x, y, zoom };
                if !tr.is_identity() || tr.zoom.is_some() {
                    c.transform = Some(tr);
                }

                // Color Grade (shot override > global storyboard grade)
                let grade = ColorGrade {
                    look: shot
                        .look
                        .clone()
                        .or_else(|| spec.look.clone())
                        .unwrap_or_default(),
                    exposure: shot.exposure.or(spec.exposure).unwrap_or(0.0),
                    contrast: shot.contrast.or(spec.contrast).unwrap_or(1.0),
                    saturation: shot.saturation.or(spec.saturation).unwrap_or(1.0),
                };
                if !grade.is_identity() {
                    c.grade = Some(grade);
                }

                // Creative GPU Effects + Delogo
                let mut fx = ClipEffects::default();
                if let Some(v) = shot.vignette {
                    fx.vignette = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.film_grain {
                    fx.film_grain = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.corner_radius {
                    fx.corner_radius = v.clamp(0.0, 0.5);
                }
                if let Some(v) = shot.rotation_deg {
                    fx.rotation_deg = v;
                }
                if let Some(d) = shot.delogo {
                    fx.delogo = Some(DelogoRegion {
                        x: d.x.clamp(0.0, 0.995),
                        y: d.y.clamp(0.0, 0.995),
                        w: d.w.clamp(0.004, 1.0),
                        h: d.h.clamp(0.004, 1.0),
                        feather: d.feather.clamp(0.001, 0.08),
                        mode: d.mode.unwrap_or(DelogoMode::EdgeInpaint),
                    });
                    delogo_count += 1;
                }
                if !fx.is_identity() {
                    c.effects = Some(fx);
                }

                // Incoming Transition
                if let Some(ref tr_spec) = shot.transition {
                    let kind = match tr_spec.kind.trim().to_ascii_lowercase().as_str() {
                        "whip_pan" | "whip" => Some(TransitionKind::WhipPan),
                        "zoom_blur" | "zoom" => Some(TransitionKind::ZoomBlur),
                        "dissolve" | "cross_dissolve" | "fade" => {
                            Some(TransitionKind::CrossDissolve)
                        }
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        c.transition_in = Some(Transition {
                            kind,
                            duration_us: secs_to_us(tr_spec.duration.clamp(0.05, 3.0))
                                .min(s_dur_us / 2),
                        });
                    }
                }
            }

            // Keep linked source audio synced to video trim
            if let Some(link) = linked_audio_id {
                for ac in &mut project.clips {
                    if ac.id != cid && ac.link_id.as_ref() == Some(&link) {
                        ac.source_start_us = src_start_us;
                        ac.duration_us = s_dur_us;
                        ac.speed = speed;
                    }
                }
            }

            shot_clip_ids.push(cid.as_str().to_string());
            shot_count += 1;
            shot_cursor_us = shot_cursor_us.saturating_add(s_dur_us);
        }

        // 3. Optional beat title overlay on V2
        if let Some(ref title) = beat.title
            && !title.text.trim().is_empty()
            && let Some(tid) = project.insert_text_clip(
                title.text.trim().to_string(),
                Some(&v2_id),
                beat_start_us,
                beat_dur_us,
            )
        {
            if let Some(tc) = project.clip_mut(&tid) {
                if let Some(sz) = title.size {
                    tc.text.size = sz.clamp(12.0, 240.0);
                }
                if let Some(x) = title.x {
                    tc.text.x = x.clamp(0.05, 0.95);
                }
                if let Some(y) = title.y {
                    tc.text.y = y.clamp(0.05, 0.95);
                }
                if let Some(bold) = title.bold {
                    tc.text.bold = bold;
                }
                if let Some(ref hex) = title.color
                    && let Some(rgba) = parse_hex_color(hex)
                {
                    tc.text.color = rgba;
                }
                tc.fade_in_us = 200_000.min(beat_dur_us / 4);
                tc.fade_out_us = 200_000.min(beat_dur_us / 4);
            }
            title_count += 1;
        }

        // 4. Optional timeline marker
        if let Some(ref marker) = beat.marker
            && !marker.trim().is_empty()
        {
            project.add_marker(beat_start_us, marker.trim(), MarkerTint::Purple);
        }

        beat_summaries.push(CompiledBeatSummary {
            index: idx + 1,
            start_s: us_to_secs(beat_start_us),
            duration_s: us_to_secs(beat_dur_us),
            voiceover_start_s: vo_start_opt,
            voiceover_duration_s: vo_dur_opt,
            shot_clip_ids,
        });

        cursor_us = beat_end_us;
    }

    // 5. Optional BGM bed on A3
    if let Some(ref bgm) = spec.bgm {
        let bgm_path = resolve_media_path(&bgm.path, base_dir);
        let bgm_asset_id = ensure_imported_asset(project, &bgm_path, &mut asset_cache)?;
        let bgm_dur_us = cursor_us.saturating_add(secs_to_us(bgm.tail_pad.max(0.0)));
        let inserted = project.insert_asset_at(&bgm_asset_id, Some(&a3_id), 0);
        if let Some(bgm_cid) = inserted.first()
            && let Some(bc) = project.clip_mut(bgm_cid)
        {
            bc.source_start_us = secs_to_us(bgm.source_start);
            bc.duration_us = bgm_dur_us.max(100_000);
            bc.gain_db = bgm.gain_db.clamp(-48.0, 12.0);
            bc.fade_in_us = secs_to_us(bgm.fade_in);
            bc.fade_out_us = secs_to_us(bgm.fade_out);
            bc.clamp_fades();
        }
    }

    // 6. Karaoke captions configuration
    let enable_caps = spec
        .captions
        .as_ref()
        .map(|c| c.enabled)
        .unwrap_or(voiceover_count > 0);
    if enable_caps {
        if project.captions.is_none() {
            project.enable_captions(None);
        }
        if let Some(cap) = project.captions.as_mut() {
            cap.style.y = if project.width < project.height {
                0.76
            } else {
                0.86
            };
            if let Some(ref cfg) = spec.captions {
                if let Some(sz) = cfg.size {
                    cap.style.size = sz.clamp(16.0, 120.0);
                }
                if let Some(y) = cfg.y {
                    cap.style.y = y.clamp(0.1, 0.96);
                }
                if let Some(hl) = cfg.highlight {
                    cap.style.highlight = hl;
                }
                if let Some(ol) = cfg.outline {
                    cap.style.outline = ol;
                }
            }
        }
    }

    // 7. Broadcast loudness normalization & dialogue BGM auto-ducking
    let mut normalized_lufs = None;
    if let Some(target_lufs) = spec.normalize_lufs
        && project.clips.iter().any(|c| c.kind == ClipKind::Audio)
    {
        let mut pcm_map: HashMap<AssetId, Arc<Vec<f32>>> = HashMap::new();
        for asset in &project.assets {
            if (asset.has_audio || asset.kind == MediaKind::Audio)
                && Path::new(&asset.path).is_file()
                && let Ok(pcm) = decode_audio_48k_stereo(Path::new(&asset.path))
            {
                pcm_map.insert(asset.id.clone(), Arc::new(pcm));
            }
        }
        let _ = normalize_project_loudness(project, &pcm_map, target_lufs as f32);
        if voiceover_count > 0 {
            let _ = apply_dialogue_ducking(project, spec.duck_bgm_db.clamp(-24.0, 0.0) as f32);
        }
        normalized_lufs = Some(target_lufs);
    }

    let fps_rounded = if project.fps.den > 0 {
        ((f64::from(project.fps.num)) / (f64::from(project.fps.den))).round() as u32
    } else {
        30
    };

    Ok(StoryboardCompileReport {
        project_name: project.name.clone(),
        width: project.width,
        height: project.height,
        fps: fps_rounded,
        total_duration_s: us_to_secs(cursor_us),
        beat_count: beat_summaries.len(),
        shot_count,
        voiceover_count,
        delogo_count,
        title_count,
        normalized_lufs,
        beats: beat_summaries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storyboard_spec_deserializes_with_defaults_and_delogo() {
        let json = r#"{
            "name": "Declarative Test",
            "aspect": "16:9",
            "fps": 60,
            "look": "golden_hour",
            "tts": { "provider": "local_system", "voice": "auto" },
            "beats": [
                {
                    "voiceover": "Hello CollieCut.",
                    "marker": "Opening",
                    "shots": [
                        {
                            "path": "shot1.mp4",
                            "source_start": 1.5,
                            "scale": 1.25,
                            "delogo": { "x": 0.6, "y": 0.2, "w": 0.1, "h": 0.06, "mode": "edge_inpaint" },
                            "transition": { "kind": "whip_pan", "duration": 0.3 }
                        }
                    ]
                }
            ]
        }"#;
        let spec: StoryboardSpec = serde_json::from_str(json).expect("parse storyboard");
        assert_eq!(spec.name.as_deref(), Some("Declarative Test"));
        assert_eq!(spec.beats.len(), 1);
        assert!(spec.beats[0].shots[0].delogo.is_some());
        assert_eq!(spec.normalize_lufs, Some(-14.0));
    }

    #[test]
    fn compile_storyboard_with_real_image_and_voiceover_guarantees_zero_overlap() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_sb_test_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let img_path = dir.join("frame.png");
        let img = image::RgbaImage::from_pixel(320, 180, image::Rgba([40, 120, 80, 255]));
        img.save(&img_path).unwrap();

        let spec = StoryboardSpec {
            name: Some("Unit Storyboard".to_string()),
            aspect: Some("16:9".to_string()),
            fps: Some(30),
            clear_existing: true,
            mute_source_audio: Some(true),
            look: Some("golden_hour".to_string()),
            exposure: Some(0.05),
            contrast: Some(1.05),
            saturation: Some(1.1),
            tts: StoryboardTtsConfig {
                provider: Some("local_system".to_string()),
                voice: Some("auto".to_string()),
                ..Default::default()
            },
            bgm: None,
            captions: Some(StoryboardCaptions {
                enabled: true,
                size: Some(46.0),
                y: Some(0.86),
                highlight: Some(true),
                outline: Some(true),
            }),
            normalize_lufs: Some(-14.0),
            duck_bgm_db: -10.0,
            beats: vec![
                StoryboardBeat {
                    voiceover: Some(StoryboardVoiceover::Text("First beat ready.".to_string())),
                    voice: None,
                    instruct: None,
                    speed: Some(1.2),
                    lead_pad: 0.15,
                    tail_breath: 0.30,
                    duration: None,
                    marker: Some("Beat 1".to_string()),
                    title: Some(StoryboardTitle {
                        text: "CollieCut".to_string(),
                        size: Some(64.0),
                        x: Some(0.5),
                        y: Some(0.2),
                        bold: Some(true),
                        color: Some("#FFFFFF".to_string()),
                    }),
                    shots: vec![StoryboardShot {
                        path: "frame.png".to_string(),
                        source_start: 0.0,
                        fraction: None,
                        speed: None,
                        scale: Some(1.15),
                        x: Some(0.0),
                        y: Some(0.0),
                        zoom: Some("in".to_string()),
                        look: None,
                        exposure: None,
                        contrast: None,
                        saturation: None,
                        vignette: Some(0.15),
                        film_grain: None,
                        corner_radius: None,
                        rotation_deg: None,
                        delogo: Some(StoryboardDelogo {
                            x: 0.6,
                            y: 0.15,
                            w: 0.12,
                            h: 0.06,
                            feather: 0.016,
                            mode: Some(DelogoMode::EdgeInpaint),
                        }),
                        transition: None,
                    }],
                },
                StoryboardBeat {
                    voiceover: Some(StoryboardVoiceover::Text(
                        "Second beat follows cleanly.".to_string(),
                    )),
                    voice: None,
                    instruct: None,
                    speed: Some(1.2),
                    lead_pad: 0.15,
                    tail_breath: 0.30,
                    duration: None,
                    marker: Some("Beat 2".to_string()),
                    title: None,
                    shots: vec![StoryboardShot {
                        path: "frame.png".to_string(),
                        source_start: 0.0,
                        fraction: None,
                        speed: None,
                        scale: None,
                        x: None,
                        y: None,
                        zoom: None,
                        look: None,
                        exposure: None,
                        contrast: None,
                        saturation: None,
                        vignette: None,
                        film_grain: None,
                        corner_radius: None,
                        rotation_deg: None,
                        delogo: None,
                        transition: Some(StoryboardTransition {
                            kind: "whip_pan".to_string(),
                            duration: 0.3,
                        }),
                    }],
                },
            ],
        };

        let mut proj = Project::default();
        let report =
            compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir)).unwrap();
        assert_eq!(report.beat_count, 2);
        assert_eq!(report.shot_count, 2);
        assert_eq!(report.voiceover_count, 2);
        assert_eq!(report.delogo_count, 1);
        assert_eq!(report.title_count, 1);
        assert!(proj.captions.is_some());

        // Verify strict zero overlap between Beat 1 VO and Beat 2 VO!
        let b1_end =
            report.beats[0].voiceover_start_s.unwrap() + report.beats[0].voiceover_duration_s.unwrap();
        let b2_start = report.beats[1].voiceover_start_s.unwrap();
        assert!(
            b2_start >= b1_end + 0.35,
            "voiceovers must never overlap: b1_end={b1_end:.3}, b2_start={b2_start:.3}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
