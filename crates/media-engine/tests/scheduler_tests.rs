use std::path::PathBuf;
use std::time::Duration;
use media_engine::{DecodeBackend, FrameScheduler, PreviewScale, ScheduledTrack, ScrubCache};

#[test]
fn preview_scale_caps_4k_to_1080p_on_half_and_preserves_full() {
    assert_eq!(PreviewScale::Half.target_size(3840, 2160), (1920, 1080));
    assert_eq!(PreviewScale::Full.target_size(3840, 2160), (3840, 2160));
    assert_eq!(PreviewScale::Half.target_size(1280, 720), (1280, 720));
    assert_eq!(PreviewScale::Half.target_size(2160, 3840), (1080, 1920));
    assert_eq!(PreviewScale::Half.target_size(0, 0), (0, 0));
}

#[test]
fn rapid_scrub_oscillation_bounds_cache_and_resolves_latest_target() {
    // Review Focus #3: 30 rapid scrub requests must not deadlock or exceed max_cache_frames.
    let sched = FrameScheduler::new(
        vec![
            ScheduledTrack {
                path: PathBuf::from("../../target/test-fixtures/4k_h264_30.mp4"),
                offset_us: 0,
                backend: DecodeBackend::Auto,
            },
            ScheduledTrack {
                path: PathBuf::from("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
                offset_us: 0,
                backend: DecodeBackend::Auto,
            },
        ],
        16,
    )
    .unwrap();

    for i in 0..30 {
        let t = if i % 2 == 0 { 200_000 } else { 2_200_000 };
        sched.request_scrub(t);
    }
    sched.request_scrub(1_000_000);
    std::thread::sleep(Duration::from_millis(800));

    let frames = sched.current_frames(1_000_000);
    assert_eq!(frames.len(), 2);
    assert!(frames[0].is_some() && frames[1].is_some());
    assert!(sched.cache_len() <= 16);
}

#[test]
fn scrub_cache_populates_thumbnails_asynchronously() {
    let cache = ScrubCache::spawn(
        PathBuf::from("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
        8,
    );
    std::thread::sleep(Duration::from_millis(1200));
    assert!(cache.ready_count() >= 1);
    let thumb = cache.nearest(1_000_000).expect("nearest scrub thumb");
    assert_eq!(thumb.width, 320);
    assert_eq!(thumb.height, 180);
    assert_eq!(thumb.rgba.len(), (320 * 180 * 4) as usize);
}

#[test]
fn scrub_cache_handles_10bit_p010_and_alpha_channel() {
    let cache = ScrubCache::spawn(
        PathBuf::from("../../target/test-fixtures/4k_hevc_10bit_hlg.mp4"),
        4,
    );
    std::thread::sleep(Duration::from_millis(1200));
    assert!(cache.ready_count() >= 1);
    let thumb = cache.nearest(500_000).expect("10-bit scrub thumb");
    assert_eq!(thumb.width, 320);
    assert_eq!(thumb.height, 180);
    assert_eq!(thumb.rgba.len(), (320 * 180 * 4) as usize);
    assert!(thumb.rgba.chunks_exact(4).all(|px| px[3] == 255));
}

#[test]
fn scheduler_rejects_invalid_track_path_and_respects_track_offset() {
    let err = FrameScheduler::new(
        vec![ScheduledTrack {
            path: PathBuf::from("../../target/test-fixtures/does_not_exist.mp4"),
            offset_us: 0,
            backend: DecodeBackend::Auto,
        }],
        8,
    );
    assert!(err.is_err());

    let sched = FrameScheduler::new(
        vec![
            ScheduledTrack {
                path: PathBuf::from("../../target/test-fixtures/4k_h264_30.mp4"),
                offset_us: 0,
                backend: DecodeBackend::Auto,
            },
            ScheduledTrack {
                path: PathBuf::from("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
                offset_us: 1_000_000,
                backend: DecodeBackend::Auto,
            },
        ],
        2,
    )
    .unwrap();

    sched.request_scrub(500_000);
    let mut before_offset = sched.current_frames(500_000);
    for _ in 0..40 {
        if before_offset[0].is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        before_offset = sched.current_frames(500_000);
    }
    assert_eq!(before_offset.len(), 2);
    assert!(before_offset[0].is_some());
    assert!(before_offset[1].is_none(), "track 1 starts at 1_000_000us");
    assert!(sched.cache_len() <= 2);

    sched.request_scrub(1_500_000);
    let mut after_offset = sched.current_frames(1_500_000);
    for _ in 0..40 {
        if after_offset[0].is_some() && after_offset[1].is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        after_offset = sched.current_frames(1_500_000);
    }
    assert!(after_offset[0].is_some());
    assert!(after_offset[1].is_some());
    assert!(sched.cache_len() <= 2);
}
