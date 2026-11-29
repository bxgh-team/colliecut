//! Bilingual ZH/EN heuristic parser converting natural-language edit prompts into a `LocalRecipe`.

use std::collections::{HashMap, HashSet};

use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{AspectPreset, AssetId, Clip, MediaAsset, Project};
use serde::{Deserialize, Serialize};

/// All 8 built-in CollieCut/Editroom film looks in canonical display-name order.
pub const BUILTIN_LOOKS: [&str; 8] = [
    "Warm film",
    "Golden hour",
    "Film print",
    "Teal and orange",
    "Pastel",
    "Bleach bypass",
    "Mono",
    "Cool night",
];

/// Pacing preference for shot lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pace {
    #[default]
    Unchanged,
    Calm,
    Fast,
}

impl Pace {
    pub const fn as_str(self) -> &'static str {
        match self {
            Pace::Unchanged => "unchanged",
            Pace::Calm => "calm",
            Pace::Fast => "fast",
        }
    }
}

/// Music track preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MusicPref {
    #[default]
    Unchanged,
    Off,
    Add,
}

/// Canvas frame / aspect ratio preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FramePref {
    #[default]
    Unchanged,
    Vertical,
    Horizontal,
    Square,
    Portrait4x5,
}

impl FramePref {
    /// Converts this preference into the matching [`AspectPreset`], if any.
    pub const fn aspect_preset(self) -> Option<AspectPreset> {
        match self {
            FramePref::Unchanged => None,
            FramePref::Vertical => Some(AspectPreset::Vertical9x16),
            FramePref::Horizontal => Some(AspectPreset::Widescreen16x9),
            FramePref::Square => Some(AspectPreset::Square1x1),
            FramePref::Portrait4x5 => Some(AspectPreset::Portrait4x5),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            FramePref::Unchanged => "unchanged",
            FramePref::Vertical => "vertical",
            FramePref::Horizontal => "horizontal",
            FramePref::Square => "square",
            FramePref::Portrait4x5 => "4:5",
        }
    }
}

/// Structured edit recipe derived from a user's prompt (zero LLM/API calls).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LocalRecipe {
    /// Desired output duration in microseconds, if specified.
    pub target_duration_us: Option<Micros>,
    pub pace: Pace,
    /// Built-in look name (e.g. `"Warm film"`, `"Mono"`), `"none"` to strip looks, or `None`.
    pub look: Option<String>,
    pub music: MusicPref,
    pub frame: FramePref,
    /// Only use these assets when non-empty.
    pub keep_only: HashSet<AssetId>,
    /// Exclude these assets when non-empty.
    pub take_out: HashSet<AssetId>,
    /// Preferred source moments (microseconds) inside specific assets to prioritize.
    pub moments: HashMap<AssetId, Vec<Micros>>,
    /// Requested minimum shot count (e.g. `"12 shots"`, `"10个镜头"`).
    pub shots: Option<usize>,
    /// Include every usable clip at least once.
    pub every_clip: bool,
    /// Playback speed multiplier applied to video shots (e.g. `2.0`, `0.5`).
    pub speed: Option<f64>,
    /// Requested title text: `None` if not asked, `Some("")` for placeholder, or `Some(words)`.
    pub title: Option<String>,
    /// Place the title over the end of the timeline instead of the opening.
    pub title_at_end: bool,
    /// Turn on transcript-derived captions for the cut.
    #[serde(default)]
    pub captions: bool,
    /// Remove dead-air silences/pauses from talking clips.
    #[serde(default)]
    pub remove_silences: bool,
    /// Remove spoken filler words (`um`, `uh`, `嗯`, `啊`, `呃`, etc.) when transcripts exist.
    #[serde(default)]
    pub remove_fillers: bool,
}

impl LocalRecipe {
    /// Returns `true` when no edit preferences were specified.
    pub fn is_empty(&self) -> bool {
        self.target_duration_us.is_none()
            && self.pace == Pace::Unchanged
            && self.look.is_none()
            && self.music == MusicPref::Unchanged
            && self.frame == FramePref::Unchanged
            && self.keep_only.is_empty()
            && self.take_out.is_empty()
            && self.moments.is_empty()
            && self.shots.is_none()
            && !self.every_clip
            && self.speed.is_none()
            && self.title.is_none()
            && !self.captions
            && !self.remove_silences
            && !self.remove_fillers
    }

    /// Compact human-readable summary of the active recipe fields.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(dur_us) = self.target_duration_us {
            let secs = ((dur_us as f64) / (MICROS_PER_SEC as f64)).round() as i64;
            parts.push(format!("{secs}s"));
        }
        if self.pace != Pace::Unchanged {
            parts.push(self.pace.as_str().to_string());
        }
        if let Some(look) = &self.look {
            if look.eq_ignore_ascii_case("none") {
                parts.push("no look".to_string());
            } else {
                parts.push(look.clone());
            }
        }
        match self.music {
            MusicPref::Off => parts.push("no music".to_string()),
            MusicPref::Add => parts.push("music added".to_string()),
            MusicPref::Unchanged => {}
        }
        if self.frame != FramePref::Unchanged {
            parts.push(self.frame.as_str().to_string());
        }
        if let Some(speed) = self.speed {
            parts.push(format!("speed x{speed}"));
        }
        if let Some(shots) = self.shots {
            parts.push(format!("{shots}+ shots"));
        }
        if self.every_clip {
            parts.push("every clip".to_string());
        }
        if let Some(title) = &self.title {
            let label = if title.is_empty() {
                "title".to_string()
            } else {
                format!("title \"{title}\"")
            };
            if self.title_at_end {
                parts.push(format!("{label} at end"));
            } else {
                parts.push(label);
            }
        }
        if !self.keep_only.is_empty() {
            parts.push(format!("only {} clip(s)", self.keep_only.len()));
        }
        if !self.take_out.is_empty() {
            parts.push(format!("excluding {} clip(s)", self.take_out.len()));
        }
        if self.remove_silences {
            parts.push("remove silences".to_string());
        }
        if self.remove_fillers {
            parts.push("remove fillers".to_string());
        }
        if self.captions {
            parts.push("captions".to_string());
        }
        parts.join(", ")
    }
}

/// Parses a bilingual ZH/EN natural-language editing request into a [`LocalRecipe`].
pub fn parse_recipe(request: &str, project: &Project) -> LocalRecipe {
    let mut recipe = LocalRecipe::default();
    let trimmed = request.trim();
    if trimmed.is_empty() {
        return recipe;
    }

    // 1. Parse title first and strip the quoted title text from `body` so title words
    //    do not accidentally trigger look, pace, or duration rules.
    let (title, quoted_span) = parse_title(trimmed);
    recipe.title = title;
    let body = if let Some((start, end)) = quoted_span {
        let mut s = String::with_capacity(trimmed.len());
        s.push_str(&trimmed[..start]);
        s.push(' ');
        s.push_str(&trimmed[end..]);
        s
    } else {
        trimmed.to_string()
    };

    let lower = body.to_lowercase();

    if recipe.title.is_some() {
        recipe.title_at_end = has_any(
            &lower,
            &[
                "at the end",
                "at end",
                "over the end",
                "end title",
                "ending title",
                "outro",
                "结尾",
                "片尾",
                "末尾",
                "最后",
            ],
        );
    }

    // 2. Frame / aspect ratio (parse before duration/speed so 9:16, 4:5, 1x1 are unambiguous).
    recipe.frame = parse_frame(&lower);

    // 3. Duration in seconds/minutes or MM:SS.
    recipe.target_duration_us = parse_duration_us(&lower);

    // 4. Playback speed (2x, 0.5x, slow motion, 两倍速, 慢动作...).
    recipe.speed = parse_speed(&lower);

    // 5. Pace (fast/calm, 快节奏/舒缓).
    recipe.pace = parse_pace(&lower);

    // 6. Film look (all 8 looks + none in EN/ZH).
    recipe.look = parse_look(&lower);

    // 7. Music preference (off / add / unchanged).
    recipe.music = parse_music(&lower);

    // 8. Shot count & every_clip.
    recipe.shots = parse_shots(&lower);
    recipe.every_clip = parse_every_clip(&lower);

    // 9. Named media assets (`keep_only` / `take_out`).
    apply_named_assets(&mut recipe, &lower, &project.assets);

    // 10. Talking-head cleanup & dynamic captions (EN/ZH).
    recipe.captions = has_any(
        &lower,
        &[
            "captions",
            "caption",
            "subtitles",
            "subtitle",
            "加字幕",
            "上字幕",
            "自动字幕",
            "动态字幕",
            "双语字幕",
            "字幕",
        ],
    );
    recipe.remove_silences = has_any(
        &lower,
        &[
            "remove silence",
            "cut silence",
            "remove pause",
            "cut pause",
            "dead air",
            "trim silence",
            "去静音",
            "去气口",
            "去停顿",
            "去掉停顿",
            "剪掉停顿",
            "删静音",
            "口播粗剪",
        ],
    );
    recipe.remove_fillers = has_any(
        &lower,
        &[
            "remove filler",
            "cut filler",
            "remove um",
            "去口癖",
            "删口癖",
            "去语气词",
        ],
    ) || recipe.remove_silences;

    recipe
}

fn has_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn has_word(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(word) {
        let abs_start = offset + pos;
        let abs_end = abs_start + word.len();
        let left_ok = haystack[..abs_start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
        let right_ok = haystack[abs_end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
        if left_ok && right_ok {
            return true;
        }
        offset = abs_start + word.len().max(1);
    }
    false
}

/// Extracts quoted text along with the byte span `(outer_start, outer_end)` of the quote.
fn extract_quoted_span(text: &str) -> Option<(String, (usize, usize))> {
    // Symmetric and asymmetric quotation pairs in priority order.
    const PAIRS: [(char, char, bool); 7] = [
        ('「', '」', false),
        ('《', '》', false),
        ('『', '』', false),
        ('“', '”', false),
        ('"', '"', false),
        ('‘', '’', true),
        ('\'', '\'', true),
    ];

    for (open, close, require_boundary) in PAIRS {
        for (start_idx, ch) in text.char_indices() {
            if ch != open {
                continue;
            }
            if require_boundary {
                let left_ok = text[..start_idx]
                    .chars()
                    .next_back()
                    .is_none_or(|c| c.is_whitespace() || c.is_ascii_punctuation());
                if !left_ok {
                    continue;
                }
            }
            let content_start = start_idx + ch.len_utf8();
            for (end_idx, c2) in text[content_start..].char_indices() {
                if c2 != close {
                    continue;
                }
                let abs_close = content_start + end_idx;
                let outer_end = abs_close + c2.len_utf8();
                if require_boundary {
                    let right_ok = text[outer_end..]
                        .chars()
                        .next()
                        .is_none_or(|c| c.is_whitespace() || c.is_ascii_punctuation());
                    if !right_ok {
                        continue;
                    }
                }
                let inner = text[content_start..abs_close].trim();
                if !inner.is_empty() && inner.chars().count() <= 120 {
                    return Some((inner.to_string(), (start_idx, outer_end)));
                }
                break;
            }
        }
    }
    None
}

fn parse_title(request: &str) -> (Option<String>, Option<(usize, usize)>) {
    let lower = request.to_lowercase();
    let refuses = has_any(
        &lower,
        &[
            "no title",
            "without a title",
            "without title",
            "no text",
            "without text",
            "remove the title",
            "take out the title",
            "不要标题",
            "无标题",
            "不加标题",
            "去掉标题",
            "不要文字",
        ],
    );
    if refuses {
        return (None, None);
    }

    let quoted = extract_quoted_span(request);
    let has_add_text_zh = lower.contains("加字") && !lower.contains("加字幕");
    let asks = (quoted.is_some() && lower.contains("caption"))
        || has_add_text_zh
        || has_any(
            &lower,
            &[
                "title",
                "heading",
                "text on",
                "words on",
                "add text",
                "put text",
                "some text",
                "call it",
                "name it",
                "text saying",
                "text that says",
                "标题",
                "片头",
                "片尾",
                "加上文字",
                "写上",
            ],
        );

    if !asks {
        return (None, None);
    }
    match quoted {
        Some((words, span)) => (Some(words), Some(span)),
        None => (Some(String::new()), None),
    }
}

fn parse_frame(lower: &str) -> FramePref {
    // Check 4:5 before general "portrait" / "vertical".
    if has_any(lower, &["4:5", "4x5", "4：5", "portrait 4:5", "4比5"]) {
        return FramePref::Portrait4x5;
    }
    if has_any(
        lower,
        &[
            "vertical",
            "portrait",
            "9:16",
            "9x16",
            "9：16",
            "9比16",
            "tiktok",
            "tik tok",
            "reels",
            "reel",
            "shorts",
            "竖屏",
            "竖版",
            "抖音",
            "小红书",
        ],
    ) {
        return FramePref::Vertical;
    }
    if has_any(
        lower,
        &[
            "square",
            "1:1",
            "1x1",
            "1：1",
            "1比1",
            "方形",
            "正方形",
            "方屏",
        ],
    ) {
        return FramePref::Square;
    }
    if has_any(
        lower,
        &[
            "horizontal",
            "landscape",
            "widescreen",
            "16:9",
            "16x9",
            "16：9",
            "16比9",
            "youtube",
            "横屏",
            "横版",
            "宽屏",
        ],
    ) {
        return FramePref::Horizontal;
    }
    FramePref::Unchanged
}

fn parse_duration_us(lower: &str) -> Option<Micros> {
    if lower.contains("半分钟") {
        return Some(30 * MICROS_PER_SEC);
    }

    // 1. Check explicit Chinese compound `X分(钟)?Y秒` or standalone `X分钟`/`X秒` and English `<num><unit>`.
    let bytes = lower.as_bytes();
    let mut i = 0;
    let mut total_secs: Option<f64> = None;

    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let num_start = i;
            let mut saw_dot = false;
            while i < bytes.len() {
                if bytes[i].is_ascii_digit() {
                    i += 1;
                } else if bytes[i] == b'.' && !saw_dot && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                    saw_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let num_str = &lower[num_start..i];
            let Ok(val) = num_str.parse::<f64>() else {
                continue;
            };

            // Check `MM:SS` clock notation (skipping aspect ratios like 9:16, 16:9, 4:5, 1:1).
            if !saw_dot && i < bytes.len() && bytes[i] == b':' {
                let sec_start = i + 1;
                let mut sec_end = sec_start;
                while sec_end < bytes.len() && bytes[sec_end].is_ascii_digit() {
                    sec_end += 1;
                }
                let sec_str = &lower[sec_start..sec_end];
                let ratio = &lower[num_start..sec_end];
                let is_aspect = matches!(ratio, "9:16" | "16:9" | "4:5" | "1:1" | "4:3" | "21:9");
                if !is_aspect && sec_str.len() == 2
                    && let Ok(secs) = sec_str.parse::<u32>()
                    && secs < 60
                {
                    let combined = val * 60.0 + f64::from(secs);
                    if (1.0..=3600.0).contains(&combined) {
                        return Some((combined * (MICROS_PER_SEC as f64)).round() as Micros);
                    }
                }
                i = sec_end;
                continue;
            }

            // Skip optional ASCII whitespace before unit.
            let mut u = i;
            while u < bytes.len() && bytes[u].is_ascii_whitespace() {
                u += 1;
            }
            let rest = &lower[u..];

            // Minute units (ZH / EN)
            if let Some(consumed) = match_unit(
                rest,
                &[
                    ("分钟", false),
                    ("分", false),
                    ("minutes", true),
                    ("minute", true),
                    ("mins", true),
                    ("min", true),
                    ("m", true),
                ],
            ) {
                let mins_secs = val * 60.0;
                total_secs = Some(total_secs.unwrap_or(0.0) + mins_secs);
                i = u + consumed;
                continue;
            }

            // Second units (ZH / EN)
            if let Some(consumed) = match_unit(
                rest,
                &[
                    ("秒钟", false),
                    ("秒", false),
                    ("seconds", true),
                    ("second", true),
                    ("secs", true),
                    ("sec", true),
                    ("s", true),
                ],
            ) {
                total_secs = Some(total_secs.unwrap_or(0.0) + val);
                i = u + consumed;
                continue;
            }
        } else {
            let ch = lower[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
    }

    if let Some(secs) = total_secs
        && (1.0..=3600.0).contains(&secs)
    {
        return Some((secs * (MICROS_PER_SEC as f64)).round() as Micros);
    }

    // 2. Check simple Chinese numerals before 分钟 / 秒 (e.g. "一分钟", "十五秒").
    for (word, n) in ZH_NUMERALS {
        let min_pat = format!("{word}分钟");
        if lower.contains(&min_pat) {
            return Some((n as Micros) * 60 * MICROS_PER_SEC);
        }
        let sec_pat = format!("{word}秒");
        if lower.contains(&sec_pat) {
            return Some((n as Micros) * MICROS_PER_SEC);
        }
    }

    None
}

/// Checks if `rest` starts with one of the candidate units; when `ascii_boundary` is true,
/// requires the character immediately after the unit not to be an ASCII letter.
fn match_unit(rest: &str, units: &[(&str, bool)]) -> Option<usize> {
    for &(unit, ascii_boundary) in units {
        if let Some(after) = rest.strip_prefix(unit) {
            if ascii_boundary && after.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                continue;
            }
            return Some(unit.len());
        }
    }
    None
}

fn parse_speed(lower: &str) -> Option<f64> {
    if has_any(
        lower,
        &[
            "slow motion",
            "slow-mo",
            "slowmo",
            "half speed",
            "half as fast",
            "慢动作",
            "慢放",
            "半速",
        ],
    ) {
        return Some(0.5);
    }
    if has_any(
        lower,
        &[
            "double speed",
            "twice as fast",
            "两倍速",
            "二倍速",
            "双倍速",
            "两倍速度",
        ],
    ) {
        return Some(2.0);
    }
    if has_any(
        lower,
        &["normal speed", "real time", "realtime", "原速", "正常速度"],
    ) {
        return Some(1.0);
    }

    let has_speed_context = has_any(
        lower,
        &[
            "speed",
            "faster",
            "slower",
            "fast",
            "slow",
            "sped",
            "timelapse",
            "time lapse",
            "playback",
            "速度",
            "倍速",
            "加速",
            "减速",
            "播放",
        ],
    );

    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let left_ok = lower[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
            let num_start = i;
            let mut saw_dot = false;
            while i < bytes.len() {
                if bytes[i].is_ascii_digit() {
                    i += 1;
                } else if bytes[i] == b'.' && !saw_dot && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                    saw_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if !left_ok {
                continue;
            }
            let Ok(val) = lower[num_start..i].parse::<f64>() else {
                continue;
            };
            let mut u = i;
            while u < bytes.len() && bytes[u].is_ascii_whitespace() {
                u += 1;
            }
            let rest = &lower[u..];

            // `2x`, `0.5x`, `2×` — ensure next char is NOT an ASCII alphanumeric (avoids `4x5`, `16x9`).
            if let Some(after) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('×'))
                && after.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric())
            {
                return Some(val.clamp(Clip::MIN_SPEED, Clip::MAX_SPEED));
            }

            // `2倍速` / `0.5倍`
            if rest.starts_with("倍速") || rest.starts_with('倍') {
                return Some(val.clamp(Clip::MIN_SPEED, Clip::MAX_SPEED));
            }

            // `200%` or `2 times` (when speed context is present)
            if has_speed_context {
                if rest.starts_with('%') {
                    return Some((val / 100.0).clamp(Clip::MIN_SPEED, Clip::MAX_SPEED));
                }
                if let Some(after) = rest.strip_prefix("times")
                    && after.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric())
                {
                    return Some(val.clamp(Clip::MIN_SPEED, Clip::MAX_SPEED));
                }
            }
        } else {
            let ch = lower[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
    }

    None
}

fn parse_pace(lower: &str) -> Pace {
    // Strip "slow motion" / "slow-mo" / "slowmo" / "twice as fast" so speed words don't confuse pace.
    let cleaned = lower
        .replace("slow motion", " ")
        .replace("slow-mo", " ")
        .replace("slowmo", " ")
        .replace("twice as fast", " ")
        .replace("half as fast", " ");

    let is_calm = has_any(
        &cleaned,
        &[
            "calm",
            "relaxed",
            "relaxing",
            "chill",
            "gentle",
            "peaceful",
            "舒缓",
            "慢节奏",
            "轻柔",
            "平缓",
            "温柔",
            "慢剪",
        ],
    ) || has_word(&cleaned, "slow");

    let is_fast = has_any(
        &cleaned,
        &[
            "snappy",
            "punchy",
            "energetic",
            "upbeat",
            "rapid",
            "快节奏",
            "快剪",
            "动感",
            "紧凑",
            "快速",
        ],
    ) || has_word(&cleaned, "fast")
        || has_word(&cleaned, "quick");

    if is_calm && !is_fast {
        Pace::Calm
    } else if is_fast {
        Pace::Fast
    } else {
        Pace::Unchanged
    }
}

fn parse_look(lower: &str) -> Option<String> {
    if has_any(
        lower,
        &[
            "no look",
            "without look",
            "remove look",
            "original color",
            "original colour",
            "原色",
            "无滤镜",
            "不要滤镜",
            "不调色",
            "去掉滤镜",
            "还原色彩",
        ],
    ) || has_word(lower, "none")
    {
        return Some("none".to_string());
    }

    // Specific multi-word / Chinese names first, then concise aliases.
    let rules: [(&str, &[&str], &[&str]); 8] = [
        (
            "Warm film",
            &[
                "warm film",
                "warm_film",
                "暖色胶片",
                "暖胶片",
                "暖色调",
                "暖色",
            ],
            &["warm"],
        ),
        (
            "Golden hour",
            &[
                "golden hour",
                "golden_hour",
                "黄金时刻",
                "金色时刻",
                "落日",
                "日落",
            ],
            &["golden", "sunset"],
        ),
        (
            "Film print",
            &["film print", "film_print", "胶片冲印", "冲印", "电影胶片"],
            &["kodak"],
        ),
        (
            "Teal and orange",
            &[
                "teal and orange",
                "teal & orange",
                "teal_and_orange",
                "teal orange",
                "青橙",
            ],
            &["teal"],
        ),
        ("Pastel", &["粉彩", "马卡龙"], &["pastel"]),
        (
            "Bleach bypass",
            &["bleach bypass", "bleach_bypass", "漂白旁路", "留银"],
            &["bleach"],
        ),
        (
            "Mono",
            &[
                "black and white",
                "black & white",
                "b&w",
                "monochrome",
                "黑白",
                "单色",
            ],
            &["mono", "bw"],
        ),
        (
            "Cool night",
            &["cool night", "cool_night", "冷夜", "冷色调", "夜景冷"],
            &[],
        ),
    ];

    for (canonical, substrings, words) in rules {
        if has_any(lower, substrings) || words.iter().any(|w| has_word(lower, w)) {
            return Some(canonical.to_string());
        }
    }

    None
}

fn parse_music(lower: &str) -> MusicPref {
    if has_any(
        lower,
        &[
            "no music",
            "without music",
            "remove music",
            "mute music",
            "drop music",
            "music off",
            "no song",
            "no soundtrack",
            "无音乐",
            "不要音乐",
            "不加音乐",
            "不要配乐",
            "无配乐",
            "去掉音乐",
            "关闭音乐",
        ],
    ) {
        return MusicPref::Off;
    }

    if has_any(
        lower,
        &[
            "add music",
            "with music",
            "put music",
            "use music",
            "background music",
            "soundtrack",
            "加音乐",
            "加上音乐",
            "配乐",
            "背景音乐",
            "配个音乐",
            "卡点",
            "踩点",
        ],
    ) || has_word(lower, "bgm")
    {
        return MusicPref::Add;
    }

    MusicPref::Unchanged
}

fn parse_shots(lower: &str) -> Option<usize> {
    // 1. Numeric `<N> (+)? (adj)? (shots|clips|cuts|scenes|videos|个镜头|镜头|段素材|...)`
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if let Ok(n) = lower[start..i].parse::<usize>()
                && (1..=200).contains(&n)
                && matches_shot_suffix(&lower[i..])
            {
                return Some(n);
            }
        } else {
            let ch = lower[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
    }

    // 2. English number words ("ten shots", "twenty-four shots", "twelve cuts").
    //    Compound hyphenated forms come before single words so "twenty-four" beats "four".
    const EN_NUMS: [(&str, usize); 15] = [
        ("twenty-four", 24),
        ("twenty", 20),
        ("thirty", 30),
        ("fifteen", 15),
        ("twelve", 12),
        ("eleven", 11),
        ("three", 3),
        ("seven", 7),
        ("eight", 8),
        ("four", 4),
        ("five", 5),
        ("nine", 9),
        ("two", 2),
        ("six", 6),
        ("ten", 10),
    ];
    for (word, n) in EN_NUMS {
        let mut off = 0;
        while let Some(pos) = lower[off..].find(word) {
            let abs = off + pos;
            let end = abs + word.len();
            let left_ok = lower[..abs]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '-');
            if left_ok && matches_shot_suffix(&lower[end..]) {
                return Some(n);
            }
            off = end;
        }
    }

    // 3. Chinese numerals ("十个镜头", "十二个片段").
    for (word, n) in ZH_NUMERALS {
        let mut off = 0;
        while let Some(pos) = lower[off..].find(word) {
            let abs = off + pos;
            let end = abs + word.len();
            if matches_shot_suffix(&lower[end..]) {
                return Some(n);
            }
            off = end;
        }
    }

    None
}

fn matches_shot_suffix(raw: &str) -> bool {
    let mut s = raw.trim_start();
    if let Some(after_plus) = s.strip_prefix('+') {
        s = after_plus.trim_start();
    }

    // Optional Chinese classifiers before shot noun.
    for clf in ["个", "段", "条", "组"] {
        if let Some(after) = s.strip_prefix(clf) {
            let after = after.trim_start();
            if ["镜头", "片段", "画面", "素材", "场景"]
                .iter()
                .any(|noun| after.starts_with(noun))
            {
                return true;
            }
        }
    }
    if ["镜头", "片段", "画面", "素材", "场景"]
        .iter()
        .any(|noun| s.starts_with(noun))
    {
        return true;
    }

    // Optional English adjectives before shot noun.
    for adj in [
        "different ",
        "unique ",
        "separate ",
        "short ",
        "quick ",
        "fast ",
    ] {
        if let Some(after) = s.strip_prefix(adj) {
            s = after.trim_start();
            break;
        }
    }

    for noun in ["shots", "shot", "clips", "clip", "cuts", "cut", "scenes", "videos"] {
        if let Some(after) = s.strip_prefix(noun)
            && after.chars().next().is_none_or(|c| !c.is_ascii_alphabetic())
        {
            return true;
        }
    }

    false
}

fn parse_every_clip(lower: &str) -> bool {
    has_any(
        lower,
        &[
            "every clip",
            "every video",
            "every shot",
            "every file",
            "every single clip",
            "every single video",
            "each clip",
            "each video",
            "each shot",
            "all clips",
            "all the clips",
            "all of the clips",
            "all my clips",
            "all videos",
            "all the videos",
            "all of the videos",
            "all my videos",
            "all shots",
            "all footage",
            "all the footage",
            "all media",
            "all the media",
            "所有素材",
            "全部素材",
            "所有视频",
            "全部视频",
            "每个素材",
            "每个视频",
            "每个镜头",
            "全部片段",
            "所有片段",
            "都用上",
            "全部用上",
        ],
    )
}

fn apply_named_assets(recipe: &mut LocalRecipe, lower: &str, assets: &[MediaAsset]) {
    if assets.is_empty() {
        return;
    }

    // Mask non-asset music/title/look phrases so words like "不要音乐", "without music",
    // "without title", or "use the warm look" do not pollute asset keep/remove detection.
    const NON_ASSET_PHRASES: [&str; 38] = [
        "without music",
        "no music",
        "remove music",
        "mute music",
        "drop music",
        "music off",
        "no soundtrack",
        "no song",
        "不要音乐",
        "无音乐",
        "不加音乐",
        "不要配乐",
        "无配乐",
        "去掉音乐",
        "关闭音乐",
        "without a title",
        "without title",
        "remove the title",
        "take out the title",
        "without text",
        "不要标题",
        "不加标题",
        "去掉标题",
        "不要文字",
        "without look",
        "remove look",
        "不要滤镜",
        "去掉滤镜",
        "use the warm",
        "using the warm",
        "use the golden",
        "using the golden",
        "use the film",
        "using the film",
        "use the teal",
        "using the teal",
        "use the mono",
        "using the mono",
    ];
    let mut masked = lower.to_string();
    for phrase in NON_ASSET_PHRASES {
        if masked.contains(phrase) {
            masked = masked.replace(phrase, " ");
        }
    }

    // Split into independent clauses so "不要音乐，只用 1607" and "only use clip1, remove clip2"
    // evaluate keep/remove intent locally around each mentioned asset.
    let clauses = split_clauses(&masked);

    const ONLY_WORDS: [&str; 12] = [
        "only",
        "just ",
        "nothing else",
        "nothing but",
        "solely",
        "keep ",
        "use the ",
        "using the ",
        "只用",
        "仅用",
        "只要",
        "只保留",
    ];
    const REMOVE_WORDS: [&str; 13] = [
        "remove",
        "take out",
        "without",
        "delete",
        "drop",
        "get rid",
        "cut out",
        "exclude",
        "去掉",
        "删除",
        "不要",
        "排除",
        "剔除",
    ];

    for clause in clauses {
        let matched: Vec<&MediaAsset> = assets
            .iter()
            .filter(|asset| asset_mentioned(&clause, asset))
            .collect();
        if matched.is_empty() {
            continue;
        }
        let only = has_any(&clause, &ONLY_WORDS);
        let remove = has_any(&clause, &REMOVE_WORDS);
        if remove && !only {
            for a in matched {
                recipe.take_out.insert(a.id.clone());
            }
        } else if only && !remove {
            for a in matched {
                recipe.keep_only.insert(a.id.clone());
            }
        }
    }

    // If the same asset was matched by both keep and remove clauses, `take_out` wins.
    if !recipe.take_out.is_empty() {
        recipe
            .keep_only
            .retain(|id| !recipe.take_out.contains(id));
    }
}

fn split_clauses(text: &str) -> Vec<String> {
    let normalized = text
        .replace(['，', ';', '；'], ",")
        .replace("但是", ",")
        .replace('但', ",")
        .replace(" and ", ",")
        .replace(" but ", ",");
    normalized
        .split(',')
        .map(str::to_string)
        .filter(|c| !c.trim().is_empty())
        .collect()
}

fn asset_mentioned(lower: &str, asset: &MediaAsset) -> bool {
    let name = asset.name.to_lowercase();
    let bare = name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(name.as_str());

    if bare.len() >= 3 && has_word(lower, bare) {
        return true;
    }

    // Match standalone >= 3-digit numbers inside asset names (e.g. "1607" for "IMG_1607.mov").
    let mut digits = String::new();
    for ch in bare.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            if digits.len() >= 3 && has_word(lower, &digits) {
                return true;
            }
            digits.clear();
        }
    }

    false
}

const ZH_NUMERALS: [(&str, usize); 19] = [
    ("二十五", 25),
    ("三十", 30),
    ("二十", 20),
    ("十八", 18),
    ("十六", 16),
    ("十五", 15),
    ("十二", 12),
    ("十一", 11),
    ("十", 10),
    ("九", 9),
    ("八", 8),
    ("七", 7),
    ("六", 6),
    ("五", 5),
    ("四", 4),
    ("三", 3),
    ("两", 2),
    ("二", 2),
    ("一", 1),
];
