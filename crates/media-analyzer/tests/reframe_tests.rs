use media_analyzer::{auto_reframe_project, compute_frame_saliency_center};
use media_engine::DecodeBackend;
use project_model::time::{FrameRate, MICROS_PER_SEC};
use project_model::{AspectPreset, Clip, ClipKind, MediaAsset, MediaKind, Project};

#[test]
fn saliency_tracker_locates_off_center_subject_and_reframes_to_9x16() {
    // 64x36 frame: uniform dark blue-gray background with a bright high-contrast subject on the RIGHT (x ≈ 0.80).
    let w = 64u32;
    let h = 36u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let in_subject = (46..=56).contains(&x) && (10..=26).contains(&y);
            if in_subject {
                let stripe = if (x + y) % 2 == 0 { 245 } else { 20 };
                rgba[i] = stripe;
                rgba[i + 1] = 210;
                rgba[i + 2] = 175;
                rgba[i + 3] = 255;
            } else {
                rgba[i] = 25;
                rgba[i + 1] = 35;
                rgba[i + 2] = 50;
                rgba[i + 3] = 255;
            }
        }
    }

    let (cx, _cy, conf) = compute_frame_saliency_center(&rgba, w, h);
    assert!(cx > 0.65, "expected subject on right side, got cx={cx}");
    assert!(conf > 0.25, "expected solid confidence, got conf={conf}");

    // Write synthetic PNG to temp file and run auto_reframe_project to 9:16!
    let tmp_png = std::env::temp_dir().join("colliecut_reframe_subject.png");
    image::save_buffer(&tmp_png, &rgba, w, h, image::ColorType::Rgba8).expect("save png");

    let mut proj = Project::new("ReframeTest");
    let aid = proj.add_asset(MediaAsset {
        id: Default::default(),
        path: tmp_png.to_string_lossy().into_owned(),
        relative_path: None,
        name: "subject.png".to_string(),
        kind: MediaKind::Image,
        duration_us: 3 * MICROS_PER_SEC,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: false,
    });
    let cid = proj.append_asset(&aid).into_iter().next().unwrap();

    // Add oversized title + captions to verify safe-zone adaptation.
    let v2 = proj.video_tracks[1].id.clone();
    let mut title = Clip::new(v2, ClipKind::Text, None, 0, 2 * MICROS_PER_SEC);
    title.text.text = "Border Collie Smart".to_string();
    title.text.size = 130.0;
    let tid = title.id.clone();
    proj.clips.push(title);
    proj.enable_captions(None);

    let report = auto_reframe_project(
        &mut proj,
        AspectPreset::Vertical9x16,
        true,
        DecodeBackend::Software,
    );
    let _ = std::fs::remove_file(&tmp_png);

    assert_eq!(report.target_width, 1080);
    assert_eq!(report.target_height, 1920);
    assert_eq!(report.reframed_clips, vec![cid.clone()]);
    assert!(report.total_keyframes_created >= 1);
    assert_eq!(report.titles_adjusted, 1);
    assert!(report.captions_adjusted);

    // Subject was on right (cx > 0.65), so X keyframe must pan LEFT (< 0.0) to center it!
    let kf_x = proj
        .clip(&cid)
        .unwrap()
        .keyframes
        .as_ref()
        .unwrap()
        .x
        .evaluate(0)
        .unwrap();
    assert!(kf_x < -0.1, "expected negative pan X to center right subject, got {kf_x}");
    assert!(proj.clip(&tid).unwrap().text.size <= 82.0);
    assert!((proj.captions.as_ref().unwrap().style.y - 0.76).abs() < 1e-4);
}
