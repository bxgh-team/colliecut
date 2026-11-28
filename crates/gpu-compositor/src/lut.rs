//! 3D color LUT baking ported directly from Editroom's `ColorGrade.swift`.

/// Built-in film look identifiers matching Editroom's `BuiltInLook` catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LookId {
    #[default]
    None,
    WarmFilm,
    GoldenHour,
    FilmPrint,
    TealAndOrange,
    Pastel,
    BleachBypass,
    Mono,
    CoolNight,
}

impl LookId {
    /// All look presets in canonical menu order (`None` followed by the 8 Editroom film looks).
    pub const ALL: [LookId; 9] = [
        LookId::None,
        LookId::WarmFilm,
        LookId::GoldenHour,
        LookId::FilmPrint,
        LookId::TealAndOrange,
        LookId::Pastel,
        LookId::BleachBypass,
        LookId::Mono,
        LookId::CoolNight,
    ];

    /// Human-readable display label matching Editroom's menu labels.
    pub const fn display_name(self) -> &'static str {
        match self {
            LookId::None => "None",
            LookId::WarmFilm => "Warm film",
            LookId::GoldenHour => "Golden hour",
            LookId::FilmPrint => "Film print",
            LookId::TealAndOrange => "Teal and orange",
            LookId::Pastel => "Pastel",
            LookId::BleachBypass => "Bleach bypass",
            LookId::Mono => "Mono",
            LookId::CoolNight => "Cool night",
        }
    }

    /// Canonical snake_case identifier matching `project_model::ColorGrade.look`.
    pub const fn id_str(self) -> &'static str {
        match self {
            LookId::None => "none",
            LookId::WarmFilm => "warm_film",
            LookId::GoldenHour => "golden_hour",
            LookId::FilmPrint => "film_print",
            LookId::TealAndOrange => "teal_and_orange",
            LookId::Pastel => "pastel",
            LookId::BleachBypass => "bleach_bypass",
            LookId::Mono => "mono",
            LookId::CoolNight => "cool_night",
        }
    }

    /// Parses a look identifier or display name (case-insensitive, flexible separators).
    /// Unrecognized or empty strings resolve to [`LookId::None`].
    pub fn from_name(name: &str) -> Self {
        let normalized: String = name
            .trim()
            .chars()
            .map(|c| match c {
                ' ' | '-' => '_',
                other => other.to_ascii_lowercase(),
            })
            .collect();
        match normalized.as_str() {
            "" | "none" => LookId::None,
            "warm_film" | "warmfilm" => LookId::WarmFilm,
            "golden_hour" | "goldenhour" => LookId::GoldenHour,
            "film_print" | "filmprint" => LookId::FilmPrint,
            "teal_and_orange" | "tealandorange" => LookId::TealAndOrange,
            "pastel" => LookId::Pastel,
            "bleach_bypass" | "bleachbypass" => LookId::BleachBypass,
            "mono" | "monochrome" => LookId::Mono,
            "cool_night" | "coolnight" => LookId::CoolNight,
            _ => LookId::None,
        }
    }

    /// Dense index in `0..9` matching `LookId::ALL`.
    pub const fn index(self) -> usize {
        match self {
            LookId::None => 0,
            LookId::WarmFilm => 1,
            LookId::GoldenHour => 2,
            LookId::FilmPrint => 3,
            LookId::TealAndOrange => 4,
            LookId::Pastel => 5,
            LookId::BleachBypass => 6,
            LookId::Mono => 7,
            LookId::CoolNight => 8,
        }
    }
}

/// Default 3D LUT cube resolution per axis (`33 × 33 × 33`).
pub const DEFAULT_LUT_SIZE: usize = 33;

type Rgb = (f64, f64, f64);

/// Primitive grade recipe ported from `GradeRecipe` in `Editroom/Model/ColorGrade.swift`.
#[derive(Debug, Clone, Copy)]
struct GradeRecipe {
    exposure: f64,
    contrast: f64,
    saturation: f64,
    temperature: f64,
    tint: f64,
    shadows: Rgb,
    midtones: Rgb,
    highlights: Rgb,
    lift: Rgb,
    fade: f64,
    custom: Option<fn(Rgb) -> Rgb>,
}

impl Default for GradeRecipe {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            temperature: 0.0,
            tint: 0.0,
            shadows: (0.0, 0.0, 0.0),
            midtones: (0.0, 0.0, 0.0),
            highlights: (0.0, 0.0, 0.0),
            lift: (0.0, 0.0, 0.0),
            fade: 0.0,
            custom: None,
        }
    }
}

impl GradeRecipe {
    fn apply(&self, rgb: Rgb) -> Rgb {
        if let Some(custom) = self.custom {
            return custom(rgb);
        }
        let (mut r, mut g, mut b) = rgb;
        let gain = 2.0_f64.powf(self.exposure);
        r *= gain;
        g *= gain;
        b *= gain;

        let t = self.temperature / 50.0 * 0.12;
        let ti = self.tint / 50.0 * 0.1;
        r += t;
        b -= t;
        g -= ti;

        // Tonal weights from luma: shadows fall off toward white, highlights toward black.
        let l = (0.2126 * r + 0.7152 * g + 0.0722 * b).clamp(0.0, 1.0);
        let sh = 1.0 - l;
        let mid = 4.0 * l * (1.0 - l);
        r += self.shadows.0 * sh + self.midtones.0 * mid + self.highlights.0 * l + self.lift.0;
        g += self.shadows.1 * sh + self.midtones.1 * mid + self.highlights.1 * l + self.lift.1;
        b += self.shadows.2 * sh + self.midtones.2 * mid + self.highlights.2 * l + self.lift.2;

        let k = 1.0 + self.contrast / 50.0 * 0.6;
        r = (r - 0.5) * k + 0.5;
        g = (g - 0.5) * k + 0.5;
        b = (b - 0.5) * k + 0.5;

        if self.fade != 0.0 {
            r = r * (1.0 - self.fade) + self.fade;
            g = g * (1.0 - self.fade) + self.fade;
            b = b * (1.0 - self.fade) + self.fade;
        }

        let l2 = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let s = 1.0 + self.saturation / 100.0;
        (l2 + (r - l2) * s, l2 + (g - l2) * s, l2 + (b - l2) * s)
    }
}

fn recipe_for(look: LookId) -> Option<GradeRecipe> {
    match look {
        LookId::None => None,
        LookId::WarmFilm => Some(GradeRecipe {
            contrast: 8.0,
            saturation: -8.0,
            temperature: 18.0,
            lift: (0.02, 0.0, -0.02),
            fade: 0.03,
            ..Default::default()
        }),
        LookId::GoldenHour => Some(GradeRecipe {
            custom: Some(look_math::golden_hour),
            ..Default::default()
        }),
        LookId::FilmPrint => Some(GradeRecipe {
            custom: Some(look_math::film_print),
            ..Default::default()
        }),
        LookId::TealAndOrange => Some(GradeRecipe {
            contrast: 12.0,
            saturation: 10.0,
            shadows: (-0.05, 0.01, 0.05),
            highlights: (0.06, 0.01, -0.05),
            ..Default::default()
        }),
        LookId::Pastel => Some(GradeRecipe {
            custom: Some(look_math::pastel),
            ..Default::default()
        }),
        LookId::BleachBypass => Some(GradeRecipe {
            custom: Some(look_math::bleach_bypass),
            ..Default::default()
        }),
        LookId::Mono => Some(GradeRecipe {
            contrast: 14.0,
            saturation: -100.0,
            ..Default::default()
        }),
        LookId::CoolNight => Some(GradeRecipe {
            exposure: -0.25,
            contrast: 6.0,
            saturation: -15.0,
            temperature: -22.0,
            ..Default::default()
        }),
    }
}

/// Port of `LookMath` from `Editroom/Model/ColorGrade.swift`.
/// Operates on Rec.709-encoded RGB values in `[0.0, 1.0]`.
mod look_math {
    use super::Rgb;

    #[inline]
    fn clamp01(x: f64) -> f64 {
        x.clamp(0.0, 1.0)
    }

    #[inline]
    fn luma(c: Rgb) -> f64 {
        0.2126 * c.0 + 0.7152 * c.1 + 0.0722 * c.2
    }

    #[inline]
    fn each(c: Rgb, f: impl Fn(f64) -> f64) -> Rgb {
        (f(c.0), f(c.1), f(c.2))
    }

    /// Positive `k` adds a soft S-curve; negative flattens.
    fn contrast(c: Rgb, k: f64) -> Rgb {
        each(c, |x| {
            let x = clamp01(x);
            let s = x * x * (3.0 - 2.0 * x);
            clamp01(x + k * (s - x) * 2.0)
        })
    }

    fn fade(c: Rgb, f: f64) -> Rgb {
        each(c, |x| f + (1.0 - f) * x)
    }

    fn saturate(c: Rgb, s: f64) -> Rgb {
        let l = luma(c);
        each(c, |x| clamp01(l + s * (x - l)))
    }

    fn add(c: Rgb, t: Rgb, w: f64) -> Rgb {
        (
            clamp01(c.0 + t.0 * w),
            clamp01(c.1 + t.1 * w),
            clamp01(c.2 + t.2 * w),
        )
    }

    /// Tints weighted quadratically into shadows and highlights.
    fn split(c: Rgb, shadows: Rgb, highlights: Rgb) -> Rgb {
        let l = clamp01(luma(c));
        add(add(c, shadows, (1.0 - l) * (1.0 - l)), highlights, l * l)
    }

    fn to_hsv(c: Rgb) -> (f64, f64, f64) {
        let mx = c.0.max(c.1).max(c.2);
        let mn = c.0.min(c.1).min(c.2);
        let d = mx - mn;
        let mut h = 0.0;
        if d > 1e-6 {
            if mx == c.0 {
                h = 60.0 * (((c.1 - c.2) / d) % 6.0);
            } else if mx == c.1 {
                h = 60.0 * ((c.2 - c.0) / d + 2.0);
            } else {
                h = 60.0 * ((c.0 - c.1) / d + 4.0);
            }
        }
        if h < 0.0 {
            h += 360.0;
        }
        let s = if mx > 0.0 { d / mx } else { 0.0 };
        (h, s, mx)
    }

    fn from_hsv(h: f64, s: f64, v: f64) -> Rgb {
        let c = v * s;
        let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
        let m = v - c;
        if h < 60.0 {
            (c + m, x + m, m)
        } else if h < 120.0 {
            (x + m, c + m, m)
        } else if h < 180.0 {
            (m, c + m, x + m)
        } else if h < 240.0 {
            (m, x + m, c + m)
        } else if h < 300.0 {
            (x + m, m, c + m)
        } else {
            (c + m, m, x + m)
        }
    }

    /// Shifts hue and scales saturation/value near `center`, fading smoothly across `width` degrees.
    fn hue_band(c: Rgb, center: f64, width: f64, shift: f64, sat: f64, value: f64) -> Rgb {
        let (mut h, mut s, mut v) = to_hsv(c);
        let mut d = (h - center).abs();
        if d > 180.0 {
            d = 360.0 - d;
        }
        if d >= width {
            return c;
        }
        let w = (0.5 + 0.5 * (d / width * std::f64::consts::PI).cos()) * (s * 2.5).min(1.0);
        h = (h + shift * w + 360.0) % 360.0;
        if h < 0.0 {
            h += 360.0;
        }
        s = clamp01(s * (1.0 + (sat - 1.0) * w));
        v = clamp01(v * (1.0 + (value - 1.0) * w));
        from_hsv(h, s, v)
    }

    /// Warmth (r, g, b), gamma, skin hue/sat, green hue/sat, blue hue/sat,
    /// shadow tint (r, g, b), highlight tint (r, g, b), contrast, sat, red sat/value.
    const FILM_PRINT_SETTINGS: [f64; 20] = [
        0.1260, 0.0872, 0.1130, 0.9273, 4.3723, 1.1754, -6.7912, 0.8993, -3.0058, 1.0943, -0.2338,
        -0.1982, -0.2908, -0.1016, -0.0275, -0.0710, 0.1846, 0.8248, 1.0324, 1.0304,
    ];

    /// Kodak 2383-inspired film print look.
    pub(super) fn film_print(c: Rgb) -> Rgb {
        let p = &FILM_PRINT_SETTINGS;
        let mut c = add(each(c, clamp01), (p[0], p[1], p[2]), 1.0);
        c = each(c, |x| clamp01(x).powf(p[3]));
        c = hue_band(c, 28.0, 22.0, p[4], p[5], 1.0);
        c = hue_band(c, 110.0, 60.0, p[6], p[7], 1.0);
        c = hue_band(c, 210.0, 45.0, p[8], p[9], 1.0);
        c = split(c, (p[10], p[11], p[12]), (p[13], p[14], p[15]));
        c = contrast(c, p[16]);
        c = saturate(c, p[17]);
        c = hue_band(c, 356.0, 20.0, 0.0, p[18], p[19]);
        fade(c, 0.035)
    }

    /// Amber highlights, slightly cool shadows: late-afternoon light.
    pub(super) fn golden_hour(c: Rgb) -> Rgb {
        let mut c = split(c, (-0.012, 0.0, 0.03), (0.085, 0.04, -0.06));
        c = contrast(c, 0.08);
        saturate(c, 1.08)
    }

    /// High contrast and very little color.
    pub(super) fn bleach_bypass(c: Rgb) -> Rgb {
        let mut c = saturate(each(c, clamp01), 0.42);
        c = contrast(c, 0.42);
        add(c, (-0.01, 0.0, 0.008), 1.0)
    }

    /// Lifted shadows, soft bright colors.
    pub(super) fn pastel(c: Rgb) -> Rgb {
        let mut c = each(c, |x| clamp01(x).powf(0.8));
        c = contrast(c, -0.36);
        c = fade(c, 0.14);
        c = split(c, (0.03, 0.0, 0.05), (0.01, 0.0, 0.012));
        saturate(c, 0.8)
    }
}

/// Bakes a `size × size × size` RGBA8 3D lookup table (`size^3 * 4` bytes, R varying fastest)
/// matching `Editroom/Model/ColorGrade.swift`.
pub fn bake_lut3d(look: LookId, size: usize) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let recipe = recipe_for(look);
    let denom = if size > 1 { (size - 1) as f64 } else { 1.0 };
    let mut out = Vec::with_capacity(size * size * size * 4);

    for b in 0..size {
        let bf = b as f64 / denom;
        for g in 0..size {
            let gf = g as f64 / denom;
            for r in 0..size {
                let rf = r as f64 / denom;
                let (or, og, ob) = match recipe {
                    Some(ref rec) => rec.apply((rf, gf, bf)),
                    None => (rf, gf, bf),
                };
                out.push((or.clamp(0.0, 1.0) * 255.0).round() as u8);
                out.push((og.clamp(0.0, 1.0) * 255.0).round() as u8);
                out.push((ob.clamp(0.0, 1.0) * 255.0).round() as u8);
                out.push(255u8);
            }
        }
    }

    out
}
