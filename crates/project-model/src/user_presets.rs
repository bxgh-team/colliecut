//! Cross-project reusable user presets ("My Presets"): save tuned visual looks/effects,
//! subtitle/text typography styles, or dynamic caption styles to disk and apply them to any
//! clip in any future project.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::captions::CaptionStyle;
use crate::id::ClipId;
use crate::model::{
    Clip, ClipEffects, ClipKind, ClipTransform, ColorGrade, Project, Rgba, TextAnimation,
    TextBgBand, TextLayoutMode, TextOrientation, TextSubLine, Transition,
};
use crate::time::Micros;

/// Category of a saved [`UserPreset`], determining which clips/tracks it applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserPresetKind {
    Visual,
    Text,
    Caption,
}

/// Typed snapshot of reusable clip or caption attributes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UserPresetPayload {
    /// Video / image / solid clip look: color grade, WGSL effects, transform, fades & transition.
    Visual {
        #[serde(default)]
        grade: Option<ColorGrade>,
        #[serde(default)]
        effects: Option<ClipEffects>,
        #[serde(default)]
        transform: Option<ClipTransform>,
        #[serde(default)]
        fade_in_us: Micros,
        #[serde(default)]
        fade_out_us: Micros,
        #[serde(default)]
        transition_in: Option<Transition>,
    },
    /// Subtitle / title typography & motion (never overwrites target clip's text string or sub_line text).
    Text {
        #[serde(default)]
        font_name: String,
        #[serde(default = "default_true")]
        bold: bool,
        #[serde(default)]
        orientation: TextOrientation,
        #[serde(default = "default_text_size")]
        size: f32,
        #[serde(default = "default_white")]
        color: Rgba,
        #[serde(default = "default_half")]
        x: f32,
        #[serde(default = "default_half")]
        y: f32,
        #[serde(default)]
        animation: TextAnimation,
        #[serde(default)]
        fade_in_us: Micros,
        #[serde(default)]
        fade_out_us: Micros,
        #[serde(default)]
        letter_spacing: f32,
        #[serde(default = "default_shadow_opacity")]
        shadow_opacity: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke_color: Option<Rgba>,
        #[serde(default)]
        stroke_width: f32,
        #[serde(default)]
        layout: TextLayoutMode,
        #[serde(default = "default_column_separator")]
        column_separator: String,
        #[serde(default = "default_column_gap")]
        column_gap: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sub_line: Option<TextSubLine>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bg_band: Option<TextBgBand>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style_preset: Option<String>,
    },
    /// Dynamic sequence caption track style.
    Caption { style: CaptionStyle },
}

fn default_true() -> bool {
    true
}

fn default_text_size() -> f32 {
    110.0
}

fn default_white() -> Rgba {
    Rgba::WHITE
}

fn default_half() -> f32 {
    0.5
}

fn default_shadow_opacity() -> f32 {
    0.55
}

fn default_column_separator() -> String {
    "，".to_string()
}

fn default_column_gap() -> f32 {
    72.0
}

/// A single cross-project reusable preset created by the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserPreset {
    pub id: String,
    pub name: String,
    pub payload: UserPresetPayload,
}

impl UserPreset {
    /// Generates a unique preset ID using monotonic-ish wall clock nanos.
    pub fn generate_id(prefix: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{prefix}_{nanos}")
    }

    pub fn kind(&self) -> UserPresetKind {
        match self.payload {
            UserPresetPayload::Visual { .. } => UserPresetKind::Visual,
            UserPresetPayload::Text { .. } => UserPresetKind::Text,
            UserPresetPayload::Caption { .. } => UserPresetKind::Caption,
        }
    }

    /// Captures a reusable preset from a visual or text clip. Returns `None` for audio clips.
    pub fn from_clip(name: impl Into<String>, clip: &Clip) -> Option<Self> {
        let trimmed = name.into().trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        match clip.kind {
            ClipKind::Video | ClipKind::Image | ClipKind::Solid => Some(Self {
                id: Self::generate_id("vis"),
                name: trimmed,
                payload: UserPresetPayload::Visual {
                    grade: clip.grade.clone(),
                    effects: clip.effects,
                    transform: clip.transform,
                    fade_in_us: clip.fade_in_us,
                    fade_out_us: clip.fade_out_us,
                    transition_in: clip.transition_in,
                },
            }),
            ClipKind::Text => Some(Self {
                id: Self::generate_id("txt"),
                name: trimmed,
                payload: UserPresetPayload::Text {
                    font_name: clip.text.font_name.clone(),
                    bold: clip.text.bold,
                    orientation: clip.text.orientation,
                    size: clip.text.size,
                    color: clip.text.color,
                    x: clip.text.x,
                    y: clip.text.y,
                    animation: clip.text.animation,
                    fade_in_us: clip.fade_in_us,
                    fade_out_us: clip.fade_out_us,
                    letter_spacing: clip.text.letter_spacing,
                    shadow_opacity: clip.text.shadow_opacity,
                    stroke_color: clip.text.stroke_color,
                    stroke_width: clip.text.stroke_width,
                    layout: clip.text.layout,
                    column_separator: clip.text.column_separator.clone(),
                    column_gap: clip.text.column_gap,
                    sub_line: clip.text.sub_line.as_ref().map(|sub| {
                        let mut stripped = sub.clone();
                        stripped.text.clear();
                        stripped.manual_override = false;
                        stripped
                    }),
                    bg_band: clip.text.bg_band.clone(),
                    style_preset: clip.text.style_preset.clone(),
                },
            }),
            ClipKind::Audio => None,
        }
    }

    /// Captures a reusable dynamic caption track preset.
    pub fn from_caption_style(name: impl Into<String>, style: CaptionStyle) -> Option<Self> {
        let trimmed = name.into().trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        Some(Self {
            id: Self::generate_id("cap"),
            name: trimmed,
            payload: UserPresetPayload::Caption {
                style: style.clamped(),
            },
        })
    }

    /// Applies this preset to `clip` if the clip kind matches. Returns `true` if modified.
    pub fn apply_to_clip(&self, clip: &mut Clip) -> bool {
        match (&self.payload, clip.kind) {
            (
                UserPresetPayload::Visual {
                    grade,
                    effects,
                    transform,
                    fade_in_us,
                    fade_out_us,
                    transition_in,
                },
                ClipKind::Video | ClipKind::Image | ClipKind::Solid,
            ) => {
                clip.grade = grade.clone();
                clip.effects = *effects;
                clip.transform = *transform;
                clip.fade_in_us = *fade_in_us;
                clip.fade_out_us = *fade_out_us;
                clip.transition_in = *transition_in;
                clip.clamp_fades();
                true
            }
            (
                UserPresetPayload::Text {
                    font_name,
                    bold,
                    orientation,
                    size,
                    color,
                    x,
                    y,
                    animation,
                    fade_in_us,
                    fade_out_us,
                    letter_spacing,
                    shadow_opacity,
                    stroke_color,
                    stroke_width,
                    layout,
                    column_separator,
                    column_gap,
                    sub_line,
                    bg_band,
                    style_preset,
                },
                ClipKind::Text,
            ) => {
                clip.text.font_name = font_name.clone();
                clip.text.bold = *bold;
                clip.text.orientation = *orientation;
                clip.text.size = *size;
                clip.text.color = *color;
                clip.text.x = *x;
                clip.text.y = *y;
                clip.text.animation = *animation;
                clip.text.letter_spacing = *letter_spacing;
                clip.text.shadow_opacity = *shadow_opacity;
                clip.text.stroke_color = *stroke_color;
                clip.text.stroke_width = *stroke_width;
                clip.text.layout = *layout;
                clip.text.column_separator = column_separator.clone();
                clip.text.column_gap = *column_gap;
                clip.text.bg_band = bg_band.clone();
                clip.text.style_preset = style_preset.clone();
                match (sub_line, &mut clip.text.sub_line) {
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
                        clip.text.sub_line = Some(sub);
                    }
                    (None, _) => {
                        clip.text.sub_line = None;
                    }
                }
                clip.fade_in_us = *fade_in_us;
                clip.fade_out_us = *fade_out_us;
                clip.clamp_fades();
                true
            }
            _ => false,
        }
    }

    /// Applies this preset to matching selected clips (or the sequence caption track for `Caption`).
    /// Returns the number of affected targets.
    pub fn apply_to_project(&self, project: &mut Project, clip_ids: &[ClipId]) -> usize {
        if let UserPresetPayload::Caption { style } = &self.payload {
            if project.captions.is_none() {
                project.enable_captions(Some(style.clamped()));
            } else if let Some(ref mut track) = project.captions {
                track.style = style.clamped();
            }
            return 1;
        }
        let mut count = 0usize;
        for cid in clip_ids {
            if let Some(clip) = project.clip_mut(cid)
                && self.apply_to_clip(clip)
            {
                count += 1;
            }
        }
        count
    }
}

/// On-disk JSON wrapper for `~/.colliecut/presets.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct UserPresetFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    presets: Vec<UserPreset>,
}

fn default_version() -> u32 {
    1
}

/// Returns the default global preset library path (`~/.colliecut/presets.json`).
pub fn default_user_presets_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".colliecut").join("presets.json")
}

/// Loads saved user presets from `path`. Missing or unreadable files return an empty list.
pub fn load_user_presets_from(path: &Path) -> Vec<UserPreset> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<UserPresetFile>(&raw)
        .map(|f| f.presets)
        .unwrap_or_default()
}

/// Persists `presets` atomically to `path`, creating parent directories as needed.
pub fn save_user_presets_to(path: &Path, presets: &[UserPreset]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let payload = UserPresetFile {
        version: 1,
        presets: presets.to_vec(),
    };
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn load_user_presets() -> Vec<UserPreset> {
    load_user_presets_from(&default_user_presets_path())
}

pub fn save_user_presets(presets: &[UserPreset]) -> std::io::Result<()> {
    save_user_presets_to(&default_user_presets_path(), presets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{TextStyle, TransitionKind};

    #[test]
    fn visual_and_text_presets_roundtrip_and_preserve_target_text() {
        let mut p = Project::default();
        let tid_v = p.video_tracks[0].id.clone();
        let tid_t = p.add_track(crate::model::TrackKind::Text);

        let mut src_vid = Clip::new(tid_v.clone(), ClipKind::Solid, None, 0, 3_000_000);
        src_vid.grade = Some(ColorGrade {
            exposure: 0.45,
            ..ColorGrade::default()
        });
        src_vid.effects = Some(ClipEffects {
            bloom: 0.5,
            vignette: 0.4,
            ..ClipEffects::default()
        });
        src_vid.transition_in = Some(Transition {
            kind: TransitionKind::LightLeak,
            duration_us: 400_000,
        });
        let dst_vid = Clip::new(tid_v, ClipKind::Solid, None, 3_000_000, 3_000_000);
        let dst_vid_id = dst_vid.id.clone();

        let mut src_txt = Clip::new(tid_t.clone(), ClipKind::Text, None, 0, 2_000_000);
        src_txt.text = TextStyle {
            text: "原歌词".into(),
            font_name: "PingFang SC".into(),
            bold: true,
            size: 88.0,
            color: Rgba::new(1.0, 0.9, 0.4, 1.0),
            x: 0.88,
            y: 0.5,
            orientation: TextOrientation::Vertical,
            animation: TextAnimation::FadeUp,
            locked: false,
            ..TextStyle::default()
        };
        let mut dst_txt = Clip::new(tid_t, ClipKind::Text, None, 2_000_000, 2_000_000);
        dst_txt.text.text = "新歌词内容".into();
        let dst_txt_id = dst_txt.id.clone();

        p.clips = vec![src_vid.clone(), dst_vid, src_txt.clone(), dst_txt];

        let vp = UserPreset::from_clip("胶片暖光", &src_vid).expect("visual preset");
        let tp = UserPreset::from_clip("竖排歌词", &src_txt).expect("text preset");

        let tmp_path = std::env::temp_dir().join(format!(
            "colliecut_user_presets_test_{}.json",
            UserPreset::generate_id("t")
        ));
        save_user_presets_to(&tmp_path, &[vp.clone(), tp.clone()]).expect("save");
        let loaded = load_user_presets_from(&tmp_path);
        let _ = std::fs::remove_file(&tmp_path);
        assert_eq!(loaded.len(), 2);

        assert_eq!(loaded[0].apply_to_project(&mut p, &[dst_vid_id.clone()]), 1);
        let applied_v = p.clip(&dst_vid_id).unwrap();
        assert!((applied_v.grade.as_ref().unwrap().exposure - 0.45).abs() < 1e-5);
        assert_eq!(applied_v.effects.unwrap().bloom, 0.5);
        assert_eq!(
            applied_v.transition_in.unwrap().kind,
            TransitionKind::LightLeak
        );

        assert_eq!(loaded[1].apply_to_project(&mut p, &[dst_txt_id.clone()]), 1);
        let applied_t = p.clip(&dst_txt_id).unwrap();
        assert_eq!(
            applied_t.text.text, "新歌词内容",
            "must preserve target clip text"
        );
        assert_eq!(applied_t.text.orientation, TextOrientation::Vertical);
        assert_eq!(applied_t.text.size, 88.0);
        assert_eq!(applied_t.text.animation, TextAnimation::FadeUp);
    }
}
