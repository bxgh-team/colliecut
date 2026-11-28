//! Video and image quality sampling: luma, Laplacian sharpness, inter-frame motion, and
//! Hasler-Süsstrunk colorfulness over NV12, MSB-aligned P010, and RGBA frames.

use std::path::{Path, PathBuf};

use media_engine::{
    ColorSpace, DecodeBackend, DecodedFrame, PixelLayout, RgbaFrame, VideoDecoder, load_image_rgba,
};
use project_model::MediaKind;
use project_model::time::Micros;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::AnalyzerError;
use crate::cache::{
    ANALYSIS_CACHE_VERSION, default_cache_dir, load_cached, store_cached, system_time_to_unix_secs,
};

const GRAY_W: usize = 160;
const GRAY_H: usize = 90;
const COLOR_W: usize = 48;
const COLOR_H: usize = 27;
const DEFAULT_IMAGE_DURATION_US: Micros = 5_000_000;
const MIN_VIDEO_STEP_US: Micros = 250_000;
const MAX_VIDEO_SAMPLES: usize = 60;
const VIDEO_TAIL_MARGIN_US: Micros = 40_000;

/// Per-frame visual quality measurements at one clip timestamp.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameSample {
    pub time_us: Micros,
    /// Mean frame brightness in `[0.0, 1.0]`.
    pub luma: f64,
    /// 4-neighbor Laplacian variance (higher = sharper detail).
    pub sharpness: f64,
    /// Mean absolute normalized grayscale change vs the previous sampled frame.
    pub motion: f64,
    /// Hasler-Süsstrunk colorfulness metric normalized to `[0.0, 1.5]`.
    pub color: f64,
}

/// Complete visual quality analysis across a video or still image clip.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipAnalysis {
    pub duration_us: Micros,
    pub created_unix_secs: Option<i64>,
    pub samples: Vec<FrameSample>,
}

/// Stateful visual quality sampler that tracks the previous `160x90` luma frame for motion.
#[derive(Debug, Default, Clone)]
pub struct FrameMeasure {
    previous_gray: Option<Vec<u8>>,
}

impl FrameMeasure {
    /// Creates a new `FrameMeasure` with no prior frame history.
    pub fn new() -> Self {
        Self {
            previous_gray: None,
        }
    }

    /// Clears the previous-frame buffer used for inter-frame motion measurement.
    pub fn reset(&mut self) {
        self.previous_gray = None;
    }

    /// Measures luma, sharpness, motion, and colorfulness for an NV12 or MSB-aligned P010 frame.
    pub fn measure_decoded(&mut self, frame: &DecodedFrame, time_us: Micros) -> Option<FrameSample> {
        if !validate_decoded_frame(frame) {
            return None;
        }
        let gray = downscale_decoded_to_gray(frame, GRAY_W as u32, GRAY_H as u32)?;
        let rgb = downscale_decoded_to_rgb(frame, COLOR_W as u32, COLOR_H as u32)?;
        Some(self.compute_sample(gray, &rgb, time_us))
    }

    /// Measures luma, sharpness, motion, and colorfulness for a tightly packed sRGB RGBA8 frame.
    pub fn measure_rgba(&mut self, frame: &RgbaFrame, time_us: Micros) -> Option<FrameSample> {
        let expected = (frame.width as usize)
            .checked_mul(frame.height as usize)?
            .checked_mul(4)?;
        if frame.width == 0 || frame.height == 0 || frame.rgba.len() < expected {
            return None;
        }
        let gray = downscale_rgba_to_gray(frame, GRAY_W as u32, GRAY_H as u32);
        let rgb = downscale_rgba_to_rgb(frame, COLOR_W as u32, COLOR_H as u32);
        Some(self.compute_sample(gray, &rgb, time_us))
    }

    fn compute_sample(&mut self, gray: Vec<u8>, rgb_48x27: &[u8], time_us: Micros) -> FrameSample {
        let gray_count = (GRAY_W * GRAY_H) as f64;
        let luma_sum: u64 = gray.iter().map(|&v| u64::from(v)).sum();
        let luma = ((luma_sum as f64) / gray_count / 255.0).clamp(0.0, 1.0);

        // 4-neighbor Laplacian variance over interior pixels `(w-2) * (h-2)`.
        let lap_count = (GRAY_W - 2) * (GRAY_H - 2);
        let mut lap_vals = Vec::with_capacity(lap_count);
        let mut lap_sum = 0.0_f64;
        for y in 1..(GRAY_H - 1) {
            let row = y * GRAY_W;
            for x in 1..(GRAY_W - 1) {
                let c = f64::from(gray[row + x]) * 4.0;
                let n = f64::from(gray[row + x - 1])
                    + f64::from(gray[row + x + 1])
                    + f64::from(gray[row - GRAY_W + x])
                    + f64::from(gray[row + GRAY_W + x]);
                let val = n - c;
                lap_vals.push(val);
                lap_sum += val;
            }
        }
        let lap_mean = lap_sum / (lap_count as f64);
        let sharpness = lap_vals
            .iter()
            .map(|&v| {
                let d = v - lap_mean;
                d * d
            })
            .sum::<f64>()
            / (lap_count as f64);

        let motion = if let Some(prev) = self.previous_gray.as_ref() {
            let diff_sum: u64 = gray
                .iter()
                .zip(prev.iter())
                .map(|(&a, &b)| u64::from(a.abs_diff(b)))
                .sum();
            (diff_sum as f64) / gray_count / 255.0
        } else {
            0.0
        };
        self.previous_gray = Some(gray);

        // Hasler-Süsstrunk colorfulness over 48x27 sRGB pixels.
        let pixel_count = COLOR_W * COLOR_H;
        let mut rg = Vec::with_capacity(pixel_count);
        let mut yb = Vec::with_capacity(pixel_count);
        for px in rgb_48x27.chunks_exact(3) {
            let r = f64::from(px[0]);
            let g = f64::from(px[1]);
            let b = f64::from(px[2]);
            rg.push(r - g);
            yb.push(0.5 * (r + g) - b);
        }
        let (mrg, srg) = mean_std(&rg);
        let (myb, syb) = mean_std(&yb);
        let raw_color = ((srg * srg + syb * syb).sqrt() + 0.3 * (mrg * mrg + myb * myb).sqrt())
            / 110.0;
        let color = raw_color.clamp(0.0, 1.5);

        FrameSample {
            time_us,
            luma,
            sharpness,
            motion,
            color,
        }
    }
}

fn mean_std(values: &[f64]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0);
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let var = values
        .iter()
        .map(|&v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    (mean, var.sqrt())
}

/// Analyzes a video or still image clip, reading/writing disk cache under `cache_dir`
/// (or [`default_cache_dir`] when `cache_dir` is `None`).
pub fn analyze_clip(
    path: &Path,
    kind: MediaKind,
    backend: DecodeBackend,
    cache_dir: Option<&Path>,
) -> Result<ClipAnalysis, AnalyzerError> {
    if kind == MediaKind::Audio {
        return Err(AnalyzerError::UnsupportedMediaKind(kind));
    }

    let resolved_cache_dir: PathBuf = cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_cache_dir);

    if let Some(hit) =
        load_cached::<ClipAnalysis>(&resolved_cache_dir, path, "clip", ANALYSIS_CACHE_VERSION)
    {
        return Ok(hit);
    }

    let created_unix_secs = std::fs::metadata(path).ok().and_then(|meta| {
        meta.created()
            .ok()
            .or_else(|| meta.modified().ok())
            .map(system_time_to_unix_secs)
    });

    let analysis = match kind {
        MediaKind::Image => {
            let frame = load_image_rgba(path)?;
            let mut measure = FrameMeasure::new();
            let sample = measure.measure_rgba(&frame, 0).ok_or_else(|| {
                AnalyzerError::AnalysisFailed(format!(
                    "failed to measure image '{}'",
                    path.display()
                ))
            })?;
            ClipAnalysis {
                duration_us: DEFAULT_IMAGE_DURATION_US,
                created_unix_secs,
                samples: vec![sample],
            }
        }
        MediaKind::Video => analyze_video_file(path, backend, created_unix_secs)?,
        MediaKind::Audio => unreachable!("handled above"),
    };

    if let Err(err) = store_cached(
        &resolved_cache_dir,
        path,
        "clip",
        ANALYSIS_CACHE_VERSION,
        &analysis,
    ) {
        warn!(
            path = %path.display(),
            error = %err,
            "failed to persist clip analysis cache"
        );
    }

    Ok(analysis)
}

fn analyze_video_file(
    path: &Path,
    backend: DecodeBackend,
    created_unix_secs: Option<i64>,
) -> Result<ClipAnalysis, AnalyzerError> {
    let mut decoder = VideoDecoder::open(path, backend)?;
    let duration_us = decoder.probe_info().duration_us;
    if duration_us <= 0 {
        return Err(AnalyzerError::AnalysisFailed(format!(
            "video '{}' has non-positive duration ({duration_us}us)",
            path.display()
        )));
    }

    let step_us = (duration_us / (MAX_VIDEO_SAMPLES as Micros)).max(MIN_VIDEO_STEP_US);
    let mut timestamps = Vec::with_capacity(MAX_VIDEO_SAMPLES);
    let mut t = step_us / 2;
    let limit = duration_us.saturating_sub(VIDEO_TAIL_MARGIN_US);
    while t < limit && timestamps.len() < MAX_VIDEO_SAMPLES {
        timestamps.push(t);
        t = t.saturating_add(step_us);
    }
    if timestamps.is_empty() {
        timestamps.push(0);
    }

    let mut measure = FrameMeasure::new();
    let mut samples = Vec::with_capacity(timestamps.len());
    for req_us in timestamps {
        if let Some(frame) = decoder.seek_exact(req_us)?
            && let Some(sample) = measure.measure_decoded(&frame, req_us)
        {
            samples.push(sample);
        }
    }

    if samples.is_empty() {
        return Err(AnalyzerError::AnalysisFailed(format!(
            "no decodable video frames found in '{}'",
            path.display()
        )));
    }

    Ok(ClipAnalysis {
        duration_us,
        created_unix_secs,
        samples,
    })
}

pub(crate) fn validate_decoded_frame(frame: &DecodedFrame) -> bool {
    if frame.width == 0 || frame.height == 0 {
        return false;
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);
    let (min_y_row, min_uv_row) = match frame.layout {
        PixelLayout::Nv12 => (w, cw * 2),
        PixelLayout::P010 => (w * 2, cw * 4),
    };
    let y_stride = frame.y_stride as usize;
    let uv_stride = frame.uv_stride as usize;
    if y_stride < min_y_row || uv_stride < min_uv_row {
        return false;
    }
    let Some(y_needed) = y_stride.checked_mul(h) else {
        return false;
    };
    let Some(uv_needed) = uv_stride.checked_mul(ch) else {
        return false;
    };
    frame.y_plane.len() >= y_needed && frame.uv_plane.len() >= uv_needed
}

#[inline]
fn hlg_inverse_oetf_channel(v_in: f32) -> f32 {
    let v = v_in.clamp(0.0, 1.0);
    const A: f32 = 0.178_832_77;
    const B: f32 = 0.284_668_92;
    const C: f32 = 0.559_910_7;
    if v <= 0.5 {
        (v * v) / 3.0
    } else {
        (((v - C) / A).exp() + B) / 12.0
    }
}

#[inline]
fn pq_inverse_eotf_channel(v_in: f32) -> f32 {
    let v = v_in.clamp(0.0, 1.0);
    if v <= 0.0 {
        return 0.0;
    }
    const M1: f32 = 0.159_301_76;
    const M2: f32 = 78.843_75;
    const C1: f32 = 0.835_937_5;
    const C2: f32 = 18.851_563;
    const C3: f32 = 18.687_5;
    let vp = v.powf(1.0 / M2);
    let num = vp - C1;
    if num <= 0.0 {
        return 0.0;
    }
    let den = (C2 - C3 * vp).max(1e-6);
    (num / den).powf(1.0 / M1)
}

#[inline]
fn tonemap_aces_channel(x_in: f32) -> f32 {
    let x = x_in.max(0.0);
    let num = x * (2.51 * x + 0.03);
    let den = (x * (2.43 * x + 0.59) + 0.14).max(1e-6);
    (num / den).clamp(0.0, 1.0)
}

#[inline]
fn rec709_oetf_channel(v_in: f32) -> f32 {
    let v = v_in.clamp(0.0, 1.0);
    if v < 0.018 {
        4.5 * v
    } else {
        (1.099 * v.powf(0.45) - 0.099).clamp(0.0, 1.0)
    }
}

#[inline]
fn sample_decoded_y_norm(frame: &DecodedFrame, sx: usize, sy: usize) -> f32 {
    let y_stride = frame.y_stride as usize;
    match frame.layout {
        PixelLayout::Nv12 => {
            let y_raw = f32::from(frame.y_plane[sy * y_stride + sx]);
            ((y_raw - 16.0) / 219.0).clamp(0.0, 1.0)
        }
        PixelLayout::P010 => {
            let off = sy * y_stride + sx * 2;
            let y_u16 = u16::from_le_bytes([frame.y_plane[off], frame.y_plane[off + 1]]);
            ((f32::from(y_u16) - 4096.0) / 56_064.0).clamp(0.0, 1.0)
        }
    }
}

#[inline]
pub(crate) fn sample_decoded_rgb(frame: &DecodedFrame, sx: usize, sy: usize) -> [f32; 3] {
    let y_stride = frame.y_stride as usize;
    let uv_stride = frame.uv_stride as usize;
    let cx = sx >> 1;
    let cy = sy >> 1;

    let (y_norm, cb, cr) = match frame.layout {
        PixelLayout::Nv12 => {
            let y_raw = f32::from(frame.y_plane[sy * y_stride + sx]);
            let uv_off = cy * uv_stride + cx * 2;
            let u_raw = f32::from(frame.uv_plane[uv_off]);
            let v_raw = f32::from(frame.uv_plane[uv_off + 1]);
            (
                (y_raw - 16.0) / 219.0,
                (u_raw - 128.0) / 224.0,
                (v_raw - 128.0) / 224.0,
            )
        }
        PixelLayout::P010 => {
            let y_off = sy * y_stride + sx * 2;
            let y_u16 = u16::from_le_bytes([frame.y_plane[y_off], frame.y_plane[y_off + 1]]);
            let uv_off = cy * uv_stride + cx * 4;
            let u_u16 = u16::from_le_bytes([frame.uv_plane[uv_off], frame.uv_plane[uv_off + 1]]);
            let v_u16 = u16::from_le_bytes([frame.uv_plane[uv_off + 2], frame.uv_plane[uv_off + 3]]);
            (
                (f32::from(y_u16) - 4096.0) / 56_064.0,
                (f32::from(u_u16) - 32_768.0) / 57_344.0,
                (f32::from(v_u16) - 32_768.0) / 57_344.0,
            )
        }
    };

    match frame.color_space {
        ColorSpace::Bt2020Hlg | ColorSpace::Bt2020Pq => {
            let r_nl = (y_norm + 1.4746 * cr).clamp(0.0, 1.0);
            let g_nl = (y_norm - 0.164_553_13 * cb - 0.571_353_13 * cr).clamp(0.0, 1.0);
            let b_nl = (y_norm + 1.8814 * cb).clamp(0.0, 1.0);

            let (lr, lg, lb) = if frame.color_space == ColorSpace::Bt2020Hlg {
                let er = hlg_inverse_oetf_channel(r_nl);
                let eg = hlg_inverse_oetf_channel(g_nl);
                let eb = hlg_inverse_oetf_channel(b_nl);
                let ys = (0.2627 * er + 0.6780 * eg + 0.0593 * eb).max(1e-6);
                let gain = ys.powf(0.2) * 4.0;
                (er * gain, eg * gain, eb * gain)
            } else {
                const PQ_SCALE: f32 = 49.261_084;
                (
                    pq_inverse_eotf_channel(r_nl) * PQ_SCALE,
                    pq_inverse_eotf_channel(g_nl) * PQ_SCALE,
                    pq_inverse_eotf_channel(b_nl) * PQ_SCALE,
                )
            };

            let r709 = (1.660_491 * lr - 0.587_641_1 * lg - 0.072_849_9 * lb).max(0.0);
            let g709 = (-0.124_550_5 * lr + 1.132_899_9 * lg - 0.008_349_4 * lb).max(0.0);
            let b709 = (-0.018_150_8 * lr - 0.100_578_9 * lg + 1.118_729_7 * lb).max(0.0);

            [
                rec709_oetf_channel(tonemap_aces_channel(r709)),
                rec709_oetf_channel(tonemap_aces_channel(g709)),
                rec709_oetf_channel(tonemap_aces_channel(b709)),
            ]
        }
        ColorSpace::Rec709 | ColorSpace::Unknown => [
            (y_norm + 1.5748 * cr).clamp(0.0, 1.0),
            (y_norm - 0.187_324_27 * cb - 0.468_124_27 * cr).clamp(0.0, 1.0),
            (y_norm + 1.8556 * cb).clamp(0.0, 1.0),
        ],
    }
}

/// Downscales an NV12/P010 `DecodedFrame` directly into tightly packed `dst_w * dst_h * 3` sRGB RGB8.
pub(crate) fn downscale_decoded_to_rgb(
    frame: &DecodedFrame,
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    if dst_w == 0 || dst_h == 0 || !validate_decoded_frame(frame) {
        return None;
    }
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let taps_x = (src_w / dw).clamp(1, 3);
    let taps_y = (src_h / dh).clamp(1, 3);
    let inv_taps = 1.0 / ((taps_x * taps_y) as f32);
    let sx_scale = (src_w as f32) / (dw as f32);
    let sy_scale = (src_h as f32) / (dh as f32);

    let mut out = vec![0u8; dw * dh * 3];
    for dy in 0..dh {
        for dx in 0..dw {
            let mut r_acc = 0.0_f32;
            let mut g_acc = 0.0_f32;
            let mut b_acc = 0.0_f32;
            for ty in 0..taps_y {
                let fy = (dy as f32 + (ty as f32 + 0.5) / (taps_y as f32)) * sy_scale;
                let sy = (fy as usize).min(src_h - 1);
                for tx in 0..taps_x {
                    let fx = (dx as f32 + (tx as f32 + 0.5) / (taps_x as f32)) * sx_scale;
                    let sx = (fx as usize).min(src_w - 1);
                    let rgb = sample_decoded_rgb(frame, sx, sy);
                    r_acc += rgb[0];
                    g_acc += rgb[1];
                    b_acc += rgb[2];
                }
            }
            let dst = (dy * dw + dx) * 3;
            out[dst] = (r_acc * inv_taps * 255.0).round().clamp(0.0, 255.0) as u8;
            out[dst + 1] = (g_acc * inv_taps * 255.0).round().clamp(0.0, 255.0) as u8;
            out[dst + 2] = (b_acc * inv_taps * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Some(out)
}

fn downscale_decoded_to_gray(frame: &DecodedFrame, dst_w: u32, dst_h: u32) -> Option<Vec<u8>> {
    if dst_w == 0 || dst_h == 0 || !validate_decoded_frame(frame) {
        return None;
    }
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let taps_x = (src_w / dw).clamp(1, 3);
    let taps_y = (src_h / dh).clamp(1, 3);
    let inv_taps = 1.0 / ((taps_x * taps_y) as f32);
    let sx_scale = (src_w as f32) / (dw as f32);
    let sy_scale = (src_h as f32) / (dh as f32);
    let is_hdr = matches!(
        frame.color_space,
        ColorSpace::Bt2020Hlg | ColorSpace::Bt2020Pq
    );

    let mut out = vec![0u8; dw * dh];
    for dy in 0..dh {
        for dx in 0..dw {
            let mut acc = 0.0_f32;
            for ty in 0..taps_y {
                let fy = (dy as f32 + (ty as f32 + 0.5) / (taps_y as f32)) * sy_scale;
                let sy = (fy as usize).min(src_h - 1);
                for tx in 0..taps_x {
                    let fx = (dx as f32 + (tx as f32 + 0.5) / (taps_x as f32)) * sx_scale;
                    let sx = (fx as usize).min(src_w - 1);
                    acc += if is_hdr {
                        let rgb = sample_decoded_rgb(frame, sx, sy);
                        0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
                    } else {
                        sample_decoded_y_norm(frame, sx, sy)
                    };
                }
            }
            out[dy * dw + dx] = (acc * inv_taps * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Some(out)
}

/// Downscales an RGBA8 image into tightly packed sRGB RGB8 (compositing alpha over `#1A1A1A`).
pub(crate) fn downscale_rgba_to_rgb(frame: &RgbaFrame, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let taps_x = (src_w / dw).clamp(1, 3);
    let taps_y = (src_h / dh).clamp(1, 3);
    let inv_taps = 1.0 / ((taps_x * taps_y) as f32);
    let sx_scale = (src_w as f32) / (dw as f32);
    let sy_scale = (src_h as f32) / (dh as f32);
    let src = frame.rgba.as_slice();
    const BG: f32 = 26.0;

    let mut out = vec![0u8; dw * dh * 3];
    for dy in 0..dh {
        for dx in 0..dw {
            let mut r_acc = 0.0_f32;
            let mut g_acc = 0.0_f32;
            let mut b_acc = 0.0_f32;
            for ty in 0..taps_y {
                let fy = (dy as f32 + (ty as f32 + 0.5) / (taps_y as f32)) * sy_scale;
                let sy = (fy as usize).min(src_h - 1);
                for tx in 0..taps_x {
                    let fx = (dx as f32 + (tx as f32 + 0.5) / (taps_x as f32)) * sx_scale;
                    let sx = (fx as usize).min(src_w - 1);
                    let off = (sy * src_w + sx) * 4;
                    let a = f32::from(src[off + 3]) / 255.0;
                    let inv_a = 1.0 - a;
                    r_acc += f32::from(src[off]) * a + BG * inv_a;
                    g_acc += f32::from(src[off + 1]) * a + BG * inv_a;
                    b_acc += f32::from(src[off + 2]) * a + BG * inv_a;
                }
            }
            let dst = (dy * dw + dx) * 3;
            out[dst] = (r_acc * inv_taps).round().clamp(0.0, 255.0) as u8;
            out[dst + 1] = (g_acc * inv_taps).round().clamp(0.0, 255.0) as u8;
            out[dst + 2] = (b_acc * inv_taps).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn downscale_rgba_to_gray(frame: &RgbaFrame, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let rgb = downscale_rgba_to_rgb(frame, dst_w, dst_h);
    let mut gray = Vec::with_capacity((dst_w * dst_h) as usize);
    for px in rgb.chunks_exact(3) {
        let y = 0.2126 * f32::from(px[0]) + 0.7152 * f32::from(px[1]) + 0.0722 * f32::from(px[2]);
        gray.push(y.round().clamp(0.0, 255.0) as u8);
    }
    gray
}
