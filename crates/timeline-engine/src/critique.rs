//! Visual & Audio Self-Critique Loop (`audit_project_visual_and_audio` & `apply_self_critique_fixes`).
//!
//! Renders sampled GPU-composited frames across the timeline and audits loudness, black frames,
//! exposure extremes, accidental timeline gaps, and vertical/square safe-zone typography overflow,
//! then applies surgical automatic fixes so AI edits never ship blind.

use std::collections::HashMap;
use std::sync::Arc;

use audio_engine::{
    apply_dialogue_ducking, measure_clip_slice_lufs, normalize_project_loudness,
};
use gpu_compositor::GpuCompositor;
use media_engine::{DecodeBackend, MediaError};
use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{ClipId, ClipKind, ColorGrade, Project};
use serde::{Deserialize, Serialize};

use crate::{TimelineDecoderPool, render_resolved_offscreen_rgba};

/// Category of issue detected by the Visual & Audio Self-Critique Loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CritiqueIssueKind {
    BlackFrame,
    UnderExposed,
    OverExposed,
    TimelineGap,
    AudioTooQuiet,
    AudioTooLoud,
    TitleOverflowRisk,
    CaptionSafeZone,
    EmptyTimeline,
}

/// Severity tier for a [`CritiqueIssue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CritiqueSeverity {
    Info,
    Warning,
    Critical,
}

/// One concrete quality finding detected during timeline self-critique.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CritiqueIssue {
    pub kind: CritiqueIssueKind,
    pub severity: CritiqueSeverity,
    pub time_us: Micros,
    pub clip_id: Option<ClipId>,
    pub message: String,
    pub auto_fixable: bool,
}

/// Complete visual + audio quality audit report for a [`Project`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CritiqueReport {
    /// Overall quality score in `0..=100` (100 = broadcast-clean).
    pub score: u32,
    pub sampled_frames: usize,
    pub integrated_lufs: Option<f64>,
    pub issues: Vec<CritiqueIssue>,
    pub summary: String,
}

/// Audits `project` across up to `sample_count` GPU-rendered timeline frames plus structural
/// timeline/typography checks and optional LUFS audio analysis.
///
/// Pass `audio_pcm_map = None` to skip PCM loudness analysis when audio buffers aren't pre-decoded.
pub fn audit_project_visual_and_audio(
    project: &Project,
    audio_pcm_map: Option<&HashMap<project_model::AssetId, Arc<Vec<f32>>>>,
    backend: DecodeBackend,
    sample_count: usize,
) -> Result<CritiqueReport, MediaError> {
    let mut issues: Vec<CritiqueIssue> = Vec::new();
    let duration_us = project.duration_us();

    if duration_us <= 0 || project.clips.is_empty() {
        issues.push(CritiqueIssue {
            kind: CritiqueIssueKind::EmptyTimeline,
            severity: CritiqueSeverity::Critical,
            time_us: 0,
            clip_id: None,
            message: "Timeline has no clips or zero duration".to_string(),
            auto_fixable: false,
        });
        return Ok(CritiqueReport {
            score: 0,
            sampled_frames: 0,
            integrated_lufs: None,
            issues,
            summary: "Empty timeline (score 0/100)".to_string(),
        });
    }

    // 1. Structural check: unintended gaps on V1 primary storyline.
    if let Some(v1) = project.video_tracks.first() {
        let mut v1_clips: Vec<_> = project
            .clips
            .iter()
            .filter(|c| c.track_id == v1.id && c.kind != ClipKind::Audio)
            .collect();
        v1_clips.sort_by_key(|c| c.start_us);
        let mut cursor: Micros = 0;
        for c in &v1_clips {
            if c.start_us > cursor + 50_000 {
                issues.push(CritiqueIssue {
                    kind: CritiqueIssueKind::TimelineGap,
                    severity: CritiqueSeverity::Warning,
                    time_us: cursor,
                    clip_id: Some(c.id.clone()),
                    message: format!(
                        "Black gap of {:.2}s before clip starting at {:.2}s on V1",
                        (c.start_us - cursor) as f64 / MICROS_PER_SEC as f64,
                        c.start_us as f64 / MICROS_PER_SEC as f64
                    ),
                    auto_fixable: true,
                });
            }
            cursor = cursor.max(c.end_us());
        }
    }

    // 2. Typography & caption safe-zone checks (especially critical on 9:16 vertical / 1:1 square).
    let is_narrow = project.width <= project.height;
    for clip in &project.clips {
        if clip.kind == ClipKind::Text && !clip.text.locked {
            let char_count = clip.text.text.chars().count();
            let max_safe_size = if is_narrow { 96.0 } else { 160.0 };
            if clip.text.size > max_safe_size && char_count >= 6 {
                issues.push(CritiqueIssue {
                    kind: CritiqueIssueKind::TitleOverflowRisk,
                    severity: CritiqueSeverity::Warning,
                    time_us: clip.start_us,
                    clip_id: Some(clip.id.clone()),
                    message: format!(
                        "Title \"{}\" size {:.0}px may overflow {}x{} frame",
                        clip.text.text, clip.text.size, project.width, project.height
                    ),
                    auto_fixable: true,
                });
            }
        }
    }
    if let Some(ref cap_track) = project.captions
        && !cap_track.hidden
        && (cap_track.style.y > 0.88 || cap_track.style.y < 0.08)
    {
        issues.push(CritiqueIssue {
            kind: CritiqueIssueKind::CaptionSafeZone,
            severity: CritiqueSeverity::Warning,
            time_us: 0,
            clip_id: None,
            message: format!(
                "Caption vertical Y={:.2} sits outside platform safe zone [0.10, 0.84]",
                cap_track.style.y
            ),
            auto_fixable: true,
        });
    }

    // 3. Audio LUFS audit when PCM map is provided.
    let mut integrated_lufs: Option<f64> = None;
    if let Some(pcm_map) = audio_pcm_map {
        let mut lufs_vals = Vec::new();
        for ac in project.audible_audio_clips() {
            if let Some(pcm) = pcm_map.get(&ac.asset_id) {
                let meas = measure_clip_slice_lufs(pcm, ac.source_start_us, ac.duration_us);
                if meas.integrated_lufs.is_finite() && meas.integrated_lufs > -69.0 {
                    let eff_lufs =
                        f64::from(meas.integrated_lufs) + 20.0 * (ac.gain_linear.max(1e-4) as f64).log10();
                    lufs_vals.push((ac.clip_id, ac.start_us, eff_lufs));
                }
            }
        }
        if !lufs_vals.is_empty() {
            let avg = lufs_vals.iter().map(|x| x.2).sum::<f64>() / lufs_vals.len() as f64;
            integrated_lufs = Some(avg);
            if avg < -22.0 {
                issues.push(CritiqueIssue {
                    kind: CritiqueIssueKind::AudioTooQuiet,
                    severity: CritiqueSeverity::Warning,
                    time_us: 0,
                    clip_id: None,
                    message: format!(
                        "Average audio loudness {:.1} LUFS is quieter than -14 LUFS target",
                        avg
                    ),
                    auto_fixable: true,
                });
            } else if avg > -9.0 {
                issues.push(CritiqueIssue {
                    kind: CritiqueIssueKind::AudioTooLoud,
                    severity: CritiqueSeverity::Warning,
                    time_us: 0,
                    clip_id: None,
                    message: format!(
                        "Average audio loudness {:.1} LUFS exceeds -14 LUFS broadcast headroom",
                        avg
                    ),
                    auto_fixable: true,
                });
            }
        }
    }

    // 4. Real GPU-composited offscreen frame visual inspection (320×180 fast audit resolution).
    let audit_w = if project.width >= project.height {
        320u32
    } else {
        180u32
    };
    let audit_h = if project.width >= project.height {
        180u32
    } else {
        320u32
    };
    let n_samples = sample_count.clamp(1, 16);
    let mut sampled_frames = 0usize;

    if let Ok(mut compositor) = GpuCompositor::new_headless() {
        let mut pool = TimelineDecoderPool::new(backend);
        for i in 0..n_samples {
            let frac = (i as f64 + 0.5) / (n_samples as f64);
            let t_us = ((duration_us as f64) * frac).round() as Micros;
            let Ok(resolved) = pool.resolve_frame_at(project, t_us, audit_w, audit_h, false) else {
                continue;
            };
            let Ok(rgba) =
                render_resolved_offscreen_rgba(&mut compositor, audit_w, audit_h, &resolved)
            else {
                continue;
            };
            sampled_frames += 1;

            let mean_luma = compute_rgba_mean_luma(&rgba);
            let top_clip_id = project
                .active_video_layers_at(t_us)
                .into_iter()
                .find(|l| matches!(l.kind, ClipKind::Video | ClipKind::Image | ClipKind::Solid))
                .map(|l| l.clip_id);

            if mean_luma < 0.02 {
                issues.push(CritiqueIssue {
                    kind: CritiqueIssueKind::BlackFrame,
                    severity: CritiqueSeverity::Critical,
                    time_us: t_us,
                    clip_id: top_clip_id,
                    message: format!(
                        "Near-black frame detected at {:.2}s (luma={:.3})",
                        t_us as f64 / MICROS_PER_SEC as f64,
                        mean_luma
                    ),
                    auto_fixable: true,
                });
            } else if mean_luma < 0.12 {
                issues.push(CritiqueIssue {
                    kind: CritiqueIssueKind::UnderExposed,
                    severity: CritiqueSeverity::Warning,
                    time_us: t_us,
                    clip_id: top_clip_id,
                    message: format!(
                        "Underexposed frame at {:.2}s (luma={:.3})",
                        t_us as f64 / MICROS_PER_SEC as f64,
                        mean_luma
                    ),
                    auto_fixable: true,
                });
            } else if mean_luma > 0.90 {
                issues.push(CritiqueIssue {
                    kind: CritiqueIssueKind::OverExposed,
                    severity: CritiqueSeverity::Warning,
                    time_us: t_us,
                    clip_id: top_clip_id,
                    message: format!(
                        "Overexposed/blown-out frame at {:.2}s (luma={:.3})",
                        t_us as f64 / MICROS_PER_SEC as f64,
                        mean_luma
                    ),
                    auto_fixable: true,
                });
            }
        }
    }

    // Score calculation: start at 100, deduct per severity.
    let mut penalty = 0u32;
    for iss in &issues {
        penalty = penalty.saturating_add(match iss.severity {
            CritiqueSeverity::Critical => 20,
            CritiqueSeverity::Warning => 8,
            CritiqueSeverity::Info => 2,
        });
    }
    let score = 100u32.saturating_sub(penalty);
    let summary = format!(
        "Visual Self-Critique: {score}/100 ({sampled_frames} frames audited, {} issue(s))",
        issues.len()
    );

    Ok(CritiqueReport {
        score,
        sampled_frames,
        integrated_lufs,
        issues,
        summary,
    })
}

/// Applies deterministic surgical auto-fixes to `project` for every auto-fixable finding in `report`,
/// returning human-readable descriptions of each applied repair.
pub fn apply_self_critique_fixes(
    project: &mut Project,
    report: &CritiqueReport,
    audio_pcm_map: Option<&HashMap<project_model::AssetId, Arc<Vec<f32>>>>,
) -> Vec<String> {
    let mut actions = Vec::new();
    let mut closed_gaps = false;
    let mut fixed_audio = false;
    let mut trimmed_trailing_audio = false;
    let mut exposure_touched: std::collections::HashSet<ClipId> = std::collections::HashSet::new();

    for issue in &report.issues {
        if !issue.auto_fixable {
            continue;
        }
        match issue.kind {
            CritiqueIssueKind::TimelineGap => {
                if !closed_gaps {
                    closed_gaps = true;
                    if let Some(v1_id) = project.video_tracks.first().map(|t| t.id.clone()) {
                        let mut v_clips: Vec<(ClipId, Micros, Micros)> = project
                            .clips
                            .iter()
                            .filter(|c| c.track_id == v1_id && c.kind != ClipKind::Audio)
                            .map(|c| (c.id.clone(), c.start_us, c.duration_us))
                            .collect();
                        v_clips.sort_by_key(|(_, s, _)| *s);
                        let mut cursor: Micros = 0;
                        let mut shifts = 0usize;
                        for (cid, start, dur) in v_clips {
                            if start > cursor {
                                let delta = cursor - start;
                                let lid = project.clip(&cid).and_then(|c| c.link_id.clone());
                                if let Some(c) = project.clip_mut(&cid) {
                                    c.start_us = cursor;
                                }
                                if let Some(lid) = lid {
                                    for partner in &mut project.clips {
                                        if partner.id != cid && partner.link_id.as_ref() == Some(&lid) {
                                            partner.start_us = (partner.start_us + delta).max(0);
                                        }
                                    }
                                }
                                shifts += 1;
                            }
                            cursor = cursor.saturating_add(dur);
                        }
                        if shifts > 0 {
                            actions.push(format!("Closed {shifts} timeline gap(s) on V1"));
                        }
                    }
                }
            }
            CritiqueIssueKind::UnderExposed | CritiqueIssueKind::BlackFrame => {
                if let Some(ref cid) = issue.clip_id
                    && exposure_touched.insert(cid.clone())
                    && let Some(clip) = project.clip_mut(cid)
                    && matches!(clip.kind, ClipKind::Video | ClipKind::Image)
                {
                    let mut g: ColorGrade = clip.grade.clone().unwrap_or_default();
                    g.exposure = (g.exposure + 0.45).clamp(-2.0, 2.0);
                    clip.grade = Some(g);
                    actions.push(format!("Lifted exposure (+0.45 EV) on clip {}", cid.as_str()));
                } else if issue.kind == CritiqueIssueKind::BlackFrame
                    && issue.clip_id.is_none()
                    && !trimmed_trailing_audio
                {
                    trimmed_trailing_audio = true;
                    let visual_end_us = project
                        .clips
                        .iter()
                        .filter(|c| c.kind != ClipKind::Audio)
                        .map(|c| c.end_us())
                        .max()
                        .unwrap_or(0);
                    if visual_end_us > 0 {
                        let min_dur = project.min_clip_duration_us();
                        let mut trimmed = 0usize;
                        for clip in &mut project.clips {
                            if clip.kind == ClipKind::Audio
                                && clip.link_id.is_none()
                                && clip.end_us() > visual_end_us
                            {
                                if clip.start_us >= visual_end_us {
                                    clip.duration_us = 0;
                                } else {
                                    clip.duration_us =
                                        (visual_end_us - clip.start_us).max(min_dur);
                                    clip.fade_out_us = clip.fade_out_us.max(500_000);
                                    clip.clamp_fades();
                                }
                                trimmed += 1;
                            }
                        }
                        if trimmed > 0 {
                            project.clips.retain(|c| c.duration_us > 0);
                            actions.push(format!(
                                "Trimmed {trimmed} trailing audio clip(s) past visual end ({:.2}s)",
                                visual_end_us as f64 / MICROS_PER_SEC as f64
                            ));
                        }
                    }
                }
            }
            CritiqueIssueKind::OverExposed => {
                if let Some(ref cid) = issue.clip_id
                    && exposure_touched.insert(cid.clone())
                    && let Some(clip) = project.clip_mut(cid)
                    && matches!(clip.kind, ClipKind::Video | ClipKind::Image)
                {
                    let mut g: ColorGrade = clip.grade.clone().unwrap_or_default();
                    g.exposure = (g.exposure - 0.45).clamp(-2.0, 2.0);
                    clip.grade = Some(g);
                    actions.push(format!("Tamed overexposure (-0.45 EV) on clip {}", cid.as_str()));
                }
            }
            CritiqueIssueKind::TitleOverflowRisk => {
                let safe = if project.width <= project.height {
                    84.0
                } else {
                    132.0
                };
                if let Some(ref cid) = issue.clip_id
                    && let Some(clip) = project.clip_mut(cid)
                    && clip.kind == ClipKind::Text
                    && !clip.text.locked
                {
                    clip.text.size = clip.text.size.min(safe);
                    actions.push(format!("Scaled title \"{}\" to safe {safe:.0}px", clip.text.text));
                }
            }
            CritiqueIssueKind::CaptionSafeZone => {
                if let Some(cap) = project.captions.as_mut() {
                    cap.style.y = cap.style.y.clamp(0.14, 0.78);
                    actions.push(format!(
                        "Clamped caption Y into platform safe zone ({:.2})",
                        cap.style.y
                    ));
                }
            }
            CritiqueIssueKind::AudioTooQuiet | CritiqueIssueKind::AudioTooLoud => {
                if !fixed_audio {
                    fixed_audio = true;
                    if let Some(pcm_map) = audio_pcm_map {
                        let norm = normalize_project_loudness(project, pcm_map, -14.0);
                        let duck = apply_dialogue_ducking(project, -9.0);
                        actions.push(format!(
                            "Normalized {} clip(s) to -14 LUFS and ducked {} BGM clip(s)",
                            norm.adjusted_clips.len(),
                            duck
                        ));
                    }
                }
            }
            CritiqueIssueKind::EmptyTimeline => {}
        }
    }

    actions
}

fn compute_rgba_mean_luma(rgba: &[u8]) -> f32 {
    if rgba.len() < 4 {
        return 0.0;
    }
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for px in rgba.chunks_exact(4) {
        let r = f64::from(px[0]) / 255.0;
        let g = f64::from(px[1]) / 255.0;
        let b = f64::from(px[2]) / 255.0;
        sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
        count += 1;
    }
    (sum / count.max(1) as f64) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::{Project, TrackKind};

    #[test]
    fn critique_fix_preserves_locked_oversized_hero_titles() {
        let mut proj = Project::new("locked-title-test");
        proj.width = 1080;
        proj.height = 1920;
        let t1 = proj.add_track(TrackKind::Text);
        let locked_id = proj
            .insert_text_clip("再吃俺老孙一棒".to_string(), Some(&t1), 0, 3_000_000)
            .unwrap();
        proj.clip_mut(&locked_id).unwrap().text.size = 132.0;
        proj.clip_mut(&locked_id).unwrap().text.locked = true;

        let unlocked_id = proj
            .insert_text_clip("未锁定超宽标题测试".to_string(), Some(&t1), 3_500_000, 3_000_000)
            .unwrap();
        proj.clip_mut(&unlocked_id).unwrap().text.size = 132.0;

        let report =
            audit_project_visual_and_audio(&proj, None, DecodeBackend::Auto, 0).unwrap();
        assert!(
            !report
                .issues
                .iter()
                .any(|i| i.clip_id.as_ref() == Some(&locked_id)),
            "locked title should not trigger TitleOverflowRisk"
        );
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.clip_id.as_ref() == Some(&unlocked_id)),
            "unlocked oversized title should still trigger TitleOverflowRisk"
        );

        let _ = apply_self_critique_fixes(&mut proj, &report, None);
        assert_eq!(proj.clip(&locked_id).unwrap().text.size, 132.0);
        assert!(proj.clip(&unlocked_id).unwrap().text.size <= 84.0);
    }
}
