use std::collections::{HashMap, HashSet};

use app_egui::shortcuts::{
    ShortcutEvent, ShortcutModifiers, apply_shortcut, handle_shortcuts,
    is_shortcut_allowed_with_modals, resolve_shortcut_key,
};
use app_egui::state::{
    DEFAULT_ZOOM_PX_PER_SEC, EditTool, EditorState, MAX_ZOOM_PX_PER_SEC, MIN_ZOOM_PX_PER_SEC,
    RecordingTimelineOverlay, VoiceoverBarPhase,
};
use app_egui::ui::UiActions;
use app_egui::ui::magic_show::UiLayoutAnchors;
use app_egui::ui::timeline::{
    self, ActiveTimelineDrag, ClipHitZone, HEADER_WIDTH, RULER_HEIGHT, SNAP_THRESHOLD_PX,
    TIMELINE_DRAG_OWNER, TimelineInteraction, classify_clip_hit_zone, compute_ruler_scrub_seek,
    compute_zoom_fit_px_per_sec, fit_zoom_for_duration, format_ruler_label,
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
        (Key::E, cmd),
        (Key::Escape, none),
    ] {
        assert_eq!(
            resolve_shortcut_key(key, mods, true, false),
            None,
            "shortcut ({key:?}, {mods:?}) must be suppressed while typing"
        );
    }

    // Exception 1: Cmd/Ctrl+S and Cmd/Ctrl+Shift+S always save even while typing in a text box.
    assert_eq!(
        resolve_shortcut_key(Key::S, cmd, true, false),
        Some(ShortcutEvent::SaveProject)
    );
    assert_eq!(
        resolve_shortcut_key(Key::S, cmd_shift, true, false),
        Some(ShortcutEvent::SaveProjectAs)
    );

    // Exception 2: Escape cancels an active timeline drag even if wants_keyboard_input is true.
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

#[test]
fn phase3_nle_shortcuts_resolve_all_new_bindings_and_repeat_policies() {
    let none = ShortcutModifiers::default();
    let shift = ShortcutModifiers {
        shift: true,
        ..Default::default()
    };
    let cmd = ShortcutModifiers {
        command: true,
        ..Default::default()
    };
    let ctrl = ShortcutModifiers {
        ctrl: true,
        ..Default::default()
    };
    let cmd_shift = ShortcutModifiers {
        command: true,
        shift: true,
        ..Default::default()
    };

    // Project / App / Modal primary shortcuts (Cmd and Ctrl)
    assert_eq!(
        resolve_shortcut_key(Key::I, cmd, false, false),
        Some(ShortcutEvent::ImportMedia)
    );
    assert_eq!(
        resolve_shortcut_key(Key::I, ctrl, false, false),
        Some(ShortcutEvent::ImportMedia)
    );
    assert_eq!(
        resolve_shortcut_key(Key::N, cmd, false, false),
        Some(ShortcutEvent::NewProject)
    );
    assert_eq!(
        resolve_shortcut_key(Key::N, ctrl, false, false),
        Some(ShortcutEvent::NewProject)
    );
    assert_eq!(
        resolve_shortcut_key(Key::K, cmd, false, false),
        Some(ShortcutEvent::ToggleMagic)
    );
    assert_eq!(
        resolve_shortcut_key(Key::K, ctrl, false, false),
        Some(ShortcutEvent::ToggleMagic)
    );
    assert_eq!(
        resolve_shortcut_key(Key::M, cmd_shift, false, false),
        Some(ShortcutEvent::ToggleMagic)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Comma, cmd, false, false),
        Some(ShortcutEvent::OpenSettings)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Comma, ctrl, false, false),
        Some(ShortcutEvent::OpenSettings)
    );

    // Zoom shortcuts (Cmd/Ctrl + = / + / - / 0)
    assert_eq!(
        resolve_shortcut_key(Key::Equals, cmd, false, false),
        Some(ShortcutEvent::ZoomIn)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Plus, ctrl, false, false),
        Some(ShortcutEvent::ZoomIn)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Equals, cmd_shift, false, false),
        Some(ShortcutEvent::ZoomIn)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Minus, cmd, false, false),
        Some(ShortcutEvent::ZoomOut)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Minus, ctrl, false, false),
        Some(ShortcutEvent::ZoomOut)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Num0, cmd, false, false),
        Some(ShortcutEvent::ZoomFit)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Num0, ctrl, false, false),
        Some(ShortcutEvent::ZoomFit)
    );

    // Navigation & J/K/L shuttle
    assert_eq!(
        resolve_shortcut_key(Key::Home, none, false, false),
        Some(ShortcutEvent::JumpStart)
    );
    assert_eq!(
        resolve_shortcut_key(Key::End, none, false, false),
        Some(ShortcutEvent::JumpEnd)
    );
    assert_eq!(
        resolve_shortcut_key(Key::J, none, false, false),
        Some(ShortcutEvent::ShuttleBack)
    );
    assert_eq!(
        resolve_shortcut_key(Key::K, none, false, false),
        Some(ShortcutEvent::ShuttlePause)
    );
    assert_eq!(
        resolve_shortcut_key(Key::L, none, false, false),
        Some(ShortcutEvent::ShuttleForward)
    );

    // Help modal toggle (F1, Cmd/Ctrl+/, ?, Shift+/)
    assert_eq!(
        resolve_shortcut_key(Key::F1, none, false, false),
        Some(ShortcutEvent::ToggleHelpModal)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Slash, cmd, false, false),
        Some(ShortcutEvent::ToggleHelpModal)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Slash, ctrl, false, false),
        Some(ShortcutEvent::ToggleHelpModal)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Questionmark, none, false, false),
        Some(ShortcutEvent::ToggleHelpModal)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Questionmark, shift, false, false),
        Some(ShortcutEvent::ToggleHelpModal)
    );
    assert_eq!(
        resolve_shortcut_key(Key::Slash, shift, false, false),
        Some(ShortcutEvent::ToggleHelpModal)
    );

    // All new bindings remain suppressed while a text widget wants keyboard input.
    for (key, mods) in [
        (Key::I, cmd),
        (Key::N, cmd),
        (Key::K, cmd),
        (Key::Comma, cmd),
        (Key::Equals, cmd),
        (Key::Minus, cmd),
        (Key::Num0, cmd),
        (Key::Home, none),
        (Key::End, none),
        (Key::J, none),
        (Key::K, none),
        (Key::L, none),
        (Key::F1, none),
        (Key::Slash, cmd),
        (Key::Questionmark, none),
    ] {
        assert_eq!(
            resolve_shortcut_key(key, mods, true, false),
            None,
            "({key:?}, {mods:?}) must be suppressed while wants_keyboard_input is true"
        );
    }

    // Repeat policies
    assert!(ShortcutEvent::ZoomIn.allows_repeat());
    assert!(ShortcutEvent::ZoomOut.allows_repeat());
    assert!(ShortcutEvent::ShuttleBack.allows_repeat());
    assert!(!ShortcutEvent::ZoomFit.allows_repeat());
    assert!(!ShortcutEvent::ToggleHelpModal.allows_repeat());
    assert!(!ShortcutEvent::ImportMedia.allows_repeat());
    assert!(!ShortcutEvent::NewProject.allows_repeat());
    assert!(!ShortcutEvent::ShuttlePause.allows_repeat());
    assert!(!ShortcutEvent::ShuttleForward.allows_repeat());
}

#[test]
fn apply_new_nle_shortcuts_updates_state_and_ui_actions_cleanly() {
    let mut state = EditorState::new();
    let mut timeline = TimelineInteraction::new();
    let mut actions = UiActions::default();

    // Add a 6s clip so duration > 0 for JumpEnd and ZoomFit.
    state.commit_edit("Add Clip", |p| {
        p.insert_solid_clip(Rgba::BLACK, None, 0, 6 * MICROS_PER_SEC);
    });
    state.last_timeline_lane_width = 1000.0;
    state.scroll_x_px = 120.0;

    // ZoomIn (* 1.25) and ZoomOut (/ 1.25)
    let start_zoom = state.zoom_px_per_sec;
    apply_shortcut(ShortcutEvent::ZoomIn, &mut state, &mut timeline, &mut actions);
    assert!((state.zoom_px_per_sec - start_zoom * 1.25).abs() < 1e-3);
    apply_shortcut(ShortcutEvent::ZoomOut, &mut state, &mut timeline, &mut actions);
    assert!((state.zoom_px_per_sec - start_zoom).abs() < 1e-3);

    // ZoomFit sets fitted zoom and resets scroll_x_px to 0.0
    apply_shortcut(ShortcutEvent::ZoomFit, &mut state, &mut timeline, &mut actions);
    let expected_fit = compute_zoom_fit_px_per_sec(6 * MICROS_PER_SEC, 1000.0);
    assert!((state.zoom_px_per_sec - expected_fit).abs() < 1e-3);
    assert_eq!(state.scroll_x_px, 0.0);

    // JumpStart & JumpEnd
    apply_shortcut(ShortcutEvent::JumpEnd, &mut state, &mut timeline, &mut actions);
    assert_eq!(actions.seek_to_us, Some(6 * MICROS_PER_SEC));
    apply_shortcut(ShortcutEvent::JumpStart, &mut state, &mut timeline, &mut actions);
    assert_eq!(actions.seek_to_us, Some(0));

    // J / K / L shuttle
    apply_shortcut(ShortcutEvent::ShuttleBack, &mut state, &mut timeline, &mut actions);
    assert!(actions.step_frames < 0);
    apply_shortcut(ShortcutEvent::ShuttlePause, &mut state, &mut timeline, &mut actions);
    assert!(actions.pause_playback);
    apply_shortcut(ShortcutEvent::ShuttleForward, &mut state, &mut timeline, &mut actions);
    assert!(actions.start_playback);

    // Import, New, ToggleMagic, OpenSettings, ToggleHelpModal
    apply_shortcut(ShortcutEvent::ImportMedia, &mut state, &mut timeline, &mut actions);
    assert!(actions.import_media_dialog);
    apply_shortcut(ShortcutEvent::NewProject, &mut state, &mut timeline, &mut actions);
    assert!(actions.new_project);
    assert!(!state.magic_panel_open);
    apply_shortcut(ShortcutEvent::ToggleMagic, &mut state, &mut timeline, &mut actions);
    assert!(state.magic_panel_open);
    apply_shortcut(ShortcutEvent::ToggleMagic, &mut state, &mut timeline, &mut actions);
    assert!(!state.magic_panel_open);
    apply_shortcut(ShortcutEvent::OpenSettings, &mut state, &mut timeline, &mut actions);
    assert!(actions.open_settings_modal);

    assert!(!state.help_modal_open);
    apply_shortcut(ShortcutEvent::ToggleHelpModal, &mut state, &mut timeline, &mut actions);
    assert!(state.help_modal_open);
    apply_shortcut(ShortcutEvent::ToggleHelpModal, &mut state, &mut timeline, &mut actions);
    assert!(!state.help_modal_open);
}

#[test]
fn help_modal_gates_background_shortcuts_and_dismisses_on_escape_or_toggle() {
    let mut state = EditorState::new();
    let mut timeline = TimelineInteraction::new();
    let mut actions = UiActions::default();

    state.help_modal_open = true;
    state.tool = EditTool::Blade;

    // Background shortcuts are blocked while Help modal is open.
    for blocked in [
        ShortcutEvent::TogglePlay,
        ShortcutEvent::DeleteSelected { ripple: false },
        ShortcutEvent::SplitAtPlayhead,
        ShortcutEvent::ZoomIn,
        ShortcutEvent::ShuttleForward,
        ShortcutEvent::ImportMedia,
        ShortcutEvent::NewProject,
        ShortcutEvent::ToggleMagic,
        ShortcutEvent::OpenSettings,
    ] {
        assert!(
            !is_shortcut_allowed_with_modals(blocked, &state),
            "{blocked:?} must be suppressed while help_modal_open is true"
        );
    }

    // Escape and ToggleHelpModal remain allowed while Help modal is open.
    assert!(is_shortcut_allowed_with_modals(ShortcutEvent::Escape, &state));
    assert!(is_shortcut_allowed_with_modals(
        ShortcutEvent::ToggleHelpModal,
        &state
    ));

    // Escape closes Help modal without resetting active tool.
    apply_shortcut(ShortcutEvent::Escape, &mut state, &mut timeline, &mut actions);
    assert!(!state.help_modal_open);
    assert_eq!(state.tool, EditTool::Blade);
}

#[test]
fn compute_zoom_fit_px_per_sec_handles_empty_short_medium_and_ten_hour_timelines() {
    let lane_w = 1000.0;

    // Empty timeline or non-positive viewport falls back to DEFAULT_ZOOM_PX_PER_SEC.
    assert_eq!(compute_zoom_fit_px_per_sec(0, lane_w), DEFAULT_ZOOM_PX_PER_SEC);
    assert_eq!(
        compute_zoom_fit_px_per_sec(-5_000_000, lane_w),
        DEFAULT_ZOOM_PX_PER_SEC
    );
    assert_eq!(
        compute_zoom_fit_px_per_sec(10 * MICROS_PER_SEC, 0.0),
        DEFAULT_ZOOM_PX_PER_SEC
    );
    assert_eq!(
        compute_zoom_fit_px_per_sec(10 * MICROS_PER_SEC, -200.0),
        DEFAULT_ZOOM_PX_PER_SEC
    );

    // 5s timeline on 1000px lane -> ~920px / 5s = 184 px/s
    let fit_5s = compute_zoom_fit_px_per_sec(5 * MICROS_PER_SEC, lane_w);
    assert!((MIN_ZOOM_PX_PER_SEC..=MAX_ZOOM_PX_PER_SEC).contains(&fit_5s));
    assert!((fit_5s - 184.0).abs() < 1.0, "expected ~184.0, got {fit_5s}");

    // 60s timeline on 1000px lane -> ~920px / 60s = 15.33 px/s
    let fit_60s = compute_zoom_fit_px_per_sec(60 * MICROS_PER_SEC, lane_w);
    assert!((MIN_ZOOM_PX_PER_SEC..=MAX_ZOOM_PX_PER_SEC).contains(&fit_60s));
    assert!((fit_60s - 15.333).abs() < 0.5, "expected ~15.33, got {fit_60s}");

    // 10-hour timeline -> clamped cleanly to MIN_ZOOM_PX_PER_SEC
    let ten_hours_us = 10 * 3600 * MICROS_PER_SEC;
    let fit_10h = compute_zoom_fit_px_per_sec(ten_hours_us, lane_w);
    assert_eq!(fit_10h, MIN_ZOOM_PX_PER_SEC);

    // Ultra-short 0.1s timeline -> clamped cleanly to MAX_ZOOM_PX_PER_SEC
    let fit_tiny = compute_zoom_fit_px_per_sec(100_000, lane_w);
    assert_eq!(fit_tiny, MAX_ZOOM_PX_PER_SEC);
}

#[test]
fn handle_shortcuts_end_to_end_gates_help_modal_and_renders_help_modal_bilingually() {
    use app_egui::i18n::Lang;
    use app_egui::ui::help_modal;

    let ctx = egui::Context::default();
    let mut state = EditorState::new();
    let mut timeline = TimelineInteraction::new();
    let mut actions = UiActions::default();

    // Open Help modal and render it in both zh-CN and en without panicking.
    state.help_modal_open = true;
    for lang in [Lang::ZhCn, Lang::En] {
        state.lang = lang;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            help_modal::show(ctx, &mut state);
        });
        assert!(state.help_modal_open);
    }

    // Pressing Space while Help modal is open must NOT trigger playback.
    let space_input = egui::RawInput {
        events: vec![egui::Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let _ = ctx.run(space_input, |ctx| {
        handle_shortcuts(ctx, &mut state, &mut timeline, &mut actions);
    });
    assert!(!actions.toggle_play);
    assert!(state.help_modal_open);

    // Pressing F1 while Help modal is open toggles it closed cleanly.
    let f1_input = egui::RawInput {
        events: vec![egui::Event::Key {
            key: Key::F1,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let _ = ctx.run(f1_input, |ctx| {
        handle_shortcuts(ctx, &mut state, &mut timeline, &mut actions);
    });
    assert!(!state.help_modal_open);
}

#[test]
fn voiceover_recording_locks_timeline_edits_and_scrubbing_while_rendering_crimson_overlay() {
    use egui::{Color32, Event, Modifiers, PointerButton, RawInput, Shape};

    fn inspect_shapes(
        shape: &Shape,
        found_crimson_fill: &mut bool,
        found_crimson_stroke: &mut bool,
        found_rec_label: &mut bool,
    ) {
        match shape {
            Shape::Rect(rect_shape) => {
                if rect_shape.fill == Color32::from_rgba_unmultiplied(0x8C, 0x1D, 0x24, 228) {
                    *found_crimson_fill = true;
                }
                if rect_shape.stroke.color == Color32::from_rgb(0xF0, 0x48, 0x48) {
                    *found_crimson_stroke = true;
                }
            }
            Shape::Text(text_shape) => {
                if text_shape.galley.text().contains("● REC 00:01.5") {
                    *found_rec_label = true;
                }
            }
            Shape::Vec(shapes) => {
                for s in shapes {
                    inspect_shapes(s, found_crimson_fill, found_crimson_stroke, found_rec_label);
                }
            }
            _ => {}
        }
    }

    let ctx = egui::Context::default();
    let mut state = EditorState::new();
    let mut interaction = TimelineInteraction::new();
    let mut actions = UiActions::default();
    let mut anchors = UiLayoutAnchors::default();

    let clip_id = state
        .add_solid_at_playhead()
        .expect("insert initial solid clip");
    let a1_id = state.active_project().audio_tracks[0].id.clone();
    state.select_clip(&clip_id, false, true);
    state.playhead_us = 2 * MICROS_PER_SEC;
    state.voiceover.open = true;
    state.voiceover.phase = VoiceoverBarPhase::Recording {
        elapsed_us: 1_500_000,
    };
    state.voiceover.active_overlay = Some(RecordingTimelineOverlay {
        start_us: 2 * MICROS_PER_SEC,
        duration_us: 1_500_000,
        target_track_id: Some(a1_id),
        peaks: vec![0.25, 0.75, 0.45, 0.9],
    });

    let initial_v_tracks = state.active_project().video_tracks.len();
    let initial_a_tracks = state.active_project().audio_tracks.len();
    let initial_undo_len = state.history.undo_len();
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 360.0));

    let run_timeline_frame = |events: Vec<Event>,
                              state: &mut EditorState,
                              interaction: &mut TimelineInteraction,
                              actions: &mut UiActions,
                              anchors: &mut UiLayoutAnchors| {
        anchors.clear();
        let raw = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, state, interaction, actions, anchors, None);
            });
        })
    };

    // 1. Initial frame renders the undimmed live crimson recording overlay & populates anchors.
    let out = run_timeline_frame(
        Vec::new(),
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    let mut found_crimson_fill = false;
    let mut found_crimson_stroke = false;
    let mut found_rec_label = false;
    for clipped in &out.shapes {
        inspect_shapes(
            &clipped.shape,
            &mut found_crimson_fill,
            &mut found_crimson_stroke,
            &mut found_rec_label,
        );
    }
    assert!(
        found_crimson_fill && found_crimson_stroke && found_rec_label,
        "live crimson recording overlay must render undimmed during VoiceoverBarPhase::Recording"
    );

    let clip_rect = *anchors
        .clip_rects
        .get(&clip_id)
        .expect("clip rect registered");
    let lanes_rect = anchors
        .timeline_lanes_rect
        .expect("lanes rect registered");

    // 2. Ruler click + drag scrubbing is locked.
    let ruler_pt = pos2(lanes_rect.min.x + 120.0, lanes_rect.min.y - RULER_HEIGHT * 0.5);
    let ruler_drag_end = pos2(ruler_pt.x + 80.0, ruler_pt.y);
    run_timeline_frame(
        vec![
            Event::PointerMoved(ruler_pt),
            Event::PointerButton {
                pos: ruler_pt,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    run_timeline_frame(
        vec![
            Event::PointerMoved(ruler_drag_end),
            Event::PointerButton {
                pos: ruler_drag_end,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    assert_eq!(actions.seek_to_us, None, "ruler scrub must not emit seek");
    assert!(!state.is_scrubbing, "ruler scrub must not set is_scrubbing");
    assert_eq!(state.playhead_us, 2 * MICROS_PER_SEC);

    // 3. Blade click on clip is locked (must not split).
    state.tool = EditTool::Blade;
    let clip_center = clip_rect.center();
    run_timeline_frame(
        vec![
            Event::PointerMoved(clip_center),
            Event::PointerButton {
                pos: clip_center,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    run_timeline_frame(
        vec![
            Event::PointerMoved(clip_center),
            Event::PointerButton {
                pos: clip_center,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    assert_eq!(
        state.active_project().clips.len(),
        1,
        "blade click must not split clip during active voiceover recording"
    );

    // 4. Select move drag on clip is locked (must not start drag or move clip).
    state.tool = EditTool::Select;
    let drag_target = pos2(clip_center.x + 120.0, clip_center.y);
    run_timeline_frame(
        vec![
            Event::PointerMoved(clip_center),
            Event::PointerButton {
                pos: clip_center,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    run_timeline_frame(
        vec![Event::PointerMoved(drag_target)],
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    run_timeline_frame(
        vec![
            Event::PointerMoved(drag_target),
            Event::PointerButton {
                pos: drag_target,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    assert!(interaction.active_drag.is_none());
    assert_eq!(
        state.active_project().clip(&clip_id).unwrap().start_us,
        0,
        "clip drag must not move clip during active voiceover recording"
    );

    // 5. Any pre-existing in-flight drag is automatically cancelled during Recording.
    state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
    interaction.active_drag = Some(ActiveTimelineDrag::Marquee {
        origin: clip_center,
        current: drag_target,
        additive: false,
        baseline_selection: HashSet::new(),
    });
    run_timeline_frame(
        Vec::new(),
        &mut state,
        &mut interaction,
        &mut actions,
        &mut anchors,
    );
    assert!(interaction.active_drag.is_none());
    assert!(!state.is_dragging_edit());

    // 6. Toolbar destructive buttons (Split/Delete/Ripple/CloseGaps/Detach/Duplicate/+V/+A)
    // and Track Header edit/remove controls are disabled during Recording.
    for x in (16..1260).step_by(24) {
        let pt = pos2(x as f32, 22.0);
        run_timeline_frame(
            vec![
                Event::PointerMoved(pt),
                Event::PointerButton {
                    pos: pt,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut state,
            &mut interaction,
            &mut actions,
            &mut anchors,
        );
        run_timeline_frame(
            vec![
                Event::PointerMoved(pt),
                Event::PointerButton {
                    pos: pt,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut state,
            &mut interaction,
            &mut actions,
            &mut anchors,
        );
    }
    for y in (lanes_rect.min.y as i32 + 12..lanes_rect.max.y as i32).step_by(18) {
        for x in (HEADER_WIDTH as i32 - 64..HEADER_WIDTH as i32).step_by(18) {
            let pt = pos2(x as f32, y as f32);
            run_timeline_frame(
                vec![
                    Event::PointerMoved(pt),
                    Event::PointerButton {
                        pos: pt,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                &mut state,
                &mut interaction,
                &mut actions,
                &mut anchors,
            );
            run_timeline_frame(
                vec![
                    Event::PointerMoved(pt),
                    Event::PointerButton {
                        pos: pt,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    },
                ],
                &mut state,
                &mut interaction,
                &mut actions,
                &mut anchors,
            );
        }
    }

    assert_eq!(state.active_project().clips.len(), 1);
    assert_eq!(state.active_project().video_tracks.len(), initial_v_tracks);
    assert_eq!(state.active_project().audio_tracks.len(), initial_a_tracks);
    assert_eq!(state.history.undo_len(), initial_undo_len);
    assert!(!actions.toggle_voiceover_bar);
    assert!(
        state
            .active_project()
            .video_tracks
            .iter()
            .all(|t| !t.locked && !t.hidden)
    );
    assert!(
        state
            .active_project()
            .audio_tracks
            .iter()
            .all(|t| !t.locked && !t.muted && !t.solo)
    );
}

#[test]
fn voiceover_recording_overlay_clips_to_vertical_scroll_viewport() {
    let ctx = egui::Context::default();
    let mut state = EditorState::new();
    let mut interaction = TimelineInteraction::new();
    let mut actions = UiActions::default();
    let mut anchors = UiLayoutAnchors::default();

    // Add enough video & audio tracks to force vertical scrolling in a short timeline pane.
    state.commit_edit("Add tracks for scroll test", |proj| {
        for _ in 0..5 {
            proj.video_tracks
                .push(project_model::Track::new(project_model::TrackKind::Video));
        }
        for _ in 0..4 {
            proj.audio_tracks
                .push(project_model::Track::new(project_model::TrackKind::Audio));
        }
    });
    let bottom_audio_id = state
        .active_project()
        .audio_tracks
        .last()
        .expect("bottom audio track")
        .id
        .clone();

    // Target the bottom-most audio track, which starts scrolled below the visible viewport.
    state.voiceover.open = true;
    state.voiceover.phase = VoiceoverBarPhase::Recording {
        elapsed_us: 2_000_000,
    };
    state.voiceover.active_overlay = Some(RecordingTimelineOverlay {
        start_us: 0,
        duration_us: 2_000_000,
        target_track_id: Some(bottom_audio_id),
        peaks: vec![0.4, 0.8, 0.6],
    });

    // Short 220px screen forces vertical scrolling so bottom_audio_id is completely below the visible viewport.
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 220.0));
    let raw = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let out = ctx.run(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
        });
    });

    let crimson_fill = egui::Color32::from_rgba_unmultiplied(0x8C, 0x1D, 0x24, 228);
    let crimson_stroke = egui::Color32::from_rgb(0xF0, 0x48, 0x48);
    let mut leaked_overlay = false;
    fn has_overlay_shape(
        shape: &egui::Shape,
        fill: egui::Color32,
        stroke: egui::Color32,
    ) -> bool {
        match shape {
            egui::Shape::Rect(r) => r.fill == fill || r.stroke.color == stroke,
            egui::Shape::Text(t) => t.galley.text().contains("● REC"),
            egui::Shape::Vec(v) => v.iter().any(|s| has_overlay_shape(s, fill, stroke)),
            _ => false,
        }
    }
    for cs in &out.shapes {
        if has_overlay_shape(&cs.shape, crimson_fill, crimson_stroke) {
            leaked_overlay = true;
        }
    }
    assert!(
        !leaked_overlay,
        "recording overlay on off-screen scrolled track must be clipped out and never bleed over scrollbar/ruler"
    );
}

#[test]
fn track_inline_rename_atomic_undo_and_state_hygiene() {
    let mut state = EditorState::new();
    let v1 = state.active_project().video_tracks[0].id.clone();
    let a1 = state.active_project().audio_tracks[0].id.clone();
    let t1 = state.commit_project_edit("Add Text Track", |p| p.add_track(TrackKind::Text));

    // 1. Atomic rename sets, trims, avoids no-op undo entries, and undoes in 1 step.
    let rev_before = state.history.current_revision();
    assert!(!state.rename_track_atomic(&v1, Some("   ".to_string())));
    assert_eq!(state.history.current_revision(), rev_before);

    assert!(state.rename_track_atomic(&v1, Some("  Main Cam  ".to_string())));
    assert_eq!(
        state.active_project().track(&v1).unwrap().name.as_deref(),
        Some("Main Cam")
    );
    let rev_after_rename = state.history.current_revision();
    assert!(!state.rename_track_atomic(&v1, Some("Main Cam".to_string())));
    assert_eq!(state.history.current_revision(), rev_after_rename);

    assert!(state.undo());
    assert_eq!(state.active_project().track(&v1).unwrap().name, None);
    assert!(state.redo());
    assert_eq!(
        state.active_project().track(&v1).unwrap().name.as_deref(),
        Some("Main Cam")
    );

    // 2. State hygiene: removing the track currently being renamed clears rename state via prune_selection.
    state.renaming_track_id = Some(t1.clone());
    state.renaming_track_buf = "Subtitles".to_string();
    state.renaming_track_focus = true;
    state.commit_edit("Remove Text Track", |p| {
        p.remove_track(&t1);
    });
    assert_eq!(state.renaming_track_id, None);
    assert!(state.renaming_track_buf.is_empty());
    assert!(!state.renaming_track_focus);

    // 3. State hygiene: voiceover recording clears active inline track rename state.
    state.renaming_track_id = Some(a1.clone());
    state.renaming_track_buf = "Voiceover".to_string();
    state.renaming_track_focus = true;
    state.voiceover.phase = VoiceoverBarPhase::Recording {
        elapsed_us: 500_000,
    };

    let ctx = egui::Context::default();
    app_egui::theme::configure_fonts_and_style(&ctx);
    let mut interaction = TimelineInteraction::new();
    let mut actions = UiActions::default();
    let mut anchors = UiLayoutAnchors::default();
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1024.0, 320.0));
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
            });
        },
    );
    assert_eq!(
        state.renaming_track_id, None,
        "voiceover recording must clear active inline track rename state"
    );

    // 4. Inline rename Escape cancels without mutating, Enter commits cleanly.
    state.voiceover.phase = VoiceoverBarPhase::Idle;
    state.renaming_track_id = Some(v1.clone());
    state.renaming_track_buf = "Should Cancel".to_string();
    state.renaming_track_focus = true;

    // Pass 1: focus TextEdit
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
            });
        },
    );
    assert_eq!(state.renaming_track_id.as_ref(), Some(&v1));
    assert!(!state.renaming_track_focus);

    // Pass 2: press Escape -> cancels without mutating track name
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
            });
        },
    );
    assert_eq!(state.renaming_track_id, None);
    assert_eq!(
        state.active_project().track(&v1).unwrap().name.as_deref(),
        Some("Main Cam"),
        "Escape must cancel inline rename without mutating the project"
    );

    // Pass 3 + 4: open inline rename, press Enter -> commits new custom name atomically
    state.renaming_track_id = Some(v1.clone());
    state.renaming_track_buf = "B-Roll".to_string();
    state.renaming_track_focus = true;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
            });
        },
    );
    assert_eq!(state.renaming_track_id, None);
    assert_eq!(
        state.active_project().track(&v1).unwrap().name.as_deref(),
        Some("B-Roll"),
        "Enter must commit inline track rename"
    );

    // 5. State hygiene: new_project() clears inline track rename state.
    state.renaming_track_id = Some(v1);
    state.renaming_track_buf = "Temp".to_string();
    state.renaming_track_focus = true;
    state.new_project();
    assert_eq!(state.renaming_track_id, None);
    assert!(state.renaming_track_buf.is_empty());
    assert!(!state.renaming_track_focus);
}

#[test]
fn track_inline_rename_escape_is_consumed_and_does_not_leak_to_global_shortcuts() {
    let ctx = egui::Context::default();
    app_egui::theme::configure_fonts_and_style(&ctx);

    let mut state = EditorState::new();
    let v1 = state.active_project().video_tracks[0].id.clone();
    assert!(state.rename_track_atomic(&v1, Some("Main Cam".to_string())));

    // Seed an active clip selection and Blade tool so a leaked ShortcutEvent::Escape
    // would visibly clear `selected_clips` and reset `tool` to `EditTool::Select`.
    let clip_id = state.add_solid_at_playhead().expect("solid clip");
    state.select_clip(&clip_id, false, false);
    state.tool = EditTool::Blade;
    assert!(state.selected_clips.contains(&clip_id));

    state.renaming_track_id = Some(v1.clone());
    state.renaming_track_buf = "Aborted Name".to_string();
    state.renaming_track_focus = true;

    let mut interaction = TimelineInteraction::new();
    let mut actions = UiActions::default();
    let mut anchors = UiLayoutAnchors::default();
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1024.0, 320.0));

    // Pass 1: mount & focus inline track rename TextEdit.
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
            });
            handle_shortcuts(ctx, &mut state, &mut interaction, &mut actions);
        },
    );
    assert_eq!(state.renaming_track_id.as_ref(), Some(&v1));
    assert!(!state.renaming_track_focus);

    // Pass 2: press Escape while renaming -> must cancel rename WITHOUT leaking into handle_shortcuts.
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
            });
            handle_shortcuts(ctx, &mut state, &mut interaction, &mut actions);
        },
    );
    assert_eq!(
        state.renaming_track_id, None,
        "Escape must close inline track rename"
    );
    assert_eq!(
        state.active_project().track(&v1).unwrap().name.as_deref(),
        Some("Main Cam"),
        "Escape must never commit the pending rename buffer"
    );
    assert!(
        state.selected_clips.contains(&clip_id),
        "Escape inside inline track rename must be consumed and preserve existing clip selection"
    );
    assert_eq!(
        state.tool,
        EditTool::Blade,
        "Escape inside inline track rename must be consumed and preserve active tool state"
    );

    // Pass 3 (control): release Escape, then press Escape again when NOT renaming ->
    // global ShortcutEvent::Escape MUST fire, clearing selection and resetting tool to Select.
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                timeline::show(ui, &mut state, &mut interaction, &mut actions, &mut anchors, None);
            });
            handle_shortcuts(ctx, &mut state, &mut interaction, &mut actions);
        },
    );
    assert!(state.selected_clips.is_empty());
    assert_eq!(state.tool, EditTool::Select);
}


