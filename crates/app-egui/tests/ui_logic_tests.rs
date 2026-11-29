use std::path::PathBuf;

use app_egui::i18n::Lang;
use app_egui::state::EditorState;
use app_egui::ui::export_modal::{
    format_elapsed_seconds, format_export_progress, format_export_summary,
    update_export_path_extension,
};
use app_egui::ui::inspector::{
    CoalescedEvent, apply_coalesced_edit, apply_coalesced_edit_for, apply_coalesced_edit_mode,
    inspected_clip_id, track_badge_label,
};
use app_egui::ui::media_bin::{
    card_body_interact_rect, filter_assets, format_asset_duration, format_asset_metadata,
};
use app_egui::ui::monitor::{
    compute_preview_render_size, fit_aspect_rect, next_edit_point, prev_edit_point,
    should_show_empty_canvas_hero, step_playhead_frames,
};
use app_egui::ui::top_bar::{apply_aspect_preset, aspect_preset_label, current_canvas_label};
use media_engine::{ExportCodec, ExportReport, PreviewScale};
use project_model::time::{FrameRate, MICROS_PER_SEC};
use project_model::{AspectPreset, AssetId, MarkerTint, MediaAsset, MediaKind, Project};

fn sample_asset(name: &str, kind: MediaKind, duration_us: i64, w: u32, h: u32) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: format!("/tmp/{name}"),
        relative_path: None,
        name: name.to_string(),
        kind,
        duration_us,
        width: w,
        height: h,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: kind != MediaKind::Image,
    }
}

#[test]
fn media_search_filter_is_case_insensitive_and_preserves_order() {
    let assets = vec![
        sample_asset("Interview_A.mp4", MediaKind::Video, 10_000_000, 1920, 1080),
        sample_asset("BGM_Ambient.wav", MediaKind::Audio, 65_000_000, 0, 0),
        sample_asset("Broll_City_中文.mov", MediaKind::Video, 5_000_000, 3840, 2160),
        sample_asset("Poster_Thumb.png", MediaKind::Image, 5_000_000, 1080, 1920),
    ];

    assert_eq!(filter_assets(&assets, "").len(), 4);
    assert_eq!(filter_assets(&assets, "   ").len(), 4);

    let mp4_matches = filter_assets(&assets, "interview");
    assert_eq!(mp4_matches.len(), 1);
    assert_eq!(mp4_matches[0].name, "Interview_A.mp4");

    let cjk_matches = filter_assets(&assets, "中文");
    assert_eq!(cjk_matches.len(), 1);
    assert_eq!(cjk_matches[0].name, "Broll_City_中文.mov");

    let empty_matches = filter_assets(&assets, "nonexistent");
    assert!(empty_matches.is_empty());
}

#[test]
fn asset_duration_and_metadata_formatting() {
    assert_eq!(format_asset_duration(0), "00:00");
    assert_eq!(format_asset_duration(-1_000_000), "00:00");
    assert_eq!(format_asset_duration(5_000_000), "00:05");
    assert_eq!(format_asset_duration(65_000_000), "01:05");
    assert_eq!(format_asset_duration(3_661_000_000), "1:01:01");

    let vid = sample_asset("clip.mp4", MediaKind::Video, 2_000_000, 1920, 1080);
    assert_eq!(format_asset_metadata(Lang::En, &vid), "1920×1080");

    let aud = sample_asset("bgm.wav", MediaKind::Audio, 2_000_000, 0, 0);
    assert_eq!(format_asset_metadata(Lang::En, &aud), "AUDIO");
    assert_eq!(format_asset_metadata(Lang::ZhCn, &aud), "音频");
}

#[test]
fn aspect_preset_switching_updates_dimensions_with_single_undo_step() {
    let mut state = EditorState::new();
    assert_eq!(state.active_project().width, 1920);
    assert_eq!(state.active_project().height, 1080);
    assert_eq!(
        current_canvas_label(Lang::En, 1920, 1080),
        aspect_preset_label(Lang::En, AspectPreset::Widescreen16x9)
    );

    // Selecting the already-active preset is a no-op (0 undo steps).
    assert!(!apply_aspect_preset(&mut state, AspectPreset::Widescreen16x9));
    assert_eq!(state.history.undo_len(), 0);

    // Switching to 9:16 Vertical updates dimensions and records 1 undo step.
    assert!(apply_aspect_preset(&mut state, AspectPreset::Vertical9x16));
    assert_eq!(state.active_project().width, 1080);
    assert_eq!(state.active_project().height, 1920);
    assert_eq!(state.history.undo_len(), 1);

    // Custom dimensions display WxH.
    assert_eq!(current_canvas_label(Lang::En, 1280, 720), "1280×720");

    // Undo restores 16:9 1080p.
    assert!(state.undo());
    assert_eq!(state.active_project().width, 1920);
    assert_eq!(state.active_project().height, 1080);
}

#[test]
fn transport_edit_point_navigation_and_frame_step() {
    let mut project = Project::default();
    let fps = project.fps; // 30fps
    project.insert_solid_clip(project_model::Rgba::BLACK, None, 0, 2 * MICROS_PER_SEC);
    project.insert_solid_clip(
        project_model::Rgba::WHITE,
        None,
        2 * MICROS_PER_SEC,
        3 * MICROS_PER_SEC,
    );
    project.add_marker(3_500_000, "Beat", MarkerTint::Yellow);
    // Edit points: 0, 2_000_000, 3_500_000, 5_000_000

    assert_eq!(next_edit_point(&project, 0), 2_000_000);
    assert_eq!(next_edit_point(&project, 2_000_000), 3_500_000);
    assert_eq!(next_edit_point(&project, 3_500_000), 5_000_000);
    assert_eq!(next_edit_point(&project, 5_000_000), 5_000_000);

    assert_eq!(prev_edit_point(&project, 5_000_000), 3_500_000);
    assert_eq!(prev_edit_point(&project, 3_500_000), 2_000_000);
    assert_eq!(prev_edit_point(&project, 2_000_000), 0);
    assert_eq!(prev_edit_point(&project, 0), 0);

    // Frame stepping snaps and clamps to [0, duration_us].
    let one_frame = step_playhead_frames(0, 1, fps, 5_000_000);
    assert!((one_frame - 33_333).abs() <= 1);
    assert_eq!(step_playhead_frames(0, -1, fps, 5_000_000), 0);
    assert_eq!(step_playhead_frames(5_000_000, 5, fps, 5_000_000), 5_000_000);
}

#[test]
fn preview_render_size_and_aspect_fit_handle_non_16x9_canvases() {
    assert_eq!(
        compute_preview_render_size(3840, 2160, PreviewScale::Half),
        (1920, 1080)
    );
    assert_eq!(
        compute_preview_render_size(3840, 2160, PreviewScale::Full),
        (3840, 2160)
    );
    assert_eq!(
        compute_preview_render_size(1080, 1920, PreviewScale::Half),
        (1080, 1920)
    );
    assert_eq!(
        compute_preview_render_size(1080, 1350, PreviewScale::Half),
        (1080, 1350)
    );
    assert_eq!(
        compute_preview_render_size(1080, 1080, PreviewScale::Half),
        (1080, 1080)
    );

    let avail = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 400.0));
    let portrait = fit_aspect_rect(avail, 1080, 1920);
    assert!((portrait.height() - 400.0).abs() < 0.5);
    assert!((portrait.width() - 225.0).abs() < 0.5);
    assert!((portrait.center().x - 400.0).abs() < 0.5);

    let landscape = fit_aspect_rect(avail, 1920, 1080);
    assert!((landscape.height() - 400.0).abs() < 0.5);
    assert!((landscape.width() - (400.0 * 16.0 / 9.0)).abs() < 0.5);
}

#[test]
fn inspector_coalesced_edit_helper_produces_exactly_one_undo_step_per_drag() {
    let mut state = EditorState::new();
    let solid_id = state.add_solid_at_playhead().expect("solid clip");
    assert_eq!(state.history.undo_len(), 1);
    assert_eq!(inspected_clip_id(&state), Some(solid_id.clone()));

    let badge = track_badge_label(
        state.active_project(),
        &state.active_project().clip(&solid_id).unwrap().track_id,
    );
    assert_eq!(badge, "V1");

    // Drag start + multiple live updates + drag stop -> exactly 1 undo step.
    apply_coalesced_edit(
        &mut state,
        CoalescedEvent {
            drag_started: true,
            changed: true,
            dragged: true,
            has_focus: false,
            drag_stopped: false,
            lost_focus: false,
        },
        "Adjust Scale",
        |p| {
            p.clip_mut(&solid_id).unwrap().transform = Some(project_model::ClipTransform {
                scale: 1.2,
                x: 0.0,
                y: 0.0,
                zoom: None,
            });
        },
    );
    assert_eq!(state.history.undo_len(), 1);
    assert!(state.is_dragging_edit());

    apply_coalesced_edit(
        &mut state,
        CoalescedEvent {
            drag_started: false,
            changed: true,
            dragged: true,
            has_focus: false,
            drag_stopped: false,
            lost_focus: false,
        },
        "Adjust Scale",
        |p| {
            p.clip_mut(&solid_id).unwrap().transform = Some(project_model::ClipTransform {
                scale: 1.8,
                x: 0.0,
                y: 0.0,
                zoom: None,
            });
        },
    );
    assert_eq!(state.history.undo_len(), 1);

    apply_coalesced_edit(
        &mut state,
        CoalescedEvent {
            drag_started: false,
            changed: false,
            dragged: false,
            has_focus: false,
            drag_stopped: true,
            lost_focus: false,
        },
        "Adjust Scale",
        |_| {},
    );
    assert!(!state.is_dragging_edit());
    assert_eq!(state.history.undo_len(), 2);
    assert!(
        (state
            .active_project()
            .clip(&solid_id)
            .unwrap()
            .transform
            .unwrap()
            .scale
            - 1.8)
            .abs()
            < 1e-6
    );

    // Discrete single-click edit commits immediately as 1 undo step.
    apply_coalesced_edit(
        &mut state,
        CoalescedEvent {
            drag_started: false,
            changed: true,
            dragged: false,
            has_focus: false,
            drag_stopped: false,
            lost_focus: false,
        },
        "Adjust Scale",
        |p| {
            p.clip_mut(&solid_id).unwrap().transform = Some(project_model::ClipTransform {
                scale: 2.0,
                x: 0.0,
                y: 0.0,
                zoom: None,
            });
        },
    );
    assert_eq!(state.history.undo_len(), 3);
}

#[test]
fn inspector_resolves_linked_video_audio_pair_to_primary_video_clip() {
    let mut state = EditorState::new();
    let asset = sample_asset("talk.mp4", MediaKind::Video, 3_000_000, 1920, 1080);
    let asset_id = asset.id.clone();
    state.commit_edit("Add Asset", |p| {
        p.add_asset(asset);
    });
    let inserted = state.append_asset_to_timeline(&asset_id);
    assert_eq!(inserted.len(), 2); // Video + linked Audio
    assert_eq!(state.selected_clips.len(), 2);

    let primary = inspected_clip_id(&state).expect("linked V+A pair should inspect video clip");
    assert_eq!(primary, inserted[0]);
}

#[test]
fn export_path_extension_and_progress_summary_formatting() {
    let mut path = PathBuf::from("/tmp/movie.mp4");
    update_export_path_extension(&mut path, ExportCodec::Wav);
    assert_eq!(path, PathBuf::from("/tmp/movie.wav"));

    update_export_path_extension(&mut path, ExportCodec::Hevc);
    assert_eq!(path, PathBuf::from("/tmp/movie.mp4"));

    let mut bare = PathBuf::from("/tmp/render");
    update_export_path_extension(&mut bare, ExportCodec::H264);
    assert_eq!(bare, PathBuf::from("/tmp/render.mp4"));

    assert_eq!(format_export_progress(0.0), "0%");
    assert_eq!(format_export_progress(0.504), "50%");
    assert_eq!(format_export_progress(1.2), "100%");
    assert_eq!(format_elapsed_seconds(3.4), "3.4s");

    let report = ExportReport {
        encoder_name: "h264_videotoolbox".to_string(),
        frames_written: 180,
        output_bytes: 5 * 1024 * 1024,
    };
    let summary = format_export_summary(&report);
    assert!(summary.contains("h264_videotoolbox"));
    assert!(summary.contains("180"));
    assert!(summary.contains("5.00 MB"));
}

#[test]
fn baseline_coalesced_speed_drag_avoids_drift_and_produces_one_undo_step() {
    let mut state = EditorState::new();
    let asset = sample_asset("clip.mp4", MediaKind::Video, 4_000_000, 1920, 1080);
    let asset_id = asset.id.clone();
    state.commit_edit("Add Asset", |p| {
        p.add_asset(asset);
    });
    let first = state.append_asset_to_timeline(&asset_id);
    let second = state.append_asset_to_timeline(&asset_id);
    let first_video = first[0].clone();
    let second_video = second[0].clone();
    let initial_second_start = state.active_project().clip(&second_video).unwrap().start_us;
    let initial_undo_len = state.history.undo_len();

    // Drag speed down to 0.5x (pushes second clip), then back to 1.0x -> second clip returns
    // to exact original start and 0 undo steps are committed if released at original speed.
    apply_coalesced_edit_mode(
        &mut state,
        CoalescedEvent {
            drag_started: true,
            changed: true,
            dragged: true,
            has_focus: false,
            drag_stopped: false,
            lost_focus: false,
        },
        "Change Speed",
        true,
        |p| {
            let targets = p.linked_clip_ids(&std::collections::HashSet::from([first_video.clone()]));
            p.set_clips_speed(&targets, 0.5);
        },
    );
    assert!(
        state.active_project().clip(&second_video).unwrap().start_us > initial_second_start
    );

    apply_coalesced_edit_mode(
        &mut state,
        CoalescedEvent {
            drag_started: false,
            changed: true,
            dragged: true,
            has_focus: false,
            drag_stopped: false,
            lost_focus: false,
        },
        "Change Speed",
        true,
        |p| {
            let targets = p.linked_clip_ids(&std::collections::HashSet::from([first_video.clone()]));
            p.set_clips_speed(&targets, 1.0);
        },
    );
    assert_eq!(
        state.active_project().clip(&second_video).unwrap().start_us,
        initial_second_start
    );

    apply_coalesced_edit_mode(
        &mut state,
        CoalescedEvent {
            drag_started: false,
            changed: false,
            dragged: false,
            has_focus: false,
            drag_stopped: true,
            lost_focus: false,
        },
        "Change Speed",
        true,
        |_| {},
    );
    assert_eq!(state.history.undo_len(), initial_undo_len);
}

#[test]
fn media_card_body_interact_rect_excludes_append_button() {
    let card_rect = egui::Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(230.0, 68.0));
    let plus_btn_rect = egui::Rect::from_min_max(egui::pos2(202.0, 33.0), egui::pos2(224.0, 55.0));

    let body = card_body_interact_rect(card_rect, plus_btn_rect);
    assert!(body.contains(egui::pos2(50.0, 44.0)));
    assert!(!body.contains(plus_btn_rect.center()));
    assert!(body.max.x <= plus_btn_rect.min.x - 4.0 + f32::EPSILON);
    assert_eq!(body.min, card_rect.min);
    assert_eq!(body.max.y, card_rect.max.y);
}

#[test]
fn drag_owner_handoff_prevents_previous_widget_blur_from_finishing_new_slider_drag() {
    let mut state = EditorState::new();
    let text_id = state.add_text_at_playhead().expect("text clip");
    assert_eq!(state.history.undo_len(), 1);

    // 1. User begins editing text content.
    state.begin_drag_edit_for("inspector_text_content");
    state.update_drag_edit_for("inspector_text_content", |p| {
        p.clip_mut(&text_id).unwrap().text.text = "Hello 世界".to_string();
    });
    assert_eq!(state.drag_owner(), Some("inspector_text_content"));
    assert_eq!(state.history.undo_len(), 1);

    // 2. Before TextEdit's lost_focus fires, user starts dragging the Font Size slider.
    //    That commits the previous owner's text edit cleanly and acquires ownership for Font Size.
    apply_coalesced_edit_for(
        &mut state,
        "inspector_slider:Adjust Font Size",
        CoalescedEvent {
            drag_started: true,
            changed: true,
            dragged: true,
            has_focus: false,
            drag_stopped: false,
            lost_focus: false,
        },
        "Adjust Font Size",
        false,
        |p| {
            p.clip_mut(&text_id).unwrap().text.size = 140.0;
        },
    );
    assert_eq!(state.history.undo_len(), 2);
    assert_eq!(state.drag_owner(), Some("inspector_slider:Adjust Font Size"));
    assert!(state.is_dragging_edit());

    // 3. Delayed lost_focus from TextEdit fires — must NOT prematurely finish Font Size drag!
    assert!(!state.finish_drag_edit_for("inspector_text_content", "Edit Text"));
    assert!(state.is_dragging_edit());
    assert_eq!(state.drag_owner(), Some("inspector_slider:Adjust Font Size"));
    assert_eq!(state.history.undo_len(), 2);

    // 4. Slider continues dragging and finally stops -> commits exactly 1 undo step for Font Size.
    apply_coalesced_edit_for(
        &mut state,
        "inspector_slider:Adjust Font Size",
        CoalescedEvent {
            drag_started: false,
            changed: true,
            dragged: true,
            has_focus: false,
            drag_stopped: false,
            lost_focus: false,
        },
        "Adjust Font Size",
        false,
        |p| {
            p.clip_mut(&text_id).unwrap().text.size = 180.0;
        },
    );
    apply_coalesced_edit_for(
        &mut state,
        "inspector_slider:Adjust Font Size",
        CoalescedEvent {
            drag_started: false,
            changed: false,
            dragged: false,
            has_focus: false,
            drag_stopped: true,
            lost_focus: false,
        },
        "Adjust Font Size",
        false,
        |_| {},
    );
    assert!(!state.is_dragging_edit());
    assert_eq!(state.drag_owner(), None);
    assert_eq!(state.history.undo_len(), 3);
    assert_eq!(state.active_project().clip(&text_id).unwrap().text.text, "Hello 世界");
    assert!((state.active_project().clip(&text_id).unwrap().text.size - 180.0).abs() < 1e-6);
}

#[test]
fn commit_edit_flushes_pending_inspector_edit_instead_of_discarding() {
    let mut state = EditorState::new();
    let text_id = state.add_text_at_playhead().expect("text clip created");

    // Simulate editing text in the Inspector while the TextEdit still has focus (uncommitted drag preview).
    state.begin_drag_edit_for("inspector_text_content");
    state.update_drag_edit_for("inspector_text_content", |p| {
        p.clip_mut(&text_id).unwrap().text.text = "未失焦的字幕修改".to_string();
    });
    assert!(state.is_dragging_edit());

    // Triggering another committed edit (e.g., adding a marker or clicking a toolbar action) must
    // preserve the pending edit rather than silently discarding it.
    state.add_marker_at_playhead();
    assert!(!state.is_dragging_edit());
    assert_eq!(
        state.active_project().clip(&text_id).unwrap().text.text,
        "未失焦的字幕修改"
    );
    assert_eq!(state.active_project().markers.len(), 1);
}

#[test]
fn empty_canvas_hero_shows_only_when_no_assets_and_no_clips_exist() {
    let empty = Project::default();
    assert!(should_show_empty_canvas_hero(&empty));

    // Importing an asset (even before placing clips on the timeline) dismisses the hero.
    let mut with_asset = Project::default();
    with_asset.add_asset(sample_asset("intro.mp4", MediaKind::Video, 3_000_000, 1920, 1080));
    assert!(!should_show_empty_canvas_hero(&with_asset));

    // Adding a generator text clip without any imported assets also dismisses the hero.
    let mut with_text = Project::default();
    with_text.insert_text_clip("Title", None, 0, 2 * MICROS_PER_SEC);
    assert!(!should_show_empty_canvas_hero(&with_text));

    // Adding a solid color clip without any imported assets also dismisses the hero.
    let mut with_solid = Project::default();
    with_solid.insert_solid_clip(project_model::Rgba::BLACK, None, 0, 2 * MICROS_PER_SEC);
    assert!(!should_show_empty_canvas_hero(&with_solid));
}
