use std::collections::HashSet;

use auto_planner::{
    AutoPlanner, EditDecision, FramePref, LocalRecipe, MusicPref, Pace, PlannedShot,
    apply_decision_to_project, parse_recipe,
};
use media_analyzer::{ClipAnalysis, FrameSample, MusicAnalysis};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{
    AspectPreset, AssetId, ClipKind, MediaAsset, MediaKind, Project, TransitionKind,
};

fn make_video_asset(name: &str, duration_secs: f64, has_audio: bool) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: format!("/media/{name}"),
        relative_path: None,
        name: name.to_string(),
        kind: MediaKind::Video,
        duration_us: (duration_secs * (MICROS_PER_SEC as f64)).round() as Micros,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio,
    }
}

fn make_audio_asset(name: &str, duration_secs: f64) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: format!("/media/{name}"),
        relative_path: None,
        name: name.to_string(),
        kind: MediaKind::Audio,
        duration_us: (duration_secs * (MICROS_PER_SEC as f64)).round() as Micros,
        width: 0,
        height: 0,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    }
}

/// Builds a synthetic `ClipAnalysis` sampled every 0.25s with customizable sharpness/luma function.
fn make_clip_analysis(
    duration_secs: f64,
    created_unix_secs: Option<i64>,
    sample_fn: impl Fn(f64) -> (f64, f64, f64, f64), // (luma, sharpness, motion, color)
) -> ClipAnalysis {
    let mut samples = Vec::new();
    let mut t = 0.125;
    while t < duration_secs - 0.05 {
        let (luma, sharpness, motion, color) = sample_fn(t);
        samples.push(FrameSample {
            time_us: (t * (MICROS_PER_SEC as f64)).round() as Micros,
            luma,
            sharpness,
            motion,
            color,
        });
        t += 0.25;
    }
    ClipAnalysis {
        duration_us: (duration_secs * (MICROS_PER_SEC as f64)).round() as Micros,
        created_unix_secs,
        samples,
    }
}

/// Builds a synthetic 120 BPM `MusicAnalysis` (0.5s per beat) with an energy lift starting at `lift_bar`.
fn make_120bpm_music(total_beats: usize, bar_phase: usize, lift_bar: usize) -> MusicAnalysis {
    let beat_us: Micros = 500_000;
    let beats_us: Vec<Micros> = (0..total_beats).map(|i| (i as Micros) * beat_us).collect();
    let lift_beat = bar_phase + lift_bar * 4;
    let energy: Vec<f32> = (0..total_beats)
        .map(|i| {
            if i < lift_beat {
                0.2
            } else if i < lift_beat + 48 {
                0.95
            } else {
                0.5
            }
        })
        .collect();
    MusicAnalysis {
        duration_us: ((total_beats as Micros) * beat_us) + 2_000_000,
        bpm: 120.0,
        beats_us,
        bar_phase,
        energy,
    }
}

// =========================================================================
// 1. Bilingual ZH/EN `parse_recipe` tests
// =========================================================================

#[test]
fn parse_recipe_zh_beat_cut_with_title_look_and_vertical_frame() {
    let project = Project::new("Summer");
    let r = parse_recipe(
        "做个15秒快节奏竖屏卡点视频，用暖色胶片，加标题「夏日海边」",
        &project,
    );

    assert_eq!(r.target_duration_us, Some(15 * MICROS_PER_SEC));
    assert_eq!(r.pace, Pace::Fast);
    assert_eq!(r.frame, FramePref::Vertical);
    assert_eq!(r.look.as_deref(), Some("Warm film"));
    assert_eq!(r.title.as_deref(), Some("夏日海边"));
    assert!(!r.title_at_end);
    assert_eq!(r.music, MusicPref::Add);
    assert!(!r.summary().is_empty());
}

#[test]
fn parse_recipe_en_calm_mono_every_clip() {
    let project = Project::new("Trip");
    let r = parse_recipe("make a calm 20s Mono montage using every clip", &project);

    assert_eq!(r.target_duration_us, Some(20 * MICROS_PER_SEC));
    assert_eq!(r.pace, Pace::Calm);
    assert_eq!(r.look.as_deref(), Some("Mono"));
    assert!(r.every_clip);
    assert_eq!(r.music, MusicPref::Unchanged);
    assert_eq!(r.frame, FramePref::Unchanged);
    assert_eq!(r.title, None);
}

#[test]
fn parse_recipe_no_music_and_2x_speed() {
    let project = Project::new("Speed");
    let r = parse_recipe("不要音乐，2x 速度", &project);

    assert_eq!(r.music, MusicPref::Off);
    assert_eq!(r.speed, Some(2.0));
}

#[test]
fn parse_recipe_shot_count_and_title_at_end() {
    let project = Project::new("Shots");
    let r = parse_recipe("12 shots, title at end", &project);

    assert_eq!(r.shots, Some(12));
    assert!(r.title.is_some());
    assert!(r.title_at_end);
}

#[test]
fn parse_recipe_all_looks_aspects_minutes_and_named_assets() {
    let mut project = Project::new("All");
    let keep_asset = make_video_asset("IMG_1607.mov", 10.0, true);
    let drop_asset = make_video_asset("beach_blur.mp4", 10.0, true);
    project.add_asset(keep_asset.clone());
    project.add_asset(drop_asset.clone());

    assert_eq!(
        parse_recipe("1分钟 黄金时刻 4:5 慢动作", &project).target_duration_us,
        Some(60 * MICROS_PER_SEC)
    );
    assert_eq!(
        parse_recipe("黄金时刻 4:5 慢动作", &project).look.as_deref(),
        Some("Golden hour")
    );
    assert_eq!(
        parse_recipe("黄金时刻 4:5 慢动作", &project).frame,
        FramePref::Portrait4x5
    );
    assert_eq!(
        parse_recipe("黄金时刻 4:5 慢动作", &project).speed,
        Some(0.5)
    );
    assert_eq!(
        parse_recipe("青橙 方形 10个镜头", &project).look.as_deref(),
        Some("Teal and orange")
    );
    assert_eq!(
        parse_recipe("青橙 方形 10个镜头", &project).frame,
        FramePref::Square
    );
    assert_eq!(parse_recipe("青橙 方形 10个镜头", &project).shots, Some(10));
    assert_eq!(
        parse_recipe("胶片冲印 横屏", &project).look.as_deref(),
        Some("Film print")
    );
    assert_eq!(
        parse_recipe("胶片冲印 横屏", &project).frame,
        FramePref::Horizontal
    );
    assert_eq!(parse_recipe("粉彩", &project).look.as_deref(), Some("Pastel"));
    assert_eq!(
        parse_recipe("漂白旁路", &project).look.as_deref(),
        Some("Bleach bypass")
    );
    assert_eq!(
        parse_recipe("冷夜", &project).look.as_deref(),
        Some("Cool night")
    );
    assert_eq!(parse_recipe("原色", &project).look.as_deref(), Some("none"));

    let only_r = parse_recipe("only use 1607", &project);
    assert!(only_r.keep_only.contains(&keep_asset.id));

    let rm_r = parse_recipe("remove beach_blur", &project);
    assert!(rm_r.take_out.contains(&drop_asset.id));
}

// =========================================================================
// 2. `AutoPlanner::decide` without music
// =========================================================================

#[test]
fn planner_without_music_sorts_chronologically_picks_sharpest_round_robin_and_matches_exposure() {
    let mut project = Project::new("NoMusic");
    // Deliberately pass out of chronological order (clip_b filmed earlier than clip_a).
    let clip_a = make_video_asset("clip_a.mp4", 16.0, true);
    let clip_b = make_video_asset("clip_b.mp4", 16.0, true);
    let clip_c = make_video_asset("clip_c.mp4", 16.0, false);
    project.add_asset(clip_a.clone());
    project.add_asset(clip_b.clone());
    project.add_asset(clip_c.clone());

    // clip_b (created=100) is sharpest around [6.0, 9.5] and dark (luma=0.225 -> +0.5 EV)
    let analysis_b = make_clip_analysis(16.0, Some(100), |t| {
        if (6.0..=9.5).contains(&t) {
            (0.225, 1200.0, 0.02, 0.8)
        } else {
            (0.225, 20.0, 0.02, 0.3)
        }
    });
    // clip_a (created=200) is sharpest around [2.0, 5.5] and bright (luma=0.90 -> -0.5 EV)
    let analysis_a = make_clip_analysis(16.0, Some(200), |t| {
        if (2.0..=5.5).contains(&t) {
            (0.90, 1100.0, 0.02, 0.8)
        } else {
            (0.90, 15.0, 0.02, 0.3)
        }
    });
    // clip_c (undated -> sorted last) is sharpest around [10.0, 13.5] and neutral (luma=0.45 -> 0.0 EV)
    let analysis_c = make_clip_analysis(16.0, None, |t| {
        if (10.0..=13.5).contains(&t) {
            (0.45, 1300.0, 0.02, 0.8)
        } else {
            (0.45, 10.0, 0.02, 0.3)
        }
    });

    let recipe = LocalRecipe {
        target_duration_us: Some(15 * MICROS_PER_SEC),
        ..LocalRecipe::default()
    };

    let decision = AutoPlanner::decide(
        &project,
        &[
            (clip_a.clone(), analysis_a),
            (clip_c.clone(), analysis_c),
            (clip_b.clone(), analysis_b),
        ],
        None,
        &recipe,
    )
    .expect("should produce EditDecision");

    assert!(decision.music.is_none());
    assert!(decision.bpm.is_none());
    assert!(decision.shots.len() >= 3);

    // Chronological order: clip_b (created=100), clip_a (created=200), clip_c (undated).
    assert_eq!(decision.shots[0].asset.id, clip_b.id);
    assert_eq!(decision.shots[1].asset.id, clip_a.id);
    assert_eq!(decision.shots[2].asset.id, clip_c.id);

    // Round-robin: no two adjacent shots from the same clip.
    for pair in decision.shots.windows(2) {
        assert_ne!(
            pair[0].asset.id, pair[1].asset.id,
            "adjacent shots should not come from the same clip"
        );
    }

    // Sharpest window chosen for clip_b (should overlap [6.0s, 9.5s]).
    let b_start = decision.shots[0].source_start_us;
    assert!(
        (5_000_000..=8_000_000).contains(&b_start),
        "expected clip_b sharpest window near 6s, got {b_start}us"
    );

    // Exposure matching: log2(0.45 / luma) * 0.5 clamped to [-0.5, 0.5].
    assert!(
        (decision.shots[0].exposure - 0.5).abs() < 0.05,
        "dark clip_b (luma 0.225) should get +0.5 EV, got {}",
        decision.shots[0].exposure
    );
    assert!(
        (decision.shots[1].exposure - (-0.5)).abs() < 0.05,
        "bright clip_a (luma 0.90) should get -0.5 EV, got {}",
        decision.shots[1].exposure
    );
    assert!(
        decision.shots[2].exposure.abs() < 0.05,
        "neutral clip_c (luma 0.45) should get 0.0 EV, got {}",
        decision.shots[2].exposure
    );

    // No music -> clip gain untouched (0 dB).
    for shot in &decision.shots {
        assert_eq!(shot.gain_db, 0.0);
    }
}

// =========================================================================
// 3. `AutoPlanner::decide` with synthetic 120 BPM `MusicAnalysis`
// =========================================================================

#[test]
fn planner_with_120bpm_music_aligns_beats_starts_on_lift_ducks_audio_and_dissolves_on_4bar_phrases()
{
    let mut project = Project::new("BeatSync");
    let clips_assets: Vec<MediaAsset> = (0..6)
        .map(|i| make_video_asset(&format!("shot_{i}.mp4"), 15.0, i % 2 == 0))
        .collect();
    for a in &clips_assets {
        project.add_asset(a.clone());
    }
    let music_asset = make_audio_asset("song_120bpm.wav", 60.0);
    project.add_asset(music_asset.clone());

    let analyzed_clips: Vec<(MediaAsset, ClipAnalysis)> = clips_assets
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let analysis = make_clip_analysis(15.0, Some(1000 + i as i64), |_| {
                (0.45, 500.0, 0.05, 0.7)
            });
            (a.clone(), analysis)
        })
        .collect();

    // 120 BPM (500_000us/beat), bar_phase = 0, energy lifts strongly at bar 4 (beat 16 = 8.0s).
    let music_analysis = make_120bpm_music(110, 0, 4);

    // Ask for 18s -> enough to cross a 4-bar phrase boundary (16 beats = 8.0s) and end on a bar line.
    let recipe = LocalRecipe {
        target_duration_us: Some(18 * MICROS_PER_SEC),
        look: Some("Warm film".to_string()),
        title: Some("Summer".to_string()),
        ..LocalRecipe::default()
    };

    let decision = AutoPlanner::decide(
        &project,
        &analyzed_clips,
        Some(&(music_asset.clone(), music_analysis.clone())),
        &recipe,
    )
    .expect("should produce beat-synced EditDecision");

    assert_eq!(decision.bpm, Some(120.0));
    let planned_music = decision.music.as_ref().expect("should include PlannedMusic");
    assert_eq!(planned_music.asset.id, music_asset.id);

    // Music starts on the energy-lift bar (bar 4 = beat 16 = 8_000_000us).
    assert_eq!(
        planned_music.source_start_us, 8_000_000,
        "music should start on the energy-lift bar at beat 16 (8.0s)"
    );

    // Every shot duration must be an exact positive multiple of the 500_000us beat period.
    let mut cumulative_us: Micros = 0;
    let mut saw_phrase_dissolve = false;
    for (idx, shot) in decision.shots.iter().enumerate() {
        assert!(shot.duration_us > 0);
        assert_eq!(
            shot.duration_us % 500_000,
            0,
            "shot {idx} duration {}us is not beat-aligned",
            shot.duration_us
        );

        // 4-bar phrase boundary = 16 beats = 8_000_000us.
        if idx > 0 && cumulative_us % 8_000_000 == 0 {
            assert!(
                shot.dissolve,
                "shot {idx} at 4-bar phrase boundary ({cumulative_us}us) should dissolve"
            );
            saw_phrase_dissolve = true;
        } else {
            assert!(
                !shot.dissolve,
                "shot {idx} at {cumulative_us}us is not on a 4-bar phrase boundary"
            );
        }

        // Clip audio ducked to -16 dB when asset has audio; 0 dB when silent.
        if shot.asset.has_audio {
            assert_eq!(shot.gain_db, -16.0);
        } else {
            assert_eq!(shot.gain_db, 0.0);
        }

        cumulative_us += shot.duration_us;
    }

    assert!(
        saw_phrase_dissolve,
        "18s cut at 120 BPM should include at least one 4-bar phrase dissolve"
    );

    // Total shot duration must end cleanly on a 4-beat bar line (2_000_000us at 120 BPM).
    assert_eq!(
        cumulative_us % 2_000_000,
        0,
        "total cut length {cumulative_us}us should end cleanly on a 4-beat bar line"
    );

    // Music includes tail + fade-out.
    assert!(planned_music.duration_us > cumulative_us);
    assert!(planned_music.fade_out_us >= 600_000);
}

// =========================================================================
// 4. `apply_decision_to_project` tests
// =========================================================================

#[test]
fn apply_decision_builds_gap_free_project_with_linked_av_music_title_grade_and_aspect() {
    let mut project = Project::new("ApplyTest");
    // Remove extra tracks to prove `apply_decision_to_project` creates V2 and A2 when missing.
    let extra_v = project.video_tracks[1].id.clone();
    let extra_a = project.audio_tracks[1].id.clone();
    project.remove_track(&extra_v);
    project.remove_track(&extra_a);
    assert_eq!(project.video_tracks.len(), 1);
    assert_eq!(project.audio_tracks.len(), 1);

    let a1 = make_video_asset("clip1.mp4", 12.0, true);
    let a2 = make_video_asset("clip2.mp4", 12.0, false);
    let a3 = make_video_asset("clip3.mp4", 12.0, true);
    let song = make_audio_asset("bgm.wav", 40.0);
    project.add_asset(a1.clone());
    project.add_asset(a2.clone());
    project.add_asset(a3.clone());
    project.add_asset(song.clone());

    let analyzed = vec![
        (
            a1.clone(),
            make_clip_analysis(12.0, Some(10), |_| (0.30, 500.0, 0.02, 0.7)),
        ),
        (
            a2.clone(),
            make_clip_analysis(12.0, Some(20), |_| (0.45, 500.0, 0.02, 0.7)),
        ),
        (
            a3.clone(),
            make_clip_analysis(12.0, Some(30), |_| (0.60, 500.0, 0.02, 0.7)),
        ),
    ];
    let music_analysis = make_120bpm_music(76, 0, 2);
    let recipe = parse_recipe(
        "做个16秒竖屏卡点视频，用暖色胶片，加标题「夏日海边」",
        &project,
    );

    let decision: EditDecision = AutoPlanner::decide(
        &project,
        &analyzed,
        Some(&(song.clone(), music_analysis)),
        &recipe,
    )
    .expect("decision should succeed");

    let summary = apply_decision_to_project(&mut project, &decision);

    assert_eq!(summary.shot_count, decision.shots.len());
    assert!(summary.has_music);
    assert!(summary.has_title);
    assert_eq!(summary.look_applied.as_deref(), Some("Warm film"));
    assert_eq!(summary.aspect_applied, Some(AspectPreset::Vertical9x16));
    assert_eq!((project.width, project.height), (1080, 1920));
    assert!(project.video_tracks.len() >= 2);
    assert!(project.audio_tracks.len() >= 2);

    let v1_id = project.video_tracks[0].id.clone();
    let v2_id = project.video_tracks[1].id.clone();
    let a1_id = project.audio_tracks[0].id.clone();
    let a2_id = project.audio_tracks[1].id.clone();

    // Check V1 video clips are gap-free starting at 0, graded, and dissolved where requested.
    let mut v1_clips: Vec<_> = project
        .clips
        .iter()
        .filter(|c| c.track_id == v1_id)
        .collect();
    v1_clips.sort_by_key(|c| c.start_us);
    assert_eq!(v1_clips.len(), decision.shots.len());

    let mut cursor = 0;
    let mut link_ids = HashSet::new();
    for (clip, shot) in v1_clips.iter().zip(decision.shots.iter()) {
        assert_eq!(clip.start_us, cursor, "V1 should be gap-free");
        assert_eq!(clip.duration_us, shot.duration_us);
        assert_eq!(clip.source_start_us, shot.source_start_us);
        let grade = clip.grade.as_ref().expect("grade should be applied");
        assert_eq!(grade.look, "Warm film");
        assert!((grade.exposure - shot.exposure).abs() < 1e-4);

        if shot.dissolve {
            let tr = clip.transition_in.expect("dissolve transition expected");
            assert_eq!(tr.kind, TransitionKind::CrossDissolve);
            assert_eq!(tr.duration_us, 400_000);
        } else {
            assert!(clip.transition_in.is_none());
        }

        if shot.asset.has_audio {
            let link = clip
                .link_id
                .as_ref()
                .expect("video with audio should have link_id");
            link_ids.insert(link.clone());
            // Matching linked audio clip on A1.
            let linked_audio = project
                .clips
                .iter()
                .find(|c| c.track_id == a1_id && c.link_id.as_ref() == Some(link))
                .expect("linked audio clip on A1 expected");
            assert_eq!(linked_audio.kind, ClipKind::Audio);
            assert_eq!(linked_audio.start_us, clip.start_us);
            assert_eq!(linked_audio.duration_us, clip.duration_us);
            assert_eq!(linked_audio.source_start_us, clip.source_start_us);
            assert_eq!(linked_audio.gain_db, -16.0);
        }
        cursor = clip.end_us();
    }
    assert!(!link_ids.is_empty());
    assert_eq!(summary.timeline_duration_us, cursor);

    // Music clip on A2 starting at 0 with fade-out.
    let a2_clips: Vec<_> = project
        .clips
        .iter()
        .filter(|c| c.track_id == a2_id)
        .collect();
    assert_eq!(a2_clips.len(), 1);
    assert_eq!(a2_clips[0].asset_id.as_ref(), Some(&song.id));
    assert_eq!(a2_clips[0].start_us, 0);
    assert!(a2_clips[0].fade_out_us > 0);

    // Title clip on V2 starting at 0 for 3s.
    let v2_clips: Vec<_> = project
        .clips
        .iter()
        .filter(|c| c.track_id == v2_id)
        .collect();
    assert_eq!(v2_clips.len(), 1);
    assert_eq!(v2_clips[0].kind, ClipKind::Text);
    assert_eq!(v2_clips[0].text.text, "夏日海边");
    assert_eq!(v2_clips[0].start_us, 0);
    assert_eq!(v2_clips[0].duration_us, 3 * MICROS_PER_SEC);
}

#[test]
fn apply_decision_places_title_at_end_when_requested() {
    let mut project = Project::new("EndTitle");
    let a1 = make_video_asset("clip1.mp4", 12.0, true);
    project.add_asset(a1.clone());
    let analyzed = vec![(
        a1.clone(),
        make_clip_analysis(12.0, Some(10), |_| (0.45, 500.0, 0.02, 0.7)),
    )];
    let recipe = parse_recipe("8s, title \"Fin\" at the end", &project);
    let decision = AutoPlanner::decide(&project, &analyzed, None, &recipe).unwrap();
    let summary = apply_decision_to_project(&mut project, &decision);

    let v2_id = project.video_tracks[1].id.clone();
    let title = project
        .clips
        .iter()
        .find(|c| c.track_id == v2_id && c.kind == ClipKind::Text)
        .expect("title clip should exist on V2");
    assert_eq!(title.text.text, "Fin");
    assert_eq!(title.end_us(), summary.timeline_duration_us);
    assert_eq!(
        title.duration_us,
        (3 * MICROS_PER_SEC).min(summary.timeline_duration_us)
    );
}

#[test]
fn planner_respects_wanted_moments_every_clip_half_beat_and_music_off() {
    let mut project = Project::new("EdgeCases");
    let mut analyzed = Vec::new();
    for i in 0..8 {
        let a = make_video_asset(&format!("c_{i}.mp4"), 10.0, true);
        project.add_asset(a.clone());
        // Uniform sharpness except a peak at 1.0s; we will ask for a wanted moment at 7.0s on c_0.
        let analysis = make_clip_analysis(10.0, Some(100 + i as i64), |t| {
            let sharp = if (0.5..=2.5).contains(&t) { 900.0 } else { 300.0 };
            (0.45, sharp, 0.02, 0.6)
        });
        analyzed.push((a, analysis));
    }

    // 1. Wanted moment boost picks window around 7.0s instead of sharper 1.0s.
    let mut wanted_recipe = LocalRecipe {
        target_duration_us: Some(12 * MICROS_PER_SEC),
        ..LocalRecipe::default()
    };
    wanted_recipe
        .moments
        .insert(analyzed[0].0.id.clone(), vec![7 * MICROS_PER_SEC]);
    let d_wanted = AutoPlanner::decide(&project, &analyzed, None, &wanted_recipe).unwrap();
    let first_shot = &d_wanted.shots[0];
    assert_eq!(first_shot.asset.id, analyzed[0].0.id);
    let wanted_us = 7 * MICROS_PER_SEC;
    assert!(
        first_shot.source_start_us <= wanted_us
            && first_shot.source_start_us + first_shot.duration_us >= wanted_us,
        "wanted moment at 7s should lie inside chosen window [{}us, {}us]",
        first_shot.source_start_us,
        first_shot.source_start_us + first_shot.duration_us
    );

    // 2. `every_clip` fitting 8 clips into 3s over 120 BPM (0.5s/beat) triggers half-beat slots (250_000us).
    let song = make_audio_asset("fast.wav", 30.0);
    project.add_asset(song.clone());
    let music_analysis = make_120bpm_music(56, 0, 1);
    let every_recipe = LocalRecipe {
        target_duration_us: Some(3 * MICROS_PER_SEC),
        every_clip: true,
        ..LocalRecipe::default()
    };
    let d_every = AutoPlanner::decide(
        &project,
        &analyzed,
        Some(&(song.clone(), music_analysis.clone())),
        &every_recipe,
    )
    .unwrap();
    assert_eq!(
        d_every.shots.len(),
        8,
        "every_clip should include all 8 clips"
    );
    for shot in &d_every.shots {
        assert_eq!(
            shot.duration_us % 250_000,
            0,
            "half-beat fallback should align shots to 250_000us half-beats"
        );
        assert!(
            !shot.dissolve,
            "half-beat montage should not apply phrase dissolves"
        );
    }

    // 3. `MusicPref::Off` suppresses music even when a MusicAnalysis is passed, and `speed: 2.0` stays in bounds.
    let off_recipe = parse_recipe("不要音乐，2x 速度，10秒", &project);
    let d_off = AutoPlanner::decide(
        &project,
        &analyzed,
        Some(&(song.clone(), music_analysis)),
        &off_recipe,
    )
    .unwrap();
    assert!(d_off.music.is_none());
    assert!(d_off.bpm.is_none());
    assert_eq!(d_off.speed, Some(2.0));
    let _summary = apply_decision_to_project(&mut project, &d_off);
    for clip in &project.clips {
        if let Some(asset_id) = &clip.asset_id {
            let asset = project.asset(asset_id).unwrap();
            assert!(
                clip.source_start_us + clip.source_span_us() <= asset.duration_us,
                "clip source span must never exceed asset duration at 2x speed"
            );
        }
    }
}

// =========================================================================
// 5. Reviewer regression tests
// =========================================================================

#[test]
fn parse_recipe_clamps_extreme_speeds_and_parses_compound_shot_counts() {
    let project = Project::new("ClampAndShots");

    let fast = parse_recipe("10x speed", &project);
    assert_eq!(fast.speed, Some(project_model::Clip::MAX_SPEED));

    let slow = parse_recipe("0.1x speed", &project);
    assert_eq!(slow.speed, Some(project_model::Clip::MIN_SPEED));

    let twenty_four = parse_recipe("twenty-four shots", &project);
    assert_eq!(twenty_four.shots, Some(24));

    // Also verify planner clamps manually constructed out-of-range recipe speeds.
    let mut p = Project::new("PlannerSpeedClamp");
    let a = make_video_asset("clip.mp4", 10.0, true);
    p.add_asset(a.clone());
    let analyzed = vec![(
        a,
        make_clip_analysis(10.0, Some(10), |_| (0.45, 500.0, 0.02, 0.7)),
    )];
    let recipe_high = LocalRecipe {
        speed: Some(12.0),
        ..LocalRecipe::default()
    };
    let d_high = AutoPlanner::decide(&p, &analyzed, None, &recipe_high).unwrap();
    assert_eq!(d_high.speed, Some(project_model::Clip::MAX_SPEED));

    let recipe_low = LocalRecipe {
        speed: Some(0.05),
        ..LocalRecipe::default()
    };
    let d_low = AutoPlanner::decide(&p, &analyzed, None, &recipe_low).unwrap();
    assert_eq!(d_low.speed, Some(project_model::Clip::MIN_SPEED));
}

#[test]
fn parse_recipe_scopes_keep_only_and_take_out_per_clause_without_music_collision() {
    let mut project = Project::new("Clauses");
    let a1607 = make_video_asset("IMG_1607.mov", 10.0, true);
    let a_clip1 = make_video_asset("clip1.mp4", 10.0, true);
    let a_clip2 = make_video_asset("clip2.mp4", 10.0, true);
    project.add_asset(a1607.clone());
    project.add_asset(a_clip1.clone());
    project.add_asset(a_clip2.clone());

    // "不要音乐，只用 1607" must NOT cancel out keep_only due to "不要" in "不要音乐".
    let r1 = parse_recipe("不要音乐，只用 1607", &project);
    assert_eq!(r1.music, MusicPref::Off);
    assert!(r1.keep_only.contains(&a1607.id));
    assert!(r1.take_out.is_empty());

    // "without music, clip1" must NOT put clip1 into take_out.
    let r2 = parse_recipe("without music, clip1", &project);
    assert_eq!(r2.music, MusicPref::Off);
    assert!(r2.keep_only.is_empty());
    assert!(r2.take_out.is_empty());

    // Mixed keep and remove in separate clauses.
    let r3 = parse_recipe("only use clip1, remove clip2", &project);
    assert!(r3.keep_only.contains(&a_clip1.id));
    assert!(!r3.keep_only.contains(&a_clip2.id));
    assert!(r3.take_out.contains(&a_clip2.id));
    assert!(!r3.take_out.contains(&a_clip1.id));

    // Same asset in both keep and remove -> take_out wins.
    let r4 = parse_recipe("only use clip1, but remove clip1", &project);
    assert!(!r4.keep_only.contains(&a_clip1.id));
    assert!(r4.take_out.contains(&a_clip1.id));
}

#[test]
fn planner_handles_degenerate_music_and_empty_clips_gracefully() {
    let mut project = Project::new("Degenerate");
    let v = make_video_asset("clip.mp4", 12.0, true);
    let song = make_audio_asset("weird.wav", 20.0);
    project.add_asset(v.clone());
    project.add_asset(song.clone());

    let analyzed = vec![(
        v.clone(),
        make_clip_analysis(12.0, Some(10), |_| (0.45, 500.0, 0.02, 0.7)),
    )];

    // Empty clips -> None.
    assert!(AutoPlanner::decide(&project, &[], None, &LocalRecipe::default()).is_none());

    // `beats_us.len() == 1` -> ignored as beat grid (falls back to non-music cut without panicking).
    let single_beat = MusicAnalysis {
        duration_us: 20 * MICROS_PER_SEC,
        bpm: 120.0,
        beats_us: vec![500_000],
        bar_phase: 0,
        energy: vec![0.8],
    };
    let d_single = AutoPlanner::decide(
        &project,
        &analyzed,
        Some(&(song.clone(), single_beat)),
        &LocalRecipe::default(),
    )
    .expect("should still plan without beat grid");
    assert!(d_single.music.is_none());
    assert!(d_single.bpm.is_none());

    // `bpm <= 0` -> ignored safely.
    let bad_bpm = MusicAnalysis {
        duration_us: 20 * MICROS_PER_SEC,
        bpm: 0.0,
        beats_us: vec![0, 500_000, 1_000_000],
        bar_phase: 0,
        energy: vec![0.5, 0.5, 0.5],
    };
    let d_bad_bpm = AutoPlanner::decide(
        &project,
        &analyzed,
        Some(&(song.clone(), bad_bpm)),
        &LocalRecipe::default(),
    )
    .expect("should plan without invalid bpm");
    assert!(d_bad_bpm.music.is_none());

    // `bar_phase >= 4` -> normalized via `% 4` without panicking.
    let high_phase = make_120bpm_music(40, 7, 1);
    let d_phase = AutoPlanner::decide(
        &project,
        &analyzed,
        Some(&(song, high_phase)),
        &LocalRecipe {
            target_duration_us: Some(6 * MICROS_PER_SEC),
            ..LocalRecipe::default()
        },
    )
    .expect("bar_phase >= 4 should work safely");
    assert!(d_phase.music.is_some());
}

#[test]
fn apply_decision_clamps_short_clip_dissolve_source_span_and_skips_title_on_empty_shots() {
    let mut project = Project::new("ApplyEdges");
    let short_asset = make_video_asset("short.mp4", 0.30, true); // 300_000us
    let long_asset = make_video_asset("long.mp4", 4.0, true);
    project.add_asset(short_asset.clone());
    project.add_asset(long_asset.clone());

    // Shot 0 is short (300ms); Shot 1 requests dissolve (400ms default) and speed 2x over a short asset.
    let decision = EditDecision {
        shots: vec![
            PlannedShot {
                asset: short_asset.clone(),
                source_start_us: 0,
                duration_us: 300_000,
                exposure: 0.0,
                gain_db: 0.0,
                dissolve: false,
                score: 0.8,
            },
            PlannedShot {
                asset: long_asset,
                source_start_us: 0,
                duration_us: 2_000_000,
                exposure: 0.0,
                gain_db: 0.0,
                dissolve: true,
                score: 0.8,
            },
        ],
        music: None,
        title: None,
        title_at_end: false,
        look: None,
        frame: FramePref::Unchanged,
        speed: Some(2.0),
        bpm: None,
    };

    let summary = apply_decision_to_project(&mut project, &decision);
    let v1_id = project.video_tracks[0].id.clone();
    let mut v1_clips: Vec<_> = project
        .clips
        .iter()
        .filter(|c| c.track_id == v1_id)
        .collect();
    v1_clips.sort_by_key(|c| c.start_us);
    assert_eq!(v1_clips.len(), 2);

    // At 2x speed, 300_000us asset can play at most 150_000us on the timeline.
    assert_eq!(v1_clips[0].duration_us, 150_000);
    assert!(v1_clips[0].source_start_us + v1_clips[0].source_span_us() <= short_asset.duration_us);
    // Linked audio on A1 must match the clamped duration too.
    let a1_id = project.audio_tracks[0].id.clone();
    let linked_a0 = project
        .clips
        .iter()
        .find(|c| c.track_id == a1_id && c.link_id == v1_clips[0].link_id)
        .expect("linked audio for shot 0");
    assert_eq!(linked_a0.duration_us, 150_000);

    // Shot 1 starts right after clamped shot 0 (gap-free), and its dissolve is clamped to prev_duration / 2 = 75_000us.
    assert_eq!(v1_clips[1].start_us, 150_000);
    let tr = v1_clips[1].transition_in.expect("dissolve expected");
    assert_eq!(tr.duration_us, 75_000);
    assert_eq!(summary.timeline_duration_us, 2_150_000);

    // Empty shots + title -> skips placing a title clip and reports `has_title == false`.
    let empty_with_title = EditDecision {
        shots: Vec::new(),
        music: None,
        title: Some("Ghost Title".to_string()),
        title_at_end: false,
        look: None,
        frame: FramePref::Unchanged,
        speed: None,
        bpm: None,
    };
    let empty_summary = apply_decision_to_project(&mut project, &empty_with_title);
    assert_eq!(empty_summary.timeline_duration_us, 0);
    assert!(!empty_summary.has_title);
    assert!(project.clips.is_empty());
}
