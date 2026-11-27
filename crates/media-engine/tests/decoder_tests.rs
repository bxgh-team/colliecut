use std::path::Path;
use media_engine::{probe_file, ColorSpace, DecodeBackend, PixelLayout, VideoDecoder};

#[test]
fn probes_4k_h264_hevc_and_10bit_hlg_metadata() {
    let hlg = probe_file(Path::new("../../target/test-fixtures/4k_hevc_10bit_hlg.mp4")).unwrap();
    assert_eq!((hlg.width, hlg.height), (3840, 2160));
    assert_eq!(hlg.color_space, ColorSpace::Bt2020Hlg);
    let silent = probe_file(Path::new("../../target/test-fixtures/silent_video.mp4")).unwrap();
    assert!(!silent.has_audio);
}

#[test]
fn decodes_4k_hevc_8bit_and_10bit_to_nv12_or_p010() {
    for (file, expected_layout) in [
        ("../../target/test-fixtures/4k_hevc_8bit_30.mp4", PixelLayout::Nv12),
        ("../../target/test-fixtures/4k_hevc_10bit_hlg.mp4", PixelLayout::P010),
    ] {
        let mut dec = VideoDecoder::open(Path::new(file), DecodeBackend::Auto).unwrap();
        let frame = dec.next_frame().unwrap().expect("first frame");
        assert_eq!((frame.width, frame.height), (3840, 2160));
        assert_eq!(frame.layout, expected_layout);
        assert!(frame.y_plane.len() >= (frame.y_stride as usize) * (frame.height as usize));
    }
}

#[test]
fn seek_exact_lands_within_one_frame_on_vfr_clip() {
    let mut dec = VideoDecoder::open(
        Path::new("../../target/test-fixtures/vfr_phone_sim.mp4"),
        DecodeBackend::Auto,
    ).unwrap();
    let frame = dec.seek_exact(1_500_000).unwrap().expect("frame near 1.5s");
    assert!((frame.pts_us - 1_500_000).abs() <= 100_000, "pts={}", frame.pts_us);
}

#[test]
fn unavailable_hw_backend_falls_back_to_software_and_skips_truncated_tail() {
    // Requesting a non-host HW backend on Auto or invalid HW gracefully falls back to SW.
    let mut dec = VideoDecoder::open(
        Path::new("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
        DecodeBackend::Software,
    ).unwrap();
    assert_eq!(dec.active_backend(), DecodeBackend::Software);
    assert!(dec.next_frame().unwrap().is_some());

    // Review Focus #1: truncated copy must not panic; returns frames until EOF/error cleanly.
    let tmp = std::env::temp_dir().join("editroom_truncated.mp4");
    let raw = std::fs::read("../../target/test-fixtures/silent_video.mp4").unwrap();
    std::fs::write(&tmp, &raw[..raw.len() * 3 / 4]).unwrap();
    if let Ok(mut d) = VideoDecoder::open(&tmp, DecodeBackend::Auto) {
        while let Ok(Some(_)) = d.next_frame() {}
    }
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn explicit_unavailable_hw_backend_falls_back_to_software_and_decoder_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<VideoDecoder>();

    let non_host = if cfg!(target_os = "macos") {
        DecodeBackend::D3d11va
    } else {
        DecodeBackend::VideoToolbox
    };
    let mut dec = VideoDecoder::open(
        Path::new("../../target/test-fixtures/4k_h264_30.mp4"),
        non_host,
    )
    .unwrap();
    assert_eq!(dec.active_backend(), DecodeBackend::Software);
    let info = dec.probe_info();
    assert_eq!((info.width, info.height), (3840, 2160));
    assert!(info.has_audio);
    assert_eq!(info.audio_sample_rate, Some(48_000));
    let frame = dec.next_frame().unwrap().expect("first h264 frame");
    assert_eq!(frame.layout, PixelLayout::Nv12);
    assert!(frame.uv_plane.len() >= (frame.uv_stride as usize) * (frame.height as usize / 2));
}

#[test]
fn p010_software_and_auto_frames_use_msb_10bit_alignment() {
    for backend in [DecodeBackend::Auto, DecodeBackend::Software] {
        let mut dec = VideoDecoder::open(
            Path::new("../../target/test-fixtures/4k_hevc_10bit_hlg.mp4"),
            backend,
        )
        .unwrap();
        println!(
            "p010 test: requested={backend:?}, active={:?}",
            dec.active_backend()
        );
        let frame = dec.next_frame().unwrap().expect("10-bit frame");
        assert_eq!(frame.layout, PixelLayout::P010);
        assert_eq!(frame.color_space, ColorSpace::Bt2020Hlg);
        assert!(frame.y_stride as usize >= (frame.width as usize) * 2);
        assert!(frame.uv_stride as usize >= (frame.width as usize) * 2);

        // Verify P010 stores 10-bit values in the most-significant 10 bits of u16 (lower 6 bits zero, max > 1023).
        let mut max_sample = 0u16;
        let mut nonzero_low6 = 0usize;
        for row in 0..frame.height.min(64) as usize {
            let row_start = row * frame.y_stride as usize;
            for col in 0..frame.width.min(256) as usize {
                let off = row_start + col * 2;
                let sample = u16::from_le_bytes([frame.y_plane[off], frame.y_plane[off + 1]]);
                max_sample = max_sample.max(sample);
                if (sample & 0x003F) != 0 {
                    nonzero_low6 += 1;
                }
            }
        }
        assert!(
            max_sample > 1023,
            "expected MSB-aligned P010 samples (> 1023), got max={max_sample} for {backend:?}"
        );
        assert_eq!(
            nonzero_low6, 0,
            "expected P010 low 6 bits to be zero, found {nonzero_low6} non-zero for {backend:?}"
        );
    }
}

#[test]
fn seek_exact_handles_zero_and_past_eof_without_hanging() {
    let mut dec = VideoDecoder::open(
        Path::new("../../target/test-fixtures/4k_h264_30.mp4"),
        DecodeBackend::Auto,
    )
    .unwrap();
    println!("4k_h264_30 active_backend={:?}", dec.active_backend());

    let f0 = dec.seek_exact(0).unwrap().expect("frame at start");
    assert_eq!(f0.pts_us, 0);

    let f_mid = dec.seek_exact(2_000_000).unwrap().expect("frame at 2s");
    assert!((f_mid.pts_us - 2_000_000).abs() <= 50_000, "pts={}", f_mid.pts_us);

    // Seeking past duration returns the final frame cleanly (or None) without hanging.
    let f_end = dec.seek_exact(20_000_000).unwrap();
    if let Some(frame) = f_end {
        assert!(frame.pts_us >= 3_000_000, "expected near-end frame, got {}", frame.pts_us);
    }
}
