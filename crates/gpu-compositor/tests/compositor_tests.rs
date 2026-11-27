use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use gpu_compositor::wgpu;
use gpu_compositor::{CompositeLayer, GpuCompositor, LookId, bake_lut3d};
use media_engine::{ColorSpace, DecodeBackend, DecodedFrame, PixelLayout, VideoDecoder};

#[test]
fn mono_lut_desaturates_color_and_none_lut_is_identity() {
    let id = bake_lut3d(LookId::None, 33);
    assert_eq!(id.len(), 33 * 33 * 33 * 4);
    // Verify identity corners for LookId::None.
    assert_eq!(&id[0..4], &[0, 0, 0, 255]);
    let red_idx = 32 * 4;
    assert_eq!(&id[red_idx..red_idx + 4], &[255, 0, 0, 255]);
    let white_idx = (33 * 33 * 33 - 1) * 4;
    assert_eq!(&id[white_idx..white_idx + 4], &[255, 255, 255, 255]);

    let mono = bake_lut3d(LookId::Mono, 33);
    // Pure red corner (r=32, g=0, b=0): mono must produce R==G==B.
    let idx = 32 * 4;
    assert_eq!(mono[idx], mono[idx + 1]);
    assert_eq!(mono[idx + 1], mono[idx + 2]);
}

#[test]
fn all_eight_film_looks_produce_distinct_valid_luts() {
    assert_eq!(LookId::ALL.len(), 9);
    let mut unique: HashSet<Vec<u8>> = HashSet::new();
    for look in LookId::ALL {
        let lut = bake_lut3d(look, 33);
        assert_eq!(lut.len(), 33 * 33 * 33 * 4);
        assert!(
            lut.chunks_exact(4).all(|px| px[3] == 255),
            "LUT alpha must be 255 for {look:?}"
        );
        assert!(unique.insert(lut), "LUT for {look:?} duplicated another look");
    }
}

#[test]
fn p010_hlg_renders_valid_sdr_rec709_and_matches_offscreen_parity() {
    // Review Focus #4: 10-bit HLG P010 tone-mapping must not blow out or produce uniform zero/255.
    let mut dec = VideoDecoder::open(
        Path::new("../../target/test-fixtures/4k_hevc_10bit_hlg.mp4"),
        DecodeBackend::Auto,
    )
    .unwrap();
    let frame = dec.next_frame().unwrap().expect("hlg frame");
    assert_eq!(frame.layout, PixelLayout::P010);
    assert_eq!(frame.color_space, ColorSpace::Bt2020Hlg);

    let mut comp = GpuCompositor::new_headless().unwrap();
    let rgba_a = comp
        .render_offscreen_rgba(
            640,
            360,
            &[CompositeLayer {
                frame: &frame,
                opacity: 1.0,
                look: LookId::WarmFilm,
            }],
        )
        .unwrap();
    let rgba_b = comp
        .render_offscreen_rgba(
            640,
            360,
            &[CompositeLayer {
                frame: &frame,
                opacity: 1.0,
                look: LookId::WarmFilm,
            }],
        )
        .unwrap();

    assert_eq!(rgba_a.len(), 640 * 360 * 4);
    assert_eq!(rgba_a, rgba_b, "render must be deterministic");
    let non_extreme = rgba_a
        .chunks_exact(4)
        .filter(|p| p[0] > 5 && p[0] < 250)
        .count();
    assert!(
        non_extreme > 1000,
        "HLG tone-mapping appears clipped or blank (non_extreme={non_extreme})"
    );
    assert!(
        rgba_a.chunks_exact(4).all(|p| p[3] == 255),
        "rendered alpha channel must be opaque"
    );
}

#[test]
fn dual_layer_cross_dissolve_blends_between_two_4k_frames() {
    let mut d1 = VideoDecoder::open(
        Path::new("../../target/test-fixtures/4k_h264_30.mp4"),
        DecodeBackend::Auto,
    )
    .unwrap();
    let mut d2 = VideoDecoder::open(
        Path::new("../../target/test-fixtures/4k_hevc_8bit_30.mp4"),
        DecodeBackend::Auto,
    )
    .unwrap();
    let f1 = d1.next_frame().unwrap().unwrap();
    let f2 = d2.next_frame().unwrap().unwrap();

    let mut comp = GpuCompositor::new_headless().unwrap();
    let only1 = comp
        .render_offscreen_rgba(
            640,
            360,
            &[CompositeLayer {
                frame: &f1,
                opacity: 1.0,
                look: LookId::None,
            }],
        )
        .unwrap();
    let blend = comp
        .render_offscreen_rgba(
            640,
            360,
            &[
                CompositeLayer {
                    frame: &f1,
                    opacity: 1.0,
                    look: LookId::None,
                },
                CompositeLayer {
                    frame: &f2,
                    opacity: 0.5,
                    look: LookId::None,
                },
            ],
        )
        .unwrap();
    assert_ne!(only1, blend);
}

fn make_solid_p010_frame(
    width: u32,
    height: u32,
    color_space: ColorSpace,
    y10: u16,
    u10: u16,
    v10: u16,
) -> DecodedFrame {
    let w = width as usize;
    let h = height as usize;
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);

    let y_p010 = (y10 << 6).to_le_bytes();
    let u_p010 = (u10 << 6).to_le_bytes();
    let v_p010 = (v10 << 6).to_le_bytes();

    let mut y_plane = Vec::with_capacity(w * h * 2);
    for _ in 0..(w * h) {
        y_plane.extend_from_slice(&y_p010);
    }

    let mut uv_plane = Vec::with_capacity(cw * ch * 4);
    for _ in 0..(cw * ch) {
        uv_plane.extend_from_slice(&u_p010);
        uv_plane.extend_from_slice(&v_p010);
    }

    DecodedFrame {
        pts_us: 0,
        width,
        height,
        layout: PixelLayout::P010,
        color_space,
        y_plane,
        y_stride: (w * 2) as u32,
        uv_plane,
        uv_stride: (cw * 4) as u32,
    }
}

#[test]
fn p010_pq_and_hlg_without_16bit_norm_feature_match_headless_output() {
    // Synthetic mid-gray BT.2020 HLG (Y=512, Cb=512, Cr=512 -> neutral gray),
    // pure-black BT.2020 PQ (Y=64, Cb=512, Cr=512 -> exact black without pow(0.0, ...) NaN),
    // mid-level BT.2020 PQ red (~170 nits: Y=460, Cb=460, Cr=580 -> R > G, B without clipping),
    // and peak 10,000-nit PQ white (Y=940, Cb=512, Cr=512 -> finite bounded white, no NaN).
    let hlg_gray = make_solid_p010_frame(64, 64, ColorSpace::Bt2020Hlg, 512, 512, 512);
    let pq_black = make_solid_p010_frame(64, 64, ColorSpace::Bt2020Pq, 64, 512, 512);
    let pq_red = make_solid_p010_frame(64, 64, ColorSpace::Bt2020Pq, 460, 460, 580);
    let pq_peak = make_solid_p010_frame(64, 64, ColorSpace::Bt2020Pq, 940, 512, 512);

    // Create a wgpu device explicitly WITHOUT TEXTURE_FORMAT_16BIT_NORM (like eframe's default).
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .expect("wgpu adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("default-no-16bit-norm-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::default(),
        },
        None,
    ))
    .expect("wgpu device");

    let mut comp_fallback = GpuCompositor::new_with_device(
        Arc::new(device),
        Arc::new(queue),
        wgpu::TextureFormat::Rgba8UnormSrgb,
    )
    .unwrap();
    let mut comp_headless = GpuCompositor::new_headless().unwrap();

    // Non-256-aligned width (width=100 -> 400 bytes/row) also verifies row alignment unpadding.
    let out_fb = comp_fallback
        .render_offscreen_rgba(
            100,
            64,
            &[CompositeLayer {
                frame: &hlg_gray,
                opacity: 1.0,
                look: LookId::None,
            }],
        )
        .unwrap();
    let out_hl = comp_headless
        .render_offscreen_rgba(
            100,
            64,
            &[CompositeLayer {
                frame: &hlg_gray,
                opacity: 1.0,
                look: LookId::None,
            }],
        )
        .unwrap();

    assert_eq!(out_fb.len(), 100 * 64 * 4);
    let center = (32 * 100 + 50) * 4;
    let (r, g, b, a) = (
        out_fb[center],
        out_fb[center + 1],
        out_fb[center + 2],
        out_fb[center + 3],
    );
    assert_eq!(a, 255);
    assert!(r > 40 && r < 220, "HLG mid-gray should be mid-range SDR, got {r}");
    assert!(
        r.abs_diff(g) <= 2 && g.abs_diff(b) <= 2,
        "neutral gray must remain neutral: ({r}, {g}, {b})"
    );
    for (p_fb, p_hl) in out_fb.iter().zip(out_hl.iter()) {
        assert!(
            p_fb.abs_diff(*p_hl) <= 2,
            "fallback and native P010 paths diverged: fb={p_fb} hl={p_hl}"
        );
    }

    // Verify PQ tone-mapping and chroma orientation (Cr > 512, Cb < 512 -> R dominant, not inverted).
    let pq_out = comp_fallback
        .render_offscreen_rgba(
            64,
            64,
            &[CompositeLayer {
                frame: &pq_red,
                opacity: 1.0,
                look: LookId::None,
            }],
        )
        .unwrap();
    let pq_px = &pq_out[(32 * 64 + 32) * 4..][..4];
    assert!(
        pq_px[0] > pq_px[1] && pq_px[0] > pq_px[2],
        "PQ red chroma appears inverted or clipped: {pq_px:?}"
    );
    assert!(
        pq_px[0] > 120 && pq_px[0] < 255,
        "PQ mid-level signal should render in SDR mid-highlights without clipping: {pq_px:?}"
    );

    // Pure-black P010 PQ (y10=64, u10=512, v10=512) must produce exact opaque black with no NaN.
    let pq_black_out = comp_fallback
        .render_offscreen_rgba(
            64,
            64,
            &[CompositeLayer {
                frame: &pq_black,
                opacity: 1.0,
                look: LookId::None,
            }],
        )
        .unwrap();
    let black_px = &pq_black_out[(32 * 64 + 32) * 4..][..4];
    assert_eq!(
        black_px,
        &[0, 0, 0, 255],
        "PQ pure black must evaluate cleanly to (0, 0, 0, 255): {black_px:?}"
    );

    // Peak 10,000-nit PQ white must roll off cleanly to valid bounded white without NaN/wraparound.
    let pq_peak_out = comp_fallback
        .render_offscreen_rgba(
            64,
            64,
            &[CompositeLayer {
                frame: &pq_peak,
                opacity: 1.0,
                look: LookId::None,
            }],
        )
        .unwrap();
    let peak_px = &pq_peak_out[(32 * 64 + 32) * 4..][..4];
    assert!(
        peak_px[0] >= 240 && peak_px[1] >= 240 && peak_px[2] >= 240 && peak_px[3] == 255,
        "PQ peak white should roll off cleanly near white: {peak_px:?}"
    );
}

#[test]
fn render_to_texture_and_render_offscreen_rgba_share_exact_pipeline() {
    // Black bottom layer + bright top layer at opacity 0.5 exercises linear *Srgb blending:
    // linear-light 50% blend of black and white yields ~188/255 (vs ~128/255 in gamma space),
    // catching any sRGB/linear blending parity drift between preview and export.
    let black = make_solid_p010_frame(64, 64, ColorSpace::Rec709, 64, 512, 512);
    let white = make_solid_p010_frame(64, 64, ColorSpace::Rec709, 940, 512, 512);

    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .expect("wgpu adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("parity-test-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::default(),
        },
        None,
    ))
    .expect("wgpu device");
    let device = Arc::new(device);
    let queue = Arc::new(queue);

    let mut comp = GpuCompositor::new_with_device(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Rgba8UnormSrgb,
    )
    .unwrap();

    let layers = [
        CompositeLayer {
            frame: &black,
            opacity: 1.0,
            look: LookId::None,
        },
        CompositeLayer {
            frame: &white,
            opacity: 0.5,
            look: LookId::FilmPrint,
        },
    ];

    let offscreen = comp.render_offscreen_rgba(64, 64, &layers).unwrap();

    let target_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("preview-parity-target"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());
    comp.render_to_texture(&view, 64, 64, &layers).unwrap();

    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("preview-parity-readback"),
        size: (64 * 4 * 64) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(64 * 4),
                rows_per_image: Some(64),
            },
        },
        wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv().unwrap().unwrap();
    let preview_bytes = slice.get_mapped_range().to_vec();
    readback.unmap();

    assert_eq!(
        preview_bytes, offscreen,
        "Rgba8UnormSrgb render_to_texture and render_offscreen_rgba must produce identical dual-layer blended pixels"
    );

    // Also verify a plain black+white 50% cross-dissolve (LookId::None) blends in linear light (~188/255).
    let linear_blend = comp
        .render_offscreen_rgba(
            64,
            64,
            &[
                CompositeLayer {
                    frame: &black,
                    opacity: 1.0,
                    look: LookId::None,
                },
                CompositeLayer {
                    frame: &white,
                    opacity: 0.5,
                    look: LookId::None,
                },
            ],
        )
        .unwrap();
    let mid = &linear_blend[(32 * 64 + 32) * 4..][..4];
    assert!(
        (180..=195).contains(&mid[0]) && mid[3] == 255,
        "expected linear-light 50% blend near ~188/255, got {mid:?}"
    );
}
