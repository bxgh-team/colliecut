use gpu_compositor::{
    GpuCompositor, LayerEffects, RenderLayer, bake_composed_lut3d, log_channel_to_rec709,
    parse_cube_lut_str,
};
use project_model::LogProfile;

#[test]
fn parses_cube_3d_lut_and_log_idt_curves() {
    // 2x2x2 invert-red-blue swap LUT
    let cube_txt = r#"
TITLE "Swap RB"
LUT_3D_SIZE 2
DOMAIN_MIN 0.0 0.0 0.0
DOMAIN_MAX 1.0 1.0 1.0
0.0 0.0 0.0
0.0 0.0 1.0
0.0 1.0 0.0
0.0 1.0 1.0
1.0 0.0 0.0
1.0 0.0 1.0
1.0 1.0 0.0
1.0 1.0 1.0
"#;
    let lut = parse_cube_lut_str(cube_txt).expect("valid .cube");
    assert_eq!(lut.title.as_deref(), Some("Swap RB"));
    assert_eq!(lut.size, 2);
    let swapped = lut.sample([1.0, 0.0, 0.0]);
    assert!(swapped[2] > 0.99 && swapped[0] < 0.01);

    // Camera Log profiles lift mid-gray monotonically into Rec.709 without NaN.
    for profile in [
        LogProfile::AppleLog,
        LogProfile::SonySLog3,
        LogProfile::DjiDLogM,
    ] {
        let low = log_channel_to_rec709(profile, 0.15);
        let mid = log_channel_to_rec709(profile, 0.45);
        let hi = log_channel_to_rec709(profile, 0.85);
        assert!(low < mid && mid < hi, "{profile:?}: {low} {mid} {hi}");
    }

    let baked = bake_composed_lut3d(
        LogProfile::AppleLog,
        gpu_compositor::LookId::None,
        Some(&lut),
        9,
    );
    assert_eq!(baked.len(), 9 * 9 * 9 * 4);
}

#[test]
fn gpu_shader_renders_chroma_key_rounded_corners_vignette_grain_and_transitions() {
    let mut comp = GpuCompositor::new_headless().expect("headless GPU compositor");

    // 1. Chroma Key test: studio green top layer over bright red background -> red shows through!
    let bg = RenderLayer::solid([1.0, 0.0, 0.0, 1.0]);
    let mut green_fg = RenderLayer::solid([0.0, 0.70, 0.25, 1.0]);
    green_fg.effects = LayerEffects {
        chroma_key_enabled: true,
        chroma_key_rgb: [0.0, 0.694, 0.251],
        chroma_key_tolerance: 0.25,
        chroma_key_softness: 0.08,
        ..Default::default()
    };
    let rgba = comp
        .render_layers_offscreen_rgba(64, 64, &[bg, green_fg])
        .expect("chroma key render");
    let center = ((32 * 64 + 32) * 4) as usize;
    assert!(
        rgba[center] > 200 && rgba[center + 1] < 40,
        "red bg should show through keyed green: {:?}",
        &rgba[center..center + 4]
    );

    // 2. Vignette + Corner Radius + Film Grain + WhipPan & ZoomBlur compile and run cleanly!
    let mut fx_layer = RenderLayer::solid([0.8, 0.8, 0.8, 1.0]);
    fx_layer.effects = LayerEffects {
        rotation_rad: 0.15,
        vignette: 0.9,
        film_grain: 0.4,
        grain_seed: 3.0,
        corner_radius: 0.25,
        ..Default::default()
    };
    let fx_rgba = comp
        .render_layers_offscreen_rgba(64, 64, &[fx_layer])
        .expect("fx render");
    // Corner pixel (0,0) should be masked to black canvas by rounded corner + rotation,
    // while center pixel stays bright!
    assert!(
        fx_rgba[0] < 10 && fx_rgba[1] < 10 && fx_rgba[2] < 10,
        "corner should be masked to black canvas: {:?}",
        &fx_rgba[0..4]
    );
    assert!(fx_rgba[center] > 120, "center should remain lit: {}", fx_rgba[center]);

    // WhipPan & ZoomBlur transitions execute cleanly.
    for mode in [1u32, 2u32] {
        let mut tr_layer = RenderLayer::solid([0.4, 0.6, 0.9, 1.0]);
        tr_layer.effects.transition_mode = mode;
        tr_layer.effects.transition_progress = 0.5;
        let out = comp
            .render_layers_offscreen_rgba(64, 64, &[bg, tr_layer])
            .expect("transition render");
        assert_eq!(out.len(), 64 * 64 * 4);
    }
}

#[test]
fn gpu_delogo_edge_inpaint_erases_bright_watermark_on_dark_background() {
    let mut comp = GpuCompositor::new_headless().expect("headless GPU compositor");
    let (w, h) = (128u32, 128u32);
    // Deep forest green background with a harsh bright white watermark box in the top-right quadrant.
    let mut src_rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let in_wm = (76..114).contains(&x) && (16..38).contains(&y);
            if in_wm {
                src_rgba[idx] = 250;
                src_rgba[idx + 1] = 250;
                src_rgba[idx + 2] = 250;
                src_rgba[idx + 3] = 255;
            } else {
                src_rgba[idx] = 22;
                src_rgba[idx + 1] = 68;
                src_rgba[idx + 2] = 36;
                src_rgba[idx + 3] = 255;
            }
        }
    }

    let mut layer = RenderLayer::rgba(&src_rgba, w, h);
    layer.effects.delogo_mode = 1; // EdgeInpaint (Coons patch)
    layer.effects.delogo_rect = [74.0 / 128.0, 14.0 / 128.0, 42.0 / 128.0, 26.0 / 128.0];
    layer.effects.delogo_feather = 0.01;

    let out = comp
        .render_layers_offscreen_rgba(w, h, &[layer])
        .expect("delogo render");
    // Center of the erased watermark at (95, 27) must match the dark green background, NOT white!
    let wm_center = ((27 * w + 95) * 4) as usize;
    assert!(
        out[wm_center] < 45 && out[wm_center + 1] < 95 && out[wm_center + 2] < 60,
        "watermark center should be cleanly inpainted to dark green, got {:?}",
        &out[wm_center..wm_center + 4]
    );

    // SoftBlur (mode 2) and Mosaic (mode 3) also run cleanly.
    for mode in [2u32, 3u32] {
        let mut l2 = RenderLayer::rgba(&src_rgba, w, h);
        l2.effects.delogo_mode = mode;
        l2.effects.delogo_rect = layer.effects.delogo_rect;
        let rendered = comp
            .render_layers_offscreen_rgba(w, h, &[l2])
            .expect("delogo alt mode render");
        assert_eq!(rendered.len(), (w * h * 4) as usize);
    }
}

#[test]
fn gpu_multi_delogo_erases_top_left_and_top_right_simultaneously() {
    let mut comp = GpuCompositor::new_headless().expect("headless GPU compositor");
    let (w, h) = (128u32, 128u32);
    let mut src_rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let in_tl = (10..38).contains(&x) && (10..28).contains(&y);
            let in_tr = (88..118).contains(&x) && (10..28).contains(&y);
            if in_tl || in_tr {
                src_rgba[idx] = 252;
                src_rgba[idx + 1] = 252;
                src_rgba[idx + 2] = 252;
                src_rgba[idx + 3] = 255;
            } else {
                src_rgba[idx] = 24;
                src_rgba[idx + 1] = 48;
                src_rgba[idx + 2] = 88;
                src_rgba[idx + 3] = 255;
            }
        }
    }

    let mut layer = RenderLayer::rgba(&src_rgba, w, h);
    // Slot 0: top-left watermark
    layer.effects.delogo_mode = 1;
    layer.effects.delogo_rect = [8.0 / 128.0, 8.0 / 128.0, 32.0 / 128.0, 22.0 / 128.0];
    layer.effects.delogo_feather = 0.01;
    // Extra slot 0: top-right watermark
    layer.effects.extra_delogo_rects[0] = [86.0 / 128.0, 8.0 / 128.0, 34.0 / 128.0, 22.0 / 128.0];
    layer.effects.extra_delogo_params[0] = [1.0, 0.01, 0.0, 0.0];

    let out = comp
        .render_layers_offscreen_rgba(w, h, &[layer])
        .expect("multi-delogo render");

    let tl_center = ((19 * w + 24) * 4) as usize;
    let tr_center = ((19 * w + 103) * 4) as usize;
    assert!(
        out[tl_center] < 50 && out[tl_center + 1] < 75 && out[tl_center + 2] > 60,
        "top-left watermark should be inpainted to navy blue, got {:?}",
        &out[tl_center..tl_center + 4]
    );
    assert!(
        out[tr_center] < 50 && out[tr_center + 1] < 75 && out[tr_center + 2] > 60,
        "top-right watermark should be inpainted to navy blue, got {:?}",
        &out[tr_center..tr_center + 4]
    );
}
