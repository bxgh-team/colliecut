use std::path::Path;

use media_analyzer::{build_scene_tags_from_cues, extract_rgba_cues};
use project_model::MediaKind;

#[test]
fn scene_tags_detect_outdoor_sky_grass_and_bilingual_collie_synonyms() {
    // 64x36 frame: top half bright blue sky, bottom half lush green grass.
    let w = 64u32;
    let h = 36u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            if y < h / 2 {
                rgba[idx] = 80;
                rgba[idx + 1] = 155;
                rgba[idx + 2] = 240;
                rgba[idx + 3] = 255;
            } else {
                rgba[idx] = 45;
                rgba[idx + 1] = 175;
                rgba[idx + 2] = 55;
                rgba[idx + 3] = 255;
            }
        }
    }

    let cues = extract_rgba_cues(&rgba, w, h, 1.5);
    let report = build_scene_tags_from_cues(
        Path::new("/clips/collie/border_collie_park.mp4"),
        MediaKind::Video,
        1920,
        1080,
        &[cues],
    );

    assert!(report.matches("边牧"), "note: {}", report.summary_note);
    assert!(report.matches("dog"));
    assert!(report.matches("outdoor"));
    assert!(report.matches("草地"));
    assert!(report.matches("landscape"));
    assert!(!report.moments_for("sky").is_empty());
}

#[test]
fn scene_tags_detect_night_and_vertical_portrait() {
    let w = 36u32;
    let h = 64u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for px in rgba.chunks_exact_mut(4) {
        px[0] = 18;
        px[1] = 20;
        px[2] = 28;
        px[3] = 255;
    }
    let cues = extract_rgba_cues(&rgba, w, h, 0.5);
    let report = build_scene_tags_from_cues(
        Path::new("/clips/night_city_vlog.mp4"),
        MediaKind::Video,
        1080,
        1920,
        &[cues],
    );
    assert!(report.matches("night"));
    assert!(report.matches("夜景"));
    assert!(report.matches("vertical"));
    assert!(report.matches("竖屏"));
    assert!(report.matches("口播"));
}
