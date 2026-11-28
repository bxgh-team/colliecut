//! Timestamped 1–12 cell JPEG contact-sheet generator for video and still image inspection.

use std::path::Path;
use std::sync::OnceLock;

use ab_glyph::{Font, FontArc, FontVec, PxScale, ScaleFont, point};
use gpu_compositor::find_system_cjk_font_bytes;
use image::ColorType;
use image::codecs::jpeg::JpegEncoder;
use media_engine::{DecodeBackend, VideoDecoder, load_image_rgba};
use project_model::MediaKind;
use project_model::time::{MICROS_PER_SEC, Micros};

use crate::AnalyzerError;
use crate::video::{downscale_decoded_to_rgb, downscale_rgba_to_rgb};

const IMAGE_MAX_SIDE: u32 = 768;
const CELL_MAX_SIDE: u32 = 360;
const GRID_GAP_PX: u32 = 4;
const BG_RGB: [u8; 3] = [0x1A, 0x1A, 0x1A];
const JPEG_QUALITY: u8 = 80;
const MAX_CONTACT_FRAMES: usize = 12;

static BADGE_FONT: OnceLock<Option<FontArc>> = OnceLock::new();

fn badge_font() -> Option<&'static FontArc> {
    BADGE_FONT
        .get_or_init(|| {
            let (bytes, index) = find_system_cjk_font_bytes()?;
            let font_vec = FontVec::try_from_vec_and_index(bytes, index).ok()?;
            Some(FontArc::new(font_vec))
        })
        .as_ref()
}

/// Generated JPEG contact sheet along with its pixel dimensions and frame timestamps.
#[derive(Debug, Clone)]
pub struct ContactSheetResult {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub times_us: Vec<Micros>,
}

/// Builds a JPEG contact sheet for a still image or video clip.
///
/// - `MediaKind::Image`: downscales preserving aspect ratio to at most 768px on the longest side.
/// - `MediaKind::Video`: samples 1–12 frames (either `explicit_times_us` or evenly spaced across
///   the clip), lays them out in a grid (up to 4 columns, max 360px cell side, 4px `#1A1A1A` gaps),
///   stamps crisp bottom-left timestamp badges, and encodes JPEG at quality 80.
pub fn make_contact_sheet(
    path: &Path,
    kind: MediaKind,
    max_frames: usize,
    explicit_times_us: Option<&[Micros]>,
    backend: DecodeBackend,
) -> Result<ContactSheetResult, AnalyzerError> {
    match kind {
        MediaKind::Image => make_image_sheet(path),
        MediaKind::Video => make_video_sheet(path, max_frames, explicit_times_us, backend),
        MediaKind::Audio => Err(AnalyzerError::UnsupportedMediaKind(kind)),
    }
}

fn fit_dimensions(src_w: u32, src_h: u32, max_side: u32) -> (u32, u32) {
    let longest = src_w.max(src_h);
    if longest <= max_side {
        return (src_w.max(1), src_h.max(1));
    }
    let scale = (max_side as f64) / (longest as f64);
    let w = ((src_w as f64) * scale).round().max(1.0) as u32;
    let h = ((src_h as f64) * scale).round().max(1.0) as u32;
    (w, h)
}

fn encode_jpeg_rgb8(rgb: &[u8], width: u32, height: u32) -> Result<Vec<u8>, AnalyzerError> {
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY);
    encoder.encode(rgb, width, height, ColorType::Rgb8.into())?;
    Ok(jpeg)
}

fn make_image_sheet(path: &Path) -> Result<ContactSheetResult, AnalyzerError> {
    let frame = load_image_rgba(path)?;
    let (w, h) = fit_dimensions(frame.width, frame.height, IMAGE_MAX_SIDE);
    let rgb = downscale_rgba_to_rgb(&frame, w, h);
    let jpeg = encode_jpeg_rgb8(&rgb, w, h)?;
    Ok(ContactSheetResult {
        jpeg,
        width: w,
        height: h,
        times_us: Vec::new(),
    })
}

fn make_video_sheet(
    path: &Path,
    max_frames: usize,
    explicit_times_us: Option<&[Micros]>,
    backend: DecodeBackend,
) -> Result<ContactSheetResult, AnalyzerError> {
    let mut decoder = VideoDecoder::open(path, backend)?;
    let duration_us = decoder.probe_info().duration_us;
    if duration_us <= 0 {
        return Err(AnalyzerError::AnalysisFailed(format!(
            "video '{}' has non-positive duration ({duration_us}us)",
            path.display()
        )));
    }

    let max_t = duration_us.saturating_sub(50_000).max(0);
    let wanted: Vec<Micros> = match explicit_times_us {
        Some(ts) if !ts.is_empty() => ts
            .iter()
            .take(MAX_CONTACT_FRAMES)
            .map(|&t| t.clamp(0, max_t))
            .collect(),
        _ => {
            let n = max_frames.clamp(1, MAX_CONTACT_FRAMES);
            (0..n)
                .map(|i| {
                    (((i as f64) + 0.5) * (duration_us as f64) / (n as f64))
                        .round()
                        .clamp(0.0, max_t as f64) as Micros
                })
                .collect()
        }
    };

    let mut decoded_cells: Vec<(Micros, u32, u32, Vec<u8>)> = Vec::with_capacity(wanted.len());
    for t_us in wanted {
        if let Some(frame) = decoder.seek_exact(t_us)? {
            let (fw, fh) = fit_dimensions(frame.width, frame.height, CELL_MAX_SIDE);
            if let Some(rgb) = downscale_decoded_to_rgb(&frame, fw, fh) {
                decoded_cells.push((t_us, fw, fh, rgb));
            }
        }
    }

    decoded_cells.sort_by_key(|c| c.0);
    let Some(&(_, cell_w, cell_h, _)) = decoded_cells.first() else {
        return Err(AnalyzerError::AnalysisFailed(format!(
            "no video frames decoded for contact sheet of '{}'",
            path.display()
        )));
    };

    let count = decoded_cells.len();
    let columns = if count <= 4 {
        count
    } else if count <= 6 {
        3
    } else {
        4
    };
    let rows = count.div_ceil(columns);

    let sheet_w = (columns as u32) * cell_w + ((columns as u32).saturating_sub(1)) * GRID_GAP_PX;
    let sheet_h = (rows as u32) * cell_h + ((rows as u32).saturating_sub(1)) * GRID_GAP_PX;

    let mut canvas = vec![0u8; (sheet_w as usize) * (sheet_h as usize) * 3];
    for px in canvas.chunks_exact_mut(3) {
        px.copy_from_slice(&BG_RGB);
    }

    let font = badge_font();
    let mut times_us = Vec::with_capacity(count);
    for (idx, (t_us, fw, fh, rgb)) in decoded_cells.into_iter().enumerate() {
        let col = (idx % columns) as u32;
        let row = (idx / columns) as u32;
        let cell_x = col * (cell_w + GRID_GAP_PX);
        let cell_y = row * (cell_h + GRID_GAP_PX);

        blit_centered_fit(
            &mut canvas,
            sheet_w,
            sheet_h,
            cell_x,
            cell_y,
            cell_w,
            cell_h,
            &rgb,
            fw,
            fh,
        );

        let label = format!("{:.1}s", (t_us as f64) / (MICROS_PER_SEC as f64));
        draw_timestamp_badge(
            &mut canvas,
            sheet_w,
            sheet_h,
            cell_x,
            cell_y,
            cell_w,
            cell_h,
            &label,
            font,
        );

        times_us.push(t_us);
    }

    let jpeg = encode_jpeg_rgb8(&canvas, sheet_w, sheet_h)?;
    Ok(ContactSheetResult {
        jpeg,
        width: sheet_w,
        height: sheet_h,
        times_us,
    })
}

#[allow(clippy::too_many_arguments)]
fn blit_centered_fit(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    cell_x: u32,
    cell_y: u32,
    cell_w: u32,
    cell_h: u32,
    src: &[u8],
    src_w: u32,
    src_h: u32,
) {
    if src_w == cell_w && src_h == cell_h {
        let row_bytes = (src_w as usize) * 3;
        for y in 0..src_h {
            let dst_y = cell_y + y;
            if dst_y >= canvas_h {
                break;
            }
            let src_off = (y as usize) * row_bytes;
            let dst_off = ((dst_y as usize) * (canvas_w as usize) + (cell_x as usize)) * 3;
            canvas[dst_off..dst_off + row_bytes].copy_from_slice(&src[src_off..src_off + row_bytes]);
        }
        return;
    }

    let scale = ((cell_w as f64) / (src_w as f64)).min((cell_h as f64) / (src_h as f64));
    let draw_w = ((src_w as f64) * scale).round().max(1.0) as u32;
    let draw_h = ((src_h as f64) * scale).round().max(1.0) as u32;
    let off_x = cell_x + (cell_w.saturating_sub(draw_w)) / 2;
    let off_y = cell_y + (cell_h.saturating_sub(draw_h)) / 2;

    for dy in 0..draw_h {
        let dst_y = off_y + dy;
        if dst_y >= canvas_h {
            continue;
        }
        let sy = (((dy as f64 + 0.5) * (src_h as f64) / (draw_h as f64)) as u32).min(src_h - 1);
        for dx in 0..draw_w {
            let dst_x = off_x + dx;
            if dst_x >= canvas_w {
                continue;
            }
            let sx =
                (((dx as f64 + 0.5) * (src_w as f64) / (draw_w as f64)) as u32).min(src_w - 1);
            let s_off = ((sy as usize) * (src_w as usize) + (sx as usize)) * 3;
            let d_off = ((dst_y as usize) * (canvas_w as usize) + (dst_x as usize)) * 3;
            canvas[d_off..d_off + 3].copy_from_slice(&src[s_off..s_off + 3]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_timestamp_badge(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    cell_x: u32,
    cell_y: u32,
    cell_w: u32,
    cell_h: u32,
    label: &str,
    font: Option<&FontArc>,
) {
    let margin = 4u32;
    let pad_x = 5u32;
    let pad_y = 3u32;
    let font_px = (cell_h as f32 * 0.085).clamp(12.0, 16.0);

    let (text_w, text_h, ascent, glyphs) = if let Some(font) = font {
        let scale = PxScale::from(font_px);
        let scaled = font.as_scaled(scale);
        let mut cursor_x = 0.0_f32;
        let mut prev_id = None;
        let mut positioned = Vec::with_capacity(label.len());
        for ch in label.chars() {
            let gid = scaled.glyph_id(ch);
            if let Some(prev) = prev_id {
                cursor_x += scaled.kern(prev, gid);
            }
            positioned.push((gid, cursor_x));
            cursor_x += scaled.h_advance(gid);
            prev_id = Some(gid);
        }
        let ascent = scaled.ascent().max(font_px * 0.75);
        let descent = scaled.descent().min(0.0);
        let text_h = (ascent - descent).ceil().max(10.0) as u32;
        let text_w = cursor_x.ceil().max(12.0) as u32;
        (text_w, text_h, ascent, Some((font, scale, positioned)))
    } else {
        let est_w = ((label.len() as f32) * font_px * 0.6).ceil() as u32;
        let est_h = font_px.ceil() as u32;
        (est_w.max(12), est_h.max(10), font_px * 0.8, None)
    };

    let pill_w = (text_w + pad_x * 2).min(cell_w.saturating_sub(margin * 2));
    let pill_h = (text_h + pad_y * 2).min(cell_h.saturating_sub(margin * 2));
    if pill_w == 0 || pill_h == 0 {
        return;
    }

    let pill_x = cell_x + margin;
    let pill_y = cell_y + cell_h.saturating_sub(pill_h + margin);

    // Draw dark translucent pill (alpha = 0.65 black over underlying frame pixels).
    let pill_alpha = 0.65_f32;
    let inv_alpha = 1.0 - pill_alpha;
    for dy in 0..pill_h {
        let py = pill_y + dy;
        if py >= canvas_h {
            continue;
        }
        for dx in 0..pill_w {
            let px = pill_x + dx;
            if px >= canvas_w {
                continue;
            }
            let off = ((py as usize) * (canvas_w as usize) + (px as usize)) * 3;
            canvas[off] = (f32::from(canvas[off]) * inv_alpha).round() as u8;
            canvas[off + 1] = (f32::from(canvas[off + 1]) * inv_alpha).round() as u8;
            canvas[off + 2] = (f32::from(canvas[off + 2]) * inv_alpha).round() as u8;
        }
    }

    // Draw crisp white glyphs inside the pill when a system font is available.
    let Some((font, scale, positioned)) = glyphs else {
        return;
    };
    let origin_x = (pill_x + pad_x) as f32;
    let baseline_y = (pill_y + pad_y) as f32 + ascent;
    let clip_x0 = pill_x as i32;
    let clip_y0 = pill_y as i32;
    let clip_x1 = (pill_x + pill_w).min(canvas_w) as i32;
    let clip_y1 = (pill_y + pill_h).min(canvas_h) as i32;

    for (gid, x_off) in positioned {
        let glyph = gid.with_scale_and_position(scale, point(origin_x + x_off, baseline_y));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bb = outlined.px_bounds();
            let gx0 = bb.min.x.floor() as i32;
            let gy0 = bb.min.y.floor() as i32;
            outlined.draw(|rx, ry, cov| {
                let a = cov.clamp(0.0, 1.0);
                if a <= 1e-3 {
                    return;
                }
                let px = gx0 + rx as i32;
                let py = gy0 + ry as i32;
                if px >= clip_x0 && px < clip_x1 && py >= clip_y0 && py < clip_y1 {
                    let off = ((py as usize) * (canvas_w as usize) + (px as usize)) * 3;
                    let inv = 1.0 - a;
                    canvas[off] = (f32::from(canvas[off]) * inv + 255.0 * a).round() as u8;
                    canvas[off + 1] = (f32::from(canvas[off + 1]) * inv + 255.0 * a).round() as u8;
                    canvas[off + 2] = (f32::from(canvas[off + 2]) * inv + 255.0 * a).round() as u8;
                }
            });
        }
    }
}
