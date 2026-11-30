use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use speech_engine::{
    PluginCategory, TtsOutput, TtsProvider, TtsRequest, aliyun_dashscope_voices,
    edge_neural_voices, local_neural_voices, openai_compat_voices, synthesize_tts,
    voices_for_provider,
};

use crate::i18n::{Lang, TextKey, tr};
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

fn provider_label(lang: Lang, provider: TtsProvider, plugin_name: Option<&str>) -> String {
    match provider {
        TtsProvider::EdgeNeural => tr(lang, TextKey::TtsEngineEdgeNeural).to_string(),
        TtsProvider::AliyunDashScope => tr(lang, TextKey::TtsEngineAliyun).to_string(),
        TtsProvider::LocalNeural => tr(lang, TextKey::TtsEngineLocalNeural).to_string(),
        TtsProvider::OpenAiCompat => tr(lang, TextKey::TtsEngineCloud).to_string(),
        TtsProvider::LocalSystem => tr(lang, TextKey::TtsEngineLocal).to_string(),
        TtsProvider::CustomPlugin => match plugin_name {
            Some(n) if !n.is_empty() => format!("{}: {n}", tr(lang, TextKey::TtsEngineCustomPlugin)),
            _ => tr(lang, TextKey::TtsEngineCustomPlugin).to_string(),
        },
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
        .default_width(510.0)
        .show(ctx, |ui| {
            ui.set_min_width(490.0);
            ui.spacing_mut().item_spacing.y = 8.0;

            // 1. Voiceover script multiline input
            ui.add(
                egui::TextEdit::multiline(&mut state.tts_text)
                    .desired_width(f32::INFINITY)
                    .desired_rows(4)
                    .hint_text(tr(lang, TextKey::TtsScriptHint)),
            );

            // 2. Pluggable TTS Engine selector + "+ Import Plugin (.json)" button
            let custom_tts_plugins: Vec<_> = state
                .installed_plugins
                .iter()
                .filter(|p| p.category == PluginCategory::Tts && p.transport.is_some())
                .cloned()
                .collect();

            let active_custom_plugin = custom_tts_plugins
                .iter()
                .find(|p| p.id == state.tts_plugin_id)
                .cloned();
            let active_custom_name = active_custom_plugin.as_ref().map(|p| {
                if lang == Lang::ZhCn {
                    p.name_zh.as_deref().unwrap_or(p.name.as_str())
                } else {
                    p.name.as_str()
                }
            });

            let prev_provider = state.tts_provider;
            let prev_plugin_id = state.tts_plugin_id.clone();

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::TtsEngineLabel))
                        .size(12.0)
                        .color(theme::TEXT_MUTED),
                );
                let selected_engine_text =
                    provider_label(lang, state.tts_provider, active_custom_name);
                egui::ComboBox::from_id_salt("tts_engine_plugin_combo")
                    .width(275.0)
                    .selected_text(selected_engine_text)
                    .show_ui(ui, |ui| {
                        // Show installed SOTA open-source TTS plugins first!
                        if !custom_tts_plugins.is_empty() {
                            for p in &custom_tts_plugins {
                                let pname = if lang == Lang::ZhCn {
                                    p.name_zh.as_deref().unwrap_or(p.name.as_str())
                                } else {
                                    p.name.as_str()
                                };
                                let selected = state.tts_provider == TtsProvider::CustomPlugin
                                    && state.tts_plugin_id == p.id;
                                if ui.selectable_label(selected, format!("★ {pname}")).clicked() {
                                    state.tts_provider = TtsProvider::CustomPlugin;
                                    state.tts_plugin_id = p.id.clone();
                                }
                            }
                            ui.separator();
                        }
                        for prov in [
                            TtsProvider::EdgeNeural,
                            TtsProvider::AliyunDashScope,
                            TtsProvider::LocalNeural,
                            TtsProvider::OpenAiCompat,
                            TtsProvider::LocalSystem,
                        ] {
                            let label = provider_label(lang, prov, None);
                            let selected = state.tts_provider == prov;
                            if ui.selectable_label(selected, label).clicked() {
                                state.tts_provider = prov;
                                state.tts_plugin_id.clear();
                            }
                        }
                    });

                if ui
                    .small_button(tr(lang, TextKey::ImportPluginBtn))
                    .clicked()
                {
                    actions.import_plugin_dialog = true;
                }
                if ui
                    .small_button(tr(lang, TextKey::ManagePluginsBtn))
                    .clicked()
                {
                    actions.open_plugins_modal = true;
                }
            });

            // Reset sensible defaults when user switches provider/plugin
            if state.tts_provider != prev_provider || state.tts_plugin_id != prev_plugin_id {
                match state.tts_provider {
                    TtsProvider::EdgeNeural => {
                        state.tts_voice = "zh-CN-YunjianNeural".to_string();
                    }
                    TtsProvider::AliyunDashScope => {
                        state.tts_voice = "longxiaochun".to_string();
                        if state.tts_cloud_model.trim().is_empty()
                            || state.tts_cloud_model == "tts-1"
                        {
                            state.tts_cloud_model = "cosyvoice-v2".to_string();
                        }
                    }
                    TtsProvider::OpenAiCompat => {
                        if state.tts_cloud_model.trim().is_empty()
                            || state.tts_cloud_model == "cosyvoice-v2"
                        {
                            state.tts_cloud_model = "tts-1".to_string();
                        }
                    }
                    TtsProvider::CustomPlugin => {
                        if let Some(p) = custom_tts_plugins
                            .iter()
                            .find(|p| p.id == state.tts_plugin_id)
                        {
                            state.tts_voice = p
                                .voices
                                .first()
                                .map(|v| v.id.clone())
                                .unwrap_or_else(|| "auto".to_string());
                            if let Some(ref inst) = p.default_instruct {
                                state.tts_instruct = inst.clone();
                            }
                        } else {
                            state.tts_voice = "auto".to_string();
                        }
                    }
                    TtsProvider::LocalNeural | TtsProvider::LocalSystem => {
                        state.tts_voice = "auto".to_string();
                    }
                }
            }

            // 3. Provider-specific Voice & Config controls
            match state.tts_provider {
                TtsProvider::EdgeNeural => {
                    let voices = edge_neural_voices();
                    render_voice_combo(ui, lang, "tts_edge_voice_combo", &voices, &mut state.tts_voice);
                    ui.label(
                        RichText::new(tr(lang, TextKey::TtsEdgeHint))
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                }
                TtsProvider::AliyunDashScope => {
                    let voices = aliyun_dashscope_voices();
                    render_voice_combo(ui, lang, "tts_aliyun_voice_combo", &voices, &mut state.tts_voice);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::TtsModelLabel))
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut state.tts_cloud_model)
                                .desired_width(140.0)
                                .hint_text("cosyvoice-v2"),
                        );
                        ui.label(
                            RichText::new(tr(lang, TextKey::TtsApiKeyLabel))
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut state.tts_api_key_override)
                                .password(true)
                                .desired_width(175.0)
                                .hint_text("DASHSCOPE_API_KEY"),
                        );
                    });
                    ui.label(
                        RichText::new(tr(lang, TextKey::TtsAliyunHint))
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                }
                TtsProvider::LocalNeural => {
                    let voices = local_neural_voices();
                    render_voice_combo(
                        ui,
                        lang,
                        "tts_local_neural_voice_combo",
                        &voices,
                        &mut state.tts_voice,
                    );
                    ui.label(
                        RichText::new(tr(lang, TextKey::TtsLocalNeuralHint))
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                }
                TtsProvider::LocalSystem => {
                    render_voice_combo(
                        ui,
                        lang,
                        "tts_local_voice_combo",
                        &state.tts_local_voices,
                        &mut state.tts_voice,
                    );
                }
                TtsProvider::OpenAiCompat => {
                    let cloud_voices = openai_compat_voices();
                    render_voice_combo(
                        ui,
                        lang,
                        "tts_cloud_voice_combo",
                        &cloud_voices,
                        &mut state.tts_cloud_voice,
                    );
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::TtsModelLabel))
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut state.tts_cloud_model)
                                .desired_width(160.0)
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
                TtsProvider::CustomPlugin => {
                    let voices = voices_for_provider(
                        TtsProvider::CustomPlugin,
                        Some(state.tts_plugin_id.as_str()),
                    );
                    render_voice_combo(
                        ui,
                        lang,
                        "tts_custom_plugin_voice_combo",
                        &voices,
                        &mut state.tts_voice,
                    );
                    let show_instruct = active_custom_plugin
                        .as_ref()
                        .is_none_or(|p| p.supports_instruct);
                    if show_instruct {
                        render_instruct_field(ui, lang, &mut state.tts_instruct);
                    }
                    if active_custom_plugin
                        .as_ref()
                        .is_some_and(|p| p.supports_voice_clone)
                    {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr(lang, TextKey::TtsRefAudioLabel))
                                    .size(12.0)
                                    .color(theme::TEXT_MUTED),
                            );
                            let ref_name = state
                                .tts_reference_audio
                                .as_ref()
                                .and_then(|p| p.file_name())
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| {
                                    if lang == Lang::ZhCn {
                                        "未选择（可选 3–10 秒人声）".to_string()
                                    } else {
                                        "None (optional 3-10s voice clip)".to_string()
                                    }
                                });
                            ui.label(
                                RichText::new(ref_name)
                                    .size(11.5)
                                    .color(theme::TEXT_PRIMARY),
                            );
                            if ui
                                .small_button(tr(lang, TextKey::TtsPickRefAudioBtn))
                                .clicked()
                            {
                                actions.pick_tts_ref_audio = true;
                            }
                            if state.tts_reference_audio.is_some()
                                && ui
                                    .small_button(tr(lang, TextKey::TtsClearRefAudioBtn))
                                    .clicked()
                            {
                                state.tts_reference_audio = None;
                            }
                        });
                    }
                    if active_custom_plugin
                        .as_ref()
                        .is_some_and(|p| p.requires_api_key)
                    {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr(lang, TextKey::TtsApiKeyLabel))
                                    .size(12.0)
                                    .color(theme::TEXT_MUTED),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut state.tts_api_key_override)
                                    .password(true)
                                    .desired_width(240.0)
                                    .hint_text("Optional API Key"),
                            );
                        });
                    }
                    if let Some(ref p) = active_custom_plugin {
                        let desc = if lang == Lang::ZhCn {
                            p.description_zh.as_deref().unwrap_or(p.description.as_str())
                        } else {
                            p.description.as_str()
                        };
                        if !desc.trim().is_empty() {
                            ui.label(RichText::new(desc).size(11.0).color(theme::TEXT_MUTED));
                        }
                    }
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
                        ui.label(
                            RichText::new(err)
                                .size(11.5)
                                .color(Color32::from_rgb(255, 190, 190)),
                        );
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

fn render_voice_combo(
    ui: &mut egui::Ui,
    lang: Lang,
    id_salt: &str,
    voices: &[speech_engine::TtsVoiceInfo],
    current_voice: &mut String,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::TtsVoiceLabel))
                .size(12.0)
                .color(theme::TEXT_MUTED),
        );
        let selected_label = voices
            .iter()
            .find(|v| v.id == *current_voice)
            .map(|v| v.label.as_str())
            .unwrap_or(current_voice.as_str());
        egui::ComboBox::from_id_salt(id_salt)
            .width(300.0)
            .selected_text(selected_label)
            .show_ui(ui, |ui| {
                for v in voices {
                    ui.selectable_value(current_voice, v.id.clone(), v.label.as_str());
                }
            });
    });
}

fn render_instruct_field(ui: &mut egui::Ui, lang: Lang, instruct: &mut String) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::TtsInstructLabel))
                .size(12.0)
                .color(theme::TEXT_MUTED),
        );
        ui.add(
            egui::TextEdit::singleline(instruct)
                .desired_width(365.0)
                .hint_text(tr(lang, TextKey::TtsInstructHint)),
        );
    });
    ui.horizontal_wrapped(|ui| {
        let presets: &[(&str, &str)] = if lang == Lang::ZhCn {
            &[
                ("磁性广告", "用沉稳富有磁性的商业广告语气，节奏明快，重音清晰有感染力"),
                ("温暖纪录片", "用温暖沉静的纪录片旁白语气，娓娓道来，自然松弛"),
                ("活力解说", "用充满活力与热情的科技产品解说语气，语调上扬"),
                ("温柔故事", "用温柔亲切、略带微笑的讲述语气，自然停顿"),
            ]
        } else {
            &[
                ("Commercial", "Speak with a confident, warm, energetic commercial narrator tone"),
                ("Documentary", "Speak in a calm, rich, thoughtful documentary narrator voice"),
                ("Upbeat Tech", "Speak enthusiastically like an Apple keynote product presenter"),
                ("Warm Story", "Speak gently and naturally with a friendly smile"),
            ]
        };
        for &(chip, prompt) in presets {
            if ui.small_button(chip).clicked() {
                *instruct = prompt.to_string();
            }
        }
    });
}
