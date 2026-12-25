use std::collections::HashSet;

use project_model::{
    AssetId, ClipKind, ClipTransform, MediaAsset, MediaKind, Project, SpeedRamp, ZoomMode,
    ZoomMove, time::FrameRate,
};

fn video_asset(name: &str, dur_us: i64) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: format!("/tmp/{name}"),
        relative_path: Some(name.into()),
        name: name.into(),
        kind: MediaKind::Video,
        duration_us: dur_us,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    }
}

#[test]
fn zoom_move_interpolates_smoothly_and_shifts_across_trim_and_split() {
    let zm = ZoomMove::starter(ZoomMode::InOut, 4.0);
    let xform = ClipTransform {
        scale: 1.4,
        x: 0.1,
        y: -0.05,
        zoom: Some(zm),
    };
    let at_start = xform.evaluate_at_us(0);
    assert!((at_start.scale - 1.0).abs() < 1e-4);
    let at_mid = xform.evaluate_at_us(2_000_000);
    assert!((at_mid.scale - 1.4).abs() < 1e-4);
    assert!((at_mid.x - 0.1).abs() < 1e-4);
    let at_end = xform.evaluate_at_us(4_000_000);
    assert!((at_end.scale - 1.0).abs() < 1e-4);

    // Splitting at 2.0s shifts right half's zoom points cleanly
    let mut project = Project::new("ZoomSplit");
    let aid = project.add_asset(video_asset("clip.mp4", 4_000_000));
    let ids = project.append_asset(&aid);
    let vid = ids
        .into_iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .unwrap();
    project.clip_mut(&vid).unwrap().transform = Some(xform);

    let right_ids = project.split_clips_at(&HashSet::from([vid.clone()]), 2_000_000);
    let right_vid = right_ids
        .into_iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .unwrap();
    let right_zoom = project.clip(&right_vid).unwrap().transform.unwrap().zoom.unwrap();
    assert!((right_zoom.p4 - 2.0).abs() < 1e-6);
    // At start of right half (u=0 -> original t=2.0s), zoom is still zoomed-in (1.0)
    assert!((right_zoom.amount_at(0.0) - 1.0).abs() < 1e-4);
    // At end of right half (u=2.0s -> original t=4.0s), zoom returns to 0.0
    assert!(right_zoom.amount_at(2.0).abs() < 1e-4);
}

#[test]
fn speed_ramp_log_easing_and_simpson_inverse_roundtrip_sub_microsecond() {
    let ramp = SpeedRamp::hero_slowmo(0.0, 4.0);
    assert!((ramp.speed_at(0.0, 0.5) - 2.5).abs() < 1e-6);
    assert!((ramp.speed_at(2.0, 0.5) - 0.5).abs() < 1e-6);
    assert!((ramp.speed_at(4.0, 0.5) - 2.5).abs() < 1e-6);

    // Exact bidirectional integration roundtrip
    for s1 in [0.25, 0.9, 1.8, 2.7, 3.6, 4.0] {
        let tl_dt = ramp.timeline_span(0.0, s1, 0.5);
        let recovered = ramp.source_after(0.0, tl_dt, 0.5);
        assert!(
            (recovered - s1).abs() < 1e-6,
            "s1={s1}, tl_dt={tl_dt}, recovered={recovered}"
        );
    }

    // Applying a speed ramp onto a clip recalculates duration cleanly
    let mut project = Project::new("Ramp");
    let aid = project.add_asset(video_asset("action.mp4", 4_000_000));
    let ids = project.append_asset(&aid);
    let vid = ids
        .into_iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .unwrap();
    assert!(project.set_clip_speed_ramp(&vid, Some(ramp), Some(0.5)));
    let clip = project.clip(&vid).unwrap();
    assert!(clip.speed_ramp.is_some());
    // Middle slow-mo 0.5x makes total timeline duration > 4.0s (fast edges + slow middle)
    assert!(clip.duration_us > 4_000_000);
    assert!((clip.source_span_us() - 4_000_000).abs() < 5_000);
}

#[test]
fn reverse_clip_and_insert_freeze_frame_preserve_av_sync_and_timestamps() {
    let mut project = Project::new("TimeFx");
    let aid = project.add_asset(video_asset("dog.mp4", 4_000_000));
    let ids = project.append_asset(&aid);
    let vid = ids
        .into_iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .unwrap();

    // Reverse toggles both video and linked audio
    assert!(project.reverse_clip(&vid));
    assert!(project.clips.iter().all(|c| c.reversed));
    let rev_clip = project.clip(&vid).unwrap();
    assert_eq!(rev_clip.source_time_at_us(0), 4_000_000);
    assert_eq!(rev_clip.source_time_at_us(1_000_000), 3_000_000);
    assert_eq!(rev_clip.source_time_at_us(4_000_000), 0);

    // Toggle back to normal and insert a 1.5s freeze frame at t=2.0s
    assert!(project.reverse_clip(&vid));
    let freeze_id = project
        .insert_freeze_frame(&vid, 2_000_000, 1_500_000)
        .expect("freeze frame inserted");
    let freeze = project.clip(&freeze_id).unwrap();
    assert_eq!(freeze.start_us, 2_000_000);
    assert_eq!(freeze.duration_us, 1_500_000);
    assert_eq!(freeze.freeze_frame_us, Some(2_000_000));
    assert_eq!(freeze.source_time_at_us(2_000_000), 2_000_000);
    assert_eq!(freeze.source_time_at_us(3_400_000), 2_000_000);
    // Total project duration grew cleanly from 4.0s to 5.5s!
    assert_eq!(project.duration_us(), 5_500_000);
}

#[test]
fn speed_ramp_presets_and_timeline_range_ramp_compute_valid_durations() {
    use project_model::SpeedRampPreset;

    let mut project = Project::new("RampRange");
    let aid = project.add_asset(video_asset("ramp.mp4", 10_000_000));
    let ids = project.append_asset(&aid);
    let vid = ids
        .into_iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .unwrap();

    for preset in SpeedRampPreset::ALL {
        let (ramp, mid) = preset.build(0.0, 10.0);
        let span = ramp.timeline_span(0.0, 10.0, mid);
        assert!(span > 1.0 && span < 45.0, "preset {preset:?} span out of bounds: {span}");
    }

    // Apply 3.0x fast-forward strictly to [3s, 7s] while keeping surrounding footage at 1.0x.
    assert!(project.apply_speed_ramp_to_timeline_range(&vid, 3_000_000, 7_000_000, 3.0, 1.0, 0.35));
    let fast_dur = project.clip(&vid).unwrap().duration_us;
    assert!(
        fast_dur < 8_500_000 && fast_dur > 6_000_000,
        "fast middle segment should shorten 10s clip cleanly (got {fast_dur}us)"
    );

    // Reset back to 1x and apply 0.4x slow-mo strictly to [2s, 5s].
    assert!(project.set_clip_speed_ramp(&vid, None, Some(1.0)));
    assert!(project.apply_speed_ramp_to_timeline_range(&vid, 2_000_000, 5_000_000, 0.4, 1.0, 0.35));
    let slow_dur = project.clip(&vid).unwrap().duration_us;
    assert!(
        slow_dur > 12_500_000 && slow_dur < 16_500_000,
        "slow-mo middle segment should lengthen 10s clip cleanly (got {slow_dur}us)"
    );
}
