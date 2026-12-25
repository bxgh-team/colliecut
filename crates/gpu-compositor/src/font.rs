//! Runtime OS CJK/Latin font discovery and CPU `ab_glyph` text rasterization with LRU caching.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use ab_glyph::{Font, FontArc, FontVec, GlyphId, PxScale, ScaleFont, point};
use project_model::{ActiveCaption, CaptionStyle, TextOrientation, TextStyle, needs_space_between};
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

/// Discovers a system font matching `family_hint` (or falls back to [`find_system_cjk_font_bytes`]).
pub fn find_system_font_bytes(family_hint: &str) -> Option<(Vec<u8>, u32)> {
    let trimmed = family_hint.trim();
    if !trimmed.is_empty() {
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
struct TextCacheKey {
    text: String,
    font_name: String,
    bold: bool,
    orientation: TextOrientation,
    size_bits: u32,
    color_bits: [u32; 4],
    x_bits: u32,
    y_bits: u32,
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

    /// Rasterizes `style` onto a `(canvas_w, canvas_h)` sRGB RGBA8 buffer (with soft drop shadow).
    ///
    /// Empty/whitespace text, zero dimensions, or missing fonts return a transparent 1×1 bitmap
    /// without panicking. Identical inputs return an `Arc`-shared cached bitmap.
    pub fn rasterize(
        &mut self,
        style: &TextStyle,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Arc<RasterizedText> {
        if canvas_w == 0 || canvas_h == 0 || style.text.trim().is_empty() {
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
        let fallback_font = self.default_font.as_ref();

        let rendered = Arc::new(rasterize_with_fonts(
            &primary_font,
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

struct PositionedGlyph {
    use_fallback: bool,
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
) -> MeasuredLine {
    let mut cursor_x = 0.0_f32;
    let mut prev_primary: Option<GlyphId> = None;
    let mut prev_fallback: Option<GlyphId> = None;
    let mut line_glyphs: Vec<(bool, GlyphId, f32)> = Vec::with_capacity(line.len());

    for ch in line.chars() {
        if ch == '\r' {
            continue;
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
        width: cursor_x,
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

    let lines: Vec<&str> = style.text.split('\n').collect();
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

    let (effective_scale_factor, placed) = if style.orientation == TextOrientation::Vertical {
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
                        0.0,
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

        let scale = PxScale::from(px_size);
        let p_scaled = primary.as_scaled(scale);
        let f_scaled = fallback.map(|f| f.as_scaled(scale));
        if (px_size - initial_px_size).abs() > f32::EPSILON {
            cols = lines
                .iter()
                .map(|col| {
                    measure_vertical_column_glyphs(col, &p_scaled, f_scaled.as_ref(), px_size, 0.0)
                })
                .collect();
        }

        let eff = base_scale_factor * (px_size / initial_px_size).min(1.0);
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
                    use_fallback,
                    glyph: gid.with_scale_and_position(
                        scale,
                        point(col_cx - adv_w * 0.5, top_y + y_off),
                    ),
                });
            }
        }
        (eff, placed)
    } else {
        let initial_scale = PxScale::from(initial_px_size);
        let mut measured: Vec<MeasuredLine> = {
            let p_init = primary.as_scaled(initial_scale);
            let f_init = fallback.map(|f| f.as_scaled(initial_scale));
            lines
                .iter()
                .map(|line| measure_line_glyphs(line, &p_init, f_init.as_ref()))
                .collect()
        };

        // Guard against long horizontal titles overflowing narrow vertical/square frames:
        // shrink proportionally into a 90% title-safe width (5% margin on each side).
        let safe_max_width = (canvas_w as f32 * 0.90).max(1.0);
        let max_line_width = measured
            .iter()
            .map(|line| line.width)
            .fold(0.0_f32, f32::max);
        let px_size = if max_line_width > safe_max_width {
            (initial_px_size * (safe_max_width / max_line_width)).max(4.0)
        } else {
            initial_px_size
        };

        let scale = PxScale::from(px_size);
        let p_scaled = primary.as_scaled(scale);
        let f_scaled = fallback.map(|f| f.as_scaled(scale));
        if (px_size - initial_px_size).abs() > f32::EPSILON {
            measured = lines
                .iter()
                .map(|line| measure_line_glyphs(line, &p_scaled, f_scaled.as_ref()))
                .collect();
        }

        let eff = base_scale_factor * (px_size / initial_px_size).min(1.0);
        let ascent = p_scaled.ascent();
        let descent = p_scaled.descent();
        let line_height = (ascent - descent + p_scaled.line_gap()).max(px_size * 1.15);

        let num_lines = lines.len().max(1);
        let total_height =
            (ascent - descent) + (num_lines.saturating_sub(1) as f32) * line_height;
        let first_baseline = center_y - total_height * 0.5 + ascent;

        let mut placed: Vec<PositionedGlyph> = Vec::new();
        for (line_idx, line) in measured.into_iter().enumerate() {
            let start_x = center_x - line.width * 0.5;
            let baseline_y = first_baseline + (line_idx as f32) * line_height;
            for (use_fallback, gid, x_off) in line.glyphs {
                placed.push(PositionedGlyph {
                    use_fallback,
                    glyph: gid.with_scale_and_position(scale, point(start_x + x_off, baseline_y)),
                });
            }
        }
        (eff, placed)
    };

    let bold_shift = if style.bold {
        (0.75 * effective_scale_factor).clamp(0.5, 2.0)
    } else {
        0.0
    };
    let shadow_dx = (2.0 * effective_scale_factor).round().max(1.0) as i32;
    let shadow_dy = (2.0 * effective_scale_factor).round().max(1.0) as i32;

    // Outline all glyphs once and compute a tight pixel bounding box on the canvas.
    let mut outlined = Vec::with_capacity(placed.len() * if style.bold { 2 } else { 1 });
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for pg in placed {
        let font_ref: &FontArc = if pg.use_fallback {
            fallback.unwrap_or(primary)
        } else {
            primary
        };
        if let Some(og) = font_ref.outline_glyph(pg.glyph.clone()) {
            let bb = og.px_bounds();
            min_x = min_x.min(bb.min.x.floor() as i32);
            min_y = min_y.min(bb.min.y.floor() as i32);
            max_x = max_x.max(bb.max.x.ceil() as i32);
            max_y = max_y.max(bb.max.y.ceil() as i32);
            outlined.push(og);
        }
        if bold_shift > 0.0 {
            let mut shifted = pg.glyph;
            shifted.position.x += bold_shift;
            if let Some(og) = font_ref.outline_glyph(shifted) {
                let bb = og.px_bounds();
                min_x = min_x.min(bb.min.x.floor() as i32);
                min_y = min_y.min(bb.min.y.floor() as i32);
                max_x = max_x.max(bb.max.x.ceil() as i32);
                max_y = max_y.max(bb.max.y.ceil() as i32);
                outlined.push(og);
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

    // Pad bounding box for drop shadow + 1px soft blur kernel, clamped to canvas.
    let pad_left = 2;
    let pad_top = 2;
    let pad_right = shadow_dx + 2;
    let pad_bottom = shadow_dy + 2;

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
    let mut fg_cov = vec![0.0_f32; bw * bh];

    for og in &outlined {
        let bb = og.px_bounds();
        let gx0 = bb.min.x.floor() as i32;
        let gy0 = bb.min.y.floor() as i32;
        og.draw(|rx, ry, cov| {
            let px = gx0 + rx as i32;
            let py = gy0 + ry as i32;
            if px >= box_x0 && px < box_x1 && py >= box_y0 && py < box_y1 {
                let idx = ((py - box_y0) as usize) * bw + ((px - box_x0) as usize);
                if cov > fg_cov[idx] {
                    fg_cov[idx] = cov.clamp(0.0, 1.0);
                }
            }
        });
    }

    // Soft 3x3 blurred drop shadow shifted by (shadow_dx, shadow_dy).
    let mut shadow_cov = vec![0.0_f32; bw * bh];
    let sdx = shadow_dx as isize;
    let sdy = shadow_dy as isize;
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
                    acc += fg_cov[row + sx as usize] * weight;
                }
            }
            shadow_cov[y * bw + x] = (acc / 16.0).clamp(0.0, 1.0);
        }
    }

    let fg_r = style.color.r.clamp(0.0, 1.0);
    let fg_g = style.color.g.clamp(0.0, 1.0);
    let fg_b = style.color.b.clamp(0.0, 1.0);
    let fg_alpha = style.color.a.clamp(0.0, 1.0);
    let shadow_alpha = 0.55 * fg_alpha;

    let canvas_w_usize = canvas_w as usize;
    for by in 0..bh {
        let cy = (box_y0 as usize) + by;
        let out_row = cy * canvas_w_usize;
        let box_row = by * bw;
        for bx in 0..bw {
            let idx = box_row + bx;
            let sa = (fg_cov[idx] * fg_alpha).clamp(0.0, 1.0);
            let da = (shadow_cov[idx] * shadow_alpha).clamp(0.0, 1.0);
            let out_a = sa + da * (1.0 - sa);
            if out_a <= 1e-5 {
                continue;
            }
            // Drop shadow RGB is (0, 0, 0), so premultiplied output RGB is simply fg_rgb * sa.
            let factor = sa / out_a;
            let r = (fg_r * factor).clamp(0.0, 1.0);
            let g = (fg_g * factor).clamp(0.0, 1.0);
            let b = (fg_b * factor).clamp(0.0, 1.0);

            let cx = (box_x0 as usize) + bx;
            let dst = (out_row + cx) * 4;
            rgba[dst] = (r * 255.0).round() as u8;
            rgba[dst + 1] = (g * 255.0).round() as u8;
            rgba[dst + 2] = (b * 255.0).round() as u8;
            rgba[dst + 3] = (out_a * 255.0).round() as u8;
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
            .map(|w| {
                let mut m = measure_line_glyphs(w, &scaled, None);
                if tracking_px.abs() > 1e-4 && m.glyphs.len() > 1 {
                    for (gi, g) in m.glyphs.iter_mut().enumerate() {
                        g.2 += (gi as f32) * tracking_px;
                    }
                    m.width += ((m.glyphs.len() - 1) as f32) * tracking_px;
                }
                m
            })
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
}
