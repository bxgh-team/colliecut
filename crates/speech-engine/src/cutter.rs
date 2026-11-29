//! Talking-head silence, filler-word, and spoken-phrase rough cutter.
//!
//! Splits talking clips into tightly paced speech segments while keeping linked video/audio
//! pairs 100% locked, closing gaps cleanly, and optionally turning on dynamic captions.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use project_model::{
    Clip, ClipKind, LinkId, Project, SpeechSpan, Transcript, time::Micros,
};

use crate::VadReport;

/// Controls how [`plan_talking_head_cut`] trims dead air and filler words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TalkingHeadCutOptions {
    /// Remove pauses longer than [`Self::min_silence_us`].
    pub remove_silences: bool,
    /// Remove spoken filler words (`um`, `uh`, `嗯`, `啊`, `呃`, `那个`, etc.) when transcripts exist.
    pub remove_fillers: bool,
    /// Minimum dead-air gap to cut out (default: `450 ms`).
    pub min_silence_us: Micros,
    /// Natural breath padding preserved around kept speech spans (default: `80 ms`).
    pub pad_us: Micros,
    /// Automatically enable sequence captions after cutting.
    pub enable_captions: bool,
    /// Optional spoken phrase filter: keep only segments where this phrase is spoken.
    pub keep_phrase: Option<String>,
}

impl Default for TalkingHeadCutOptions {
    fn default() -> Self {
        Self {
            remove_silences: true,
            remove_fillers: true,
            min_silence_us: 450_000,
            pad_us: 80_000,
            enable_captions: false,
            keep_phrase: None,
        }
    }
}

/// Summary metrics produced by [`plan_talking_head_cut`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TalkingHeadCutReport {
    pub removed_silence_us: Micros,
    pub removed_filler_count: usize,
    pub kept_segments: usize,
    pub captions_enabled: bool,
}

/// Returns `true` if `word` is a standalone English or Chinese verbal filler (`um`, `uh`, `嗯`, `呃`, etc.).
pub fn is_filler_word(word: &str) -> bool {
    let clean: String = word
        .trim()
        .chars()
        .filter(|c| !matches!(c, '.' | ',' | '?' | '!' | '。' | '，' | '？' | '！' | '、' | '…'))
        .flat_map(char::to_lowercase)
        .collect();
    matches!(
        clean.as_str(),
        "um" | "umm"
            | "uh"
            | "uhh"
            | "er"
            | "erm"
            | "hmm"
            | "hm"
            | "嗯"
            | "嗯嗯"
            | "啊"
            | "啊啊"
            | "呃"
            | "额"
            | "那个"
            | "就是说"
    )
}

/// Cuts dead silences and filler words out of talking clips in `project`, keeping linked V/A pairs
/// locked and closing gaps cleanly.
///
/// Uses each asset's [`Transcript`] when available; otherwise calls `vad_provider` (if provided)
/// to derive speech spans from PCM energy VAD.
pub fn plan_talking_head_cut<F>(
    project: &mut Project,
    options: &TalkingHeadCutOptions,
    mut vad_provider: Option<F>,
) -> TalkingHeadCutReport
where
    F: FnMut(&Path) -> Option<VadReport>,
{
    let mut report = TalkingHeadCutReport::default();
    if !options.remove_silences && !options.remove_fillers && options.keep_phrase.is_none() {
        if options.enable_captions {
            project.enable_captions(None);
            report.captions_enabled = true;
        }
        return report;
    }

    // Identify primary clips on V1 (or audio-only clips if no video clips exist).
    let primary_track_id = project
        .video_tracks
        .first()
        .map(|t| t.id.clone())
        .or_else(|| project.audio_tracks.first().map(|t| t.id.clone()));
    let Some(track_id) = primary_track_id else {
        return report;
    };

    let mut primary_clips: Vec<Clip> = project
        .clips
        .iter()
        .filter(|c| c.track_id == track_id && matches!(c.kind, ClipKind::Video | ClipKind::Audio))
        .cloned()
        .collect();
    primary_clips.sort_by_key(|c| c.start_us);
    if primary_clips.is_empty() {
        return report;
    }

    // Index linked audio clips so every cut mirrors onto its linked audio partner.
    let linked_audio_by_link: HashMap<LinkId, Clip> = project
        .clips
        .iter()
        .filter(|c| c.kind == ClipKind::Audio && c.track_id != track_id)
        .filter_map(|c| c.link_id.clone().map(|lid| (lid, c.clone())))
        .collect();

    let mut replaced_ids: HashSet<_> = HashSet::new();
    let mut new_clips: Vec<Clip> = Vec::new();
    let mut timeline_cursor: Micros = primary_clips.first().map(|c| c.start_us).unwrap_or(0);

    for clip in &primary_clips {
        let linked_audio = clip
            .link_id
            .as_ref()
            .and_then(|lid| linked_audio_by_link.get(lid));

        let src_start = clip.source_start_us;
        let src_end = src_start.saturating_add(clip.source_span_us());
        let transcript = clip
            .asset_id
            .as_ref()
            .and_then(|aid| project.asset_transcripts.get(aid));

        let (kept_spans, fillers_cut) = if let Some(tr) = transcript
            && !tr.is_empty()
        {
            compute_kept_spans_from_transcript(tr, src_start, src_end, options)
        } else if options.keep_phrase.is_none()
            && options.remove_silences
            && let Some(aid) = clip.asset_id.as_ref()
            && let Some(asset) = project.asset(aid)
            && let Some(ref mut provider) = vad_provider
            && let Some(vad) = provider(Path::new(&asset.path))
        {
            let spans = vad
                .speech_spans
                .into_iter()
                .filter_map(|s| {
                    let lo = s.start_us.max(src_start);
                    let hi = s.end_us.min(src_end);
                    (hi > lo + 80_000).then_some(SpeechSpan {
                        start_us: lo,
                        end_us: hi,
                    })
                })
                .collect();
            (spans, 0)
        } else {
            (
                vec![SpeechSpan {
                    start_us: src_start,
                    end_us: src_end,
                }],
                0,
            )
        };

        report.removed_filler_count += fillers_cut;
        replaced_ids.insert(clip.id.clone());
        if let Some(a) = linked_audio {
            replaced_ids.insert(a.id.clone());
        }

        let kept_source_total: Micros = kept_spans
            .iter()
            .map(|s| s.end_us.saturating_sub(s.start_us))
            .sum();
        let orig_source_total = src_end.saturating_sub(src_start);
        report.removed_silence_us += orig_source_total.saturating_sub(kept_source_total);

        let speed = clip.clamped_speed();
        for span in kept_spans {
            let src_len = span.end_us.saturating_sub(span.start_us);
            let tl_dur = ((src_len as f64) / speed).round() as Micros;
            if tl_dur < 60_000 {
                continue;
            }
            let new_link = linked_audio.map(|_| LinkId::new());
            let mut sub_v = clip.clone();
            sub_v.id = project_model::ClipId::new();
            sub_v.start_us = timeline_cursor;
            sub_v.duration_us = tl_dur;
            sub_v.source_start_us = span.start_us;
            sub_v.link_id = new_link.clone();
            sub_v.transition_in = None;
            sub_v.clamp_fades();
            new_clips.push(sub_v);

            if let Some(orig_a) = linked_audio {
                let mut sub_a = orig_a.clone();
                sub_a.id = project_model::ClipId::new();
                sub_a.start_us = timeline_cursor;
                sub_a.duration_us = tl_dur;
                sub_a.source_start_us = span.start_us;
                sub_a.link_id = new_link;
                sub_a.clamp_fades();
                new_clips.push(sub_a);
            }

            timeline_cursor = timeline_cursor.saturating_add(tl_dur);
            report.kept_segments += 1;
        }
    }

    if !replaced_ids.is_empty() {
        project.clips.retain(|c| !replaced_ids.contains(&c.id));
        project.clips.extend(new_clips);
    }

    if options.enable_captions {
        project.enable_captions(None);
        report.captions_enabled = true;
    }

    report
}

fn compute_kept_spans_from_transcript(
    transcript: &Transcript,
    src_start: Micros,
    src_end: Micros,
    options: &TalkingHeadCutOptions,
) -> (Vec<SpeechSpan>, usize) {
    if let Some(ref phrase) = options.keep_phrase
        && !phrase.trim().is_empty()
    {
        let mut spans = Vec::new();
        for occ in transcript.occurrences(phrase) {
            let lo = occ.start_us.saturating_sub(options.pad_us).max(src_start);
            let hi = occ.end_us.saturating_add(options.pad_us).min(src_end);
            if hi > lo {
                merge_or_push(&mut spans, SpeechSpan { start_us: lo, end_us: hi }, options.min_silence_us);
            }
        }
        return (spans, 0);
    }

    let mut fillers_cut = 0usize;
    let mut kept_words: Vec<SpeechSpan> = Vec::new();
    for w in &transcript.words {
        if w.end_us <= src_start || w.start_us >= src_end {
            continue;
        }
        if options.remove_fillers && is_filler_word(&w.text) {
            fillers_cut += 1;
            continue;
        }
        let lo = w.start_us.max(src_start);
        let hi = w.end_us.min(src_end);
        if hi > lo {
            kept_words.push(SpeechSpan {
                start_us: lo,
                end_us: hi,
            });
        }
    }

    if kept_words.is_empty() {
        return (Vec::new(), fillers_cut);
    }

    let mut spans: Vec<SpeechSpan> = Vec::new();
    let merge_gap = if options.remove_silences {
        options.min_silence_us
    } else {
        i64::MAX / 4
    };
    for w in kept_words {
        let padded = SpeechSpan {
            start_us: w.start_us.saturating_sub(options.pad_us).max(src_start),
            end_us: w.end_us.saturating_add(options.pad_us).min(src_end),
        };
        // Don't pad right back across a cut filler gap if two adjacent kept words had a filler between them.
        if let Some(last) = spans.last_mut() {
            if padded.start_us <= last.end_us
                || padded.start_us.saturating_sub(last.end_us) < merge_gap
            {
                last.end_us = last.end_us.max(padded.end_us);
            } else {
                spans.push(padded);
            }
        } else {
            spans.push(padded);
        }
    }
    (spans, fillers_cut)
}

fn merge_or_push(spans: &mut Vec<SpeechSpan>, next: SpeechSpan, gap_us: Micros) {
    if let Some(last) = spans.last_mut()
        && next.start_us.saturating_sub(last.end_us) < gap_us
    {
        last.end_us = last.end_us.max(next.end_us);
    } else {
        spans.push(next);
    }
}
