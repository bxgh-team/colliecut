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

/// Maximum sequential decode steps allowed in a single secondary-track advance call.
pub(crate) const MAX_SECONDARY_ADVANCE_STEPS: usize = 120;

/// Computes the wrapped secondary clip target timestamp for `primary_pts_us` given Clip B's duration.
pub(crate) fn wrapped_secondary_target(primary_pts_us: Micros, dur_b_us: Micros) -> Micros {
    let clamped = primary_pts_us.max(0);
    if dur_b_us > 0 {
        clamped % dur_b_us
    } else {
        clamped
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SecondaryDecodeOp {
    Next,
    SeekZero,
}

/// Advances secondary-track frame state to match `primary_pts_us` wrapped modulo `dur_b_us`.
///
/// Only seeks back to `0` when the wrapped target actually wraps below `current_b`'s PTS,
/// and bounds sequential decodes with an EOF and non-advancing-PTS guard so a shorter Clip B
/// never triggers an O(N) decode storm or endless loop.
pub(crate) fn advance_secondary_with<T, E, DecodeFn>(
    current_b: &mut Option<T>,
    last_target_b: &mut Option<Micros>,
    pts_of: impl Fn(&T) -> Micros,
    primary_pts_us: Micros,
    dur_b_us: Micros,
    mut decode: DecodeFn,
) -> Result<(), E>
where
    DecodeFn: FnMut(SecondaryDecodeOp) -> Result<Option<T>, E>,
{
    let target_b = wrapped_secondary_target(primary_pts_us, dur_b_us);

    let had_current = current_b.is_some();
    if !had_current {
        *current_b = decode(SecondaryDecodeOp::Next)?;
    }

    let wrapped = match *last_target_b {
        Some(prev) => target_b < prev,
        None => had_current,
    };
    if wrapped && current_b.as_ref().is_some_and(|f| target_b < pts_of(f)) {
        *current_b = decode(SecondaryDecodeOp::SeekZero)?;
    }
    *last_target_b = Some(target_b);

    for _ in 0..MAX_SECONDARY_ADVANCE_STEPS {
        let Some(cur_pts) = current_b.as_ref().map(&pts_of) else {
            break;
        };
        if cur_pts >= target_b {
            break;
        }
        match decode(SecondaryDecodeOp::Next)? {
            Some(next) => {
                let next_pts = pts_of(&next);
                *current_b = Some(next);
                if next_pts <= cur_pts {
                    break;
                }
            }
            None => {
                // Reached EOF before target_b (e.g. last frame PTS < metadata duration_us);
                // hold the last decoded frame until target_b wraps below it.
                break;
            }
        }
    }

    Ok(())
}

/// Computes absolute A/V presentation drift in milliseconds between master clock and frame PTS.
fn av_drift_ms(clock_pos_us: Micros, timeline_pts_us: Micros) -> f64 {
    ((clock_pos_us as i128 - timeline_pts_us as i128).abs() as f64) / 1000.0
}

/// Updates the running maximum end-to-end A/V drift across both dropped and composited frames.
fn record_av_drift_sample(max_av_drift_ms: &mut f64, clock_pos_us: Micros, timeline_pts_us: Micros) {
    *max_av_drift_ms = max_av_drift_ms.max(av_drift_ms(clock_pos_us, timeline_pts_us));
}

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
            source_start_us: 0,
            duration_us: None,
            speed: 1.0,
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
                source_start_us: 0,
                duration_us: None,
                speed: 1.0,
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
    let mut last_target_b: Option<Micros> = None;
    let mut loop_base_us: Micros = 0;
    let mut last_raw_pts_a: Micros = 0;
    let mut next_expected_pts_a: Micros = 0;
    let mut rendered_frames: usize = 0;
    let mut dropped_frames: usize = 0;
    let mut max_av_drift_ms: f64 = 0.0;

    clock.seek(0);
    clock.play();
    let bench_start = Instant::now();

    for _ in 0..BENCHMARK_FRAME_COUNT {
        let expected_a = next_expected_pts_a;
        let (frame_a_res, secondary_res) = std::thread::scope(|s| {
            let frame_b_ref = &mut frame_b_cur;
            let last_target_b_ref = &mut last_target_b;
            let handle_b = dec_b.as_mut().map(|db| {
                s.spawn(move || {
                    advance_secondary_frame(db, frame_b_ref, last_target_b_ref, expected_a)
                })
            });
            let res_a = dec_a.next_frame();
            let res_b = handle_b
                .map(|h| {
                    h.join()
                        .map_err(|_| anyhow::anyhow!("secondary decode thread panicked"))?
                })
                .transpose();
            (res_a, res_b)
        });
        let frame_a = match frame_a_res? {
            Some(f) => f,
            None => {
                loop_base_us = loop_base_us.saturating_add(last_raw_pts_a + frame_dur_us);
                if let Some(ref mut db) = dec_b {
                    frame_b_cur = db.seek_exact(0)?;
                    last_target_b = Some(0);
                }
                dec_a
                    .seek_exact(0)?
                    .context("clip A produced no frame after wrapping to 0")?
            }
        };
        let _ = secondary_res?;
        last_raw_pts_a = frame_a.pts_us;
        // Advance speculative target by half a frame so integer-microsecond rounding (e.g. 60fps
        // 16666us vs 16667us) never overshoots the actual next PTS and triggers a false wrap seek.
        next_expected_pts_a = frame_a.pts_us.saturating_add((frame_dur_us / 2).max(1));
        let timeline_pts_us = loop_base_us.saturating_add(frame_a.pts_us);

        // Reconcile secondary track if actual PTS differed from expected (e.g. VFR or loop wrap).
        if let Some(ref mut db) = dec_b {
            advance_secondary_frame(db, &mut frame_b_cur, &mut last_target_b, frame_a.pts_us)?;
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

        let pre_composite_us = clock.position_us();
        let late_us = pre_composite_us - timeline_pts_us;

        // Drop stale frames that fall more than one frame interval behind the master clock,
        // while still recording their real lag in max_av_drift_ms.
        if late_us > frame_dur_us {
            record_av_drift_sample(&mut max_av_drift_ms, pre_composite_us, timeline_pts_us);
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
        let post_composite_us = clock.position_us();
        record_av_drift_sample(&mut max_av_drift_ms, post_composite_us, timeline_pts_us);
        rendered_frames += 1;
    }

    let elapsed_secs = bench_start.elapsed().as_secs_f64().max(1e-6);
    clock.pause();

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
    last_target_b: &mut Option<Micros>,
    primary_pts_us: Micros,
) -> Result<()> {
    let dur_b_us = dec_b.probe_info().duration_us;
    advance_secondary_with(
        current_b,
        last_target_b,
        |f| f.pts_us,
        primary_pts_us,
        dur_b_us,
        |op| match op {
            SecondaryDecodeOp::Next => dec_b.next_frame().map_err(anyhow::Error::from),
            SecondaryDecodeOp::SeekZero => dec_b.seek_exact(0).map_err(anyhow::Error::from),
        },
    )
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

    #[test]
    fn secondary_wrap_avoids_decode_storm_when_primary_exceeds_clip_b_duration() {
        // Clip B is 1.0s (30 frames @ 33_333 us; last frame PTS = 966_657),
        // while Clip A plays for 3.0s (90 frames).
        let dur_b: Micros = 1_000_000;
        let clip_b_frames: Vec<Micros> = (0..30).map(|i| i * 33_333).collect();
        let mut cursor: usize = 0;
        let mut total_next_calls: usize = 0;
        let mut total_seek_calls: usize = 0;

        let mut current_b: Option<Micros> = None;
        let mut last_target_b: Option<Micros> = None;

        for frame_idx in 0..90 {
            let pts_a = frame_idx * 33_333;
            let next_before = total_next_calls;
            let seek_before = total_seek_calls;

            advance_secondary_with(
                &mut current_b,
                &mut last_target_b,
                |&pts| pts,
                pts_a,
                dur_b,
                |op| -> Result<Option<Micros>, ()> {
                    match op {
                        SecondaryDecodeOp::Next => {
                            total_next_calls += 1;
                            if cursor < clip_b_frames.len() {
                                let pts = clip_b_frames[cursor];
                                cursor += 1;
                                Ok(Some(pts))
                            } else {
                                Ok(None)
                            }
                        }
                        SecondaryDecodeOp::SeekZero => {
                            total_seek_calls += 1;
                            cursor = 1;
                            Ok(Some(clip_b_frames[0]))
                        }
                    }
                },
            )
            .unwrap();

            let next_this_frame = total_next_calls - next_before;
            let seek_this_frame = total_seek_calls - seek_before;
            assert!(
                next_this_frame <= 2,
                "frame {frame_idx} (pts_a={pts_a}) decoded {next_this_frame} frames (expected O(1))"
            );
            assert!(seek_this_frame <= 1);
            assert!(current_b.is_some());
        }

        // Clip B should have wrapped around at 1.0s and 2.0s (exactly 2 seeks total across 3.0s).
        assert_eq!(total_seek_calls, 2);
        assert!(
            total_next_calls <= 95,
            "expected ~90 sequential decodes across 3 loops, got {total_next_calls}"
        );
    }

    #[test]
    fn secondary_wrap_guards_against_eof_and_non_advancing_pts() {
        let mut current_b: Option<Micros> = Some(0);
        let mut last_target_b: Option<Micros> = Some(0);
        let mut next_calls = 0usize;

        advance_secondary_with(
            &mut current_b,
            &mut last_target_b,
            |&pts| pts,
            500_000,
            1_000_000,
            |op| -> Result<Option<Micros>, ()> {
                match op {
                    SecondaryDecodeOp::Next => {
                        next_calls += 1;
                        Ok(Some(0)) // Stuck non-advancing PTS.
                    }
                    SecondaryDecodeOp::SeekZero => Ok(Some(0)),
                }
            },
        )
        .unwrap();

        assert_eq!(next_calls, 1, "must break immediately on non-advancing PTS");
    }

    #[test]
    fn av_drift_accounting_includes_dropped_and_post_composite_lag() {
        let mut max_drift = 0.0;
        // On-time frame that finishes compositing 8.5 ms after its PTS.
        record_av_drift_sample(&mut max_drift, 108_500, 100_000);
        assert!((max_drift - 8.5).abs() < 1e-6);

        // Dropped frame 52.0 ms behind the master clock must not be excluded from max drift.
        record_av_drift_sample(&mut max_drift, 252_000, 200_000);
        assert!((max_drift - 52.0).abs() < 1e-6);

        // Subsequent small drift does not reduce the recorded maximum.
        record_av_drift_sample(&mut max_drift, 304_000, 300_000);
        assert!((max_drift - 52.0).abs() < 1e-6);
    }

    #[test]
    fn speculative_half_frame_advance_does_not_false_wrap_at_60fps() {
        let dur_b: Micros = 29_950_000;
        let frame_dur_us: Micros = 16_667;
        let mut cursor_b: usize = 0;
        let mut current_b: Option<Micros> = None;
        let mut last_target_b: Option<Micros> = None;
        let mut seek_calls = 0usize;
        let mut next_calls = 0usize;
        let mut expected_a: Micros = 0;

        // Simulate 60fps truncated microsecond timestamps (0, 16666, 33333, 50000, ...)
        for idx in 0..90usize {
            let actual_pts_a = ((idx as i64) * 1_000_000) / 60;
            for target in [expected_a, actual_pts_a] {
                advance_secondary_with(
                    &mut current_b,
                    &mut last_target_b,
                    |&pts| pts,
                    target,
                    dur_b,
                    |op| -> Result<Option<Micros>, ()> {
                        match op {
                            SecondaryDecodeOp::Next => {
                                next_calls += 1;
                                let pts = ((cursor_b as i64) * 1_000_000) / 60;
                                cursor_b += 1;
                                Ok(Some(pts))
                            }
                            SecondaryDecodeOp::SeekZero => {
                                seek_calls += 1;
                                cursor_b = 1;
                                Ok(Some(0))
                            }
                        }
                    },
                )
                .unwrap();
            }
            expected_a = actual_pts_a.saturating_add((frame_dur_us / 2).max(1));
        }

        assert_eq!(seek_calls, 0, "half-frame speculative target must never trigger false SeekZero");
        assert_eq!(next_calls, 90, "expected exactly 1 secondary decode per 60fps frame");
    }
}
