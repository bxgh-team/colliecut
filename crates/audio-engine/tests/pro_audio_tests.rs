use std::collections::HashMap;
use std::sync::Arc;

use audio_engine::{
    AudioMeters, SCRUB_GRAIN_FRAMES_48K, ScrubGrainSlot, apply_dialogue_ducking, hann_window,
    measure_lufs_48k_stereo, normalize_project_loudness, render_clip_pcm_48k,
};
use project_model::{
    AssetId, ClipKind, MediaAsset, MediaKind, Project, SpeedRamp, TrackKind, time::FrameRate,
};

fn sine_48k_stereo(freq_hz: f32, amp: f32, secs: f32) -> Vec<f32> {
    let frames = (48_000.0 * secs) as usize;
    let mut pcm = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f32 / 48_000.0;
        let s = amp * (std::f32::consts::TAU * freq_hz * t).sin();
        pcm.push(s);
        pcm.push(s);
    }
    pcm
}

#[test]
fn lufs_measurement_normalizes_quiet_clip_to_target_and_ducks_bgm() {
    // Quiet 1 kHz tone (-26 dBFS peak -> ~ -29 LUFS)
    let quiet = sine_48k_stereo(1000.0, 0.05, 1.5);
    let m = measure_lufs_48k_stereo(&quiet);
    assert!(!m.is_silent);
    assert!(
        m.integrated_lufs < -24.0 && m.integrated_lufs > -33.0,
        "expected quiet tone around -28 LUFS, got {}",
        m.integrated_lufs
    );

    let gain = m.recommended_gain_db(-14.0);
    assert!(gain > 8.0 && gain <= 18.0, "expected positive boost, got {gain}");

    // Verify project loudness normalization + dialogue ducking on A2
    let mut proj = Project::new("Mix");
    let a1 = proj.audio_tracks[0].id.clone();
    let a2 = proj.audio_tracks[1].id.clone();
    let voice_id = proj.add_asset(MediaAsset {
        id: AssetId::new(),
        path: "/tmp/voice.wav".into(),
        relative_path: None,
        name: "voice.wav".into(),
        kind: MediaKind::Audio,
        duration_us: 1_500_000,
        width: 0,
        height: 0,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    });
    let bgm_id = proj.add_asset(MediaAsset {
        id: AssetId::new(),
        path: "/tmp/bgm.wav".into(),
        relative_path: None,
        name: "bgm.wav".into(),
        kind: MediaKind::Audio,
        duration_us: 1_500_000,
        width: 0,
        height: 0,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    });
    proj.clips.push(project_model::Clip::new(
        a1,
        ClipKind::Audio,
        Some(voice_id.clone()),
        0,
        1_500_000,
    ));
    proj.clips.push(project_model::Clip::new(
        a2,
        ClipKind::Audio,
        Some(bgm_id.clone()),
        0,
        1_500_000,
    ));
    assert_eq!(proj.tracks(TrackKind::Audio).len(), 2);

    let mut pcm_map = HashMap::new();
    pcm_map.insert(voice_id, Arc::new(quiet));
    pcm_map.insert(bgm_id, Arc::new(sine_48k_stereo(220.0, 0.4, 1.5)));

    let report = normalize_project_loudness(&mut proj, &pcm_map, -14.0);
    assert_eq!(report.adjusted_clips.len(), 2);
    assert!(proj.clips[0].gain_db > 5.0);

    let ducked = apply_dialogue_ducking(&mut proj, -14.0);
    assert_eq!(ducked, 1);
    assert!(proj.clips[1].gain_db <= -14.0);
}

#[test]
fn render_clip_pcm_supports_reverse_and_speed_ramp() {
    // Linear ramp PCM: sample k has value k / N
    let frames = 48_000usize;
    let mut pcm = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let v = i as f32 / frames as f32;
        pcm.push(v);
        pcm.push(v);
    }

    // Reversed 1.0s clip starts near 1.0 and descends toward 0.0!
    let rev = render_clip_pcm_48k(&pcm, 0, 1_000_000, 1.0, None, true);
    assert_eq!(rev.len(), frames * 2);
    assert!(rev[0] > 0.95 && rev[(frames - 1) * 2] < 0.05);

    // Speed-ramped clip renders cleanly with exact requested duration
    let ramp = SpeedRamp::hero_slowmo(0.0, 1.0);
    let warped = render_clip_pcm_48k(&pcm, 0, 1_000_000, 0.5, Some(ramp), false);
    assert_eq!(warped.len(), frames * 2);
    assert!(warped[0] < warped[(frames - 1) * 2]);
}

#[test]
fn vu_meters_and_scrub_grain_trigger_work_lock_free() {
    let meters = AudioMeters::new();
    assert_eq!(meters.snapshot_db().left_peak_db, -60.0);

    let loud = sine_48k_stereo(440.0, 0.5, 0.05);
    meters.update_from_interleaved(&loud);
    let snap = meters.snapshot_db();
    assert!(snap.left_peak_db > -7.0 && snap.left_peak_db < -5.0);
    assert!(snap.right_rms_db > -10.5 && snap.right_rms_db < -7.5);

    for _ in 0..40 {
        meters.decay_to_silence();
    }
    assert_eq!(meters.snapshot_db().left_peak_db, -60.0);

    let scrub = ScrubGrainSlot::new();
    let mut epoch = 0u64;
    assert_eq!(scrub.poll(&mut epoch), None);
    scrub.trigger(1_250_000);
    assert_eq!(scrub.poll(&mut epoch), Some(1_250_000));
    assert_eq!(scrub.poll(&mut epoch), None);
    assert!(hann_window(0, SCRUB_GRAIN_FRAMES_48K) < 1e-5);
    assert!((hann_window(SCRUB_GRAIN_FRAMES_48K / 2, SCRUB_GRAIN_FRAMES_48K) - 1.0).abs() < 1e-3);
}
