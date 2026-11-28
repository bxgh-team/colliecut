use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_egui::file_dialog;
use app_egui::i18n::{TextKey, tr};
use app_egui::shortcuts;
use app_egui::state::{EditorState, ExportUiState};
use app_egui::theme;
use app_egui::ui::export_modal::{
    ExportJob, codec_extension, update_export_path_extension,
};
use app_egui::ui::monitor::{
    MonitorRenderer, compute_preview_render_size, next_edit_point, prev_edit_point,
    step_playhead_frames,
};
use app_egui::ui::timeline::TimelineInteraction;
use app_egui::ui::{self, UiActions};
use clap::Parser;
use eframe::egui::{self, Color32, CornerRadius, Stroke};
use media_engine::{ExportCodec, ExportError};
use project_model::time::Micros;
use timeline_engine::{ProjectExportConfig, ResolvedFrame, TimelinePlaybackController};
use tracing::warn;
use tracing_subscriber::EnvFilter;

const PREVIEW_SETTLE_TIMEOUT: Duration = Duration::from_millis(350);
const THUMB_POLL_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Debug, Parser)]
#[command(name = "colliecut", about = "CollieCut Minimalist Video Editor")]
struct Cli {
    /// Optional path to a `.ccut.json` project file to open on startup.
    #[arg(long, value_name = "PATH")]
    project: Option<PathBuf>,
}

struct CollieCutApp {
    state: EditorState,
    renderer: MonitorRenderer,
    playback: TimelinePlaybackController,
    timeline_interaction: TimelineInteraction,
    export_job: Option<ExportJob>,
    last_synced_live_rev: u64,
    last_seen_frame: Option<Arc<ResolvedFrame>>,
    pending_preview_until: Option<Instant>,
    thumbs_poll_until: Option<Instant>,
    was_scrubbing: bool,
}

impl CollieCutApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        initial_project: Option<PathBuf>,
    ) -> anyhow::Result<Self> {
        theme::configure_fonts_and_style(&cc.egui_ctx);
        let render_state = cc
            .wgpu_render_state
            .clone()
            .ok_or_else(|| anyhow::anyhow!("eframe must be configured with the wgpu renderer"))?;

        let mut state = EditorState::new();
        let mut opened_any = false;
        if let Some(path) = initial_project {
            match state.open_project(&path) {
                Ok(()) => opened_any = true,
                Err(err) => {
                    warn!(path = %path.display(), error = %err, "failed to open startup project");
                    state.status_message = Some(format!(
                        "{}: {err}",
                        tr(state.lang, TextKey::StatusProjectOpenFailed)
                    ));
                }
            }
        }

        let renderer = MonitorRenderer::new(render_state)?;
        let playback = TimelinePlaybackController::new(
            Arc::clone(state.history.current()),
            state.asset_cache.audio_pcm.clone(),
            state.decode_backend,
        );
        let last_synced_live_rev = state.live_revision();

        Ok(Self {
            state,
            renderer,
            playback,
            timeline_interaction: TimelineInteraction::new(),
            export_job: None,
            last_synced_live_rev,
            last_seen_frame: None,
            pending_preview_until: Some(Instant::now() + PREVIEW_SETTLE_TIMEOUT),
            thumbs_poll_until: opened_any.then(|| Instant::now() + THUMB_POLL_TIMEOUT),
            was_scrubbing: false,
        })
    }

    fn mark_preview_pending(&mut self) {
        self.pending_preview_until = Some(Instant::now() + PREVIEW_SETTLE_TIMEOUT);
    }

    fn mark_thumbs_pending(&mut self) {
        self.thumbs_poll_until = Some(Instant::now() + THUMB_POLL_TIMEOUT);
    }

    fn sync_project_to_playback(&mut self) {
        let rev = self.state.live_revision();
        if rev != self.last_synced_live_rev {
            let snapshot = Arc::new(self.state.active_project().clone());
            self.renderer.retain_thumbnails(&snapshot.assets);
            self.timeline_interaction.retain_assets(&snapshot.assets);
            self.playback
                .set_project(snapshot, self.state.asset_cache.audio_pcm.clone());
            self.last_synced_live_rev = rev;
            self.state.project_revision_synced = self.state.history.current_revision();
            if !self.state.playing {
                self.mark_preview_pending();
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = ctx
            .input(|i| i.raw.dropped_files.clone())
            .into_iter()
            .filter_map(|f| f.path)
            .collect();
        if !paths.is_empty() && self.state.import_media_paths(&paths) > 0 {
            self.mark_thumbs_pending();
        }
    }

    fn poll_export_job(&mut self) {
        let Some(ref mut job) = self.export_job else {
            return;
        };
        let progress = job.progress();
        if let ExportUiState::Running {
            progress: ref mut ui_prog,
            ..
        } = self.state.export_state
        {
            *ui_prog = progress;
        }
        if let Some(result) = job.try_finish() {
            self.export_job = None;
            match result {
                Ok(report) => {
                    self.state.export_state = ExportUiState::Done(report);
                }
                Err(ExportError::HevcHardwareUnavailable(detail)) => {
                    self.state.export_state = ExportUiState::HevcUnavailable(detail);
                }
                Err(err) => {
                    self.state.export_state = ExportUiState::Failed(err.to_string());
                }
            }
        }
    }

    fn pause_playback(&mut self) {
        if self.state.playing {
            self.playback.pause();
            self.state.playing = false;
            let dur = self.state.active_project().duration_us().max(0);
            self.state.playhead_us = self.playback.position_us().clamp(0, dur);
        }
    }

    fn seek_to(&mut self, target_us: Micros) {
        let dur = self.state.active_project().duration_us().max(0);
        let clamped = target_us.clamp(0, dur);
        self.state.playhead_us = clamped;
        self.playback.seek(clamped);
        if !self.state.playing {
            self.mark_preview_pending();
        }
    }

    fn start_export(&mut self) {
        if self.export_job.is_some() {
            return;
        }
        self.pause_playback();
        if self.state.is_dragging_edit() {
            self.state.finish_drag_edit("Edit");
        }
        let project = self.state.active_project().clone();
        if project.duration_us() <= 0 {
            self.state.export_state =
                ExportUiState::Failed("Timeline is empty (zero duration).".to_string());
            return;
        }
        let raw_path = self.state.export_path.to_string_lossy();
        let mut out_path = file_dialog::parse_user_path(&raw_path);
        if out_path.as_os_str().is_empty() {
            out_path = PathBuf::from(format!(
                "export.{}",
                codec_extension(self.state.export_codec)
            ));
        }
        self.state.export_path = out_path.clone();
        let config = ProjectExportConfig {
            output_path: out_path,
            codec: self.state.export_codec,
            quality: self.state.export_quality,
            use_in_out: self.state.export_use_in_out,
            backend: self.state.decode_backend,
        };
        match ExportJob::spawn(project, config) {
            Ok(job) => {
                self.state.export_state = ExportUiState::Running {
                    started: Instant::now(),
                    progress: 0.0,
                };
                self.export_job = Some(job);
            }
            Err(err) => {
                self.state.export_state = ExportUiState::Failed(err);
            }
        }
    }

    fn apply_actions(&mut self, actions: UiActions) {
        if actions.new_project {
            self.pause_playback();
            self.timeline_interaction.cancel_drag(&mut self.state);
            self.state.new_project();
            self.renderer.clear_thumbnails();
            self.timeline_interaction.clear_textures();
            self.renderer.invalidate_preview();
            self.thumbs_poll_until = None;
            self.playback.seek(0);
            self.mark_preview_pending();
        }

        if actions.open_project_dialog
            && let Some(path) = file_dialog::pick_open_project()
        {
            self.pause_playback();
            self.timeline_interaction.cancel_drag(&mut self.state);
            match self.state.open_project(&path) {
                Ok(()) => {
                    self.renderer.clear_thumbnails();
                    self.timeline_interaction.clear_textures();
                    self.renderer.invalidate_preview();
                    self.mark_thumbs_pending();
                    self.playback.seek(0);
                    self.mark_preview_pending();
                }
                Err(err) => {
                    self.state.status_message = Some(format!(
                        "{}: {err}",
                        tr(self.state.lang, TextKey::StatusProjectOpenFailed)
                    ));
                }
            }
        }

        if actions.save_project {
            if self.state.is_dragging_edit() {
                self.state.finish_drag_edit("Edit");
            }
            match self.state.save_project() {
                Ok(true) => {}
                Ok(false) => {
                    let default_name = self.state.active_project().name.clone();
                    if let Some(path) = file_dialog::pick_save_project(&default_name)
                        && let Err(err) = self.state.save_project_as(&path)
                    {
                        self.state.status_message = Some(format!(
                            "{}: {err}",
                            tr(self.state.lang, TextKey::StatusProjectSaveFailed)
                        ));
                    }
                }
                Err(err) => {
                    self.state.status_message = Some(format!(
                        "{}: {err}",
                        tr(self.state.lang, TextKey::StatusProjectSaveFailed)
                    ));
                }
            }
        }

        if actions.save_project_as {
            if self.state.is_dragging_edit() {
                self.state.finish_drag_edit("Edit");
            }
            let default_name = self.state.active_project().name.clone();
            if let Some(path) = file_dialog::pick_save_project(&default_name)
                && let Err(err) = self.state.save_project_as(&path)
            {
                self.state.status_message = Some(format!(
                    "{}: {err}",
                    tr(self.state.lang, TextKey::StatusProjectSaveFailed)
                ));
            }
        }

        if actions.undo {
            self.timeline_interaction.cancel_drag(&mut self.state);
            self.state.undo();
        }
        if actions.redo {
            self.timeline_interaction.cancel_drag(&mut self.state);
            self.state.redo();
        }

        if actions.import_media_dialog {
            let paths = file_dialog::pick_media_files();
            if !paths.is_empty() && self.state.import_media_paths(&paths) > 0 {
                self.mark_thumbs_pending();
            }
        }
        if !actions.import_paths.is_empty()
            && self.state.import_media_paths(&actions.import_paths) > 0
        {
            self.mark_thumbs_pending();
        }

        if let Some(asset_id) = actions.append_asset {
            self.state.append_asset_to_timeline(&asset_id);
        }
        if actions.add_text_at_playhead {
            self.state.add_text_at_playhead();
        }
        if actions.add_solid_at_playhead {
            self.state.add_solid_at_playhead();
        }

        if actions.toggle_play {
            if self.state.playing {
                self.pause_playback();
            } else {
                let dur = self.state.active_project().duration_us();
                if dur > 0 {
                    if self.state.playhead_us >= dur {
                        self.state.playhead_us = 0;
                    }
                    self.sync_project_to_playback();
                    self.playback.seek(self.state.playhead_us);
                    self.playback.play();
                    self.state.playing = true;
                }
            }
        }

        if let Some(t_us) = actions.seek_to_us {
            self.seek_to(t_us);
        }

        if actions.step_frames != 0 {
            self.pause_playback();
            let project = self.state.active_project();
            let next_t = step_playhead_frames(
                self.state.playhead_us,
                actions.step_frames,
                project.fps,
                project.duration_us(),
            );
            self.seek_to(next_t);
        }

        if actions.jump_prev_edit {
            let target = prev_edit_point(self.state.active_project(), self.state.playhead_us);
            self.seek_to(target);
        }
        if actions.jump_next_edit {
            let target = next_edit_point(self.state.active_project(), self.state.playhead_us);
            self.seek_to(target);
        }

        if actions.set_in_point {
            self.state.set_in_point();
        }
        if actions.set_out_point {
            self.state.set_out_point();
        }
        if actions.clear_in_out {
            self.state.clear_in_out();
        }
        if actions.add_marker {
            self.state.add_marker_at_playhead();
        }

        if actions.open_export_modal {
            if self.export_job.is_none()
                && !matches!(self.state.export_state, ExportUiState::Idle)
            {
                self.state.export_state = ExportUiState::Idle;
            }
            if self.state.export_path.as_os_str() == "export.mp4" {
                let name = self.state.active_project().name.trim();
                if !name.is_empty() {
                    let ext = codec_extension(self.state.export_codec);
                    self.state.export_path = PathBuf::from(format!("{name}.{ext}"));
                }
            }
            self.state.export_modal_open = true;
        }

        if actions.browse_export_path {
            let stem = self
                .state
                .export_path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("export")
                .to_string();
            let ext = codec_extension(self.state.export_codec);
            if let Some(chosen) = file_dialog::pick_export_path(&stem, ext) {
                self.state.export_path = chosen;
            }
        }

        if actions.switch_export_to_h264_and_retry {
            self.state.export_codec = ExportCodec::H264;
            update_export_path_extension(&mut self.state.export_path, ExportCodec::H264);
            self.start_export();
        } else if actions.start_export {
            self.start_export();
        }
    }

    fn has_pending_thumbnails(&mut self) -> bool {
        let Some(until) = self.thumbs_poll_until else {
            return false;
        };
        if Instant::now() >= until {
            self.thumbs_poll_until = None;
            return false;
        }
        let any_unready = self
            .state
            .asset_cache
            .scrub_caches
            .values()
            .any(|cache| cache.ready_count() == 0);
        if !any_unready {
            self.thumbs_poll_until = None;
        }
        any_unready
    }

    fn has_pending_preview(&mut self) -> bool {
        let Some(until) = self.pending_preview_until else {
            return false;
        };
        if Instant::now() >= until {
            self.pending_preview_until = None;
            return false;
        }
        true
    }
}

impl eframe::App for CollieCutApp {
    fn on_exit(&mut self) {
        self.pause_playback();
        let _ = self.export_job.take();
        self.timeline_interaction.clear_textures();
        self.renderer.destroy();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_dropped_files(ctx);
        self.poll_export_job();

        if self.state.playing {
            if !self.playback.is_playing() {
                self.state.playing = false;
                let dur = self.state.active_project().duration_us().max(0);
                self.state.playhead_us = self.playback.position_us().clamp(0, dur);
            } else {
                self.state.playhead_us = self.playback.position_us();
                ctx.request_repaint();
            }
        }

        self.sync_project_to_playback();

        // Update GPU preview texture from latest resolved timeline frame
        let effective_scale = self
            .state
            .scale_mode
            .resolve(self.state.playing, self.state.is_scrubbing);
        let (proj_w, proj_h) = {
            let p = self.state.active_project();
            (p.width, p.height)
        };
        let (target_w, target_h) = compute_preview_render_size(proj_w, proj_h, effective_scale);
        self.playback.set_render_size(target_w, target_h);

        let latest_frame = self.playback.latest_frame();
        let telemetry = self.playback.telemetry();
        let frame_changed = match (&self.last_seen_frame, &latest_frame) {
            (Some(prev), Some(next)) => !Arc::ptr_eq(prev, next),
            (None, None) => false,
            _ => true,
        };
        if frame_changed {
            self.last_seen_frame = latest_frame.clone();
            self.pending_preview_until = None;
        }
        let waiting_for_frame = latest_frame.is_none();
        self.renderer
            .update_preview(latest_frame, target_w, target_h, effective_scale);

        let pending_preview = self.has_pending_preview();
        let pending_thumbs = self.has_pending_thumbnails();
        if !self.state.playing
            && (self.state.is_scrubbing
                || self.export_job.is_some()
                || waiting_for_frame
                || pending_preview
                || pending_thumbs)
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        let mut actions = UiActions::default();

        // 1. Top Bar (~40px)
        egui::TopBottomPanel::top("top_bar")
            .exact_height(40.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ctx, |ui| {
                ui::top_bar::show(ui, &mut self.state, &mut actions);
            });

        // 2. Bottom Magnetic Multi-Track Timeline Panel
        egui::TopBottomPanel::bottom("timeline_panel")
            .resizable(true)
            .default_height(280.0)
            .min_height(180.0)
            .max_height(480.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ctx, |ui| {
                ui::timeline::show(
                    ui,
                    &mut self.state,
                    &mut self.timeline_interaction,
                    &mut actions,
                );
            });

        // 3. Left Media Library (~245px)
        egui::SidePanel::left("media_bin")
            .resizable(true)
            .default_width(245.0)
            .min_width(200.0)
            .max_width(340.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::same(10))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ctx, |ui| {
                ui::media_bin::show(ui, &mut self.state, &mut self.renderer, &mut actions);
            });

        // 4. Right Collapsible Inspector (~265px, shown ONLY when open AND a clip is inspected)
        if self.state.show_inspector && ui::inspector::inspected_clip_id(&self.state).is_some() {
            egui::SidePanel::right("inspector")
                .resizable(true)
                .default_width(265.0)
                .min_width(240.0)
                .max_width(360.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .inner_margin(egui::Margin::same(10))
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .show(ctx, |ui| {
                    ui::inspector::show(ui, &mut self.state);
                });
        }

        // 5. Center Monitor + Transport
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG_APP))
            .show(ctx, |ui| {
                ui::monitor::show(ui, &mut self.state, &self.renderer, telemetry, &mut actions);
            });

        // 6. Export Modal
        ui::export_modal::show(ctx, &mut self.state, &mut actions);

        // 7. OS Drag-and-Drop hover overlay
        if !ctx.input(|i| i.raw.hovered_files.is_empty()) {
            let screen = ctx.screen_rect();
            egui::Area::new(egui::Id::new("os_drop_overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    let painter = ui.painter();
                    painter.rect_filled(
                        screen,
                        CornerRadius::ZERO,
                        Color32::from_rgba_unmultiplied(17, 17, 19, 185),
                    );
                    painter.rect_stroke(
                        screen.shrink(16.0),
                        CornerRadius::same(8),
                        Stroke::new(2.0, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        screen.center(),
                        egui::Align2::CENTER_CENTER,
                        tr(self.state.lang, TextKey::DropMediaHint),
                        egui::FontId::proportional(20.0),
                        theme::TEXT_PRIMARY,
                    );
                });
        }

        // 8. Global Keyboard Shortcuts (strictly gated on !ctx.wants_keyboard_input())
        shortcuts::handle_shortcuts(
            ctx,
            &mut self.state,
            &mut self.timeline_interaction,
            &mut actions,
        );

        let scrub_transitioned = self.was_scrubbing != self.state.is_scrubbing;
        if self.was_scrubbing && !self.state.is_scrubbing && !self.state.playing {
            // Settle smoothly from Half scrubbing preview back to Full resolution.
            self.mark_preview_pending();
        }
        self.was_scrubbing = self.state.is_scrubbing;

        self.apply_actions(actions);
        self.sync_project_to_playback();
        if scrub_transitioned {
            ctx.request_repaint();
        } else if !self.state.playing
            && (self.state.is_scrubbing
                || self.has_pending_preview()
                || self.has_pending_thumbnails())
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
}

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1024.0, 680.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let initial_project = cli.project;
    let result = eframe::run_native(
        "CollieCut",
        options,
        Box::new(move |cc| {
            let app = CollieCutApp::new(cc, initial_project)
                .map_err(|err| Box::<dyn std::error::Error + Send + Sync>::from(err.to_string()))?;
            Ok(Box::new(app))
        }),
    );

    if let Err(err) = result {
        eprintln!("failed to start CollieCut: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
