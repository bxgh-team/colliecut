use std::path::{Path, PathBuf};

use media_engine::{
    ColorSpace, ExportCodec, ExportConfig, ExportQuality, export_clip, extract_waveform_peaks,
    is_image_extension, load_image_rgba, probe_media,
};
use project_model::MediaKind;
use project_model::time::FrameRate;

fn unique_temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("colliecut_media_test_{}_{name}", std::process::id()))
}

#[test]
fn is_image_extension_detects_png_and_jpeg_case_insensitively() {
    assert!(is_image_extension(Path::new("photo.png")));
    assert!(is_image_extension(Path::new("photo.PNG")));
    assert!(is_image_extension(Path::new("photo.jpg")));
    assert!(is_image_extension(Path::new("photo.JPG")));
    assert!(is_image_extension(Path::new("photo.jpeg")));
    assert!(is_image_extension(Path::new("photo.JPEG")));
    assert!(!is_image_extension(Path::new("clip.mp4")));
    assert!(!is_image_extension(Path::new("song.wav")));
    assert!(!is_image_extension(Path::new("no_extension")));
}

#[test]
fn load_image_rgba_and_probe_media_handle_png_and_jpeg() {
    let png_path = unique_temp_path("still.png");
    let jpg_path = unique_temp_path("still.jpg");

    let mut img = image::RgbaImage::new(32, 18);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([(x * 8) as u8, (y * 12) as u8, 200, 255]);
    }
    img.save(&png_path).unwrap();

    let rgb_img = image::DynamicImage::ImageRgba8(img).to_rgb8();
    rgb_img.save(&jpg_path).unwrap();

    // PNG load & probe
    let loaded_png = load_image_rgba(&png_path).unwrap();
    assert_eq!((loaded_png.width, loaded_png.height), (32, 18));
    assert_eq!(loaded_png.rgba.len(), 32 * 18 * 4);
    assert_eq!(&loaded_png.rgba[0..4], &[0, 0, 200, 255]);

    let probe_png = probe_media(&png_path).unwrap();
    assert_eq!(probe_png.kind, MediaKind::Image);
    assert_eq!(probe_png.duration_us, 5_000_000);
    assert_eq!((probe_png.width, probe_png.height), (32, 18));
    assert_eq!(probe_png.fps, FrameRate { num: 30, den: 1 });
    assert!(!probe_png.has_audio);

    // JPEG load & probe
    let loaded_jpg = load_image_rgba(&jpg_path).unwrap();
    assert_eq!((loaded_jpg.width, loaded_jpg.height), (32, 18));
    assert_eq!(loaded_jpg.rgba.len(), 32 * 18 * 4);
    assert_eq!(loaded_jpg.rgba[3], 255);

    let probe_jpg = probe_media(&jpg_path).unwrap();
    assert_eq!(probe_jpg.kind, MediaKind::Image);
    assert_eq!(probe_jpg.duration_us, 5_000_000);
    assert_eq!((probe_jpg.width, probe_jpg.height), (32, 18));
    assert!(!probe_jpg.has_audio);

    let _ = std::fs::remove_file(&png_path);
    let _ = std::fs::remove_file(&jpg_path);
}

#[test]
fn probe_media_handles_audio_only_wav_and_video_mp4() {
    // Generate a 1-second stereo WAV file using export_clip.
    let wav_path = unique_temp_path("audio_only.wav");
    let cfg = ExportConfig {
        output_path: wav_path.clone(),
        width: 0,
        height: 0,
        fps: FrameRate { num: 30, den: 1 },
        codec: ExportCodec::Wav,
        quality: ExportQuality::High,
        start_us: 0,
        end_us: 1_000_000,
    };
    export_clip(&cfg, &[], |_| Ok(Vec::new())).unwrap();

    let wav_info = probe_media(&wav_path).unwrap();
    assert_eq!(wav_info.kind, MediaKind::Audio);
    assert_eq!((wav_info.width, wav_info.height), (0, 0));
    assert!(wav_info.has_audio);
    assert!(
        (wav_info.duration_us - 1_000_000).abs() <= 50_000,
        "expected ~1s wav duration, got {}",
        wav_info.duration_us
    );
    assert!(wav_info.audio_codec.is_some());
    assert!(wav_info.video_codec.is_none());
    let _ = std::fs::remove_file(&wav_path);

    // Probe a video fixture with audio.
    let vid_path = Path::new("../../target/test-fixtures/4k_h264_30.mp4");
    let vid_info = probe_media(vid_path).unwrap();
    assert_eq!(vid_info.kind, MediaKind::Video);
    assert_eq!((vid_info.width, vid_info.height), (3840, 2160));
    assert!(vid_info.duration_us > 1_000_000);
    assert!(vid_info.has_audio);
    assert_eq!(vid_info.color_space, ColorSpace::Rec709);
    assert_eq!(vid_info.video_codec.as_deref(), Some("h264"));
    assert!(vid_info.audio_codec.is_some());
}

#[test]
fn extract_waveform_peaks_computes_normalized_stereo_envelopes_and_edge_cases() {
    // Edge cases: zero buckets or empty input.
    assert!(extract_waveform_peaks(&[0.5, -0.5], 0).is_empty());
    assert_eq!(extract_waveform_peaks(&[], 8), vec![0.0; 8]);
    assert_eq!(extract_waveform_peaks(&[0.5], 4), vec![0.0; 4]);

    // 4 buckets, 4 stereo frames per bucket:
    // bucket 0: silent (0.0)
    // bucket 1: left 0.25, right -0.5 -> peak 0.5
    // bucket 2: left -0.9, right 0.1 -> peak 0.9
    // bucket 3: over-range 1.5 -> clamped to 1.0
    let mut pcm = Vec::with_capacity(16 * 2);
    for _ in 0..4 {
        pcm.extend_from_slice(&[0.0, 0.0]);
    }
    for _ in 0..4 {
        pcm.extend_from_slice(&[0.25, -0.5]);
    }
    for _ in 0..4 {
        pcm.extend_from_slice(&[-0.9, 0.1]);
    }
    for _ in 0..4 {
        pcm.extend_from_slice(&[1.5, -0.2]);
    }

    let peaks = extract_waveform_peaks(&pcm, 4);
    assert_eq!(peaks.len(), 4);
    assert!((peaks[0] - 0.0).abs() < 1e-6);
    assert!((peaks[1] - 0.5).abs() < 1e-6);
    assert!((peaks[2] - 0.9).abs() < 1e-6);
    assert!((peaks[3] - 1.0).abs() < 1e-6);

    // More buckets than stereo frames still produces exact bucket count in [0, 1].
    let dense = extract_waveform_peaks(&[0.3, -0.4, 0.7, 0.1], 10);
    assert_eq!(dense.len(), 10);
    assert!(dense.iter().all(|&p| (0.0..=1.0).contains(&p)));
}
