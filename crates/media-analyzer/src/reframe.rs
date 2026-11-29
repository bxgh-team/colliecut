//! Smart Subject-Tracking Auto-Reframe (`16:9 ↔ 9:16 ↔ 1:1 ↔ 4:5`).
//!
//! Uses local visual saliency (skin/portrait detection + Sobel detail energy + chroma contrast
//! against frame border) to track the main subject (person, pet/Border Collie, moving object)
//! across each clip and emits smooth Bezier `ClipKeyframes::x`/`y` tracking curves while scaling
//! footage cleanly to fill the target aspect ratio and adapting titles/captions to safe zones.

use std::path::Path;

use media_engine::{DecodeBackend, VideoDecoder, load_image_rgba};
use project_model::time::Micros;
use project_model::{
    AspectPreset, ClipId, ClipKeyframes, ClipKind, ClipTransform, EasingKind, MediaKind, Project,
};
use serde::{Deserialize, Serialize};

const MAX_TRACK_SAMPLES: usize = 8;

/// Tracked subject center at one clip-local timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SubjectSample {
    pub local_us: Micros,
    /// Normalized subject horizontal center in `[0.0, 1.0]` (`0.5` = frame center).
    pub center_x: f32,
    /// Normalized subject vertical center in `[0.0, 1.0]` (`0.5` = frame center).
    pub center_y: f32,
    /// Tracking confidence in `[0.0, 1.0]`.
    pub confidence: f32,
}

/// Summary report returned by [`auto_reframe_project`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReframeReport {
    pub target_width: u32,
    pub target_height: u32,
    pub reframed_clips: Vec<ClipId>,
    pub total_keyframes_created: usize,
    pub titles_adjusted: usize,
    pub captions_adjusted: bool,
}

/// Estimates the primary visual subject center `(cx, cy, confidence)` in `[0, 1]` for an RGBA8 frame.
///
/// Combines YCbCr portrait skin-tone weighting, Sobel edge/detail sharpness energy (detects pets,
/// people, and high-detail foreground subjects), and chroma contrast against the border background.
pub fn compute_frame_saliency_center(rgba: &[u8], width: u32, height: u32) -> (f32, f32, f32) {
    let w = width as usize;
    let h = height as usize;
    if w < 3 || h < 3 || rgba.len() < w * h * 4 {
        return (0.5, 0.5, 0.0);
    }

    // Estimate border background average RGB so foreground subjects that differ from the background pop out.
    let mut bg_r = 0.0f64;
    let mut bg_g = 0.0f64;
    let mut bg_b = 0.0f64;
    let mut bg_n = 0usize;
    for x in 0..w {
        for &y in &[0usize, h - 1] {
            let i = (y * w + x) * 4;
            bg_r += f64::from(rgba[i]);
            bg_g += f64::from(rgba[i + 1]);
            bg_b += f64::from(rgba[i + 2]);
            bg_n += 1;
        }
    }
    let bg_n = bg_n.max(1) as f64;
    let mean_bg = [(bg_r / bg_n) as f32, (bg_g / bg_n) as f32, (bg_b / bg_n) as f32];

    let luma_at = |x: usize, y: usize| -> f32 {
        let i = (y * w + x) * 4;
        0.2126 * f32::from(rgba[i]) + 0.7152 * f32::from(rgba[i + 1]) + 0.0722 * f32::from(rgba[i + 2])
    };

    let mut sum_w = 0.0f64;
    let mut sum_x = 0.0f64;
    let mut sum_y = 0.0f64;
    let mut max_sal = 0.0f32;

    for y in 1..(h - 1) {
        let ny = (y as f32 + 0.5) / h as f32;
        for x in 1..(w - 1) {
            let nx = (x as f32 + 0.5) / w as f32;
            let i = (y * w + x) * 4;
            let r = f32::from(rgba[i]);
            let g = f32::from(rgba[i + 1]);
            let b = f32::from(rgba[i + 2]);

            // 1. Edge/detail Sobel magnitude (normalized 0..1)
            let gx = luma_at(x + 1, y) - luma_at(x - 1, y);
            let gy = luma_at(x, y + 1) - luma_at(x, y - 1);
            let edge = ((gx * gx + gy * gy).sqrt() / 360.0).clamp(0.0, 1.0);

            // 2. Foreground color contrast vs border mean
            let dr = r - mean_bg[0];
            let dg = g - mean_bg[1];
            let db = b - mean_bg[2];
            let contrast = ((dr * dr + dg * dg + db * db).sqrt() / 441.0).clamp(0.0, 1.0);

            // 3. YCbCr skin-tone portrait boost
            let cb = 128.0 - 0.168736 * r - 0.331264 * g + 0.5 * b;
            let cr = 128.0 + 0.5 * r - 0.418688 * g - 0.081312 * b;
            let skin = if (77.0..=127.0).contains(&cb) && (133.0..=173.0).contains(&cr) {
                0.55
            } else {
                0.0
            };

            // Mild Gaussian center prior so symmetrical textures stay calm near center.
            let dx = nx - 0.5;
            let dy = ny - 0.5;
            let center_prior = (-1.2 * (dx * dx + dy * dy)).exp();

            let sal = (edge * 0.55 + contrast * 0.45 + skin) * (0.55 + 0.45 * center_prior);
            if sal > 0.12 {
                let w_val = f64::from(sal * sal);
                sum_w += w_val;
                sum_x += w_val * f64::from(nx);
                sum_y += w_val * f64::from(ny);
                max_sal = max_sal.max(sal);
            }
        }
    }

    if sum_w <= 1e-6 {
        return (0.5, 0.5, 0.0);
    }
    let cx = ((sum_x / sum_w) as f32).clamp(0.05, 0.95);
    let cy = ((sum_y / sum_w) as f32).clamp(0.05, 0.95);
    let conf = (max_sal * 1.4).clamp(0.0, 1.0);
    (cx, cy, conf)
}

/// Samples up to 8 evenly spaced frames inside a clip's active source window to build a subject trajectory.
pub fn track_clip_subject(
    path: &Path,
    kind: MediaKind,
    source_start_us: Micros,
    clip_duration_us: Micros,
    speed: f64,
    backend: DecodeBackend,
) -> Vec<SubjectSample> {
    let mut out = Vec::new();
    match kind {
        MediaKind::Audio => {}
        MediaKind::Image => {
            if let Ok(img) = load_image_rgba(path) {
                let (cx, cy, conf) = compute_frame_saliency_center(&img.rgba, img.width, img.height);
                out.push(SubjectSample {
                    local_us: 0,
                    center_x: cx,
                    center_y: cy,
                    confidence: conf,
                });
            }
        }
        MediaKind::Video => {
            if let Ok(mut decoder) = VideoDecoder::open(path, backend) {
                let dur = clip_duration_us.max(1);
                let count = MAX_TRACK_SAMPLES.min(((dur / 500_000) as usize).max(2));
                for i in 0..count {
                    let frac = if count == 1 {
                        0.5
                    } else {
                        (i as f64) / ((count - 1) as f64)
                    };
                    let local_us = ((dur as f64) * frac).round() as Micros;
                    let src_us = source_start_us
                        .saturating_add(((local_us as f64) * speed.max(0.1)).round() as Micros);
                    if let Ok(Some(frame)) = decoder.seek_exact(src_us)
                        && let Some(rgba) = small_rgba_from_decoded(&frame, 64, 36)
                    {
                        let (cx, cy, conf) = compute_frame_saliency_center(&rgba, 64, 36);
                        out.push(SubjectSample {
                            local_us,
                            center_x: cx,
                            center_y: cy,
                            confidence: conf,
                        });
                    }
                }
            }
        }
    }
    out
}

/// Automatically reframes `project` to `target` aspect ratio (`9:16` / `16:9` / `1:1` / `4:5`),
/// filling the canvas without black bars, generating smooth Bezier subject-tracking keyframes
/// when `track_subject == true`, and adapting titles & captions to platform safe zones.
pub fn auto_reframe_project(
    project: &mut Project,
    target: AspectPreset,
    track_subject: bool,
    backend: DecodeBackend,
) -> ReframeReport {
    project.apply_aspect_preset(target);
    let target_w = project.width.max(1);
    let target_h = project.height.max(1);
    let dst_aspect = (target_w as f32) / (target_h as f32);

    let mut reframed_clips = Vec::new();
    let mut total_keyframes_created = 0usize;
    let mut titles_adjusted = 0usize;

    // Gather asset metadata upfront to avoid borrow conflicts while mutating clips.
    let asset_meta: std::collections::HashMap<_, _> = project
        .assets
        .iter()
        .map(|a| (a.id.clone(), (a.path.clone(), a.kind, a.width, a.height)))
        .collect();

    for clip in &mut project.clips {
        match clip.kind {
            ClipKind::Video | ClipKind::Image => {
                let Some(ref aid) = clip.asset_id else {
                    continue;
                };
                let Some((path, kind, src_w, src_h)) = asset_meta.get(aid) else {
                    continue;
                };
                if *src_w == 0 || *src_h == 0 {
                    continue;
                }
                let src_aspect = (*src_w as f32) / (*src_h as f32);
                let ratio_diff = (src_aspect / dst_aspect).max(dst_aspect / src_aspect);
                if ratio_diff < 1.04 {
                    continue;
                }

                // Scale so source fills the new aspect ratio cleanly with zero letterbox/pillarbox bars.
                let fill_scale = ratio_diff.clamp(1.0, 3.5);
                let mut tf = clip.transform.unwrap_or_default();
                tf.scale = fill_scale;
                tf.x = 0.0;
                tf.y = 0.0;
                tf.zoom = None;

                // Maximum safe pan offset that keeps source edges flush with canvas edges.
                let (max_pan_x, max_pan_y) = if src_aspect > dst_aspect {
                    (((src_aspect / dst_aspect) - 1.0) * 0.5, 0.0)
                } else {
                    (0.0, ((dst_aspect / src_aspect) - 1.0) * 0.5)
                };

                if track_subject {
                    let samples = track_clip_subject(
                        Path::new(path),
                        *kind,
                        clip.source_start_us,
                        clip.duration_us,
                        clip.clamped_speed(),
                        backend,
                    );
                    if !samples.is_empty() {
                        let kf = clip.keyframes.get_or_insert_with(ClipKeyframes::default);
                        kf.x.points.clear();
                        kf.y.points.clear();
                        for s in &samples {
                            // Subject at center_x > 0.5 means pan layer LEFT (negative offset_x) to center subject!
                            let pan_x = ((0.5 - s.center_x) * fill_scale)
                                .clamp(-max_pan_x, max_pan_x);
                            let pan_y = ((0.5 - s.center_y) * fill_scale)
                                .clamp(-max_pan_y, max_pan_y);
                            if max_pan_x > 0.005 {
                                kf.x.set_point(s.local_us, pan_x, EasingKind::EaseInOut);
                                total_keyframes_created += 1;
                            }
                            if max_pan_y > 0.005 {
                                kf.y.set_point(s.local_us, pan_y, EasingKind::EaseInOut);
                                total_keyframes_created += 1;
                            }
                        }
                        if kf.is_empty() {
                            clip.keyframes = None;
                        }
                    }
                }

                clip.transform = Some(ClipTransform {
                    scale: tf.scale,
                    x: tf.x,
                    y: tf.y,
                    zoom: None,
                });
                reframed_clips.push(clip.id.clone());
            }
            ClipKind::Text => {
                // Keep titles crisp and safe inside narrow vertical/square canvases.
                let max_size = if target_w < target_h {
                    82.0
                } else if target_w == target_h {
                    96.0
                } else {
                    128.0
                };
                if clip.text.size > max_size {
                    clip.text.size = max_size;
                    titles_adjusted += 1;
                }
            }
            ClipKind::Solid | ClipKind::Audio => {}
        }
    }

    let mut captions_adjusted = false;
    if let Some(cap) = project.captions.as_mut() {
        if target_w < target_h {
            // Vertical 9:16 (Douyin / Xiaohongshu / Reels): lift above bottom UI chrome.
            cap.style.y = 0.76;
            cap.style.size = cap.style.size.min(54.0);
        } else {
            cap.style.y = 0.84;
        }
        captions_adjusted = true;
    }

    ReframeReport {
        target_width: target_w,
        target_height: target_h,
        reframed_clips,
        total_keyframes_created,
        titles_adjusted,
        captions_adjusted,
    }
}

fn small_rgba_from_decoded(
    frame: &media_engine::DecodedFrame,
    out_w: u32,
    out_h: u32,
) -> Option<Vec<u8>> {
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    if src_w == 0 || src_h == 0 || frame.y_plane.is_empty() || frame.uv_plane.is_empty() {
        return None;
    }
    let is_p010 = matches!(frame.layout, media_engine::PixelLayout::P010);
    let mut rgba = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    let y_stride = frame.y_stride as usize;
    let uv_stride = frame.uv_stride as usize;

    for oy in 0..(out_h as usize) {
        let sy = (oy * src_h / (out_h as usize)).min(src_h - 1);
        let uv_row = sy / 2;
        for ox in 0..(out_w as usize) {
            let sx = (ox * src_w / (out_w as usize)).min(src_w - 1);
            let uv_col = (sx / 2) * 2;
            let (y_val, u_val, v_val) = if is_p010 {
                let y_off = sy * y_stride + sx * 2;
                let uv_off = uv_row * uv_stride + uv_col * 2;
                if y_off + 1 >= frame.y_plane.len() || uv_off + 3 >= frame.uv_plane.len() {
                    continue;
                }
                let y16 = u16::from_le_bytes([frame.y_plane[y_off], frame.y_plane[y_off + 1]]);
                let u16v = u16::from_le_bytes([frame.uv_plane[uv_off], frame.uv_plane[uv_off + 1]]);
                let v16v =
                    u16::from_le_bytes([frame.uv_plane[uv_off + 2], frame.uv_plane[uv_off + 3]]);
                (
                    f32::from((y16 >> 8) as u8),
                    f32::from((u16v >> 8) as u8),
                    f32::from((v16v >> 8) as u8),
                )
            } else {
                let y_off = sy * y_stride + sx;
                let uv_off = uv_row * uv_stride + uv_col;
                if y_off >= frame.y_plane.len() || uv_off + 1 >= frame.uv_plane.len() {
                    continue;
                }
                (
                    f32::from(frame.y_plane[y_off]),
                    f32::from(frame.uv_plane[uv_off]),
                    f32::from(frame.uv_plane[uv_off + 1]),
                )
            };
            let yf = (y_val - 16.0).max(0.0) * 1.164383;
            let uf = u_val - 128.0;
            let vf = v_val - 128.0;
            let dst = (oy * (out_w as usize) + ox) * 4;
            rgba[dst] = (yf + 1.596027 * vf).clamp(0.0, 255.0) as u8;
            rgba[dst + 1] = (yf - 0.391762 * uf - 0.812968 * vf).clamp(0.0, 255.0) as u8;
            rgba[dst + 2] = (yf + 2.017232 * uf).clamp(0.0, 255.0) as u8;
            rgba[dst + 3] = 255;
        }
    }
    Some(rgba)
}
