//! Declarative Storyboard-to-Timeline Compiler (`storyboard.json` -> [`Project`]).
//!
//! Enables AI agents and developers to describe an entire multi-track edit — voiceover scripts
//! with emotion instructions, shot timings, GPU Delogo regions, color looks, transitions, BGM,
//! and karaoke captions — in a single Git-versionable JSON document and compile it
//! deterministically with guaranteed zero voiceover overlap.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use audio_engine::{
    apply_dialogue_ducking, decode_audio_48k_stereo, normalize_project_loudness,
};
use media_engine::probe_media;
use media_engine::svg_templates::materialize_template_svg;
use project_model::keyframes::{ClipKeyframes, EasingKind};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{
    AspectPreset, AssetId, AudioEnhance, BlendMode, CaptionPreset, CaptionStyle, Clip, ClipEffects,
    ClipId, ClipKind, ClipTransform, ColorGrade, DelogoMode, DelogoRegion, MarkerTint, MediaAsset,
    MediaKind, PinyinCase, PinyinOptions, Project, Rgba, SubtitleStylePreset, SvgTemplateBinding,
    TextBgBand, TextBgBandMode, TextLayoutMode, TextSubLine, TrackKind, Transition, TransitionKind,
    ZoomMode, ZoomMove, hanzi_to_pinyin,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use speech_engine::{TtsProvider, TtsRequest, synthesize_tts, write_canonical_wav_48k_stereo};

use crate::library::{AssetLibraryStore, default_library_db_path};
use crate::surgical::AudioEnhanceSpec;

fn parse_storyboard_blend_mode(raw: &str, ctx: &str) -> Result<BlendMode, String> {
    BlendMode::from_str_loose(raw).ok_or_else(|| {
        format!("{ctx}: unknown blend_mode '{raw}' (use normal, multiply, screen, or add)")
    })
}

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
    /// Global vignette strength `[0.0..1.0]` applied to all shots unless overridden per shot.
    #[serde(default)]
    pub vignette: Option<f32>,
    /// Global 35mm film grain strength `[0.0..1.0]` applied to all shots unless overridden per shot.
    #[serde(default)]
    pub film_grain: Option<f32>,
    /// Global dreamy highlight bloom `[0.0..1.0]` applied to all shots unless overridden per shot.
    #[serde(default)]
    pub bloom: Option<f32>,
    /// Global warm analog lens light leak `[0.0..1.0]` applied to all shots unless overridden per shot.
    #[serde(default)]
    pub light_leak: Option<f32>,
    /// Global fade-in from black at timeline start (seconds).
    #[serde(default)]
    pub fade_in: Option<f64>,
    /// Global fade-out to black at timeline end (seconds).
    #[serde(default)]
    pub fade_out: Option<f64>,
    /// Optional widescreen cinema letterbox matte: `"2.35:1"`, `"1.85:1"`, or `"none"`.
    #[serde(default)]
    pub letterbox: Option<String>,
    /// Default TTS voiceover configuration shared across beats.
    #[serde(default)]
    pub tts: StoryboardTtsConfig,
    /// Optional background music bed placed on `A3`.
    #[serde(default)]
    pub bgm: Option<StoryboardBgm>,
    /// Karaoke caption styling & toggle (for TTS voiceover beats).
    #[serde(default)]
    pub captions: Option<StoryboardCaptions>,
    /// Independent timed subtitle/lyric track loaded from an `.srt` or `.lrc` file.
    #[serde(default)]
    pub subtitles: Option<StoryboardSubtitles>,
    /// Timeline-level title cards (`start`..`end` in seconds) independent of beat boundaries.
    #[serde(default)]
    pub title_cards: Vec<StoryboardTitleCard>,
    /// Automatic video cover / thumbnail homepage configuration (auto-generated alongside `--render` unless `enabled: false`).
    #[serde(default)]
    pub cover: Option<StoryboardCover>,
    /// Optional top-level persistent SVG brand frame (e.g. `cinema_frame`) spanning across beats on `V2` by default.
    #[serde(default)]
    pub brand_frame: Option<StoryboardBrandFrame>,
    /// Target integrated loudness in LUFS (e.g. `-14.0`). Set to `null` to skip loudness pass.
    #[serde(default = "default_lufs")]
    pub normalize_lufs: Option<f64>,
    /// BGM ducking attenuation under speech in dB (default `-10.0`).
    #[serde(default = "default_duck_db")]
    pub duck_bgm_db: f64,
    /// Optional `[min_speed, max_speed]` playback speed guardrail enforced on every video shot
    /// (e.g. `[0.85, 1.20]` to prevent unintended slow-mo or fast-forward artifacts).
    #[serde(default)]
    pub speed_guard: Option<[f64; 2]>,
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
    #[serde(default)]
    pub audio_enhance: Option<AudioEnhanceSpec>,
    #[serde(default)]
    pub preserve_pitch: Option<bool>,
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
    #[serde(default)]
    pub audio_enhance: Option<AudioEnhanceSpec>,
    #[serde(default)]
    pub preserve_pitch: Option<bool>,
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
    /// Curated studio preset: `"cinema_minimal"`, `"viral_pop"`, `"clean_box"`,
    /// `"editorial_gold"`, or `"default"`. Individual fields below override the preset.
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    #[serde(default)]
    pub highlight: Option<bool>,
    #[serde(default)]
    pub outline: Option<bool>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub shadow: Option<bool>,
    #[serde(default)]
    pub text_color: Option<String>,
    #[serde(default)]
    pub highlight_color: Option<String>,
    #[serde(default)]
    pub box_color: Option<String>,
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
        #[serde(default)]
        audio_enhance: Option<AudioEnhanceSpec>,
        #[serde(default)]
        preserve_pitch: Option<bool>,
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

    pub fn audio_enhance(&self) -> Option<&AudioEnhanceSpec> {
        match self {
            Self::Text(_) => None,
            Self::Detailed { audio_enhance, .. } => audio_enhance.as_ref(),
        }
    }

    pub fn preserve_pitch(&self) -> Option<bool> {
        match self {
            Self::Text(_) => None,
            Self::Detailed { preserve_pitch, .. } => *preserve_pitch,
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
    #[serde(default)]
    pub audio_enhance: Option<AudioEnhanceSpec>,
    #[serde(default)]
    pub preserve_pitch: Option<bool>,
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
    /// Optional visual overlays (PiP, PNG badges, Remotion graphics, or chroma-key clips) on `V2`/`V3`.
    #[serde(default)]
    pub overlays: Vec<StoryboardOverlay>,
    /// Optional beat-level sound effect (external file or built-in preset) placed on `A4`.
    #[serde(default)]
    pub sfx: Option<StoryboardSfx>,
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
    #[serde(default)]
    pub path: String,
    /// Optional inline cross-platform SVG XML rendered natively by CollieCut's built-in Rust SVG engine.
    /// When set, `path` may be omitted (ideal for title cards, frames, seals, and vector graphics).
    #[serde(default)]
    pub svg: Option<String>,
    /// Optional parametric SVG template ID (e.g. `"story_card"`, `"cinema_frame"`, or external template ID).
    /// When set, `path` and `svg` may be omitted.
    #[serde(default)]
    pub template: Option<String>,
    /// Optional template preset name (e.g. `"paper_prologue"`, `"cinema_scrim"`, `"cream"`, `"dark"`).
    #[serde(default)]
    pub preset: Option<String>,
    /// Key-value parameters passed to the parametric SVG template.
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub source_start: f64,
    /// Optional hard source-out boundary in seconds. When the compiled shot duration exceeds
    /// `(source_end - source_start) / speed`, the compiler slows playback (`0.25..=1.0`) to keep
    /// the shot strictly inside `[source_start, source_end]` and records a warning.
    #[serde(default)]
    pub source_end: Option<f64>,
    /// Explicit shot duration in seconds or `"auto"` (uses `source_end - source_start` / media
    /// duration). Eliminates manual `fraction` arithmetic; when parent `beat.duration` is omitted,
    /// beat duration automatically equals the sum of its shots' durations.
    #[serde(default)]
    pub duration: Option<ShotDuration>,
    /// Relative share of parent beat duration (defaults to equal split across sibling shots).
    #[serde(default)]
    pub fraction: Option<f64>,
    #[serde(default)]
    pub speed: Option<f32>,
    #[serde(default)]
    pub preserve_pitch: Option<bool>,
    #[serde(default)]
    pub audio_enhance: Option<AudioEnhanceSpec>,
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
    pub corner_radius: Option<f32>,
    #[serde(default)]
    pub blur_radius: Option<f32>,
    /// Optional non-destructive source-UV crop margins (`0.0..=0.95`).
    #[serde(default)]
    pub crop_left: Option<f32>,
    #[serde(default)]
    pub crop_right: Option<f32>,
    #[serde(default)]
    pub crop_top: Option<f32>,
    #[serde(default)]
    pub crop_bottom: Option<f32>,
    /// Canvas framing mode: `"fit"`, `"fill"`, or `"contain_blurred_bg"`.
    #[serde(default)]
    pub fit_mode: Option<String>,
    /// Hardware GPU layer blend mode: `"normal"`, `"multiply"`, `"screen"`, or `"add"`.
    #[serde(default)]
    pub blend_mode: Option<String>,
    #[serde(default)]
    pub rotation_deg: Option<f32>,
    #[serde(default)]
    pub delogo: Option<StoryboardDelogo>,
    /// Up to 4 simultaneous GPU watermark/logo removal regions (merged with `delogo` if both set).
    #[serde(default)]
    pub delogos: Vec<StoryboardDelogo>,
    /// Automatically inherit remembered delogo regions from the global asset library (matched by
    /// `fast_content_hash`) when neither `delogo` nor `delogos` is specified (default `true`).
    #[serde(default = "default_true")]
    pub inherit_delogo: bool,
    #[serde(default)]
    pub transition: Option<StoryboardTransition>,
    /// Optional shot-entry sound effect (external file or built-in preset) placed on `A4`.
    #[serde(default)]
    pub sfx: Option<StoryboardSfx>,
}

/// Optional chroma-key matting config for a [`StoryboardOverlay`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardChromaKey {
    /// Key color hex (default `"#00B140"`).
    #[serde(default)]
    pub color: Option<String>,
    /// Color distance tolerance in `[0.02..0.8]` (default `0.26`).
    #[serde(default)]
    pub tolerance: Option<f32>,
    /// Edge feather softness in `[0.01..0.4]` (default `0.08`).
    #[serde(default)]
    pub softness: Option<f32>,
}

/// Visual overlay (PNG/SVG badge, inline cross-platform SVG frame, PiP video, or Remotion/HTML graphic) placed on `V2`/`V3`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardOverlay {
    #[serde(default)]
    pub path: String,
    /// Optional inline cross-platform SVG XML rendered natively by CollieCut's built-in Rust SVG engine.
    /// When set, `path` may be omitted (ideal for transparent frames, seals, badges, and title overlays).
    #[serde(default)]
    pub svg: Option<String>,
    /// Optional parametric SVG template ID (e.g. `"story_card"`, `"cinema_frame"`, or external template ID).
    /// When set, `path` and `svg` may be omitted.
    #[serde(default)]
    pub template: Option<String>,
    /// Optional template preset name (e.g. `"paper_prologue"`, `"cinema_scrim"`, `"cream"`, `"dark"`).
    #[serde(default)]
    pub preset: Option<String>,
    /// Key-value parameters passed to the parametric SVG template.
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub source_start: f64,
    /// Offset from the parent beat start in seconds (default `0.0`).
    #[serde(default)]
    pub start_offset: f64,
    /// Explicit duration in seconds (defaults to remaining beat duration).
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub scale: Option<f32>,
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    /// Static opacity multiplier in `[0.0..1.0]` (default `1.0`).
    #[serde(default)]
    pub opacity: Option<f32>,
    #[serde(default)]
    pub corner_radius: Option<f32>,
    #[serde(default)]
    pub blur_radius: Option<f32>,
    /// Optional non-destructive source-UV crop margins (`0.0..=0.95`).
    #[serde(default)]
    pub crop_left: Option<f32>,
    #[serde(default)]
    pub crop_right: Option<f32>,
    #[serde(default)]
    pub crop_top: Option<f32>,
    #[serde(default)]
    pub crop_bottom: Option<f32>,
    /// Canvas framing mode: `"fit"`, `"fill"`, or `"contain_blurred_bg"`.
    #[serde(default)]
    pub fit_mode: Option<String>,
    /// Hardware GPU layer blend mode: `"normal"`, `"multiply"`, `"screen"`, or `"add"`.
    #[serde(default)]
    pub blend_mode: Option<String>,
    #[serde(default)]
    pub rotation_deg: Option<f32>,
    #[serde(default)]
    pub chroma_key: Option<StoryboardChromaKey>,
    #[serde(default = "default_overlay_fade")]
    pub fade_in: f64,
    #[serde(default = "default_overlay_fade")]
    pub fade_out: f64,
    /// Optional target video track name: `"V2"` (default unless beat has a title) or `"V3"`.
    #[serde(default)]
    pub track: Option<String>,
}

fn default_overlay_fade() -> f64 {
    0.2
}

/// Sound effect triggered on a beat or shot (placed on `A4`).
/// Specify either an external `path` or a built-in procedural `preset`
/// (`"whoosh"`, `"riser"`, `"pop"`, `"chime"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardSfx {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub preset: Option<String>,
    /// Offset from beat/shot start in seconds (may be slightly negative for pre-cut whooshes).
    #[serde(default)]
    pub offset: f64,
    #[serde(default = "default_sfx_gain")]
    pub gain_db: f32,
    /// Optional explicit duration in seconds (for presets or trimming external SFX).
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub audio_enhance: Option<AudioEnhanceSpec>,
    #[serde(default)]
    pub preserve_pitch: Option<bool>,
}

fn default_sfx_gain() -> f32 {
    -6.0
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
    pub font: Option<String>,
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
    #[serde(default)]
    pub animation: Option<String>,
    #[serde(default)]
    pub blend_mode: Option<String>,
}

/// Secondary line typography configuration inside [`StoryboardSubtitles`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoryboardSubLineSpec {
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub letter_spacing: Option<f32>,
    #[serde(default)]
    pub gap: Option<f32>,
}

/// Offline Hanzi-to-Pinyin generation configuration inside [`StoryboardSubtitles`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoryboardAutoPinyinSpec {
    #[serde(default)]
    pub enabled: bool,
    /// `"upper"` (default), `"lower"`, or `"tone_mark"`.
    #[serde(default)]
    pub case: Option<String>,
    /// Defaults to `true` when `layout == "split_columns"`, else `false`.
    #[serde(default)]
    pub split_by_clause: Option<bool>,
    /// Optional project-specific polyphone phrase overrides (`{"长老": "ZHANG LAO"}`).
    #[serde(default)]
    pub overrides: HashMap<String, String>,
}

/// Optional font downscaling threshold for long subtitle lines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardLongLineScaleSpec {
    pub min_chars: usize,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub sub_size: Option<f32>,
}

/// Optional solid background band or pill behind subtitle clips.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoryboardBgBandSpec {
    #[serde(default)]
    pub color: Option<String>,
    /// `"full_width"` (default) or `"pill"`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub pad_y: Option<f32>,
    /// Optional normalized `[y0, y1]` range in `[0.0, 1.0]` for exact frame alignment.
    #[serde(default)]
    pub fixed_y_range: Option<[f32; 2]>,
}

impl StoryboardBgBandSpec {
    pub(crate) fn to_model(&self, ctx: &str) -> Result<TextBgBand, String> {
        let mut band = TextBgBand::default();
        if let Some(ref hex) = self.color {
            band.color = parse_hex_color(hex)
                .ok_or_else(|| format!("{ctx}: invalid bg_band.color '{hex}'"))?;
        }
        if let Some(ref m) = self.mode {
            band.mode = TextBgBandMode::from_slug(m).ok_or_else(|| {
                format!("{ctx}: unknown bg_band.mode '{m}' (use full_width or pill)")
            })?;
        }
        if let Some(py) = self.pad_y {
            band.pad_y = py.clamp(0.0, 120.0);
        }
        if let Some([y0, y1]) = self.fixed_y_range {
            band.fixed_y_range = Some((y0.clamp(0.0, 1.0), y1.clamp(0.0, 1.0)));
        }
        Ok(band)
    }
}

/// Time/beat-scoped style override zone for [`StoryboardSubtitles`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoryboardSubtitleZone {
    /// 1-based beat indices matched dynamically against compiled beat start/end spans.
    #[serde(default)]
    pub beats: Vec<usize>,
    /// Explicit `[start_s, end_s]` timeline second ranges.
    #[serde(default)]
    pub ranges: Vec<[f64; 2]>,
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub sub_size: Option<f32>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub sub_color: Option<String>,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub sub_font: Option<String>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub shadow_opacity: Option<f32>,
    #[serde(default)]
    pub letter_spacing: Option<f32>,
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub column_gap: Option<f32>,
    #[serde(default)]
    pub bg_band: Option<StoryboardBgBandSpec>,
    #[serde(default)]
    pub clear_bg_band: bool,
}

/// Independent timed subtitle/lyric track loaded from `.srt` or `.lrc`, with optional presets,
/// dual-line typography, offline pinyin generation, long-line scaling, and beat/range zones.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardSubtitles {
    pub path: String,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    #[serde(default)]
    pub color: Option<String>,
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
    pub column_separator: Option<String>,
    #[serde(default)]
    pub column_gap: Option<f32>,
    #[serde(default)]
    pub sub_line: Option<StoryboardSubLineSpec>,
    #[serde(default)]
    pub auto_pinyin: Option<StoryboardAutoPinyinSpec>,
    #[serde(default)]
    pub long_line_scale: Option<StoryboardLongLineScaleSpec>,
    #[serde(default)]
    pub bg_band: Option<StoryboardBgBandSpec>,
    /// When `true` (default), 2-line SRT cues automatically split into primary + `sub_line`.
    #[serde(default = "default_true")]
    pub split_dual_srt: bool,
    #[serde(default)]
    pub zones: Vec<StoryboardSubtitleZone>,
    #[serde(default)]
    pub animation: Option<String>,
    #[serde(default)]
    pub blend_mode: Option<String>,
    #[serde(default = "default_sub_fade")]
    pub fade_in: f64,
    #[serde(default = "default_sub_fade")]
    pub fade_out: f64,
}

fn default_sub_fade() -> f64 {
    0.18
}

/// Timeline-level title card spanning `[start, end]` seconds independently of beat cuts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardTitleCard {
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub subtitle_size: Option<f32>,
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub subtitle_color: Option<String>,
    #[serde(default)]
    pub animation: Option<String>,
    /// Optional track group label (e.g. `"title"` or `"prologue"`) so distinct title card roles
    /// are placed on separate dedicated `T1..Tn` text tracks.
    #[serde(default)]
    pub track: Option<String>,
    #[serde(default = "default_title_card_fade")]
    pub fade_in: f64,
    #[serde(default = "default_title_card_fade")]
    pub fade_out: f64,
    /// When `true`, `--critique-fix` preserves explicit `size` and layout (ideal for intentional
    /// oversized hero titles or impact stamps).
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub blend_mode: Option<String>,
}

fn default_title_card_fade() -> f64 {
    0.45
}

/// Automatic video cover / homepage thumbnail configuration (`--cover` or auto-emitted on `--render`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardCover {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Timeline timestamp in seconds to sample as the cover background (defaults to a non-black hero frame).
    #[serde(default)]
    pub at: Option<f64>,
    /// Cover headline text (defaults to `title_cards[0].text` or `storyboard.name`).
    #[serde(default)]
    pub title: Option<String>,
    /// Cover subtitle text (defaults to `title_cards[0].subtitle`).
    #[serde(default)]
    pub subtitle: Option<String>,
    /// System font family or font path (defaults to `title_cards[0].font` or `subtitles.font`).
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub title_size: Option<f32>,
    #[serde(default)]
    pub subtitle_size: Option<f32>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub subtitle_color: Option<String>,
    /// Darkening scrim opacity `[0.0..0.8]` behind cover text for contrast (default `0.28`).
    #[serde(default = "default_cover_darken")]
    pub darken: f32,
    /// Optional output image path (defaults to `<render_stem>.cover.jpg`).
    #[serde(default)]
    pub out: Option<String>,
    /// Optional 16:9 horizontal cover output image path (auto-generated alongside portrait covers
    /// as `<cover_stem>_horizontal.jpg` when a `cinema_frame` brand frame is active).
    #[serde(default)]
    pub horizontal_out: Option<String>,
}

fn default_cover_darken() -> f32 {
    0.28
}

/// Per-shot duration mode: `"auto"` (derived from `source_end - source_start` or media duration)
/// or explicit positive seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShotDuration {
    Auto,
    Seconds(f64),
}

impl Serialize for ShotDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Seconds(s) => serializer.serialize_f64(*s),
        }
    }
}

impl<'de> Deserialize<'de> for ShotDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ShotDurationVisitor;

        impl<'de> serde::de::Visitor<'de> for ShotDurationVisitor {
            type Value = ShotDuration;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(r#""auto" or a positive duration in seconds"#)
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v.trim().eq_ignore_ascii_case("auto") {
                    Ok(ShotDuration::Auto)
                } else {
                    Err(E::custom(format!(
                        "invalid shot duration string '{v}'; expected \"auto\" or a positive number"
                    )))
                }
            }

            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                if v.is_finite() && v > 0.0 {
                    Ok(ShotDuration::Seconds(v))
                } else {
                    Err(E::custom(format!(
                        "shot duration must be a finite positive number, got {v}"
                    )))
                }
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                self.visit_f64(v as f64)
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                self.visit_f64(v as f64)
            }
        }

        deserializer.deserialize_any(ShotDurationVisitor)
    }
}

/// Duration mode for a top-level [`StoryboardBrandFrame`]: either `"auto"` (extend to timeline end)
/// or an explicit positive duration in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum BrandFrameDuration {
    #[default]
    Auto,
    Seconds(f64),
}

impl Serialize for BrandFrameDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Seconds(s) => serializer.serialize_f64(*s),
        }
    }
}

impl<'de> Deserialize<'de> for BrandFrameDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BrandFrameDurationVisitor;

        impl<'de> serde::de::Visitor<'de> for BrandFrameDurationVisitor {
            type Value = BrandFrameDuration;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"auto\", null, or a positive duration in seconds")
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(BrandFrameDuration::Auto)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(BrandFrameDuration::Auto)
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v.trim().eq_ignore_ascii_case("auto") {
                    Ok(BrandFrameDuration::Auto)
                } else {
                    Err(E::custom(format!(
                        "invalid brand_frame.duration '{v}'; expected \"auto\" or positive seconds"
                    )))
                }
            }

            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                if v.is_finite() && v > 0.0 {
                    Ok(BrandFrameDuration::Seconds(v))
                } else {
                    Err(E::custom(format!(
                        "brand_frame.duration must be > 0 seconds, got {v}"
                    )))
                }
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                self.visit_f64(v as f64)
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                self.visit_f64(v as f64)
            }
        }

        deserializer.deserialize_any(BrandFrameDurationVisitor)
    }
}

/// Top-level persistent SVG brand frame (e.g. `cinema_frame`) placed on `V2` by default.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardBrandFrame {
    pub template: String,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
    /// Explicit timeline start in seconds (takes precedence over `start_after_beat`).
    #[serde(default)]
    pub start: Option<f64>,
    /// 1-based beat index after which the brand frame starts (`1` starts right after beat #1 ends).
    #[serde(default)]
    pub start_after_beat: Option<usize>,
    /// Optional explicit timeline end in seconds.
    #[serde(default)]
    pub end: Option<f64>,
    /// `"auto"` (default / `null` / omitted) extends to timeline end; or explicit positive seconds.
    #[serde(default)]
    pub duration: Option<BrandFrameDuration>,
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    /// Target video track name (default `"V2"`).
    #[serde(default)]
    pub track: Option<String>,
    #[serde(default)]
    pub blend_mode: Option<String>,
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
    #[serde(default)]
    pub subtitle_count: usize,
    pub overlay_count: usize,
    pub sfx_count: usize,
    #[serde(default)]
    pub tts_cache_hits: usize,
    #[serde(default)]
    pub tts_cache_misses: usize,
    pub normalized_lufs: Option<f64>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub beats: Vec<CompiledBeatSummary>,
}

/// Deterministic 128-bit FNV-1a content-addressed cache key for synthesized TTS beats.
#[allow(clippy::too_many_arguments)]
fn tts_content_cache_key(
    provider: TtsProvider,
    plugin_id: Option<&str>,
    voice: &str,
    speed: f32,
    instruct: Option<&str>,
    ref_audio: Option<&Path>,
    cloud_model: Option<&str>,
    text: &str,
) -> String {
    fn fnv_mix(mut h: u64, bytes: &[u8]) -> u64 {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0xff;
        h.wrapping_mul(0x100000001b3)
    }
    let parts: [String; 8] = [
        format!("{provider:?}"),
        plugin_id.unwrap_or("").trim().to_string(),
        voice.trim().to_string(),
        format!("{}", (speed * 1000.0).round() as i32),
        instruct.unwrap_or("").trim().to_string(),
        ref_audio
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        cloud_model.unwrap_or("").trim().to_string(),
        text.trim().to_string(),
    ];
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for (i, p) in parts.iter().enumerate() {
        h1 = fnv_mix(h1, p.as_bytes());
        h2 = fnv_mix(h2 ^ ((i as u64).wrapping_mul(0x9e3779b97f4a7c15)), p.as_bytes());
    }
    format!("{h1:016x}{h2:016x}")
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

const MAX_BRAND_FRAME_TRACK: usize = 16;

fn parse_brand_frame_track_index(raw: Option<&str>) -> Result<usize, String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(1); // Default V2
    };
    let upper = trimmed.to_ascii_uppercase();
    if let Some(num_str) = upper.strip_prefix('V')
        && let Ok(num) = num_str.parse::<usize>()
        && (2..=MAX_BRAND_FRAME_TRACK).contains(&num)
    {
        return Ok(num - 1);
    }
    Err(format!(
        "unsupported brand_frame.track '{trimmed}' (expected 'V2'..'V{MAX_BRAND_FRAME_TRACK}')"
    ))
}

pub(crate) fn parse_hex_color(hex: &str) -> Option<Rgba> {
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

enum LibraryAccess<'a> {
    Unavailable,
    Borrowed(&'a AssetLibraryStore),
    LazyDefault(Option<Result<AssetLibraryStore, String>>),
}

impl<'a> LibraryAccess<'a> {
    fn require_store(&mut self, context: &str) -> Result<&AssetLibraryStore, String> {
        match self {
            Self::Unavailable => Err(format!(
                "{context}: asset library is unavailable to resolve library:// URI"
            )),
            Self::Borrowed(store) => Ok(*store),
            Self::LazyDefault(slot) => {
                if slot.is_none() {
                    let db_path = default_library_db_path();
                    if !db_path.is_file() {
                        return Err(format!(
                            "{context}: asset library database does not exist at '{}'; cannot resolve library:// URI (run `colliecut library scan` first)",
                            db_path.display()
                        ));
                    }
                    *slot = Some(AssetLibraryStore::open_default().map_err(|e| e.to_string()));
                }
                match slot.as_ref() {
                    Some(Ok(store)) => Ok(store),
                    Some(Err(err)) => {
                        Err(format!("{context}: failed to open asset library: {err}"))
                    }
                    None => unreachable!(),
                }
            }
        }
    }

    fn try_store(&mut self) -> Option<&AssetLibraryStore> {
        match self {
            Self::Unavailable => None,
            Self::Borrowed(store) => Some(*store),
            Self::LazyDefault(slot) => {
                if slot.is_none() {
                    let db_path = default_library_db_path();
                    if !db_path.is_file() {
                        return None;
                    }
                    *slot = Some(AssetLibraryStore::open_default().map_err(|e| e.to_string()));
                }
                slot.as_ref().and_then(|res| res.as_ref().ok())
            }
        }
    }
}

fn resolve_storyboard_media_path(
    raw: &str,
    base_dir: Option<&Path>,
    library: &mut LibraryAccess<'_>,
    context: &str,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.starts_with("library://") {
        let store = library.require_store(context)?;
        return store
            .resolve_library_uri(trimmed)
            .map_err(|e| format!("{context}: failed to resolve '{trimmed}': {e}"));
    }
    Ok(resolve_media_path(trimmed, base_dir))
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

/// Validates a storyboard `look` identifier against [`gpu_compositor::LookId`].
/// Emits a warning if an unrecognized non-empty look name is passed (preventing silent fallback).
fn validate_look_name(look: &str, scope: &str, warnings: &mut Vec<String>) {
    let trimmed = look.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return;
    }
    if gpu_compositor::LookId::from_name(trimmed) == gpu_compositor::LookId::None {
        warnings.push(format!(
            "{scope}: unknown film look '{trimmed}' (supported: warm_film, golden_hour, film_print, teal_and_orange, pastel, bleach_bypass, mono, cool_night, none)"
        ));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TimedSubtitleCue {
    start_us: Micros,
    end_us: Micros,
    text: String,
}

fn resolve_font_hint(raw: &str, base_dir: Option<&Path>) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .split(',')
        .map(|part| {
            let p = part.trim();
            let lower = p.to_ascii_lowercase();
            let looks_like_path = p.contains('/')
                || p.contains('\\')
                || lower.ends_with(".ttf")
                || lower.ends_with(".otf")
                || lower.ends_with(".ttc")
                || lower.ends_with(".otc");
            if looks_like_path {
                let resolved = resolve_media_path(p, base_dir);
                if resolved.is_file() {
                    return resolved.to_string_lossy().into_owned();
                }
            }
            p.to_string()
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_srt_timestamp_us(raw: &str) -> Option<Micros> {
    let cleaned = raw.trim().replace(',', ".");
    let parts: Vec<&str> = cleaned.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let hours: f64 = parts[0].trim().parse().ok()?;
    let mins: f64 = parts[1].trim().parse().ok()?;
    let secs: f64 = parts[2].trim().parse().ok()?;
    Some(secs_to_us(hours * 3600.0 + mins * 60.0 + secs))
}

fn parse_srt_entries(content: &str) -> Vec<TimedSubtitleCue> {
    let normalized = content.replace("\r\n", "\n");
    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let Some(arrow_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let mut ts_parts = lines[arrow_idx].split("-->");
        let Some(start_raw) = ts_parts.next() else {
            continue;
        };
        let Some(end_raw) = ts_parts.next() else {
            continue;
        };
        let Some(start_us) = parse_srt_timestamp_us(start_raw) else {
            continue;
        };
        let Some(end_us) = parse_srt_timestamp_us(end_raw.split_whitespace().next().unwrap_or(end_raw))
        else {
            continue;
        };
        let text = lines[arrow_idx + 1..].join("\n").trim().to_string();
        if !text.is_empty() && end_us > start_us {
            cues.push(TimedSubtitleCue {
                start_us,
                end_us,
                text,
            });
        }
    }
    cues.sort_by_key(|c| c.start_us);
    cues
}

fn parse_lrc_entries(content: &str, total_duration_us: Micros) -> Vec<TimedSubtitleCue> {
    let mut raw: Vec<(Micros, String)> = Vec::new();
    for line in content.lines() {
        let mut rest = line.trim();
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(close) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..close];
            let mut parts = tag.split(':');
            if let (Some(m_str), Some(s_str)) = (parts.next(), parts.next())
                && parts.next().is_none()
                && let (Ok(mins), Ok(secs)) = (m_str.trim().parse::<f64>(), s_str.trim().parse::<f64>())
            {
                timestamps.push(secs_to_us(mins * 60.0 + secs));
                rest = rest[close + 1..].trim_start();
                continue;
            }
            // Non-timestamp metadata tag like [ti:...], [ar:...], [Verse 1]
            timestamps.clear();
            break;
        }
        let text = rest.trim().to_string();
        if !timestamps.is_empty() && !text.is_empty() {
            for ts in timestamps {
                raw.push((ts, text.clone()));
            }
        }
    }
    raw.sort_by_key(|(ts, _)| *ts);

    let mut cues = Vec::with_capacity(raw.len());
    for i in 0..raw.len() {
        let (start_us, ref text) = raw[i];
        let next_start = raw
            .get(i + 1)
            .map(|(t, _)| *t)
            .unwrap_or_else(|| total_duration_us.max(start_us + 4 * MICROS_PER_SEC));
        let end_us = next_start
            .min(start_us.saturating_add(8 * MICROS_PER_SEC))
            .max(start_us.saturating_add(500_000));
        cues.push(TimedSubtitleCue {
            start_us,
            end_us,
            text: text.clone(),
        });
    }
    cues
}

fn parse_subtitle_file(path: &Path, total_duration_us: Micros) -> Result<Vec<TimedSubtitleCue>, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read subtitle file '{}': {e}", path.display()))?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "lrc" {
        Ok(parse_lrc_entries(&content, total_duration_us))
    } else {
        let srt = parse_srt_entries(&content);
        if !srt.is_empty() {
            Ok(srt)
        } else {
            Ok(parse_lrc_entries(&content, total_duration_us))
        }
    }
}

/// Generates a cached transparent RGBA PNG with cinema letterbox bars (`"2.35:1"` or `"1.85:1"`).
fn materialize_inline_svg(
    svg: &str,
    cache_dir: &Path,
    prefix: &str,
) -> Result<PathBuf, String> {
    let trimmed = svg.trim();
    if trimmed.is_empty() {
        return Err("inline svg content must not be empty".to_string());
    }
    std::fs::create_dir_all(cache_dir)
        .map_err(|e| format!("failed to create SVG cache dir '{}': {e}", cache_dir.display()))?;
    // Deterministic 64-bit FNV-1a hash so identical inline SVGs share one cached `.svg` asset.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in trimmed.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let out_path = cache_dir.join(format!("colliecut_{prefix}_{hash:016x}.svg"));
    if !out_path.is_file() {
        std::fs::write(&out_path, trimmed.as_bytes())
            .map_err(|e| format!("failed to write inline SVG '{}': {e}", out_path.display()))?;
    }
    // Fail fast on malformed SVG XML before importing into the timeline.
    media_engine::probe_svg_dimensions(&out_path)
        .map_err(|e| format!("invalid inline SVG ({prefix}): {e}"))?;
    Ok(out_path)
}

fn generate_letterbox_png(
    width: u32,
    height: u32,
    ratio_str: &str,
    cache_dir: &Path,
) -> Result<Option<PathBuf>, String> {
    let trimmed = ratio_str.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "none" || trimmed == "off" {
        return Ok(None);
    }
    let target_aspect: f64 = match trimmed.as_str() {
        "2.35:1" | "2.35" | "scope" | "cinemascope" => 2.35,
        "2.39:1" | "2.39" | "anamorphic" => 2.39,
        "1.85:1" | "1.85" | "flat" => 1.85,
        _ => return Err(format!("unsupported letterbox ratio '{ratio_str}' (use 2.35:1, 2.39:1, 1.85:1, or none)")),
    };
    let canvas_aspect = f64::from(width) / f64::from(height.max(1));
    if target_aspect <= canvas_aspect + 0.01 {
        return Ok(None);
    }
    let active_h = ((f64::from(width) / target_aspect).round() as u32).min(height);
    let bar_h = (height.saturating_sub(active_h)) / 2;
    if bar_h == 0 {
        return Ok(None);
    }

    let safe_tag = trimmed.replace([':', '.'], "_");
    let out_path = cache_dir.join(format!("letterbox_{width}x{height}_{safe_tag}.png"));
    if out_path.is_file() {
        return Ok(Some(out_path));
    }
    let mut img = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 0]));
    for y in 0..bar_h {
        for x in 0..width {
            img.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
            img.put_pixel(x, height - 1 - y, image::Rgba([0, 0, 0, 255]));
        }
    }
    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    img.save(&out_path)
        .map_err(|e| format!("failed to write letterbox PNG '{}': {e}", out_path.display()))?;
    Ok(Some(out_path))
}

/// Synthesizes a clean broadcast-ready 48 kHz stereo procedural SFX WAV file for built-in presets
/// (`"whoosh"`, `"riser"`, `"pop"`, `"chime"`) with zero external dependencies.
fn generate_procedural_sfx_wav(
    preset: &str,
    duration_override_s: Option<f64>,
    out_path: &Path,
) -> Result<Micros, String> {
    const SR: f64 = 48_000.0;
    let kind = preset.trim().to_ascii_lowercase();
    let default_dur = match kind.as_str() {
        "whoosh" | "swoosh" => 0.45,
        "riser" | "swell" => 1.20,
        "pop" | "click" | "blip" => 0.16,
        "chime" | "ding" | "bell" => 0.90,
        other => {
            return Err(format!(
                "unknown sfx preset '{other}' (supported: whoosh, riser, pop, chime)"
            ));
        }
    };
    let dur_s = duration_override_s.unwrap_or(default_dur).clamp(0.06, 6.0);
    let frames = ((dur_s * SR).round() as usize).max(1);
    let mut pcm = vec![0.0_f32; frames * 2];

    // Deterministic Xorshift64 white-noise generator for silky stereo air textures.
    let mut rng_l: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rng_r: u64 = 0xBF58_476D_1CE4_E5B9;
    let next_noise = |state: &mut u64| -> f64 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        ((x >> 11) as f64 / ((1u64 << 53) as f64)) * 2.0 - 1.0
    };

    // Simple 2-pole resonant lowpass/bandpass state for L/R channels.
    let (mut lp_l, mut bp_l) = (0.0_f64, 0.0_f64);
    let (mut lp_r, mut bp_r) = (0.0_f64, 0.0_f64);
    let mut phase = 0.0_f64;

    for (i, frame) in pcm.chunks_exact_mut(2).enumerate() {
        let t = (i as f64) / SR;
        let u = (t / dur_s).clamp(0.0, 1.0);
        let (sl, sr) = match kind.as_str() {
            "whoosh" | "swoosh" => {
                // Smooth symmetric bell envelope + upward-then-downward bandpass air sweep.
                let env = (std::f64::consts::PI * u).sin().powf(1.6);
                let cutoff_hz = 220.0 + 3_200.0 * (std::f64::consts::PI * u).sin().powf(1.2);
                let f = (2.0 * (std::f64::consts::PI * cutoff_hz / SR).sin()).clamp(0.01, 0.75);
                let q = 0.45;
                let nl = next_noise(&mut rng_l);
                let nr = next_noise(&mut rng_r);
                let hp_l = nl - lp_l - q * bp_l;
                bp_l += f * hp_l;
                lp_l += f * bp_l;
                let hp_r = nr - lp_r - q * bp_r;
                bp_r += f * hp_r;
                lp_r += f * bp_r;
                // Gentle stereo pan sweep L -> R
                let pan_l = (1.0 - 0.35 * u).clamp(0.4, 1.0);
                let pan_r = (0.65 + 0.35 * u).clamp(0.4, 1.0);
                (bp_l * env * 0.75 * pan_l, bp_r * env * 0.75 * pan_r)
            }
            "riser" | "swell" => {
                // Exponential rise + bright shimmer + crisp tail cutoff.
                let fade_out = if u > 0.92 {
                    ((1.0 - u) / 0.08).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let env = u.powf(2.2) * fade_out;
                let freq = 140.0 * (12.0_f64).powf(u);
                phase += 2.0 * std::f64::consts::PI * freq / SR;
                let tone = 0.38 * phase.sin() + 0.16 * (phase * 2.0).sin();
                let cutoff_hz = 300.0 + 5_500.0 * u * u;
                let f = (2.0 * (std::f64::consts::PI * cutoff_hz / SR).sin()).clamp(0.01, 0.8);
                let q = 0.55;
                let nl = next_noise(&mut rng_l);
                let nr = next_noise(&mut rng_r);
                bp_l += f * (nl - lp_l - q * bp_l);
                lp_l += f * bp_l;
                bp_r += f * (nr - lp_r - q * bp_r);
                lp_r += f * bp_r;
                ((tone + 0.45 * bp_l) * env * 0.72, (tone + 0.45 * bp_r) * env * 0.72)
            }
            "pop" | "click" | "blip" => {
                // Crisp UI pop: rapid sine pitch drop from 920 Hz -> 220 Hz with clean exponential decay.
                let attack = (t / 0.004).min(1.0);
                let decay = (-t * 28.0).exp();
                let env = attack * decay;
                let freq = 220.0 + 700.0 * (-t * 45.0).exp();
                phase += 2.0 * std::f64::consts::PI * freq / SR;
                let s = phase.sin() * env * 0.78;
                (s, s)
            }
            _ => {
                // "chime" / "ding" / "bell": warm major-9th harmonic bell triad (C6, E6, G6, D7).
                let attack = (t / 0.008).min(1.0);
                let decay = (-t * 4.2).exp();
                let env = attack * decay;
                let tau = 2.0 * std::f64::consts::PI * t;
                let c6 = (tau * 1046.50).sin() * 0.45;
                let e6 = (tau * 1318.51).sin() * 0.28 * (-t * 1.4).exp();
                let g6 = (tau * 1567.98).sin() * 0.18 * (-t * 2.2).exp();
                let d7 = (tau * 2349.32).sin() * 0.09 * (-t * 3.5).exp();
                let base = (c6 + e6 + g6 + d7) * env * 0.75;
                // Subtle stereo shimmer detune
                let shimmer = (tau * 1048.50).sin() * 0.05 * env;
                (base + shimmer, base - shimmer)
            }
        };
        frame[0] = (sl as f32).clamp(-0.95, 0.95);
        frame[1] = (sr as f32).clamp(-0.95, 0.95);
    }

    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    write_canonical_wav_48k_stereo(out_path, &pcm)
        .map_err(|e| format!("failed to write procedural sfx wav '{}': {e}", out_path.display()))?;
    Ok(secs_to_us(dur_s))
}

#[allow(clippy::too_many_arguments)]
fn place_storyboard_sfx(
    project: &mut Project,
    sfx: &StoryboardSfx,
    anchor_us: Micros,
    a4_id: &project_model::TrackId,
    base_dir: Option<&Path>,
    sfx_cache_dir: &Path,
    asset_cache: &mut HashMap<PathBuf, AssetId>,
    tag: &str,
) -> Result<(), String> {
    let sfx_path = if let Some(ref raw_path) = sfx.path
        && !raw_path.trim().is_empty()
    {
        resolve_media_path(raw_path, base_dir)
    } else if let Some(ref preset) = sfx.preset
        && !preset.trim().is_empty()
    {
        let dur_tag = sfx
            .duration
            .map(|d| format!("_{}ms", (d.clamp(0.06, 6.0) * 1000.0).round() as u32))
            .unwrap_or_default();
        let clean_preset: String = preset
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let wav_path = sfx_cache_dir.join(format!("colliecut_sfx_{clean_preset}{dur_tag}.wav"));
        if !wav_path.is_file() {
            generate_procedural_sfx_wav(preset, sfx.duration, &wav_path)?;
        }
        wav_path
    } else {
        return Err(format!(
            "{tag}: sfx requires either 'path' or 'preset' (whoosh, riser, pop, chime)"
        ));
    };

    let asset_id = ensure_imported_asset(project, &sfx_path, asset_cache)?;
    let offset_us = (sfx.offset * MICROS_PER_SEC as f64).round() as Micros;
    let start_us = anchor_us.saturating_add(offset_us).max(0);
    let asset_dur_us = project
        .asset(&asset_id)
        .map(|a| a.duration_us)
        .unwrap_or(500_000);
    let desired_dur_us = sfx
        .duration
        .map(|d| asset_dur_us.min(secs_to_us(d.max(0.05))).max(50_000))
        .unwrap_or(asset_dur_us.max(50_000));
    let end_us = start_us.saturating_add(desired_dur_us);

    // Choose A4 if free over [start_us, end_us), otherwise spill cleanly onto A5+ so
    // layered SFX (e.g., beat whoosh + shot pop) never overwrite each other.
    let a4_idx = project
        .audio_tracks
        .iter()
        .position(|t| t.id == *a4_id)
        .unwrap_or(3);
    let mut target_track_id = None;
    for track in project.audio_tracks.iter().skip(a4_idx) {
        let overlaps = project.clips.iter().any(|c| {
            c.track_id == track.id && c.start_us < end_us && c.end_us() > start_us
        });
        if !overlaps {
            target_track_id = Some(track.id.clone());
            break;
        }
    }
    let target_track_id = target_track_id.unwrap_or_else(|| project.add_track(TrackKind::Audio));

    let resolved_sfx_enhance = match sfx.audio_enhance {
        Some(ref ae) => Some(
            ae.resolve(AudioEnhance::default())
                .map_err(|e| format!("{tag}: {e}"))?,
        ),
        None => None,
    };

    let inserted = project.insert_asset_at(&asset_id, Some(&target_track_id), start_us);
    let Some(sfx_cid) = inserted.first() else {
        return Err(format!("{tag}: failed to insert SFX clip onto SFX track"));
    };
    if let Some(sc) = project.clip_mut(sfx_cid) {
        sc.gain_db = sfx.gain_db.clamp(-48.0, 12.0);
        if let Some(pp) = sfx.preserve_pitch {
            sc.preserve_pitch = pp;
        }
        if let Some(ae) = resolved_sfx_enhance {
            sc.audio_enhance = ae;
        }
        if let Some(dur_s) = sfx.duration {
            sc.duration_us = sc.duration_us.min(secs_to_us(dur_s.max(0.05))).max(50_000);
        }
        sc.fade_in_us = 10_000.min(sc.duration_us / 6);
        sc.fade_out_us = 20_000.min(sc.duration_us / 4);
        sc.clamp_fades();
    }
    Ok(())
}

/// Compiles a declarative [`StoryboardSpec`] into `project` using Voiceover-First non-overlapping
/// pacing, GPU Delogo, cohesive color grading, transitions, karaoke captions, and `-14 LUFS` mix.
pub fn compile_storyboard_into_project(
    project: &mut Project,
    spec: &StoryboardSpec,
    base_dir: Option<&Path>,
    tts_cache_dir: Option<&Path>,
) -> Result<StoryboardCompileReport, String> {
    compile_storyboard_into_project_inner(
        project,
        spec,
        base_dir,
        tts_cache_dir,
        LibraryAccess::LazyDefault(None),
    )
}

/// Compiles a [`StoryboardSpec`] using an explicit optional [`AssetLibraryStore`] reference
/// instead of opening the default OS database (useful for isolated tests and callers holding a store).
pub fn compile_storyboard_into_project_with_library(
    project: &mut Project,
    spec: &StoryboardSpec,
    base_dir: Option<&Path>,
    tts_cache_dir: Option<&Path>,
    library: Option<&AssetLibraryStore>,
) -> Result<StoryboardCompileReport, String> {
    let access = match library {
        Some(store) => LibraryAccess::Borrowed(store),
        None => LibraryAccess::Unavailable,
    };
    compile_storyboard_into_project_inner(project, spec, base_dir, tts_cache_dir, access)
}

fn compile_storyboard_into_project_inner(
    project: &mut Project,
    spec: &StoryboardSpec,
    base_dir: Option<&Path>,
    tts_cache_dir: Option<&Path>,
    mut library: LibraryAccess<'_>,
) -> Result<StoryboardCompileReport, String> {
    if spec.beats.is_empty() {
        return Err("storyboard requires at least one beat".to_string());
    }
    for (idx, beat) in spec.beats.iter().enumerate() {
        if beat.shots.is_empty() {
            return Err(format!("storyboard beat #{} has zero shots", idx + 1));
        }
    }

    let brand_frame_track_idx: Option<usize> = if let Some(ref bf) = spec.brand_frame {
        if bf.template.trim().is_empty() {
            return Err("brand_frame.template must not be empty".to_string());
        }
        if let Some(start_s) = bf.start
            && (!start_s.is_finite() || start_s < 0.0)
        {
            return Err(format!(
                "brand_frame.start must be a finite non-negative number, got {start_s}"
            ));
        }
        if let Some(after_beat) = bf.start_after_beat
            && (after_beat == 0 || after_beat > spec.beats.len())
        {
            return Err(format!(
                "brand_frame.start_after_beat ({after_beat}) is out of range for storyboard with {} beat(s) (expected 1..={})",
                spec.beats.len(),
                spec.beats.len()
            ));
        }
        if let Some(BrandFrameDuration::Seconds(d)) = bf.duration
            && (!d.is_finite() || d <= 0.0)
        {
            return Err(format!(
                "brand_frame.duration must be > 0 seconds, got {d}"
            ));
        }
        if let Some(end_s) = bf.end
            && (!end_s.is_finite() || end_s <= 0.0)
        {
            return Err(format!(
                "brand_frame.end must be a finite positive number, got {end_s}"
            ));
        }
        Some(parse_brand_frame_track_index(bf.track.as_deref())?)
    } else {
        None
    };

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

    // Ensure dedicated tracks: V1 (primary video), V2 (titles/overlays), V3 (secondary overlays),
    // plus any higher target track requested by `brand_frame.track` (e.g. V4) BEFORE the beat loop
    // and post-beat letterbox/subtitles/title_cards tracks are appended, plus A1..A4.
    let min_video_tracks = brand_frame_track_idx.map_or(3, |idx| (idx + 1).max(3));
    while project.video_tracks.len() < min_video_tracks {
        project.add_track(TrackKind::Video);
    }
    while project.audio_tracks.len() < 4 {
        project.add_track(TrackKind::Audio);
    }
    let v1_id = project.video_tracks[0].id.clone();
    let v2_id = project.video_tracks[1].id.clone();
    let v3_id = project.video_tracks[2].id.clone();
    let a2_id = project.audio_tracks[1].id.clone();
    let a3_id = project.audio_tracks[2].id.clone();
    let a4_id = project.audio_tracks[3].id.clone();
    let effective_tts_cache_dir = tts_cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::temp_dir().join("colliecut_tts_cache"));
    let _ = std::fs::create_dir_all(&effective_tts_cache_dir);
    let sfx_cache_dir = effective_tts_cache_dir.clone();
    let cards_dir = base_dir
        .map(|d| d.join("cards"))
        .unwrap_or_else(|| sfx_cache_dir.clone());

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

    let tts_default_audio_enhance = match spec.tts.audio_enhance {
        Some(ref ae) => Some(
            ae.resolve(AudioEnhance::default())
                .map_err(|e| format!("tts.audio_enhance: {e}"))?,
        ),
        None => None,
    };

    let mut asset_cache = HashMap::new();
    let mut cursor_us: Micros = if spec.clear_existing {
        0
    } else {
        project.duration_us()
    };

    let mut shot_count = 0usize;
    let mut voiceover_count = 0usize;
    let mut tts_cache_hits = 0usize;
    let mut tts_cache_misses = 0usize;
    let mut delogo_count = 0usize;
    let mut title_count = 0usize;
    let mut subtitle_count = 0usize;
    let mut overlay_count = 0usize;
    let mut sfx_count = 0usize;
    let mut warnings: Vec<String> = Vec::new();
    let mut beat_summaries = Vec::with_capacity(spec.beats.len());
    let mut all_v1_shot_ids: Vec<ClipId> = Vec::new();

    if let Some(ref global_look) = spec.look {
        validate_look_name(global_look, "storyboard.look", &mut warnings);
    }

    let mut bf_known_start_us: Option<Micros> = spec.brand_frame.as_ref().and_then(|bf| {
        if let Some(start_s) = bf.start {
            Some(secs_to_us(start_s))
        } else if bf.start_after_beat.is_none() {
            Some(0)
        } else {
            None
        }
    });
    let bf_reserved_span_overlaps =
        |bf_start_opt: Option<Micros>, clip_start_us: Micros, clip_end_us: Micros| -> bool {
            let (Some(bf), Some(bf_start_us)) = (spec.brand_frame.as_ref(), bf_start_opt) else {
                return false;
            };
            let bf_known_end_us = match bf.duration {
                Some(BrandFrameDuration::Seconds(d)) => {
                    Some(bf_start_us.saturating_add(secs_to_us(d)))
                }
                _ => bf.end.map(secs_to_us),
            };
            clip_end_us > bf_start_us
                && bf_known_end_us.is_none_or(|bf_end_us| clip_start_us < bf_end_us)
        };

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

            let cache_key = tts_content_cache_key(
                default_provider,
                spec.tts.plugin_id.as_deref(),
                &voice,
                speed,
                instruct.as_deref(),
                ref_audio.as_deref(),
                spec.tts.model.as_deref(),
                vo_text,
            );
            let output_path = effective_tts_cache_dir.join(format!("tts_{cache_key}.wav"));
            let transcript_cache_path =
                effective_tts_cache_dir.join(format!("tts_{cache_key}.transcript.json"));

            let cached_hit = if output_path.is_file()
                && std::fs::metadata(&output_path)
                    .map(|m| m.len() > 64)
                    .unwrap_or(false)
                && transcript_cache_path.is_file()
            {
                std::fs::read_to_string(&transcript_cache_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<project_model::Transcript>(&s).ok())
                    .and_then(|tr| {
                        probe_media(&output_path).ok().map(|probed| (probed, tr))
                    })
            } else {
                None
            };

            let (final_wav_path, probed, transcript, vo_dur_us) =
                if let Some((probed, tr)) = cached_hit {
                    tts_cache_hits += 1;
                    let dur_us = probed.duration_us.max(200_000);
                    (output_path, probed, tr, dur_us)
                } else {
                    let req = TtsRequest {
                        text: vo_text.to_string(),
                        provider: default_provider,
                        voice,
                        speed,
                        output_path: output_path.clone(),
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
                    if let Ok(json_tr) = serde_json::to_string(&tts_out.transcript) {
                        let _ = std::fs::write(&transcript_cache_path, json_tr);
                    }
                    tts_cache_misses += 1;
                    let dur_us = tts_out.duration_us.max(probed.duration_us);
                    (tts_out.path, probed, tts_out.transcript, dur_us)
                };

            let vo_name = final_wav_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("beat_{}_vo.wav", idx + 1));
            let vo_asset = MediaAsset {
                id: AssetId::new(),
                path: final_wav_path.to_string_lossy().into_owned(),
                relative_path: None,
                name: vo_name,
                kind: probed.kind,
                duration_us: vo_dur_us,
                width: probed.width,
                height: probed.height,
                fps: probed.fps,
                has_audio: true,
            };
            let vo_asset_id = vo_asset.id.clone();
            project.assets.push(vo_asset);
            project.set_asset_transcript(vo_asset_id.clone(), transcript);
            let mut vo_audio_enhance = tts_default_audio_enhance;
            if let Some(ref beat_ae) = beat.audio_enhance {
                let base = vo_audio_enhance.unwrap_or_default();
                vo_audio_enhance = Some(
                    beat_ae
                        .resolve(base)
                        .map_err(|e| format!("beat #{} audio_enhance: {e}", idx + 1))?,
                );
            }
            if let Some(vo_ae) = vo_spec.audio_enhance() {
                let base = vo_audio_enhance.unwrap_or_default();
                vo_audio_enhance = Some(
                    vo_ae
                        .resolve(base)
                        .map_err(|e| format!("beat #{} voiceover: {e}", idx + 1))?,
                );
            }
            let vo_preserve_pitch = vo_spec
                .preserve_pitch()
                .or(beat.preserve_pitch)
                .or(spec.tts.preserve_pitch);

            let inserted = project.insert_asset_at(&vo_asset_id, Some(&a2_id), vo_start_us);
            if inserted.is_empty() {
                return Err(format!("beat #{} failed to place TTS clip on A2", idx + 1));
            }
            if let Some(vo_cid) = inserted.first()
                && let Some(vc) = project.clip_mut(vo_cid)
            {
                vc.captioned = true;
                if let Some(pp) = vo_preserve_pitch {
                    vc.preserve_pitch = pp;
                }
                if let Some(ae) = vo_audio_enhance {
                    vc.audio_enhance = ae;
                }
            }
            voiceover_count += 1;

            let min_dur_us = beat.duration.map(secs_to_us).unwrap_or(0);
            let natural_us = lead_pad_us
                .saturating_add(vo_dur_us)
                .saturating_add(tail_breath_us);
            (
                Some(us_to_secs(vo_start_us)),
                Some(us_to_secs(vo_dur_us)),
                natural_us.max(min_dur_us).max(200_000),
            )
        } else {
            let explicit_shot_durs: Vec<Option<f64>> = beat
                .shots
                .iter()
                .map(|s| match s.duration {
                    Some(ShotDuration::Seconds(sec)) => Some(sec.max(0.1)),
                    Some(ShotDuration::Auto) => {
                        let spd = f64::from(s.speed.unwrap_or(1.0).clamp(0.1, 8.0));
                        if let Some(se) = s.source_end {
                            Some(((se - s.source_start) / spd).max(0.1))
                        } else if !s.path.trim().is_empty() {
                            resolve_storyboard_media_path(
                                &s.path,
                                base_dir,
                                &mut library,
                                &format!("beat #{}", idx + 1),
                            )
                            .ok()
                            .and_then(|p| probe_media(&p).ok())
                            .map(|info| {
                                let total = (info.duration_us.max(0) as f64) / 1_000_000.0;
                                if total > s.source_start + 0.1 {
                                    ((total - s.source_start) / spd).max(0.1)
                                } else {
                                    3.0
                                }
                            })
                            .or(Some(3.0))
                        } else {
                            Some(3.0)
                        }
                    }
                    None => None,
                })
                .collect();
            let dur_s = if let Some(bd) = beat.duration {
                bd.max(0.25)
            } else if explicit_shot_durs.iter().any(Option::is_some) {
                explicit_shot_durs
                    .iter()
                    .map(|d| d.unwrap_or(3.0))
                    .sum::<f64>()
                    .max(0.25)
            } else {
                3.0
            };
            (None, None, secs_to_us(dur_s))
        };

        // 2. Place visual shot(s) spanning [beat_start_us, beat_start_us + beat_dur_us]
        let has_shot_duration = beat.shots.iter().any(|s| s.duration.is_some());
        let weights: Vec<f64> = beat
            .shots
            .iter()
            .map(|s| {
                if let Some(frac) = s.fraction {
                    return frac.max(0.01);
                }
                if has_shot_duration {
                    match s.duration {
                        Some(ShotDuration::Seconds(sec)) => return sec.max(0.1),
                        Some(ShotDuration::Auto) => {
                            let spd = f64::from(s.speed.unwrap_or(1.0).clamp(0.1, 8.0));
                            if let Some(se) = s.source_end {
                                return ((se - s.source_start) / spd).max(0.1);
                            }
                            if !s.path.trim().is_empty()
                                && let Ok(p) = resolve_storyboard_media_path(
                                    &s.path,
                                    base_dir,
                                    &mut library,
                                    &format!("beat #{}", idx + 1),
                                )
                                && let Ok(info) = probe_media(&p)
                            {
                                let total = (info.duration_us.max(0) as f64) / 1_000_000.0;
                                if total > s.source_start + 0.1 {
                                    return ((total - s.source_start) / spd).max(0.1);
                                }
                            }
                            return 3.0;
                        }
                        None => return 3.0,
                    }
                }
                1.0
            })
            .collect();
        let weight_sum: f64 = weights.iter().sum::<f64>().max(0.01);

        let mut shot_cursor_us = beat_start_us;
        let beat_end_us = beat_start_us.saturating_add(beat_dur_us);
        if let Some(ref bf) = spec.brand_frame
            && bf.start.is_none()
            && bf.start_after_beat == Some(idx + 1)
        {
            bf_known_start_us = Some(beat_end_us);
        }
        let mut shot_clip_ids = Vec::with_capacity(beat.shots.len());

        for (s_idx, shot) in beat.shots.iter().enumerate() {
            let s_dur_us = if s_idx + 1 == beat.shots.len() {
                beat_end_us.saturating_sub(shot_cursor_us).max(100_000)
            } else {
                ((beat_dur_us as f64) * (weights[s_idx] / weight_sum))
                    .round()
                    .max(100_000.0) as Micros
            };
            let mut shot_template_binding: Option<SvgTemplateBinding> = None;
            let mut is_file_backed_shot = false;
            let media_path = if let Some(ref tpl_id) = shot.template
                && !tpl_id.trim().is_empty()
            {
                let binding = SvgTemplateBinding {
                    template: tpl_id.trim().to_string(),
                    preset: shot
                        .preset
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    width: project.width,
                    height: project.height,
                    params: shot.params.clone(),
                };
                let (svg_path, tpl_warnings) =
                    materialize_template_svg(&binding, &cards_dir, base_dir).map_err(|e| {
                        format!(
                            "beat #{} shot #{} template '{}' failed: {e}",
                            idx + 1,
                            s_idx + 1,
                            binding.template
                        )
                    })?;
                for w in tpl_warnings {
                    warnings.push(format!("beat #{} shot #{}: {w}", idx + 1, s_idx + 1));
                }
                shot_template_binding = Some(binding);
                svg_path
            } else if let Some(ref inline_svg) = shot.svg {
                materialize_inline_svg(inline_svg, &sfx_cache_dir, "shot")?
            } else if !shot.path.trim().is_empty() {
                is_file_backed_shot = true;
                resolve_storyboard_media_path(
                    &shot.path,
                    base_dir,
                    &mut library,
                    &format!("beat #{} shot #{}", idx + 1, s_idx + 1),
                )?
            } else {
                return Err(format!(
                    "beat #{} shot #{} must specify 'path', 'svg', or 'template'",
                    idx + 1,
                    s_idx + 1
                ));
            };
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
            let mut speed = f64::from(shot.speed.unwrap_or(1.0).clamp(0.1, 8.0));
            let shot_dur_s = us_to_secs(s_dur_us);

            // Hard source_end boundary guard: never let a shot accidentally spill past source_end
            // into an unrelated scene or watermarked tail.
            if let Some(src_end) = shot.source_end {
                let avail_s = src_end - shot.source_start;
                if avail_s > 0.05 {
                    let consumed_s = shot_dur_s * speed;
                    if consumed_s > avail_s + 0.005 {
                        let clamped_speed = (avail_s / shot_dur_s).clamp(0.25, 1.0);
                        warnings.push(format!(
                            "beat #{} shot #{}: source window [{:.2}s..{:.2}s] ({:.2}s) shorter than shot ({:.2}s @ {:.2}x); auto-adjusted speed to {:.2}x",
                            idx + 1,
                            s_idx + 1,
                            shot.source_start,
                            src_end,
                            avail_s,
                            shot_dur_s,
                            speed,
                            clamped_speed
                        ));
                        speed = clamped_speed;
                    }
                } else {
                    warnings.push(format!(
                        "beat #{} shot #{}: ignored invalid source_end ({:.2}s <= source_start {:.2}s)",
                        idx + 1,
                        s_idx + 1,
                        src_end,
                        shot.source_start
                    ));
                }
            }

            if let Some([min_spd, max_spd]) = spec.speed_guard {
                let lo = min_spd.min(max_spd);
                let hi = min_spd.max(max_spd);
                let is_video = project
                    .asset(&asset_id)
                    .is_some_and(|a| a.kind == MediaKind::Video);
                if is_video && (speed < lo - 1e-3 || speed > hi + 1e-3) {
                    return Err(format!(
                        "beat #{} shot #{} ('{}'): effective playback speed {:.2}x violates speed_guard [{:.2}x, {:.2}x] (shot {:.2}s, source [{:.2}s..{:?}s])",
                        idx + 1,
                        s_idx + 1,
                        shot.path,
                        speed,
                        lo,
                        hi,
                        shot_dur_s,
                        shot.source_start,
                        shot.source_end
                    ));
                }
            }

            let shot_tag = format!("beat #{} shot #{}", idx + 1, s_idx + 1);
            let shot_blend_mode = match shot.blend_mode {
                Some(ref bm) => Some(parse_storyboard_blend_mode(bm, &shot_tag)?),
                None => None,
            };
            let shot_audio_enhance = match shot.audio_enhance {
                Some(ref ae) => Some(
                    ae.resolve(AudioEnhance::default())
                        .map_err(|e| format!("{shot_tag}: {e}"))?,
                ),
                None => None,
            };

            let linked_audio_id = project.clip(&cid).and_then(|c| c.link_id.clone());

            if let Some(c) = project.clip_mut(&cid) {
                c.source_start_us = src_start_us;
                c.duration_us = s_dur_us;
                c.speed = speed;
                if let Some(pp) = shot.preserve_pitch {
                    c.preserve_pitch = pp;
                }
                if let Some(ae) = shot_audio_enhance {
                    c.audio_enhance = ae;
                }
                if let Some(binding) = shot_template_binding {
                    c.svg_template = Some(binding);
                }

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
                if let Some(ref shot_look) = shot.look {
                    validate_look_name(
                        shot_look,
                        &format!("beat #{} shot #{}", idx + 1, s_idx + 1),
                        &mut warnings,
                    );
                }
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

                // Creative GPU Effects + Multi-Region Delogo (up to 4 simultaneous GPU boxes)
                let mut fx = ClipEffects::default();
                if let Some(v) = shot.vignette.or(spec.vignette) {
                    fx.vignette = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.film_grain.or(spec.film_grain) {
                    fx.film_grain = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.bloom.or(spec.bloom) {
                    fx.bloom = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.chromatic_aberration {
                    fx.chromatic_aberration = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.glitch {
                    fx.glitch = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.light_leak.or(spec.light_leak) {
                    fx.light_leak = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.camera_shake {
                    fx.camera_shake = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.vhs {
                    fx.vhs = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.corner_radius {
                    fx.corner_radius = v.clamp(0.0, 0.5);
                }
                if let Some(v) = shot.blur_radius {
                    fx.blur_radius = v.clamp(0.0, 1.0);
                }
                if let Some(v) = shot.crop_left {
                    fx.crop_left = v.clamp(0.0, 0.95);
                }
                if let Some(v) = shot.crop_right {
                    fx.crop_right = v.clamp(0.0, 0.95);
                }
                if let Some(v) = shot.crop_top {
                    fx.crop_top = v.clamp(0.0, 0.95);
                }
                if let Some(v) = shot.crop_bottom {
                    fx.crop_bottom = v.clamp(0.0, 0.95);
                }
                if let Some(ref fm) = shot.fit_mode {
                    if let Some(parsed) = project_model::FitMode::from_str_loose(fm) {
                        fx.fit_mode = parsed;
                    } else {
                        warnings.push(format!(
                            "beat #{} shot #{}: unknown fit_mode '{fm}' (use fit, fill, or contain_blurred_bg)",
                            idx + 1,
                            s_idx + 1
                        ));
                    }
                }
                if let Some(bm) = shot_blend_mode {
                    fx.blend_mode = bm;
                }
                if let Some(v) = shot.rotation_deg {
                    fx.rotation_deg = v;
                }
                let mut merged_delogos: Vec<DelogoRegion> = Vec::new();
                if let Some(d) = shot.delogo {
                    merged_delogos.push(DelogoRegion {
                        x: d.x.clamp(0.0, 0.995),
                        y: d.y.clamp(0.0, 0.995),
                        w: d.w.clamp(0.004, 1.0),
                        h: d.h.clamp(0.004, 1.0),
                        feather: d.feather.clamp(0.001, 0.08),
                        mode: d.mode.unwrap_or(DelogoMode::EdgeInpaint),
                    });
                }
                for d in &shot.delogos {
                    merged_delogos.push(DelogoRegion {
                        x: d.x.clamp(0.0, 0.995),
                        y: d.y.clamp(0.0, 0.995),
                        w: d.w.clamp(0.004, 1.0),
                        h: d.h.clamp(0.004, 1.0),
                        feather: d.feather.clamp(0.001, 0.08),
                        mode: d.mode.unwrap_or(DelogoMode::EdgeInpaint),
                    });
                }
                if merged_delogos.len() > 4 {
                    warnings.push(format!(
                        "beat #{} shot #{}: {} delogo regions specified, GPU supports up to 4 per clip; extra regions truncated",
                        idx + 1,
                        s_idx + 1,
                        merged_delogos.len()
                    ));
                    merged_delogos.truncate(4);
                }
                if merged_delogos.is_empty()
                    && shot.inherit_delogo
                    && is_file_backed_shot
                    && let Some(store) = library.try_store()
                    && let Ok(Some(memory)) = store.lookup_memory_by_path(&media_path)
                    && !memory.delogos.is_empty()
                {
                    merged_delogos.extend(memory.delogos.into_iter().take(4));
                    warnings.push(format!(
                        "beat #{} shot #{} inherited {} delogo region(s) from asset library",
                        idx + 1,
                        s_idx + 1,
                        merged_delogos.len()
                    ));
                }
                if !merged_delogos.is_empty() {
                    delogo_count += merged_delogos.len();
                    fx.set_delogos(&merged_delogos);
                }
                if !fx.is_identity() {
                    c.effects = Some(fx);
                }

                // Incoming Transition
                if let Some(ref tr_spec) = shot.transition {
                    let kind = TransitionKind::from_slug(&tr_spec.kind);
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
                        if let Some(pp) = shot.preserve_pitch {
                            ac.preserve_pitch = pp;
                        }
                        if let Some(ae) = shot_audio_enhance {
                            ac.audio_enhance = ae;
                        }
                    }
                }
            }

            // Optional shot-entry SFX on A4
            if let Some(ref sfx) = shot.sfx {
                place_storyboard_sfx(
                    project,
                    sfx,
                    shot_cursor_us,
                    &a4_id,
                    base_dir,
                    &sfx_cache_dir,
                    &mut asset_cache,
                    &format!("beat #{} shot #{}", idx + 1, s_idx + 1),
                )?;
                sfx_count += 1;
            }

            shot_clip_ids.push(cid.as_str().to_string());
            all_v1_shot_ids.push(cid);
            shot_count += 1;
            shot_cursor_us = shot_cursor_us.saturating_add(s_dur_us);
        }

        // 3. Optional beat title overlay on V2 (auto-spills to V3+ if V2 is reserved by brand_frame)
        let has_beat_title = beat
            .title
            .as_ref()
            .is_some_and(|t| !t.text.trim().is_empty());
        if let Some(ref title) = beat.title
            && !title.text.trim().is_empty()
        {
            let title_v2_reserved = brand_frame_track_idx == Some(1)
                && bf_reserved_span_overlaps(bf_known_start_us, beat_start_us, beat_end_us);
            let title_track_id = if title_v2_reserved {
                let mut chosen = None;
                for (t_idx, track) in project.video_tracks.iter().enumerate().skip(2) {
                    let reserved_here = brand_frame_track_idx == Some(t_idx)
                        && bf_reserved_span_overlaps(
                            bf_known_start_us,
                            beat_start_us,
                            beat_end_us,
                        );
                    if reserved_here {
                        continue;
                    }
                    let overlaps = project.clips.iter().any(|c| {
                        c.track_id == track.id
                            && c.start_us < beat_end_us
                            && c.end_us() > beat_start_us
                    });
                    if !overlaps {
                        chosen = Some(track.id.clone());
                        break;
                    }
                }
                chosen.unwrap_or_else(|| project.add_track(TrackKind::Video))
            } else {
                v2_id.clone()
            };
            let title_blend_mode = match title.blend_mode {
                Some(ref bm) => Some(parse_storyboard_blend_mode(
                    bm,
                    &format!("beat #{} title", idx + 1),
                )?),
                None => None,
            };
            if let Some(tid) = project.insert_text_clip(
                title.text.trim().to_string(),
                Some(&title_track_id),
                beat_start_us,
                beat_dur_us,
            ) {
                if let Some(tc) = project.clip_mut(&tid) {
                    if let Some(ref font) = title.font
                        && !font.trim().is_empty()
                    {
                        tc.text.font_name = font.trim().to_string();
                    }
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
                    if let Some(ref anim_raw) = title.animation
                        && let Some(anim) = project_model::TextAnimation::from_slug(anim_raw)
                    {
                        tc.text.animation = anim;
                    }
                    if let Some(bm) = title_blend_mode
                        && !bm.is_default()
                    {
                        tc.effects
                            .get_or_insert_with(ClipEffects::default)
                            .blend_mode = bm;
                    }
                    tc.fade_in_us = 200_000.min(beat_dur_us / 4);
                    tc.fade_out_us = 200_000.min(beat_dur_us / 4);
                }
                title_count += 1;
            }
        }

        // 3b. Optional visual overlays (PiP, PNG/SVG badges, inline SVG frames, SVG templates, Remotion graphics, chroma-key) on V2/V3+
        for (o_idx, ov) in beat.overlays.iter().enumerate() {
            let mut ov_template_binding: Option<SvgTemplateBinding> = None;
            let ov_path = if let Some(ref tpl_id) = ov.template
                && !tpl_id.trim().is_empty()
            {
                let mut params = ov.params.clone();
                let preset_norm = ov
                    .preset
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if tpl_id.trim() == "story_card"
                    && preset_norm.as_deref() == Some("cinema_scrim")
                    && spec.brand_frame.is_some()
                    && !params.contains_key("transparent_matte")
                {
                    params.insert(
                        "transparent_matte".to_string(),
                        serde_json::Value::Bool(true),
                    );
                }
                let binding = SvgTemplateBinding {
                    template: tpl_id.trim().to_string(),
                    preset: preset_norm,
                    width: project.width,
                    height: project.height,
                    params,
                };
                let (svg_path, tpl_warnings) =
                    materialize_template_svg(&binding, &cards_dir, base_dir).map_err(|e| {
                        format!(
                            "beat #{} overlay #{} template '{}' failed: {e}",
                            idx + 1,
                            o_idx + 1,
                            binding.template
                        )
                    })?;
                for w in tpl_warnings {
                    warnings.push(format!("beat #{} overlay #{}: {w}", idx + 1, o_idx + 1));
                }
                ov_template_binding = Some(binding);
                svg_path
            } else if let Some(ref inline_svg) = ov.svg {
                materialize_inline_svg(inline_svg, &sfx_cache_dir, "overlay")?
            } else if !ov.path.trim().is_empty() {
                resolve_storyboard_media_path(
                    &ov.path,
                    base_dir,
                    &mut library,
                    &format!("beat #{} overlay #{}", idx + 1, o_idx + 1),
                )?
            } else {
                return Err(format!(
                    "beat #{} overlay #{} must specify 'path', 'svg', or 'template'",
                    idx + 1,
                    o_idx + 1
                ));
            };
            let ov_asset_id = ensure_imported_asset(project, &ov_path, &mut asset_cache)?;
            let start_off_us = secs_to_us(ov.start_offset.max(0.0)).min(beat_dur_us.saturating_sub(50_000));
            let ov_start_us = beat_start_us.saturating_add(start_off_us);
            let remaining_us = beat_end_us.saturating_sub(ov_start_us).max(100_000);
            let ov_dur_us = ov
                .duration
                .map(|d| secs_to_us(d.max(0.1)))
                .unwrap_or(remaining_us);

            let ov_end_us = ov_start_us.saturating_add(ov_dur_us);
            let ov_overlaps_bf = bf_reserved_span_overlaps(bf_known_start_us, ov_start_us, ov_end_us);
            let ov_v2_reserved = brand_frame_track_idx == Some(1) && ov_overlaps_bf;
            let ov_v3_reserved = brand_frame_track_idx == Some(2) && ov_overlaps_bf;
            let v3_occupied = project.clips.iter().any(|c| {
                c.track_id == v3_id && c.start_us < ov_end_us && c.end_us() > ov_start_us
            });
            let target_track_id = match ov.track.as_deref().map(str::trim) {
                Some(t) if t.eq_ignore_ascii_case("v3") && !ov_v3_reserved && !v3_occupied => {
                    v3_id.clone()
                }
                Some(t)
                    if t.eq_ignore_ascii_case("v2") && !has_beat_title && !ov_v2_reserved =>
                {
                    v2_id.clone()
                }
                _ => {
                    let min_idx = if has_beat_title || ov_v2_reserved { 2 } else { 1 };
                    let mut chosen = None;
                    for (t_idx, track) in project.video_tracks.iter().enumerate().skip(min_idx) {
                        let reserved_here = brand_frame_track_idx == Some(t_idx) && ov_overlaps_bf;
                        if reserved_here {
                            continue;
                        }
                        let overlaps = project.clips.iter().any(|c| {
                            c.track_id == track.id && c.start_us < ov_end_us && c.end_us() > ov_start_us
                        });
                        if !overlaps {
                            chosen = Some(track.id.clone());
                            break;
                        }
                    }
                    chosen.unwrap_or_else(|| project.add_track(TrackKind::Video))
                }
            };

            let inserted = project.insert_asset_at(&ov_asset_id, Some(&target_track_id), ov_start_us);
            let Some(ov_cid) = inserted.first().cloned() else {
                return Err(format!(
                    "beat #{} overlay #{} failed to insert onto overlay track",
                    idx + 1,
                    o_idx + 1
                ));
            };

            // Remove any auto-linked camera audio from video overlays so PiP graphics stay silent.
            if inserted.len() > 1 {
                for extra_id in inserted.iter().skip(1) {
                    project.clips.retain(|c| c.id != *extra_id);
                }
            }

            let ov_blend_mode = match ov.blend_mode {
                Some(ref bm) => Some(parse_storyboard_blend_mode(
                    bm,
                    &format!("beat #{} overlay #{}", idx + 1, o_idx + 1),
                )?),
                None => None,
            };

            if let Some(oc) = project.clip_mut(&ov_cid) {
                oc.source_start_us = secs_to_us(ov.source_start);
                oc.duration_us = ov_dur_us;
                oc.fade_in_us = secs_to_us(ov.fade_in.max(0.0));
                oc.fade_out_us = secs_to_us(ov.fade_out.max(0.0));
                oc.clamp_fades();
                if let Some(binding) = ov_template_binding {
                    oc.svg_template = Some(binding);
                }

                let scale = ov.scale.unwrap_or(1.0).clamp(0.05, 8.0);
                let x = ov.x.unwrap_or(0.0).clamp(-2.0, 2.0);
                let y = ov.y.unwrap_or(0.0).clamp(-2.0, 2.0);
                let tr = ClipTransform {
                    scale,
                    x,
                    y,
                    zoom: None,
                };
                if !tr.is_identity() {
                    oc.transform = Some(tr);
                }

                if let Some(op) = ov.opacity {
                    let clamped_op = op.clamp(0.0, 1.0);
                    if (clamped_op - 1.0).abs() > 1e-4 {
                        let kf = oc.keyframes.get_or_insert_with(ClipKeyframes::default);
                        kf.opacity.set_point(0, clamped_op, EasingKind::Linear);
                    }
                }

                let mut fx = ClipEffects::default();
                if let Some(cr) = ov.corner_radius {
                    fx.corner_radius = cr.clamp(0.0, 0.5);
                }
                if let Some(rot) = ov.rotation_deg {
                    fx.rotation_deg = rot;
                }
                if let Some(bm) = ov_blend_mode {
                    fx.blend_mode = bm;
                }
                if let Some(ref ck) = ov.chroma_key {
                    fx.chroma_key_enabled = true;
                    if let Some(ref hex) = ck.color
                        && let Some(rgba) = parse_hex_color(hex)
                    {
                        fx.chroma_key_color = rgba;
                    }
                    if let Some(tol) = ck.tolerance {
                        fx.chroma_key_tolerance = tol.clamp(0.02, 0.8);
                    }
                    if let Some(soft) = ck.softness {
                        fx.chroma_key_softness = soft.clamp(0.01, 0.4);
                    }
                }
                if !fx.is_identity() {
                    oc.effects = Some(fx);
                }
            }
            overlay_count += 1;
        }

        // 3c. Optional beat-level SFX on A4
        if let Some(ref sfx) = beat.sfx {
            place_storyboard_sfx(
                project,
                sfx,
                beat_start_us,
                &a4_id,
                base_dir,
                &sfx_cache_dir,
                &mut asset_cache,
                &format!("beat #{}", idx + 1),
            )?;
            sfx_count += 1;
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

    // 4b. Global timeline fade-in / fade-out on first/last V1 shots
    if let Some(fade_in_s) = spec.fade_in
        && fade_in_s > 0.0
        && let Some(first_id) = all_v1_shot_ids.first()
        && let Some(c) = project.clip_mut(first_id)
    {
        c.fade_in_us = secs_to_us(fade_in_s);
        c.clamp_fades();
    }
    if let Some(fade_out_s) = spec.fade_out
        && fade_out_s > 0.0
        && let Some(last_id) = all_v1_shot_ids.last()
        && let Some(c) = project.clip_mut(last_id)
    {
        c.fade_out_us = secs_to_us(fade_out_s);
        c.clamp_fades();
    }

    // 4c. Optional BGM bed on A3 (placed before brand_frame so total_timeline_us includes BGM tail_pad)
    let mut bgm_end_us: Micros = 0;
    if let Some(ref bgm) = spec.bgm {
        let bgm_audio_enhance = match bgm.audio_enhance {
            Some(ref ae) => Some(
                ae.resolve(AudioEnhance::default())
                    .map_err(|e| format!("storyboard.bgm: {e}"))?,
            ),
            None => None,
        };
        let bgm_path =
            resolve_storyboard_media_path(&bgm.path, base_dir, &mut library, "storyboard.bgm")?;
        let bgm_asset_id = ensure_imported_asset(project, &bgm_path, &mut asset_cache)?;
        let bgm_dur_us = cursor_us.saturating_add(secs_to_us(bgm.tail_pad.max(0.0)));
        let inserted = project.insert_asset_at(&bgm_asset_id, Some(&a3_id), 0);
        if let Some(bgm_cid) = inserted.first()
            && let Some(bc) = project.clip_mut(bgm_cid)
        {
            bc.source_start_us = secs_to_us(bgm.source_start);
            bc.duration_us = bgm_dur_us.max(100_000);
            bc.gain_db = bgm.gain_db.clamp(-48.0, 12.0);
            if let Some(pp) = bgm.preserve_pitch {
                bc.preserve_pitch = pp;
            }
            if let Some(ae) = bgm_audio_enhance {
                bc.audio_enhance = ae;
            }
            bc.fade_in_us = secs_to_us(bgm.fade_in);
            bc.fade_out_us = secs_to_us(bgm.fade_out);
            bc.clamp_fades();
            bgm_end_us = bc.end_us();
        }
    }

    // 4d. Optional top-level persistent brand_frame (placed on V2 by default, below letterbox/subtitles/title_cards)
    if let Some(ref bf) = spec.brand_frame
        && let Some(target_idx) = brand_frame_track_idx
    {
        let total_timeline_us = cursor_us.max(bgm_end_us);
        let bf_start_us = bf_known_start_us.unwrap_or(0);
        let bf_end_us = match bf.duration {
            Some(BrandFrameDuration::Seconds(d)) => bf_start_us.saturating_add(secs_to_us(d)),
            _ => match bf.end {
                Some(end_s) => {
                    let end_us = secs_to_us(end_s);
                    if end_us <= bf_start_us {
                        return Err(format!(
                            "brand_frame.end ({end_s}s) must be greater than brand_frame start ({:.2}s)",
                            us_to_secs(bf_start_us)
                        ));
                    }
                    end_us
                }
                None => total_timeline_us,
            },
        };
        if bf_end_us <= bf_start_us {
            return Err(format!(
                "brand_frame start ({:.2}s) is at or past timeline end ({:.2}s); specify an explicit duration or earlier start",
                us_to_secs(bf_start_us),
                us_to_secs(total_timeline_us)
            ));
        }
        let bf_dur_us = bf_end_us.saturating_sub(bf_start_us).max(100_000);
        let bf_clip_end_us = bf_start_us.saturating_add(bf_dur_us);

        let binding = SvgTemplateBinding {
            template: bf.template.trim().to_string(),
            preset: bf
                .preset
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            width: project.width,
            height: project.height,
            params: bf.params.clone(),
        };
        let (bf_svg_path, tpl_warnings) =
            materialize_template_svg(&binding, &cards_dir, base_dir)
                .map_err(|e| format!("brand_frame template '{}' failed: {e}", binding.template))?;
        for w in tpl_warnings {
            warnings.push(format!("brand_frame: {w}"));
        }

        let bf_asset_id = ensure_imported_asset(project, &bf_svg_path, &mut asset_cache)?;
        let target_track_id = project.video_tracks[target_idx].id.clone();

        // Relocate any clips already on `target_track_id` that overlap `[bf_start_us, bf_clip_end_us)`
        // (e.g., an earlier beat overlay whose explicit duration extends into a `start_after_beat >= 2`
        // brand frame, or pre-existing clips when `clear_existing: false`) to the first non-overlapping
        // video track strictly above `target_idx`.
        let overlapping_indices: Vec<usize> = project
            .clips
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                (c.track_id == target_track_id
                    && c.start_us < bf_clip_end_us
                    && c.end_us() > bf_start_us)
                    .then_some(i)
            })
            .collect();
        for clip_idx in overlapping_indices {
            let clip_start = project.clips[clip_idx].start_us;
            let clip_end = project.clips[clip_idx].end_us();
            let mut dest_track_id = None;
            for track in project.video_tracks.iter().skip(target_idx + 1) {
                let overlaps = project.clips.iter().enumerate().any(|(other_idx, c)| {
                    other_idx != clip_idx
                        && c.track_id == track.id
                        && c.start_us < clip_end
                        && c.end_us() > clip_start
                });
                if !overlaps {
                    dest_track_id = Some(track.id.clone());
                    break;
                }
            }
            let dest_track_id =
                dest_track_id.unwrap_or_else(|| project.add_track(TrackKind::Video));
            project.clips[clip_idx].track_id = dest_track_id;
        }

        let bf_blend_mode = match bf.blend_mode {
            Some(ref bm) => Some(parse_storyboard_blend_mode(bm, "brand_frame")?),
            None => None,
        };
        let mut bf_clip = Clip::new(
            target_track_id,
            ClipKind::Image,
            Some(bf_asset_id),
            bf_start_us,
            bf_dur_us,
        );
        bf_clip.fade_in_us = secs_to_us(bf.fade_in.max(0.0));
        bf_clip.fade_out_us = secs_to_us(bf.fade_out.max(0.0));
        bf_clip.clamp_fades();
        if let Some(bm) = bf_blend_mode
            && !bm.is_default()
        {
            bf_clip
                .effects
                .get_or_insert_with(ClipEffects::default)
                .blend_mode = bm;
        }
        bf_clip.svg_template = Some(binding);
        project.clips.push(bf_clip);
        overlay_count += 1;
    }

    // 4e. Optional cinema letterbox matte (placed above video shots, overlays & brand_frame, below subtitles/titles)
    if let Some(ref lb_ratio) = spec.letterbox {
        match generate_letterbox_png(project.width, project.height, lb_ratio, &sfx_cache_dir) {
            Ok(Some(lb_path)) => {
                let lb_asset_id = ensure_imported_asset(project, &lb_path, &mut asset_cache)?;
                let lb_track_id = project.add_track(TrackKind::Video);
                let inserted = project.insert_asset_at(&lb_asset_id, Some(&lb_track_id), 0);
                if let Some(lb_cid) = inserted.first()
                    && let Some(lbc) = project.clip_mut(lb_cid)
                {
                    lbc.duration_us = cursor_us.max(100_000);
                }
                overlay_count += 1;
            }
            Ok(None) => {}
            Err(msg) => warnings.push(msg),
        }
    }

    // 4d. Optional independent timed subtitle/lyric track (.srt / .lrc) above letterbox
    if let Some(ref sub_cfg) = spec.subtitles
        && !sub_cfg.path.trim().is_empty()
    {
        let sub_path = resolve_media_path(&sub_cfg.path, base_dir);
        let cues = parse_subtitle_file(&sub_path, cursor_us)?;
        if cues.is_empty() {
            warnings.push(format!(
                "subtitles file '{}' contained zero timed entries",
                sub_path.display()
            ));
        } else {
            let sub_track_id = project.add_track(TrackKind::Text);
            let mut base_style = if let Some(ref preset_raw) = sub_cfg.preset {
                let preset = SubtitleStylePreset::from_slug(preset_raw).ok_or_else(|| {
                    format!(
                        "subtitles.preset: unknown preset '{preset_raw}' (use default, retro_poster_1964, bilingual_cinema, or editorial_minimal)"
                    )
                })?;
                preset.to_style()
            } else {
                let mut st = project_model::TextStyle::default();
                st.size = 46.0;
                st.y = 0.91;
                st.bold = false;
                st.color = Rgba {
                    r: 0.95,
                    g: 0.90,
                    b: 0.78,
                    a: 0.96,
                };
                st
            };

            if let Some(ref font) = sub_cfg.font
                && !font.trim().is_empty()
            {
                base_style.font_name = resolve_font_hint(font, base_dir);
            }
            if let Some(sz) = sub_cfg.size {
                base_style.size = sz.clamp(16.0, 240.0);
            }
            if let Some(x) = sub_cfg.x {
                base_style.x = x.clamp(0.05, 0.95);
            }
            if let Some(y) = sub_cfg.y {
                base_style.y = y.clamp(0.05, 0.96);
            }
            if let Some(bold) = sub_cfg.bold {
                base_style.bold = bold;
            }
            if let Some(ref hex) = sub_cfg.color
                && let Some(rgba) = parse_hex_color(hex)
            {
                base_style.color = rgba;
            }
            if let Some(sh) = sub_cfg.shadow_opacity {
                base_style.shadow_opacity = sh.clamp(0.0, 1.0);
            }
            if let Some(ls) = sub_cfg.letter_spacing {
                base_style.letter_spacing = ls.clamp(-8.0, 48.0);
            }
            if let Some(ref hex) = sub_cfg.stroke_color {
                base_style.stroke_color = Some(
                    parse_hex_color(hex)
                        .ok_or_else(|| format!("subtitles.stroke_color: invalid color '{hex}'"))?,
                );
            }
            if let Some(sw) = sub_cfg.stroke_width {
                base_style.stroke_width = sw.clamp(0.0, 16.0);
            }
            if let Some(ref layout_raw) = sub_cfg.layout {
                base_style.layout = TextLayoutMode::from_slug(layout_raw).ok_or_else(|| {
                    format!(
                        "subtitles.layout: unknown layout '{layout_raw}' (use centered or split_columns)"
                    )
                })?;
            }
            if let Some(ref sep) = sub_cfg.column_separator
                && !sep.is_empty()
            {
                base_style.column_separator = sep.clone();
            }
            if let Some(cg) = sub_cfg.column_gap {
                base_style.column_gap = cg.clamp(0.0, 240.0);
            }
            if let Some(ref anim_raw) = sub_cfg.animation
                && let Some(anim) = project_model::TextAnimation::from_slug(anim_raw)
            {
                base_style.animation = anim;
            }
            if let Some(ref band_spec) = sub_cfg.bg_band {
                base_style.bg_band = Some(band_spec.to_model("subtitles")?);
            }
            if let Some(ref sl) = sub_cfg.sub_line {
                let mut sub = base_style.sub_line.unwrap_or_default();
                if let Some(ref f) = sl.font
                    && !f.trim().is_empty()
                {
                    sub.font_name = resolve_font_hint(f, base_dir);
                }
                if let Some(b) = sl.bold {
                    sub.bold = b;
                }
                if let Some(sz) = sl.size {
                    sub.size = sz.clamp(10.0, 160.0);
                }
                if let Some(ref hex) = sl.color
                    && let Some(rgba) = parse_hex_color(hex)
                {
                    sub.color = rgba;
                }
                if let Some(ls) = sl.letter_spacing {
                    sub.letter_spacing = ls.clamp(-8.0, 48.0);
                }
                if let Some(gap) = sl.gap {
                    sub.gap = gap.clamp(0.0, 120.0);
                }
                base_style.sub_line = Some(sub);
            }

            let auto_pinyin_opts: Option<PinyinOptions> = sub_cfg
                .auto_pinyin
                .as_ref()
                .filter(|ap| ap.enabled)
                .map(|ap| {
                    let case = match ap.case.as_deref() {
                        Some(raw) => PinyinCase::from_slug(raw).ok_or_else(|| {
                            format!(
                                "subtitles.auto_pinyin.case: unknown '{raw}' (use upper, lower, or tone_mark)"
                            )
                        })?,
                        None => PinyinCase::Upper,
                    };
                    let split_by_clause = ap
                        .split_by_clause
                        .unwrap_or(base_style.layout == TextLayoutMode::SplitColumns);
                    Ok::<PinyinOptions, String>(PinyinOptions {
                        case,
                        split_by_clause,
                        overrides: ap.overrides.clone(),
                    })
                })
                .transpose()?;

            let sub_fade_in = secs_to_us(sub_cfg.fade_in.max(0.0));
            let sub_fade_out = secs_to_us(sub_cfg.fade_out.max(0.0));
            let sub_blend_mode = match sub_cfg.blend_mode {
                Some(ref bm) => Some(parse_storyboard_blend_mode(bm, "subtitles")?),
                None => None,
            };

            // Pre-validate all zone overrides once before creating clips.
            let mut parsed_zones: Vec<(&StoryboardSubtitleZone, Option<TextBgBand>, Option<TextLayoutMode>)> =
                Vec::with_capacity(sub_cfg.zones.len());
            for (z_idx, z) in sub_cfg.zones.iter().enumerate() {
                let ctx = format!("subtitles.zones[{z_idx}]");
                let z_band = match z.bg_band {
                    Some(ref bs) => Some(bs.to_model(&ctx)?),
                    None => None,
                };
                let z_layout = match z.layout {
                    Some(ref raw) => Some(TextLayoutMode::from_slug(raw).ok_or_else(|| {
                        format!("{ctx}.layout: unknown layout '{raw}' (use centered or split_columns)")
                    })?),
                    None => None,
                };
                parsed_zones.push((z, z_band, z_layout));
            }

            for cue in cues {
                let dur_us = cue.end_us.saturating_sub(cue.start_us).max(100_000);
                let mid_s = us_to_secs(cue.start_us + dur_us / 2);

                let non_empty_lines: Vec<&str> = cue
                    .text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect();
                let (main_text, srt_sub_text) =
                    if sub_cfg.split_dual_srt && non_empty_lines.len() == 2 {
                        (
                            non_empty_lines[0].to_string(),
                            Some(non_empty_lines[1].to_string()),
                        )
                    } else {
                        (cue.text.clone(), None)
                    };

                let mut cue_style = base_style.clone();
                cue_style.text = main_text;

                // Apply matching zone overrides (by 1-based beat index or explicit second range).
                for (zone, z_band, z_layout) in &parsed_zones {
                    let hit_beat = zone.beats.iter().any(|&b_idx| {
                        beat_summaries.iter().any(|bs| {
                            bs.index == b_idx && mid_s >= bs.start_s && mid_s < bs.start_s + bs.duration_s
                        })
                    });
                    let hit_range = zone
                        .ranges
                        .iter()
                        .any(|&[r0, r1]| mid_s >= r0.min(r1) && mid_s <= r0.max(r1));
                    if !(hit_beat || hit_range) {
                        continue;
                    }
                    if let Some(x) = zone.x {
                        cue_style.x = x.clamp(0.05, 0.95);
                    }
                    if let Some(y) = zone.y {
                        cue_style.y = y.clamp(0.05, 0.96);
                    }
                    if let Some(sz) = zone.size {
                        cue_style.size = sz.clamp(16.0, 240.0);
                    }
                    if let Some(b) = zone.bold {
                        cue_style.bold = b;
                    }
                    if let Some(ref hex) = zone.color
                        && let Some(rgba) = parse_hex_color(hex)
                    {
                        cue_style.color = rgba;
                    }
                    if let Some(ref f) = zone.font
                        && !f.trim().is_empty()
                    {
                        cue_style.font_name = resolve_font_hint(f, base_dir);
                    }
                    if let Some(sh) = zone.shadow_opacity {
                        cue_style.shadow_opacity = sh.clamp(0.0, 1.0);
                    }
                    if let Some(ls) = zone.letter_spacing {
                        cue_style.letter_spacing = ls.clamp(-8.0, 48.0);
                    }
                    if let Some(lay) = *z_layout {
                        cue_style.layout = lay;
                    }
                    if let Some(cg) = zone.column_gap {
                        cue_style.column_gap = cg.clamp(0.0, 240.0);
                    }
                    if zone.clear_bg_band {
                        cue_style.bg_band = None;
                    } else if let Some(band) = z_band {
                        cue_style.bg_band = Some(band.clone());
                    }
                    if zone.sub_size.is_some()
                        || zone.sub_color.is_some()
                        || zone.sub_font.is_some()
                    {
                        let sub = cue_style.sub_line.get_or_insert_with(TextSubLine::default);
                        if let Some(ssz) = zone.sub_size {
                            sub.size = ssz.clamp(10.0, 160.0);
                        }
                        if let Some(ref hex) = zone.sub_color
                            && let Some(rgba) = parse_hex_color(hex)
                        {
                            sub.color = rgba;
                        }
                        if let Some(ref sf) = zone.sub_font
                            && !sf.trim().is_empty()
                        {
                            sub.font_name = resolve_font_hint(sf, base_dir);
                        }
                    }
                }

                // Populate secondary text from dual-line SRT (locked) or offline auto-pinyin.
                if let Some(explicit_sub) = srt_sub_text {
                    let sub = cue_style.sub_line.get_or_insert_with(TextSubLine::default);
                    sub.text = explicit_sub;
                    sub.manual_override = true;
                } else if let Some(ref py_opts) = auto_pinyin_opts {
                    let mut effective_opts = py_opts.clone();
                    if sub_cfg
                        .auto_pinyin
                        .as_ref()
                        .and_then(|ap| ap.split_by_clause)
                        .is_none()
                    {
                        effective_opts.split_by_clause =
                            cue_style.layout == TextLayoutMode::SplitColumns;
                    }
                    let py = hanzi_to_pinyin(&cue_style.text, &effective_opts);
                    if !py.is_empty() {
                        let sub = cue_style.sub_line.get_or_insert_with(TextSubLine::default);
                        sub.text = py;
                        sub.manual_override = false;
                    }
                }

                // Apply long_line_scale downscaling if primary text meets min_chars threshold.
                if let Some(ref lls) = sub_cfg.long_line_scale {
                    let char_cnt = cue_style
                        .text
                        .chars()
                        .filter(|c| {
                            !c.is_whitespace()
                                && !matches!(c, '，' | ',' | '|' | '。' | '！' | '？' | '、')
                        })
                        .count();
                    if char_cnt >= lls.min_chars {
                        if let Some(sz) = lls.size {
                            cue_style.size = cue_style.size.min(sz.clamp(16.0, 240.0));
                        }
                        if let Some(ssz) = lls.sub_size
                            && let Some(ref mut sub) = cue_style.sub_line
                        {
                            sub.size = sub.size.min(ssz.clamp(10.0, 160.0));
                        }
                    }
                }

                if let Some(tid) = project.insert_text_clip(
                    cue_style.text.clone(),
                    Some(&sub_track_id),
                    cue.start_us,
                    dur_us,
                ) && let Some(tc) = project.clip_mut(&tid)
                {
                    tc.text = cue_style;
                    if let Some(bm) = sub_blend_mode
                        && !bm.is_default()
                    {
                        tc.effects
                            .get_or_insert_with(ClipEffects::default)
                            .blend_mode = bm;
                    }
                    tc.fade_in_us = sub_fade_in.min(dur_us / 3);
                    tc.fade_out_us = sub_fade_out.min(dur_us / 3);
                    tc.clamp_fades();
                    subtitle_count += 1;
                }
            }
        }
    }

    // 4e. Optional timeline-level title cards (independent of beat boundaries)
    if !spec.title_cards.is_empty() {
        let mut named_tracks: std::collections::HashMap<String, project_model::TrackId> =
            std::collections::HashMap::new();
        let mut default_title_track: Option<project_model::TrackId> = None;
        let mut title_sub_track = None;
        for (card_idx, card) in spec.title_cards.iter().enumerate() {
            let card_blend_mode = match card.blend_mode {
                Some(ref bm) => Some(parse_storyboard_blend_mode(
                    bm,
                    &format!("title_cards[{}]", card_idx),
                )?),
                None => None,
            };
            let title_main_track = if let Some(ref group) = card.track
                && !group.trim().is_empty()
            {
                let key = group.trim().to_ascii_lowercase();
                named_tracks
                    .entry(key)
                    .or_insert_with(|| project.add_track(TrackKind::Text))
                    .clone()
            } else {
                default_title_track
                    .get_or_insert_with(|| project.add_track(TrackKind::Text))
                    .clone()
            };
            let start_us = secs_to_us(card.start.max(0.0));
            let end_us = secs_to_us(card.end.max(card.start + 0.2));
            let dur_us = end_us.saturating_sub(start_us).max(200_000);
            let cx = card.x.unwrap_or(0.5).clamp(0.05, 0.95);
            let cy = card.y.unwrap_or(0.46).clamp(0.05, 0.95);
            let font_name = card.font.clone().unwrap_or_default();
            let main_size = card.size.unwrap_or(82.0).clamp(16.0, 240.0);
            let main_color = card
                .color
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or(Rgba {
                    r: 0.96,
                    g: 0.91,
                    b: 0.80,
                    a: 0.96,
                });
            let fi = secs_to_us(card.fade_in.max(0.0)).min(dur_us / 3);
            let fo = secs_to_us(card.fade_out.max(0.0)).min(dur_us / 3);

            if !card.text.trim().is_empty()
                && let Some(tid) = project.insert_text_clip(
                    card.text.trim().to_string(),
                    Some(&title_main_track),
                    start_us,
                    dur_us,
                )
                && let Some(tc) = project.clip_mut(&tid)
            {
                if !font_name.trim().is_empty() {
                    tc.text.font_name = font_name.trim().to_string();
                }
                tc.text.size = main_size;
                tc.text.x = cx;
                tc.text.y = cy;
                tc.text.bold = card.bold.unwrap_or(false);
                tc.text.color = main_color;
                tc.text.locked = card.locked;
                if let Some(ref anim_raw) = card.animation
                    && let Some(anim) = project_model::TextAnimation::from_slug(anim_raw)
                {
                    tc.text.animation = anim;
                }
                if let Some(bm) = card_blend_mode
                    && !bm.is_default()
                {
                    tc.effects
                        .get_or_insert_with(ClipEffects::default)
                        .blend_mode = bm;
                }
                tc.fade_in_us = fi;
                tc.fade_out_us = fo;
                tc.clamp_fades();
                title_count += 1;
            }

            if let Some(ref sub_text) = card.subtitle
                && !sub_text.trim().is_empty()
            {
                let sub_tid_track = title_sub_track
                    .get_or_insert_with(|| project.add_track(TrackKind::Text))
                    .clone();
                if let Some(sid) = project.insert_text_clip(
                    sub_text.trim().to_string(),
                    Some(&sub_tid_track),
                    start_us,
                    dur_us,
                ) && let Some(sc) = project.clip_mut(&sid)
                {
                    if !font_name.trim().is_empty() {
                        sc.text.font_name = font_name.trim().to_string();
                    }
                    sc.text.size = card.subtitle_size.unwrap_or(34.0).clamp(12.0, 140.0);
                    sc.text.x = cx;
                    sc.text.y = (cy + 0.09).clamp(0.08, 0.95);
                    sc.text.bold = false;
                    sc.text.color = card
                        .subtitle_color
                        .as_deref()
                        .and_then(parse_hex_color)
                        .unwrap_or(Rgba {
                            r: 0.89,
                            g: 0.83,
                            b: 0.71,
                            a: 0.88,
                        });
                    if let Some(bm) = card_blend_mode
                        && !bm.is_default()
                    {
                        sc.effects
                            .get_or_insert_with(ClipEffects::default)
                            .blend_mode = bm;
                    }
                    sc.fade_in_us = fi;
                    sc.fade_out_us = fo;
                    sc.clamp_fades();
                }
            }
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
            if let Some(ref cfg) = spec.captions
                && let Some(ref preset_name) = cfg.preset
                && !preset_name.trim().is_empty()
            {
                if let Some(preset) = CaptionPreset::from_name(preset_name) {
                    cap.style = CaptionStyle::from_preset(preset);
                } else {
                    warnings.push(format!(
                        "unknown caption preset '{}' (supported: cinema_minimal, viral_pop, clean_box, editorial_gold, default)",
                        preset_name
                    ));
                }
            }
            if spec.captions.as_ref().and_then(|c| c.preset.as_ref()).is_none() {
                cap.style.y = if project.width < project.height {
                    0.76
                } else {
                    0.86
                };
            }
            if let Some(ref cfg) = spec.captions {
                if let Some(sz) = cfg.size {
                    cap.style.size = sz.clamp(CaptionStyle::MIN_SIZE, CaptionStyle::MAX_SIZE);
                }
                if let Some(y) = cfg.y {
                    cap.style.y = y.clamp(CaptionStyle::MIN_Y, CaptionStyle::MAX_Y);
                }
                if let Some(hl) = cfg.highlight {
                    cap.style.highlight = hl;
                }
                if let Some(ol) = cfg.outline {
                    cap.style.outline = ol;
                }
                if let Some(b) = cfg.bold {
                    cap.style.bold = b;
                }
                if let Some(sh) = cfg.shadow {
                    cap.style.shadow = sh;
                }
                if let Some(ref hex) = cfg.text_color
                    && let Some(rgba) = parse_hex_color(hex)
                {
                    cap.style.text_color = rgba;
                }
                if let Some(ref hex) = cfg.highlight_color
                    && let Some(rgba) = parse_hex_color(hex)
                {
                    cap.style.highlight_color = rgba;
                }
                if let Some(ref hex) = cfg.box_color
                    && let Some(rgba) = parse_hex_color(hex)
                {
                    cap.style.box_color = Some(rgba);
                }
            }
            cap.style = cap.style.clamped();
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
        subtitle_count,
        overlay_count,
        sfx_count,
        tts_cache_hits,
        tts_cache_misses,
        normalized_lufs,
        warnings,
        beats: beat_summaries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn tts_content_cache_hits_on_unchanged_voiceover_in_zero_synthesis() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_tts_cache_test_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let img_path = dir.join("still.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([24, 30, 48, 255]))
            .save(&img_path)
            .unwrap();

        let text = "中国摇滚排行榜前五缓存测试";
        let key = tts_content_cache_key(
            TtsProvider::LocalSystem,
            None,
            "auto",
            1.0,
            None,
            None,
            None,
            text,
        );
        let wav_path = dir.join(format!("tts_{key}.wav"));
        let tr_path = dir.join(format!("tts_{key}.transcript.json"));
        let pcm = vec![0.05_f32; 48_000 * 2 * 2]; // 2.0s stereo 48kHz
        write_canonical_wav_48k_stereo(&wav_path, &pcm).unwrap();
        let tr = project_model::Transcript {
            language: "zh".to_string(),
            words: vec![project_model::TranscriptWord {
                text: text.to_string(),
                start_us: 0,
                end_us: 2_000_000,
            }],
        };
        std::fs::write(&tr_path, serde_json::to_string(&tr).unwrap()).unwrap();

        let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "CacheHitTest",
            "aspect": "16:9",
            "fps": 30,
            "normalize_lufs": null,
            "beats": [{
                "voiceover": text,
                "shots": [{ "path": img_path.to_string_lossy(), "fit_mode": "contain_blurred_bg" }]
            }]
        }))
        .unwrap();

        let mut proj = Project::new("CacheHitTest");
        let rep = compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir))
            .expect("cached beat compiles without invoking TTS engine");
        assert_eq!(rep.tts_cache_hits, 1);
        assert_eq!(rep.tts_cache_misses, 0);
        assert_eq!(rep.voiceover_count, 1);
        assert!(proj.clips.iter().any(|c| c.kind == ClipKind::Audio && c.captioned));
        assert!(proj.clips.iter().any(|c| {
            c.effects
                .is_some_and(|fx| fx.fit_mode == project_model::FitMode::ContainBlurredBg)
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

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
            vignette: None,
            film_grain: None,
            bloom: None,
            light_leak: None,
            fade_in: None,
            fade_out: None,
            letterbox: None,
            tts: StoryboardTtsConfig {
                provider: Some("local_system".to_string()),
                voice: Some("auto".to_string()),
                ..Default::default()
            },
            bgm: None,
            captions: Some(StoryboardCaptions {
                enabled: true,
                preset: Some("editorial_gold".to_string()),
                size: Some(46.0),
                y: Some(0.86),
                highlight: Some(true),
                outline: None,
                bold: None,
                shadow: None,
                text_color: None,
                highlight_color: None,
                box_color: None,
            }),
            subtitles: None,
            title_cards: vec![],
            cover: None,
            brand_frame: None,
            normalize_lufs: Some(-14.0),
            duck_bgm_db: -10.0,
            speed_guard: None,
            beats: vec![
                StoryboardBeat {
                    voiceover: Some(StoryboardVoiceover::Text("First beat ready.".to_string())),
                    voice: None,
                    instruct: None,
                    speed: Some(1.2),
                    audio_enhance: None,
                    preserve_pitch: None,
                    lead_pad: 0.15,
                    tail_breath: 0.30,
                    duration: None,
                    marker: Some("Beat 1".to_string()),
                    title: Some(StoryboardTitle {
                        text: "CollieCut".to_string(),
                        font: None,
                        size: Some(64.0),
                        x: Some(0.5),
                        y: Some(0.2),
                        bold: Some(true),
                        color: Some("#FFFFFF".to_string()),
                        animation: Some("fade_up".to_string()),
                        blend_mode: None,
                    }),
                    overlays: vec![],
                    sfx: None,
                    shots: vec![StoryboardShot {
                        path: "frame.png".to_string(),
                        svg: None,
                        template: None,
                        preset: None,
                        params: BTreeMap::new(),
                        source_start: 0.0,
                        source_end: None,
                        duration: None,
                        fraction: None,
                        speed: None,
                        preserve_pitch: None,
                        audio_enhance: None,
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
                        bloom: Some(0.4),
                        chromatic_aberration: None,
                        glitch: None,
                        light_leak: None,
                        camera_shake: None,
                        vhs: None,
                        corner_radius: None,
                        blur_radius: None,
                        crop_left: None,
                        crop_right: None,
                        crop_top: None,
                        crop_bottom: None,
                        fit_mode: None,
                        blend_mode: None,
                        rotation_deg: None,
                        delogo: Some(StoryboardDelogo {
                            x: 0.6,
                            y: 0.15,
                            w: 0.12,
                            h: 0.06,
                            feather: 0.016,
                            mode: Some(DelogoMode::EdgeInpaint),
                        }),
                        delogos: vec![],
                        inherit_delogo: true,
                        transition: None,
                        sfx: None,
                    }],
                },
                StoryboardBeat {
                    voiceover: Some(StoryboardVoiceover::Text(
                        "Second beat follows cleanly.".to_string(),
                    )),
                    voice: None,
                    instruct: None,
                    speed: Some(1.2),
                    audio_enhance: None,
                    preserve_pitch: None,
                    lead_pad: 0.15,
                    tail_breath: 0.30,
                    duration: None,
                    marker: Some("Beat 2".to_string()),
                    title: None,
                    overlays: vec![],
                    sfx: None,
                    shots: vec![StoryboardShot {
                        path: "frame.png".to_string(),
                        svg: None,
                        template: None,
                        preset: None,
                        params: BTreeMap::new(),
                        source_start: 0.0,
                        source_end: None,
                        duration: None,
                        fraction: None,
                        speed: None,
                        preserve_pitch: None,
                        audio_enhance: None,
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
                        bloom: None,
                        chromatic_aberration: None,
                        glitch: None,
                        light_leak: None,
                        camera_shake: None,
                        vhs: None,
                        corner_radius: None,
                        blur_radius: None,
                        crop_left: None,
                        crop_right: None,
                        crop_top: None,
                        crop_bottom: None,
                        fit_mode: None,
                        blend_mode: None,
                        rotation_deg: None,
                        delogo: None,
                        delogos: vec![],
                        inherit_delogo: true,
                        transition: Some(StoryboardTransition {
                            kind: "whip_pan".to_string(),
                            duration: 0.3,
                        }),
                        sfx: None,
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

    #[test]
    fn storyboard_v2_multi_delogo_source_end_overlay_and_sfx() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_sb2_test_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let bg_path = dir.join("bg.png");
        let badge_path = dir.join("badge.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([30, 80, 120, 255]))
            .save(&bg_path)
            .unwrap();
        image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 177, 64, 255]))
            .save(&badge_path)
            .unwrap();

        let json = r##"{
            "$schema": "../schemas/storyboard.schema.json",
            "name": "Storyboard 2.0 Test",
            "aspect": "16:9",
            "fps": 60,
            "normalize_lufs": null,
            "beats": [
                {
                    "duration": 4.0,
                    "title": { "text": "Dual Delogo + Overlay", "y": 0.15 },
                    "sfx": { "preset": "whoosh", "offset": 0.0, "gain_db": -8.0 },
                    "overlays": [
                        {
                            "path": "badge.png",
                            "start_offset": 0.5,
                            "duration": 2.5,
                            "scale": 0.25,
                            "x": 0.38,
                            "y": 0.35,
                            "opacity": 0.85,
                            "corner_radius": 0.12,
                            "chroma_key": { "color": "#00B140", "tolerance": 0.25, "softness": 0.06 }
                        }
                    ],
                    "shots": [
                        {
                            "path": "bg.png",
                            "source_start": 10.0,
                            "source_end": 12.0,
                            "delogos": [
                                { "x": 0.0, "y": 0.0, "w": 0.24, "h": 0.07, "mode": "edge_inpaint" },
                                { "x": 0.78, "y": 0.01, "w": 0.21, "h": 0.11, "mode": "edge_inpaint" }
                            ],
                            "sfx": { "preset": "pop", "offset": 0.2, "gain_db": -9.0 }
                        }
                    ]
                }
            ]
        }"##;
        let spec: StoryboardSpec = serde_json::from_str(json).expect("parse storyboard v2");
        let mut proj = Project::default();
        let report =
            compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir)).unwrap();

        assert_eq!(report.delogo_count, 2);
        assert_eq!(report.overlay_count, 1);
        assert_eq!(report.sfx_count, 2);
        assert_eq!(report.title_count, 1);
        assert!(
            !report.warnings.is_empty(),
            "source_end (2.0s) < beat duration (4.0s) must trigger auto-slowdown warning"
        );

        // Verify V1 shot has 2 simultaneous delogo regions and slowed playback speed (~0.5x).
        let v1_id = proj.video_tracks[0].id.clone();
        let shot_clip = proj
            .clips
            .iter()
            .find(|c| c.track_id == v1_id)
            .expect("v1 shot clip");
        assert!(
            (shot_clip.speed - 0.5).abs() < 0.05,
            "expected speed ~0.5x from source_end guard, got {}",
            shot_clip.speed
        );
        let fx = shot_clip.effects.expect("shot effects");
        assert_eq!(fx.all_delogos().len(), 2);

        // Verify overlay landed on V3 (since V2 holds beat.title) with chroma key + opacity keyframe.
        let v3_id = proj.video_tracks[2].id.clone();
        let ov_clip = proj
            .clips
            .iter()
            .find(|c| c.track_id == v3_id)
            .expect("v3 overlay clip");
        assert!(ov_clip.effects.is_some_and(|e| e.chroma_key_enabled));
        assert!(
            ov_clip
                .keyframes
                .as_ref()
                .and_then(|kf| kf.opacity.evaluate(0))
                .is_some_and(|op| (op - 0.85).abs() < 0.01)
        );

        // Verify both overlapping procedural SFX clips survived (layered cleanly across A4 / A5).
        let sfx_track_ids: Vec<_> = proj.audio_tracks.iter().skip(3).map(|t| t.id.clone()).collect();
        let sfx_clips: Vec<_> = proj
            .clips
            .iter()
            .filter(|c| sfx_track_ids.contains(&c.track_id))
            .collect();
        assert_eq!(sfx_clips.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_compiles_inline_svg_shots_and_overlays_natively() {
        let dir = std::env::temp_dir().join(format!("colliecut_sb_svg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "SVG Graphic Card Demo",
            "aspect": "9:16",
            "fps": 30,
            "beats": [
                {
                    "duration": 3.0,
                    "shots": [
                        {
                            "svg": "<svg xmlns='http://www.w3.org/2000/svg' width='1080' height='1920' viewBox='0 0 1080 1920'><rect width='1080' height='1920' fill='#141418'/></svg>"
                        }
                    ],
                    "overlays": [
                        {
                            "svg": "<svg xmlns='http://www.w3.org/2000/svg' width='1080' height='1920' viewBox='0 0 1080 1920'><rect x='0' y='0' width='1080' height='656' fill='#FAF6EE'/><text x='540' y='420' text-anchor='middle' font-family='Songti SC' font-size='84' fill='#3D3024'>生日快乐</text></svg>"
                        }
                    ]
                }
            ]
        }))
        .unwrap();

        let mut proj = Project::default();
        let report =
            compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir)).unwrap();
        assert_eq!(report.shot_count, 1);
        assert_eq!(report.overlay_count, 1);
        assert_eq!(proj.assets.len(), 2);
        assert!(proj.assets.iter().all(|a| a.path.ends_with(".svg")));
        assert!(proj.assets.iter().all(|a| a.width == 1080 && a.height == 1920));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_brand_frame_auto_duration_and_start_after_beat_reserves_v2_and_spills_mid_overlay_to_v3() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_sb_brand_frame_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let shot_path = dir.join("shot.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([28, 64, 96, 255]))
            .save(&shot_path)
            .unwrap();

        let bgm_path = dir.join("bgm.wav");
        let pcm = vec![0.02_f32; 48_000 * 2 * 14]; // 14s stereo 48kHz
        write_canonical_wav_48k_stereo(&bgm_path, &pcm).unwrap();

        let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "Brand Frame Storyboard",
            "aspect": "9:16",
            "fps": 30,
            "normalize_lufs": null,
            "bgm": {
                "path": "bgm.wav",
                "tail_pad": 1.5
            },
            "brand_frame": {
                "template": "cinema_frame",
                "preset": "cream",
                "start_after_beat": 1,
                "duration": "auto",
                "fade_in": 0.45,
                "fade_out": 1.5,
                "params": {
                    "eyebrow": "低速滑行 · 夏日摇滚",
                    "title": "我在朋友的梦里开车去他家",
                    "subtitle": "一脚油门，一起浪到天涯",
                    "motto": "夏风吹过篱笆，笑声挂满枝桠",
                    "seal_text": "低速滑行超长印章"
                }
            },
            "beats": [
                {
                    "marker": "Prologue",
                    "duration": 4.0,
                    "shots": [{ "path": "shot.png" }],
                    "overlays": [
                        {
                            "template": "story_card",
                            "preset": "paper_prologue",
                            "fade_in": 0.5,
                            "fade_out": 0.4,
                            "params": {
                                "eyebrow": "序",
                                "lines": ["一天早上，", "朋友说梦到了我们去他家玩。"],
                                "seal_text": "低速滑行"
                            }
                        }
                    ]
                },
                {
                    "marker": "MidCard",
                    "duration": 3.0,
                    "title": { "text": "第二幕" },
                    "shots": [{ "path": "shot.png" }],
                    "overlays": [
                        {
                            "template": "story_card",
                            "preset": "cinema_scrim",
                            "params": {
                                "eyebrow": "中场",
                                "lines": ["公路向前延伸"]
                            }
                        }
                    ]
                },
                {
                    "marker": "Ending",
                    "duration": 3.0,
                    "shots": [
                        {
                            "template": "story_card",
                            "preset": "paper_prologue",
                            "params": {
                                "lines": ["未完待续"]
                            }
                        }
                    ]
                }
            ]
        }))
        .expect("deserialize brand_frame storyboard");

        let mut proj = Project::default();
        let report =
            compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir)).unwrap();

        let v1_id = proj.video_tracks[0].id.clone();
        let v2_id = proj.video_tracks[1].id.clone();
        let v3_id = proj.video_tracks[2].id.clone();

        // 1. Beat 1 story_card sits on V2 with duration == beat 1 (4.0s) and svg_template set.
        let prologue_clip = proj
            .clips
            .iter()
            .find(|c| {
                c.track_id == v2_id
                    && c.start_us == 0
                    && c.svg_template
                        .as_ref()
                        .is_some_and(|t| t.template == "story_card")
            })
            .expect("beat 1 story_card on V2");
        assert_eq!(prologue_clip.duration_us, 4_000_000);
        assert_eq!(
            prologue_clip
                .svg_template
                .as_ref()
                .and_then(|t| t.preset.as_deref()),
            Some("paper_prologue")
        );

        // 2. brand_frame sits on V2 starting at beat 1 end (4.0s) and spanning to timeline end
        // max(beats_end=10.0s, bgm_end=11.5s) = 11.5s -> duration 7.5s, NOT truncated by beat 2!
        let bf_clip = proj
            .clips
            .iter()
            .find(|c| {
                c.track_id == v2_id
                    && c.svg_template
                        .as_ref()
                        .is_some_and(|t| t.template == "cinema_frame")
            })
            .expect("brand_frame on V2");
        assert_eq!(bf_clip.start_us, 4_000_000);
        assert_eq!(bf_clip.end_us(), 11_500_000);
        assert_eq!(bf_clip.duration_us, 7_500_000);
        assert_eq!(bf_clip.fade_in_us, 450_000);
        assert_eq!(bf_clip.fade_out_us, 1_500_000);

        // 3. Beat 2 title & mid-video story_card spilled cleanly above V2 (V3 / V4), never on V2.
        let beat2_title = proj
            .clips
            .iter()
            .find(|c| c.kind == ClipKind::Text && c.text.text == "第二幕")
            .expect("beat 2 title");
        assert_eq!(beat2_title.track_id, v3_id);

        let mid_card = proj
            .clips
            .iter()
            .find(|c| {
                c.start_us == 4_000_000
                    && c.svg_template
                        .as_ref()
                        .is_some_and(|t| t.template == "story_card")
            })
            .expect("beat 2 mid-video story_card");
        assert_ne!(mid_card.track_id, v2_id);
        assert_eq!(mid_card.duration_us, 3_000_000);

        // 4. Beat 3 template shot sits on V1 with svg_template set.
        let beat3_shot = proj
            .clips
            .iter()
            .find(|c| {
                c.track_id == v1_id
                    && c.start_us == 7_000_000
                    && c.svg_template
                        .as_ref()
                        .is_some_and(|t| t.template == "story_card")
            })
            .expect("beat 3 template shot on V1");
        assert_eq!(beat3_shot.duration_us, 3_000_000);

        // 5. Generated template SVGs are saved under <base_dir>/cards/ and warnings propagated.
        let cards_dir = dir.join("cards");
        assert!(cards_dir.is_dir(), "expected cards dir at {}", cards_dir.display());
        let svg_files: Vec<_> = std::fs::read_dir(&cards_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("svg"))
            .collect();
        assert!(svg_files.len() >= 3, "expected >=3 generated template SVGs in cards/");
        assert!(
            !report.warnings.is_empty(),
            "expected template seal_text truncation warning to propagate to compile report"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_brand_frame_spills_mid_overlay_directly_to_v3_when_no_title() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_sb_bf_v3_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shot_path = dir.join("shot.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([20, 30, 40, 255]))
            .save(&shot_path)
            .unwrap();

        let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "Brand Frame V3 Spill",
            "aspect": "9:16",
            "fps": 30,
            "normalize_lufs": null,
            "brand_frame": {
                "template": "cinema_frame",
                "preset": "dark",
                "start_after_beat": 1,
                "duration": "auto",
                "params": { "title": "夜航" }
            },
            "beats": [
                {
                    "duration": 3.0,
                    "shots": [{ "path": "shot.png" }],
                    "overlays": [{ "template": "story_card", "preset": "paper_prologue", "params": { "lines": ["序幕"] } }]
                },
                {
                    "duration": 3.0,
                    "shots": [{ "path": "shot.png" }],
                    "overlays": [{ "template": "story_card", "preset": "cinema_scrim", "params": { "lines": ["中场卡"] } }]
                },
                {
                    "duration": 2.0,
                    "shots": [{ "path": "shot.png" }]
                }
            ]
        }))
        .unwrap();

        let mut proj = Project::default();
        compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir)).unwrap();
        let v2_id = proj.video_tracks[1].id.clone();
        let v3_id = proj.video_tracks[2].id.clone();

        let mid_card = proj
            .clips
            .iter()
            .find(|c| {
                c.start_us == 3_000_000
                    && c.svg_template
                        .as_ref()
                        .is_some_and(|t| t.template == "story_card")
            })
            .expect("mid-video story_card");
        assert_eq!(mid_card.track_id, v3_id, "mid-video overlay must spill onto V3");

        let bf_clip = proj
            .clips
            .iter()
            .find(|c| {
                c.track_id == v2_id
                    && c.svg_template
                        .as_ref()
                        .is_some_and(|t| t.template == "cinema_frame")
            })
            .expect("brand_frame on V2");
        assert_eq!(bf_clip.start_us, 3_000_000);
        assert_eq!(bf_clip.end_us(), 8_000_000);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_brand_frame_errors_on_out_of_range_start_after_beat() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_sb_bf_oob_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shot_path = dir.join("shot.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([20, 30, 40, 255]))
            .save(&shot_path)
            .unwrap();

        for bad_after in [0usize, 5usize] {
            let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
                "name": "OOB Test",
                "aspect": "9:16",
                "fps": 30,
                "normalize_lufs": null,
                "brand_frame": {
                    "template": "cinema_frame",
                    "preset": "cream",
                    "start_after_beat": bad_after,
                    "params": { "title": "测试" }
                },
                "beats": [
                    { "duration": 2.0, "shots": [{ "path": "shot.png" }] },
                    { "duration": 2.0, "shots": [{ "path": "shot.png" }] }
                ]
            }))
            .unwrap();

            let mut proj = Project::default();
            let err = compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir))
                .expect_err("out-of-range start_after_beat must error");
            assert!(
                err.contains("start_after_beat"),
                "expected clear start_after_beat error, got: {err}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_schema_includes_brand_frame_and_overlay_template_fields() {
        let schema_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("schemas")
            .join("storyboard.schema.json");
        let raw = std::fs::read_to_string(&schema_path).expect("read storyboard.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&raw).expect("parse storyboard.schema.json");

        assert!(
            schema["properties"]["brand_frame"].is_object(),
            "top-level properties.brand_frame missing"
        );
        let bf_props = schema["definitions"]["brandFrame"]["properties"]
            .as_object()
            .expect("definitions.brandFrame.properties");
        for key in [
            "template",
            "preset",
            "params",
            "start",
            "start_after_beat",
            "end",
            "duration",
            "fade_in",
            "fade_out",
            "track",
        ] {
            assert!(
                bf_props.contains_key(key),
                "definitions.brandFrame missing property '{key}'"
            );
        }

        for def_name in ["overlay", "shot"] {
            let def = &schema["definitions"][def_name];
            let props = def["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("definitions.{def_name}.properties"));
            for key in ["template", "preset", "params"] {
                assert!(
                    props.contains_key(key),
                    "definitions.{def_name} missing property '{key}'"
                );
            }
            let any_of = def["anyOf"]
                .as_array()
                .unwrap_or_else(|| panic!("definitions.{def_name}.anyOf"));
            assert!(
                any_of.iter().any(|entry| {
                    entry["required"]
                        .as_array()
                        .is_some_and(|r| r.iter().any(|v| v == "template"))
                }),
                "definitions.{def_name}.anyOf must allow required: ['template']"
            );
        }
    }

    #[test]
    fn storyboard_brand_frame_duration_and_explicit_start_end_semantics() {
        // Serde checks for BrandFrameDuration: null, "auto", positive seconds, and invalid values.
        let bf_auto: StoryboardBrandFrame = serde_json::from_value(serde_json::json!({
            "template": "cinema_frame",
            "duration": "auto"
        }))
        .unwrap();
        assert_eq!(bf_auto.duration, Some(BrandFrameDuration::Auto));

        let bf_null: StoryboardBrandFrame = serde_json::from_value(serde_json::json!({
            "template": "cinema_frame",
            "duration": null
        }))
        .unwrap();
        assert_eq!(bf_null.duration, None);

        let bf_secs: StoryboardBrandFrame = serde_json::from_value(serde_json::json!({
            "template": "cinema_frame",
            "duration": 5.5
        }))
        .unwrap();
        assert_eq!(bf_secs.duration, Some(BrandFrameDuration::Seconds(5.5)));

        assert!(
            serde_json::from_value::<StoryboardBrandFrame>(serde_json::json!({
                "template": "cinema_frame",
                "duration": 0.0
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<StoryboardBrandFrame>(serde_json::json!({
                "template": "cinema_frame",
                "duration": -2.0
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<StoryboardBrandFrame>(serde_json::json!({
                "template": "cinema_frame",
                "duration": "forever"
            }))
            .is_err()
        );

        // Explicit start takes precedence over start_after_beat; explicit duration stops before beat 3
        // so beat 3's overlay can cleanly stay on V2, and base_dir=None falls back to tts_cache_dir.
        let cache_dir = std::env::temp_dir().join(format!(
            "colliecut_sb_bf_cache_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&cache_dir).unwrap();

        let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "Explicit Window",
            "aspect": "9:16",
            "fps": 30,
            "normalize_lufs": null,
            "brand_frame": {
                "template": "cinema_frame",
                "preset": "minimal",
                "start": 1.0,
                "start_after_beat": 2,
                "duration": 2.0,
                "params": { "title": "窗口" }
            },
            "beats": [
                {
                    "duration": 3.0,
                    "shots": [{ "template": "story_card", "preset": "paper_prologue", "params": { "lines": ["第一段"] } }]
                },
                {
                    "duration": 3.0,
                    "shots": [{ "template": "story_card", "preset": "paper_prologue", "params": { "lines": ["第二段"] } }],
                    "overlays": [{ "template": "story_card", "preset": "paper_prologue", "params": { "lines": ["片尾卡"] } }]
                }
            ]
        }))
        .unwrap();

        let mut proj = Project::default();
        compile_storyboard_into_project(&mut proj, &spec, None, Some(&cache_dir)).unwrap();
        let v2_id = proj.video_tracks[1].id.clone();

        let bf_clip = proj
            .clips
            .iter()
            .find(|c| {
                c.track_id == v2_id
                    && c.svg_template
                        .as_ref()
                        .is_some_and(|t| t.template == "cinema_frame")
            })
            .expect("brand_frame on V2");
        assert_eq!(bf_clip.start_us, 1_000_000);
        assert_eq!(bf_clip.duration_us, 2_000_000);
        assert_eq!(bf_clip.end_us(), 3_000_000);

        // Beat 2 starts at 3.0s (right when brand_frame ends), so its overlay stays cleanly on V2!
        let beat2_ov = proj
            .clips
            .iter()
            .find(|c| {
                c.start_us == 3_000_000
                    && c.track_id == v2_id
                    && c.svg_template
                        .as_ref()
                        .is_some_and(|t| t.template == "story_card")
            })
            .expect("beat 2 overlay on V2 after finite brand_frame ends");
        assert_eq!(beat2_ov.duration_us, 3_000_000);

        // Template SVGs were written into cache_dir when base_dir is None.
        let cached_svgs: Vec<_> = std::fs::read_dir(&cache_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("tpl_")
            })
            .collect();
        assert!(!cached_svgs.is_empty(), "expected tpl_*.svg in cache_dir fallback");

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn storyboard_brand_frame_track_v4_stays_below_subtitles_and_caps_huge_track_numbers() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_sb_bf_v4_sub_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shot_path = dir.join("shot.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([20, 30, 40, 255]))
            .save(&shot_path)
            .unwrap();
        let srt_path = dir.join("lyrics.srt");
        std::fs::write(
            &srt_path,
            "1\n00:00:00,500 --> 00:00:02,500\n第一句歌词\n\n2\n00:00:03,000 --> 00:00:05,000\n第二句歌词\n",
        )
        .unwrap();

        let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "Brand Frame V4 + Subtitles",
            "aspect": "9:16",
            "fps": 30,
            "normalize_lufs": null,
            "subtitles": {
                "path": "lyrics.srt"
            },
            "brand_frame": {
                "template": "cinema_frame",
                "preset": "cream",
                "track": "V4",
                "duration": "auto",
                "params": { "title": "夏夜" }
            },
            "beats": [
                { "duration": 3.0, "shots": [{ "path": "shot.png" }] },
                { "duration": 3.0, "shots": [{ "path": "shot.png" }] }
            ]
        }))
        .unwrap();

        let mut proj = Project::default();
        compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir)).unwrap();

        assert!(
            proj.video_tracks.len() >= 4,
            "expected V1..V4 for video + brand_frame"
        );
        assert!(
            !proj.text_tracks.is_empty(),
            "expected dedicated T1+ text/subtitle track above all video tracks"
        );
        let v4_id = proj.video_tracks[3].id.clone();
        let bf_clip = proj
            .clips
            .iter()
            .find(|c| {
                c.svg_template
                    .as_ref()
                    .is_some_and(|t| t.template == "cinema_frame")
            })
            .expect("brand_frame clip");
        assert_eq!(bf_clip.track_id, v4_id, "brand_frame must sit on V4");

        let sub_clips: Vec<_> = proj
            .clips
            .iter()
            .filter(|c| c.kind == ClipKind::Text && c.text.text.contains("歌词"))
            .collect();
        assert_eq!(sub_clips.len(), 2);
        for sc in &sub_clips {
            assert!(
                proj.text_tracks.iter().any(|t| t.id == sc.track_id),
                "subtitles must live on a dedicated Text track composited strictly above V4"
            );
        }
        let layers = proj.active_video_layers_at(500_000);
        let bf_pos = layers
            .iter()
            .position(|l| l.clip_id == bf_clip.id)
            .expect("brand_frame active");
        let sub_pos = layers
            .iter()
            .position(|l| sub_clips.iter().any(|sc| sc.id == l.clip_id))
            .expect("subtitle active");
        assert!(
            sub_pos > bf_pos,
            "subtitle layer ({sub_pos}) must composite strictly above brand_frame ({bf_pos})"
        );

        // Verify zero same-track overlap across all video tracks.
        for track in &proj.video_tracks {
            let mut track_clips: Vec<_> = proj
                .clips
                .iter()
                .filter(|c| c.track_id == track.id)
                .collect();
            track_clips.sort_by_key(|c| c.start_us);
            for pair in track_clips.windows(2) {
                assert!(
                    pair[0].end_us() <= pair[1].start_us,
                    "overlap detected on track {:?}: [{}..{}] vs [{}..{}]",
                    track.id,
                    pair[0].start_us,
                    pair[0].end_us(),
                    pair[1].start_us,
                    pair[1].end_us()
                );
            }
        }

        // Malformed huge track number and V1 must error cleanly without huge allocation.
        for bad_track in ["V1", "V17", "V1000000000", "A2"] {
            let bad_spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
                "name": "Bad Track",
                "aspect": "9:16",
                "fps": 30,
                "normalize_lufs": null,
                "brand_frame": {
                    "template": "cinema_frame",
                    "track": bad_track,
                    "params": { "title": "测试" }
                },
                "beats": [{ "duration": 2.0, "shots": [{ "path": "shot.png" }] }]
            }))
            .unwrap();
            let mut bad_proj = Project::default();
            let err = compile_storyboard_into_project(&mut bad_proj, &bad_spec, Some(&dir), Some(&dir))
                .expect_err("invalid brand_frame.track must error");
            assert!(
                err.contains("brand_frame.track"),
                "expected clear track error for '{bad_track}', got: {err}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_brand_frame_start_after_beat_2_relocates_overlapping_earlier_long_overlay() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_sb_bf_reloc_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shot_path = dir.join("shot.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([20, 30, 40, 255]))
            .save(&shot_path)
            .unwrap();

        let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "Long Earlier Overlay Relocation",
            "aspect": "9:16",
            "fps": 30,
            "normalize_lufs": null,
            "brand_frame": {
                "template": "cinema_frame",
                "preset": "dark",
                "start_after_beat": 2,
                "duration": "auto",
                "params": { "title": "远行" }
            },
            "beats": [
                {
                    "duration": 2.0,
                    "shots": [{ "path": "shot.png" }],
                    "overlays": [
                        {
                            "template": "story_card",
                            "preset": "paper_prologue",
                            "duration": 5.0,
                            "params": { "lines": ["跨越两段的长序言"] }
                        }
                    ]
                },
                {
                    "duration": 2.0,
                    "shots": [{ "path": "shot.png" }]
                },
                {
                    "duration": 3.0,
                    "shots": [{ "path": "shot.png" }]
                }
            ]
        }))
        .unwrap();

        let mut proj = Project::default();
        compile_storyboard_into_project(&mut proj, &spec, Some(&dir), Some(&dir)).unwrap();

        let v2_id = proj.video_tracks[1].id.clone();

        let bf_clip = proj
            .clips
            .iter()
            .find(|c| {
                c.svg_template
                    .as_ref()
                    .is_some_and(|t| t.template == "cinema_frame")
            })
            .expect("brand_frame clip");
        assert_eq!(bf_clip.track_id, v2_id);
        assert_eq!(bf_clip.start_us, 4_000_000);
        assert_eq!(bf_clip.end_us(), 7_000_000);

        let long_ov = proj
            .clips
            .iter()
            .find(|c| {
                c.svg_template
                    .as_ref()
                    .is_some_and(|t| t.template == "story_card")
            })
            .expect("beat 1 long overlay");
        let long_ov_track_idx = proj
            .video_tracks
            .iter()
            .position(|t| t.id == long_ov.track_id)
            .expect("long overlay track");
        assert!(
            long_ov_track_idx > 1,
            "long earlier overlay overlapping brand_frame must be relocated above V2 (got index {long_ov_track_idx})"
        );
        assert_eq!(long_ov.start_us, 0);
        assert_eq!(long_ov.duration_us, 5_000_000);

        // Verify zero same-track overlap on V2 (and every video track).
        for track in &proj.video_tracks {
            let mut track_clips: Vec<_> = proj
                .clips
                .iter()
                .filter(|c| c.track_id == track.id)
                .collect();
            track_clips.sort_by_key(|c| c.start_us);
            for pair in track_clips.windows(2) {
                assert!(
                    pair[0].end_us() <= pair[1].start_us,
                    "overlap detected on track {:?}: [{}..{}] vs [{}..{}]",
                    track.id,
                    pair[0].start_us,
                    pair[0].end_us(),
                    pair[1].start_us,
                    pair[1].end_us()
                );
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_resolves_library_uri_and_inherits_delogos_by_content_hash() {
        use crate::library::{AssetLibraryStore, AssetMemoryUpdate, normalize_library_path};

        let dir = std::env::temp_dir().join(format!(
            "colliecut_sb_lib_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let lib_dir = dir.join("zen_lib");
        let copy_dir = dir.join("project_media");
        std::fs::create_dir_all(&lib_dir).unwrap();
        std::fs::create_dir_all(&copy_dir).unwrap();

        let orig_path = lib_dir.join("05_竹叶水滴微距慢镜.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([28, 76, 52, 255]))
            .save(&orig_path)
            .unwrap();
        let tags_only_path = lib_dir.join("06_tags_only.png");
        image::RgbaImage::from_pixel(320, 180, image::Rgba([90, 40, 120, 255]))
            .save(&tags_only_path)
            .unwrap();
        let copied_path = copy_dir.join("renamed_zen_copy.png");
        std::fs::copy(&orig_path, &copied_path).unwrap();

        let store = AssetLibraryStore::open_in_memory().unwrap();
        store.add_root(Some(&lib_dir), Some("禅意素材库")).unwrap();
        let scan_rep = store.scan(Some(&lib_dir), true).unwrap();
        assert_eq!(scan_rep.indexed_new_or_updated, 2);

        let remembered_delogos = vec![
            DelogoRegion {
                x: 0.02,
                y: 0.03,
                w: 0.18,
                h: 0.07,
                feather: 0.016,
                mode: DelogoMode::EdgeInpaint,
            },
            DelogoRegion {
                x: 0.78,
                y: 0.85,
                w: 0.20,
                h: 0.09,
                feather: 0.018,
                mode: DelogoMode::SoftBlur,
            },
        ];
        store
            .remember_asset(
                &orig_path,
                &AssetMemoryUpdate {
                    delogos: Some(remembered_delogos.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .remember_asset(
                &tags_only_path,
                &AssetMemoryUpdate {
                    tags: Some(vec!["禅意".to_string()]),
                    ..Default::default()
                },
            )
            .unwrap();

        let spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "Library URI + Delogo Inheritance",
            "aspect": "16:9",
            "fps": 30,
            "normalize_lufs": null,
            "beats": [
                {
                    "duration": 5.0,
                    "shots": [
                        {
                            "path": "library://05_竹叶水滴微距慢镜.png",
                            "fraction": 1.0
                        },
                        {
                            "path": copied_path.to_string_lossy(),
                            "fraction": 1.0,
                            "inherit_delogo": false
                        },
                        {
                            "path": copied_path.to_string_lossy(),
                            "fraction": 1.0,
                            "delogos": [
                                { "x": 0.40, "y": 0.40, "w": 0.15, "h": 0.08, "mode": "mosaic" }
                            ]
                        },
                        {
                            "path": copied_path.to_string_lossy(),
                            "fraction": 1.0,
                            "delogo": { "x": 0.10, "y": 0.10, "w": 0.12, "h": 0.06, "mode": "soft_blur" }
                        },
                        {
                            "path": "library://06_tags_only.png",
                            "fraction": 1.0
                        }
                    ]
                }
            ]
        }))
        .unwrap();

        assert!(spec.beats[0].shots[0].inherit_delogo);
        assert!(!spec.beats[0].shots[1].inherit_delogo);
        assert!(spec.beats[0].shots[2].inherit_delogo);

        let mut proj = Project::default();
        let report = compile_storyboard_into_project_with_library(
            &mut proj,
            &spec,
            Some(&dir),
            Some(&dir),
            Some(&store),
        )
        .unwrap();

        assert_eq!(report.shot_count, 5);
        assert_eq!(report.delogo_count, 4);
        assert!(
            report.warnings.iter().any(|w| {
                w == "beat #1 shot #1 inherited 2 delogo region(s) from asset library"
            }),
            "expected delogo inheritance warning, got: {:?}",
            report.warnings
        );
        assert!(
            !report.warnings.iter().any(|w| w.contains("shot #2 inherited")),
            "shot #2 opted out of inherit_delogo"
        );
        assert!(
            !report.warnings.iter().any(|w| w.contains("shot #3 inherited")),
            "shot #3 had explicit delogos"
        );
        assert!(
            !report.warnings.iter().any(|w| w.contains("shot #4 inherited")),
            "shot #4 had explicit singular delogo"
        );
        assert!(
            !report.warnings.iter().any(|w| w.contains("shot #5 inherited")),
            "shot #5 has no delogos in asset memory"
        );

        let v1_id = proj.video_tracks[0].id.clone();
        let mut v1_clips: Vec<_> = proj
            .clips
            .iter()
            .filter(|c| c.track_id == v1_id)
            .collect();
        v1_clips.sort_by_key(|c| c.start_us);
        assert_eq!(v1_clips.len(), 5);

        // Shot 1: resolved from library:// to orig_path & inherited 2 delogo regions.
        let s1_asset = proj
            .assets
            .iter()
            .find(|a| Some(&a.id) == v1_clips[0].asset_id.as_ref())
            .expect("shot 1 asset");
        assert_eq!(
            normalize_library_path(Path::new(&s1_asset.path)),
            normalize_library_path(&orig_path)
        );
        let s1_delogos = v1_clips[0]
            .effects
            .expect("shot 1 must inherit effects")
            .all_delogos();
        assert_eq!(s1_delogos.len(), 2);
        assert_eq!(s1_delogos[0].mode, DelogoMode::EdgeInpaint);
        assert_eq!(s1_delogos[1].mode, DelogoMode::SoftBlur);

        // Shot 2: inherit_delogo: false -> 0 delogos despite identical content hash.
        assert!(
            v1_clips[1]
                .effects
                .is_none_or(|fx| fx.all_delogos().is_empty()),
            "shot 2 with inherit_delogo: false must have 0 delogos"
        );

        // Shot 3: explicit delogos wins over inherited 2 regions.
        let s3_delogos = v1_clips[2]
            .effects
            .expect("shot 3 must have explicit delogo")
            .all_delogos();
        assert_eq!(s3_delogos.len(), 1);
        assert_eq!(s3_delogos[0].mode, DelogoMode::Mosaic);
        assert!((s3_delogos[0].x - 0.40).abs() < 1e-5);

        // Shot 4: explicit singular delogo wins over inherited 2 regions.
        let s4_delogos = v1_clips[3]
            .effects
            .expect("shot 4 must have explicit singular delogo")
            .all_delogos();
        assert_eq!(s4_delogos.len(), 1);
        assert_eq!(s4_delogos[0].mode, DelogoMode::SoftBlur);
        assert!((s4_delogos[0].x - 0.10).abs() < 1e-5);

        // Shot 5: tags-only memory -> 0 delogos and no warning.
        assert!(
            v1_clips[4]
                .effects
                .is_none_or(|fx| fx.all_delogos().is_empty()),
            "shot 5 with empty memory.delogos must have 0 delogos"
        );

        // Also verify library:// fails clearly when library is unavailable,
        // while normal paths degrade gracefully.
        let missing_lib_spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "Missing Library URI",
            "normalize_lufs": null,
            "beats": [{
                "duration": 1.0,
                "shots": [{ "path": "library://05_竹叶水滴微距慢镜.png" }]
            }]
        }))
        .unwrap();
        let mut bad_proj = Project::default();
        let err = compile_storyboard_into_project_with_library(
            &mut bad_proj,
            &missing_lib_spec,
            Some(&dir),
            Some(&dir),
            None,
        )
        .unwrap_err();
        assert!(
            err.contains("library://"),
            "missing library URI error should reference library://, got: {err}"
        );

        let offline_spec: StoryboardSpec = serde_json::from_value(serde_json::json!({
            "name": "Graceful Offline Compile",
            "normalize_lufs": null,
            "beats": [{
                "duration": 1.0,
                "shots": [{ "path": copied_path.to_string_lossy() }]
            }]
        }))
        .unwrap();
        let mut ok_proj = Project::default();
        let ok_rep = compile_storyboard_into_project_with_library(
            &mut ok_proj,
            &offline_spec,
            Some(&dir),
            Some(&dir),
            None,
        )
        .unwrap();
        assert_eq!(ok_rep.delogo_count, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_schema_includes_shot_inherit_delogo() {
        let schema_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("schemas")
            .join("storyboard.schema.json");
        let raw = std::fs::read_to_string(&schema_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", schema_path.display()));
        let schema: serde_json::Value =
            serde_json::from_str(&raw).expect("storyboard.schema.json must be valid JSON");

        let shot_props = schema["definitions"]["shot"]["properties"]
            .as_object()
            .expect("shot properties");
        let inherit = shot_props
            .get("inherit_delogo")
            .expect("shot properties must declare inherit_delogo");
        assert_eq!(inherit["type"], "boolean");
        assert_eq!(inherit["default"], true);
        let path_desc = shot_props["path"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            path_desc.contains("library://"),
            "shot.path description must document library:// URIs, got: {path_desc}"
        );
        let overlay_path_desc = schema["definitions"]["overlay"]["properties"]["path"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            overlay_path_desc.contains("library://"),
            "overlay.path description must document library:// URIs, got: {overlay_path_desc}"
        );
    }

    #[test]
    fn storyboard_shot_duration_auto_and_seconds_and_locked_title_card() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_shot_dur_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = image::RgbaImage::from_pixel(320, 180, image::Rgba([40, 80, 120, 255]));
        let img_path = dir.join("still.png");
        img.save(&img_path).unwrap();

        let raw = serde_json::json!({
            "name": "auto-dur-demo",
            "aspect": "9:16",
            "fps": 24,
            "normalize_lufs": null,
            "speed_guard": [0.85, 1.20],
            "title_cards": [
                {
                    "start": 0.0,
                    "end": 2.5,
                    "text": "再吃俺老孙一棒",
                    "size": 132.0,
                    "locked": true
                }
            ],
            "beats": [
                {
                    "shots": [
                        { "path": "still.png", "duration": 2.4 },
                        { "path": "still.png", "source_start": 0.5, "source_end": 3.5, "duration": "auto" }
                    ]
                }
            ]
        });
        let spec: StoryboardSpec = serde_json::from_value(raw).unwrap();
        let mut proj = Project::new("auto-dur-demo");
        let rep = compile_storyboard_into_project(&mut proj, &spec, Some(&dir), None).unwrap();
        assert_eq!(rep.beat_count, 1);
        assert!(
            (rep.beats[0].duration_s - 5.4).abs() < 0.02,
            "expected 5.4s beat duration, got {}",
            rep.beats[0].duration_s
        );
        let locked_card = proj
            .clips
            .iter()
            .find(|c| c.kind == ClipKind::Text && c.text.text == "再吃俺老孙一棒")
            .expect("locked title card must exist");
        assert!(locked_card.text.locked);
        assert_eq!(locked_card.text.size, 132.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_dual_line_poster_subtitles_zones_auto_pinyin_and_brand_frame_transparent_scrim() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_dual_sub_storyboard_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = image::RgbaImage::from_pixel(320, 180, image::Rgba([40, 80, 120, 255]));
        img.save(dir.join("still.png")).unwrap();

        let srt = "\
1
00:00:00,500 --> 00:00:02,000
唐长老都明了

2
00:00:02,500 --> 00:00:04,500
多喝牛奶，多补钙

3
00:00:05,200 --> 00:00:07,000
我左边有如来右边有二郎
";
        std::fs::write(dir.join("lyrics.srt"), srt).unwrap();

        let raw = serde_json::json!({
            "name": "jingyun-poster-demo",
            "aspect": "9:16",
            "fps": 24,
            "normalize_lufs": null,
            "brand_frame": {
                "template": "cinema_frame",
                "preset": "cream",
                "params": { "title": "耳石症" }
            },
            "subtitles": {
                "path": "lyrics.srt",
                "preset": "retro_poster_1964",
                "auto_pinyin": {
                    "enabled": true,
                    "case": "upper",
                    "overrides": { "长老": "ZHANG LAO" }
                },
                "long_line_scale": {
                    "min_chars": 10,
                    "size": 68.0,
                    "sub_size": 24.0
                },
                "zones": [
                    {
                        "beats": [2],
                        "y": 0.613,
                        "size": 86.0,
                        "sub_size": 30.0,
                        "bg_band": {
                            "color": "#ECE4D1",
                            "mode": "full_width",
                            "fixed_y_range": [0.5865, 0.6583]
                        }
                    },
                    {
                        "ranges": [[5.0, 7.5]],
                        "y": 0.613,
                        "size": 86.0,
                        "sub_size": 30.0,
                        "bg_band": {
                            "color": "#ECE4D1",
                            "mode": "full_width",
                            "fixed_y_range": [0.5865, 0.6583]
                        }
                    }
                ],
                "fade_in": 0.04,
                "fade_out": 0.04
            },
            "beats": [
                {
                    "shots": [{ "path": "still.png", "duration": 2.2 }],
                    "overlays": [{
                        "template": "story_card",
                        "preset": "cinema_scrim",
                        "params": { "lines": ["序言测试"] }
                    }]
                },
                {
                    "shots": [{ "path": "still.png", "duration": 2.6 }]
                },
                {
                    "shots": [{ "path": "still.png", "duration": 2.8 }]
                }
            ]
        });

        let spec: StoryboardSpec = serde_json::from_value(raw).unwrap();
        let mut proj = Project::new("jingyun-poster-demo");
        let rep = compile_storyboard_into_project(&mut proj, &spec, Some(&dir), None).unwrap();
        assert_eq!(rep.subtitle_count, 3);

        // 1. story_card cinema_scrim must auto-default transparent_matte=true when brand_frame exists
        let scrim_clip = proj
            .clips
            .iter()
            .find(|c| {
                c.svg_template
                    .as_ref()
                    .is_some_and(|t| t.template == "story_card" && t.preset.as_deref() == Some("cinema_scrim"))
            })
            .expect("story_card cinema_scrim clip");
        assert_eq!(
            scrim_clip
                .svg_template
                .as_ref()
                .unwrap()
                .params
                .get("transparent_matte"),
            Some(&serde_json::Value::Bool(true))
        );

        // 2. Verify all 3 subtitle clips: verse default vs beat-2 zone vs range zone + long_line_scale
        let mut subs: Vec<&Clip> = proj
            .clips
            .iter()
            .filter(|c| c.kind == ClipKind::Text)
            .collect();
        subs.sort_by_key(|c| c.start_us);
        assert_eq!(subs.len(), 3);

        // Cue 1 (verse, beat 1): default poster y=0.698, no bg_band, polyphone pinyin
        assert!((subs[0].text.y - 0.698).abs() < 1e-4);
        assert_eq!(subs[0].text.shadow_opacity, 0.0);
        assert!(subs[0].text.bg_band.is_none());
        assert_eq!(
            subs[0].text.sub_line.as_ref().unwrap().text,
            "TANG ZHANG LAO DOU MING LIAO"
        );

        // Cue 2 (chorus, beat 2): zone matched via beats:[2] -> y=0.613, size=86, bg_band fixed_y_range, split pinyin
        assert!((subs[1].text.y - 0.613).abs() < 1e-4);
        assert_eq!(subs[1].text.size, 86.0);
        assert_eq!(subs[1].text.sub_line.as_ref().unwrap().size, 30.0);
        assert_eq!(
            subs[1].text.sub_line.as_ref().unwrap().text,
            "DUO HE NIU NAI|DUO BU GAI"
        );
        assert_eq!(
            subs[1].text.bg_band.as_ref().unwrap().fixed_y_range,
            Some((0.5865, 0.6583))
        );

        // Cue 3 (range zone + 11 chars >= min_chars 10): matched range zone AND long_line_scale clamped size to 68 / sub 24
        assert!((subs[2].text.y - 0.613).abs() < 1e-4);
        assert_eq!(subs[2].text.size, 68.0);
        assert_eq!(subs[2].text.sub_line.as_ref().unwrap().size, 24.0);
        assert!(subs[2].text.bg_band.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
