use media_engine::{DecodeBackend, PreviewScale};
use spike_app::benchmark::run_benchmark;
use std::path::Path;

#[test]
fn benchmark_4k_hevc_and_dual_track_dissolve_produces_valid_metrics() {
    let m = run_benchmark(
        Path::new("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
        Some(Path::new("../../target/test-fixtures/4k_h264_30.mp4")),
        DecodeBackend::Auto,
        PreviewScale::Half,
    )
    .unwrap();
    assert!(m.fps_achieved > 0.0);
    assert!(m.max_av_drift_ms < 40.0, "drift={}", m.max_av_drift_ms);
    assert!(m.median_scrub_ms < 250.0, "scrub_ms={}", m.median_scrub_ms);
}
