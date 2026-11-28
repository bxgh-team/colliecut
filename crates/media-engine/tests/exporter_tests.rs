use std::sync::Arc;

use audio_engine::{AudioTrackSource, decode_audio_48k_stereo};
use media_engine::{
    ExportCodec, ExportConfig, ExportError, ExportQuality, export_clip, probe_file,
    select_lgpl_encoder,
};
use project_model::time::FrameRate;

#[test]
fn encoder_selection_never_picks_gpl_x264_or_x265() {
    if let Ok(name) = select_lgpl_encoder(ExportCodec::H264) {
        assert_ne!(name, "libx264");
        assert_ne!(name, "libx264rgb");
    }
    if let Ok(name) = select_lgpl_encoder(ExportCodec::Hevc) {
        assert_ne!(name, "libx265");
    }
    assert_eq!(select_lgpl_encoder(ExportCodec::Wav).unwrap(), "pcm_s16le");
}

#[test]
fn exports_short_h264_mp4_and_wav_that_probe_cleanly() {
    let mp4 = std::env::temp_dir().join("editroom_spike_export.mp4");
    let cfg = ExportConfig {
        output_path: mp4.clone(),
        width: 640,
        height: 360,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::H264,
        quality: ExportQuality::Web,
        start_us: 0,
        end_us: 1_000_000,
    };
    let report = export_clip(&cfg, &[], |_| Ok(vec![128u8; 640 * 360 * 4])).unwrap();
    println!(
        "H264 export report: encoder={}, frames={}, bytes={}",
        report.encoder_name, report.frames_written, report.output_bytes
    );
    assert_ne!(report.encoder_name, "libx264");
    assert_eq!(report.frames_written, 30);
    assert!(report.output_bytes > 0);
    let info = probe_file(&mp4).unwrap();
    assert_eq!((info.width, info.height), (640, 360));
    let _ = std::fs::remove_file(&mp4);

    let wav = std::env::temp_dir().join("editroom_spike_export.wav");
    let wcfg = ExportConfig {
        output_path: wav.clone(),
        codec: ExportCodec::Wav,
        ..cfg
    };
    let wreport = export_clip(&wcfg, &[], |_| Ok(vec![])).unwrap();
    assert!(wreport.output_bytes > 44);
    assert_eq!(wreport.output_bytes, 44 + 48_000 * 4);
    let _ = std::fs::remove_file(&wav);
}

#[test]
fn exports_mp4_and_wav_with_mixed_audio_tracks() {
    // 1 second of 440 Hz stereo sine wave at 48 kHz.
    let total_frames = 48_000usize;
    let mut pcm = Vec::with_capacity(total_frames * 2);
    for i in 0..total_frames {
        let t = (i as f32) / 48_000.0;
        let sample = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5;
        pcm.push(sample);
        pcm.push(sample);
    }
    let tracks = vec![AudioTrackSource {
        samples_48k_stereo: Arc::new(pcm),
        offset_us: 0,
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
        gain: 1.0,
        fade_in_us: 10_000,
        fade_out_us: 10_000,
    }];

    // Verify WAV export contains valid RIFF header + non-silent PCM payload.
    let wav = std::env::temp_dir().join("editroom_spike_export_audio.wav");
    let wav_cfg = ExportConfig {
        output_path: wav.clone(),
        width: 320,
        height: 180,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::Wav,
        quality: ExportQuality::High,
        start_us: 0,
        end_us: 500_000,
    };
    let wreport = export_clip(&wav_cfg, &tracks, |_| Ok(vec![])).unwrap();
    assert_eq!(wreport.output_bytes, 44 + 24_000 * 4);
    let bytes = std::fs::read(&wav).unwrap();
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(&bytes[12..16], b"fmt ");
    assert_eq!(&bytes[36..40], b"data");
    let data_size = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
    assert_eq!(data_size, 24_000 * 4);
    let peak = bytes[44..]
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
        .max()
        .unwrap_or(0);
    assert!(peak > 5_000, "expected audible sine wave in WAV, peak={peak}");
    let _ = std::fs::remove_file(&wav);

    // Verify MP4 export muxes video + AAC audio cleanly.
    let mp4 = std::env::temp_dir().join("editroom_spike_export_audio.mp4");
    let mp4_cfg = ExportConfig {
        output_path: mp4.clone(),
        width: 320,
        height: 180,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::H264,
        quality: ExportQuality::High,
        start_us: 0,
        end_us: 500_000,
    };
    let report = export_clip(&mp4_cfg, &tracks, |t_us| {
        let mut frame = vec![0u8; 320 * 180 * 4];
        let v = ((t_us / 10_000) % 255) as u8;
        for px in frame.chunks_exact_mut(4) {
            px[0] = v;
            px[1] = 128;
            px[2] = 255u8.saturating_sub(v);
            px[3] = 255;
        }
        Ok(frame)
    })
    .unwrap();
    assert_eq!(report.frames_written, 15);
    assert_ne!(report.encoder_name, "libx264");

    let info = probe_file(&mp4).unwrap();
    assert_eq!((info.width, info.height), (320, 180));
    assert!(info.has_audio, "expected muxed AAC audio stream in MP4");
    assert_eq!(info.audio_sample_rate, Some(48_000));

    let decoded_audio = decode_audio_48k_stereo(&mp4).unwrap();
    assert!(!decoded_audio.is_empty());
    let audio_peak = decoded_audio
        .iter()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    assert!(
        audio_peak > 0.1,
        "expected audible AAC stream in MP4, peak={audio_peak}"
    );
    let _ = std::fs::remove_file(&mp4);
}

#[test]
fn validates_export_config_cleanly() {
    let tmp = std::env::temp_dir().join("editroom_spike_invalid.mp4");
    let base = ExportConfig {
        output_path: tmp.clone(),
        width: 640,
        height: 360,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::H264,
        quality: ExportQuality::Web,
        start_us: 0,
        end_us: 1_000_000,
    };

    // Odd width
    let odd_w = ExportConfig { width: 641, ..base.clone() };
    assert!(matches!(
        export_clip(&odd_w, &[], |_| Ok(vec![])),
        Err(ExportError::EncodeFailed(_))
    ));

    // Inverted range
    let bad_range = ExportConfig {
        start_us: 1_000_000,
        end_us: 1_000_000,
        ..base.clone()
    };
    assert!(matches!(
        export_clip(&bad_range, &[], |_| Ok(vec![])),
        Err(ExportError::EncodeFailed(_))
    ));

    // Zero fps
    let bad_fps = ExportConfig {
        fps: FrameRate { num: 0, den: 1 },
        ..base.clone()
    };
    assert!(matches!(
        export_clip(&bad_fps, &[], |_| Ok(vec![])),
        Err(ExportError::EncodeFailed(_))
    ));

    // Invalid WAV range
    let bad_wav = ExportConfig {
        codec: ExportCodec::Wav,
        start_us: 500_000,
        end_us: 100_000,
        ..base
    };
    assert!(matches!(
        export_clip(&bad_wav, &[], |_| Ok(vec![])),
        Err(ExportError::EncodeFailed(_))
    ));

    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn hevc_export_uses_hw_encoder_or_returns_unavailable_never_libx265() {
    let mp4 = std::env::temp_dir().join("editroom_spike_export_hevc.mp4");
    let cfg = ExportConfig {
        output_path: mp4.clone(),
        width: 320,
        height: 180,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::Hevc,
        quality: ExportQuality::Web,
        start_us: 0,
        end_us: 500_000,
    };

    match export_clip(&cfg, &[], |_| Ok(vec![96u8; 320 * 180 * 4])) {
        Ok(report) => {
            println!(
                "HEVC export report: encoder={}, frames={}, bytes={}",
                report.encoder_name, report.frames_written, report.output_bytes
            );
            assert_ne!(report.encoder_name, "libx265");
            assert_eq!(report.frames_written, 15);
            assert!(report.output_bytes > 0);
            let info = probe_file(&mp4).unwrap();
            assert_eq!((info.width, info.height), (320, 180));
            assert_eq!(info.video_codec, "hevc");
        }
        Err(ExportError::HevcHardwareUnavailable(reason)) => {
            println!("HEVC HW unavailable cleanly: {reason}");
        }
        Err(other) => panic!("unexpected HEVC export error: {other}"),
    }
    let _ = std::fs::remove_file(&mp4);
}

#[test]
fn rejects_mismatched_render_frame_buffer_size() {
    let mp4 = std::env::temp_dir().join("editroom_spike_bad_buf.mp4");
    let cfg = ExportConfig {
        output_path: mp4.clone(),
        width: 320,
        height: 180,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::H264,
        quality: ExportQuality::Web,
        start_us: 0,
        end_us: 500_000,
    };
    let err = export_clip(&cfg, &[], |_| Ok(vec![0u8; 16])).unwrap_err();
    assert!(matches!(err, ExportError::EncodeFailed(_)));
    let _ = std::fs::remove_file(&mp4);
}

#[test]
fn exports_non_zero_range_slices_video_timestamps_and_audio_accurately() {
    // 3-second stereo 48 kHz track: silent [0..1s), 440 Hz tone [1s..2s), silent [2s..3s).
    let sr = 48_000usize;
    let mut pcm = vec![0.0f32; sr * 3 * 2];
    for i in sr..(sr * 2) {
        let t = (i as f32) / (sr as f32);
        let sample = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.6;
        pcm[i * 2] = sample;
        pcm[i * 2 + 1] = sample;
    }
    let tracks = vec![AudioTrackSource {
        samples_48k_stereo: Arc::new(pcm),
        offset_us: 0,
        source_start_us: 0,
        duration_us: None,
        speed: 1.0,
        gain: 1.0,
        fade_in_us: 0,
        fade_out_us: 0,
    }];

    // Export [1_000_000, 2_000_000) as H.264 MP4 with audio.
    let mp4 = std::env::temp_dir().join("editroom_spike_range_export.mp4");
    let cfg = ExportConfig {
        output_path: mp4.clone(),
        width: 320,
        height: 180,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::H264,
        quality: ExportQuality::Web,
        start_us: 1_000_000,
        end_us: 2_000_000,
    };

    let mut seen_timestamps = Vec::new();
    let report = export_clip(&cfg, &tracks, |t_us| {
        seen_timestamps.push(t_us);
        Ok(vec![160u8; 320 * 180 * 4])
    })
    .unwrap();

    assert_ne!(report.encoder_name, "libx264");
    assert_eq!(report.frames_written, 30);
    assert_eq!(seen_timestamps.len(), 30);
    assert_eq!(seen_timestamps[0], 1_000_000);
    assert_eq!(*seen_timestamps.last().unwrap(), 1_966_666);
    assert!(seen_timestamps.windows(2).all(|w| w[1] > w[0]));
    assert!(seen_timestamps.iter().all(|&t| (1_000_000..2_000_000).contains(&t)));

    let info = probe_file(&mp4).unwrap();
    assert_eq!((info.width, info.height), (320, 180));
    assert!(info.has_audio);
    assert_eq!(info.audio_sample_rate, Some(48_000));
    assert!(
        (info.duration_us - 1_000_000).abs() <= 100_000,
        "expected exported MP4 duration ~1_000_000 us, got {}",
        info.duration_us
    );

    let decoded_audio = decode_audio_48k_stereo(&mp4).unwrap();
    let mp4_audio_peak = decoded_audio.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
    assert!(
        mp4_audio_peak > 0.2,
        "expected audible tone from [1s..2s) range in MP4, peak={mp4_audio_peak}"
    );
    let _ = std::fs::remove_file(&mp4);

    // Export [1_000_000, 2_000_000) as WAV (audible) and [2_000_000, 2_500_000) as WAV (silent).
    let wav_active = std::env::temp_dir().join("editroom_spike_range_active.wav");
    let wav_active_cfg = ExportConfig {
        output_path: wav_active.clone(),
        codec: ExportCodec::Wav,
        ..cfg.clone()
    };
    let active_report = export_clip(&wav_active_cfg, &tracks, |_| Ok(vec![])).unwrap();
    assert_eq!(active_report.output_bytes, 44 + 48_000 * 4);
    let active_bytes = std::fs::read(&wav_active).unwrap();
    let active_peak = active_bytes[44..]
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
        .max()
        .unwrap_or(0);
    assert!(
        active_peak > 10_000,
        "expected audible tone in active WAV slice, peak={active_peak}"
    );
    let _ = std::fs::remove_file(&wav_active);

    let wav_silent = std::env::temp_dir().join("editroom_spike_range_silent.wav");
    let wav_silent_cfg = ExportConfig {
        output_path: wav_silent.clone(),
        codec: ExportCodec::Wav,
        start_us: 2_000_000,
        end_us: 2_500_000,
        ..cfg
    };
    let silent_report = export_clip(&wav_silent_cfg, &tracks, |_| Ok(vec![])).unwrap();
    assert_eq!(silent_report.output_bytes, 44 + 24_000 * 4);
    let silent_bytes = std::fs::read(&wav_silent).unwrap();
    let silent_peak = silent_bytes[44..]
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
        .max()
        .unwrap_or(0);
    assert_eq!(
        silent_peak, 0,
        "expected silence in [2.0s..2.5s) WAV slice, peak={silent_peak}"
    );
    let _ = std::fs::remove_file(&wav_silent);
}
