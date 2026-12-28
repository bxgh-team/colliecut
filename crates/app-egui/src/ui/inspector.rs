use std::collections::HashSet;
use std::ops::RangeInclusive;

use audio_engine::{apply_dialogue_ducking, normalize_project_loudness};
use egui::{Align, Color32, CornerRadius, Layout, RichText, SliderClamping, Stroke, Vec2};
use gpu_compositor::{LookId, discover_system_fonts};
use media_engine::svg_templates::TemplateParamType;
use project_model::time::MICROS_PER_SEC;
use project_model::{
    AudioEnhance, AudioEqPreset, BlendMode, CaptionFix, CaptionPreset, CaptionStyle, ClipEffects,
    ClipId, ClipKeyframes, ClipKind, ClipTransform, ColorGrade, ColorPipeline, DelogoMode,
    DelogoRegion, EasingKind, FadeCurve, LogProfile, Project, Rgba, SpeedRamp, SpeedRampPreset,
    SubtitleStylePreset, SvgTemplateBinding, TextAnimation, TextBgBand, TextBgBandMode,
    TextLayoutMode, TextOrientation, TextSubLine, TrackId, Transition, TransitionKind, ZoomMode,
    ZoomMove, derive_caption_blocks, export_ass, export_srt,
};
use speech_engine::{AsrBackendKind, detect_asr_backend};

use crate::i18n::{Lang, TextKey, tr};
use crate::state::{EditorState, InspectorTab, LeftPanelTab, TemplateEditorDraft};
use crate::theme;
use crate::ui::{ApplyClipTemplateAction, UiActions};

const TEXT_COLOR_PRESETS: [(&str, Rgba); 5] = [
    ("White", Rgba::WHITE),
    ("Black", Rgba::new(0.07, 0.07, 0.08, 1.0)),
    ("Yellow", Rgba::new(0.95, 0.79, 0.30, 1.0)),
    ("Vermilion", Rgba::new(0.788, 0.169, 0.114, 1.0)),
    ("Sky", Rgba::new(0.34, 0.80, 0.95, 1.0)),
];

const SUB_COLOR_PRESETS: [(&str, Rgba); 4] = [
    ("Poster Green", Rgba::new(0.365, 0.498, 0.404, 1.0)),
    ("White", Rgba::WHITE),
    ("Cream", Rgba::new(0.92, 0.90, 0.84, 0.94)),
    ("Ink", Rgba::new(0.239, 0.188, 0.141, 1.0)),
];

const BAND_COLOR_PRESETS: [(&str, Rgba); 3] = [
    ("Poster Paper", Rgba::new(0.925, 0.894, 0.820, 1.0)),
    ("Warm Cream", Rgba::new(0.980, 0.965, 0.933, 1.0)),
    ("Dark Scrim", Rgba::new(0.08, 0.08, 0.10, 0.85)),
];

fn subtitle_preset_label(preset: SubtitleStylePreset, zh: bool) -> &'static str {
    match (preset, zh) {
        (SubtitleStylePreset::DefaultPlain, true) => "默认纯文字",
        (SubtitleStylePreset::DefaultPlain, false) => "Default Plain",
        (SubtitleStylePreset::RetroPoster1964, true) => "1964 复古海报（刀隶体+拼音）",
        (SubtitleStylePreset::RetroPoster1964, false) => "1964 Retro Poster (Pinyin)",
        (SubtitleStylePreset::BilingualCinema, true) => "双语电影字幕",
        (SubtitleStylePreset::BilingualCinema, false) => "Bilingual Cinema",
        (SubtitleStylePreset::EditorialMinimal, true) => "绘本平印宋体",
        (SubtitleStylePreset::EditorialMinimal, false) => "Editorial Minimal",
    }
}

/// Widget interaction snapshot fed to [`apply_coalesced_edit`] so every continuous Inspector
/// drag coalesces into exactly 1 Undo step upon release.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoalescedEvent {
    pub drag_started: bool,
    pub changed: bool,
    pub dragged: bool,
    pub has_focus: bool,
    pub drag_stopped: bool,
    pub lost_focus: bool,
}

impl CoalescedEvent {
    pub fn from_response(resp: &egui::Response) -> Self {
        Self {
            drag_started: resp.drag_started(),
            changed: resp.changed(),
            dragged: resp.dragged(),
            has_focus: resp.has_focus(),
            drag_stopped: resp.drag_stopped(),
            lost_focus: resp.lost_focus(),
        }
    }
}

/// Applies a coalesced slider/control edit to `state`, updating live preview during drags and
/// committing a single Undo step on drag stop or discrete edit.
pub fn apply_coalesced_edit(
    state: &mut EditorState,
    event: CoalescedEvent,
    undo_label: &str,
    apply: impl FnOnce(&mut Project),
) {
    apply_coalesced_edit_mode(state, event, undo_label, false, apply);
}

/// Applies a coalesced edit either incrementally or recomputed from the drag baseline on every
/// drag frame (ideal for retiming operations like Speed to prevent cumulative quantization drift).
pub fn apply_coalesced_edit_mode(
    state: &mut EditorState,
    event: CoalescedEvent,
    undo_label: &str,
    from_baseline: bool,
    apply: impl FnOnce(&mut Project),
) {
    apply_coalesced_edit_for(state, undo_label, event, undo_label, from_baseline, apply);
}

/// Applies a coalesced edit isolated to `owner` so a delayed `lost_focus` from a previous widget
/// cannot prematurely finish a newly started drag on another widget.
pub fn apply_coalesced_edit_for(
    state: &mut EditorState,
    owner: &str,
    event: CoalescedEvent,
    undo_label: &str,
    from_baseline: bool,
    apply: impl FnOnce(&mut Project),
) {
    if event.drag_started {
        state.begin_drag_edit_for(owner);
    }
    let owned_drag = state.is_dragging_edit() && state.drag_owner() == Some(owner);
    if event.changed {
        if event.dragged || event.has_focus || owned_drag {
            if from_baseline {
                state.update_drag_edit_from_baseline_for(owner, apply);
            } else {
                state.update_drag_edit_for(owner, apply);
            }
        } else {
            state.commit_edit(undo_label, apply);
        }
    }
    if event.drag_stopped || (event.lost_focus && state.drag_owner() == Some(owner)) {
        state.finish_drag_edit_for(owner, undo_label);
    }
}

/// Resolves the primary clip ID to inspect: returns `Some` for a single selected clip or a linked
/// Video+Audio pair (preferring the visual clip), and `None` for empty or multi-clip selections.
pub fn inspected_clip_id(state: &EditorState) -> Option<ClipId> {
    let project = state.active_project();
    let existing: Vec<&project_model::Clip> = state
        .selected_clips
        .iter()
        .filter_map(|id| project.clip(id))
        .collect();

    match existing.as_slice() {
        [single] => Some(single.id.clone()),
        [a, b] => {
            if a.link_id.is_some() && a.link_id == b.link_id {
                if a.kind != ClipKind::Audio {
                    Some(a.id.clone())
                } else {
                    Some(b.id.clone())
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Finds a linked `ClipKind::Audio` partner clip ID for `clip_id`, if any.
fn linked_audio_clip_id(project: &Project, clip_id: &ClipId) -> Option<ClipId> {
    let clip = project.clip(clip_id)?;
    if clip.kind == ClipKind::Audio {
        return Some(clip.id.clone());
    }
    let link = clip.link_id.as_ref()?;
    project
        .clips
        .iter()
        .find(|c| c.kind == ClipKind::Audio && c.link_id.as_ref() == Some(link))
        .map(|c| c.id.clone())
}

/// Formats the short track badge label (`T1`, `V1`, `A1`, ...) for `track_id`.
pub fn track_badge_label(project: &Project, track_id: &TrackId) -> String {
    if let Some(idx) = project.text_tracks.iter().position(|t| &t.id == track_id) {
        return format!("T{}", idx + 1);
    }
    if let Some(idx) = project.video_tracks.iter().position(|t| &t.id == track_id) {
        return format!("V{}", idx + 1);
    }
    if let Some(idx) = project.audio_tracks.iter().position(|t| &t.id == track_id) {
        return format!("A{}", idx + 1);
    }
    "?".to_string()
}

/// Renders the right collapsible Inspector panel. Caller should only mount the side panel when
/// `state.show_inspector && inspected_clip_id(state).is_some()`.
pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    let mut ignored = UiActions::default();
    show_with_actions(ui, state, &mut ignored);
}

/// Returns `true` when the right Inspector panel has content to show (either a single clip /
/// linked pair OR a multi-clip segment selection for group speed & batch controls).
pub fn has_inspector_content(state: &EditorState) -> bool {
    if inspected_clip_id(state).is_some() {
        return true;
    }
    let project = state.active_project();
    state
        .selected_clips
        .iter()
        .filter(|id| project.clip(id).is_some())
        .count()
        >= 2
}

/// Renders the right collapsible Inspector panel and emits deferred [`UiActions`] (such as ASR
/// transcription, SRT import, or Whisper model download).
pub fn show_with_actions(ui: &mut egui::Ui, state: &mut EditorState, actions: &mut UiActions) {
    let Some(clip_id) = inspected_clip_id(state) else {
        state.template_editor_draft = None;
        if has_inspector_content(state) {
            render_multi_selection_inspector(ui, state, actions);
        }
        return;
    };
    let lang = state.lang;

    let (clip, clip_name, track_badge, fps, audio_clip_id, audio_gain_db) = {
        let project = state.active_project();
        let Some(c) = project.clip(&clip_id) else {
            return;
        };
        let audio_id = linked_audio_clip_id(project, &clip_id);
        let gain_db = audio_id
            .as_ref()
            .and_then(|aid| project.clip(aid))
            .map(|ac| ac.gain_db)
            .unwrap_or(c.gain_db);
        (
            c.clone(),
            project.clip_name(c),
            track_badge_label(project, &c.track_id),
            project.fps,
            audio_id,
            gain_db,
        )
    };

    // Header: clip name, track badge, start-end timecode, close button
    ui.horizontal(|ui| {
        egui::Frame::new()
            .fill(match clip.kind {
                ClipKind::Audio => theme::CLIP_AUDIO,
                ClipKind::Text => theme::CLIP_TEXT,
                ClipKind::Solid => theme::CLIP_SOLID,
                ClipKind::Video | ClipKind::Image => theme::CLIP_VIDEO,
            })
            .corner_radius(CornerRadius::same(3))
            .inner_margin(egui::Margin::symmetric(5, 2))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(&track_badge)
                        .monospace()
                        .strong()
                        .size(11.0)
                        .color(theme::TEXT_PRIMARY),
                );
            });

        let name_w = (ui.available_width() - 28.0).max(60.0);
        ui.add_sized(
            Vec2::new(name_w, 20.0),
            egui::Label::new(
                RichText::new(&clip_name)
                    .strong()
                    .size(12.5)
                    .color(theme::TEXT_PRIMARY),
            )
            .truncate(),
        );

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("×").size(13.0).color(theme::TEXT_MUTED))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .min_size(Vec2::new(22.0, 22.0)),
                )
                .on_hover_text(tr(lang, TextKey::CloseInspector))
                .clicked()
            {
                state.show_inspector = false;
            }
        });
    });

    let start_tc = EditorState::format_timecode(clip.start_us, fps);
    let end_tc = EditorState::format_timecode(clip.end_us(), fps);
    ui.label(
        RichText::new(format!("{start_tc} – {end_tc}"))
            .monospace()
            .size(11.0)
            .color(theme::TEXT_MUTED),
    );
    ui.add_space(4.0);

    let is_visual_tabbed = matches!(clip.kind, ClipKind::Video | ClipKind::Image);
    if is_visual_tabbed {
        let zh = lang == Lang::ZhCn;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let tabs = [
                (InspectorTab::Basic, if zh { "基础/裁剪" } else { "Basic" }),
                (InspectorTab::Color, if zh { "调色" } else { "Color" }),
                (InspectorTab::Audio, if zh { "音频" } else { "Audio" }),
                (InspectorTab::Effects, if zh { "特效" } else { "FX" }),
            ];
            let tab_w = ((ui.available_width() - 9.0) / 4.0).max(46.0);
            for (tab, lbl) in tabs {
                let active = state.inspector_tab == tab;
                if ui
                    .add(
                        egui::Button::new(RichText::new(lbl).size(10.5).color(if active {
                            Color32::WHITE
                        } else {
                            theme::TEXT_MUTED
                        }))
                        .min_size(Vec2::new(tab_w, 22.0))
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
                    state.inspector_tab = tab;
                }
            }
        });
        ui.add_space(4.0);
    }
    ui.separator();

    let active_tab = state.inspector_tab;
    let clip_asset_aspect = clip
        .asset_id
        .as_ref()
        .and_then(|aid| state.active_project().asset(aid))
        .map(|a| (a.width.max(1) as f32) / (a.height.max(1) as f32))
        .unwrap_or(16.0 / 9.0);

    egui::ScrollArea::vertical()
        .id_salt("inspector_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;

            // 0. Parametric SVG Template in-place editor (Basic tab for visual clips)
            if let Some(ref binding) = clip.svg_template {
                if !is_visual_tabbed || active_tab == InspectorTab::Basic {
                    let reset_draft = section_header(
                        ui,
                        tr(lang, TextKey::SectionSvgTemplate),
                        Some(tr(lang, TextKey::TemplateResetDraftBtn)),
                    );
                    render_svg_template_section(
                        ui,
                        state,
                        &clip_id,
                        binding,
                        reset_draft,
                        lang,
                        actions,
                    );
                    ui.separator();
                }
            } else {
                state.template_editor_draft = None;
            }

            // 1. Transform & Non-Destructive 4-Edge Crop (Basic tab for Video/Image; always for Solid)
            if clip.kind.is_transformable()
                && (!is_visual_tabbed || active_tab == InspectorTab::Basic)
            {
                let reset_transform = section_header(
                    ui,
                    tr(lang, TextKey::SectionTransform),
                    Some(tr(lang, TextKey::Reset)),
                );
                if reset_transform {
                    let cid = clip_id.clone();
                    state.commit_edit("Reset Transform", |p| {
                        if let Some(c) = p.clip_mut(&cid) {
                            c.transform = None;
                        }
                    });
                }
                render_transform_section(
                    ui,
                    state,
                    &clip_id,
                    clip.transform.unwrap_or_default(),
                    lang,
                );
                ui.separator();

                if is_visual_tabbed {
                    let zh = lang == Lang::ZhCn;
                    let reset_crop = section_header(
                        ui,
                        if zh { "画面裁剪 (Crop)" } else { "Crop" },
                        Some(tr(lang, TextKey::Reset)),
                    );
                    if reset_crop {
                        let cid = clip_id.clone();
                        state.commit_edit("Reset Crop", |p| {
                            if let Some(c) = p.clip_mut(&cid) {
                                let mut fx = c.effects.unwrap_or_default();
                                fx.crop_left = 0.0;
                                fx.crop_right = 0.0;
                                fx.crop_top = 0.0;
                                fx.crop_bottom = 0.0;
                                c.effects = if fx.is_identity() { None } else { Some(fx) };
                            }
                        });
                    }
                    render_crop_section(
                        ui,
                        state,
                        &clip_id,
                        clip.effects.unwrap_or_default(),
                        clip_asset_aspect,
                        lang,
                    );
                    ui.separator();
                }
            }

            // 2. Color Grading & LUTs (Color tab for Video/Image)
            if is_visual_tabbed && active_tab == InspectorTab::Color {
                let reset_color = section_header(
                    ui,
                    tr(lang, TextKey::SectionColor),
                    Some(tr(lang, TextKey::Reset)),
                );
                if reset_color {
                    let cid = clip_id.clone();
                    state.commit_edit("Reset Color", |p| {
                        if let Some(c) = p.clip_mut(&cid) {
                            c.grade = None;
                            c.color_pipeline = None;
                        }
                    });
                }
                render_color_section(
                    ui,
                    state,
                    &clip_id,
                    clip.grade.clone().unwrap_or_default(),
                    clip.color_pipeline.clone().unwrap_or_default(),
                    lang,
                );
                ui.separator();
            }

            // 3. Playback Speed, Gain, Vocal Separation & Captions (Audio tab for Video/Image; always for Audio)
            if (is_visual_tabbed && active_tab == InspectorTab::Audio)
                || clip.kind == ClipKind::Audio
            {
                section_header(ui, tr(lang, TextKey::SectionPlayback), None);
                render_playback_section(
                    ui,
                    state,
                    &clip_id,
                    clip.clamped_speed(),
                    audio_clip_id.as_ref(),
                    audio_gain_db,
                    lang,
                    actions,
                );
                if let Some(ref aid) = audio_clip_id {
                    ui.separator();
                    let enhance = state
                        .active_project()
                        .clip(aid)
                        .map(|c| c.audio_enhance)
                        .unwrap_or_default();
                    let reset_eq = section_header(
                        ui,
                        tr(lang, TextKey::SectionVoiceEq),
                        Some(tr(lang, TextKey::Reset)),
                    );
                    if reset_eq {
                        let aid_reset = aid.clone();
                        state.commit_edit("Reset Voice & EQ", |p| {
                            if let Some(c) = p.clip_mut(&aid_reset) {
                                c.audio_enhance = AudioEnhance::default();
                            }
                        });
                    }
                    render_voice_eq_section(ui, state, aid, enhance, lang);
                }
                if matches!(clip.kind, ClipKind::Video | ClipKind::Audio) {
                    ui.separator();
                    section_header(ui, tr(lang, TextKey::SectionCaptions), None);
                    render_captions_section(ui, state, &clip_id, clip.captioned, lang, actions);
                }
                ui.separator();
            }

            // 4. GPU Effects, Chroma Key & Delogo (FX tab for Video/Image)
            if is_visual_tabbed && active_tab == InspectorTab::Effects {
                let reset_fx = section_header(
                    ui,
                    tr(lang, TextKey::SectionEffects),
                    Some(tr(lang, TextKey::Reset)),
                );
                if reset_fx {
                    let cid = clip_id.clone();
                    state.commit_edit("Reset GPU Effects", |p| {
                        if let Some(c) = p.clip_mut(&cid)
                            && let Some(mut fx) = c.effects
                        {
                            let (cl, cr, ct, cb, bm) = (
                                fx.crop_left,
                                fx.crop_right,
                                fx.crop_top,
                                fx.crop_bottom,
                                fx.blend_mode,
                            );
                            fx = ClipEffects {
                                crop_left: cl,
                                crop_right: cr,
                                crop_top: ct,
                                crop_bottom: cb,
                                blend_mode: bm,
                                ..ClipEffects::default()
                            };
                            c.effects = if fx.is_identity() { None } else { Some(fx) };
                        }
                    });
                }
                render_effects_section(
                    ui,
                    state,
                    &clip_id,
                    clip.effects.unwrap_or_default(),
                    lang,
                    actions,
                );
                ui.separator();
            }

            // Solid fill color (Solid clips)
            if clip.kind == ClipKind::Solid {
                section_header(ui, tr(lang, TextKey::SolidColor), None);
                render_solid_color_section(ui, state, &clip_id, clip.color);
                ui.separator();
            }

            // Text (Text clips) — Single Source of Truth for Text & Subtitle styling
            if clip.kind == ClipKind::Text {
                section_header(ui, tr(lang, TextKey::SectionText), None);
                render_text_section(
                    ui,
                    state,
                    &clip_id,
                    &clip.track_id,
                    &track_badge,
                    &clip.text,
                    lang,
                    actions,
                );
                let current_blend = clip
                    .effects
                    .map(|e| e.blend_mode)
                    .unwrap_or(BlendMode::Normal);
                render_blend_mode_row(ui, state, &clip_id, current_blend, lang);
                ui.separator();
            }

            // Fades & Transitions (Basic tab for Video/Image; always for Text/Audio/Solid)
            if !is_visual_tabbed || active_tab == InspectorTab::Basic {
                section_header(ui, tr(lang, TextKey::SectionFadeTransition), None);
                render_fade_transition_section(ui, state, &clip_id, &clip, lang);
            }

            // Review Pins (FX tab or non-tabbed clips; also always reachable from Monitor toolbar)
            if !is_visual_tabbed || active_tab == InspectorTab::Effects {
                ui.separator();
                section_header(ui, tr(lang, TextKey::SectionReviewPins), None);
                render_review_pins_section(ui, state, lang);
            }
        });
}

fn render_crop_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    fx: ClipEffects,
    src_aspect: f32,
    lang: Lang,
) {
    let zh = lang == Lang::ZhCn;
    ui.label(
        RichText::new(if zh {
            "提示：也可直接在预览画布上拖拽四条白边实时裁剪，四角等比缩放"
        } else {
            "Tip: Drag the 4 white edge bars on the canvas to crop directly"
        })
        .size(10.0)
        .color(theme::TEXT_MUTED),
    );

    // Quick aspect-ratio symmetric crop buttons
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for (lbl, target_aspect) in [
            ("16:9", 16.0_f32 / 9.0),
            ("3:4", 3.0_f32 / 4.0),
            ("1:1", 1.0_f32),
            ("9:16", 9.0_f32 / 16.0),
        ] {
            if ui.small_button(lbl).clicked() {
                let (cl, cr, ct, cb) = if src_aspect > target_aspect {
                    let keep_w = (target_aspect / src_aspect).clamp(0.05, 1.0);
                    let m = ((1.0 - keep_w) * 0.5).clamp(0.0, 0.47);
                    (m, m, 0.0, 0.0)
                } else {
                    let keep_h = (src_aspect / target_aspect).clamp(0.05, 1.0);
                    let m = ((1.0 - keep_h) * 0.5).clamp(0.0, 0.47);
                    (0.0, 0.0, m, m)
                };
                let cid = clip_id.clone();
                state.commit_edit(format!("Crop {lbl}"), |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut next = c.effects.unwrap_or_default();
                        next.crop_left = cl;
                        next.crop_right = cr;
                        next.crop_top = ct;
                        next.crop_bottom = cb;
                        c.effects = if next.is_identity() { None } else { Some(next) };
                    }
                });
            }
        }
    });

    let rows: [(&str, &str, f32, f32); 4] = [
        ("crop_left", if zh { "左裁剪" } else { "Left" }, fx.crop_left, (0.96 - fx.crop_right).max(0.0)),
        ("crop_right", if zh { "右裁剪" } else { "Right" }, fx.crop_right, (0.96 - fx.crop_left).max(0.0)),
        ("crop_top", if zh { "上裁剪" } else { "Top" }, fx.crop_top, (0.96 - fx.crop_bottom).max(0.0)),
        ("crop_bottom", if zh { "下裁剪" } else { "Bottom" }, fx.crop_bottom, (0.96 - fx.crop_top).max(0.0)),
    ];
    for (key, lbl, cur, max_v) in rows {
        let mut pct = (cur * 100.0).clamp(0.0, max_v * 100.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(lbl).size(11.0).color(theme::TEXT_MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let resp = ui.add(
                    egui::Slider::new(&mut pct, 0.0..=(max_v * 100.0).max(1.0))
                        .suffix("%")
                        .max_decimals(1),
                );
                if resp.drag_started() {
                    state.begin_drag_edit_for(key);
                }
                if resp.changed() {
                    let norm = (pct / 100.0).clamp(0.0, max_v);
                    let cid = clip_id.clone();
                    let apply = move |p: &mut Project| {
                        if let Some(c) = p.clip_mut(&cid) {
                            let mut next = c.effects.unwrap_or_default();
                            match key {
                                "crop_left" => next.crop_left = norm,
                                "crop_right" => next.crop_right = norm,
                                "crop_top" => next.crop_top = norm,
                                _ => next.crop_bottom = norm,
                            }
                            c.effects = if next.is_identity() { None } else { Some(next) };
                        }
                    };
                    if resp.dragged() {
                        state.update_drag_edit(apply);
                    } else {
                        state.commit_edit("Crop Clip", apply);
                    }
                }
                if resp.drag_stopped() {
                    state.finish_drag_edit("Crop Clip");
                }
            });
        });
    }
}

fn render_svg_template_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    binding: &SvgTemplateBinding,
    reset_draft: bool,
    lang: Lang,
    actions: &mut UiActions,
) {
    let sig = TemplateEditorDraft::signature_for(binding);
    let needs_sync = reset_draft
        || state
            .template_editor_draft
            .as_ref()
            .is_none_or(|d| d.clip_id != *clip_id || d.binding_signature != sig);
    if needs_sync {
        let project_dir = state.project_dir().map(std::path::Path::to_path_buf);
        state.template_editor_draft = Some(TemplateEditorDraft::from_binding(
            clip_id.clone(),
            binding,
            project_dir.as_deref(),
        ));
    }

    let Some(draft) = state.template_editor_draft.as_mut() else {
        return;
    };

    let template_display = draft
        .descriptor
        .as_ref()
        .map(|d| {
            if lang == Lang::ZhCn {
                d.name_zh.as_deref().unwrap_or(&d.name)
            } else {
                d.name.as_str()
            }
        })
        .unwrap_or(draft.template.as_str())
        .to_string();

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::TemplateNameLabel))
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        ui.label(
            RichText::new(&template_display)
                .strong()
                .size(11.5)
                .color(theme::TEXT_PRIMARY),
        );
        ui.label(
            RichText::new(format!("({})", draft.template))
                .monospace()
                .size(10.0)
                .color(theme::TEXT_MUTED),
        );
    });

    let template_id = draft.template.clone();
    match template_id.as_str() {
        "cinema_frame" => {
            let mut chosen_preset = draft.preset.clone();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::TemplatePresetLabel))
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                );
                egui::ComboBox::from_id_salt(("svg_tpl_preset", clip_id.as_str()))
                    .width(150.0)
                    .selected_text(chosen_preset.as_str())
                    .show_ui(ui, |ui| {
                        for preset in ["cream", "dark", "minimal"] {
                            ui.selectable_value(&mut chosen_preset, preset.to_string(), preset);
                        }
                    });
            });
            if chosen_preset != draft.preset {
                draft.apply_preset_selection(&chosen_preset);
            }

            render_theme_selector(ui, draft, clip_id, lang);
            render_singleline_param(ui, draft, clip_id, "eyebrow", tr(lang, TextKey::TemplateEyebrowLabel));
            render_singleline_param(ui, draft, clip_id, "title", tr(lang, TextKey::TemplateTitleLabel));
            render_singleline_param(
                ui,
                draft,
                clip_id,
                "subtitle",
                tr(lang, TextKey::TemplateSubtitleLabel),
            );
            render_singleline_param(ui, draft, clip_id, "motto", tr(lang, TextKey::TemplateMottoLabel));
            render_singleline_param(ui, draft, clip_id, "seal_text", tr(lang, TextKey::TemplateSealLabel));
            render_bool_param(ui, draft, "sparkles", tr(lang, TextKey::TemplateSparklesToggle));
        }
        "story_card" => {
            let mut chosen_preset = draft.preset.clone();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::TemplatePresetLabel))
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                );
                egui::ComboBox::from_id_salt(("svg_tpl_preset", clip_id.as_str()))
                    .width(150.0)
                    .selected_text(chosen_preset.as_str())
                    .show_ui(ui, |ui| {
                        for preset in ["paper_prologue", "cinema_scrim"] {
                            ui.selectable_value(&mut chosen_preset, preset.to_string(), preset);
                        }
                    });
            });
            if chosen_preset != draft.preset {
                draft.apply_preset_selection(&chosen_preset);
            }

            render_theme_selector(ui, draft, clip_id, lang);
            render_singleline_param(ui, draft, clip_id, "eyebrow", tr(lang, TextKey::TemplateEyebrowLabel));
            render_multiline_param(ui, draft, clip_id, "lines", tr(lang, TextKey::TemplateLinesLabel));
            render_singleline_param(ui, draft, clip_id, "seal_text", tr(lang, TextKey::TemplateSealLabel));
            render_singleline_param(ui, draft, clip_id, "motto", tr(lang, TextKey::TemplateMottoLabel));
            if draft.preset == "cinema_scrim" {
                let val = draft
                    .number_fields
                    .entry("scrim_opacity".to_string())
                    .or_insert(0.58);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, TextKey::TemplateScrimOpacityLabel))
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                    if ui
                        .add(
                            egui::Slider::new(val, 0.0..=1.0)
                                .step_by(0.02)
                                .max_decimals(2),
                        )
                        .changed()
                    {
                        draft.dirty = true;
                    }
                });
            } else {
                render_bool_param(ui, draft, "sparkles", tr(lang, TextKey::TemplateSparklesToggle));
            }
        }
        _ => {
            if let Some(desc) = draft.descriptor.clone() {
                if !desc.presets.is_empty() {
                    let mut chosen_preset = draft.preset.clone();
                    let selected_lbl = if chosen_preset.is_empty() {
                        tr(lang, TextKey::TemplateCustomPresetNone).to_string()
                    } else {
                        chosen_preset.clone()
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(lang, TextKey::TemplatePresetLabel))
                                .size(11.0)
                                .color(theme::TEXT_MUTED),
                        );
                        egui::ComboBox::from_id_salt(("svg_tpl_ext_preset", clip_id.as_str()))
                            .width(150.0)
                            .selected_text(selected_lbl)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut chosen_preset,
                                    String::new(),
                                    tr(lang, TextKey::TemplateCustomPresetNone),
                                );
                                for preset_name in desc.presets.keys() {
                                    ui.selectable_value(
                                        &mut chosen_preset,
                                        preset_name.clone(),
                                        preset_name,
                                    );
                                }
                            });
                    });
                    if chosen_preset != draft.preset {
                        draft.apply_preset_selection(&chosen_preset);
                    }
                }

                for spec in &desc.params {
                    let lbl = if spec.label.trim().is_empty() {
                        spec.name.as_str()
                    } else {
                        spec.label.as_str()
                    };
                    match spec.kind {
                        TemplateParamType::String => {
                            render_singleline_param(ui, draft, clip_id, &spec.name, lbl);
                        }
                        TemplateParamType::Color => {
                            render_color_param(ui, draft, clip_id, &spec.name, lbl);
                        }
                        TemplateParamType::Multiline => {
                            render_multiline_param(ui, draft, clip_id, &spec.name, lbl);
                        }
                        TemplateParamType::Bool => {
                            render_bool_param(ui, draft, &spec.name, lbl);
                        }
                        TemplateParamType::Number => {
                            let val = draft.number_fields.entry(spec.name.clone()).or_insert(0.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(lbl).size(11.0).color(theme::TEXT_MUTED),
                                );
                                if ui.add(egui::DragValue::new(val).speed(0.05)).changed() {
                                    draft.dirty = true;
                                }
                            });
                        }
                    }
                }
            } else {
                let str_keys: Vec<String> = draft.string_fields.keys().cloned().collect();
                for k in str_keys {
                    render_singleline_param(ui, draft, clip_id, &k, &k);
                }
                let bool_keys: Vec<String> = draft.bool_fields.keys().cloned().collect();
                for k in bool_keys {
                    render_bool_param(ui, draft, &k, &k);
                }
                let num_keys: Vec<String> = draft.number_fields.keys().cloned().collect();
                for k in num_keys {
                    let val = draft.number_fields.entry(k.clone()).or_insert(0.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&k).size(11.0).color(theme::TEXT_MUTED));
                        if ui.add(egui::DragValue::new(val).speed(0.05)).changed() {
                            draft.dirty = true;
                        }
                    });
                }
            }
        }
    }

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let apply_btn = egui::Button::new(
            RichText::new(tr(lang, TextKey::TemplateApplyBtn))
                .size(11.5)
                .strong()
                .color(Color32::WHITE),
        )
        .fill(theme::ACCENT)
        .corner_radius(CornerRadius::same(5));
        if ui.add(apply_btn).clicked() {
            let (preset, params_patch) = draft.build_params_patch();
            actions.apply_clip_template = Some(ApplyClipTemplateAction {
                clip_id: clip_id.clone(),
                preset,
                params_patch,
            });
        }
    });
}

fn render_theme_selector(
    ui: &mut egui::Ui,
    draft: &mut TemplateEditorDraft,
    clip_id: &ClipId,
    lang: Lang,
) {
    let mut theme_val = draft
        .string_fields
        .get("theme")
        .cloned()
        .unwrap_or_else(|| "cream".to_string());
    let prev = theme_val.clone();
    let label_for = |t: &str| match t {
        "dark" => tr(lang, TextKey::TemplateThemeDark),
        _ => tr(lang, TextKey::TemplateThemeCream),
    };
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::TemplateThemeLabel))
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        egui::ComboBox::from_id_salt(("svg_tpl_theme", clip_id.as_str()))
            .width(150.0)
            .selected_text(label_for(&theme_val))
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut theme_val,
                    "cream".to_string(),
                    tr(lang, TextKey::TemplateThemeCream),
                );
                ui.selectable_value(
                    &mut theme_val,
                    "dark".to_string(),
                    tr(lang, TextKey::TemplateThemeDark),
                );
            });
    });
    if theme_val != prev {
        draft.string_fields.insert("theme".to_string(), theme_val);
        draft.dirty = true;
    }
}

fn render_singleline_param(
    ui: &mut egui::Ui,
    draft: &mut TemplateEditorDraft,
    clip_id: &ClipId,
    key: &str,
    label: &str,
) {
    let buf = draft.string_fields.entry(key.to_string()).or_default();
    ui.label(RichText::new(label).size(10.5).color(theme::TEXT_MUTED));
    if ui
        .add(
            egui::TextEdit::singleline(buf)
                .id_salt(("svg_tpl_param", clip_id.as_str(), key))
                .desired_width(f32::INFINITY),
        )
        .changed()
    {
        draft.dirty = true;
    }
}

fn render_color_param(
    ui: &mut egui::Ui,
    draft: &mut TemplateEditorDraft,
    clip_id: &ClipId,
    key: &str,
    label: &str,
) {
    let buf = draft.string_fields.entry(key.to_string()).or_default();
    ui.label(RichText::new(label).size(10.5).color(theme::TEXT_MUTED));
    if ui
        .add(
            egui::TextEdit::singleline(buf)
                .id_salt(("svg_tpl_param", clip_id.as_str(), key))
                .desired_width(f32::INFINITY)
                .hint_text("#RRGGBB"),
        )
        .changed()
    {
        draft.dirty = true;
    }
}

fn render_multiline_param(
    ui: &mut egui::Ui,
    draft: &mut TemplateEditorDraft,
    clip_id: &ClipId,
    key: &str,
    label: &str,
) {
    let buf = draft.string_fields.entry(key.to_string()).or_default();
    ui.label(RichText::new(label).size(10.5).color(theme::TEXT_MUTED));
    if ui
        .add(
            egui::TextEdit::multiline(buf)
                .id_salt(("svg_tpl_param", clip_id.as_str(), key))
                .desired_rows(4)
                .desired_width(f32::INFINITY),
        )
        .changed()
    {
        draft.dirty = true;
    }
}

fn render_bool_param(
    ui: &mut egui::Ui,
    draft: &mut TemplateEditorDraft,
    key: &str,
    label: &str,
) {
    let val = draft.bool_fields.entry(key.to_string()).or_insert(false);
    if ui.checkbox(val, label).changed() {
        draft.dirty = true;
    }
}

fn render_review_pins_section(ui: &mut egui::Ui, state: &mut EditorState, lang: Lang) {
    let total = state.active_project().markers.len();
    let open = state.open_review_pin_count();
    let btn_label = if total > 0 {
        format!("{} ({open}/{total})", tr(lang, TextKey::OpenReviewPanelBtn))
    } else {
        format!("{} (0)", tr(lang, TextKey::OpenReviewPanelBtn))
    };
    if ui
        .add(
            egui::Button::new(
                RichText::new(btn_label)
                    .size(11.0)
                    .color(theme::TEXT_PRIMARY),
            )
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(
                1.0,
                if open > 0 {
                    theme::ACCENT
                } else {
                    theme::BORDER
                },
            ))
            .corner_radius(CornerRadius::same(4))
            .min_size(Vec2::new(ui.available_width(), 26.0)),
        )
        .on_hover_text(tr(lang, TextKey::ReviewTabTooltip))
        .clicked()
    {
        state.flush_pending_edits();
        state.left_panel_tab = LeftPanelTab::Review;
        state.review_focus_input = true;
    }
}

fn render_captions_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    clip_captioned: bool,
    lang: Lang,
    actions: &mut UiActions,
) {
    // Action row: ASR Transcribe + Import SRT + Download Whisper Model (if local backend absent)
    let busy = state.bg_task_running.is_some();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::TranscribeClipBtn))
                        .size(10.5)
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .clicked()
        {
            actions.transcribe_selected_clip = true;
        }
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::ImportSrtBtn))
                        .size(10.5)
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .clicked()
        {
            actions.import_srt_for_selected = true;
        }
        if matches!(detect_asr_backend(None), AsrBackendKind::SidecarOnly)
            && ui
                .add_enabled(
                    !busy,
                    egui::Button::new(
                        RichText::new(tr(lang, TextKey::DownloadWhisperBtn))
                            .size(10.0)
                            .color(theme::TEXT_MUTED),
                    )
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .clicked()
        {
            actions.download_whisper_model = true;
        }
    });
    if let Some(ref task) = state.bg_task_running {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(task).size(10.5).color(theme::ACCENT));
        });
    }

    let mut captioned = clip_captioned;
    if ui
        .checkbox(&mut captioned, tr(lang, TextKey::CaptionClipToggle))
        .changed()
    {
        let cid = clip_id.clone();
        state.commit_edit("Toggle Clip Captions", |p| {
            if captioned && p.captions.is_none() {
                p.enable_captions(None);
            }
            if let Some(c) = p.clip_mut(&cid) {
                c.captioned = captioned;
            }
        });
    }

    let Some(cap_track) = state.active_project().captions.clone() else {
        return;
    };
    let style = cap_track.style.clamped();

    let caption_preset_label = |p: CaptionPreset| match p {
        CaptionPreset::Default => tr(lang, TextKey::CaptionPresetDefault),
        CaptionPreset::CinemaMinimal => tr(lang, TextKey::CaptionPresetCinemaMinimal),
        CaptionPreset::ViralPop => tr(lang, TextKey::CaptionPresetViralPop),
        CaptionPreset::CleanBox => tr(lang, TextKey::CaptionPresetCleanBox),
        CaptionPreset::EditorialGold => tr(lang, TextKey::CaptionPresetEditorialGold),
    };
    let mut chosen_preset = style.preset;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::CaptionPresetLabel))
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        egui::ComboBox::from_id_salt(("caption_preset_combo", clip_id.as_str()))
            .width(145.0)
            .selected_text(caption_preset_label(chosen_preset))
            .show_ui(ui, |ui| {
                for &preset in CaptionPreset::all() {
                    ui.selectable_value(&mut chosen_preset, preset, caption_preset_label(preset));
                }
            });
    });
    if chosen_preset != style.preset {
        state.commit_edit("Apply Caption Preset", |p| {
            if let Some(ref mut t) = p.captions {
                let prev_orientation = t.style.orientation;
                let prev_x = t.style.x;
                t.style = CaptionStyle::from_preset(chosen_preset);
                t.style.orientation = prev_orientation;
                t.style.x = prev_x;
            }
        });
    }

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::TextOrientation))
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        for (orient, key) in [
            (TextOrientation::Horizontal, TextKey::OrientationHorizontal),
            (TextOrientation::Vertical, TextKey::OrientationVertical),
        ] {
            let active = style.orientation == orient;
            if ui
                .add(
                    egui::Button::new(RichText::new(tr(lang, key)).size(11.0).color(if active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_MUTED
                    }))
                    .fill(if active {
                        theme::ACCENT
                    } else {
                        theme::BG_SURFACE
                    })
                    .corner_radius(CornerRadius::same(4)),
                )
                .clicked()
                && !active
            {
                state.commit_edit("Change Caption Direction", |p| {
                    if let Some(ref mut t) = p.captions {
                        t.style.orientation = orient;
                    }
                });
            }
        }
    });

    let mut size = style.size;
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::CaptionSize),
        &mut size,
        CaptionStyle::MIN_SIZE..=CaptionStyle::MAX_SIZE,
        " pt",
        "Caption Size",
        |p, v| {
            if let Some(ref mut t) = p.captions {
                t.style.size = v;
                t.style = t.style.clamped();
            }
        },
    );

    if style.orientation == TextOrientation::Vertical {
        let mut x = style.x;
        inspector_slider(
            ui,
            state,
            tr(lang, TextKey::CaptionHorizontalPos),
            &mut x,
            CaptionStyle::MIN_X..=CaptionStyle::MAX_X,
            "",
            "Caption Horizontal Position",
            |p, v| {
                if let Some(ref mut t) = p.captions {
                    t.style.x = v;
                    t.style = t.style.clamped();
                }
            },
        );
    } else {
        let mut y = style.y;
        inspector_slider(
            ui,
            state,
            tr(lang, TextKey::CaptionVerticalPos),
            &mut y,
            CaptionStyle::MIN_Y..=CaptionStyle::MAX_Y,
            "",
            "Caption Vertical Position",
            |p, v| {
                if let Some(ref mut t) = p.captions {
                    t.style.y = v;
                    t.style = t.style.clamped();
                }
            },
        );
    }

    let mut highlight = style.highlight;
    if ui
        .checkbox(&mut highlight, tr(lang, TextKey::CaptionHighlight))
        .changed()
    {
        state.commit_edit("Toggle Caption Highlight", |p| {
            if let Some(ref mut t) = p.captions {
                t.style.highlight = highlight;
            }
        });
    }

    let mut outline = style.outline;
    if ui
        .checkbox(&mut outline, tr(lang, TextKey::CaptionOutline))
        .changed()
    {
        state.commit_edit("Toggle Caption Outline", |p| {
            if let Some(ref mut t) = p.captions {
                t.style.outline = outline;
            }
        });
    }

    // CaptionFix: word-level typo correction editor for this clip's asset transcript
    let asset_and_words = {
        let p = state.active_project();
        p.clip(clip_id)
            .and_then(|c| c.asset_id.clone())
            .and_then(|aid| {
                let words = p.asset_transcripts.get(&aid)?.words.clone();
                let fix_count = p.caption_fixes.get(&aid).map(|v| v.len()).unwrap_or(0);
                (!words.is_empty()).then_some((aid, words, fix_count))
            })
    };
    if let Some((aid, words, fix_count)) = asset_and_words {
        ui.add_space(4.0);
        if state.caption_fix_word_idx >= words.len() {
            state.caption_fix_word_idx = 0;
        }
        let selected_word = &words[state.caption_fix_word_idx];
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, TextKey::CaptionFixTitle))
                    .size(10.5)
                    .color(theme::TEXT_MUTED),
            );
            egui::ComboBox::from_id_salt("caption_fix_word_combo")
                .width(120.0)
                .selected_text(format!(
                    "{:.1}s {}",
                    selected_word.start_us as f64 / MICROS_PER_SEC as f64,
                    selected_word.text
                ))
                .show_ui(ui, |ui| {
                    for (idx, w) in words.iter().take(120).enumerate() {
                        let lbl = format!(
                            "{:.1}s {}",
                            w.start_us as f64 / MICROS_PER_SEC as f64,
                            w.text
                        );
                        if ui
                            .selectable_value(&mut state.caption_fix_word_idx, idx, lbl)
                            .clicked()
                        {
                            state.caption_fix_replace = w.text.clone();
                        }
                    }
                });
        });
        ui.horizontal(|ui| {
            let edit_w = (ui.available_width() - 56.0).max(80.0);
            ui.add(
                egui::TextEdit::singleline(&mut state.caption_fix_replace)
                    .desired_width(edit_w)
                    .hint_text(tr(lang, TextKey::CaptionFixReplaceHint)),
            );
            if ui
                .small_button(tr(lang, TextKey::CaptionFixApplyBtn))
                .clicked()
            {
                let src_us = selected_word.start_us;
                let replacement = state.caption_fix_replace.trim().to_string();
                let aid_c = aid.clone();
                state.commit_edit("Fix Caption Word", |p| {
                    p.set_caption_fix(
                        aid_c,
                        CaptionFix {
                            source_start_us: src_us,
                            text: replacement,
                            merged: false,
                        },
                    );
                });
            }
        });
        if fix_count > 0
            && ui
                .small_button(format!(
                    "{} ({fix_count})",
                    tr(lang, TextKey::CaptionFixClearBtn)
                ))
                .clicked()
        {
            let aid_c = aid.clone();
            state.commit_edit("Clear Caption Fixes", |p| {
                p.caption_fixes.remove(&aid_c);
            });
        }
    }

    ui.add_space(4.0);
    let block_count = derive_caption_blocks(state.active_project()).len();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        if ui
            .add_enabled(
                block_count > 0,
                egui::Button::new(
                    RichText::new(format!(
                        "{} ({block_count})",
                        tr(lang, TextKey::ExportSrtButton)
                    ))
                    .size(11.0),
                )
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .clicked()
        {
            let blocks = derive_caption_blocks(state.active_project());
            let srt = export_srt(&blocks);
            let out_path = state
                .project_path
                .as_ref()
                .map(|p| p.with_extension("srt"))
                .unwrap_or_else(|| {
                    let safe = state
                        .active_project()
                        .name
                        .chars()
                        .map(|c| {
                            if c.is_alphanumeric() || c == '-' || c == '_' {
                                c
                            } else {
                                '_'
                            }
                        })
                        .collect::<String>();
                    std::env::temp_dir().join(format!("{safe}.srt"))
                });
            match std::fs::write(&out_path, srt) {
                Ok(()) => {
                    state.status_message = Some(format!(
                        "{}: {}",
                        tr(lang, TextKey::ExportSrtDone),
                        out_path.display()
                    ));
                }
                Err(err) => {
                    state.status_message = Some(format!("SRT export failed: {err}"));
                }
            }
        }

        if ui
            .add_enabled(
                block_count > 0,
                egui::Button::new(
                    RichText::new(tr(lang, TextKey::ExportAssBtn)).size(11.0),
                )
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .clicked()
        {
            let p = state.active_project();
            let blocks = derive_caption_blocks(p);
            let ass = export_ass(&blocks, &style, p.width, p.height);
            let out_path = state
                .project_path
                .as_ref()
                .map(|path| path.with_extension("ass"))
                .unwrap_or_else(|| {
                    let safe = p
                        .name
                        .chars()
                        .map(|c| {
                            if c.is_alphanumeric() || c == '-' || c == '_' {
                                c
                            } else {
                                '_'
                            }
                        })
                        .collect::<String>();
                    std::env::temp_dir().join(format!("{safe}.ass"))
                });
            match std::fs::write(&out_path, ass) {
                Ok(()) => {
                    state.status_message = Some(format!(
                        "{}: {}",
                        tr(lang, TextKey::ExportAssDone),
                        out_path.display()
                    ));
                }
                Err(err) => {
                    state.status_message = Some(format!("ASS export failed: {err}"));
                }
            }
        }
    });
}

fn section_header(ui: &mut egui::Ui, title: &str, reset_label: Option<&str>) -> bool {
    let mut reset_clicked = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .size(11.5)
                .strong()
                .color(theme::TEXT_MUTED),
        );
        if let Some(lbl) = reset_label {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new(lbl).size(10.5).color(theme::TEXT_MUTED))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                    )
                    .clicked()
                {
                    reset_clicked = true;
                }
            });
        }
    });
    reset_clicked
}

#[allow(clippy::too_many_arguments)]
fn render_playback_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    current_speed: f64,
    audio_clip_id: Option<&ClipId>,
    current_gain_db: f32,
    lang: Lang,
    actions: &mut UiActions,
) {
    let mut speed_f32 = current_speed as f32;
    let cid = clip_id.clone();
    inspector_slider_from_baseline(
        ui,
        state,
        tr(lang, TextKey::Speed),
        &mut speed_f32,
        0.25..=4.0,
        "x",
        "Change Speed",
        move |p, v| {
            let targets = p.linked_clip_ids(&HashSet::from([cid.clone()]));
            p.set_clips_speed(&targets, f64::from(v));
        },
    );

    // Quick speed chips (0.5x / 1x / 1.5x / 2x / 4x)
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for (label, spd) in [
            ("0.5x", 0.5_f64),
            ("1x", 1.0_f64),
            ("1.5x", 1.5_f64),
            ("2x", 2.0_f64),
            ("4x", 4.0_f64),
        ] {
            let active = (current_speed - spd).abs() < 0.01;
            let btn = egui::Button::new(RichText::new(label).size(11.0).color(if active {
                theme::ACCENT
            } else {
                theme::TEXT_PRIMARY
            }))
            .fill(if active {
                theme::BG_ELEVATED
            } else {
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if active { theme::ACCENT } else { theme::BORDER },
            ));
            if ui.add(btn).clicked() {
                let cid_chip = clip_id.clone();
                state.commit_edit("Change Speed", |p| {
                    let targets = p.linked_clip_ids(&HashSet::from([cid_chip]));
                    p.set_clips_speed(&targets, spd);
                });
            }
        }
    });

    // Speed Ramp, Reverse & Freeze Frame controls (Video / Audio only; Images only use Speed)
    let (has_ramp, is_reversed, is_video, is_image) = state
        .active_project()
        .clip(clip_id)
        .map(|c| {
            (
                c.speed_ramp.is_some(),
                c.reversed,
                c.kind == ClipKind::Video,
                c.kind == ClipKind::Image,
            )
        })
        .unwrap_or((false, false, false, false));

    if is_image {
        return;
    }

    // Pitch-preserving WSOLA toggle (always discoverable in Speed section for Video/Audio clips)
    let pitch_source_id = audio_clip_id
        .filter(|aid| {
            let p = state.active_project();
            p.clip(aid).is_some_and(|c| !p.is_track_locked(&c.track_id))
        })
        .unwrap_or(clip_id);
    let mut preserve_pitch = state
        .active_project()
        .clip(pitch_source_id)
        .map(|c| c.preserve_pitch)
        .unwrap_or(true);
    if ui
        .checkbox(
            &mut preserve_pitch,
            RichText::new(tr(lang, TextKey::PreservePitch))
                .size(11.0)
                .color(theme::TEXT_PRIMARY),
        )
        .changed()
    {
        let cid_pitch = clip_id.clone();
        let target_val = preserve_pitch;
        let has_unlocked_change = {
            let p = state.active_project();
            let linked = p.linked_clip_ids(&HashSet::from([cid_pitch.clone()]));
            p.unlocked_clip_ids(&linked)
                .into_iter()
                .any(|tid| p.clip(&tid).is_some_and(|c| c.preserve_pitch != target_val))
        };
        if has_unlocked_change {
            state.commit_edit("Toggle Preserve Pitch", |p| {
                let targets = p.unlocked_clip_ids(&p.linked_clip_ids(&HashSet::from([cid_pitch])));
                for tid in targets {
                    if let Some(c) = p.clip_mut(&tid) {
                        c.preserve_pitch = target_val;
                    }
                }
            });
        }
    }

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let ramp_btn = egui::Button::new(
            RichText::new(tr(lang, TextKey::SpeedRampHero))
                .size(10.5)
                .color(if has_ramp {
                    theme::ACCENT
                } else {
                    theme::TEXT_PRIMARY
                }),
        )
        .fill(if has_ramp {
            theme::BG_ELEVATED
        } else {
            theme::BG_SURFACE
        })
        .stroke(Stroke::new(
            1.0,
            if has_ramp { theme::ACCENT } else { theme::BORDER },
        ));
        if ui.add(ramp_btn).clicked() {
            let cid_r = clip_id.clone();
            state.commit_edit("Toggle Speed Ramp", |p| {
                if has_ramp {
                    p.set_clip_speed_ramp(&cid_r, None, Some(1.0));
                } else if let Some(c) = p.clip(&cid_r).cloned() {
                    let s0 = (c.source_start_us as f64) / (MICROS_PER_SEC as f64);
                    let s1 = ((c.source_start_us + c.source_span_us()) as f64) / (MICROS_PER_SEC as f64);
                    p.set_clip_speed_ramp(&cid_r, Some(SpeedRamp::hero_slowmo(s0, s1)), Some(0.5));
                }
            });
        }

        let rev_btn = egui::Button::new(
            RichText::new(tr(lang, TextKey::ReverseClip))
                .size(10.5)
                .color(if is_reversed {
                    theme::ACCENT
                } else {
                    theme::TEXT_PRIMARY
                }),
        )
        .fill(if is_reversed {
            theme::BG_ELEVATED
        } else {
            theme::BG_SURFACE
        })
        .stroke(Stroke::new(
            1.0,
            if is_reversed { theme::ACCENT } else { theme::BORDER },
        ));
        if ui.add(rev_btn).clicked() {
            let cid_rev = clip_id.clone();
            state.commit_edit("Reverse Clip", |p| {
                p.reverse_clip(&cid_rev);
            });
        }

        if is_video {
            let frz_btn = egui::Button::new(
                RichText::new(tr(lang, TextKey::FreezeFrame))
                    .size(10.5)
                    .color(theme::TEXT_PRIMARY),
            )
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER));
            if ui.add(frz_btn).clicked() {
                let cid_frz = clip_id.clone();
                let at_us = state.playhead_us;
                state.commit_edit("Insert Freeze Frame", |p| {
                    let _ = p.insert_freeze_frame(&cid_frz, at_us, 2 * MICROS_PER_SEC);
                });
            }
        }
    });

    render_speed_ramp_editor(ui, state, clip_id, lang);

    if let Some(aid) = audio_clip_id {
        let mut gain = current_gain_db;
        let aid_owned = aid.clone();
        inspector_slider(
            ui,
            state,
            tr(lang, TextKey::VolumeDb),
            &mut gain,
            -40.0..=12.0,
            " dB",
            "Change Volume",
            move |p, v| {
                if let Some(c) = p.clip_mut(&aid_owned) {
                    c.gain_db = v;
                }
            },
        );

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui
                .add(
                    egui::Button::new(RichText::new(tr(lang, TextKey::NormalizeLufs)).size(10.5))
                        .fill(theme::BG_SURFACE)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .clicked()
            {
                let pcm_map = state.asset_cache.audio_pcm.clone();
                state.commit_edit("Normalize -14 LUFS", |p| {
                    let _ = normalize_project_loudness(p, &pcm_map, -14.0);
                });
            }
            if ui
                .add(
                    egui::Button::new(RichText::new(tr(lang, TextKey::AutoDuckBgm)).size(10.5))
                        .fill(theme::BG_SURFACE)
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .clicked()
            {
                state.commit_edit("Auto Duck BGM", |p| {
                    let _ = apply_dialogue_ducking(p, -14.0);
                });
            }
        });

        ui.add_space(4.0);
        let zh = lang == Lang::ZhCn;
        let busy = state.bg_task_running.is_some();
        let sep_lbl = if zh {
            "分离人声 / 伴奏 (Demucs)"
        } else {
            "Separate Vocals / BGM"
        };
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(RichText::new(sep_lbl).size(11.0).color(theme::TEXT_PRIMARY))
                    .min_size(Vec2::new(ui.available_width(), 24.0))
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text(if zh {
                "将当前片段音频精准分离为干净人声 WAV 与伴奏 WAV，自动对齐放入独立音轨并加入素材库（可用于声音采样/克隆）"
            } else {
                "Isolate clean vocals & accompaniment WAV stems for this clip onto aligned audio tracks and Media Bin"
            })
            .clicked()
        {
            actions.separate_vocals_for_clip = Some(aid.clone());
        }
    }
}

fn speed_ramp_preset_label(preset: SpeedRampPreset, zh: bool) -> &'static str {
    match (preset, zh) {
        (SpeedRampPreset::HeroSlowmo, true) => "英雄时刻",
        (SpeedRampPreset::HeroSlowmo, false) => "Hero Slow",
        (SpeedRampPreset::BulletTime, true) => "子弹时间",
        (SpeedRampPreset::BulletTime, false) => "Bullet",
        (SpeedRampPreset::FastMiddle, true) => "中段快放",
        (SpeedRampPreset::FastMiddle, false) => "Fast Mid",
        (SpeedRampPreset::RampUp, true) => "渐快推进",
        (SpeedRampPreset::RampUp, false) => "Ramp Up",
        (SpeedRampPreset::RampDown, true) => "渐慢入戏",
        (SpeedRampPreset::RampDown, false) => "Ramp Down",
        (SpeedRampPreset::FlashIn, true) => "快进切入",
        (SpeedRampPreset::FlashIn, false) => "Flash In",
    }
}

/// Interactive Speed Ramp & Segment Speed editor:
/// - 6 curated speed-curve presets (Hero, Bullet Time, Fast Middle, Ramp Up/Down, Flash In)
/// - One-click I/O range segment speed (`0.35x`, `0.5x`, `2x`, `4x`) when timeline In/Out overlaps the clip
/// - Live log-scaled speed curve preview graph with active playhead indicator
/// - Fine-tune sliders for Start/Middle/End speeds, segment start/end window, and smooth ease duration.
fn render_speed_ramp_editor(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    lang: Lang,
) {
    let zh = lang == Lang::ZhCn;
    let Some((src_start_s, src_end_s, clip_start_us, clip_end_us, mid_speed, active_ramp)) = state
        .active_project()
        .clip(clip_id)
        .filter(|c| c.kind.uses_source())
        .map(|c| {
            let s0 = (c.source_start_us as f64) / (MICROS_PER_SEC as f64);
            let s1 = ((c.source_start_us + c.source_span_us()) as f64) / (MICROS_PER_SEC as f64);
            (s0, s1.max(s0 + 0.1), c.start_us, c.end_us(), c.speed, c.speed_ramp)
        })
    else {
        return;
    };
    let src_len = (src_end_s - src_start_s).max(0.1);

    ui.add_space(6.0);
    egui::Frame::new()
        .fill(theme::BG_SURFACE)
        .stroke(Stroke::new(
            1.0,
            if active_ramp.is_some() {
                theme::ACCENT.linear_multiply(0.65)
            } else {
                theme::BORDER
            },
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(7))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if zh {
                        "曲线变速 / 分段变速"
                    } else {
                        "Speed Ramp / Segment Speed"
                    })
                    .size(11.0)
                    .strong()
                    .color(if active_ramp.is_some() {
                        theme::ACCENT
                    } else {
                        theme::TEXT_PRIMARY
                    }),
                );
                if active_ramp.is_some() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(if zh { "重置 1x" } else { "Reset 1x" })
                            .clicked()
                        {
                            let cid = clip_id.clone();
                            state.commit_edit("Clear Speed Ramp", |p| {
                                p.set_clip_speed_ramp(&cid, None, Some(1.0));
                            });
                        }
                    });
                }
            });

            ui.add_space(4.0);
            let col_w = ((ui.available_width() - 8.0) / 3.0).max(56.0);
            egui::Grid::new(("speed_ramp_presets_grid", clip_id.as_str()))
                .num_columns(3)
                .spacing(Vec2::new(4.0, 4.0))
                .show(ui, |ui| {
                    for (idx, preset) in SpeedRampPreset::ALL.iter().copied().enumerate() {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(speed_ramp_preset_label(preset, zh))
                                        .size(10.0)
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::BORDER))
                                .corner_radius(CornerRadius::same(4))
                                .min_size(Vec2::new(col_w, 22.0)),
                            )
                            .clicked()
                        {
                            let cid = clip_id.clone();
                            let (ramp, mid) = preset.build(src_start_s, src_end_s);
                            state.commit_edit("Apply Speed Ramp Preset", |p| {
                                p.set_clip_speed_ramp(&cid, Some(ramp), Some(mid));
                            });
                        }
                        if idx % 3 == 2 {
                            ui.end_row();
                        }
                    }
                });

            // One-click I/O range segment speed shortcut whenever timeline In/Out overlaps this clip.
            let io_overlap = {
                let p = state.active_project();
                p.in_point_us
                    .zip(p.out_point_us)
                    .filter(|&(a, b)| b > a && b > clip_start_us + 50_000 && a < clip_end_us - 50_000)
            };
            ui.add_space(5.0);
            if let Some((io_in, io_out)) = io_overlap {
                ui.label(
                    RichText::new(if zh {
                        "I/O 选区一键分段变速（其余保持 1x）："
                    } else {
                        "Apply to I/O Range (rest stays 1x):"
                    })
                    .size(10.0)
                    .color(Color32::from_rgb(0xFF, 0xD2, 0x40)),
                );
                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (lbl, spd) in [
                        (if zh { "慢 0.35x" } else { "0.35x" }, 0.35_f64),
                        (if zh { "慢 0.5x" } else { "0.5x" }, 0.5_f64),
                        (if zh { "快 2x" } else { "2x" }, 2.0_f64),
                        (if zh { "快 4x" } else { "4x" }, 4.0_f64),
                    ] {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(lbl)
                                        .size(10.0)
                                        .strong()
                                        .color(Color32::from_rgb(0xFF, 0xD2, 0x40)),
                                )
                                .fill(Color32::from_rgb(44, 38, 22))
                                .stroke(Stroke::new(1.0, Color32::from_rgb(175, 138, 42)))
                                .corner_radius(CornerRadius::same(4)),
                            )
                            .clicked()
                        {
                            let cid = clip_id.clone();
                            state.commit_edit("Segment Speed on I/O Range", |p| {
                                p.apply_speed_ramp_to_timeline_range(
                                    &cid, io_in, io_out, spd, 1.0, 0.30,
                                );
                            });
                        }
                    }
                });
            } else {
                ui.label(
                    RichText::new(if zh {
                        "提示：按 I / O 标出入点后，可直接只对选区快放或慢放"
                    } else {
                        "Tip: Mark I / O points to speed up or slow down just that segment"
                    })
                    .size(9.5)
                    .color(theme::TEXT_MUTED),
                );
            }

            // Visual curve graph + fine-tune sliders when a speed ramp is active.
            if let Some(ramp) = active_ramp {
                ui.add_space(6.0);
                let graph_h = 68.0;
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), graph_h),
                    egui::Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, CornerRadius::same(5), theme::BG_APP);
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(5),
                    Stroke::new(1.0, theme::BORDER),
                    egui::StrokeKind::Inside,
                );

                let log_min = SpeedRamp::MIN_SPEED.ln();
                let log_max = SpeedRamp::MAX_SPEED.ln();
                let speed_to_y = |spd: f64| -> f32 {
                    let norm = ((spd.clamp(SpeedRamp::MIN_SPEED, SpeedRamp::MAX_SPEED).ln()
                        - log_min)
                        / (log_max - log_min)) as f32;
                    rect.bottom() - 6.0 - norm * (rect.height() - 12.0)
                };

                // Highlight active middle segment [in_to, out_from]
                let x_seg_a = rect.left()
                    + (((ramp.in_to - src_start_s) / src_len).clamp(0.0, 1.0) as f32)
                        * rect.width();
                let x_seg_b = rect.left()
                    + (((ramp.out_from - src_start_s) / src_len).clamp(0.0, 1.0) as f32)
                        * rect.width();
                if x_seg_b > x_seg_a + 1.0 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(x_seg_a, rect.top() + 1.0),
                            egui::pos2(x_seg_b, rect.bottom() - 1.0),
                        ),
                        CornerRadius::ZERO,
                        theme::ACCENT.linear_multiply(0.14),
                    );
                }

                // 1.0x reference line
                let y_1x = speed_to_y(1.0);
                painter.line_segment(
                    [egui::pos2(rect.left() + 2.0, y_1x), egui::pos2(rect.right() - 2.0, y_1x)],
                    Stroke::new(1.0, theme::BORDER),
                );
                painter.text(
                    egui::pos2(rect.left() + 4.0, y_1x - 2.0),
                    egui::Align2::LEFT_BOTTOM,
                    "1x",
                    egui::FontId::monospace(9.0),
                    theme::TEXT_MUTED,
                );

                // Sample 56 points along source span
                const SAMPLES: usize = 56;
                let mut pts = Vec::with_capacity(SAMPLES + 1);
                for i in 0..=SAMPLES {
                    let t = (i as f64) / (SAMPLES as f64);
                    let s = src_start_s + t * src_len;
                    let spd = ramp.speed_at(s, mid_speed);
                    pts.push(egui::pos2(
                        rect.left() + (t as f32) * rect.width(),
                        speed_to_y(spd),
                    ));
                }
                painter.add(egui::Shape::line(pts, Stroke::new(2.0, theme::ACCENT)));

                // Playhead vertical cursor if inside clip
                if state.playhead_us >= clip_start_us && state.playhead_us <= clip_end_us {
                    let ph_src = state
                        .active_project()
                        .clip(clip_id)
                        .map(|c| (c.source_time_at_us(state.playhead_us) as f64) / (MICROS_PER_SEC as f64))
                        .unwrap_or(src_start_s);
                    let px = rect.left()
                        + (((ph_src - src_start_s) / src_len).clamp(0.0, 1.0) as f32)
                            * rect.width();
                    painter.line_segment(
                        [egui::pos2(px, rect.top() + 1.0), egui::pos2(px, rect.bottom() - 1.0)],
                        Stroke::new(1.5, Color32::from_rgb(0xFF, 0xD2, 0x40)),
                    );
                }

                ui.add_space(4.0);
                let mut start_spd = ramp.start_speed as f32;
                let cid = clip_id.clone();
                inspector_slider(
                    ui,
                    state,
                    if zh { "开头倍率" } else { "Start Speed" },
                    &mut start_spd,
                    0.25..=8.0,
                    "x",
                    "Ramp Start Speed",
                    move |p, v| {
                        if let Some(mut r) = p.clip(&cid).and_then(|c| c.speed_ramp) {
                            r.start_speed = v as f64;
                            p.set_clip_speed_ramp(&cid, Some(r), None);
                        }
                    },
                );

                let mut mid_spd = mid_speed as f32;
                let cid = clip_id.clone();
                inspector_slider(
                    ui,
                    state,
                    if zh { "中段倍率" } else { "Mid Speed" },
                    &mut mid_spd,
                    0.25..=8.0,
                    "x",
                    "Ramp Mid Speed",
                    move |p, v| {
                        if let Some(r) = p.clip(&cid).and_then(|c| c.speed_ramp) {
                            p.set_clip_speed_ramp(&cid, Some(r), Some(v as f64));
                        }
                    },
                );

                let mut end_spd = ramp.end_speed as f32;
                let cid = clip_id.clone();
                inspector_slider(
                    ui,
                    state,
                    if zh { "结尾倍率" } else { "End Speed" },
                    &mut end_spd,
                    0.25..=8.0,
                    "x",
                    "Ramp End Speed",
                    move |p, v| {
                        if let Some(mut r) = p.clip(&cid).and_then(|c| c.speed_ramp) {
                            r.end_speed = v as f64;
                            p.set_clip_speed_ramp(&cid, Some(r), None);
                        }
                    },
                );

                let cur_ease = ((ramp.in_to - ramp.in_from)
                    .max(ramp.out_to - ramp.out_from)
                    .clamp(0.05, 2.0)) as f32;
                let mut seg_a_pct = (((ramp.in_to - src_start_s) / src_len).clamp(0.0, 0.95) * 100.0) as f32;
                let mut seg_b_pct = (((ramp.out_from - src_start_s) / src_len).clamp(0.05, 1.0) * 100.0) as f32;
                let mut ease_val = cur_ease;

                let cid = clip_id.clone();
                inspector_slider(
                    ui,
                    state,
                    if zh { "变速起点" } else { "Seg Start" },
                    &mut seg_a_pct,
                    0.0..=95.0,
                    "%",
                    "Ramp Segment Start",
                    move |p, v| {
                        if let Some(c) = p.clip(&cid).cloned()
                            && let Some(r) = c.speed_ramp
                        {
                            let s0 = (c.source_start_us as f64) / (MICROS_PER_SEC as f64);
                            let s1 = ((c.source_start_us + c.source_span_us()) as f64) / (MICROS_PER_SEC as f64);
                            let a = s0 + (v as f64 / 100.0) * (s1 - s0);
                            let b = r.out_from.max(a);
                            let nr = SpeedRamp::segment_window(s0, s1, a, b, r.start_speed, r.end_speed, cur_ease as f64);
                            p.set_clip_speed_ramp(&cid, Some(nr), None);
                        }
                    },
                );

                let cid = clip_id.clone();
                inspector_slider(
                    ui,
                    state,
                    if zh { "变速终点" } else { "Seg End" },
                    &mut seg_b_pct,
                    5.0..=100.0,
                    "%",
                    "Ramp Segment End",
                    move |p, v| {
                        if let Some(c) = p.clip(&cid).cloned()
                            && let Some(r) = c.speed_ramp
                        {
                            let s0 = (c.source_start_us as f64) / (MICROS_PER_SEC as f64);
                            let s1 = ((c.source_start_us + c.source_span_us()) as f64) / (MICROS_PER_SEC as f64);
                            let b = s0 + (v as f64 / 100.0) * (s1 - s0);
                            let a = r.in_to.min(b);
                            let nr = SpeedRamp::segment_window(s0, s1, a, b, r.start_speed, r.end_speed, cur_ease as f64);
                            p.set_clip_speed_ramp(&cid, Some(nr), None);
                        }
                    },
                );

                let cid = clip_id.clone();
                inspector_slider(
                    ui,
                    state,
                    if zh { "平滑过渡" } else { "Ease" },
                    &mut ease_val,
                    0.05..=2.0,
                    " s",
                    "Ramp Ease Duration",
                    move |p, v| {
                        if let Some(c) = p.clip(&cid).cloned()
                            && let Some(r) = c.speed_ramp
                        {
                            let s0 = (c.source_start_us as f64) / (MICROS_PER_SEC as f64);
                            let s1 = ((c.source_start_us + c.source_span_us()) as f64) / (MICROS_PER_SEC as f64);
                            let nr = SpeedRamp::segment_window(s0, s1, r.in_to, r.out_from, r.start_speed, r.end_speed, v as f64);
                            p.set_clip_speed_ramp(&cid, Some(nr), None);
                        }
                    },
                );
            }
        });
}

fn eq_preset_label(lang: Lang, preset: AudioEqPreset) -> &'static str {
    match preset {
        AudioEqPreset::Off => tr(lang, TextKey::EqPresetOff),
        AudioEqPreset::ClearVoice => tr(lang, TextKey::EqPresetClearVoice),
        AudioEqPreset::WarmPodcast => tr(lang, TextKey::EqPresetWarmPodcast),
        AudioEqPreset::BackgroundMusic => tr(lang, TextKey::EqPresetBackgroundMusic),
    }
}

fn enhance_matches_preset(cur: AudioEnhance, preset: AudioEqPreset) -> bool {
    let a = cur.sanitized();
    let b = preset.to_enhance().sanitized();
    (a.highpass_hz - b.highpass_hz).abs() < 0.5
        && (a.noise_gate_db - b.noise_gate_db).abs() < 0.5
        && (a.low_db - b.low_db).abs() < 0.05
        && (a.mid_db - b.mid_db).abs() < 0.05
        && (a.high_db - b.high_db).abs() < 0.05
}

fn hpf_ui_from_hz(highpass_hz: f32) -> f32 {
    if !highpass_hz.is_finite() || highpass_hz < 20.0 {
        19.0
    } else {
        highpass_hz.clamp(20.0, 400.0)
    }
}

fn hpf_hz_from_ui(ui_hp: f32) -> f32 {
    if !ui_hp.is_finite() || ui_hp <= 19.5 {
        0.0
    } else {
        ui_hp.clamp(20.0, 400.0)
    }
}

fn format_hpf_ui(v: f64, lang: Lang) -> String {
    if !v.is_finite() || v <= 19.5 {
        tr(lang, TextKey::EqPresetOff).to_string()
    } else {
        format!("{v:.0} Hz")
    }
}

fn parse_hpf_ui(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("off") || trimmed == "关闭" {
        return Some(19.0);
    }
    let parsed = trimmed
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c.is_whitespace())
        .parse::<f64>()
        .ok()?;
    if !parsed.is_finite() {
        return None;
    }
    if parsed <= 19.5 {
        Some(19.0)
    } else {
        Some(parsed.clamp(20.0, 400.0))
    }
}

fn gate_ui_from_db(noise_gate_db: f32) -> f32 {
    if !noise_gate_db.is_finite() || noise_gate_db <= -79.5 {
        -61.0
    } else {
        noise_gate_db.clamp(-60.0, -20.0)
    }
}

fn gate_db_from_ui(ui_gate: f32) -> f32 {
    if !ui_gate.is_finite() || ui_gate <= -60.5 {
        -80.0
    } else {
        ui_gate.clamp(-60.0, -20.0)
    }
}

fn format_gate_ui(v: f64, lang: Lang) -> String {
    if !v.is_finite() || v <= -60.5 {
        tr(lang, TextKey::EqPresetOff).to_string()
    } else {
        format!("{v:.0} dB")
    }
}

fn parse_gate_ui(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("off") || trimmed == "关闭" {
        return Some(-61.0);
    }
    let parsed = trimmed
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c.is_whitespace())
        .parse::<f64>()
        .ok()?;
    if !parsed.is_finite() {
        return None;
    }
    if parsed <= -60.5 {
        Some(-61.0)
    } else {
        Some(parsed.clamp(-60.0, -20.0))
    }
}

#[allow(clippy::too_many_arguments)]
fn inspector_formatted_slider(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    undo_label: &str,
    formatter: impl Fn(f64, RangeInclusive<usize>) -> String + 'static,
    parser: impl Fn(&str) -> Option<f64> + 'static,
    apply: impl FnOnce(&mut Project, f32),
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.5).color(theme::TEXT_MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let slider = egui::Slider::new(value, range)
                .clamping(SliderClamping::Edits)
                .custom_formatter(formatter)
                .custom_parser(parser);
            let resp = ui.add(slider);
            let event = CoalescedEvent::from_response(&resp);
            let next_val = *value;
            let owner = format!("inspector_slider:{undo_label}");
            apply_coalesced_edit_for(state, &owner, event, undo_label, false, |p| {
                apply(p, next_val);
            });
        });
    });
}

fn render_voice_eq_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    audio_clip_id: &ClipId,
    enhance: AudioEnhance,
    lang: Lang,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for preset in AudioEqPreset::ALL {
            let active = enhance_matches_preset(enhance, preset);
            let btn = egui::Button::new(
                RichText::new(eq_preset_label(lang, preset))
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
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if active { theme::ACCENT } else { theme::BORDER },
            ))
            .corner_radius(CornerRadius::same(4));
            if ui.add(btn).clicked() && !active {
                let aid = audio_clip_id.clone();
                let next_enhance = preset.to_enhance();
                state.commit_edit("Apply Voice & EQ Preset", |p| {
                    if let Some(c) = p.clip_mut(&aid) {
                        c.audio_enhance = next_enhance;
                    }
                });
            }
        }
    });

    let mut hp = hpf_ui_from_hz(enhance.highpass_hz);
    let aid_hp = audio_clip_id.clone();
    inspector_formatted_slider(
        ui,
        state,
        tr(lang, TextKey::EqHighPass),
        &mut hp,
        19.0..=400.0,
        "Adjust High-Pass",
        move |v, _| format_hpf_ui(v, lang),
        parse_hpf_ui,
        move |p, v| {
            if let Some(c) = p.clip_mut(&aid_hp) {
                c.audio_enhance.highpass_hz = hpf_hz_from_ui(v);
            }
        },
    );

    let mut gate = gate_ui_from_db(enhance.noise_gate_db);
    let aid_gate = audio_clip_id.clone();
    inspector_formatted_slider(
        ui,
        state,
        tr(lang, TextKey::EqNoiseGate),
        &mut gate,
        -61.0..=-20.0,
        "Adjust Noise Gate",
        move |v, _| format_gate_ui(v, lang),
        parse_gate_ui,
        move |p, v| {
            if let Some(c) = p.clip_mut(&aid_gate) {
                c.audio_enhance.noise_gate_db = gate_db_from_ui(v);
            }
        },
    );

    let mut low = enhance.low_db.clamp(-12.0, 12.0);
    let aid_low = audio_clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::EqLow),
        &mut low,
        -12.0..=12.0,
        " dB",
        "Adjust EQ Low",
        move |p, v| {
            if let Some(c) = p.clip_mut(&aid_low) {
                c.audio_enhance.low_db = v.clamp(-12.0, 12.0);
            }
        },
    );

    let mut mid = enhance.mid_db.clamp(-12.0, 12.0);
    let aid_mid = audio_clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::EqMid),
        &mut mid,
        -12.0..=12.0,
        " dB",
        "Adjust EQ Mid",
        move |p, v| {
            if let Some(c) = p.clip_mut(&aid_mid) {
                c.audio_enhance.mid_db = v.clamp(-12.0, 12.0);
            }
        },
    );

    let mut high = enhance.high_db.clamp(-12.0, 12.0);
    let aid_high = audio_clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::EqHigh),
        &mut high,
        -12.0..=12.0,
        " dB",
        "Adjust EQ High",
        move |p, v| {
            if let Some(c) = p.clip_mut(&aid_high) {
                c.audio_enhance.high_db = v.clamp(-12.0, 12.0);
            }
        },
    );
}

fn blend_mode_display_label(lang: Lang, mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => tr(lang, TextKey::BlendModeNormal),
        BlendMode::Multiply => tr(lang, TextKey::BlendModeMultiply),
        BlendMode::Screen => tr(lang, TextKey::BlendModeScreen),
        BlendMode::Add => tr(lang, TextKey::BlendModeAdd),
    }
}

fn render_blend_mode_row(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    current_mode: BlendMode,
    lang: Lang,
) {
    let mut chosen_mode = None;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::BlendModeLabel))
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::ComboBox::from_id_salt(("inspector_blend_mode", clip_id.as_str()))
                .selected_text(blend_mode_display_label(lang, current_mode))
                .width(140.0)
                .show_ui(ui, |ui| {
                    for mode in BlendMode::ALL {
                        if ui
                            .selectable_label(
                                current_mode == mode,
                                blend_mode_display_label(lang, mode),
                            )
                            .clicked()
                            && mode != current_mode
                        {
                            chosen_mode = Some(mode);
                        }
                    }
                });
        });
    });

    if let Some(mode) = chosen_mode {
        let cid = clip_id.clone();
        state.commit_edit("Change Blend Mode", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut e = c.effects.unwrap_or_default();
                e.blend_mode = mode;
                c.effects = (!e.is_identity()).then_some(e);
            }
        });
    }
}

fn render_transform_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    mut transform: ClipTransform,
    lang: Lang,
) {
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::Scale),
        &mut transform.scale,
        0.1..=4.0,
        "",
        "Adjust Scale",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut t = c.transform.unwrap_or_default();
                t.scale = v;
                c.transform = (!t.is_identity() || t.zoom.is_some()).then_some(t);
            }
        },
    );

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::PositionX),
        &mut transform.x,
        -1.0..=1.0,
        "",
        "Adjust Position X",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut t = c.transform.unwrap_or_default();
                t.x = v;
                c.transform = (!t.is_identity() || t.zoom.is_some()).then_some(t);
            }
        },
    );

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::PositionY),
        &mut transform.y,
        -1.0..=1.0,
        "",
        "Adjust Position Y",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut t = c.transform.unwrap_or_default();
                t.y = v;
                c.transform = (!t.is_identity() || t.zoom.is_some()).then_some(t);
            }
        },
    );

    // Animated Zoom Motion selector (Static / Zoom In / In & Out / Zoom Out)
    let active_mode = transform.zoom.map(|z| z.mode);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::ZoomMotion))
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        let opts: [(Option<ZoomMode>, TextKey); 4] = [
            (None, TextKey::ZoomNone),
            (Some(ZoomMode::ZoomIn), TextKey::ZoomIn),
            (Some(ZoomMode::InOut), TextKey::ZoomInOut),
            (Some(ZoomMode::ZoomOut), TextKey::ZoomOut),
        ];
        for (mode_opt, lbl_key) in opts {
            let active = active_mode == mode_opt;
            let btn = egui::Button::new(
                RichText::new(tr(lang, lbl_key))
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
                theme::BG_SURFACE
            })
            .stroke(Stroke::new(
                1.0,
                if active { theme::ACCENT } else { theme::BORDER },
            ));
                    if ui.add(btn).clicked() {
                let cid_z = clip_id.clone();
                state.commit_edit("Set Zoom Motion", |p| {
                    if let Some(c) = p.clip_mut(&cid_z) {
                        let len_s = (c.duration_us as f64) / (MICROS_PER_SEC as f64);
                        let mut t = c.transform.unwrap_or_default();
                        match mode_opt {
                            None => t.zoom = None,
                            Some(m) => {
                                if (t.scale - 1.0).abs() < 1e-4 {
                                    t.scale = 1.25;
                                }
                                t.zoom = Some(ZoomMove::starter(m, len_s));
                            }
                        }
                        c.transform = (!t.is_identity() || t.zoom.is_some()).then_some(t);
                    }
                });
            }
        }
    });

    // Opacity slider (drives `keyframes.opacity` channel)
    let cur_opacity = state
        .active_project()
        .clip(clip_id)
        .and_then(|c| {
            let local_us = state.playhead_us.saturating_sub(c.start_us).clamp(0, c.duration_us);
            c.keyframes
                .as_ref()
                .and_then(|k| k.opacity.evaluate(local_us))
        })
        .unwrap_or(1.0);
    let mut opacity_pct = (cur_opacity * 100.0).clamp(0.0, 100.0);
    let cid_op = clip_id.clone();
    let playhead_op = state.playhead_us;
    let easing_op = state.keyframe_easing;
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::OpacityLabel),
        &mut opacity_pct,
        0.0..=100.0,
        "%",
        "Adjust Opacity",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid_op) {
                let local_us = playhead_op.saturating_sub(c.start_us).clamp(0, c.duration_us);
                let kf = c.keyframes.get_or_insert_with(ClipKeyframes::default);
                kf.opacity.set_point(local_us, (v / 100.0).clamp(0.0, 1.0), easing_op);
            }
        },
    );

    let current_blend = state
        .active_project()
        .clip(clip_id)
        .and_then(|c| c.effects)
        .map(|e| e.blend_mode)
        .unwrap_or(BlendMode::Normal);
    render_blend_mode_row(ui, state, clip_id, current_blend, lang);

    // Phase 7: Full 6-Channel Bezier Keyframe controls + Easing Curve selector
    let kf_count = state
        .active_project()
        .clip(clip_id)
        .and_then(|c| c.keyframes.as_ref())
        .map(|k| {
            k.scale.points.len()
                + k.x.points.len()
                + k.y.points.len()
                + k.rotation_deg.points.len()
                + k.opacity.points.len()
                + k.volume_db.points.len()
        })
        .unwrap_or(0);
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        let easing_label = |e: EasingKind| match e {
            EasingKind::Linear => "Linear",
            EasingKind::Hold => "Hold",
            EasingKind::EaseIn => "EaseIn",
            EasingKind::EaseOut => "EaseOut",
            EasingKind::EaseInOut => "EaseInOut",
            EasingKind::CubicBezier { .. } => "Bezier",
        };
        let bezier_preset = EasingKind::CubicBezier {
            x1: 0.22,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        };
        egui::ComboBox::from_id_salt("keyframe_easing_combo")
            .width(78.0)
            .selected_text(easing_label(state.keyframe_easing))
            .show_ui(ui, |ui| {
                for opt in [
                    EasingKind::Linear,
                    EasingKind::Hold,
                    EasingKind::EaseIn,
                    EasingKind::EaseOut,
                    EasingKind::EaseInOut,
                    bezier_preset,
                ] {
                    ui.selectable_value(&mut state.keyframe_easing, opt, easing_label(opt));
                }
            });

        let kf_btn_label = if kf_count > 0 {
            format!("{} ({kf_count})", tr(lang, TextKey::KeyframeAtPlayhead))
        } else {
            tr(lang, TextKey::KeyframeAtPlayhead).to_string()
        };
        if ui
            .add(
                egui::Button::new(
                    RichText::new(kf_btn_label).size(10.5).color(if kf_count > 0 {
                        Color32::from_rgb(0xFB, 0xBF, 0x24)
                    } else {
                        theme::TEXT_PRIMARY
                    }),
                )
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(
                    1.0,
                    if kf_count > 0 {
                        Color32::from_rgb(0xFB, 0xBF, 0x24)
                    } else {
                        theme::BORDER
                    },
                )),
            )
            .clicked()
        {
            let cid = clip_id.clone();
            let playhead = state.playhead_us;
            let easing = state.keyframe_easing;
            let op_val = (opacity_pct / 100.0).clamp(0.0, 1.0);
            state.commit_edit("Add 6-Channel Keyframe", |p| {
                let linked_audio = linked_audio_clip_id(p, &cid);
                let audio_gain = linked_audio
                    .as_ref()
                    .and_then(|aid| p.clip(aid))
                    .map(|ac| ac.gain_db)
                    .unwrap_or(0.0);
                if let Some(c) = p.clip_mut(&cid) {
                    let local_us = playhead.saturating_sub(c.start_us).clamp(0, c.duration_us);
                    let tf = c.transform.unwrap_or_default();
                    let rot = c.effects.map(|e| e.rotation_deg).unwrap_or(0.0);
                    let kf = c.keyframes.get_or_insert_with(ClipKeyframes::default);
                    kf.scale.set_point(local_us, tf.scale, easing);
                    kf.x.set_point(local_us, tf.x, easing);
                    kf.y.set_point(local_us, tf.y, easing);
                    kf.rotation_deg.set_point(local_us, rot, easing);
                    kf.opacity.set_point(local_us, op_val, easing);
                    kf.volume_db.set_point(local_us, audio_gain, easing);
                }
                if let Some(aid) = linked_audio
                    && aid != cid
                    && let Some(ac) = p.clip_mut(&aid)
                {
                    let local_us = playhead.saturating_sub(ac.start_us).clamp(0, ac.duration_us);
                    let kf = ac.keyframes.get_or_insert_with(ClipKeyframes::default);
                    kf.volume_db.set_point(local_us, audio_gain, easing);
                }
            });
        }
        if kf_count > 0
            && ui
                .add(
                    egui::Button::new(
                        RichText::new(tr(lang, TextKey::ClearKeyframes))
                            .size(10.5)
                            .color(theme::TEXT_MUTED),
                    )
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .clicked()
        {
            let cid = clip_id.clone();
            state.commit_edit("Clear Keyframes", |p| {
                if let Some(c) = p.clip_mut(&cid) {
                    c.keyframes = None;
                }
            });
        }
    });
}

fn render_color_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    mut grade: ColorGrade,
    mut pipeline: ColorPipeline,
    lang: Lang,
) {
    let current_look = LookId::from_name(&grade.look);
    let mut chosen_look: Option<LookId> = None;

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::Look))
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::ComboBox::from_id_salt("inspector_film_look")
                .selected_text(look_display_label(lang, current_look))
                .width(140.0)
                .show_ui(ui, |ui| {
                    for look in LookId::ALL {
                        if ui
                            .selectable_label(current_look == look, look_display_label(lang, look))
                            .clicked()
                        {
                            chosen_look = Some(look);
                        }
                    }
                });
        });
    });

    if let Some(look) = chosen_look {
        let cid = clip_id.clone();
        state.commit_edit("Change Film Look", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut g = c.grade.clone().unwrap_or_default();
                g.look = if look == LookId::None {
                    String::new()
                } else {
                    look.id_str().to_string()
                };
                c.grade = (!g.is_identity()).then_some(g);
            }
        });
    }

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::Exposure),
        &mut grade.exposure,
        -2.0..=2.0,
        " EV",
        "Adjust Exposure",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut g = c.grade.clone().unwrap_or_default();
                g.exposure = v;
                c.grade = (!g.is_identity()).then_some(g);
            }
        },
    );

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::Contrast),
        &mut grade.contrast,
        0.5..=1.5,
        "",
        "Adjust Contrast",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut g = c.grade.clone().unwrap_or_default();
                g.contrast = v;
                c.grade = (!g.is_identity()).then_some(g);
            }
        },
    );

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::Saturation),
        &mut grade.saturation,
        0.0..=2.0,
        "",
        "Adjust Saturation",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut g = c.grade.clone().unwrap_or_default();
                g.saturation = v;
                c.grade = (!g.is_identity()).then_some(g);
            }
        },
    );

    // Phase 7: Camera Log-to-Rec.709 IDT & Custom .cube 3D LUT
    let mut chosen_log: Option<LogProfile> = None;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::LogProfileLabel))
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::ComboBox::from_id_salt("inspector_log_profile")
                .selected_text(pipeline.log_profile.display_name())
                .width(136.0)
                .show_ui(ui, |ui| {
                    for lp in LogProfile::ALL {
                        if ui
                            .selectable_label(pipeline.log_profile == lp, lp.display_name())
                            .clicked()
                        {
                            chosen_log = Some(lp);
                        }
                    }
                });
        });
    });
    if let Some(lp) = chosen_log {
        let cid = clip_id.clone();
        state.commit_edit("Change Log Profile", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut cp = c.color_pipeline.clone().unwrap_or_default();
                cp.log_profile = lp;
                c.color_pipeline = (!cp.is_identity()).then_some(cp);
            }
        });
    }

    let mut lut_path_buf = pipeline.custom_lut_path.clone().unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::CustomLutLabel))
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
    });
    let lut_resp = ui.add(
        egui::TextEdit::singleline(&mut lut_path_buf)
            .desired_width(f32::INFINITY)
            .hint_text(tr(lang, TextKey::CustomLutHint)),
    );
    if lut_resp.lost_focus() {
        let trimmed = lut_path_buf.trim().to_string();
        if trimmed != pipeline.custom_lut_path.as_deref().unwrap_or("") {
            let cid = clip_id.clone();
            state.commit_edit("Set Custom .cube LUT", |p| {
                if let Some(c) = p.clip_mut(&cid) {
                    let mut cp = c.color_pipeline.clone().unwrap_or_default();
                    cp.custom_lut_path = (!trimmed.is_empty()).then_some(trimmed.clone());
                    c.color_pipeline = (!cp.is_identity()).then_some(cp);
                }
            });
        }
    }

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::LutIntensityLabel),
        &mut pipeline.lut_intensity,
        0.0..=1.0,
        "",
        "Adjust LUT Intensity",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut cp = c.color_pipeline.clone().unwrap_or_default();
                cp.lut_intensity = v.clamp(0.0, 1.0);
                c.color_pipeline = (!cp.is_identity()).then_some(cp);
            }
        },
    );
}

fn render_effects_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    mut fx: ClipEffects,
    lang: Lang,
    actions: &mut UiActions,
) {
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::RotationLabel),
        &mut fx.rotation_deg,
        -180.0..=180.0,
        "°",
        "Adjust Rotation",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut e = c.effects.unwrap_or_default();
                e.rotation_deg = v;
                c.effects = (!e.is_identity()).then_some(e);
            }
        },
    );

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::VignetteLabel),
        &mut fx.vignette,
        0.0..=1.0,
        "",
        "Adjust Vignette",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut e = c.effects.unwrap_or_default();
                e.vignette = v.clamp(0.0, 1.0);
                c.effects = (!e.is_identity()).then_some(e);
            }
        },
    );

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::FilmGrainLabel),
        &mut fx.film_grain,
        0.0..=1.0,
        "",
        "Adjust Film Grain",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut e = c.effects.unwrap_or_default();
                e.film_grain = v.clamp(0.0, 1.0);
                c.effects = (!e.is_identity()).then_some(e);
            }
        },
    );

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::CornerRadiusLabel),
        &mut fx.corner_radius,
        0.0..=0.45,
        "",
        "Adjust Corner Radius",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut e = c.effects.unwrap_or_default();
                e.corner_radius = v.clamp(0.0, 0.5);
                c.effects = (!e.is_identity()).then_some(e);
            }
        },
    );

    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        match lang {
            Lang::ZhCn => "背景/柔焦模糊",
            Lang::En => "Soft Blur",
        },
        &mut fx.blur_radius,
        0.0..=1.0,
        "",
        "Adjust Soft Blur",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut e = c.effects.unwrap_or_default();
                e.blur_radius = v.clamp(0.0, 1.0);
                c.effects = (!e.is_identity()).then_some(e);
            }
        },
    );

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(match lang {
                Lang::ZhCn => "画幅适配",
                Lang::En => "Frame Fit",
            })
            .size(11.0)
            .color(theme::TEXT_MUTED),
        );
        for (mode, label) in [
            (
                project_model::FitMode::Fit,
                match lang {
                    Lang::ZhCn => "适应",
                    Lang::En => "Fit",
                },
            ),
            (
                project_model::FitMode::Fill,
                match lang {
                    Lang::ZhCn => "满屏",
                    Lang::En => "Fill",
                },
            ),
            (
                project_model::FitMode::ContainBlurredBg,
                match lang {
                    Lang::ZhCn => "模糊底防裁切",
                    Lang::En => "Blurred BG",
                },
            ),
        ] {
            if ui.selectable_label(fx.fit_mode == mode, label).clicked() && fx.fit_mode != mode {
                let cid = clip_id.clone();
                state.commit_edit("Change Frame Fit Mode", |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        e.fit_mode = mode;
                        c.effects = (!e.is_identity()).then_some(e);
                    }
                });
            }
        }
    });

    let mut chroma_on = fx.chroma_key_enabled;
    if ui
        .checkbox(&mut chroma_on, tr(lang, TextKey::ChromaKeyToggle))
        .changed()
    {
        let cid = clip_id.clone();
        state.commit_edit("Toggle Chroma Key", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                let mut e = c.effects.unwrap_or_default();
                e.chroma_key_enabled = chroma_on;
                c.effects = (!e.is_identity()).then_some(e);
            }
        });
    }
    if chroma_on {
        ui.horizontal(|ui| {
            for (name, preset) in [
                ("Green", Rgba::new(0.0, 0.694, 0.251, 1.0)),
                ("Blue", Rgba::new(0.0, 0.28, 0.73, 1.0)),
            ] {
                if color_swatch_button(ui, preset, name).clicked() {
                    let cid = clip_id.clone();
                    state.commit_edit("Set Chroma Key Color", |p| {
                        if let Some(c) = p.clip_mut(&cid) {
                            let mut e = c.effects.unwrap_or_default();
                            e.chroma_key_color = preset;
                            c.effects = Some(e);
                        }
                    });
                }
            }
        });
        let cid = clip_id.clone();
        inspector_slider(
            ui,
            state,
            tr(lang, TextKey::ChromaToleranceLabel),
            &mut fx.chroma_key_tolerance,
            0.05..=0.65,
            "",
            "Adjust Chroma Tolerance",
            move |p, v| {
                if let Some(c) = p.clip_mut(&cid) {
                    let mut e = c.effects.unwrap_or_default();
                    e.chroma_key_tolerance = v.clamp(0.02, 0.8);
                    c.effects = Some(e);
                }
            },
        );
    }

    ui.add_space(4.0);
    // Real-time GPU Delogo / Watermark Removal (up to 4 simultaneous regions per clip)
    let delogo_slot_get = |e: &ClipEffects, slot: usize| -> Option<DelogoRegion> {
        if slot == 0 {
            e.delogo
        } else {
            e.extra_delogos.get(slot - 1).copied().flatten()
        }
    };
    let delogo_slot_set = |e: &mut ClipEffects, slot: usize, val: Option<DelogoRegion>| {
        if slot == 0 {
            e.delogo = val;
        } else if let Some(entry) = e.extra_delogos.get_mut(slot - 1) {
            *entry = val;
        }
    };

    let active_regions = fx.all_delogos();
    let mut delogo_on = !active_regions.is_empty();
    ui.horizontal(|ui| {
        if ui
            .checkbox(&mut delogo_on, tr(lang, TextKey::DelogoToggle))
            .changed()
        {
            let cid = clip_id.clone();
            state.commit_edit("Toggle Watermark Removal", |p| {
                if let Some(c) = p.clip_mut(&cid) {
                    let mut e = c.effects.unwrap_or_default();
                    if delogo_on {
                        e.set_delogos(&[DelogoRegion::default()]);
                    } else {
                        e.set_delogos(&[]);
                    }
                    c.effects = (!e.is_identity()).then_some(e);
                }
            });
            if delogo_on {
                fx.set_delogos(&[DelogoRegion::default()]);
                state.active_delogo_slot = 0;
            } else {
                fx.set_delogos(&[]);
            }
        }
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

    if !fx.all_delogos().is_empty() {
        // Ensure active_delogo_slot points at an occupied slot (0..4)
        let mut active_slot = state.active_delogo_slot.min(3);
        if delogo_slot_get(&fx, active_slot).is_none() {
            active_slot = (0..4)
                .find(|&s| delogo_slot_get(&fx, s).is_some())
                .unwrap_or(0);
            state.active_delogo_slot = active_slot;
        }

        // Compact 4-slot Delogo switcher + Add/Remove buttons
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for slot in 0..4 {
                if delogo_slot_get(&fx, slot).is_some() {
                    let selected = slot == active_slot;
                    if ui
                        .selectable_label(selected, format!("#{}", slot + 1))
                        .clicked()
                    {
                        state.active_delogo_slot = slot;
                        active_slot = slot;
                    }
                }
            }
            if fx.all_delogos().len() < 4
                && ui
                    .small_button(tr(lang, TextKey::DelogoAddSlotBtn))
                    .clicked()
                && let Some(free_slot) = (0..4).find(|&s| delogo_slot_get(&fx, s).is_none())
            {
                // Place new slot at a smart distinct corner (TR, TL, BR, BL)
                let (nx, ny) = match free_slot {
                    0 => (0.78_f32, 0.04_f32),
                    1 => (0.02_f32, 0.02_f32),
                    2 => (0.78_f32, 0.86_f32),
                    _ => (0.02_f32, 0.86_f32),
                };
                let new_reg = DelogoRegion {
                    x: nx,
                    y: ny,
                    ..DelogoRegion::default()
                };
                let cid = clip_id.clone();
                state.commit_edit("Add Delogo Region", |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        delogo_slot_set(&mut e, free_slot, Some(new_reg));
                        c.effects = Some(e);
                    }
                });
                delogo_slot_set(&mut fx, free_slot, Some(new_reg));
                state.active_delogo_slot = free_slot;
                active_slot = free_slot;
            }
            if fx.all_delogos().len() > 1
                && ui
                    .small_button(tr(lang, TextKey::DelogoRemoveSlotBtn))
                    .clicked()
            {
                let cid = clip_id.clone();
                let slot_to_rm = active_slot;
                state.commit_edit("Remove Delogo Region", |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        delogo_slot_set(&mut e, slot_to_rm, None);
                        c.effects = (!e.is_identity()).then_some(e);
                    }
                });
                delogo_slot_set(&mut fx, slot_to_rm, None);
                if let Some(next_slot) = (0..4).find(|&s| delogo_slot_get(&fx, s).is_some()) {
                    state.active_delogo_slot = next_slot;
                    active_slot = next_slot;
                }
            }
        });

        if let Some(mut d) = delogo_slot_get(&fx, active_slot) {
            let mode_label = |m: DelogoMode| match m {
                DelogoMode::EdgeInpaint => tr(lang, TextKey::DelogoModeEdgeInpaint),
                DelogoMode::SoftBlur => tr(lang, TextKey::DelogoModeSoftBlur),
                DelogoMode::Mosaic => tr(lang, TextKey::DelogoModeMosaic),
            };
            let mut chosen_mode = d.mode;
            let extra_delogo_plugins: Vec<String> = state
                .installed_plugins
                .iter()
                .filter(|p| {
                    p.category == speech_engine::PluginCategory::Delogo
                        && !matches!(p.id.as_str(), "gpu_delogo" | "gpu_blur" | "gpu_mosaic")
                })
                .map(|p| {
                    if lang == Lang::ZhCn {
                        p.name_zh.clone().unwrap_or_else(|| p.name.clone())
                    } else {
                        p.name.clone()
                    }
                })
                .collect();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, TextKey::DelogoPluginLabel))
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                );
                egui::ComboBox::from_id_salt(("delogo_mode_combo", clip_id.as_str(), active_slot))
                    .width(155.0)
                    .selected_text(mode_label(chosen_mode))
                    .show_ui(ui, |ui| {
                        for m in [
                            DelogoMode::EdgeInpaint,
                            DelogoMode::SoftBlur,
                            DelogoMode::Mosaic,
                        ] {
                            ui.selectable_value(&mut chosen_mode, m, mode_label(m));
                        }
                        if !extra_delogo_plugins.is_empty() {
                            ui.separator();
                            for pname in &extra_delogo_plugins {
                                if ui.selectable_label(false, format!("+ {pname}")).clicked() {
                                    actions.open_plugins_modal = true;
                                }
                            }
                        }
                    });
            });
            if chosen_mode != d.mode {
                let cid = clip_id.clone();
                state.commit_edit("Set Delogo Mode", |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        let mut r = delogo_slot_get(&e, active_slot).unwrap_or_default();
                        r.mode = chosen_mode;
                        delogo_slot_set(&mut e, active_slot, Some(r));
                        c.effects = Some(e);
                    }
                });
                d.mode = chosen_mode;
            }

            // Quick 4-corner watermark position presets
            ui.horizontal(|ui| {
                for (label_key, px, py) in [
                    (TextKey::DelogoCornerTR, 0.78f32, 0.04f32),
                    (TextKey::DelogoCornerTL, 0.04, 0.04),
                    (TextKey::DelogoCornerBR, 0.78, 0.88),
                    (TextKey::DelogoCornerBL, 0.04, 0.88),
                ] {
                    if ui.small_button(tr(lang, label_key)).clicked() {
                        let cid = clip_id.clone();
                        state.commit_edit("Move Delogo Corner", |p| {
                            if let Some(c) = p.clip_mut(&cid) {
                                let mut e = c.effects.unwrap_or_default();
                                let mut r = delogo_slot_get(&e, active_slot).unwrap_or_default();
                                r.x = px;
                                r.y = py;
                                delogo_slot_set(&mut e, active_slot, Some(r));
                                c.effects = Some(e);
                            }
                        });
                    }
                }
            });

            let cid = clip_id.clone();
            inspector_slider(
                ui,
                state,
                tr(lang, TextKey::DelogoX),
                &mut d.x,
                0.0..=0.95,
                "",
                "Adjust Delogo X",
                move |p, v| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        let mut r = delogo_slot_get(&e, active_slot).unwrap_or_default();
                        r.x = v.clamp(0.0, 0.995);
                        delogo_slot_set(&mut e, active_slot, Some(r));
                        c.effects = Some(e);
                    }
                },
            );
            let cid = clip_id.clone();
            inspector_slider(
                ui,
                state,
                tr(lang, TextKey::DelogoY),
                &mut d.y,
                0.0..=0.95,
                "",
                "Adjust Delogo Y",
                move |p, v| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        let mut r = delogo_slot_get(&e, active_slot).unwrap_or_default();
                        r.y = v.clamp(0.0, 0.995);
                        delogo_slot_set(&mut e, active_slot, Some(r));
                        c.effects = Some(e);
                    }
                },
            );
            let cid = clip_id.clone();
            inspector_slider(
                ui,
                state,
                tr(lang, TextKey::DelogoW),
                &mut d.w,
                0.02..=0.60,
                "",
                "Adjust Delogo Width",
                move |p, v| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        let mut r = delogo_slot_get(&e, active_slot).unwrap_or_default();
                        r.w = v.clamp(0.004, 1.0);
                        delogo_slot_set(&mut e, active_slot, Some(r));
                        c.effects = Some(e);
                    }
                },
            );
            let cid = clip_id.clone();
            inspector_slider(
                ui,
                state,
                tr(lang, TextKey::DelogoH),
                &mut d.h,
                0.02..=0.40,
                "",
                "Adjust Delogo Height",
                move |p, v| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        let mut r = delogo_slot_get(&e, active_slot).unwrap_or_default();
                        r.h = v.clamp(0.004, 1.0);
                        delogo_slot_set(&mut e, active_slot, Some(r));
                        c.effects = Some(e);
                    }
                },
            );
            let cid = clip_id.clone();
            inspector_slider(
                ui,
                state,
                tr(lang, TextKey::DelogoFeather),
                &mut d.feather,
                0.002..=0.05,
                "",
                "Adjust Delogo Feather",
                move |p, v| {
                    if let Some(c) = p.clip_mut(&cid) {
                        let mut e = c.effects.unwrap_or_default();
                        let mut r = delogo_slot_get(&e, active_slot).unwrap_or_default();
                        r.feather = v.clamp(0.001, 0.08);
                        delogo_slot_set(&mut e, active_slot, Some(r));
                        c.effects = Some(e);
                    }
                },
            );
        }

        let has_asset = state
            .active_project()
            .clip(clip_id)
            .is_some_and(|c| c.asset_id.is_some());
        if has_asset {
            ui.add_space(4.0);
            let save_btn = egui::Button::new(
                RichText::new(tr(lang, TextKey::DelogoSaveToLibraryBtn))
                    .size(11.0)
                    .strong()
                    .color(theme::TEXT_PRIMARY),
            )
            .fill(theme::BG_ELEVATED)
            .stroke(Stroke::new(1.0, theme::ACCENT))
            .corner_radius(CornerRadius::same(4));
            if ui.add(save_btn).clicked() {
                actions.save_clip_delogo_to_library = Some(clip_id.clone());
            }
        }
    }
}

fn render_solid_color_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    color: Rgba,
) {
    let mut rgba = color.to_array();
    ui.horizontal(|ui| {
        let resp = ui.color_edit_button_rgba_unmultiplied(&mut rgba);
        let cid = clip_id.clone();
        coalesce_color_picker(ui, state, "solid_color_picker", &resp, "Change Solid Color", move |p| {
            if let Some(c) = p.clip_mut(&cid) {
                c.color = Rgba::new(rgba[0], rgba[1], rgba[2], rgba[3]);
            }
        });
        for &(name, preset) in &TEXT_COLOR_PRESETS {
            if color_swatch_button(ui, preset, name).clicked() {
                let cid = clip_id.clone();
                state.commit_edit("Change Solid Color", |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        c.color = preset;
                    }
                });
            }
        }
    });
}

fn render_fade_transition_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    clip: &project_model::Clip,
    lang: Lang,
) {
    let max_fade_s = ((clip.duration_us as f32) / (MICROS_PER_SEC as f32)).clamp(0.1, 10.0);

    let mut fade_in_s = (clip.fade_in_us as f32) / (MICROS_PER_SEC as f32);
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::FadeIn),
        &mut fade_in_s,
        0.0..=max_fade_s,
        "s",
        "Adjust Fade In",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                c.fade_in_us = ((v as f64) * (MICROS_PER_SEC as f64)).round() as i64;
                c.clamp_fades();
            }
        },
    );

    let mut fade_out_s = (clip.fade_out_us as f32) / (MICROS_PER_SEC as f32);
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::FadeOut),
        &mut fade_out_s,
        0.0..=max_fade_s,
        "s",
        "Adjust Fade Out",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                c.fade_out_us = ((v as f64) * (MICROS_PER_SEC as f64)).round() as i64;
                c.clamp_fades();
            }
        },
    );

    let current_curve = clip.fade_in_curve;
    let mut chosen_curve: Option<FadeCurve> = None;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::FadeCurveLabel))
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::ComboBox::from_id_salt("inspector_fade_curve")
                .selected_text(fade_curve_label(lang, current_curve))
                .width(120.0)
                .show_ui(ui, |ui| {
                    for curve in FadeCurve::ALL {
                        if ui
                            .selectable_label(current_curve == curve, fade_curve_label(lang, curve))
                            .clicked()
                        {
                            chosen_curve = Some(curve);
                        }
                    }
                });
        });
    });
    if let Some(curve) = chosen_curve {
        let cid = clip_id.clone();
        state.commit_edit("Change Fade Curve", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                c.fade_in_curve = curve;
                c.fade_out_curve = curve;
            }
        });
    }

    if clip.kind.is_transformable() {
        let cur_kind = clip
            .transition_in
            .map(|t| t.kind)
            .unwrap_or(TransitionKind::CrossDissolve);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (kind, key) in [
                (TransitionKind::CrossDissolve, TextKey::TransitionDissolve),
                (TransitionKind::WhipPan, TextKey::TransitionWhipPan),
                (TransitionKind::ZoomBlur, TextKey::TransitionZoomBlur),
            ] {
                let active = clip.transition_in.is_some() && cur_kind == kind;
                if ui
                    .add(
                        egui::Button::new(RichText::new(tr(lang, key)).size(10.5).color(
                            if active {
                                theme::ACCENT
                            } else {
                                theme::TEXT_PRIMARY
                            },
                        ))
                        .fill(if active {
                            theme::BG_ELEVATED
                        } else {
                            theme::BG_SURFACE
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if active { theme::ACCENT } else { theme::BORDER },
                        )),
                    )
                    .clicked()
                {
                    let cid = clip_id.clone();
                    state.commit_edit("Change Transition Style", |p| {
                        if let Some(c) = p.clip_mut(&cid) {
                            let dur = c.transition_in.map(|t| t.duration_us).unwrap_or(400_000);
                            c.transition_in = Some(Transition {
                                kind,
                                duration_us: dur,
                            });
                        }
                    });
                }
            }
        });

        let mut dissolve_s = clip
            .transition_in
            .map(|t| (t.duration_us as f32) / (MICROS_PER_SEC as f32))
            .unwrap_or(0.0);
        let cid = clip_id.clone();
        inspector_slider(
            ui,
            state,
            tr(lang, TextKey::CrossDissolveIn),
            &mut dissolve_s,
            0.0..=3.0,
            "s",
            "Adjust Transition Duration",
            move |p, v| {
                if let Some(c) = p.clip_mut(&cid) {
                    if v <= 0.005 {
                        c.transition_in = None;
                    } else {
                        let dur_us = ((v as f64) * (MICROS_PER_SEC as f64)).round() as i64;
                        let kind = c
                            .transition_in
                            .map(|t| t.kind)
                            .unwrap_or(TransitionKind::CrossDissolve);
                        c.transition_in = Some(Transition {
                            kind,
                            duration_us: dur_us.max(1),
                        });
                    }
                }
            },
        );
    }
}

fn text_animation_label(anim: TextAnimation, zh: bool) -> &'static str {
    match (zh, anim) {
        (true, TextAnimation::None) => "无动效",
        (false, TextAnimation::None) => "None",
        (true, TextAnimation::FadeUp) => "上滑渐显",
        (false, TextAnimation::FadeUp) => "Fade Up",
        (true, TextAnimation::PopBounce) => "弹性弹出",
        (false, TextAnimation::PopBounce) => "Pop Bounce",
        (true, TextAnimation::SlideLeft) => "右侧滑入",
        (false, TextAnimation::SlideLeft) => "Slide Left",
        (true, TextAnimation::BlurReveal) => "柔焦浮现",
        (false, TextAnimation::BlurReveal) => "Blur Reveal",
        (true, TextAnimation::ZoomIn) => "缓慢推近",
        (false, TextAnimation::ZoomIn) => "Zoom Drift",
    }
}

fn font_display_label(font_name: &str, zh: bool) -> String {
    let trimmed = font_name.trim();
    if trimmed.is_empty() {
        return if zh {
            "默认字体 (苹方)".to_string()
        } else {
            "Default (System CJK)".to_string()
        };
    }
    let catalog = discover_system_fonts();
    if let Some(entry) = catalog.iter().find(|e| {
        e.font_value.eq_ignore_ascii_case(trimmed)
            || e.path.to_string_lossy().eq_ignore_ascii_case(trimmed)
    }) {
        return entry.display_name.clone();
    }
    std::path::Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| trimmed.to_string())
}

/// Reusable searchable font dropdown + local `.ttf/.otf/.ttc` file picker for single or batch text clips.
fn render_font_selector(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id_salt: &str,
    current_font: &str,
    target_clips: &[ClipId],
    lang: Lang,
    actions: &mut UiActions,
) {
    let zh = lang == Lang::ZhCn;
    let current_label = font_display_label(current_font, zh);
    let catalog = discover_system_fonts();

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh { "字体" } else { "Font" })
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        let combo_w = (ui.available_width() - 60.0).max(105.0);
        egui::ComboBox::from_id_salt(id_salt)
            .width(combo_w)
            .selected_text(RichText::new(&current_label).size(11.0))
            .show_ui(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.font_search_query)
                        .desired_width(210.0)
                        .hint_text(if zh {
                            "搜索字体 (如 魏碑/行楷/宋体)..."
                        } else {
                            "Search fonts..."
                        }),
                );
                ui.separator();
                let q = state.font_search_query.trim().to_lowercase();
                let mut picked: Option<String> = None;
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        let default_lbl = if zh {
                            "默认字体 (系统苹方)"
                        } else {
                            "Default (System CJK)"
                        };
                        if (q.is_empty() || default_lbl.to_lowercase().contains(&q))
                            && ui
                                .selectable_label(current_font.trim().is_empty(), default_lbl)
                                .clicked()
                        {
                            picked = Some(String::new());
                        }
                        let mut shown_latin_sep = false;
                        for entry in catalog {
                            if !q.is_empty()
                                && !entry.display_name.to_lowercase().contains(&q)
                                && !entry.font_value.to_lowercase().contains(&q)
                            {
                                continue;
                            }
                            if !entry.is_cjk && !shown_latin_sep {
                                ui.separator();
                                shown_latin_sep = true;
                            }
                            let is_cur = current_font.trim().eq_ignore_ascii_case(&entry.font_value)
                                || current_font
                                    .trim()
                                    .eq_ignore_ascii_case(&entry.path.to_string_lossy());
                            if ui.selectable_label(is_cur, &entry.display_name).clicked() {
                                picked = Some(entry.font_value.clone());
                            }
                        }
                    });
                if let Some(new_font) = picked {
                    let ids = target_clips.to_vec();
                    state.commit_edit("Change Text Font", |p| {
                        for cid in &ids {
                            if let Some(c) = p.clip_mut(cid)
                                && c.kind == ClipKind::Text
                            {
                                c.text.font_name = new_font.clone();
                            }
                        }
                    });
                }
            });

        if ui
            .small_button(if zh { "文件…" } else { "File…" })
            .on_hover_text(if zh {
                "从本地选择 .ttf / .otf / .ttc 字体文件"
            } else {
                "Pick a local .ttf / .otf / .ttc font file"
            })
            .clicked()
        {
            actions.pick_font_for_clips = target_clips.to_vec();
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_text_section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    clip_id: &ClipId,
    track_id: &TrackId,
    track_badge: &str,
    text_style: &project_model::TextStyle,
    lang: Lang,
    actions: &mut UiActions,
) {
    let zh = lang == Lang::ZhCn;

    // Built-in Subtitle Style Preset selector
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh { "字幕预设" } else { "Preset" })
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        let active_preset = text_style
            .style_preset
            .as_deref()
            .and_then(SubtitleStylePreset::from_slug);
        let selected_label = active_preset
            .map(|p| subtitle_preset_label(p, zh))
            .unwrap_or(if zh { "自定义" } else { "Custom" });
        egui::ComboBox::from_id_salt("inspector_subtitle_preset")
            .width((ui.available_width() - 4.0).max(120.0))
            .selected_text(selected_label)
            .show_ui(ui, |ui| {
                for &preset in &SubtitleStylePreset::ALL {
                    if ui
                        .selectable_label(
                            active_preset == Some(preset),
                            subtitle_preset_label(preset, zh),
                        )
                        .clicked()
                    {
                        state.apply_subtitle_preset(std::slice::from_ref(clip_id), preset);
                    }
                }
            });
    });
    ui.add_space(4.0);

    ui.label(
        RichText::new(tr(lang, TextKey::TextContent))
            .size(11.5)
            .color(theme::TEXT_MUTED),
    );
    let owner = format!("inspector_text_content:{}", clip_id.as_str());
    let mut text_buf = text_style.text.clone();
    let text_resp = ui.add(
        egui::TextEdit::multiline(&mut text_buf)
            .id_salt(("inspector_text_content", clip_id.as_str()))
            .desired_rows(3)
            .desired_width(f32::INFINITY),
    );
    if text_resp.gained_focus() {
        state.begin_drag_edit_for(&owner);
    }
    if text_resp.changed() {
        if text_resp.lost_focus() && state.drag_owner() != Some(owner.as_str()) {
            state.update_subtitle_text(clip_id, text_buf.clone());
        } else {
            let cid = clip_id.clone();
            let next_text = text_buf.clone();
            state.update_drag_edit_for(&owner, |p| {
                if let Some(c) = p.clip_mut(&cid) {
                    c.text.text = next_text;
                }
            });
        }
    }
    if text_resp.lost_focus() {
        state.finish_drag_edit_for(&owner, "Edit Text");
    }

    ui.add_space(4.0);
    render_font_selector(
        ui,
        state,
        "inspector_text_font",
        &text_style.font_name,
        std::slice::from_ref(clip_id),
        lang,
        actions,
    );
    ui.add_space(2.0);

    let mut font_size = text_style.size;
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::FontSize),
        &mut font_size,
        24.0..=240.0,
        " px",
        "Adjust Font Size",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.size = v;
            }
        },
    );

    let mut bold = text_style.bold;
    if ui.checkbox(&mut bold, tr(lang, TextKey::Bold)).changed() {
        let cid = clip_id.clone();
        state.commit_edit("Toggle Bold", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.bold = bold;
            }
        });
    }

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::TextOrientation))
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        for (orient, key) in [
            (TextOrientation::Horizontal, TextKey::OrientationHorizontal),
            (TextOrientation::Vertical, TextKey::OrientationVertical),
        ] {
            let active = text_style.orientation == orient;
            if ui
                .add(
                    egui::Button::new(RichText::new(tr(lang, key)).size(11.0).color(if active {
                        Color32::WHITE
                    } else {
                        theme::TEXT_MUTED
                    }))
                    .fill(if active {
                        theme::ACCENT
                    } else {
                        theme::BG_SURFACE
                    })
                    .corner_radius(CornerRadius::same(4)),
                )
                .clicked()
                && !active
            {
                let cid = clip_id.clone();
                state.commit_edit("Change Text Direction", |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        c.text.orientation = orient;
                    }
                });
            }
        }
    });

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, TextKey::TextColor))
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        let mut rgba = text_style.color.to_array();
        let color_resp = ui.color_edit_button_rgba_unmultiplied(&mut rgba);
        let cid = clip_id.clone();
        coalesce_color_picker(ui, state, "text_color_picker", &color_resp, "Change Text Color", move |p| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.color = Rgba::new(rgba[0], rgba[1], rgba[2], rgba[3]);
            }
        });
        for &(name, preset) in &TEXT_COLOR_PRESETS {
            if color_swatch_button(ui, preset, name).clicked() {
                let cid = clip_id.clone();
                state.commit_edit("Change Text Color", |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        c.text.color = preset;
                    }
                });
            }
        }
    });

    let mut pos_x = text_style.x;
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::PositionX),
        &mut pos_x,
        0.0..=1.0,
        "",
        "Adjust Text X",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.x = v;
            }
        },
    );

    let mut pos_y = text_style.y;
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        tr(lang, TextKey::PositionY),
        &mut pos_y,
        0.0..=1.0,
        "",
        "Adjust Text Y",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.y = v;
            }
        },
    );

    // Text GPU animation preset (unified inside Inspector — no need to switch to Effects tab)
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh { "动效" } else { "Anim" })
                .size(11.5)
                .color(theme::TEXT_MUTED),
        );
        let cur_anim = text_style.animation;
        egui::ComboBox::from_id_salt("inspector_text_anim")
            .width((ui.available_width() - 4.0).max(110.0))
            .selected_text(text_animation_label(cur_anim, zh))
            .show_ui(ui, |ui| {
                for &anim in &TextAnimation::ALL {
                    if ui
                        .selectable_label(cur_anim == anim, text_animation_label(anim, zh))
                        .clicked()
                    {
                        let cid = clip_id.clone();
                        state.commit_edit("Change Text Animation", |p| {
                            if let Some(c) = p.clip_mut(&cid) {
                                c.text.animation = anim;
                            }
                        });
                    }
                }
            });
    });

    // Print / Editorial typography controls: tracking, controllable shadow, optional stroke, split columns
    let mut letter_spacing = text_style.letter_spacing;
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        if zh { "字距" } else { "Tracking" },
        &mut letter_spacing,
        -4.0..=30.0,
        " px",
        "Adjust Letter Spacing",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.letter_spacing = v;
            }
        },
    );

    let mut shadow_opacity = text_style.shadow_opacity;
    let cid = clip_id.clone();
    inspector_slider(
        ui,
        state,
        if zh { "投影强度" } else { "Shadow" },
        &mut shadow_opacity,
        0.0..=1.0,
        "",
        "Adjust Shadow Opacity",
        move |p, v| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.shadow_opacity = v;
            }
        },
    );

    // Optional outline stroke
    let mut stroke_enabled = text_style.stroke_color.is_some();
    ui.horizontal(|ui| {
        if ui
            .checkbox(&mut stroke_enabled, if zh { "文字描边" } else { "Stroke" })
            .changed()
        {
            let cid = clip_id.clone();
            state.commit_edit("Toggle Text Stroke", |p| {
                if let Some(c) = p.clip_mut(&cid) {
                    if stroke_enabled {
                        c.text.stroke_color = Some(Rgba::BLACK);
                        if c.text.stroke_width <= 0.0 {
                            c.text.stroke_width = 2.0;
                        }
                    } else {
                        c.text.stroke_color = None;
                    }
                }
            });
        }
        if let Some(scol) = text_style.stroke_color {
            let mut srgba = scol.to_array();
            let sresp = ui.color_edit_button_rgba_unmultiplied(&mut srgba);
            let cid = clip_id.clone();
            coalesce_color_picker(
                ui,
                state,
                "text_stroke_color",
                &sresp,
                "Change Stroke Color",
                move |p| {
                    if let Some(c) = p.clip_mut(&cid) {
                        c.text.stroke_color =
                            Some(Rgba::new(srgba[0], srgba[1], srgba[2], srgba[3]));
                    }
                },
            );
        }
    });
    if text_style.stroke_color.is_some() {
        let mut sw = text_style.stroke_width;
        let cid = clip_id.clone();
        inspector_slider(
            ui,
            state,
            if zh { "描边宽度" } else { "Stroke W" },
            &mut sw,
            0.5..=10.0,
            " px",
            "Adjust Stroke Width",
            move |p, v| {
                if let Some(c) = p.clip_mut(&cid) {
                    c.text.stroke_width = v;
                }
            },
        );
    }

    // SplitColumns phrase alignment toggle
    let mut is_split = text_style.layout == TextLayoutMode::SplitColumns;
    if ui
        .checkbox(
            &mut is_split,
            if zh {
                "分栏词组对齐 (SplitColumns)"
            } else {
                "Split-Column Alignment"
            },
        )
        .on_hover_text(if zh {
            "按逗号或 | 将主行与副行拆成等数词组，每组副行自动居中在对应主行下方"
        } else {
            "Split primary & secondary lines into phrase columns and center each pair automatically"
        })
        .changed()
    {
        let cid = clip_id.clone();
        let next_layout = if is_split {
            TextLayoutMode::SplitColumns
        } else {
            TextLayoutMode::Centered
        };
        state.commit_edit("Toggle Split Columns", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                c.text.layout = next_layout;
            }
        });
    }
    if text_style.layout == TextLayoutMode::SplitColumns {
        let mut col_gap = text_style.column_gap;
        let cid = clip_id.clone();
        inspector_slider(
            ui,
            state,
            if zh { "分栏间距" } else { "Col Gap" },
            &mut col_gap,
            12.0..=160.0,
            " px",
            "Adjust Column Gap",
            move |p, v| {
                if let Some(c) = p.clip_mut(&cid) {
                    c.text.column_gap = v;
                }
            },
        );
    }

    // Secondary Line (Pinyin / Translation) section
    ui.add_space(4.0);
    ui.separator();
    let mut has_sub = text_style.sub_line.is_some();
    if ui
        .checkbox(
            &mut has_sub,
            RichText::new(if zh {
                "副行（拼音 / 双语）"
            } else {
                "Secondary Line (Pinyin / Bilingual)"
            })
            .size(11.5)
            .strong(),
        )
        .changed()
    {
        let cid = clip_id.clone();
        state.commit_edit("Toggle Subtitle Sub-Line", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                if has_sub {
                    if c.text.sub_line.is_none() {
                        c.text.sub_line = Some(TextSubLine::default());
                    }
                } else {
                    c.text.sub_line = None;
                }
            }
        });
    }
    if let Some(ref sub) = text_style.sub_line {
        let sub_owner = format!("inspector_sub_text:{}", clip_id.as_str());
        let mut sub_buf = sub.text.clone();
        let sub_resp = ui.add(
            egui::TextEdit::singleline(&mut sub_buf)
                .id_salt(("inspector_sub_text", clip_id.as_str()))
                .hint_text(if zh {
                    "副行内容（分栏用 | 分隔）..."
                } else {
                    "Secondary text (use | for columns)..."
                })
                .desired_width(f32::INFINITY),
        );
        if sub_resp.gained_focus() {
            state.begin_drag_edit_for(&sub_owner);
        }
        if sub_resp.changed() {
            if sub_resp.lost_focus() && state.drag_owner() != Some(sub_owner.as_str()) {
                state.update_subtitle_sub_text(clip_id, sub_buf.clone());
            } else {
                let cid = clip_id.clone();
                let next_sub = sub_buf.clone();
                state.update_drag_edit_for(&sub_owner, |p| {
                    if let Some(c) = p.clip_mut(&cid)
                        && let Some(ref mut s) = c.text.sub_line
                    {
                        s.text = next_sub;
                        s.manual_override = true;
                    }
                });
            }
        }
        if sub_resp.lost_focus() {
            state.finish_drag_edit_for(&sub_owner, "Edit Subtitle Sub-Line");
        }

        ui.horizontal(|ui| {
            let mut locked = sub.manual_override;
            if ui
                .checkbox(
                    &mut locked,
                    RichText::new(if zh { "人工锁定" } else { "Manual Lock" }).size(10.5),
                )
                .on_hover_text(if zh {
                    "锁定后批量生成拼音不会覆盖本句副文本"
                } else {
                    "Prevents batch pinyin generation from overwriting this sub-line"
                })
                .changed()
            {
                state.toggle_subtitle_manual_override(clip_id);
            }
            if ui
                .small_button(if zh { "重新生成拼音" } else { "Gen Pinyin" })
                .clicked()
            {
                state.regenerate_pinyin_for_clip(clip_id);
            }
        });

        // Sub font selector
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if zh { "副行字体" } else { "Sub Font" })
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
            let mut sub_font_buf = sub.font_name.clone();
            let sf_owner = format!("inspector_sub_font:{}", clip_id.as_str());
            let sf_resp = ui.add(
                egui::TextEdit::singleline(&mut sub_font_buf)
                    .id_salt(("inspector_sub_font", clip_id.as_str()))
                    .hint_text("Georgia Bold / Helvetica Neue")
                    .desired_width(ui.available_width()),
            );
            if sf_resp.gained_focus() {
                state.begin_drag_edit_for(&sf_owner);
            }
            if sf_resp.changed() {
                let cid = clip_id.clone();
                let next_f = sub_font_buf.clone();
                state.update_drag_edit_for(&sf_owner, |p| {
                    if let Some(c) = p.clip_mut(&cid)
                        && let Some(ref mut s) = c.text.sub_line
                    {
                        s.font_name = next_f;
                    }
                });
            }
            if sf_resp.lost_focus() {
                state.finish_drag_edit_for(&sf_owner, "Change Sub-Line Font");
            }
        });

        let mut sub_size = sub.size;
        let cid = clip_id.clone();
        inspector_slider(
            ui,
            state,
            if zh { "副行字号" } else { "Sub Size" },
            &mut sub_size,
            12.0..=120.0,
            " px",
            "Adjust Sub-Line Size",
            move |p, v| {
                if let Some(c) = p.clip_mut(&cid)
                    && let Some(ref mut s) = c.text.sub_line
                {
                    s.size = v;
                }
            },
        );

        let mut sub_gap = sub.gap;
        let cid = clip_id.clone();
        inspector_slider(
            ui,
            state,
            if zh { "主副行距" } else { "Sub Gap" },
            &mut sub_gap,
            0.0..=64.0,
            " px",
            "Adjust Sub-Line Gap",
            move |p, v| {
                if let Some(c) = p.clip_mut(&cid)
                    && let Some(ref mut s) = c.text.sub_line
                {
                    s.gap = v;
                }
            },
        );

        let mut sub_ls = sub.letter_spacing;
        let cid = clip_id.clone();
        inspector_slider(
            ui,
            state,
            if zh { "副行字距" } else { "Sub Track" },
            &mut sub_ls,
            -2.0..=16.0,
            " px",
            "Adjust Sub-Line Tracking",
            move |p, v| {
                if let Some(c) = p.clip_mut(&cid)
                    && let Some(ref mut s) = c.text.sub_line
                {
                    s.letter_spacing = v;
                }
            },
        );

        let mut sub_bold = sub.bold;
        if ui
            .checkbox(&mut sub_bold, if zh { "副行加粗" } else { "Sub Bold" })
            .changed()
        {
            let cid = clip_id.clone();
            state.commit_edit("Toggle Sub-Line Bold", |p| {
                if let Some(c) = p.clip_mut(&cid)
                    && let Some(ref mut s) = c.text.sub_line
                {
                    s.bold = sub_bold;
                }
            });
        }

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if zh { "副行颜色" } else { "Sub Color" })
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
            let mut srgba = sub.color.to_array();
            let sresp = ui.color_edit_button_rgba_unmultiplied(&mut srgba);
            let cid = clip_id.clone();
            coalesce_color_picker(
                ui,
                state,
                "sub_line_color_picker",
                &sresp,
                "Change Sub-Line Color",
                move |p| {
                    if let Some(c) = p.clip_mut(&cid)
                        && let Some(ref mut s) = c.text.sub_line
                    {
                        s.color = Rgba::new(srgba[0], srgba[1], srgba[2], srgba[3]);
                    }
                },
            );
            for &(name, preset) in &SUB_COLOR_PRESETS {
                if color_swatch_button(ui, preset, name).clicked() {
                    let cid = clip_id.clone();
                    state.commit_edit("Change Sub-Line Color", |p| {
                        if let Some(c) = p.clip_mut(&cid)
                            && let Some(ref mut s) = c.text.sub_line
                        {
                            s.color = preset;
                        }
                    });
                }
            }
        });
    }

    // Background Band (Poster Paper Strip / Pill) section
    ui.add_space(4.0);
    ui.separator();
    let mut has_band = text_style.bg_band.is_some();
    if ui
        .checkbox(
            &mut has_band,
            RichText::new(if zh {
                "海报底带 / 胶囊背景"
            } else {
                "Background Band / Pill"
            })
            .size(11.5)
            .strong(),
        )
        .changed()
    {
        let cid = clip_id.clone();
        state.commit_edit("Toggle Text Background Band", |p| {
            if let Some(c) = p.clip_mut(&cid) {
                if has_band {
                    if c.text.bg_band.is_none() {
                        c.text.bg_band = Some(TextBgBand::default());
                    }
                } else {
                    c.text.bg_band = None;
                }
            }
        });
    }
    if let Some(ref band) = text_style.bg_band {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if zh { "底带模式" } else { "Mode" })
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
            for (mode, lbl) in [
                (
                    TextBgBandMode::FullWidth,
                    if zh { "通栏纸带" } else { "Full Width" },
                ),
                (TextBgBandMode::Pill, if zh { "圆角胶囊" } else { "Pill" }),
            ] {
                let active = band.mode == mode;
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
                        .corner_radius(CornerRadius::same(4)),
                    )
                    .clicked()
                    && !active
                {
                    let cid = clip_id.clone();
                    state.commit_edit("Change Band Mode", |p| {
                        if let Some(c) = p.clip_mut(&cid)
                            && let Some(ref mut b) = c.text.bg_band
                        {
                            b.mode = mode;
                        }
                    });
                }
            }
        });

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if zh { "底带颜色" } else { "Band Color" })
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
            let mut brgba = band.color.to_array();
            let bresp = ui.color_edit_button_rgba_unmultiplied(&mut brgba);
            let cid = clip_id.clone();
            coalesce_color_picker(
                ui,
                state,
                "bg_band_color_picker",
                &bresp,
                "Change Band Color",
                move |p| {
                    if let Some(c) = p.clip_mut(&cid)
                        && let Some(ref mut b) = c.text.bg_band
                    {
                        b.color = Rgba::new(brgba[0], brgba[1], brgba[2], brgba[3]);
                    }
                },
            );
            for &(name, preset) in &BAND_COLOR_PRESETS {
                if color_swatch_button(ui, preset, name).clicked() {
                    let cid = clip_id.clone();
                    state.commit_edit("Change Band Color", |p| {
                        if let Some(c) = p.clip_mut(&cid)
                            && let Some(ref mut b) = c.text.bg_band
                        {
                            b.color = preset;
                        }
                    });
                }
            }
        });

        let mut use_fixed = band.fixed_y_range.is_some();
        if band.mode == TextBgBandMode::FullWidth
            && ui
                .checkbox(
                    &mut use_fixed,
                    if zh {
                        "固定垂直区间（贴合 16:9 底部纸条）"
                    } else {
                        "Fixed Y Range (frame-locked)"
                    },
                )
                .changed()
        {
            let cid = clip_id.clone();
            state.commit_edit("Toggle Fixed Band Y Range", |p| {
                if let Some(c) = p.clip_mut(&cid)
                    && let Some(ref mut b) = c.text.bg_band
                {
                    b.fixed_y_range = if use_fixed {
                        Some((0.5865, 0.6583))
                    } else {
                        None
                    };
                }
            });
        }

        if let Some((fy0, fy1)) = band.fixed_y_range {
            let mut y0 = fy0;
            let cid = clip_id.clone();
            inspector_slider(
                ui,
                state,
                if zh { "上边缘 Y0" } else { "Top Y0" },
                &mut y0,
                0.0..=1.0,
                "",
                "Adjust Band Y0",
                move |p, v| {
                    if let Some(c) = p.clip_mut(&cid)
                        && let Some(ref mut b) = c.text.bg_band
                    {
                        let cur_y1 = b.fixed_y_range.map(|(_, y1)| y1).unwrap_or(0.6583);
                        b.fixed_y_range = Some((v.min(cur_y1), cur_y1));
                    }
                },
            );
            let mut y1 = fy1;
            let cid = clip_id.clone();
            inspector_slider(
                ui,
                state,
                if zh { "下边缘 Y1" } else { "Bottom Y1" },
                &mut y1,
                0.0..=1.0,
                "",
                "Adjust Band Y1",
                move |p, v| {
                    if let Some(c) = p.clip_mut(&cid)
                        && let Some(ref mut b) = c.text.bg_band
                    {
                        let cur_y0 = b.fixed_y_range.map(|(y0, _)| y0).unwrap_or(0.5865);
                        b.fixed_y_range = Some((cur_y0, v.max(cur_y0)));
                    }
                },
            );
        } else {
            let mut pad_y = band.pad_y;
            let cid = clip_id.clone();
            inspector_slider(
                ui,
                state,
                if zh { "上下内边距" } else { "Band Pad Y" },
                &mut pad_y,
                0.0..=60.0,
                " px",
                "Adjust Band Pad Y",
                move |p, v| {
                    if let Some(c) = p.clip_mut(&cid)
                        && let Some(ref mut b) = c.text.bg_band
                    {
                        b.pad_y = v;
                    }
                },
            );
        }
    }

    // Track-scoped style sync: applies font, size, bold, color, position, animation & fades
    // ONLY to other text clips on the SAME track (never corrupting separate prologue/title tracks!).
    let same_track_others = state
        .active_project()
        .clips
        .iter()
        .filter(|c| c.kind == ClipKind::Text && &c.track_id == track_id && &c.id != clip_id)
        .count();
    if same_track_others > 0 {
        ui.add_space(6.0);
        let total_on_track = same_track_others + 1;
        let sync_lbl = if zh {
            format!("应用样式到 {track_badge} 本轨全部 ({total_on_track} 条)")
        } else {
            format!("Apply Style to All on {track_badge} ({total_on_track})")
        };
        if ui
            .add(
                egui::Button::new(RichText::new(sync_lbl).size(11.0).color(theme::TEXT_PRIMARY))
                    .min_size(Vec2::new(ui.available_width(), 24.0))
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text(if zh {
                "仅将当前片段的字体、字号、颜色、位置、动效与淡入淡出同步到同一轨道的其他字幕（不会影响其他文字轨）"
            } else {
                "Sync font, size, color, position, animation & fades only to other text clips on this track"
            })
            .clicked()
        {
            let n = state.sync_text_style_to_track(clip_id);
            if n > 0 {
                state.status_message = Some(if zh {
                    format!("已将样式同步到 {track_badge} 轨道其余 {n} 条字幕")
                } else {
                    format!("Synced style to {n} other clips on {track_badge}")
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn inspector_slider(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    suffix: &str,
    undo_label: &str,
    apply: impl FnOnce(&mut Project, f32),
) {
    inspector_slider_impl(ui, state, label, value, range, suffix, undo_label, false, apply);
}

#[allow(clippy::too_many_arguments)]
fn inspector_slider_from_baseline(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    suffix: &str,
    undo_label: &str,
    apply: impl FnOnce(&mut Project, f32),
) {
    inspector_slider_impl(ui, state, label, value, range, suffix, undo_label, true, apply);
}

#[allow(clippy::too_many_arguments)]
fn inspector_slider_impl(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    suffix: &str,
    undo_label: &str,
    from_baseline: bool,
    apply: impl FnOnce(&mut Project, f32),
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.5).color(theme::TEXT_MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut slider = egui::Slider::new(value, range)
                .clamping(SliderClamping::Edits)
                .max_decimals(2);
            if !suffix.is_empty() {
                slider = slider.suffix(suffix);
            }
            let resp = ui.add(slider);
            let event = CoalescedEvent::from_response(&resp);
            let next_val = *value;
            let owner = format!("inspector_slider:{undo_label}");
            apply_coalesced_edit_for(state, &owner, event, undo_label, from_baseline, |p| {
                apply(p, next_val);
            });
        });
    });
}

fn coalesce_color_picker(
    ui: &egui::Ui,
    state: &mut EditorState,
    id_salt: &str,
    resp: &egui::Response,
    undo_label: &str,
    apply: impl FnOnce(&mut Project),
) {
    let active_id = ui.make_persistent_id(id_salt);
    let was_active = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(active_id))
        .unwrap_or(false);
    let pointer_down = ui.input(|i| i.pointer.any_down());

    if resp.changed() {
        if pointer_down || was_active {
            state.update_drag_edit_for(id_salt, apply);
            ui.ctx().data_mut(|d| d.insert_temp(active_id, true));
        } else {
            state.commit_edit(undo_label, apply);
        }
    } else if was_active && !pointer_down {
        state.finish_drag_edit_for(id_salt, undo_label);
        ui.ctx().data_mut(|d| d.insert_temp(active_id, false));
    }
}

fn color_swatch_button(ui: &mut egui::Ui, rgba: Rgba, tooltip: &str) -> egui::Response {
    let color = Color32::from_rgba_unmultiplied(
        (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        255,
    );
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(3), color);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    resp.on_hover_text(tooltip)
}

fn look_display_label(lang: Lang, look: LookId) -> &'static str {
    match look {
        LookId::None => tr(lang, TextKey::LookNone),
        other => other.display_name(),
    }
}

fn fade_curve_label(lang: Lang, curve: FadeCurve) -> &'static str {
    match curve {
        FadeCurve::Linear => tr(lang, TextKey::FadeCurveLinear),
        FadeCurve::EaseIn => tr(lang, TextKey::FadeCurveEaseIn),
        FadeCurve::EaseOut => tr(lang, TextKey::FadeCurveEaseOut),
        FadeCurve::Smooth => tr(lang, TextKey::FadeCurveSmooth),
    }
}

/// Renders the multi-clip segment inspector when 2 or more clips are selected,
/// allowing batch text styling (for selected Text clips) and Group Speed scaling.
fn render_multi_selection_inspector(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    actions: &mut UiActions,
) {
    let lang = state.lang;
    let zh = lang == Lang::ZhCn;
    let (count, start_us, end_us, fps, text_clip_ids, first_text_style) = {
        let p = state.active_project();
        let selected: Vec<&project_model::Clip> = state
            .selected_clips
            .iter()
            .filter_map(|id| p.clip(id))
            .collect();
        let lo = selected.iter().map(|c| c.start_us).min().unwrap_or(0);
        let hi = selected.iter().map(|c| c.end_us()).max().unwrap_or(lo);
        let text_clips: Vec<&project_model::Clip> = selected
            .iter()
            .copied()
            .filter(|c| c.kind == ClipKind::Text)
            .collect();
        let text_ids: Vec<ClipId> = text_clips.iter().map(|c| c.id.clone()).collect();
        let first_style = text_clips.first().map(|c| c.text.clone());
        (selected.len(), lo, hi, p.fps, text_ids, first_style)
    };
    let span_s = (end_us - start_us).max(0) as f64 / MICROS_PER_SEC as f64;

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh {
                format!("已选 {count} 个片段")
            } else {
                format!("{count} Clips Selected")
            })
            .size(13.5)
            .strong()
            .color(theme::TEXT_PRIMARY),
        );
    });
    ui.label(
        RichText::new(format!(
            "{} → {}  ({span_s:.2}s)",
            EditorState::format_timecode(start_us, fps),
            EditorState::format_timecode(end_us, fps),
        ))
        .size(10.5)
        .monospace()
        .color(theme::TEXT_MUTED),
    );
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);

    // Batch Text / Subtitle Style section whenever 1+ selected clips are ClipKind::Text
    if let Some(ref sample) = first_text_style
        && !text_clip_ids.is_empty()
    {
        let text_n = text_clip_ids.len();
        let batch_title = if zh {
            format!("批量文字样式 ({text_n} 条)")
        } else {
            format!("Batch Text Style ({text_n})")
        };
        section_header(ui, &batch_title, None);

        // Batch subtitle style preset selector
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if zh { "字幕预设" } else { "Preset" })
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
            );
            let active_preset = sample
                .style_preset
                .as_deref()
                .and_then(SubtitleStylePreset::from_slug);
            let selected_label = active_preset
                .map(|p| subtitle_preset_label(p, zh))
                .unwrap_or(if zh { "自定义" } else { "Custom" });
            egui::ComboBox::from_id_salt("inspector_batch_subtitle_preset")
                .width((ui.available_width() - 4.0).max(110.0))
                .selected_text(selected_label)
                .show_ui(ui, |ui| {
                    for &preset in &SubtitleStylePreset::ALL {
                        if ui
                            .selectable_label(
                                active_preset == Some(preset),
                                subtitle_preset_label(preset, zh),
                            )
                            .clicked()
                        {
                            state.apply_subtitle_preset(&text_clip_ids, preset);
                        }
                    }
                });
        });

        render_font_selector(
            ui,
            state,
            "inspector_batch_text_font",
            &sample.font_name,
            &text_clip_ids,
            lang,
            actions,
        );
        ui.add_space(2.0);

        let mut batch_size = sample.size;
        let ids_sz = text_clip_ids.clone();
        inspector_slider(
            ui,
            state,
            tr(lang, TextKey::FontSize),
            &mut batch_size,
            24.0..=240.0,
            " px",
            "Batch Font Size",
            move |p, v| {
                for cid in &ids_sz {
                    if let Some(c) = p.clip_mut(cid)
                        && c.kind == ClipKind::Text
                    {
                        c.text.size = v;
                    }
                }
            },
        );

        let mut batch_bold = sample.bold;
        if ui.checkbox(&mut batch_bold, tr(lang, TextKey::Bold)).changed() {
            let ids = text_clip_ids.clone();
            state.commit_edit("Batch Toggle Bold", |p| {
                for cid in &ids {
                    if let Some(c) = p.clip_mut(cid)
                        && c.kind == ClipKind::Text
                    {
                        c.text.bold = batch_bold;
                    }
                }
            });
        }

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, TextKey::TextOrientation))
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
            );
            for (orient, key) in [
                (TextOrientation::Horizontal, TextKey::OrientationHorizontal),
                (TextOrientation::Vertical, TextKey::OrientationVertical),
            ] {
                let active = sample.orientation == orient;
                if ui
                    .add(
                        egui::Button::new(RichText::new(tr(lang, key)).size(11.0).color(
                            if active {
                                Color32::WHITE
                            } else {
                                theme::TEXT_MUTED
                            },
                        ))
                        .fill(if active {
                            theme::ACCENT
                        } else {
                            theme::BG_SURFACE
                        })
                        .corner_radius(CornerRadius::same(4)),
                    )
                    .clicked()
                {
                    let ids = text_clip_ids.clone();
                    state.commit_edit("Batch Change Text Direction", |p| {
                        for cid in &ids {
                            if let Some(c) = p.clip_mut(cid)
                                && c.kind == ClipKind::Text
                            {
                                c.text.orientation = orient;
                            }
                        }
                    });
                }
            }
        });

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, TextKey::TextColor))
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
            );
            let mut rgba = sample.color.to_array();
            let color_resp = ui.color_edit_button_rgba_unmultiplied(&mut rgba);
            let ids_col = text_clip_ids.clone();
            coalesce_color_picker(
                ui,
                state,
                "batch_text_color_picker",
                &color_resp,
                "Batch Text Color",
                move |p| {
                    for cid in &ids_col {
                        if let Some(c) = p.clip_mut(cid)
                            && c.kind == ClipKind::Text
                        {
                            c.text.color = Rgba::new(rgba[0], rgba[1], rgba[2], rgba[3]);
                        }
                    }
                },
            );
            for &(name, preset) in &TEXT_COLOR_PRESETS {
                if color_swatch_button(ui, preset, name).clicked() {
                    let ids = text_clip_ids.clone();
                    state.commit_edit("Batch Text Color", |p| {
                        for cid in &ids {
                            if let Some(c) = p.clip_mut(cid)
                                && c.kind == ClipKind::Text
                            {
                                c.text.color = preset;
                            }
                        }
                    });
                }
            }
        });

        let mut batch_y = sample.y;
        let ids_y = text_clip_ids.clone();
        inspector_slider(
            ui,
            state,
            tr(lang, TextKey::PositionY),
            &mut batch_y,
            0.0..=1.0,
            "",
            "Batch Text Y",
            move |p, v| {
                for cid in &ids_y {
                    if let Some(c) = p.clip_mut(cid)
                        && c.kind == ClipKind::Text
                    {
                        c.text.y = v;
                    }
                }
            },
        );

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if zh { "动效" } else { "Anim" })
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
            );
            let cur_anim = sample.animation;
            egui::ComboBox::from_id_salt("inspector_batch_text_anim")
                .width((ui.available_width() - 4.0).max(110.0))
                .selected_text(text_animation_label(cur_anim, zh))
                .show_ui(ui, |ui| {
                    for &anim in &TextAnimation::ALL {
                        if ui
                            .selectable_label(cur_anim == anim, text_animation_label(anim, zh))
                            .clicked()
                        {
                            let ids = text_clip_ids.clone();
                            state.commit_edit("Batch Text Animation", |p| {
                                for cid in &ids {
                                    if let Some(c) = p.clip_mut(cid)
                                        && c.kind == ClipKind::Text
                                    {
                                        c.text.animation = anim;
                                    }
                                }
                            });
                        }
                    }
                });
        });

        let mut batch_shadow = sample.shadow_opacity;
        let ids_sh = text_clip_ids.clone();
        inspector_slider(
            ui,
            state,
            if zh { "投影强度" } else { "Shadow" },
            &mut batch_shadow,
            0.0..=1.0,
            "",
            "Batch Shadow Opacity",
            move |p, v| {
                for cid in &ids_sh {
                    if let Some(c) = p.clip_mut(cid)
                        && c.kind == ClipKind::Text
                    {
                        c.text.shadow_opacity = v;
                    }
                }
            },
        );

        let mut batch_band = sample.bg_band.is_some();
        if ui
            .checkbox(
                &mut batch_band,
                if zh {
                    "启用海报纸带底条"
                } else {
                    "Enable Poster Bg Band"
                },
            )
            .changed()
        {
            let ids = text_clip_ids.clone();
            state.commit_edit("Batch Toggle Text Bg Band", |p| {
                for cid in &ids {
                    if let Some(c) = p.clip_mut(cid)
                        && c.kind == ClipKind::Text
                    {
                        c.text.bg_band = if batch_band {
                            Some(TextBgBand {
                                fixed_y_range: Some((0.5865, 0.6583)),
                                ..TextBgBand::default()
                            })
                        } else {
                            None
                        };
                    }
                }
            });
        }

        if let Some(first_id) = text_clip_ids.first()
            && text_clip_ids.len() > 1
        {
            ui.add_space(4.0);
            let sync_sel_lbl = if zh {
                format!("将首条完整样式同步到当前选中 ({text_n} 条)")
            } else {
                format!("Sync First Clip Style to Selected ({text_n})")
            };
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(sync_sel_lbl)
                            .size(11.0)
                            .color(theme::TEXT_PRIMARY),
                    )
                    .min_size(Vec2::new(ui.available_width(), 24.0))
                    .fill(theme::BG_SURFACE)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(5)),
                )
                .clicked()
            {
                let n = state.sync_text_style_to_selection(first_id);
                if n > 0 {
                    state.status_message = Some(if zh {
                        format!("已将样式同步到所选其余 {n} 条字幕")
                    } else {
                        format!("Synced style to {n} other selected subtitle(s)")
                    });
                }
            }
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
    }

    section_header(
        ui,
        if zh {
            "整段整体倍速"
        } else {
            "Segment Group Speed"
        },
        None,
    );
    ui.label(
        RichText::new(if zh {
            "同步缩放选中区域内的视频、音频、图片与文字，自动保持相对对齐并波纹顺移后续片段"
        } else {
            "Proportionally scales video, audio, images & text in the selection while preserving sync"
        })
        .size(10.5)
        .color(theme::TEXT_MUTED),
    );
    ui.add_space(6.0);

    // Quick relative multiplier chips
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for (label, factor) in [
            ("0.5x", 0.5_f64),
            ("0.75x", 0.75_f64),
            ("1.25x", 1.25_f64),
            ("1.5x", 1.5_f64),
            ("2x", 2.0_f64),
            ("3x", 3.0_f64),
            ("4x", 4.0_f64),
        ] {
            let btn = egui::Button::new(RichText::new(label).size(11.0).color(theme::TEXT_PRIMARY))
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::BORDER))
                .corner_radius(CornerRadius::same(4));
            if ui.add(btn).clicked() {
                let ids = state.selected_clips.clone();
                state.commit_edit(format!("Group Speed {label}"), |p| {
                    p.scale_clips_group_speed(&ids, factor);
                });
            }
        }
    });

    ui.add_space(8.0);

    // Custom multiplier slider + Apply button
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if zh { "倍率" } else { "Factor" })
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        ui.add(
            egui::Slider::new(&mut state.group_speed_factor, 0.25..=4.0)
                .step_by(0.05)
                .suffix("x"),
        );
    });
    ui.add_space(4.0);

    ui.horizontal(|ui| {
        let apply_lbl = if zh {
            format!("应用 {:.2}x 整体倍速", state.group_speed_factor)
        } else {
            format!("Apply {:.2}x Group Speed", state.group_speed_factor)
        };
        if ui
            .add(
                egui::Button::new(RichText::new(apply_lbl).size(11.5).color(Color32::WHITE))
                    .fill(theme::ACCENT)
                    .corner_radius(CornerRadius::same(5)),
            )
            .clicked()
        {
            let ids = state.selected_clips.clone();
            let factor = f64::from(state.group_speed_factor);
            state.commit_edit(format!("Group Speed {factor:.2}x"), |p| {
                p.scale_clips_group_speed(&ids, factor);
            });
        }
    });

    ui.add_space(6.0);
    if ui
        .add(
            egui::Button::new(
                RichText::new(if zh {
                    "重置选中片段速度为 1.0x"
                } else {
                    "Reset Selected Speed to 1.0x"
                })
                .size(11.0)
                .color(theme::TEXT_PRIMARY),
            )
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .corner_radius(CornerRadius::same(5)),
        )
        .clicked()
    {
        let ids = state.selected_clips.clone();
        state.commit_edit("Reset Group Speed 1.0x", |p| {
            p.set_clips_speed(&ids, 1.0);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use project_model::{Clip, ClipKind, Project, SvgTemplateBinding};
    use serde_json::json;

    use super::*;

    fn make_state_with_template_clip(binding: SvgTemplateBinding) -> (EditorState, ClipId) {
        let mut state = EditorState::new();
        let mut project = Project::new("Template Test");
        project.width = 1080;
        project.height = 1920;
        let v1 = project.video_tracks[0].id.clone();
        let mut clip = Clip::new(v1, ClipKind::Image, None, 0, 5_000_000);
        clip.svg_template = Some(binding);
        let clip_id = clip.id.clone();
        project.clips.push(clip);
        state.history = project_model::ProjectHistory::new(project);
        state.selected_clips.insert(clip_id.clone());
        state.show_inspector = true;
        (state, clip_id)
    }

    #[test]
    fn inspector_renders_svg_template_editor_in_both_languages() {
        let ctx = egui::Context::default();
        let cinema_binding = SvgTemplateBinding {
            template: "cinema_frame".to_string(),
            preset: Some("cream".to_string()),
            width: 1080,
            height: 1920,
            params: BTreeMap::from([
                ("eyebrow".to_string(), json!("夏日单曲 · 试听")),
                ("title".to_string(), json!("夏夜公路")),
                ("subtitle".to_string(), json!("一脚油门")),
                ("motto".to_string(), json!("夏风吹过篱笆")),
                ("seal_text".to_string(), json!("测试印章")),
                ("sparkles".to_string(), json!(true)),
            ]),
        };
        let story_binding = SvgTemplateBinding {
            template: "story_card".to_string(),
            preset: Some("paper_prologue".to_string()),
            width: 1080,
            height: 1920,
            params: BTreeMap::from([
                ("eyebrow".to_string(), json!("序")),
                ("lines".to_string(), json!(["第一行", "第二行"])),
                ("seal_text".to_string(), json!("测试印章")),
                ("scrim_opacity".to_string(), json!(0.6)),
            ]),
        };

        for binding in [cinema_binding, story_binding] {
            for lang in [Lang::ZhCn, Lang::En] {
                let (mut state, clip_id) = make_state_with_template_clip(binding.clone());
                state.lang = lang;
                let mut actions = UiActions::default();

                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::SidePanel::right("test_inspector")
                        .default_width(300.0)
                        .show(ctx, |ui| {
                            show_with_actions(ui, &mut state, &mut actions);
                        });
                });

                assert!(
                    !state.history.can_undo(),
                    "rendering template editor must not push Undo entries"
                );
                let draft = state
                    .template_editor_draft
                    .as_ref()
                    .expect("draft should sync to selected template clip");
                assert_eq!(draft.clip_id, clip_id);
                assert_eq!(draft.template, binding.template);
                assert!(actions.apply_clip_template.is_none());
            }
        }
    }

    #[test]
    fn apply_clip_template_update_is_atomic_undo_and_resyncs_draft() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "colliecut_gui_template_apply_test_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let binding = SvgTemplateBinding {
            template: "cinema_frame".to_string(),
            preset: Some("cream".to_string()),
            width: 1080,
            height: 1920,
            params: BTreeMap::from([("title".to_string(), json!("原标题"))]),
        };
        let (mut state, clip_id) = make_state_with_template_clip(binding);
        state.project_path = Some(dir.join("test.ccut.json"));
        state.lang = Lang::ZhCn;

        let patch = BTreeMap::from([
            ("title".to_string(), json!("改后标题")),
            ("theme".to_string(), json!("dark")),
        ]);
        let (svg_path, _warnings) = state
            .apply_clip_template_update(&clip_id, Some("dark".to_string()), &patch)
            .expect("apply_clip_template_update should succeed");

        assert!(svg_path.starts_with(dir.join("cards")));
        assert!(svg_path.is_file());
        assert_eq!(state.history.undo_len(), 1);
        assert_eq!(
            state
                .active_project()
                .clip(&clip_id)
                .unwrap()
                .svg_template
                .as_ref()
                .unwrap()
                .params
                .get("title")
                .and_then(|v| v.as_str()),
            Some("改后标题")
        );
        let new_asset_id = state
            .active_project()
            .clip(&clip_id)
            .unwrap()
            .asset_id
            .clone()
            .expect("asset_id set");
        assert!(state.asset_cache.still_thumbs.contains_key(&new_asset_id));

        // Undo must revert atomically and headless render must resync the draft back to "原标题"
        assert!(state.undo());
        assert_eq!(
            state
                .active_project()
                .clip(&clip_id)
                .unwrap()
                .svg_template
                .as_ref()
                .unwrap()
                .params
                .get("title")
                .and_then(|v| v.as_str()),
            Some("原标题")
        );

        let ctx = egui::Context::default();
        let mut actions = UiActions::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::SidePanel::right("test_inspector_undo")
                .default_width(300.0)
                .show(ctx, |ui| {
                    show_with_actions(ui, &mut state, &mut actions);
                });
        });
        assert_eq!(
            state
                .template_editor_draft
                .as_ref()
                .and_then(|d| d.string_fields.get("title"))
                .map(String::as_str),
            Some("原标题")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspector_renders_external_custom_template_dynamically() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "colliecut_gui_ext_template_test_{}_{}",
            std::process::id(),
            nanos
        ));
        let tpl_dir = dir.join("templates");
        std::fs::create_dir_all(&tpl_dir).unwrap();
        std::fs::write(
            tpl_dir.join("my_badge.json"),
            r##"{
                "id": "my_badge",
                "name": "Channel Badge",
                "name_zh": "频道角标",
                "kind": "overlay",
                "default_width": 1080,
                "default_height": 1920,
                "presets": { "dark": { "bg_color": "#111111" } },
                "params": [
                    { "name": "title", "type": "string", "label": "标题", "default": "默认标题", "required": true },
                    { "name": "lines", "type": "multiline", "label": "正文", "default": "A\nB" },
                    { "name": "bg_color", "type": "color", "label": "背景色", "default": "#222222" },
                    { "name": "show_icon", "type": "bool", "label": "图标", "default": true },
                    { "name": "opacity", "type": "number", "label": "透明度", "default": 0.85 }
                ]
            }"##,
        )
        .unwrap();
        std::fs::write(
            tpl_dir.join("my_badge.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1080" height="1920" viewBox="0 0 1080 1920"><rect width="1080" height="1920" fill="{{bg_color}}"/><text x="540" y="200">{{title}}</text><text x="540" y="300">{{lines_tspan:x=540,dy=48}}</text></svg>"#,
        )
        .unwrap();

        let binding = SvgTemplateBinding {
            template: "my_badge".to_string(),
            preset: Some("dark".to_string()),
            width: 1080,
            height: 1920,
            params: BTreeMap::from([("title".to_string(), json!("定制角标"))]),
        };
        let (mut state, clip_id) = make_state_with_template_clip(binding);
        state.project_path = Some(dir.join("proj.ccut.json"));

        let ctx = egui::Context::default();
        let mut actions = UiActions::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::SidePanel::right("test_inspector_ext")
                .default_width(300.0)
                .show(ctx, |ui| {
                    show_with_actions(ui, &mut state, &mut actions);
                });
        });

        let draft = state
            .template_editor_draft
            .as_ref()
            .expect("external template draft synced");
        assert!(draft.descriptor.is_some());
        assert_eq!(
            draft.string_fields.get("title").map(String::as_str),
            Some("定制角标")
        );
        assert_eq!(
            draft.string_fields.get("bg_color").map(String::as_str),
            Some("#111111")
        );
        assert_eq!(draft.bool_fields.get("show_icon"), Some(&true));
        assert_eq!(draft.number_fields.get("opacity"), Some(&0.85));

        let (preset, patch) = draft.build_params_patch();
        assert_eq!(patch.get("opacity"), Some(&json!(0.85)));
        let (svg_path, _) = state
            .apply_clip_template_update(&clip_id, preset, &patch)
            .expect("apply external template update");
        assert!(svg_path.is_file());
        let svg_xml = std::fs::read_to_string(&svg_path).unwrap();
        assert!(svg_xml.contains("定制角标"));
        assert!(svg_xml.contains("#111111"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspector_clears_template_draft_when_switching_to_non_template_clip() {
        let mut state = EditorState::new();
        let mut project = Project::new("Draft Clearing Test");
        project.width = 1080;
        project.height = 1920;
        let v1 = project.video_tracks[0].id.clone();

        let mut tpl_clip = Clip::new(v1.clone(), ClipKind::Image, None, 0, 5_000_000);
        tpl_clip.svg_template = Some(SvgTemplateBinding {
            template: "cinema_frame".to_string(),
            preset: Some("cream".to_string()),
            width: 1080,
            height: 1920,
            params: BTreeMap::from([("title".to_string(), json!("原始标题"))]),
        });
        let tpl_id = tpl_clip.id.clone();

        let video_clip = Clip::new(v1, ClipKind::Video, None, 5_000_000, 5_000_000);
        let video_id = video_clip.id.clone();

        project.clips.push(tpl_clip);
        project.clips.push(video_clip);
        state.history = project_model::ProjectHistory::new(project);
        state.select_clip(&tpl_id, false, false);

        let ctx = egui::Context::default();
        let mut actions = UiActions::default();

        // 1. Render Template A -> draft syncs to "原始标题"
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::SidePanel::right("test_switch_1")
                .default_width(300.0)
                .show(ctx, |ui| {
                    show_with_actions(ui, &mut state, &mut actions);
                });
        });
        {
            let draft = state
                .template_editor_draft
                .as_mut()
                .expect("draft synced for Template A");
            assert_eq!(
                draft.string_fields.get("title").map(String::as_str),
                Some("原始标题")
            );
            // Simulate uncommitted typing
            draft
                .string_fields
                .insert("title".to_string(), "未提交草稿".to_string());
            draft.dirty = true;
        }

        // 2. Switch to non-template Video B -> draft must clear
        state.select_clip(&video_id, false, false);
        assert!(
            state.template_editor_draft.is_none(),
            "selecting a non-template clip should clear draft immediately"
        );
        // Also verify Inspector clears a stale draft even if selected_clips was mutated directly
        state.template_editor_draft = Some(TemplateEditorDraft::from_binding(
            tpl_id.clone(),
            state
                .active_project()
                .clip(&tpl_id)
                .unwrap()
                .svg_template
                .as_ref()
                .unwrap(),
            None,
        ));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::SidePanel::right("test_switch_2")
                .default_width(300.0)
                .show(ctx, |ui| {
                    show_with_actions(ui, &mut state, &mut actions);
                });
        });
        assert!(
            state.template_editor_draft.is_none(),
            "rendering Inspector for a non-template clip must clear stale draft"
        );

        // 3. Switch back to Template A -> draft re-syncs to committed "原始标题"
        state.select_clip(&tpl_id, false, false);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::SidePanel::right("test_switch_3")
                .default_width(300.0)
                .show(ctx, |ui| {
                    show_with_actions(ui, &mut state, &mut actions);
                });
        });
        let resynced = state
            .template_editor_draft
            .as_ref()
            .expect("draft resynced for Template A");
        assert_eq!(
            resynced.string_fields.get("title").map(String::as_str),
            Some("原始标题")
        );
        assert!(!resynced.dirty);
    }

    #[test]
    fn inspector_delogo_save_to_library_renders_in_both_languages() {
        let mut state = EditorState::new();
        let mut project = Project::new("Delogo Save Test");
        let v1 = project.video_tracks[0].id.clone();
        let asset = project_model::MediaAsset {
            id: project_model::AssetId::new(),
            path: "/tmp/demo_clip.mp4".to_string(),
            relative_path: None,
            name: "demo_clip.mp4".to_string(),
            kind: project_model::MediaKind::Video,
            duration_us: 4_000_000,
            width: 1920,
            height: 1080,
            fps: project_model::time::FrameRate { num: 30, den: 1 },
            has_audio: false,
        };
        let aid = asset.id.clone();
        project.assets.push(asset);

        let mut clip = Clip::new(v1, ClipKind::Video, Some(aid), 0, 4_000_000);
        let mut fx = ClipEffects::default();
        fx.set_delogos(&[DelogoRegion::default()]);
        clip.effects = Some(fx);
        let cid = clip.id.clone();
        project.clips.push(clip);

        state.history = project_model::ProjectHistory::new(project);
        state.select_clip(&cid, false, false);

        for tab in [
            InspectorTab::Basic,
            InspectorTab::Color,
            InspectorTab::Audio,
            InspectorTab::Effects,
        ] {
            state.inspector_tab = tab;
            for lang in [Lang::ZhCn, Lang::En] {
                state.lang = lang;
                let ctx = egui::Context::default();
                let mut actions = UiActions::default();
                let out = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::SidePanel::right(egui::Id::new(("test_delogo_save", tab as u8, lang)))
                        .default_width(280.0)
                        .show(ctx, |ui| {
                            show_with_actions(ui, &mut state, &mut actions);
                        });
                });
                assert!(!out.shapes.is_empty());
                assert!(actions.save_clip_delogo_to_library.is_none());
            }
        }
    }

    fn collect_inspector_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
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
    fn inspector_renders_voice_eq_presets_and_blend_mode_in_both_languages() {
        for lang in [Lang::ZhCn, Lang::En] {
            // 1. Audio clip renders Voice & EQ preset chips and sliders cleanly without Undo mutation.
            {
                let mut state = EditorState::new();
                state.lang = lang;
                let mut project = Project::new("EQ Test");
                let a1 = project.audio_tracks[0].id.clone();
                let audio_clip = Clip::new(a1, ClipKind::Audio, None, 0, 5_000_000);
                let aid = audio_clip.id.clone();
                project.clips.push(audio_clip);
                state.history = project_model::ProjectHistory::new(project);
                state.select_clip(&aid, false, false);

                let ctx = egui::Context::default();
                let mut actions = UiActions::default();
                let mut out = egui::FullOutput::default();
                for _ in 0..2 {
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::pos2(0.0, 0.0),
                            egui::vec2(1280.0, 900.0),
                        )),
                        ..Default::default()
                    };
                    out = ctx.run(raw, |ctx| {
                        egui::SidePanel::right(egui::Id::new(("test_voice_eq", lang)))
                            .default_width(300.0)
                            .show(ctx, |ui| {
                                show_with_actions(ui, &mut state, &mut actions);
                            });
                    });
                }

                assert!(!state.history.can_undo());
                let texts = collect_inspector_texts(&out.shapes);
                assert!(
                    texts.iter().any(|t| t == tr(lang, TextKey::SectionVoiceEq)),
                    "expected Voice & EQ section header for {lang:?}, got {texts:?}"
                );
                assert!(
                    texts.iter().any(|t| t == tr(lang, TextKey::EqPresetClearVoice))
                        && texts.iter().any(|t| t == tr(lang, TextKey::EqPresetWarmPodcast))
                        && texts.iter().any(|t| t == tr(lang, TextKey::EqPresetBackgroundMusic)),
                    "expected Voice & EQ preset chips for {lang:?}, got {texts:?}"
                );
                assert!(
                    texts.iter().any(|t| t == tr(lang, TextKey::EqHighPass))
                        && texts.iter().any(|t| t == tr(lang, TextKey::EqNoiseGate))
                        && texts.iter().any(|t| t == tr(lang, TextKey::EqLow))
                        && texts.iter().any(|t| t == tr(lang, TextKey::EqMid))
                        && texts.iter().any(|t| t == tr(lang, TextKey::EqHigh)),
                    "expected Voice & EQ slider labels for {lang:?}, got {texts:?}"
                );
                let off_label = tr(lang, TextKey::EqPresetOff);
                let off_count = texts.iter().filter(|t| t.as_str() == off_label).count();
                assert!(
                    off_count >= 3,
                    "expected localized '{off_label}' for Off preset chip + bypassed High-Pass & Noise Gate in {lang:?}, got {off_count} in {texts:?}"
                );
                if lang == Lang::ZhCn {
                    assert!(
                        !texts.iter().any(|t| t == "Off"),
                        "expected no hardcoded English 'Off' readout in ZhCn inspector, got {texts:?}"
                    );
                }
            }

            // 2. Visual clips (Video, Image, Solid, Text) render Blend Mode selector without panic.
            for kind in [ClipKind::Video, ClipKind::Image, ClipKind::Solid, ClipKind::Text] {
                let mut state = EditorState::new();
                state.lang = lang;
                let mut project = Project::new("Blend Mode Test");
                let track_id = if kind == ClipKind::Text {
                    project.add_track(project_model::TrackKind::Text)
                } else {
                    project.video_tracks[0].id.clone()
                };
                let clip = Clip::new(track_id, kind, None, 0, 5_000_000);
                let cid = clip.id.clone();
                project.clips.push(clip);
                state.history = project_model::ProjectHistory::new(project);
                state.select_clip(&cid, false, false);
                state.inspector_tab = InspectorTab::Basic;

                let ctx = egui::Context::default();
                let mut actions = UiActions::default();
                let mut out = egui::FullOutput::default();
                for _ in 0..2 {
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::pos2(0.0, 0.0),
                            egui::vec2(1280.0, 900.0),
                        )),
                        ..Default::default()
                    };
                    out = ctx.run(raw, |ctx| {
                        egui::SidePanel::right(egui::Id::new(("test_blend_mode", kind as u8, lang)))
                            .default_width(300.0)
                            .show(ctx, |ui| {
                                show_with_actions(ui, &mut state, &mut actions);
                            });
                    });
                }

                assert!(!state.history.can_undo());
                let texts = collect_inspector_texts(&out.shapes);
                assert!(
                    texts.iter().any(|t| t == tr(lang, TextKey::BlendModeLabel)),
                    "expected Blend Mode label for {kind:?} / {lang:?}, got {texts:?}"
                );
                assert!(
                    texts.iter().any(|t| t == tr(lang, TextKey::BlendModeNormal)),
                    "expected Normal blend mode selection for {kind:?} / {lang:?}, got {texts:?}"
                );
            }
        }
    }

    #[test]
    fn noise_gate_ui_model_mapping_has_no_dead_zone() {
        // Off (-80.0) and values <= -79.5 map to UI Off sentinel (-61.0) and back to -80.0.
        assert_eq!(gate_ui_from_db(-80.0), -61.0);
        assert_eq!(gate_ui_from_db(-79.5), -61.0);
        assert_eq!(gate_ui_from_db(f32::NAN), -61.0);
        assert_eq!(gate_db_from_ui(-61.0), -80.0);
        assert_eq!(gate_db_from_ui(-60.5), -80.0);
        assert_eq!(gate_db_from_ui(f32::NAN), -80.0);

        // No dead zone between Off and -60.0..-20.0 dB: every UI value > -60.5 maps into AudioEnhance's active [-60.0, -20.0] range.
        assert_eq!(gate_db_from_ui(-60.4), -60.0);
        assert_eq!(gate_ui_from_db(-79.4), -60.0);
        for db in [-60, -45, -32, -20] {
            let db_f = db as f32;
            let ui_val = gate_ui_from_db(db_f);
            assert_eq!(ui_val, db_f);
            assert_eq!(gate_db_from_ui(ui_val), db_f);
            let sanitized = AudioEnhance {
                noise_gate_db: gate_db_from_ui(ui_val),
                ..AudioEnhance::default()
            }
            .sanitized();
            assert_eq!(sanitized.noise_gate_db, db_f);
        }

        // Clamping beyond bounds.
        assert_eq!(gate_ui_from_db(-10.0), -20.0);
        assert_eq!(gate_db_from_ui(-10.0), -20.0);

        // Localized formatting & parsing roundtrip.
        assert_eq!(format_gate_ui(-61.0, Lang::En), "Off");
        assert_eq!(format_gate_ui(-60.5, Lang::ZhCn), "关闭");
        assert_eq!(format_gate_ui(-60.0, Lang::En), "-60 dB");
        assert_eq!(format_gate_ui(-45.0, Lang::ZhCn), "-45 dB");

        assert_eq!(parse_gate_ui("off"), Some(-61.0));
        assert_eq!(parse_gate_ui("关闭"), Some(-61.0));
        assert_eq!(parse_gate_ui("-80 dB"), Some(-61.0));
        assert_eq!(parse_gate_ui("-60.5"), Some(-61.0));
        assert_eq!(parse_gate_ui("-60.4"), Some(-60.0));
        assert_eq!(parse_gate_ui("-45 dB"), Some(-45.0));
        assert_eq!(parse_gate_ui("-10 dB"), Some(-20.0));
        assert_eq!(parse_gate_ui("invalid"), None);
    }

    #[test]
    fn highpass_ui_model_mapping_has_no_dead_zone_and_matches_400hz_ceiling() {
        // Off (0.0) and values < 20.0 map to UI Off sentinel (19.0) and back to 0.0.
        assert_eq!(hpf_ui_from_hz(0.0), 19.0);
        assert_eq!(hpf_ui_from_hz(19.9), 19.0);
        assert_eq!(hpf_ui_from_hz(f32::NAN), 19.0);
        assert_eq!(hpf_hz_from_ui(19.0), 0.0);
        assert_eq!(hpf_hz_from_ui(19.5), 0.0);
        assert_eq!(hpf_hz_from_ui(f32::NAN), 0.0);

        // No dead zone between Off and 20.0..=400.0 Hz: every UI value > 19.5 maps into AudioEnhance's active [20.0, 400.0] range.
        assert_eq!(hpf_hz_from_ui(19.6), 20.0);
        for hz in [20, 80, 120, 300, 400] {
            let hz_f = hz as f32;
            let ui_val = hpf_ui_from_hz(hz_f);
            assert_eq!(ui_val, hz_f);
            assert_eq!(hpf_hz_from_ui(ui_val), hz_f);
            let sanitized = AudioEnhance {
                highpass_hz: hpf_hz_from_ui(ui_val),
                ..AudioEnhance::default()
            }
            .sanitized();
            assert_eq!(sanitized.highpass_hz, hz_f);
        }

        // Clamping beyond 400 Hz ceiling.
        assert_eq!(hpf_ui_from_hz(550.0), 400.0);
        assert_eq!(hpf_hz_from_ui(550.0), 400.0);

        // Localized formatting & parsing roundtrip.
        assert_eq!(format_hpf_ui(19.0, Lang::En), "Off");
        assert_eq!(format_hpf_ui(19.5, Lang::ZhCn), "关闭");
        assert_eq!(format_hpf_ui(20.0, Lang::En), "20 Hz");
        assert_eq!(format_hpf_ui(400.0, Lang::ZhCn), "400 Hz");

        assert_eq!(parse_hpf_ui("off"), Some(19.0));
        assert_eq!(parse_hpf_ui("关闭"), Some(19.0));
        assert_eq!(parse_hpf_ui("0 Hz"), Some(19.0));
        assert_eq!(parse_hpf_ui("19.5"), Some(19.0));
        assert_eq!(parse_hpf_ui("19.6"), Some(20.0));
        assert_eq!(parse_hpf_ui("120 Hz"), Some(120.0));
        assert_eq!(parse_hpf_ui("400 Hz"), Some(400.0));
        assert_eq!(parse_hpf_ui("600 Hz"), Some(400.0));
        assert_eq!(parse_hpf_ui("invalid"), None);
    }

    #[test]
    fn inspector_renders_preserve_pitch_toggle_in_both_languages_for_video_and_audio() {
        for lang in [Lang::ZhCn, Lang::En] {
            for kind in [ClipKind::Audio, ClipKind::Video] {
                let mut state = EditorState::new();
                state.lang = lang;
                let mut project = Project::new("PreservePitchInspectorTest");
                let track_id = if kind == ClipKind::Audio {
                    project.audio_tracks[0].id.clone()
                } else {
                    project.video_tracks[0].id.clone()
                };
                let mut clip = Clip::new(track_id, kind, None, 0, 5_000_000);
                clip.speed = 1.5;
                let cid = clip.id.clone();
                project.clips.push(clip);
                state.history = project_model::ProjectHistory::new(project);
                state.select_clip(&cid, false, false);
                state.inspector_tab = InspectorTab::Audio;

                let ctx = egui::Context::default();
                let mut actions = UiActions::default();
                let mut out = egui::FullOutput::default();
                for _ in 0..2 {
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::pos2(0.0, 0.0),
                            egui::vec2(1280.0, 900.0),
                        )),
                        ..Default::default()
                    };
                    out = ctx.run(raw, |ctx| {
                        egui::SidePanel::right(egui::Id::new((
                            "test_preserve_pitch",
                            kind as u8,
                            lang,
                        )))
                        .default_width(300.0)
                        .show(ctx, |ui| {
                            show_with_actions(ui, &mut state, &mut actions);
                        });
                    });
                }

                assert!(!state.history.can_undo());
                let texts = collect_inspector_texts(&out.shapes);
                assert!(
                    texts.iter().any(|t| t == tr(lang, TextKey::PreservePitch)),
                    "expected PreservePitch toggle for {kind:?} / {lang:?}, got {texts:?}"
                );
            }
        }
    }

    fn find_text_center(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Pos2> {
        fn visit(shape: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == needle => {
                    Some(t.visual_bounding_rect().center())
                }
                egui::Shape::Vec(v) => v.iter().find_map(|s| visit(s, needle)),
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| visit(&cs.shape, needle))
    }

    fn run_inspector_frame(
        ctx: &egui::Context,
        id_salt: &str,
        state: &mut EditorState,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut actions = UiActions::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            egui::SidePanel::right(egui::Id::new(id_salt))
                .default_width(300.0)
                .show(ctx, |ui| {
                    show_with_actions(ui, state, &mut actions);
                });
        })
    }

    #[test]
    fn preserve_pitch_toggle_skips_locked_linked_tracks_and_commits_nothing_when_all_locked() {
        let link = project_model::LinkId::new();
        let mut project = Project::new("LockedTrackPreservePitchTest");
        let v_track = project.video_tracks[0].id.clone();
        let a_track = project.audio_tracks[0].id.clone();
        project.audio_tracks[0].locked = true;

        let mut v_clip = Clip::new(v_track, ClipKind::Video, None, 0, 5_000_000);
        v_clip.speed = 1.5;
        v_clip.link_id = Some(link.clone());
        let v_id = v_clip.id.clone();

        let mut a_clip = Clip::new(a_track, ClipKind::Audio, None, 0, 5_000_000);
        a_clip.speed = 1.5;
        a_clip.link_id = Some(link);
        let a_id = a_clip.id.clone();

        project.clips.push(v_clip);
        project.clips.push(a_clip);

        let mut state = EditorState::new();
        state.lang = Lang::En;
        state.history = project_model::ProjectHistory::new(project);
        state.select_clip(&v_id, false, false);
        state.inspector_tab = InspectorTab::Audio;

        let ctx = egui::Context::default();
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = run_inspector_frame(&ctx, "test_locked_pitch_1", &mut state, Vec::new());
        }
        let click_pos = find_text_center(&out.shapes, tr(Lang::En, TextKey::PreservePitch))
            .expect("Preserve Pitch checkbox label must be rendered");

        // Hover, press, and release on the Preserve Pitch checkbox.
        let _ = run_inspector_frame(
            &ctx,
            "test_locked_pitch_1",
            &mut state,
            vec![egui::Event::PointerMoved(click_pos)],
        );
        let _ = run_inspector_frame(
            &ctx,
            "test_locked_pitch_1",
            &mut state,
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = run_inspector_frame(
            &ctx,
            "test_locked_pitch_1",
            &mut state,
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );

        let p = state.active_project();
        assert!(
            !p.clip(&v_id).unwrap().preserve_pitch,
            "unlocked video clip must update preserve_pitch"
        );
        assert!(
            p.clip(&a_id).unwrap().preserve_pitch,
            "locked linked audio clip must remain unchanged"
        );
        assert!(state.history.can_undo());

        // Case 2: both tracks locked -> neither clip changes and no undo entry is pushed.
        let mut both_locked_project = Project::new("BothLockedPreservePitchTest");
        both_locked_project.video_tracks[0].locked = true;
        both_locked_project.audio_tracks[0].locked = true;
        let link2 = project_model::LinkId::new();
        let mut v2 = Clip::new(
            both_locked_project.video_tracks[0].id.clone(),
            ClipKind::Video,
            None,
            0,
            5_000_000,
        );
        v2.link_id = Some(link2.clone());
        let v2_id = v2.id.clone();
        let mut a2 = Clip::new(
            both_locked_project.audio_tracks[0].id.clone(),
            ClipKind::Audio,
            None,
            0,
            5_000_000,
        );
        a2.link_id = Some(link2);
        let a2_id = a2.id.clone();
        both_locked_project.clips.push(v2);
        both_locked_project.clips.push(a2);

        let mut state2 = EditorState::new();
        state2.lang = Lang::En;
        state2.history = project_model::ProjectHistory::new(both_locked_project);
        state2.select_clip(&v2_id, false, false);
        state2.inspector_tab = InspectorTab::Audio;

        let ctx2 = egui::Context::default();
        let mut out2 = egui::FullOutput::default();
        for _ in 0..2 {
            out2 = run_inspector_frame(&ctx2, "test_locked_pitch_2", &mut state2, Vec::new());
        }
        let click_pos2 = find_text_center(&out2.shapes, tr(Lang::En, TextKey::PreservePitch))
            .expect("Preserve Pitch checkbox label must be rendered");
        for events in [
            vec![egui::Event::PointerMoved(click_pos2)],
            vec![
                egui::Event::PointerMoved(click_pos2),
                egui::Event::PointerButton {
                    pos: click_pos2,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![
                egui::Event::PointerMoved(click_pos2),
                egui::Event::PointerButton {
                    pos: click_pos2,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        ] {
            let _ = run_inspector_frame(&ctx2, "test_locked_pitch_2", &mut state2, events);
        }

        let p2 = state2.active_project();
        assert!(p2.clip(&v2_id).unwrap().preserve_pitch);
        assert!(p2.clip(&a2_id).unwrap().preserve_pitch);
        assert!(!state2.history.can_undo());
    }
}
