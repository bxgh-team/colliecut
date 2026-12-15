use std::sync::{Arc, OnceLock};

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Style, Visuals};
use gpu_compositor::find_system_cjk_font_bytes;

pub const BG_APP: Color32 = Color32::from_rgb(0x11, 0x11, 0x13);
pub const BG_PANEL: Color32 = Color32::from_rgb(0x16, 0x16, 0x19);
pub const BG_SURFACE: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x23);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(0x26, 0x26, 0x2C);
pub const BORDER: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x30);
pub const ACCENT: Color32 = Color32::from_rgb(0xF2, 0x5C, 0x3B);
pub const MAGIC_ACCENT: Color32 = Color32::from_rgb(0x9B, 0x5D, 0xF7);
pub const SPECULAR_TOP: Color32 = Color32::from_rgba_premultiplied(16, 16, 16, 16);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xED, 0xED, 0xEA);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x8E, 0x8E, 0x93);

pub const CLIP_VIDEO: Color32 = Color32::from_rgb(0x2A, 0x34, 0x42);
pub const CLIP_AUDIO: Color32 = Color32::from_rgb(0x23, 0x3B, 0x34);
pub const CLIP_TEXT: Color32 = Color32::from_rgb(0x3D, 0x2D, 0x48);
pub const CLIP_SOLID: Color32 = Color32::from_rgb(0x38, 0x32, 0x2A);

pub const CORNER_RADIUS: f32 = 4.0;

/// Builds `egui::FontDefinitions` with an optional runtime-discovered OS CJK+Latin font registered
/// under `"system_cjk"`.
///
/// `"system_cjk"` is inserted as the **primary** font for `FontFamily::Proportional` so mixed CJK
/// and Latin labels (e.g. `"剃刀 (B)"`, `"吸附 (N)"`) share one unified baseline and vertical
/// metric set rather than mixing mismatched `Ubuntu-Light` + CJK fallback baselines. Built-in
/// symbol/emoji fonts remain behind it as fallbacks. For `FontFamily::Monospace`, `"Hack"` stays
/// primary to preserve tabular fixed-width timecodes.
pub fn build_font_definitions(cjk_font: Option<(Vec<u8>, u32)>) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    if let Some((bytes, index)) = cjk_font {
        let mut data = FontData::from_owned(bytes);
        data.index = index;
        fonts
            .font_data
            .insert("system_cjk".to_owned(), Arc::new(data));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "system_cjk".to_owned());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("system_cjk".to_owned());
    }
    fonts
}

/// Builds the Editroom-inspired dark minimalist `egui::Visuals`.
pub fn build_dark_visuals() -> Visuals {
    let mut visuals = Visuals::dark();
    let rounding = CornerRadius::same(CORNER_RADIUS as u8);
    let hairline = Stroke::new(1.0, BORDER);

    visuals.dark_mode = true;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.panel_fill = BG_PANEL;
    visuals.window_fill = BG_SURFACE;
    visuals.faint_bg_color = BG_APP;
    visuals.extreme_bg_color = BG_APP;
    visuals.code_bg_color = BG_SURFACE;
    visuals.window_corner_radius = rounding;
    visuals.window_stroke = hairline;
    visuals.menu_corner_radius = rounding;

    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, TEXT_PRIMARY);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_APP;
    visuals.widgets.noninteractive.bg_stroke = hairline;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_MUTED);
    visuals.widgets.noninteractive.corner_radius = rounding;

    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = hairline;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = rounding;

    visuals.widgets.hovered.bg_fill = BG_ELEVATED;
    visuals.widgets.hovered.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, TEXT_MUTED);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = rounding;

    visuals.widgets.active.bg_fill = BG_ELEVATED;
    visuals.widgets.active.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = rounding;

    visuals.widgets.open.bg_fill = BG_ELEVATED;
    visuals.widgets.open.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.open.bg_stroke = hairline;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = rounding;

    visuals.slider_trailing_fill = true;
    visuals
}

/// Embedded 128x128 PNG bytes for CollieCut's Border Collie app icon.
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/colliecut-icon-128.png");
const BRAND_ICON_CACHE_ID: &str = "colliecut_brand_icon_texture";

/// Decodes the embedded CollieCut application icon for native window / Dock / taskbar display.
pub fn load_app_icon() -> Option<egui::IconData> {
    let decoded = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (width, height) = decoded.dimensions();
    Some(egui::IconData {
        rgba: decoded.into_raw(),
        width,
        height,
    })
}

fn decoded_brand_icon_image() -> Option<&'static egui::ColorImage> {
    static DECODED: OnceLock<Option<egui::ColorImage>> = OnceLock::new();
    DECODED
        .get_or_init(|| {
            let decoded = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
            let (width, height) = decoded.dimensions();
            Some(egui::ColorImage::from_rgba_unmultiplied(
                [width as usize, height as usize],
                decoded.as_raw(),
            ))
        })
        .as_ref()
}

/// Lazily decodes `APP_ICON_PNG` once and caches the uploaded `egui::TextureHandle` on `ctx`
/// so UI panels never re-decode PNG bytes or re-upload GPU textures per frame.
pub fn ensure_brand_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let cache_id = egui::Id::new(BRAND_ICON_CACHE_ID);
    if let Some(existing) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(cache_id)) {
        return Some(existing);
    }

    let color_image = decoded_brand_icon_image()?.clone();
    let handle = ctx.load_texture(
        BRAND_ICON_CACHE_ID,
        color_image,
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(cache_id, handle.clone()));
    Some(handle)
}

/// Paints a subtle 1px top specular hairline across the top inner edge of `rect` for quiet
/// Editroom-style panel depth.
pub fn paint_top_specular_hairline(painter: &egui::Painter, rect: egui::Rect) {
    if rect.width() <= 2.0 || rect.height() <= 2.0 {
        return;
    }
    let y = rect.min.y + 1.0;
    painter.line_segment(
        [egui::pos2(rect.min.x + 1.0, y), egui::pos2(rect.max.x - 1.0, y)],
        Stroke::new(1.0, SPECULAR_TOP),
    );
}

/// Installs runtime OS CJK fonts and Editroom dark minimalist styling onto `ctx`.
///
/// Explicitly locks `egui::Theme::Dark` and registers the same dark `Style` for both
/// `Theme::Dark` and `Theme::Light` so OS light mode (notably Windows' default Light theme,
/// delivered via `RawInput::system_theme` on Frame 1) can never flip the UI back to egui's
/// default white `Visuals::light()` and turn dark-filled buttons into black-on-black blocks.
pub fn configure_fonts_and_style(ctx: &egui::Context) {
    let fonts = build_font_definitions(find_system_cjk_font_bytes());
    ctx.set_fonts(fonts);

    let mut style = Style {
        visuals: build_dark_visuals(),
        ..Style::default()
    };
    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.window_margin = egui::Margin::same(10);
    style.spacing.interact_size = egui::vec2(36.0, 22.0);
    let style = Arc::new(style);

    ctx.set_theme(egui::Theme::Dark);
    ctx.set_style_of(egui::Theme::Dark, Arc::clone(&style));
    ctx.set_style_of(egui::Theme::Light, style);
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_visuals_use_editroom_palette_and_rounding() {
        let visuals = build_dark_visuals();
        assert!(visuals.dark_mode);
        assert_eq!(visuals.panel_fill, BG_PANEL);
        assert_eq!(visuals.window_fill, BG_SURFACE);
        assert_eq!(visuals.selection.bg_fill, ACCENT);
        assert_eq!(visuals.widgets.noninteractive.bg_fill, BG_PANEL);
        assert_eq!(visuals.widgets.inactive.bg_fill, BG_SURFACE);
        assert_eq!(visuals.widgets.hovered.bg_fill, BG_ELEVATED);
        assert_eq!(
            visuals.widgets.noninteractive.corner_radius,
            egui::CornerRadius::same(4)
        );
    }

    #[test]
    fn font_definitions_register_system_cjk_with_ttc_index() {
        let defs = build_font_definitions(Some((vec![1, 2, 3, 4], 2)));
        let data = defs
            .font_data
            .get("system_cjk")
            .expect("system_cjk font should be registered");
        assert_eq!(data.index, 2);

        let prop = defs
            .families
            .get(&egui::FontFamily::Proportional)
            .expect("Proportional family");
        assert_eq!(prop.first().map(String::as_str), Some("system_cjk"));

        let mono = defs
            .families
            .get(&egui::FontFamily::Monospace)
            .expect("Monospace family");
        assert_eq!(mono.first().map(String::as_str), Some("Hack"));
        assert!(mono.iter().any(|name| name == "system_cjk"));
    }

    #[test]
    fn configure_fonts_and_style_applies_cleanly_to_context() {
        let ctx = egui::Context::default();
        configure_fonts_and_style(&ctx);
        let style = ctx.style();
        assert!(style.visuals.dark_mode);
        assert_eq!(style.visuals.panel_fill, BG_PANEL);
        assert_eq!(style.visuals.selection.bg_fill, ACCENT);
    }

    #[test]
    fn configure_fonts_and_style_stays_dark_under_windows_light_system_theme() {
        let ctx = egui::Context::default();
        // Mirrors CollieCutApp::new(), which runs before the first frame delivers OS system_theme.
        configure_fonts_and_style(&ctx);

        // Frame 1 on Windows (default OS Light mode) delivers system_theme = Some(Theme::Light).
        let raw_input = egui::RawInput {
            system_theme: Some(egui::Theme::Light),
            ..Default::default()
        };
        let mut observed_dark_mode = false;
        let mut observed_window_fill = Color32::TRANSPARENT;
        let mut observed_panel_fill = Color32::TRANSPARENT;
        let mut observed_text_override = None;
        let mut observed_theme = egui::Theme::Light;
        let _ = ctx.run(raw_input, |ctx| {
            observed_theme = ctx.theme();
            let visuals = &ctx.style().visuals;
            observed_dark_mode = visuals.dark_mode;
            observed_window_fill = visuals.window_fill;
            observed_panel_fill = visuals.panel_fill;
            observed_text_override = visuals.override_text_color;
        });

        assert_eq!(observed_theme, egui::Theme::Dark);
        assert!(
            observed_dark_mode,
            "CollieCut must stay in Editroom dark theme even when OS reports Theme::Light"
        );
        assert_eq!(observed_window_fill, BG_SURFACE);
        assert_eq!(observed_panel_fill, BG_PANEL);
        assert_eq!(observed_text_override, Some(TEXT_PRIMARY));

        // Defense in depth: even the Light style slot uses Editroom dark visuals.
        let light_slot = ctx.style_of(egui::Theme::Light);
        assert!(light_slot.visuals.dark_mode);
        assert_eq!(light_slot.visuals.window_fill, BG_SURFACE);
        assert_eq!(light_slot.visuals.override_text_color, Some(TEXT_PRIMARY));
    }

    #[test]
    fn load_app_icon_decodes_128x128_rgba_with_visible_pixels() {
        let icon = load_app_icon().expect("embedded colliecut app icon should decode");
        assert_eq!(icon.width, 128);
        assert_eq!(icon.height, 128);
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);
        assert!(icon.rgba.chunks_exact(4).any(|px| px[3] > 200));
    }

    #[test]
    fn magic_accent_matches_brand_purple_and_brand_icon_texture_is_cached() {
        assert_eq!(MAGIC_ACCENT, Color32::from_rgb(0x9B, 0x5D, 0xF7));
        assert_ne!(MAGIC_ACCENT, ACCENT);

        let ctx = egui::Context::default();
        let first = ensure_brand_icon_texture(&ctx)
            .expect("brand icon texture should decode and upload cleanly");
        assert_eq!(first.size(), [128, 128]);

        let second = ensure_brand_icon_texture(&ctx)
            .expect("cached brand icon texture should be returned on subsequent frames");
        assert_eq!(first.id(), second.id());
        assert_eq!(second.size(), [128, 128]);
    }

    #[test]
    fn mixed_cjk_and_latin_text_align_on_same_vertical_center() {
        let Some(cjk) = find_system_cjk_font_bytes() else {
            return;
        };
        let ctx = egui::Context::default();
        ctx.set_fonts(build_font_definitions(Some(cjk)));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let galley = ctx.fonts(|fonts| {
                fonts.layout_no_wrap(
                    "剃刀 (B) ● 吸附 (N)".to_owned(),
                    egui::FontId::proportional(12.0),
                    Color32::WHITE,
                )
            });

            let row = &galley.rows[0];
            let mut centers: std::collections::HashMap<char, (f32, f32, f32)> =
                std::collections::HashMap::new();
            for g in &row.glyphs {
                if matches!(g.chr, '剃' | 'B' | '(' | '●' | '吸' | 'N') {
                    let top = g.pos.y + g.uv_rect.offset.y;
                    let bottom = top + g.uv_rect.size.y;
                    let center = 0.5 * (top + bottom);
                    centers.insert(g.chr, (top, bottom, center));
                }
            }

            let (_, _, c_cjk) = centers[&'剃'];
            let (_, _, c_lat) = centers[&'B'];
            let (_, _, c_xi) = centers[&'吸'];
            let (_, _, c_n) = centers[&'N'];
            let diff_b = (c_cjk - c_lat).abs();
            let diff_n = (c_xi - c_n).abs();
            assert!(
                diff_b <= 1.25 && diff_n <= 1.25,
                "CJK and Latin vertical centers misaligned! centers={centers:?}, diff_b={diff_b:.2}, diff_n={diff_n:.2}"
            );
        });
    }
}
