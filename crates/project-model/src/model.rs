use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::captions::{CaptionFix, CaptionTrack, Transcript};
use crate::id::{AssetId, ClipId, FolderId, LinkId, MarkerId, TrackId};
use crate::keyframes::ClipKeyframes;
use crate::motion::{SpeedRamp, ZoomMove};
use crate::time::{FrameRate, MICROS_PER_SEC, Micros};

/// Current persisted JSON project schema version.
pub const PROJECT_SCHEMA_VERSION: u32 = 1;

/// Converts decibels to linear gain, treating `<= -59.5 dB` as digital silence.
pub fn db_to_linear(db: f32) -> f32 {
    if db <= -59.5 {
        0.0
    } else {
        10.0_f32.powf(db / 20.0)
    }
}

/// Standard canvas aspect/resolution presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AspectPreset {
    Widescreen16x9,
    Widescreen4K,
    Vertical9x16,
    Square1x1,
    Portrait4x5,
}

impl AspectPreset {
    pub const ALL: [AspectPreset; 5] = [
        AspectPreset::Widescreen16x9,
        AspectPreset::Widescreen4K,
        AspectPreset::Vertical9x16,
        AspectPreset::Square1x1,
        AspectPreset::Portrait4x5,
    ];

    /// Target `(width, height)` in pixels.
    pub fn dimensions(self) -> (u32, u32) {
        match self {
            AspectPreset::Widescreen16x9 => (1920, 1080),
            AspectPreset::Widescreen4K => (3840, 2160),
            AspectPreset::Vertical9x16 => (1080, 1920),
            AspectPreset::Square1x1 => (1080, 1080),
            AspectPreset::Portrait4x5 => (1080, 1350),
        }
    }

    pub fn width(self) -> u32 {
        self.dimensions().0
    }

    pub fn height(self) -> u32 {
        self.dimensions().1
    }

    /// Matches exact preset dimensions if one corresponds to `(width, height)`.
    pub fn from_dimensions(width: u32, height: u32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.dimensions() == (width, height))
    }
}

/// Linear/sRGB floating-point RGBA color in `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    pub const DEFAULT_SOLID: Self = Self {
        r: 0.16,
        g: 0.16,
        b: 0.20,
        a: 1.0,
    };

    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn to_array(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

impl Default for Rgba {
    fn default() -> Self {
        Self::DEFAULT_SOLID
    }
}

/// Whether a track holds visual clips, dedicated text/subtitle clips, or audio clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
    Text,
}

/// A single video or audio lane on the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub kind: TrackKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub gain_db: f32,
}

impl Track {
    pub fn new(kind: TrackKind) -> Self {
        Self {
            id: TrackId::new(),
            kind,
            name: None,
            hidden: false,
            muted: false,
            solo: false,
            locked: false,
            gain_db: 0.0,
        }
    }
}

/// Kind of imported media file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Audio,
    Image,
}

/// A media file registered in the project's Media Library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaAsset {
    pub id: AssetId,
    pub path: String,
    #[serde(default)]
    pub relative_path: Option<String>,
    pub name: String,
    pub kind: MediaKind,
    pub duration_us: Micros,
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub has_audio: bool,
}

/// Kind of clip placed on a timeline track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    Video,
    Audio,
    Image,
    Solid,
    Text,
}

impl ClipKind {
    /// Primary track kind for this clip.
    pub const fn track_kind(self) -> TrackKind {
        match self {
            ClipKind::Audio => TrackKind::Audio,
            ClipKind::Text => TrackKind::Text,
            ClipKind::Video | ClipKind::Image | ClipKind::Solid => TrackKind::Video,
        }
    }

    /// Whether this clip may live on a track of `track_kind`.
    /// `ClipKind::Text` prefers `TrackKind::Text` (`T1..Tn`) but remains compatible with
    /// legacy `TrackKind::Video` tracks for seamless backward compatibility.
    pub const fn is_compatible_with(self, track_kind: TrackKind) -> bool {
        match self {
            ClipKind::Audio => matches!(track_kind, TrackKind::Audio),
            ClipKind::Text => matches!(track_kind, TrackKind::Text | TrackKind::Video),
            ClipKind::Video | ClipKind::Image | ClipKind::Solid => {
                matches!(track_kind, TrackKind::Video)
            }
        }
    }

    /// Whether the clip plays linearly through a time-based media source.
    pub const fn uses_source(self) -> bool {
        matches!(self, ClipKind::Video | ClipKind::Audio)
    }

    /// Whether scale/pan frame transforms apply to this clip.
    pub const fn is_transformable(self) -> bool {
        matches!(self, ClipKind::Video | ClipKind::Image | ClipKind::Solid)
    }
}

/// Curve shaping fade-in and fade-out opacity/volume envelopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    Smooth,
}

impl FadeCurve {
    pub const ALL: [FadeCurve; 4] = [
        FadeCurve::Linear,
        FadeCurve::EaseIn,
        FadeCurve::EaseOut,
        FadeCurve::Smooth,
    ];

    /// Maps normalized fade progress `x` in `[0.0, 1.0]` through the curve.
    pub fn apply(self, x: f32) -> f32 {
        let t = x.clamp(0.0, 1.0);
        match self {
            FadeCurve::Linear => t,
            FadeCurve::EaseIn => t * t * t,
            FadeCurve::EaseOut => {
                let inv = 1.0 - t;
                1.0 - inv * inv * inv
            }
            FadeCurve::Smooth => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// Film look + basic exposure/contrast/saturation grade for visual clips.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorGrade {
    #[serde(default)]
    pub look: String,
    #[serde(default)]
    pub exposure: f32,
    #[serde(default = "default_one_f32")]
    pub contrast: f32,
    #[serde(default = "default_one_f32")]
    pub saturation: f32,
}

impl Default for ColorGrade {
    fn default() -> Self {
        Self {
            look: String::new(),
            exposure: 0.0,
            contrast: 1.0,
            saturation: 1.0,
        }
    }
}

impl ColorGrade {
    pub fn is_identity(&self) -> bool {
        (self.look.is_empty() || self.look.eq_ignore_ascii_case("none"))
            && self.exposure.abs() < 1e-6
            && (self.contrast - 1.0).abs() < 1e-6
            && (self.saturation - 1.0).abs() < 1e-6
    }
}

/// Scale, normalized pan offset, and optional animated [`ZoomMove`] for visual clips.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClipTransform {
    #[serde(default = "default_one_f32")]
    pub scale: f32,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    /// Optional smooth push-in / pull-out / in-and-out animation between full frame and this framing.
    #[serde(default)]
    pub zoom: Option<ZoomMove>,
}

impl Default for ClipTransform {
    fn default() -> Self {
        Self {
            scale: 1.0,
            x: 0.0,
            y: 0.0,
            zoom: None,
        }
    }
}

impl ClipTransform {
    pub fn is_identity(&self) -> bool {
        (self.scale - 1.0).abs() < 1e-6 && self.x.abs() < 1e-6 && self.y.abs() < 1e-6
    }

    /// Evaluates the effective static transform at `clip_offset_us` from clip start, applying any
    /// active [`ZoomMove`] animation.
    pub fn evaluate_at_us(&self, clip_offset_us: Micros) -> Self {
        let Some(zoom) = self.zoom else {
            return *self;
        };
        let u_secs = (clip_offset_us.max(0) as f64) / (MICROS_PER_SEC as f64);
        let amt = zoom.amount_at(u_secs) as f32;
        Self {
            scale: 1.0 + (self.scale - 1.0) * amt,
            x: self.x * amt,
            y: self.y * amt,
            zoom: None,
        }
    }
}

/// Built-in real-time GPU entrance/motion animation for native `ClipKind::Text` clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAnimation {
    #[default]
    None,
    /// Smooth upward float + opacity fade-in.
    FadeUp,
    /// Energetic spring pop-in with gentle overshoot bounce.
    PopBounce,
    /// Crisp eased horizontal slide-in from the right.
    SlideLeft,
    /// Soft focus-in blur reveal.
    BlurReveal,
    /// Slow cinematic scale-in drift.
    ZoomIn,
}

impl TextAnimation {
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::FadeUp,
        Self::PopBounce,
        Self::SlideLeft,
        Self::BlurReveal,
        Self::ZoomIn,
    ];

    pub fn is_default(&self) -> bool {
        matches!(self, Self::None)
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::FadeUp => "fade_up",
            Self::PopBounce => "pop_bounce",
            Self::SlideLeft => "slide_left",
            Self::BlurReveal => "blur_reveal",
            Self::ZoomIn => "zoom_in",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "" => Some(Self::None),
            "fade_up" | "fadeup" => Some(Self::FadeUp),
            "pop_bounce" | "pop" | "bounce" => Some(Self::PopBounce),
            "slide_left" | "slide" => Some(Self::SlideLeft),
            "blur_reveal" | "blur" => Some(Self::BlurReveal),
            "zoom_in" | "zoom" => Some(Self::ZoomIn),
            _ => None,
        }
    }
}

/// Reading direction for text clips, subtitles, and dynamic captions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextOrientation {
    /// Standard left-to-right horizontal lines.
    #[default]
    Horizontal,
    /// Traditional top-to-bottom vertical columns, wrapping right-to-left.
    Vertical,
}

impl TextOrientation {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Horizontal)
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "horizontal" | "h" | "横排" => Some(Self::Horizontal),
            "vertical" | "v" | "竖排" => Some(Self::Vertical),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }
}

/// Horizontal layout mode for single-clip text & dual-line styled subtitles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextLayoutMode {
    /// Traditional centered layout (default, fully backward-compatible with legacy projects).
    #[default]
    Centered,
    /// Split primary and secondary lines into equal phrase columns so each secondary phrase
    /// centers directly beneath its corresponding primary phrase.
    SplitColumns,
}

impl TextLayoutMode {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Centered)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Centered => "centered",
            Self::SplitColumns => "split_columns",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "centered" | "center" | "default" => Some(Self::Centered),
            "split_columns" | "split-columns" | "columns" | "split" => Some(Self::SplitColumns),
            _ => None,
        }
    }
}

/// Geometry mode for optional subtitle background band.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextBgBandMode {
    /// Full canvas-width strip (e.g. 1964 poster paper strip).
    #[default]
    FullWidth,
    /// Rounded-rectangle capsule hugging the text bounding box.
    Pill,
}

impl TextBgBandMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FullWidth => "full_width",
            Self::Pill => "pill",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "full_width" | "full-width" | "full" | "strip" | "band" => Some(Self::FullWidth),
            "pill" | "capsule" | "box" => Some(Self::Pill),
            _ => None,
        }
    }
}

/// Secondary line attached atomically to a single [`ClipKind::Text`] clip (pinyin, translation,
/// romaji, etc.).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextSubLine {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub font_name: String,
    #[serde(default)]
    pub bold: bool,
    /// Point size relative to a 1080px short canvas edge.
    #[serde(default = "default_sub_size")]
    pub size: f32,
    #[serde(default = "default_white")]
    pub color: Rgba,
    /// Additional inter-character spacing (px relative to a 1080px short canvas edge).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub letter_spacing: f32,
    /// Vertical gap between primary line bottom and secondary line top (px relative to 1080px).
    #[serde(default = "default_sub_gap")]
    pub gap: f32,
    /// When `true`, the secondary text was manually edited (e.g. polyphone fix) and batch
    /// auto-pinyin regeneration must not overwrite it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub manual_override: bool,
}

impl Default for TextSubLine {
    fn default() -> Self {
        Self {
            text: String::new(),
            font_name: String::new(),
            bold: false,
            size: default_sub_size(),
            color: Rgba::WHITE,
            letter_spacing: 0.0,
            gap: default_sub_gap(),
            manual_override: false,
        }
    }
}

/// Optional solid background band rendered directly behind a text clip (and faded in lockstep).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBgBand {
    #[serde(default = "default_band_color")]
    pub color: Rgba,
    #[serde(default)]
    pub mode: TextBgBandMode,
    /// Vertical padding around text bounds (px relative to 1080px short edge) when `fixed_y_range`
    /// is `None`.
    #[serde(default = "default_band_pad_y")]
    pub pad_y: f32,
    /// Optional fixed normalized vertical band range `(y0, y1)` in `[0.0, 1.0]` for pixel-exact
    /// poster strip alignment (e.g. `[0.5865, 0.6583]` for `y = 1126..1264` on 1080×1920).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_y_range: Option<(f32, f32)>,
}

impl Default for TextBgBand {
    fn default() -> Self {
        Self {
            color: default_band_color(),
            mode: TextBgBandMode::FullWidth,
            pad_y: default_band_pad_y(),
            fixed_y_range: None,
        }
    }
}

/// Built-in cross-platform styled subtitle presets for [`TextStyle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubtitleStylePreset {
    DefaultPlain,
    RetroPoster1964,
    BilingualCinema,
    EditorialMinimal,
}

impl SubtitleStylePreset {
    pub const ALL: [Self; 4] = [
        Self::DefaultPlain,
        Self::RetroPoster1964,
        Self::BilingualCinema,
        Self::EditorialMinimal,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::DefaultPlain => "default",
            Self::RetroPoster1964 => "retro_poster_1964",
            Self::BilingualCinema => "bilingual_cinema",
            Self::EditorialMinimal => "editorial_minimal",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "plain" | "default_plain" => Some(Self::DefaultPlain),
            "retro_poster_1964" | "retro_poster" | "poster_1964" | "1964" => {
                Some(Self::RetroPoster1964)
            }
            "bilingual_cinema" | "bilingual" | "cinema_bilingual" => Some(Self::BilingualCinema),
            "editorial_minimal" | "editorial" | "minimal" => Some(Self::EditorialMinimal),
            _ => None,
        }
    }

    /// Returns a template [`TextStyle`] configured for this preset (with empty text fields).
    pub fn to_style(self) -> TextStyle {
        match self {
            Self::DefaultPlain => TextStyle {
                text: String::new(),
                font_name: String::new(),
                bold: true,
                size: 54.0,
                color: Rgba::WHITE,
                x: 0.5,
                y: 0.86,
                orientation: TextOrientation::Horizontal,
                animation: TextAnimation::None,
                locked: false,
                letter_spacing: 0.0,
                shadow_opacity: default_shadow_opacity(),
                stroke_color: None,
                stroke_width: 0.0,
                layout: TextLayoutMode::Centered,
                column_separator: default_column_separator(),
                column_gap: default_column_gap(),
                sub_line: None,
                bg_band: None,
                style_preset: Some(self.slug().to_string()),
            },
            Self::RetroPoster1964 => TextStyle {
                text: String::new(),
                font_name: "Alimama DaoLiTi, Baoli SC, LiSu, Songti SC".to_string(),
                bold: true,
                size: 74.0,
                color: Rgba::new(0xC9 as f32 / 255.0, 0x2B as f32 / 255.0, 0x1D as f32 / 255.0, 1.0),
                x: 0.5,
                y: 0.698,
                orientation: TextOrientation::Horizontal,
                animation: TextAnimation::None,
                locked: false,
                letter_spacing: 4.0,
                shadow_opacity: 0.0,
                stroke_color: None,
                stroke_width: 0.0,
                layout: TextLayoutMode::SplitColumns,
                column_separator: default_column_separator(),
                column_gap: 64.0,
                sub_line: Some(TextSubLine {
                    text: String::new(),
                    font_name: "Georgia Bold, Iowan Old Style, Times New Roman".to_string(),
                    bold: false,
                    size: 27.0,
                    color: Rgba::new(
                        0x5D as f32 / 255.0,
                        0x7F as f32 / 255.0,
                        0x67 as f32 / 255.0,
                        1.0,
                    ),
                    letter_spacing: 1.5,
                    gap: 18.0,
                    manual_override: false,
                }),
                bg_band: None,
                style_preset: Some(self.slug().to_string()),
            },
            Self::BilingualCinema => TextStyle {
                text: String::new(),
                font_name: "PingFang SC, Microsoft YaHei, Noto Sans CJK".to_string(),
                bold: false,
                size: 52.0,
                color: Rgba::WHITE,
                x: 0.5,
                y: 0.87,
                orientation: TextOrientation::Horizontal,
                animation: TextAnimation::None,
                locked: false,
                letter_spacing: 1.5,
                shadow_opacity: 0.60,
                stroke_color: None,
                stroke_width: 0.0,
                layout: TextLayoutMode::Centered,
                column_separator: default_column_separator(),
                column_gap: default_column_gap(),
                sub_line: Some(TextSubLine {
                    text: String::new(),
                    font_name: "Helvetica Neue, Arial, DejaVu Sans".to_string(),
                    bold: false,
                    size: 28.0,
                    color: Rgba::new(0.92, 0.90, 0.84, 0.94),
                    letter_spacing: 0.5,
                    gap: 10.0,
                    manual_override: false,
                }),
                bg_band: None,
                style_preset: Some(self.slug().to_string()),
            },
            Self::EditorialMinimal => TextStyle {
                text: String::new(),
                font_name: "Songti SC, SimSun, Noto Serif CJK".to_string(),
                bold: false,
                size: 56.0,
                color: Rgba::new(0x3D as f32 / 255.0, 0x30 as f32 / 255.0, 0x24 as f32 / 255.0, 1.0),
                x: 0.5,
                y: 0.82,
                orientation: TextOrientation::Horizontal,
                animation: TextAnimation::None,
                locked: false,
                letter_spacing: 3.0,
                shadow_opacity: 0.0,
                stroke_color: None,
                stroke_width: 0.0,
                layout: TextLayoutMode::Centered,
                column_separator: default_column_separator(),
                column_gap: default_column_gap(),
                sub_line: None,
                bg_band: None,
                style_preset: Some(self.slug().to_string()),
            },
        }
    }
}

/// Typography and normalized screen placement for text title and styled subtitle clips.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    #[serde(default = "default_text_string")]
    pub text: String,
    #[serde(default)]
    pub font_name: String,
    #[serde(default = "default_true")]
    pub bold: bool,
    /// Point size relative to a 1080px-tall frame.
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default = "default_white")]
    pub color: Rgba,
    /// Normalized horizontal center `[0.0, 1.0]`.
    #[serde(default = "default_half_f32")]
    pub x: f32,
    /// Normalized vertical center `[0.0, 1.0]`.
    #[serde(default = "default_half_f32")]
    pub y: f32,
    /// Horizontal lines (default) or vertical top-to-bottom columns.
    #[serde(default, skip_serializing_if = "TextOrientation::is_default")]
    pub orientation: TextOrientation,
    /// Optional real-time GPU entrance/motion animation.
    #[serde(default, skip_serializing_if = "TextAnimation::is_default")]
    pub animation: TextAnimation,
    /// When `true`, automated critique/auto-fix preserves explicit font sizing and placement.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    /// Inter-character tracking (px relative to a 1080px short canvas edge).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub letter_spacing: f32,
    /// Drop shadow opacity in `[0.0, 1.0]` (defaults to `0.55` for legacy compatibility;
    /// set `0.0` for flat print / letterpress look).
    #[serde(
        default = "default_shadow_opacity",
        skip_serializing_if = "is_default_shadow_opacity"
    )]
    pub shadow_opacity: f32,
    /// Optional outline stroke color around glyphs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_color: Option<Rgba>,
    /// Outline stroke thickness (px relative to a 1080px short canvas edge).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub stroke_width: f32,
    /// Centered vs phrase-aligned split-column layout.
    #[serde(default, skip_serializing_if = "TextLayoutMode::is_default")]
    pub layout: TextLayoutMode,
    /// Delimiter used to split phrases in [`TextLayoutMode::SplitColumns`] (default `"，"`).
    #[serde(
        default = "default_column_separator",
        skip_serializing_if = "is_default_column_separator"
    )]
    pub column_separator: String,
    /// Horizontal spacing between columns in [`TextLayoutMode::SplitColumns`] (px at 1080px).
    #[serde(
        default = "default_column_gap",
        skip_serializing_if = "is_default_column_gap"
    )]
    pub column_gap: f32,
    /// Optional secondary line (pinyin, translation, romaji) rendered atomically below `text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_line: Option<TextSubLine>,
    /// Optional solid background strip or rounded pill rendered beneath text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg_band: Option<TextBgBand>,
    /// Optional built-in preset identifier for UI recall (e.g. `"retro_poster_1964"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_preset: Option<String>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            text: default_text_string(),
            font_name: String::new(),
            bold: true,
            size: default_text_size(),
            color: Rgba::WHITE,
            x: 0.5,
            y: 0.5,
            orientation: TextOrientation::Horizontal,
            animation: TextAnimation::None,
            locked: false,
            letter_spacing: 0.0,
            shadow_opacity: default_shadow_opacity(),
            stroke_color: None,
            stroke_width: 0.0,
            layout: TextLayoutMode::Centered,
            column_separator: default_column_separator(),
            column_gap: default_column_gap(),
            sub_line: None,
            bg_band: None,
            style_preset: None,
        }
    }
}

impl TextStyle {
    /// Copies all typography, color, layout, background band, and secondary-line style settings
    /// from `template` onto `self` while preserving `self.text` and (when `template.sub_line` is
    /// present) preserving `self.sub_line.text` and `self.sub_line.manual_override`.
    pub fn apply_style_from(&mut self, template: &TextStyle) {
        self.font_name = template.font_name.clone();
        self.bold = template.bold;
        self.size = template.size;
        self.color = template.color;
        self.x = template.x;
        self.y = template.y;
        self.orientation = template.orientation;
        self.animation = template.animation;
        self.letter_spacing = template.letter_spacing;
        self.shadow_opacity = template.shadow_opacity;
        self.stroke_color = template.stroke_color;
        self.stroke_width = template.stroke_width;
        self.layout = template.layout;
        self.column_separator = template.column_separator.clone();
        self.column_gap = template.column_gap;
        self.bg_band = template.bg_band.clone();
        self.style_preset = template.style_preset.clone();
        match (&template.sub_line, &mut self.sub_line) {
            (Some(tpl_sub), Some(existing)) => {
                existing.font_name = tpl_sub.font_name.clone();
                existing.bold = tpl_sub.bold;
                existing.size = tpl_sub.size;
                existing.color = tpl_sub.color;
                existing.letter_spacing = tpl_sub.letter_spacing;
                existing.gap = tpl_sub.gap;
            }
            (Some(tpl_sub), None) => {
                let mut sub = tpl_sub.clone();
                sub.text.clear();
                sub.manual_override = false;
                self.sub_line = Some(sub);
            }
            (None, _) => {
                self.sub_line = None;
            }
        }
    }

    /// Applies a built-in [`SubtitleStylePreset`] while preserving `self.text` and any existing
    /// secondary-line text & manual override lock.
    pub fn apply_preset(&mut self, preset: SubtitleStylePreset) {
        let tpl = preset.to_style();
        self.apply_style_from(&tpl);
    }
}

fn default_shadow_opacity() -> f32 {
    0.55
}

fn is_default_shadow_opacity(v: &f32) -> bool {
    (*v - 0.55).abs() < 1e-5
}

fn default_column_separator() -> String {
    "，".to_string()
}

fn is_default_column_separator(s: &String) -> bool {
    s == "，"
}

fn default_column_gap() -> f32 {
    72.0
}

fn is_default_column_gap(v: &f32) -> bool {
    (*v - 72.0).abs() < 1e-5
}

fn default_sub_size() -> f32 {
    28.0
}

fn default_sub_gap() -> f32 {
    16.0
}

fn default_band_pad_y() -> f32 {
    16.0
}

fn default_band_color() -> Rgba {
    Rgba::new(0xEC as f32 / 255.0, 0xE4 as f32 / 255.0, 0xD1 as f32 / 255.0, 1.0)
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_true(v: &bool) -> bool {
    *v
}

/// Supported transition types between adjacent visual clips on the same track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    #[default]
    CrossDissolve,
    /// High-energy horizontal directional motion-blur slide transition.
    WhipPan,
    /// Dynamic radial zoom-blur push transition.
    ZoomBlur,
    /// Bright cinematic white flash peaking at the cut midpoint.
    FlashWhite,
    /// Classic film dip-to-black between scenes.
    DipToBlack,
    /// Clean eased horizontal push-in from the right.
    SlideLeft,
    /// Clean eased vertical slide-up reveal from the bottom.
    SlideUp,
    /// Digital RGB split & horizontal tear glitch cut.
    GlitchCut,
    /// Warm golden-amber analog lens light-leak wash.
    LightLeak,
    /// Smooth radial iris circle reveal from the center.
    CircleReveal,
}

impl TransitionKind {
    pub const ALL: [Self; 10] = [
        Self::CrossDissolve,
        Self::WhipPan,
        Self::ZoomBlur,
        Self::FlashWhite,
        Self::DipToBlack,
        Self::SlideLeft,
        Self::SlideUp,
        Self::GlitchCut,
        Self::LightLeak,
        Self::CircleReveal,
    ];

    pub fn shader_id(self) -> u32 {
        match self {
            Self::CrossDissolve => 0,
            Self::WhipPan => 1,
            Self::ZoomBlur => 2,
            Self::FlashWhite => 3,
            Self::DipToBlack => 4,
            Self::SlideLeft => 5,
            Self::SlideUp => 6,
            Self::GlitchCut => 7,
            Self::LightLeak => 8,
            Self::CircleReveal => 9,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::CrossDissolve => "dissolve",
            Self::WhipPan => "whip_pan",
            Self::ZoomBlur => "zoom_blur",
            Self::FlashWhite => "flash_white",
            Self::DipToBlack => "dip_to_black",
            Self::SlideLeft => "slide_left",
            Self::SlideUp => "slide_up",
            Self::GlitchCut => "glitch_cut",
            Self::LightLeak => "light_leak",
            Self::CircleReveal => "circle_reveal",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dissolve" | "cross_dissolve" | "fade" => Some(Self::CrossDissolve),
            "whip_pan" | "whip" => Some(Self::WhipPan),
            "zoom_blur" | "zoom" => Some(Self::ZoomBlur),
            "flash_white" | "flash" => Some(Self::FlashWhite),
            "dip_to_black" | "dip_black" | "black" => Some(Self::DipToBlack),
            "slide_left" | "slide" => Some(Self::SlideLeft),
            "slide_up" => Some(Self::SlideUp),
            "glitch_cut" | "glitch" => Some(Self::GlitchCut),
            "light_leak" | "leak" => Some(Self::LightLeak),
            "circle_reveal" | "iris" => Some(Self::CircleReveal),
            _ => None,
        }
    }
}

/// Camera Log input transfer profile converted analytically into Rec.709 before grading/LUTs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogProfile {
    #[default]
    None,
    AppleLog,
    SonySLog3,
    DjiDLogM,
}

impl LogProfile {
    pub const ALL: [Self; 4] = [
        Self::None,
        Self::AppleLog,
        Self::SonySLog3,
        Self::DjiDLogM,
    ];

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::None => "Rec.709 (None)",
            Self::AppleLog => "Apple Log",
            Self::SonySLog3 => "Sony S-Log3",
            Self::DjiDLogM => "DJI D-Log M",
        }
    }

    pub fn from_name(s: &str) -> Self {
        let norm: String = s
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        match norm.as_str() {
            "applelog" | "apple" => Self::AppleLog,
            "sonyslog3" | "slog3" => Self::SonySLog3,
            "djidlogm" | "dlogm" | "dlog" => Self::DjiDLogM,
            _ => Self::None,
        }
    }
}

/// Extended color management pipeline: camera Log-to-Rec.709 IDT + custom `.cube` 3D LUT.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorPipeline {
    #[serde(default)]
    pub log_profile: LogProfile,
    /// Optional path to a user-supplied Adobe/Iridas `.cube` 3D LUT file.
    #[serde(default)]
    pub custom_lut_path: Option<String>,
    /// Blend intensity for the active built-in or `.cube` 3D LUT in `[0.0, 1.0]`.
    #[serde(default = "default_one_f32")]
    pub lut_intensity: f32,
}

impl Default for ColorPipeline {
    fn default() -> Self {
        Self {
            log_profile: LogProfile::None,
            custom_lut_path: None,
            lut_intensity: 1.0,
        }
    }
}

impl ColorPipeline {
    pub fn is_identity(&self) -> bool {
        self.log_profile == LogProfile::None
            && self
                .custom_lut_path
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && (self.lut_intensity - 1.0).abs() < 1e-4
    }
}

/// Built-in real-time GPU watermark / logo removal algorithm mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelogoMode {
    /// Coons-patch 4-edge bilinear boundary inpainting with feathered border.
    #[default]
    EdgeInpaint,
    /// Multi-tap Gaussian-style soft blur over the watermark rectangle.
    SoftBlur,
    /// Crisp pixel mosaic redaction over the watermark rectangle.
    Mosaic,
}

impl DelogoMode {
    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "soft_blur" | "blur" | "gpu_blur" => Self::SoftBlur,
            "mosaic" | "pixelate" | "gpu_mosaic" => Self::Mosaic,
            _ => Self::EdgeInpaint,
        }
    }

    pub fn shader_id(self) -> u32 {
        match self {
            Self::EdgeInpaint => 1,
            Self::SoftBlur => 2,
            Self::Mosaic => 3,
        }
    }
}

/// Normalized `[0.0, 1.0]` source-space rectangle for real-time GPU watermark / logo removal.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DelogoRegion {
    /// Left edge in normalized source UV space `[0.0, 1.0]`.
    #[serde(default)]
    pub x: f32,
    /// Top edge in normalized source UV space `[0.0, 1.0]`.
    #[serde(default)]
    pub y: f32,
    /// Width in normalized source UV space `(0.0, 1.0]`.
    #[serde(default = "default_delogo_w")]
    pub w: f32,
    /// Height in normalized source UV space `(0.0, 1.0]`.
    #[serde(default = "default_delogo_h")]
    pub h: f32,
    /// Edge blend feather width in normalized UV space `[0.0, 0.08]`.
    #[serde(default = "default_delogo_feather")]
    pub feather: f32,
    /// Removal algorithm mode (`edge_inpaint`, `soft_blur`, `mosaic`).
    #[serde(default)]
    pub mode: DelogoMode,
}

impl Default for DelogoRegion {
    fn default() -> Self {
        Self {
            x: 0.78,
            y: 0.04,
            w: 0.18,
            h: 0.08,
            feather: default_delogo_feather(),
            mode: DelogoMode::EdgeInpaint,
        }
    }
}

fn default_delogo_w() -> f32 {
    0.18
}

fn default_delogo_h() -> f32 {
    0.08
}

fn default_delogo_feather() -> f32 {
    0.012
}

/// Custom compact serde for up to 3 extra Delogo regions stored inline (`Copy`, zero heap alloc)
/// while serializing cleanly as a JSON array `[ ... ]` and omitting when empty.
mod serde_extra_delogos {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::DelogoRegion;

    pub fn is_empty(arr: &[Option<DelogoRegion>; 3]) -> bool {
        arr.iter().all(Option::is_none)
    }

    pub fn serialize<S>(arr: &[Option<DelogoRegion>; 3], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let active: Vec<DelogoRegion> = arr.iter().filter_map(|&r| r).collect();
        active.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[Option<DelogoRegion>; 3], D::Error>
    where
        D: Deserializer<'de>,
    {
        let items = Vec::<DelogoRegion>::deserialize(deserializer)?;
        let mut out = [None; 3];
        for (slot, item) in out.iter_mut().zip(items.into_iter().take(3)) {
            *slot = Some(item);
        }
        Ok(out)
    }
}

/// How a visual clip fits into a mismatched canvas aspect ratio (e.g. 16:9 or 4:3 inside 9:16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    /// Default aspect-fit (letterbox/pillarbox when mismatched; `scale` zooms uniformly).
    #[default]
    Fit,
    /// Scale up to cover the entire canvas (may crop edges on mismatched aspects).
    Fill,
    /// Preserve 100% uncropped original framing centered over a softly blurred, darkened
    /// full-bleed copy of the same frame — ideal for horizontal MVs on 9:16 vertical canvases.
    ContainBlurredBg,
}

impl FitMode {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Fit)
    }

    pub fn from_str_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fit" | "contain" | "default" => Some(Self::Fit),
            "fill" | "cover" => Some(Self::Fill),
            "contain_blurred_bg" | "blurred_bg" | "blur_bg" | "vertical_cinema" => {
                Some(Self::ContainBlurredBg)
            }
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Fill => "fill",
            Self::ContainBlurredBg => "contain_blurred_bg",
        }
    }
}

/// Hardware GPU compositing blend mode for visual layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Add,
}

impl BlendMode {
    pub const ALL: [Self; 4] = [Self::Normal, Self::Multiply, Self::Screen, Self::Add];

    pub fn is_default(&self) -> bool {
        matches!(self, Self::Normal)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
            Self::Add => "add",
        }
    }

    pub fn from_str_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "normal" | "default" | "over" => Some(Self::Normal),
            "multiply" | "mul" => Some(Self::Multiply),
            "screen" => Some(Self::Screen),
            "add" | "additive" | "linear_dodge" | "plus" => Some(Self::Add),
            _ => None,
        }
    }
}

/// Creative WGSL GPU effects applied per visual clip in preview and export.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClipEffects {
    /// Rotation angle in degrees (`0.0` = upright).
    #[serde(default)]
    pub rotation_deg: f32,
    /// Radial darkening vignette strength in `[0.0, 1.0]`.
    #[serde(default)]
    pub vignette: f32,
    /// Organic animated film grain strength in `[0.0, 1.0]`.
    #[serde(default)]
    pub film_grain: f32,
    /// Normalized rounded-corner PiP radius in `[0.0, 0.5]`.
    #[serde(default)]
    pub corner_radius: f32,
    /// Normalized soft Gaussian-style blur radius in `[0.0, 1.0]` (`0.0` = crisp/off).
    #[serde(default)]
    pub blur_radius: f32,
    /// Canvas framing mode (`fit`, `fill`, or `contain_blurred_bg`).
    #[serde(default, skip_serializing_if = "FitMode::is_default")]
    pub fit_mode: FitMode,
    /// Hardware GPU layer blend mode (`normal`, `multiply`, `screen`, `add`).
    #[serde(default, skip_serializing_if = "BlendMode::is_default")]
    pub blend_mode: BlendMode,
    /// Enables green/blue/custom color Chroma Key matting.
    #[serde(default)]
    pub chroma_key_enabled: bool,
    /// Target key color (defaults to studio chroma green `#00B140`).
    #[serde(default = "default_chroma_green")]
    pub chroma_key_color: Rgba,
    /// Chroma distance threshold in `[0.02, 0.8]`.
    #[serde(default = "default_chroma_tolerance")]
    pub chroma_key_tolerance: f32,
    /// Edge feather softness in `[0.01, 0.4]`.
    #[serde(default = "default_chroma_softness")]
    pub chroma_key_softness: f32,
    /// Primary real-time GPU watermark / logo removal region in source UV space.
    #[serde(default)]
    pub delogo: Option<DelogoRegion>,
    /// Additional simultaneous GPU watermark / logo removal regions (up to 3 extra, 4 total).
    #[serde(
        default,
        skip_serializing_if = "serde_extra_delogos::is_empty",
        with = "serde_extra_delogos"
    )]
    pub extra_delogos: [Option<DelogoRegion>; 3],
    /// Dreamy highlight bloom / soft halation glow strength in `[0.0, 1.0]`.
    #[serde(default)]
    pub bloom: f32,
    /// Radial lens chromatic aberration (RGB dispersion) strength in `[0.0, 1.0]`.
    #[serde(default)]
    pub chromatic_aberration: f32,
    /// Digital glitch RGB split + horizontal scanline jitter in `[0.0, 1.0]`.
    #[serde(default)]
    pub glitch: f32,
    /// Warm animated analog lens light-leak wash in `[0.0, 1.0]`.
    #[serde(default)]
    pub light_leak: f32,
    /// Organic handheld / beat camera micro-shake intensity in `[0.0, 1.0]`.
    #[serde(default)]
    pub camera_shake: f32,
    /// Retro CRT / VHS scanlines + subtle chroma bleed in `[0.0, 1.0]`.
    #[serde(default)]
    pub vhs: f32,
    /// Non-destructive normalized source-UV crop margins in `[0.0, 0.95]` (`0.0` = uncropped).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub crop_left: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub crop_right: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub crop_top: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub crop_bottom: f32,
}

impl Default for ClipEffects {
    fn default() -> Self {
        Self {
            rotation_deg: 0.0,
            vignette: 0.0,
            film_grain: 0.0,
            corner_radius: 0.0,
            blur_radius: 0.0,
            fit_mode: FitMode::Fit,
            blend_mode: BlendMode::Normal,
            chroma_key_enabled: false,
            chroma_key_color: default_chroma_green(),
            chroma_key_tolerance: default_chroma_tolerance(),
            chroma_key_softness: default_chroma_softness(),
            delogo: None,
            extra_delogos: [None; 3],
            bloom: 0.0,
            chromatic_aberration: 0.0,
            glitch: 0.0,
            light_leak: 0.0,
            camera_shake: 0.0,
            vhs: 0.0,
            crop_left: 0.0,
            crop_right: 0.0,
            crop_top: 0.0,
            crop_bottom: 0.0,
        }
    }
}

impl ClipEffects {
    /// Returns all configured Delogo regions (primary + extras, capped at 4 GPU slots).
    pub fn all_delogos(&self) -> Vec<DelogoRegion> {
        let mut out = Vec::with_capacity(4);
        if let Some(primary) = self.delogo {
            out.push(primary);
        }
        for &extra in &self.extra_delogos {
            if let Some(r) = extra
                && out.len() < 4
            {
                out.push(r);
            }
        }
        out
    }

    /// Sets up to 4 simultaneous Delogo regions (first goes to `delogo`, remaining to `extra_delogos`).
    pub fn set_delogos(&mut self, regions: &[DelogoRegion]) {
        self.delogo = regions.first().copied();
        self.extra_delogos = [None; 3];
        for (slot, &r) in self.extra_delogos.iter_mut().zip(regions.iter().skip(1).take(3)) {
            *slot = Some(r);
        }
    }

    /// Returns sanitized source-UV visible crop bounds `[left, top, right, bottom]` guaranteed
    /// to preserve at least a `0.02` visible span on both axes.
    pub fn sanitized_crop_rect(&self) -> [f32; 4] {
        let mut l = if self.crop_left.is_finite() {
            self.crop_left.clamp(0.0, 0.96)
        } else {
            0.0
        };
        let mut r = if self.crop_right.is_finite() {
            self.crop_right.clamp(0.0, 0.96)
        } else {
            0.0
        };
        if l + r > 0.98 {
            let excess = (l + r - 0.98) * 0.5;
            l = (l - excess).max(0.0);
            r = (r - excess).max(0.0);
        }
        let mut t = if self.crop_top.is_finite() {
            self.crop_top.clamp(0.0, 0.96)
        } else {
            0.0
        };
        let mut b = if self.crop_bottom.is_finite() {
            self.crop_bottom.clamp(0.0, 0.96)
        } else {
            0.0
        };
        if t + b > 0.98 {
            let excess = (t + b - 0.98) * 0.5;
            t = (t - excess).max(0.0);
            b = (b - excess).max(0.0);
        }
        [l, t, (1.0 - r).max(l + 0.02), (1.0 - b).max(t + 0.02)]
    }

    pub fn is_identity(&self) -> bool {
        self.rotation_deg.abs() < 1e-4
            && self.vignette <= 1e-4
            && self.film_grain <= 1e-4
            && self.corner_radius <= 1e-4
            && self.blur_radius <= 1e-4
            && self.bloom <= 1e-4
            && self.chromatic_aberration <= 1e-4
            && self.glitch <= 1e-4
            && self.light_leak <= 1e-4
            && self.camera_shake <= 1e-4
            && self.vhs <= 1e-4
            && self.crop_left <= 1e-4
            && self.crop_right <= 1e-4
            && self.crop_top <= 1e-4
            && self.crop_bottom <= 1e-4
            && self.fit_mode == FitMode::Fit
            && self.blend_mode == BlendMode::Normal
            && !self.chroma_key_enabled
            && self.delogo.is_none()
            && self.extra_delogos.iter().all(Option::is_none)
    }
}

fn is_zero_f32(v: &f32) -> bool {
    v.abs() <= 1e-6
}

fn default_chroma_green() -> Rgba {
    Rgba::new(0.0, 0.694, 0.251, 1.0)
}

fn default_chroma_tolerance() -> f32 {
    0.26
}

fn default_chroma_softness() -> f32 {
    0.10
}

/// Incoming transition attached to the head of a visual clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Transition {
    #[serde(default)]
    pub kind: TransitionKind,
    pub duration_us: Micros,
}

impl Default for Transition {
    fn default() -> Self {
        Self {
            kind: TransitionKind::CrossDissolve,
            duration_us: 500_000,
        }
    }
}

/// Parameterized SVG template binding attached to an image overlay clip.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SvgTemplateBinding {
    pub template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
}

/// Built-in Voice Cleanup & 3-band EQ presets for audio clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioEqPreset {
    #[default]
    Off,
    ClearVoice,
    WarmPodcast,
    BackgroundMusic,
}

impl AudioEqPreset {
    pub const ALL: [Self; 4] = [
        Self::Off,
        Self::ClearVoice,
        Self::WarmPodcast,
        Self::BackgroundMusic,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::ClearVoice => "clear_voice",
            Self::WarmPodcast => "warm_podcast",
            Self::BackgroundMusic => "background_music",
        }
    }

    pub fn from_str_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "flat" => Some(Self::Off),
            "clear_voice" | "voice_clarity" | "voice" => Some(Self::ClearVoice),
            "warm_podcast" | "podcast_warm" | "podcast" => Some(Self::WarmPodcast),
            "background_music" | "bgm" => Some(Self::BackgroundMusic),
            _ => None,
        }
    }

    /// Converts this preset into concrete [`AudioEnhance`] DSP parameters.
    pub const fn to_enhance(self) -> AudioEnhance {
        match self {
            Self::Off => AudioEnhance {
                highpass_hz: 0.0,
                noise_gate_db: -80.0,
                low_db: 0.0,
                mid_db: 0.0,
                high_db: 0.0,
            },
            Self::ClearVoice => AudioEnhance::clear_voice(),
            Self::WarmPodcast => AudioEnhance::warm_podcast(),
            Self::BackgroundMusic => AudioEnhance::background_music(),
        }
    }
}

fn default_noise_gate_off_db() -> f32 {
    -80.0
}

/// Non-destructive per-clip Voice Cleanup (high-pass rumble filter + smooth RMS noise gate)
/// and 3-band EQ parameters applied at 48 kHz in both live playback and export.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AudioEnhance {
    /// 2nd-order Butterworth high-pass cutoff in Hz (`0.0` = off; active when `>= 20.0`, clamped `[20.0, 400.0]`).
    #[serde(default)]
    pub highpass_hz: f32,
    /// Smooth RMS noise gate threshold in dBFS (`-80.0` = off; active when `> -79.5`, clamped `[-60.0, -20.0]`).
    #[serde(default = "default_noise_gate_off_db")]
    pub noise_gate_db: f32,
    /// Low-shelf (120 Hz) EQ gain in dB, clamped `[-12.0, 12.0]`.
    #[serde(default)]
    pub low_db: f32,
    /// Mid peaking (2500 Hz, Q=1.0) EQ gain in dB, clamped `[-12.0, 12.0]`.
    #[serde(default)]
    pub mid_db: f32,
    /// High-shelf (8000 Hz) EQ gain in dB, clamped `[-12.0, 12.0]`.
    #[serde(default)]
    pub high_db: f32,
}

impl Default for AudioEnhance {
    fn default() -> Self {
        AudioEqPreset::Off.to_enhance()
    }
}

impl AudioEnhance {
    pub const fn clear_voice() -> Self {
        Self {
            highpass_hz: 85.0,
            noise_gate_db: -42.0,
            low_db: -2.0,
            mid_db: 3.0,
            high_db: 2.0,
        }
    }

    pub const fn warm_podcast() -> Self {
        Self {
            highpass_hz: 70.0,
            noise_gate_db: -45.0,
            low_db: 2.5,
            mid_db: 1.5,
            high_db: 0.5,
        }
    }

    pub const fn background_music() -> Self {
        Self {
            highpass_hz: 30.0,
            noise_gate_db: -80.0,
            low_db: -1.0,
            mid_db: -3.5,
            high_db: -1.5,
        }
    }

    /// Returns a numerically safe copy with non-finite values reset and active parameters clamped
    /// to stable DSP ranges.
    pub fn sanitized(&self) -> Self {
        let highpass_hz = if !self.highpass_hz.is_finite() || self.highpass_hz < 20.0 {
            0.0
        } else {
            self.highpass_hz.clamp(20.0, 400.0)
        };
        let noise_gate_db = if !self.noise_gate_db.is_finite() || self.noise_gate_db <= -79.5 {
            -80.0
        } else {
            self.noise_gate_db.clamp(-60.0, -20.0)
        };
        let low_db = if self.low_db.is_finite() {
            self.low_db.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        let mid_db = if self.mid_db.is_finite() {
            self.mid_db.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        let high_db = if self.high_db.is_finite() {
            self.high_db.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        Self {
            highpass_hz,
            noise_gate_db,
            low_db,
            mid_db,
            high_db,
        }
    }

    /// Returns `true` when every voice-cleanup and EQ stage is bypassed/flat.
    pub fn is_identity(&self) -> bool {
        let s = self.sanitized();
        s.highpass_hz < 20.0
            && s.noise_gate_db <= -79.5
            && s.low_db.abs() < 1e-4
            && s.mid_db.abs() < 1e-4
            && s.high_db.abs() < 1e-4
    }
}

/// A single clip instance on a video or audio track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: ClipId,
    pub track_id: TrackId,
    pub kind: ClipKind,
    #[serde(default)]
    pub asset_id: Option<AssetId>,
    pub start_us: Micros,
    pub duration_us: Micros,
    #[serde(default)]
    pub source_start_us: Micros,
    #[serde(default = "default_one_f64")]
    pub speed: f64,
    /// When `true` (default), constant-speed time-stretching preserves original pitch via WSOLA.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub preserve_pitch: bool,
    #[serde(default)]
    pub fade_in_us: Micros,
    #[serde(default)]
    pub fade_out_us: Micros,
    #[serde(default)]
    pub fade_in_curve: FadeCurve,
    #[serde(default)]
    pub fade_out_curve: FadeCurve,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default)]
    pub link_id: Option<LinkId>,
    #[serde(default)]
    pub color: Rgba,
    #[serde(default)]
    pub text: TextStyle,
    #[serde(default)]
    pub grade: Option<ColorGrade>,
    #[serde(default)]
    pub transform: Option<ClipTransform>,
    #[serde(default)]
    pub transition_in: Option<Transition>,
    /// Whether transcript-derived captions are enabled for this clip.
    #[serde(default)]
    pub captioned: bool,
    /// Optional source-time log-eased speed ramp curve.
    #[serde(default)]
    pub speed_ramp: Option<SpeedRamp>,
    /// When `true`, plays the clip's source window in reverse.
    #[serde(default)]
    pub reversed: bool,
    /// When `Some(src_us)`, holds a single frozen source video frame across the clip's duration.
    #[serde(default)]
    pub freeze_frame_us: Option<Micros>,
    /// Optional multi-point Bezier keyframe animation curves (Phase 7).
    #[serde(default)]
    pub keyframes: Option<ClipKeyframes>,
    /// Optional creative WGSL GPU effects (vignette, grain, rounded PiP, chroma key, rotation).
    #[serde(default)]
    pub effects: Option<ClipEffects>,
    /// Optional extended color pipeline (camera Log-to-Rec.709 + custom `.cube` 3D LUT).
    #[serde(default)]
    pub color_pipeline: Option<ColorPipeline>,
    /// Optional parameterized SVG template binding for regenerating overlay graphics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub svg_template: Option<SvgTemplateBinding>,
    /// Non-destructive per-clip Voice Cleanup (high-pass, noise gate) & 3-band EQ.
    #[serde(default, skip_serializing_if = "AudioEnhance::is_identity")]
    pub audio_enhance: AudioEnhance,
}

impl Clip {
    pub const MIN_SPEED: f64 = 0.25;
    pub const MAX_SPEED: f64 = 4.0;

    /// Creates a new clip with sensible defaults.
    pub fn new(
        track_id: TrackId,
        kind: ClipKind,
        asset_id: Option<AssetId>,
        start_us: Micros,
        duration_us: Micros,
    ) -> Self {
        Self {
            id: ClipId::new(),
            track_id,
            kind,
            asset_id,
            start_us: start_us.max(0),
            duration_us: duration_us.max(0),
            source_start_us: 0,
            speed: 1.0,
            preserve_pitch: true,
            fade_in_us: 0,
            fade_out_us: 0,
            fade_in_curve: FadeCurve::Linear,
            fade_out_curve: FadeCurve::Linear,
            gain_db: 0.0,
            link_id: None,
            color: Rgba::DEFAULT_SOLID,
            text: TextStyle::default(),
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
            audio_enhance: AudioEnhance::default(),
        }
    }

    /// Timeline end timestamp (`start_us + duration_us`).
    pub fn end_us(&self) -> Micros {
        self.start_us.saturating_add(self.duration_us)
    }

    /// Playback speed clamped to `[MIN_SPEED, MAX_SPEED]`.
    pub fn clamped_speed(&self) -> f64 {
        if self.speed.is_finite() {
            self.speed.clamp(Self::MIN_SPEED, Self::MAX_SPEED)
        } else {
            1.0
        }
    }

    /// Amount of source media consumed across this clip's duration (honoring `speed_ramp` and `freeze_frame_us`).
    pub fn source_span_us(&self) -> Micros {
        if self.freeze_frame_us.is_some() {
            return 0;
        }
        if let Some(ramp) = self.speed_ramp {
            let s0 = (self.source_start_us.max(0) as f64) / (MICROS_PER_SEC as f64);
            let dt = (self.duration_us.max(0) as f64) / (MICROS_PER_SEC as f64);
            let s1 = ramp.source_after(s0, dt, self.clamped_speed());
            return ((s1 - s0) * (MICROS_PER_SEC as f64)).round().max(0.0) as Micros;
        }
        ((self.duration_us as f64) * self.clamped_speed())
            .round()
            .max(0.0) as Micros
    }

    /// Source media timestamp corresponding to `timeline_us` (honoring `freeze_frame_us`,
    /// `speed_ramp`, and `reversed`).
    pub fn source_time_at_us(&self, timeline_us: Micros) -> Micros {
        if let Some(frozen) = self.freeze_frame_us {
            return frozen.max(0);
        }
        let offset_us = timeline_us.saturating_sub(self.start_us);
        let forward_src = if let Some(ramp) = self.speed_ramp {
            let s0 = (self.source_start_us.max(0) as f64) / (MICROS_PER_SEC as f64);
            let dt = (offset_us as f64) / (MICROS_PER_SEC as f64);
            (ramp.source_after(s0, dt, self.clamped_speed()) * (MICROS_PER_SEC as f64))
                .round()
                .max(0.0) as Micros
        } else {
            let source_offset = ((offset_us as f64) * self.clamped_speed()).round() as Micros;
            self.source_start_us.saturating_add(source_offset).max(0)
        };

        if self.reversed {
            let span = self.source_span_us();
            let src_end = self.source_start_us.saturating_add(span);
            let progress = forward_src.saturating_sub(self.source_start_us);
            src_end.saturating_sub(progress).max(self.source_start_us)
        } else {
            forward_src
        }
    }

    /// Converts a source-media span to timeline microseconds at this clip's speed / speed ramp.
    pub fn timeline_span_for_source_us(&self, source_span_us: Micros) -> Micros {
        if let Some(ramp) = self.speed_ramp {
            let s0 = (self.source_start_us.max(0) as f64) / (MICROS_PER_SEC as f64);
            let s1 = s0 + (source_span_us.max(0) as f64) / (MICROS_PER_SEC as f64);
            return (ramp.timeline_span(s0, s1, self.clamped_speed()) * (MICROS_PER_SEC as f64))
                .round()
                .max(0.0) as Micros;
        }
        ((source_span_us as f64) / self.clamped_speed()).round() as Micros
    }

    /// Opacity/volume multiplier in `[0.0, 1.0]` from fade-in and fade-out at `t_us`.
    pub fn fade_gain_at(&self, t_us: Micros) -> f32 {
        let mut g = 1.0_f32;
        if self.fade_in_us > 0 {
            let p = (t_us.saturating_sub(self.start_us)) as f64 / (self.fade_in_us as f64);
            g = g.min(self.fade_in_curve.apply(p as f32));
        }
        if self.fade_out_us > 0 {
            let p = (self.end_us().saturating_sub(t_us)) as f64 / (self.fade_out_us as f64);
            g = g.min(self.fade_out_curve.apply(p as f32));
        }
        g.clamp(0.0, 1.0)
    }

    /// Ensures fade durations fit non-overlapping inside `duration_us`.
    pub fn clamp_fades(&mut self) {
        let max_dur = self.duration_us.max(0);
        self.fade_in_us = self.fade_in_us.clamp(0, max_dur);
        self.fade_out_us = self.fade_out_us.clamp(0, max_dur - self.fade_in_us);
    }

    /// Internal head trim helper updating start, duration, source_start, zoom, and fades.
    pub(crate) fn trim_head_unchecked(&mut self, new_start_us: Micros) {
        let delta = new_start_us.saturating_sub(self.start_us);
        let new_source = if self.reversed {
            self.source_start_us
        } else {
            self.source_time_at_us(new_start_us)
        };
        self.start_us = new_start_us.max(0);
        self.duration_us = self.duration_us.saturating_sub(delta).max(0);
        if self.kind.uses_source() && self.freeze_frame_us.is_none() && !self.reversed {
            self.source_start_us = new_source.max(0);
        }
        if let Some(ref mut xform) = self.transform
            && let Some(ref mut zoom) = xform.zoom
        {
            zoom.shift(
                (delta as f64) / (MICROS_PER_SEC as f64),
                (self.duration_us as f64) / (MICROS_PER_SEC as f64),
            );
        }
        self.clamp_fades();
    }

    /// Internal tail trim helper updating duration, zoom, and fades.
    pub(crate) fn trim_tail_unchecked(&mut self, new_end_us: Micros) {
        self.duration_us = new_end_us.saturating_sub(self.start_us).max(0);
        if let Some(ref mut xform) = self.transform
            && let Some(ref mut zoom) = xform.zoom
        {
            zoom.fit((self.duration_us as f64) / (MICROS_PER_SEC as f64));
        }
        self.clamp_fades();
    }
}

/// Marker accent color matching Editroom's palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerTint {
    White,
    #[default]
    Yellow,
    Green,
    Blue,
    Purple,
    Red,
}

impl MarkerTint {
    pub const ALL: [MarkerTint; 6] = [
        MarkerTint::White,
        MarkerTint::Yellow,
        MarkerTint::Green,
        MarkerTint::Blue,
        MarkerTint::Purple,
        MarkerTint::Red,
    ];

    pub const fn hex(self) -> u32 {
        match self {
            MarkerTint::White => 0xED_ED_EA,
            MarkerTint::Yellow => 0xF2_B3_3D,
            MarkerTint::Green => 0x6C_C0_8B,
            MarkerTint::Blue => 0x5B_9B_F0,
            MarkerTint::Purple => 0xB0_7C_F0,
            MarkerTint::Red => 0xF0_50_3C,
        }
    }
}

/// Named timeline marker at an exact microsecond timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub id: MarkerId,
    pub time_us: Micros,
    pub name: String,
    #[serde(default)]
    pub tint: MarkerTint,
}

/// A named Media Library folder grouping imported assets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFolder {
    pub id: FolderId,
    pub name: String,
    #[serde(default)]
    pub asset_ids: Vec<AssetId>,
}

/// Root CollieCut project document (`schema_version: 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_project_name")]
    pub name: String,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_fps")]
    pub fps: FrameRate,
    /// Bottom-to-top dedicated text/subtitle tracks composited above all video tracks (`T1..Tn`).
    #[serde(default)]
    pub text_tracks: Vec<Track>,
    /// Bottom-to-top video tracks: index 0 is `V1`.
    #[serde(default = "default_video_tracks")]
    pub video_tracks: Vec<Track>,
    /// Top-to-bottom audio tracks: index 0 is `A1`.
    #[serde(default = "default_audio_tracks")]
    pub audio_tracks: Vec<Track>,
    #[serde(default)]
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub assets: Vec<MediaAsset>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    #[serde(default)]
    pub in_point_us: Option<Micros>,
    #[serde(default)]
    pub out_point_us: Option<Micros>,
    /// Optional sequence-wide dynamic caption track derived from asset transcripts.
    #[serde(default)]
    pub captions: Option<CaptionTrack>,
    /// Per-asset word corrections applied whenever an asset's transcript generates captions.
    #[serde(default)]
    pub caption_fixes: HashMap<AssetId, Vec<CaptionFix>>,
    /// Per-asset word-level transcripts (populated from local ASR cache or imported SRT).
    #[serde(default)]
    pub asset_transcripts: HashMap<AssetId, Transcript>,
    /// Optional Media Library folders for grouping imported assets.
    #[serde(default)]
    pub media_folders: Vec<MediaFolder>,
}

impl Default for Project {
    fn default() -> Self {
        Self::new(default_project_name())
    }
}

impl Project {
    /// Creates a new project with default 1920x1080 @ 30fps settings, `[V1, V2]` and `[A1, A2]`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            schema_version: PROJECT_SCHEMA_VERSION,
            name: name.into(),
            width: default_width(),
            height: default_height(),
            fps: default_fps(),
            text_tracks: Vec::new(),
            video_tracks: default_video_tracks(),
            audio_tracks: default_audio_tracks(),
            clips: Vec::new(),
            assets: Vec::new(),
            markers: Vec::new(),
            in_point_us: None,
            out_point_us: None,
            captions: None,
            caption_fixes: HashMap::new(),
            asset_transcripts: HashMap::new(),
            media_folders: Vec::new(),
        }
    }

    /// Applies an [`AspectPreset`] to the project canvas dimensions.
    pub fn apply_aspect_preset(&mut self, preset: AspectPreset) {
        let (w, h) = preset.dimensions();
        self.width = w;
        self.height = h;
    }
}

fn default_schema_version() -> u32 {
    PROJECT_SCHEMA_VERSION
}

fn default_project_name() -> String {
    "Untitled".to_string()
}

fn default_width() -> u32 {
    1920
}

fn default_height() -> u32 {
    1080
}

fn default_fps() -> FrameRate {
    FrameRate { num: 30, den: 1 }
}

fn default_video_tracks() -> Vec<Track> {
    vec![Track::new(TrackKind::Video), Track::new(TrackKind::Video)]
}

fn default_audio_tracks() -> Vec<Track> {
    vec![Track::new(TrackKind::Audio), Track::new(TrackKind::Audio)]
}

fn default_one_f32() -> f32 {
    1.0
}

fn default_one_f64() -> f64 {
    1.0
}

fn default_half_f32() -> f32 {
    0.5
}

fn default_true() -> bool {
    true
}

fn default_text_string() -> String {
    "Text".to_string()
}

fn default_text_size() -> f32 {
    110.0
}

fn default_white() -> Rgba {
    Rgba::WHITE
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn clip_svg_template_roundtrips_and_legacy_json_deserializes_as_none() {
        let mut params = BTreeMap::new();
        params.insert("title".to_string(), serde_json::json!("生日快乐"));
        params.insert("font_size".to_string(), serde_json::json!(42));

        let mut clip = Clip::new(
            TrackId::new(),
            ClipKind::Image,
            Some(AssetId::new()),
            0,
            5_000_000,
        );
        clip.svg_template = Some(SvgTemplateBinding {
            template: "disu_seal".to_string(),
            preset: Some("cream".to_string()),
            width: 1080,
            height: 1920,
            params,
        });

        let json = serde_json::to_string(&clip).expect("serialize clip with svg_template");
        let roundtrip: Clip =
            serde_json::from_str(&json).expect("deserialize clip with svg_template");
        assert_eq!(roundtrip.svg_template, clip.svg_template);

        let mut value: serde_json::Value =
            serde_json::from_str(&json).expect("parse clip json value");
        value
            .as_object_mut()
            .expect("clip json should be object")
            .remove("svg_template");
        let legacy: Clip =
            serde_json::from_value(value).expect("deserialize legacy clip without svg_template");
        assert_eq!(legacy.svg_template, None);
    }

    #[test]
    fn audio_enhance_serde_roundtrip_and_identity_skip() {
        let default_enh = AudioEnhance::default();
        assert!(default_enh.is_identity());
        assert_eq!(default_enh, AudioEqPreset::Off.to_enhance());
        assert_eq!(
            AudioEqPreset::ALL,
            [
                AudioEqPreset::Off,
                AudioEqPreset::ClearVoice,
                AudioEqPreset::WarmPodcast,
                AudioEqPreset::BackgroundMusic,
            ]
        );
        assert_eq!(
            AudioEqPreset::ClearVoice.to_enhance(),
            AudioEnhance::clear_voice()
        );
        assert_eq!(
            AudioEqPreset::WarmPodcast.to_enhance(),
            AudioEnhance::warm_podcast()
        );
        assert_eq!(
            AudioEqPreset::BackgroundMusic.to_enhance(),
            AudioEnhance::background_music()
        );
        assert!(!AudioEqPreset::ClearVoice.to_enhance().is_identity());
        assert!(!AudioEqPreset::WarmPodcast.to_enhance().is_identity());
        assert!(!AudioEqPreset::BackgroundMusic.to_enhance().is_identity());

        assert_eq!(AudioEqPreset::Off.as_str(), "off");
        assert_eq!(AudioEqPreset::ClearVoice.as_str(), "clear_voice");
        assert_eq!(AudioEqPreset::WarmPodcast.as_str(), "warm_podcast");
        assert_eq!(AudioEqPreset::BackgroundMusic.as_str(), "background_music");
        for &p in &AudioEqPreset::ALL {
            assert_eq!(AudioEqPreset::from_str_loose(p.as_str()), Some(p));
        }
        assert_eq!(AudioEqPreset::from_str_loose("none"), Some(AudioEqPreset::Off));
        assert_eq!(AudioEqPreset::from_str_loose("flat"), Some(AudioEqPreset::Off));
        assert_eq!(
            AudioEqPreset::from_str_loose("voice_clarity"),
            Some(AudioEqPreset::ClearVoice)
        );
        assert_eq!(
            AudioEqPreset::from_str_loose("podcast_warm"),
            Some(AudioEqPreset::WarmPodcast)
        );
        assert_eq!(
            AudioEqPreset::from_str_loose("bgm"),
            Some(AudioEqPreset::BackgroundMusic)
        );
        assert_eq!(AudioEqPreset::from_str_loose("unknown_eq"), None);

        // Default Clip omits audio_enhance from JSON.
        let mut clip = Clip::new(
            TrackId::new(),
            ClipKind::Audio,
            Some(AssetId::new()),
            0,
            5_000_000,
        );
        let default_json = serde_json::to_string(&clip).expect("serialize default clip");
        assert!(
            !default_json.contains("audio_enhance"),
            "default identity audio_enhance should be omitted from JSON: {default_json}"
        );

        // Legacy JSON without audio_enhance deserializes cleanly as identity.
        let legacy: Clip =
            serde_json::from_str(&default_json).expect("deserialize legacy clip without audio_enhance");
        assert!(legacy.audio_enhance.is_identity());
        assert_eq!(legacy.audio_enhance, AudioEnhance::default());

        // Non-identity preset serializes and round-trips losslessly.
        clip.audio_enhance = AudioEqPreset::ClearVoice.to_enhance();
        let enhanced_json = serde_json::to_string(&clip).expect("serialize enhanced clip");
        assert!(enhanced_json.contains("audio_enhance"));
        let roundtrip: Clip =
            serde_json::from_str(&enhanced_json).expect("deserialize enhanced clip");
        assert_eq!(roundtrip.audio_enhance, AudioEqPreset::ClearVoice.to_enhance());
        assert!(!roundtrip.audio_enhance.is_identity());

        // Partial JSON without noise_gate_db defaults noise_gate_db to -80.0 (off), not 0.0.
        let partial: AudioEnhance =
            serde_json::from_str(r#"{"highpass_hz": 90.0}"#).expect("deserialize partial AudioEnhance");
        assert_eq!(partial.highpass_hz, 90.0);
        assert_eq!(partial.noise_gate_db, -80.0);

        // sanitized() clamps extreme and non-finite parameters.
        let extreme = AudioEnhance {
            highpass_hz: 5000.0,
            noise_gate_db: 10.0,
            low_db: 50.0,
            mid_db: -50.0,
            high_db: f32::NAN,
        };
        let s = extreme.sanitized();
        assert_eq!(s.highpass_hz, 400.0);
        assert_eq!(s.noise_gate_db, -20.0);
        assert_eq!(s.low_db, 12.0);
        assert_eq!(s.mid_db, -12.0);
        assert_eq!(s.high_db, 0.0);
    }

    #[test]
    fn blend_mode_default_skipped_and_non_default_breaks_effects_identity() {
        assert_eq!(
            BlendMode::ALL,
            [
                BlendMode::Normal,
                BlendMode::Multiply,
                BlendMode::Screen,
                BlendMode::Add,
            ]
        );
        assert!(BlendMode::Normal.is_default());
        assert!(!BlendMode::Multiply.is_default());
        assert!(!BlendMode::Screen.is_default());
        assert!(!BlendMode::Add.is_default());

        assert_eq!(BlendMode::Normal.as_str(), "normal");
        assert_eq!(BlendMode::Multiply.as_str(), "multiply");
        assert_eq!(BlendMode::Screen.as_str(), "screen");
        assert_eq!(BlendMode::Add.as_str(), "add");

        assert_eq!(BlendMode::from_str_loose("normal"), Some(BlendMode::Normal));
        assert_eq!(BlendMode::from_str_loose("MULTIPLY"), Some(BlendMode::Multiply));
        assert_eq!(BlendMode::from_str_loose("screen"), Some(BlendMode::Screen));
        assert_eq!(BlendMode::from_str_loose("additive"), Some(BlendMode::Add));
        assert_eq!(BlendMode::from_str_loose("unknown_mode"), None);

        let default_fx = ClipEffects::default();
        assert_eq!(default_fx.blend_mode, BlendMode::Normal);
        assert!(default_fx.is_identity());
        let default_json = serde_json::to_string(&default_fx).expect("serialize default effects");
        assert!(
            !default_json.contains("blend_mode"),
            "default BlendMode::Normal should be omitted from JSON: {default_json}"
        );

        let legacy: ClipEffects =
            serde_json::from_str(&default_json).expect("deserialize legacy effects");
        assert_eq!(legacy.blend_mode, BlendMode::Normal);
        assert!(legacy.is_identity());

        let fx = ClipEffects {
            blend_mode: BlendMode::Screen,
            ..Default::default()
        };
        assert!(!fx.is_identity());
        let screen_json = serde_json::to_string(&fx).expect("serialize screen effects");
        assert!(screen_json.contains("\"blend_mode\":\"screen\""));
        let roundtrip: ClipEffects =
            serde_json::from_str(&screen_json).expect("deserialize screen effects");
        assert_eq!(roundtrip.blend_mode, BlendMode::Screen);
        assert!(!roundtrip.is_identity());
    }

    #[test]
    fn clip_preserve_pitch_defaults_true_and_omits_default_in_json() {
        let mut clip = Clip::new(
            TrackId::new(),
            ClipKind::Audio,
            Some(AssetId::new()),
            0,
            5_000_000,
        );
        assert!(clip.preserve_pitch, "Clip::new must default preserve_pitch to true");

        let default_json = serde_json::to_string(&clip).expect("serialize default clip");
        assert!(
            !default_json.contains("preserve_pitch"),
            "default preserve_pitch=true should be omitted from JSON: {default_json}"
        );

        let legacy: Clip =
            serde_json::from_str(&default_json).expect("deserialize legacy clip without preserve_pitch");
        assert!(legacy.preserve_pitch, "legacy JSON without preserve_pitch must default to true");

        clip.preserve_pitch = false;
        let disabled_json = serde_json::to_string(&clip).expect("serialize preserve_pitch=false clip");
        assert!(
            disabled_json.contains("\"preserve_pitch\":false"),
            "preserve_pitch=false should serialize explicitly: {disabled_json}"
        );
        let roundtrip: Clip =
            serde_json::from_str(&disabled_json).expect("deserialize preserve_pitch=false clip");
        assert!(!roundtrip.preserve_pitch);
    }

    #[test]
    fn text_style_legacy_deserialization_and_dual_line_roundtrip() {
        // Legacy JSON with zero new fields must deserialize with shadow_opacity == 0.55 and defaults.
        let legacy_json = r#"{
            "text": "老工程字幕",
            "font_name": "PingFang SC",
            "bold": true,
            "size": 56.0,
            "color": {"r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0},
            "x": 0.5,
            "y": 0.85
        }"#;
        let legacy: TextStyle =
            serde_json::from_str(legacy_json).expect("deserialize legacy TextStyle");
        assert!((legacy.shadow_opacity - 0.55).abs() < 1e-6);
        assert_eq!(legacy.letter_spacing, 0.0);
        assert_eq!(legacy.stroke_color, None);
        assert_eq!(legacy.stroke_width, 0.0);
        assert_eq!(legacy.layout, TextLayoutMode::Centered);
        assert_eq!(legacy.column_separator, "，");
        assert_eq!(legacy.column_gap, 72.0);
        assert_eq!(legacy.sub_line, None);
        assert_eq!(legacy.bg_band, None);
        assert_eq!(legacy.style_preset, None);

        // Default TextStyle omits new default fields for compact JSON.
        let default_json = serde_json::to_string(&TextStyle::default()).expect("serialize default");
        assert!(!default_json.contains("shadow_opacity"));
        assert!(!default_json.contains("sub_line"));
        assert!(!default_json.contains("bg_band"));
        assert!(!default_json.contains("layout"));

        // Full dual-line poster style roundtrips losslessly.
        let mut poster = SubtitleStylePreset::RetroPoster1964.to_style();
        poster.text = "多喝牛奶，多补钙".into();
        if let Some(ref mut sub) = poster.sub_line {
            sub.text = "DUO HE NIU NAI|DUO BU GAI".into();
            sub.manual_override = true;
        }
        poster.bg_band = Some(TextBgBand {
            color: Rgba::new(0.925, 0.894, 0.820, 1.0),
            mode: TextBgBandMode::FullWidth,
            pad_y: 16.0,
            fixed_y_range: Some((0.5865, 0.6583)),
        });
        let poster_json = serde_json::to_string(&poster).expect("serialize poster");
        let parsed: TextStyle = serde_json::from_str(&poster_json).expect("deserialize poster");
        assert_eq!(parsed, poster);
        assert_eq!(parsed.shadow_opacity, 0.0);
        assert_eq!(parsed.layout, TextLayoutMode::SplitColumns);

        // apply_style_from copies visual style while preserving target text, sub_line.text & manual_override.
        let mut target = TextStyle::default();
        target.text = "唐长老".into();
        target.sub_line = Some(TextSubLine {
            text: "TANG ZHANG LAO".into(),
            manual_override: true,
            ..TextSubLine::default()
        });
        target.apply_style_from(&poster);
        assert_eq!(target.text, "唐长老");
        let sub = target.sub_line.as_ref().expect("sub_line preserved");
        assert_eq!(sub.text, "TANG ZHANG LAO");
        assert!(sub.manual_override);
        assert_eq!(sub.font_name, poster.sub_line.as_ref().unwrap().font_name);
        assert_eq!(target.bg_band, poster.bg_band);
        assert_eq!(target.shadow_opacity, 0.0);
    }
}
