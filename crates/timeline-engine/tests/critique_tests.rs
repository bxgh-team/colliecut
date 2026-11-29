use media_engine::DecodeBackend;
use project_model::time::MICROS_PER_SEC;
use project_model::{Clip, ClipKind, Project, Rgba};
use timeline_engine::{
    CritiqueIssueKind, apply_self_critique_fixes, audit_project_visual_and_audio,
};

#[test]
fn visual_self_critique_detects_gap_black_frame_overflow_and_auto_fixes_score() {
    let mut proj = Project::new("CritiqueTest");
    proj.width = 1080;
    proj.height = 1920;
    let v1 = proj.video_tracks[0].id.clone();
    let v2 = proj.video_tracks[1].id.clone();

    // Clip 1: nice mid-gray solid at 0..2s
    let mut c1 = Clip::new(v1.clone(), ClipKind::Solid, None, 0, 2 * MICROS_PER_SEC);
    c1.color = Rgba::new(0.45, 0.50, 0.55, 1.0);
    proj.clips.push(c1);

    // Deliberate 1.5s black gap between 2.0s and 3.5s!
    let mut c2 = Clip::new(
        v1.clone(),
        ClipKind::Solid,
        None,
        3_500_000,
        2 * MICROS_PER_SEC,
    );
    c2.color = Rgba::new(0.45, 0.50, 0.55, 1.0);
    proj.clips.push(c2);

    // Oversized title for 9:16 + unsafe caption Y
    let mut title = Clip::new(v2, ClipKind::Text, None, 0, 2 * MICROS_PER_SEC);
    title.text.text = "Super Long Vertical Title Text".to_string();
    title.text.size = 150.0;
    proj.clips.push(title);
    proj.enable_captions(None);
    proj.captions.as_mut().unwrap().style.y = 0.94;

    let before =
        audit_project_visual_and_audio(&proj, None, DecodeBackend::Software, 6).expect("audit");
    assert!(before.score < 90, "expected issues before fix: {before:?}");
    assert!(before
        .issues
        .iter()
        .any(|i| i.kind == CritiqueIssueKind::TimelineGap));
    assert!(before
        .issues
        .iter()
        .any(|i| i.kind == CritiqueIssueKind::TitleOverflowRisk));
    assert!(before
        .issues
        .iter()
        .any(|i| i.kind == CritiqueIssueKind::CaptionSafeZone));

    let repairs = apply_self_critique_fixes(&mut proj, &before, None);
    assert!(repairs.len() >= 3, "repairs: {repairs:?}");

    let after =
        audit_project_visual_and_audio(&proj, None, DecodeBackend::Software, 6).expect("re-audit");
    assert!(
        after.score > before.score,
        "expected score improvement: before={} after={} ({:?})",
        before.score,
        after.score,
        after.issues
    );
}
