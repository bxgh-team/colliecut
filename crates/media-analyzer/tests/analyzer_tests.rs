use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use media_analyzer::{
    ANALYSIS_CACHE_VERSION, ClipAnalysis, FrameMeasure, FrameSample, analyze_clip, analyze_music,
    analyze_music_pcm, cache, default_cache_dir, downsample_stereo_48k_to_mono_22050, fft_radix2,
    file_fingerprint_hash, hann_window, make_contact_sheet, real_fft_magnitudes,
};
use media_engine::{ColorSpace, DecodeBackend, DecodedFrame, PixelLayout, RgbaFrame};
use project_model::MediaKind;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_temp_dir(label: &str) -> PathBuf {
    let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "colliecut_media_analyzer_test_{label}_{}_{}",
        std::process::id(),
        id
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-fixtures")
        .join(name)
}

/// Synthesizes a mono percussive beat track at `sample_rate` with `bpm`,
/// starting at `start_sec`, accenting the low-bass kick every 4 beats at `accent_phase`.
fn synthesize_beat_track(
    duration_secs: f64,
    sample_rate: f64,
    bpm: f64,
    start_sec: f64,
    accent_phase: usize,
) -> Vec<f32> {
    let total_samples = (duration_secs * sample_rate).round() as usize;
    let mut pcm = vec![0.0_f32; total_samples];
    let period_secs = 60.0 / bpm;

    let mut beat_idx = 0usize;
    loop {
        let t0 = start_sec + (beat_idx as f64) * period_secs;
        if t0 >= duration_secs - 0.1 {
            break;
        }
        let is_downbeat = beat_idx % 4 == accent_phase % 4;
        let start_sample = (t0 * sample_rate).round() as usize;
        let hit_len = (0.14 * sample_rate).round() as usize;

        for k in 0..hit_len {
            let idx = start_sample + k;
            if idx >= total_samples {
                break;
            }
            let dt = (k as f64) / sample_rate;

            // High-frequency percussive click on every beat (strong broadband spectral flux).
            let click_env = (-dt * 75.0).exp();
            let click = click_env
                * (0.35 * (2.0 * std::f64::consts::PI * 1400.0 * dt).sin()
                    + 0.25 * (2.0 * std::f64::consts::PI * 2900.0 * dt).sin()
                    + 0.20 * (2.0 * std::f64::consts::PI * 4300.0 * dt).sin());

            // Low-bass kick (<150 Hz) with strong accent on bar downbeats.
            let bass_amp = if is_downbeat { 0.95 } else { 0.20 };
            let bass_env = (-dt * 18.0).exp();
            let bass_freq = 55.0 + 45.0 * (-dt * 35.0).exp();
            let bass = bass_amp * bass_env * (2.0 * std::f64::consts::PI * bass_freq * dt).sin();

            pcm[idx] = (pcm[idx] + (click + bass) as f32).clamp(-1.0, 1.0);
        }

        beat_idx += 1;
    }

    pcm
}

fn make_rgba_frame(width: u32, height: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> RgbaFrame {
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&f(x, y));
        }
    }
    RgbaFrame {
        width,
        height,
        rgba: Arc::new(data),
    }
}

fn make_solid_nv12(width: u32, height: u32, y_val: u8, u_val: u8, v_val: u8) -> DecodedFrame {
    let w = width as usize;
    let h = height as usize;
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);
    let y_plane = vec![y_val; w * h];
    let mut uv_plane = Vec::with_capacity(cw * 2 * ch);
    for _ in 0..(cw * ch) {
        uv_plane.push(u_val);
        uv_plane.push(v_val);
    }
    DecodedFrame {
        pts_us: 0,
        width,
        height,
        layout: PixelLayout::Nv12,
        color_space: ColorSpace::Rec709,
        y_plane,
        y_stride: w as u32,
        uv_plane,
        uv_stride: (cw * 2) as u32,
    }
}

fn make_solid_p010(width: u32, height: u32, y_10bit: u16, u_10bit: u16, v_10bit: u16) -> DecodedFrame {
    let w = width as usize;
    let h = height as usize;
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);
    let y_msb = (y_10bit << 6).to_le_bytes();
    let u_msb = (u_10bit << 6).to_le_bytes();
    let v_msb = (v_10bit << 6).to_le_bytes();
    let mut y_plane = Vec::with_capacity(w * 2 * h);
    for _ in 0..(w * h) {
        y_plane.extend_from_slice(&y_msb);
    }
    let mut uv_plane = Vec::with_capacity(cw * 4 * ch);
    for _ in 0..(cw * ch) {
        uv_plane.extend_from_slice(&u_msb);
        uv_plane.extend_from_slice(&v_msb);
    }
    DecodedFrame {
        pts_us: 0,
        width,
        height,
        layout: PixelLayout::P010,
        color_space: ColorSpace::Rec709,
        y_plane,
        y_stride: (w * 2) as u32,
        uv_plane,
        uv_stride: (cw * 4) as u32,
    }
}

#[test]
fn fft_pure_sine_bin_accuracy_and_parseval() {
    let n = 1024usize;
    let target_bin = 37usize;
    let signal: Vec<f32> = (0..n)
        .map(|i| (2.0 * PI * (target_bin as f32) * (i as f32) / (n as f32)).sin())
        .collect();

    // Parseval's theorem on complex fft_radix2.
    let mut complex: Vec<(f32, f32)> = signal.iter().map(|&x| (x, 0.0)).collect();
    let time_energy: f64 = signal.iter().map(|&x| (x as f64) * (x as f64)).sum();
    fft_radix2(&mut complex);
    let freq_energy: f64 = complex
        .iter()
        .map(|&(re, im)| (re as f64) * (re as f64) + (im as f64) * (im as f64))
        .sum::<f64>()
        / (n as f64);
    assert!(
        (time_energy - freq_energy).abs() / time_energy < 1e-4,
        "Parseval energy mismatch: time={time_energy}, freq={freq_energy}"
    );

    // real_fft_magnitudes should peak sharply at target_bin with magnitude N/2.
    let mags = real_fft_magnitudes(&signal);
    assert_eq!(mags.len(), n / 2);
    let (peak_bin, peak_val) = mags
        .iter()
        .copied()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("non-empty spectrum");
    assert_eq!(peak_bin, target_bin);
    assert!(
        (peak_val - (n as f32) / 2.0).abs() < 1e-2,
        "expected peak ~{}, got {peak_val}",
        n / 2
    );
    for (k, &m) in mags.iter().enumerate() {
        if k != target_bin {
            assert!(m < 1e-2, "unexpected spectral leakage at bin {k}: {m}");
        }
    }

    // Hann window sanity checks.
    let win = hann_window(n);
    assert_eq!(win.len(), n);
    assert!(win[0].abs() < 1e-6);
    assert!((win[n / 2] - 1.0).abs() < 1e-5);
    assert!((win[100] - win[n - 100]).abs() < 1e-5);
}

#[test]
fn music_detects_120_bpm_and_bar_phase() {
    let sr = 22_050.0;
    let bpm_true = 120.0;
    let start_sec = 0.5;
    let mono = synthesize_beat_track(16.0, sr, bpm_true, start_sec, 0);

    let analysis = analyze_music_pcm(&mono, sr).expect("should detect 120 BPM beat track");
    assert!(
        (analysis.bpm - bpm_true).abs() <= 2.0,
        "expected ~{bpm_true} BPM, got {:.2}",
        analysis.bpm
    );
    assert!(
        (analysis.period_us() - 500_000).abs() <= 10_000,
        "expected period_us ~500_000, got {}",
        analysis.period_us()
    );
    assert!(
        analysis.beats_us.len() >= 25 && analysis.beats_us.len() <= 35,
        "unexpected beat count: {}",
        analysis.beats_us.len()
    );
    assert_eq!(analysis.energy.len(), analysis.beats_us.len());
    assert!(
        analysis.beats_us.windows(2).all(|w| w[1] > w[0]),
        "beat timestamps must be strictly increasing"
    );

    // Beat closest to a downbeat (e.g. t = 2.5s = start_sec + 4 * 0.5s) must be a bar start.
    let target_downbeat_us = 2_500_000i64;
    let (nearest_idx, nearest_t) = analysis
        .beats_us
        .iter()
        .copied()
        .enumerate()
        .min_by_key(|&(_, t)| (t - target_downbeat_us).abs())
        .expect("has beats");
    assert!(
        (nearest_t - target_downbeat_us).abs() < 100_000,
        "expected a beat near 2.5s, nearest was {nearest_t}us (bpm={}, bar_phase={}, first_beats={:?})",
        analysis.bpm,
        analysis.bar_phase,
        &analysis.beats_us[..analysis.beats_us.len().min(10)]
    );
    assert!(
        analysis.is_bar_start(nearest_idx),
        "beat {nearest_idx} at {nearest_t}us should be bar start (bar_phase={})",
        analysis.bar_phase
    );
}

#[test]
fn music_detects_96_bpm_shifted_bar_phase_and_downsample() {
    let sr = 22_050.0;
    let bpm_true = 96.0;
    let start_sec = 0.625;
    let accent_phase = 2usize;
    let mono = synthesize_beat_track(18.0, sr, bpm_true, start_sec, accent_phase);

    let analysis = analyze_music_pcm(&mono, sr).expect("should detect 96 BPM beat track");
    assert!(
        (analysis.bpm - bpm_true).abs() <= 2.0,
        "expected ~{bpm_true} BPM, got {:.2}",
        analysis.bpm
    );

    // Accented downbeat at beat index 6: t = 0.625 + 6 * 0.625 = 4.375s.
    let target_downbeat_us = 4_375_000i64;
    let (nearest_idx, nearest_t) = analysis
        .beats_us
        .iter()
        .copied()
        .enumerate()
        .min_by_key(|&(_, t)| (t - target_downbeat_us).abs())
        .expect("has beats");
    assert!(
        (nearest_t - target_downbeat_us).abs() < 120_000,
        "expected beat near 4.375s, nearest was {nearest_t}us"
    );
    assert!(
        analysis.is_bar_start(nearest_idx),
        "expected accented beat {nearest_idx} at {nearest_t}us to be bar start (bpm={}, bar_phase={}, first_beats={:?})",
        analysis.bpm,
        analysis.bar_phase,
        &analysis.beats_us[..analysis.beats_us.len().min(10)]
    );

    // Too-short audio (< 6s), silent audio (>= 6s), and non-finite PCM all return None.
    assert!(analyze_music_pcm(&vec![0.0; 22_050 * 3], sr).is_none());
    assert!(
        analyze_music_pcm(&vec![0.0_f32; 22_050 * 10], sr).is_none(),
        "silent PCM must return None instead of fabricating a beat grid"
    );
    assert!(
        analyze_music_pcm(&vec![f32::NAN; 22_050 * 8], sr).is_none(),
        "NaN PCM must return None"
    );
    assert!(
        analyze_music_pcm(&vec![f32::INFINITY; 22_050 * 8], sr).is_none(),
        "infinite PCM must return None"
    );

    // Downsample 48 kHz stereo -> 22,050 Hz mono preserves beat tempo.
    let mono_48k = synthesize_beat_track(12.0, 48_000.0, 120.0, 0.5, 0);
    let mut stereo_48k = Vec::with_capacity(mono_48k.len() * 2);
    for s in mono_48k {
        stereo_48k.push(s);
        stereo_48k.push(s);
    }
    let down = downsample_stereo_48k_to_mono_22050(&stereo_48k);
    let expected_len = (12.0 * 22_050.0) as usize;
    assert!(
        (down.len() as isize - expected_len as isize).abs() <= 4,
        "unexpected downsampled len: {} vs {expected_len}",
        down.len()
    );
    let down_analysis = analyze_music_pcm(&down, 22_050.0).expect("downsampled beats");
    assert!(
        (down_analysis.bpm - 120.0).abs() <= 2.0,
        "expected ~120 BPM after downsampling, got {:.2}",
        down_analysis.bpm
    );
}

#[test]
fn frame_measure_discriminates_sharpness_luma_motion_and_color() {
    let checker = make_rgba_frame(160, 90, |x, y| {
        if (x + y) % 2 == 0 {
            [240, 240, 240, 255]
        } else {
            [20, 20, 20, 255]
        }
    });
    let uniform_gray = make_rgba_frame(160, 90, |_, _| [128, 128, 128, 255]);
    let bright = make_rgba_frame(160, 90, |_, _| [245, 245, 245, 255]);
    let dark = make_rgba_frame(160, 90, |_, _| [10, 10, 10, 255]);
    let colorful = make_rgba_frame(160, 90, |x, _| match (x / 40) % 4 {
        0 => [255, 10, 10, 255],
        1 => [10, 255, 10, 255],
        2 => [10, 10, 255, 255],
        _ => [255, 230, 10, 255],
    });

    let mut measure = FrameMeasure::new();
    let s_checker = measure.measure_rgba(&checker, 0).expect("checker sample");
    let s_checker_again = measure
        .measure_rgba(&checker, 100_000)
        .expect("checker repeat");
    let s_gray = measure
        .measure_rgba(&uniform_gray, 200_000)
        .expect("gray sample");
    let s_bright = measure
        .measure_rgba(&bright, 300_000)
        .expect("bright sample");
    let s_dark = measure.measure_rgba(&dark, 400_000).expect("dark sample");
    let s_color = measure
        .measure_rgba(&colorful, 500_000)
        .expect("colorful sample");

    assert!(
        s_checker.sharpness > s_gray.sharpness + 1000.0,
        "checkerboard should be far sharper than flat gray: {} vs {}",
        s_checker.sharpness,
        s_gray.sharpness
    );
    assert!(s_bright.luma > 0.9 && s_dark.luma < 0.1);
    assert!(
        s_checker_again.motion < 1e-6,
        "identical consecutive frame should have zero motion, got {}",
        s_checker_again.motion
    );
    assert!(
        s_dark.motion > 0.5,
        "bright -> dark transition should have high motion, got {}",
        s_dark.motion
    );
    assert!(
        s_color.color > 0.6 && s_color.color <= 1.5 && s_gray.color < 0.05,
        "colorful vs gray failed: color={}, gray={}",
        s_color.color,
        s_gray.color
    );

    // Verify NV12 and MSB-aligned P010 DecodedFrame support.
    let nv12_bright = make_solid_nv12(160, 90, 235, 128, 128);
    let nv12_dark = make_solid_nv12(160, 90, 16, 128, 128);
    let p010_bright = make_solid_p010(160, 90, 940, 512, 512);
    let p010_dark = make_solid_p010(160, 90, 64, 512, 512);

    let mut ym = FrameMeasure::new();
    let sn_b = ym.measure_decoded(&nv12_bright, 0).expect("nv12 bright");
    let sn_d = ym.measure_decoded(&nv12_dark, 100_000).expect("nv12 dark");
    let sp_b = ym.measure_decoded(&p010_bright, 200_000).expect("p010 bright");
    let sp_d = ym.measure_decoded(&p010_dark, 300_000).expect("p010 dark");

    assert!(sn_b.luma > 0.9 && sn_d.luma < 0.1, "nv12 luma: {sn_b:?} {sn_d:?}");
    assert!(sp_b.luma > 0.9 && sp_d.luma < 0.1, "p010 luma: {sp_b:?} {sp_d:?}");
    assert!(sn_d.motion > 0.5 && sp_d.motion > 0.5);
}

#[test]
fn disk_cache_hit_and_invalidation() {
    let dir = unique_temp_dir("cache");
    let media_file = dir.join("sample.mp4");
    std::fs::write(&media_file, b"initial media payload").expect("write media");

    let hash_before = file_fingerprint_hash(&media_file);
    assert!(!hash_before.is_empty());

    let analysis = ClipAnalysis {
        duration_us: 3_000_000,
        created_unix_secs: Some(1_700_000_000),
        samples: vec![FrameSample {
            time_us: 500_000,
            luma: 0.42,
            sharpness: 123.4,
            motion: 0.05,
            color: 0.77,
        }],
    };
    cache::store_cached(&dir, &media_file, "clip", ANALYSIS_CACHE_VERSION, &analysis)
        .expect("store cached");

    let hit: Option<ClipAnalysis> =
        cache::load_cached(&dir, &media_file, "clip", ANALYSIS_CACHE_VERSION);
    let hit = hit.expect("cache hit expected");
    assert_eq!(hit.duration_us, analysis.duration_us);
    assert_eq!(hit.samples.len(), 1);
    assert!((hit.samples[0].sharpness - 123.4).abs() < 1e-6);

    // Mutate file size -> fingerprint changes -> cache misses.
    std::fs::write(&media_file, b"initial media payload + mutated bytes").expect("mutate media");
    let hash_after = file_fingerprint_hash(&media_file);
    assert_ne!(hash_before, hash_after);
    let miss: Option<ClipAnalysis> =
        cache::load_cached(&dir, &media_file, "clip", ANALYSIS_CACHE_VERSION);
    assert!(miss.is_none(), "mutated file must invalidate cache");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn analyze_clip_and_contact_sheet_on_image_and_video_fixture() {
    let dir = unique_temp_dir("media");
    let cache_dir = dir.join("cache");
    let img_path = dir.join("colorful.png");

    // Create a colorful 1024x512 PNG to test image downscale (<=768px) and analysis.
    let mut img_buf = image::RgbImage::new(1024, 512);
    for (x, y, px) in img_buf.enumerate_pixels_mut() {
        *px = image::Rgb([
            ((x * 255) / 1024) as u8,
            ((y * 255) / 512) as u8,
            (((x + y) * 255) / 1536) as u8,
        ]);
    }
    img_buf.save(&img_path).expect("save synthetic png");

    let img_analysis = analyze_clip(
        &img_path,
        MediaKind::Image,
        DecodeBackend::Software,
        Some(&cache_dir),
    )
    .expect("analyze image");
    assert_eq!(img_analysis.duration_us, 5_000_000);
    assert_eq!(img_analysis.samples.len(), 1);
    assert_eq!(img_analysis.samples[0].time_us, 0);
    assert!(img_analysis.samples[0].color > 0.25);

    // Cache hit returns identical result.
    let img_analysis_2 = analyze_clip(
        &img_path,
        MediaKind::Image,
        DecodeBackend::Software,
        Some(&cache_dir),
    )
    .expect("cached image analysis");
    assert_eq!(img_analysis_2.duration_us, img_analysis.duration_us);
    assert!(
        (img_analysis_2.samples[0].luma - img_analysis.samples[0].luma).abs() < 1e-9
    );

    let img_sheet = make_contact_sheet(
        &img_path,
        MediaKind::Image,
        6,
        None,
        DecodeBackend::Software,
    )
    .expect("image contact sheet");
    assert!(img_sheet.jpeg.starts_with(&[0xFF, 0xD8]));
    assert!(img_sheet.width <= 768 && img_sheet.height <= 768);
    assert!(img_sheet.times_us.is_empty());
    let decoded_img = image::load_from_memory(&img_sheet.jpeg).expect("decode jpeg");
    assert_eq!(decoded_img.width(), img_sheet.width);
    assert_eq!(decoded_img.height(), img_sheet.height);

    // Real 4K H.264 video fixture test.
    let video_path = fixture_path("4k_h264_30.mp4");
    assert!(
        video_path.is_file(),
        "expected fixture at {}",
        video_path.display()
    );

    let clip_analysis = analyze_clip(
        &video_path,
        MediaKind::Video,
        DecodeBackend::Software,
        Some(&cache_dir),
    )
    .expect("analyze 4k_h264_30.mp4");
    assert!(clip_analysis.duration_us > 0);
    assert!(!clip_analysis.samples.is_empty());
    assert!(clip_analysis.samples.len() <= 60);
    assert!(
        clip_analysis
            .samples
            .windows(2)
            .all(|w| w[1].time_us > w[0].time_us),
        "sample timestamps must strictly increase"
    );
    for s in &clip_analysis.samples {
        assert!((0.0..=1.0).contains(&s.luma));
        assert!(s.sharpness >= 0.0);
        assert!((0.0..=1.5).contains(&s.color));
    }

    // Second call hits disk cache identically.
    let clip_analysis_cached = analyze_clip(
        &video_path,
        MediaKind::Video,
        DecodeBackend::Software,
        Some(&cache_dir),
    )
    .expect("cached video analysis");
    assert_eq!(clip_analysis_cached.samples.len(), clip_analysis.samples.len());
    assert_eq!(clip_analysis_cached.duration_us, clip_analysis.duration_us);

    // Contact sheet with 6 evenly spaced frames.
    let sheet = make_contact_sheet(
        &video_path,
        MediaKind::Video,
        6,
        None,
        DecodeBackend::Software,
    )
    .expect("6-frame video contact sheet");
    assert!(sheet.jpeg.starts_with(&[0xFF, 0xD8]));
    assert_eq!(sheet.times_us.len(), 6);
    assert!(sheet.times_us.windows(2).all(|w| w[1] > w[0]));
    let decoded_sheet = image::load_from_memory(&sheet.jpeg).expect("decode sheet jpeg");
    assert_eq!(decoded_sheet.width(), sheet.width);
    assert_eq!(decoded_sheet.height(), sheet.height);

    // Contact sheet with explicit timestamps.
    let explicit = make_contact_sheet(
        &video_path,
        MediaKind::Video,
        6,
        Some(&[1_500_000, 500_000]),
        DecodeBackend::Software,
    )
    .expect("explicit timestamp contact sheet");
    assert!(explicit.jpeg.starts_with(&[0xFF, 0xD8]));
    assert_eq!(explicit.times_us.len(), 2);
    assert!(explicit.times_us[0] < explicit.times_us[1]);

    // Real 10-bit P010 HLG fixture contact sheet smoke test.
    let hdr_path = fixture_path("4k_hevc_10bit_hlg.mp4");
    if hdr_path.is_file() {
        let hdr_sheet = make_contact_sheet(
            &hdr_path,
            MediaKind::Video,
            2,
            None,
            DecodeBackend::Software,
        )
        .expect("10-bit HLG contact sheet");
        assert!(hdr_sheet.jpeg.starts_with(&[0xFF, 0xD8]));
        assert_eq!(hdr_sheet.times_us.len(), 2);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_cache_dir_and_silent_video_music_analysis() {
    let default_dir = default_cache_dir();
    assert!(!default_dir.as_os_str().is_empty());

    let silent = fixture_path("silent_video.mp4");
    if silent.is_file() {
        let dir = unique_temp_dir("silent_music");
        let res = analyze_music(&silent, Some(&dir)).expect("analyze_music on silent video");
        assert!(res.is_none(), "silent video has no audio track");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
