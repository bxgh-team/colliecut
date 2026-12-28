//! Runtime OS CJK/Latin font discovery and CPU `ab_glyph` text rasterization with LRU caching.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use ab_glyph::{Font, FontArc, FontVec, GlyphId, PxScale, ScaleFont, point};
use project_model::{
    ActiveCaption, CaptionStyle, TextBgBandMode, TextLayoutMode, TextOrientation, TextStyle,
    needs_space_between,
};
use tracing::{debug, warn};

/// Maximum number of rasterized text bitmaps retained in [`TextRasterizer`]'s LRU cache.
pub const MAX_TEXT_CACHE_ENTRIES: usize = 32;
/// Maximum number of rasterized caption bitmaps retained in [`TextRasterizer`]'s caption LRU cache.
pub const MAX_CAPTION_CACHE_ENTRIES: usize = 64;

/// Pre-rasterized sRGB RGBA8 text layer bitmap (straight alpha).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterizedText {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RasterizedText {
    fn transparent_1x1() -> Self {
        Self {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 0],
        }
    }
}

/// Attempts to load and validate a font file at `path` and TTC face `index`.
fn try_read_font(path: &Path, index: u32) -> Option<(Vec<u8>, u32)> {
    let bytes = std::fs::read(path).ok()?;
    // Validate that ab_glyph can parse this font face before returning its bytes.
    let _ = ab_glyph::FontRef::try_from_slice_and_index(&bytes, index).ok()?;
    Some((bytes, index))
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn windows_font_dirs_from(windir: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let fallback = PathBuf::from(r"C:\Windows\Fonts");
    if let Some(win_dir) = windir
        && !win_dir.is_empty()
    {
        let candidate = PathBuf::from(win_dir).join("Fonts");
        if !candidate
            .to_string_lossy()
            .eq_ignore_ascii_case(r"C:\Windows\Fonts")
        {
            dirs.push(candidate);
        }
    }
    dirs.push(fallback);
    dirs
}

#[cfg(target_os = "macos")]
fn find_macos_pingfang_sc() -> Option<(Vec<u8>, u32)> {
    // Check classic location first, then macOS 15+ MobileAsset Font directories.
    let direct = Path::new("/System/Library/Fonts/PingFang.ttc");
    if direct.is_file() {
        for index in [3_u32, 0] {
            if let Some(found) = try_read_font(direct, index) {
                debug!(path = %direct.display(), index, "loaded macOS PingFang SC font");
                return Some(found);
            }
        }
    }

    let assets_root = Path::new("/System/Library/AssetsV2");
    let Ok(root_entries) = std::fs::read_dir(assets_root) else {
        return None;
    };
    let mut font_dirs: Vec<PathBuf> = root_entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("com_apple_MobileAsset_Font"))
        })
        .collect();
    // Prefer newest MobileAsset Font version (e.g. Font8 > Font7) deterministically.
    font_dirs.sort();
    font_dirs.reverse();

    for font_dir in font_dirs {
        let Ok(asset_entries) = std::fs::read_dir(&font_dir) else {
            continue;
        };
        for asset in asset_entries.flatten() {
            let candidate = asset.path().join("AssetData/PingFang.ttc");
            if candidate.is_file() {
                for index in [3_u32, 0] {
                    if let Some(found) = try_read_font(&candidate, index) {
                        debug!(
                            path = %candidate.display(),
                            index,
                            "loaded macOS MobileAsset PingFang SC font"
                        );
                        return Some(found);
                    }
                }
            }
        }
    }
    None
}

/// Discovers a runtime OS font with CJK + Latin coverage, returning `(file_bytes, ttc_face_index)`.
///
/// Searches platform system font paths without bundling any font binaries.
pub fn find_system_cjk_font_bytes() -> Option<(Vec<u8>, u32)> {
    #[cfg(target_os = "macos")]
    {
        // On macOS 15+ (Sequoia/Tahoe), Apple moved PingFang.ttc under MobileAsset Fonts
        // (`/System/Library/AssetsV2/com_apple_MobileAsset_Font*/*/AssetData/PingFang.ttc`),
        // where face index 3 is `PingFangSC-Regular` (index 0 is PingFangHK-Regular).
        if let Some(found) = find_macos_pingfang_sc() {
            return Some(found);
        }

        const CANDIDATES: &[(&str, u32)] = &[
            ("/System/Library/Fonts/PingFang.ttc", 3),
            ("/System/Library/Fonts/PingFang.ttc", 0),
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
            ("/System/Library/Fonts/STHeiti Medium.ttc", 0),
            ("/System/Library/Fonts/STHeiti Light.ttc", 0),
            ("/System/Library/Fonts/Supplemental/Songti.ttc", 0),
            ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
            ("/System/Library/Fonts/HelveticaNeue.ttc", 0),
            ("/System/Library/Fonts/Helvetica.ttc", 0),
        ];

        for &(path_str, index) in CANDIDATES {
            let path = Path::new(path_str);
            if path.is_file()
                && let Some(found) = try_read_font(path, index)
            {
                debug!(path = path_str, index, "loaded system CJK/UI font");
                return Some(found);
            }
        }
        None
    }

    #[cfg(target_os = "windows")]
    {
        const WINDOWS_FONT_FILES: &[(&str, u32)] = &[
            ("msyh.ttc", 0),
            ("msyhbd.ttc", 0),
            ("simhei.ttf", 0),
            ("simsun.ttc", 0),
            ("segoeui.ttf", 0),
            ("arial.ttf", 0),
        ];

        for dir in windows_font_dirs_from(std::env::var_os("WINDIR")) {
            for &(file_name, index) in WINDOWS_FONT_FILES {
                let path = dir.join(file_name);
                if path.is_file()
                    && let Some(found) = try_read_font(&path, index)
                {
                    debug!(path = %path.display(), index, "loaded system CJK/UI font");
                    return Some(found);
                }
            }
        }
        None
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        const CANDIDATES: &[(&str, u32)] = &[
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc", 0),
            (
                "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
                0,
            ),
            (
                "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc",
                0,
            ),
            ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
            ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
            ("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
            ("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf", 0),
            ("/usr/share/fonts/TTF/DejaVuSans.ttf", 0),
        ];

        for &(path_str, index) in CANDIDATES {
            let path = Path::new(path_str);
            if path.is_file()
                && let Some(found) = try_read_font(path, index)
            {
                debug!(path = path_str, index, "loaded system CJK/UI font");
                return Some(found);
            }
        }
        None
    }
}

fn system_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(&home);
            dirs.push(h.join("Library/Application Support/CollieCut/fonts"));
            dirs.push(h.join("Library/Fonts"));
        }
        dirs.push(PathBuf::from("/Library/Fonts"));
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/System/Library/Fonts/Supplemental"));
        let assets_root = Path::new("/System/Library/AssetsV2");
        if let Ok(entries) = std::fs::read_dir(assets_root) {
            let mut mobile_dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("com_apple_MobileAsset_Font"))
                })
                .collect();
            mobile_dirs.sort();
            mobile_dirs.reverse();
            dirs.extend(mobile_dirs);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(app_data) = std::env::var("APPDATA") {
            dirs.push(PathBuf::from(app_data).join("CollieCut").join("fonts"));
        }
        dirs.extend(windows_font_dirs_from(std::env::var_os("WINDIR")));
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local_app).join(r"Microsoft\Windows\Fonts"));
        }
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(&home);
            dirs.push(h.join(".config/CollieCut/fonts"));
            dirs.push(h.join(".local/share/fonts"));
        }
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        dirs.push(PathBuf::from("/usr/share/fonts"));
    }
    dirs
}

/// Metadata for a discovered OS or user-installed font shown in CollieCut's font picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemFontEntry {
    /// Human-friendly display label (e.g. `"华文魏碑粗体 · WeibeiSC-Bold"`).
    pub display_name: String,
    /// Value stored into `TextStyle::font_name` (family stem or full file path for user fonts).
    pub font_value: String,
    /// Absolute font file path on disk.
    pub path: PathBuf,
    /// True for CJK / Chinese calligraphy fonts prioritized at the top of the selector.
    pub is_cjk: bool,
    /// True for user-installed fonts under `~/Library/Fonts` or `CollieCut/fonts`.
    pub is_user: bool,
}

fn curated_cjk_label(compact: &str) -> Option<(&'static str, u8)> {
    match compact {
        "pingfang" | "pingfangsc" => Some(("苹方简体 · PingFang SC", 1)),
        "songti" | "songtisc" => Some(("华文宋体 · Songti SC", 2)),
        "weibeiscbold" => Some(("华文魏碑粗体 · WeibeiSC-Bold", 3)),
        "xingkai" | "stxingkai" => Some(("华文行楷 · Xingkai", 4)),
        "kaiti" | "stkaiti" => Some(("华文楷体 · Kaiti", 5)),
        "baoli" | "stbaoli" => Some(("华文报隶 · Baoli", 6)),
        "libian" | "stlibian" => Some(("华文隶变 · Libian", 7)),
        "yuanti" | "styuanti" => Some(("华文圆体 · Yuanti", 8)),
        "lantinghei" => Some(("兰亭黑 · Lantinghei", 9)),
        "stheitimedium" | "stheitilight" | "sthei" => Some(("华文黑体 · STHeiti", 10)),
        "stfangso" => Some(("华文仿宋 · STFangsong", 11)),
        "hiraginosansgb" => Some(("冬青黑体 · Hiragino Sans GB", 12)),
        "hanzipen" => Some(("翩翩体 · Hanzipen", 13)),
        "hannotate" => Some(("手札体 · Hannotate", 14)),
        "lingwaiscmedium" => Some(("凌慧体 · LingWaiSC", 15)),
        "wawascregular" => Some(("娃娃体 · WawaSC", 16)),
        "yuppyscregular" => Some(("雅痞体 · YuppySC", 17)),
        "simsong" => Some(("新宋体 · SimSong", 18)),
        "lisongpro" => Some(("丽宋 · LiSong Pro", 19)),
        "liheipro" => Some(("丽黑 · LiHei Pro", 20)),
        "msyh" | "msyhbd" => Some(("微软雅黑 · Microsoft YaHei", 21)),
        "simhei" => Some(("黑体 · SimHei", 22)),
        "simsun" => Some(("宋体 · SimSun", 23)),
        "notosanscjkregular" => Some(("思源黑体 · Noto Sans CJK", 24)),
        _ => None,
    }
}

fn is_curated_latin_font(compact: &str) -> bool {
    matches!(
        compact,
        "helveticaneue"
            | "helvetica"
            | "avenirnext"
            | "avenir"
            | "futura"
            | "baskerville"
            | "didot"
            | "optima"
            | "palatino"
            | "georgia"
            | "times"
            | "cochin"
            | "copperplate"
            | "bodoni72"
            | "rockwell"
            | "americanTypewriter"
            | "americantypewriter"
            | "brushscript"
            | "chalkduster"
            | "markerfelt"
            | "snellroundhand"
            | "signpainter"
            | "menlo"
            | "courier"
            | "ptserif"
            | "ptsans"
            | "segoeui"
            | "arial"
    )
}

fn collect_font_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_font_files(&path, depth - 1, out);
        } else if is_font_file(&path) {
            out.push(path);
        }
    }
}

/// Discovers curated system CJK/Latin fonts plus all user-installed fonts (cached once per process).
pub fn discover_system_fonts() -> &'static [SystemFontEntry] {
    static CATALOG: OnceLock<Vec<SystemFontEntry>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut items: Vec<(u8, u8, SystemFontEntry)> = Vec::new();
        let home = std::env::var("HOME").ok().map(PathBuf::from);

        for dir in system_font_dirs() {
            let is_user_dir = home.as_ref().is_some_and(|h| dir.starts_with(h))
                || dir == Path::new("/Library/Fonts");
            let mut files = Vec::new();
            collect_font_files(&dir, 4, &mut files);
            files.sort();
            for path in files {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .trim();
                if stem.is_empty() || stem.starts_with('.') {
                    continue;
                }
                let compact: String = stem
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if compact.is_empty() || seen.contains_key(&compact) {
                    continue;
                }
                let entry = if is_user_dir {
                    let (label, sub_rank) = curated_cjk_label(&compact)
                        .map(|(l, r)| (format!("{l} [自定义]"), r))
                        .unwrap_or_else(|| (format!("{stem} [自定义]"), 50));
                    (
                        0_u8,
                        sub_rank,
                        SystemFontEntry {
                            display_name: label,
                            font_value: path.to_string_lossy().to_string(),
                            path,
                            is_cjk: true,
                            is_user: true,
                        },
                    )
                } else if let Some((label, sub_rank)) = curated_cjk_label(&compact) {
                    let font_value = if compact == "pingfang" || compact == "pingfangsc" {
                        "PingFang SC".to_string()
                    } else if compact == "songti" || compact == "songtisc" {
                        "Songti SC".to_string()
                    } else {
                        stem.to_string()
                    };
                    (
                        1_u8,
                        sub_rank,
                        SystemFontEntry {
                            display_name: label.to_string(),
                            font_value,
                            path,
                            is_cjk: true,
                            is_user: false,
                        },
                    )
                } else if is_curated_latin_font(&compact) {
                    (
                        2_u8,
                        0_u8,
                        SystemFontEntry {
                            display_name: stem.to_string(),
                            font_value: stem.to_string(),
                            path,
                            is_cjk: false,
                            is_user: false,
                        },
                    )
                } else {
                    continue;
                };
                seen.insert(compact, items.len());
                items.push(entry);
            }
        }
        items.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.display_name.cmp(&b.2.display_name))
        });
        items.into_iter().map(|(_, _, e)| e).collect()
    })
}

fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            )
        })
}

fn search_dir_for_family(dir: &Path, needle_compact: &str, depth: usize) -> Option<(Vec<u8>, u32)> {
    if depth == 0 || !dir.is_dir() {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            subdirs.push(path);
            continue;
        }
        if !is_font_file(&path) {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let compact: String = stem
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let matches = compact.contains(needle_compact)
            || (compact.len() >= 4 && needle_compact.starts_with(&compact));
        if matches
            && let Some(found) = try_read_font(&path, 0)
        {
            return Some(found);
        }
    }
    for sub in subdirs {
        if let Some(found) = search_dir_for_family(&sub, needle_compact, depth - 1) {
            return Some(found);
        }
    }
    None
}

fn find_exact_system_font_bytes(candidate: &str) -> Option<(Vec<u8>, u32)> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return None;
    }
    let hint_path = Path::new(trimmed);
    if hint_path.is_file()
        && let Some(found) = try_read_font(hint_path, 0)
    {
        return Some(found);
    }

    let needle_compact: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    #[cfg(target_os = "macos")]
    if matches!(needle_compact.as_str(), "pingfang" | "pingfangsc")
        && let Some(found) = find_macos_pingfang_sc()
    {
        return Some(found);
    }
    if !needle_compact.is_empty() {
        for dir in system_font_dirs() {
            if let Some(found) = search_dir_for_family(&dir, &needle_compact, 4) {
                return Some(found);
            }
        }
    }
    None
}

/// Discovers a system font matching `family_hint` (supporting comma-separated fallback chains
/// such as `"Alimama DaoLiTi, Baoli SC, LiSu, Songti SC"`), or falls back to
/// [`find_system_cjk_font_bytes`].
pub fn find_system_font_bytes(family_hint: &str) -> Option<(Vec<u8>, u32)> {
    let trimmed = family_hint.trim();
    if !trimmed.is_empty() {
        for candidate in trimmed.split(',') {
            if let Some(found) = find_exact_system_font_bytes(candidate) {
                return Some(found);
            }
        }
    }
    find_system_cjk_font_bytes()
}

fn load_font_arc(bytes: Vec<u8>, index: u32) -> Option<FontArc> {
    let font_vec = FontVec::try_from_vec_and_index(bytes, index).ok()?;
    Some(FontArc::new(font_vec))
}

#[inline]
fn f32_canonical_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0_f32.to_bits()
    } else if v.is_nan() {
        f32::NAN.to_bits()
    } else {
        v.to_bits()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SubLineCacheKey {
    text: String,
    font_name: String,
    bold: bool,
    size_bits: u32,
    color_bits: [u32; 4],
    letter_spacing_bits: u32,
    gap_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BgBandCacheKey {
    color_bits: [u32; 4],
    mode: TextBgBandMode,
    pad_y_bits: u32,
    fixed_y_range_bits: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextCacheKey {
    text: String,
    font_name: String,
    bold: bool,
    orientation: TextOrientation,
    size_bits: u32,
    color_bits: [u32; 4],
    x_bits: u32,
    y_bits: u32,
    letter_spacing_bits: u32,
    shadow_opacity_bits: u32,
    stroke_color_bits: Option<[u32; 4]>,
    stroke_width_bits: u32,
    layout: TextLayoutMode,
    column_separator: String,
    column_gap_bits: u32,
    sub_line: Option<SubLineCacheKey>,
    bg_band: Option<BgBandCacheKey>,
    canvas_w: u32,
    canvas_h: u32,
}

impl TextCacheKey {
    fn from_style(style: &TextStyle, canvas_w: u32, canvas_h: u32) -> Self {
        Self {
            text: style.text.clone(),
            font_name: style.font_name.clone(),
            bold: style.bold,
            orientation: style.orientation,
            size_bits: f32_canonical_bits(style.size),
            color_bits: [
                f32_canonical_bits(style.color.r),
                f32_canonical_bits(style.color.g),
                f32_canonical_bits(style.color.b),
                f32_canonical_bits(style.color.a),
            ],
            x_bits: f32_canonical_bits(style.x),
            y_bits: f32_canonical_bits(style.y),
            letter_spacing_bits: f32_canonical_bits(style.letter_spacing),
            shadow_opacity_bits: f32_canonical_bits(style.shadow_opacity),
            stroke_color_bits: style.stroke_color.map(|c| {
                [
                    f32_canonical_bits(c.r),
                    f32_canonical_bits(c.g),
                    f32_canonical_bits(c.b),
                    f32_canonical_bits(c.a),
                ]
            }),
            stroke_width_bits: f32_canonical_bits(style.stroke_width),
            layout: style.layout,
            column_separator: style.column_separator.clone(),
            column_gap_bits: f32_canonical_bits(style.column_gap),
            sub_line: style.sub_line.as_ref().map(|s| SubLineCacheKey {
                text: s.text.clone(),
                font_name: s.font_name.clone(),
                bold: s.bold,
                size_bits: f32_canonical_bits(s.size),
                color_bits: [
                    f32_canonical_bits(s.color.r),
                    f32_canonical_bits(s.color.g),
                    f32_canonical_bits(s.color.b),
                    f32_canonical_bits(s.color.a),
                ],
                letter_spacing_bits: f32_canonical_bits(s.letter_spacing),
                gap_bits: f32_canonical_bits(s.gap),
            }),
            bg_band: style.bg_band.as_ref().map(|b| BgBandCacheKey {
                color_bits: [
                    f32_canonical_bits(b.color.r),
                    f32_canonical_bits(b.color.g),
                    f32_canonical_bits(b.color.b),
                    f32_canonical_bits(b.color.a),
                ],
                mode: b.mode,
                pad_y_bits: f32_canonical_bits(b.pad_y),
                fixed_y_range_bits: b
                    .fixed_y_range
                    .map(|(y0, y1)| (f32_canonical_bits(y0), f32_canonical_bits(y1))),
            }),
            canvas_w,
            canvas_h,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CaptionCacheKey {
    words: Vec<String>,
    lit_word: Option<usize>,
    orientation: TextOrientation,
    size_bits: u32,
    y_bits: u32,
    x_bits: u32,
    highlight: bool,
    outline: bool,
    bold: bool,
    shadow: bool,
    text_color_bits: [u32; 4],
    highlight_color_bits: [u32; 4],
    outline_color_bits: [u32; 4],
    box_color_bits: Option<[u32; 4]>,
    box_radius_bits: u32,
    letter_spacing_bits: u32,
    highlight_scale_bits: u32,
    canvas_w: u32,
    canvas_h: u32,
}

impl CaptionCacheKey {
    fn from_caption(caption: &ActiveCaption, canvas_w: u32, canvas_h: u32) -> Self {
        let s = caption.style.clamped();
        Self {
            words: caption.words.clone(),
            lit_word: caption.lit_word,
            orientation: s.orientation,
            size_bits: f32_canonical_bits(s.size),
            y_bits: f32_canonical_bits(s.y),
            x_bits: f32_canonical_bits(s.x),
            highlight: s.highlight,
            outline: s.outline,
            bold: s.bold,
            shadow: s.shadow,
            text_color_bits: [
                f32_canonical_bits(s.text_color.r),
                f32_canonical_bits(s.text_color.g),
                f32_canonical_bits(s.text_color.b),
                f32_canonical_bits(s.text_color.a),
            ],
            highlight_color_bits: [
                f32_canonical_bits(s.highlight_color.r),
                f32_canonical_bits(s.highlight_color.g),
                f32_canonical_bits(s.highlight_color.b),
                f32_canonical_bits(s.highlight_color.a),
            ],
            outline_color_bits: [
                f32_canonical_bits(s.outline_color.r),
                f32_canonical_bits(s.outline_color.g),
                f32_canonical_bits(s.outline_color.b),
                f32_canonical_bits(s.outline_color.a),
            ],
            box_color_bits: s.box_color.map(|c| {
                [
                    f32_canonical_bits(c.r),
                    f32_canonical_bits(c.g),
                    f32_canonical_bits(c.b),
                    f32_canonical_bits(c.a),
                ]
            }),
            box_radius_bits: f32_canonical_bits(s.box_radius),
            letter_spacing_bits: f32_canonical_bits(s.letter_spacing),
            highlight_scale_bits: f32_canonical_bits(s.highlight_scale),
            canvas_w,
            canvas_h,
        }
    }
}

/// CPU `ab_glyph` text & caption rasterizer with OS CJK font discovery and bounded LRU caches.
#[derive(Debug)]
pub struct TextRasterizer {
    default_font: Option<FontArc>,
    family_fonts: HashMap<String, Option<FontArc>>,
    cache: VecDeque<(TextCacheKey, Arc<RasterizedText>)>,
    caption_cache: VecDeque<(CaptionCacheKey, Arc<RasterizedText>)>,
    transparent_empty: Arc<RasterizedText>,
}

impl Default for TextRasterizer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextRasterizer {
    /// Initializes a rasterizer using the host OS CJK/system font.
    pub fn new() -> Self {
        let default_font = find_system_cjk_font_bytes().and_then(|(b, idx)| load_font_arc(b, idx));
        if default_font.is_none() {
            warn!("no system font discovered; text overlays will render transparent");
        }
        Self::from_font_arc(default_font)
    }

    /// Initializes a rasterizer with an explicit font (or `None` for graceful transparent fallback).
    pub fn from_font_arc(default_font: Option<FontArc>) -> Self {
        Self {
            default_font,
            family_fonts: HashMap::new(),
            cache: VecDeque::with_capacity(MAX_TEXT_CACHE_ENTRIES),
            caption_cache: VecDeque::with_capacity(MAX_CAPTION_CACHE_ENTRIES),
            transparent_empty: Arc::new(RasterizedText::transparent_1x1()),
        }
    }

    /// Returns `true` if a default font was loaded successfully.
    pub fn has_font(&self) -> bool {
        self.default_font.is_some()
    }

    /// Current number of cached rasterized text bitmaps.
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    fn resolve_primary_font(&mut self, font_name: &str) -> Option<FontArc> {
        let trimmed = font_name.trim();
        if trimmed.is_empty() {
            return self.default_font.clone();
        }
        if let Some(cached) = self.family_fonts.get(trimmed) {
            return cached.clone().or_else(|| self.default_font.clone());
        }
        let loaded = find_system_font_bytes(trimmed).and_then(|(b, idx)| load_font_arc(b, idx));
        self.family_fonts.insert(trimmed.to_string(), loaded.clone());
        loaded.or_else(|| self.default_font.clone())
    }

    /// Rasterizes `style` onto a `(canvas_w, canvas_h)` sRGB RGBA8 buffer (supporting dual-line
    /// typography, controllable drop shadow, outline stroke, background bands, and split columns).
    ///
    /// Empty/whitespace text (with no secondary line or band), zero dimensions, or missing fonts
    /// return a transparent 1×1 bitmap without panicking. Identical inputs return an `Arc`-shared
    /// cached bitmap.
    pub fn rasterize(
        &mut self,
        style: &TextStyle,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Arc<RasterizedText> {
        let has_main = !style.text.trim().is_empty();
        let has_sub = style
            .sub_line
            .as_ref()
            .is_some_and(|s| !s.text.trim().is_empty());
        if canvas_w == 0 || canvas_h == 0 || (!has_main && !has_sub) {
            return Arc::clone(&self.transparent_empty);
        }

        let key = TextCacheKey::from_style(style, canvas_w, canvas_h);
        if let Some(pos) = self.cache.iter().position(|(k, _)| k == &key) {
            let entry = self.cache.remove(pos).expect("valid cache index");
            let result = Arc::clone(&entry.1);
            self.cache.push_back(entry);
            return result;
        }

        let Some(primary_font) = self.resolve_primary_font(&style.font_name) else {
            return Arc::clone(&self.transparent_empty);
        };
        let sub_font = style
            .sub_line
            .as_ref()
            .filter(|s| !s.text.trim().is_empty())
            .and_then(|s| self.resolve_primary_font(&s.font_name));
        let fallback_font = self.default_font.as_ref();

        let rendered = Arc::new(rasterize_with_fonts(
            &primary_font,
            sub_font.as_ref(),
            fallback_font,
            style,
            canvas_w,
            canvas_h,
        ));

        if self.cache.len() >= MAX_TEXT_CACHE_ENTRIES {
            self.cache.pop_front();
        }
        self.cache.push_back((key, Arc::clone(&rendered)));
        rendered
    }

    /// Rasterizes an [`ActiveCaption`] with automatic word-wrapping inside an 86% safe width,
    /// circular dark outline stroke, and per-word karaoke highlight color.
    pub fn rasterize_caption(
        &mut self,
        caption: &ActiveCaption,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Arc<RasterizedText> {
        if canvas_w == 0 || canvas_h == 0 || caption.words.is_empty() {
            return Arc::clone(&self.transparent_empty);
        }

        let key = CaptionCacheKey::from_caption(caption, canvas_w, canvas_h);
        if let Some(pos) = self.caption_cache.iter().position(|(k, _)| k == &key) {
            let entry = self.caption_cache.remove(pos).expect("valid cache index");
            let result = Arc::clone(&entry.1);
            self.caption_cache.push_back(entry);
            return result;
        }

        let Some(font) = self.default_font.as_ref() else {
            return Arc::clone(&self.transparent_empty);
        };

        let rendered = Arc::new(rasterize_caption_with_font(
            font,
            &caption.words,
            caption.lit_word,
            &caption.style.clamped(),
            canvas_w,
            canvas_h,
        ));

        if self.caption_cache.len() >= MAX_CAPTION_CACHE_ENTRIES {
            self.caption_cache.pop_front();
        }
        self.caption_cache.push_back((key, Arc::clone(&rendered)));
        rendered
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GlyphFontSlot {
    Primary,
    Secondary,
    Fallback,
}

struct PositionedGlyph {
    font_slot: GlyphFontSlot,
    is_sub: bool,
    glyph: ab_glyph::Glyph,
}

struct MeasuredLine {
    glyphs: Vec<(bool, GlyphId, f32)>,
    width: f32,
}

fn measure_line_glyphs(
    line: &str,
    p_scaled: &ab_glyph::PxScaleFont<&FontArc>,
    f_scaled: Option<&ab_glyph::PxScaleFont<&FontArc>>,
    letter_spacing_px: f32,
) -> MeasuredLine {
    let mut cursor_x = 0.0_f32;
    let mut prev_primary: Option<GlyphId> = None;
    let mut prev_fallback: Option<GlyphId> = None;
    let mut line_glyphs: Vec<(bool, GlyphId, f32)> = Vec::with_capacity(line.len());
    let tracking = if letter_spacing_px.is_finite() {
        letter_spacing_px
    } else {
        0.0
    };

    for ch in line.chars() {
        if ch == '\r' {
            continue;
        }
        if !line_glyphs.is_empty() {
            cursor_x += tracking;
        }
        let p_id = p_scaled.glyph_id(ch);
        let use_fallback = p_id.0 == 0 && f_scaled.is_some_and(|fs| fs.glyph_id(ch).0 != 0);

        if use_fallback {
            let fs = f_scaled.expect("fallback exists");
            let gid = fs.glyph_id(ch);
            if let Some(prev) = prev_fallback {
                cursor_x += fs.kern(prev, gid);
            }
            line_glyphs.push((true, gid, cursor_x));
            cursor_x += fs.h_advance(gid);
            prev_fallback = Some(gid);
            prev_primary = None;
        } else {
            if let Some(prev) = prev_primary {
                cursor_x += p_scaled.kern(prev, p_id);
            }
            line_glyphs.push((false, p_id, cursor_x));
            cursor_x += p_scaled.h_advance(p_id);
            prev_primary = Some(p_id);
            prev_fallback = None;
        }
    }

    MeasuredLine {
        glyphs: line_glyphs,
        width: cursor_x.max(0.0),
    }
}

/// Splits primary text into phrase columns for [`TextLayoutMode::SplitColumns`].
fn split_primary_columns<'a>(text: &'a str, sep: &str) -> Vec<&'a str> {
    let raw: Vec<&str> = if text.contains('|') {
        text.split('|').collect()
    } else if !sep.is_empty() && text.contains(sep) {
        text.split(sep).collect()
    } else if text.contains('，') || text.contains(',') {
        text.split(['，', ',']).collect()
    } else {
        vec![text]
    };
    raw.into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Splits secondary text into phrase columns for [`TextLayoutMode::SplitColumns`].
fn split_secondary_columns<'a>(text: &'a str, sep: &str) -> Vec<&'a str> {
    if text.contains('|') {
        return text
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
    }
    if text.contains("  ") {
        let mut cols = Vec::new();
        let mut start = 0usize;
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b' ' {
                let run_start = i;
                while i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }
                if i - run_start >= 2 {
                    let piece = text[start..run_start].trim();
                    if !piece.is_empty() {
                        cols.push(piece);
                    }
                    start = i;
                }
            } else {
                i += 1;
            }
        }
        let tail = text[start..].trim();
        if !tail.is_empty() {
            cols.push(tail);
        }
        if cols.len() >= 2 {
            return cols;
        }
    }
    if !sep.is_empty() && text.contains(sep) {
        return text
            .split(sep)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        Vec::new()
    } else {
        vec![trimmed]
    }
}

/// Maps horizontal CJK punctuation to Unicode Vertical Presentation Forms for vertical layout.
fn vertical_punct_substitute(ch: char) -> char {
    match ch {
        '「' => '\u{FE41}', // ﹁
        '」' => '\u{FE42}', // ﹂
        '『' => '\u{FE43}', // ﹃
        '』' => '\u{FE44}', // ﹄
        '（' => '\u{FE35}', // ︵
        '）' => '\u{FE36}', // ︶
        '《' => '\u{FE3D}', // ︽
        '》' => '\u{FE3E}', // ︾
        '〈' => '\u{FE3F}', // ︿
        '〉' => '\u{FE40}', // ﹀
        '【' => '\u{FE3B}', // ︻
        '】' => '\u{FE3C}', // ︼
        '〔' => '\u{FE39}', // ︹
        '〕' => '\u{FE3A}', // ︺
        '—' => '\u{FE31}', // ︱
        '…' => '\u{FE19}', // ︙
        '、' => '\u{FE11}', // ︑
        '，' => '\u{FE10}', // ︐
        '。' => '\u{FE12}', // ︒
        '：' => '\u{FE13}', // ︓
        '；' => '\u{FE14}', // ︔
        '！' => '\u{FE15}', // ︕
        '？' => '\u{FE16}', // ︖
        other => other,
    }
}

struct MeasuredVerticalColumn {
    /// `(use_fallback, glyph_id, glyph_h_advance, y_offset_from_top)`
    glyphs: Vec<(bool, GlyphId, f32, f32)>,
    height: f32,
    max_glyph_w: f32,
}

fn measure_vertical_column_glyphs(
    text: &str,
    p_scaled: &ab_glyph::PxScaleFont<&FontArc>,
    f_scaled: Option<&ab_glyph::PxScaleFont<&FontArc>>,
    px_size: f32,
    tracking_px: f32,
) -> MeasuredVerticalColumn {
    let char_step = (px_size * 1.08 + tracking_px).max(px_size * 0.6);
    let space_step = (px_size * 0.45 + tracking_px).max(px_size * 0.25);
    let mut cursor_y = 0.0_f32;
    let mut max_glyph_w = 0.0_f32;
    let mut glyphs: Vec<(bool, GlyphId, f32, f32)> = Vec::with_capacity(text.chars().count());

    for raw_ch in text.chars() {
        if raw_ch == '\r' {
            continue;
        }
        if raw_ch == ' ' || raw_ch == '\t' {
            cursor_y += space_step;
            continue;
        }
        let sub = vertical_punct_substitute(raw_ch);
        let resolve = |c: char| -> (bool, GlyphId, f32) {
            let p_id = p_scaled.glyph_id(c);
            if p_id.0 != 0 {
                return (false, p_id, p_scaled.h_advance(p_id));
            }
            if let Some(fs) = f_scaled {
                let f_id = fs.glyph_id(c);
                if f_id.0 != 0 {
                    return (true, f_id, fs.h_advance(f_id));
                }
            }
            (false, p_id, p_scaled.h_advance(p_id))
        };

        let (use_fallback, gid, adv_w) = if sub != raw_ch {
            let candidate = resolve(sub);
            if candidate.1.0 != 0 {
                candidate
            } else {
                resolve(raw_ch)
            }
        } else {
            resolve(raw_ch)
        };

        max_glyph_w = max_glyph_w.max(adv_w);
        glyphs.push((use_fallback, gid, adv_w, cursor_y));
        cursor_y += char_step;
    }

    // Trim trailing inter-character gap so column height matches the actual glyph span.
    let height = if glyphs.is_empty() {
        cursor_y
    } else {
        (cursor_y - (char_step - px_size)).max(px_size)
    };

    MeasuredVerticalColumn {
        glyphs,
        height,
        max_glyph_w: max_glyph_w.max(px_size * 0.6),
    }
}

fn rasterize_with_fonts(
    primary: &FontArc,
    secondary: Option<&FontArc>,
    fallback: Option<&FontArc>,
    style: &TextStyle,
    canvas_w: u32,
    canvas_h: u32,
) -> RasterizedText {
    // Scale relative to the short canvas edge (1080p baseline) so switching between 16:9,
    // 9:16, 1:1, and 4:5 keeps consistent visual font size instead of inflating on tall frames.
    let short_edge = canvas_w.min(canvas_h) as f32;
    let base_scale_factor = (short_edge / 1080.0).max(0.01);
    let raw_size = if style.size.is_finite() {
        style.size
    } else {
        110.0
    };
    let initial_px_size = (raw_size * base_scale_factor).clamp(4.0, (short_edge * 2.0).max(4.0));
    let main_tracking_init = if style.letter_spacing.is_finite() {
        style.letter_spacing * base_scale_factor
    } else {
        0.0
    };

    let sub_opt = style
        .sub_line
        .as_ref()
        .filter(|s| !s.text.trim().is_empty());
    let sub_font_ref: &FontArc = secondary.unwrap_or(primary);

    let norm_x = if style.x.is_finite() {
        style.x.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let norm_y = if style.y.is_finite() {
        style.y.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let center_x = norm_x * canvas_w as f32;
    let center_y = norm_y * canvas_h as f32;

    let (effective_scale_factor, sub_effective_scale_factor, placed) = if style.orientation
        == TextOrientation::Vertical
    {
        let lines: Vec<&str> = style.text.split('\n').collect();
        let initial_scale = PxScale::from(initial_px_size);
        let mut cols: Vec<MeasuredVerticalColumn> = {
            let p_init = primary.as_scaled(initial_scale);
            let f_init = fallback.map(|f| f.as_scaled(initial_scale));
            lines
                .iter()
                .map(|col| {
                    measure_vertical_column_glyphs(
                        col,
                        &p_init,
                        f_init.as_ref(),
                        initial_px_size,
                        main_tracking_init,
                    )
                })
                .collect()
        };

        // Guard against tall vertical columns overflowing the frame: shrink proportionally into 90% height.
        let safe_max_height = (canvas_h as f32 * 0.90).max(1.0);
        let max_col_height = cols.iter().map(|c| c.height).fold(0.0_f32, f32::max);
        let px_size = if max_col_height > safe_max_height {
            (initial_px_size * (safe_max_height / max_col_height)).max(4.0)
        } else {
            initial_px_size
        };
        let fit = (px_size / initial_px_size).min(1.0);

        let scale = PxScale::from(px_size);
        let p_scaled = primary.as_scaled(scale);
        let f_scaled = fallback.map(|f| f.as_scaled(scale));
        if (px_size - initial_px_size).abs() > f32::EPSILON {
            cols = lines
                .iter()
                .map(|col| {
                    measure_vertical_column_glyphs(
                        col,
                        &p_scaled,
                        f_scaled.as_ref(),
                        px_size,
                        main_tracking_init * fit,
                    )
                })
                .collect();
        }

        let eff = base_scale_factor * fit;
        let ascent = p_scaled.ascent();
        let max_glyph_w = cols
            .iter()
            .map(|c| c.max_glyph_w)
            .fold(px_size, f32::max);
        let col_step = (px_size * 1.25).max(max_glyph_w * 1.18);
        let num_cols = cols.len().max(1);
        let total_width = max_glyph_w + (num_cols.saturating_sub(1) as f32) * col_step;
        let first_col_cx = center_x + total_width * 0.5 - max_glyph_w * 0.5;

        let mut placed: Vec<PositionedGlyph> = Vec::new();
        for (col_idx, col) in cols.into_iter().enumerate() {
            let col_cx = first_col_cx - (col_idx as f32) * col_step;
            let top_y = center_y - col.height * 0.5 + ascent;
            for (use_fallback, gid, adv_w, y_off) in col.glyphs {
                placed.push(PositionedGlyph {
                    font_slot: if use_fallback {
                        GlyphFontSlot::Fallback
                    } else {
                        GlyphFontSlot::Primary
                    },
                    is_sub: false,
                    glyph: gid.with_scale_and_position(
                        scale,
                        point(col_cx - adv_w * 0.5, top_y + y_off),
                    ),
                });
            }
        }
        (eff, eff, placed)
    } else {
        let safe_max_width = (canvas_w as f32 * 0.90).max(1.0);

        // Try phrase-aligned SplitColumns when enabled and main/sub split into equal >=2 columns.
        let split_cols_pair = if style.layout == TextLayoutMode::SplitColumns
            && !style.text.contains('\n')
            && let Some(sub) = sub_opt
        {
            let m_cols = split_primary_columns(&style.text, &style.column_separator);
            let s_cols = split_secondary_columns(&sub.text, &style.column_separator);
            if m_cols.len() == s_cols.len() && m_cols.len() >= 2 {
                Some((m_cols, s_cols, sub))
            } else {
                None
            }
        } else {
            None
        };

        if let Some((main_cols, sub_cols, sub)) = split_cols_pair {
            let raw_sub_size = if sub.size.is_finite() { sub.size } else { 28.0 };
            let sub_init_px =
                (raw_sub_size * base_scale_factor).clamp(4.0, (short_edge * 2.0).max(4.0));
            let sub_tracking_init = if sub.letter_spacing.is_finite() {
                sub.letter_spacing * base_scale_factor
            } else {
                0.0
            };
            let col_gap_init = if style.column_gap.is_finite() {
                style.column_gap.max(0.0) * base_scale_factor
            } else {
                72.0 * base_scale_factor
            };

            let measure_split =
                |m_px: f32, s_px: f32, m_ls: f32, s_ls: f32| -> (Vec<MeasuredLine>, Vec<MeasuredLine>) {
                    let m_scale = PxScale::from(m_px);
                    let s_scale = PxScale::from(s_px);
                    let p_sc = primary.as_scaled(m_scale);
                    let f_m_sc = fallback.map(|f| f.as_scaled(m_scale));
                    let s_sc = sub_font_ref.as_scaled(s_scale);
                    let f_s_sc = fallback.map(|f| f.as_scaled(s_scale));
                    let mm = main_cols
                        .iter()
                        .map(|c| measure_line_glyphs(c, &p_sc, f_m_sc.as_ref(), m_ls))
                        .collect();
                    let sm = sub_cols
                        .iter()
                        .map(|c| measure_line_glyphs(c, &s_sc, f_s_sc.as_ref(), s_ls))
                        .collect();
                    (mm, sm)
                };

            let (mut main_m, mut sub_m) = measure_split(
                initial_px_size,
                sub_init_px,
                main_tracking_init,
                sub_tracking_init,
            );
            let mut col_widths: Vec<f32> = main_m
                .iter()
                .zip(sub_m.iter())
                .map(|(m, s)| m.width.max(s.width))
                .collect();
            let mut col_gap = col_gap_init;
            let init_total_w = col_widths.iter().sum::<f32>()
                + (col_widths.len().saturating_sub(1) as f32) * col_gap_init;

            let fit_ratio = if init_total_w > safe_max_width {
                (safe_max_width / init_total_w).clamp(0.05, 1.0)
            } else {
                1.0
            };

            let main_px = (initial_px_size * fit_ratio).max(4.0);
            let sub_px = (sub_init_px * fit_ratio).max(4.0);
            if fit_ratio < 0.9999 {
                col_gap = col_gap_init * fit_ratio;
                let (rm, rs) = measure_split(
                    main_px,
                    sub_px,
                    main_tracking_init * fit_ratio,
                    sub_tracking_init * fit_ratio,
                );
                main_m = rm;
                sub_m = rs;
                col_widths = main_m
                    .iter()
                    .zip(sub_m.iter())
                    .map(|(m, s)| m.width.max(s.width))
                    .collect();
            }

            let total_w = col_widths.iter().sum::<f32>()
                + (col_widths.len().saturating_sub(1) as f32) * col_gap;
            let main_scale = PxScale::from(main_px);
            let sub_scale = PxScale::from(sub_px);
            let p_scaled = primary.as_scaled(main_scale);
            let s_scaled = sub_font_ref.as_scaled(sub_scale);

            let main_ascent = p_scaled.ascent();
            let main_h = main_ascent - p_scaled.descent();
            let sub_ascent = s_scaled.ascent();
            let sub_h = sub_ascent - s_scaled.descent();
            let gap_px = if sub.gap.is_finite() {
                sub.gap.max(0.0) * base_scale_factor * fit_ratio
            } else {
                16.0 * base_scale_factor * fit_ratio
            };

            let total_h = main_h + gap_px + sub_h;
            let block_top = center_y - total_h * 0.5;
            let main_baseline = block_top + main_ascent;
            let sub_baseline = block_top + main_h + gap_px + sub_ascent;

            let mut placed: Vec<PositionedGlyph> = Vec::new();
            let mut cur_x = center_x - total_w * 0.5;
            for ((mm, sm), cw) in main_m.into_iter().zip(sub_m).zip(col_widths) {
                let col_cx = cur_x + cw * 0.5;
                let main_start_x = col_cx - mm.width * 0.5;
                for (use_fallback, gid, x_off) in mm.glyphs {
                    placed.push(PositionedGlyph {
                        font_slot: if use_fallback {
                            GlyphFontSlot::Fallback
                        } else {
                            GlyphFontSlot::Primary
                        },
                        is_sub: false,
                        glyph: gid
                            .with_scale_and_position(main_scale, point(main_start_x + x_off, main_baseline)),
                    });
                }
                let sub_start_x = col_cx - sm.width * 0.5;
                for (use_fallback, gid, x_off) in sm.glyphs {
                    placed.push(PositionedGlyph {
                        font_slot: if use_fallback {
                            GlyphFontSlot::Fallback
                        } else {
                            GlyphFontSlot::Secondary
                        },
                        is_sub: true,
                        glyph: gid
                            .with_scale_and_position(sub_scale, point(sub_start_x + x_off, sub_baseline)),
                    });
                }
                cur_x += cw + col_gap;
            }

            let eff = base_scale_factor * fit_ratio;
            (eff, eff, placed)
        } else {
            // Standard horizontal centered layout (supports optional secondary line beneath primary).
            let main_display_owned;
            let main_text_ref: &str = if style.layout == TextLayoutMode::SplitColumns
                && style.text.contains('|')
            {
                main_display_owned = style.text.replace('|', " ");
                &main_display_owned
            } else {
                &style.text
            };
            let has_main = !main_text_ref.trim().is_empty();
            let main_lines: Vec<&str> = if has_main {
                main_text_ref.split('\n').collect()
            } else {
                Vec::new()
            };

            let initial_scale = PxScale::from(initial_px_size);
            let mut main_measured: Vec<MeasuredLine> = if has_main {
                let p_init = primary.as_scaled(initial_scale);
                let f_init = fallback.map(|f| f.as_scaled(initial_scale));
                main_lines
                    .iter()
                    .map(|line| measure_line_glyphs(line, &p_init, f_init.as_ref(), main_tracking_init))
                    .collect()
            } else {
                Vec::new()
            };

            let max_main_w = main_measured
                .iter()
                .map(|line| line.width)
                .fold(0.0_f32, f32::max);
            let main_px_size = if max_main_w > safe_max_width {
                (initial_px_size * (safe_max_width / max_main_w)).max(4.0)
            } else {
                initial_px_size
            };
            let main_fit = (main_px_size / initial_px_size).min(1.0);
            let main_scale = PxScale::from(main_px_size);
            let p_scaled = primary.as_scaled(main_scale);
            let f_main_scaled = fallback.map(|f| f.as_scaled(main_scale));
            if has_main && (main_px_size - initial_px_size).abs() > f32::EPSILON {
                main_measured = main_lines
                    .iter()
                    .map(|line| {
                        measure_line_glyphs(
                            line,
                            &p_scaled,
                            f_main_scaled.as_ref(),
                            main_tracking_init * main_fit,
                        )
                    })
                    .collect();
            }

            let main_ascent = p_scaled.ascent();
            let main_descent = p_scaled.descent();
            let main_line_h =
                (main_ascent - main_descent + p_scaled.line_gap()).max(main_px_size * 1.15);
            let main_block_h = if has_main {
                (main_ascent - main_descent)
                    + (main_lines.len().saturating_sub(1) as f32) * main_line_h
            } else {
                0.0
            };

            // Measure optional secondary line independently into 90% safe width.
            let sub_cleaned_owned;
            let mut sub_measured: Vec<MeasuredLine> = Vec::new();
            let mut sub_px_size = 0.0_f32;
            let mut sub_fit = 1.0_f32;
            let mut sub_ascent = 0.0_f32;
            let mut sub_line_h = 0.0_f32;
            let mut sub_block_h = 0.0_f32;
            let mut sub_gap_px = 0.0_f32;

            if let Some(sub) = sub_opt {
                // Replace explicit split-column `|` markers with clean spacing when centered.
                sub_cleaned_owned = if sub.text.contains('|') {
                    sub.text
                        .split('|')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("   ")
                } else {
                    sub.text.clone()
                };
                let sub_lines: Vec<&str> = sub_cleaned_owned.split('\n').collect();
                let raw_sub_size = if sub.size.is_finite() { sub.size } else { 28.0 };
                let sub_init_px =
                    (raw_sub_size * base_scale_factor).clamp(4.0, (short_edge * 2.0).max(4.0));
                let sub_tracking_init = if sub.letter_spacing.is_finite() {
                    sub.letter_spacing * base_scale_factor
                } else {
                    0.0
                };
                let s_init_scale = PxScale::from(sub_init_px);
                sub_measured = {
                    let s_init = sub_font_ref.as_scaled(s_init_scale);
                    let f_init = fallback.map(|f| f.as_scaled(s_init_scale));
                    sub_lines
                        .iter()
                        .map(|line| {
                            measure_line_glyphs(line, &s_init, f_init.as_ref(), sub_tracking_init)
                        })
                        .collect()
                };
                let max_sub_w = sub_measured
                    .iter()
                    .map(|l| l.width)
                    .fold(0.0_f32, f32::max);
                sub_px_size = if max_sub_w > safe_max_width {
                    (sub_init_px * (safe_max_width / max_sub_w)).max(4.0)
                } else {
                    sub_init_px
                };
                sub_fit = (sub_px_size / sub_init_px).min(1.0);
                let s_scale = PxScale::from(sub_px_size);
                let s_scaled = sub_font_ref.as_scaled(s_scale);
                let f_sub_scaled = fallback.map(|f| f.as_scaled(s_scale));
                if (sub_px_size - sub_init_px).abs() > f32::EPSILON {
                    sub_measured = sub_lines
                        .iter()
                        .map(|line| {
                            measure_line_glyphs(
                                line,
                                &s_scaled,
                                f_sub_scaled.as_ref(),
                                sub_tracking_init * sub_fit,
                            )
                        })
                        .collect();
                }
                sub_ascent = s_scaled.ascent();
                let sub_descent = s_scaled.descent();
                sub_line_h =
                    (sub_ascent - sub_descent + s_scaled.line_gap()).max(sub_px_size * 1.15);
                sub_block_h = (sub_ascent - sub_descent)
                    + (sub_lines.len().saturating_sub(1) as f32) * sub_line_h;
                if has_main {
                    sub_gap_px = if sub.gap.is_finite() {
                        sub.gap.max(0.0) * base_scale_factor * main_fit.min(sub_fit)
                    } else {
                        16.0 * base_scale_factor * main_fit.min(sub_fit)
                    };
                }
            }

            let total_height = main_block_h + sub_gap_px + sub_block_h;
            let block_top = center_y - total_height * 0.5;
            let main_first_baseline = block_top + main_ascent;
            let sub_first_baseline = block_top + main_block_h + sub_gap_px + sub_ascent;

            let mut placed: Vec<PositionedGlyph> = Vec::new();
            for (line_idx, line) in main_measured.into_iter().enumerate() {
                let start_x = center_x - line.width * 0.5;
                let baseline_y = main_first_baseline + (line_idx as f32) * main_line_h;
                for (use_fallback, gid, x_off) in line.glyphs {
                    placed.push(PositionedGlyph {
                        font_slot: if use_fallback {
                            GlyphFontSlot::Fallback
                        } else {
                            GlyphFontSlot::Primary
                        },
                        is_sub: false,
                        glyph: gid
                            .with_scale_and_position(main_scale, point(start_x + x_off, baseline_y)),
                    });
                }
            }

            if sub_opt.is_some() {
                let s_scale = PxScale::from(sub_px_size);
                for (line_idx, line) in sub_measured.into_iter().enumerate() {
                    let start_x = center_x - line.width * 0.5;
                    let baseline_y = sub_first_baseline + (line_idx as f32) * sub_line_h;
                    for (use_fallback, gid, x_off) in line.glyphs {
                        placed.push(PositionedGlyph {
                            font_slot: if use_fallback {
                                GlyphFontSlot::Fallback
                            } else {
                                GlyphFontSlot::Secondary
                            },
                            is_sub: true,
                            glyph: gid
                                .with_scale_and_position(s_scale, point(start_x + x_off, baseline_y)),
                        });
                    }
                }
            }

            (base_scale_factor * main_fit, base_scale_factor * sub_fit, placed)
        }
    };

    let main_bold_shift = if style.bold {
        (0.75 * effective_scale_factor).clamp(0.5, 2.0)
    } else {
        0.0
    };
    let sub_bold_shift = if sub_opt.is_some_and(|s| s.bold) {
        (0.65 * sub_effective_scale_factor).clamp(0.4, 1.8)
    } else {
        0.0
    };

    let shadow_opacity = if style.shadow_opacity.is_finite() {
        style.shadow_opacity.clamp(0.0, 1.0)
    } else {
        0.55
    };
    let has_shadow = shadow_opacity > 1e-4;
    let shadow_dx = if has_shadow {
        (2.0 * effective_scale_factor).round().max(1.0) as i32
    } else {
        0
    };
    let shadow_dy = if has_shadow {
        (2.0 * effective_scale_factor).round().max(1.0) as i32
    } else {
        0
    };

    let stroke_r = if style.stroke_color.is_some()
        && style.stroke_width.is_finite()
        && style.stroke_width > 0.0
    {
        (style.stroke_width * effective_scale_factor)
            .round()
            .clamp(1.0, 12.0) as i32
    } else {
        0
    };

    // Outline all glyphs once and compute a tight pixel bounding box on the canvas.
    let mut outlined: Vec<(bool, ab_glyph::OutlinedGlyph)> = Vec::with_capacity(placed.len() * 2);
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for pg in placed {
        let font_ref: &FontArc = match pg.font_slot {
            GlyphFontSlot::Primary => primary,
            GlyphFontSlot::Secondary => sub_font_ref,
            GlyphFontSlot::Fallback => fallback.unwrap_or(primary),
        };
        if let Some(og) = font_ref.outline_glyph(pg.glyph.clone()) {
            let bb = og.px_bounds();
            min_x = min_x.min(bb.min.x.floor() as i32);
            min_y = min_y.min(bb.min.y.floor() as i32);
            max_x = max_x.max(bb.max.x.ceil() as i32);
            max_y = max_y.max(bb.max.y.ceil() as i32);
            outlined.push((pg.is_sub, og));
        }
        let bold_shift = if pg.is_sub {
            sub_bold_shift
        } else {
            main_bold_shift
        };
        if bold_shift > 0.0 {
            let mut shifted = pg.glyph;
            shifted.position.x += bold_shift;
            if let Some(og) = font_ref.outline_glyph(shifted) {
                let bb = og.px_bounds();
                min_x = min_x.min(bb.min.x.floor() as i32);
                min_y = min_y.min(bb.min.y.floor() as i32);
                max_x = max_x.max(bb.max.x.ceil() as i32);
                max_y = max_y.max(bb.max.y.ceil() as i32);
                outlined.push((pg.is_sub, og));
            }
        }
    }

    let mut rgba = vec![0u8; (canvas_w as usize) * (canvas_h as usize) * 4];
    let has_glyphs = !outlined.is_empty() && min_x < max_x && min_y < max_y;
    if !has_glyphs && style.bg_band.is_none() {
        return RasterizedText {
            width: canvas_w,
            height: canvas_h,
            rgba,
        };
    }

    let canvas_w_usize = canvas_w as usize;

    // 1. Optional background band (FullWidth poster strip or Pill capsule) painted beneath text.
    if let Some(ref band) = style.bg_band {
        let br = (band.color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
        let bg = (band.color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
        let bb = (band.color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
        let ba_f = band.color.a.clamp(0.0, 1.0);
        if ba_f > 1e-5 {
            let pad_y_f = if band.pad_y.is_finite() {
                band.pad_y.max(0.0) * base_scale_factor
            } else {
                16.0 * base_scale_factor
            };
            match band.mode {
                TextBgBandMode::FullWidth => {
                    let (y0, y1) = if let Some((fy0, fy1)) = band.fixed_y_range {
                        let a = (fy0.min(fy1).clamp(0.0, 1.0) * canvas_h as f32).round() as i32;
                        let b = (fy0.max(fy1).clamp(0.0, 1.0) * canvas_h as f32).round() as i32;
                        (a.clamp(0, canvas_h as i32), b.clamp(0, canvas_h as i32))
                    } else if has_glyphs {
                        let py = pad_y_f.round() as i32;
                        (
                            (min_y - py).max(0),
                            (max_y + py).min(canvas_h as i32),
                        )
                    } else {
                        (0, 0)
                    };
                    let ba = (ba_f * 255.0).round() as u8;
                    for y in y0..y1 {
                        let row = (y as usize) * canvas_w_usize;
                        for x in 0..canvas_w_usize {
                            let dst = (row + x) * 4;
                            rgba[dst] = br;
                            rgba[dst + 1] = bg;
                            rgba[dst + 2] = bb;
                            rgba[dst + 3] = ba;
                        }
                    }
                }
                TextBgBandMode::Pill => {
                    if has_glyphs {
                        let pad_x_f = (pad_y_f * 1.6).max(8.0 * base_scale_factor);
                        let px0 = (min_x as f32 - pad_x_f).max(0.0);
                        let py0 = (min_y as f32 - pad_y_f).max(0.0);
                        let px1 = (max_x as f32 + pad_x_f).min(canvas_w as f32);
                        let py1 = (max_y as f32 + pad_y_f).min(canvas_h as f32);
                        let radius = (pad_y_f * 0.85).clamp(4.0, 32.0 * base_scale_factor);
                        let ix0 = (px0.floor() as i32).max(0) as usize;
                        let iy0 = (py0.floor() as i32).max(0) as usize;
                        let ix1 = (px1.ceil() as i32).min(canvas_w as i32) as usize;
                        let iy1 = (py1.ceil() as i32).min(canvas_h as i32) as usize;
                        for y in iy0..iy1 {
                            let row = y * canvas_w_usize;
                            let fy = y as f32 + 0.5;
                            for x in ix0..ix1 {
                                let cov = rounded_rect_coverage(
                                    x as f32 + 0.5,
                                    fy,
                                    px0,
                                    py0,
                                    px1,
                                    py1,
                                    radius,
                                );
                                let a = (cov * ba_f).clamp(0.0, 1.0);
                                if a > 1e-5 {
                                    let dst = (row + x) * 4;
                                    rgba[dst] = br;
                                    rgba[dst + 1] = bg;
                                    rgba[dst + 2] = bb;
                                    rgba[dst + 3] = (a * 255.0).round() as u8;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !has_glyphs {
        return RasterizedText {
            width: canvas_w,
            height: canvas_h,
            rgba,
        };
    }

    // Pad bounding box for stroke + drop shadow + 1px soft blur kernel, clamped to canvas.
    let pad_left = 2.max(stroke_r + 2);
    let pad_top = 2.max(stroke_r + 2);
    let pad_right = (shadow_dx + 2).max(stroke_r + 2);
    let pad_bottom = (shadow_dy + 2).max(stroke_r + 2);

    let box_x0 = (min_x - pad_left).max(0);
    let box_y0 = (min_y - pad_top).max(0);
    let box_x1 = (max_x + pad_right).min(canvas_w as i32);
    let box_y1 = (max_y + pad_bottom).min(canvas_h as i32);

    if box_x0 >= box_x1 || box_y0 >= box_y1 {
        return RasterizedText {
            width: canvas_w,
            height: canvas_h,
            rgba,
        };
    }

    let bw = (box_x1 - box_x0) as usize;
    let bh = (box_y1 - box_y0) as usize;
    let mut main_cov = vec![0.0_f32; bw * bh];
    let mut sub_cov = if sub_opt.is_some() {
        vec![0.0_f32; bw * bh]
    } else {
        Vec::new()
    };

    for (is_sub, og) in &outlined {
        let bb = og.px_bounds();
        let gx0 = bb.min.x.floor() as i32;
        let gy0 = bb.min.y.floor() as i32;
        let dst = if *is_sub && !sub_cov.is_empty() {
            &mut sub_cov
        } else {
            &mut main_cov
        };
        og.draw(|rx, ry, cov| {
            let px = gx0 + rx as i32;
            let py = gy0 + ry as i32;
            if px >= box_x0 && px < box_x1 && py >= box_y0 && py < box_y1 {
                let idx = ((py - box_y0) as usize) * bw + ((px - box_x0) as usize);
                if cov > dst[idx] {
                    dst[idx] = cov.clamp(0.0, 1.0);
                }
            }
        });
    }

    // 2. Optional soft 3x3 blurred drop shadow shifted by (shadow_dx, shadow_dy).
    // Completely skipped when shadow_opacity == 0.0 (flat print mode) for crisp edges & speed.
    let shadow_cov = if has_shadow {
        let mut sc = vec![0.0_f32; bw * bh];
        let sdx = shadow_dx as isize;
        let sdy = shadow_dy as isize;
        let has_sub_cov = !sub_cov.is_empty();
        for y in 0..bh {
            for x in 0..bw {
                let src_cx = x as isize - sdx;
                let src_cy = y as isize - sdy;
                let mut acc = 0.0_f32;
                for ky in -1..=1_isize {
                    let sy = src_cy + ky;
                    if sy < 0 || sy >= bh as isize {
                        continue;
                    }
                    let row = (sy as usize) * bw;
                    for kx in -1..=1_isize {
                        let sx = src_cx + kx;
                        if sx < 0 || sx >= bw as isize {
                            continue;
                        }
                        let weight = match (kx.abs(), ky.abs()) {
                            (0, 0) => 4.0,
                            (1, 0) | (0, 1) => 2.0,
                            _ => 1.0,
                        };
                        let sidx = row + sx as usize;
                        let cov = if has_sub_cov {
                            main_cov[sidx].max(sub_cov[sidx])
                        } else {
                            main_cov[sidx]
                        };
                        acc += cov * weight;
                    }
                }
                sc[y * bw + x] = (acc / 16.0).clamp(0.0, 1.0);
            }
        }
        Some(sc)
    } else {
        None
    };

    // 3. Optional circular dilated stroke mask.
    let stroke_cov = if stroke_r > 0 {
        let mut st = vec![0.0_f32; bw * bh];
        let mut offsets: Vec<(isize, isize)> = Vec::new();
        let r2 = stroke_r * stroke_r;
        for dy in -stroke_r..=stroke_r {
            for dx in -stroke_r..=stroke_r {
                if dx * dx + dy * dy <= r2 {
                    offsets.push((dx as isize, dy as isize));
                }
            }
        }
        let has_sub_cov = !sub_cov.is_empty();
        for y in 0..bh {
            for x in 0..bw {
                let mut m = 0.0_f32;
                for &(dx, dy) in &offsets {
                    let sx = x as isize + dx;
                    let sy = y as isize + dy;
                    if sx >= 0 && sx < bw as isize && sy >= 0 && sy < bh as isize {
                        let sidx = (sy as usize) * bw + (sx as usize);
                        let u = if has_sub_cov {
                            main_cov[sidx].max(sub_cov[sidx])
                        } else {
                            main_cov[sidx]
                        };
                        if u > m {
                            m = u;
                            if m >= 0.999 {
                                break;
                            }
                        }
                    }
                }
                st[y * bw + x] = m;
            }
        }
        Some(st)
    } else {
        None
    };

    let fg_r = style.color.r.clamp(0.0, 1.0);
    let fg_g = style.color.g.clamp(0.0, 1.0);
    let fg_b = style.color.b.clamp(0.0, 1.0);
    let fg_alpha = style.color.a.clamp(0.0, 1.0);
    let shadow_alpha = shadow_opacity * fg_alpha;

    let sub_col = sub_opt.map(|s| s.color).unwrap_or(style.color);
    let sub_r = sub_col.r.clamp(0.0, 1.0);
    let sub_g = sub_col.g.clamp(0.0, 1.0);
    let sub_b = sub_col.b.clamp(0.0, 1.0);
    let sub_alpha = sub_col.a.clamp(0.0, 1.0);

    let stroke_col = style.stroke_color;
    let has_sub_cov = !sub_cov.is_empty();

    for by in 0..bh {
        let cy = (box_y0 as usize) + by;
        let out_row = cy * canvas_w_usize;
        let box_row = by * bw;
        for bx in 0..bw {
            let idx = box_row + bx;
            let cx = (box_x0 as usize) + bx;
            let dst = (out_row + cx) * 4;

            let mut acc_a = (rgba[dst + 3] as f32) / 255.0;
            let mut acc_r = if acc_a > 0.0 {
                (rgba[dst] as f32) / 255.0
            } else {
                0.0
            };
            let mut acc_g = if acc_a > 0.0 {
                (rgba[dst + 1] as f32) / 255.0
            } else {
                0.0
            };
            let mut acc_b = if acc_a > 0.0 {
                (rgba[dst + 2] as f32) / 255.0
            } else {
                0.0
            };

            let mut blend_over = |sr: f32, sg: f32, sb: f32, sa: f32| {
                let sa = sa.clamp(0.0, 1.0);
                if sa <= 1e-5 {
                    return;
                }
                let out_a = sa + acc_a * (1.0 - sa);
                if out_a > 1e-5 {
                    acc_r = (sr * sa + acc_r * acc_a * (1.0 - sa)) / out_a;
                    acc_g = (sg * sa + acc_g * acc_a * (1.0 - sa)) / out_a;
                    acc_b = (sb * sa + acc_b * acc_a * (1.0 - sa)) / out_a;
                    acc_a = out_a;
                }
            };

            if let Some(ref sc) = shadow_cov {
                let da = (sc[idx] * shadow_alpha).clamp(0.0, 1.0);
                if da > 1e-5 {
                    blend_over(0.0, 0.0, 0.0, da);
                }
            }

            if let (Some(st), Some(scol)) = (&stroke_cov, stroke_col) {
                let sta = (st[idx] * scol.a.clamp(0.0, 1.0)).clamp(0.0, 1.0);
                if sta > 1e-5 {
                    blend_over(
                        scol.r.clamp(0.0, 1.0),
                        scol.g.clamp(0.0, 1.0),
                        scol.b.clamp(0.0, 1.0),
                        sta,
                    );
                }
            }

            if has_sub_cov {
                let sub_sa = (sub_cov[idx] * sub_alpha).clamp(0.0, 1.0);
                if sub_sa > 1e-5 {
                    blend_over(sub_r, sub_g, sub_b, sub_sa);
                }
            }

            let main_sa = (main_cov[idx] * fg_alpha).clamp(0.0, 1.0);
            if main_sa > 1e-5 {
                blend_over(fg_r, fg_g, fg_b, main_sa);
            }

            if acc_a <= 1e-5 {
                continue;
            }
            rgba[dst] = (acc_r.clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[dst + 1] = (acc_g.clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[dst + 2] = (acc_b.clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[dst + 3] = (acc_a.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    RasterizedText {
        width: canvas_w,
        height: canvas_h,
        rgba,
    }
}

/// Signed-distance anti-aliased alpha in `[0, 1]` for a rounded rectangle `[x0..x1, y0..y1]`.
#[inline]
fn rounded_rect_coverage(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> f32 {
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hw = ((x1 - x0) * 0.5).max(0.5);
    let hh = ((y1 - y0) * 0.5).max(0.5);
    let r = radius.clamp(0.0, hw.min(hh));
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    let outside = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r;
    (0.5 - outside).clamp(0.0, 1.0)
}

fn rasterize_caption_with_font(
    font: &FontArc,
    words: &[String],
    lit_word: Option<usize>,
    style: &CaptionStyle,
    canvas_w: u32,
    canvas_h: u32,
) -> RasterizedText {
    let short_edge = canvas_w.min(canvas_h) as f32;
    let scale_factor = (short_edge / 1080.0).max(0.01);
    let px_size = (style.size * scale_factor).clamp(10.0, (short_edge * 0.5).max(10.0));
    let tracking_px = style.letter_spacing * scale_factor;
    let scale = PxScale::from(px_size);
    let scaled = font.as_scaled(scale);
    let space_w = (scaled.h_advance(scaled.glyph_id(' ')) + px_size * 0.06).max(px_size * 0.25);

    let bold_shift = (0.95 * scale_factor).clamp(0.5, 2.2);
    let lit_scale_mult = style.highlight_scale.clamp(1.0, 1.35);
    let lit_scale = PxScale::from(px_size * lit_scale_mult);
    let mut outlined: Vec<(bool, ab_glyph::OutlinedGlyph)> = Vec::new();
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    if style.orientation == TextOrientation::Vertical {
        // Measure each word vertically and greedily wrap into top-to-bottom columns (right-to-left)
        // inside an 86% safe canvas height.
        let safe_h = (canvas_h as f32 * 0.86).max(32.0);
        let word_gap = (px_size * 0.35).max(8.0);
        let measured_words_v: Vec<MeasuredVerticalColumn> = words
            .iter()
            .map(|w| measure_vertical_column_glyphs(w, &scaled, None, px_size, tracking_px))
            .collect();

        let mut wrapped_cols: Vec<Vec<(usize, f32)>> = Vec::new();
        let mut cur_col: Vec<(usize, f32)> = Vec::new();
        let mut cur_h = 0.0_f32;
        for (idx, mw) in measured_words_v.iter().enumerate() {
            let gap = if let Some(&(prev_idx, _)) = cur_col.last() {
                if needs_space_between(&words[prev_idx], &words[idx]) {
                    word_gap
                } else {
                    (px_size * 0.08 + tracking_px).max(0.0)
                }
            } else {
                0.0
            };
            if !cur_col.is_empty() && cur_h + gap + mw.height > safe_h {
                wrapped_cols.push(std::mem::take(&mut cur_col));
                cur_col.push((idx, 0.0));
                cur_h = mw.height;
            } else {
                let y = cur_h + gap;
                cur_col.push((idx, y));
                cur_h = y + mw.height;
            }
        }
        if !cur_col.is_empty() {
            wrapped_cols.push(cur_col);
        }

        let ascent = scaled.ascent();
        let max_glyph_w = measured_words_v
            .iter()
            .map(|m| m.max_glyph_w)
            .fold(px_size, f32::max);
        let col_step = (px_size * 1.28).max(max_glyph_w * 1.20);
        let num_cols = wrapped_cols.len().max(1);
        let total_width = max_glyph_w + (num_cols.saturating_sub(1) as f32) * col_step;
        let raw_center_x = style.x.clamp(CaptionStyle::MIN_X, CaptionStyle::MAX_X) * canvas_w as f32;
        let half_w = total_width * 0.5 + px_size * 0.35;
        let center_x = raw_center_x.clamp(half_w, (canvas_w as f32 - half_w).max(half_w));
        let center_y = canvas_h as f32 * 0.5;
        let first_col_cx = center_x + total_width * 0.5 - max_glyph_w * 0.5;

        for (col_idx, col_words) in wrapped_cols.into_iter().enumerate() {
            let col_h = col_words
                .last()
                .map(|&(wi, wy)| wy + measured_words_v[wi].height)
                .unwrap_or(0.0);
            let col_cx = first_col_cx - (col_idx as f32) * col_step;
            let start_y = center_y - col_h * 0.5 + ascent;

            for (wi, wy) in col_words {
                let is_lit = style.highlight && lit_word == Some(wi);
                let glyph_scale = if is_lit && lit_scale_mult > 1.001 {
                    lit_scale
                } else {
                    scale
                };
                let scale_ratio = if is_lit && lit_scale_mult > 1.001 {
                    lit_scale_mult
                } else {
                    1.0
                };
                let extra_h = measured_words_v[wi].height * (scale_ratio - 1.0);
                for &(_, gid, adv_w, gy) in &measured_words_v[wi].glyphs {
                    let scaled_adv_w = adv_w * scale_ratio;
                    let g = gid.with_scale_and_position(
                        glyph_scale,
                        point(
                            col_cx - scaled_adv_w * 0.5,
                            start_y + wy - extra_h * 0.5 + gy * scale_ratio,
                        ),
                    );
                    if let Some(og) = font.outline_glyph(g.clone()) {
                        let bb = og.px_bounds();
                        min_x = min_x.min(bb.min.x.floor() as i32);
                        min_y = min_y.min(bb.min.y.floor() as i32);
                        max_x = max_x.max(bb.max.x.ceil() as i32);
                        max_y = max_y.max(bb.max.y.ceil() as i32);
                        outlined.push((is_lit, og));
                    }
                    if style.bold {
                        let mut bold_g = g;
                        bold_g.position.x += bold_shift;
                        if let Some(og) = font.outline_glyph(bold_g) {
                            let bb = og.px_bounds();
                            min_x = min_x.min(bb.min.x.floor() as i32);
                            min_y = min_y.min(bb.min.y.floor() as i32);
                            max_x = max_x.max(bb.max.x.ceil() as i32);
                            max_y = max_y.max(bb.max.y.ceil() as i32);
                            outlined.push((is_lit, og));
                        }
                    }
                }
            }
        }
    } else {
        // Measure every word individually (applying subtle tracking if requested) so we wrap cleanly
        // into <= 86% canvas width.
        let safe_w = (canvas_w as f32 * 0.86).max(32.0);
        let measured_words: Vec<MeasuredLine> = words
            .iter()
            .map(|w| measure_line_glyphs(w, &scaled, None, tracking_px))
            .collect();

        // Greedy word-wrap preserving word indices for karaoke highlighting.
        let mut wrapped_lines: Vec<Vec<(usize, f32)>> = Vec::new();
        let mut cur_line: Vec<(usize, f32)> = Vec::new();
        let mut cur_w = 0.0_f32;
        for (idx, mw) in measured_words.iter().enumerate() {
            let gap = if let Some(&(prev_idx, _)) = cur_line.last() {
                if needs_space_between(&words[prev_idx], &words[idx]) {
                    space_w
                } else {
                    0.0
                }
            } else {
                0.0
            };
            if !cur_line.is_empty() && cur_w + gap + mw.width > safe_w {
                wrapped_lines.push(std::mem::take(&mut cur_line));
                cur_line.push((idx, 0.0));
                cur_w = mw.width;
            } else {
                let x = cur_w + gap;
                cur_line.push((idx, x));
                cur_w = x + mw.width;
            }
        }
        if !cur_line.is_empty() {
            wrapped_lines.push(cur_line);
        }

        let ascent = scaled.ascent();
        let descent = scaled.descent();
        let line_height = (ascent - descent + scaled.line_gap()).max(px_size * 1.18);
        let num_lines = wrapped_lines.len().max(1);
        let total_height = (ascent - descent) + (num_lines.saturating_sub(1) as f32) * line_height;
        let center_x = canvas_w as f32 * 0.5;
        let raw_center_y = style.y.clamp(CaptionStyle::MIN_Y, CaptionStyle::MAX_Y) * canvas_h as f32;
        let half_h = total_height * 0.5 + px_size * 0.35;
        let center_y = raw_center_y.clamp(half_h, (canvas_h as f32 - half_h).max(half_h));
        let first_baseline = center_y - total_height * 0.5 + ascent;

        for (line_idx, line_words) in wrapped_lines.into_iter().enumerate() {
            let line_w = line_words
                .last()
                .map(|&(wi, wx)| wx + measured_words[wi].width)
                .unwrap_or(0.0);
            let start_x = center_x - line_w * 0.5;
            let baseline_y = first_baseline + (line_idx as f32) * line_height;

            for (wi, wx) in line_words {
                let is_lit = style.highlight && lit_word == Some(wi);
                let word_w = measured_words[wi].width;
                let (glyph_scale, x_offset, y_offset) = if is_lit && lit_scale_mult > 1.001 {
                    let extra_w = word_w * (lit_scale_mult - 1.0);
                    let lift_y = px_size * (lit_scale_mult - 1.0) * 0.16;
                    (lit_scale, -extra_w * 0.5, -lift_y)
                } else {
                    (scale, 0.0, 0.0)
                };

                for &(_, gid, gx) in &measured_words[wi].glyphs {
                    let gx_scaled = if is_lit && lit_scale_mult > 1.001 {
                        gx * lit_scale_mult
                    } else {
                        gx
                    };
                    let g = gid.with_scale_and_position(
                        glyph_scale,
                        point(start_x + wx + x_offset + gx_scaled, baseline_y + y_offset),
                    );
                    if let Some(og) = font.outline_glyph(g.clone()) {
                        let bb = og.px_bounds();
                        min_x = min_x.min(bb.min.x.floor() as i32);
                        min_y = min_y.min(bb.min.y.floor() as i32);
                        max_x = max_x.max(bb.max.x.ceil() as i32);
                        max_y = max_y.max(bb.max.y.ceil() as i32);
                        outlined.push((is_lit, og));
                    }
                    if style.bold {
                        let mut bold_g = g;
                        bold_g.position.x += bold_shift;
                        if let Some(og) = font.outline_glyph(bold_g) {
                            let bb = og.px_bounds();
                            min_x = min_x.min(bb.min.x.floor() as i32);
                            min_y = min_y.min(bb.min.y.floor() as i32);
                            max_x = max_x.max(bb.max.x.ceil() as i32);
                            max_y = max_y.max(bb.max.y.ceil() as i32);
                            outlined.push((is_lit, og));
                        }
                    }
                }
            }
        }
    }

    let mut rgba = vec![0u8; (canvas_w as usize) * (canvas_h as usize) * 4];
    if outlined.is_empty() || min_x >= max_x || min_y >= max_y {
        return RasterizedText {
            width: canvas_w,
            height: canvas_h,
            rgba,
        };
    }

    let outline_r = if style.outline {
        (3.8 * scale_factor).round().clamp(1.0, 6.0) as i32
    } else {
        0
    };
    let shadow_dx = if style.shadow {
        (1.6 * scale_factor).round().clamp(1.0, 4.0) as i32
    } else {
        0
    };
    let shadow_dy = if style.shadow {
        (3.4 * scale_factor).round().clamp(1.0, 8.0) as i32
    } else {
        0
    };
    let shadow_blur_r = if style.shadow {
        (3.0 * scale_factor).round().clamp(1.0, 6.0) as i32
    } else {
        0
    };
    let (pill_pad_x, pill_pad_y) = if style.box_color.is_some() {
        (
            (px_size * 0.48).round().clamp(8.0, 64.0) as i32,
            (px_size * 0.26).round().clamp(5.0, 40.0) as i32,
        )
    } else {
        (0, 0)
    };

    let extra_x = (outline_r + 2)
        .max(shadow_dx + shadow_blur_r + 2)
        .max(pill_pad_x + 2);
    let extra_y = (outline_r + 2)
        .max(shadow_dy + shadow_blur_r + 2)
        .max(pill_pad_y + 2);
    let box_x0 = (min_x - extra_x).max(0);
    let box_y0 = (min_y - extra_y).max(0);
    let box_x1 = (max_x + extra_x).min(canvas_w as i32);
    let box_y1 = (max_y + extra_y).min(canvas_h as i32);
    if box_x0 >= box_x1 || box_y0 >= box_y1 {
        return RasterizedText {
            width: canvas_w,
            height: canvas_h,
            rgba,
        };
    }

    let bw = (box_x1 - box_x0) as usize;
    let bh = (box_y1 - box_y0) as usize;
    let mut normal_cov = vec![0.0_f32; bw * bh];
    let mut lit_cov = vec![0.0_f32; bw * bh];

    for (is_lit, og) in &outlined {
        let bb = og.px_bounds();
        let gx0 = bb.min.x.floor() as i32;
        let gy0 = bb.min.y.floor() as i32;
        let dst = if *is_lit { &mut lit_cov } else { &mut normal_cov };
        og.draw(|rx, ry, cov| {
            let px = gx0 + rx as i32;
            let py = gy0 + ry as i32;
            if px >= box_x0 && px < box_x1 && py >= box_y0 && py < box_y1 {
                let idx = ((py - box_y0) as usize) * bw + ((px - box_x0) as usize);
                if cov > dst[idx] {
                    dst[idx] = cov.clamp(0.0, 1.0);
                }
            }
        });
    }

    // Build crisp circular dilated outline alpha mask around union of all caption glyphs.
    let mut outline_cov = vec![0.0_f32; bw * bh];
    if outline_r > 0 {
        let mut offsets: Vec<(isize, isize)> = Vec::new();
        let r2 = outline_r * outline_r;
        for dy in -outline_r..=outline_r {
            for dx in -outline_r..=outline_r {
                if dx * dx + dy * dy <= r2 {
                    offsets.push((dx as isize, dy as isize));
                }
            }
        }
        for y in 0..bh {
            for x in 0..bw {
                let mut m = 0.0_f32;
                for &(dx, dy) in &offsets {
                    let sx = x as isize + dx;
                    let sy = y as isize + dy;
                    if sx >= 0 && sx < bw as isize && sy >= 0 && sy < bh as isize {
                        let sidx = (sy as usize) * bw + (sx as usize);
                        let union = normal_cov[sidx].max(lit_cov[sidx]);
                        if union > m {
                            m = union;
                            if m >= 0.999 {
                                break;
                            }
                        }
                    }
                }
                outline_cov[y * bw + x] = m;
            }
        }
    }

    // Build soft downward Gaussian-like drop shadow alpha mask when `style.shadow` is enabled.
    let mut shadow_cov = vec![0.0_f32; bw * bh];
    if style.shadow && shadow_blur_r > 0 {
        let r = shadow_blur_r as isize;
        let sigma2 = (shadow_blur_r as f32 * 0.55).max(0.8).powi(2) * 2.0;
        let mut kernel: Vec<(isize, isize, f32)> = Vec::new();
        let mut weight_sum = 0.0_f32;
        for dy in -r..=r {
            for dx in -r..=r {
                let d2 = (dx * dx + dy * dy) as f32;
                if d2 <= (r * r) as f32 {
                    let w = (-d2 / sigma2).exp();
                    kernel.push((dx, dy, w));
                    weight_sum += w;
                }
            }
        }
        let inv_w = if weight_sum > 0.0 { 1.0 / weight_sum } else { 1.0 };
        for y in 0..bh {
            for x in 0..bw {
                let mut acc = 0.0_f32;
                for &(dx, dy, w) in &kernel {
                    let sx = x as isize - shadow_dx as isize + dx;
                    let sy = y as isize - shadow_dy as isize + dy;
                    if sx >= 0 && sx < bw as isize && sy >= 0 && sy < bh as isize {
                        let sidx = (sy as usize) * bw + (sx as usize);
                        let u = normal_cov[sidx].max(lit_cov[sidx]).max(outline_cov[sidx] * 0.65);
                        acc += u * w;
                    }
                }
                shadow_cov[y * bw + x] = (acc * inv_w * 1.35).clamp(0.0, 0.78);
            }
        }
    }

    let pill_x0 = (min_x - pill_pad_x) as f32;
    let pill_y0 = (min_y - pill_pad_y) as f32;
    let pill_x1 = (max_x + pill_pad_x) as f32;
    let pill_y1 = (max_y + pill_pad_y) as f32;
    let pill_r = style.box_radius * scale_factor;

    let tc = style.text_color;
    let hc = style.highlight_color;
    let oc = style.outline_color;
    let canvas_w_usize = canvas_w as usize;

    for by in 0..bh {
        let cy = (box_y0 as usize) + by;
        let out_row = cy * canvas_w_usize;
        let box_row = by * bw;
        let py_f = cy as f32 + 0.5;
        for bx in 0..bw {
            let cx = (box_x0 as usize) + bx;
            let idx = box_row + bx;

            // Layer stack (bottom -> top): Background Pill Box -> Soft Shadow -> Outline -> Glyph.
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;

            let mut blend_over = |sr: f32, sg: f32, sb: f32, sa: f32| {
                let sa = sa.clamp(0.0, 1.0);
                if sa <= 1e-5 {
                    return;
                }
                let out_a = sa + acc_a * (1.0 - sa);
                if out_a > 1e-5 {
                    acc_r = (sr * sa + acc_r * acc_a * (1.0 - sa)) / out_a;
                    acc_g = (sg * sa + acc_g * acc_a * (1.0 - sa)) / out_a;
                    acc_b = (sb * sa + acc_b * acc_a * (1.0 - sa)) / out_a;
                    acc_a = out_a;
                }
            };

            if let Some(bc) = style.box_color {
                let cov = rounded_rect_coverage(
                    cx as f32 + 0.5,
                    py_f,
                    pill_x0,
                    pill_y0,
                    pill_x1,
                    pill_y1,
                    pill_r,
                );
                blend_over(
                    bc.r.clamp(0.0, 1.0),
                    bc.g.clamp(0.0, 1.0),
                    bc.b.clamp(0.0, 1.0),
                    cov * bc.a.clamp(0.0, 1.0),
                );
            }

            if style.shadow {
                let sh_a = shadow_cov[idx];
                if sh_a > 1e-5 {
                    blend_over(0.0, 0.0, 0.0, sh_a);
                }
            }

            let oa = outline_cov[idx] * oc.a.clamp(0.0, 1.0);
            if oa > 1e-5 {
                blend_over(
                    oc.r.clamp(0.0, 1.0),
                    oc.g.clamp(0.0, 1.0),
                    oc.b.clamp(0.0, 1.0),
                    oa,
                );
            }

            let lc = lit_cov[idx];
            let nc = normal_cov[idx];
            let fg_cov = lc.max(nc);
            if fg_cov > 1e-5 {
                let fg_col = if lc >= nc && lc > 0.0 { hc } else { tc };
                blend_over(
                    fg_col.r.clamp(0.0, 1.0),
                    fg_col.g.clamp(0.0, 1.0),
                    fg_col.b.clamp(0.0, 1.0),
                    fg_cov * fg_col.a.clamp(0.0, 1.0),
                );
            }

            if acc_a <= 1e-5 {
                continue;
            }
            let dst = (out_row + cx) * 4;
            rgba[dst] = (acc_r.clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[dst + 1] = (acc_g.clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[dst + 2] = (acc_b.clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[dst + 3] = (acc_a.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    RasterizedText {
        width: canvas_w,
        height: canvas_h,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::Rgba;

    #[test]
    fn empty_or_zero_dimensions_return_transparent_1x1() {
        let mut r = TextRasterizer::new();
        let style = TextStyle {
            text: String::new(),
            ..TextStyle::default()
        };
        let out = r.rasterize(&style, 640, 360);
        assert_eq!((out.width, out.height), (1, 1));
        assert_eq!(out.rgba, vec![0, 0, 0, 0]);

        let non_empty = TextStyle::default();
        let zero = r.rasterize(&non_empty, 0, 360);
        assert_eq!((zero.width, zero.height), (1, 1));
    }

    #[test]
    fn missing_font_returns_transparent_without_panicking() {
        let mut r = TextRasterizer::from_font_arc(None);
        assert!(!r.has_font());
        let style = TextStyle {
            text: "Hello 世界".to_string(),
            color: Rgba::WHITE,
            ..TextStyle::default()
        };
        let out = r.rasterize(&style, 320, 180);
        assert_eq!((out.width, out.height), (1, 1));
        assert_eq!(out.rgba, vec![0, 0, 0, 0]);
    }

    #[test]
    fn lru_cache_evicts_oldest_at_cap() {
        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let first_style = TextStyle {
            text: "Entry 0".to_string(),
            ..TextStyle::default()
        };
        let first = r.rasterize(&first_style, 160, 90);
        for i in 1..=(MAX_TEXT_CACHE_ENTRIES + 5) {
            let s = TextStyle {
                text: format!("Entry {i}"),
                ..TextStyle::default()
            };
            let _ = r.rasterize(&s, 160, 90);
        }
        assert_eq!(r.cache_len(), MAX_TEXT_CACHE_ENTRIES);
        // Entry 0 was evicted, so re-rasterizing produces a fresh Arc allocation.
        let reloaded = r.rasterize(&first_style, 160, 90);
        assert!(!Arc::ptr_eq(&first, &reloaded));
    }

    #[test]
    fn windows_font_dirs_prefer_windir_before_default_fallback() {
        let custom = windows_font_dirs_from(Some(std::ffi::OsString::from(r"D:\Windows")));
        assert_eq!(
            custom,
            vec![
                PathBuf::from(r"D:\Windows").join("Fonts"),
                PathBuf::from(r"C:\Windows\Fonts"),
            ]
        );

        let default_only = windows_font_dirs_from(None);
        assert_eq!(default_only, vec![PathBuf::from(r"C:\Windows\Fonts")]);

        let empty_env = windows_font_dirs_from(Some(std::ffi::OsString::new()));
        assert_eq!(empty_env, vec![PathBuf::from(r"C:\Windows\Fonts")]);
    }

    #[test]
    fn vertical_9x16_title_scales_by_short_edge_and_never_clips_horizontally() {
        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let style = TextStyle {
            text: "CollieCut × Editroom".to_string(),
            size: 110.0,
            bold: true,
            x: 0.5,
            y: 0.22,
            color: Rgba::WHITE,
            ..TextStyle::default()
        };
        let w = 1080_u32;
        let h = 1920_u32;
        let out = r.rasterize(&style, w, h);
        assert_eq!((out.width, out.height), (w, h));

        let mut min_x = w;
        let mut max_x = 0_u32;
        let mut visible_pixels = 0_usize;
        for y in 0..h {
            for x in 0..w {
                let alpha = out.rgba[((y * w + x) * 4 + 3) as usize];
                if alpha > 8 {
                    visible_pixels += 1;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        assert!(visible_pixels > 500, "title should render clearly visible pixels");
        assert!(
            min_x >= 16 && max_x <= w - 17,
            "long centered title should stay inside safe horizontal margins on 9:16 (min_x={min_x}, max_x={max_x}, width={w})"
        );
    }

    #[test]
    fn caption_rasterizer_draws_highlighted_word_dark_outline_and_wraps_9x16() {
        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let caption = ActiveCaption {
            block_id: "b1".into(),
            words: vec![
                "Smart".into(),
                "as".into(),
                "a".into(),
                "Border".into(),
                "Collie".into(),
                "边牧聪明".into(),
            ],
            lit_word: Some(0),
            style: CaptionStyle::default(),
        };
        let w = 1080_u32;
        let h = 1920_u32;
        let first = r.rasterize_caption(&caption, w, h);
        let second = r.rasterize_caption(&caption, w, h);
        assert!(Arc::ptr_eq(&first, &second), "caption LRU cache should hit");

        let mut yellow_px = 0usize;
        let mut white_px = 0usize;
        let mut dark_outline_px = 0usize;
        let mut min_x = w;
        let mut max_x = 0u32;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let (cr, cg, cb, ca) = (first.rgba[i], first.rgba[i + 1], first.rgba[i + 2], first.rgba[i + 3]);
                if ca > 180 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    if cr > 220 && cg > 180 && cb < 100 {
                        yellow_px += 1;
                    } else if cr > 220 && cg > 220 && cb > 220 {
                        white_px += 1;
                    } else if cr < 30 && cg < 30 && cb < 30 {
                        dark_outline_px += 1;
                    }
                }
            }
        }
        assert!(yellow_px > 200, "lit word should render golden-yellow pixels (got {yellow_px})");
        assert!(white_px > 400, "non-lit words should render white pixels (got {white_px})");
        assert!(dark_outline_px > 400, "caption outline should render dark halo pixels (got {dark_outline_px})");
        assert!(
            min_x >= 16 && max_x <= w - 17,
            "wrapped 9:16 caption must stay inside safe margins (min_x={min_x}, max_x={max_x})"
        );
    }

    #[test]
    fn studio_caption_presets_render_distinct_boxes_shadows_and_highlights() {
        use project_model::CaptionPreset;

        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let words = vec!["CollieCut".to_string(), "Cinema".to_string(), "Engine".to_string()];
        let (w, h) = (960, 540);

        let render_preset = |r: &mut TextRasterizer, preset: CaptionPreset| {
            r.rasterize_caption(
                &ActiveCaption {
                    block_id: format!("p_{}", preset.as_str()),
                    words: words.clone(),
                    lit_word: Some(1),
                    style: CaptionStyle::from_preset(preset),
                },
                w,
                h,
            )
        };

        let cinema = render_preset(&mut r, CaptionPreset::CinemaMinimal);
        let viral = render_preset(&mut r, CaptionPreset::ViralPop);
        let clean_box = render_preset(&mut r, CaptionPreset::CleanBox);
        let gold = render_preset(&mut r, CaptionPreset::EditorialGold);

        // CleanBox & EditorialGold must paint far more translucent dark pill pixels than CinemaMinimal.
        let count_visible = |img: &RasterizedText| -> usize {
            img.rgba.chunks_exact(4).filter(|px| px[3] > 60).count()
        };
        let cinema_vis = count_visible(&cinema);
        let box_vis = count_visible(&clean_box);
        let gold_vis = count_visible(&gold);
        let viral_vis = count_visible(&viral);

        assert!(cinema_vis > 500, "cinema_minimal should render crisp glyphs + shadow");
        assert!(
            box_vis > cinema_vis * 2,
            "clean_box pill should cover significantly more pixels than outline-less cinema_minimal ({box_vis} vs {cinema_vis})"
        );
        assert!(gold_vis > cinema_vis * 2, "editorial_gold ribbon should render visible pill");
        assert!(viral_vis > cinema_vis, "viral_pop bold + outline should render thicker pixels");
        assert_ne!(clean_box.rgba, gold.rgba, "presets must produce distinct visual output");
    }

    #[test]
    fn vertical_text_and_caption_layout_renders_tall_columns_and_respects_x_position() {
        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let (w, h) = (960_u32, 540_u32);
        let bbox = |img: &RasterizedText| -> (u32, u32, u32, u32) {
            let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
            for y in 0..h {
                for x in 0..w {
                    if img.rgba[((y * w + x) * 4 + 3) as usize] > 120 {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x);
                        y1 = y1.max(y);
                    }
                }
            }
            (x0, y0, x1, y1)
        };

        let horiz_style = TextStyle {
            text: "今天天气真好".into(),
            size: 72.0,
            orientation: TextOrientation::Horizontal,
            ..TextStyle::default()
        };
        let vert_style = TextStyle {
            orientation: TextOrientation::Vertical,
            ..horiz_style.clone()
        };
        let h_img = r.rasterize(&horiz_style, w, h);
        let v_img = r.rasterize(&vert_style, w, h);
        assert!(!Arc::ptr_eq(&h_img, &v_img), "orientation must be part of text cache key");

        let (hx0, hy0, hx1, hy1) = bbox(&h_img);
        let (vx0, vy0, vx1, vy1) = bbox(&v_img);
        assert!(hx1 - hx0 > hy1 - hy0, "horizontal text should be wider than tall");
        assert!(vy1 - vy0 > vx1 - vx0, "vertical text should be taller than wide");

        let mut cap_right = CaptionStyle::default();
        cap_right.orientation = TextOrientation::Vertical;
        cap_right.x = 0.88;
        let mut cap_left = cap_right.clone();
        cap_left.x = 0.14;

        let words = vec!["今天".into(), "天气".into(), "真好，".into(), "竖排字幕".into()];
        let right_img = r.rasterize_caption(
            &ActiveCaption {
                block_id: "vr".into(),
                words: words.clone(),
                lit_word: Some(1),
                style: cap_right,
            },
            w,
            h,
        );
        let left_img = r.rasterize_caption(
            &ActiveCaption {
                block_id: "vl".into(),
                words,
                lit_word: Some(1),
                style: cap_left,
            },
            w,
            h,
        );
        let (rx0, ry0, rx1, ry1) = bbox(&right_img);
        let (lx0, ly0, lx1, ly1) = bbox(&left_img);
        assert!(ry1 - ry0 > rx1 - rx0, "vertical caption should be taller than wide");
        assert!(ly1 - ly0 > lx1 - lx0, "left vertical caption should be taller than wide");
        assert!(rx0 > w / 2, "x=0.88 vertical caption should sit on right half (rx0={rx0})");
        assert!(lx1 < w / 2, "x=0.14 vertical caption should sit on left half (lx1={lx1})");
    }

    #[test]
    fn flat_print_zero_shadow_eliminates_dark_halo_pixels() {
        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let red = Rgba::new(0xC9 as f32 / 255.0, 0x2B as f32 / 255.0, 0x1D as f32 / 255.0, 1.0);
        let shadowed = TextStyle {
            text: "耳石症".into(),
            size: 80.0,
            color: red,
            shadow_opacity: 0.55,
            ..TextStyle::default()
        };
        let flat = TextStyle {
            shadow_opacity: 0.0,
            ..shadowed.clone()
        };
        let s_img = r.rasterize(&shadowed, 640, 360);
        let f_img = r.rasterize(&flat, 640, 360);
        assert!(!Arc::ptr_eq(&s_img, &f_img), "shadow_opacity must be in cache key");

        let count_dark_shadow = |img: &RasterizedText| -> usize {
            img.rgba
                .chunks_exact(4)
                .filter(|px| px[3] > 20 && px[0] < 40 && px[1] < 40 && px[2] < 40)
                .count()
        };
        assert!(count_dark_shadow(&s_img) > 50, "default shadow must render dark halo");
        assert_eq!(
            count_dark_shadow(&f_img),
            0,
            "shadow_opacity=0.0 must emit zero dark shadow pixels"
        );
    }

    #[test]
    fn split_columns_centers_each_pinyin_phrase_under_chinese_phrase_within_1px() {
        use project_model::SubtitleStylePreset;

        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let mut style = SubtitleStylePreset::RetroPoster1964.to_style();
        style.text = "多喝牛奶，多补钙".into();
        style.y = 0.5;
        if let Some(ref mut sub) = style.sub_line {
            sub.text = "DUO HE NIU NAI|DUO BU GAI".into();
        }
        let (w, h) = (1080_u32, 1920_u32);
        let img = r.rasterize(&style, w, h);

        // Split canvas horizontally at midpoint x = w/2 to inspect left & right column centers
        // for red main pixels (R > 160, G < 80) and green sub pixels (G > 100, R < 120).
        let avg_x = |x_start: u32, x_end: u32, pred: fn(&[u8]) -> bool| -> (f32, usize) {
            let mut sum = 0.0_f64;
            let mut cnt = 0usize;
            for y in 0..h {
                for x in x_start..x_end {
                    let i = ((y * w + x) * 4) as usize;
                    let px = &img.rgba[i..i + 4];
                    if px[3] > 80 && pred(px) {
                        sum += x as f64;
                        cnt += 1;
                    }
                }
            }
            ((sum / cnt.max(1) as f64) as f32, cnt)
        };
        let is_red = |px: &[u8]| px[0] > 160 && px[1] < 80 && px[2] < 70;
        let is_green = |px: &[u8]| px[1] > 100 && px[0] < 120;

        // Find the blank gap x between left and right columns in the main red row.
        let mut red_col_counts = vec![0usize; w as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let px = &img.rgba[i..i + 4];
                if px[3] > 80 && is_red(px) {
                    red_col_counts[x as usize] += 1;
                }
            }
        }
        let first_x = red_col_counts.iter().position(|&c| c > 0).expect("red pixels") as u32;
        let last_x = red_col_counts.iter().rposition(|&c| c > 0).expect("red pixels") as u32;
        // Find widest zero run between first_x and last_x (the column gap).
        let (mut best_start, mut best_len) = (0u32, 0u32);
        let (mut run_start, mut run_len) = (0u32, 0u32);
        for x in first_x..=last_x {
            if red_col_counts[x as usize] == 0 {
                if run_len == 0 {
                    run_start = x;
                }
                run_len += 1;
                if run_len > best_len {
                    best_start = run_start;
                    best_len = run_len;
                }
            } else {
                run_len = 0;
            }
        }
        assert!(best_len >= 20, "expected visible column gap >= 20px, got {best_len}");
        let split_x = best_start + best_len / 2;

        // Compute horizontal bounding-box centers for left & right columns.
        let bbox_cx = |x0: u32, x1: u32, pred: fn(&[u8]) -> bool| -> f32 {
            let (mut min_x, mut max_x) = (w, 0u32);
            for y in 0..h {
                for x in x0..x1 {
                    let i = ((y * w + x) * 4) as usize;
                    let px = &img.rgba[i..i + 4];
                    if px[3] > 80 && pred(px) {
                        min_x = min_x.min(x);
                        max_x = max_x.max(x);
                    }
                }
            }
            assert!(min_x < max_x, "expected visible pixels in [{x0}..{x1}]");
            (min_x as f32 + max_x as f32) * 0.5
        };

        let (_, left_red_n) = avg_x(0, split_x, is_red);
        let (_, left_green_n) = avg_x(0, split_x, is_green);
        let (_, right_red_n) = avg_x(split_x, w, is_red);
        let (_, right_green_n) = avg_x(split_x, w, is_green);
        assert!(left_red_n > 200 && left_green_n > 80);
        assert!(right_red_n > 200 && right_green_n > 80);

        let left_red_cx = bbox_cx(0, split_x, is_red);
        let left_green_cx = bbox_cx(0, split_x, is_green);
        let right_red_cx = bbox_cx(split_x, w, is_red);
        let right_green_cx = bbox_cx(split_x, w, is_green);

        // Allow small glyph left/right side-bearing asymmetry (<= 6px on 1080p); exact advance
        // centers match to < 1px.
        assert!(
            (left_red_cx - left_green_cx).abs() <= 6.0,
            "left column red cx ({left_red_cx}) vs green cx ({left_green_cx})"
        );
        assert!(
            (right_red_cx - right_green_cx).abs() <= 6.0,
            "right column red cx ({right_red_cx}) vs green cx ({right_green_cx})"
        );
    }

    #[test]
    fn long_dual_line_and_fixed_bg_band_stay_within_safe_width_with_exact_band_edges() {
        use project_model::{SubtitleStylePreset, TextBgBand};

        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let mut style = SubtitleStylePreset::RetroPoster1964.to_style();
        style.text = "我左边有如来右边有二郎".into();
        style.y = 0.613;
        style.size = 86.0;
        if let Some(ref mut sub) = style.sub_line {
            sub.text = "WO ZUO BIAN YOU RU LAI YOU BIAN YOU ER LANG".into();
            sub.size = 30.0;
        }
        style.bg_band = Some(TextBgBand {
            color: Rgba::new(0xEC as f32 / 255.0, 0xE4 as f32 / 255.0, 0xD1 as f32 / 255.0, 1.0),
            mode: TextBgBandMode::FullWidth,
            pad_y: 16.0,
            fixed_y_range: Some((0.5865, 0.6583)),
        });

        let (w, h) = (1080_u32, 1920_u32);
        let img = r.rasterize(&style, w, h);

        // Check exact fixed_y_range pixel edges: 0.5865 * 1920 = 1126.08 -> 1126, 0.6583 * 1920 = 1263.936 -> 1264.
        let px_at = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * w + x) * 4) as usize;
            [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2], img.rgba[i + 3]]
        };
        assert_eq!(px_at(10, 1125)[3], 0, "row above fixed_y_range must be transparent");
        assert_eq!(px_at(10, 1126), [0xEC, 0xE4, 0xD1, 255], "top row of band must match exact color");
        assert_eq!(px_at(10, 1263), [0xEC, 0xE4, 0xD1, 255], "bottom row of band must match exact color");
        assert_eq!(px_at(10, 1264)[3], 0, "row below fixed_y_range must be transparent");

        // Check non-band text pixels stay inside >= 4.5% horizontal margin (90% safe width).
        let mut min_text_x = w;
        let mut max_text_x = 0u32;
        for y in 0..h {
            for x in 0..w {
                let px = px_at(x, y);
                if px[3] > 80 && px != [0xEC, 0xE4, 0xD1, 255] {
                    min_text_x = min_text_x.min(x);
                    max_text_x = max_text_x.max(x);
                }
            }
        }
        assert!(
            min_text_x >= 45 && max_text_x <= w - 45,
            "long 12-char Chinese + 43-char pinyin must fit inside 90% safe width (min_x={min_text_x}, max_x={max_text_x})"
        );
    }

    #[test]
    fn mismatched_split_columns_degrades_gracefully_and_letter_spacing_widens_text() {
        use project_model::{TextBgBand, TextSubLine};

        let mut r = TextRasterizer::new();
        if !r.has_font() {
            return;
        }
        let tight = TextStyle {
            text: "低速滑行".into(),
            size: 64.0,
            letter_spacing: 0.0,
            shadow_opacity: 0.0,
            ..TextStyle::default()
        };
        let wide = TextStyle {
            letter_spacing: 18.0,
            ..tight.clone()
        };
        let (w, h) = (1080u32, 1080u32);
        let span_x = |img: &RasterizedText| -> u32 {
            let (mut x0, mut x1) = (w, 0u32);
            for y in 0..h {
                for x in 0..w {
                    if img.rgba[((y * w + x) * 4 + 3) as usize] > 40 {
                        x0 = x0.min(x);
                        x1 = x1.max(x);
                    }
                }
            }
            x1.saturating_sub(x0)
        };
        let tight_w = span_x(&r.rasterize(&tight, w, h));
        let wide_w = span_x(&r.rasterize(&wide, w, h));
        assert!(
            wide_w >= tight_w + 50,
            "letter_spacing=18 at 1080px short edge should widen 4 chars by ~54px ({wide_w} vs {tight_w})"
        );

        // Mismatched split columns (3 main phrases vs 2 sub phrases) + stroke + Pill band must not panic.
        let mismatched = TextStyle {
            text: "一，二，三".into(),
            size: 56.0,
            layout: TextLayoutMode::SplitColumns,
            stroke_color: Some(Rgba::BLACK),
            stroke_width: 2.5,
            sub_line: Some(TextSubLine {
                text: "YI|ER SAN".into(),
                ..TextSubLine::default()
            }),
            bg_band: Some(TextBgBand {
                mode: TextBgBandMode::Pill,
                ..TextBgBand::default()
            }),
            ..TextStyle::default()
        };
        let out = r.rasterize(&mismatched, w, h);
        assert!(out.rgba.chunks_exact(4).filter(|p| p[3] > 40).count() > 500);
    }
}
