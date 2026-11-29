//! Adobe/Iridas `.cube` 3D LUT parser and Camera Log-to-Rec.709 analytic IDT curves
//! (Apple Log, Sony S-Log3, DJI D-Log M).

use std::path::Path;

use project_model::LogProfile;

use crate::lut::{DEFAULT_LUT_SIZE, LookId, bake_lut3d};

/// Parsed 3D `.cube` LUT stored as floating-point RGB triplets in standard R-fastest order.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCubeLut {
    pub title: Option<String>,
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// `size * size * size` entries indexed as `(b * size + g) * size + r`.
    pub table: Vec<[f32; 3]>,
}

impl ParsedCubeLut {
    /// Trilinearly samples the parsed 3D LUT at normalized input `rgb ∈ [0, 1]^3`.
    pub fn sample(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        if n < 2 || self.table.len() != n * n * n {
            return rgb;
        }
        let norm = |c: f32, lo: f32, hi: f32| -> f32 {
            let span = (hi - lo).max(1e-6);
            ((c - lo) / span).clamp(0.0, 1.0)
        };
        let rx = norm(rgb[0], self.domain_min[0], self.domain_max[0]) * (n - 1) as f32;
        let gx = norm(rgb[1], self.domain_min[1], self.domain_max[1]) * (n - 1) as f32;
        let bx = norm(rgb[2], self.domain_min[2], self.domain_max[2]) * (n - 1) as f32;

        let r0 = (rx.floor() as usize).min(n - 1);
        let g0 = (gx.floor() as usize).min(n - 1);
        let b0 = (bx.floor() as usize).min(n - 1);
        let r1 = (r0 + 1).min(n - 1);
        let g1 = (g0 + 1).min(n - 1);
        let b1 = (b0 + 1).min(n - 1);

        let fr = rx - r0 as f32;
        let fg = gx - g0 as f32;
        let fb = bx - b0 as f32;

        let at = |r: usize, g: usize, b: usize| self.table[(b * n + g) * n + r];
        let lerp3 = |a: [f32; 3], b: [f32; 3], t: f32| {
            [
                a[0] + (b[0] - a[0]) * t,
                a[1] + (b[1] - a[1]) * t,
                a[2] + (b[2] - a[2]) * t,
            ]
        };

        let c00 = lerp3(at(r0, g0, b0), at(r1, g0, b0), fr);
        let c10 = lerp3(at(r0, g1, b0), at(r1, g1, b0), fr);
        let c01 = lerp3(at(r0, g0, b1), at(r1, g0, b1), fr);
        let c11 = lerp3(at(r0, g1, b1), at(r1, g1, b1), fr);
        let c0 = lerp3(c00, c10, fg);
        let c1 = lerp3(c01, c11, fg);
        lerp3(c0, c1, fb)
    }
}

/// Parses an Adobe/Iridas `.cube` 3D LUT text file.
pub fn parse_cube_lut_str(content: &str) -> Result<ParsedCubeLut, String> {
    let mut title: Option<String> = None;
    let mut size: Option<usize> = None;
    let mut domain_min = [0.0f32; 3];
    let mut domain_max = [1.0f32; 3];
    let mut table: Vec<[f32; 3]> = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if first.eq_ignore_ascii_case("TITLE") {
            let rest = line[first.len()..].trim().trim_matches('"').to_string();
            if !rest.is_empty() {
                title = Some(rest);
            }
            continue;
        }
        if first.eq_ignore_ascii_case("LUT_3D_SIZE") {
            let n: usize = parts
                .next()
                .ok_or_else(|| "missing LUT_3D_SIZE value".to_string())?
                .parse()
                .map_err(|e| format!("invalid LUT_3D_SIZE: {e}"))?;
            if !(2..=129).contains(&n) {
                return Err(format!("LUT_3D_SIZE {n} out of supported range [2, 129]"));
            }
            size = Some(n);
            table.reserve(n * n * n);
            continue;
        }
        if first.eq_ignore_ascii_case("DOMAIN_MIN") {
            if let (Some(a), Some(b), Some(c)) = (parts.next(), parts.next(), parts.next())
                && let (Ok(x), Ok(y), Ok(z)) = (a.parse::<f32>(), b.parse::<f32>(), c.parse::<f32>())
            {
                if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                    return Err("non-finite DOMAIN_MIN value in .cube LUT".to_string());
                }
                domain_min = [x, y, z];
            } else {
                return Err("invalid DOMAIN_MIN directive in .cube LUT".to_string());
            }
            continue;
        }
        if first.eq_ignore_ascii_case("DOMAIN_MAX") {
            if let (Some(a), Some(b), Some(c)) = (parts.next(), parts.next(), parts.next())
                && let (Ok(x), Ok(y), Ok(z)) = (a.parse::<f32>(), b.parse::<f32>(), c.parse::<f32>())
            {
                if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                    return Err("non-finite DOMAIN_MAX value in .cube LUT".to_string());
                }
                domain_max = [x, y, z];
            } else {
                return Err("invalid DOMAIN_MAX directive in .cube LUT".to_string());
            }
            continue;
        }
        if first.eq_ignore_ascii_case("LUT_1D_SIZE") {
            return Err("1D .cube LUTs are not supported; please provide a 3D .cube LUT".to_string());
        }
        // Parse RGB float triplet.
        if let (Ok(r), Some(gs), Some(bs)) = (first.parse::<f32>(), parts.next(), parts.next())
            && let (Ok(g), Ok(b)) = (gs.parse::<f32>(), bs.parse::<f32>())
        {
            if !r.is_finite() || !g.is_finite() || !b.is_finite() {
                return Err("non-finite RGB triplet (NaN/Inf) in .cube LUT".to_string());
            }
            table.push([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]);
        }
    }

    let size = size.ok_or_else(|| "missing LUT_3D_SIZE directive in .cube file".to_string())?;
    let expected = size * size * size;
    if table.len() != expected {
        return Err(format!(
            "expected {expected} RGB entries for {size}^3 .cube LUT, found {}",
            table.len()
        ));
    }

    Ok(ParsedCubeLut {
        title,
        size,
        domain_min,
        domain_max,
        table,
    })
}

/// Loads and parses a `.cube` 3D LUT file from disk.
pub fn load_cube_lut_file(path: &Path) -> Result<ParsedCubeLut, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read .cube LUT '{}': {e}", path.display()))?;
    parse_cube_lut_str(&text)
}

/// Converts a single camera Log channel into Rec.709 display-referred `[0, 1]`.
pub fn log_channel_to_rec709(profile: LogProfile, v: f32) -> f32 {
    let x = v.clamp(0.0, 1.0);
    let lin = match profile {
        LogProfile::None => return x,
        LogProfile::AppleLog => {
            // Apple Log Profile inverse OETF (official Apple Log White Paper 2023)
            const R0: f32 = -0.05641088;
            const RT: f32 = 0.01;
            const C: f32 = 47.287_113;
            const BETA: f32 = 0.00964052;
            const GAMMA: f32 = 0.08550479;
            const DELTA: f32 = 0.69336945;
            const PT: f32 = C * (RT - R0) * (RT - R0);
            if x >= PT {
                2.0_f32.powf((x - DELTA) / GAMMA) - BETA
            } else if x > 0.0 {
                (x / C).sqrt() + R0
            } else {
                0.0
            }
        }
        LogProfile::SonySLog3 => {
            // Sony S-Log3 inverse OETF (S-Log3 Technical Summary)
            let code = x * 1023.0;
            if code >= 171.210_3 {
                10.0_f32.powf((code - 420.0) / 261.5) * (0.18 + 0.01) - 0.01
            } else {
                (code - 95.0) * 0.01125 / (171.210_3 - 95.0)
            }
        }
        LogProfile::DjiDLogM => {
            // DJI D-Log M smooth cinema log-to-linear curve tuned to 18% middle gray at ~0.39
            if x <= 0.14 {
                (x / 0.14) * 0.015
            } else {
                0.015 + ((10.0_f32.powf((x - 0.39) / 0.25) - 10.0_f32.powf(-1.0)) * 0.18).max(0.0)
            }
        }
    };

    // Filmic soft shoulder + Rec.709 OETF
    let sdr_lin = (lin.max(0.0) * 2.2) / (1.0 + lin.max(0.0) * 1.45);
    let c = sdr_lin.clamp(0.0, 1.0);
    if c < 0.018 {
        4.5 * c
    } else {
        (1.099 * c.powf(0.45) - 0.099).clamp(0.0, 1.0)
    }
}

/// Composes `LogProfile IDT` → optional built-in [`LookId`] → optional custom [`.cube` LUT](ParsedCubeLut)
/// into a single `size × size × size` RGBA8 3D texture ready for zero-overhead GPU trilinear lookup.
pub fn bake_composed_lut3d(
    log_profile: LogProfile,
    look: LookId,
    cube: Option<&ParsedCubeLut>,
    size: usize,
) -> Vec<u8> {
    let n = size.max(2);
    let builtin_bytes = (look != LookId::None).then(|| bake_lut3d(look, DEFAULT_LUT_SIZE));
    let mut out = Vec::with_capacity(n * n * n * 4);

    for b_idx in 0..n {
        let fb = b_idx as f32 / (n - 1) as f32;
        for g_idx in 0..n {
            let fg = g_idx as f32 / (n - 1) as f32;
            for r_idx in 0..n {
                let fr = r_idx as f32 / (n - 1) as f32;
                let mut rgb = [
                    log_channel_to_rec709(log_profile, fr),
                    log_channel_to_rec709(log_profile, fg),
                    log_channel_to_rec709(log_profile, fb),
                ];

                if let Some(ref raw) = builtin_bytes {
                    rgb = sample_rgba8_lut3d(raw, DEFAULT_LUT_SIZE, rgb);
                }
                if let Some(c) = cube {
                    rgb = c.sample(rgb);
                }

                out.push((rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8);
                out.push((rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8);
                out.push((rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8);
                out.push(255);
            }
        }
    }
    out
}

fn sample_rgba8_lut3d(data: &[u8], n: usize, rgb: [f32; 3]) -> [f32; 3] {
    let rx = rgb[0].clamp(0.0, 1.0) * (n - 1) as f32;
    let gx = rgb[1].clamp(0.0, 1.0) * (n - 1) as f32;
    let bx = rgb[2].clamp(0.0, 1.0) * (n - 1) as f32;
    let r0 = (rx.floor() as usize).min(n - 1);
    let g0 = (gx.floor() as usize).min(n - 1);
    let b0 = (bx.floor() as usize).min(n - 1);
    let r1 = (r0 + 1).min(n - 1);
    let g1 = (g0 + 1).min(n - 1);
    let b1 = (b0 + 1).min(n - 1);
    let fr = rx - r0 as f32;
    let fg = gx - g0 as f32;
    let fb = bx - b0 as f32;

    let at = |r: usize, g: usize, b: usize| -> [f32; 3] {
        let i = ((b * n + g) * n + r) * 4;
        [
            f32::from(data[i]) / 255.0,
            f32::from(data[i + 1]) / 255.0,
            f32::from(data[i + 2]) / 255.0,
        ]
    };
    let lerp3 = |a: [f32; 3], b: [f32; 3], t: f32| {
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ]
    };
    let c00 = lerp3(at(r0, g0, b0), at(r1, g0, b0), fr);
    let c10 = lerp3(at(r0, g1, b0), at(r1, g1, b0), fr);
    let c01 = lerp3(at(r0, g0, b1), at(r1, g0, b1), fr);
    let c11 = lerp3(at(r0, g1, b1), at(r1, g1, b1), fr);
    let c0 = lerp3(c00, c10, fg);
    let c1 = lerp3(c01, c11, fg);
    lerp3(c0, c1, fb)
}
