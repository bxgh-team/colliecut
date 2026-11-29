use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use speech_engine::{
    TtsOutput, TtsProvider, TtsRequest, openai_compat_voices, synthesize_tts,
};

use crate::i18n::{TextKey, tr};
use crate::state::EditorState;
use crate::theme;
use crate::ui::UiActions;

/// Result delivered by a background [`TtsJob`].
pub struct TtsJobResult {
    pub insert_to_timeline: bool,
    pub outcome: Result<TtsOutput, String>,
}

/// Non-blocking background handle for Text-to-Speech synthesis.
pub struct TtsJob {
    rx: Receiver<TtsJobResult>,
}

impl TtsJob {
    pub fn spawn(req: TtsRequest, insert_to_timeline: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("colliecut-tts".into())
            .spawn(move || {
                let outcome = synthesize_tts(&req).map_err(|e| e.to_string());
                let _ = tx.send(TtsJobResult {
                    insert_to_timeline,
                    outcome,
                });
            });
        Self { rx }
    }

    pub fn try_recv(&self) -> Option<TtsJobResult> {
        match self.rx.try_recv() {
            Ok(res) => Some(res),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(TtsJobResult {
                insert_to_timeline: false,
                outcome: Err("TTS worker thread terminated unexpectedly".to_string()),
            }),
        }
    }
}

/// Renders the floating Text-to-Speech (Voiceover) modal when `state.tts_modal_open` is true.
pub fn show(ctx: &egui::Context, state: &mut EditorState, actions: &mut UiActions) {
    if !state.tts_modal_open {
        return;
    }

    let lang = state.lang;
    let mut open = state.tts_modal_open;

    egui::Window::new(tr(lang, TextKey::TtsTitle))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .default_width(470.0)
        .show(ctx, |ui| {
            ui.set_min_width(450.0);
            ui.spacing_mut().item_spacing.y = 8.0;

            // 1. Voiceover script multiline input
            ui.add(
                egui::TextEdit::multiline(&mut state.tts_text)
                    .desired_width(f32::INFINITY)
                    .desired_rows(4)
                    .hint_text(tr(lang, TextKey::TtsScriptHint)),
            );

            // 2. Engine selector: Local Free Offline vs Cloud OpenAI-Compatible
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::TtsEngineLabel))
                        .size(12.0)
                        .color(theme::TEXT_MUTED),
                );
                ui.selectable_value(
                    &mut state.tts_provider,
                    TtsProvider::LocalSystem,
                    tr(lang, TextKey::TtsEngineLocal),
                );
                ui.selectable_value(
                    &mut state.tts_provider,
                    TtsProvider::OpenAiCompat,
                    tr(lang, TextKey::TtsEngineCloud),
                );
            });

            // 3. Voice & Speed controls
            match state.tts_provider {
                TtsProvider::LocalSystem => {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::TtsVoiceLabel))
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                        let selected_label = state
                            .tts_local_voices
                            .iter()
                            .find(|v| v.id == state.tts_voice)
                            .map(|v| v.label.as_str())
                            .unwrap_or(state.tts_voice.as_str());
                        egui::ComboBox::from_id_salt("tts_local_voice_combo")
                            .width(280.0)
                            .selected_text(selected_label)
                            .show_ui(ui, |ui| {
                                for v in &state.tts_local_voices {
                                    ui.selectable_value(
                                        &mut state.tts_voice,
                                        v.id.clone(),
                                        v.label.as_str(),
                                    );
                                }
                            });
                    });
                }
                TtsProvider::OpenAiCompat => {
                    let cloud_voices = openai_compat_voices();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::TtsVoiceLabel))
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                        let selected_label = cloud_voices
                            .iter()
                            .find(|v| v.id == state.tts_cloud_voice)
                            .map(|v| v.label.as_str())
                            .unwrap_or(state.tts_cloud_voice.as_str());
                        egui::ComboBox::from_id_salt("tts_cloud_voice_combo")
                            .width(210.0)
                            .selected_text(selected_label)
                            .show_ui(ui, |ui| {
                                for v in &cloud_voices {
                                    ui.selectable_value(
                                        &mut state.tts_cloud_voice,
                                        v.id.clone(),
                                        v.label.as_str(),
                                    );
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::TtsModelLabel))
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut state.tts_cloud_model)
                                .desired_width(170.0)
                                .hint_text("tts-1"),
                        );
                        if ui
                            .small_button(tr(lang, TextKey::MagicOpenSettings))
                            .clicked()
                        {
                            actions.open_settings_modal = true;
                        }
                    });
                    ui.label(
                        RichText::new(tr(lang, TextKey::TtsCloudHint))
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                }
            }

            // Speed slider
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::TtsSpeedLabel))
                        .size(12.0)
                        .color(theme::TEXT_MUTED),
                );
                ui.add(
                    egui::Slider::new(&mut state.tts_speed, 0.5..=2.0)
                        .step_by(0.05)
                        .suffix("x"),
                );
            });

            // 4. Smart timeline automation toggles
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(
                    &mut state.tts_auto_captions,
                    tr(lang, TextKey::TtsAutoCaptions),
                );
                ui.add_space(10.0);
                ui.checkbox(
                    &mut state.tts_auto_duck_bgm,
                    tr(lang, TextKey::TtsAutoDuckBgm),
                );
            });

            // 5. Running / Error / Status banner
            if state.tts_running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(tr(lang, TextKey::TtsGenerating))
                            .size(12.0)
                            .color(theme::ACCENT),
                    );
                });
            } else if let Some(ref err) = state.tts_error {
                egui::Frame::NONE
                    .fill(Color32::from_rgb(64, 24, 28))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.label(RichText::new(err).size(11.5).color(Color32::from_rgb(255, 190, 190)));
                    });
            } else if let Some(ref info) = state.tts_status {
                ui.label(RichText::new(info).size(11.5).color(theme::TEXT_MUTED));
            }

            ui.add_space(4.0);

            // 6. Action footer: Preview / Stop Preview + Primary Generate & Insert
            let can_submit = !state.tts_running && !state.tts_text.trim().is_empty();
            ui.horizontal(|ui| {
                if state.tts_preview_playing {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(lang, TextKey::TtsStopPreviewButton))
                                    .size(12.0)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .min_size(Vec2::new(96.0, 28.0)),
                        )
                        .clicked()
                    {
                        actions.tts_stop_preview = true;
                    }
                } else if ui
                    .add_enabled(
                        can_submit,
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::TtsPreviewButton))
                                .size(12.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_ELEVATED)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .min_size(Vec2::new(96.0, 28.0)),
                    )
                    .clicked()
                {
                    actions.tts_preview = true;
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            can_submit,
                            egui::Button::new(
                                RichText::new(tr(lang, TextKey::TtsGenerateInsertButton))
                                    .size(12.0)
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(theme::ACCENT)
                            .min_size(Vec2::new(165.0, 28.0)),
                        )
                        .clicked()
                    {
                        actions.tts_generate_insert = true;
                    }
                });
            });
        });

    if !open && state.tts_modal_open {
        actions.tts_stop_preview = true;
    }
    state.tts_modal_open = open;
}
