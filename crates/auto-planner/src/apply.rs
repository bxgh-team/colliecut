//! Materializes an [`EditDecision`] cleanly into a [`Project`] timeline.

use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{
    AspectPreset, Clip, ClipKind, ColorGrade, LinkId, MediaKind, Project, TrackKind, Transition,
    TransitionKind,
};
use serde::{Deserialize, Serialize};

use crate::planner::EditDecision;

/// Standard cross-dissolve duration (0.4 seconds) applied on phrase boundaries.
pub const PHRASE_DISSOLVE_US: Micros = 400_000;
/// Standard title duration (3.0 seconds), clamped to the timeline length.
pub const DEFAULT_TITLE_DURATION_US: Micros = 3 * MICROS_PER_SEC;

/// Summary returned after applying an [`EditDecision`] to a [`Project`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplySummary {
    pub shot_count: usize,
    pub timeline_duration_us: Micros,
    pub has_music: bool,
    pub has_title: bool,
    pub look_applied: Option<String>,
    pub aspect_applied: Option<AspectPreset>,
}

/// Applies `decision` to `project`, replacing existing timeline clips with a gap-free cut.
///
/// - Applies `decision.frame` (`AspectPreset`) when requested.
/// - Ensures `V1`/`A1` (and `V2` for title / `A2` for music) exist without deleting tracks or assets.
/// - Places each [`crate::PlannedShot`] back-to-back on `V1` with linked audio on `A1`,
///   color grade (`look` + `exposure`), speed, and `0.4s` Cross-Dissolve where `shot.dissolve` is set.
/// - Places [`crate::PlannedMusic`] on `A2` starting at `0` with `fade_out_us`.
/// - Places `decision.title` on `V2` for the first 3s (or last 3s if `title_at_end`).
pub fn apply_decision_to_project(project: &mut Project, decision: &EditDecision) -> ApplySummary {
    // 1. Apply requested aspect preset.
    let aspect_applied = decision.frame.aspect_preset();
    if let Some(preset) = aspect_applied {
        project.apply_aspect_preset(preset);
    }

    // 2. Ensure all referenced assets are registered in the project.
    for shot in &decision.shots {
        if project.asset(&shot.asset.id).is_none() {
            project.add_asset(shot.asset.clone());
        }
    }
    if let Some(music) = &decision.music
        && project.asset(&music.asset.id).is_none()
    {
        project.add_asset(music.asset.clone());
    }

    // 3. Ensure required video/audio tracks exist.
    while project.video_tracks.is_empty() {
        project.add_track(TrackKind::Video);
    }
    let has_title = decision
        .title
        .as_ref()
        .is_some_and(|t| !t.trim().is_empty())
        && !decision.shots.is_empty();
    if has_title {
        while project.video_tracks.len() < 2 {
            project.add_track(TrackKind::Video);
        }
    }

    while project.audio_tracks.is_empty() {
        project.add_track(TrackKind::Audio);
    }
    if decision.music.is_some() {
        while project.audio_tracks.len() < 2 {
            project.add_track(TrackKind::Audio);
        }
    }

    // 4. Clear existing timeline clips while preserving tracks and assets.
    project.clips.clear();

    let v1_id = project.video_tracks[0].id.clone();
    let a1_id = project.audio_tracks[0].id.clone();
    let min_dur = project.min_clip_duration_us();
    let clip_speed = decision
        .speed
        .map(|s| s.clamp(Clip::MIN_SPEED, Clip::MAX_SPEED))
        .unwrap_or(1.0);
    let look_str = decision.look.as_deref().unwrap_or("");

    // 5. Place shots back-to-back on V1 (and linked audio on A1).
    let mut cursor_us: Micros = 0;
    let mut prev_duration_us: Option<Micros> = None;
    for shot in &decision.shots {
        let mut duration_us = shot.duration_us.max(min_dur);
        let clip_kind = match shot.asset.kind {
            MediaKind::Image => ClipKind::Image,
            _ => ClipKind::Video,
        };

        let mut video_clip = Clip::new(
            v1_id.clone(),
            clip_kind,
            Some(shot.asset.id.clone()),
            cursor_us,
            duration_us,
        );

        if clip_kind == ClipKind::Video {
            video_clip.speed = clip_speed;
            let asset_dur = project
                .asset(&shot.asset.id)
                .map(|a| a.duration_us)
                .unwrap_or(shot.asset.duration_us);
            if asset_dur > 0 && video_clip.source_span_us() > asset_dur {
                let max_timeline = ((asset_dur as f64) / video_clip.clamped_speed())
                    .floor()
                    .max(1.0) as Micros;
                video_clip.duration_us = max_timeline.min(duration_us).max(1);
                while video_clip.duration_us > 1 && video_clip.source_span_us() > asset_dur {
                    video_clip.duration_us -= 1;
                }
                duration_us = video_clip.duration_us;
            }
            let max_source = asset_dur.saturating_sub(video_clip.source_span_us()).max(0);
            video_clip.source_start_us = shot.source_start_us.clamp(0, max_source);
        }

        if !look_str.is_empty() || shot.exposure.abs() > 1e-4 {
            video_clip.grade = Some(ColorGrade {
                look: look_str.to_string(),
                exposure: shot.exposure,
                ..ColorGrade::default()
            });
        }

        if shot.dissolve && cursor_us > 0 {
            let prev_half = prev_duration_us.unwrap_or(duration_us) / 2;
            let tr_dur = PHRASE_DISSOLVE_US
                .min(duration_us / 2)
                .min(prev_half)
                .max(1);
            video_clip.transition_in = Some(Transition {
                kind: TransitionKind::CrossDissolve,
                duration_us: tr_dur,
            });
        }

        if clip_kind == ClipKind::Video && shot.asset.has_audio {
            let link_id = LinkId::new();
            video_clip.link_id = Some(link_id.clone());

            let mut audio_clip = Clip::new(
                a1_id.clone(),
                ClipKind::Audio,
                Some(shot.asset.id.clone()),
                cursor_us,
                duration_us,
            );
            audio_clip.source_start_us = video_clip.source_start_us;
            audio_clip.speed = clip_speed;
            audio_clip.gain_db = shot.gain_db;
            audio_clip.link_id = Some(link_id);

            project.clips.push(video_clip);
            project.clips.push(audio_clip);
        } else {
            project.clips.push(video_clip);
        }

        prev_duration_us = Some(duration_us);
        cursor_us = cursor_us.saturating_add(duration_us);
    }

    let timeline_duration_us = cursor_us;

    // 6. Place background music on A2 starting at 0 with fade-out.
    if let Some(music) = &decision.music {
        let a2_id = project.audio_tracks[1].id.clone();
        let music_dur = music.duration_us.max(min_dur);
        let mut music_clip = Clip::new(
            a2_id,
            ClipKind::Audio,
            Some(music.asset.id.clone()),
            0,
            music_dur,
        );
        music_clip.source_start_us = music.source_start_us.max(0);
        music_clip.fade_out_us = music.fade_out_us.max(0);
        music_clip.clamp_fades();
        project.clips.push(music_clip);
    }

    // 7. Place title on V2 for the first 3s (or last 3s if `title_at_end`), clamped to timeline duration.
    let mut placed_title = false;
    if has_title
        && timeline_duration_us > 0
        && let Some(title_text) = &decision.title
    {
        let v2_id = project.video_tracks[1].id.clone();
        let title_dur = DEFAULT_TITLE_DURATION_US
            .min(timeline_duration_us)
            .max(min_dur.min(timeline_duration_us));
        let title_start = if decision.title_at_end {
            timeline_duration_us.saturating_sub(title_dur)
        } else {
            0
        };
        let mut title_clip = Clip::new(v2_id, ClipKind::Text, None, title_start, title_dur);
        title_clip.text.text = title_text.trim().to_string();
        title_clip.fade_in_us = 300_000;
        title_clip.fade_out_us = 400_000;
        title_clip.clamp_fades();
        project.clips.push(title_clip);
        placed_title = true;
    }

    ApplySummary {
        shot_count: decision.shots.len(),
        timeline_duration_us,
        has_music: decision.music.is_some(),
        has_title: placed_title,
        look_applied: decision.look.clone(),
        aspect_applied,
    }
}
