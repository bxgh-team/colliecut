use std::sync::Arc;

use gpu_compositor::font::{
    MAX_TEXT_CACHE_ENTRIES, TextRasterizer, find_system_cjk_font_bytes, find_system_font_bytes,
};
use gpu_compositor::wgpu;
use gpu_compositor::{
    BasicGrade, GpuCompositor, LayerSource, LayerTransform, LookId, RenderLayer,
};
use project_model::{ClipTransform, ColorGrade, Rgba, TextStyle};

#[test]
fn look_id_from_name_and_id_str_roundtrip() {
    for look in LookId::ALL {
        let id = look.id_str();
        assert_eq!(LookId::from_name(id), look, "snake_case id_str roundtrip failed for {look:?}");
        assert_eq!(
            LookId::from_name(look.display_name()),
            look,
            "display_name parse failed for {look:?}"
        );
        assert_eq!(
            LookId::from_name(&look.display_name().to_uppercase()),
            look,
            "uppercase display_name parse failed for {look:?}"
        );
    }

    assert_eq!(LookId::from_name(""), LookId::None);
    assert_eq!(LookId::from_name("none"), LookId::None);
    assert_eq!(LookId::from_name("warm_film"), LookId::WarmFilm);
    assert_eq!(LookId::from_name("golden_hour"), LookId::GoldenHour);
    assert_eq!(LookId::from_name("film_print"), LookId::FilmPrint);
    assert_eq!(LookId::from_name("teal_and_orange"), LookId::TealAndOrange);
    assert_eq!(LookId::from_name("pastel"), LookId::Pastel);
    assert_eq!(LookId::from_name("bleach_bypass"), LookId::BleachBypass);
    assert_eq!(LookId::from_name("mono"), LookId::Mono);
    assert_eq!(LookId::from_name("cool_night"), LookId::CoolNight);
    assert_eq!(LookId::from_name("unknown_look_xyz"), LookId::None);
}

#[test]
fn basic_grade_and_transform_conversions_match_project_model() {
    let default_grade = BasicGrade::default();
    assert_eq!(default_grade.exposure, 0.0);
    assert_eq!(default_grade.contrast, 1.0);
    assert_eq!(default_grade.saturation, 1.0);
    assert!(default_grade.is_identity());

    let pm_grade = ColorGrade {
        look: "warm_film".to_string(),
        exposure: 0.75,
        contrast: 1.25,
        saturation: 0.8,
    };
    let converted_grade = BasicGrade::from(&pm_grade);
    assert_eq!(converted_grade.exposure, 0.75);
    assert_eq!(converted_grade.contrast, 1.25);
    assert_eq!(converted_grade.saturation, 0.8);
    assert!(!converted_grade.is_identity());

    let default_xform = LayerTransform::default();
    assert_eq!(default_xform.scale, 1.0);
    assert_eq!(default_xform.offset_x, 0.0);
    assert_eq!(default_xform.offset_y, 0.0);
    assert!(default_xform.is_identity());

    let pm_xform = ClipTransform {
        scale: 1.5,
        x: -0.2,
        y: 0.35,
        zoom: None,
    };
    let converted_xform = LayerTransform::from(&pm_xform);
    assert_eq!(converted_xform.scale, 1.5);
    assert_eq!(converted_xform.offset_x, -0.2);
    assert_eq!(converted_xform.offset_y, 0.35);
    assert!(!converted_xform.is_identity());
}

#[test]
fn scale_pan_and_aspect_fit_transform_reveals_lower_track() {
    let mut comp = GpuCompositor::new_headless().unwrap();

    // Bottom layer: solid blue; Top layer: solid red scaled to 50% centered.
    let mut red_centered = RenderLayer::solid([1.0, 0.0, 0.0, 1.0]);
    red_centered.transform = LayerTransform {
        scale: 0.5,
        offset_x: 0.0,
        offset_y: 0.0,
    };
    let out = comp
        .render_layers_offscreen_rgba(
            128,
            128,
            &[RenderLayer::solid([0.0, 0.0, 1.0, 1.0]), red_centered],
        )
        .unwrap();

    let px = |buf: &[u8], w: usize, x: usize, y: usize| -> [u8; 4] {
        let i = (y * w + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };

    // Center must be red; corner outside 50% box must reveal blue lower track.
    let center = px(&out, 128, 64, 64);
    let corner = px(&out, 128, 8, 8);
    assert!(center[0] > 240 && center[2] < 10, "expected red center, got {center:?}");
    assert!(corner[2] > 240 && corner[0] < 10, "expected blue corner, got {corner:?}");

    // Pan top red box right by +0.25 -> now covers x in [0.5, 1.0].
    let mut red_panned = RenderLayer::solid([1.0, 0.0, 0.0, 1.0]);
    red_panned.transform = LayerTransform {
        scale: 0.5,
        offset_x: 0.25,
        offset_y: 0.0,
    };
    let out_panned = comp
        .render_layers_offscreen_rgba(
            128,
            128,
            &[RenderLayer::solid([0.0, 0.0, 1.0, 1.0]), red_panned],
        )
        .unwrap();

    let left_mid = px(&out_panned, 128, 32, 64);
    let right_mid = px(&out_panned, 128, 96, 64);
    assert!(
        left_mid[2] > 240 && left_mid[0] < 10,
        "expected blue on left after right pan, got {left_mid:?}"
    );
    assert!(
        right_mid[0] > 240 && right_mid[2] < 10,
        "expected red on right after right pan, got {right_mid:?}"
    );

    // Aspect-fit: 16:9 green RGBA image inside a 9:16 (90x160) vertical canvas over blue background.
    let mut green_16x9 = vec![0u8; 64 * 36 * 4];
    for p in green_16x9.chunks_exact_mut(4) {
        p.copy_from_slice(&[0, 255, 0, 255]);
    }
    let out_fit = comp
        .render_layers_offscreen_rgba(
            90,
            160,
            &[
                RenderLayer::solid([0.0, 0.0, 1.0, 1.0]),
                RenderLayer::rgba(&green_16x9, 64, 36),
            ],
        )
        .unwrap();

    let top_bar = px(&out_fit, 90, 45, 10);
    let mid_img = px(&out_fit, 90, 45, 80);
    let bot_bar = px(&out_fit, 90, 45, 150);
    assert!(top_bar[2] > 240 && top_bar[1] < 10, "expected letterbox top bar blue, got {top_bar:?}");
    assert!(mid_img[1] > 240 && mid_img[2] < 10, "expected aspect-fit center green, got {mid_img:?}");
    assert!(bot_bar[2] > 240 && bot_bar[1] < 10, "expected letterbox bottom bar blue, got {bot_bar:?}");
}

#[test]
fn basic_grade_exposure_contrast_and_saturation_modify_pixels_accurately() {
    let mut comp = GpuCompositor::new_headless().unwrap();

    let sample_center = |comp: &mut GpuCompositor, layer: RenderLayer<'_>| -> [u8; 4] {
        let out = comp.render_layers_offscreen_rgba(64, 64, &[layer]).unwrap();
        let i = (32 * 64 + 32) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    // 1. Exposure: +1 EV doubles RGB before clamping; -1 EV halves it.
    let base_gray = RenderLayer::solid([0.4, 0.4, 0.4, 1.0]);
    let mut bright_gray = base_gray;
    bright_gray.grade.exposure = 1.0;
    let mut dark_gray = base_gray;
    dark_gray.grade.exposure = -1.0;

    let px_base = sample_center(&mut comp, base_gray);
    let px_bright = sample_center(&mut comp, bright_gray);
    let px_dark = sample_center(&mut comp, dark_gray);
    assert!(
        px_bright[0] > px_base[0] + 60,
        "+1 EV should substantially brighten mid-gray: base={px_base:?} bright={px_bright:?}"
    );
    assert!(
        px_dark[0] + 35 < px_base[0],
        "-1 EV should substantially darken mid-gray: base={px_base:?} dark={px_dark:?}"
    );

    // 2. Contrast: higher contrast pushes bright gray higher and dark gray lower.
    let mut hi_base = RenderLayer::solid([0.7, 0.7, 0.7, 1.0]);
    let px_hi_base = sample_center(&mut comp, hi_base);
    hi_base.grade.contrast = 1.5;
    let px_hi_contrast = sample_center(&mut comp, hi_base);

    let mut lo_base = RenderLayer::solid([0.3, 0.3, 0.3, 1.0]);
    let px_lo_base = sample_center(&mut comp, lo_base);
    lo_base.grade.contrast = 1.5;
    let px_lo_contrast = sample_center(&mut comp, lo_base);

    assert!(
        px_hi_contrast[0] > px_hi_base[0] + 15,
        "contrast 1.5 should lift >0.5 gray: base={px_hi_base:?} contrast={px_hi_contrast:?}"
    );
    assert!(
        px_lo_contrast[0] + 15 < px_lo_base[0],
        "contrast 1.5 should lower <0.5 gray: base={px_lo_base:?} contrast={px_lo_contrast:?}"
    );

    // 3. Saturation = 0.0 produces neutral grayscale from saturated red-orange.
    let mut desat = RenderLayer::solid([0.85, 0.25, 0.15, 1.0]);
    desat.grade.saturation = 0.0;
    let px_desat = sample_center(&mut comp, desat);
    assert!(
        px_desat[0].abs_diff(px_desat[1]) <= 1 && px_desat[1].abs_diff(px_desat[2]) <= 1,
        "saturation 0.0 must produce neutral grayscale, got {px_desat:?}"
    );
    assert!(
        px_desat[0] > 40 && px_desat[0] < 200,
        "desaturated color should preserve luma, got {px_desat:?}"
    );
}

#[test]
fn cjk_and_english_text_rasterizer_and_preview_offscreen_parity() {
    // System CJK font should be discoverable on macOS/Windows/Linux desktops.
    assert!(
        find_system_cjk_font_bytes().is_some(),
        "expected an OS CJK/system font to be discoverable on this host"
    );
    assert!(find_system_font_bytes("Helvetica").is_some());

    let mut rasterizer = TextRasterizer::new();
    assert!(rasterizer.has_font());

    let style = TextStyle {
        text: "你好 CollieCut\nPhase 1 Title".to_string(),
        font_name: String::new(),
        bold: true,
        size: 96.0,
        color: Rgba::WHITE,
        x: 0.5,
        y: 0.5,
        ..TextStyle::default()
    };

    let rt1 = rasterizer.rasterize(&style, 640, 360);
    let rt2 = rasterizer.rasterize(&style, 640, 360);
    assert_eq!(rt1.width, 640);
    assert_eq!(rt1.height, 360);
    assert_eq!(rt1.rgba.len(), 640 * 360 * 4);
    assert!(Arc::ptr_eq(&rt1, &rt2), "identical style/size must hit LRU cache");

    let opaque_white_pixels = rt1
        .rgba
        .chunks_exact(4)
        .filter(|p| p[3] > 200 && p[0] > 200 && p[1] > 200 && p[2] > 200)
        .count();
    let shadow_pixels = rt1
        .rgba
        .chunks_exact(4)
        .filter(|p| p[3] > 20 && p[0] < 40 && p[1] < 40 && p[2] < 40)
        .count();
    assert!(
        opaque_white_pixels > 500,
        "expected visible rasterized CJK + English glyphs, got {opaque_white_pixels} bright pixels"
    );
    assert!(
        shadow_pixels > 50,
        "expected subtle dark drop shadow pixels around glyphs, got {shadow_pixels}"
    );

    // Empty text and missing font must return transparent 1x1 safely without panicking.
    let empty_style = TextStyle {
        text: "   ".to_string(),
        ..style.clone()
    };
    let empty_rt = rasterizer.rasterize(&empty_style, 640, 360);
    assert_eq!((empty_rt.width, empty_rt.height), (1, 1));
    assert_eq!(empty_rt.rgba, vec![0, 0, 0, 0]);

    let mut no_font = TextRasterizer::from_font_arc(None);
    let missing_rt = no_font.rasterize(&style, 640, 360);
    assert_eq!((missing_rt.width, missing_rt.height), (1, 1));
    assert_eq!(missing_rt.rgba, vec![0, 0, 0, 0]);

    // Bounded LRU cache must never exceed MAX_TEXT_CACHE_ENTRIES (32).
    for i in 0..(MAX_TEXT_CACHE_ENTRIES + 12) {
        let s = TextStyle {
            text: format!("Line {i}"),
            ..style.clone()
        };
        let _ = rasterizer.rasterize(&s, 320, 180);
    }
    assert!(
        rasterizer.cache_len() <= MAX_TEXT_CACHE_ENTRIES,
        "LRU cache exceeded cap: {}",
        rasterizer.cache_len()
    );

    // Composite Solid + RGBA overlay + Text layer via BOTH render_layers_to_texture and render_layers_offscreen_rgba.
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .expect("wgpu adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("phase1-parity-device"),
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

    // Small RGBA badge overlay.
    let mut badge = vec![0u8; 32 * 32 * 4];
    for p in badge.chunks_exact_mut(4) {
        p.copy_from_slice(&[240, 90, 50, 200]);
    }
    let mut badge_layer = RenderLayer {
        source: LayerSource::Rgba {
            data: &badge,
            width: 32,
            height: 32,
        },
        opacity: 0.9,
        look: LookId::WarmFilm,
        grade: BasicGrade::default(),
        transform: LayerTransform {
            scale: 0.25,
            offset_x: -0.35,
            offset_y: -0.3,
        },
        apply_aspect_fit: true,
        effects: Default::default(),
        blend_mode: gpu_compositor::BlendMode::Normal,
        log_profile: project_model::LogProfile::None,
        custom_lut_path: None,
    };
    badge_layer.grade.contrast = 1.1;

    let text_layer = RenderLayer::rgba(&rt1.rgba, rt1.width, rt1.height);
    let layers = [
        RenderLayer::solid([0.1, 0.2, 0.35, 1.0]),
        badge_layer,
        text_layer,
    ];

    let offscreen = comp.render_layers_offscreen_rgba(640, 360, &layers).unwrap();

    // Render same layers to an Rgba8UnormSrgb preview texture and read back.
    let target_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("phase1-preview-target"),
        size: wgpu::Extent3d {
            width: 640,
            height: 360,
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
    comp.render_layers_to_texture(&view, 640, 360, &layers)
        .unwrap();

    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("phase1-preview-readback"),
        size: (640 * 4 * 360) as u64,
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
                bytes_per_row: Some(640 * 4),
                rows_per_image: Some(360),
            },
        },
        wgpu::Extent3d {
            width: 640,
            height: 360,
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
        "render_layers_to_texture and render_layers_offscreen_rgba must produce bit-identical pixels"
    );

    // Verify rendered output actually contains bright text pixels over the dark-blue solid.
    let bright_text_px = offscreen
        .chunks_exact(4)
        .filter(|p| p[0] > 220 && p[1] > 220 && p[2] > 220)
        .count();
    assert!(
        bright_text_px > 400,
        "expected bright composited text pixels in final frame, got {bright_text_px}"
    );
}
