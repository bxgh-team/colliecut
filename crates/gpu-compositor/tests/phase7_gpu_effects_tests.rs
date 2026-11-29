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
