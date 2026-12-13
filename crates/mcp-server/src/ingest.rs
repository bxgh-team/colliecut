//! Batch AI asset ingestion & visual QC contact-sheet generator (`colliecut ingest`).
//!
//! Eliminates repetitive manual ffmpeg/python glue scripts between generative video/image tools
//! (e.g. Google Flow, Veo, Nano Banana) and CollieCut:
//! - Scans an input directory of videos and images deterministically (natural filename order)
//! - Probes dimensions, FPS, duration, and audio presence via `media_engine::probe_media`
//! - Optionally strips hallucinated AI video audio losslessly (`ffmpeg -c:v copy -an`) into `out_dir`
//! - Generates a labeled `N×3` (`5% / 50% / 92%`) visual QC contact sheet for instant anomaly spotting
//! - Emits a structured `assets_manifest.json` tracking clip metadata and review status.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::{Rgba, RgbaImage, imageops};
use media_engine::{is_image_extension, probe_media, render_svg_str_rgba};
use serde::{Deserialize, Serialize};

use crate::publish_kit::{decode_video_frame_rgba, resize_cover_crop, save_rgba_as_jpeg};

const VIDEO_EXTS: &[&str] = &["mp4", "mov", "mkv", "webm", "m4v"];
const TILE_W: u32 = 426;
const TILE_H: u32 = 240;
const LABEL_H: u32 = 34;
const GAP: u32 = 8;
const PAD: u32 = 16;

#[derive(Debug, Clone)]
pub struct IngestOptions {
    pub input_dir: PathBuf,
    pub out_dir: Option<PathBuf>,
    pub strip_audio: bool,
    pub qc_grid: Option<PathBuf>,
    pub out_manifest: Option<PathBuf>,
    pub max_clips: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestAssetEntry {
    pub id: String,
    pub filename: String,
    pub kind: String,
    pub source_path: String,
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_s: f64,
    pub had_audio: bool,
    pub audio_stripped: bool,
    pub status: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestReport {
    pub input_dir: String,
    pub out_dir: Option<String>,
    pub total_assets: usize,
    pub stripped_audio_count: usize,
    pub qc_grid_path: Option<String>,
    pub manifest_path: Option<String>,
    pub assets: Vec<IngestAssetEntry>,
}

fn is_video_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXTS.iter().any(|v| e.eq_ignore_ascii_case(v)))
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Natural numeric-aware sort key so `S2.mp4` sorts before `S10.mp4`.
fn natural_sort_key(name: &str) -> Vec<(bool, u64, String)> {
    let mut parts = Vec::new();
    let mut chars = name.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_digit() {
            let mut num = 0u64;
            while let Some(&d) = chars.peek() {
                if let Some(digit) = d.to_digit(10) {
                    num = num.saturating_mul(10).saturating_add(u64::from(digit));
                    chars.next();
                } else {
                    break;
                }
            }
            parts.push((true, num, String::new()));
        } else {
            let mut text = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_digit() {
                    break;
                }
                text.push(c.to_ascii_lowercase());
                chars.next();
            }
            parts.push((false, 0, text));
        }
    }
    parts
}

fn strip_audio_lossless(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create out dir: {e}"))?;
    }
    let tmp = if src == dst {
        dst.with_extension("ingest_tmp.mp4")
    } else {
        dst.to_path_buf()
    };
    let output = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-i",
            &src.to_string_lossy(),
            "-c:v",
            "copy",
            "-an",
            "-movflags",
            "+faststart",
            &tmp.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("failed to invoke ffmpeg for audio strip: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "ffmpeg audio strip failed for '{}': {}",
            src.display(),
            stderr.trim()
        ));
    }
    if tmp != dst {
        fs::rename(&tmp, dst)
            .map_err(|e| format!("failed to replace '{}' after audio strip: {e}", dst.display()))?;
    }
    Ok(())
}

fn render_label_bar(width: u32, height: u32, left: &str, right: &str) -> Option<RgbaImage> {
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">
  <rect x="0" y="0" width="{width}" height="{height}" fill="#141418"/>
  <text x="12" y="23" font-family="PingFang SC, Arial, sans-serif" font-size="16" font-weight="700" fill="#F2ECE0">{}</text>
  <text x="{}" y="23" text-anchor="end" font-family="Menlo, monospace" font-size="14" fill="#A9B0BC">{}</text>
</svg>"##,
        escape_xml(left),
        width.saturating_sub(12),
        escape_xml(right)
    );
    let rendered = render_svg_str_rgba(&svg, Some(width), Some(height)).ok()?;
    RgbaImage::from_raw(rendered.width, rendered.height, rendered.rgba.to_vec())
}

fn sample_three_frames(path: &Path, is_video: bool, duration_s: f64) -> Vec<(f64, RgbaImage)> {
    if !is_video {
        if let Ok(dyn_img) = image::open(path) {
            let rgba = resize_cover_crop(&dyn_img.to_rgba8(), TILE_W, TILE_H);
            return vec![(0.0, rgba)];
        }
        return Vec::new();
    }
    let dur = duration_s.max(0.1);
    let pts = [
        (dur * 0.05).min(0.25),
        dur * 0.50,
        (dur * 0.92).min((dur - 0.08).max(0.0)),
    ];
    let mut out = Vec::with_capacity(3);
    for t in pts {
        if let Ok(frame) = decode_video_frame_rgba(path, t) {
            out.push((t, resize_cover_crop(&frame, TILE_W, TILE_H)));
        }
    }
    out
}

struct QcRow {
    label: String,
    meta: String,
    frames: Vec<(f64, RgbaImage)>,
}

/// Runs batch asset ingestion: probes clips, optionally strips AI audio into `out_dir`, renders
/// a labeled `N×3` visual QC contact sheet, and writes `assets_manifest.json`.
pub fn run_ingest_clips(opts: &IngestOptions) -> Result<IngestReport, String> {
    if !opts.input_dir.is_dir() {
        return Err(format!(
            "ingest input directory not found: '{}'",
            opts.input_dir.display()
        ));
    }

    let mut files: Vec<PathBuf> = fs::read_dir(&opts.input_dir)
        .map_err(|e| format!("failed to read '{}': {e}", opts.input_dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && !p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.starts_with('.'))
                && (is_video_ext(p) || is_image_extension(p))
        })
        .collect();

    files.sort_by(|a, b| {
        let an = a.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        let bn = b.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        natural_sort_key(an).cmp(&natural_sort_key(bn))
    });
    if let Some(limit) = opts.max_clips {
        files.truncate(limit);
    }

    if let Some(ref out_dir) = opts.out_dir {
        fs::create_dir_all(out_dir)
            .map_err(|e| format!("failed to create out_dir '{}': {e}", out_dir.display()))?;
    }

    let mut assets = Vec::with_capacity(files.len());
    let mut rows: Vec<QcRow> = Vec::new();
    let mut stripped_count = 0usize;

    for src in &files {
        let filename = src
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("clip")
            .to_string();
        let id = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("clip")
            .to_string();
        let is_video = is_video_ext(src);
        let mut warnings = Vec::new();

        let (width, height, fps, duration_s, had_audio) = if is_video {
            match probe_media(src) {
                Ok(info) => {
                    let fps_val = if info.fps.den > 0 {
                        f64::from(info.fps.num) / f64::from(info.fps.den)
                    } else {
                        24.0
                    };
                    let dur_s = (info.duration_us.max(0) as f64) / 1_000_000.0;
                    if dur_s < 0.5 {
                        warnings.push(format!("short clip ({dur_s:.2}s)"));
                    }
                    (info.width, info.height, fps_val, dur_s, info.has_audio)
                }
                Err(err) => {
                    warnings.push(format!("probe failed: {err}"));
                    (0, 0, 0.0, 0.0, false)
                }
            }
        } else {
            match image::image_dimensions(src) {
                Ok((w, h)) => (w, h, 0.0, 0.0, false),
                Err(err) => {
                    warnings.push(format!("image dimension probe failed: {err}"));
                    (0, 0, 0.0, 0.0, false)
                }
            }
        };

        let dst = opts
            .out_dir
            .as_ref()
            .map(|d| d.join(&filename))
            .unwrap_or_else(|| src.clone());
        let mut audio_stripped = false;

        if is_video && opts.strip_audio && had_audio {
            strip_audio_lossless(src, &dst)?;
            audio_stripped = true;
            stripped_count += 1;
        } else if dst != *src {
            fs::copy(src, &dst)
                .map_err(|e| format!("failed to copy '{}' -> '{}': {e}", src.display(), dst.display()))?;
        }

        if opts.qc_grid.is_some() {
            let sampled = sample_three_frames(&dst, is_video, duration_s);
            let meta = if is_video {
                format!(
                    "{width}x{height}  {fps:.1}fps  {duration_s:.2}s  {}",
                    if audio_stripped {
                        "muted"
                    } else if had_audio {
                        "audio"
                    } else {
                        "silent"
                    }
                )
            } else {
                format!("{width}x{height}  image")
            };
            rows.push(QcRow {
                label: filename.clone(),
                meta,
                frames: sampled,
            });
        }

        assets.push(IngestAssetEntry {
            id,
            filename,
            kind: if is_video { "video" } else { "image" }.to_string(),
            source_path: src.to_string_lossy().into_owned(),
            output_path: dst.to_string_lossy().into_owned(),
            width,
            height,
            fps: (fps * 100.0).round() / 100.0,
            duration_s: (duration_s * 1000.0).round() / 1000.0,
            had_audio,
            audio_stripped,
            status: "pending_review".to_string(),
            warnings,
        });
    }

    let mut qc_grid_path = None;
    if let Some(ref grid_out) = opts.qc_grid
        && !rows.is_empty()
    {
        let row_w = TILE_W * 3 + GAP * 2;
        let canvas_w = PAD * 2 + row_w;
        let row_h = LABEL_H + TILE_H + PAD;
        let canvas_h = PAD + (rows.len() as u32) * row_h;
        let mut sheet = RgbaImage::from_pixel(canvas_w, canvas_h, Rgba([11, 11, 14, 255]));

        for (r_idx, row) in rows.iter().enumerate() {
            let y0 = PAD + (r_idx as u32) * row_h;
            if let Some(bar) = render_label_bar(row_w, LABEL_H, &row.label, &row.meta) {
                imageops::replace(&mut sheet, &bar, i64::from(PAD), i64::from(y0));
            }
            for (c_idx, (_t, tile)) in row.frames.iter().take(3).enumerate() {
                let x = PAD + (c_idx as u32) * (TILE_W + GAP);
                imageops::replace(&mut sheet, tile, i64::from(x), i64::from(y0 + LABEL_H));
            }
        }
        if let Some(parent) = grid_out.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create QC grid directory: {e}"))?;
        }
        save_rgba_as_jpeg(&sheet, grid_out)?;
        qc_grid_path = Some(grid_out.to_string_lossy().into_owned());
    }

    let report = IngestReport {
        input_dir: opts.input_dir.to_string_lossy().into_owned(),
        out_dir: opts.out_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
        total_assets: assets.len(),
        stripped_audio_count: stripped_count,
        qc_grid_path,
        manifest_path: opts
            .out_manifest
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        assets,
    };

    if let Some(ref m_path) = opts.out_manifest {
        if let Some(parent) = m_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create manifest directory: {e}"))?;
        }
        let body = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize ingest manifest: {e}"))?;
        fs::write(m_path, body)
            .map_err(|e| format!("failed to write manifest '{}': {e}", m_path.display()))?;
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingest_probes_images_natural_orders_and_writes_qc_grid_and_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_ingest_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        for (name, rgb) in [
            ("S10.png", [200u8, 40, 40, 255]),
            ("S2.png", [40u8, 180, 60, 255]),
        ] {
            let im = RgbaImage::from_pixel(320, 180, Rgba(rgb));
            im.save(dir.join(name)).unwrap();
        }

        let qc_out = dir.join("out/qc.jpg");
        let manifest_out = dir.join("out/assets_manifest.json");
        let rep = run_ingest_clips(&IngestOptions {
            input_dir: dir.clone(),
            out_dir: None,
            strip_audio: false,
            qc_grid: Some(qc_out.clone()),
            out_manifest: Some(manifest_out.clone()),
            max_clips: None,
        })
        .expect("ingest should succeed on image fixtures");

        assert_eq!(rep.total_assets, 2);
        assert_eq!(rep.assets[0].filename, "S2.png");
        assert_eq!(rep.assets[1].filename, "S10.png");
        assert!(qc_out.is_file());
        assert!(manifest_out.is_file());
        let (gw, gh) = image::image_dimensions(&qc_out).unwrap();
        assert_eq!(gw, PAD * 2 + TILE_W * 3 + GAP * 2);
        assert!(gh > TILE_H * 2);

        let _ = fs::remove_dir_all(&dir);
    }
}
