//! ITU-R BS.1770-4 / EBU R128 K-weighted integrated loudness (LUFS) measurement,
//! project loudness normalization, and dialogue-triggered BGM auto-ducking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use project_model::{
    AssetId, ClipId, ClipKeyframes, ClipKind, EasingKind, Keyframe, KeyframeTrack, Project,
    time::Micros,
};

const SAMPLE_RATE_HZ: f64 = 48_000.0;
const BLOCK_FRAMES: usize = 19_200; // 400 ms @ 48 kHz
const HOP_FRAMES: usize = 4_800; // 100 ms (75% overlap per BS.1770-4)

/// Measured integrated loudness and true sample peak for a stereo PCM buffer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessMeasurement {
    /// Integrated loudness in LUFS (`-inf` / `-90.0` when silent).
    pub integrated_lufs: f32,
    /// Maximum sample peak in dBFS.
    pub peak_dbfs: f32,
    /// `true` when the signal contains no gated blocks above `-70 LUFS`.
    pub is_silent: bool,
}

impl LoudnessMeasurement {
    /// Returns the gain change in dB needed to bring this clip to `target_lufs`,
    /// clamped safely to `[-24.0, +18.0]` dB and preventing peak clipping above `-0.5 dBFS`.
    pub fn recommended_gain_db(&self, target_lufs: f32) -> f32 {
        if self.is_silent || !self.integrated_lufs.is_finite() {
            return 0.0;
        }
        let raw_delta = target_lufs - self.integrated_lufs;
        let max_safe_gain = (-0.5 - self.peak_dbfs).max(-24.0);
        raw_delta.min(max_safe_gain).clamp(-24.0, 18.0)
    }
}

/// Summary produced by [`normalize_project_loudness`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoudnessNormalizeReport {
    pub target_lufs: f32,
    pub adjusted_clips: Vec<(ClipId, f32, f32)>, // (clip_id, measured_lufs, new_gain_db)
    pub silent_clips: usize,
}

/// Second-order Direct Form II transposed biquad filter (48 kHz BS.1770 K-weighting stage).
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    /// Stage 1: Acoustic head-effect high-shelf (+4 dB @ ~1.68 kHz, 48 kHz BS.1770-4 exact coefficients).
    fn k_weight_stage1() -> Self {
        Self {
            b0: 1.53512485958697,
            b1: -2.69169618940638,
            b2: 1.19839281085285,
            a1: -1.69065929318241,
            a2: 0.73248077421585,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// Stage 2: Revised Low-frequency B-weighting high-pass (~38 Hz, 48 kHz BS.1770-4 exact coefficients).
    fn k_weight_stage2() -> Self {
        Self {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: -1.99004745483398,
            a2: 0.99007225036621,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Measures ITU-R BS.1770-4 K-weighted integrated loudness (LUFS) on interleaved 48 kHz stereo PCM.
pub fn measure_lufs_48k_stereo(pcm_48k_stereo: &[f32]) -> LoudnessMeasurement {
    let total_frames = pcm_48k_stereo.len() / 2;
    if total_frames == 0 {
        return LoudnessMeasurement {
            integrated_lufs: -90.0,
            peak_dbfs: -90.0,
            is_silent: true,
        };
    }

    let mut f1_l = Biquad::k_weight_stage1();
    let mut f2_l = Biquad::k_weight_stage2();
    let mut f1_r = Biquad::k_weight_stage1();
    let mut f2_r = Biquad::k_weight_stage2();

    let mut weighted_sq = Vec::with_capacity(total_frames);
    let mut peak = 0.0_f32;
    for i in 0..total_frames {
        let l = pcm_48k_stereo[i * 2];
        let r = pcm_48k_stereo[i * 2 + 1];
        if l.is_finite() {
            peak = peak.max(l.abs());
        }
        if r.is_finite() {
            peak = peak.max(r.abs());
        }
        let wl = f2_l.process(f1_l.process(if l.is_finite() { l as f64 } else { 0.0 }));
        let wr = f2_r.process(f1_r.process(if r.is_finite() { r as f64 } else { 0.0 }));
        weighted_sq.push(wl * wl + wr * wr);
    }

    let peak_dbfs = if peak <= 1e-6 {
        -90.0
    } else {
        20.0 * peak.log10()
    };

    // Compute 400 ms overlapping block mean-square energies (falling back to single whole-buffer
    // block for very short clips < 400 ms).
    let mut block_energies = Vec::new();
    if total_frames < BLOCK_FRAMES {
        let sum: f64 = weighted_sq.iter().sum();
        block_energies.push(sum / (total_frames as f64));
    } else {
        // Prefix sums for O(N) block queries.
        let mut prefix = Vec::with_capacity(total_frames + 1);
        prefix.push(0.0_f64);
        let mut acc = 0.0_f64;
        for &sq in &weighted_sq {
            acc += sq;
            prefix.push(acc);
        }
        let mut start = 0usize;
        while start + BLOCK_FRAMES <= total_frames {
            let energy = (prefix[start + BLOCK_FRAMES] - prefix[start]) / (BLOCK_FRAMES as f64);
            block_energies.push(energy);
            start += HOP_FRAMES;
        }
    }

    // Gate 1: Absolute threshold (-70 LUFS -> energy >= 10^((-70 + 0.691) / 10)).
    let abs_thresh = 10.0_f64.powf((-70.0 + 0.691) / 10.0);
    let abs_passed: Vec<f64> = block_energies
        .into_iter()
        .filter(|&e| e > abs_thresh)
        .collect();
    if abs_passed.is_empty() {
        return LoudnessMeasurement {
            integrated_lufs: -90.0,
            peak_dbfs,
            is_silent: true,
        };
    }

    // Gate 2: Relative threshold (-10 LU below ungated mean).
    let mean_abs = abs_passed.iter().sum::<f64>() / (abs_passed.len() as f64);
    let rel_lufs = -0.691 + 10.0 * mean_abs.log10();
    let rel_thresh = 10.0_f64.powf(((rel_lufs - 10.0) + 0.691) / 10.0);
    let rel_passed: Vec<f64> = abs_passed
        .into_iter()
        .filter(|&e| e >= rel_thresh)
        .collect();
    let final_mean = if rel_passed.is_empty() {
        mean_abs
    } else {
        rel_passed.iter().sum::<f64>() / (rel_passed.len() as f64)
    };
    let integrated_lufs = (-0.691 + 10.0 * final_mean.max(1e-12).log10()) as f32;

    LoudnessMeasurement {
        integrated_lufs,
        peak_dbfs,
        is_silent: false,
    }
}

/// Measures a clip's trimmed `[source_start_us, source_start_us + source_span_us]` window in `pcm`.
pub fn measure_clip_slice_lufs(
    pcm_48k_stereo: &[f32],
    source_start_us: Micros,
    source_span_us: Micros,
) -> LoudnessMeasurement {
    let total_frames = pcm_48k_stereo.len() / 2;
    let start_f = (((source_start_us.max(0) as f64) / 1_000_000.0) * SAMPLE_RATE_HZ).round() as usize;
    let span_f = (((source_span_us.max(0) as f64) / 1_000_000.0) * SAMPLE_RATE_HZ).round() as usize;
    let lo = start_f.min(total_frames);
    let hi = (lo + span_f).min(total_frames);
    if hi <= lo {
        return LoudnessMeasurement {
            integrated_lufs: -90.0,
            peak_dbfs: -90.0,
            is_silent: true,
        };
    }
    measure_lufs_48k_stereo(&pcm_48k_stereo[lo * 2..hi * 2])
}

/// Normalizes every audible (unmuted) non-silent audio clip in `project` to `target_lufs`
/// (e.g. `-14.0` LUFS).
pub fn normalize_project_loudness(
    project: &mut Project,
    pcm_map: &HashMap<AssetId, Arc<Vec<f32>>>,
    target_lufs: f32,
) -> LoudnessNormalizeReport {
    let mut report = LoudnessNormalizeReport {
        target_lufs,
        adjusted_clips: Vec::new(),
        silent_clips: 0,
    };

    let muted_tracks: std::collections::HashSet<_> = project
        .audio_tracks
        .iter()
        .filter(|t| t.muted)
        .map(|t| t.id.clone())
        .collect();

    for clip in &mut project.clips {
        if clip.kind != ClipKind::Audio || muted_tracks.contains(&clip.track_id) {
            continue;
        }
        let Some(aid) = clip.asset_id.as_ref() else {
            continue;
        };
        let Some(pcm) = pcm_map.get(aid) else {
            continue;
        };
        let m = measure_clip_slice_lufs(pcm, clip.source_start_us, clip.source_span_us());
        if m.is_silent {
            report.silent_clips += 1;
            continue;
        }
        let gain_db = m.recommended_gain_db(target_lufs);
        clip.gain_db = gain_db.clamp(-60.0, 12.0);
        report
            .adjusted_clips
            .push((clip.id.clone(), m.integrated_lufs, clip.gain_db));
    }

    report
}

/// Automatically ducks background music / secondary audio clips by `duck_db` (e.g. `-14.0` dB)
/// whenever they overlap spoken dialogue clips.
///
/// Dialogue source detection priority:
/// 1. Unmuted audio clips marked `captioned == true` (e.g. Storyboard `A2` TTS voiceover or
///    transcribed speech on any track).
/// 2. Otherwise, all unmuted audio clips on the first unmuted audio track (`A1`, or `A2` when
///    `A1` is muted camera audio).
///
/// Dialogue clips themselves and muted tracks are never ducked. Returns the number of ducked clips.
pub fn apply_dialogue_ducking(project: &mut Project, duck_db: f32) -> usize {
    let muted_tracks: std::collections::HashSet<_> = project
        .audio_tracks
        .iter()
        .filter(|t| t.muted)
        .map(|t| t.id.clone())
        .collect();

    // 1. Prefer explicitly captioned unmuted audio clips (voiceover / dialogue).
    let mut dialogue_clip_ids: std::collections::HashSet<ClipId> = project
        .clips
        .iter()
        .filter(|c| {
            c.kind == ClipKind::Audio
                && c.captioned
                && c.duration_us > 0
                && !muted_tracks.contains(&c.track_id)
        })
        .map(|c| c.id.clone())
        .collect();

    // 2. Fallback: first unmuted audio track that actually contains audio clips.
    if dialogue_clip_ids.is_empty() {
        let primary_audio_id = project
            .audio_tracks
            .iter()
            .filter(|t| !t.muted)
            .find(|t| {
                project
                    .clips
                    .iter()
                    .any(|c| c.kind == ClipKind::Audio && c.track_id == t.id && c.duration_us > 0)
            })
            .map(|t| t.id.clone());

        if let Some(primary_id) = primary_audio_id {
            for c in &project.clips {
                if c.kind == ClipKind::Audio && c.track_id == primary_id && c.duration_us > 0 {
                    dialogue_clip_ids.insert(c.id.clone());
                }
            }
        }
    }

    if dialogue_clip_ids.is_empty() {
        return 0;
    }

    let dialogue_ranges: Vec<(Micros, Micros)> = project
        .clips
        .iter()
        .filter(|c| dialogue_clip_ids.contains(&c.id))
        .map(|c| (c.start_us, c.end_us()))
        .collect();

    let clamped_duck = duck_db.clamp(-36.0, -3.0);
    let mut ducked = 0usize;
    for clip in &mut project.clips {
        if clip.kind != ClipKind::Audio
            || muted_tracks.contains(&clip.track_id)
            || dialogue_clip_ids.contains(&clip.id)
        {
            continue;
        }
        let overlaps = dialogue_ranges
            .iter()
            .any(|&(s, e)| clip.start_us < e && clip.end_us() > s);
        if overlaps {
            clip.gain_db = clip.gain_db.min(clamped_duck);
            ducked += 1;
        }
    }
    ducked
}

fn upsert_keyframe(track: &mut KeyframeTrack, time_us: Micros, value: f32, easing: EasingKind) {
    if !value.is_finite() {
        return;
    }
    let t = time_us.max(0);
    if let Some(existing) = track.points.iter_mut().find(|k| k.time_us == t) {
        existing.value = value;
        existing.easing = easing;
    } else {
        track.points.push(Keyframe {
            time_us: t,
            value,
            easing,
        });
        track.points.sort_by_key(|k| k.time_us);
    }
}

/// Applies non-destructive, windowed `volume_db` keyframe ducking to unmuted background audio
/// clips that overlap the specified `dialogue_clip_ids`.
///
/// Unlike [`apply_dialogue_ducking`], this leaves `clip.gain_db` untouched and writes smooth
/// `EaseInOut` fade-in / fade-out ramps on `clip.keyframes.volume_db` only across overlapping
/// dialogue windows, merging cleanly with any pre-existing volume automation or prior takes.
pub fn apply_windowed_ducking_for_clips(
    project: &mut Project,
    dialogue_clip_ids: &HashSet<ClipId>,
    duck_db: f32,
    fade_in_us: Micros,
    fade_out_us: Micros,
) -> usize {
    if dialogue_clip_ids.is_empty() {
        return 0;
    }

    let clamped_duck = if duck_db.is_finite() {
        duck_db.clamp(-36.0, -1.0)
    } else {
        -10.0
    };
    let fade_in_us = fade_in_us.max(0);
    let fade_out_us = fade_out_us.max(0);

    let muted_tracks: HashSet<_> = project
        .audio_tracks
        .iter()
        .filter(|t| t.muted)
        .map(|t| t.id.clone())
        .collect();

    let mut dialogue_ranges: Vec<(Micros, Micros)> = project
        .clips
        .iter()
        .filter(|c| {
            dialogue_clip_ids.contains(&c.id)
                && c.duration_us > 0
                && !muted_tracks.contains(&c.track_id)
        })
        .map(|c| (c.start_us, c.end_us()))
        .collect();

    if dialogue_ranges.is_empty() {
        return 0;
    }
    dialogue_ranges.sort_unstable();

    let mut ducked = 0usize;
    for clip in &mut project.clips {
        if clip.kind != ClipKind::Audio
            || clip.duration_us <= 0
            || muted_tracks.contains(&clip.track_id)
            || dialogue_clip_ids.contains(&clip.id)
        {
            continue;
        }

        let clip_start = clip.start_us;
        let clip_end = clip.end_us();
        let clip_dur = clip.duration_us;
        let mut touched = false;

        for &(dlg_start, dlg_end) in &dialogue_ranges {
            if clip_start >= dlg_end || clip_end <= dlg_start {
                continue;
            }
            let local_start = dlg_start.saturating_sub(clip_start).clamp(0, clip_dur);
            let local_end = dlg_end.saturating_sub(clip_start).clamp(0, clip_dur);
            if local_end <= local_start {
                continue;
            }

            let ramp_in = local_start.saturating_sub(fade_in_us.max(1)).max(0);
            let ramp_out = local_end.saturating_add(fade_out_us.max(1)).min(clip_dur);

            let keyframes = clip.keyframes.get_or_insert_with(ClipKeyframes::default);
            let vol = &mut keyframes.volume_db;

            let existing_ramp_in = vol.evaluate(ramp_in).unwrap_or(0.0);
            let existing_start = vol.evaluate(local_start).unwrap_or(0.0);
            let existing_end = vol.evaluate(local_end).unwrap_or(0.0);
            let existing_ramp_out = vol.evaluate(ramp_out).unwrap_or(0.0);

            for pt in &mut vol.points {
                if pt.time_us > local_start && pt.time_us < local_end {
                    pt.value = pt.value.min(clamped_duck);
                }
            }

            if local_start > 0 {
                if ramp_in < local_start {
                    upsert_keyframe(vol, ramp_in, existing_ramp_in, EasingKind::EaseInOut);
                }
                upsert_keyframe(
                    vol,
                    local_start,
                    existing_start.min(clamped_duck),
                    EasingKind::EaseInOut,
                );
            } else {
                upsert_keyframe(
                    vol,
                    0,
                    existing_start.min(clamped_duck),
                    EasingKind::EaseInOut,
                );
            }

            if local_end < clip_dur {
                upsert_keyframe(
                    vol,
                    local_end,
                    existing_end.min(clamped_duck),
                    EasingKind::EaseInOut,
                );
                if ramp_out > local_end {
                    upsert_keyframe(vol, ramp_out, existing_ramp_out, EasingKind::EaseInOut);
                }
            } else {
                upsert_keyframe(
                    vol,
                    local_end,
                    existing_end.min(clamped_duck),
                    EasingKind::EaseInOut,
                );
            }

            touched = true;
        }

        if touched {
            ducked += 1;
        }
    }

    ducked
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::{Clip, MediaAsset, MediaKind, TrackKind};

    #[test]
    fn dialogue_ducking_uses_unmuted_captioned_a2_when_a1_is_muted() {
        let mut p = Project::new("duck_test");
        while p.audio_tracks.len() < 3 {
            p.add_track(TrackKind::Audio);
        }
        p.audio_tracks[0].muted = true; // Muted camera A1
        let a1 = p.audio_tracks[0].id.clone();
        let a2 = p.audio_tracks[1].id.clone(); // Voiceover A2
        let a3 = p.audio_tracks[2].id.clone(); // BGM A3

        let aid = AssetId::new();
        p.assets.push(MediaAsset {
            id: aid.clone(),
            path: "/tmp/dummy.wav".into(),
            relative_path: None,
            name: "dummy.wav".into(),
            kind: MediaKind::Audio,
            duration_us: 10_000_000,
            width: 0,
            height: 0,
            fps: project_model::time::FrameRate { num: 30, den: 1 },
            has_audio: true,
        });

        // Linked muted A1 clip spans 0..10s
        let mut c1 = Clip::new(a1, ClipKind::Audio, Some(aid.clone()), 0, 10_000_000);
        c1.gain_db = 0.0;
        let c1_id = c1.id.clone();
        p.clips.push(c1);

        // Captioned VO clip on A2 spans 1..5s
        let mut c2 = Clip::new(a2, ClipKind::Audio, Some(aid.clone()), 1_000_000, 4_000_000);
        c2.captioned = true;
        c2.gain_db = 0.0;
        let c2_id = c2.id.clone();
        p.clips.push(c2);

        // BGM clip on A3 spans 0..10s (overlaps VO)
        let mut c3 = Clip::new(a3.clone(), ClipKind::Audio, Some(aid.clone()), 0, 10_000_000);
        c3.gain_db = -3.0;
        let c3_id = c3.id.clone();
        p.clips.push(c3);

        // Pure chorus clip on A3 spans 6..9s (does NOT overlap VO!)
        let mut c4 = Clip::new(a3, ClipKind::Audio, Some(aid), 6_000_000, 3_000_000);
        c4.gain_db = 0.0;
        let c4_id = c4.id.clone();
        p.clips.push(c4);

        let ducked = apply_dialogue_ducking(&mut p, -14.0);
        assert_eq!(ducked, 1, "only overlapping BGM clip should be ducked");
        assert_eq!(p.clip(&c1_id).unwrap().gain_db, 0.0, "muted A1 untouched");
        assert_eq!(p.clip(&c2_id).unwrap().gain_db, 0.0, "VO A2 never ducked");
        assert_eq!(p.clip(&c3_id).unwrap().gain_db, -14.0, "overlapping BGM ducked");
        assert_eq!(p.clip(&c4_id).unwrap().gain_db, 0.0, "non-overlapping chorus stays full volume");
    }

    #[test]
    fn windowed_ducking_opening_hook_ducks_only_voiceover_span_and_ramps_back() {
        let mut p = Project::new("windowed_duck_opening_hook");
        while p.audio_tracks.len() < 2 {
            p.add_track(TrackKind::Audio);
        }
        let a1 = p.audio_tracks[0].id.clone();
        let a2 = p.audio_tracks[1].id.clone();

        let aid = AssetId::new();
        p.assets.push(MediaAsset {
            id: aid.clone(),
            path: "/tmp/bgm.wav".into(),
            relative_path: None,
            name: "bgm.wav".into(),
            kind: MediaKind::Audio,
            duration_us: 60_000_000,
            width: 0,
            height: 0,
            fps: project_model::time::FrameRate { num: 30, den: 1 },
            has_audio: true,
        });

        let mut bgm = Clip::new(a1, ClipKind::Audio, Some(aid.clone()), 0, 60_000_000);
        bgm.gain_db = 0.0;
        let bgm_id = bgm.id.clone();
        p.clips.push(bgm);

        let mut vo = Clip::new(a2, ClipKind::Audio, Some(aid), 0, 5_000_000);
        vo.gain_db = 0.0;
        let vo_id = vo.id.clone();
        p.clips.push(vo);

        let ducked = apply_windowed_ducking_for_clips(
            &mut p,
            &std::collections::HashSet::from([vo_id.clone()]),
            -10.0,
            250_000,
            400_000,
        );
        assert_eq!(ducked, 1);

        let vo_clip = p.clip(&vo_id).unwrap();
        assert_eq!(vo_clip.keyframes, None, "voiceover clip itself must not be ducked");

        let bgm_clip = p.clip(&bgm_id).unwrap();
        assert_eq!(bgm_clip.gain_db, 0.0, "BGM clip static gain_db must remain unchanged");
        let vol = &bgm_clip
            .keyframes
            .as_ref()
            .expect("BGM should have volume_db keyframes")
            .volume_db;
        assert_eq!(vol.evaluate(0), Some(-10.0));
        assert_eq!(vol.evaluate(4_900_000), Some(-10.0));
        let mid_ramp = vol
            .evaluate(5_200_000)
            .expect("mid-ramp evaluation should exist");
        assert!(
            mid_ramp > -10.0 && mid_ramp < 0.0,
            "expected mid-ramp strictly between -10.0 and 0.0, got {mid_ramp}"
        );
        assert_eq!(vol.evaluate(5_400_000), Some(0.0));
        assert_eq!(vol.evaluate(30_000_000), Some(0.0));
    }

    #[test]
    fn windowed_ducking_mid_song_and_multi_take_merge_preserves_both_windows() {
        let mut p = Project::new("windowed_duck_multi_take");
        while p.audio_tracks.len() < 2 {
            p.add_track(TrackKind::Audio);
        }
        let a1 = p.audio_tracks[0].id.clone();
        let a2 = p.audio_tracks[1].id.clone();

        let aid = AssetId::new();
        p.assets.push(MediaAsset {
            id: aid.clone(),
            path: "/tmp/bgm.wav".into(),
            relative_path: None,
            name: "bgm.wav".into(),
            kind: MediaKind::Audio,
            duration_us: 60_000_000,
            width: 0,
            height: 0,
            fps: project_model::time::FrameRate { num: 30, den: 1 },
            has_audio: true,
        });

        let mut bgm = Clip::new(a1, ClipKind::Audio, Some(aid.clone()), 0, 60_000_000);
        bgm.gain_db = 0.0;
        let bgm_id = bgm.id.clone();
        p.clips.push(bgm);

        let take1 = Clip::new(
            a2.clone(),
            ClipKind::Audio,
            Some(aid.clone()),
            10_000_000,
            5_000_000,
        );
        let take1_id = take1.id.clone();
        p.clips.push(take1);

        let take2 = Clip::new(a2, ClipKind::Audio, Some(aid), 25_000_000, 5_000_000);
        let take2_id = take2.id.clone();
        p.clips.push(take2);

        let d1 = apply_windowed_ducking_for_clips(
            &mut p,
            &std::collections::HashSet::from([take1_id]),
            -10.0,
            250_000,
            400_000,
        );
        assert_eq!(d1, 1);

        let d2 = apply_windowed_ducking_for_clips(
            &mut p,
            &std::collections::HashSet::from([take2_id]),
            -10.0,
            250_000,
            400_000,
        );
        assert_eq!(d2, 1);

        let vol = &p
            .clip(&bgm_id)
            .unwrap()
            .keyframes
            .as_ref()
            .expect("BGM should have merged volume_db keyframes")
            .volume_db;
        assert_eq!(vol.evaluate(9_500_000), Some(0.0));
        assert_eq!(vol.evaluate(12_000_000), Some(-10.0));
        assert_eq!(vol.evaluate(20_000_000), Some(0.0));
        assert_eq!(vol.evaluate(27_000_000), Some(-10.0));
        assert_eq!(vol.evaluate(31_000_000), Some(0.0));
    }

    #[test]
    fn windowed_ducking_zero_fades_preserves_full_volume_outside_window() {
        let mut p = Project::new("windowed_duck_zero_fades");
        while p.audio_tracks.len() < 2 {
            p.add_track(TrackKind::Audio);
        }
        let a1 = p.audio_tracks[0].id.clone();
        let a2 = p.audio_tracks[1].id.clone();

        let aid = AssetId::new();
        p.assets.push(MediaAsset {
            id: aid.clone(),
            path: "/tmp/bgm.wav".into(),
            relative_path: None,
            name: "bgm.wav".into(),
            kind: MediaKind::Audio,
            duration_us: 60_000_000,
            width: 0,
            height: 0,
            fps: project_model::time::FrameRate { num: 30, den: 1 },
            has_audio: true,
        });

        let mut bgm = Clip::new(a1, ClipKind::Audio, Some(aid.clone()), 0, 60_000_000);
        bgm.gain_db = 0.0;
        let bgm_id = bgm.id.clone();
        p.clips.push(bgm);

        let vo = Clip::new(a2, ClipKind::Audio, Some(aid), 10_000_000, 5_000_000);
        let vo_id = vo.id.clone();
        p.clips.push(vo);

        let ducked = apply_windowed_ducking_for_clips(
            &mut p,
            &std::collections::HashSet::from([vo_id]),
            -10.0,
            0,
            0,
        );
        assert_eq!(ducked, 1);

        let vol = &p
            .clip(&bgm_id)
            .unwrap()
            .keyframes
            .as_ref()
            .expect("BGM should have volume_db keyframes")
            .volume_db;
        assert_eq!(vol.evaluate(0), Some(0.0));
        assert_eq!(vol.evaluate(9_999_999), Some(0.0));
        assert_eq!(vol.evaluate(10_000_000), Some(-10.0));
        assert_eq!(vol.evaluate(12_500_000), Some(-10.0));
        assert_eq!(vol.evaluate(15_000_000), Some(-10.0));
        assert_eq!(vol.evaluate(15_000_001), Some(0.0));
        assert_eq!(vol.evaluate(60_000_000), Some(0.0));
    }
}
