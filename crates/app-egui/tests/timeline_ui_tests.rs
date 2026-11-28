use std::collections::{HashMap, HashSet};

use app_egui::shortcuts::{
    ShortcutEvent, ShortcutModifiers, apply_shortcut, resolve_shortcut_key,
};
use app_egui::state::{EditTool, EditorState, MAX_ZOOM_PX_PER_SEC, MIN_ZOOM_PX_PER_SEC};
use app_egui::ui::UiActions;
use app_egui::ui::timeline::{
    ClipHitZone, SNAP_THRESHOLD_PX, TIMELINE_DRAG_OWNER, TimelineInteraction,
    classify_clip_hit_zone, compute_ruler_scrub_seek, fit_zoom_for_duration, format_ruler_label,
    resolve_media_drop_track, resolve_vertical_move_tracks, scrub_readout_pill_rect,
    select_ruler_tick_interval, snap_clip_span_us, snap_time_us, us_to_x, waveform_slice_range,
    x_to_us, zoom_around_x,
};
use egui::{Key, Rect, pos2, vec2};
use project_model::time::{FrameRate, MICROS_PER_SEC};
use project_model::{Project, Rgba, TrackKind};

#[test]
fn us_and_pixel_coordinate_conversion_roundtrips_with_scroll_and_zoom() {
    let lane_left = 140.0;
    let scroll_x = 120.0;
    let zoom = 80.0; // 80 px/sec

    // At t = 2.0s: x = 140 + 160 - 120 = 180
    let x = us_to_x(2 * MICROS_PER_SEC, lane_left, scroll_x, zoom);
    assert!((x - 180.0).abs() < 1e-3);

    let t = x_to_us(x, lane_left, scroll_x, zoom);
    assert!((t - 2 * MICROS_PER_SEC).abs() <= 1);

    // At t = 0s with no scroll: x == lane_left
    assert!((us_to_x(0, lane_left, 0.0, zoom) - lane_left).abs() < 1e-3);

    // Pointer before timeline origin clamps to 0 us.
    assert_eq!(x_to_us(lane_left - 50.0, lane_left, 0.0, zoom), 0);
}

#[test]
fn cursor_anchored_zoom_preserves_time_under_cursor_and_clamps_bounds() {
    let current_zoom = 80.0;
    let current_scroll = 200.0;
    let cursor_local_x = 300.0;

    // Time under cursor before zoom: (300 + 200) / 80 = 6.25s
    let before_t = x_to_us(cursor_local_x, 0.0, current_scroll, current_zoom);
    assert_eq!(before_t, 6_250_000);

    // Zoom in 1.5x -> 120 px/sec; cursor must stay on 6.25s.
    let (new_zoom, new_scroll) = zoom_around_x(current_zoom, current_scroll, 1.5, cursor_local_x);
    assert!((new_zoom - 120.0).abs() < 1e-3);
    let after_t = x_to_us(cursor_local_x, 0.0, new_scroll, new_zoom);
    assert!((after_t - before_t).abs() <= 10);

    // Zoom out far beyond minimum clamps to MIN_ZOOM_PX_PER_SEC and scroll >= 0.
    let (min_zoom, min_scroll) = zoom_around_x(current_zoom, 10.0, 0.01, 50.0);
    assert_eq!(min_zoom, MIN_ZOOM_PX_PER_SEC);
    assert!(min_scroll >= 0.0);

    // Zoom in far beyond maximum clamps to MAX_ZOOM_PX_PER_SEC.
    let (max_zoom, _) = zoom_around_x(current_zoom, current_scroll, 100.0, cursor_local_x);
    assert_eq!(max_zoom, MAX_ZOOM_PX_PER_SEC);

    // Fit zoom stays within valid bounds.
    let fit = fit_zoom_for_duration(10 * MICROS_PER_SEC, 1000.0);
    assert!((MIN_ZOOM_PX_PER_SEC..=MAX_ZOOM_PX_PER_SEC).contains(&fit));
    assert!(fit > 80.0 && fit < 100.0);
}

#[test]
fn magnetic_snap_time_snaps_within_8px_threshold_and_returns_guide_x() {
    let lane_left = 100.0;
    let scroll_x = 0.0;
    let zoom = 100.0; // 100 px/sec -> 8px = 80_000 us
    let candidates = vec![0, 2_000_000, 3_500_000, 5_000_000];

    // 5px away from 2.0s (50_000 us) -> snaps to 2_000_000 with guide_x == 300.0
    let hit = snap_time_us(
        2_050_000,
        &candidates,
        lane_left,
        scroll_x,
        zoom,
        SNAP_THRESHOLD_PX,
    );
    assert!(hit.snapped);
    assert_eq!(hit.time_us, 2_000_000);
    assert_eq!(hit.guide_us, Some(2_000_000));
    assert!((hit.guide_x.unwrap() - 300.0).abs() < 1e-3);

    // 12px away from 2.0s (120_000 us) -> no snap
    let miss = snap_time_us(
        2_120_000,
        &candidates,
        lane_left,
        scroll_x,
        zoom,
        SNAP_THRESHOLD_PX,
    );
    assert!(!miss.snapped);
    assert_eq!(miss.time_us, 2_120_000);
    assert_eq!(miss.guide_us, None);
    assert_eq!(miss.guide_x, None);
}

#[test]
fn magnetic_snap_clip_span_snaps_either_head_or_tail_edge() {
    let lane_left = 100.0;
    let scroll_x = 0.0;
    let zoom = 100.0; // 8px = 80_000 us
    let candidates = vec![0, 5_000_000];

    // Clip duration 2.0s placed at 2.94s -> tail is at 4.94s (6px from 5.0s candidate)
    let tail_snap = snap_clip_span_us(
        2_940_000,
        2_000_000,
        &candidates,
        lane_left,
        scroll_x,
        zoom,
        SNAP_THRESHOLD_PX,
    );
    assert!(tail_snap.snapped);
    assert_eq!(tail_snap.time_us, 3_000_000); // adjusted start so tail lands on 5_000_000
    assert_eq!(tail_snap.guide_us, Some(5_000_000));
    assert!((tail_snap.guide_x.unwrap() - 600.0).abs() < 1e-3);
}

#[test]
fn adaptive_ruler_tick_intervals_scale_monotonically_and_format_labels() {
    let fps30 = FrameRate { num: 30, den: 1 };
    let zooms = [10.0_f32, 25.0, 60.0, 120.0, 220.0, 450.0];
    let mut prev_major = i64::MAX;

    for zoom in zooms {
        let spec = select_ruler_tick_interval(zoom, fps30);
        assert!(spec.major_us > 0);
        assert!(spec.minor_us > 0);
        assert!(spec.minor_us < spec.major_us);
        assert!(
            spec.major_us <= prev_major,
            "major_us should shrink or stay equal as zoom increases"
        );
        let major_px = (spec.major_us as f64 / MICROS_PER_SEC as f64) as f32 * zoom;
        assert!(
            major_px >= 65.0,
            "major ticks too crowded at zoom={zoom}: {major_px}px"
        );
        prev_major = spec.major_us;
    }

    assert_eq!(format_ruler_label(0, 5_000_000, fps30), "0:00");
    assert_eq!(format_ruler_label(5_000_000, 5_000_000, fps30), "0:05");
    assert_eq!(format_ruler_label(65_000_000, 5_000_000, fps30), "1:05");
    assert_eq!(format_ruler_label(500_000, 500_000, fps30), "0:00:15");
}

#[test]
fn waveform_slice_range_tracks_trimmed_split_and_retimed_audio_clips() {
    let asset_dur = 10 * MICROS_PER_SEC;
    let buckets = 200;

    // Full untrimmed clip
    assert_eq!(
        waveform_slice_range(0, asset_dur, 1.0, asset_dur, buckets),
        0..200
    );

    // Split into left half [0, 5s) and right half [5s, 10s)
    assert_eq!(
        waveform_slice_range(0, 5 * MICROS_PER_SEC, 1.0, asset_dur, buckets),
        0..100
    );
    assert_eq!(
        waveform_slice_range(
            5 * MICROS_PER_SEC,
            5 * MICROS_PER_SEC,
            1.0,
            asset_dur,
            buckets
        ),
        100..200
    );

    // 2x speed clip of 2.5s starting at source 2.0s consumes [2.0s, 7.0s) => buckets 40..140
    assert_eq!(
        waveform_slice_range(
            2 * MICROS_PER_SEC,
            2_500_000,
            2.0,
            asset_dur,
            buckets
        ),
        40..140
    );

    // Degenerate zero-bucket / zero-duration inputs never panic
    assert_eq!(waveform_slice_range(0, asset_dur, 1.0, asset_dur, 0), 0..0);
    assert_eq!(waveform_slice_range(0, 0, 1.0, asset_dur, buckets), 0..0);
}

#[test]
fn clip_hit_zone_classifies_head_tail_and_body_including_narrow_clips() {
    // Wide clip (100px): exact 6px edge zones
    let wide = Rect::from_min_size(pos2(50.0, 10.0), vec2(100.0, 40.0));
    assert_eq!(classify_clip_hit_zone(wide, 50.0), ClipHitZone::HeadTrim);
    assert_eq!(classify_clip_hit_zone(wide, 56.0), ClipHitZone::HeadTrim);
    assert_eq!(classify_clip_hit_zone(wide, 57.0), ClipHitZone::Body);
    assert_eq!(classify_clip_hit_zone(wide, 100.0), ClipHitZone::Body);
    assert_eq!(classify_clip_hit_zone(wide, 143.0), ClipHitZone::Body);
    assert_eq!(classify_clip_hit_zone(wide, 144.0), ClipHitZone::TailTrim);
    assert_eq!(classify_clip_hit_zone(wide, 150.0), ClipHitZone::TailTrim);

    // Narrow clip (12px): edge zones shrink so center stays Body
    let narrow = Rect::from_min_size(pos2(20.0, 10.0), vec2(12.0, 40.0));
    assert_eq!(classify_clip_hit_zone(narrow, 21.0), ClipHitZone::HeadTrim);
    assert_eq!(classify_clip_hit_zone(narrow, 26.0), ClipHitZone::Body);
    assert_eq!(classify_clip_hit_zone(narrow, 31.0), ClipHitZone::TailTrim);
}

#[test]
fn shortcuts_are_strictly_gated_by_wants_keyboard_input_except_escape_canceling_drag() {
    let none = ShortcutModifiers::default();
    let cmd = ShortcutModifiers {
        command: true,
        ..Default::default()
    };
    let cmd_shift = ShortcutModifiers {
        command: true,
        shift: true,
        ..Default::default()
    };
    let ctrl = ShortcutModifiers {
        ctrl: true,
        ..Default::default()
    };
    let shift = ShortcutModifiers {
        shift: true,
        ..Default::default()
    };
    let alt = ShortcutModifiers {
        alt: true,
        ..Default::default()
    };

    // When a text widget wants keyboard input, edit shortcuts are blocked.
    for (key, mods) in [
        (Key::Space, none),
        (Key::V, none),
        (Key::B, none),
        (Key::N, none),
        (Key::S, none),
        (Key::I, none),
        (Key::O, none),
        (Key::M, none),
        (Key::X, alt),
        (Key::Backspace, none),
        (Key::Delete, shift),
        (Key::Z, cmd),
        (Key::S, cmd),
        (Key::E, cmd),
        (Key::Escape, none),
    ] {
        assert_eq!(
            resolve_shortcut_key(key, mods, true, false),
            None,
            "shortcut ({key:?}, {mods:?}) must be suppressed while typing"
        );
    }

    // Exception: Escape cancels an active timeline drag even if wants_keyboard_input is true.
    assert_eq!(
        resolve_shortcut_key(Key::Escape, none, true, true),
        Some(ShortcutEvent::Escape)
    );

    // When NOT typing, all bindings resolve accurately.
    assert_eq!(
        resolve_shortcut_key(Key::Space, none, false, false),
        Some(ShortcutEvent::TogglePlay)
    );
    assert_eq!(
        resolve_shortcut_key(Key::ArrowLeft, none, false, false),
        Some(ShortcutEvent::StepFrame(-1))
    );
    assert_eq!(
        resolve_shortcut_key(Key::ArrowRight, none, false, false),
        Some(ShortcutEvent::StepFrame(1))
    );
    assert_eq!(
        resolve_shortcut_key(Key::ArrowUp, none, false, false),
        Some(ShortcutEvent::JumpPrevEdit)
    );
    assert_eq!(
        resolve_shortcut_key(Key::ArrowDown, none, false, false),
        Some(ShortcutEvent::JumpNextEdit)
    );
    assert_eq!(
        resolve_shortcut_key(Key::V, none, false, false),
        Some(ShortcutEvent::SetToolSelect)
    );
    assert_eq!(
        resolve_shortcut_key(Key::B, none, false, false),
        Some(ShortcutEvent::SetToolBlade)
    );
    assert_eq!(
        resolve_shortcut_key(Key::N, none, false, false),
        Some(ShortcutEvent::ToggleSnap)
    );
    assert_eq!(
        resolve_shortcut_key(Key::S, none, false, false),
        Some(ShortcutEvent::SplitAtPlayhead)
    );
    assert_eq!(
        resolve_shortcut_key(Key::I, none, false, false),
        Some(ShortcutEvent::SetInPoint)
    );
    assert_eq!(
        resolve_shortcut_key(Key::O, none, false, false),
        Some(ShortcutEvent::SetOutPoint)
    );
    assert_eq!(
        resolve_shortcut_key(Key::X, alt, false, false),
        Some(ShortcutEvent::ClearInOut)
    );
    assert_eq!(
        resolve_shortcut_key(Key::M, none, false, false),
        Some(ShortcutEvent::AddMarker)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Backspace, none, false, false),
        Some(ShortcutEvent::DeleteSelected { ripple: false })
    );
    assert_eq!(
        resolve_shortcut_key(Key::Delete, shift, false, false),
        Some(ShortcutEvent::DeleteSelected { ripple: true })
    );
    assert_eq!(
        resolve_shortcut_key(Key::Z, cmd, false, false),
        Some(ShortcutEvent::Undo)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Z, cmd_shift, false, false),
        Some(ShortcutEvent::Redo)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Y, ctrl, false, false),
        Some(ShortcutEvent::Redo)
    );
    assert_eq!(
        resolve_shortcut_key(Key::D, cmd, false, false),
        Some(ShortcutEvent::DuplicateSelected)
    );
    assert_eq!(
        resolve_shortcut_key(Key::S, cmd, false, false),
        Some(ShortcutEvent::SaveProject)
    );
    assert_eq!(
        resolve_shortcut_key(Key::S, cmd_shift, false, false),
        Some(ShortcutEvent::SaveProjectAs)
    );
    assert_eq!(
        resolve_shortcut_key(Key::O, cmd, false, false),
        Some(ShortcutEvent::OpenProject)
    );
    assert_eq!(
        resolve_shortcut_key(Key::E, cmd, false, false),
        Some(ShortcutEvent::OpenExportModal)
    );
}

#[test]
fn apply_shortcut_and_timeline_drag_coalescing_escape_and_undo() {
    let mut state = EditorState::new();
    let mut timeline = TimelineInteraction::new();
    let mut actions = UiActions::default();

    let clip_id = state.add_solid_at_playhead().expect("solid clip");
    assert_eq!(state.history.undo_len(), 1);
    let orig_start = state.active_project().clip(&clip_id).unwrap().start_us;

    // Switch to Blade, toggle Snap, then Escape clears selection & returns to Select.
    apply_shortcut(ShortcutEvent::SetToolBlade, &mut state, &mut timeline, &mut actions);
    assert_eq!(state.tool, EditTool::Blade);
    apply_shortcut(ShortcutEvent::ToggleSnap, &mut state, &mut timeline, &mut actions);
    assert!(!state.snap_enabled);
    apply_shortcut(ShortcutEvent::Escape, &mut state, &mut timeline, &mut actions);
    assert_eq!(state.tool, EditTool::Select);
    assert!(state.selected_clips.is_empty());

    // Simulate a timeline drag-edit coalesced with TIMELINE_DRAG_OWNER and canceled via Escape.
    state.select_clip(&clip_id, false, true);
    state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
        p.move_clips(
            &HashSet::from([clip_id.clone()]),
            2 * MICROS_PER_SEC,
            &Default::default(),
        );
    });
    assert_eq!(
        state.active_project().clip(&clip_id).unwrap().start_us,
        orig_start + 2 * MICROS_PER_SEC
    );
    apply_shortcut(ShortcutEvent::Escape, &mut state, &mut timeline, &mut actions);
    assert!(!state.is_dragging_edit());
    assert_eq!(state.active_project().clip(&clip_id).unwrap().start_us, orig_start);
    assert_eq!(state.history.undo_len(), 1);

    // Simulate a completed timeline move drag -> exactly 1 atomic Undo step.
    state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
    for delta in [500_000, 1_000_000, 1_500_000] {
        state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
            p.move_clips(&HashSet::from([clip_id.clone()]), delta, &Default::default());
        });
    }
    assert!(state.finish_drag_edit_for(TIMELINE_DRAG_OWNER, "Move Clip"));
    assert_eq!(state.history.undo_len(), 2);
    assert_eq!(
        state.active_project().clip(&clip_id).unwrap().start_us,
        orig_start + 1_500_000
    );
}

#[test]
fn multi_clip_vertical_move_validates_atomically_against_bounds_and_locked_tracks() {
    let mut project = Project::default();
    // Add V3 so we have V1 (idx 0), V2 (idx 1), V3 (idx 2).
    project.add_track(TrackKind::Video);
    let v1 = project.video_tracks[0].id.clone();
    let v2 = project.video_tracks[1].id.clone();
    let v3 = project.video_tracks[2].id.clone();

    let c1 = project
        .insert_solid_clip(Rgba::BLACK, Some(&v1), 0, 2 * MICROS_PER_SEC)
        .unwrap();
    let c2 = project
        .insert_solid_clip(Rgba::WHITE, Some(&v2), 0, 2 * MICROS_PER_SEC)
        .unwrap();

    let mut offsets = HashMap::new();
    offsets.insert(c1.clone(), (TrackKind::Video, 0));
    offsets.insert(c2.clone(), (TrackKind::Video, 1));

    // Moving +1 (V1->V2, V2->V3) succeeds when V3 is unlocked.
    let ok = resolve_vertical_move_tracks(&project, TrackKind::Video, &offsets, 1)
        .expect("both clips fit on unlocked tracks");
    assert_eq!(ok.get(&c1), Some(&v2));
    assert_eq!(ok.get(&c2), Some(&v3));

    // Moving +2 would push c2 out of bounds (idx 3 >= 3) -> must reject atomically so c1/c2 don't collide.
    assert_eq!(
        resolve_vertical_move_tracks(&project, TrackKind::Video, &offsets, 2),
        None
    );

    // Moving -1 would push c1 out of bounds (idx -1 < 0) -> must reject atomically.
    assert_eq!(
        resolve_vertical_move_tracks(&project, TrackKind::Video, &offsets, -1),
        None
    );

    // Locking V3 causes +1 to reject atomically as well.
    project.track_mut(&v3).unwrap().locked = true;
    assert_eq!(
        resolve_vertical_move_tracks(&project, TrackKind::Video, &offsets, 1),
        None
    );
}

#[test]
fn media_bin_drop_rejects_locked_hovered_track_and_prefers_v1_on_empty_space() {
    let mut project = Project::default();
    let v1 = project.video_tracks[0].id.clone();
    let v2 = project.video_tracks[1].id.clone();
    let a1 = project.audio_tracks[0].id.clone();

    // Hovering unlocked V2 selects V2.
    assert_eq!(
        resolve_media_drop_track(&project, TrackKind::Video, Some(&v2)),
        Some(v2.clone())
    );

    // Hovering empty space prefers V1 (lowest index unlocked track), not V2.
    assert_eq!(
        resolve_media_drop_track(&project, TrackKind::Video, None),
        Some(v1.clone())
    );

    // Locking V2 and hovering V2 MUST reject the drop cleanly instead of redirecting to V1.
    project.track_mut(&v2).unwrap().locked = true;
    assert_eq!(
        resolve_media_drop_track(&project, TrackKind::Video, Some(&v2)),
        None
    );

    // Hovering locked A1 while dragging audio also rejects cleanly.
    project.track_mut(&a1).unwrap().locked = true;
    assert_eq!(
        resolve_media_drop_track(&project, TrackKind::Audio, Some(&a1)),
        None
    );
}

#[test]
fn ruler_scrub_deduplicates_stationary_pointer_seeks() {
    // Stationary drag (same timestamp, not forced) emits None -> prevents 60Hz seek storms.
    assert_eq!(compute_ruler_scrub_seek(2_000_000, 2_000_000, false), None);

    // Moving pointer emits the new timestamp.
    assert_eq!(
        compute_ruler_scrub_seek(2_033_333, 2_000_000, false),
        Some(2_033_333)
    );

    // Initial click / drag start can force emit even when equal.
    assert_eq!(
        compute_ruler_scrub_seek(2_000_000, 2_000_000, true),
        Some(2_000_000)
    );
}

#[test]
fn scrub_readout_pill_places_right_by_default_and_flips_left_near_right_edge() {
    let ruler = Rect::from_min_max(pos2(132.0, 40.0), pos2(932.0, 64.0));
    let pill_w = 76.0;

    // Normal mid-ruler playhead: pill appears to the right of playhead_x inside ruler.
    let normal = scrub_readout_pill_rect(400.0, ruler, pill_w);
    assert!(normal.min.x > 400.0);
    assert!(normal.max.x <= ruler.max.x);
    assert!(normal.min.y >= ruler.min.y && normal.max.y <= ruler.max.y);
    assert!((normal.width() - pill_w).abs() < 0.5);

    // Near right edge of ruler: pill flips cleanly to the left of playhead_x without overflowing.
    let near_right = scrub_readout_pill_rect(910.0, ruler, pill_w);
    assert!(near_right.max.x < 910.0);
    assert!(near_right.min.x >= ruler.min.x);
    assert!(near_right.max.x <= ruler.max.x);

    // Near left edge of ruler: stays inside ruler bounds.
    let near_left = scrub_readout_pill_rect(132.0, ruler, pill_w);
    assert!(near_left.min.x >= ruler.min.x);
    assert!(near_left.max.x <= ruler.max.x);

    // Very narrow ruler never overflows either side.
    let narrow = Rect::from_min_max(pos2(100.0, 40.0), pos2(150.0, 64.0));
    let clamped = scrub_readout_pill_rect(140.0, narrow, pill_w);
    assert!(clamped.min.x >= narrow.min.x);
    assert!(clamped.max.x <= narrow.max.x);
}

