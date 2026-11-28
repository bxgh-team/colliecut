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
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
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
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let t2 = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![0.9; 4800 * 2]),
        offset_us: 0,
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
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
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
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
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let mut out3 = vec![0.0f32; 16];
    mix_window(&[neg_offset], 0, 8, &mut out3);
    assert!((out3[0] - 0.6).abs() < 1e-4);
}

#[test]
fn mix_window_respects_source_start_duration_and_trimmed_fades() {
    // 300ms stereo buffer: [0..100ms) = 0.2, [100..200ms) = 0.6, [200..300ms) = 0.9.
    let mut pcm = Vec::with_capacity(14_400 * 2);
    for i in 0..14_400usize {
        let v = if i < 4_800 {
            0.2
        } else if i < 9_600 {
            0.6
        } else {
            0.9
        };
        pcm.push(v);
        pcm.push(-v);
    }

    // Place trimmed middle segment [100ms..200ms) at timeline [50ms..150ms) with 20ms fade-out.
    let track = AudioTrackSource {
        samples_48k_stereo: Arc::new(pcm),
        offset_us: 50_000,         // sample 2400
        source_start_us: 100_000,  // source sample 4800 (value 0.6)
        duration_us: Some(100_000),// 4800 timeline samples -> ends at timeline sample 7200
        speed: 1.0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 20_000,       // fades out over [130ms..150ms) -> samples [6240..7200)
    };

    // Start of trimmed clip at timeline 50ms (sample 2400): reads source_start_us (0.6).
    let mut out = vec![0.0f32; 16];
    mix_window(std::slice::from_ref(&track), 2400, 8, &mut out);
    assert!((out[0] - 0.6).abs() < 1e-4, "expected 0.6 at trimmed start, got {}", out[0]);
    assert!((out[1] + 0.6).abs() < 1e-4);

    // Mid-fade-out at timeline 140ms (sample 6720 -> 10ms remaining out of 20ms fade -> 0.5 * 0.6 = 0.3).
    mix_window(std::slice::from_ref(&track), 6720, 4, &mut out);
    assert!((out[0] - 0.3).abs() < 1e-2, "expected ~0.3 mid fade-out, got {}", out[0]);

    // After trimmed end (timeline 150ms = sample 7200): must be silent (never bleeds into 0.9 region!).
    mix_window(std::slice::from_ref(&track), 7200, 8, &mut out);
    assert!(out.iter().all(|&s| s == 0.0), "expected silence past duration_us");
}

#[test]
fn mix_window_resamples_linearly_for_double_and_half_speed() {
    // Linear ramp: frame k has value k / 1000.0 for k in 0..1000.
    let mut pcm = Vec::with_capacity(1000 * 2);
    for k in 0..1000usize {
        let v = (k as f32) / 1000.0;
        pcm.push(v);
        pcm.push(-v);
    }
    let samples = Arc::new(pcm);

    // 2.0x speed: timeline frame i maps to source frame 2 * i.
    let fast = AudioTrackSource {
        samples_48k_stereo: Arc::clone(&samples),
        offset_us: 0,
        source_start_us: 0,
        duration_us: None,
        speed: 2.0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let mut out_fast = vec![0.0f32; 10 * 2];
    mix_window(&[fast], 0, 10, &mut out_fast);
    for i in 0..10 {
        let expected = ((i * 2) as f32) / 1000.0;
        assert!(
            (out_fast[i * 2] - expected).abs() < 1e-5,
            "2x speed mismatch at frame {i}: got {}, expected {expected}",
            out_fast[i * 2]
        );
        assert!((out_fast[i * 2 + 1] + expected).abs() < 1e-5);
    }

    // 0.5x speed: timeline frame i maps to source position 0.5 * i (interpolating halfway!).
    let slow = AudioTrackSource {
        samples_48k_stereo: samples,
        offset_us: 0,
        source_start_us: 0,
        duration_us: None,
        speed: 0.5,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let mut out_slow = vec![0.0f32; 10 * 2];
    mix_window(&[slow], 0, 10, &mut out_slow);
    for i in 0..10 {
        let expected = (i as f32 * 0.5) / 1000.0;
        assert!(
            (out_slow[i * 2] - expected).abs() < 1e-5,
            "0.5x speed mismatch at frame {i}: got {}, expected {expected}",
            out_slow[i * 2]
        );
        assert!((out_slow[i * 2 + 1] + expected).abs() < 1e-5);
    }
}

#[test]
fn mix_window_ignores_non_finite_gain_and_clamps_fade_out_to_available_pcm() {
    // Non-finite gain must not poison mix with NaN/Inf.
    let nan_track = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![0.5; 4800 * 2]),
        offset_us: 0,
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
        gain: f32::NAN,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let good_track = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![0.4; 4800 * 2]),
        offset_us: 0,
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    };
    let mut out = vec![0.0f32; 16];
    mix_window(&[nan_track, good_track], 0, 8, &mut out);
    assert!((out[0] - 0.4).abs() < 1e-5);

    // 100ms PCM (4800 frames), but duration_us is 200ms with 40ms fade-out:
    // fade-out must clamp to actual PCM end (100ms), so at 80ms (frame 3840) gain is ~0.5.
    let short_pcm = AudioTrackSource {
        samples_48k_stereo: Arc::new(vec![0.8; 4800 * 2]),
        offset_us: 0,
        source_start_us: 0,
        duration_us: Some(200_000),
        speed: 1.0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 40_000,
    };
    let mut fade_out = vec![0.0f32; 8];
    mix_window(&[short_pcm], 3840, 4, &mut fade_out);
    assert!(
        (fade_out[0] - 0.4).abs() < 0.05,
        "expected fade-out clamped to PCM end (~0.4 at 80ms/100ms), got {}",
        fade_out[0]
    );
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
fn audio_engine_plays_decoded_tracks_and_hot_swaps_tracks_cleanly() {
    let samples = Arc::new(
        decode_audio_48k_stereo(Path::new("../../target/test-fixtures/vfr_phone_sim.mp4"))
            .unwrap(),
    );
    let track = AudioTrackSource {
        samples_48k_stereo: Arc::clone(&samples),
        offset_us: 0,
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
        gain: 0.25,
        fade_in_us: 10_000,
        fade_out_us: 10_000,
    };
    let engine = AudioEngine::start(vec![track]);
    let clock = engine.clock();
    assert!(!clock.is_playing());
    clock.play();
    assert!(clock.is_playing());
    std::thread::sleep(Duration::from_millis(40));
    engine.set_tracks(vec![AudioTrackSource {
        samples_48k_stereo: samples,
        offset_us: 0,
        source_start_us: 0,
        duration_us: Some(500_000),
        speed: 1.5,
        gain: 0.2,
        fade_in_us: 0,
        fade_out_us: 0,
    }]);
    std::thread::sleep(Duration::from_millis(40));
    let pos = clock.position_us();
    assert!(pos > 0, "expected clock to advance during playback, got {pos}");
    clock.pause();
    drop(engine);
}
