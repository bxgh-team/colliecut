//! Real offscreen 1080p60 self-recorder for CollieCut's native `egui` + `wgpu` UI and
//! `MagicShow` multi-cursor choreography.
//!
//! Renders 100% genuine CollieCut UI panels (`top_bar`, `media_bin`, `monitor`, `inspector`,
//! `timeline`, `magic_show`) through `egui_wgpu::Renderer` + Metal `GpuCompositor` +
//! `VideoToolbox` into a `1920x1080` texture and encodes directly to H.264 MP4 via `ffmpeg`
//! with the exact beat-aligned `Arulo - Cat Walk.mp3` soundtrack.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use app_egui::i18n::Lang;
use app_egui::state::EditorState;
use app_egui::theme;
use app_egui::ui::magic_show::{
    MagicCompletionToast, MagicShow, UiLayoutAnchors, paint_completion_toast, paint_overlay_at,
};
use app_egui::ui::monitor::MonitorRenderer;
use app_egui::ui::timeline::{TimelineInteraction, compute_zoom_fit_px_per_sec};
use app_egui::ui::{self, UiActions};
use eframe::egui::{self, Stroke};
use gpu_compositor::wgpu;
use magic_agent::{MagicConfig, MagicMode, MagicPointers, run_magic_on_draft};
use media_engine::{DecodeBackend, PreviewScale};
use project_model::{ClipKind, ClipTransform, Transition, TransitionKind};
use timeline_engine::{PlaybackTelemetry, TimelineDecoderPool};

const OUT_W: u32 = 1920;
const OUT_H: u32 = 1080;
const FPS: u32 = 60;
const PIXELS_PER_POINT: f32 = 1.25; // Crisp 1536x864 logical layout on 1920x1080 canvas

const THINKING_SECS: f32 = 1.20;
const PLAYBACK_SECS: f32 = 11.40;

fn main() -> anyhow::Result<()> {
    let pack_dir = PathBuf::from("/Users/weiwu/Downloads/collie_promo_pack");
    let project_path = pack_dir.join("CollieCut_Live_Demo.ccut.json");
    let bgm_path = pack_dir.join("Arulo - Cat Walk.mp3");
    let raw_video_path = pack_dir.join("_raw_ui_1080p60.mp4");
    let final_mp4_path = pack_dir.join("CollieCut_LiveUI_Promo_16x9.mp4");
    let final_9x16_path = pack_dir.join("CollieCut_LiveUI_Promo_9x16.mp4");

    // 1. Initialize EditorState in Chinese (PingFang SC aligned baselines) & open Live Demo project
    let mut state = EditorState::new();
    state.lang = Lang::ZhCn;
    state.show_telemetry_hud = false;
    state.open_project(&project_path)?;
    let mut base_project = state.active_project().clone();
    base_project.name = "边牧高光 · CollieCut".to_string();
    state.history = project_model::ProjectHistory::new(base_project.clone());
    println!(
        "Loaded {}: {} assets, {} clips",
        project_path.display(),
        base_project.assets.len(),
        base_project.clips.len()
    );

    // 2. Warm Media Bin thumbnails, filmstrips & audio waveform so Frame 0 is 100% rich like Editroom!
    println!("Warming Media Bin thumbnails and waveforms...");
    let warm_deadline = Instant::now() + Duration::from_secs(18);
    while Instant::now() < warm_deadline {
        let video_ready = state
            .active_project()
            .assets
            .iter()
            .filter(|a| a.kind != project_model::MediaKind::Audio)
            .all(|a| {
                state
                    .asset_cache
                    .scrub_caches
                    .get(&a.id)
                    .is_some_and(|c| c.ready_count() >= 6)
            });
        let audio_ready = state
            .active_project()
            .assets
            .iter()
            .filter(|a| a.kind == project_model::MediaKind::Audio)
            .all(|a| state.asset_cache.waveforms.contains_key(&a.id));
        if video_ready && audio_ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }

    // 3. Run CollieCut's real AI Magic beat-cut on an isolated draft!
    println!("Running real CollieCut AI Magic beat-cut on isolated draft...");
    let cancel = AtomicBool::new(false);
    let mut outcome = run_magic_on_draft(
        &base_project,
        &MagicPointers::default(),
        "欢快卡拍，18秒，黄金时刻，标题 CollieCut",
        MagicMode::FastBeatCut,
        &MagicConfig::default(),
        None,
        None,
        DecodeBackend::Auto,
        true,
        &cancel,
        |ev| println!("  [Magic] {ev:?}"),
    )?;

    // Ensure rich directorial polish (Golden hour LUT + crisp dissolves + clean Chinese summary)
    // so both Wave 1 (Place/Title) and Wave 2 (Grade/Dissolve/Fade/Speed) cursors shine!
    let mut edited_project = outcome
        .updated_project
        .clone()
        .ok_or_else(|| anyhow::anyhow!("Magic beat-cut produced no updated project"))?;
    edited_project.name = "边牧高光 · CollieCut".to_string();
    let primary_audio_track = edited_project
        .audio_tracks
        .first()
        .map(|t| t.id.clone());
    let mut v1_ids = Vec::new();
    for clip in &mut edited_project.clips {
        if clip.kind == ClipKind::Video {
            v1_ids.push(clip.id.clone());
            let grade = clip.grade.get_or_insert_with(Default::default);
            grade.look = "golden_hour".to_string();
            grade.exposure = 0.08;
            grade.contrast = 1.08;
            grade.saturation = 1.12;
            // Tight-lens GPU framing cleanly removes any faint source corner watermarks.
            clip.transform = Some(ClipTransform {
                scale: 1.15,
                x: 0.0,
                y: -0.025,
            });
        } else if clip.kind == ClipKind::Audio {
            // Place soundtrack on A1 directly below V1 so its green waveform bar shines on screen.
            if let Some(ref a1) = primary_audio_track {
                clip.track_id = a1.clone();
            }
        } else if clip.kind == ClipKind::Text {
            clip.text.text = "CollieCut".to_string();
            clip.text.size = 96.0;
            clip.text.bold = true;
            clip.text.x = 0.5;
            clip.text.y = 0.80;
            clip.fade_in_us = 250_000;
            clip.fade_out_us = 250_000;
        }
    }
    for (idx, cid) in v1_ids.iter().enumerate() {
        if let Some(c) = edited_project.clips.iter_mut().find(|c| &c.id == cid) {
            if idx == 0 {
                // Start mid-sprint so the Border Collie leads immediately at t=0 (and stays opaque).
                c.source_start_us = 1_650_000;
                c.speed = 0.85;
                c.fade_in_us = 0;
            } else if idx % 2 == 1 {
                c.transition_in = Some(Transition {
                    kind: TransitionKind::CrossDissolve,
                    duration_us: 350_000,
                });
            }
        }
    }

    // Exact music source start chosen by AutoPlanner so our muxed MP3 hits the exact beat!
    let music_source_start_s = edited_project
        .clips
        .iter()
        .find(|c| c.kind == ClipKind::Audio)
        .map(|c| c.source_start_us as f64 / 1_000_000.0)
        .unwrap_or(0.0);
    let shot_count = v1_ids.len();
    let total_cut_secs = edited_project.duration_us() as f64 / 1_000_000.0;
    outcome.updated_project = Some(edited_project.clone());
    outcome.summary = format!(
        "已完成 {:.0} 秒边牧卡拍剪辑：{shot_count} 个镜头 · 130 BPM 拍点对齐 · 黄金时刻调色。",
        total_cut_secs
    );

    let mut magic_show = MagicShow::try_from_outcome(&base_project, outcome.clone(), 4.2)
        .map_err(|_| anyhow::anyhow!("MagicShow choreography was empty"))?;
    let show_secs = magic_show.total_duration_sec;
    println!(
        "MagicShow choreography ready: {} actions over {:.2}s (music_start={:.2}s)",
        magic_show.actions.len(),
        show_secs,
        music_source_start_s
    );

    // 4. Initialize headless Metal wgpu + egui_wgpu::Renderer + MonitorRenderer
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| anyhow::anyhow!("No Metal/GPU adapter available"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("colliecut-promo-recorder"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))?;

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
        device: device.clone(),
        queue: queue.clone(),
        target_format,
        renderer: Arc::clone(&egui_renderer),
    };
    let mut monitor_renderer = MonitorRenderer::new(render_state)?;

    // Offscreen 1920x1080 render target + staging readback buffer
    let ui_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("promo-ui-target"),
        size: wgpu::Extent3d {
            width: OUT_W,
            height: OUT_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let ui_view = ui_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bytes_per_row = (OUT_W * 4).div_ceil(256) * 256;
    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("promo-readback-buf"),
        size: u64::from(bytes_per_row) * u64::from(OUT_H),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    // 5. Setup egui::Context & timeline interaction + deterministic decoder pool
    let ctx = egui::Context::default();
    theme::configure_fonts_and_style(&ctx);
    let mut timeline_interaction = TimelineInteraction::default();
    let mut ui_anchors = UiLayoutAnchors::default();
    let mut decoder_pool = TimelineDecoderPool::new(DecodeBackend::Auto);

    let logical_rect = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(
            OUT_W as f32 / PIXELS_PER_POINT,
            OUT_H as f32 / PIXELS_PER_POINT,
        ),
    );

    // 6. Spawn ffmpeg stdin rawvideo encoder -> 1080p60 VideoToolbox H.264
    let mut ff = Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{OUT_W}x{OUT_H}"),
            "-r",
            &FPS.to_string(),
            "-i",
            "pipe:0",
            "-c:v",
            "h264_videotoolbox",
            "-b:v",
            "18M",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            raw_video_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let mut ff_in = ff.stdin.take().expect("ffmpeg stdin");

    let total_secs = THINKING_SECS + show_secs + PLAYBACK_SECS;
    let total_frames = (total_secs * FPS as f32).round() as u32;
    let mut committed = false;
    let mut completion_toast: Option<MagicCompletionToast> = None;
    let mut last_preview_us: Option<i64> = None;
    let mut frame_rgba = vec![0u8; (OUT_W * OUT_H * 4) as usize];

    println!("Recording {total_frames} frames ({total_secs:.2}s @ {FPS}fps, {OUT_W}x{OUT_H})...");

    // Pre-fit zoom so MagicShow ghost clips span the whole timeline cleanly like Editroom!
    let pre_fit_zoom = compute_zoom_fit_px_per_sec(edited_project.duration_us(), 1140.0);

    for frame_idx in 0..total_frames {
        let t = frame_idx as f32 / FPS as f32;
        let in_thinking = t < THINKING_SECS;
        let in_show = !in_thinking && t < THINKING_SECS + show_secs;
        let show_t = (t - THINKING_SECS).max(0.0);
        let play_t = (t - THINKING_SECS - show_secs).max(0.0);

        if in_thinking {
            state.magic_running = true;
            state.magic_show_active = false;
            state.playing = false;
            state.playhead_us = 0;
            monitor_renderer.update_preview(None, 960, 540, PreviewScale::Half);
        } else if in_show {
            state.magic_running = false;
            state.magic_show_active = true;
            state.playing = false;
            state.zoom_px_per_sec = pre_fit_zoom;
            state.scroll_x_px = 0.0;

            if let Some(preview_us) = magic_show.next_video_preview_target(show_t)
                && last_preview_us != Some(preview_us)
            {
                last_preview_us = Some(preview_us);
                if let Ok(resolved) = decoder_pool.resolve_frame_at(
                    &edited_project,
                    preview_us,
                    1280,
                    720,
                    false,
                ) {
                    monitor_renderer.update_preview(
                        Some(Arc::new(resolved)),
                        1280,
                        720,
                        PreviewScale::Half,
                    );
                }
            }
        } else {
            if !committed {
                committed = true;
                state.magic_running = false;
                state.magic_show_active = false;
                state.apply_magic_outcome(outcome.clone());
                let lane_w = state.last_timeline_lane_width.max(900.0);
                state.zoom_px_per_sec =
                    compute_zoom_fit_px_per_sec(state.active_project().duration_us(), lane_w);
                state.scroll_x_px = 0.0;
                // Select first video clip so right Inspector showcases Golden hour grade!
                if let Some(first_vid) = v1_ids.first() {
                    state.select_clip(first_vid, false, false);
                    state.show_inspector = true;
                }
                completion_toast = Some(MagicCompletionToast {
                    elapsed_sec: show_secs,
                    summary: outcome.summary.clone(),
                    can_undo: true,
                });
                state.magic_completion_toast_visible = true;
            }
            if play_t > 6.5 {
                completion_toast = None;
                state.magic_completion_toast_visible = false;
            }
            state.playing = true;
            let dur_us = state.active_project().duration_us().max(1);
            let playhead_us = ((play_t as f64) * 1_000_000.0).round() as i64 % dur_us;
            state.playhead_us = playhead_us;
            let active_proj = state.active_project().clone();
            if let Ok(resolved) =
                decoder_pool.resolve_frame_at(&active_proj, playhead_us, 1280, 720, true)
            {
                monitor_renderer.update_preview(
                    Some(Arc::new(resolved)),
                    1280,
                    720,
                    PreviewScale::Half,
                );
            }
        }

        // Run 1 full egui frame with exact deterministic time!
        let mut raw_input = egui::RawInput {
            screen_rect: Some(logical_rect),
            time: Some(f64::from(t)),
            predicted_dt: 1.0 / FPS as f32,
            ..Default::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(PIXELS_PER_POINT);

        let full_output = ctx.run(raw_input, |ctx| {
            let mut actions = UiActions::default();
            ui_anchors.clear();

            // 1. Top Bar
            let top_resp = egui::TopBottomPanel::top("top_bar")
                .exact_height(40.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .show(ctx, |ui| {
                    ui::top_bar::show(ui, &mut state, &mut actions, &mut ui_anchors);
                });
            theme::paint_top_specular_hairline(
                &ctx.layer_painter(top_resp.response.layer_id),
                top_resp.response.rect,
            );

            // 2. Bottom Timeline
            let magic_visual_mask = if in_show {
                Some(magic_show.visual_mask_at(show_t))
            } else {
                None
            };
            let timeline_resp = egui::TopBottomPanel::bottom("timeline_panel")
                .resizable(false)
                .exact_height(308.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .show(ctx, |ui| {
                    let magic_preview = magic_visual_mask
                        .as_ref()
                        .map(|mask| (&magic_show.pending_project, mask));
                    ui::timeline::show(
                        ui,
                        &mut state,
                        &mut timeline_interaction,
                        &mut actions,
                        &mut ui_anchors,
                        magic_preview,
                    );
                });
            theme::paint_top_specular_hairline(
                &ctx.layer_painter(timeline_resp.response.layer_id),
                timeline_resp.response.rect,
            );

            // 3. Left Media Bin
            let media_resp = egui::SidePanel::left("media_bin")
                .resizable(false)
                .exact_width(250.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .inner_margin(egui::Margin::same(10))
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .show(ctx, |ui| {
                    ui::media_bin::show(
                        ui,
                        &mut state,
                        &mut monitor_renderer,
                        &mut actions,
                        &mut ui_anchors,
                    );
                });
            ui_anchors.media_bin_rect = Some(media_resp.response.rect);
            theme::paint_top_specular_hairline(
                &ctx.layer_painter(media_resp.response.layer_id),
                media_resp.response.rect,
            );

            // 4. Right Inspector (visible once committed with clip selected)
            if state.show_inspector && ui::inspector::inspected_clip_id(&state).is_some() {
                let inspector_resp = egui::SidePanel::right("inspector")
                    .resizable(false)
                    .exact_width(260.0)
                    .frame(
                        egui::Frame::new()
                            .fill(theme::BG_PANEL)
                            .inner_margin(egui::Margin::same(10))
                            .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .show(ctx, |ui| {
                        ui::inspector::show(ui, &mut state);
                    });
                ui_anchors.inspector_rect = Some(inspector_resp.response.rect);
                theme::paint_top_specular_hairline(
                    &ctx.layer_painter(inspector_resp.response.layer_id),
                    inspector_resp.response.rect,
                );
            }

            // 5. Center Monitor
            let telemetry = PlaybackTelemetry::default();
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(theme::BG_APP))
                .show(ctx, |ui| {
                    ui::monitor::show(ui, &mut state, &monitor_renderer, telemetry, &mut actions);
                });

            // 6. Real MagicShow Multi-Cursor Overlay & Completion Popover!
            if in_show {
                paint_overlay_at(ctx, &magic_show, show_t, &ui_anchors, state.lang);
            }
            if let Some(ref toast) = completion_toast {
                let _ = paint_completion_toast(ctx, toast, &ui_anchors, state.lang, &mut actions);
            }
        });

        // Tessellate & render egui onto our 1920x1080 wgpu texture
        let paint_jobs = ctx.tessellate(full_output.shapes, PIXELS_PER_POINT);
        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [OUT_W, OUT_H],
            pixels_per_point: PIXELS_PER_POINT,
        };

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("promo-frame-encoder"),
        });
        {
            let mut r = egui_renderer.write();
            for (id, delta) in &full_output.textures_delta.set {
                r.update_texture(&device, &queue, *id, delta);
            }
            let extra_cmds =
                r.update_buffers(&device, &queue, &mut encoder, &paint_jobs, &screen_desc);
            {
                let mut rpass = encoder
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("promo-ui-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &ui_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 0.067,
                                    g: 0.067,
                                    b: 0.075,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    })
                    .forget_lifetime();
                r.render(&mut rpass, &paint_jobs, &screen_desc);
            }
            for id in &full_output.textures_delta.free {
                r.free_texture(id);
            }
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &ui_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback_buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: Some(OUT_H),
                    },
                },
                wgpu::Extent3d {
                    width: OUT_W,
                    height: OUT_H,
                    depth_or_array_layers: 1,
                },
            );
            let mut cmds = extra_cmds;
            cmds.push(encoder.finish());
            queue.submit(cmds);
        }

        // Read back 1920x1080 RGBA synchronously & stream to ffmpeg
        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device.poll(wgpu::Maintain::Wait);
        rx.recv()??;
        {
            let data = slice.get_mapped_range();
            let row_bytes = (OUT_W * 4) as usize;
            for y in 0..OUT_H as usize {
                let src_off = y * bytes_per_row as usize;
                let dst_off = y * row_bytes;
                frame_rgba[dst_off..dst_off + row_bytes]
                    .copy_from_slice(&data[src_off..src_off + row_bytes]);
            }
        }
        readback_buf.unmap();
        ff_in.write_all(&frame_rgba)?;

        if frame_idx % 120 == 0 || frame_idx + 1 == total_frames {
            println!("  rendered frame {}/{} ({:.2}s)", frame_idx + 1, total_frames, t);
        }
    }

    drop(ff_in);
    let status = ff.wait()?;
    anyhow::ensure!(status.success(), "ffmpeg video encode failed: {status}");

    // 7. Mux exact beat-aligned real Mixkit studio soundtrack (`Arulo - Cat Walk.mp3`)!
    let playback_start = f64::from(THINKING_SECS + show_secs);
    let bgm_seek = (music_source_start_s - playback_start).max(0.0);
    let fade_out_st = (f64::from(total_secs) - 0.8).max(0.0);
    let af = format!(
        "volume='if(lt(t,{playback_start:.3}),0.42,1.0)':eval=frame,afade=t=in:st=0:d=0.35,afade=t=out:st={fade_out_st:.3}:d=0.80"
    );

    println!(
        "Muxing real Mixkit BGM (seek={bgm_seek:.2}s so playback @ {playback_start:.2}s aligns with music_start={music_source_start_s:.2}s)..."
    );
    let mux_status = Command::new("ffmpeg")
        .args([
            "-y",
            "-i",
            raw_video_path.to_str().unwrap(),
            "-ss",
            &format!("{bgm_seek:.3}"),
            "-i",
            bgm_path.to_str().unwrap(),
            "-t",
            &format!("{total_secs:.3}"),
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-c:v",
            "copy",
            "-af",
            &af,
            "-c:a",
            "aac",
            "-b:a",
            "256k",
            "-ar",
            "48000",
            "-movflags",
            "+faststart",
            final_mp4_path.to_str().unwrap(),
        ])
        .status()?;
    anyhow::ensure!(mux_status.success(), "ffmpeg audio mux failed");
    let _ = std::fs::remove_file(&raw_video_path);

    // Sleek 9:16 social vertical version (1080x1920) with dynamic blurred ambient backdrop
    let vert_status = Command::new("ffmpeg")
        .args([
            "-y",
            "-i",
            final_mp4_path.to_str().unwrap(),
            "-filter_complex",
            "[0:v]split=2[bg][fg];[bg]scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920,gblur=sigma=38,eq=brightness=-0.30:saturation=1.25[bgb];[fg]scale=1060:-2:flags=lanczos,pad=iw+8:ih+8:4:4:color=#2E2842[fgp];[bgb][fgp]overlay=(W-w)/2:(H-h)/2",
            "-c:v",
            "h264_videotoolbox",
            "-b:v",
            "14M",
            "-c:a",
            "copy",
            "-movflags",
            "+faststart",
            final_9x16_path.to_str().unwrap(),
        ])
        .status()?;
    anyhow::ensure!(vert_status.success(), "9:16 encode failed");

    println!("DONE! Final Editroom-style live UI promos:");
    println!("  16:9 -> {}", final_mp4_path.display());
    println!("  9:16 -> {}", final_9x16_path.display());
    Ok(())
}
