use std::collections::HashSet;

use project_model::{
    ClipEffects, ClipKeyframes, ColorPipeline, EasingKind, LogProfile, MarkerTint, MediaAsset,
    MediaKind, Project, Transition, TransitionKind, export_edl, export_fcpxml, import_fcpxml,
    time::{FrameRate, MICROS_PER_SEC},
};

fn sample_video(name: &str, secs: i64) -> MediaAsset {
    MediaAsset {
        id: Default::default(),
        path: format!("/media/{name}"),
        relative_path: None,
        name: name.to_string(),
        kind: MediaKind::Video,
        duration_us: secs * MICROS_PER_SEC,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    }
}

#[test]
fn bezier_keyframes_evaluate_accurately_and_split_continuously() {
    let mut proj = Project::new("Keyframes");
    let aid = proj.add_asset(sample_video("hero.mp4", 6));
    let cid = proj.append_asset(&aid).into_iter().next().unwrap();

    let mut kf = ClipKeyframes::default();
    kf.scale.set_point(0, 1.0, EasingKind::EaseInOut);
    kf.scale
        .set_point(4 * MICROS_PER_SEC, 2.0, EasingKind::Linear);
    kf.rotation_deg.set_point(
        0,
        0.0,
        EasingKind::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        },
    );
    kf.rotation_deg
        .set_point(4 * MICROS_PER_SEC, 90.0, EasingKind::Linear);
    kf.opacity.set_point(0, 0.5, EasingKind::Hold);
    kf.opacity
        .set_point(2 * MICROS_PER_SEC, 1.0, EasingKind::Linear);

    let mid_scale = kf.scale.evaluate(2 * MICROS_PER_SEC).unwrap();
    assert!((mid_scale - 1.5).abs() < 0.02, "mid_scale={mid_scale}");
    assert!((kf.opacity.evaluate(MICROS_PER_SEC).unwrap() - 0.5).abs() < 1e-4);
    assert!((kf.opacity.evaluate(2 * MICROS_PER_SEC).unwrap() - 1.0).abs() < 1e-4);

    proj.clip_mut(&cid).unwrap().keyframes = Some(kf);

    // Split at 2s and confirm both halves preserve continuity at the cut boundary.
    let created = proj.split_clips_at(&HashSet::from([cid.clone()]), 2 * MICROS_PER_SEC);
    assert!(!created.is_empty());
    let right_id = created
        .iter()
        .find(|id| proj.clip(id).unwrap().kind == project_model::ClipKind::Video)
        .unwrap();
    let left_end = proj
        .clip(&cid)
        .unwrap()
        .keyframes
        .as_ref()
        .unwrap()
        .scale
        .evaluate(2 * MICROS_PER_SEC)
        .unwrap();
    let right_start = proj
        .clip(right_id)
        .unwrap()
        .keyframes
        .as_ref()
        .unwrap()
        .scale
        .evaluate(0)
        .unwrap();
    assert!((left_end - right_start).abs() < 0.01);
}

#[test]
fn fcpxml_and_edl_interchange_roundtrip_and_effects_serialize() {
    let mut proj = Project::new("CollieCut Cinema");
    let a1 = proj.add_asset(sample_video("collie_run.mp4", 4));
    let a2 = proj.add_asset(sample_video("collie_jump.mp4", 4));
    let c1 = proj.append_asset(&a1).into_iter().next().unwrap();
    let c2 = proj.append_asset(&a2).into_iter().next().unwrap();
    proj.clip_mut(&c2).unwrap().transition_in = Some(Transition {
        kind: TransitionKind::WhipPan,
        duration_us: 400_000,
    });
    proj.clip_mut(&c1).unwrap().effects = Some(ClipEffects {
        vignette: 0.35,
        film_grain: 0.2,
        corner_radius: 0.08,
        chroma_key_enabled: true,
        ..Default::default()
    });
    proj.clip_mut(&c1).unwrap().color_pipeline = Some(ColorPipeline {
        log_profile: LogProfile::AppleLog,
        custom_lut_path: Some("/luts/cinema.cube".to_string()),
        lut_intensity: 0.85,
    });
    proj.add_marker(2 * MICROS_PER_SEC, "Beat Drop", MarkerTint::Yellow);

    let xml = export_fcpxml(&proj);
    assert!(xml.contains("<fcpxml version=\"1.10\">"));
    assert!(xml.contains("collie_run.mp4"));
    assert!(xml.contains("collie_jump.mp4"));
    assert!(xml.contains("Beat Drop"));

    let reimported = import_fcpxml(&xml, "Reimported");
    assert_eq!(reimported.assets.len(), 2);
    assert_eq!(reimported.clips.len(), 2);

    let edl = export_edl(&proj);
    assert!(edl.contains("TITLE: COLLIECUT CINEMA"));
    assert!(edl.contains("FROM CLIP NAME: collie_run.mp4"));
    assert!(edl.contains("FROM CLIP NAME: collie_jump.mp4"));
    assert!(edl.contains("D    012"));

    // Active video layers inside WhipPan window expose WhipPan transition metadata.
    let layers = proj.active_video_layers_at(4 * MICROS_PER_SEC + 200_000);
    assert!(
        layers
            .iter()
            .any(|l| matches!(l.active_transition, Some((TransitionKind::WhipPan, p)) if p > 0.2 && p < 0.8)),
        "layers: {layers:?}"
    );
}
