//! Forced lyric-to-audio alignment using local ASR word timestamps + global character DP.
//!
//! Takes a plain-text lyric sheet (without timestamps) and a [`Transcript`] produced by
//! WhisperKit / whisper.cpp, aligns every lyric line monotonically to the sung vocal timeline,
//! and formats standard `.srt` or `.lrc` files ready for CollieCut `storyboard.json`.

use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::Transcript;
use serde::{Deserialize, Serialize};

/// One lyric line aligned to `[start_us, end_us]` on the audio timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignedLyricLine {
    pub index: usize,
    pub start_us: Micros,
    pub end_us: Micros,
    pub text: String,
    pub matched_chars: usize,
    pub total_chars: usize,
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

fn normalize_align_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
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

    // Convert per-line character matches into clean monotonic [start_us, end_us]
    let mut raw_bounds: Vec<(Option<Micros>, Option<Micros>, usize, usize)> =
        Vec::with_capacity(lines.len());
    for &(r_start, r_end) in &line_ranges {
        let mut first_us: Option<Micros> = None;
        let mut last_us: Option<Micros> = None;
        let mut exact_hits = 0usize;
        for slot in &lyr_to_asr[r_start..r_end] {
            if let Some((asr_idx, exact)) = *slot {
                let (_, cs, ce) = asr_chars[asr_idx];
                if exact {
                    exact_hits += 1;
                }
                first_us = Some(first_us.map_or(cs, |prev| prev.min(cs)));
                last_us = Some(last_us.map_or(ce, |prev| prev.max(ce)));
            }
        }
        raw_bounds.push((first_us, last_us, exact_hits, r_end - r_start));
    }

    // Fill any unmatched lines by interpolating between neighboring matched anchors
    let mut out = Vec::with_capacity(lines.len());
    for idx in 0..lines.len() {
        let (s_opt, e_opt, matched_chars, total_chars) = raw_bounds[idx];
        let prev_end = if idx > 0 {
            out.last().map(|l: &AlignedLyricLine| l.end_us).unwrap_or(0)
        } else {
            0
        };
        let next_start = raw_bounds[idx + 1..]
            .iter()
            .find_map(|(s, _, _, _)| *s)
            .unwrap_or(audio_end);

        let mut start_us = s_opt.unwrap_or(prev_end).max(prev_end);
        let mut end_us = e_opt.unwrap_or_else(|| {
            let gap = next_start.saturating_sub(start_us);
            start_us + (gap / 2).clamp(1_200_000, 4_500_000)
        });
        if end_us <= start_us + 250_000 {
            end_us = (start_us + 2_500_000).min(audio_end.max(start_us + 500_000));
        }
        // Keep clean non-overlapping boundary with next line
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
    }
    out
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
}
