//! Forced lyric-to-audio alignment using local ASR word timestamps + global character DP.
//!
//! Takes a plain-text lyric sheet (without timestamps) and a [`Transcript`] produced by
//! WhisperKit / whisper.cpp, aligns every lyric line monotonically to the sung vocal timeline,
//! and formats standard `.srt` or `.lrc` files ready for CollieCut `storyboard.json`.

use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{SpeechSpan, Transcript};
use serde::{Deserialize, Serialize};

/// One lyric/script line aligned to `[start_us, end_us]` on the audio timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignedLyricLine {
    pub index: usize,
    pub start_us: Micros,
    pub end_us: Micros,
    pub text: String,
    pub matched_chars: usize,
    pub total_chars: usize,
}

impl AlignedLyricLine {
    /// Character match ratio in `[0.0, 1.0]` indicating alignment confidence for this line.
    pub fn confidence(&self) -> f64 {
        if self.total_chars == 0 {
            1.0
        } else {
            (self.matched_chars as f64 / self.total_chars as f64).clamp(0.0, 1.0)
        }
    }

    /// Returns `true` when fewer than 35% of characters in this line anchored to ASR tokens.
    pub fn is_low_confidence(&self) -> bool {
        self.total_chars > 0 && self.confidence() < 0.35
    }
}

fn is_section_header(line: &str) -> bool {
    let t = line.trim();
    if t.starts_with('[') && t.ends_with(']') && t.len() >= 3 {
        return true;
    }
    if (t.starts_with('(') && t.ends_with(')')) || (t.starts_with('（') && t.ends_with('）')) {
        let lower = t.to_ascii_lowercase();
        if lower.contains("verse")
            || lower.contains("chorus")
            || lower.contains("bridge")
            || lower.contains("outro")
            || lower.contains("intro")
            || t.contains("间奏")
            || t.contains("前奏")
            || t.contains("尾奏")
        {
            return true;
        }
    }
    false
}

/// Strips section tags (`[Verse 1]`, `[Chorus]`, etc.), LRC prefixes, and blank lines.
pub fn parse_clean_lyric_lines(lyrics_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in lyrics_text.lines() {
        let mut line = raw.trim();
        if line.is_empty() || is_section_header(line) {
            continue;
        }
        // Strip leading [mm:ss.xx] if present
        while line.starts_with('[') {
            if let Some(close) = line.find(']') {
                let tag = &line[1..close];
                if tag.contains(':') && tag.chars().all(|c| c.is_ascii_digit() || c == ':' || c == '.') {
                    line = line[close + 1..].trim();
                    continue;
                }
            }
            break;
        }
        if !line.is_empty() && !is_section_header(line) {
            out.push(line.to_string());
        }
    }
    out
}

fn normalize_cjk_char(c: char) -> char {
    match c {
        '0' => '零', '1' => '一', '2' => '二', '3' => '三', '4' => '四',
        '5' => '五', '6' => '六', '7' => '七', '8' => '八', '9' => '九',
        '臨' => '临', '號' => '号', '個' => '个', '園' => '园', '圍' => '围',
        '牆' => '墙', '裡' => '里', '裏' => '里', '樹' => '树', '種' => '种',
        '籃' => '篮', '場' => '场', '邊' => '边', '圖' => '图', '書' => '书',
        '館' => '馆', '對' => '对', '開' => '开', '噴' => '喷', '兩' => '两',
        '總' => '总', '時' => '时', '換' => '换', '顏' => '颜', '綠' => '绿',
        '黃' => '黄', '葉' => '叶', '丟' => '丢', '堅' => '坚', '實' => '实',
        '門' => '门', '舊' => '旧', '欄' => '栏', '見' => '见', '臉' => '脸',
        '誰' => '谁', '親' => '亲', '靈' => '灵', '賣' => '卖', '錢' => '钱',
        '幾' => '几', '記' => '记', '體' => '体', '穩' => '稳', '輕' => '轻',
        '廳' => '厅', '飯' => '饭', '鈴' => '铃', '夢' => '梦', '滾' => '滚',
        '張' => '张', '燈' => '灯', '鐵' => '铁', '車' => '车', '機' => '机',
        '劇' => '剧', '帶' => '带', '聽' => '听', '說' => '说', '話' => '话',
        '風' => '风', '雲' => '云', '飛' => '飞', '遠' => '远', '還' => '还',
        '這' => '这', '麵' => '面', '塊' => '块', '頭' => '头', '歲' => '岁',
        '歡' => '欢', '樂' => '乐', '寫' => '写', '讀' => '读', '學' => '学',
        '國' => '国', '華' => '华', '東' => '东', '廣' => '广', '漢' => '汉',
        '語' => '语', '詞' => '词', '聲' => '声', '響' => '响', '靜' => '静',
        '溫' => '温', '濕' => '湿', '灑' => '洒', '滿' => '满', '過' => '过',
        '進' => '进', '連' => '连', '續' => '续', '經' => '经', '歷' => '历',
        '網' => '网', '絡' => '络', '線' => '线', '視' => '视', '頻' => '频',
        '覺' => '觉', '讓' => '让', '變' => '变', '離' => '离', '別' => '别',
        '歸' => '归', '來' => '来', '應' => '应', '該' => '该', '問' => '问',
        '題' => '题', '點' => '点', '鐘' => '钟', '萬' => '万', '億' => '亿',
        '雙' => '双', '隻' => '只', '條' => '条', '層' => '层', '處' => '处',
        '嗎' => '吗', '麼' => '么', '為' => '为', '與' => '与', '從' => '从',
        '給' => '给', '錯' => '错', '難' => '难', '願' => '愿', '愛' => '爱',
        '戀' => '恋', '淚' => '泪', '傷' => '伤', '飄' => '飘', '樓' => '楼',
        '橋' => '桥', '關' => '关', '無' => '无', '電' => '电', '腦' => '脑',
        _ => c.to_ascii_lowercase(),
    }
}

fn normalize_align_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .map(normalize_cjk_char)
        .collect()
}

/// Aligns plain-text lyrics to a word-level ASR [`Transcript`] via global character-level DP.
///
/// Tolerates singing ASR recognition errors (homophones, dropped syllables, instrumental gaps)
/// while preserving the exact user-authored lyric text.
pub fn align_lyrics_to_transcript(
    transcript: &Transcript,
    lyrics_text: &str,
    total_duration_us: Micros,
) -> Vec<AlignedLyricLine> {
    let lines = parse_clean_lyric_lines(lyrics_text);
    if lines.is_empty() {
        return Vec::new();
    }

    // Build timed character stream from ASR words
    let mut asr_chars: Vec<(char, Micros, Micros)> = Vec::new();
    for w in &transcript.words {
        if w.end_us <= w.start_us {
            continue;
        }
        let chars = normalize_align_chars(&w.text);
        if chars.is_empty() {
            continue;
        }
        let span = w.end_us - w.start_us;
        let n = chars.len() as i64;
        for (i, ch) in chars.into_iter().enumerate() {
            let cs = w.start_us + (span * i as i64) / n;
            let ce = w.start_us + (span * (i as i64 + 1)) / n;
            asr_chars.push((ch, cs, ce.max(cs + 10_000)));
        }
    }

    // Fallback: if ASR produced no words, distribute evenly across total_duration_us
    if asr_chars.is_empty() {
        let total = total_duration_us.max((lines.len() as i64) * 3 * MICROS_PER_SEC);
        let char_counts: Vec<usize> = lines
            .iter()
            .map(|l| normalize_align_chars(l).len().max(1))
            .collect();
        let sum_chars: usize = char_counts.iter().sum::<usize>().max(1);
        let mut cursor: Micros = 0;
        return lines
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                let dur = (total as f64 * (char_counts[i] as f64 / sum_chars as f64)).round() as Micros;
                let start_us = cursor;
                let end_us = (cursor + dur.max(500_000)).min(total);
                cursor = end_us;
                AlignedLyricLine {
                    index: i + 1,
                    start_us,
                    end_us: end_us.max(start_us + 200_000),
                    text,
                    matched_chars: 0,
                    total_chars: char_counts[i],
                }
            })
            .collect();
    }

    // Build flat lyric character array + per-line ranges
    let mut lyr_chars: Vec<char> = Vec::new();
    let mut line_ranges: Vec<(usize, usize)> = Vec::with_capacity(lines.len());
    for line in &lines {
        let start = lyr_chars.len();
        lyr_chars.extend(normalize_align_chars(line));
        line_ranges.push((start, lyr_chars.len()));
    }

    let n = lyr_chars.len();
    let m = asr_chars.len();

    // Global alignment DP (maximize score: match=+4, mismatch=-1, gap=-1)
    // Backpointer: 0=diag, 1=up (skip lyric char), 2=left (skip asr char)
    let cols = m + 1;
    let mut dp = vec![0i32; (n + 1) * cols];
    let mut bt = vec![0u8; (n + 1) * cols];

    for i in 1..=n {
        dp[i * cols] = -(i as i32);
        bt[i * cols] = 1;
    }
    for j in 1..=m {
        dp[j] = -(j as i32);
        bt[j] = 2;
    }

    for i in 1..=n {
        let lc = lyr_chars[i - 1];
        for j in 1..=m {
            let ac = asr_chars[j - 1].0;
            let diag = dp[(i - 1) * cols + (j - 1)] + if lc == ac { 4 } else { -1 };
            let up = dp[(i - 1) * cols + j] - 1;
            let left = dp[i * cols + (j - 1)] - 1;
            if diag >= up && diag >= left {
                dp[i * cols + j] = diag;
                bt[i * cols + j] = 0;
            } else if up >= left {
                dp[i * cols + j] = up;
                bt[i * cols + j] = 1;
            } else {
                dp[i * cols + j] = left;
                bt[i * cols + j] = 2;
            }
        }
    }

    // Backtrack: map each lyric char index -> matched ASR char index (if diagonal)
    let mut lyr_to_asr: Vec<Option<(usize, bool)>> = vec![None; n];
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        let dir = bt[i * cols + j];
        if i > 0 && j > 0 && dir == 0 {
            let exact = lyr_chars[i - 1] == asr_chars[j - 1].0;
            lyr_to_asr[i - 1] = Some((j - 1, exact));
            i -= 1;
            j -= 1;
        } else if i > 0 && (j == 0 || dir == 1) {
            i -= 1;
        } else {
            j -= 1;
        }
    }

    let audio_end = total_duration_us.max(asr_chars.last().map(|x| x.2).unwrap_or(0));

    // Convert per-line EXACT character anchors into clean monotonic [start_us, end_us],
    // ignoring mismatched DP diagonal substitutions so garbage ASR tokens never stretch or
    // shift line boundaries.
    let mut raw_bounds: Vec<(Option<Micros>, Option<Micros>, usize, usize)> =
        Vec::with_capacity(lines.len());
    for &(r_start, r_end) in &line_ranges {
        let total_chars = r_end.saturating_sub(r_start);
        let mut exact_anchors: Vec<(usize, Micros, Micros)> = Vec::new();
        for (rel_idx, slot) in lyr_to_asr[r_start..r_end].iter().enumerate() {
            if let Some((asr_idx, true)) = *slot {
                let (_, cs, ce) = asr_chars[asr_idx];
                exact_anchors.push((rel_idx, cs, ce));
            }
        }
        // Reject stray single-character outlier matches (e.g. common particle matched >4.5s away)
        if exact_anchors.len() >= 3 {
            let mut starts: Vec<Micros> = exact_anchors.iter().map(|a| a.1).collect();
            starts.sort_unstable();
            let median = starts[starts.len() / 2];
            const MAX_OUTLIER_US: Micros = 4_500_000;
            let filtered: Vec<_> = exact_anchors
                .iter()
                .copied()
                .filter(|a| (a.1 - median).abs() <= MAX_OUTLIER_US)
                .collect();
            if !filtered.is_empty() {
                exact_anchors = filtered;
            }
        }
        let exact_hits = exact_anchors.len();
        if exact_anchors.is_empty() {
            raw_bounds.push((None, None, 0, total_chars));
            continue;
        }
        // Estimate local char rate (default 280ms/char) to extrapolate unanchored leading/trailing chars
        let (first_rel, first_cs, _) = exact_anchors[0];
        let (last_rel, _, last_ce) = *exact_anchors.last().unwrap();
        let char_rate_us: Micros = if last_rel > first_rel && last_ce > first_cs {
            ((last_ce - first_cs) / (last_rel - first_rel + 1) as i64).clamp(120_000, 550_000)
        } else {
            280_000
        };
        let lead_unanchored = (first_rel as i64).min(4);
        let trail_unanchored = (total_chars.saturating_sub(last_rel + 1) as i64).min(4);
        let est_start = first_cs.saturating_sub(lead_unanchored * char_rate_us).max(0);
        let est_end = (last_ce + trail_unanchored * char_rate_us).min(audio_end);
        raw_bounds.push((Some(est_start), Some(est_end.max(est_start + 250_000)), exact_hits, total_chars));
    }

    // Fill any unmatched lines by interpolating proportionally across each unanchored run
    // between neighboring matched anchors.
    let mut out = Vec::with_capacity(lines.len());
    let mut idx = 0usize;
    while idx < lines.len() {
        let (s_opt, e_opt, matched_chars, total_chars) = raw_bounds[idx];
        let prev_end = out.last().map(|l: &AlignedLyricLine| l.end_us).unwrap_or(0);

        if s_opt.is_none() {
            // Find the full contiguous run of unanchored lines [idx..run_end)
            let mut run_end = idx + 1;
            while run_end < lines.len() && raw_bounds[run_end].0.is_none() {
                run_end += 1;
            }
            let next_start = if run_end < lines.len() {
                raw_bounds[run_end].0.unwrap_or(audio_end)
            } else {
                audio_end
            };
            let run_chars: usize = (idx..run_end)
                .map(|k| raw_bounds[k].3.max(1))
                .sum::<usize>()
                .max(1);
            let avail = next_start.saturating_sub(prev_end);
            let mut cursor = prev_end;
            for k in idx..run_end {
                let c = raw_bounds[k].3.max(1);
                let slice = if avail > 0 {
                    ((avail as f64) * (c as f64 / run_chars as f64)).round() as Micros
                } else {
                    1_500_000
                };
                let start_us = cursor.min(audio_end.saturating_sub(250_000).max(0));
                let mut end_us = (start_us + slice.max(300_000)).min(next_start.max(start_us + 250_000));
                if k + 1 < run_end && end_us > start_us + 300_000 {
                    end_us = end_us.saturating_sub(30_000);
                }
                cursor = end_us;
                out.push(AlignedLyricLine {
                    index: k + 1,
                    start_us,
                    end_us: end_us.max(start_us + 250_000),
                    text: lines[k].clone(),
                    matched_chars: 0,
                    total_chars: raw_bounds[k].3,
                });
            }
            idx = run_end;
            continue;
        }

        let mut start_us = s_opt.unwrap_or(prev_end).max(prev_end);
        let mut end_us = e_opt.unwrap_or(start_us + 2_500_000);
        if end_us <= start_us + 250_000 {
            end_us = (start_us + 2_500_000).min(audio_end.max(start_us + 500_000));
        }
        // Keep clean non-overlapping boundary with next anchored line
        if idx + 1 < lines.len()
            && let Some(ns) = raw_bounds[idx + 1].0
            && end_us > ns
            && ns > start_us + 250_000
        {
            end_us = ns.saturating_sub(40_000).max(start_us + 250_000);
        }
        start_us = start_us.min(audio_end.saturating_sub(200_000).max(0));
        end_us = end_us.max(start_us + 250_000);

        out.push(AlignedLyricLine {
            index: idx + 1,
            start_us,
            end_us,
            text: lines[idx].clone(),
            matched_chars,
            total_chars,
        });
        idx += 1;
    }
    out
}

/// Snaps aligned line start timestamps onto nearby real acoustic voice onsets from [`crate::vad`].
///
/// Works for both general speech/podcasts and isolated-vocal songs: if a VAD speech span starts
/// within `[-450ms, +350ms]` of a line's estimated `start_us` without colliding with the previous
/// line, `start_us` is refined to that acoustic onset. Returns the number of snapped lines.
pub fn snap_lines_to_vad_onsets(
    lines: &mut [AlignedLyricLine],
    speech_spans: &[SpeechSpan],
) -> usize {
    if lines.is_empty() || speech_spans.is_empty() {
        return 0;
    }
    const MAX_EARLY_US: Micros = 450_000;
    const MAX_LATE_US: Micros = 350_000;
    const MIN_LINE_DUR_US: Micros = 350_000;

    let mut snapped = 0usize;
    for i in 0..lines.len() {
        let prev_min_end = if i > 0 {
            lines[i - 1].start_us + MIN_LINE_DUR_US + 40_000
        } else {
            0
        };
        let cur_start = lines[i].start_us;
        let cur_end = lines[i].end_us;

        let mut best: Option<(Micros, Micros)> = None; // (abs_dist, candidate_start)
        for sp in speech_spans {
            let delta = sp.start_us - cur_start;
            if (-MAX_EARLY_US..=MAX_LATE_US).contains(&delta) {
                let candidate = sp.start_us.max(prev_min_end);
                if candidate + MIN_LINE_DUR_US <= cur_end {
                    let dist = (candidate - cur_start).abs();
                    if best.is_none_or(|(bd, _)| dist < bd) {
                        best = Some((dist, candidate));
                    }
                }
            }
        }
        if let Some((_, snapped_start)) = best
            && snapped_start != cur_start
        {
            if i > 0 && lines[i - 1].end_us > snapped_start {
                lines[i - 1].end_us = snapped_start.saturating_sub(40_000).max(lines[i - 1].start_us + MIN_LINE_DUR_US);
            }
            lines[i].start_us = snapped_start;
            snapped += 1;
        }
    }
    snapped
}

/// Refines aligned line end timestamps and eliminates unreadable sub-second "flash" lines caused
/// by compressed ASR word chunks (common when Whisper bundles Chinese clauses into one token).
///
/// 1. Un-squeezes consecutive lines whose combined duration is unnaturally short (`< 0.85s`/line)
///    when clean headroom exists before the following line.
/// 2. Extends prematurely cut `end_us` values cleanly to match the real VAD voice tail or natural
///    reading hold (`~320ms/char`, capped at `5.5s` and `80ms` before the next line).
pub fn refine_line_durations_with_vad(
    lines: &mut [AlignedLyricLine],
    speech_spans: &[SpeechSpan],
    total_duration_us: Micros,
) {
    if lines.is_empty() {
        return;
    }
    const MIN_READABLE_US: Micros = 900_000;
    const GAP_US: Micros = 80_000;
    const MAX_HOLD_US: Micros = 5_500_000;
    let max_end = total_duration_us.max(lines.last().map(|l| l.end_us).unwrap_or(0));

    // Pass 1: Un-squeeze consecutive flash runs (e.g. two lines crammed into 0.6s) into available headroom
    let mut i = 0usize;
    while i < lines.len() {
        if lines[i].end_us - lines[i].start_us < MIN_READABLE_US {
            let run_start = i;
            let mut run_end = i + 1;
            while run_end < lines.len()
                && (lines[run_end].end_us - lines[run_end].start_us < MIN_READABLE_US
                    || lines[run_end].start_us - lines[run_end - 1].end_us < 120_000)
                && (lines[run_end].end_us - lines[run_start].start_us)
                    < ((run_end - run_start + 1) as i64) * MIN_READABLE_US
            {
                run_end += 1;
            }
            let next_limit = if run_end < lines.len() {
                lines[run_end].start_us.saturating_sub(GAP_US)
            } else {
                max_end
            };
            let run_origin = lines[run_start].start_us;
            let desired_total: Micros = (run_start..run_end)
                .map(|k| ((lines[k].total_chars.max(2) as i64) * 320_000).clamp(MIN_READABLE_US, 3_200_000))
                .sum();
            let avail = next_limit.saturating_sub(run_origin);
            let target_span = desired_total.min(avail);
            if target_span > (lines[run_end - 1].end_us - run_origin) {
                let sum_chars: usize = (run_start..run_end)
                    .map(|k| lines[k].total_chars.max(2))
                    .sum::<usize>()
                    .max(1);
                let mut cursor = run_origin;
                for (k, line) in lines
                    .iter_mut()
                    .enumerate()
                    .take(run_end)
                    .skip(run_start)
                {
                    let share = ((target_span as f64)
                        * (line.total_chars.max(2) as f64 / sum_chars as f64))
                        .round() as Micros;
                    let s = cursor;
                    let mut e = (s + share.max(400_000)).min(next_limit);
                    if k + 1 < run_end && e > s + 450_000 {
                        e = e.saturating_sub(40_000);
                    }
                    line.start_us = s;
                    line.end_us = e.max(s + 300_000);
                    cursor = e.saturating_add(40_000).min(next_limit);
                }
            }
            i = run_end;
        } else {
            i += 1;
        }
    }

    // Pass 2: Extend truncated ends smoothly to the real VAD voice tail or natural reading hold
    for idx in 0..lines.len() {
        let next_limit = if idx + 1 < lines.len() {
            lines[idx + 1].start_us.saturating_sub(GAP_US)
        } else {
            max_end
        };
        let start = lines[idx].start_us;
        let cur_end = lines[idx].end_us;
        let char_count = lines[idx].total_chars.max(2) as i64;
        let ideal_hold = (char_count * 340_000).clamp(1_800_000, 4_200_000);

        // Find any VAD speech span covering this line's singing/speaking tail
        let vad_tail = speech_spans
            .iter()
            .filter(|sp| sp.start_us <= cur_end + 250_000 && sp.end_us >= start + 250_000)
            .map(|sp| sp.end_us)
            .max()
            .unwrap_or(cur_end);

        let desired_end = cur_end.max(vad_tail).max(start + ideal_hold);
        let capped_end = desired_end.min(start + MAX_HOLD_US).min(next_limit);
        if capped_end > cur_end {
            lines[idx].end_us = capped_end;
        }
    }
}

/// Applies a global timing offset in milliseconds (e.g. `-80` ms for crisp reading lead-in) to
/// every aligned line while clamping to `[0, total_duration_us]` and preserving monotonicity.
pub fn apply_offset_ms(
    lines: &mut [AlignedLyricLine],
    offset_ms: i64,
    total_duration_us: Micros,
) {
    if offset_ms == 0 || lines.is_empty() {
        return;
    }
    let delta_us = offset_ms.saturating_mul(1_000);
    let max_end = total_duration_us.max(1_000_000);
    let mut prev_end: Micros = 0;
    for line in lines.iter_mut() {
        let s = (line.start_us + delta_us).max(prev_end).min(max_end.saturating_sub(250_000).max(0));
        let e = (line.end_us + delta_us).max(s + 250_000).min(max_end);
        line.start_us = s;
        line.end_us = e.max(s + 250_000);
        prev_end = line.end_us;
    }
}

fn format_srt_ts(us: Micros) -> String {
    let total_ms = (us.max(0) / 1_000) as u64;
    let ms = total_ms % 1_000;
    let total_s = total_ms / 1_000;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

/// Formats aligned lyric lines as standard UTF-8 `.srt`.
pub fn format_aligned_srt(lines: &[AlignedLyricLine]) -> String {
    let mut out = String::new();
    for line in lines {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            line.index,
            format_srt_ts(line.start_us),
            format_srt_ts(line.end_us),
            line.text
        ));
    }
    out
}

/// Formats aligned lyric lines as standard `.lrc`.
pub fn format_aligned_lrc(lines: &[AlignedLyricLine]) -> String {
    let mut out = String::new();
    for line in lines {
        let total_cs = (line.start_us.max(0) / 10_000) as u64;
        let cs = total_cs % 100;
        let total_s = total_cs / 100;
        let s = total_s % 60;
        let m = total_s / 60;
        out.push_str(&format!("[{m:02}:{s:02}.{cs:02}]{}\n", line.text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::TranscriptWord;

    #[test]
    fn strips_section_headers_and_aligns_chinese_lyrics_with_asr_typos() {
        let lyrics = "[Verse 1]\n嘿，亮亮\n最近好吗\n在西北旺那些吊儿郎当的日子\n[Chorus 1]\n我离开北京的前一晚\n";
        let transcript = Transcript {
            language: "zh".into(),
            words: vec![
                TranscriptWord { start_us: 14_200_000, end_us: 17_000_000, text: "黑亮亮".into() },
                TranscriptWord { start_us: 17_500_000, end_us: 20_500_000, text: "最近好吗".into() },
                TranscriptWord { start_us: 25_200_000, end_us: 29_000_000, text: "在西北望那些吊儿郎当的日子".into() },
                TranscriptWord { start_us: 56_000_000, end_us: 59_500_000, text: "我离开北京的前一晚".into() },
            ],
        };

        let aligned = align_lyrics_to_transcript(&transcript, lyrics, 65_000_000);
        assert_eq!(aligned.len(), 4);
        assert_eq!(aligned[0].text, "嘿，亮亮");
        assert!(aligned[0].start_us >= 14_000_000 && aligned[0].start_us <= 15_500_000);
        assert_eq!(aligned[2].text, "在西北旺那些吊儿郎当的日子");
        assert!(aligned[2].start_us >= 25_000_000 && aligned[2].end_us <= 29_500_000);
        assert_eq!(aligned[3].text, "我离开北京的前一晚");
        assert!(aligned[3].start_us >= 55_500_000);

        let srt = format_aligned_srt(&aligned);
        assert!(srt.contains("00:00:56,000 --> 00:00:59,500"));
        assert!(srt.contains("我离开北京的前一晚"));
    }

    #[test]
    fn ignores_mismatched_asr_garbage_and_snaps_to_vad_onsets() {
        let lyrics = "光明南大街的一百九十九号\n是个校园\n核桃树种在篮球场边\n";
        let transcript = Transcript {
            language: "zh".into(),
            words: vec![
                // Garbage noise during instrumental intro at 3s must NOT pull line 1 early
                TranscriptWord { start_us: 3_000_000, end_us: 3_600_000, text: "啊啊啊".into() },
                TranscriptWord { start_us: 15_450_000, end_us: 19_200_000, text: "光明南大街的一百九十九号".into() },
                // Line 2 completely dropped by ASR -> should interpolate cleanly between 19.2s and 25.3s
                TranscriptWord { start_us: 25_550_000, end_us: 29_500_000, text: "核桃树种在篮球场边".into() },
            ],
        };

        let mut aligned = align_lyrics_to_transcript(&transcript, lyrics, 35_000_000);
        assert_eq!(aligned.len(), 3);
        // Line 1 must NOT be pulled to 3.0s by mismatched garbage
        assert!(aligned[0].start_us >= 15_000_000, "got {}", aligned[0].start_us);
        assert!(aligned[1].is_low_confidence());
        assert!(aligned[1].start_us >= 19_200_000 && aligned[1].end_us <= 25_550_000);

        // VAD onsets 250ms earlier than Whisper's lagged timestamps -> should snap!
        let spans = vec![
            SpeechSpan { start_us: 15_200_000, end_us: 19_100_000 },
            SpeechSpan { start_us: 25_300_000, end_us: 29_400_000 },
        ];
        let snapped = snap_lines_to_vad_onsets(&mut aligned, &spans);
        assert_eq!(snapped, 2);
        assert_eq!(aligned[0].start_us, 15_200_000);
        assert_eq!(aligned[2].start_us, 25_300_000);

        apply_offset_ms(&mut aligned, -80, 35_000_000);
        assert_eq!(aligned[0].start_us, 15_120_000);
    }

    #[test]
    fn normalizes_traditional_cjk_digits_and_expands_flash_lines() {
        let lyrics = "光明南大街的一百九十九号\n球场上的人\n都换了容颜\n";
        let transcript = Transcript {
            language: "zh".into(),
            words: vec![
                TranscriptWord { start_us: 17_500_000, end_us: 18_800_000, text: "光臨南大街的199號".into() },
                // Simulate compressed WhisperKit chunk cramming two lines into 0.7s
                TranscriptWord { start_us: 57_500_000, end_us: 58_200_000, text: "球場上的人都換了容顏".into() },
            ],
        };

        let mut aligned = align_lyrics_to_transcript(&transcript, lyrics, 65_000_000);
        assert!(aligned[0].matched_chars >= 8, "Traditional+digits should match: {}", aligned[0].matched_chars);
        assert!(aligned[1].matched_chars >= 4);
        assert!(aligned[2].matched_chars >= 4);

        let spans = vec![
            SpeechSpan { start_us: 17_500_000, end_us: 21_200_000 },
            SpeechSpan { start_us: 57_500_000, end_us: 61_400_000 },
        ];
        refine_line_durations_with_vad(&mut aligned, &spans, 65_000_000);
        // Line 1 should extend to VAD tail (~21.2s) instead of cutting at 18.8s
        assert!(aligned[0].end_us >= 21_000_000, "got {}", aligned[0].end_us);
        // Squeezed lines 2 & 3 must be expanded to readable >= 1.2s each
        assert!(aligned[1].end_us - aligned[1].start_us >= 1_200_000);
        assert!(aligned[2].end_us - aligned[2].start_us >= 1_200_000);
    }
}
