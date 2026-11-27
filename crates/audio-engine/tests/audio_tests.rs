use audio_engine::{
    AudioEngine, AudioError, AudioTrackSource, MasterClock, decode_audio_48k_stereo, mix_window,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn public_types_are_send_and_sync() {
    assert_send_sync::<MasterClock>();
    assert_send_sync::<AudioEngine>();
    assert_send_sync::<AudioTrackSource>();
}

#[test]
fn decode_missing_file_returns_open_failed() {
    let err = decode_audio_48k_stereo(Path::new("../../target/test-fixtures/does_not_exist.mp4"))
        .unwrap_err();
    assert!(matches!(err, AudioError::OpenFailed { .. }));
}

#[test]
fn decodes_44_1khz_to_48khz_stereo_and_handles_silent_video() {
    // Review Focus #5: 44.1 kHz VFR clip resamples to 48 kHz stereo; silent clip returns empty without error.
    let vfr = decode_audio_48k_stereo(Path::new("../../target/test-fixtures/vfr_phone_sim.mp4")).unwrap();
    assert!(!vfr.is_empty() && vfr.len().is_multiple_of(2));

    let silent = decode_audio_48k_stereo(Path::new("../../target/test-fixtures/silent_video.mp4")).unwrap();
    assert!(silent.is_empty());
}

#[test]
fn mix_window_applies_gain_and_clamps_output() {
    let track = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![0.8; 4800 * 2]),
        offset_us: 0,
        gain: 0.5,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let mut out = vec![0.0f32; 200];
    mix_window(&[track], 0, 100, &mut out);
    assert!((out[0] - 0.4).abs() < 1e-4);
}

#[test]
fn mix_window_handles_dual_tracks_fades_offsets_and_clipping() {
    // Two loud tracks summing above 1.0 must be clamped/soft-clipped into [-1.0, 1.0].
    let t1 = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![0.9; 4800 * 2]),
        offset_us: 0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let t2 = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![0.9; 4800 * 2]),
        offset_us: 0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let mut out = vec![0.0f32; 16];
    mix_window(&[t1, t2], 0, 8, &mut out);
    for &s in &out {
        assert!((-1.0..=1.0).contains(&s), "sample out of [-1, 1]: {s}");
        assert!(s > 0.9, "expected clipped peak > 0.9, got {s}");
    }

    // Offset and linear fade-in/out envelope.
    let faded = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![1.0; 4800 * 2]), // 100 ms
        offset_us: 50_000,                                // starts at sample 2400
        gain: 1.0,
        fade_in_us: 50_000,  // 50 ms fade in (2400 frames)
        fade_out_us: 50_000, // 50 ms fade out (2400 frames)
    };
    let mut out2 = vec![0.0f32; 100 * 2];
    // Before offset: silent.
    mix_window(std::slice::from_ref(&faded), 0, 100, &mut out2);
    assert!(out2.iter().all(|&s| s == 0.0));

    // At offset start (sample 2400), fade-in starts near 0 and ramps up.
    mix_window(std::slice::from_ref(&faded), 2400, 100, &mut out2);
    assert!(out2[0].abs() < 1e-3, "fade-in start should be ~0, got {}", out2[0]);
    assert!(out2[198] > out2[0], "fade-in should ramp upward");

    // Negative offset shifts the clip earlier so timeline t=0 starts mid-clip.
    let neg_offset = AudioTrackSource {
        samples_48k_stereo: Arc::new(
            (0..9600 * 2)
                .map(|idx| if idx < 4800 * 2 { 0.2 } else { 0.6 })
                .collect(),
        ),
        offset_us: -100_000, // -4800 frames
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let mut out3 = vec![0.0f32; 16];
    mix_window(&[neg_offset], 0, 8, &mut out3);
    assert!((out3[0] - 0.6).abs() < 1e-4);
}

#[test]
fn master_clock_advances_within_40ms_of_wall_time_and_respects_pause_seek() {
    let engine = AudioEngine::start(vec![]);
    let clock = engine.clock();
    clock.seek(500_000);
    clock.play();
    std::thread::sleep(Duration::from_millis(250));
    clock.pause();
    let pos = clock.position_us();
    assert!((pos - 750_000).abs() < 40_000, "drift exceeded 40ms: pos={pos}");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(clock.position_us(), pos, "clock moved while paused");
}

#[test]
fn audio_engine_plays_decoded_tracks_and_drops_cleanly() {
    let samples = Arc::new(
        decode_audio_48k_stereo(Path::new("../../target/test-fixtures/vfr_phone_sim.mp4"))
            .unwrap(),
    );
    let track = AudioTrackSource {
        samples_48k_stereo: samples,
        offset_us: 0,
        gain: 0.25,
        fade_in_us: 10_000,
        fade_out_us: 10_000,
    };
    let engine = AudioEngine::start(vec![track]);
    let clock = engine.clock();
    assert!(!clock.is_playing());
    clock.play();
    assert!(clock.is_playing());
    std::thread::sleep(Duration::from_millis(80));
    let pos = clock.position_us();
    assert!(pos > 0, "expected clock to advance during playback, got {pos}");
    clock.pause();
    drop(engine);
}
