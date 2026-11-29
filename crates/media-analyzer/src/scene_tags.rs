//! Local offline visual & semantic scene tagger (`SceneTags`).
//!
//! Analyzes sampled RGB frames, aspect/lighting/motion cues, and bilingual filename/path metadata
//! to produce timestamped scene tags and an FTS5-searchable bilingual summary note without
//! requiring cloud API calls or external downloads.

use std::collections::BTreeMap;
use std::path::Path;

use media_engine::{DecodeBackend, VideoDecoder, load_image_rgba};
use project_model::MediaKind;
use serde::{Deserialize, Serialize};

use crate::AnalyzerError;

const TAG_SAMPLE_COUNT: usize = 6;

/// One semantic or visual scene tag detected on a media asset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneTag {
    /// Canonical lowercase label (English or Chinese).
    pub label: String,
    /// Confidence score in `[0.0, 1.0]`.
    pub confidence: f32,
    /// Source timestamps in seconds where this tag is prominent.
    #[serde(default)]
    pub moments_secs: Vec<f64>,
}

/// Complete scene-tagging report for a media asset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneTagReport {
    pub tags: Vec<SceneTag>,
    /// Bilingual concise note suitable for SQLite FTS5 indexing.
    pub summary_note: String,
    /// Name of the tagging backend that generated this report.
    pub backend: String,
}

impl SceneTagReport {
    /// Returns true if any tag or the summary matches `query` (case-insensitive).
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        self.summary_note.to_lowercase().contains(&q)
            || self.tags.iter().any(|t| t.label.to_lowercase().contains(&q))
    }

    /// Returns the union of prominent moment timestamps (seconds) for tags matching `query`.
    pub fn moments_for(&self, query: &str) -> Vec<f64> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut times = Vec::new();
        for tag in &self.tags {
            if tag.label.to_lowercase().contains(&q) || q.contains(&tag.label.to_lowercase()) {
                times.extend(tag.moments_secs.iter().copied());
            }
        }
        times.sort_by(|a, b| a.total_cmp(b));
        times.dedup_by(|a, b| (*a - *b).abs() < 0.25);
        times
    }
}

/// Per-frame visual statistics extracted from an RGB/RGBA image.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameVisualCues {
    pub time_secs: f64,
    pub mean_luma: f32,
    pub warm_ratio: f32,
    pub sky_top_ratio: f32,
    pub green_ratio: f32,
    pub water_ratio: f32,
    pub skin_center_ratio: f32,
    pub saturation_mean: f32,
}

/// Computes visual cues directly from tightly packed RGBA8 pixels.
pub fn extract_rgba_cues(rgba: &[u8], width: u32, height: u32, time_secs: f64) -> FrameVisualCues {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return FrameVisualCues {
            time_secs,
            ..Default::default()
        };
    }

    let w = width as usize;
    let h = height as usize;
    let step_x = (w / 48).max(1);
    let step_y = (h / 27).max(1);

    let mut total = 0u32;
    let mut top_total = 0u32;
    let mut center_total = 0u32;

    let mut luma_sum = 0.0f64;
    let mut sat_sum = 0.0f64;
    let mut warm_hits = 0u32;
    let mut sky_hits = 0u32;
    let mut green_hits = 0u32;
    let mut water_hits = 0u32;
    let mut skin_hits = 0u32;

    for y in (0..h).step_by(step_y) {
        let in_top = y * 100 < h * 45;
        let in_center_y = y * 100 >= h * 15 && y * 100 <= h * 85;
        for x in (0..w).step_by(step_x) {
            let idx = (y * w + x) * 4;
            let r = f32::from(rgba[idx]) / 255.0;
            let g = f32::from(rgba[idx + 1]) / 255.0;
            let b = f32::from(rgba[idx + 2]) / 255.0;

            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let sat = if max_c > 1e-4 {
                (max_c - min_c) / max_c
            } else {
                0.0
            };
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;

            total += 1;
            luma_sum += f64::from(luma);
            sat_sum += f64::from(sat);

            if r > b + 0.14 && r > 0.35 && g > 0.20 {
                warm_hits += 1;
            }
            if g > r * 1.12 && g > b * 1.15 && g > 0.18 && sat > 0.18 {
                green_hits += 1;
            }
            if b > r * 1.18 && g > r * 1.05 && b > 0.28 && sat > 0.20 {
                water_hits += 1;
            }
            if in_top {
                top_total += 1;
                if b > r * 1.12 && b > 0.35 && luma > 0.28 {
                    sky_hits += 1;
                }
            }
            if in_center_y && x * 100 >= w * 20 && x * 100 <= w * 80 {
                center_total += 1;
                // YCbCr skin-tone cluster approximation on sRGB [0, 255].
                let r8 = f32::from(rgba[idx]);
                let g8 = f32::from(rgba[idx + 1]);
                let b8 = f32::from(rgba[idx + 2]);
                let cb = 128.0 - 0.168736 * r8 - 0.331264 * g8 + 0.5 * b8;
                let cr = 128.0 + 0.5 * r8 - 0.418688 * g8 - 0.081312 * b8;
                if (77.0..=127.0).contains(&cb) && (133.0..=173.0).contains(&cr) && luma > 0.20 {
                    skin_hits += 1;
                }
            }
        }
    }

    let denom = total.max(1) as f32;
    FrameVisualCues {
        time_secs,
        mean_luma: (luma_sum as f32) / denom,
        warm_ratio: warm_hits as f32 / denom,
        sky_top_ratio: sky_hits as f32 / top_total.max(1) as f32,
        green_ratio: green_hits as f32 / denom,
        water_ratio: water_hits as f32 / denom,
        skin_center_ratio: skin_hits as f32 / center_total.max(1) as f32,
        saturation_mean: (sat_sum as f32) / denom,
    }
}

/// Extracts bilingual semantic tags from filename, parent directory name, and visual cues.
pub fn build_scene_tags_from_cues(
    path: &Path,
    kind: MediaKind,
    width: u32,
    height: u32,
    cues: &[FrameVisualCues],
) -> SceneTagReport {
    let mut scores: BTreeMap<String, (f32, Vec<f64>)> = BTreeMap::new();
    let mut add = |label: &str, conf: f32, moment: Option<f64>| {
        let entry = scores
            .entry(label.to_string())
            .or_insert_with(|| (0.0, Vec::new()));
        entry.0 = entry.0.max(conf);
        if let Some(t) = moment
            && !entry.1.iter().any(|x| (*x - t).abs() < 0.25)
        {
            entry.1.push(t);
        }
    };

    // 1. Media type & aspect orientation tags.
    match kind {
        MediaKind::Video => {
            add("video", 0.9, None);
            add("视频", 0.9, None);
        }
        MediaKind::Image => {
            add("photo", 0.9, None);
            add("图片", 0.9, None);
        }
        MediaKind::Audio => {
            add("audio", 0.9, None);
            add("音频", 0.9, None);
        }
    }
    if width > 0 && height > 0 {
        if height > width {
            add("vertical", 0.95, None);
            add("竖屏", 0.95, None);
        } else if width > height {
            add("landscape", 0.95, None);
            add("横屏", 0.95, None);
        } else {
            add("square", 0.95, None);
            add("方形", 0.95, None);
        }
    }

    // 2. Visual cues across sampled frames.
    if !cues.is_empty() {
        let avg_luma: f32 = cues.iter().map(|c| c.mean_luma).sum::<f32>() / cues.len() as f32;
        let avg_sat: f32 = cues.iter().map(|c| c.saturation_mean).sum::<f32>() / cues.len() as f32;

        if avg_luma < 0.24 {
            add("night", 0.85, None);
            add("dark", 0.8, None);
            add("夜景", 0.85, None);
        } else if avg_luma > 0.62 {
            add("bright", 0.85, None);
            add("daylight", 0.78, None);
            add("明亮", 0.85, None);
        }

        if avg_sat < 0.08 {
            add("monochrome", 0.85, None);
            add("黑白", 0.85, None);
        } else if avg_sat > 0.42 {
            add("vivid", 0.80, None);
            add("colorful", 0.78, None);
            add("鲜艳", 0.80, None);
        }

        for c in cues {
            if c.sky_top_ratio > 0.28 {
                add("outdoor", 0.84, Some(c.time_secs));
                add("sky", 0.82, Some(c.time_secs));
                add("户外", 0.84, Some(c.time_secs));
                add("蓝天", 0.80, Some(c.time_secs));
            }
            if c.green_ratio > 0.22 {
                add("nature", 0.84, Some(c.time_secs));
                add("outdoor", 0.78, Some(c.time_secs));
                add("grass", 0.76, Some(c.time_secs));
                add("草地", 0.80, Some(c.time_secs));
                add("自然", 0.82, Some(c.time_secs));
            }
            if c.water_ratio > 0.24 {
                add("water", 0.80, Some(c.time_secs));
                add("ocean", 0.72, Some(c.time_secs));
                add("水域", 0.78, Some(c.time_secs));
            }
            if c.warm_ratio > 0.35 && c.mean_luma > 0.22 && c.mean_luma < 0.72 {
                add("warm", 0.78, Some(c.time_secs));
                add("golden hour", 0.72, Some(c.time_secs));
                add("暖光", 0.78, Some(c.time_secs));
            }
            if c.skin_center_ratio > 0.20 {
                add("portrait", 0.76, Some(c.time_secs));
                add("person", 0.74, Some(c.time_secs));
                add("人物", 0.76, Some(c.time_secs));
            }
        }
    }

    // 3. Bilingual semantic synonym expansion from filename + parent folder.
    let mut raw_text = String::new();
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        raw_text.push_str(stem);
        raw_text.push(' ');
    }
    if let Some(parent) = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
    {
        raw_text.push_str(parent);
    }
    let lower = raw_text.to_lowercase();
    const SYNONYMS: &[(&[&str], &[&str])] = &[
        (
            &["collie", "border", "边牧", "边境牧羊犬"],
            &["border collie", "dog", "pet", "边牧", "狗", "宠物"],
        ),
        (
            &["dog", "puppy", "hound", "corgi", "husky", "狗", "小狗", "汪"],
            &["dog", "pet", "animal", "狗", "宠物"],
        ),
        (
            &["cat", "kitten", "猫", "小猫", "喵"],
            &["cat", "pet", "animal", "猫", "宠物"],
        ),
        (
            &["beach", "sea", "ocean", "surf", "海", "海滩", "沙滩"],
            &["beach", "ocean", "outdoor", "海滩", "大海"],
        ),
        (
            &["city", "street", "urban", "downtown", "城市", "街头", "街拍"],
            &["city", "street", "城市", "街头"],
        ),
        (
            &["food", "coffee", "cake", "dinner", "美食", "咖啡", "探店", "吃"],
            &["food", "美食"],
        ),
        (
            &["vlog", "talk", "interview", "speech", "口播", "采访", "讲解"],
            &["talking head", "vlog", "口播", "人声"],
        ),
        (
            &["music", "bgm", "song", "beat", "track", "音乐", "配乐"],
            &["music", "bgm", "音乐", "配乐"],
        ),
        (
            &["sfx", "whoosh", "pop", "click", "boom", "音效"],
            &["sfx", "sound effect", "音效"],
        ),
        (
            &["sunset", "sunrise", "日落", "夕阳", "日出"],
            &["sunset", "golden hour", "日落", "夕阳"],
        ),
        (
            &["run", "jump", "sport", "bike", "跑", "跳", "运动", "飞盘"],
            &["action", "sport", "运动"],
        ),
    ];

    for (triggers, expanded) in SYNONYMS {
        if triggers.iter().any(|t| lower.contains(t)) {
            for label in *expanded {
                add(label, 0.92, None);
            }
        }
    }

    let mut tags: Vec<SceneTag> = scores
        .into_iter()
        .map(|(label, (confidence, mut moments_secs))| {
            moments_secs.sort_by(|a, b| a.total_cmp(b));
            SceneTag {
                label,
                confidence,
                moments_secs,
            }
        })
        .collect();
    tags.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.label.cmp(&b.label))
    });

    let label_list: Vec<&str> = tags.iter().take(16).map(|t| t.label.as_str()).collect();
    let summary_note = format!("SceneTags: {}", label_list.join(", "));

    SceneTagReport {
        tags,
        summary_note,
        backend: "local-visual-semantic-v1".to_string(),
    }
}

/// Decodes up to 6 representative frames from a video/image file (or uses metadata for audio)
/// and returns a [`SceneTagReport`] with timestamped bilingual tags.
pub fn tag_media_file(
    path: &Path,
    kind: MediaKind,
    duration_us: i64,
    width: u32,
    height: u32,
    backend: DecodeBackend,
) -> Result<SceneTagReport, AnalyzerError> {
    let mut cues = Vec::new();
    match kind {
        MediaKind::Audio => {}
        MediaKind::Image => {
            if let Ok(img) = load_image_rgba(path) {
                cues.push(extract_rgba_cues(&img.rgba, img.width, img.height, 0.0));
            }
        }
        MediaKind::Video => {
            if let Ok(mut decoder) = VideoDecoder::open(path, backend) {
                let dur = duration_us.max(1);
                let count = TAG_SAMPLE_COUNT.min(((dur / 500_000) as usize).max(1));
                for i in 0..count {
                    let frac = (i as f64 + 0.5) / (count as f64);
                    let t_us = ((dur as f64) * frac) as i64;
                    if let Ok(Some(frame)) = decoder.seek_exact(t_us)
                        && let Some(rgba) = decoded_nv12_to_small_rgba(&frame, 64, 36)
                    {
                        cues.push(extract_rgba_cues(
                            &rgba,
                            64,
                            36,
                            t_us as f64 / 1_000_000.0,
                        ));
                    }
                }
            }
        }
    }

    Ok(build_scene_tags_from_cues(path, kind, width, height, &cues))
}

fn decoded_nv12_to_small_rgba(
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
            let r = (yf + 1.596027 * vf).clamp(0.0, 255.0) as u8;
            let g = (yf - 0.391762 * uf - 0.812968 * vf).clamp(0.0, 255.0) as u8;
            let b = (yf + 2.017232 * uf).clamp(0.0, 255.0) as u8;

            let dst = (oy * (out_w as usize) + ox) * 4;
            rgba[dst] = r;
            rgba[dst + 1] = g;
            rgba[dst + 2] = b;
            rgba[dst + 3] = 255;
        }
    }
    Some(rgba)
}
