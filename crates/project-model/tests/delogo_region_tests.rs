use project_model::{ClipEffects, DelogoRegion, DelogoTarget};

#[test]
fn legacy_delogo_json_stays_a_full_clip_watermark_box() {
    let legacy = r#"{"x":0.1,"y":0.2,"w":0.3,"h":0.4,"feather":0.02,"mode":"mosaic"}"#;
    let region: DelogoRegion = serde_json::from_str(legacy).expect("legacy delogo");
    assert_eq!(region.target, DelogoTarget::Watermark);
    assert!(region.is_full_clip_window());
    assert!(region.active_at_local_us(0));
    assert!(region.active_at_local_us(8_000_000));
    let stored = serde_json::to_string(&region).expect("serialize");
    assert!(!stored.contains("target"));
    assert!(!stored.contains("start_us"));
    assert!(!stored.contains("end_us"));
}

#[test]
fn subtitle_window_roundtrips_and_filters_by_clip_local_time() {
    let mut region = DelogoRegion::subtitle_band();
    region.set_window_secs(1.25, 3.5);
    let json = serde_json::to_string(&region).expect("serialize subtitle window");
    let back: DelogoRegion = serde_json::from_str(&json).expect("roundtrip");
    assert_eq!(back.target, DelogoTarget::Subtitle);
    assert!(!back.active_at_local_us(1_249_999));
    assert!(back.active_at_local_us(1_250_000));
    assert!(!back.active_at_local_us(3_500_000));

    let mut effects = ClipEffects::default();
    let mut corner = DelogoRegion::default();
    corner.clear_window();
    effects.set_delogos(&[back, corner]);
    let active = effects.active_delogos_at(2_000_000);
    assert_eq!(active.len(), 2);
    let only_corner = effects.active_delogos_at(4_000_000);
    assert_eq!(only_corner.len(), 1);
    assert_eq!(only_corner[0].target, DelogoTarget::Watermark);
}

#[test]
fn preview_drag_normalizes_and_rejects_a_tiny_box() {
    let drawn = DelogoRegion::from_normalized_drag(0.8, 0.9, 0.2, 0.7, DelogoTarget::Subtitle)
        .expect("large drag");
    assert!((drawn.x - 0.2).abs() < 1e-5);
    assert!((drawn.y - 0.7).abs() < 1e-5);
    assert!(drawn.w > 0.5);
    assert!(drawn.h > 0.15);
    assert_eq!(drawn.target, DelogoTarget::Subtitle);
    assert!(
        DelogoRegion::from_normalized_drag(0.4, 0.4, 0.405, 0.5, DelogoTarget::Watermark).is_none()
    );
    assert!(
        DelogoRegion::from_normalized_drag(f32::NAN, 0.1, 0.2, 0.2, DelogoTarget::Watermark)
            .is_none()
    );
}

#[test]
fn insert_delogo_fills_empty_slots_then_replaces_the_preferred_one() {
    let mut effects = ClipEffects::default();
    let first = effects.insert_delogo(0, DelogoRegion::default());
    let second = effects.insert_delogo(0, DelogoRegion::subtitle_band());
    assert_eq!(first, 0);
    assert_eq!(second, 1);
    assert_eq!(
        effects.delogo_at_slot(1).expect("subtitle slot").target,
        DelogoTarget::Subtitle
    );

    effects.set_delogos(&[
        DelogoRegion::default(),
        DelogoRegion::default(),
        DelogoRegion::default(),
        DelogoRegion::default(),
    ]);
    let mut replacement = DelogoRegion::subtitle_band();
    replacement.set_window_secs(0.0, 2.0);
    let slot = effects.insert_delogo(2, replacement);
    assert_eq!(slot, 2);
    assert_eq!(
        effects.delogo_at_slot(2).expect("replaced").target,
        DelogoTarget::Subtitle
    );
    assert!(!effects.delogo_at_slot(2).unwrap().is_full_clip_window());
}

#[test]
fn optional_custom_window_requires_a_forward_range() {
    let region =
        DelogoRegion::default().with_optional_custom(Some("subtitle"), Some(1.0), Some(0.5));
    assert_eq!(region.target, DelogoTarget::Subtitle);
    assert!(region.is_full_clip_window());

    let windowed =
        DelogoRegion::default().with_optional_custom(Some("hard_subtitle"), Some(0.0), Some(1.5));
    assert_eq!(windowed.target, DelogoTarget::Subtitle);
    assert!(windowed.active_at_local_us(0));
    assert!(!windowed.active_at_local_us(1_500_000));
}
