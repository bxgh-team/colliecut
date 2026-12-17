use std::collections::HashSet;
use std::path::{Path, PathBuf};

use audio_engine::{
    AudioInputDeviceInfo, InputChannelMode, InputLevels, apply_windowed_ducking_for_clips,
};
use media_engine::probe_media;
use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{AssetId, AudioEnhance, ClipId, MediaAsset, MediaKind, TrackId, TrackKind};

use crate::i18n::{Lang, TextKey, tr};
use crate::state::EditorState;

/// Live red timeline overlay representing an in-progress voiceover recording take.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingTimelineOverlay {
    pub start_us: Micros,
    pub duration_us: Micros,
    pub target_track_id: Option<TrackId>,
    pub peaks: Vec<f32>,
}

/// UI lifecycle phase of the inline voiceover recording bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoiceoverBarPhase {
    #[default]
    Idle,
    Countdown {
        remaining_secs: u8,
    },
    Recording {
        elapsed_us: Micros,
    },
}

/// UI state for timeline voiceover microphone recording.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceoverUiState {
    pub open: bool,
    pub phase: VoiceoverBarPhase,
    pub devices: Vec<AudioInputDeviceInfo>,
    pub selected_device_id: Option<String>,
    pub channel_mode: InputChannelMode,
    pub input_levels: InputLevels,
    pub countdown_enabled: bool,
    pub mute_timeline: bool,
    pub auto_duck_bgm: bool,
    pub clear_voice_enhance: bool,
    pub error_message: Option<String>,
    pub silent_hint: bool,
    pub active_overlay: Option<RecordingTimelineOverlay>,
}

impl Default for VoiceoverUiState {
    fn default() -> Self {
        Self {
            open: false,
            phase: VoiceoverBarPhase::Idle,
            devices: Vec::new(),
            selected_device_id: None,
            channel_mode: InputChannelMode::default(),
            input_levels: InputLevels::default(),
            countdown_enabled: true,
            mute_timeline: true,
            auto_duck_bgm: true,
            clear_voice_enhance: true,
            error_message: None,
            silent_hint: false,
            active_overlay: None,
        }
    }
}

/// Resolves the output WAV path for a new voiceover recording without creating directories on disk.
///
/// - Saved project (`/path/to/my_mv.ccut.json`) -> `/path/to/my_mv_recordings/voiceover_<timestamp>.wav`
///   (stripping `.ccut.json` when present, otherwise falling back to `file_stem()`).
/// - Unsaved project (`None`) -> `<default_library_dir>/Recordings/voiceover_<timestamp>.wav`.
/// - On filename collision, disambiguates with `_2`, `_3`, ... until a non-existent path is found.
pub fn resolve_recording_output_path(
    project_path: Option<&Path>,
    default_library_dir: &Path,
    timestamp_str: &str,
) -> PathBuf {
    let base_dir = match project_path {
        Some(proj_path) => {
            let parent = match proj_path.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            let raw_name = proj_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let stem = if let Some(stripped) = raw_name.strip_suffix(".ccut.json") {
                stripped
            } else {
                proj_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("project")
            };
            let stem = if stem.is_empty() { "project" } else { stem };
            parent.join(format!("{stem}_recordings"))
        }
        None => default_library_dir.join("Recordings"),
    };

    let candidate = base_dir.join(format!("voiceover_{timestamp_str}.wav"));
    if !candidate.exists() {
        return candidate;
    }
    for n in 2usize.. {
        let next = base_dir.join(format!("voiceover_{timestamp_str}_{n}.wav"));
        if !next.exists() {
            return next;
        }
    }
    unreachable!("usize collision loop exhausted")
}

/// Minimum duration (100 ms) required for a voiceover take to be committed onto the timeline.
pub const MIN_RECORDING_DURATION_US: Micros = 100_000;

/// Computes the live timeline playhead position during active voiceover recording.
///
/// - While synchronized playback is actively running (`playback_is_playing == true`), follows
///   `playback_pos_us.max(record_start_us)` so audio/video stay tightly locked.
/// - Once playback pauses at the end of the timeline or on an empty project
///   (`playback_is_playing == false`), advances continuously from `record_start_us + elapsed_us`
///   without ever clamping back to `project.duration_us()`.
pub fn compute_recording_playhead_us(
    record_start_us: Micros,
    elapsed_us: Micros,
    playback_pos_us: Micros,
    playback_is_playing: bool,
) -> Micros {
    let start = record_start_us.max(0);
    if playback_is_playing {
        playback_pos_us.max(start)
    } else {
        start.saturating_add(elapsed_us.max(0))
    }
}

impl EditorState {
    /// Inserts a recorded microphone voiceover WAV at `start_us` as **1 atomic Undo step**,
    /// placing it on the first unlocked non-overlapping audio track (or creating a new one),
    /// optionally applying windowed `volume_db` keyframe ducking (`-10 dB`, 250ms/400ms ramps)
    /// to overlapping BGM clips, returning the playhead to `start_us`, and selecting the clip.
    pub fn insert_recorded_voiceover(
        &mut self,
        wav_path: &Path,
        start_us: Micros,
        fallback_duration_us: Micros,
        auto_duck_bgm: bool,
        clear_voice_enhance: bool,
        all_silent: bool,
    ) -> Result<(ClipId, usize), String> {
        let info = probe_media(wav_path)
            .map_err(|e| format!("failed to probe recorded voiceover wav: {e}"))?;
        let name = wav_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "voiceover.wav".to_string());
        let duration_us = if info.duration_us > 0 {
            info.duration_us
        } else {
            fallback_duration_us.max(1)
        };
        let asset = MediaAsset {
            id: AssetId::new(),
            path: wav_path.to_string_lossy().into_owned(),
            relative_path: None,
            name,
            kind: MediaKind::Audio,
            duration_us,
            width: info.width,
            height: info.height,
            fps: info.fps,
            has_audio: true,
        };
        let asset_for_cache = asset.clone();
        let start_us = start_us.max(0);
        let mut created_clip_id: Option<ClipId> = None;
        let mut ducked_count: usize = 0;

        self.commit_edit("Record Voiceover", |project| {
            let end_us = start_us.saturating_add(asset.duration_us.max(1));
            let target_track = project
                .audio_tracks
                .iter()
                .find(|t| {
                    !t.locked
                        && !project.clips.iter().any(|c| {
                            c.track_id == t.id
                                && c.start_us < end_us
                                && c.end_us() > start_us
                        })
                })
                .map(|t| t.id.clone())
                .unwrap_or_else(|| project.add_track(TrackKind::Audio));

            let asset_id = asset.id.clone();
            project.assets.push(asset);

            let inserted = project.insert_asset_at(&asset_id, Some(&target_track), start_us);
            created_clip_id = inserted.first().cloned();

            if clear_voice_enhance
                && let Some(ref cid) = created_clip_id
                && let Some(clip) = project.clip_mut(cid)
            {
                clip.audio_enhance = AudioEnhance::clear_voice();
            }

            if auto_duck_bgm
                && let Some(ref cid) = created_clip_id
            {
                let dialogue_ids = HashSet::from([cid.clone()]);
                ducked_count = apply_windowed_ducking_for_clips(
                    project,
                    &dialogue_ids,
                    -10.0,
                    250_000,
                    400_000,
                );
            }
        });

        let clip_id = created_clip_id
            .ok_or_else(|| "failed to place recorded voiceover clip on timeline".to_string())?;
        self.asset_cache.load_asset_extras(&asset_for_cache);
        self.select_clip(&clip_id, false, false);
        self.playhead_us = start_us;
        self.voiceover.silent_hint = all_silent;

        let dur_s = asset_for_cache.duration_us as f64 / MICROS_PER_SEC as f64;
        self.status_message = Some(match self.lang {
            Lang::ZhCn => {
                let mut msg = format!("已录制配音并插入时间线 ({dur_s:.1}s)");
                if ducked_count > 0 {
                    msg.push_str(&format!(" · 已自动压低 {ducked_count} 段背景音"));
                }
                if all_silent {
                    msg.push_str(&format!(
                        " · {}",
                        tr(Lang::ZhCn, TextKey::VoiceoverSilentHint)
                    ));
                }
                msg
            }
            Lang::En => {
                let mut msg = format!("Voiceover recorded & inserted ({dur_s:.1}s)");
                if ducked_count > 0 {
                    let noun = if ducked_count == 1 { "clip" } else { "clips" };
                    msg.push_str(&format!(" · ducked {ducked_count} BGM {noun}"));
                }
                if all_silent {
                    msg.push_str(&format!(
                        " · {}",
                        tr(Lang::En, TextKey::VoiceoverSilentHint)
                    ));
                }
                msg
            }
        });

        Ok((clip_id, ducked_count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::time::FrameRate;

    #[test]
    fn resolve_recording_output_path_handles_saved_unsaved_and_collisions() {
        let base = std::env::temp_dir().join(format!(
            "colliecut_rec_path_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let lib_dir = base.join("library");
        let saved_proj = base.join("my_mv.ccut.json");
        let ts = "20261216_150000";

        let p1 = resolve_recording_output_path(Some(&saved_proj), &lib_dir, ts);
        assert_eq!(
            p1,
            base.join("my_mv_recordings")
                .join("voiceover_20261216_150000.wav")
        );

        let unsaved = resolve_recording_output_path(None, &lib_dir, ts);
        assert_eq!(
            unsaved,
            lib_dir
                .join("Recordings")
                .join("voiceover_20261216_150000.wav")
        );

        // Collision disambiguation: existing base file -> _2, existing _2 -> _3
        std::fs::create_dir_all(p1.parent().unwrap()).unwrap();
        std::fs::write(&p1, b"stub").unwrap();
        let p2 = resolve_recording_output_path(Some(&saved_proj), &lib_dir, ts);
        assert_eq!(
            p2,
            base.join("my_mv_recordings")
                .join("voiceover_20261216_150000_2.wav")
        );

        std::fs::write(&p2, b"stub").unwrap();
        let p3 = resolve_recording_output_path(Some(&saved_proj), &lib_dir, ts);
        assert_eq!(
            p3,
            base.join("my_mv_recordings")
                .join("voiceover_20261216_150000_3.wav")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn insert_recorded_voiceover_atomic_undo_track_conflict_and_windowed_duck() {
        let base = std::env::temp_dir().join(format!(
            "colliecut_rec_insert_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let sample_rate = 48_000u32;

        // Write a 30s synthetic BGM WAV
        let bgm_path = base.join("bgm.wav");
        {
            let mut writer =
                audio_engine::recorder::StreamingWavWriter::create(&bgm_path, sample_rate)
                    .unwrap();
            let chunk = vec![0.1_f32; 48_000];
            for _ in 0..30 {
                writer.write_samples(&chunk).unwrap();
            }
            writer.finish().unwrap();
        }

        // Write a 3s synthetic voiceover WAV
        let vo_path = base.join("voiceover_20261216_150000.wav");
        {
            let mut writer =
                audio_engine::recorder::StreamingWavWriter::create(&vo_path, sample_rate)
                    .unwrap();
            let samples: Vec<f32> = (0..(sample_rate as usize * 3))
                .map(|i| {
                    let t = i as f32 / sample_rate as f32;
                    (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.25
                })
                .collect();
            writer.write_samples(&samples).unwrap();
            writer.finish().unwrap();
        }

        let mut state = EditorState::new();
        let a1_id = state.active_project().audio_tracks[0].id.clone();
        let bgm_asset = MediaAsset {
            id: AssetId::new(),
            path: bgm_path.to_string_lossy().into_owned(),
            relative_path: None,
            name: "bgm.wav".to_string(),
            kind: MediaKind::Audio,
            duration_us: 30_000_000,
            width: 0,
            height: 0,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: true,
        };
        let bgm_asset_id = bgm_asset.id.clone();
        let mut bgm_clip_id: Option<ClipId> = None;
        state.commit_edit("Add BGM", |p| {
            p.assets.push(bgm_asset);
            let inserted = p.insert_asset_at(&bgm_asset_id, Some(&a1_id), 0);
            bgm_clip_id = inserted.first().cloned();
        });
        let bgm_clip_id = bgm_clip_id.expect("BGM clip on A1");
        let initial_audio_tracks = state.active_project().audio_tracks.len();
        assert!(state.active_project().clip(&bgm_clip_id).unwrap().keyframes.is_none());

        // Simulate playhead having advanced during recording; insertion must return it to start_us (0)
        state.playhead_us = 3_000_000;

        let (vo_clip_id, ducked) = state
            .insert_recorded_voiceover(&vo_path, 0, 3_000_000, true, true, false)
            .expect("insert_recorded_voiceover should succeed");
        assert_eq!(ducked, 1);
        assert!(state.selected_clips.contains(&vo_clip_id));
        assert_eq!(state.playhead_us, 0);

        // Voiceover must land on A2 (no overlap on A1)
        let proj = state.active_project();
        assert!(proj.audio_tracks.len() >= 2);
        let a2_id = proj.audio_tracks[1].id.clone();
        let vo_clip = proj.clip(&vo_clip_id).expect("voiceover clip");
        assert_eq!(vo_clip.track_id, a2_id);
        assert_eq!(vo_clip.start_us, 0);
        assert_eq!(vo_clip.duration_us, 3_000_000);

        // A1 BGM clip should duck [0..3s] to -10.0 dB and restore 0.0 dB by 3.4s
        let bgm_clip = proj.clip(&bgm_clip_id).expect("BGM clip");
        let vol_kf = &bgm_clip
            .keyframes
            .as_ref()
            .expect("BGM keyframes should exist")
            .volume_db;
        assert!((vol_kf.evaluate(0).unwrap() - (-10.0)).abs() < 1e-3);
        assert!((vol_kf.evaluate(1_500_000).unwrap() - (-10.0)).abs() < 1e-3);
        assert!((vol_kf.evaluate(3_000_000).unwrap() - (-10.0)).abs() < 1e-3);
        assert!((vol_kf.evaluate(3_400_000).unwrap() - 0.0).abs() < 1e-3);

        // Single Undo removes A2 clip + recorded asset AND restores A1 keyframes to None
        assert!(state.undo());
        let after_undo = state.active_project();
        assert!(after_undo.clip(&vo_clip_id).is_none());
        assert_eq!(after_undo.assets.len(), 1);
        assert_eq!(after_undo.assets[0].id, bgm_asset_id);
        assert_eq!(after_undo.audio_tracks.len(), initial_audio_tracks);
        assert!(after_undo.clip(&bgm_clip_id).unwrap().keyframes.is_none());

        // When all existing audio tracks are occupied or locked, creates a new audio track atomically
        state.commit_edit("Lock A2", |p| {
            for t in p.audio_tracks.iter_mut().skip(1) {
                t.locked = true;
            }
        });
        let (vo2_id, ducked2) = state
            .insert_recorded_voiceover(&vo_path, 0, 3_000_000, false, false, true)
            .expect("insert_recorded_voiceover should create new track when existing tracks conflict/locked");
        assert_eq!(ducked2, 0);
        assert!(state.voiceover.silent_hint);
        assert_eq!(
            state.active_project().audio_tracks.len(),
            initial_audio_tracks + 1
        );
        let new_track_id = state.active_project().audio_tracks[initial_audio_tracks]
            .id
            .clone();
        assert_eq!(
            state.active_project().clip(&vo2_id).unwrap().track_id,
            new_track_id
        );
        assert!(state.undo());
        assert_eq!(state.active_project().audio_tracks.len(), initial_audio_tracks);
        assert!(state.active_project().clip(&vo2_id).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn macos_package_script_contains_microphone_usage_description() {
        let script_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/package-macos.sh");
        let content = std::fs::read_to_string(&script_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", script_path.display()));
        assert!(
            content.contains("<key>NSMicrophoneUsageDescription</key>"),
            "scripts/package-macos.sh Info.plist must declare NSMicrophoneUsageDescription"
        );
    }

    #[test]
    fn compute_recording_playhead_advances_past_timeline_end_and_on_empty_project() {
        assert_eq!(MIN_RECORDING_DURATION_US, 100_000);

        // While playback is actively playing, follow playback_pos_us (never regressing before record_start_us).
        assert_eq!(
            compute_recording_playhead_us(0, 4_180_000, 4_200_000, true),
            4_200_000
        );
        assert_eq!(
            compute_recording_playhead_us(5_000_000, 150_000, 4_800_000, true),
            5_000_000
        );

        // Once playback pauses at the end of the timeline, continue advancing from record_start_us + elapsed_us
        // without clamping back to project.duration_us().
        assert_eq!(
            compute_recording_playhead_us(10_000_000, 3_500_000, 10_000_000, false),
            13_500_000
        );

        // On an empty project (duration == 0, playback never starts), advance smoothly from 0 + elapsed_us.
        assert_eq!(
            compute_recording_playhead_us(0, 2_750_000, 0, false),
            2_750_000
        );
    }

    #[test]
    fn insert_recorded_voiceover_applies_clear_voice_enhance_when_enabled() {
        assert!(
            VoiceoverUiState::default().clear_voice_enhance,
            "VoiceoverUiState::default().clear_voice_enhance should default to true"
        );

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "colliecut_rec_clear_voice_test_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&base).unwrap();

        let sample_rate = 48_000u32;
        let vo_path = base.join("voiceover_clear_voice.wav");
        {
            let mut writer =
                audio_engine::recorder::StreamingWavWriter::create(&vo_path, sample_rate)
                    .unwrap();
            let samples = vec![0.15_f32; sample_rate as usize * 2];
            writer.write_samples(&samples).unwrap();
            writer.finish().unwrap();
        }

        let mut state = EditorState::new();
        assert_eq!(state.history.undo_len(), 0);

        // When clear_voice_enhance == true, recorded clip gets AudioEnhance::clear_voice() atomically.
        let (vo_enhanced_id, _) = state
            .insert_recorded_voiceover(&vo_path, 0, 2_000_000, false, true, false)
            .expect("insert with clear_voice_enhance=true should succeed");
        assert_eq!(state.history.undo_len(), 1);
        assert_eq!(
            state
                .active_project()
                .clip(&vo_enhanced_id)
                .expect("recorded clip")
                .audio_enhance,
            project_model::AudioEnhance::clear_voice()
        );

        // Single Undo removes the clip + asset + enhance cleanly.
        assert!(state.undo());
        assert!(state.active_project().clip(&vo_enhanced_id).is_none());
        assert_eq!(state.history.undo_len(), 0);

        // When clear_voice_enhance == false, recorded clip gets AudioEnhance::default().
        let (vo_raw_id, _) = state
            .insert_recorded_voiceover(&vo_path, 0, 2_000_000, false, false, false)
            .expect("insert with clear_voice_enhance=false should succeed");
        assert_eq!(state.history.undo_len(), 1);
        assert_eq!(
            state
                .active_project()
                .clip(&vo_raw_id)
                .expect("recorded clip")
                .audio_enhance,
            project_model::AudioEnhance::default()
        );
        assert!(state.undo());
        assert!(state.active_project().clip(&vo_raw_id).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }
}
