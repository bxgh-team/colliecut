use std::collections::HashSet;

use project_model::{
    Clip, ClipKind, MarkerTint, MediaAsset, MediaKind, Project, Rgba, time::FrameRate,
};

fn dummy_asset(name: &str) -> MediaAsset {
    MediaAsset {
        id: Default::default(),
        path: format!("/tmp/{name}"),
        relative_path: None,
        name: name.to_string(),
        kind: MediaKind::Video,
        duration_us: 4_000_000,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    }
}

#[test]
fn media_folders_crud_and_asset_assignment_roundtrip() {
    let mut proj = Project::new("Folders");
    let a1 = proj.add_asset(dummy_asset("a_roll.mp4"));
    let a2 = proj.add_asset(dummy_asset("b_roll.mp4"));

    let f_aroll = proj.create_media_folder("A-Roll");
    let f_dup = proj.create_media_folder("a-roll");
    assert_eq!(f_aroll, f_dup, "case-insensitive duplicate reuses folder");

    let f_broll = proj.create_media_folder("B-Roll");
    assert!(proj.assign_asset_to_folder(&a1, Some(&f_aroll)));
    assert!(proj.assign_asset_to_folder(&a2, Some(&f_broll)));
    assert_eq!(proj.asset_folder(&a1).map(|f| f.name.as_str()), Some("A-Roll"));

    // Moving a1 to B-Roll removes it from A-Roll automatically.
    assert!(proj.assign_asset_to_folder(&a1, Some(&f_broll)));
    assert_eq!(proj.asset_folder(&a1).map(|f| f.id.clone()), Some(f_broll.clone()));
    assert!(proj.media_folders[0].asset_ids.is_empty());

    assert!(proj.rename_media_folder(&f_broll, "Highlights"));
    assert_eq!(proj.asset_folder(&a2).map(|f| f.name.as_str()), Some("Highlights"));

    assert!(proj.delete_media_folder(&f_broll));
    assert!(proj.asset_folder(&a1).is_none());
    assert_eq!(proj.assets.len(), 2, "deleting folder preserves assets");
}

#[test]
fn title_style_solid_color_track_flags_and_delete_markers_work() {
    let mut proj = Project::new("Phase6Ops");
    let v1_id = proj.video_tracks[0].id.clone();
    let mut title_clip = Clip::new(v1_id.clone(), ClipKind::Text, None, 0, 2_000_000);
    title_clip.text.text = "Hello".to_string();
    let title_id = title_clip.id.clone();
    proj.clips.push(title_clip);
    assert!(proj.set_title_style(
        &title_id,
        Some("Smart Collie".to_string()),
        Some("Inter".to_string()),
        Some(false),
        Some(140.0),
        Some(Rgba::new(1.0, 0.8, 0.1, 1.0)),
        Some(0.5),
        Some(0.85),
    ));
    let tclip = proj.clip(&title_id).unwrap();
    let style = &tclip.text;
    assert_eq!(style.text, "Smart Collie");
    assert!((style.size - 140.0).abs() < 1e-4);
    assert!((style.y - 0.85).abs() < 1e-4);

    let mut solid_clip = Clip::new(v1_id.clone(), ClipKind::Solid, None, 2_000_000, 1_500_000);
    solid_clip.color = Rgba::BLACK;
    let solid_id = solid_clip.id.clone();
    proj.clips.push(solid_clip);
    assert_eq!(proj.clip(&solid_id).unwrap().kind, ClipKind::Solid);
    assert!(proj.set_solid_color(&solid_id, Rgba::new(0.2, 0.4, 0.9, 1.0)));
    assert!((proj.clip(&solid_id).unwrap().color.b - 0.9).abs() < 1e-4);

    assert!(proj.set_track_flags(&v1_id, Some(true), None, None, Some(true), None));
    assert!(proj.video_tracks[0].hidden);
    assert!(proj.video_tracks[0].locked);

    let m1 = proj.add_marker(500_000, "Beat 1", MarkerTint::Yellow);
    let _m2 = proj.add_marker(2_000_000, "Beat 2", MarkerTint::Blue);
    let _m3 = proj.add_marker(5_000_000, "Beat 3", MarkerTint::Red);
    assert_eq!(proj.delete_markers(Some(&HashSet::from([m1])), None), 1);
    assert_eq!(proj.delete_markers(None, Some((1_500_000, 2_500_000))), 1);
    assert_eq!(proj.markers.len(), 1);
    assert_eq!(proj.delete_markers(None, None), 1);
    assert!(proj.markers.is_empty());
}
