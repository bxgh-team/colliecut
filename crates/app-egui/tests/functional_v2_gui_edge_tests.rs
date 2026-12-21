use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use app_egui::i18n::Lang;
use app_egui::state::{EditorState, ExportUiState, MAX_ZOOM_PX_PER_SEC, MIN_ZOOM_PX_PER_SEC};
use app_egui::theme;
use app_egui::ui::agent_presence::AgentPresenceOverlay;
use app_egui::ui::magic_show::UiLayoutAnchors;
use app_egui::ui::monitor::MonitorRenderer;
use app_egui::ui::timeline::TimelineInteraction;
use app_egui::ui::{self, UiActions};
use auto_planner::{LocalBrainContext, execute_local_brain, parse_local_commands};
use eframe::egui::{self, Pos2, Rect, Shape, vec2};
use egui_wgpu::wgpu;
use gpu_compositor::{load_cube_lut_file, parse_cube_lut_str};
use magic_agent::{MagicMode, ProbeReport, ToolImageMode};
use mcp_server::{AgentPresenceEvent, run_multi_agent_studio};
use media_analyzer::auto_reframe_project;
use media_engine::{DecodeBackend, ExportCodec, ExportQuality, PreviewScale, probe_media};
use project_model::time::{FrameRate, MICROS_PER_SEC};
use project_model::{
    AspectPreset, AssetId, Clip, ClipEffects, ClipKeyframes, ClipKind, ClipTransform, ColorGrade,
    ColorPipeline, EasingKind, LogProfile, MarkerTint, MediaAsset, MediaKind, Project, Rgba,
    SpeedRamp, Transcript, TranscriptWord, Transition, TransitionKind, ZoomMode, ZoomMove,
    export_edl, export_fcpxml,
};
use timeline_engine::{
    PlaybackTelemetry, ProjectExportConfig, TimelineDecoderPool, audit_project_visual_and_audio,
    export_project,
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "colliecut_{prefix}_{}_{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn generate_ffmpeg_video_audio(path: &Path, duration_secs: u32, width: u32, height: u32) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=size={width}x{height}:rate=30:duration={duration_secs}"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:sample_rate=48000:duration={duration_secs}"),
            "-ac",
            "2",
            "-c:v",
            "mpeg4",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            path.to_str().expect("utf8 path"),
        ])
        .status()
        .expect("spawn ffmpeg for test video");
    assert!(status.success(), "ffmpeg failed generating {}", path.display());
}

fn generate_ffmpeg_wav(path: &Path, duration_secs: u32) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=330:sample_rate=48000:duration={duration_secs}"),
            "-ac",
            "2",
            "-c:a",
            "pcm_s16le",
            path.to_str().expect("utf8 path"),
        ])
        .status()
        .expect("spawn ffmpeg for test wav");
    assert!(status.success(), "ffmpeg failed generating {}", path.display());
}

fn write_test_png(path: &Path, width: u32, height: u32) {
    let img = image::RgbaImage::from_fn(width, height, |x, y| {
        let r = ((x * 255) / width.max(1)) as u8;
        let g = ((y * 255) / height.max(1)) as u8;
        image::Rgba([r, g, 180, 255])
    });
    img.save(path).expect("save test PNG");
}

fn write_valid_cube_lut(path: &Path, size: usize) {
    let mut text = format!("TITLE \"CollieCut Test LUT\"\nLUT_3D_SIZE {size}\n");
    for b in 0..size {
        for g in 0..size {
            for r in 0..size {
                let fr = r as f32 / (size - 1) as f32;
                let fg = g as f32 / (size - 1) as f32;
                let fb = b as f32 / (size - 1) as f32;
                let rr = (fr * 1.05).clamp(0.0, 1.0);
                let gg = (fg * 0.96).clamp(0.0, 1.0);
                let bb = (fb * 0.88).clamp(0.0, 1.0);
                text.push_str(&format!("{rr:.5} {gg:.5} {bb:.5}\n"));
            }
        }
    }
    std::fs::write(path, text).expect("write valid .cube LUT");
}

fn add_probed_asset_to_project(project: &mut Project, path: &Path) -> AssetId {
    let info = probe_media(path).expect("probe generated media asset");
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "asset".to_string());
    let asset = MediaAsset {
        id: AssetId::new(),
        path: path.to_string_lossy().into_owned(),
        relative_path: None,
        name,
        kind: info.kind,
        duration_us: info.duration_us,
        width: info.width,
        height: info.height,
        fps: info.fps,
        has_audio: info.has_audio,
    };
    project.add_asset(asset)
}

fn build_headless_monitor_renderer() -> MonitorRenderer {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .expect("Metal/GPU adapter should be available");
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("colliecut-headless-gui-audit"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))
    .expect("request wgpu device");

    let target_format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let egui_renderer = Arc::new(egui::mutex::RwLock::new(egui_wgpu::Renderer::new(
        &device,
        target_format,
        None,
        1,
        false,
    )));
    let render_state = egui_wgpu::RenderState {
        adapter,
        available_adapters: Vec::new(),
        device,
        queue,
        target_format,
        renderer: egui_renderer,
    };
    MonitorRenderer::new(render_state).expect("MonitorRenderer::new succeeds")
}

fn assert_pos_finite(pos: Pos2, label: &str) {
    assert!(
        pos.x.is_finite() && pos.y.is_finite(),
        "non-finite Pos2 in {label}: {pos:?}"
    );
}

fn assert_rect_finite(rect: Rect, label: &str) {
    assert!(
        rect.min.x.is_finite()
            && rect.min.y.is_finite()
            && rect.max.x.is_finite()
            && rect.max.y.is_finite(),
        "non-finite Rect in {label}: {rect:?}"
    );
}

fn assert_clip_rect_no_nan(rect: Rect, label: &str) {
    assert!(
        !rect.min.x.is_nan()
            && !rect.min.y.is_nan()
            && !rect.max.x.is_nan()
            && !rect.max.y.is_nan(),
        "NaN in clip_rect ({label}): {rect:?}"
    );
}

fn assert_shape_no_nan(shape: &Shape, label: &str) {
    match shape {
        Shape::Noop | Shape::Callback(_) => {}
        Shape::Vec(children) => {
            for child in children {
                assert_shape_no_nan(child, label);
            }
        }
        Shape::Circle(c) => {
            assert_pos_finite(c.center, label);
            assert!(c.radius.is_finite(), "non-finite circle radius in {label}");
            assert!(c.stroke.width.is_finite(), "non-finite stroke in {label}");
        }
        Shape::Ellipse(e) => {
            assert_pos_finite(e.center, label);
            assert!(
                e.radius.x.is_finite() && e.radius.y.is_finite(),
                "non-finite ellipse radius in {label}"
            );
            assert!(e.stroke.width.is_finite(), "non-finite stroke in {label}");
        }
        Shape::LineSegment { points, stroke } => {
            assert_pos_finite(points[0], label);
            assert_pos_finite(points[1], label);
            assert!(stroke.width.is_finite(), "non-finite stroke in {label}");
        }
        Shape::Path(p) => {
            for pt in &p.points {
                assert_pos_finite(*pt, label);
            }
            assert!(p.stroke.width.is_finite(), "non-finite path stroke in {label}");
        }
        Shape::Rect(r) => {
            assert_rect_finite(r.rect, label);
            assert!(r.stroke.width.is_finite(), "non-finite rect stroke in {label}");
            assert!(r.blur_width.is_finite(), "non-finite blur_width in {label}");
        }
        Shape::Text(t) => {
            assert_pos_finite(t.pos, label);
            assert!(t.angle.is_finite(), "non-finite text angle in {label}");
            assert_rect_finite(t.galley.rect, label);
        }
        Shape::Mesh(m) => {
            for v in &m.vertices {
                assert_pos_finite(v.pos, label);
                assert!(
                    v.uv.x.is_finite() && v.uv.y.is_finite(),
                    "non-finite mesh UV in {label}: {:?}",
                    v.uv
                );
            }
        }
        Shape::QuadraticBezier(q) => {
            for pt in &q.points {
                assert_pos_finite(*pt, label);
            }
            assert!(q.stroke.width.is_finite(), "non-finite qbezier stroke in {label}");
        }
        Shape::CubicBezier(c) => {
            for pt in &c.points {
                assert_pos_finite(*pt, label);
            }
            assert!(c.stroke.width.is_finite(), "non-finite cbezier stroke in {label}");
        }
    }
}

fn assert_output_has_no_nans(ctx: &egui::Context, output: egui::FullOutput, label: &str) {
    assert!(!output.shapes.is_empty(), "expected painted shapes for {label}");
    for cs in &output.shapes {
        assert_clip_rect_no_nan(cs.clip_rect, label);
        assert_shape_no_nan(&cs.shape, label);
    }
    let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
    assert!(!primitives.is_empty(), "expected tessellated primitives for {label}");
    for prim in &primitives {
        assert_clip_rect_no_nan(prim.clip_rect, label);
        if let egui::epaint::Primitive::Mesh(mesh) = &prim.primitive {
            for v in &mesh.vertices {
                assert_pos_finite(v.pos, label);
                assert!(
                    v.uv.x.is_finite() && v.uv.y.is_finite(),
                    "non-finite tessellated UV in {label}: {:?}",
                    v.uv
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_full_editor_frame(
    ctx: &egui::Context,
    screen_rect: Rect,
    state: &mut EditorState,
    monitor_renderer: &mut MonitorRenderer,
    timeline_interaction: &mut TimelineInteraction,
    ui_anchors: &mut UiLayoutAnchors,
    agent_presence: &mut AgentPresenceOverlay,
    presence_events: &[AgentPresenceEvent],
    label: &str,
) {
    let raw_input = egui::RawInput {
        screen_rect: Some(screen_rect),
        ..Default::default()
    };
    let output = ctx.run(raw_input, |ctx| {
        ui_anchors.clear();
        let mut actions = UiActions::default();

        let _top_resp = egui::TopBottomPanel::top("top_bar")
            .exact_height(40.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ctx, |ui| {
                ui::top_bar::show(ui, state, &mut actions, ui_anchors);
            });

        let _timeline_resp = egui::TopBottomPanel::bottom("timeline_panel")
            .resizable(true)
            .default_height(260.0)
            .min_height(160.0)
            .max_height(480.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(8, 4)),
            )
            .show(ctx, |ui| {
                ui::timeline::show(
                    ui,
                    state,
                    timeline_interaction,
                    &mut actions,
                    ui_anchors,
                    None,
                );
            });

        let media_resp = egui::SidePanel::left("media_bin")
            .resizable(true)
            .default_width(240.0)
            .min_width(180.0)
            .max_width(340.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ctx, |ui| {
                ui::media_bin::show(
                    ui,
                    state,
                    monitor_renderer,
                    &mut actions,
                    ui_anchors,
                );
            });
        ui_anchors.media_bin_rect = Some(media_resp.response.rect);

        if state.show_inspector && ui::inspector::inspected_clip_id(state).is_some() {
            let inspector_resp = egui::SidePanel::right("inspector")
                .resizable(true)
                .default_width(260.0)
                .min_width(220.0)
                .max_width(360.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .inner_margin(egui::Margin::same(10)),
                )
                .show(ctx, |ui| {
                    ui::inspector::show(ui, state);
                });
            ui_anchors.inspector_rect = Some(inspector_resp.response.rect);
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG_APP))
            .show(ctx, |ui| {
                ui::monitor::show(
                    ui,
                    state,
                    monitor_renderer,
                    PlaybackTelemetry::default(),
                    &mut actions,
                );
            });

        ui::magic_panel::show(ctx, state, &mut actions);
        ui::settings_modal::show(ctx, state, &mut actions);
        ui::export_modal::show(ctx, state, &mut actions);
        ui::tts_modal::show(ctx, state, &mut actions);
        ui::help_modal::show(ctx, state);

        if !presence_events.is_empty() {
            agent_presence.ingest(presence_events, ui_anchors, screen_rect);
            assert!(agent_presence.has_active());
            agent_presence.paint(ctx);
        }
    });
    assert_output_has_no_nans(ctx, output, label);
}

#[test]
fn full_gui_headless_render_sweep_bilingual_compact_and_wide() {
    let dir = TempDirGuard::new("v2_gui_sweep");
    let vid_a_path = dir.path().join("clip_a.mp4");
    let vid_b_path = dir.path().join("clip_b.mp4");
    let wav_path = dir.path().join("bgm_loop.wav");
    let img_path = dir.path().join("overlay_card.png");
    let lut_path = dir.path().join("cinema_test.cube");

    generate_ffmpeg_video_audio(&vid_a_path, 4, 640, 360);
    generate_ffmpeg_video_audio(&vid_b_path, 3, 640, 360);
    generate_ffmpeg_wav(&wav_path, 4);
    write_test_png(&img_path, 320, 180);
    write_valid_cube_lut(&lut_path, 4);

    let mut state = EditorState::new();
    let mut hero_vid_id = None;
    let mut text_clip_id = None;
    let mut solid_clip_id = None;
    let mut image_clip_id = None;
    let mut audio_clip_id = None;

    state.commit_edit("Build Rich V2 Timeline", |p| {
        p.name = "CollieCut V2 Stress UI 测试".to_string();

        let vid_a = add_probed_asset_to_project(p, &vid_a_path);
        let vid_b = add_probed_asset_to_project(p, &vid_b_path);
        let bgm_id = add_probed_asset_to_project(p, &wav_path);
        let img_id = add_probed_asset_to_project(p, &img_path);

        let f_aroll = p.create_media_folder("A-Roll 主镜头");
        let f_broll = p.create_media_folder("B-Roll & BGM");
        p.assign_asset_to_folder(&vid_a, Some(&f_aroll));
        p.assign_asset_to_folder(&vid_b, Some(&f_broll));
        p.assign_asset_to_folder(&bgm_id, Some(&f_broll));
        p.assign_asset_to_folder(&img_id, Some(&f_broll));

        // Intro solid on V1 [0, 1.0s]
        let solid_id = p
            .insert_solid_clip(Rgba::new(0.15, 0.25, 0.45, 1.0), None, 0, 1_000_000)
            .expect("insert intro solid");
        solid_clip_id = Some(solid_id);

        // Rich hero video+audio clip on V1+A1 [1.0s, 3.0s]
        let v1_id = p.video_tracks[0].id.clone();
        let inserted_a = p.insert_asset_at(&vid_a, Some(&v1_id), 1_000_000);
        let hero_id = inserted_a[0].clone();
        let linked_aud_id = inserted_a.get(1).cloned();
        if let Some(c) = p.clip_mut(&hero_id) {
            c.duration_us = 2_000_000;
        }
        if let Some(ref aid) = linked_aud_id
            && let Some(ac) = p.clip_mut(aid)
        {
            ac.duration_us = 2_000_000;
        }

        // Apply Phase 4-8 features on hero clip
        p.reverse_clip(&hero_id);
        p.set_clip_speed_ramp(
            &hero_id,
            Some(SpeedRamp::hero_slowmo(0.0, 2.0)),
            Some(0.5),
        );

        let mut kf = ClipKeyframes::default();
        kf.scale.set_point(
            0,
            1.0,
            EasingKind::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            },
        );
        kf.scale.set_point(1_000_000, 1.35, EasingKind::EaseInOut);
        kf.x.set_point(0, 0.0, EasingKind::Linear);
        kf.x.set_point(1_000_000, 0.08, EasingKind::EaseOut);
        kf.y.set_point(0, 0.0, EasingKind::Hold);
        kf.rotation_deg.set_point(0, -4.0, EasingKind::EaseInOut);
        kf.rotation_deg.set_point(1_000_000, 6.0, EasingKind::EaseInOut);
        kf.opacity.set_point(0, 0.85, EasingKind::Linear);
        kf.opacity.set_point(500_000, 1.0, EasingKind::Linear);
        kf.volume_db.set_point(0, -3.0, EasingKind::EaseInOut);
        kf.volume_db.set_point(1_000_000, 0.0, EasingKind::Linear);

        if let Some(c) = p.clip_mut(&hero_id) {
            c.transform = Some(ClipTransform {
                scale: 1.25,
                x: 0.04,
                y: -0.02,
                zoom: Some(ZoomMove::starter(ZoomMode::InOut, 2.0)),
            });
            c.grade = Some(ColorGrade {
                look: "Film print".to_string(),
                exposure: 0.15,
                contrast: 1.12,
                saturation: 1.08,
            });
            c.effects = Some(ClipEffects {
                rotation_deg: 3.5,
                vignette: 0.42,
                film_grain: 0.22,
                corner_radius: 0.14,
                chroma_key_enabled: true,
                chroma_key_color: Rgba::new(0.0, 0.694, 0.251, 1.0),
                chroma_key_tolerance: 0.26,
                chroma_key_softness: 0.10,
                delogo: None,
                extra_delogos: [None; 3],
                ..Default::default()
            });
            c.color_pipeline = Some(ColorPipeline {
                log_profile: LogProfile::AppleLog,
                custom_lut_path: Some(lut_path.to_string_lossy().into_owned()),
                lut_intensity: 0.85,
            });
            c.transition_in = Some(Transition {
                kind: TransitionKind::WhipPan,
                duration_us: 400_000,
            });
            c.keyframes = Some(kf.clone());
            c.captioned = true;
        }
        if let Some(ref aid) = linked_aud_id
            && let Some(ac) = p.clip_mut(aid)
        {
            ac.keyframes = Some(kf);
        }

        // Freeze-frame clip on V1 after hero clip
        let hero_end = p.clip(&hero_id).map(|c| c.end_us()).unwrap_or(3_000_000);
        let inserted_b = p.insert_asset_at(&vid_b, Some(&v1_id), hero_end);
        let clip_b_id = inserted_b[0].clone();
        let _freeze_id = p.insert_freeze_frame(&clip_b_id, hero_end + 500_000, 1_000_000);

        // V2 image PiP + Text title
        let v2_id = p.video_tracks[1].id.clone();
        let img_clips = p.insert_asset_at(&img_id, Some(&v2_id), 600_000);
        image_clip_id = img_clips.into_iter().next();
        let tid = p
            .insert_text_clip("CollieCut v2.0 字幕标题", Some(&v2_id), 2_200_000, 1_500_000)
            .expect("insert text clip");
        text_clip_id = Some(tid);

        // Standalone BGM on A2
        let a2_id = p.audio_tracks[1].id.clone();
        let bgm_clips = p.insert_asset_at(&bgm_id, Some(&a2_id), 0);
        audio_clip_id = bgm_clips.into_iter().next();

        // Transcript + CaptionTrack
        p.asset_transcripts.insert(
            vid_a,
            Transcript {
                language: "zh".to_string(),
                words: vec![
                    TranscriptWord {
                        start_us: 100_000,
                        end_us: 600_000,
                        text: "欢迎来到".to_string(),
                    },
                    TranscriptWord {
                        start_us: 650_000,
                        end_us: 1_200_000,
                        text: "CollieCut".to_string(),
                    },
                    TranscriptWord {
                        start_us: 1_250_000,
                        end_us: 1_850_000,
                        text: "Studio".to_string(),
                    },
                ],
            },
        );
        p.enable_captions(None);

        // Markers & In/Out range
        p.add_marker(500_000, "Intro Beat", MarkerTint::Yellow);
        p.add_marker(1_500_000, "Hero Ramp", MarkerTint::Purple);
        p.add_marker(3_000_000, "Freeze", MarkerTint::Red);
        p.in_point_us = Some(250_000);
        p.out_point_us = Some(3_500_000);

        hero_vid_id = Some(hero_id);
    });

    let hero_id = hero_vid_id.expect("hero clip id");
    let text_id = text_clip_id.expect("text clip id");
    let solid_id = solid_clip_id.expect("solid clip id");
    let image_id = image_clip_id.expect("image clip id");
    let audio_id = audio_clip_id.expect("audio clip id");

    for asset in &state.active_project().assets.clone() {
        state.asset_cache.load_asset_extras(asset);
    }

    state.playhead_us = 1_400_000;
    state.select_clip(&hero_id, false, false);
    state.show_inspector = true;
    state.show_telemetry_hud = true;
    state.magic_prompt = "@playhead @selected 放大这里 电影感".to_string();
    state.magic_last_summary = Some("Multi-Agent Studio ready (96/100)".to_string());
    state.magic_last_changed = true;
    state.magic_steps = vec![
        "Director: Auto-reframed".to_string(),
        "Colorist: Applied Apple Log + LUT".to_string(),
    ];
    state.mcp_status_url = Some("http://127.0.0.1:17865/mcp".to_string());

    let mut monitor_renderer = build_headless_monitor_renderer();
    let mut pool = TimelineDecoderPool::new(DecodeBackend::Auto);
    if let Ok(resolved) =
        pool.resolve_frame_at(state.active_project(), state.playhead_us, 640, 360, false)
    {
        monitor_renderer.update_preview(Some(Arc::new(resolved)), 640, 360, PreviewScale::Half);
    }

    let mut timeline_interaction = TimelineInteraction::new();
    let mut ui_anchors = UiLayoutAnchors::default();
    let mut agent_presence = AgentPresenceOverlay::new();

    let ctx = egui::Context::default();
    theme::configure_fonts_and_style(&ctx);

    let viewports = [(1024.0_f32, 680.0_f32), (1920.0_f32, 1080.0_f32)];
    let langs = [Lang::ZhCn, Lang::En];

    for &lang in &langs {
        for &(vw, vh) in &viewports {
            state.lang = lang;
            state.show_inspector = true;
            state.select_clip(&hero_id, false, false);
            state.magic_mode = if lang == Lang::ZhCn {
                MagicMode::AiAgent
            } else {
                MagicMode::FastBeatCut
            };

            let screen_rect = Rect::from_min_size(Pos2::ZERO, vec2(vw, vh));
            let presence_events = vec![
                AgentPresenceEvent {
                    seq: 1,
                    agent_name: "Claude".to_string(),
                    tool_name: "set_grade".to_string(),
                    clip_id: Some(hero_id.clone()),
                    time_us: Some(1_400_000),
                    timestamp_ms: 1000,
                },
                AgentPresenceEvent {
                    seq: 2,
                    agent_name: "Cursor".to_string(),
                    tool_name: "import_media".to_string(),
                    clip_id: None,
                    time_us: Some(500_000),
                    timestamp_ms: 1050,
                },
                AgentPresenceEvent {
                    seq: 3,
                    agent_name: "Codex".to_string(),
                    tool_name: "set_speed_ramp".to_string(),
                    clip_id: None,
                    time_us: Some(2_000_000),
                    timestamp_ms: 1100,
                },
                AgentPresenceEvent {
                    seq: 4,
                    agent_name: "Antigravity".to_string(),
                    tool_name: "visual_critique".to_string(),
                    clip_id: Some(text_id.clone()),
                    time_us: Some(2_500_000),
                    timestamp_ms: 1150,
                },
            ];

            for frame_idx in 0..2 {
                state.magic_panel_open = true;
                state.settings_modal_open = true;
                state.export_modal_open = true;
                state.tts_modal_open = true;
                state.tts_text = "欢迎使用 CollieCut 内置文字转语音！".to_string();
                state.help_modal_open = true;

                let label = format!("{lang:?} {vw}x{vh} frame#{frame_idx}");
                render_full_editor_frame(
                    &ctx,
                    screen_rect,
                    &mut state,
                    &mut monitor_renderer,
                    &mut timeline_interaction,
                    &mut ui_anchors,
                    &mut agent_presence,
                    &presence_events,
                    &label,
                );
            }
        }
    }

    // Extra audit passes: Text / Solid / Image / Audio inspector variants, zoom extremes,
    // export progress/error states, settings probe report, and empty project render.
    let compact_rect = Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 680.0));
    state.settings_probe_report = Some(ProbeReport {
        ok: true,
        model_replied: "deepseek-chat".to_string(),
        supports_tools: true,
        supports_vision: false,
        suggested_image_mode: ToolImageMode::TextOnly,
        detail: "Connected cleanly".to_string(),
    });
    state.export_codec = ExportCodec::Wav;
    state.export_state = ExportUiState::Running {
        started: Instant::now(),
        progress: 0.42,
    };
    state.zoom_px_per_sec = MIN_ZOOM_PX_PER_SEC;

    for (kind_label, cid) in [
        ("Text", text_id),
        ("Solid", solid_id),
        ("Image", image_id),
        ("Audio", audio_id),
    ] {
        state.lang = Lang::ZhCn;
        state.select_clip(&cid, false, false);
        state.show_inspector = true;
        state.magic_panel_open = true;
        state.settings_modal_open = true;
        state.export_modal_open = true;
        state.help_modal_open = false;
        render_full_editor_frame(
            &ctx,
            compact_rect,
            &mut state,
            &mut monitor_renderer,
            &mut timeline_interaction,
            &mut ui_anchors,
            &mut agent_presence,
            &[],
            kind_label,
        );
    }

    state.export_state = ExportUiState::HevcUnavailable("HEVC unsupported".to_string());
    state.zoom_px_per_sec = MAX_ZOOM_PX_PER_SEC;
    state.settings_probe_report = None;
    state.settings_probe_error = Some("Probe error check".to_string());
    state.mcp_status_url = None;
    state.mcp_error = Some("Port busy".to_string());
    render_full_editor_frame(
        &ctx,
        compact_rect,
        &mut state,
        &mut monitor_renderer,
        &mut timeline_interaction,
        &mut ui_anchors,
        &mut agent_presence,
        &[],
        "ErrorAndMaxZoomState",
    );

    // Empty project render pass across both languages at compact viewport
    let mut empty_state = EditorState::new();
    // Exercise the real project-switch path on the same device and queue.
    monitor_renderer.clear_thumbnails();
    monitor_renderer.invalidate_preview();
    monitor_renderer.update_preview(None, 640, 360, PreviewScale::Half);
    assert!(monitor_renderer.preview_texture_id().is_some());
    for lang in [Lang::ZhCn, Lang::En] {
        empty_state.lang = lang;
        empty_state.magic_panel_open = true;
        empty_state.export_modal_open = true;
        render_full_editor_frame(
            &ctx,
            compact_rect,
            &mut empty_state,
            &mut monitor_renderer,
            &mut timeline_interaction,
            &mut ui_anchors,
            &mut agent_presence,
            &[],
            &format!("EmptyProject {lang:?}"),
        );
    }

    timeline_interaction.clear_textures();
    monitor_renderer.destroy();
}

#[test]
fn combined_phase4_to_8_stress_export_mp4() {
    let dir = TempDirGuard::new("v2_stress_export");
    let src_video = dir.path().join("source_5s.mp4");
    let lut_path = dir.path().join("warm_log_lut.cube");
    let out_mp4 = dir.path().join("combined_stress_out.mp4");

    generate_ffmpeg_video_audio(&src_video, 5, 640, 360);
    write_valid_cube_lut(&lut_path, 4);

    let mut project = Project::new("CombinedStressV2");
    project.width = 640;
    project.height = 360;
    project.fps = FrameRate { num: 30, den: 1 };

    let asset_id = add_probed_asset_to_project(&mut project, &src_video);

    // 1. Outgoing intro clip [0, 1.0s] so WhipPan transition_in activates on the cut at 1.0s.
    let v1_id = project.video_tracks[0].id.clone();
    let _intro_id = project.insert_solid_clip(
        Rgba::new(0.18, 0.22, 0.30, 1.0),
        Some(&v1_id),
        0,
        1_000_000,
    );

    // 2. Hero clip [1.0s, 3.0s] combining Phase 4-8 features simultaneously.
    let inserted = project.insert_asset_at(&asset_id, Some(&v1_id), 1_000_000);
    let hero_vid_id = inserted[0].clone();
    let hero_aud_id = inserted.get(1).cloned().expect("linked audio clip");

    if let Some(c) = project.clip_mut(&hero_vid_id) {
        c.duration_us = 2_000_000;
    }
    if let Some(ac) = project.clip_mut(&hero_aud_id) {
        ac.duration_us = 2_000_000;
    }

    assert!(project.reverse_clip(&hero_vid_id));
    assert!(project.set_clip_speed_ramp(
        &hero_vid_id,
        Some(SpeedRamp::hero_slowmo(0.0, 2.0)),
        Some(0.65),
    ));

    let mut kf = ClipKeyframes::default();
    kf.scale.set_point(
        0,
        1.0,
        EasingKind::CubicBezier {
            x1: 0.22,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        },
    );
    kf.scale.set_point(1_500_000, 1.28, EasingKind::EaseInOut);
    kf.x.set_point(0, -0.04, EasingKind::EaseInOut);
    kf.x.set_point(1_500_000, 0.04, EasingKind::EaseInOut);
    kf.y.set_point(0, 0.0, EasingKind::Linear);
    kf.rotation_deg.set_point(0, -5.0, EasingKind::EaseInOut);
    kf.rotation_deg.set_point(1_500_000, 5.0, EasingKind::EaseInOut);
    kf.opacity.set_point(0, 0.85, EasingKind::Linear);
    kf.opacity.set_point(600_000, 1.0, EasingKind::Linear);
    kf.volume_db.set_point(0, -6.0, EasingKind::EaseInOut);
    kf.volume_db.set_point(1_000_000, 0.0, EasingKind::EaseInOut);

    if let Some(c) = project.clip_mut(&hero_vid_id) {
        c.keyframes = Some(kf.clone());
        c.color_pipeline = Some(ColorPipeline {
            log_profile: LogProfile::AppleLog,
            custom_lut_path: Some(lut_path.to_string_lossy().into_owned()),
            lut_intensity: 0.85,
        });
        c.effects = Some(ClipEffects {
            rotation_deg: 4.0,
            vignette: 0.45,
            film_grain: 0.25,
            corner_radius: 0.12,
            chroma_key_enabled: true,
            chroma_key_color: Rgba::new(0.0, 0.694, 0.251, 1.0),
            chroma_key_tolerance: 0.24,
            chroma_key_softness: 0.10,
            delogo: None,
            extra_delogos: [None; 3],
            ..Default::default()
        });
        c.transition_in = Some(Transition {
            kind: TransitionKind::WhipPan,
            duration_us: 400_000,
        });
        c.captioned = true;
    }
    if let Some(ac) = project.clip_mut(&hero_aud_id) {
        ac.keyframes = Some(kf);
    }

    // Karaoke captions derived from transcript
    project.asset_transcripts.insert(
        asset_id,
        Transcript {
            language: "en".to_string(),
            words: vec![
                TranscriptWord {
                    start_us: 100_000,
                    end_us: 700_000,
                    text: "CollieCut".to_string(),
                },
                TranscriptWord {
                    start_us: 750_000,
                    end_us: 1_400_000,
                    text: "Stress".to_string(),
                },
                TranscriptWord {
                    start_us: 1_450_000,
                    end_us: 2_100_000,
                    text: "Export".to_string(),
                },
            ],
        },
    );
    project.enable_captions(None);
    if let Some(cap) = project.captions.as_mut() {
        cap.style.highlight = true;
    }

    let mut last_progress = -1.0_f32;
    let cfg = ProjectExportConfig {
        output_path: out_mp4.clone(),
        codec: ExportCodec::H264,
        quality: ExportQuality::Web,
        use_in_out: false,
        backend: DecodeBackend::Auto,
    };

    let report = match export_project(&project, &cfg, |p| {
        assert!(p.is_finite(), "export progress must be finite, got {p}");
        assert!(
            p >= last_progress - 1e-6,
            "progress regressed: {last_progress} -> {p}"
        );
        last_progress = p;
    }) {
        Ok(rep) => rep,
        Err(err) if err.to_string().contains("no LGPL H.264 encoder available") => {
            // Headless Linux runners using distro FFmpeg without libopenh264/VAAPI/NVENC
            // cannot run strict-LGPL H.264; verify full timeline audio mixdown via WAV instead.
            let out_wav = dir.path.join("combined_stress.wav");
            let wav_cfg = ProjectExportConfig {
                output_path: out_wav.clone(),
                codec: ExportCodec::Wav,
                quality: ExportQuality::High,
                use_in_out: false,
                backend: DecodeBackend::Auto,
            };
            let wav_rep = export_project(&project, &wav_cfg, |_| {})
                .expect("WAV fallback stress export should succeed");
            assert!(out_wav.is_file() && wav_rep.output_bytes > 4_000);
            return;
        }
        Err(err) => panic!("combined stress MP4 export should succeed: {err:?}"),
    };

    assert!(out_mp4.exists(), "exported MP4 should exist");
    assert!(
        report.output_bytes > 5_000,
        "exported MP4 too small: {} bytes",
        report.output_bytes
    );
    assert!(
        report.frames_written >= 60,
        "expected >=60 frames, got {}",
        report.frames_written
    );

    let probed = probe_media(&out_mp4).expect("probe exported MP4");
    assert_eq!(probed.kind, MediaKind::Video);
    assert_eq!(probed.width, 640);
    assert_eq!(probed.height, 360);
    assert!(probed.has_audio, "exported MP4 should contain audio stream");
    assert!(
        probed.duration_us >= 2_000_000,
        "unexpectedly short exported duration: {}",
        probed.duration_us
    );
}

#[test]
fn malformed_cube_lut_parsing_returns_err_without_panicking() {
    let malformed_cases = [
        "",
        "   \n# only comments\n",
        "TITLE \"No Size\"\n0.0 0.0 0.0\n1.0 1.0 1.0\n",
        "LUT_1D_SIZE 256\n0.0 0.0 0.0\n",
        "LUT_3D_SIZE\n0.0 0.0 0.0\n",
        "LUT_3D_SIZE 1\n0.0 0.0 0.0\n",
        "LUT_3D_SIZE 500\n",
        "LUT_3D_SIZE -4\n",
        "LUT_3D_SIZE not_a_number\n",
        "LUT_3D_SIZE 2\n0.0 0.0 0.0\n1.0 1.0 1.0\n",
        "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n0.5 0.5 0.5\n",
    ];
    for (idx, body) in malformed_cases.iter().enumerate() {
        let res = parse_cube_lut_str(body);
        assert!(
            res.is_err(),
            "case #{idx} should fail to parse: {body:?} -> got {res:?}"
        );
    }

    let dir = TempDirGuard::new("bad_cube");
    let missing = dir.path().join("does_not_exist.cube");
    assert!(load_cube_lut_file(&missing).is_err());

    let binary_path = dir.path().join("binary_junk.cube");
    std::fs::write(&binary_path, [0xFF, 0xFE, 0x00, 0x80, 0xC3, 0x28]).unwrap();
    assert!(load_cube_lut_file(&binary_path).is_err());
}

#[test]
fn missing_asset_file_handled_gracefully_without_panics() {
    let dir = TempDirGuard::new("missing_asset");
    let ghost_video = dir.path().join("ghost_video.mp4");
    let ghost_image = dir.path().join("ghost_still.png");
    let ghost_audio = dir.path().join("ghost_bgm.wav");

    let mut project = Project::new("MissingAssets");
    let vid_aid = project.add_asset(MediaAsset {
        id: AssetId::new(),
        path: ghost_video.to_string_lossy().into_owned(),
        relative_path: None,
        name: "ghost_video.mp4".to_string(),
        kind: MediaKind::Video,
        duration_us: 3_000_000,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    });
    let img_aid = project.add_asset(MediaAsset {
        id: AssetId::new(),
        path: ghost_image.to_string_lossy().into_owned(),
        relative_path: None,
        name: "ghost_still.png".to_string(),
        kind: MediaKind::Image,
        duration_us: 2_000_000,
        width: 1280,
        height: 720,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: false,
    });
    let aud_aid = project.add_asset(MediaAsset {
        id: AssetId::new(),
        path: ghost_audio.to_string_lossy().into_owned(),
        relative_path: None,
        name: "ghost_bgm.wav".to_string(),
        kind: MediaKind::Audio,
        duration_us: 3_000_000,
        width: 0,
        height: 0,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    });

    project.append_asset(&vid_aid);
    project.append_asset(&img_aid);
    project.append_asset(&aud_aid);

    // 1. TimelineDecoderPool returns Err on missing video, and skips missing image gracefully.
    let mut pool = TimelineDecoderPool::new(DecodeBackend::Software);
    let vid_res = pool.resolve_frame_at(&project, 500_000, 640, 360, false);
    assert!(vid_res.is_err(), "missing video should return Err, not panic");
    let img_res = pool.resolve_frame_at(&project, 3_500_000, 640, 360, false);
    assert!(img_res.is_ok(), "missing image layer should skip gracefully");

    // 2. audit_project_visual_and_audio completes without panicking (skips failing video frames).
    let critique = audit_project_visual_and_audio(&project, None, DecodeBackend::Software, 4)
        .expect("audit_project_visual_and_audio should not error or panic on missing files");
    assert!(critique.sampled_frames <= 4);
    assert!(critique.score <= 100);

    // 3. auto_reframe_project completes without panicking.
    let reframe =
        auto_reframe_project(&mut project, AspectPreset::Vertical9x16, true, DecodeBackend::Software);
    assert_eq!(reframe.target_width, 1080);
    assert_eq!(reframe.target_height, 1920);
}

#[test]
fn locked_track_rejects_phase5_and_phase6_clip_mutations() {
    let dir = TempDirGuard::new("locked_track");
    let vid_path = dir.path().join("sample.mp4");
    generate_ffmpeg_video_audio(&vid_path, 3, 320, 180);

    let mut project = Project::new("LockedTrackGuard");
    let asset_id = add_probed_asset_to_project(&mut project, &vid_path);
    let v1_id = project.video_tracks[0].id.clone();
    let v2_id = project.video_tracks[1].id.clone();

    let inserted = project.insert_asset_at(&asset_id, Some(&v1_id), 0);
    let vid_id = inserted[0].clone();
    let linked_aud_id = inserted[1].clone();
    let text_id = project
        .insert_text_clip("Locked Title", Some(&v2_id), 0, 2_000_000)
        .expect("insert locked text clip");
    let solid_id = project
        .insert_solid_clip(Rgba::BLACK, Some(&v2_id), 2_000_000, 1_500_000)
        .expect("insert locked solid clip");

    // Lock both V1 and V2
    project.video_tracks[0].locked = true;
    project.video_tracks[1].locked = true;
    let clips_before = project.clips.len();

    assert!(!project.reverse_clip(&vid_id));
    assert!(!project.clip(&vid_id).unwrap().reversed);

    assert!(!project.set_clip_speed_ramp(
        &vid_id,
        Some(SpeedRamp::hero_slowmo(0.0, 2.0)),
        Some(0.5),
    ));
    assert!(project.clip(&vid_id).unwrap().speed_ramp.is_none());
    assert!((project.clip(&vid_id).unwrap().speed - 1.0).abs() < 1e-9);

    assert!(
        project
            .insert_freeze_frame(&vid_id, 1_000_000, 1_000_000)
            .is_none()
    );
    assert_eq!(project.clips.len(), clips_before);

    assert!(!project.set_title_style(
        &text_id,
        Some("Modified".to_string()),
        Some("Helvetica".to_string()),
        Some(false),
        Some(200.0),
        Some(Rgba::new(1.0, 0.0, 0.0, 1.0)),
        Some(0.1),
        Some(0.2),
    ));
    assert_eq!(project.clip(&text_id).unwrap().text.text, "Locked Title");

    assert!(!project.set_solid_color(&solid_id, Rgba::WHITE));
    assert_eq!(project.clip(&solid_id).unwrap().color, Rgba::BLACK);

    // Partially locked linked pair: V1 unlocked, A1 locked -> reverse_clip protects locked A1.
    project.video_tracks[0].locked = false;
    project.audio_tracks[0].locked = true;
    assert!(project.reverse_clip(&vid_id));
    assert!(project.clip(&vid_id).unwrap().reversed);
    assert!(
        !project.clip(&linked_aud_id).unwrap().reversed,
        "locked A1 partner must not be reversed when V1 is unlocked"
    );
}

#[test]
fn empty_project_handled_gracefully_across_interchange_and_ai_pipelines() {
    let mut empty = Project::default();
    assert!(empty.clips.is_empty());
    assert_eq!(empty.duration_us(), 0);

    let fcpxml = export_fcpxml(&empty);
    assert!(fcpxml.contains("<fcpxml version=\"1.10\">"));
    assert!(fcpxml.contains("</fcpxml>"));

    let edl = export_edl(&empty);
    assert!(edl.contains("TITLE:"));
    assert!(edl.contains("FCM: NON-DROP FRAME"));

    let critique = audit_project_visual_and_audio(&empty, None, DecodeBackend::Software, 6)
        .expect("audit empty project succeeds");
    assert_eq!(critique.score, 0);
    assert_eq!(critique.sampled_frames, 0);
    assert!(!critique.issues.is_empty());

    let reframe =
        auto_reframe_project(&mut empty, AspectPreset::Vertical9x16, true, DecodeBackend::Software);
    assert_eq!(reframe.target_width, 1080);
    assert_eq!(reframe.target_height, 1920);
    assert!(reframe.reframed_clips.is_empty());
    assert_eq!(reframe.total_keyframes_created, 0);

    let mut empty_for_studio = Project::default();
    let studio_rep = run_multi_agent_studio(
        &mut empty_for_studio,
        "cinematic 9:16 加字幕",
        Some(AspectPreset::Vertical9x16),
        true,
        DecodeBackend::Software,
        None,
    );
    assert_eq!(studio_rep.steps.len(), 5);
    assert_eq!(studio_rep.critique_before, Some(0));
}

#[test]
fn local_brain_handles_weird_and_adversarial_inputs_without_panics_or_nans() {
    let mut project = Project::new("LocalBrainFuzz");
    let v1 = project.video_tracks[0].id.clone();
    let solid = Clip::new(v1, ClipKind::Solid, None, 0, 3 * MICROS_PER_SEC);
    let solid_id = solid.id.clone();
    project.clips.push(solid);

    let ctx = LocalBrainContext {
        playhead_us: 1_000_000,
        selected_clips: vec![solid_id],
    };

    let huge_digits = format!("定格 {}s", "9".repeat(400));
    let weird_inputs = [
        "",
        "   \t\n\r  ",
        "🎬🔥🐶✂️🎞️💯🚀✨",
        "🐶 放大这里 🎬✨",
        "'; DROP TABLE media_notes; --",
        "1' OR '1'='1' /* */",
        "<script>alert('xss')</script>\0\r\n",
        "加标题 \"<img src=x onerror=alert(1)>\" 3s",
        "99999x",
        "0x",
        "-99999x",
        "99999x speed",
        "freeze 99999s",
        "freeze 1e309s",
        &huge_digits,
        "1000000倍速",
        "zoom in 99999x",
        "放大这里 提亮 加字幕 竖屏 9:16 film print 加叠化 打标记 \"Beat🔥\"",
        "zoom in 150% and brighter and mono and 2x and add title \"Hello 世界 🌍\" at end 4s",
    ];

    let mut empty = Project::default();
    for input in weird_inputs {
        let _ = execute_local_brain(&mut empty, input, &LocalBrainContext::default());
        let _ = execute_local_brain(&mut project, input, &ctx);

        for c in &project.clips {
            assert!(c.start_us >= 0, "negative start_us for input {input:?}");
            assert!(c.duration_us >= 0, "negative duration_us for input {input:?}");
            assert!(c.speed.is_finite(), "non-finite speed for input {input:?}");
            assert!(c.gain_db.is_finite(), "non-finite gain_db for input {input:?}");
            assert!(c.text.size.is_finite(), "non-finite text size for input {input:?}");
            assert!(
                c.text.x.is_finite() && c.text.y.is_finite(),
                "non-finite text pos for input {input:?}"
            );
            if let Some(tf) = c.transform {
                assert!(
                    tf.scale.is_finite() && tf.x.is_finite() && tf.y.is_finite(),
                    "non-finite transform for input {input:?}"
                );
            }
            if let Some(ref g) = c.grade {
                assert!(
                    g.exposure.is_finite() && g.contrast.is_finite() && g.saturation.is_finite(),
                    "non-finite grade for input {input:?}"
                );
            }
        }
    }

    assert!(parse_local_commands("99999x").is_empty());

    // Verify a valid mixed ZH/EN compound instruction on a real video clip applies cleanly.
    let dir = TempDirGuard::new("lb_video");
    let vid_path = dir.path().join("lb.mp4");
    generate_ffmpeg_video_audio(&vid_path, 3, 320, 180);
    let mut vid_proj = Project::new("LBCompound");
    let aid = add_probed_asset_to_project(&mut vid_proj, &vid_path);
    let inserted = vid_proj.append_asset(&aid);
    let vid_cid = inserted[0].clone();
    let lb_ctx = LocalBrainContext {
        playhead_us: 1_000_000,
        selected_clips: vec![vid_cid],
    };
    let res = execute_local_brain(
        &mut vid_proj,
        "放大这里 2x 倒放 加字幕 film print 提亮 竖屏 9:16 打标记 \"Drop\"",
        &lb_ctx,
    )
    .expect("compound ZH/EN LocalBrain command should match");
    assert!(res.changed);
    assert_eq!(vid_proj.width, 1080);
    assert_eq!(vid_proj.height, 1920);
    assert!(vid_proj.captions.is_some());
    assert!(!vid_proj.markers.is_empty());
    let mut unique_ids = HashSet::new();
    for c in &vid_proj.clips {
        assert!(unique_ids.insert(c.id.clone()));
    }
}

// ============================================================================
// Repro tests for real production defects uncovered during Domain C QA audit
// ============================================================================

#[test]
fn repro_defect_cube_lut_accepts_nan_and_inf_triplets() {
    // Root cause: crates/gpu-compositor/src/cube_lut.rs:123-126 parses f32 triplets
    // and calls `.clamp(0.0, 1.0)` without checking `.is_finite()`, allowing NaN/Inf
    // entries into `ParsedCubeLut::table`.
    let nan_cube =
        "LUT_3D_SIZE 2\nNaN 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
    let res = parse_cube_lut_str(nan_cube);
    assert!(
        res.is_err(),
        "DEFECT REPRO (cube_lut.rs:123): parse_cube_lut_str accepted NaN RGB triplet: {res:?}"
    );
}

#[test]
fn repro_defect_set_clip_speed_ramp_mutates_locked_linked_audio_track() {
    // Root cause: crates/project-model/src/ops.rs:1534-1554 checks `is_track_locked(&target.track_id)`
    // only on the target clip and iterates `linked_clip_ids` without filtering via `unlocked_clip_ids`.
    let dir = TempDirGuard::new("repro_ramp_lock");
    let vid_path = dir.path().join("sample.mp4");
    generate_ffmpeg_video_audio(&vid_path, 3, 320, 180);

    let mut project = Project::new("RampLockRepro");
    let asset_id = add_probed_asset_to_project(&mut project, &vid_path);
    let v1_id = project.video_tracks[0].id.clone();
    let inserted = project.insert_asset_at(&asset_id, Some(&v1_id), 0);
    let vid_id = inserted[0].clone();
    let linked_aud_id = inserted[1].clone();

    project.video_tracks[0].locked = false;
    project.audio_tracks[0].locked = true;

    let _ = project.set_clip_speed_ramp(
        &vid_id,
        Some(SpeedRamp::hero_slowmo(0.0, 2.0)),
        Some(0.5),
    );
    assert!(
        project.clip(&linked_aud_id).unwrap().speed_ramp.is_none(),
        "DEFECT REPRO (ops.rs:1534): set_clip_speed_ramp mutated linked audio clip on locked A1 track!"
    );
}

#[test]
fn repro_defect_local_brain_speed_substring_false_match() {
    // Root cause: crates/auto-planner/src/local_brain.rs:759-773 uses plain `.contains()`
    // substring checks for "2x"/"0.5x"/"3x"/"4x", so "12x" matches "2x" and "10.5x" matches "0.5x".
    let cmds_12x = parse_local_commands("12x");
    assert!(
        cmds_12x.is_empty(),
        "DEFECT REPRO (local_brain.rs:759): '12x' falsely matched {:?}",
        cmds_12x
    );
}

#[test]
fn portrait_preview_expands_seeks_and_restores_without_editing() {
    use app_egui::shortcuts::{
        ShortcutEvent, apply_shortcut, is_shortcut_allowed_with_modals, resolve_shortcut_key,
    };
    let mut state = EditorState::new();
    state.lang = Lang::En;
    state.commit_edit("Portrait", |p| {
        p.apply_aspect_preset(AspectPreset::Vertical9x16)
    });
    state.add_solid_at_playhead().unwrap();
    let revision = state.history.current_revision();
    let duration = state.active_project().duration_us();
    let renderer = build_headless_monitor_renderer();
    let ctx = egui::Context::default();
    let frame = |state: &mut EditorState, events| {
        let mut actions = UiActions::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0))),
            events,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    ui::monitor::show(
                        ui,
                        state,
                        &renderer,
                        PlaybackTelemetry::default(),
                        &mut actions,
                    );
                });
        });
        (out, actions)
    };
    let click = |state: &mut EditorState, pos| {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        frame(state, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(state, vec![button(false)]).1
    };
    frame(&mut state, vec![]);
    let button = frame(&mut state, vec![])
        .0
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Expand  F" => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
        .expect("expand button visible");
    click(&mut state, button);
    assert!(state.preview_expanded);
    let (out, _) = frame(&mut state, vec![]);
    assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(r)
        if r.rect.height() > 650.0 && (r.rect.aspect_ratio() - 9.0 / 16.0).abs() < 0.001)));
    let seek = click(&mut state, egui::pos2(640.0, 666.0));
    assert_eq!(seek.seek_to_us, Some(duration / 2));
    assert!(!is_shortcut_allowed_with_modals(
        ShortcutEvent::SplitAtPlayhead,
        &state
    ));
    assert!(is_shortcut_allowed_with_modals(
        ShortcutEvent::TogglePlay,
        &state
    ));
    assert_eq!(
        resolve_shortcut_key(egui::Key::F, Default::default(), true, false),
        None
    );
    let mut timeline = TimelineInteraction::default();
    let mut actions = UiActions::default();
    apply_shortcut(
        ShortcutEvent::Escape,
        &mut state,
        &mut timeline,
        &mut actions,
    );
    assert!(!state.preview_expanded);
    assert_eq!(state.history.current_revision(), revision);
    let event = resolve_shortcut_key(egui::Key::F, Default::default(), false, false).unwrap();
    apply_shortcut(event, &mut state, &mut timeline, &mut actions);
    assert!(state.preview_expanded);
    state.new_project();
    assert!(!state.preview_expanded);
}
