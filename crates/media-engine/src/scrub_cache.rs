use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};

use project_model::time::Micros;
use tracing::warn;

use crate::decoder::{DecodeBackend, DecodedFrame, PixelLayout, VideoDecoder};

/// Target thumbnail width in pixels for the timeline scrub strip.
const SCRUB_THUMB_WIDTH: u32 = 320;

/// Downscaled RGBA thumbnail generated asynchronously for timeline scrub previews.
#[derive(Debug, Clone)]
pub struct ScrubThumb {
    pub pts_us: Micros,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Asynchronous background thumbnail strip cache for a single media file.
pub struct ScrubCache {
    thumbs: Arc<RwLock<Vec<Arc<ScrubThumb>>>>,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ScrubCache {
    /// Spawns a background thread that decodes up to `max_thumbs` evenly spaced
    /// thumbnails across the clip duration and stores them as 320px-wide RGBA images.
    pub fn spawn(path: PathBuf, max_thumbs: usize) -> Self {
        let thumbs = Arc::new(RwLock::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));

        if max_thumbs == 0 {
            return Self {
                thumbs,
                shutdown,
                worker: None,
            };
        }

        let thumbs_bg = Arc::clone(&thumbs);
        let shutdown_bg = Arc::clone(&shutdown);
        let worker = match thread::Builder::new()
            .name("scrub-cache".to_string())
            .spawn(move || {
                populate_scrub_thumbs(path, max_thumbs, &thumbs_bg, &shutdown_bg);
            }) {
            Ok(handle) => Some(handle),
            Err(err) => {
                warn!(error = %err, "failed to spawn scrub cache worker thread");
                None
            }
        };

        Self {
            thumbs,
            shutdown,
            worker,
        }
    }

    /// Returns the decoded thumbnail whose PTS is closest to `pts_us`, if any is ready.
    pub fn nearest(&self, pts_us: Micros) -> Option<Arc<ScrubThumb>> {
        let guard = self.thumbs.read().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .min_by_key(|thumb| (thumb.pts_us as i128 - pts_us as i128).abs())
            .map(Arc::clone)
    }

    /// Returns the number of thumbnails currently decoded and cached.
    pub fn ready_count(&self) -> usize {
        self.thumbs.read().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl Drop for ScrubCache {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn populate_scrub_thumbs(
    path: PathBuf,
    max_thumbs: usize,
    thumbs: &RwLock<Vec<Arc<ScrubThumb>>>,
    shutdown: &AtomicBool,
) {
    if shutdown.load(Ordering::Acquire) {
        return;
    }

    let mut decoder = match VideoDecoder::open(&path, DecodeBackend::Auto) {
        Ok(dec) => dec,
        Err(err) => {
            warn!(path = %path.display(), error = %err, "scrub cache failed to open decoder");
            return;
        }
    };

    let duration_us = decoder.probe_info().duration_us;
    let targets: Vec<Micros> = if max_thumbs == 1 || duration_us <= 0 {
        vec![0]
    } else {
        (0..max_thumbs)
            .map(|i| ((i as i128 * duration_us as i128) / max_thumbs as i128) as Micros)
            .collect()
    };

    for target_us in targets {
        if shutdown.load(Ordering::Acquire) {
            break;
        }

        match decoder.seek_exact(target_us) {
            Ok(Some(frame)) => {
                let thumb = Arc::new(downscale_frame_to_thumb(&frame, SCRUB_THUMB_WIDTH));
                let mut guard = thumbs.write().unwrap_or_else(|e| e.into_inner());
                if !guard.iter().any(|existing| existing.pts_us == thumb.pts_us) {
                    guard.push(thumb);
                    guard.sort_by_key(|t| t.pts_us);
                }
            }
            Ok(None) => {}
            Err(err) => {
                warn!(
                    path = %path.display(),
                    target_us,
                    error = %err,
                    "scrub cache seek failed"
                );
            }
        }
    }
}

/// Downscales an `Nv12` or `P010` decoded frame to an RGBA thumbnail of width `<= max_width`
/// using fast nearest sampling and Rec.709 integer YUV-to-RGB conversion.
fn downscale_frame_to_thumb(frame: &DecodedFrame, max_width: u32) -> ScrubThumb {
    if frame.width == 0 || frame.height == 0 || max_width == 0 {
        return ScrubThumb {
            pts_us: frame.pts_us,
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
    }

    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let dst_w_u32 = frame.width.min(max_width);
    let dst_h_u32 =
        ((frame.height as u64 * dst_w_u32 as u64 + frame.width as u64 / 2) / frame.width as u64)
            .max(1) as u32;
    let dst_w = dst_w_u32 as usize;
    let dst_h = dst_h_u32 as usize;

    let chroma_w = src_w.div_ceil(2);
    let chroma_h = src_h.div_ceil(2);
    let y_stride = frame.y_stride as usize;
    let uv_stride = frame.uv_stride as usize;

    let src_xs: Vec<usize> = (0..dst_w)
        .map(|dx| ((dx * src_w) / dst_w).min(src_w - 1))
        .collect();

    let mut rgba = vec![0u8; dst_w * dst_h * 4];

    for dy in 0..dst_h {
        let sy = ((dy * src_h) / dst_h).min(src_h - 1);
        let cy = (sy / 2).min(chroma_h - 1);
        let dst_row = &mut rgba[dy * dst_w * 4..(dy + 1) * dst_w * 4];

        let y_row_start = sy * y_stride;
        let uv_row_start = cy * uv_stride;

        match frame.layout {
            PixelLayout::Nv12 => {
                if y_row_start + src_w > frame.y_plane.len()
                    || uv_row_start + chroma_w * 2 > frame.uv_plane.len()
                {
                    continue;
                }
                let y_row = &frame.y_plane[y_row_start..y_row_start + src_w];
                let uv_row = &frame.uv_plane[uv_row_start..uv_row_start + chroma_w * 2];

                for (dx, &sx) in src_xs.iter().enumerate() {
                    let cx = (sx / 2).min(chroma_w - 1);
                    let y = y_row[sx];
                    let u = uv_row[cx * 2];
                    let v = uv_row[cx * 2 + 1];
                    let [r, g, b] = yuv_rec709_to_rgb(y, u, v);
                    let out = &mut dst_row[dx * 4..dx * 4 + 4];
                    out[0] = r;
                    out[1] = g;
                    out[2] = b;
                    out[3] = 255;
                }
            }
            PixelLayout::P010 => {
                // P010 stores MSB-aligned 10-bit little-endian u16 samples; the high byte (`>> 8`)
                // gives the 8-bit luma/chroma sample directly.
                if y_row_start + src_w * 2 > frame.y_plane.len()
                    || uv_row_start + chroma_w * 4 > frame.uv_plane.len()
                {
                    continue;
                }
                let y_row = &frame.y_plane[y_row_start..y_row_start + src_w * 2];
                let uv_row = &frame.uv_plane[uv_row_start..uv_row_start + chroma_w * 4];

                for (dx, &sx) in src_xs.iter().enumerate() {
                    let cx = (sx / 2).min(chroma_w - 1);
                    let y = y_row[sx * 2 + 1];
                    let u = uv_row[cx * 4 + 1];
                    let v = uv_row[cx * 4 + 3];
                    let [r, g, b] = yuv_rec709_to_rgb(y, u, v);
                    let out = &mut dst_row[dx * 4..dx * 4 + 4];
                    out[0] = r;
                    out[1] = g;
                    out[2] = b;
                    out[3] = 255;
                }
            }
        }
    }

    ScrubThumb {
        pts_us: frame.pts_us,
        width: dst_w_u32,
        height: dst_h_u32,
        rgba,
    }
}

#[inline]
fn yuv_rec709_to_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = (y as i32) - 16;
    let d = (u as i32) - 128;
    let e = (v as i32) - 128;

    let r = (298 * c + 459 * e + 128) >> 8;
    let g = (298 * c - 55 * d - 136 * e + 128) >> 8;
    let b = (298 * c + 541 * d + 128) >> 8;

    [
        r.clamp(0, 255) as u8,
        g.clamp(0, 255) as u8,
        b.clamp(0, 255) as u8,
    ]
}
