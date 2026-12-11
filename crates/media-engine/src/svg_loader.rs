use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{self, Font, FontData, FontFamily, FontKey, FontResolver, fontdb};

use crate::image_loader::RgbaFrame;
use crate::probe::MediaError;

/// Maximum rasterized SVG dimension (width or height) to guard against malformed huge viewBoxes.
pub const MAX_SVG_DIMENSION: u32 = 8192;

/// Cross-platform serif/Songti CJK preference chain (macOS, Linux/Noto/Adobe, Windows).
const SERIF_CJK_CANDIDATES: &[&str] = &[
    "Songti SC",
    "STSong",
    "Source Han Serif SC",
    "Source Han Serif CN",
    "Noto Serif CJK SC",
    "Noto Serif SC",
    "FangSong",
    "STFangsong",
    "SimSun",
    "NSimSun",
    "Times New Roman",
    "DejaVu Serif",
];

/// Cross-platform sans-serif/Heiti CJK preference chain (macOS, Windows, Linux/Noto/Adobe).
const SANS_CJK_CANDIDATES: &[&str] = &[
    "PingFang SC",
    "Hiragino Sans GB",
    "Microsoft YaHei",
    "Source Han Sans SC",
    "Source Han Sans CN",
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Heiti SC",
    "SimHei",
    "Arial",
    "Helvetica",
    "DejaVu Sans",
];

/// Cross-platform cursive/Kaiti CJK preference chain.
const CURSIVE_CJK_CANDIDATES: &[&str] = &[
    "Kaiti SC",
    "STKaiti",
    "LXGW WenKai",
    "KaiTi",
    "FangSong",
    "Songti SC",
];

/// Cross-platform monospace preference chain.
const MONO_CANDIDATES: &[&str] = &[
    "SF Mono",
    "Menlo",
    "Cascadia Mono",
    "Consolas",
    "JetBrains Mono",
    "DejaVu Sans Mono",
    "Courier New",
];

/// Returns CollieCut's optional user fonts directory (`CollieCut/fonts`) across platforms.
fn user_fonts_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        return std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join("Library/Application Support/CollieCut/fonts"));
    }
    #[cfg(target_os = "windows")]
    {
        return std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()))
            .map(|d| PathBuf::from(d).join("CollieCut").join("fonts"));
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("CollieCut/fonts"));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join(".config/CollieCut/fonts"))
    }
}

fn first_installed_family(db: &fontdb::Database, candidates: &[&str]) -> Option<String> {
    for &name in candidates {
        let query = fontdb::Query {
            families: &[fontdb::Family::Name(name)],
            ..fontdb::Query::default()
        };
        if db.query(&query).is_some() {
            return Some(name.to_string());
        }
    }
    None
}

fn build_font_database() -> Arc<fontdb::Database> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    if let Some(dir) = user_fonts_dir()
        && dir.is_dir()
    {
        db.load_fonts_dir(dir);
    }

    if let Some(serif) = first_installed_family(&db, SERIF_CJK_CANDIDATES) {
        db.set_serif_family(serif);
    }
    if let Some(sans) = first_installed_family(&db, SANS_CJK_CANDIDATES) {
        db.set_sans_serif_family(sans);
    }
    if let Some(cursive) = first_installed_family(&db, CURSIVE_CJK_CANDIDATES) {
        db.set_cursive_family(cursive);
    }
    if let Some(mono) = first_installed_family(&db, MONO_CANDIDATES) {
        db.set_monospace_family(mono);
    }

    Arc::new(db)
}

/// Font resolver wrapping `usvg::FontdbResolver` with cross-platform CJK alias expansion so
/// SVGs authored on macOS (e.g. `Songti SC`, `STSongti-SC-Bold`, `PingFang SC`) render crisply
/// on Windows and Linux without missing-glyph boxes, and vice versa.
struct CrossPlatformFontResolver {
    db: Arc<fontdb::Database>,
    keys: HashMap<fontdb::ID, FontKey>,
    inner: usvg::FontdbResolver,
    default_sans: String,
}

impl CrossPlatformFontResolver {
    fn new() -> Self {
        let db = build_font_database();
        let keys: HashMap<fontdb::ID, FontKey> = db
            .faces()
            .enumerate()
            .map(|(i, face)| (face.id, FontKey(i as u64)))
            .collect();
        let default_sans = first_installed_family(&db, SANS_CJK_CANDIDATES)
            .unwrap_or_else(|| "sans-serif".to_string());
        let db_clone = Arc::clone(&db);
        let inner = usvg::FontdbResolver::new(move || db_clone);
        Self {
            db,
            keys,
            inner,
            default_sans,
        }
    }

    fn expand_family_list(families: &[FontFamily], base_weight: u16) -> (Vec<FontFamily>, u16) {
        let mut out_families: Vec<FontFamily> = Vec::with_capacity(families.len() + 8);
        let mut inferred_bold = false;

        for fam in families {
            out_families.push(fam.clone());
            if let FontFamily::Named(raw) = fam {
                let lower = raw.trim().to_ascii_lowercase();
                if lower.contains("bold") || lower.contains("semibold") || lower.contains("heavy") {
                    inferred_bold = true;
                }
                if is_serif_cjk_alias(&lower) {
                    push_unique_candidates(&mut out_families, SERIF_CJK_CANDIDATES);
                    if !out_families.contains(&FontFamily::Serif) {
                        out_families.push(FontFamily::Serif);
                    }
                } else if is_sans_cjk_alias(&lower) {
                    push_unique_candidates(&mut out_families, SANS_CJK_CANDIDATES);
                    if !out_families.contains(&FontFamily::SansSerif) {
                        out_families.push(FontFamily::SansSerif);
                    }
                } else if is_cursive_cjk_alias(&lower) {
                    push_unique_candidates(&mut out_families, CURSIVE_CJK_CANDIDATES);
                    if !out_families.contains(&FontFamily::Cursive) {
                        out_families.push(FontFamily::Cursive);
                    }
                }
            }
        }

        let weight = if inferred_bold && base_weight <= 450 {
            700
        } else {
            base_weight
        };
        (out_families, weight)
    }
}

fn push_unique_candidates(out: &mut Vec<FontFamily>, candidates: &[&str]) {
    for &c in candidates {
        let ff = FontFamily::Named(c.to_string());
        if !out.contains(&ff) {
            out.push(ff);
        }
    }
}

fn is_serif_cjk_alias(lower: &str) -> bool {
    lower.contains("songti")
        || lower.contains("stsong")
        || lower.contains("simsun")
        || lower.contains("nsimsun")
        || lower.contains("fangsong")
        || lower.contains("source han serif")
        || lower.contains("noto serif")
        || lower.contains("宋体")
        || lower.contains("仿宋")
        || lower.contains("思源宋体")
}

fn is_sans_cjk_alias(lower: &str) -> bool {
    lower.contains("pingfang")
        || lower.contains("hiragino sans")
        || lower.contains("heiti")
        || lower.contains("yahei")
        || lower.contains("simhei")
        || lower.contains("source han sans")
        || lower.contains("noto sans")
        || lower.contains("苹方")
        || lower.contains("黑体")
        || lower.contains("微软雅黑")
        || lower.contains("思源黑体")
}

fn is_cursive_cjk_alias(lower: &str) -> bool {
    lower.contains("kaiti")
        || lower.contains("stkaiti")
        || lower.contains("wenkai")
        || lower.contains("楷体")
        || lower.contains("霞鹜")
}

impl FontResolver for CrossPlatformFontResolver {
    fn select_font(&self, font: &Font) -> Option<FontKey> {
        let (expanded, weight) = Self::expand_family_list(font.families(), font.weight());
        let mut name_list: Vec<fontdb::Family<'_>> = expanded
            .iter()
            .map(|family| match family {
                FontFamily::Serif => fontdb::Family::Serif,
                FontFamily::SansSerif => fontdb::Family::SansSerif,
                FontFamily::Cursive => fontdb::Family::Cursive,
                FontFamily::Fantasy => fontdb::Family::Fantasy,
                FontFamily::Monospace => fontdb::Family::Monospace,
                FontFamily::Named(s) => fontdb::Family::Name(s),
            })
            .collect();
        name_list.push(fontdb::Family::Serif);

        let style = match font.style() {
            usvg::FontStyle::Normal => fontdb::Style::Normal,
            usvg::FontStyle::Italic => fontdb::Style::Italic,
            usvg::FontStyle::Oblique => fontdb::Style::Oblique,
        };
        let stretch = match font.stretch() {
            usvg::FontStretch::UltraCondensed => fontdb::Stretch::UltraCondensed,
            usvg::FontStretch::ExtraCondensed => fontdb::Stretch::ExtraCondensed,
            usvg::FontStretch::Condensed => fontdb::Stretch::Condensed,
            usvg::FontStretch::SemiCondensed => fontdb::Stretch::SemiCondensed,
            usvg::FontStretch::Normal => fontdb::Stretch::Normal,
            usvg::FontStretch::SemiExpanded => fontdb::Stretch::SemiExpanded,
            usvg::FontStretch::Expanded => fontdb::Stretch::Expanded,
            usvg::FontStretch::ExtraExpanded => fontdb::Stretch::ExtraExpanded,
            usvg::FontStretch::UltraExpanded => fontdb::Stretch::UltraExpanded,
        };

        let query = fontdb::Query {
            families: &name_list,
            weight: fontdb::Weight(weight),
            stretch,
            style,
        };

        self.db
            .query(&query)
            .and_then(|id| self.keys.get(&id).copied())
            .or_else(|| self.inner.select_font(font))
    }

    fn select_fallback(&self, c: char, font: &Font, used: &[FontKey]) -> Option<FontKey> {
        self.inner.select_fallback(c, font, used)
    }

    fn load(&self, key: FontKey) -> Option<FontData> {
        self.inner.load(key)
    }
}

static GLOBAL_FONT_RESOLVER: LazyLock<CrossPlatformFontResolver> =
    LazyLock::new(CrossPlatformFontResolver::new);

/// Returns `true` when `path` has a supported vector SVG extension (`.svg` or `.svgz`).
pub fn is_svg_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "svg" | "svgz"))
}

fn build_usvg_options(resources_dir: Option<&Path>) -> usvg::Options {
    let resolver = &*GLOBAL_FONT_RESOLVER;
    usvg::Options {
        resources_dir: resources_dir.map(Path::to_path_buf),
        font_family: resolver.default_sans.clone(),
        languages: vec!["zh-CN".to_string(), "zh".to_string(), "en".to_string()],
        ..usvg::Options::default()
    }
}

fn escape_xml_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn is_wide_glyph(ch: char) -> bool {
    let code = ch as u32;
    matches!(
        code,
        0x1100..=0x11FF
            | 0x2E80..=0x2FFF
            | 0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3100..=0x312F
            | 0x3130..=0x318F
            | 0x3190..=0x31FF
            | 0x3200..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FA1F
    )
}

fn estimate_text_width_fallback(text: &str, font_size: f32, letter_spacing: f32) -> f32 {
    let mut width = 0.0_f32;
    let mut count = 0usize;
    for ch in text.chars() {
        count += 1;
        width += if is_wide_glyph(ch) {
            font_size
        } else if ch.is_whitespace() {
            font_size * 0.33
        } else {
            font_size * 0.56
        };
    }
    if count > 1 && letter_spacing.is_finite() {
        width += (count - 1) as f32 * letter_spacing;
    }
    width.max(0.0)
}

/// Measures the rendered pixel width of `text` using the shared SVG font resolver (`usvg`),
/// falling back to a deterministic CJK/ASCII advance estimate if the bounding box is empty.
pub fn measure_svg_text_width(
    text: &str,
    font_family: &str,
    font_size: f32,
    bold: bool,
    letter_spacing: f32,
) -> f32 {
    if text.is_empty() || !font_size.is_finite() || font_size <= 0.0 {
        return 0.0;
    }

    let spacing = if letter_spacing.is_finite() {
        letter_spacing
    } else {
        0.0
    };
    let weight = if bold { "700" } else { "400" };
    let family_attr = if font_family.trim().is_empty() {
        String::new()
    } else {
        format!(r#" font-family="{}""#, escape_xml_text(font_family.trim()))
    };
    let escaped = escape_xml_text(text);
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4096" height="512"><text x="0" y="256"{family_attr} font-size="{font_size}" font-weight="{weight}" letter-spacing="{spacing}">{escaped}</text></svg>"#
    );

    let opt = build_usvg_options(None);
    let resolver = &*GLOBAL_FONT_RESOLVER;
    let resolvers = usvg::Resolvers {
        font: resolver,
        ..usvg::Resolvers::default()
    };

    if let Ok(tree) = usvg::Tree::from_str(&svg, &opt, &resolvers)
        && let Some(bbox) = tree.root().bounding_box()
    {
        let width = bbox.width();
        if width.is_finite() && width > 0.0 {
            return width;
        }
    }

    estimate_text_width_fallback(text, font_size, spacing)
}

/// Parses an SVG file header and returns its natural `(width, height)` in pixels without rasterizing.
pub fn probe_svg_dimensions(path: &Path) -> Result<(u32, u32), MediaError> {
    let bytes = std::fs::read(path)?;
    let opt = build_usvg_options(path.parent());
    // Dimensions do not depend on loading font glyphs; use default NoFonts resolver for instant probe.
    let tree = usvg::Tree::from_data(&bytes, &opt, &usvg::Resolvers::default()).map_err(|err| {
        MediaError::ImageFailed {
            path: path.to_path_buf(),
            message: format!("SVG parse failed: {err}"),
        }
    })?;
    let size = tree.size();
    let w = (size.width().round() as u32).clamp(1, MAX_SVG_DIMENSION);
    let h = (size.height().round() as u32).clamp(1, MAX_SVG_DIMENSION);
    Ok((w, h))
}

/// Renders raw SVG or SVGZ bytes into a straight (unpremultiplied) sRGB RGBA8 [`RgbaFrame`].
///
/// When `target_width` and/or `target_height` are `Some`, the SVG is scaled to fit that exact
/// output size (preserving aspect ratio if only one dimension is specified).
pub fn render_svg_bytes_rgba(
    bytes: &[u8],
    resources_dir: Option<&Path>,
    target_width: Option<u32>,
    target_height: Option<u32>,
    source_label: &Path,
) -> Result<RgbaFrame, MediaError> {
    let opt = build_usvg_options(resources_dir);
    let resolver = &*GLOBAL_FONT_RESOLVER;
    let resolvers = usvg::Resolvers {
        font: resolver,
        ..usvg::Resolvers::default()
    };
    let tree = usvg::Tree::from_data(bytes, &opt, &resolvers).map_err(|err| {
        MediaError::ImageFailed {
            path: source_label.to_path_buf(),
            message: format!("SVG parse failed: {err}"),
        }
    })?;

    let nat = tree.size();
    let nat_w = nat.width().max(1.0);
    let nat_h = nat.height().max(1.0);
    let (out_w, out_h) = match (target_width, target_height) {
        (Some(w), Some(h)) => (w.clamp(1, MAX_SVG_DIMENSION), h.clamp(1, MAX_SVG_DIMENSION)),
        (Some(w), None) => {
            let cw = w.clamp(1, MAX_SVG_DIMENSION);
            let ch = ((nat_h * (cw as f32 / nat_w)).round() as u32).clamp(1, MAX_SVG_DIMENSION);
            (cw, ch)
        }
        (None, Some(h)) => {
            let ch = h.clamp(1, MAX_SVG_DIMENSION);
            let cw = ((nat_w * (ch as f32 / nat_h)).round() as u32).clamp(1, MAX_SVG_DIMENSION);
            (cw, ch)
        }
        (None, None) => (
            (nat_w.round() as u32).clamp(1, MAX_SVG_DIMENSION),
            (nat_h.round() as u32).clamp(1, MAX_SVG_DIMENSION),
        ),
    };

    let mut pixmap = Pixmap::new(out_w, out_h).ok_or_else(|| MediaError::ImageFailed {
        path: source_label.to_path_buf(),
        message: format!("failed to allocate {out_w}x{out_h} SVG pixmap"),
    })?;

    let sx = (out_w as f32) / nat_w;
    let sy = (out_h as f32) / nat_h;
    let transform = Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // `tiny_skia::Pixmap` stores premultiplied RGBA8; convert back to straight RGBA8 so it matches
    // `image::DynamicImage::to_rgba8()` and CollieCut's WGSL compositor (`rgb * alpha`) cleanly.
    let straight = unpremultiply_rgba8(pixmap.data());

    Ok(RgbaFrame {
        width: out_w,
        height: out_h,
        rgba: Arc::new(straight),
    })
}

/// Renders an SVG XML string into a straight sRGB RGBA8 [`RgbaFrame`].
pub fn render_svg_str_rgba(
    svg: &str,
    target_width: Option<u32>,
    target_height: Option<u32>,
) -> Result<RgbaFrame, MediaError> {
    render_svg_bytes_rgba(
        svg.as_bytes(),
        None,
        target_width,
        target_height,
        Path::new("<inline.svg>"),
    )
}

/// Loads and rasterizes an `.svg` or `.svgz` file on disk into a straight sRGB RGBA8 [`RgbaFrame`].
pub fn load_svg_rgba(
    path: &Path,
    target_width: Option<u32>,
    target_height: Option<u32>,
) -> Result<RgbaFrame, MediaError> {
    let bytes = std::fs::read(path)?;
    render_svg_bytes_rgba(&bytes, path.parent(), target_width, target_height, path)
}

/// Rasterizes an SVG XML string and writes a crisp lossless RGBA PNG file to `out_path`.
pub fn render_svg_to_png(
    svg: &str,
    out_path: &Path,
    target_width: Option<u32>,
    target_height: Option<u32>,
) -> Result<(u32, u32), MediaError> {
    let frame = render_svg_str_rgba(svg, target_width, target_height)?;
    save_rgba_frame_png(&frame, out_path)?;
    Ok((frame.width, frame.height))
}

/// Rasterizes an `.svg` or `.svgz` file on disk and writes a crisp lossless RGBA PNG file to `out_path`.
pub fn render_svg_file_to_png(
    svg_path: &Path,
    out_path: &Path,
    target_width: Option<u32>,
    target_height: Option<u32>,
) -> Result<(u32, u32), MediaError> {
    let frame = load_svg_rgba(svg_path, target_width, target_height)?;
    save_rgba_frame_png(&frame, out_path)?;
    Ok((frame.width, frame.height))
}

fn save_rgba_frame_png(frame: &RgbaFrame, out_path: &Path) -> Result<(), MediaError> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let img = image::RgbaImage::from_raw(frame.width, frame.height, (*frame.rgba).clone())
        .ok_or_else(|| MediaError::ImageFailed {
            path: out_path.to_path_buf(),
            message: "invalid RGBA buffer size when saving PNG".to_string(),
        })?;
    img.save_with_format(out_path, image::ImageFormat::Png)
        .map_err(|err| MediaError::ImageFailed {
            path: out_path.to_path_buf(),
            message: err.to_string(),
        })
}

/// Converts premultiplied RGBA8 pixels (from `tiny-skia`) to straight RGBA8 pixels.
pub(crate) fn unpremultiply_rgba8(premul: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(premul.len());
    for px in premul.chunks_exact(4) {
        let a = px[3];
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            out.extend_from_slice(px);
        } else {
            let a16 = a as u16;
            let half = a16 / 2;
            let r = (((px[0] as u16) * 255 + half) / a16).min(255) as u8;
            let g = (((px[1] as u16) * 255 + half) / a16).min(255) as u8;
            let b = (((px[2] as u16) * 255 + half) / a16).min(255) as u8;
            out.extend_from_slice(&[r, g, b, a]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremultiply_rgba8_recovers_straight_rgb_without_dark_halos() {
        // Straight (240, 200, 120, 128) -> premul (~120, 100, 60, 128)
        let premul = [120, 100, 60, 128, 0, 0, 0, 0, 10, 20, 30, 255];
        let straight = unpremultiply_rgba8(&premul);
        assert!((straight[0] as i32 - 239).abs() <= 2);
        assert!((straight[1] as i32 - 199).abs() <= 2);
        assert!((straight[2] as i32 - 120).abs() <= 2);
        assert_eq!(straight[3], 128);
        assert_eq!(&straight[4..8], &[0, 0, 0, 0]);
        assert_eq!(&straight[8..12], &[10, 20, 30, 255]);
    }

    #[test]
    fn expand_font_maps_single_platform_cjk_names_cross_platform() {
        let (expanded, weight) = CrossPlatformFontResolver::expand_family_list(
            &[FontFamily::Named("STSongti-SC-Bold".to_string())],
            400,
        );
        assert_eq!(weight, 700);
        assert!(expanded.contains(&FontFamily::Named("Songti SC".to_string())));
        assert!(expanded.contains(&FontFamily::Named("SimSun".to_string())));
        assert!(expanded.contains(&FontFamily::Serif));
    }

    #[test]
    fn render_svg_str_with_transparency_and_cjk_text_produces_valid_rgba() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180" viewBox="0 0 320 180">
  <rect x="0" y="0" width="320" height="60" fill="#FAF6EE"/>
  <rect x="120" y="10" width="80" height="40" rx="8" fill="none" stroke="#C74A33" stroke-width="2.5"/>
  <text x="160" y="38" text-anchor="middle" font-family="STSongti-SC-Bold" font-size="22" letter-spacing="4" fill="#3D3024">生日快乐</text>
</svg>"##;
        let frame = render_svg_str_rgba(svg, None, None).expect("SVG render should succeed");
        assert_eq!((frame.width, frame.height), (320, 180));
        assert_eq!(frame.rgba.len(), 320 * 180 * 4);
        // Top strip pixel (5, 5) is opaque cream #FAF6EE
        let top_idx = (5 * 320 + 5) * 4;
        assert_eq!(frame.rgba[top_idx + 3], 255);
        assert!(frame.rgba[top_idx] > 240 && frame.rgba[top_idx + 1] > 235);
        // Middle cutout pixel (160, 120) is completely transparent
        let mid_idx = (120 * 320 + 160) * 4;
        assert_eq!(frame.rgba[mid_idx + 3], 0);
        // Text region (y=15..48, x=122..198) contains dark rendered CJK glyph pixels
        let mut dark_glyph_pixels = 0usize;
        for y in 15..48 {
            for x in 122..198 {
                let idx = (y * 320 + x) * 4;
                if frame.rgba[idx] < 120 && frame.rgba[idx + 1] < 100 && frame.rgba[idx + 3] > 200 {
                    dark_glyph_pixels += 1;
                }
            }
        }
        assert!(
            dark_glyph_pixels > 40,
            "expected visible CJK text pixels in SVG render, got {dark_glyph_pixels}"
        );
    }

    #[test]
    fn measure_svg_text_width_scales_with_cjk_length_and_letter_spacing() {
        assert_eq!(
            measure_svg_text_width("", "PingFang SC", 36.0, false, 0.0),
            0.0
        );

        let w1 = measure_svg_text_width("我", "PingFang SC", 36.0, false, 0.0);
        let w2 = measure_svg_text_width("生日快乐", "PingFang SC", 36.0, false, 0.0);
        let w3 = measure_svg_text_width(
            "我在朋友的梦里开车去他家",
            "PingFang SC",
            36.0,
            false,
            0.0,
        );
        assert!(w1 > 0.0, "single CJK char width should be > 0, got {w1}");
        assert!(w1 < w2, "expected {w1} < {w2}");
        assert!(w2 < w3, "expected {w2} < {w3}");

        let w_tight = measure_svg_text_width("生日快乐", "PingFang SC", 36.0, true, 0.0);
        let w_wide = measure_svg_text_width("生日快乐", "PingFang SC", 36.0, true, 10.0);
        assert!(
            w_wide > w_tight,
            "expected letter_spacing=10.0 ({w_wide}) > letter_spacing=0.0 ({w_tight})"
        );
    }
}
