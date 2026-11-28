use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use audio_engine::decode_audio_48k_stereo;
use gpu_compositor::{GpuCompositor, LookId};
use media_engine::{DecodeBackend, ExportCodec, ExportQuality, probe_file, probe_media};
use project_model::{
    AspectPreset, AssetId, ColorGrade, MediaAsset, MediaKind, Project, Rgba, Transition,
    TransitionKind,
};
use timeline_engine::{
    ProjectExportConfig, ResolvedLayerSource, TimelineDecoderPool, TimelinePlaybackController,
    export_project, render_resolved_offscreen_rgba,
};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from("../../target/test-fixtures").join(name)
}

fn unique_temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "colliecut_timeline_test_{}_{name}",
        std::process::id()
    ))
}

fn asset_from_path(path: &Path) -> MediaAsset {
    let info = probe_media(path).unwrap();
    MediaAsset {
        id: AssetId::new(),
        path: path.to_string_lossy().into_owned(),
        relative_path: None,
        name: path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("asset")
            .to_string(),
        kind: info.kind,
        duration_us: info.duration_us,
        width: info.width,
        height: info.height,
        fps: info.fps,
        has_audio: info.has_audio,
    }
}

fn create_test_png(path: &Path) {
    let mut img = image::RgbaImage::new(160, 90);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([
            ((x * 255) / 160) as u8,
            ((y * 255) / 90) as u8,
            180,
            255,
        ]);
    }
    img.save(path).unwrap();
}

fn build_rich_test_project(png_path: &Path) -> Project {
    let mut project = Project::new("Phase1 Timeline Export Test");
    // Use 640x360 @ 30fps for fast, deterministic multi-clip GPU export tests.
    project.width = 640;
    project.height = 360;

    let asset_a = asset_from_path(&fixture_path("4k_h264_30.mp4"));
    let asset_b = asset_from_path(&fixture_path("4k_hevc_8bit_30.mp4"));
    let asset_img = asset_from_path(png_path);

    let id_a = project.add_asset(asset_a);
    let id_b = project.add_asset(asset_b);
    let id_img = project.add_asset(asset_img);

    let v1 = project.video_tracks[0].id.clone();
    let v2 = project.video_tracks[1].id.clone();

    // Clip A on V1: 0..1.0s (trimmed from 4k_h264_30.mp4 with audio on A1).
    let inserted_a = project.insert_asset_at(&id_a, Some(&v1), 0);
    let vid_a = inserted_a[0].clone();
    assert!(project.trim_clip_tail(&vid_a, 1_000_000));
    if let Some(aud_a) = inserted_a.get(1) {
        assert!(project.trim_clip_tail(aud_a, 1_000_000));
    }
    if let Some(c) = project.clip_mut(&vid_a) {
        c.grade = Some(ColorGrade {
            look: LookId::WarmFilm.id_str().to_string(),
            exposure: 0.15,
            contrast: 1.05,
            saturation: 1.05,
        });
    }

    // Clip B on V1: 1.0s..2.0s with 0.5s Cross-Dissolve and 1.5x speed.
    let inserted_b = project.insert_asset_at(&id_b, Some(&v1), 1_000_000);
    let vid_b = inserted_b[0].clone();
    assert!(project.set_clip_speed(&vid_b, 1.5));
    assert!(project.trim_clip_tail(&vid_b, 2_000_000));
    if let Some(aud_b) = inserted_b.get(1) {
        assert!(project.set_clip_speed(aud_b, 1.5));
        assert!(project.trim_clip_tail(aud_b, 2_000_000));
    }
    if let Some(c) = project.clip_mut(&vid_b) {
        c.transition_in = Some(Transition {
            kind: TransitionKind::CrossDissolve,
            duration_us: 500_000,
        });
    }

    // Still image overlay on V2: 0.2s..0.7s.
    let img_ids = project.insert_asset_at(&id_img, Some(&v2), 200_000);
    assert!(project.trim_clip_tail(&img_ids[0], 700_000));

    // Bilingual Chinese + English title overlay on V2: 0.8s..1.8s.
    let txt_id = project
        .insert_text_clip("CollieCut 剪辑", Some(&v2), 800_000, 1_000_000)
        .unwrap();
    if let Some(c) = project.clip_mut(&txt_id) {
        c.text.size = 72.0;
        c.text.color = Rgba::WHITE;
    }

    project
}

#[test]
fn decoder_pool_resolves_parallel_dissolve_sequential_and_slow_motion_reuse() {
    let png_path = unique_temp_path("pool_test.png");
    create_test_png(&png_path);
    let project = build_rich_test_project(&png_path);

    let mut pool = TimelineDecoderPool::new(DecodeBackend::Auto);

    // At t = 1.25s: V1 has Cross-Dissolve (Clip A outgoing + Clip B incoming) AND V2 has Text!
    let mid_dissolve = pool
        .resolve_frame_at(&project, 1_250_000, 640, 360, false)
        .unwrap();
    assert_eq!(mid_dissolve.timeline_pts_us, 1_250_000);
    assert_eq!(
        mid_dissolve.layers.len(),
        3,
        "expected 2 video layers (dissolve) + 1 text layer"
    );
    assert!(matches!(
        mid_dissolve.layers[0].source,
        ResolvedLayerSource::Video(_)
    ));
    assert!(matches!(
        mid_dissolve.layers[1].source,
        ResolvedLayerSource::Video(_)
    ));
    assert!(matches!(
        mid_dissolve.layers[2].source,
        ResolvedLayerSource::Text(_)
    ));
    assert!(
        (mid_dissolve.layers[1].opacity - 0.5).abs() < 0.05,
        "expected ~0.5 dissolve opacity, got {}",
        mid_dissolve.layers[1].opacity
    );
    assert!(pool.open_decoder_count() >= 2);

    // Render resolved frame through GpuCompositor offscreen path to verify full pipeline parity.
    let mut compositor = GpuCompositor::new_headless().unwrap();
    let rgba = render_resolved_offscreen_rgba(&mut compositor, 640, 360, &mid_dissolve).unwrap();
    assert_eq!(rgba.len(), 640 * 360 * 4);
    assert!(rgba.iter().any(|&b| b > 0));

    // Test slow-motion frame reuse: 0.5x speed repeats same source frame within half a frame.
    let mut slow_proj = Project::new("SlowMo Reuse");
    let a = asset_from_path(&fixture_path("4k_h264_30.mp4"));
    let aid = slow_proj.add_asset(a);
    let v1 = slow_proj.video_tracks[0].id.clone();
    let cids = slow_proj.insert_asset_at(&aid, Some(&v1), 0);
    assert!(slow_proj.set_clip_speed(&cids[0], 0.5));

    let f0 = pool
        .resolve_frame_at(&slow_proj, 0, 320, 180, true)
        .unwrap();
    let f1 = pool
        .resolve_frame_at(&slow_proj, 10_000, 320, 180, true)
        .unwrap();
    match (&f0.layers[0].source, &f1.layers[0].source) {
        (ResolvedLayerSource::Video(a0), ResolvedLayerSource::Video(a1)) => {
            assert!(
                Arc::ptr_eq(a0, a1),
                "expected slow-motion near-duplicate timestamp to reuse cached Arc<DecodedFrame>"
            );
        }
        other => panic!("expected video layers, got {other:?}"),
    }

    let _ = std::fs::remove_file(&png_path);
}

#[test]
fn playback_controller_resolves_scrub_play_pause_and_hot_project_swap() {
    let png_path = unique_temp_path("player_test.png");
    create_test_png(&png_path);
    let project = Arc::new(build_rich_test_project(&png_path));

    let mut pcm_map = HashMap::new();
    for asset in &project.assets {
        if asset.has_audio {
            let pcm = decode_audio_48k_stereo(Path::new(&asset.path)).unwrap();
            pcm_map.insert(asset.id.clone(), Arc::new(pcm));
        }
    }

    let controller = TimelinePlaybackController::new(
        Arc::clone(&project),
        pcm_map.clone(),
        DecodeBackend::Auto,
    );
    controller.set_render_size(640, 360);
    controller.seek(500_000);

    // Wait up to 3s for scrubbed frame at 500ms to arrive.
    let start = Instant::now();
    let mut landed = None;
    while start.elapsed() < Duration::from_secs(3) {
        if let Some(frame) = controller.latest_frame()
            && frame.timeline_pts_us == 500_000
        {
            landed = Some(frame);
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let landed = landed.expect("timed out waiting for scrubbed frame at 500_000us");
    assert!(!landed.layers.is_empty());

    // Start playback briefly and verify position advances.
    controller.play();
    assert!(controller.is_playing());
    std::thread::sleep(Duration::from_millis(180));
    controller.pause();
    assert!(!controller.is_playing());
    assert!(
        controller.position_us() > 500_000,
        "expected playback to advance beyond 500ms, got {}",
        controller.position_us()
    );

    // Hot-swap a modified project with a Solid clip on V1.
    let mut swapped = Project::new("Swapped");
    swapped.width = 640;
    swapped.height = 360;
    let v1 = swapped.video_tracks[0].id.clone();
    swapped.insert_solid_clip(Rgba::new(0.2, 0.6, 0.8, 1.0), Some(&v1), 0, 2_000_000);
    controller.seek(0);
    controller.set_project(Arc::new(swapped), HashMap::new());

    let start2 = Instant::now();
    let mut saw_solid = false;
    while start2.elapsed() < Duration::from_secs(2) {
        if let Some(frame) = controller.latest_frame()
            && frame
                .layers
                .first()
                .is_some_and(|l| matches!(l.source, ResolvedLayerSource::Solid(_)))
        {
            saw_solid = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(saw_solid, "expected hot-swapped Solid layer to resolve");

    let _ = std::fs::remove_file(&png_path);
}

#[test]
fn export_project_produces_valid_16x9_mp4_9x16_inout_mp4_and_wav() {
    let png_path = unique_temp_path("export_still.png");
    create_test_png(&png_path);
    let mut project = build_rich_test_project(&png_path);

    // 1) Full 16:9 H.264 MP4 export with audio, LUT, dissolve, speed, image, and Chinese+English text.
    let mp4_16x9 = unique_temp_path("out_16x9.mp4");
    let cfg_16x9 = ProjectExportConfig {
        output_path: mp4_16x9.clone(),
        codec: ExportCodec::H264,
        quality: ExportQuality::Web,
        use_in_out: false,
        backend: DecodeBackend::Auto,
    };
    let mut progress_16x9 = Vec::new();
    let report_16x9 = export_project(&project, &cfg_16x9, |p| progress_16x9.push(p)).unwrap();
    assert_ne!(report_16x9.encoder_name, "libx264");
    assert_ne!(report_16x9.encoder_name, "libx265");
    assert_eq!(report_16x9.frames_written, 60); // 2.0s @ 30fps
    assert!(report_16x9.output_bytes > 0);
    assert!(progress_16x9.last().copied().unwrap_or(0.0) >= 0.99);

    let probe_16x9 = probe_file(&mp4_16x9).unwrap();
    assert_eq!((probe_16x9.width, probe_16x9.height), (640, 360));
    assert_eq!(probe_16x9.video_codec, "h264");
    assert!(probe_16x9.has_audio);
    assert!(
        (probe_16x9.duration_us - 2_000_000).abs() <= 200_000,
        "expected ~2.0s duration, got {}",
        probe_16x9.duration_us
    );
    let _ = std::fs::remove_file(&mp4_16x9);

    // 2) 9:16 Vertical cropped In/Out [0.5s..1.5s) H.264 MP4 export.
    project.apply_aspect_preset(AspectPreset::Vertical9x16);
    // Scale down to 360x640 (exact 9:16) so test stays blazing fast.
    project.width = 360;
    project.height = 640;
    project.in_point_us = Some(500_000);
    project.out_point_us = Some(1_500_000);

    let mp4_9x16 = unique_temp_path("out_9x16.mp4");
    let cfg_9x16 = ProjectExportConfig {
        output_path: mp4_9x16.clone(),
        codec: ExportCodec::H264,
        quality: ExportQuality::Web,
        use_in_out: true,
        backend: DecodeBackend::Auto,
    };
    let report_9x16 = export_project(&project, &cfg_9x16, |_| {}).unwrap();
    assert_ne!(report_9x16.encoder_name, "libx264");
    assert_eq!(report_9x16.frames_written, 30); // 1.0s @ 30fps

    let probe_9x16 = probe_file(&mp4_9x16).unwrap();
    assert_eq!((probe_9x16.width, probe_9x16.height), (360, 640));
    assert_eq!(probe_9x16.video_codec, "h264");
    assert!(probe_9x16.has_audio);
    assert!(
        (probe_9x16.duration_us - 1_000_000).abs() <= 200_000,
        "expected ~1.0s In/Out duration, got {}",
        probe_9x16.duration_us
    );
    let _ = std::fs::remove_file(&mp4_9x16);

    // 3) WAV 48k export of In/Out range [0.5s..1.5s).
    let wav_out = unique_temp_path("out_48k.wav");
    let cfg_wav = ProjectExportConfig {
        output_path: wav_out.clone(),
        codec: ExportCodec::Wav,
        quality: ExportQuality::High,
        use_in_out: true,
        backend: DecodeBackend::Auto,
    };
    let report_wav = export_project(&project, &cfg_wav, |_| {}).unwrap();
    assert_eq!(report_wav.encoder_name, "pcm_s16le");
    assert_eq!(report_wav.output_bytes, 44 + 48_000 * 4);

    let probe_wav = probe_media(&wav_out).unwrap();
    assert_eq!(probe_wav.kind, MediaKind::Audio);
    assert!(probe_wav.has_audio);
    let pcm_back = decode_audio_48k_stereo(&wav_out).unwrap();
    let peak = pcm_back.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
    assert!(peak > 0.01, "expected non-silent exported WAV, peak={peak}");

    let _ = std::fs::remove_file(&wav_out);
    let _ = std::fs::remove_file(&png_path);
}
