// CollieCut GPU compositor shader (Phase 7 Pro Pipeline):
// - Aspect-fit + scale/pan + 2D rotation + WhipPan/ZoomBlur creative transitions
// - NV12 (R8/Rg8), P010 (R16Unorm/Rg16Unorm or portable Rg8/Rgba8 fallback), or sRGB RGBA8
// - Rec.709 & BT.2020 HLG/PQ tone-mapping -> SDR Rec.709
// - Exposure/Contrast/Saturation + 33x33x33 trilinear 3D LUT (built-in / Log IDT / .cube) + intensity blend
// - Creative GPU FX: Rounded-corner PiP SDF mask, YCbCr Chroma Key + spill suppression, Film Grain, Radial Vignette
// - Premultiplied RGBA output with exact live preview / hardware export parity

struct LayerUniforms {
    // 0 = Rec709 / Unknown, 1 = Bt2020Hlg, 2 = Bt2020Pq
    color_space: u32,
    // 0 = NV12, 1 = P010 native, 2 = P010 packed, 3 = sRGB RGBA8
    pixel_mode: u32,
    // 0 = direct Rec.709/sRGB-encoded target, 1 = hardware sRGB target
    target_is_srgb: u32,
    // 3D LUT cube edge length (33.0)
    lut_size: f32,

    // Layer opacity in [0.0, 1.0]
    opacity: f32,
    exposure: f32,
    contrast: f32,
    saturation: f32,

    // Inverse UV scale along X/Y (1.0 / (fit * scale)) and pan offset
    uv_scale_x: f32,
    uv_scale_y: f32,
    offset_x: f32,
    offset_y: f32,

    apply_grade: u32,
    apply_lut: u32,
    rotation_cos: f32,
    rotation_sin: f32,

    // Phase 7 Creative FX & Transitions
    vignette: f32,
    film_grain: f32,
    grain_seed: f32,
    corner_radius: f32,

    lut_intensity: f32,
    chroma_key_enabled: u32,
    chroma_key_r: f32,
    chroma_key_g: f32,

    chroma_key_b: f32,
    chroma_key_tolerance: f32,
    chroma_key_softness: f32,
    // 0 = None/CrossDissolve, 1 = WhipPan, 2 = ZoomBlur
    transition_mode: u32,

    transition_progress: f32,
    canvas_aspect: f32,
    // 0 = Off, 1 = EdgeInpaint (Coons patch), 2 = SoftBlur, 3 = Mosaic
    delogo_mode: u32,
    delogo_feather: f32,

    // Normalized source UV rectangle for primary GPU watermark / logo removal
    delogo_x: f32,
    delogo_y: f32,
    delogo_w: f32,
    delogo_h: f32,

    // Up to 3 additional simultaneous GPU watermark removal regions (4 total)
    extra_delogo_rects: array<vec4<f32>, 3>,
    extra_delogo_params: array<vec4<f32>, 3>,
    // [blur_radius, camera_shake, vhs, time_sec]
    blur_params: vec4<f32>,
    // [bloom, chromatic_aberration, glitch, light_leak]
    creative_fx: vec4<f32>,
    // [crop_left, crop_top, crop_right_max, crop_bottom_max] in source UV space
    crop_rect: vec4<f32>,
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

fn decode_u16_le(pair: vec2<f32>) -> f32 {
    return (pair.x + pair.y * 256.0) / 257.0;
}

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

fn hlg_to_linear_sdr_relative(signal: vec3<f32>) -> vec3<f32> {
    let e = vec3<f32>(
        hlg_inverse_oetf_channel(signal.r),
        hlg_inverse_oetf_channel(signal.g),
        hlg_inverse_oetf_channel(signal.b),
    );
    let ys = max(dot(e, vec3<f32>(0.2627, 0.6780, 0.0593)), 1e-6);
    let ootf = e * pow(ys, 0.2);
    return ootf * 4.0;
}

fn pq_inverse_eotf_channel(v_in: f32) -> f32 {
    let v = clamp(v_in, 0.0, 1.0);
    if (v <= 0.0) {
        return 0.0;
    }
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;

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
    return abs_10k * 49.261084;
}

fn bt2020_to_bt709(rgb2020: vec3<f32>) -> vec3<f32> {
    let r =  1.6604910 * rgb2020.r - 0.5876411 * rgb2020.g - 0.0728499 * rgb2020.b;
    let g = -0.1245505 * rgb2020.r + 1.1328999 * rgb2020.g - 0.0083494 * rgb2020.b;
    let b = -0.0181508 * rgb2020.r - 0.1005789 * rgb2020.g + 1.1187297 * rgb2020.b;
    return max(vec3<f32>(r, g, b), vec3<f32>(0.0));
}

fn tonemap_aces_filmic(x_in: vec3<f32>) -> vec3<f32> {
    let x = max(x_in, vec3<f32>(0.0));
    let num = x * (2.51 * x + vec3<f32>(0.03));
    let den = x * (2.43 * x + vec3<f32>(0.59)) + vec3<f32>(0.14);
    return clamp(num / max(den, vec3<f32>(1e-6)), vec3<f32>(0.0), vec3<f32>(1.0));
}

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

fn rgb_to_cbcr(rgb: vec3<f32>) -> vec2<f32> {
    let cb = -0.168736 * rgb.r - 0.331264 * rgb.g + 0.5 * rgb.b;
    let cr =  0.5 * rgb.r - 0.418688 * rgb.g - 0.081312 * rgb.b;
    return vec2<f32>(cb, cr);
}

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 = p3 + vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33)));
    return fract((p3.x + p3.y) * p3.z);
}

// Source textures have one mip. Explicit LOD avoids FXC forcing loop unrolling
// for implicit derivatives in the delogo and bloom sampling loops.
fn sample_source_sdr(uv_in: vec2<f32>) -> vec4<f32> {
    let clamped_uv = clamp(uv_in, vec2<f32>(0.0), vec2<f32>(1.0));
    if (params.pixel_mode == 3u) {
        return textureSampleLevel(y_tex, linear_sampler, clamped_uv, 0.0);
    }

    var y_raw: f32;
    var uv_raw: vec2<f32>;
    if (params.pixel_mode == 2u) {
        y_raw = sample_p010_packed_y(clamped_uv);
        uv_raw = sample_p010_packed_uv(clamped_uv);
    } else {
        y_raw = textureSampleLevel(y_tex, linear_sampler, clamped_uv, 0.0).r;
        uv_raw = textureSampleLevel(uv_tex, linear_sampler, clamped_uv, 0.0).rg;
    }

    var y_norm: f32;
    var cb: f32;
    var cr: f32;
    if (params.pixel_mode == 0u) {
        y_norm = (y_raw - (16.0 / 255.0)) / (219.0 / 255.0);
        cb = (uv_raw.x - (128.0 / 255.0)) / (224.0 / 255.0);
        cr = (uv_raw.y - (128.0 / 255.0)) / (224.0 / 255.0);
    } else {
        y_norm = (y_raw - (4096.0 / 65535.0)) / (56064.0 / 65535.0);
        cb = (uv_raw.x - (32768.0 / 65535.0)) / (57344.0 / 65535.0);
        cr = (uv_raw.y - (32768.0 / 65535.0)) / (57344.0 / 65535.0);
    }

    var rgb: vec3<f32>;
    if (params.color_space == 1u || params.color_space == 2u) {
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
        rgb = rec709_oetf(mapped_709);
    } else {
        let r = y_norm + 1.5748 * cr;
        let g = y_norm - 0.18732427 * cb - 0.46812427 * cr;
        let b = y_norm + 1.8556 * cb;
        rgb = clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec4<f32>(rgb, 1.0);
}

fn apply_single_delogo(
    graded_in: vec3<f32>,
    sample_uv: vec2<f32>,
    rect: vec4<f32>,
    mode: u32,
    feather_in: f32,
) -> vec3<f32> {
    if (mode == 0u) {
        return graded_in;
    }
    let rx = clamp(rect.x, 0.0, 0.995);
    let ry = clamp(rect.y, 0.0, 0.995);
    let rw = clamp(rect.z, 0.004, 1.0 - rx);
    let rh = clamp(rect.w, 0.004, 1.0 - ry);
    let u = (sample_uv.x - rx) / rw;
    let v = (sample_uv.y - ry) / rh;
    if (u < 0.0 || u > 1.0 || v < 0.0 || v > 1.0) {
        return graded_in;
    }
    let left_clipped = rx <= 0.004;
    let right_clipped = (rx + rw) >= 0.996;
    let top_clipped = ry <= 0.004;
    let bottom_clipped = (ry + rh) >= 0.996;

    let d_l = select(u * rw, 1.0, left_clipped);
    let d_r = select((1.0 - u) * rw, 1.0, right_clipped);
    let d_t = select(v * rh, 1.0, top_clipped);
    let d_b = select((1.0 - v) * rh, 1.0, bottom_clipped);
    let edge_dist = min(min(d_l, d_r), min(d_t, d_b));
    let feather = clamp(feather_in, 0.001, 0.08);
    let blend = smoothstep(0.0, feather, edge_dist);
    var clean_rgb = graded_in;
    if (mode == 1u) {
        // Coons-patch 4-edge bilinear inpainting sampled just outside the logo box
        // with 3-tap tangential smoothing and screen-border-aware gradient extrapolation
        // so corner watermarks touching x=0/y=0/x=1/y=1 never leak edge pixels back in.
        let pad = 0.006;
        let x0 = max(rx - pad, 0.0);
        let x1 = min(rx + rw + pad, 1.0);
        let y0 = max(ry - pad, 0.0);
        let y1 = min(ry + rh + pad, 1.0);
        let dt = 0.005;

        let raw_l = (
            sample_source_sdr(vec2<f32>(x0, clamp(sample_uv.y - dt, 0.0, 1.0))).rgb
            + sample_source_sdr(vec2<f32>(x0, sample_uv.y)).rgb * 2.0
            + sample_source_sdr(vec2<f32>(x0, clamp(sample_uv.y + dt, 0.0, 1.0))).rgb
        ) * 0.25;
        let raw_r = (
            sample_source_sdr(vec2<f32>(x1, clamp(sample_uv.y - dt, 0.0, 1.0))).rgb
            + sample_source_sdr(vec2<f32>(x1, sample_uv.y)).rgb * 2.0
            + sample_source_sdr(vec2<f32>(x1, clamp(sample_uv.y + dt, 0.0, 1.0))).rgb
        ) * 0.25;
        let raw_t = (
            sample_source_sdr(vec2<f32>(clamp(sample_uv.x - dt, 0.0, 1.0), y0)).rgb
            + sample_source_sdr(vec2<f32>(sample_uv.x, y0)).rgb * 2.0
            + sample_source_sdr(vec2<f32>(clamp(sample_uv.x + dt, 0.0, 1.0), y0)).rgb
        ) * 0.25;
        let raw_b = (
            sample_source_sdr(vec2<f32>(clamp(sample_uv.x - dt, 0.0, 1.0), y1)).rgb
            + sample_source_sdr(vec2<f32>(sample_uv.x, y1)).rgb * 2.0
            + sample_source_sdr(vec2<f32>(clamp(sample_uv.x + dt, 0.0, 1.0), y1)).rgb
        ) * 0.25;

        let c_l = select(raw_l, raw_r, left_clipped && !right_clipped);
        let c_r = select(raw_r, raw_l, right_clipped && !left_clipped);
        let c_t = select(raw_t, raw_b, top_clipped && !bottom_clipped);
        let c_b = select(raw_b, raw_t, bottom_clipped && !top_clipped);

        let sx_l = select(x0, x1, left_clipped && !right_clipped);
        let sx_r = select(x1, x0, right_clipped && !left_clipped);
        let sy_t = select(y0, y1, top_clipped && !bottom_clipped);
        let sy_b = select(y1, y0, bottom_clipped && !top_clipped);

        let c_tl = sample_source_sdr(vec2<f32>(sx_l, sy_t)).rgb;
        let c_tr = sample_source_sdr(vec2<f32>(sx_r, sy_t)).rgb;
        let c_bl = sample_source_sdr(vec2<f32>(sx_l, sy_b)).rgb;
        let c_br = sample_source_sdr(vec2<f32>(sx_r, sy_b)).rgb;

        let h = mix(c_l, c_r, u);
        let vert = mix(c_t, c_b, v);
        let bilinear = mix(mix(c_tl, c_tr, u), mix(c_bl, c_br, u), v);
        clean_rgb = clamp(h + vert - bilinear, vec3<f32>(0.0), vec3<f32>(1.0));
    } else if (mode == 2u) {
        // Soft 9-tap blur inside the region.
        let r = max(max(rw, rh) * 0.16, 0.012);
        let s0 = sample_source_sdr(sample_uv).rgb;
        let s1 = sample_source_sdr(sample_uv + vec2<f32>(r, 0.0)).rgb;
        let s2 = sample_source_sdr(sample_uv + vec2<f32>(-r, 0.0)).rgb;
        let s3 = sample_source_sdr(sample_uv + vec2<f32>(0.0, r)).rgb;
        let s4 = sample_source_sdr(sample_uv + vec2<f32>(0.0, -r)).rgb;
        let s5 = sample_source_sdr(sample_uv + vec2<f32>(r * 0.7, r * 0.7)).rgb;
        let s6 = sample_source_sdr(sample_uv + vec2<f32>(-r * 0.7, r * 0.7)).rgb;
        let s7 = sample_source_sdr(sample_uv + vec2<f32>(r * 0.7, -r * 0.7)).rgb;
        let s8 = sample_source_sdr(sample_uv + vec2<f32>(-r * 0.7, -r * 0.7)).rgb;
        clean_rgb = (s0 * 2.0 + s1 + s2 + s3 + s4 + s5 + s6 + s7 + s8) / 10.0;
    } else {
        // Crisp pixel mosaic redaction.
        let grid = vec2<f32>(96.0, 54.0);
        let q_uv = (floor(sample_uv * grid) + vec2<f32>(0.5)) / grid;
        clean_rgb = sample_source_sdr(q_uv).rgb;
    }
    return mix(graded_in, clean_rgb, blend);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Aspect-corrected 2D rotation + pan + scale around canvas center.
    let centered = in.uv - vec2<f32>(0.5 + params.offset_x, 0.5 + params.offset_y);
    let aspect = max(params.canvas_aspect, 0.1);
    let aspect_scaled = vec2<f32>(centered.x * aspect, centered.y);
    let rotated = vec2<f32>(
        aspect_scaled.x * params.rotation_cos - aspect_scaled.y * params.rotation_sin,
        aspect_scaled.x * params.rotation_sin + aspect_scaled.y * params.rotation_cos,
    );
    var sample_uv = vec2<f32>(rotated.x / aspect, rotated.y)
        * vec2<f32>(params.uv_scale_x, params.uv_scale_y)
        + vec2<f32>(0.5, 0.5);

    // Organic Handheld / Beat Camera Micro-Shake (with slight overscan so edges stay clean).
    let fx_shake = params.blur_params.y;
    let fx_time = params.blur_params.w;
    if (fx_shake > 0.001) {
        let s_amp = clamp(fx_shake, 0.0, 1.0) * 0.022;
        let sx = (sin(fx_time * 13.7) * 0.6 + sin(fx_time * 29.3 + 1.1) * 0.4) * s_amp;
        let sy = (cos(fx_time * 11.3 + 0.5) * 0.6 + cos(fx_time * 23.9) * 0.4) * s_amp;
        let overscan = 1.0 - s_amp * 2.2;
        sample_uv = (sample_uv - vec2<f32>(0.5)) * overscan + vec2<f32>(0.5) + vec2<f32>(sx, sy);
    }

    // Creative GPU Transitions (modes 0..9).
    let tr_p = clamp(params.transition_progress, 0.0, 1.0);
    let tr_blur_amt = sin(tr_p * 3.14159265);
    var tr_mask_alpha = 1.0;
    if (params.transition_mode == 1u) {
        // WhipPan: incoming slides in from right with smooth ease-out.
        let ease = 1.0 - (1.0 - tr_p) * (1.0 - tr_p);
        sample_uv.x = sample_uv.x - (1.0 - ease) * 0.45;
    } else if (params.transition_mode == 2u) {
        // ZoomBlur: dynamic zoom-in punch during transition.
        let zoom_factor = mix(0.72, 1.0, tr_p);
        sample_uv = (sample_uv - vec2<f32>(0.5)) * zoom_factor + vec2<f32>(0.5);
    } else if (params.transition_mode == 5u) {
        // SlideLeft: crisp cubic ease-out push from the right.
        let inv = 1.0 - tr_p;
        let ease = 1.0 - inv * inv * inv;
        sample_uv.x = sample_uv.x - (1.0 - ease);
    } else if (params.transition_mode == 6u) {
        // SlideUp: smooth cubic ease-out slide up from the bottom.
        let inv = 1.0 - tr_p;
        let ease = 1.0 - inv * inv * inv;
        sample_uv.y = sample_uv.y - (1.0 - ease);
    } else if (params.transition_mode == 7u) {
        // GlitchCut: horizontal band tear jitter peaking at transition midpoint.
        let band = floor(sample_uv.y * 28.0);
        let j = (hash12(vec2<f32>(band, floor(tr_p * 24.0))) - 0.5) * 0.14 * tr_blur_amt;
        sample_uv.x = sample_uv.x + j;
    } else if (params.transition_mode == 9u) {
        // CircleReveal: smooth radial iris reveal from canvas center.
        let d_iris = length((in.uv - vec2<f32>(0.5)) * vec2<f32>(aspect, 1.0));
        let max_r = length(vec2<f32>(0.5 * aspect, 0.5)) + 0.06;
        let radius = tr_p * max_r;
        tr_mask_alpha = 1.0 - smoothstep(radius - 0.04, radius + 0.04, d_iris);
    }

    // Continuous Glitch horizontal tear jitter when creative_fx.z > 0.
    let fx_glitch = clamp(params.creative_fx.z, 0.0, 1.0);
    if (fx_glitch > 0.001) {
        let g_band = floor(sample_uv.y * 32.0);
        let g_tick = floor(fx_time * 18.0);
        let g_rnd = hash12(vec2<f32>(g_band, g_tick));
        if (g_rnd > 1.0 - fx_glitch * 0.35) {
            sample_uv.x = sample_uv.x + (g_rnd - 0.85) * 0.18 * fx_glitch;
        }
    }

    let crop_min = params.crop_rect.xy;
    let crop_max = params.crop_rect.zw;
    let in_bounds = sample_uv.x >= crop_min.x && sample_uv.x <= crop_max.x
        && sample_uv.y >= crop_min.y && sample_uv.y <= crop_max.y;

    // Sample primary source (plus directional/radial blur or RGB split when transitions/FX active).
    var sampled = sample_source_sdr(sample_uv);
    if (params.transition_mode == 1u && tr_blur_amt > 0.02) {
        let dx = vec2<f32>(0.028 * tr_blur_amt, 0.0);
        let s_l = sample_source_sdr(sample_uv - dx);
        let s_r = sample_source_sdr(sample_uv + dx);
        sampled = sampled * 0.5 + (s_l + s_r) * 0.25;
    } else if (params.transition_mode == 2u && tr_blur_amt > 0.02) {
        let radial = (sample_uv - vec2<f32>(0.5)) * (0.08 * tr_blur_amt);
        let s1 = sample_source_sdr(sample_uv - radial);
        let s2 = sample_source_sdr(sample_uv + radial);
        sampled = sampled * 0.5 + (s1 + s2) * 0.25;
    } else if (params.transition_mode == 7u && tr_blur_amt > 0.02) {
        let split = vec2<f32>(0.022 * tr_blur_amt, 0.0);
        let sr = sample_source_sdr(sample_uv + split).r;
        let sb = sample_source_sdr(sample_uv - split).b;
        sampled = vec4<f32>(sr, sampled.g, sb, sampled.a);
    }

    // Radial Lens Chromatic Aberration & Continuous Glitch RGB Split.
    let fx_ca = clamp(params.creative_fx.y, 0.0, 1.0);
    if ((fx_ca > 0.001 || fx_glitch > 0.001) && in_bounds) {
        let radial_ca = (sample_uv - vec2<f32>(0.5)) * (fx_ca * 0.022)
            + vec2<f32>(fx_glitch * 0.012 * sin(fx_time * 31.0), 0.0);
        let r_ch = sample_source_sdr(clamp(sample_uv + radial_ca, vec2<f32>(0.0), vec2<f32>(1.0))).r;
        let b_ch = sample_source_sdr(clamp(sample_uv - radial_ca, vec2<f32>(0.0), vec2<f32>(1.0))).b;
        sampled = vec4<f32>(r_ch, sampled.g, b_ch, sampled.a);
    }

    // Native GPU 17-tap multi-ring radial Gaussian bokeh blur (powers ContainBlurredBg vertical framing).
    if (params.blur_params.x > 0.001 && in_bounds) {
        let r1 = params.blur_params.x * 0.011;
        let r2 = params.blur_params.x * 0.023;
        var acc = sampled * 0.14;
        // Inner 8-tap ring
        acc += sample_source_sdr(sample_uv + vec2<f32>( r1, 0.0)) * 0.065;
        acc += sample_source_sdr(sample_uv + vec2<f32>(-r1, 0.0)) * 0.065;
        acc += sample_source_sdr(sample_uv + vec2<f32>(0.0,  r1)) * 0.065;
        acc += sample_source_sdr(sample_uv + vec2<f32>(0.0, -r1)) * 0.065;
        acc += sample_source_sdr(sample_uv + vec2<f32>( r1 * 0.707,  r1 * 0.707)) * 0.055;
        acc += sample_source_sdr(sample_uv + vec2<f32>(-r1 * 0.707,  r1 * 0.707)) * 0.055;
        acc += sample_source_sdr(sample_uv + vec2<f32>( r1 * 0.707, -r1 * 0.707)) * 0.055;
        acc += sample_source_sdr(sample_uv + vec2<f32>(-r1 * 0.707, -r1 * 0.707)) * 0.055;
        // Outer 8-tap ring (eliminates sparse-tap ghosting on high-contrast edges)
        acc += sample_source_sdr(sample_uv + vec2<f32>( r2, 0.0)) * 0.05;
        acc += sample_source_sdr(sample_uv + vec2<f32>(-r2, 0.0)) * 0.05;
        acc += sample_source_sdr(sample_uv + vec2<f32>(0.0,  r2)) * 0.05;
        acc += sample_source_sdr(sample_uv + vec2<f32>(0.0, -r2)) * 0.05;
        acc += sample_source_sdr(sample_uv + vec2<f32>( r2 * 0.707,  r2 * 0.707)) * 0.045;
        acc += sample_source_sdr(sample_uv + vec2<f32>(-r2 * 0.707,  r2 * 0.707)) * 0.045;
        acc += sample_source_sdr(sample_uv + vec2<f32>( r2 * 0.707, -r2 * 0.707)) * 0.045;
        acc += sample_source_sdr(sample_uv + vec2<f32>(-r2 * 0.707, -r2 * 0.707)) * 0.045;
        sampled = acc;
    }

    var graded = sampled.rgb;
    var src_alpha = sampled.a;

    // Real-time GPU Delogo / Watermark Removal in source UV space (up to 4 simultaneous regions).
    if (in_bounds) {
        if (params.delogo_mode != 0u) {
            graded = apply_single_delogo(
                graded,
                sample_uv,
                vec4<f32>(params.delogo_x, params.delogo_y, params.delogo_w, params.delogo_h),
                params.delogo_mode,
                params.delogo_feather,
            );
        }
        for (var di: u32 = 0u; di < 3u; di = di + 1u) {
            let ex_mode = u32(round(params.extra_delogo_params[di].x));
            if (ex_mode != 0u) {
                graded = apply_single_delogo(
                    graded,
                    sample_uv,
                    params.extra_delogo_rects[di],
                    ex_mode,
                    params.extra_delogo_params[di].y,
                );
            }
        }
    }

    // Rounded-corner PiP SDF mask evaluated inside the visible cropped UV rectangle.
    if (params.corner_radius > 0.001 && in_bounds) {
        let r = clamp(params.corner_radius, 0.0, 0.5);
        let crop_uv = (sample_uv - crop_min) / max(crop_max - crop_min, vec2<f32>(0.001));
        let p = abs(crop_uv - vec2<f32>(0.5)) - (vec2<f32>(0.5) - vec2<f32>(r));
        let dist = length(max(p, vec2<f32>(0.0))) - r;
        let corner_mask = 1.0 - smoothstep(-0.004, 0.004, dist);
        src_alpha = src_alpha * corner_mask;
    }

    // YCbCr Chroma Key green/blue screen matting with gentle spill suppression.
    if (params.chroma_key_enabled != 0u) {
        let key_rgb = vec3<f32>(params.chroma_key_r, params.chroma_key_g, params.chroma_key_b);
        let dist = length(rgb_to_cbcr(graded) - rgb_to_cbcr(key_rgb));
        let tol = clamp(params.chroma_key_tolerance, 0.02, 0.8);
        let soft = max(params.chroma_key_softness, 0.01);
        let key_alpha = smoothstep(tol, tol + soft, dist);
        src_alpha = src_alpha * key_alpha;
        // Despill fringe pixels near the key boundary.
        let spill = 1.0 - smoothstep(tol, tol + soft * 2.2, dist);
        let luma_k = dot(graded, vec3<f32>(0.2126, 0.7152, 0.0722));
        graded = mix(graded, vec3<f32>(luma_k), spill * 0.45);
    }

    // Basic color grading (Exposure -> Contrast -> Saturation).
    if (params.apply_grade != 0u) {
        graded = graded * exp2(params.exposure);
        graded = (graded - vec3<f32>(0.5)) * params.contrast + vec3<f32>(0.5);
        let luma = dot(graded, vec3<f32>(0.2126, 0.7152, 0.0722));
        graded = mix(vec3<f32>(luma), graded, params.saturation);
        graded = clamp(graded, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Trilinear 3D LUT lookup (built-in / Log IDT / .cube) blended by lut_intensity.
    if (params.apply_lut != 0u) {
        let n = max(params.lut_size, 2.0);
        let lut_coord = (vec3<f32>(0.5) + graded * (n - 1.0)) / n;
        let lut_rgb = textureSample(lut_tex, linear_sampler, lut_coord).rgb;
        graded = mix(graded, lut_rgb, clamp(params.lut_intensity, 0.0, 1.0));
    }

    // Dreamy Highlight Bloom / Soft Halation Glow.
    let fx_bloom = clamp(params.creative_fx.x, 0.0, 1.0);
    if (fx_bloom > 0.001 && in_bounds) {
        let br = 0.012 + fx_bloom * 0.014;
        var glow = vec3<f32>(0.0);
        let offs = array<vec2<f32>, 8>(
            vec2<f32>( br, 0.0), vec2<f32>(-br, 0.0),
            vec2<f32>(0.0,  br), vec2<f32>(0.0, -br),
            vec2<f32>( br * 0.707,  br * 0.707), vec2<f32>(-br * 0.707,  br * 0.707),
            vec2<f32>( br * 0.707, -br * 0.707), vec2<f32>(-br * 0.707, -br * 0.707),
        );
        for (var bi: u32 = 0u; bi < 8u; bi = bi + 1u) {
            let s_b = sample_source_sdr(clamp(sample_uv + offs[bi], vec2<f32>(0.0), vec2<f32>(1.0))).rgb;
            let lum_b = dot(s_b, vec3<f32>(0.2126, 0.7152, 0.0722));
            let hi = smoothstep(0.52, 0.95, lum_b);
            glow = glow + s_b * hi;
        }
        glow = (glow / 8.0) * vec3<f32>(1.05, 0.98, 0.90);
        graded = clamp(graded + glow * fx_bloom * 0.72, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Warm Animated Analog Lens Light-Leak Wash (continuous FX or LightLeak transition mode 8).
    let leak_strength = max(
        clamp(params.creative_fx.w, 0.0, 1.0),
        select(0.0, tr_blur_amt * 0.95, params.transition_mode == 8u),
    );
    if (leak_strength > 0.001) {
        let drift_x = 0.22 + 0.56 * (0.5 + 0.5 * sin(fx_time * 0.75 + tr_p * 3.14159));
        let drift_y = 0.28 + 0.36 * (0.5 + 0.5 * cos(fx_time * 0.55));
        let d_leak = length((sample_uv - vec2<f32>(drift_x, drift_y)) * vec2<f32>(0.9, 1.25));
        let halo = exp(-d_leak * d_leak * 3.8);
        let warm_tint = mix(vec3<f32>(1.0, 0.42, 0.16), vec3<f32>(1.0, 0.82, 0.45), clamp(sample_uv.x, 0.0, 1.0));
        graded = clamp(graded + warm_tint * halo * leak_strength * 0.65, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Retro VHS / CRT Scanlines.
    let fx_vhs = clamp(params.blur_params.z, 0.0, 1.0);
    if (fx_vhs > 0.001) {
        let scan = 0.5 + 0.5 * sin(in.pos.y * 1.85 + fx_time * 8.0);
        let scan_mul = 1.0 - fx_vhs * 0.18 * scan;
        graded = clamp(graded * scan_mul + vec3<f32>(0.02, 0.005, 0.025) * fx_vhs, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // FlashWhite (mode 3) & DipToBlack (mode 4) tonal transitions.
    if (params.transition_mode == 3u && tr_blur_amt > 0.001) {
        graded = mix(graded, vec3<f32>(1.0, 0.99, 0.97), clamp(tr_blur_amt * 0.92, 0.0, 1.0));
    } else if (params.transition_mode == 4u && tr_blur_amt > 0.001) {
        graded = graded * (1.0 - clamp(tr_blur_amt * 0.98, 0.0, 1.0));
    }

    // Organic animated Film Grain.
    if (params.film_grain > 0.001) {
        let noise = hash12(in.pos.xy + vec2<f32>(params.grain_seed * 137.0, params.grain_seed * 293.0)) - 0.5;
        graded = clamp(graded + vec3<f32>(noise * params.film_grain * 0.22), vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Smooth Radial Vignette.
    if (params.vignette > 0.001) {
        let d = length((sample_uv - vec2<f32>(0.5)) * vec2<f32>(1.414, 1.414));
        let vig = 1.0 - smoothstep(0.45, 1.25, d) * clamp(params.vignette, 0.0, 1.0) * 0.85;
        graded = graded * vig;
    }

    if (params.target_is_srgb != 0u) {
        graded = vec3<f32>(
            srgb_to_linear_channel(graded.r),
            srgb_to_linear_channel(graded.g),
            srgb_to_linear_channel(graded.b),
        );
    }

    let alpha = select(0.0, clamp(src_alpha * tr_mask_alpha * params.opacity, 0.0, 1.0), in_bounds);
    return vec4<f32>(graded * alpha, alpha);
}
