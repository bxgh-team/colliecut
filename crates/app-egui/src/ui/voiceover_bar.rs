use audio_engine::{AudioInputDeviceInfo, InputChannelMode, InputLevels};
use egui::{Color32, CornerRadius, Margin, Rect, RichText, Sense, Shadow, Stroke, Vec2, pos2, vec2};
use project_model::time::Micros;

use crate::i18n::{TextKey, tr};
use crate::state::{EditorState, VoiceoverBarPhase};
use crate::theme;
use crate::ui::UiActions;

const CRIMSON: Color32 = Color32::from_rgb(0xE0, 0x3E, 0x3E);
const CRIMSON_FILL: Color32 = Color32::from_rgb(0xC6, 0x28, 0x28);
const CRIMSON_STROKE_LIGHT: Color32 = Color32::from_rgb(0xF2, 0x6B, 0x6B);
const CRIMSON_BANNER_BG: Color32 = Color32::from_rgb(0x36, 0x1A, 0x1D);
const CRIMSON_BANNER_TEXT: Color32 = Color32::from_rgb(0xFF, 0xB8, 0xB8);

const AMBER: Color32 = Color32::from_rgb(0xF2, 0xB3, 0x3D);
const AMBER_FILL: Color32 = Color32::from_rgb(0x3D, 0x2E, 0x12);
const AMBER_BANNER_BG: Color32 = Color32::from_rgb(0x33, 0x28, 0x14);
const AMBER_BANNER_TEXT: Color32 = Color32::from_rgb(0xFF, 0xE2, 0x9A);

const VU_SEGMENTS: usize = 16;

/// Formats a recording elapsed duration in microseconds as `"MM:SS.d"` (e.g. `"00:05.4"`).
pub fn format_recording_elapsed(elapsed_us: Micros) -> String {
    let clamped_us = elapsed_us.max(0);
    let total_tenths = clamped_us / 100_000;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let secs = total_secs % 60;
    let mins = total_secs / 60;
    format!("{mins:02}:{secs:02}.{tenths}")
}

/// Renders the non-modal floating Voiceover Recording bar when `state.voiceover.open` is true.
pub fn show(ctx: &egui::Context, state: &mut EditorState, actions: &mut UiActions) {
    if !state.voiceover.open {
        return;
    }

    let lang = state.lang;
    let phase = state.voiceover.phase;
    let is_locked = !matches!(phase, VoiceoverBarPhase::Idle);

    let border_stroke = match phase {
        VoiceoverBarPhase::Idle => Stroke::new(1.0, theme::BORDER),
        VoiceoverBarPhase::Countdown { .. } => Stroke::new(1.5, AMBER),
        VoiceoverBarPhase::Recording { .. } => Stroke::new(1.5, CRIMSON),
    };

    let screen = ctx.screen_rect();
    let est_w = 580.0_f32;
    let est_h = 84.0_f32;
    let default_x = (screen.center().x - est_w * 0.5).max(screen.min.x + 12.0);
    let default_y = (screen.max.y - 340.0 - est_h)
        .clamp(screen.min.y + 48.0, (screen.max.y - est_h - 16.0).max(screen.min.y + 48.0));

    let frame = egui::Frame::window(&ctx.style())
        .fill(theme::BG_SURFACE)
        .stroke(border_stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 9))
        .shadow(Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 145),
        });

    egui::Window::new(tr(lang, TextKey::VoiceoverBarTitle))
        .id(egui::Id::new("floating_voiceover_bar"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .movable(true)
        .default_pos(pos2(default_x, default_y))
        .frame(frame)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            let selected_device: Option<AudioInputDeviceInfo> = state
                .voiceover
                .selected_device_id
                .as_deref()
                .and_then(|id| state.voiceover.devices.iter().find(|d| d.id == id))
                .or_else(|| state.voiceover.devices.first())
                .cloned();
            let selected_channels = selected_device.as_ref().map_or(0, |d| d.channels);
            let selected_label = selected_device
                .as_ref()
                .map(|d| device_display_label(d))
                .unwrap_or_else(|| tr(lang, TextKey::VoiceoverNoMic).to_string());

            // Row 1: Mic selector, Refresh, conditional Mix/Ch1/Ch2, 16-segment VU meter + dB, Close button
            ui.horizontal(|ui| {
                // Status indicator dot
                let dot_color = match phase {
                    VoiceoverBarPhase::Idle => theme::TEXT_MUTED,
                    VoiceoverBarPhase::Countdown { .. } => AMBER,
                    VoiceoverBarPhase::Recording { .. } => CRIMSON,
                };
                ui.label(RichText::new("●").size(10.0).color(dot_color));

                // Mic device ComboBox (disabled during Countdown & Recording)
                ui.add_enabled_ui(!is_locked, |ui| {
                    let devices_snapshot = state.voiceover.devices.clone();
                    let effective_selected_id = selected_device.as_ref().map(|d| d.id.as_str());
                    egui::ComboBox::from_id_salt("voiceover_mic_picker")
                        .selected_text(
                            RichText::new(&selected_label)
                                .size(11.5)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .width(185.0)
                        .show_ui(ui, |ui| {
                            if devices_snapshot.is_empty() {
                                ui.label(
                                    RichText::new(tr(lang, TextKey::VoiceoverNoMic))
                                        .size(11.0)
                                        .color(theme::TEXT_MUTED),
                                );
                            } else {
                                for dev in &devices_snapshot {
                                    let is_sel = effective_selected_id == Some(dev.id.as_str());
                                    if ui
                                        .selectable_label(is_sel, device_display_label(dev))
                                        .clicked()
                                    {
                                        actions.voiceover_select_device = Some(dev.id.clone());
                                    }
                                }
                            }
                        });
                });

                // Refresh devices button (disabled during Countdown & Recording)
                let refresh_resp = ui
                    .add_enabled(
                        !is_locked,
                        egui::Button::new(
                            RichText::new("↻")
                                .size(12.5)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_ELEVATED)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .min_size(Vec2::new(24.0, 22.0)),
                    )
                    .on_hover_text(tr(lang, TextKey::VoiceoverRefreshDevices));
                if !is_locked && refresh_resp.clicked() {
                    actions.voiceover_refresh_devices = true;
                }

                // Conditional stereo/multi-channel routing buttons when device has >= 2 channels
                if selected_channels >= 2 {
                    let current_mode = state.voiceover.channel_mode;
                    let modes = [
                        (
                            InputChannelMode::MonoMix,
                            "Mix",
                            TextKey::VoiceoverChannelMix,
                        ),
                        (
                            InputChannelMode::LeftOnly,
                            "Ch1",
                            TextKey::VoiceoverChannelLeft,
                        ),
                        (
                            InputChannelMode::RightOnly,
                            "Ch2",
                            TextKey::VoiceoverChannelRight,
                        ),
                    ];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (mode, short_lbl, tip_key) in modes {
                            let active = current_mode == mode;
                            let resp = ui
                                .add_enabled(
                                    !is_locked,
                                    egui::Button::new(
                                        RichText::new(short_lbl)
                                            .size(10.5)
                                            .color(if active {
                                                theme::ACCENT
                                            } else {
                                                theme::TEXT_PRIMARY
                                            }),
                                    )
                                    .fill(if active {
                                        theme::BG_ELEVATED
                                    } else {
                                        theme::BG_PANEL
                                    })
                                    .stroke(Stroke::new(
                                        1.0,
                                        if active { theme::ACCENT } else { theme::BORDER },
                                    ))
                                    .min_size(Vec2::new(30.0, 22.0)),
                                )
                                .on_hover_text(tr(lang, tip_key));
                            if !is_locked && resp.clicked() {
                                actions.voiceover_set_channel_mode = Some(mode);
                            }
                        }
                    });
                }

                // 16-segment live dBFS input VU meter + dB readout
                paint_input_vu_meter(ui, state.voiceover.input_levels);

                // Close button (disabled during Countdown & Recording so users can't close mid-take)
                let close_resp = ui
                    .add_enabled(
                        !is_locked,
                        egui::Button::new(
                            RichText::new("×")
                                .size(13.0)
                                .color(if is_locked {
                                    theme::TEXT_MUTED
                                } else {
                                    theme::TEXT_PRIMARY
                                }),
                        )
                        .fill(theme::BG_ELEVATED)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .min_size(Vec2::new(24.0, 22.0)),
                    )
                    .on_hover_text(tr(lang, TextKey::Close));
                if !is_locked && close_resp.clicked() {
                    actions.close_voiceover_bar = true;
                }
            });

            // Row 2: Primary Record/Countdown-Cancel/Stop pill (+ Discard when Recording) + Option checkboxes
            ui.horizontal(|ui| {
                match phase {
                    VoiceoverBarPhase::Idle => {
                        let can_record = !state.voiceover.devices.is_empty();
                        let rec_btn = ui.add_enabled(
                            can_record,
                            egui::Button::new(
                                RichText::new(format!("● {}", tr(lang, TextKey::VoiceoverStart)))
                                    .size(11.5)
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(CRIMSON_FILL)
                            .stroke(Stroke::new(1.0, CRIMSON_STROKE_LIGHT))
                            .corner_radius(CornerRadius::same(12))
                            .min_size(Vec2::new(96.0, 25.0)),
                        );
                        let rec_btn = if can_record {
                            rec_btn
                        } else {
                            rec_btn.on_disabled_hover_text(tr(lang, TextKey::VoiceoverNoMic))
                        };
                        if rec_btn.clicked() {
                            actions.voiceover_start_record = true;
                        }
                    }
                    VoiceoverBarPhase::Countdown { remaining_secs } => {
                        let cancel_label =
                            format!("✕ {} ({remaining_secs}s)", tr(lang, TextKey::Cancel));
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(cancel_label)
                                        .size(11.5)
                                        .strong()
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .fill(AMBER_FILL)
                                .stroke(Stroke::new(1.2, AMBER))
                                .corner_radius(CornerRadius::same(12))
                                .min_size(Vec2::new(108.0, 25.0)),
                            )
                            .clicked()
                        {
                            actions.voiceover_discard_record = true;
                        }
                    }
                    VoiceoverBarPhase::Recording { elapsed_us } => {
                        let elapsed = format_recording_elapsed(elapsed_us);
                        let stop_label =
                            format!("■ {}  {elapsed}", tr(lang, TextKey::VoiceoverStop));
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(stop_label)
                                        .size(11.5)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(CRIMSON_FILL)
                                .stroke(Stroke::new(1.0, CRIMSON_STROKE_LIGHT))
                                .corner_radius(CornerRadius::same(12))
                                .min_size(Vec2::new(136.0, 25.0)),
                            )
                            .clicked()
                        {
                            actions.voiceover_stop_record = true;
                        }

                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, TextKey::VoiceoverDiscard))
                                        .size(11.0)
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::BORDER))
                                .min_size(Vec2::new(56.0, 25.0)),
                            )
                            .clicked()
                        {
                            actions.voiceover_discard_record = true;
                        }
                    }
                }

                ui.separator();

                // Option checkboxes (disabled during Countdown & Recording)
                ui.add_enabled_ui(!is_locked, |ui| {
                    ui.checkbox(
                        &mut state.voiceover.countdown_enabled,
                        RichText::new(tr(lang, TextKey::VoiceoverCountdown))
                            .size(11.0)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.checkbox(
                        &mut state.voiceover.mute_timeline,
                        RichText::new(tr(lang, TextKey::VoiceoverMuteTimeline))
                            .size(11.0)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.checkbox(
                        &mut state.voiceover.auto_duck_bgm,
                        RichText::new(tr(lang, TextKey::VoiceoverAutoDuck))
                            .size(11.0)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.checkbox(
                        &mut state.voiceover.clear_voice_enhance,
                        RichText::new(tr(lang, TextKey::VoiceoverClearVoice))
                            .size(11.0)
                            .color(theme::TEXT_PRIMARY),
                    );
                });
            });

            // Inline error banner
            if let Some(ref err) = state.voiceover.error_message {
                egui::Frame::NONE
                    .fill(CRIMSON_BANNER_BG)
                    .stroke(Stroke::new(1.0, CRIMSON))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("⚠ {err}"))
                                .size(11.0)
                                .color(CRIMSON_BANNER_TEXT),
                        );
                    });
            }

            // Inline silent-mic hint banner
            if state.voiceover.silent_hint {
                egui::Frame::NONE
                    .fill(AMBER_BANNER_BG)
                    .stroke(Stroke::new(1.0, AMBER))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("⚠ {}", tr(lang, TextKey::VoiceoverSilentHint)))
                                .size(11.0)
                                .color(AMBER_BANNER_TEXT),
                        );
                    });
            }
        });
}

fn device_display_label(dev: &AudioInputDeviceInfo) -> String {
    if dev.channels >= 2 {
        format!("{} ({}ch)", dev.name, dev.channels)
    } else {
        dev.name.clone()
    }
}

fn paint_input_vu_meter(ui: &mut egui::Ui, levels: InputLevels) {
    let peak_db = if levels.peak_db.is_finite() {
        levels.peak_db.clamp(-60.0, 0.0)
    } else {
        -60.0
    };
    let norm = ((peak_db + 60.0) / 60.0).clamp(0.0, 1.0);
    let lit = ((norm * VU_SEGMENTS as f32).round() as usize).min(VU_SEGMENTS);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;

        let (rect, _) = ui.allocate_exact_size(Vec2::new(96.0, 12.0), Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(0x12, 0x13, 0x18));
        painter.rect_stroke(
            rect,
            CornerRadius::same(3),
            Stroke::new(1.0, theme::BORDER),
            egui::StrokeKind::Inside,
        );

        let inner = rect.shrink2(vec2(2.0, 2.0));
        let seg_gap = 1.5_f32;
        let seg_w = ((inner.width() - seg_gap * (VU_SEGMENTS as f32 - 1.0)) / VU_SEGMENTS as f32)
            .max(2.0);
        for i in 0..VU_SEGMENTS {
            let x0 = inner.min.x + (i as f32) * (seg_w + seg_gap);
            let seg_rect =
                Rect::from_min_size(pos2(x0, inner.min.y), Vec2::new(seg_w, inner.height()));
            let col = if i >= lit {
                Color32::from_rgb(0x26, 0x28, 0x30)
            } else if i >= VU_SEGMENTS - 2 {
                Color32::from_rgb(235, 78, 72)
            } else if i >= VU_SEGMENTS - 5 {
                Color32::from_rgb(240, 186, 62)
            } else {
                Color32::from_rgb(68, 204, 130)
            };
            painter.rect_filled(seg_rect, CornerRadius::same(1), col);
        }

        let db_text = if peak_db <= -59.5 {
            "-∞ dB".to_string()
        } else {
            format!("{peak_db:>5.1} dB")
        };
        let db_color = if peak_db > -3.0 {
            CRIMSON_STROKE_LIGHT
        } else {
            theme::TEXT_MUTED
        };
        ui.allocate_ui_with_layout(
            Vec2::new(56.0, 14.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(db_text)
                            .monospace()
                            .size(10.5)
                            .color(db_color),
                    )
                    .extend(),
                );
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use audio_engine::{AudioInputDeviceInfo, InputChannelMode, InputLevels};
    use egui::{Rect, pos2, vec2};

    use super::*;
    use crate::i18n::Lang;
    use crate::state::VoiceoverBarPhase;

    fn collect_painted_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        let mut out = Vec::new();
        fn visit(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => {
                    for s in v {
                        visit(s, out);
                    }
                }
                _ => {}
            }
        }
        for cs in shapes {
            visit(&cs.shape, &mut out);
        }
        out
    }

    #[test]
    fn format_recording_elapsed_formats_minutes_seconds_and_tenths() {
        assert_eq!(format_recording_elapsed(0), "00:00.0");
        assert_eq!(format_recording_elapsed(-1_500_000), "00:00.0");
        assert_eq!(format_recording_elapsed(5_430_000), "00:05.4");
        assert_eq!(format_recording_elapsed(65_900_000), "01:05.9");
    }

    #[test]
    fn voiceover_bar_renders_cleanly_across_phases_and_languages() {
        let two_ch_device = AudioInputDeviceInfo {
            id: "usb-mic-1".to_string(),
            name: "Focusrite Scarlett 2i2".to_string(),
            channels: 2,
            is_default: true,
        };

        for lang in [Lang::ZhCn, Lang::En] {
            let scenarios: Vec<(&str, VoiceoverBarPhase, Option<String>, bool, InputLevels)> = vec![
                (
                    "idle_2ch_usb_mic",
                    VoiceoverBarPhase::Idle,
                    None,
                    false,
                    InputLevels {
                        rms_db: -24.0,
                        peak_db: -12.5,
                        peak_linear: 0.24,
                    },
                ),
                (
                    "countdown_2s",
                    VoiceoverBarPhase::Countdown { remaining_secs: 2 },
                    None,
                    false,
                    InputLevels {
                        rms_db: -30.0,
                        peak_db: -18.0,
                        peak_linear: 0.12,
                    },
                ),
                (
                    "recording_6_2s",
                    VoiceoverBarPhase::Recording {
                        elapsed_us: 6_200_000,
                    },
                    None,
                    false,
                    InputLevels {
                        rms_db: -14.0,
                        peak_db: -4.2,
                        peak_linear: 0.62,
                    },
                ),
                (
                    "idle_with_error_and_silent_hint",
                    VoiceoverBarPhase::Idle,
                    Some("Failed to open input stream".to_string()),
                    true,
                    InputLevels::default(),
                ),
            ];

            for (label, phase, error_message, silent_hint, input_levels) in scenarios {
                let ctx = egui::Context::default();
                let mut state = EditorState::new();
                state.lang = lang;
                state.voiceover.open = true;
                state.voiceover.phase = phase;
                state.voiceover.devices = vec![two_ch_device.clone()];
                state.voiceover.selected_device_id = Some(two_ch_device.id.clone());
                state.voiceover.channel_mode = InputChannelMode::LeftOnly;
                state.voiceover.input_levels = input_levels;
                state.voiceover.error_message = error_message;
                state.voiceover.silent_hint = silent_hint;

                let mut actions = UiActions::default();
                let mut full_output = egui::FullOutput::default();
                for _ in 0..2 {
                    let raw_input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                        ..Default::default()
                    };
                    full_output = ctx.run(raw_input, |ctx| {
                        show(ctx, &mut state, &mut actions);
                    });
                }

                assert!(
                    !full_output.shapes.is_empty(),
                    "expected non-empty paint output for lang={lang:?}, scenario={label}"
                );

                let texts = collect_painted_texts(&full_output.shapes);
                if label == "idle_2ch_usb_mic" {
                    assert!(
                        texts.iter().any(|t| t == "Mix")
                            && texts.iter().any(|t| t == "Ch1")
                            && texts.iter().any(|t| t == "Ch2"),
                        "expected Mix/Ch1/Ch2 channel selector for 2-channel mic, got texts={texts:?}"
                    );
                    assert!(
                        texts
                            .iter()
                            .any(|t| t == tr(lang, TextKey::VoiceoverClearVoice)),
                        "expected Clear Voice toggle in Row 2, got texts={texts:?}"
                    );
                }
                if label == "recording_6_2s" {
                    assert!(
                        texts.iter().any(|t| t.contains("00:06.2")),
                        "expected elapsed time 00:06.2 during Recording, got texts={texts:?}"
                    );
                }
                if label == "idle_with_error_and_silent_hint" {
                    assert!(
                        texts.iter().any(|t| t.contains("Failed to open input stream")),
                        "expected inline error banner, got texts={texts:?}"
                    );
                    assert!(
                        texts
                            .iter()
                            .any(|t| t.contains(tr(lang, TextKey::VoiceoverSilentHint))),
                        "expected silent-mic hint banner, got texts={texts:?}"
                    );
                }
            }
        }

        // Mono 1-channel mic hides the Mix / Ch1 / Ch2 channel selector
        {
            let ctx = egui::Context::default();
            let mut state = EditorState::new();
            state.voiceover.open = true;
            state.voiceover.devices = vec![AudioInputDeviceInfo {
                id: "builtin-mono".to_string(),
                name: "MacBook Pro Microphone".to_string(),
                channels: 1,
                is_default: true,
            }];
            state.voiceover.selected_device_id = Some("builtin-mono".to_string());
            let mut actions = UiActions::default();
            let mut out = egui::FullOutput::default();
            for _ in 0..2 {
                let raw_input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    ..Default::default()
                };
                out = ctx.run(raw_input, |ctx| {
                    show(ctx, &mut state, &mut actions);
                });
            }
            let texts = collect_painted_texts(&out.shapes);
            assert!(
                !texts.iter().any(|t| t == "Mix" || t == "Ch1" || t == "Ch2"),
                "channel selector must be hidden for 1-channel mono mic, got texts={texts:?}"
            );
        }

        // When closed, show() renders nothing
        let ctx = egui::Context::default();
        let mut state = EditorState::new();
        state.voiceover.open = false;
        let mut actions = UiActions::default();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            show(ctx, &mut state, &mut actions);
        });
        assert!(out.shapes.is_empty());
    }

    fn find_painted_text_pos(
        shapes: &[egui::epaint::ClippedShape],
        needle: &str,
    ) -> Option<egui::Pos2> {
        fn visit(shape: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == needle => Some(t.pos),
                egui::Shape::Vec(v) => v.iter().find_map(|s| visit(s, needle)),
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| visit(&cs.shape, needle))
    }

    #[test]
    fn vu_db_label_fixed_width_keeps_close_button_aligned_across_silence_and_signal() {
        let render_close_x = |peak_db: f32, peak_linear: f32| -> f32 {
            let ctx = egui::Context::default();
            let mut state = EditorState::new();
            state.voiceover.open = true;
            state.voiceover.devices = vec![AudioInputDeviceInfo {
                id: "mic-1".to_string(),
                name: "USB Mic".to_string(),
                channels: 1,
                is_default: true,
            }];
            state.voiceover.selected_device_id = Some("mic-1".to_string());
            state.voiceover.input_levels = InputLevels {
                rms_db: peak_db,
                peak_db,
                peak_linear,
            };
            let mut actions = UiActions::default();
            let mut out = egui::FullOutput::default();
            for _ in 0..3 {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    ..Default::default()
                };
                out = ctx.run(raw, |ctx| {
                    show(ctx, &mut state, &mut actions);
                });
            }
            find_painted_text_pos(&out.shapes, "×")
                .expect("close button '×' must be painted")
                .x
        };

        let x_inf = render_close_x(-90.0, 0.0);
        let x_mid = render_close_x(-12.3, 0.24);
        let x_hot = render_close_x(-0.5, 0.94);
        assert!(
            (x_inf - x_mid).abs() < 0.1 && (x_mid - x_hot).abs() < 0.1,
            "close button x must not shift across VU dB transitions: -∞={x_inf}, -12.3={x_mid}, -0.5={x_hot}"
        );
    }

    #[test]
    fn combobox_fallback_device_highlights_first_device_consistently() {
        let render_open_popup = |selected_id: Option<&str>| -> Vec<egui::epaint::ClippedShape> {
            let ctx = egui::Context::default();
            let mut state = EditorState::new();
            state.voiceover.open = true;
            state.voiceover.devices = vec![
                AudioInputDeviceInfo {
                    id: "default-mic".to_string(),
                    name: "MacBook Pro Mic".to_string(),
                    channels: 1,
                    is_default: true,
                },
                AudioInputDeviceInfo {
                    id: "usb-mic".to_string(),
                    name: "USB Condenser".to_string(),
                    channels: 1,
                    is_default: false,
                },
            ];
            state.voiceover.selected_device_id = selected_id.map(str::to_string);

            let mut actions = UiActions::default();
            let raw_base = || egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                ..Default::default()
            };
            let mut out = egui::FullOutput::default();
            for _ in 0..2 {
                out = ctx.run(raw_base(), |ctx| {
                    show(ctx, &mut state, &mut actions);
                });
            }
            let expected_closed = if selected_id == Some("usb-mic") {
                device_display_label(&state.voiceover.devices[1])
            } else {
                device_display_label(&state.voiceover.devices[0])
            };
            let combo_pos = find_painted_text_pos(&out.shapes, &expected_closed)
                .expect("closed ComboBox should display effective device label");

            let click_pt = pos2(combo_pos.x + 10.0, combo_pos.y + 4.0);
            for pressed in [true, false] {
                let mut raw = raw_base();
                raw.events = vec![
                    egui::Event::PointerMoved(click_pt),
                    egui::Event::PointerButton {
                        pos: click_pt,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                let _ = ctx.run(raw, |ctx| {
                    show(ctx, &mut state, &mut actions);
                });
            }
            let out = ctx.run(raw_base(), |ctx| {
                show(ctx, &mut state, &mut actions);
            });
            let texts = collect_painted_texts(&out.shapes);
            let first_label = device_display_label(&state.voiceover.devices[0]);
            let second_label = device_display_label(&state.voiceover.devices[1]);
            assert!(
                texts.iter().any(|t| t == &first_label)
                    && texts.iter().any(|t| t == &second_label),
                "expected open ComboBox dropdown with both devices; texts={texts:?}"
            );
            out.shapes
        };

        let explicit_first = render_open_popup(Some("default-mic"));
        let fallback_none = render_open_popup(None);
        let fallback_stale = render_open_popup(Some("unplugged-mic"));
        let explicit_second = render_open_popup(Some("usb-mic"));

        assert_eq!(
            fallback_none, explicit_first,
            "None selected_device_id must render identical dropdown highlight to explicit first device"
        );
        assert_eq!(
            fallback_stale, explicit_first,
            "stale selected_device_id must render identical dropdown highlight to explicit first device"
        );
        assert_ne!(
            fallback_stale, explicit_second,
            "selecting second device must produce distinct dropdown highlight"
        );
    }
}
