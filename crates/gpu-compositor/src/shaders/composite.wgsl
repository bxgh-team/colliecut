// CollieCut GPU compositor shader:
// - Computes aspect-fit + scale/pan UV transform with transparent out-of-bounds compositing
// - Samples NV12 (R8/Rg8), P010 (R16Unorm/Rg16Unorm or portable Rg8/Rgba8 fallback),
//   or sRGB RGBA8 (still images, solids, rasterized text overlays)
// - Converts Rec.709 or BT.2020 limited-range YUV to RGB
// - Tone-maps BT.2020 HLG / BT.2020 PQ into SDR Rec.709 [0.0, 1.0] without NaN or clipping
// - Applies basic color grading (Exposure, Contrast, Saturation) right before 3D LUT pass
// - Applies 33x33x33 trilinear 3D film LUT with half-texel inset
// - Outputs premultiplied RGBA for clean multi-layer compositing with exact preview/export parity

struct LayerUniforms {
    // 0 = Rec709 / Unknown, 1 = Bt2020Hlg, 2 = Bt2020Pq
    color_space: u32,
    // 0 = NV12 (8-bit R8/Rg8), 1 = P010 native (R16Unorm/Rg16Unorm),
    // 2 = P010 packed bytes (Rg8/Rgba8), 3 = sRGB RGBA8 (images, solids, text)
    pixel_mode: u32,
    // 0 = direct Rec.709/sRGB-encoded target, 1 = hardware sRGB target (linearize on output)
    target_is_srgb: u32,
    // 3D LUT cube edge length (33.0)
    lut_size: f32,
    // Layer opacity in [0.0, 1.0]
    opacity: f32,
    // Exposure adjustment in EV stops (0.0 = identity)
    exposure: f32,
    // Contrast multiplier around 0.5 (1.0 = identity)
    contrast: f32,
    // Saturation mix factor against Rec.709 luma (1.0 = identity, 0.0 = grayscale)
    saturation: f32,
    // Inverse UV scale along X (1.0 / (fit_w * scale))
    uv_scale_x: f32,
    // Inverse UV scale along Y (1.0 / (fit_h * scale))
    uv_scale_y: f32,
    // Normalized screen-space pan offset X (+ moves layer right)
    offset_x: f32,
    // Normalized screen-space pan offset Y (+ moves layer down)
    offset_y: f32,
    // 0 = bypass basic grade (identity), 1 = apply exposure/contrast/saturation
    apply_grade: u32,
    // 0 = bypass 3D LUT (LookId::None), 1 = sample 3D LUT
    apply_lut: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var lut_tex: texture_3d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;
@group(0) @binding(4) var<uniform> params: LayerUniforms;

struct VertexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: VertexOut;
    out.pos = vec4<f32>(positions[idx], 0.0, 1.0);
    out.uv = uvs[idx];
    return out;
}

// Reconstructs a normalized 16-bit little-endian sample from two 8-bit unorm channels.
// Since 255 * 257 == 65535, (lo/255 + hi/255 * 256) / 257 == (lo + hi * 256) / 65535 exactly.
fn decode_u16_le(pair: vec2<f32>) -> f32 {
    return (pair.x + pair.y * 256.0) / 257.0;
}

// Manual bilinear sample for portable P010 luma uploaded as Rg8Unorm.
fn sample_p010_packed_y(uv: vec2<f32>) -> f32 {
    let dim_u = textureDimensions(y_tex, 0);
    let dims = vec2<f32>(dim_u);
    let max_coord = vec2<i32>(dim_u) - vec2<i32>(1, 1);
    let pos = uv * dims - vec2<f32>(0.5, 0.5);
    let p0 = vec2<i32>(floor(pos));
    let f = fract(pos);

    let c00 = clamp(p0, vec2<i32>(0, 0), max_coord);
    let c10 = clamp(p0 + vec2<i32>(1, 0), vec2<i32>(0, 0), max_coord);
    let c01 = clamp(p0 + vec2<i32>(0, 1), vec2<i32>(0, 0), max_coord);
    let c11 = clamp(p0 + vec2<i32>(1, 1), vec2<i32>(0, 0), max_coord);

    let v00 = decode_u16_le(textureLoad(y_tex, c00, 0).rg);
    let v10 = decode_u16_le(textureLoad(y_tex, c10, 0).rg);
    let v01 = decode_u16_le(textureLoad(y_tex, c01, 0).rg);
    let v11 = decode_u16_le(textureLoad(y_tex, c11, 0).rg);

    return mix(mix(v00, v10, f.x), mix(v01, v11, f.x), f.y);
}

// Manual bilinear sample for portable P010 interleaved UV uploaded as Rgba8Unorm.
fn sample_p010_packed_uv(uv: vec2<f32>) -> vec2<f32> {
    let dim_u = textureDimensions(uv_tex, 0);
    let dims = vec2<f32>(dim_u);
    let max_coord = vec2<i32>(dim_u) - vec2<i32>(1, 1);
    let pos = uv * dims - vec2<f32>(0.5, 0.5);
    let p0 = vec2<i32>(floor(pos));
    let f = fract(pos);

    let c00 = clamp(p0, vec2<i32>(0, 0), max_coord);
    let c10 = clamp(p0 + vec2<i32>(1, 0), vec2<i32>(0, 0), max_coord);
    let c01 = clamp(p0 + vec2<i32>(0, 1), vec2<i32>(0, 0), max_coord);
    let c11 = clamp(p0 + vec2<i32>(1, 1), vec2<i32>(0, 0), max_coord);

    let t00 = textureLoad(uv_tex, c00, 0);
    let t10 = textureLoad(uv_tex, c10, 0);
    let t01 = textureLoad(uv_tex, c01, 0);
    let t11 = textureLoad(uv_tex, c11, 0);

    let v00 = vec2<f32>(decode_u16_le(t00.rg), decode_u16_le(t00.ba));
    let v10 = vec2<f32>(decode_u16_le(t10.rg), decode_u16_le(t10.ba));
    let v01 = vec2<f32>(decode_u16_le(t01.rg), decode_u16_le(t01.ba));
    let v11 = vec2<f32>(decode_u16_le(t11.rg), decode_u16_le(t11.ba));

    return mix(mix(v00, v10, f.x), mix(v01, v11, f.x), f.y);
}

// ITU-R BT.2100 HLG inverse OETF: signal E' in [0, 1] -> scene-referred linear E in [0, 1].
fn hlg_inverse_oetf_channel(v_in: f32) -> f32 {
    let v = clamp(v_in, 0.0, 1.0);
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.55991073;
    if (v <= 0.5) {
        return (v * v) / 3.0;
    }
    return (exp((v - c) / a) + b) / 12.0;
}

// ITU-R BT.2100 HLG EOTF (inverse OETF + system gamma 1.2 OOTF) scaled to SDR-relative linear.
fn hlg_to_linear_sdr_relative(signal: vec3<f32>) -> vec3<f32> {
    let e = vec3<f32>(
        hlg_inverse_oetf_channel(signal.r),
        hlg_inverse_oetf_channel(signal.g),
        hlg_inverse_oetf_channel(signal.b),
    );
    // BT.2020 luminance weights for HLG OOTF (gamma = 1.2 -> exponent 0.2).
    let ys = max(dot(e, vec3<f32>(0.2627, 0.6780, 0.0593)), 1e-6);
    let ootf = e * pow(ys, 0.2);
    // Scale so 75% HLG reference diffuse white maps near SDR ~0.8-1.0 linear before filmic roll-off.
    return ootf * 4.0;
}

// ITU-R BT.2100 PQ (SMPTE ST 2084) inverse EOTF scaled to SDR-relative linear (203 nits = 1.0).
fn pq_inverse_eotf_channel(v_in: f32) -> f32 {
    let v = clamp(v_in, 0.0, 1.0);
    if (v <= 0.0) {
        return 0.0;
    }
    let m1 = 0.1593017578125; // 2610 / 16384
    let m2 = 78.84375;        // 2523 / 32
    let c1 = 0.8359375;       // 3424 / 4096
    let c2 = 18.8515625;      // 2413 / 128
    let c3 = 18.6875;         // 2392 / 128

    let vp = pow(v, 1.0 / m2);
    let num = vp - c1;
    if (num <= 0.0) {
        return 0.0;
    }
    let den = max(c2 - c3 * vp, 1e-6);
    return pow(num / den, 1.0 / m1);
}

fn pq_to_linear_sdr_relative(signal: vec3<f32>) -> vec3<f32> {
    let abs_10k = vec3<f32>(
        pq_inverse_eotf_channel(signal.r),
        pq_inverse_eotf_channel(signal.g),
        pq_inverse_eotf_channel(signal.b),
    );
    // Reference SDR diffuse white is 203 nits per ITU-R BT.2408 (10000 / 203 ~= 49.261).
    return abs_10k * 49.261084;
}

// Exact ITU-R BT.2020 linear RGB -> BT.709 linear RGB gamut conversion matrix.
fn bt2020_to_bt709(rgb2020: vec3<f32>) -> vec3<f32> {
    let r =  1.6604910 * rgb2020.r - 0.5876411 * rgb2020.g - 0.0728499 * rgb2020.b;
    let g = -0.1245505 * rgb2020.r + 1.1328999 * rgb2020.g - 0.0083494 * rgb2020.b;
    let b = -0.0181508 * rgb2020.r - 0.1005789 * rgb2020.g + 1.1187297 * rgb2020.b;
    return max(vec3<f32>(r, g, b), vec3<f32>(0.0));
}

// Narkowicz ACES filmic highlight roll-off curve: maps [0, inf) smoothly into [0, 1].
fn tonemap_aces_filmic(x_in: vec3<f32>) -> vec3<f32> {
    let x = max(x_in, vec3<f32>(0.0));
    let num = x * (2.51 * x + vec3<f32>(0.03));
    let den = x * (2.43 * x + vec3<f32>(0.59)) + vec3<f32>(0.14);
    return clamp(num / max(den, vec3<f32>(1e-6)), vec3<f32>(0.0), vec3<f32>(1.0));
}

// ITU-R BT.709 OETF: linear [0, 1] -> Rec.709 encoded [0, 1].
fn rec709_oetf_channel(v_in: f32) -> f32 {
    let v = clamp(v_in, 0.0, 1.0);
    if (v < 0.018) {
        return 4.5 * v;
    }
    return 1.099 * pow(v, 0.45) - 0.099;
}

fn rec709_oetf(linear_rgb: vec3<f32>) -> vec3<f32> {
    return clamp(
        vec3<f32>(
            rec709_oetf_channel(linear_rgb.r),
            rec709_oetf_channel(linear_rgb.g),
            rec709_oetf_channel(linear_rgb.b),
        ),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
}

fn srgb_to_linear_channel(v_in: f32) -> f32 {
    let v = clamp(v_in, 0.0, 1.0);
    if (v <= 0.04045) {
        return v / 12.92;
    }
    return pow((v + 0.055) / 1.055, 2.4);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Aspect-fit + user scale & pan around canvas center.
    // Keep all textureSample calls in uniform control flow; mask out-of-bounds pixels to alpha=0.
    let sample_uv = (in.uv - vec2<f32>(0.5 + params.offset_x, 0.5 + params.offset_y))
        * vec2<f32>(params.uv_scale_x, params.uv_scale_y)
        + vec2<f32>(0.5, 0.5);
    let in_bounds = sample_uv.x >= 0.0 && sample_uv.x <= 1.0
        && sample_uv.y >= 0.0 && sample_uv.y <= 1.0;
    let clamped_uv = clamp(sample_uv, vec2<f32>(0.0), vec2<f32>(1.0));

    var sdr_rgb: vec3<f32>;
    var src_alpha: f32 = 1.0;

    if (params.pixel_mode == 3u) {
        // Direct sRGB RGBA8 sampling (still images, solids, pre-rasterized text).
        let rgba_sample = textureSample(y_tex, linear_sampler, clamped_uv);
        sdr_rgb = rgba_sample.rgb;
        src_alpha = rgba_sample.a;
    } else {
        var y_raw: f32;
        var uv_raw: vec2<f32>;

        if (params.pixel_mode == 2u) {
            y_raw = sample_p010_packed_y(clamped_uv);
            uv_raw = sample_p010_packed_uv(clamped_uv);
        } else {
            y_raw = textureSample(y_tex, linear_sampler, clamped_uv).r;
            uv_raw = textureSample(uv_tex, linear_sampler, clamped_uv).rg;
        }

        // Limited-range video level expansion (8-bit NV12 vs 10-bit MSB-aligned P010).
        var y_norm: f32;
        var cb: f32;
        var cr: f32;
        if (params.pixel_mode == 0u) {
            // 8-bit limited range: Y in [16, 235], Cb/Cr in [16, 240] centered at 128.
            y_norm = (y_raw - (16.0 / 255.0)) / (219.0 / 255.0);
            cb = (uv_raw.x - (128.0 / 255.0)) / (224.0 / 255.0);
            cr = (uv_raw.y - (128.0 / 255.0)) / (224.0 / 255.0);
        } else {
            // 10-bit P010 MSB-aligned in u16: Y in [4096, 60160], Cb/Cr in [4096, 61440] centered at 32768.
            y_norm = (y_raw - (4096.0 / 65535.0)) / (56064.0 / 65535.0);
            cb = (uv_raw.x - (32768.0 / 65535.0)) / (57344.0 / 65535.0);
            cr = (uv_raw.y - (32768.0 / 65535.0)) / (57344.0 / 65535.0);
        }

        // YUV -> encoded RGB using BT.2020 matrix for HLG/PQ or Rec.709 matrix for SDR.
        if (params.color_space == 1u || params.color_space == 2u) {
            // BT.2020 YCbCr -> non-linear BT.2020 R'G'B'.
            let r_nl = y_norm + 1.4746 * cr;
            let g_nl = y_norm - 0.16455313 * cb - 0.57135313 * cr;
            let b_nl = y_norm + 1.8814 * cb;
            let signal_2020 = clamp(vec3<f32>(r_nl, g_nl, b_nl), vec3<f32>(0.0), vec3<f32>(1.0));

            var linear_2020: vec3<f32>;
            if (params.color_space == 1u) {
                linear_2020 = hlg_to_linear_sdr_relative(signal_2020);
            } else {
                linear_2020 = pq_to_linear_sdr_relative(signal_2020);
            }
            let linear_709 = bt2020_to_bt709(linear_2020);
            let mapped_709 = tonemap_aces_filmic(linear_709);
            sdr_rgb = rec709_oetf(mapped_709);
        } else {
            // Rec.709 YCbCr -> Rec.709 R'G'B'.
            let r = y_norm + 1.5748 * cr;
            let g = y_norm - 0.18732427 * cb - 0.46812427 * cr;
            let b = y_norm + 1.8556 * cb;
            sdr_rgb = clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0));
        }
    }

    // Basic color grading (Exposure -> Contrast -> Saturation) right before the 3D LUT pass.
    var graded = sdr_rgb;
    if (params.apply_grade != 0u) {
        graded = graded * exp2(params.exposure);
        graded = (graded - vec3<f32>(0.5)) * params.contrast + vec3<f32>(0.5);
        let luma = dot(graded, vec3<f32>(0.2126, 0.7152, 0.0722));
        graded = mix(vec3<f32>(luma), graded, params.saturation);
        graded = clamp(graded, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Trilinear 3D LUT lookup with half-texel inset so [0, 1] maps to exact corner texel centers.
    if (params.apply_lut != 0u) {
        let n = max(params.lut_size, 2.0);
        let lut_coord = (vec3<f32>(0.5) + graded * (n - 1.0)) / n;
        graded = textureSample(lut_tex, linear_sampler, lut_coord).rgb;
    }

    if (params.target_is_srgb != 0u) {
        graded = vec3<f32>(
            srgb_to_linear_channel(graded.r),
            srgb_to_linear_channel(graded.g),
            srgb_to_linear_channel(graded.b),
        );
    }

    let alpha = select(0.0, clamp(src_alpha * params.opacity, 0.0, 1.0), in_bounds);
    return vec4<f32>(graded * alpha, alpha);
}
