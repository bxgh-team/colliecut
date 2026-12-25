use egui::{Color32, CornerRadius, RichText, Stroke, Vec2};
use project_model::{
    ClipEffects, ClipKind, TextAnimation, Transition, TransitionKind, UserPresetKind,
};

use crate::i18n::Lang;
use crate::state::{EditorState, EffectsFilterTab};
use crate::theme;

fn transition_label(kind: TransitionKind, zh: bool) -> &'static str {
    match (kind, zh) {
        (TransitionKind::CrossDissolve, true) => "叠化",
        (TransitionKind::CrossDissolve, false) => "Dissolve",
        (TransitionKind::WhipPan, true) => "甩镜",
        (TransitionKind::WhipPan, false) => "Whip Pan",
        (TransitionKind::ZoomBlur, true) => "缩放模糊",
        (TransitionKind::ZoomBlur, false) => "Zoom Blur",
        (TransitionKind::FlashWhite, true) => "闪白",
        (TransitionKind::FlashWhite, false) => "Flash White",
        (TransitionKind::DipToBlack, true) => "淡黑",
        (TransitionKind::DipToBlack, false) => "Dip Black",
        (TransitionKind::SlideLeft, true) => "左滑推入",
        (TransitionKind::SlideLeft, false) => "Slide Left",
        (TransitionKind::SlideUp, true) => "上滑浮现",
        (TransitionKind::SlideUp, false) => "Slide Up",
        (TransitionKind::GlitchCut, true) => "故障切",
        (TransitionKind::GlitchCut, false) => "Glitch Cut",
        (TransitionKind::LightLeak, true) => "暖光过渡",
        (TransitionKind::LightLeak, false) => "Light Leak",
        (TransitionKind::CircleReveal, true) => "圆形展开",
        (TransitionKind::CircleReveal, false) => "Circle Iris",
    }
}

fn text_anim_label(anim: TextAnimation, zh: bool) -> &'static str {
    match (anim, zh) {
        (TextAnimation::None, true) => "无动效",
        (TextAnimation::None, false) => "None",
        (TextAnimation::FadeUp, true) => "上滑渐显",
        (TextAnimation::FadeUp, false) => "Fade Up",
        (TextAnimation::PopBounce, true) => "弹性弹出",
        (TextAnimation::PopBounce, false) => "Pop Bounce",
        (TextAnimation::SlideLeft, true) => "右侧滑入",
        (TextAnimation::SlideLeft, false) => "Slide Left",
        (TextAnimation::BlurReveal, true) => "柔焦浮现",
        (TextAnimation::BlurReveal, false) => "Blur Reveal",
        (TextAnimation::ZoomIn, true) => "缓慢推近",
        (TextAnimation::ZoomIn, false) => "Zoom Drift",
    }
}

struct LookPreset {
    zh: &'static str,
    en: &'static str,
    apply: fn(&mut ClipEffects),
}

const LOOK_PRESETS: &[LookPreset] = &[
    LookPreset {
        zh: "柔光溢彩",
        en: "Dream Bloom",
        apply: |fx| {
            fx.bloom = 0.55;
        },
    },
    LookPreset {
        zh: "暖色漏光",
        en: "Warm Leak",
        apply: |fx| {
            fx.light_leak = 0.55;
        },
    },
    LookPreset {
        zh: "镜头色散",
        en: "Chromatic",
        apply: |fx| {
            fx.chromatic_aberration = 0.45;
        },
    },
    LookPreset {
        zh: "手持微抖",
        en: "Handheld Shake",
        apply: |fx| {
            fx.camera_shake = 0.35;
        },
    },
    LookPreset {
        zh: "数字故障",
        en: "Digital Glitch",
        apply: |fx| {
            fx.glitch = 0.45;
        },
    },
    LookPreset {
        zh: "复古 VHS",
        en: "Retro VHS",
        apply: |fx| {
            fx.vhs = 0.55;
            fx.film_grain = fx.film_grain.max(0.28);
            fx.chromatic_aberration = fx.chromatic_aberration.max(0.20);
        },
    },
    LookPreset {
        zh: "电影暗角",
        en: "Cinema Vignette",
        apply: |fx| {
            fx.vignette = 0.48;
            fx.film_grain = fx.film_grain.max(0.22);
        },
    },
    LookPreset {
        zh: "柔焦梦境",
        en: "Soft Dream",
        apply: |fx| {
            fx.bloom = 0.48;
            fx.blur_radius = 0.22;
        },
    },
];

/// Renders the one-click GPU Effects, Transitions & Text Animation preset library in the left dock.
pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    let zh = state.lang == Lang::ZhCn;

    // Filter pills
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        let tabs = [
            (EffectsFilterTab::All, if zh { "全部" } else { "All" }),
            (
                EffectsFilterTab::Transitions,
                if zh { "转场" } else { "Trans" },
            ),
            (
                EffectsFilterTab::Atmosphere,
                if zh { "氛围" } else { "Look" },
            ),
            (
                EffectsFilterTab::TextAnim,
                if zh { "文字" } else { "Text" },
            ),
        ];
        for (tab, lbl) in tabs {
            let active = state.effects_filter_tab == tab;
            if ui
                .add(
                    egui::Button::new(RichText::new(lbl).size(10.5).color(if active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_MUTED
                    }))
                    .fill(if active {
                        theme::ACCENT
                    } else {
                        theme::BG_SURFACE
                    })
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(4)),
                )
                .clicked()
            {
                state.effects_filter_tab = tab;
            }
        }
    });

    ui.add_space(6.0);

    // Selected clip status hint
    let selected_ids: Vec<_> = state.selected_clips.iter().cloned().collect();
    let visual_ids: Vec<_> = selected_ids
        .iter()
        .filter(|id| {
            state
                .active_project()
                .clip(id)
                .is_some_and(|c| matches!(c.kind, ClipKind::Video | ClipKind::Image | ClipKind::Solid))
        })
        .cloned()
        .collect();
    let text_ids: Vec<_> = selected_ids
        .iter()
        .filter(|id| {
            state
                .active_project()
                .clip(id)
                .is_some_and(|c| c.kind == ClipKind::Text)
        })
        .cloned()
        .collect();

    let target_hint = if !visual_ids.is_empty() {
        if zh {
            format!("已选中 {} 个画面片段，点击下方预设直接套用", visual_ids.len())
        } else {
            format!("{} visual clip(s) selected — click any preset", visual_ids.len())
        }
    } else if !text_ids.is_empty() {
        if zh {
            format!("已选中 {} 条文字/字幕，点击下方文字动效套用", text_ids.len())
        } else {
            format!("{} text clip(s) selected — click any text animation", text_ids.len())
        }
    } else if zh {
        "提示：先在时间线点选片段，再点击下方预设一键套用".to_string()
    } else {
        "Tip: Select a clip on the timeline, then click a preset".to_string()
    };
    ui.label(RichText::new(target_hint).size(10.5).color(theme::TEXT_MUTED));
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_salt("effects_panel_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let filter = state.effects_filter_tab;
            let col_w = ((ui.available_width() - 6.0) * 0.5).max(76.0);

            // 0. Cross-project User Presets ("我的预设"): save & reuse tuned looks, effects, or subtitle styles
            if matches!(filter, EffectsFilterTab::All) {
                let preset_count = state.user_presets.len();
                let can_save = !visual_ids.is_empty()
                    || !text_ids.is_empty()
                    || state.active_project().captions.is_some();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if zh {
                            format!("★ 我的预设 ({preset_count})")
                        } else {
                            format!("★ My Presets ({preset_count})")
                        })
                        .size(11.5)
                        .strong()
                        .color(Color32::from_rgb(0xFF, 0xD2, 0x40)),
                    );
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let input_w = (ui.available_width() - 68.0).max(90.0);
                    let resp = ui.add_enabled(
                        can_save,
                        egui::TextEdit::singleline(&mut state.user_preset_name_draft)
                            .id_salt("user_preset_name_input")
                            .hint_text(if zh {
                                "把当前选中存为预设…"
                            } else {
                                "Name for new preset…"
                            })
                            .desired_width(input_w),
                    );
                    let submitted = can_save
                        && resp.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let save_clicked = ui
                        .add_enabled(
                            can_save,
                            egui::Button::new(
                                RichText::new(if zh { "+ 保存" } else { "+ Save" })
                                    .size(10.5)
                                    .strong()
                                    .color(if can_save {
                                        Color32::WHITE
                                    } else {
                                        theme::TEXT_MUTED
                                    }),
                            )
                            .fill(if can_save {
                                theme::ACCENT
                            } else {
                                theme::BG_SURFACE
                            })
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(58.0, 22.0)),
                        )
                        .on_hover_text(if zh {
                            "保存当前选中片段的调色/特效/变换/转场，或字幕样式，供以后工程一键复用"
                        } else {
                            "Save selected clip's grade/effects/transform or subtitle style for cross-project reuse"
                        })
                        .clicked();
                    if submitted || save_clicked {
                        let draft = state.user_preset_name_draft.clone();
                        match state.save_selected_as_user_preset(&draft) {
                            Ok(_) => state.user_preset_name_draft.clear(),
                            Err(msg) => state.set_status(msg),
                        }
                    }
                });

                if !state.user_presets.is_empty() {
                    ui.add_space(4.0);
                    let snapshot: Vec<(String, String, UserPresetKind)> = state
                        .user_presets
                        .iter()
                        .map(|p| (p.id.clone(), p.name.clone(), p.kind()))
                        .collect();
                    let mut to_apply: Option<String> = None;
                    let mut to_delete: Option<String> = None;

                    for (pid, pname, pkind) in snapshot {
                        let (badge, badge_col) = match (pkind, zh) {
                            (UserPresetKind::Visual, true) => {
                                ("画面", Color32::from_rgb(0x64, 0xB5, 0xF6))
                            }
                            (UserPresetKind::Visual, false) => {
                                ("FX", Color32::from_rgb(0x64, 0xB5, 0xF6))
                            }
                            (UserPresetKind::Text, true) => {
                                ("字幕", Color32::from_rgb(0x81, 0xC7, 0x84))
                            }
                            (UserPresetKind::Text, false) => {
                                ("Text", Color32::from_rgb(0x81, 0xC7, 0x84))
                            }
                            (UserPresetKind::Caption, true) => {
                                ("AI字幕", Color32::from_rgb(0xFF, 0xD2, 0x40))
                            }
                            (UserPresetKind::Caption, false) => {
                                ("Cap", Color32::from_rgb(0xFF, 0xD2, 0x40))
                            }
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let btn_w = (ui.available_width() - 26.0).max(80.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!("[{badge}] {pname}"))
                                            .size(11.0)
                                            .color(theme::TEXT_PRIMARY),
                                    )
                                    .fill(theme::BG_SURFACE)
                                    .stroke(Stroke::new(1.0, badge_col.linear_multiply(0.55)))
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(Vec2::new(btn_w, 24.0)),
                                )
                                .on_hover_text(if zh {
                                    "点击一键套用到当前选中片段"
                                } else {
                                    "Click to apply to selected clip(s)"
                                })
                                .clicked()
                            {
                                to_apply = Some(pid.clone());
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("×").size(11.0).color(theme::TEXT_MUTED),
                                    )
                                    .fill(theme::BG_SURFACE)
                                    .stroke(Stroke::new(1.0, theme::BORDER))
                                    .corner_radius(CornerRadius::same(4))
                                    .min_size(Vec2::new(20.0, 24.0)),
                                )
                                .on_hover_text(if zh { "删除该预设" } else { "Delete preset" })
                                .clicked()
                            {
                                to_delete = Some(pid);
                            }
                        });
                    }
                    if let Some(pid) = to_apply {
                        state.apply_user_preset(&pid);
                    }
                    if let Some(pid) = to_delete {
                        state.delete_user_preset(&pid);
                    }
                }
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
            }

            // 1. GPU Transitions (10 real-time WGSL transitions)
            if matches!(filter, EffectsFilterTab::All | EffectsFilterTab::Transitions) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if zh { "GPU 转场 (10)" } else { "GPU Transitions (10)" })
                            .size(11.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    if !visual_ids.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button(if zh { "清除" } else { "Clear" })
                                .clicked()
                            {
                                let ids = visual_ids.clone();
                                state.commit_edit("Clear Transition", |p| {
                                    for id in &ids {
                                        if let Some(c) = p.clip_mut(id) {
                                            c.transition_in = None;
                                        }
                                    }
                                });
                            }
                        });
                    }
                });
                ui.add_space(4.0);

                let active_tr = visual_ids.first().and_then(|id| {
                    state
                        .active_project()
                        .clip(id)
                        .and_then(|c| c.transition_in.map(|t| t.kind))
                });

                egui::Grid::new("fx_transitions_grid")
                    .num_columns(2)
                    .spacing(Vec2::new(6.0, 5.0))
                    .show(ui, |ui| {
                        for (i, &kind) in TransitionKind::ALL.iter().enumerate() {
                            let is_active = active_tr == Some(kind);
                            let lbl = transition_label(kind, zh);
                            if ui
                                .add_enabled(
                                    !visual_ids.is_empty(),
                                    egui::Button::new(RichText::new(lbl).size(11.0).color(
                                        if is_active {
                                            Color32::WHITE
                                        } else {
                                            theme::TEXT_PRIMARY
                                        },
                                    ))
                                    .min_size(Vec2::new(col_w, 26.0))
                                    .fill(if is_active {
                                        theme::ACCENT
                                    } else {
                                        theme::BG_SURFACE
                                    })
                                    .stroke(Stroke::new(1.0, theme::BORDER))
                                    .corner_radius(CornerRadius::same(5)),
                                )
                                .clicked()
                            {
                                let ids = visual_ids.clone();
                                state.commit_edit(format!("Apply Transition {lbl}"), |p| {
                                    for id in &ids {
                                        if let Some(c) = p.clip_mut(id) {
                                            let dur = c
                                                .transition_in
                                                .map(|t| t.duration_us)
                                                .unwrap_or(450_000);
                                            c.transition_in = Some(Transition {
                                                kind,
                                                duration_us: dur,
                                            });
                                        }
                                    }
                                });
                            }
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
                ui.add_space(10.0);
            }

            // 2. Creative Atmosphere / Look GPU FX (8 presets + live fine-tune sliders)
            if matches!(filter, EffectsFilterTab::All | EffectsFilterTab::Atmosphere) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if zh {
                            "画面氛围特效 (WGSL)"
                        } else {
                            "Atmosphere FX (WGSL)"
                        })
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                    );
                    if !visual_ids.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button(if zh { "重置" } else { "Reset" })
                                .clicked()
                            {
                                let ids = visual_ids.clone();
                                state.commit_edit("Reset Creative FX", |p| {
                                    for id in &ids {
                                        if let Some(c) = p.clip_mut(id)
                                            && let Some(ref mut fx) = c.effects
                                        {
                                            fx.bloom = 0.0;
                                            fx.chromatic_aberration = 0.0;
                                            fx.glitch = 0.0;
                                            fx.light_leak = 0.0;
                                            fx.camera_shake = 0.0;
                                            fx.vhs = 0.0;
                                            fx.vignette = 0.0;
                                            fx.film_grain = 0.0;
                                            fx.blur_radius = 0.0;
                                        }
                                    }
                                });
                            }
                        });
                    }
                });
                ui.add_space(4.0);

                egui::Grid::new("fx_looks_grid")
                    .num_columns(2)
                    .spacing(Vec2::new(6.0, 5.0))
                    .show(ui, |ui| {
                        for (i, preset) in LOOK_PRESETS.iter().enumerate() {
                            let lbl = if zh { preset.zh } else { preset.en };
                            if ui
                                .add_enabled(
                                    !visual_ids.is_empty(),
                                    egui::Button::new(
                                        RichText::new(lbl).size(11.0).color(theme::TEXT_PRIMARY),
                                    )
                                    .min_size(Vec2::new(col_w, 26.0))
                                    .fill(theme::BG_SURFACE)
                                    .stroke(Stroke::new(1.0, theme::BORDER))
                                    .corner_radius(CornerRadius::same(5)),
                                )
                                .clicked()
                            {
                                let ids = visual_ids.clone();
                                let apply_fn = preset.apply;
                                state.commit_edit(format!("Apply FX {lbl}"), |p| {
                                    for id in &ids {
                                        if let Some(c) = p.clip_mut(id) {
                                            let fx = c
                                                .effects
                                                .get_or_insert_with(ClipEffects::default);
                                            apply_fn(fx);
                                        }
                                    }
                                });
                            }
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });

                // Live intensity sliders for the primary selected visual clip
                if let Some(primary_id) = visual_ids.first().cloned() {
                    let cur_fx = state
                        .active_project()
                        .clip(&primary_id)
                        .and_then(|c| c.effects)
                        .unwrap_or_default();
                    let mut bloom = cur_fx.bloom;
                    let mut leak = cur_fx.light_leak;
                    let mut ca = cur_fx.chromatic_aberration;
                    let mut glitch = cur_fx.glitch;
                    let mut shake = cur_fx.camera_shake;
                    let mut vhs = cur_fx.vhs;

                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(theme::BG_SURFACE)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(6, 5))
                        .show(ui, |ui| {
                            let mut changed = false;
                            changed |= fx_slider(ui, if zh { "柔光" } else { "Bloom" }, &mut bloom);
                            changed |= fx_slider(ui, if zh { "漏光" } else { "Leak" }, &mut leak);
                            changed |= fx_slider(ui, if zh { "色散" } else { "Chroma" }, &mut ca);
                            changed |= fx_slider(ui, if zh { "故障" } else { "Glitch" }, &mut glitch);
                            changed |= fx_slider(ui, if zh { "微抖" } else { "Shake" }, &mut shake);
                            changed |= fx_slider(ui, "VHS", &mut vhs);

                            if changed {
                                let ids = visual_ids.clone();
                                state.commit_edit("Adjust Creative FX", |p| {
                                    for id in &ids {
                                        if let Some(c) = p.clip_mut(id) {
                                            let fx = c
                                                .effects
                                                .get_or_insert_with(ClipEffects::default);
                                            fx.bloom = bloom;
                                            fx.light_leak = leak;
                                            fx.chromatic_aberration = ca;
                                            fx.glitch = glitch;
                                            fx.camera_shake = shake;
                                            fx.vhs = vhs;
                                        }
                                    }
                                });
                            }
                        });
                }
                ui.add_space(10.0);
            }

            // 3. Native Text / Subtitle GPU Animations (6 presets + Apply to All Subtitles)
            if matches!(filter, EffectsFilterTab::All | EffectsFilterTab::TextAnim) {
                let all_text_count = state
                    .active_project()
                    .clips
                    .iter()
                    .filter(|c| c.kind == ClipKind::Text)
                    .count();
                ui.label(
                    RichText::new(if zh {
                        "原生文字/字幕动效 (6)"
                    } else {
                        "Text Animations (6)"
                    })
                    .size(11.5)
                    .strong()
                    .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(4.0);

                let active_anim = text_ids.first().and_then(|id| {
                    state
                        .active_project()
                        .clip(id)
                        .map(|c| c.text.animation)
                });
                let can_apply_text = !text_ids.is_empty() || all_text_count > 0;

                egui::Grid::new("fx_text_anim_grid")
                    .num_columns(2)
                    .spacing(Vec2::new(6.0, 5.0))
                    .show(ui, |ui| {
                        for (i, &anim) in TextAnimation::ALL.iter().enumerate() {
                            let is_active = active_anim == Some(anim);
                            let lbl = text_anim_label(anim, zh);
                            if ui
                                .add_enabled(
                                    can_apply_text,
                                    egui::Button::new(RichText::new(lbl).size(11.0).color(
                                        if is_active {
                                            Color32::WHITE
                                        } else {
                                            theme::TEXT_PRIMARY
                                        },
                                    ))
                                    .min_size(Vec2::new(col_w, 26.0))
                                    .fill(if is_active {
                                        theme::ACCENT
                                    } else {
                                        theme::BG_SURFACE
                                    })
                                    .stroke(Stroke::new(1.0, theme::BORDER))
                                    .corner_radius(CornerRadius::same(5)),
                                )
                                .on_hover_text(if text_ids.is_empty() {
                                    if zh {
                                        "未单独选中字幕时，点击将应用到时间线全部字幕"
                                    } else {
                                        "Applies to all subtitles when none is individually selected"
                                    }
                                } else if zh {
                                    "应用到当前选中的文字/字幕"
                                } else {
                                    "Apply to selected text clip(s)"
                                })
                                .clicked()
                            {
                                let ids = text_ids.clone();
                                state.commit_edit(format!("Apply Text Animation {lbl}"), |p| {
                                    if ids.is_empty() {
                                        for c in &mut p.clips {
                                            if c.kind == ClipKind::Text {
                                                c.text.animation = anim;
                                            }
                                        }
                                    } else {
                                        for id in &ids {
                                            if let Some(c) = p.clip_mut(id)
                                                && c.kind == ClipKind::Text
                                            {
                                                c.text.animation = anim;
                                            }
                                        }
                                    }
                                });
                            }
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
            }
        });
}

fn fx_slider(ui: &mut egui::Ui, label: &str, value: &mut f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized(
            [42.0, 16.0],
            egui::Label::new(RichText::new(label).size(10.0).color(theme::TEXT_MUTED)),
        );
        let resp = ui.add(
            egui::Slider::new(value, 0.0..=1.0)
                .show_value(false)
                .trailing_fill(true),
        );
        if resp.changed() {
            changed = true;
        }
        ui.label(
            RichText::new(format!("{:.0}%", *value * 100.0))
                .size(9.5)
                .monospace()
                .color(theme::TEXT_MUTED),
        );
    });
    changed
}
