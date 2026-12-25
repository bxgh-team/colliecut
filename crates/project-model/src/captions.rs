//! Transcript, dynamic caption track, word-level typo fixes, and SRT/ASS subtitle interchange.
//!
//! Captions follow Editroom's transcript-derived architecture: [`CaptionTrack`] stores only track
//! visibility and styling, while visible [`CaptionBlock`]s are computed deterministically from each
//! captioned clip's source [`Transcript`] and per-asset [`CaptionFix`] overrides. As a result,
//! trimming, splitting, moving, or changing clip speed keeps captions locked to speech automatically.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::id::{AssetId, ClipId};
use crate::model::{ClipKind, Project, Rgba, TextOrientation};
use crate::time::{MICROS_PER_SEC, Micros};

/// A single recognized word with source-media timestamps in microseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptWord {
    pub start_us: Micros,
    pub end_us: Micros,
    pub text: String,
}

/// Speech span derived from a transcript or voice-activity analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechSpan {
    pub start_us: Micros,
    pub end_us: Micros,
}

/// Sentence or continuous spoken phrase extracted from a [`Transcript`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptSentence {
    pub start_us: Micros,
    pub end_us: Micros,
    pub text: String,
}

/// Context snippet highlighting a matched phrase in a [`Transcript`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptSnippet {
    pub before: String,
    pub matched: String,
    pub after: String,
}

/// Matched phrase occurrence with source-media timing and surrounding words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptOccurrence {
    pub start_us: Micros,
    pub end_us: Micros,
    pub context: String,
}

/// Per-asset word-level transcript cached on disk and optionally embedded in a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    #[serde(default)]
    pub words: Vec<TranscriptWord>,
    #[serde(default)]
    pub language: String,
}

impl Transcript {
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Joins words smartly (spaces between Latin/number tokens, compact joining for CJK).
    pub fn full_text(&self) -> String {
        join_spoken_tokens(self.words.iter().map(|w| w.text.as_str()))
    }

    /// Groups consecutive words separated by less than `gap_us` into continuous speech spans.
    pub fn speech_spans(&self, gap_us: Micros) -> Vec<SpeechSpan> {
        let mut out: Vec<SpeechSpan> = Vec::new();
        for w in &self.words {
            if w.end_us <= w.start_us {
                continue;
            }
            if let Some(last) = out.last_mut()
                && w.start_us.saturating_sub(last.end_us) < gap_us
            {
                last.end_us = last.end_us.max(w.end_us);
            } else {
                out.push(SpeechSpan {
                    start_us: w.start_us,
                    end_us: w.end_us,
                });
            }
        }
        out
    }

    /// Splits words into sentences at punctuation (`.?!。？！`) or pauses >= `gap_us`.
    pub fn sentences(&self, gap_us: Micros) -> Vec<TranscriptSentence> {
        let mut raw: Vec<(Micros, Micros, Vec<&str>)> = Vec::new();
        for w in &self.words {
            let trimmed = w.text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let prev_ended = raw
                .last()
                .and_then(|(_, _, parts)| parts.last())
                .is_none_or(|last| ends_sentence(last));
            if let Some(last) = raw.last_mut()
                && !prev_ended
                && w.start_us.saturating_sub(last.1) < gap_us
            {
                last.1 = last.1.max(w.end_us);
                last.2.push(trimmed);
            } else {
                raw.push((w.start_us, w.end_us, vec![trimmed]));
            }
        }
        raw.into_iter()
            .map(|(start_us, end_us, parts)| TranscriptSentence {
                start_us,
                end_us,
                text: join_spoken_tokens(parts),
            })
            .collect()
    }

    /// Returns `true` if `phrase` appears in this transcript (case- and punctuation-insensitive,
    /// supporting both Latin word prefixes when `typing == true` and CJK substring queries).
    pub fn says(&self, phrase: &str, typing: bool) -> bool {
        let q = phrase.trim();
        if q.is_empty() || self.words.is_empty() {
            return false;
        }
        if contains_cjk(q) {
            let hay = normalize_cjk_search(&self.full_text());
            let needle = normalize_cjk_search(q);
            return !needle.is_empty() && hay.contains(&needle);
        }
        let want = latin_tokens(q);
        if want.is_empty() {
            return false;
        }
        let have = latin_tokens(&self.full_text());
        if have.len() < want.len() {
            return false;
        }
        for i in 0..=(have.len() - want.len()) {
            let run = &have[i..i + want.len()];
            let prefix_match = run[..want.len() - 1] == want[..want.len() - 1];
            let last_match = if typing {
                run[want.len() - 1].starts_with(&want[want.len() - 1])
            } else {
                run[want.len() - 1] == want[want.len() - 1]
            };
            if prefix_match && last_match {
                return true;
            }
        }
        false
    }

    /// Returns a surrounding context snippet for the first match of `phrase`.
    pub fn snippet(&self, phrase: &str, typing: bool) -> Option<TranscriptSnippet> {
        let q = phrase.trim();
        if q.is_empty() || self.words.is_empty() {
            return None;
        }
        if contains_cjk(q) {
            let needle = normalize_cjk_search(q);
            if needle.is_empty() {
                return None;
            }
            for i in 0..self.words.len() {
                let mut acc = String::new();
                for j in i..self.words.len() {
                    acc.push_str(&normalize_cjk_search(&self.words[j].text));
                    if acc.contains(&needle) {
                        let from = i.saturating_sub(3);
                        let to = (j + 5).min(self.words.len());
                        let before_raw =
                            join_spoken_tokens(self.words[from..i].iter().map(|w| w.text.as_str()));
                        let matched =
                            join_spoken_tokens(self.words[i..=j].iter().map(|w| w.text.as_str()));
                        let after_raw = join_spoken_tokens(
                            self.words[(j + 1)..to].iter().map(|w| w.text.as_str()),
                        );
                        return Some(TranscriptSnippet {
                            before: if from > 0 {
                                format!("…{before_raw}")
                            } else {
                                before_raw
                            },
                            matched,
                            after: if to < self.words.len() {
                                format!("{after_raw}…")
                            } else {
                                after_raw
                            },
                        });
                    }
                    if acc.chars().count() > needle.chars().count() + 12 {
                        break;
                    }
                }
            }
            return None;
        }

        let want = latin_tokens(q);
        if want.is_empty() || self.words.len() < want.len() {
            return None;
        }
        let have: Vec<String> = self
            .words
            .iter()
            .map(|w| latin_tokens(&w.text).into_iter().next().unwrap_or_default())
            .collect();
        for i in 0..=(self.words.len() - want.len()) {
            let run = &have[i..i + want.len()];
            let prefix_match = run[..want.len() - 1] == want[..want.len() - 1];
            let last_match = if typing {
                run[want.len() - 1].starts_with(&want[want.len() - 1])
            } else {
                run[want.len() - 1] == want[want.len() - 1]
            };
            if prefix_match && last_match {
                let from = i.saturating_sub(3);
                let to = (i + want.len() + 4).min(self.words.len());
                let before_raw =
                    join_spoken_tokens(self.words[from..i].iter().map(|w| w.text.as_str()));
                let matched = join_spoken_tokens(
                    self.words[i..i + want.len()].iter().map(|w| w.text.as_str()),
                );
                let after_raw = join_spoken_tokens(
                    self.words[i + want.len()..to]
                        .iter()
                        .map(|w| w.text.as_str()),
                );
                return Some(TranscriptSnippet {
                    before: if from > 0 {
                        format!("…{before_raw}")
                    } else {
                        before_raw
                    },
                    matched,
                    after: if to < self.words.len() {
                        format!("{after_raw}…")
                    } else {
                        after_raw
                    },
                });
            }
        }
        None
    }

    /// Finds every occurrence of `phrase` with its source-media time range and surrounding context.
    pub fn occurrences(&self, phrase: &str) -> Vec<TranscriptOccurrence> {
        let q = phrase.trim();
        if q.is_empty() || self.words.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if contains_cjk(q) {
            let needle = normalize_cjk_search(q);
            if needle.is_empty() {
                return out;
            }
            let mut i = 0;
            while i < self.words.len() {
                let mut acc = String::new();
                let mut matched_end = None;
                for (offset, word) in self.words[i..].iter().enumerate() {
                    let j = i + offset;
                    acc.push_str(&normalize_cjk_search(&word.text));
                    if acc.contains(&needle) {
                        matched_end = Some(j);
                        break;
                    }
                    if acc.chars().count() > needle.chars().count() + 12 {
                        break;
                    }
                }
                if let Some(j) = matched_end {
                    let from = i.saturating_sub(4);
                    let to = (j + 6).min(self.words.len());
                    out.push(TranscriptOccurrence {
                        start_us: self.words[i].start_us,
                        end_us: self.words[j].end_us,
                        context: join_spoken_tokens(
                            self.words[from..to].iter().map(|w| w.text.as_str()),
                        ),
                    });
                    i = j + 1;
                } else {
                    i += 1;
                }
            }
            return out;
        }

        let want = latin_tokens(q);
        if want.is_empty() || self.words.len() < want.len() {
            return out;
        }
        let have: Vec<String> = self
            .words
            .iter()
            .map(|w| latin_tokens(&w.text).into_iter().next().unwrap_or_default())
            .collect();
        for i in 0..=(self.words.len() - want.len()) {
            if have[i..i + want.len()] == want[..] {
                let from = i.saturating_sub(4);
                let to = (i + want.len() + 5).min(self.words.len());
                out.push(TranscriptOccurrence {
                    start_us: self.words[i].start_us,
                    end_us: self.words[i + want.len() - 1].end_us,
                    context: join_spoken_tokens(
                        self.words[from..to].iter().map(|w| w.text.as_str()),
                    ),
                });
            }
        }
        out
    }
}

/// Curated studio caption visual presets (applied via [`CaptionStyle::from_preset`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionPreset {
    /// Classic crisp white karaoke text with yellow highlight and dark outline.
    #[default]
    Default,
    /// A24 / Apple Keynote minimal film subtitle: sleek regular weight, refined tracking,
    /// soft drop shadow, no heavy cartoon outline.
    CinemaMinimal,
    /// High-energy Shorts/Reels karaoke hook: large bold glyphs, electric amber active-word
    /// pop (`1.12x`), strong dark outline + drop shadow.
    ViralPop,
    /// Modern SaaS / documentary lower-third pill: frosted dark rounded background capsule
    /// with crisp white text and sky-cyan active highlight.
    CleanBox,
    /// Luxury editorial / brand film style: warm champagne ivory text, burnished gold active
    /// highlight, translucent dark charcoal ribbon + soft shadow.
    EditorialGold,
}

impl CaptionPreset {
    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "classic" | "karaoke" => Some(Self::Default),
            "cinema_minimal" | "cinema" | "minimal" | "film" | "keynote" => {
                Some(Self::CinemaMinimal)
            }
            "viral_pop" | "viral" | "pop" | "shorts" | "reels" => Some(Self::ViralPop),
            "clean_box" | "box" | "pill" | "lower_third" | "saas" => Some(Self::CleanBox),
            "editorial_gold" | "editorial" | "gold" | "luxury" | "brand" => {
                Some(Self::EditorialGold)
            }
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::CinemaMinimal => "cinema_minimal",
            Self::ViralPop => "viral_pop",
            Self::CleanBox => "clean_box",
            Self::EditorialGold => "editorial_gold",
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Default,
            Self::CinemaMinimal,
            Self::ViralPop,
            Self::CleanBox,
            Self::EditorialGold,
        ]
    }
}

fn default_box_radius() -> f32 {
    14.0
}

fn default_highlight_scale() -> f32 {
    1.0
}

fn default_caption_x() -> f32 {
    0.88
}

/// Visual styling for the sequence-wide [`CaptionTrack`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptionStyle {
    /// Named studio preset this style was derived from (informational + serialization).
    #[serde(default)]
    pub preset: CaptionPreset,
    /// Horizontal lines (default) or vertical columns (top-to-bottom, right-to-left).
    #[serde(default, skip_serializing_if = "TextOrientation::is_default")]
    pub orientation: TextOrientation,
    /// Point size relative to a 1080px short edge (`[28.0, 140.0]`).
    #[serde(default = "default_caption_size")]
    pub size: f32,
    /// Normalized vertical center `[0.08, 0.94]` down the frame (used in horizontal mode).
    #[serde(default = "default_caption_y")]
    pub y: f32,
    /// Normalized horizontal center `[0.05, 0.95]` across the frame (used in vertical mode).
    #[serde(default = "default_caption_x")]
    pub x: f32,
    /// Highlights the currently spoken word in [`Self::highlight_color`].
    #[serde(default = "default_true")]
    pub highlight: bool,
    #[serde(default = "default_white")]
    pub text_color: Rgba,
    #[serde(default = "default_highlight_yellow")]
    pub highlight_color: Rgba,
    /// Renders a dark outline around glyphs for readability on bright scenes.
    #[serde(default = "default_true")]
    pub outline: bool,
    #[serde(default = "default_black")]
    pub outline_color: Rgba,
    /// Embolden caption glyphs (default `true`; set `false` for sleek cinema subtitles).
    #[serde(default = "default_true")]
    pub bold: bool,
    /// Soft downward drop shadow behind glyphs for clean separation without a heavy border.
    #[serde(default)]
    pub shadow: bool,
    /// Optional rounded translucent background pill behind the caption block.
    #[serde(default)]
    pub box_color: Option<Rgba>,
    /// Corner radius in 1080p reference pixels for [`Self::box_color`] (`[0.0, 40.0]`).
    #[serde(default = "default_box_radius")]
    pub box_radius: f32,
    /// Extra tracking between glyphs in 1080p reference pixels (`[-2.0, 12.0]`).
    #[serde(default)]
    pub letter_spacing: f32,
    /// Scale multiplier applied to the currently spoken karaoke word (`[1.0, 1.35]`).
    #[serde(default = "default_highlight_scale")]
    pub highlight_scale: f32,
}

impl CaptionStyle {
    pub const MIN_SIZE: f32 = 28.0;
    pub const MAX_SIZE: f32 = 140.0;
    pub const MIN_Y: f32 = 0.08;
    pub const MAX_Y: f32 = 0.94;
    pub const MIN_X: f32 = 0.05;
    pub const MAX_X: f32 = 0.95;

    /// Returns a curated broadcast/cinema [`CaptionStyle`] for `preset`.
    pub fn from_preset(preset: CaptionPreset) -> Self {
        match preset {
            CaptionPreset::Default => Self::default(),
            CaptionPreset::CinemaMinimal => Self {
                preset,
                orientation: TextOrientation::Horizontal,
                size: 42.0,
                y: 0.89,
                x: default_caption_x(),
                highlight: false,
                text_color: Rgba::new(0.96, 0.96, 0.97, 1.0),
                highlight_color: Rgba::new(1.0, 0.95, 0.80, 1.0),
                outline: false,
                outline_color: Rgba::new(0.0, 0.0, 0.0, 0.85),
                bold: false,
                shadow: true,
                box_color: None,
                box_radius: 0.0,
                letter_spacing: 1.8,
                highlight_scale: 1.0,
            },
            CaptionPreset::ViralPop => Self {
                preset,
                orientation: TextOrientation::Horizontal,
                size: 58.0,
                y: 0.78,
                x: default_caption_x(),
                highlight: true,
                text_color: Rgba::WHITE,
                highlight_color: Rgba::new(1.0, 0.84, 0.04, 1.0),
                outline: true,
                outline_color: Rgba::new(0.04, 0.04, 0.06, 1.0),
                bold: true,
                shadow: true,
                box_color: None,
                box_radius: 0.0,
                letter_spacing: 0.0,
                highlight_scale: 1.12,
            },
            CaptionPreset::CleanBox => Self {
                preset,
                orientation: TextOrientation::Horizontal,
                size: 46.0,
                y: 0.86,
                x: default_caption_x(),
                highlight: true,
                text_color: Rgba::WHITE,
                highlight_color: Rgba::new(0.36, 0.88, 0.90, 1.0),
                outline: false,
                outline_color: Rgba::BLACK,
                bold: true,
                shadow: false,
                box_color: Some(Rgba::new(0.05, 0.06, 0.09, 0.78)),
                box_radius: 16.0,
                letter_spacing: 0.4,
                highlight_scale: 1.0,
            },
            CaptionPreset::EditorialGold => Self {
                preset,
                orientation: TextOrientation::Horizontal,
                size: 48.0,
                y: 0.87,
                x: default_caption_x(),
                highlight: true,
                text_color: Rgba::new(0.98, 0.96, 0.93, 1.0),
                highlight_color: Rgba::new(0.95, 0.79, 0.30, 1.0),
                outline: false,
                outline_color: Rgba::new(0.05, 0.04, 0.03, 0.9),
                bold: true,
                shadow: true,
                box_color: Some(Rgba::new(0.06, 0.05, 0.04, 0.50)),
                box_radius: 10.0,
                letter_spacing: 1.2,
                highlight_scale: 1.03,
            },
        }
    }

    pub fn clamped(&self) -> Self {
        Self {
            preset: self.preset,
            orientation: self.orientation,
            size: if self.size.is_finite() {
                self.size.clamp(Self::MIN_SIZE, Self::MAX_SIZE)
            } else {
                default_caption_size()
            },
            y: if self.y.is_finite() {
                self.y.clamp(Self::MIN_Y, Self::MAX_Y)
            } else {
                default_caption_y()
            },
            x: if self.x.is_finite() {
                self.x.clamp(Self::MIN_X, Self::MAX_X)
            } else {
                default_caption_x()
            },
            highlight: self.highlight,
            text_color: self.text_color,
            highlight_color: self.highlight_color,
            outline: self.outline,
            outline_color: self.outline_color,
            bold: self.bold,
            shadow: self.shadow,
            box_color: self.box_color,
            box_radius: if self.box_radius.is_finite() {
                self.box_radius.clamp(0.0, 40.0)
            } else {
                default_box_radius()
            },
            letter_spacing: if self.letter_spacing.is_finite() {
                self.letter_spacing.clamp(-2.0, 12.0)
            } else {
                0.0
            },
            highlight_scale: if self.highlight_scale.is_finite() {
                self.highlight_scale.clamp(1.0, 1.35)
            } else {
                1.0
            },
        }
    }
}

impl Default for CaptionStyle {
    fn default() -> Self {
        Self {
            preset: CaptionPreset::Default,
            orientation: TextOrientation::Horizontal,
            size: default_caption_size(),
            y: default_caption_y(),
            x: default_caption_x(),
            highlight: true,
            text_color: Rgba::WHITE,
            highlight_color: default_highlight_yellow(),
            outline: true,
            outline_color: Rgba::BLACK,
            bold: true,
            shadow: false,
            box_color: None,
            box_radius: default_box_radius(),
            letter_spacing: 0.0,
            highlight_scale: 1.0,
        }
    }
}

/// Sequence-level dynamic caption track settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CaptionTrack {
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub style: CaptionStyle,
}

/// Per-asset word override (typo correction, deletion when `text.is_empty()`, or merge with prior).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptionFix {
    /// Original word `start_us` in the source asset transcript.
    pub source_start_us: Micros,
    pub text: String,
    #[serde(default)]
    pub merged: bool,
}

/// A single derived caption word mapped onto timeline coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionWord {
    pub start_us: Micros,
    pub end_us: Micros,
    pub text: String,
    pub source_start_us: Micros,
}

/// A grouped caption cue derived live from a captioned clip's transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionBlock {
    pub id: String,
    pub clip_id: ClipId,
    pub asset_id: AssetId,
    pub start_us: Micros,
    pub end_us: Micros,
    pub words: Vec<CaptionWord>,
}

impl CaptionBlock {
    pub fn text(&self) -> String {
        join_spoken_tokens(self.words.iter().map(|w| w.text.as_str()))
    }
}

/// Active caption payload evaluated for a specific timeline timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveCaption {
    pub block_id: String,
    pub words: Vec<String>,
    pub lit_word: Option<usize>,
    pub style: CaptionStyle,
}

/// Pause threshold that starts a new caption block (`0.55s`).
const BLOCK_PAUSE_BREAK_US: Micros = 550_000;
const MAX_LATIN_WORDS_PER_BLOCK: usize = 6;
const MAX_CJK_CHARS_PER_BLOCK: usize = 14;

/// Derives all visible [`CaptionBlock`]s on the timeline from captioned clips, their asset
/// transcripts, and per-asset [`CaptionFix`] overrides.
pub fn derive_caption_blocks(project: &Project) -> Vec<CaptionBlock> {
    let Some(track) = project.captions.as_ref() else {
        return Vec::new();
    };
    if track.hidden {
        return Vec::new();
    }

    let mut clips: Vec<_> = project
        .clips
        .iter()
        .filter(|c| c.captioned && matches!(c.kind, ClipKind::Video | ClipKind::Audio))
        .collect();
    clips.sort_by_key(|c| (c.start_us, c.id.as_str().to_string()));

    let mut blocks = Vec::new();
    for clip in clips {
        if clip.duration_us <= 0 {
            continue;
        }
        // Skip hidden video tracks or muted audio tracks so captions match audible clips.
        if let Some(t) = project.track(&clip.track_id)
            && ((clip.kind == ClipKind::Video && t.hidden)
                || (clip.kind == ClipKind::Audio && t.muted))
        {
            continue;
        }
        let Some(asset_id) = clip.asset_id.as_ref() else {
            continue;
        };
        let Some(transcript) = project.asset_transcripts.get(asset_id) else {
            continue;
        };
        if transcript.is_empty() {
            continue;
        }

        let fixes: HashMap<Micros, &CaptionFix> = project
            .caption_fixes
            .get(asset_id)
            .map(|list| list.iter().map(|f| (f.source_start_us, f)).collect())
            .unwrap_or_default();

        let src_begin = clip.source_start_us;
        let src_end = clip.source_start_us.saturating_add(clip.source_span_us());
        let speed = clip.clamped_speed();
        let clip_end = clip.end_us();

        let mut mapped_words: Vec<CaptionWord> = Vec::new();
        for w in &transcript.words {
            if w.end_us <= src_begin || w.start_us >= src_end {
                continue;
            }
            let (word_text, merged) = if let Some(fix) = fixes.get(&w.source_start_us_key()) {
                (fix.text.trim().to_string(), fix.merged)
            } else {
                (w.text.trim().to_string(), false)
            };
            if word_text.is_empty() && !merged {
                continue;
            }

            let clamped_src_start = w.start_us.clamp(src_begin, src_end);
            let clamped_src_end = w.end_us.clamp(clamped_src_start, src_end);
            let tl_start = clip.start_us.saturating_add(
                (((clamped_src_start - src_begin) as f64) / speed).round() as Micros,
            );
            let tl_end = clip
                .start_us
                .saturating_add((((clamped_src_end - src_begin) as f64) / speed).round() as Micros)
                .clamp(tl_start + 1, clip_end.max(tl_start + 1));

            if merged && let Some(prev) = mapped_words.last_mut() {
                prev.end_us = prev.end_us.max(tl_end);
                if !word_text.is_empty() {
                    prev.text = join_spoken_tokens([prev.text.as_str(), word_text.as_str()]);
                }
                continue;
            }
            if word_text.is_empty() {
                continue;
            }
            mapped_words.push(CaptionWord {
                start_us: tl_start,
                end_us: tl_end,
                text: word_text,
                source_start_us: w.start_us,
            });
        }

        if mapped_words.is_empty() {
            continue;
        }

        // Group mapped words into readable caption blocks.
        let mut current: Vec<CaptionWord> = Vec::new();
        for word in mapped_words {
            let should_break = if let Some(prev) = current.last() {
                let pause = word.start_us.saturating_sub(prev.end_us) >= BLOCK_PAUSE_BREAK_US;
                let punct = ends_sentence(&prev.text);
                let cjk_chars: usize = current
                    .iter()
                    .map(|w| w.text.chars().filter(|c| is_cjk_char(*c)).count())
                    .sum();
                let next_cjk = word.text.chars().filter(|c| is_cjk_char(*c)).count();
                let too_long = if cjk_chars + next_cjk > 0 {
                    cjk_chars + next_cjk > MAX_CJK_CHARS_PER_BLOCK
                } else {
                    current.len() >= MAX_LATIN_WORDS_PER_BLOCK
                };
                pause || punct || too_long
            } else {
                false
            };

            if should_break && !current.is_empty() {
                blocks.push(finalize_block(&clip.id, asset_id, std::mem::take(&mut current)));
            }
            current.push(word);
        }
        if !current.is_empty() {
            blocks.push(finalize_block(&clip.id, asset_id, current));
        }
    }

    blocks.sort_by_key(|b| (b.start_us, b.end_us));
    blocks
}

fn finalize_block(
    clip_id: &ClipId,
    asset_id: &AssetId,
    words: Vec<CaptionWord>,
) -> CaptionBlock {
    let start_us = words.first().map(|w| w.start_us).unwrap_or(0);
    let end_us = words.last().map(|w| w.end_us).unwrap_or(start_us);
    let src_ms = words.first().map(|w| w.source_start_us / 1_000).unwrap_or(0);
    CaptionBlock {
        id: format!("{}@{src_ms}", clip_id.as_str()),
        clip_id: clip_id.clone(),
        asset_id: asset_id.clone(),
        start_us,
        end_us,
        words,
    }
}

/// Evaluates the active caption cue (and highlighted word index) at `timeline_t_us`.
pub fn active_caption_at(project: &Project, timeline_t_us: Micros) -> Option<ActiveCaption> {
    let track = project.captions.as_ref()?;
    if track.hidden {
        return None;
    }
    let blocks = derive_caption_blocks(project);
    let block = blocks
        .into_iter()
        .find(|b| timeline_t_us >= b.start_us && timeline_t_us < b.end_us)?;
    let words: Vec<String> = block.words.iter().map(|w| w.text.clone()).collect();
    if words.is_empty() {
        return None;
    }
    let style = track.style.clamped();
    let lit_word = if style.highlight {
        let mut lit = 0usize;
        for (idx, w) in block.words.iter().enumerate() {
            if timeline_t_us >= w.start_us {
                lit = idx;
            } else {
                break;
            }
        }
        Some(lit)
    } else {
        None
    };
    Some(ActiveCaption {
        block_id: block.id,
        words,
        lit_word,
        style,
    })
}

/// Formats derived caption blocks as standard SubRip (`.srt`).
pub fn export_srt(blocks: &[CaptionBlock]) -> String {
    let mut out = String::new();
    for (idx, block) in blocks.iter().enumerate() {
        let text = block.text();
        if text.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n",
            idx + 1,
            format_srt_timestamp(block.start_us),
            format_srt_timestamp(block.end_us.max(block.start_us + 1_000)),
            text
        ));
    }
    out
}

/// Formats derived caption blocks as Advanced SubStation Alpha (`.ass`) with style & karaoke tags.
pub fn export_ass(
    blocks: &[CaptionBlock],
    style: &CaptionStyle,
    play_res_x: u32,
    play_res_y: u32,
) -> String {
    let s = style.clamped();
    let w = play_res_x.max(2);
    let h = play_res_y.max(2);
    let short_edge = w.min(h) as f32;
    let font_px = (s.size * (short_edge / 1080.0)).round().max(12.0) as u32;
    let margin_v = (((1.0 - s.y) * h as f32).round() as i32).clamp(20, (h as i32) - 20);
    let primary = rgba_to_ass_color(s.text_color);
    let secondary = rgba_to_ass_color(s.highlight_color);
    let outline = rgba_to_ass_color(s.outline_color);
    let back = s
        .box_color
        .map(rgba_to_ass_color)
        .unwrap_or_else(|| "&H80000000".to_string());
    let bold_flag = if s.bold { -1 } else { 0 };
    let border_style = if s.box_color.is_some() { 3 } else { 1 };
    let outline_w = if s.box_color.is_some() {
        10
    } else if s.outline {
        4
    } else {
        0
    };
    let shadow_w = if s.shadow { 2 } else { 0 };
    let spacing = (s.letter_spacing * (short_edge / 1080.0)).round() as i32;

    let mut out = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {w}\nPlayResY: {h}\nWrapStyle: 0\n\n\
         [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Default,PingFang SC,{font_px},{primary},{secondary},{outline},{back},{bold_flag},0,0,0,100,100,{spacing},0,{border_style},{outline_w},{shadow_w},2,48,48,{margin_v},1\n\n\
         [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    );

    for block in blocks {
        if block.words.is_empty() {
            continue;
        }
        let start = format_ass_timestamp(block.start_us);
        let end = format_ass_timestamp(block.end_us.max(block.start_us + 10_000));
        let body = if s.highlight {
            let mut k = String::new();
            for (idx, w) in block.words.iter().enumerate() {
                let cs = ((w.end_us.saturating_sub(w.start_us)) / 10_000).max(1);
                let sep = if idx > 0 && needs_space_between(&block.words[idx - 1].text, &w.text) {
                    " "
                } else {
                    ""
                };
                k.push_str(&format!("{sep}{{\\kf{cs}}}{}", escape_ass_text(&w.text)));
            }
            k
        } else {
            escape_ass_text(&block.text())
        };
        out.push_str(&format!("Dialogue: 0,{start},{end},Default,,0,0,0,,{body}\n"));
    }
    out
}

/// Parses an `.srt` file into a word-level [`Transcript`], proportionally distributing timestamps
/// across words/CJK phrases inside each cue so imported subtitles support word highlighting.
pub fn parse_srt(srt: &str, language: impl Into<String>) -> Transcript {
    let mut words = Vec::new();
    let normalized = srt.replace("\r\n", "\n");
    for chunk in normalized.split("\n\n") {
        let lines: Vec<&str> = chunk
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let Some(arrow_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let Some((start_us, end_us)) = parse_srt_range(lines[arrow_idx]) else {
            continue;
        };
        let text = lines[arrow_idx + 1..].join(" ");
        let tokens = split_into_caption_tokens(&text);
        if tokens.is_empty() || end_us <= start_us {
            continue;
        }
        let total_weight: usize = tokens
            .iter()
            .map(|t| t.chars().count().max(1))
            .sum::<usize>()
            .max(1);
        let span = end_us - start_us;
        let mut cursor_weight = 0usize;
        for tok in tokens {
            let w_len = tok.chars().count().max(1);
            let w_start = start_us + ((span as i128 * cursor_weight as i128) / total_weight as i128) as Micros;
            cursor_weight += w_len;
            let w_end = start_us + ((span as i128 * cursor_weight as i128) / total_weight as i128) as Micros;
            words.push(TranscriptWord {
                start_us: w_start,
                end_us: w_end.max(w_start + 1),
                text: tok,
            });
        }
    }
    Transcript {
        words,
        language: language.into(),
    }
}

/// Joins spoken tokens with spaces between Latin/alphanumeric words and compact joining for CJK.
pub fn join_spoken_tokens<'a>(tokens: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    let mut prev: Option<&str> = None;
    for tok in tokens {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(p) = prev
            && needs_space_between(p, t)
        {
            out.push(' ');
        }
        out.push_str(t);
        prev = Some(t);
    }
    out
}

/// Returns `true` if a space should be inserted between adjacent tokens `left` and `right`.
pub fn needs_space_between(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().last() else {
        return false;
    };
    let Some(rc) = right.chars().next() else {
        return false;
    };
    if is_cjk_char(lc) && is_cjk_char(rc) {
        return false;
    }
    if matches!(rc, '.' | ',' | '?' | '!' | ':' | ';' | '。' | '，' | '？' | '！' | '、') {
        return false;
    }
    if matches!(
        lc,
        '（' | '(' | '「' | '《' | '“' | '。' | '，' | '？' | '！' | '、' | '：' | '；' | '》' | '”' | '）'
    ) {
        return false;
    }
    true
}

impl TranscriptWord {
    fn source_start_us_key(&self) -> Micros {
        self.start_us
    }
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(is_cjk_char)
}

fn normalize_cjk_search(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || is_cjk_char(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

fn latin_tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|part| !part.is_empty())
        .map(String::from)
        .collect()
}

fn ends_sentence(token: &str) -> bool {
    token.trim_end().ends_with(['.', '?', '!', '。', '？', '！'])
}

fn split_into_caption_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in text.split_whitespace() {
        if contains_cjk(part) {
            // Split continuous CJK runs into short readable chunks (2 chars) while keeping punctuation attached.
            let mut buf = String::new();
            let mut cjk_count = 0usize;
            for ch in part.chars() {
                buf.push(ch);
                if is_cjk_char(ch) {
                    cjk_count += 1;
                    if cjk_count >= 2 {
                        out.push(std::mem::take(&mut buf));
                        cjk_count = 0;
                    }
                } else if matches!(ch, '，' | '。' | '？' | '！' | ',' | '.' | '?' | '!') {
                    if let Some(last) = out.last_mut()
                        && buf.len() == ch.len_utf8()
                    {
                        last.push(ch);
                        buf.clear();
                    } else if !buf.is_empty() {
                        out.push(std::mem::take(&mut buf));
                        cjk_count = 0;
                    }
                }
            }
            if !buf.is_empty() {
                out.push(buf);
            }
        } else if !part.is_empty() {
            out.push(part.to_string());
        }
    }
    out
}

fn format_srt_timestamp(us: Micros) -> String {
    let total_ms = (us.max(0) / 1_000) as u64;
    let ms = total_ms % 1_000;
    let total_sec = total_ms / 1_000;
    let sec = total_sec % 60;
    let total_min = total_sec / 60;
    let min = total_min % 60;
    let hr = total_min / 60;
    format!("{hr:02}:{min:02}:{sec:02},{ms:03}")
}

fn format_ass_timestamp(us: Micros) -> String {
    let total_cs = (us.max(0) / 10_000) as u64;
    let cs = total_cs % 100;
    let total_sec = total_cs / 100;
    let sec = total_sec % 60;
    let total_min = total_sec / 60;
    let min = total_min % 60;
    let hr = total_min / 60;
    format!("{hr}:{min:02}:{sec:02}.{cs:02}")
}

fn rgba_to_ass_color(c: Rgba) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let inv_a = ((1.0 - c.a.clamp(0.0, 1.0)) * 255.0).round() as u8;
    format!("&H{inv_a:02X}{b:02X}{g:02X}{r:02X}")
}

fn escape_ass_text(s: &str) -> String {
    s.replace('{', "(").replace('}', ")").replace('\n', "\\N")
}

fn parse_srt_range(line: &str) -> Option<(Micros, Micros)> {
    let (lhs, rhs) = line.split_once("-->")?;
    let start = parse_srt_ts(lhs.trim())?;
    let end = parse_srt_ts(rhs.split_whitespace().next()?.trim())?;
    Some((start, end))
}

fn parse_srt_ts(ts: &str) -> Option<Micros> {
    let normalized = ts.replace(',', ".");
    let mut parts = normalized.split(':');
    let h: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let sec_str = parts.next()?;
    let (s_str, ms_str) = sec_str.split_once('.').unwrap_or((sec_str, "0"));
    let s: i64 = s_str.parse().ok()?;
    let ms_padded = format!("{ms_str:0<3}");
    let ms: i64 = ms_padded[..3].parse().ok()?;
    Some(((h * 3600 + m * 60 + s) * MICROS_PER_SEC) + ms * 1_000)
}

fn default_caption_size() -> f32 {
    64.0
}

fn default_caption_y() -> f32 {
    0.78
}

fn default_true() -> bool {
    true
}

fn default_white() -> Rgba {
    Rgba::WHITE
}

fn default_black() -> Rgba {
    Rgba::BLACK
}

fn default_highlight_yellow() -> Rgba {
    Rgba::new(1.0, 0.84, 0.25, 1.0)
}
