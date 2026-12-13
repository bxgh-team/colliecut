use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use media_engine::{ExportCodec, ExportError, ExportQuality, ExportReport};
use project_model::Project;
use timeline_engine::{ProjectExportConfig, export_project};

use crate::file_dialog::parse_user_path;
use crate::i18n::{Lang, TextKey, tr};
use crate::state::{EditorState, ExportUiState};
use crate::theme;
use crate::ui::UiActions;

/// Background export worker handle communicating progress via atomic `f32` bits and completion
/// via a bounded channel.
pub struct ExportJob {
    output_path: PathBuf,
    progress_bits: Arc<AtomicU32>,
    rx: mpsc::Receiver<Result<ExportReport, ExportError>>,
    handle: Option<JoinHandle<()>>,
}

impl ExportJob {
    pub fn spawn(project: Project, config: ProjectExportConfig) -> Result<Self, String> {
        let output_path = config.output_path.clone();
        let progress_bits = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let progress_bg = Arc::clone(&progress_bits);
        let (tx, rx) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("colliecut-export-worker".to_string())
            .spawn(move || {
                let res = export_project(&project, &config, |p| {
                    progress_bg.store(p.clamp(0.0, 1.0).to_bits(), Ordering::Release);
                });
                let _ = tx.send(res);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            output_path,
            progress_bits,
            rx,
            handle: Some(handle),
        })
    }

    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    pub fn progress(&self) -> f32 {
        f32::from_bits(self.progress_bits.load(Ordering::Acquire)).clamp(0.0, 1.0)
    }

    /// Non-blocking poll for completion. Joins the worker thread once a result arrives.
    pub fn try_finish(&mut self) -> Option<Result<ExportReport, ExportError>> {
        match self.rx.try_recv() {
            Ok(result) => {
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
                Some(result)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
                Some(Err(ExportError::EncodeFailed(
                    "export worker terminated unexpectedly".to_string(),
                )))
            }
        }
    }
}

impl Drop for ExportJob {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Returns the canonical file extension for `codec`.
pub fn codec_extension(codec: ExportCodec) -> &'static str {
    match codec {
        ExportCodec::H264 | ExportCodec::Hevc => "mp4",
        ExportCodec::Wav => "wav",
    }
}

/// Updates `path`'s extension to match `codec` (`mp4` for H.264/HEVC, `wav` for WAV).
pub fn update_export_path_extension(path: &mut PathBuf, codec: ExportCodec) {
    if path.as_os_str().is_empty() {
        return;
    }
    path.set_extension(codec_extension(codec));
}

/// Formats normalized progress `[0.0, 1.0]` as an integer percentage string.
pub fn format_export_progress(progress: f32) -> String {
    let pct = (progress.clamp(0.0, 1.0) * 100.0).round() as u32;
    format!("{pct}%")
}

/// Formats elapsed export duration in seconds (`1.2s`).
pub fn format_elapsed_seconds(secs: f32) -> String {
    format!("{:.1}s", secs.max(0.0))
}

/// Formats a concise human-readable export completion summary.
pub fn format_export_summary(report: &ExportReport) -> String {
    let mb = (report.output_bytes as f64) / (1024.0 * 1024.0);
    format!(
        "{} · {} frames · {:.2} MB",
        report.encoder_name, report.frames_written, mb
    )
}

/// Renders the centered Export modal window when `state.export_modal_open` is `true`.
pub fn show(ctx: &egui::Context, state: &mut EditorState, actions: &mut UiActions) {
    if !state.export_modal_open {
        return;
    }

    let lang = state.lang;
    let is_running = matches!(state.export_state, ExportUiState::Running { .. });
    let has_in_out = state.active_project().play_range_us().is_some();
    let has_duration = state.active_project().duration_us() > 0;
    if !has_in_out {
        state.export_use_in_out = false;
    }

    let mut open = state.export_modal_open;
    let mut close_clicked = false;
    egui::Window::new(tr(lang, TextKey::ExportTitle))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(430.0, 0.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;

            // Output Path row
            ui.label(
                RichText::new(tr(lang, TextKey::OutputPath))
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
            );
            ui.horizontal(|ui| {
                let mut path_str = state.export_path.display().to_string();
                let resp = ui.add_enabled(
                    !is_running,
                    egui::TextEdit::singleline(&mut path_str)
                        .desired_width((ui.available_width() - 88.0).max(160.0)),
                );
                if resp.changed() {
                    state.export_path = PathBuf::from(&path_str);
                }
                if resp.lost_focus() {
                    let parsed = parse_user_path(&path_str);
                    if !parsed.as_os_str().is_empty() {
                        state.export_path = parsed;
                    }
                }
                if ui
                    .add_enabled(!is_running, egui::Button::new(tr(lang, TextKey::Browse)))
                    .clicked()
                {
                    actions.browse_export_path = true;
                }
            });

            // Codec selector
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::Codec))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let prev_codec = state.export_codec;
                    ui.add_enabled_ui(!is_running, |ui| {
                        for (codec, key) in [
                            (ExportCodec::Wav, TextKey::CodecWav),
                            (ExportCodec::Hevc, TextKey::CodecHevc),
                            (ExportCodec::H264, TextKey::CodecH264),
                        ] {
                            ui.selectable_value(&mut state.export_codec, codec, tr(lang, key));
                        }
                    });
                    if state.export_codec != prev_codec {
                        update_export_path_extension(&mut state.export_path, state.export_codec);
                    }
                });
            });

            // Quality selector (video codecs only)
            if state.export_codec != ExportCodec::Wav {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, TextKey::Quality))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(!is_running, |ui| {
                            ui.selectable_value(
                                &mut state.export_quality,
                                ExportQuality::Web,
                                tr(lang, TextKey::QualityWeb),
                            );
                            ui.selectable_value(
                                &mut state.export_quality,
                                ExportQuality::High,
                                tr(lang, TextKey::QualityHigh),
                            );
                        });
                    });
                });
            }

            // Export Range selector
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::ExportRange))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(!is_running && has_in_out, |ui| {
                        ui.selectable_value(
                            &mut state.export_use_in_out,
                            true,
                            tr(lang, TextKey::RangeInOut),
                        );
                    });
                    ui.add_enabled_ui(!is_running, |ui| {
                        ui.selectable_value(
                            &mut state.export_use_in_out,
                            false,
                            tr(lang, TextKey::RangeFullTimeline),
                        );
                    });
                });
            });

            ui.separator();

            // Phase 7: Professional NLE Interchange export (FCPXML v1.10 / CMX 3600 EDL)
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if lang == Lang::ZhCn {
                        "专业工程互通："
                    } else {
                        "NLE Interchange:"
                    })
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
                );
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::ExportFcpxmlButton)).size(11.0),
                        )
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    let base = crate::file_dialog::resolve_export_output_path(
                        &state.export_path,
                        state.project_path.as_deref(),
                        &state.active_project().name,
                        "fcpxml",
                    );
                    let xml_path = base.with_extension("fcpxml");
                    let xml = project_model::export_fcpxml(state.active_project());
                    match std::fs::write(&xml_path, xml.as_bytes()) {
                        Ok(()) => {
                            state.status_message =
                                Some(format!("FCPXML -> {}", xml_path.display()));
                        }
                        Err(err) => {
                            state.status_message =
                                Some(format!("FCPXML failed ({}): {err}", xml_path.display()));
                        }
                    }
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::ExportEdlButton)).size(11.0),
                        )
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    let base = crate::file_dialog::resolve_export_output_path(
                        &state.export_path,
                        state.project_path.as_deref(),
                        &state.active_project().name,
                        "edl",
                    );
                    let edl_path = base.with_extension("edl");
                    let edl = project_model::export_edl(state.active_project());
                    match std::fs::write(&edl_path, edl.as_bytes()) {
                        Ok(()) => {
                            state.status_message =
                                Some(format!("EDL -> {}", edl_path.display()));
                        }
                        Err(err) => {
                            state.status_message =
                                Some(format!("EDL failed ({}): {err}", edl_path.display()));
                        }
                    }
                }
            });

            ui.separator();

            // Export status / progress / feedback section
            match &state.export_state {
                ExportUiState::Idle => {}
                ExportUiState::Running { started, progress } => {
                    let elapsed = started.elapsed().as_secs_f32();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::ExportingProgress))
                                .size(12.0)
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} · {}",
                                    format_export_progress(*progress),
                                    format_elapsed_seconds(elapsed)
                                ))
                                .monospace()
                                .size(11.5)
                                .color(theme::TEXT_MUTED),
                            );
                        });
                    });
                    ui.add(
                        egui::ProgressBar::new(progress.clamp(0.0, 1.0))
                            .desired_height(10.0)
                            .fill(theme::ACCENT),
                    );
                }
                ExportUiState::Done {
                    report,
                    last_export_path,
                } => {
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, Color32::from_rgb(0x6C, 0xC0, 0x8B)))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(tr(lang, TextKey::ExportDone))
                                    .strong()
                                    .color(Color32::from_rgb(0x6C, 0xC0, 0x8B)),
                            );
                            ui.label(
                                RichText::new(format_export_summary(report))
                                    .monospace()
                                    .size(11.5)
                                    .color(theme::TEXT_PRIMARY),
                            );
                            if let Some(mp4_path) = last_export_path.as_ref().filter(|p| {
                                p.extension()
                                    .and_then(|e| e.to_str())
                                    .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
                            }) {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(tr(
                                                    lang,
                                                    TextKey::ExportOpenFolderBtn,
                                                ))
                                                .size(11.0),
                                            )
                                            .fill(theme::BG_ELEVATED)
                                            .stroke(Stroke::new(1.0, theme::BORDER)),
                                        )
                                        .clicked()
                                    {
                                        actions.open_export_folder = Some(mp4_path.clone());
                                    }
                                    let publish_busy = state.bg_task_running.is_some();
                                    if ui
                                        .add_enabled(
                                            !publish_busy,
                                            egui::Button::new(
                                                RichText::new(tr(
                                                    lang,
                                                    TextKey::ExportPublishBrowserBtn,
                                                ))
                                                .size(11.0)
                                                .strong()
                                                .color(Color32::WHITE),
                                            )
                                            .fill(theme::ACCENT)
                                            .stroke(Stroke::NONE),
                                        )
                                        .clicked()
                                    {
                                        actions.publish_export_video = Some(mp4_path.clone());
                                    }
                                });
                            }
                            if let Some(ref task_msg) = state.bg_task_running {
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(task_msg)
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            } else if let Some(ref pub_status) = state.export_publish_status {
                                ui.add_space(2.0);
                                match pub_status {
                                    Ok(msg) => {
                                        ui.label(
                                            RichText::new(msg)
                                                .size(10.5)
                                                .color(Color32::from_rgb(0x6C, 0xC0, 0x8B)),
                                        );
                                    }
                                    Err(err) => {
                                        ui.label(
                                            RichText::new(err)
                                                .size(10.5)
                                                .color(theme::ACCENT),
                                        );
                                    }
                                }
                            }
                        });
                }
                ExportUiState::HevcUnavailable(detail) => {
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::ACCENT))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(tr(lang, TextKey::HevcUnavailableTitle))
                                    .strong()
                                    .color(theme::ACCENT),
                            );
                            ui.label(
                                RichText::new(tr(lang, TextKey::HevcUnavailableBody))
                                    .size(11.5)
                                    .color(theme::TEXT_PRIMARY),
                            );
                            if !detail.is_empty() {
                                ui.label(
                                    RichText::new(detail)
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            }
                            ui.add_space(4.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, TextKey::FallbackToH264))
                                            .color(theme::BG_APP)
                                            .strong(),
                                    )
                                    .fill(Color32::WHITE),
                                )
                                .clicked()
                            {
                                actions.switch_export_to_h264_and_retry = true;
                            }
                        });
                }
                ExportUiState::Failed(err) => {
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::ACCENT))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(tr(lang, TextKey::ExportFailed))
                                    .strong()
                                    .color(theme::ACCENT),
                            );
                            ui.label(
                                RichText::new(err)
                                    .size(11.5)
                                    .color(theme::TEXT_PRIMARY),
                            );
                        });
                }
            }

            // Bottom action buttons
            let existing_mp4 = if !matches!(state.export_state, ExportUiState::Done { .. }) {
                crate::ui::plugins_modal::find_existing_project_mp4(state)
            } else {
                None
            };
            ui.horizontal(|ui| {
                if let Some(ref mp4_path) = existing_mp4 {
                    let publish_busy = state.bg_task_running.is_some();
                    if ui
                        .add_enabled(
                            !is_running && !publish_busy,
                            egui::Button::new(
                                RichText::new(tr(lang, TextKey::ExportPublishBrowserBtn))
                                    .size(11.5)
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(theme::ACCENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(14))
                            .min_size(Vec2::new(112.0, 28.0)),
                        )
                        .clicked()
                    {
                        actions.publish_export_video = Some(mp4_path.clone());
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let start_btn = egui::Button::new(
                        RichText::new(tr(lang, TextKey::StartExport))
                            .color(theme::BG_APP)
                            .strong(),
                    )
                    .fill(Color32::WHITE)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(14))
                    .min_size(Vec2::new(96.0, 28.0));

                    if ui
                        .add_enabled(!is_running && has_duration, start_btn)
                        .clicked()
                    {
                        actions.start_export = true;
                    }

                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(tr(lang, TextKey::Close))
                                .min_size(Vec2::new(68.0, 28.0)),
                        )
                        .clicked()
                    {
                        close_clicked = true;
                    }
                });
            });
        });

    if !is_running {
        state.export_modal_open = open && !close_clicked;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_state_mp4_and_wav_render_cleanly_in_both_languages() {
        let ctx = egui::Context::default();
        for lang in [Lang::ZhCn, Lang::En] {
            for ext_path in [
                Some(PathBuf::from("/tmp/demo/final.mp4")),
                Some(PathBuf::from("/tmp/demo/audio.wav")),
                None,
            ] {
                let mut state = EditorState::new();
                state.lang = lang;
                state.export_modal_open = true;
                state.export_state = ExportUiState::Done {
                    report: ExportReport {
                        encoder_name: "h264_videotoolbox".to_string(),
                        frames_written: 120,
                        output_bytes: 2 * 1024 * 1024,
                    },
                    last_export_path: ext_path,
                };
                state.export_publish_status =
                    Some(Ok("Launch URL: http://127.0.0.1:43123".to_string()));
                let mut actions = UiActions::default();
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    show(ctx, &mut state, &mut actions);
                });
                assert!(state.export_modal_open);
            }
        }
    }
}
