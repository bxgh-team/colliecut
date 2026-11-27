use project_model::time::{
    FrameRate, MICROS_PER_SEC, Rational, TimeRange, micros_to_pts, pts_to_micros,
};

#[test]
fn pts_90khz_and_ntsc_roundtrip_without_drift() {
    let tb_90k = Rational { num: 1, den: 90_000 };
    assert_eq!(pts_to_micros(90_000, tb_90k), Some(MICROS_PER_SEC));
    assert_eq!(micros_to_pts(MICROS_PER_SEC, tb_90k), 90_000);

    // 29.97 fps: 1001/30000 timebase, frame 3000 = 100.1s exact
    let tb_ntsc = Rational { num: 1001, den: 30_000 };
    assert_eq!(pts_to_micros(3000, tb_ntsc), Some(100_100_000));
    assert_eq!(micros_to_pts(100_100_000, tb_ntsc), 3000);
    assert_eq!(pts_to_micros(100, Rational { num: 1, den: 0 }), None);
    assert_eq!(pts_to_micros(100, Rational { num: 1, den: -90_000 }), None);
}

#[test]
fn pts_large_90khz_stream_does_not_overflow_i64() {
    let tb_90k = Rational { num: 1, den: 90_000 };
    // 10,000 hours at 90 kHz: pts = 3_240_000_000, pts * 1_000_000 exceeds i64 if not using i128,
    // wait: 3_240_000_000 * 1_000_000 = 3.24e15 (< i64::MAX ~9.22e18). Use 20_000_000_000_000 pts:
    // 2e13 * 1e6 = 2e19 > i64::MAX, divided by 90_000 = 222_222_222_222_222 us (< i64::MAX).
    let huge_pts = 18_000_000_000_000_i64; // 1.8e13 * 1e6 = 1.8e19 > i64::MAX
    assert_eq!(pts_to_micros(huge_pts, tb_90k), Some(200_000_000_000_000));
    assert_eq!(micros_to_pts(200_000_000_000_000, tb_90k), huge_pts);
}

#[test]
fn snap_frame_handles_negative_and_exact_boundaries() {
    let fps30 = FrameRate { num: 30, den: 1 };
    assert_eq!(fps30.frame_duration_us(), 33_333);
    assert_eq!(fps30.snap_frame(0), 0);
    assert_eq!(fps30.snap_frame(1_000_000), 1_000_000);
    assert_eq!(fps30.snap_frame(-50_000), 0);

    let ntsc = FrameRate { num: 30_000, den: 1001 };
    assert_eq!(ntsc.frame_duration_us(), 33_367);
    assert_eq!(ntsc.snap_frame(100_100_000), 100_100_000);

    let range = TimeRange::new(100, 500);
    assert_eq!(range.duration(), 400);
    assert!(!range.is_empty());
    assert!(range.contains(100));
    assert!(!range.contains(500));
}
