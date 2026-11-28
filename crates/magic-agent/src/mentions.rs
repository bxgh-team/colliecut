//! `@` pointer mention parsing, timeline timestamp extraction, and editor prompt construction
//! adapted from Editroom's `MagicAgent` & `MagicMentions`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{AssetId, Clip, ClipId, ClipKind, MarkerId, MarkerTint, Project, TrackId};

/// Editor pointer snapshot captured when the user submits a Magic prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MagicPointers {
    pub playhead_us: Micros,
    pub selected_clips: Vec<ClipId>,
    pub in_out: Option<(Micros, Micros)>,
}

/// Resolved `@` reference found inside a user's Magic request.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Mention {
    Playhead,
    Selected,
    InOut,
    Media(AssetId),
    Clip(ClipId),
    Marker(MarkerId),
}

/// Disambiguated label for a clip on the timeline (used by `@clip:<name>`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClipLabel {
    pub id: ClipId,
    pub name: String,
    pub kind: ClipKind,
    pub track: String,
    pub start_us: Micros,
}

/// Disambiguated label for a marker on the timeline (used by `@marker:<name>` or `@<name>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerLabel {
    pub id: MarkerId,
    pub name: String,
    pub time_us: Micros,
    pub tint: MarkerTint,
}

/// A timestamp parsed from user text (e.g. `0:12`, `00:00:05:12`, `5s`).
#[derive(Debug, Clone, PartialEq)]
pub struct TypedTime {
    pub start_byte: usize,
    pub end_byte: usize,
    pub text: String,
    pub seconds: f64,
    /// `true` for unit-only expressions like `5s` / `5秒`, which only become timeline positions
    /// when paired inside a span (`from 5s to 10s`).
    pub unit_only: bool,
}

/// A `[start_s, end_s]` timeline span parsed from user text (e.g. `from 0:02 to 0:05`).
#[derive(Debug, Clone, PartialEq)]
pub struct TimeSpan {
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
}

fn track_label(project: &Project, track_id: &TrackId) -> String {
    if let Some(i) = project.video_tracks.iter().position(|t| &t.id == track_id) {
        return format!("V{}", i + 1);
    }
    if let Some(i) = project.audio_tracks.iter().position(|t| &t.id == track_id) {
        return format!("A{}", i + 1);
    }
    "V1".to_string()
}

fn track_sort_order(project: &Project, track_id: &TrackId) -> usize {
    if let Some(i) = project.video_tracks.iter().position(|t| &t.id == track_id) {
        return project.video_tracks.len().saturating_sub(i);
    }
    project.video_tracks.len()
        + 1
        + project
            .audio_tracks
            .iter()
            .position(|t| &t.id == track_id)
            .unwrap_or(0)
}

fn marker_tint_title(tint: MarkerTint) -> &'static str {
    match tint {
        MarkerTint::White => "White",
        MarkerTint::Yellow => "Yellow",
        MarkerTint::Green => "Green",
        MarkerTint::Blue => "Blue",
        MarkerTint::Purple => "Purple",
        MarkerTint::Red => "Red",
    }
}

/// Returns disambiguated timeline clip labels (`name`, `name·2`, ...), excluding linked audio
/// partners of video clips.
pub fn clip_labels(project: &Project) -> Vec<ClipLabel> {
    let video_links: HashSet<_> = project
        .clips
        .iter()
        .filter(|c| c.kind != ClipKind::Audio)
        .filter_map(|c| c.link_id.as_ref())
        .collect();

    let mut clips: Vec<&Clip> = project
        .clips
        .iter()
        .filter(|c| {
            !(c.kind == ClipKind::Audio
                && c.link_id.as_ref().is_some_and(|l| video_links.contains(l)))
        })
        .collect();
    clips.sort_by_key(|c| (c.start_us, track_sort_order(project, &c.track_id)));

    let mut seen: HashMap<String, usize> = HashMap::new();
    clips
        .into_iter()
        .map(|c| {
            let raw = project.clip_name(c);
            let trimmed = raw.trim();
            let base = if c.kind == ClipKind::Text && trimmed.chars().count() > 24 {
                let prefix: String = trimmed.chars().take(22).collect();
                format!("{}…", prefix.trim_end())
            } else {
                trimmed.to_string()
            };
            let key = base.to_lowercase();
            let count = seen.entry(key).or_insert(0);
            *count += 1;
            let name = if *count == 1 {
                base
            } else {
                format!("{base}·{count}")
            };
            ClipLabel {
                id: c.id.clone(),
                name,
                kind: c.kind,
                track: track_label(project, &c.track_id),
                start_us: c.start_us,
            }
        })
        .collect()
}

/// Returns disambiguated timeline marker labels sorted chronologically.
pub fn marker_labels(project: &Project) -> Vec<MarkerLabel> {
    let mut markers: Vec<_> = project.markers.iter().collect();
    markers.sort_by_key(|m| m.time_us);

    let mut seen: HashMap<String, usize> = HashMap::new();
    markers
        .into_iter()
        .map(|m| {
            let own = m.name.trim();
            let base = if own.is_empty() {
                format!("{} marker", marker_tint_title(m.tint))
            } else {
                own.to_string()
            };
            let key = base.to_lowercase();
            let count = seen.entry(key).or_insert(0);
            *count += 1;
            let name = if *count == 1 {
                base
            } else {
                format!("{base}·{count}")
            };
            MarkerLabel {
                id: m.id.clone(),
                name,
                time_us: m.time_us,
                tint: m.tint,
            }
        })
        .collect()
}

/// Matches `needle` at the start of `haystack` case-insensitively (UTF-8 safe) and returns the
/// exact byte length consumed in `haystack`.
fn match_prefix_ci(haystack: &str, needle: &str) -> Option<usize> {
    let mut h_chars = haystack.char_indices();
    for n_ch in needle.chars() {
        let (_, h_ch) = h_chars.next()?;
        if !chars_eq_ci(h_ch, n_ch) {
            return None;
        }
    }
    Some(
        h_chars
            .next()
            .map(|(idx, _)| idx)
            .unwrap_or(haystack.len()),
    )
}

fn chars_eq_ci(a: char, b: char) -> bool {
    if a == b {
        return true;
    }
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(&b);
    }
    a.to_lowercase().eq(b.to_lowercase())
}

fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn file_stem(name: &str) -> Option<&str> {
    let stem = Path::new(name).file_stem()?.to_str()?;
    if stem.is_empty() || stem == name {
        None
    } else {
        Some(stem)
    }
}

/// Resolves `@playhead`, `@selected`, `@in-out` (plus Chinese aliases `@播放头`, `@选中`,
/// `@入出点`), `@<asset_name>` (full filename or stem), `@media:<name>`, `@clip:<name>`,
/// and `@marker:<name>` (or bare `@<marker>`) inside `request`.
pub fn parse_mentions(request: &str, project: &Project) -> Vec<Mention> {
    if !request.contains('@') {
        return Vec::new();
    }

    let clips = clip_labels(project);
    let markers = marker_labels(project);

    let mut base_candidates: Vec<(String, Mention)> = vec![
        ("playhead".to_string(), Mention::Playhead),
        ("selected".to_string(), Mention::Selected),
        ("in-out".to_string(), Mention::InOut),
        ("播放头".to_string(), Mention::Playhead),
        ("选中".to_string(), Mention::Selected),
        ("入出点".to_string(), Mention::InOut),
    ];

    let mut media_candidates: Vec<(String, Mention)> = Vec::new();
    for asset in &project.assets {
        if asset.name.trim().is_empty() {
            continue;
        }
        media_candidates.push((asset.name.clone(), Mention::Media(asset.id.clone())));
        if let Some(stem) = file_stem(&asset.name) {
            media_candidates.push((stem.to_string(), Mention::Media(asset.id.clone())));
        }
    }
    base_candidates.extend(media_candidates.iter().cloned());

    let mut marker_candidates: Vec<(String, Mention)> = markers
        .iter()
        .map(|m| (m.name.clone(), Mention::Marker(m.id.clone())))
        .collect();

    let mut clip_candidates: Vec<(String, Mention)> = clips
        .iter()
        .map(|c| (c.name.clone(), Mention::Clip(c.id.clone())))
        .collect();

    // Sort longest candidate first (preserving earlier priority on ties so media wins over marker).
    let sort_longest = |list: &mut Vec<(String, Mention)>| {
        let mut indexed: Vec<(usize, (String, Mention))> =
            list.drain(..).enumerate().collect();
        indexed.sort_by(|(ia, (na, _)), (ib, (nb, _))| {
            nb.chars().count().cmp(&na.chars().count()).then(ia.cmp(ib))
        });
        *list = indexed.into_iter().map(|(_, item)| item).collect();
    };

    let mut all_candidates = base_candidates;
    all_candidates.extend(marker_candidates.iter().cloned());
    sort_longest(&mut all_candidates);
    sort_longest(&mut media_candidates);
    sort_longest(&mut marker_candidates);
    sort_longest(&mut clip_candidates);

    let mut out = Vec::new();
    let mut seen: HashSet<Mention> = HashSet::new();
    let mut cursor = 0usize;

    while cursor < request.len() {
        let Some(rel_at) = request[cursor..].find('@') else {
            break;
        };
        let at_idx = cursor + rel_at;
        cursor = at_idx + 1;

        // Ignore `@` inside an email address or identifier (e.g. `me@example.com`).
        if let Some(prev_ch) = request[..at_idx].chars().next_back()
            && is_ascii_word_char(prev_ch)
        {
            continue;
        }

        let after_at = &request[cursor..];
        let (pool, prefix_len): (&[(String, Mention)], usize) =
            if let Some(len) = match_prefix_ci(after_at, "marker:") {
                (&marker_candidates, len)
            } else if let Some(len) = match_prefix_ci(after_at, "media:") {
                (&media_candidates, len)
            } else if let Some(len) = match_prefix_ci(after_at, "clip:") {
                (&clip_candidates, len)
            } else {
                (&all_candidates, 0)
            };

        let search_slice = &request[cursor + prefix_len..];
        for (candidate_name, mention) in pool {
            let Some(matched_bytes) = match_prefix_ci(search_slice, candidate_name) else {
                continue;
            };
            // Word-boundary check for ASCII word endings so `@intro` doesn't match `@introduction`,
            // while CJK mentions like `@播放头加标题` still match cleanly without spaces.
            let ends_ascii_word = candidate_name
                .chars()
                .next_back()
                .is_some_and(is_ascii_word_char);
            if ends_ascii_word
                && let Some(next_ch) = search_slice[matched_bytes..].chars().next()
                && is_ascii_word_char(next_ch)
            {
                continue;
            }

            if seen.insert(mention.clone()) {
                out.push(mention.clone());
            }
            cursor = cursor + prefix_len + matched_bytes;
            break;
        }
    }

    out
}

/// Parses clock timestamps (`hh:mm:ss:ff`, `h:mm:ss(.f)`, `m:ss(.f)`) and unit timestamps
/// (`5s`, `5.5 sec`, `5 seconds`, `5秒`) from user text.
pub fn parse_times(request: &str, fps: FrameRate) -> Vec<TypedTime> {
    let fps_val = if fps.num > 0 && fps.den > 0 {
        (f64::from(fps.num) / f64::from(fps.den)).max(1.0)
    } else {
        30.0
    };

    let bytes = request.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += request[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        // Must not be preceded by digit, colon, or dot.
        if i > 0 && matches!(bytes[i - 1], b'0'..=b'9' | b':' | b'.') {
            i += 1;
            continue;
        }

        if let Some((end, seconds, unit_only)) = try_parse_time_at(request, i, fps_val) {
            out.push(TypedTime {
                start_byte: i,
                end_byte: end,
                text: request[i..end].to_string(),
                seconds,
                unit_only,
            });
            i = end;
        } else {
            i += 1;
        }
    }

    out
}

fn try_parse_time_at(text: &str, start: usize, fps: f64) -> Option<(usize, f64, bool)> {
    let slice = &text[start..];
    let bytes = slice.as_bytes();

    // Parse leading integer digits.
    let d1_end = take_digits(bytes, 0);
    if d1_end == 0 {
        return None;
    }

    // 1. Colon-separated clock formats: hh:mm:ss:ff, h:mm:ss(.f), m:ss(.f)
    if d1_end < bytes.len() && bytes[d1_end] == b':' {
        let p2_start = d1_end + 1;
        let d2_end = take_digits(bytes, p2_start);
        if d2_end - p2_start == 2 {
            // Check for third component (:ss)
            if d2_end < bytes.len() && bytes[d2_end] == b':' {
                let p3_start = d2_end + 1;
                let d3_end = take_digits(bytes, p3_start);
                if d3_end - p3_start == 2 {
                    // Check for 4th component (:ff or ;ff)
                    if d3_end < bytes.len() && matches!(bytes[d3_end], b':' | b';') {
                        let p4_start = d3_end + 1;
                        let d4_end = take_digits(bytes, p4_start);
                        if d4_end - p4_start == 2
                            && !followed_by_digit_or_colon(bytes, d4_end)
                            && d1_end <= 2
                        {
                            let h: f64 = slice[..d1_end].parse().ok()?;
                            let m: f64 = slice[p2_start..d2_end].parse().ok()?;
                            let s: f64 = slice[p3_start..d3_end].parse().ok()?;
                            let f: f64 = slice[p4_start..d4_end].parse().ok()?;
                            return Some((start + d4_end, h * 3600.0 + m * 60.0 + s + f / fps, false));
                        }
                    }

                    // h:mm:ss(.frac)
                    let s_end = take_optional_frac(bytes, d3_end);
                    if !followed_by_digit_or_colon(bytes, s_end) && d1_end <= 2 {
                        let h: f64 = slice[..d1_end].parse().ok()?;
                        let m: f64 = slice[p2_start..d2_end].parse().ok()?;
                        let s: f64 = slice[p3_start..s_end].parse().ok()?;
                        return Some((start + s_end, h * 3600.0 + m * 60.0 + s, false));
                    }
                }
            }

            // m:ss(.frac)
            let s_end = take_optional_frac(bytes, d2_end);
            if !followed_by_digit_or_colon(bytes, s_end) && d1_end <= 3 {
                let m: f64 = slice[..d1_end].parse().ok()?;
                let s: f64 = slice[p2_start..s_end].parse().ok()?;
                return Some((start + s_end, m * 60.0 + s, false));
            }
        }
    }

    // 2. Unit-only formats: 5s, 5.5 sec, 5 seconds, 5秒
    let num_end = take_optional_frac(bytes, d1_end);
    let mut unit_start = num_end;
    while unit_start < bytes.len() && bytes[unit_start] == b' ' {
        unit_start += 1;
    }
    let unit_slice = &slice[unit_start..];
    for unit in ["seconds", "second", "secs", "sec", "s", "秒"] {
        if let Some(unit_len) = match_prefix_ci(unit_slice, unit) {
            let end = unit_start + unit_len;
            let ascii_unit = unit.is_ascii();
            if ascii_unit
                && let Some(next_ch) = slice[end..].chars().next()
                && is_ascii_word_char(next_ch)
            {
                continue;
            }
            let val: f64 = slice[..num_end].parse().ok()?;
            return Some((start + end, val, true));
        }
    }

    None
}

fn take_digits(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    pos
}

fn take_optional_frac(bytes: &[u8], pos: usize) -> usize {
    if pos + 1 < bytes.len() && bytes[pos] == b'.' && bytes[pos + 1].is_ascii_digit() {
        take_digits(bytes, pos + 1)
    } else {
        pos
    }
}

fn followed_by_digit_or_colon(bytes: &[u8], pos: usize) -> bool {
    pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b':')
}

/// Extracts the first timeline span (e.g. `from 0:02 to 0:05`, `between 5s and 12s`, `从5秒到10秒`).
pub fn parse_time_span(request: &str, fps: FrameRate) -> Option<TimeSpan> {
    let found = parse_times(request, fps);
    for pair in found.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        if b.start_byte < a.end_byte || b.seconds <= a.seconds {
            continue;
        }
        let gap = request[a.end_byte..b.start_byte].trim().to_lowercase();
        let valid_gap = matches!(
            gap.as_str(),
            "and" | "to" | "-" | "–" | "—" | "~" | "through" | "until" | "till" | "到" | "至"
        );
        if !valid_gap {
            continue;
        }
        let before = &request[..a.start_byte];
        let before_lower = before.to_lowercase();
        let intro_bytes = if before_lower.ends_with("between ") {
            Some("between ".len())
        } else if before_lower.ends_with("from ") {
            Some("from ".len())
        } else if before.ends_with('从') {
            Some('从'.len_utf8())
        } else if before.ends_with("从 ") {
            Some("从 ".len())
        } else {
            None
        };

        if intro_bytes.is_some() || (!a.unit_only && !b.unit_only) {
            let span_start = a.start_byte.saturating_sub(intro_bytes.unwrap_or(0));
            return Some(TimeSpan {
                start_s: a.seconds,
                end_s: b.seconds,
                text: request[span_start..b.end_byte].to_string(),
            });
        }
    }
    None
}

fn fmt_secs(us: Micros) -> String {
    format!("{:.2}s", (us as f64) / (MICROS_PER_SEC as f64))
}

fn fmt_clip_desc(project: &Project, clip: &Clip) -> String {
    format!(
        "\"{}\" on {} {}-{} (clip_id {})",
        project.clip_name(clip),
        track_label(project, &clip.track_id),
        fmt_secs(clip.start_us),
        fmt_secs(clip.end_us()),
        clip.id.as_str()
    )
}

/// Builds the concise CollieCut editor system prompt adapted from Editroom's `MagicAgent.brief`.
pub fn build_editor_system_prompt(lang_is_zh: bool, include_vision_tools: bool) -> String {
    if lang_is_zh {
        let vision_step = if include_vision_tools {
            "2. 优先信任 `list_media` 已保存的 `notes` 或用 `search_media` 检索素材；对尚未记录笔记的视频/照片调用 `look_at_media` 查看带时间戳的接触表，并立即用 `note_media` 写入 2~3 行简洁画面笔记以便后续复用。"
        } else {
            "2. 当前处于纯文本模式（视觉看图工具已禁用）：不要尝试查看图片，请结合 `list_media` 中已有的 `notes`、`search_media` 和 `analyze_media` 的画质/节奏数据选片。"
        };
        let verify_step = if include_vision_tools {
            "6. 用 `get_frame` 抽查 1~2 个关键成片帧确认构图、调色和字幕无误；发现问题立刻修正。"
        } else {
            "6. 用 `get_project` 复核最终时间线结构、间隙与音量设置无误。"
        };

        format!(
            "你是 CollieCut 内置的专业视频剪辑师。只能调用提供的剪辑工具，不要中途停下来反问用户。若用户只是闲聊或提问而非剪辑指令，直接简短回答 1~2 句，不要改动时间线。\n\
所有编辑都在隔离草稿中静默执行，完成后会作为 1 次原子撤销步骤提交给用户；如果某步出错，可用 `history(action=\"undo\")` 回退。\n\
轨道规则：视频轨 V1, V2...（V1 在最底，高轨道覆盖低轨道）；音频轨 A1, A2...；带声视频自动成对联动，同轨放置会覆盖重叠区域。\n\n\
标准工作流：\n\
1. 先调用 `get_project` 和 `list_media` 掌握当前时间线与素材库。\n\
{vision_step}\n\
3. 调用 `analyze_media` 获取视频高分清晰片段或音乐 BPM/拍点/小节起始（快速粗剪也可调用 `auto_edit`）。\n\
4. 剪辑与踩点：V1 镜头首尾相连无黑场间隙；若有音乐放在 A1 从 0s 开始，按拍点或小节切镜头，将镜头原声压低至 -16..-20 dB（保留重要人声），音乐末尾 2s 淡出。\n\
5. 精修：仅在用户要求或画面明显失衡时用 `list_looks` + `set_grade` 统一色调；仅在需要时加标题与少量交叉溶解（不要每个切点都溶解）。\n\
{verify_step}\n\n\
完成后用 1~2 句简洁自然的中文总结你做了什么（以及如有素材缺失的原因），不要输出列表或内部 UUID。"
        )
    } else {
        let vision_step = if include_vision_tools {
            "2. Trust existing saved `notes` from `list_media` and use `search_media` to find shots; for un-noted video/photo assets, call `look_at_media` to inspect timestamped contact sheets and immediately save concise 2-3 line notes via `note_media`."
        } else {
            "2. Text-only mode is active (vision inspection tools are disabled): do not request images; rely on saved `notes` in `list_media`, `search_media`, and `analyze_media` quality/beat metrics."
        };
        let verify_step = if include_vision_tools {
            "6. Visually self-check 1-2 key timeline moments with `get_frame` and fix any framing, color, or title issues."
        } else {
            "6. Re-check the final timeline structure, gaps, and audio levels with `get_project`."
        };

        format!(
            "You are the skilled video editor inside CollieCut. Use only the provided editing tools, and do not stop to ask questions: nobody can answer until you finish. If the user wrote a casual question unrelated to editing, reply in 1-2 sentences without touching the timeline.\n\
All edits run silently in an isolated draft and are committed as 1 atomic Undo step when you finish; if a step goes wrong, call `history(action=\"undo\")`.\n\
Track rules: video tracks V1, V2... (V1 is bottom; higher tracks cover lower ones), audio tracks A1, A2.... Video with sound is placed as a linked pair; placing or moving over another clip on the same track overwrites what is underneath.\n\n\
Editing SOP:\n\
1. Call `get_project` and `list_media` first to understand the timeline and media library.\n\
{vision_step}\n\
3. Call `analyze_media` to locate the sharpest/steadiest moments or a song's BPM, beats, and bar starts (or use `auto_edit` when appropriate).\n\
4. Cut cleanly: place shots back-to-back on V1 with no gaps; with music on A1 from 0s, align cuts to beats/bar starts, duck clip audio to -16..-20 dB (unless dialogue matters), and fade music out over the last 2 seconds.\n\
5. Polish selectively: apply a look from `list_looks` / `set_grade` only when requested or clearly needed to unify footage; add titles or cross-dissolves sparingly (never dissolve every cut).\n\
{verify_step}\n\n\
When finished, reply in 1-2 concise plain sentences explaining what you made or changed (and anything missing). No bullet lists and no raw IDs."
        )
    }
}

/// Builds the user-turn brief injecting timeline state, editor pointers, resolved `@` mentions,
/// and any timeline timestamps/spans extracted from `request`.
pub fn build_user_brief(request: &str, project: &Project, pointers: &MagicPointers) -> String {
    let ask = request.trim();
    let visual_clips: Vec<&Clip> = project
        .clips
        .iter()
        .filter(|c| c.kind != ClipKind::Audio)
        .collect();
    let has_edit = !visual_clips.is_empty();

    let mut sections: Vec<String> = Vec::new();

    if ask.is_empty() {
        if has_edit {
            sections.push(
                "User request: (none specified) Improve the current edit on the timeline the way a skilled editor would.".to_string(),
            );
        } else {
            sections.push(
                "User request: (none specified) Build the best short video you can from the media library.".to_string(),
            );
        }
    } else {
        sections.push(format!("User request: \"{ask}\""));
    }

    let fps_f = if project.fps.den > 0 {
        f64::from(project.fps.num) / f64::from(project.fps.den)
    } else {
        30.0
    };
    if has_edit {
        sections.push(format!(
            "Current timeline: {} visual clips ({} total clips), duration {}, sequence {}x{} @ {:.2}fps, {} media assets in library. Keep what already works unless asked to rebuild.",
            visual_clips.len(),
            project.clips.len(),
            fmt_secs(project.duration_us()),
            project.width,
            project.height,
            fps_f,
            project.assets.len(),
        ));
    } else {
        sections.push(format!(
            "Current timeline: empty, sequence {}x{} @ {:.2}fps, {} media assets in library.",
            project.width,
            project.height,
            fps_f,
            project.assets.len(),
        ));
    }

    // Editor pointer context (playhead, selection, in/out)
    let mut where_lines: Vec<String> = Vec::new();
    let under_playhead: Vec<String> = project
        .clips
        .iter()
        .filter(|c| {
            c.kind != ClipKind::Audio
                && c.start_us <= pointers.playhead_us
                && pointers.playhead_us < c.end_us()
        })
        .map(|c| fmt_clip_desc(project, c))
        .collect();
    let playhead_suffix = if under_playhead.is_empty() {
        String::new()
    } else {
        format!(", over {}", under_playhead.join("; "))
    };
    where_lines.push(format!(
        "- Playhead: {}{}",
        fmt_secs(pointers.playhead_us),
        playhead_suffix
    ));

    let selected_descs: Vec<String> = pointers
        .selected_clips
        .iter()
        .filter_map(|id| project.clip(id))
        .map(|c| fmt_clip_desc(project, c))
        .collect();
    if selected_descs.is_empty() {
        where_lines.push("- Selected: nothing".to_string());
    } else {
        where_lines.push(format!(
            "- Selected ({}): {}",
            selected_descs.len(),
            selected_descs.join("; ")
        ));
    }

    let range = pointers.in_out.or_else(|| project.play_range_us());
    match range {
        Some((in_us, out_us)) => where_lines.push(format!(
            "- In/Out range: {} to {}",
            fmt_secs(in_us),
            fmt_secs(out_us)
        )),
        None => where_lines.push("- In/Out range: none".to_string()),
    }

    sections.push(format!(
        "Editor state when asked:\n{}",
        where_lines.join("\n")
    ));

    // Resolved @ mentions
    let mentions = parse_mentions(ask, project);
    if !mentions.is_empty() {
        let clips = clip_labels(project);
        let markers = marker_labels(project);
        let mut resolved_lines: Vec<String> = Vec::new();

        for m in &mentions {
            match m {
                Mention::Playhead => resolved_lines.push(format!(
                    "@playhead -> playhead at {}",
                    fmt_secs(pointers.playhead_us)
                )),
                Mention::Selected => {
                    if selected_descs.is_empty() {
                        resolved_lines
                            .push("@selected -> nothing was selected; infer from request.".to_string());
                    } else {
                        resolved_lines.push(
                            "@selected -> act specifically on the selected clip(s) listed above."
                                .to_string(),
                        );
                    }
                }
                Mention::InOut => match range {
                    Some((i, o)) => resolved_lines
                        .push(format!("@in-out -> range {} to {}", fmt_secs(i), fmt_secs(o))),
                    None => resolved_lines
                        .push("@in-out -> no In/Out range was set; infer from request.".to_string()),
                },
                Mention::Media(asset_id) => {
                    if let Some(asset) = project.asset(asset_id) {
                        resolved_lines.push(format!(
                            "@{} -> library asset \"{}\" (asset_id {})",
                            asset.name,
                            asset.name,
                            asset.id.as_str()
                        ));
                    }
                }
                Mention::Clip(clip_id) => {
                    if let Some(clip) = project.clip(clip_id) {
                        let label = clips
                            .iter()
                            .find(|l| &l.id == clip_id)
                            .map(|l| l.name.as_str())
                            .unwrap_or("clip");
                        resolved_lines
                            .push(format!("@clip:{label} -> {}", fmt_clip_desc(project, clip)));
                    }
                }
                Mention::Marker(marker_id) => {
                    if let Some(mark) = markers.iter().find(|l| &l.id == marker_id) {
                        resolved_lines.push(format!(
                            "@marker:{} -> marker \"{}\" at {} (marker_id {})",
                            mark.name,
                            mark.name,
                            fmt_secs(mark.time_us),
                            mark.id.as_str()
                        ));
                    }
                }
            }
        }

        if !resolved_lines.is_empty() {
            sections.push(format!(
                "Resolved @ pointers (act strictly on these targets):\n{}",
                resolved_lines.join("\n")
            ));
        }
    }

    // Extracted timeline spans & explicit clock times
    let mut time_notes: Vec<String> = Vec::new();
    let span = parse_time_span(ask, project.fps);
    if let Some(ref sp) = span {
        time_notes.push(format!(
            "\"{}\" -> {:.2}s to {:.2}s on the timeline",
            sp.text, sp.start_s, sp.end_s
        ));
    }
    for typed in parse_times(ask, project.fps) {
        if typed.unit_only {
            continue;
        }
        if let Some(ref sp) = span
            && sp.text.contains(&typed.text)
        {
            continue;
        }
        time_notes.push(format!("\"{}\" -> {:.2}s", typed.text, typed.seconds));
    }
    if !time_notes.is_empty() {
        sections.push(format!("Times mentioned: {}", time_notes.join("; ")));
    }

    sections.push(
        "Use playhead, selection, and In/Out only when referenced via `@` or pointing words (\"here\", \"this clip\", \"这里\", \"当前片段\"); otherwise apply to the whole edit.".to_string(),
    );

    sections.join("\n\n")
}
