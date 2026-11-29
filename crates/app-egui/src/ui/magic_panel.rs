use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use egui::{Align, Color32, CornerRadius, Key, Layout, RichText, Stroke, Vec2};
use magic_agent::{MagicConfig, MagicMode, MagicPointers, MagicProgressEvent, run_magic_on_draft};
use media_engine::DecodeBackend;
use project_model::Project;

use crate::i18n::{Lang, TextKey, tr};
use crate::state::EditorState;
use crate::theme;
use crate::ui::UiActions;

const SUCCESS_GREEN: Color32 = Color32::from_rgb(0x6C, 0xC0, 0x8B);

/// Background worker running [`run_magic_on_draft`] off the UI thread with cooperative cancellation
/// and streamed [`MagicProgressEvent`] updates.
pub struct MagicJob {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<MagicProgressEvent>,
    handle: Option<JoinHandle<()>>,
    finished: bool,
}

impl MagicJob {
    /// Spawns a background thread running Magic AI or offline Fast Beat Cut on an isolated draft.
    pub fn spawn(
        project: Project,
        pointers: MagicPointers,
        request: String,
        mode: MagicMode,
        config: MagicConfig,
        backend: DecodeBackend,
        lang_is_zh: bool,
    ) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();

        let handle = thread::Builder::new()
            .name("colliecut-magic-worker".to_string())
            .spawn(move || {
                let _ = run_magic_on_draft(
                    &project,
                    &pointers,
                    &request,
                    mode,
                    &config,
                    None,
                    None,
                    backend,
                    lang_is_zh,
                    &cancel_bg,
                    |event| {
                        let _ = tx.send(event);
                    },
                );
            })
            .map_err(|e| e.to_string())?;

        Ok(Self {
            cancel,
            rx,
            handle: Some(handle),
            finished: false,
        })
    }

    /// Signals cooperative cancellation to the running worker.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// Drains all pending progress events without blocking, joining the worker thread once finished.
    pub fn poll_events(&mut self) -> Vec<MagicProgressEvent> {
        let mut events = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(ev) => {
                    let is_terminal = matches!(
                        ev,
                        MagicProgressEvent::Finished(_) | MagicProgressEvent::Failed(_)
                    );
                    events.push(ev);
                    if is_terminal {
                        self.finished = true;
                        if let Some(h) = self.handle.take() {
                            let _ = h.join();
                        }
                        break;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.finished = true;
                    if let Some(h) = self.handle.take() {
                        let _ = h.join();
                    }
                    break;
                }
            }
        }
        events
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Signals cooperative cancellation and detaches any still-running worker thread so UI
    /// shutdown never blocks on an in-flight HTTP request; joins immediately if already finished.
    pub fn cancel_and_detach(&mut self) {
        self.cancel();
        self.finished = true;
        if let Some(h) = self.handle.take()
            && h.is_finished()
        {
            let _ = h.join();
        }
    }

    /// Cancels and joins the background worker cleanly (intended for callers willing to wait).
    pub fn stop_and_join(&mut self) {
        self.cancel();
        self.finished = true;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MagicJob {
    fn drop(&mut self) {
        self.cancel_and_detach();
    }
}

/// Appends a space-separated `@` mention chip (`@playhead`, `@selected`, `@in-out`, or
/// `@<asset_name>`) to `prompt`, auto-prefixing `@` when omitted and avoiding duplicate spaces.
pub fn append_mention_chip(prompt: &mut String, chip: &str) {
    let trimmed = chip.trim();
    if trimmed.is_empty() {
        return;
    }

    if !prompt.is_empty() && !prompt.ends_with(char::is_whitespace) {
        prompt.push(' ');
    }
    if !trimmed.starts_with('@') {
        prompt.push('@');
    }
    prompt.push_str(trimmed);
}

fn truncate_chip_label(name: &str, max_chars: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max_chars {
        format!("@{name}")
    } else {
        let prefix: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        format!("@{prefix}…")
    }
}

/// Renders the floating Magic AI & Offline Fast Beat Cut drawer when `state.magic_panel_open`.
pub fn show(ctx: &egui::Context, state: &mut EditorState, actions: &mut UiActions) {
    if !state.magic_panel_open {
        return;
    }

    let lang = state.lang;
    let is_zh = lang == Lang::ZhCn;
    let is_running = state.magic_running;
    let needs_api_key = state.magic_mode == MagicMode::AiAgent
        && state.magic_config.preset.requires_api_key()
        && state.magic_config.api_key.trim().is_empty();

    let asset_chips: Vec<String> = state
        .active_project()
        .assets
        .iter()
        .take(4)
        .map(|a| a.name.clone())
        .collect();

    let mut open = state.magic_panel_open;
    let screen = ctx.screen_rect();
    let default_pos = egui::pos2((screen.max.x - 420.0).max(20.0), 52.0);

    egui::Window::new(
        RichText::new(tr(lang, TextKey::MagicTitle))
            .color(theme::MAGIC_ACCENT)
            .strong(),
    )
        .id(egui::Id::new("magic_drawer_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_pos(default_pos)
        .default_width(390.0)
        .min_width(340.0)
        .max_width(520.0)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;

            // Subtle purple header highlight accent bar
            let header_line_rect = egui::Rect::from_min_size(
                ui.cursor().min,
                Vec2::new(ui.available_width(), 2.0),
            );
            ui.painter().rect_filled(
                header_line_rect,
                CornerRadius::same(1),
                Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, 150),
            );
            ui.add_space(4.0);

            // 2-tab mode switch: AI Editor vs Fast Beat Cut (offline)
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!is_running, |ui| {
                    ui.selectable_value(
                        &mut state.magic_mode,
                        MagicMode::AiAgent,
                        RichText::new(tr(lang, TextKey::MagicTabAi)).strong().size(12.0),
                    );
                    ui.selectable_value(
                        &mut state.magic_mode,
                        MagicMode::FastBeatCut,
                        RichText::new(tr(lang, TextKey::MagicTabBeatCut))
                            .strong()
                            .size(12.0),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let badge = match state.magic_mode {
                        MagicMode::AiAgent => {
                            let model = state.magic_config.model.trim();
                            if model.is_empty() {
                                state.magic_config.preset.default_model().to_string()
                            } else {
                                model.to_string()
                            }
                        }
                        MagicMode::FastBeatCut => {
                            if is_zh {
                                "离线 · 零 API".to_string()
                            } else {
                                "Offline · Local".to_string()
                            }
                        }
                    };
                    ui.label(
                        RichText::new(badge)
                            .monospace()
                            .size(10.5)
                            .color(theme::TEXT_MUTED),
                    );
                });
            });

            // Quick-insert `@` mention chips row
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for chip in ["@playhead", "@selected", "@in-out"] {
                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(chip)
                                    .monospace()
                                    .size(10.5)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BG_PANEL)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(CornerRadius::same(10)),
                        )
                        .clicked()
                    {
                        append_mention_chip(&mut state.magic_prompt, chip);
                    }
                }
                for name in &asset_chips {
                    let display = truncate_chip_label(name, 16);
                    if ui
                        .add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(&display)
                                    .monospace()
                                    .size(10.5)
                                    .color(theme::TEXT_MUTED),
                            )
                            .fill(theme::BG_PANEL)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(CornerRadius::same(10)),
                        )
                        .on_hover_text(format!("@{name}"))
                        .clicked()
                    {
                        append_mention_chip(&mut state.magic_prompt, name);
                    }
                }
            });

            // Phase 8: Next-Gen AI-Native Studio Quick Actions (Auto-Reframe, Self-Critique, Multi-Agent Studio)
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                let has_clips = !state.active_project().clips.is_empty();
                let has_any = has_clips || !state.active_project().assets.is_empty();

                // Multi-aspect Smart Auto-Reframe selector (9:16, 1:1, 4:5, 16:9)
                let aspect_label = |a: project_model::AspectPreset| match a {
                    project_model::AspectPreset::Vertical9x16 => "9:16",
                    project_model::AspectPreset::Square1x1 => "1:1",
                    project_model::AspectPreset::Portrait4x5 => "4:5",
                    project_model::AspectPreset::Widescreen16x9
                    | project_model::AspectPreset::Widescreen4K => "16:9",
                };
                egui::ComboBox::from_id_salt("studio_reframe_aspect_combo")
                    .width(56.0)
                    .selected_text(aspect_label(state.reframe_aspect))
                    .show_ui(ui, |ui| {
                        for preset in [
                            project_model::AspectPreset::Vertical9x16,
                            project_model::AspectPreset::Square1x1,
                            project_model::AspectPreset::Portrait4x5,
                            project_model::AspectPreset::Widescreen16x9,
                        ] {
                            ui.selectable_value(
                                &mut state.reframe_aspect,
                                preset,
                                aspect_label(preset),
                            );
                        }
                    });

                if ui
                    .add_enabled(
                        !is_running && has_clips,
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::AutoReframeBtn))
                                .size(10.5)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_SURFACE)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(10)),
                    )
                    .clicked()
                {
                    let backend = state.decode_backend;
                    let target_aspect = state.reframe_aspect;
                    let rep = state.commit_project_edit("Smart Auto-Reframe", |p| {
                        media_analyzer::auto_reframe_project(p, target_aspect, true, backend)
                    });
                    state.magic_last_summary = Some(if is_zh {
                        format!(
                            "智能重构图 ({}) 完成：{} 个片段，{} 个主体跟踪关键帧",
                            aspect_label(target_aspect),
                            rep.reframed_clips.len(),
                            rep.total_keyframes_created
                        )
                    } else {
                        format!(
                            "Auto-Reframe ({}): {} clip(s), {} tracking keyframe(s)",
                            aspect_label(target_aspect),
                            rep.reframed_clips.len(),
                            rep.total_keyframes_created
                        )
                    });
                    state.magic_last_changed = true;
                }

                // 1-click Talking-Head Silence & Filler Word Auto-Cut
                if ui
                    .add_enabled(
                        !is_running && has_clips,
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::StudioCutSilencesBtn))
                                .size(10.5)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_SURFACE)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(10)),
                    )
                    .clicked()
                {
                    let cfg = speech_engine::VadConfig::default();
                    let opts = speech_engine::TalkingHeadCutOptions::default();
                    let rep = state.commit_project_edit("Talking-Head Cut Silences", |p| {
                        speech_engine::plan_talking_head_cut(
                            p,
                            &opts,
                            Some(|path: &std::path::Path| {
                                speech_engine::analyze_file_vad(path, &cfg).ok()
                            }),
                        )
                    });
                    let removed_s = rep.removed_silence_us as f64 / 1_000_000.0;
                    state.magic_last_summary = Some(if is_zh {
                        format!(
                            "口播精剪完成：切除 {removed_s:.2}s 静音、{} 个语气词（保留 {} 段）",
                            rep.removed_filler_count, rep.kept_segments
                        )
                    } else {
                        format!(
                            "Cut Silences: removed {removed_s:.2}s silence, {} filler(s) ({} kept)",
                            rep.removed_filler_count, rep.kept_segments
                        )
                    });
                    state.magic_last_changed = rep.removed_silence_us > 0 || rep.removed_filler_count > 0;
                }

                if ui
                    .add_enabled(
                        !is_running && has_clips,
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::StudioSelfCritique))
                                .size(10.5)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_SURFACE)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(10)),
                    )
                    .clicked()
                {
                    let backend = state.decode_backend;
                    let pcm_map = state.asset_cache.audio_pcm.clone();
                    let pcm_opt = (!pcm_map.is_empty()).then_some(&pcm_map);
                    if let Ok(before) = timeline_engine::audit_project_visual_and_audio(
                        state.active_project(),
                        pcm_opt,
                        backend,
                        6,
                    ) {
                        let repairs = state.commit_project_edit("Visual Self-Critique Repair", |p| {
                            timeline_engine::apply_self_critique_fixes(p, &before, pcm_opt)
                        });
                        let after_score = timeline_engine::audit_project_visual_and_audio(
                            state.active_project(),
                            pcm_opt,
                            backend,
                            6,
                        )
                        .map(|r| r.score)
                        .unwrap_or(before.score);
                        state.magic_last_summary = Some(if is_zh {
                            format!(
                                "视觉自检精修：{} -> {}/100（自动修复 {} 项）",
                                before.score,
                                after_score,
                                repairs.len()
                            )
                        } else {
                            format!(
                                "Self-Critique: {} -> {}/100 ({} auto-repair(s))",
                                before.score,
                                after_score,
                                repairs.len()
                            )
                        });
                        state.magic_last_changed = !repairs.is_empty();
                    }
                }

                if ui
                    .add_enabled(
                        !is_running && has_any,
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::StudioMultiAgentRun))
                                .size(10.5)
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(theme::MAGIC_ACCENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(10)),
                    )
                    .clicked()
                {
                    let brief = state.magic_prompt.clone();
                    let backend = state.decode_backend;
                    let rep = state.commit_project_edit("Multi-Agent Studio", |p| {
                        mcp_server::run_multi_agent_studio(p, &brief, None, true, backend, None)
                    });
                    state.magic_last_summary = Some(if is_zh {
                        rep.summary_zh
                    } else {
                        rep.summary_en
                    });
                    state.magic_last_changed = rep.changed;
                }
            });

            // Multiline prompt TextEdit (Cmd/Ctrl+Enter submits; plain Enter inserts newline)
            let prompt_resp = ui.add_enabled(
                !is_running,
                egui::TextEdit::multiline(&mut state.magic_prompt)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr(lang, TextKey::MagicPromptHint)),
            );

            let cmd_enter_pressed = prompt_resp.has_focus()
                && ui.input(|i| i.modifiers.command && i.key_pressed(Key::Enter));
            if cmd_enter_pressed && !is_running && !needs_api_key {
                actions.start_magic = true;
            }

            // Missing API Key notice banner (AI Agent mode only)
            if needs_api_key {
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, 180),
                    ))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::MagicNoApiKeyHint))
                                .size(11.5)
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.add_space(4.0);
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, TextKey::MagicOpenSettings))
                                        .size(11.5)
                                        .strong()
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::MAGIC_ACCENT)),
                            )
                            .clicked()
                        {
                            actions.open_settings_modal = true;
                        }
                    });
            }

            // Primary Run / Stop action bar
            ui.horizontal(|ui| {
                if is_running {
                    ui.spinner();
                    ui.label(
                        RichText::new(
                            state
                                .magic_status
                                .as_deref()
                                .unwrap_or_else(|| tr(lang, TextKey::MagicRunning)),
                        )
                        .size(11.5)
                        .color(theme::TEXT_PRIMARY),
                    );
                } else {
                    let hint = if is_zh {
                        "⌘/Ctrl + Enter 提交"
                    } else {
                        "⌘/Ctrl + Enter to run"
                    };
                    ui.label(RichText::new(hint).size(10.5).color(theme::TEXT_MUTED));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if is_running {
                        let stop_btn = egui::Button::new(
                            RichText::new(tr(lang, TextKey::MagicStop))
                                .color(Color32::WHITE)
                                .strong()
                                .size(12.0),
                        )
                        .fill(theme::ACCENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(14))
                        .min_size(Vec2::new(76.0, 26.0));
                        if ui.add(stop_btn).clicked() {
                            actions.stop_magic = true;
                        }
                    } else {
                        let run_btn = egui::Button::new(
                            RichText::new(tr(lang, TextKey::MagicRun))
                                .color(Color32::WHITE)
                                .strong()
                                .size(12.0),
                        )
                        .fill(theme::MAGIC_ACCENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(14))
                        .min_size(Vec2::new(82.0, 26.0));
                        if ui.add_enabled(!needs_api_key, run_btn).clicked() {
                            actions.start_magic = true;
                        }
                    }
                });
            });

            // Live tool-step log while running
            if is_running && !state.magic_steps.is_empty() {
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("magic_steps_scroll")
                            .max_height(96.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for step in &state.magic_steps {
                                    ui.label(
                                        RichText::new(step)
                                            .monospace()
                                            .size(10.5)
                                            .color(theme::TEXT_MUTED),
                                    );
                                }
                            });
                    });
            }

            // Error banner
            if !is_running
                && let Some(ref err) = state.magic_last_error
            {
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(1.0, theme::ACCENT))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(err)
                                .size(11.5)
                                .color(theme::TEXT_PRIMARY),
                        );
                    });
            }

            // Result card with summary, tool call count, and 1-click Undo button
            if !is_running
                && let Some(ref summary) = state.magic_last_summary
            {
                let mut undo_clicked = false;
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(
                        1.0,
                        if state.magic_last_changed {
                            SUCCESS_GREEN
                        } else {
                            theme::BORDER
                        },
                    ))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(summary)
                                .size(12.0)
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let calls = state.magic_last_tool_calls;
                            let calls_label = if is_zh {
                                format!("工具调用: {calls} 次")
                            } else {
                                format!("{calls} tool call(s)")
                            };
                            ui.label(
                                RichText::new(calls_label)
                                    .monospace()
                                    .size(10.5)
                                    .color(theme::TEXT_MUTED),
                            );
                            if state.magic_last_changed && state.history.can_undo() {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(tr(lang, TextKey::MagicUndoLast))
                                                    .size(11.0)
                                                    .color(theme::TEXT_PRIMARY),
                                            )
                                            .fill(theme::BG_ELEVATED)
                                            .stroke(Stroke::new(1.0, theme::BORDER)),
                                        )
                                        .clicked()
                                    {
                                        undo_clicked = true;
                                    }
                                });
                            }
                        });
                    });
                if undo_clicked {
                    actions.undo = true;
                    state.magic_last_changed = false;
                }
            }
        });

    state.magic_panel_open = open;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn cancel_and_detach_and_drop_do_not_block_on_inflight_worker() {
        let cancel = Arc::new(AtomicBool::new(false));
        let (_tx, rx) = mpsc::channel::<MagicProgressEvent>();
        let handle = thread::spawn(|| {
            thread::sleep(Duration::from_secs(2));
        });
        let mut job = MagicJob {
            cancel: Arc::clone(&cancel),
            rx,
            handle: Some(handle),
            finished: false,
        };

        let start = Instant::now();
        job.cancel_and_detach();
        drop(job);
        let elapsed = start.elapsed();

        assert!(cancel.load(Ordering::Acquire));
        assert!(
            elapsed < Duration::from_millis(200),
            "cancel_and_detach/drop blocked for {elapsed:?}"
        );
    }
}
