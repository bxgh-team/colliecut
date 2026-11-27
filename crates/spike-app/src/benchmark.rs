use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use audio_engine::{AudioEngine, AudioTrackSource, decode_audio_48k_stereo};
use gpu_compositor::{CompositeLayer, GpuCompositor, LookId};
use media_engine::{DecodeBackend, DecodedFrame, PreviewScale, VideoDecoder};
use project_model::time::Micros;
use serde::{Deserialize, Serialize};
use tracing::info;

const BENCHMARK_FRAME_COUNT: usize = 90;
const SEEK_TEST_FRACTIONS: [f64; 10] = [0.50, 0.12, 0.85, 0.28, 0.71, 0.05, 0.63, 0.39, 0.90, 0.19];

/// Phase 0 hard-gate benchmark results for 4K playback, A/V sync, and scrub latency.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkMetrics {
    pub backend_used: String,
    pub fps_achieved: f64,
    pub target_fps: f64,
    pub dropped_frame_pct: f64,
    pub median_scrub_ms: f64,
    pub max_av_drift_ms: f64,
    pub passed_phase0_gate: bool,
}

/// Evaluates whether `metrics` satisfy the Phase 0 hard gate.
pub fn passes_phase0_gate(
    fps_achieved: f64,
    target_fps: f64,
    max_av_drift_ms: f64,
    median_scrub_ms: f64,
) -> bool {
    fps_achieved >= target_fps * 0.95 && max_av_drift_ms < 40.0 && median_scrub_ms < 150.0
}

/// Runs a headless 90-frame decode + GPU composite + `MasterClock` sync loop followed by
/// 10 deterministic seeks across `clip_a` (and optional `clip_b` cross-dissolve).
pub fn run_benchmark(
    clip_a: &Path,
    clip_b: Option<&Path>,
    backend: DecodeBackend,
    scale: PreviewScale,
) -> Result<BenchmarkMetrics> {
    let mut dec_a = VideoDecoder::open(clip_a, backend)
        .with_context(|| format!("failed to open clip A '{}'", clip_a.display()))?;
    let probe_a = dec_a.probe_info().clone();
    let backend_used = format!("{:?}", dec_a.active_backend());

    let mut dec_b = match clip_b {
        Some(path_b) => Some(
            VideoDecoder::open(path_b, backend)
                .with_context(|| format!("failed to open clip B '{}'", path_b.display()))?,
        ),
        None => None,
    };

    let mut audio_tracks = Vec::new();
    let samples_a = decode_audio_48k_stereo(clip_a)
        .with_context(|| format!("failed to decode audio A '{}'", clip_a.display()))?;
    let track_gain = if clip_b.is_some() { 0.5 } else { 1.0 };
    if !samples_a.is_empty() {
        audio_tracks.push(AudioTrackSource {
            samples_48k_stereo: std::sync::Arc::new(samples_a),
            offset_us: 0,
            gain: track_gain,
            fade_in_us: 0,
            fade_out_us: 0,
        });
    }
    if let Some(path_b) = clip_b {
        let samples_b = decode_audio_48k_stereo(path_b)
            .with_context(|| format!("failed to decode audio B '{}'", path_b.display()))?;
        if !samples_b.is_empty() {
            audio_tracks.push(AudioTrackSource {
                samples_48k_stereo: std::sync::Arc::new(samples_b),
                offset_us: 0,
                gain: track_gain,
                fade_in_us: 0,
                fade_out_us: 0,
            });
        }
    }

    let mut compositor = GpuCompositor::new_headless().context("failed to init headless GPU compositor")?;
    let (render_w, render_h) = scale.target_size(probe_a.width.max(1), probe_a.height.max(1));
    let target_fps = if probe_a.fps.num > 0 && probe_a.fps.den > 0 {
        f64::from(probe_a.fps.num) / f64::from(probe_a.fps.den)
    } else {
        30.0
    };
    let frame_dur_us = probe_a.fps.frame_duration_us().max(1);

    let audio_engine = AudioEngine::start(audio_tracks);
    let clock = audio_engine.clock();

    let mut frame_b_cur: Option<DecodedFrame> = None;
    let mut loop_base_us: Micros = 0;
    let mut last_raw_pts_a: Micros = 0;
    let mut rendered_frames: usize = 0;
    let mut dropped_frames: usize = 0;
    let mut max_av_drift_ms: f64 = 0.0;
    let mut fallback_drift_ms: f64 = 0.0;

    clock.seek(0);
    clock.play();
    let bench_start = Instant::now();

    for _ in 0..BENCHMARK_FRAME_COUNT {
        let frame_a = match dec_a.next_frame()? {
            Some(f) => f,
            None => {
                loop_base_us = loop_base_us.saturating_add(last_raw_pts_a + frame_dur_us);
                if let Some(ref mut db) = dec_b {
                    frame_b_cur = db.seek_exact(0)?;
                }
                dec_a
                    .seek_exact(0)?
                    .context("clip A produced no frame after wrapping to 0")?
            }
        };
        last_raw_pts_a = frame_a.pts_us;
        let timeline_pts_us = loop_base_us.saturating_add(frame_a.pts_us);

        if let Some(ref mut db) = dec_b {
            advance_secondary_frame(db, &mut frame_b_cur, frame_a.pts_us)?;
        }

        // Wait if video decode is ahead of MasterClock so presentation stays A/V synced.
        while clock.position_us() < timeline_pts_us {
            let remaining_us = timeline_pts_us - clock.position_us();
            if remaining_us > 2_000 {
                std::thread::sleep(Duration::from_millis(1));
            } else {
                std::thread::yield_now();
            }
        }

        let present_us = clock.position_us();
        let late_us = present_us - timeline_pts_us;
        let drift_ms = (late_us.abs() as f64) / 1000.0;
        fallback_drift_ms = fallback_drift_ms.max(drift_ms);

        // Drop stale frames that fall more than one frame interval behind the master clock.
        if late_us > frame_dur_us {
            dropped_frames += 1;
            continue;
        }

        composite_preview_frame(
            &mut compositor,
            render_w,
            render_h,
            &frame_a,
            frame_b_cur.as_ref(),
            LookId::WarmFilm,
        )?;
        max_av_drift_ms = max_av_drift_ms.max(drift_ms);
        rendered_frames += 1;
    }

    let elapsed_secs = bench_start.elapsed().as_secs_f64().max(1e-6);
    clock.pause();

    if rendered_frames == 0 {
        max_av_drift_ms = fallback_drift_ms;
    }

    let fps_achieved = (rendered_frames as f64) / elapsed_secs;
    let dropped_frame_pct = (dropped_frames as f64) * 100.0 / (BENCHMARK_FRAME_COUNT as f64);

    // 10 deterministic non-sequential seeks across the clip to measure median scrub latency.
    let dur_a_us = probe_a.duration_us.max(frame_dur_us * 10);
    let dur_b_us = dec_b
        .as_ref()
        .map(|d| d.probe_info().duration_us.max(frame_dur_us))
        .unwrap_or(dur_a_us);

    let mut scrub_latencies_ms = Vec::with_capacity(SEEK_TEST_FRACTIONS.len());
    for frac in SEEK_TEST_FRACTIONS {
        let target_a = ((dur_a_us as f64) * frac).round() as Micros;
        let target_b = target_a.min(dur_b_us.saturating_sub(1));
        let t0 = Instant::now();
        let (res_a, res_b) = std::thread::scope(|s| {
            let handle_b = dec_b
                .as_mut()
                .map(|db| s.spawn(move || db.seek_exact(target_b)));
            let res_a = dec_a.seek_exact(target_a);
            let res_b = handle_b.map(|h| {
                h.join()
                    .map_err(|_| anyhow::anyhow!("seek worker thread panicked"))
            });
            (res_a, res_b)
        });
        let frame_a = res_a?.context("seek_exact returned None for clip A")?;
        let frame_b = match res_b {
            Some(joined) => joined??,
            None => None,
        };
        composite_preview_frame(
            &mut compositor,
            render_w,
            render_h,
            &frame_a,
            frame_b.as_ref(),
            LookId::WarmFilm,
        )?;
        scrub_latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    scrub_latencies_ms.sort_by(f64::total_cmp);
    let median_scrub_ms = median_sorted(&scrub_latencies_ms);
    let passed_phase0_gate =
        passes_phase0_gate(fps_achieved, target_fps, max_av_drift_ms, median_scrub_ms);

    drop(audio_engine);

    info!(
        backend = %backend_used,
        fps_achieved,
        target_fps,
        dropped_frame_pct,
        median_scrub_ms,
        max_av_drift_ms,
        passed_phase0_gate,
        "completed Phase 0 benchmark"
    );

    Ok(BenchmarkMetrics {
        backend_used,
        fps_achieved,
        target_fps,
        dropped_frame_pct,
        median_scrub_ms,
        max_av_drift_ms,
        passed_phase0_gate,
    })
}

fn advance_secondary_frame(
    dec_b: &mut VideoDecoder,
    current_b: &mut Option<DecodedFrame>,
    target_pts_us: Micros,
) -> Result<()> {
    if current_b.is_none() {
        *current_b = dec_b.next_frame()?;
    }
    while current_b
        .as_ref()
        .is_some_and(|f| f.pts_us < target_pts_us)
    {
        match dec_b.next_frame()? {
            Some(next) => *current_b = Some(next),
            None => {
                *current_b = dec_b.seek_exact(0)?;
                break;
            }
        }
    }
    Ok(())
}

fn composite_preview_frame(
    compositor: &mut GpuCompositor,
    width: u32,
    height: u32,
    frame_a: &DecodedFrame,
    frame_b: Option<&DecodedFrame>,
    look: LookId,
) -> Result<()> {
    let mut layers = Vec::with_capacity(2);
    layers.push(CompositeLayer {
        frame: frame_a,
        opacity: 1.0,
        look,
    });
    if let Some(fb) = frame_b {
        layers.push(CompositeLayer {
            frame: fb,
            opacity: 0.5,
            look,
        });
    }
    let _rgba = compositor.render_offscreen_rgba(width, height, &layers)?;
    Ok(())
}

fn median_sorted(sorted: &[f64]) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mid = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        0.5 * (sorted[mid - 1] + sorted[mid])
    } else {
        sorted[mid]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase0_gate_checks_all_three_thresholds() {
        assert!(passes_phase0_gate(28.6, 30.0, 25.0, 110.0));
        assert!(!passes_phase0_gate(28.0, 30.0, 25.0, 110.0));
        assert!(!passes_phase0_gate(30.0, 30.0, 40.0, 110.0));
        assert!(!passes_phase0_gate(30.0, 30.0, 10.0, 150.0));
    }

    #[test]
    fn median_sorted_handles_odd_and_even_lengths() {
        assert_eq!(median_sorted(&[]), 0.0);
        assert_eq!(median_sorted(&[12.0]), 12.0);
        assert_eq!(median_sorted(&[10.0, 20.0, 40.0]), 20.0);
        assert_eq!(median_sorted(&[10.0, 20.0, 30.0, 40.0]), 25.0);
    }
}
