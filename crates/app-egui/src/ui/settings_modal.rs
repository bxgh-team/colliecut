use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use magic_agent::{
    DEFAULT_MCP_PORT, MagicConfig, ProbeReport, ProviderPreset, ToolImageMode,
    probe_provider_contract,
};

use crate::i18n::{Lang, TextKey, tr};
use crate::state::{EditorState, UpdateCheckUiStatus};
use crate::theme;
use crate::ui::agent_presence::AgentClientKind;
use crate::ui::UiActions;
use crate::update_check::CURRENT_VERSION;

const STATUS_OK_GREEN: Color32 = Color32::from_rgb(0x6C, 0xC0, 0x8B);
const STATUS_WARN_AMBER: Color32 = Color32::from_rgb(0xE8, 0xB3, 0x4B);

/// Background worker running [`probe_provider_contract`] so testing network connectivity never
/// blocks the `eframe` UI thread.
pub struct ProbeJob {
    rx: mpsc::Receiver<Result<ProbeReport, String>>,
    handle: Option<JoinHandle<()>>,
}

impl ProbeJob {
    /// Spawns a background probe thread with a bounded 15-second timeout for snappy UI feedback.
    pub fn spawn(mut config: MagicConfig) -> Result<Self, String> {
        config.normalize();
        config.timeout_secs = config.effective_timeout_secs().min(15);
        let (tx, rx) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("colliecut-probe-worker".to_string())
            .spawn(move || {
                let res = probe_provider_contract(&config).map_err(|e| e.to_string());
                let _ = tx.send(res);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            rx,
            handle: Some(handle),
        })
    }

    /// Non-blocking poll for completion. Joins the worker thread once a result arrives.
    pub fn try_finish(&mut self) -> Option<Result<ProbeReport, String>> {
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
                Some(Err("connection probe terminated unexpectedly".to_string()))
            }
        }
    }
}

impl Drop for ProbeJob {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take()
            && h.is_finished()
        {
            let _ = h.join();
        }
    }
}

/// Switches `config` to `preset`, populating built-in default `base_url` and `model` cleanly
/// while preserving any user-entered `api_key`.
pub fn apply_provider_preset(config: &mut MagicConfig, preset: ProviderPreset) {
    config.apply_preset(preset);
}

/// Validates AI provider & MCP settings before running a connection test or AI agent session.
pub fn validate_magic_config(config: &MagicConfig) -> Result<(), String> {
    let base_url = config.normalized_base_url();
    if base_url.is_empty() {
        return Err("Base URL cannot be empty.".to_string());
    }
    if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
        return Err("Base URL must start with http:// or https://.".to_string());
    }
    if config.model.trim().is_empty() {
        return Err("Model name cannot be empty.".to_string());
    }
    if config.preset.requires_api_key() && config.api_key.trim().is_empty() {
        return Err(format!(
            "API key is required for {}.",
            config.preset.display_name()
        ));
    }
    if config.mcp_enabled && config.mcp_port == 0 {
        return Err("MCP port must be greater than 0.".to_string());
    }
    Ok(())
}

/// Formats the local loopback Streamable HTTP MCP URL for `port`.
pub fn mcp_http_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

/// Formats the CLI stdio MCP command for external MCP clients (Claude Desktop, Cursor, etc.).
pub fn mcp_cli_command(port: u16) -> String {
    if port == DEFAULT_MCP_PORT {
        "colliecut --mcp".to_string()
    } else {
        format!("colliecut --mcp --mcp-endpoint http://127.0.0.1:{port}/mcp")
    }
}

fn preset_dropdown_label(preset: ProviderPreset) -> &'static str {
    match preset {
        ProviderPreset::DeepSeekV41 => "DeepSeek V4.1 (deepseek-flash)",
        ProviderPreset::OpenAI => "OpenAI (gpt-4o)",
        ProviderPreset::QwenVl => "Qwen-VL (qwen-vl-max)",
        ProviderPreset::GeminiOpenAi => "Gemini (OpenAI-compat)",
        ProviderPreset::Ollama => "Ollama (Local)",
        ProviderPreset::Custom => "Custom",
    }
}

fn image_mode_label(lang: Lang, mode: ToolImageMode) -> &'static str {
    match (lang, mode) {
        (Lang::ZhCn, ToolImageMode::FollowUpUserMessage) => "跟进用户图消息（推荐）",
        (Lang::En, ToolImageMode::FollowUpUserMessage) => "Follow-up User Image (Recommended)",
        (Lang::ZhCn, ToolImageMode::InlineToolContent) => "工具内联图片",
        (Lang::En, ToolImageMode::InlineToolContent) => "Inline Tool Image",
        (Lang::ZhCn, ToolImageMode::TextOnly) => "仅文本模式（无视觉）",
        (Lang::En, ToolImageMode::TextOnly) => "Text Only",
    }
}

/// Renders the centered Settings modal for Magic AI & Local MCP Server configuration.
pub fn show(ctx: &egui::Context, state: &mut EditorState, actions: &mut UiActions) {
    if !state.settings_modal_open {
        return;
    }

    let lang = state.lang;
    let is_zh = lang == Lang::ZhCn;
    let is_testing = state.settings_probe_running;

    let mut open = state.settings_modal_open;
    let mut close_clicked = false;

    egui::Window::new(tr(lang, TextKey::SettingsTitle))
        .id(egui::Id::new("settings_modal_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(470.0, 0.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;

            // ---- AI Model Section ----
            ui.label(
                RichText::new(if is_zh { "AI 剪辑模型" } else { "AI Model" })
                    .size(12.0)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );

            // Provider Preset selector
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::SettingsProvider))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let prev = state.settings_draft.preset;
                    let mut selected = prev;
                    egui::ComboBox::from_id_salt("settings_provider_preset")
                        .selected_text(preset_dropdown_label(selected))
                        .width(270.0)
                        .show_ui(ui, |ui| {
                            for preset in ProviderPreset::ALL {
                                ui.selectable_value(
                                    &mut selected,
                                    preset,
                                    preset_dropdown_label(preset),
                                );
                            }
                        });
                    if selected != prev {
                        apply_provider_preset(&mut state.settings_draft, selected);
                        state.settings_probe_report = None;
                        state.settings_probe_error = None;
                    }
                });
            });

            // Base URL
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::SettingsBaseUrl))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.settings_draft.base_url)
                            .desired_width(270.0)
                            .hint_text("https://api.deepseek.com/v1"),
                    );
                });
            });

            // Model
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::SettingsModel))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.settings_draft.model)
                            .desired_width(270.0)
                            .hint_text("deepseek-flash"),
                    );
                });
            });

            // API Key (masked with show/hide toggle)
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::SettingsApiKey))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let eye_label = if state.settings_show_api_key {
                        if is_zh { "隐藏" } else { "Hide" }
                    } else if is_zh {
                        "显示"
                    } else {
                        "Show"
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(eye_label).size(11.0))
                                .min_size(Vec2::new(42.0, 22.0)),
                        )
                        .clicked()
                    {
                        state.settings_show_api_key = !state.settings_show_api_key;
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut state.settings_draft.api_key)
                            .password(!state.settings_show_api_key)
                            .desired_width(222.0)
                            .hint_text(if state.settings_draft.preset == ProviderPreset::Ollama {
                                "(optional for Ollama)"
                            } else {
                                "sk-..."
                            }),
                    );
                });
            });

            // ToolImageMode selector
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::SettingsImageMode))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("settings_tool_image_mode")
                        .selected_text(image_mode_label(
                            lang,
                            state.settings_draft.tool_image_mode,
                        ))
                        .width(270.0)
                        .show_ui(ui, |ui| {
                            for mode in ToolImageMode::ALL {
                                ui.selectable_value(
                                    &mut state.settings_draft.tool_image_mode,
                                    mode,
                                    image_mode_label(lang, mode),
                                );
                            }
                        });
                });
            });

            // Test Connection row
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !is_testing,
                        egui::Button::new(
                            RichText::new(if is_testing {
                                tr(lang, TextKey::SettingsTesting)
                            } else {
                                tr(lang, TextKey::SettingsTestConnection)
                            })
                            .size(11.5)
                            .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_ELEVATED)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    actions.test_magic_connection = true;
                }
                if is_testing {
                    ui.spinner();
                }
            });

            // Live ProbeReport / error feedback
            if let Some(report) = state.settings_probe_report.clone() {
                let suggest_text_only = report.ok
                    && !report.supports_vision
                    && report.suggested_image_mode == ToolImageMode::TextOnly
                    && state.settings_draft.tool_image_mode != ToolImageMode::TextOnly;
                let border_color = if !report.ok {
                    theme::ACCENT
                } else if suggest_text_only {
                    STATUS_WARN_AMBER
                } else {
                    STATUS_OK_GREEN
                };

                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(1.0, border_color))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("{} · {}", report.model_replied, report.detail))
                                .size(11.5)
                                .color(theme::TEXT_PRIMARY),
                        );
                        if suggest_text_only {
                            ui.add_space(4.0);
                            let switch_label = if is_zh {
                                "一键切换为仅文本模式"
                            } else {
                                "Switch to Text Only"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(switch_label)
                                            .size(11.0)
                                            .strong()
                                            .color(theme::BG_APP),
                                    )
                                    .fill(STATUS_WARN_AMBER),
                                )
                                .clicked()
                            {
                                state.settings_draft.tool_image_mode = ToolImageMode::TextOnly;
                            }
                        }
                    });
            } else if let Some(ref err) = state.settings_probe_error {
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

            ui.separator();

            // ---- Local MCP Server Section ----
            ui.label(
                RichText::new(tr(lang, TextKey::SettingsMcpSection))
                    .size(12.0)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );

            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut state.settings_draft.mcp_enabled,
                    tr(lang, TextKey::SettingsMcpEnable),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::DragValue::new(&mut state.settings_draft.mcp_port)
                            .range(1024..=65535)
                            .speed(1),
                    );
                    ui.label(
                        RichText::new(tr(lang, TextKey::SettingsMcpPort))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                });
            });

            // Live MCP status / error
            if let Some(ref url) = state.mcp_status_url {
                ui.horizontal(|ui| {
                    let (dot_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(dot_rect.center(), 3.5, STATUS_OK_GREEN);
                    ui.label(
                        RichText::new(format!("{}: {url}", tr(lang, TextKey::SettingsMcpRunning)))
                            .monospace()
                            .size(11.0)
                            .color(STATUS_OK_GREEN),
                    );
                });
            } else if let Some(ref err) = state.mcp_error {
                ui.label(RichText::new(err).size(11.0).color(theme::ACCENT));
            }

            // Copy HTTP URL / Copy --mcp Command buttons
            let port = state.settings_draft.mcp_port;
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::SettingsMcpCopyUrl))
                                .size(11.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(mcp_http_url(port));
                    state.settings_copied_until = Some(Instant::now() + Duration::from_secs(2));
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::SettingsMcpCopyCli))
                                .size(11.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(mcp_cli_command(port));
                    state.settings_copied_until = Some(Instant::now() + Duration::from_secs(2));
                }

                if let Some(until) = state.settings_copied_until {
                    if Instant::now() < until {
                        ui.label(
                            RichText::new(format!("✓ {}", tr(lang, TextKey::SettingsCopied)))
                                .size(11.0)
                                .color(STATUS_OK_GREEN),
                        );
                    } else {
                        state.settings_copied_until = None;
                    }
                }
            });

            // Phase 6: AgentConnect 1-click config copy pills (Claude Code, Cursor, Codex, Antigravity)
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if is_zh {
                        "一键连接 Agent："
                    } else {
                        "AgentConnect:"
                    })
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
                );
                for client in AgentClientKind::ALL {
                    let snippet = client.config_snippet(port);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(client.label())
                                    .size(10.5)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(CornerRadius::same(10)),
                        )
                        .on_hover_text(if is_zh {
                            format!("复制 {} MCP 配置：\n{snippet}", client.label())
                        } else {
                            format!("Copy {} MCP config:\n{snippet}", client.label())
                        })
                        .clicked()
                    {
                        ui.ctx().copy_text(snippet);
                        state.settings_copied_until = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
            });

            ui.separator();
            ui.label(
                RichText::new(if is_zh {
                    "界面与偏好"
                } else {
                    "Interface & Preferences"
                })
                .size(12.0)
                .strong()
                .color(theme::TEXT_MUTED),
            );
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if is_zh { "界面语言" } else { "Language" })
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(if is_zh {
                                "简体中文 (切换 English)"
                            } else {
                                "English (Switch to 中文)"
                            })
                            .size(11.0)
                            .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    state.lang = state.lang.toggle();
                }
                ui.add_space(10.0);
                ui.checkbox(
                    &mut state.show_telemetry_hud,
                    RichText::new(tr(lang, TextKey::TelemetryHud)).size(11.5),
                );
            });

            ui.separator();

            // ---- Software Updates Section (GitHub Releases) ----
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if is_zh {
                        "软件更新"
                    } else {
                        "Software Updates"
                    })
                    .size(12.0)
                    .strong()
                    .color(theme::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("CollieCut v{CURRENT_VERSION}"))
                            .size(11.0)
                            .monospace()
                            .color(theme::TEXT_MUTED),
                    );
                });
            });

            let checking_updates = matches!(state.update_status, UpdateCheckUiStatus::Checking);
            ui.horizontal(|ui| {
                let mut auto_check = state.update_prefs.auto_check;
                if ui
                    .checkbox(
                        &mut auto_check,
                        RichText::new(if is_zh {
                            "启动时自动检查 GitHub Release"
                        } else {
                            "Auto-check GitHub Releases on startup"
                        })
                        .size(11.5),
                    )
                    .changed()
                {
                    actions.toggle_auto_update = Some(auto_check);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if checking_updates {
                        ui.spinner();
                    }
                    let btn_label = if checking_updates {
                        if is_zh { "检查中…" } else { "Checking…" }
                    } else if is_zh {
                        "立即检查更新"
                    } else {
                        "Check Now"
                    };
                    if ui
                        .add_enabled(
                            !checking_updates,
                            egui::Button::new(
                                RichText::new(btn_label)
                                    .size(11.0)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(1.0, theme::BORDER)),
                        )
                        .clicked()
                    {
                        actions.check_for_updates = true;
                    }
                });
            });

            match &state.update_status {
                UpdateCheckUiStatus::Idle | UpdateCheckUiStatus::Checking => {}
                UpdateCheckUiStatus::UpToDate(latest) => {
                    ui.label(
                        RichText::new(if is_zh {
                            format!("✓ 当前已是最新版本（GitHub 最新 Release: v{latest}）")
                        } else {
                            format!("✓ You're up to date (latest GitHub Release: v{latest})")
                        })
                        .size(11.0)
                        .color(STATUS_OK_GREEN),
                    );
                }
                UpdateCheckUiStatus::UpdateFound(latest) => {
                    let latest = latest.clone();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if is_zh {
                                format!("↑ 发现新版本 v{latest}")
                            } else {
                                format!("↑ New version v{latest} available")
                            })
                            .size(11.5)
                            .strong()
                            .color(STATUS_OK_GREEN),
                        );
                        if state.available_update.is_some()
                            && ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(if is_zh {
                                            "查看更新并下载"
                                        } else {
                                            "View & Download"
                                        })
                                        .size(11.0)
                                        .color(theme::BG_APP)
                                        .strong(),
                                    )
                                    .fill(STATUS_OK_GREEN)
                                    .corner_radius(CornerRadius::same(10)),
                                )
                                .clicked()
                        {
                            state.update_modal_open = true;
                        }
                    });
                }
                UpdateCheckUiStatus::Error(err) => {
                    ui.label(
                        RichText::new(if is_zh {
                            format!("检查更新失败：{err}")
                        } else {
                            format!("Update check failed: {err}")
                        })
                        .size(11.0)
                        .color(theme::ACCENT),
                    );
                }
            }

            ui.separator();

            // Footer Save / Close buttons
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let save_btn = egui::Button::new(
                        RichText::new(tr(lang, TextKey::SettingsSave))
                            .color(theme::BG_APP)
                            .strong(),
                    )
                    .fill(Color32::WHITE)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(14))
                    .min_size(Vec2::new(82.0, 28.0));
                    if ui.add(save_btn).clicked() {
                        actions.save_settings = true;
                    }

                    if ui
                        .add(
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

    state.settings_modal_open = open && !close_clicked;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_job_drop_does_not_block_on_inflight_worker() {
        let (_tx, rx) = mpsc::sync_channel::<Result<ProbeReport, String>>(1);
        let handle = thread::spawn(|| {
            thread::sleep(Duration::from_secs(2));
        });
        let job = ProbeJob {
            rx,
            handle: Some(handle),
        };

        let start = Instant::now();
        drop(job);
        let elapsed = start.elapsed();

        assert!(
            elapsed < Duration::from_millis(200),
            "ProbeJob::drop blocked for {elapsed:?}"
        );
    }
}
