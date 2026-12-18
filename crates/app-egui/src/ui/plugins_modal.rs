use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use project_model::{ClipKind, DelogoMode};
use speech_engine::{
    ColliePluginManifest, PluginCategory, PluginRuntime, TtsProvider, default_plugins_dir,
};

use crate::i18n::{Lang, TextKey, tr};
use crate::state::{EditorState, ExportUiState};
use crate::theme;
use crate::ui::UiActions;

/// Finds an already-rendered `.mp4` for the active project so users can trigger browser draft
/// publishing directly from Plugin Center or Export Modal without re-exporting.
pub fn find_existing_project_mp4(state: &EditorState) -> Option<std::path::PathBuf> {
    if let ExportUiState::Done {
        last_export_path: Some(p),
        ..
    } = &state.export_state
        && p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
    {
        return Some(p.clone());
    }

    let proj_dir = state.project_path.as_ref().and_then(|p| p.parent())?;
    let stem = state
        .project_path
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(|name| {
            name.strip_suffix(".ccut.json")
                .or_else(|| name.strip_suffix(".json"))
                .unwrap_or(name)
        })
        .unwrap_or_default();

    for preferred in [format!("{stem}_MV.mp4"), format!("{stem}.mp4")] {
        if !stem.is_empty() {
            let candidate = proj_dir.join(&preferred);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let entries = std::fs::read_dir(proj_dir).ok()?;
    let mut best: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(bt, _)| mtime > *bt) {
            best = Some((mtime, path));
        }
    }
    best.map(|(_, p)| p)
}

/// Category filter tab inside the Plugin Center modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginFilterTab {
    #[default]
    All,
    Tts,
    Delogo,
    Publish,
}

const BADGE_READY_BG: Color32 = Color32::from_rgb(20, 56, 38);
const BADGE_READY_FG: Color32 = Color32::from_rgb(108, 224, 158);
const BADGE_PENDING_BG: Color32 = Color32::from_rgb(58, 44, 20);
const BADGE_PENDING_FG: Color32 = Color32::from_rgb(245, 198, 102);
const TAG_BG: Color32 = Color32::from_rgb(36, 36, 46);
const TAG_ACCENT_BG: Color32 = Color32::from_rgb(48, 32, 72);
const TAG_ACCENT_FG: Color32 = Color32::from_rgb(205, 170, 255);

fn mlx_runtime_installed() -> bool {
    std::env::var_os("HOME").is_some_and(|h| {
        std::path::PathBuf::from(h)
            .join("Library/Application Support/CollieCut/runtimes/mlx-audio-venv/bin/python")
            .is_file()
    })
}

fn is_plugin_ready(p: &ColliePluginManifest) -> bool {
    if p.id.ends_with("_mlx") {
        return mlx_runtime_installed();
    }
    if matches!(
        p.id.as_str(),
        "cosyvoice_local" | "indextts2_local" | "fish_speech_local"
    ) {
        // Local HTTP server plugins are ready as soon as user starts their local daemon.
        return false;
    }
    p.available
}

fn runtime_tag(lang: Lang, p: &ColliePluginManifest) -> &'static str {
    if p.id.ends_with("_mlx") {
        return if lang == Lang::ZhCn {
            "本地 GPU (MLX)"
        } else {
            "Local GPU (MLX)"
        };
    }
    match p.runtime {
        PluginRuntime::Builtin => {
            if lang == Lang::ZhCn {
                "内置 60fps"
            } else {
                "Built-in"
            }
        }
        PluginRuntime::LocalCli => {
            if lang == Lang::ZhCn {
                "本地开源 CLI"
            } else {
                "Local CLI"
            }
        }
        PluginRuntime::CloudHttp => {
            if p.default_base_url
                .as_deref()
                .is_some_and(|u| u.contains("127.0.0.1") || u.contains("localhost"))
            {
                if lang == Lang::ZhCn {
                    "本地 HTTP 服务"
                } else {
                    "Local Server"
                }
            } else if lang == Lang::ZhCn {
                "云端 API"
            } else {
                "Cloud API"
            }
        }
        PluginRuntime::Custom => {
            if lang == Lang::ZhCn {
                "自定义插件"
            } else {
                "Custom"
            }
        }
    }
}

/// Renders the visual Plugin Center modal displaying all built-in and open-source TTS & Delogo plugins.
pub fn show(ctx: &egui::Context, state: &mut EditorState, actions: &mut UiActions) {
    if !state.plugins_modal_open {
        return;
    }

    let lang = state.lang;
    let mut open = state.plugins_modal_open;
    let plugins = state.installed_plugins.clone();
    let total_count = plugins.len();
    let tts_count = plugins
        .iter()
        .filter(|p| p.category == PluginCategory::Tts)
        .count();
    let delogo_count = plugins
        .iter()
        .filter(|p| p.category == PluginCategory::Delogo)
        .count();
    let publish_count = plugins
        .iter()
        .filter(|p| p.category == PluginCategory::Publish)
        .count();

    let mut activate_tts: Option<ColliePluginManifest> = None;
    let mut activate_delogo: Option<ColliePluginManifest> = None;
    let mut open_export_for_publish = false;
    let mut do_refresh = false;
    let existing_project_mp4 = find_existing_project_mp4(state);
    let publish_busy = state.bg_task_running.is_some();

    egui::Window::new(tr(lang, TextKey::PluginsCenterTitle))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .default_size(Vec2::new(660.0, 540.0))
        .min_size(Vec2::new(560.0, 420.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;

            // Header bar: Category tabs + Import / Open Folder / Refresh
            ui.horizontal(|ui| {
                ui.selectable_value(
                    &mut state.plugins_filter_tab,
                    PluginFilterTab::All,
                    format!("{} ({total_count})", tr(lang, TextKey::PluginsTabAll)),
                );
                ui.selectable_value(
                    &mut state.plugins_filter_tab,
                    PluginFilterTab::Tts,
                    format!("{} ({tts_count})", tr(lang, TextKey::PluginsTabTts)),
                );
                ui.selectable_value(
                    &mut state.plugins_filter_tab,
                    PluginFilterTab::Delogo,
                    format!("{} ({delogo_count})", tr(lang, TextKey::PluginsTabDelogo)),
                );
                ui.selectable_value(
                    &mut state.plugins_filter_tab,
                    PluginFilterTab::Publish,
                    format!("{} ({publish_count})", tr(lang, TextKey::PluginsTabPublish)),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(lang, TextKey::ImportPluginBtn))
                                    .size(11.5)
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(theme::ACCENT),
                        )
                        .clicked()
                    {
                        actions.import_plugin_dialog = true;
                    }
                    if ui
                        .small_button(tr(lang, TextKey::PluginsOpenDirBtn))
                        .clicked()
                    {
                        actions.open_plugins_folder = true;
                    }
                    if ui
                        .small_button(tr(lang, TextKey::PluginsRefreshBtn))
                        .clicked()
                    {
                        do_refresh = true;
                    }
                });
            });

            ui.separator();

            // Filtered plugin list (SOTA custom plugins sorted first within each category)
            let mut filtered: Vec<&ColliePluginManifest> = plugins
                .iter()
                .filter(|p| match state.plugins_filter_tab {
                    PluginFilterTab::All => true,
                    PluginFilterTab::Tts => p.category == PluginCategory::Tts,
                    PluginFilterTab::Delogo => p.category == PluginCategory::Delogo,
                    PluginFilterTab::Publish => p.category == PluginCategory::Publish,
                })
                .collect();
            filtered.sort_by_key(|p| {
                let cat_rank = match p.category {
                    PluginCategory::Tts => 0u8,
                    PluginCategory::Delogo => 1u8,
                    PluginCategory::Publish => 2u8,
                    _ => 3u8,
                };
                let priority = match p.id.as_str() {
                    "qwen3_tts_mlx" => 0,
                    "kokoro_tts_mlx" => 1,
                    "chatterbox_mlx" => 2,
                    "cosyvoice_local" => 3,
                    "indextts2_local" => 4,
                    "fish_speech_local" => 5,
                    "edge_neural" => 6,
                    "aliyun_dashscope" => 7,
                    "gpu_delogo" => 0,
                    "gpu_blur" => 1,
                    "gpu_mosaic" => 2,
                    "local_ai_lama" => 3,
                    "aliyun_viapi" => 4,
                    "chrome_draft_publisher" => 0,
                    _ => 9,
                };
                (cat_rank, priority, p.id.clone())
            });

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(385.0)
                .show(ui, |ui| {
                    if filtered.is_empty() && state.plugins_filter_tab == PluginFilterTab::Publish {
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new(if lang == Lang::ZhCn {
                                "尚未安装分发发布插件。点击下方「安装/同步发布插件」，然后在 Chrome 的 chrome://extensions 页面加载扩展目录。"
                            } else {
                                "No publish plugin installed yet. Click 'Install/Sync Publish Plugin' below, then Load Unpacked in chrome://extensions."
                            })
                            .size(12.0)
                            .color(theme::TEXT_MUTED),
                        );
                    }
                    for p in filtered {
                        let ready = is_plugin_ready(p);
                        let title = if lang == Lang::ZhCn {
                            p.name_zh.as_deref().unwrap_or(p.name.as_str())
                        } else {
                            p.name.as_str()
                        };
                        let desc = if lang == Lang::ZhCn {
                            p.description_zh.as_deref().unwrap_or(p.description.as_str())
                        } else {
                            p.description.as_str()
                        };

                        egui::Frame::NONE
                            .fill(theme::BG_SURFACE)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());

                                // Row 1: Title + Status Badge + Primary Action Button
                                ui.horizontal(|ui| {
                                    let star = if p.transport.is_some()
                                        || p.id == "gpu_delogo"
                                        || p.id == "edge_neural"
                                    {
                                        "★ "
                                    } else {
                                        ""
                                    };
                                    ui.label(
                                        RichText::new(format!("{star}{title}"))
                                            .size(13.0)
                                            .strong()
                                            .color(theme::TEXT_PRIMARY),
                                    );

                                    let (badge_bg, badge_fg, badge_txt) = if ready {
                                        (
                                            BADGE_READY_BG,
                                            BADGE_READY_FG,
                                            tr(lang, TextKey::PluginStatusReady),
                                        )
                                    } else {
                                        (
                                            BADGE_PENDING_BG,
                                            BADGE_PENDING_FG,
                                            tr(lang, TextKey::PluginStatusSetup),
                                        )
                                    };
                                    paint_pill(ui, badge_txt, badge_bg, badge_fg);

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if p.category == PluginCategory::Publish {
                                            let launch_btn = egui::Button::new(
                                                RichText::new(tr(
                                                    lang,
                                                    TextKey::PluginLaunchPublishBtn,
                                                ))
                                                .size(11.5)
                                                .strong()
                                                .color(Color32::WHITE),
                                            )
                                            .fill(if ready {
                                                theme::ACCENT
                                            } else {
                                                theme::BG_ELEVATED
                                            })
                                            .stroke(Stroke::new(1.0, theme::BORDER));
                                            let hover_tip = match (&existing_project_mp4, lang) {
                                                (Some(mp4), Lang::ZhCn) => {
                                                    format!(
                                                        "直接对当前成片生成双封面并启动浏览器草稿发布：{}",
                                                        mp4.file_name()
                                                            .and_then(|s| s.to_str())
                                                            .unwrap_or("MP4")
                                                    )
                                                }
                                                (Some(mp4), Lang::En) => {
                                                    format!(
                                                        "Generate publish kit & launch browser drafts for {}",
                                                        mp4.file_name()
                                                            .and_then(|s| s.to_str())
                                                            .unwrap_or("MP4")
                                                    )
                                                }
                                                (None, Lang::ZhCn) => {
                                                    "当前工程尚未检测到已渲染的 MP4，点击将打开导出面板先导出成片"
                                                        .to_string()
                                                }
                                                (None, Lang::En) => {
                                                    "No rendered MP4 found in project folder yet — click to open Export"
                                                        .to_string()
                                                }
                                            };
                                            if ui
                                                .add_enabled(!publish_busy, launch_btn)
                                                .on_hover_text(hover_tip)
                                                .clicked()
                                            {
                                                if let Some(ref mp4) = existing_project_mp4 {
                                                    actions.publish_export_video = Some(mp4.clone());
                                                } else {
                                                    open_export_for_publish = true;
                                                }
                                            }
                                        }
                                        let btn_label = match p.category {
                                            PluginCategory::Tts => {
                                                tr(lang, TextKey::PluginUseTtsBtn)
                                            }
                                            PluginCategory::Delogo => {
                                                tr(lang, TextKey::PluginUseDelogoBtn)
                                            }
                                            PluginCategory::MediaSearch => "CLI",
                                            PluginCategory::AudioSeparate => "CLI",
                                            PluginCategory::MotionRender => "CLI",
                                            PluginCategory::Publish => {
                                                tr(lang, TextKey::PluginOpenExtensionDirBtn)
                                            }
                                        };
                                        let btn = egui::Button::new(
                                            RichText::new(btn_label)
                                                .size(11.5)
                                                .color(Color32::WHITE),
                                        )
                                        .fill(if ready && p.category != PluginCategory::Publish {
                                            theme::ACCENT
                                        } else {
                                            theme::BG_ELEVATED
                                        })
                                        .stroke(Stroke::new(1.0, theme::BORDER));
                                        if ui.add(btn).clicked() {
                                            match p.category {
                                                PluginCategory::Tts => {
                                                    activate_tts = Some(p.clone());
                                                }
                                                PluginCategory::Delogo => {
                                                    activate_delogo = Some(p.clone());
                                                }
                                                PluginCategory::MediaSearch
                                                | PluginCategory::AudioSeparate
                                                | PluginCategory::MotionRender => {}
                                                PluginCategory::Publish => {
                                                    actions.open_publish_extension_folder = true;
                                                }
                                            }
                                        }
                                    });
                                });

                                // Row 2: Capability & Runtime tags
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    let cat_txt = match p.category {
                                        PluginCategory::Tts => "TTS",
                                        PluginCategory::Delogo => "Delogo",
                                        PluginCategory::MediaSearch => "Media",
                                        PluginCategory::AudioSeparate => "Audio",
                                        PluginCategory::MotionRender => "Motion",
                                        PluginCategory::Publish => "Publish",
                                    };
                                    paint_pill(ui, cat_txt, TAG_BG, theme::TEXT_MUTED);
                                    paint_pill(
                                        ui,
                                        runtime_tag(lang, p),
                                        TAG_BG,
                                        theme::TEXT_PRIMARY,
                                    );
                                    if p.supports_instruct {
                                        paint_pill(
                                            ui,
                                            tr(lang, TextKey::PluginTagInstruct),
                                            TAG_ACCENT_BG,
                                            TAG_ACCENT_FG,
                                        );
                                    }
                                    if p.supports_voice_clone {
                                        paint_pill(
                                            ui,
                                            tr(lang, TextKey::PluginTagVoiceClone),
                                            TAG_ACCENT_BG,
                                            TAG_ACCENT_FG,
                                        );
                                    }
                                    if !p.voices.is_empty() {
                                        let v_lbl = if lang == Lang::ZhCn {
                                            format!("{} 款音色", p.voices.len())
                                        } else {
                                            format!("{} voices", p.voices.len())
                                        };
                                        paint_pill(ui, &v_lbl, TAG_BG, theme::TEXT_MUTED);
                                    }
                                    if p.requires_api_key {
                                        paint_pill(ui, "API Key", TAG_BG, BADGE_PENDING_FG);
                                    }
                                });

                                // Row 3: Description
                                if !desc.trim().is_empty() {
                                    ui.label(
                                        RichText::new(desc)
                                            .size(11.5)
                                            .color(theme::TEXT_MUTED),
                                    );
                                }
                            });
                        ui.add_space(4.0);
                    }
                });

            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::PluginsSyncPublishBtn))
                                .size(11.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_ELEVATED)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    actions.sync_publish_plugin = true;
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr(lang, TextKey::PluginsOpenPublishExtBtn))
                                .size(11.0)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .clicked()
                {
                    actions.open_publish_extension_folder = true;
                }
            });
            let dir_str = default_plugins_dir().display().to_string();
            if let Some(ref task_msg) = state.bg_task_running {
                ui.label(
                    RichText::new(task_msg)
                        .size(11.0)
                        .color(theme::TEXT_PRIMARY),
                );
            } else if let Some(ref pub_status) = state.export_publish_status {
                match pub_status {
                    Ok(msg) => {
                        ui.label(
                            RichText::new(msg)
                                .size(11.0)
                                .color(Color32::from_rgb(0x6C, 0xC0, 0x8B)),
                        );
                    }
                    Err(err) => {
                        ui.label(RichText::new(err).size(11.0).color(theme::ACCENT));
                    }
                }
            }
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{}: {dir_str}", tr(lang, TextKey::PluginsDirLabel)))
                        .size(10.5)
                        .color(theme::TEXT_MUTED),
                );
            });
        });

    if open_export_for_publish {
        state.plugins_modal_open = false;
        state.export_modal_open = true;
        state.status_message = Some(match lang {
            Lang::ZhCn => "当前工程暂无已渲染的 MP4，请先导出成片后再发布草稿".to_string(),
            Lang::En => "No rendered MP4 found yet — export the project first to publish drafts"
                .to_string(),
        });
    }
    if do_refresh {
        state.refresh_plugins();
    }

    if let Some(p) = activate_tts {
        select_tts_plugin(state, &p);
        state.open_tts_modal();
        open = false;
    }

    if let Some(p) = activate_delogo {
        apply_delogo_plugin_to_active_clip(state, &p, actions);
        open = false;
    }

    state.plugins_modal_open = open;
}

fn paint_pill(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    egui::Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).color(fg));
        });
}

fn select_tts_plugin(state: &mut EditorState, p: &ColliePluginManifest) {
    if p.transport.is_some() {
        state.tts_provider = TtsProvider::CustomPlugin;
        state.tts_plugin_id = p.id.clone();
        state.tts_voice = p
            .voices
            .first()
            .map(|v| v.id.clone())
            .unwrap_or_else(|| "auto".to_string());
        if let Some(ref inst) = p.default_instruct {
            state.tts_instruct = inst.clone();
        }
    } else {
        state.tts_plugin_id.clear();
        state.tts_provider = match p.id.as_str() {
            "edge_neural" => {
                state.tts_voice = "zh-CN-YunjianNeural".to_string();
                TtsProvider::EdgeNeural
            }
            "aliyun_dashscope" => {
                state.tts_voice = "longxiaochun".to_string();
                state.tts_cloud_model = "cosyvoice-v2".to_string();
                TtsProvider::AliyunDashScope
            }
            "local_neural" => {
                state.tts_voice = "auto".to_string();
                TtsProvider::LocalNeural
            }
            "openai_compat" => {
                state.tts_cloud_voice = "nova".to_string();
                state.tts_cloud_model = "tts-1".to_string();
                TtsProvider::OpenAiCompat
            }
            _ => {
                state.tts_voice = "auto".to_string();
                TtsProvider::LocalSystem
            }
        };
    }
}

/// Applies the chosen GPU Delogo mode to the currently selected (or playhead/first) visual clip
/// and opens the Right Inspector so the user can fine-tune the box immediately.
pub fn apply_delogo_plugin_to_active_clip(
    state: &mut EditorState,
    p: &ColliePluginManifest,
    actions: &mut UiActions,
) {
    let mode = match p.id.as_str() {
        "gpu_blur" => DelogoMode::SoftBlur,
        "gpu_mosaic" => DelogoMode::Mosaic,
        "gpu_delogo" => DelogoMode::EdgeInpaint,
        _ => {
            if p.transport.is_none() {
                actions.import_plugin_dialog = true;
                return;
            }
            DelogoMode::EdgeInpaint
        }
    };
    enable_delogo_on_best_visual_clip(state, mode);
}

/// Ensures a visual clip is selected, enables GPU Delogo with `mode`, and opens the Inspector.
pub fn enable_delogo_on_best_visual_clip(state: &mut EditorState, mode: DelogoMode) -> bool {
    let target_cid = {
        let proj = state.active_project();
        let selected_visual = state.selected_clips.iter().find(|id| {
            proj.clip(id)
                .is_some_and(|c| matches!(c.kind, ClipKind::Video | ClipKind::Image))
        });
        selected_visual.cloned().or_else(|| {
            let ph = state.playhead_us;
            proj.clips
                .iter()
                .find(|c| {
                    matches!(c.kind, ClipKind::Video | ClipKind::Image)
                        && c.start_us <= ph
                        && ph < c.end_us()
                })
                .or_else(|| {
                    proj.clips
                        .iter()
                        .find(|c| matches!(c.kind, ClipKind::Video | ClipKind::Image))
                })
                .map(|c| c.id.clone())
        })
    };

    let Some(cid) = target_cid else {
        state.status_message = Some(
            if state.lang == Lang::ZhCn {
                "请先将视频或图片添加到时间线，再启用区域去水印"
            } else {
                "Add a video or image clip to the timeline before enabling Delogo"
            }
            .to_string(),
        );
        return false;
    };

    state.select_clip(&cid, false, false);
    state.show_inspector = true;
    state.inspector_tab = crate::state::InspectorTab::Effects;
    state.commit_edit("Enable GPU Delogo", |p| {
        if let Some(c) = p.clip_mut(&cid) {
            let mut e = c.effects.unwrap_or_default();
            let mut r = e.delogo.unwrap_or_default();
            r.mode = mode;
            e.delogo = Some(r);
            c.effects = Some(e);
        }
    });
    state.status_message = Some(
        if state.lang == Lang::ZhCn {
            "已启用区域擦除。可在预览框选水印或字幕；当前引擎不会自动识别。"
        } else {
            "Region erase is on. Box a watermark or subtitle on the preview. This engine does not auto-detect."
        }
        .to_string(),
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_center_and_top_bar_render_cleanly_in_both_languages() {
        let ctx = egui::Context::default();
        for lang in [Lang::ZhCn, Lang::En] {
            let mut state = EditorState::new();
            state.lang = lang;
            state.open_plugins_modal();
            assert!(!state.installed_plugins.is_empty());

            let mut actions = UiActions::default();
            let mut anchors = crate::ui::magic_show::UiLayoutAnchors::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::TopBottomPanel::top("test_top").show(ctx, |ui| {
                    crate::ui::top_bar::show(ui, &mut state, &mut actions, &mut anchors);
                });
                show(ctx, &mut state, &mut actions);
            });
            assert!(state.plugins_modal_open);
        }
    }

    #[test]
    fn publish_tab_renders_publish_plugin_cleanly_in_both_languages() {
        let ctx = egui::Context::default();
        for lang in [Lang::ZhCn, Lang::En] {
            let mut state = EditorState::new();
            state.lang = lang;
            state.plugins_modal_open = true;
            state.plugins_filter_tab = PluginFilterTab::Publish;
            state.installed_plugins.push(ColliePluginManifest {
                id: "chrome_draft_publisher".to_string(),
                name: "Chrome Draft Publisher".to_string(),
                name_zh: Some("Chrome 草稿箱发布助手".to_string()),
                category: PluginCategory::Publish,
                version: "1.0.0".to_string(),
                runtime: PluginRuntime::LocalCli,
                description: "Opens creator studios and pre-fills drafts.".to_string(),
                description_zh: Some("打开创作者后台并自动预填草稿。".to_string()),
                requires_api_key: false,
                api_key_env: None,
                default_model: None,
                default_base_url: None,
                supports_instruct: false,
                default_instruct: None,
                supports_voice_clone: false,
                voices: Vec::new(),
                transport: None,
                available: true,
                source_path: None,
            });

            let mut actions = UiActions::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                show(ctx, &mut state, &mut actions);
            });
            assert!(state.plugins_modal_open);
            assert_eq!(state.plugins_filter_tab, PluginFilterTab::Publish);
        }
    }
}
