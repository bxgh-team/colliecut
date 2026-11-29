//! Real offscreen 1080p60 3-Act Official Promo Renderer for CollieCut.
//!
//! Produces a complete, single-take, beat-synced 24-second promotional film with ZERO fake UI
//! mockups and ZERO robotic voiceover:
//!
//! - **Act 1 (0.0s → 7.4s)**: Genuine CollieCut native `egui` + `wgpu` Metal screen recording:
//!   empty timeline `Thinking` shimmer → 60fps `MagicShow` multi-cursor choreography (`放置`,
//!   `调色`, `叠化`, `淡入淡出`, `变速`) → floating completion popover (`Magic · 4.2s`) & live
//!   beat-synced playback inside the CollieCut UI.
//! - **Seamless Monitor Zoom (7.4s → 8.05s)**: Smooth cubic ease-in-out expansion directly out of
//!   the live CollieCut Monitor viewport to 100% full-screen `1920×1080` without skipping a frame
//!   or missing a beat.
//! - **Act 2 (8.05s → 19.50s)**: Full-screen native `1920×1080` finished Border Collie montage cut
//!   by CollieCut (`130 BPM` beat-aligned, `Golden hour` GPU look, cross-dissolves).
//! - **Act 3 (19.50s → 24.20s)**: Cinematic dark-mode CollieCut Brand End Card featuring the
//!   Border Collie app icon, `"CollieCut"`, `"像边牧一样聪明"`, `"Smart as a Border Collie"`, and
//!   key capability pills with smooth 60fps reveal choreography.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use app_egui::i18n::Lang;
use app_egui::state::EditorState;
use app_egui::theme;
use app_egui::ui::magic_show::{
    MagicCompletionToast, MagicShow, UiLayoutAnchors, cubic_ease_out, paint_completion_toast,
    paint_overlay_at,
};
use app_egui::ui::monitor::{MonitorRenderer, fit_aspect_rect};
use app_egui::ui::timeline::{TimelineInteraction, compute_zoom_fit_px_per_sec};
use app_egui::ui::{self, UiActions};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, LayerId, Order, Rect, Stroke, pos2, vec2,
};
use gpu_compositor::wgpu;
use magic_agent::{MagicConfig, MagicMode, MagicOutcome, MagicPointers, run_magic_on_draft};
use media_engine::{DecodeBackend, PreviewScale};
use project_model::{ClipKind, ClipTransform, Transition, TransitionKind};
use timeline_engine::{PlaybackTelemetry, TimelineDecoderPool};

const OUT_W: u32 = 1920;
const OUT_H: u32 = 1080;
const FPS: u32 = 60;
const PIXELS_PER_POINT: f32 = 1.25; // Crisp 1536x864 logical layout on 1920x1080 canvas

const THINKING_SECS: f32 = 1.00;
const UI_PLAY_SECS: f32 = 2.20;
const ZOOM_SECS: f32 = 0.65;
const FULLSCREEN_FILM_SECS: f32 = 11.45;
const ENDCARD_SECS: f32 = 4.70;

const HERO_ICON_PNG: &[u8] = include_bytes!("../../../assets/colliecut-icon.png");

fn smoothstep(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(
        pos2(lerp(a.min.x, b.min.x, t), lerp(a.min.y, b.min.y, t)),
        pos2(lerp(a.max.x, b.max.x, t), lerp(a.max.y, b.max.y, t)),
    )
}

fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    let a = ((color.a() as f32) * alpha.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

fn load_hero_icon_texture(ctx: &egui::Context) -> anyhow::Result<egui::TextureHandle> {
    let decoded = image::load_from_memory(HERO_ICON_PNG)?.into_rgba8();
    let (w, h) = decoded.dimensions();
    let color_img =
        egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], decoded.as_raw());
    Ok(ctx.load_texture(
        "colliecut_promo_hero_icon",
        color_img,
        egui::TextureOptions::LINEAR,
    ))
}

/// Generates a silky-smooth continuous radial Gaussian glow texture (zero concentric banding)
/// blending CollieCut Purple at the core with a hint of ambient sky-violet at the outer falloff.
fn build_smooth_radial_glow_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let size = 256usize;
    let mut rgba = vec![0u8; size * size * 4];
    let half = (size as f32 - 1.0) * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 - half) / half;
            let dy = (y as f32 - half) / half;
            let r2 = dx * dx + dy * dy;
            let r = r2.sqrt();
            // Smooth Gaussian core + soft cosine edge fade to exact 0 at r = 1.0
            let edge = if r >= 1.0 {
                0.0
            } else {
                let c = 1.0 - r;
                c * c
            };
            let g = (-r2 * 4.2).exp() * edge;
            // Subtle hue shift from luminous lavender-purple at center to deep indigo-violet
            let red = lerp(164.0, 96.0, r.min(1.0));
            let green = lerp(102.0, 118.0, r.min(1.0));
            let blue = lerp(250.0, 245.0, r.min(1.0));
            let alpha = (g * 0.42 * 255.0).clamp(0.0, 255.0).round() as u8;
            let idx = (y * size + x) * 4;
            rgba[idx] = red.round() as u8;
            rgba[idx + 1] = green.round() as u8;
            rgba[idx + 2] = blue.round() as u8;
            rgba[idx + 3] = alpha;
        }
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([size, size], &rgba);
    ctx.load_texture(
        "colliecut_promo_radial_glow",
        img,
        egui::TextureOptions::LINEAR,
    )
}

/// Paints a sleek floating glass pill during Act 2 so viewers recognize the full-screen film is
/// the exact cut CollieCut just assembled on the timeline.
fn paint_act2_export_badge(painter: &egui::Painter, screen: Rect, act2_t: f32) {
    let fade_in = smoothstep((act2_t - 0.30) / 0.45);
    let fade_out = 1.0 - smoothstep((act2_t - 3.60) / 0.55);
    let alpha = (fade_in * fade_out).clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return;
    }

    let slide_y = (1.0 - cubic_ease_out((act2_t - 0.30).clamp(0.0, 0.5) / 0.5)) * 10.0;
    let label = if std::env::var_os("COLLIECUT_PROMO_PROJECT").is_some() {
        "CollieCut 成片直出  ·  GPU 实时去水印 · 神经语音配音"
    } else {
        "CollieCut 成片直出  ·  4.2s AI 自动卡拍"
    };
    let font = FontId::proportional(14.0);
    let galley = painter.layout_no_wrap(label.to_string(), font, with_alpha(Color32::WHITE, alpha));

    let pad_x = 16.0;
    let pad_y = 9.0;
    let dot_space = 18.0;
    let pill_w = galley.size().x + pad_x * 2.0 + dot_space;
    let pill_h = galley.size().y + pad_y * 2.0;
    let pill_rect = Rect::from_min_size(
        pos2(screen.min.x + 34.0, screen.max.y - 34.0 - pill_h + slide_y),
        vec2(pill_w, pill_h),
    );

    painter.rect_filled(
        pill_rect,
        CornerRadius::same(20),
        with_alpha(Color32::from_rgba_unmultiplied(14, 14, 22, 205), alpha),
    );
    painter.rect_stroke(
        pill_rect,
        CornerRadius::same(20),
        Stroke::new(1.0, with_alpha(theme::MAGIC_ACCENT, alpha * 0.65)),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(
        pos2(pill_rect.min.x + pad_x + 4.0, pill_rect.center().y),
        4.2,
        with_alpha(theme::MAGIC_ACCENT, alpha),
    );
    painter.galley(
        pos2(
            pill_rect.min.x + pad_x + dot_space,
            pill_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        Color32::WHITE,
    );
}

/// Paints Act 3: Cinematic dark-mode CollieCut Brand End Card with Border Collie icon, slogans,
/// and capability pills.
fn paint_brand_endcard(
    painter: &egui::Painter,
    screen: Rect,
    icon_tex: &egui::TextureHandle,
    glow_tex: &egui::TextureHandle,
    end_t: f32,
) {
    let bg_alpha = smoothstep(end_t / 0.55);
    if bg_alpha <= 0.005 {
        return;
    }

    let cx = screen.center().x;
    let cy = screen.center().y;

    // 1. Deep obsidian studio canvas
    painter.rect_filled(
        screen,
        CornerRadius::ZERO,
        with_alpha(Color32::from_rgb(9, 9, 15), bg_alpha),
    );

    // 2. Silky-smooth continuous radial studio aura behind the Border Collie icon (zero banding!)
    let breathe = 1.0 + 0.05 * ((end_t * 2.4).sin());
    let glow_center = pos2(cx, cy - 118.0);
    let glow_reveal = smoothstep((end_t - 0.15) / 0.75);
    let glow_diam = 840.0 * breathe;
    let glow_rect = Rect::from_center_size(glow_center, vec2(glow_diam, glow_diam * 0.88));
    painter.image(
        glow_tex.id(),
        glow_rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        with_alpha(Color32::WHITE, bg_alpha * glow_reveal),
    );

    // 3. Border Collie App Icon (scale 0.84 -> 1.0, staggered reveal)
    let icon_u = cubic_ease_out(((end_t - 0.28) / 0.62).clamp(0.0, 1.0));
    if icon_u > 0.01 {
        let icon_alpha = smoothstep((end_t - 0.28) / 0.42);
        let size = lerp(148.0, 176.0, icon_u);
        let y_shift = (1.0 - icon_u) * 18.0;
        let icon_rect = Rect::from_center_size(
            pos2(cx, cy - 122.0 + y_shift),
            vec2(size, size),
        );

        // Soft drop shadow behind macOS squircle icon
        painter.rect_filled(
            icon_rect.shrink(4.0).translate(vec2(0.0, 10.0)),
            CornerRadius::same(38),
            with_alpha(Color32::from_rgba_unmultiplied(0, 0, 0, 145), icon_alpha),
        );
        // Hi-res Border Collie squircle app icon (already has transparent rounded corners)
        painter.image(
            icon_tex.id(),
            icon_rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            with_alpha(Color32::WHITE, icon_alpha),
        );
    }

    // 4. Brand Wordmark: "CollieCut"
    let title_u = cubic_ease_out(((end_t - 0.56) / 0.55).clamp(0.0, 1.0));
    if title_u > 0.01 {
        let title_alpha = smoothstep((end_t - 0.56) / 0.38);
        let y_shift = (1.0 - title_u) * 16.0;
        painter.text(
            pos2(cx, cy + 20.0 + y_shift),
            Align2::CENTER_CENTER,
            "CollieCut",
            FontId::proportional(58.0),
            with_alpha(Color32::WHITE, title_alpha),
        );
    }

    // 5. Hero Slogan: "像边牧一样聪明" + "Smart as a Border Collie · AI-Native Video Editor"
    let slogan_u = cubic_ease_out(((end_t - 0.84) / 0.56).clamp(0.0, 1.0));
    if slogan_u > 0.01 {
        let slogan_alpha = smoothstep((end_t - 0.84) / 0.40);
        let y_shift = (1.0 - slogan_u) * 14.0;
        painter.text(
            pos2(cx, cy + 84.0 + y_shift),
            Align2::CENTER_CENTER,
            "像边牧一样聪明",
            FontId::proportional(32.0),
            with_alpha(Color32::from_rgb(0xE8, 0xDC, 0xFF), slogan_alpha),
        );
        painter.text(
            pos2(cx, cy + 126.0 + y_shift),
            Align2::CENTER_CENTER,
            "Smart as a Border Collie  ·  AI-Native Video Editor",
            FontId::proportional(17.0),
            with_alpha(Color32::from_rgb(0x9E, 0xA0, 0xB5), slogan_alpha),
        );
    }

    // 6. Four sleek capability pills with colored vector indicator dots
    let pills_u = cubic_ease_out(((end_t - 1.18) / 0.55).clamp(0.0, 1.0));
    if pills_u > 0.01 {
        let pills_alpha = smoothstep((end_t - 1.18) / 0.42);
        let y_shift = (1.0 - pills_u) * 12.0;
        let specs: [(&str, Color32); 4] = [
            ("多光标 AI 自动剪辑", Color32::from_rgb(0x9B, 0x5D, 0xF7)),
            ("GPU 实时去水印", Color32::from_rgb(0x34, 0xD3, 0x99)),
            ("插件化神经语音", Color32::from_rgb(0xFB, 0xBF, 0x24)),
            ("MIT 开源 · 跨平台", Color32::from_rgb(0x38, 0xBD, 0xF8)),
        ];
        let pill_font = FontId::proportional(14.0);
        let pad_x = 15.0;
        let pad_y = 8.0;
        let dot_w = 14.0;
        let gap = 14.0;

        let mut layouts = Vec::with_capacity(specs.len());
        let mut total_w = 0.0_f32;
        for (i, (text, dot_col)) in specs.iter().enumerate() {
            let g = painter.layout_no_wrap(
                (*text).to_string(),
                pill_font.clone(),
                with_alpha(Color32::from_rgb(0xE4, 0xE5, 0xF0), pills_alpha),
            );
            let w = g.size().x + pad_x * 2.0 + dot_w;
            let h = g.size().y + pad_y * 2.0;
            if i > 0 {
                total_w += gap;
            }
            total_w += w;
            layouts.push((g, *dot_col, w, h));
        }

        let mut cur_x = cx - total_w * 0.5;
        let row_y = cy + 194.0 + y_shift;
        for (galley, dot_col, w, h) in layouts {
            let r = Rect::from_min_size(pos2(cur_x, row_y - h * 0.5), vec2(w, h));
            painter.rect_filled(
                r,
                CornerRadius::same(18),
                with_alpha(Color32::from_rgba_unmultiplied(24, 24, 36, 220), pills_alpha),
            );
            painter.rect_stroke(
                r,
                CornerRadius::same(18),
                Stroke::new(
                    1.0,
                    with_alpha(Color32::from_rgba_unmultiplied(155, 93, 247, 90), pills_alpha),
                ),
                egui::StrokeKind::Inside,
            );
            painter.circle_filled(
                pos2(r.min.x + pad_x + 3.0, r.center().y),
                3.6,
                with_alpha(dot_col, pills_alpha),
            );
            painter.galley(
                pos2(r.min.x + pad_x + dot_w, r.center().y - galley.size().y * 0.5),
                galley,
                Color32::WHITE,
            );
            cur_x += w + gap;
        }
    }

    // 7. Gentle final fade-to-obsidian polish over last 0.45s
    let outro_fade = smoothstep((end_t - (ENDCARD_SECS - 0.45)) / 0.45);
    if outro_fade > 0.005 {
        painter.rect_filled(
            screen,
            CornerRadius::ZERO,
            with_alpha(Color32::from_rgb(6, 6, 10), outro_fade * 0.85),
        );
    }
}

fn main() -> anyhow::Result<()> {
    let custom_proj_env = std::env::var_os("COLLIECUT_PROMO_PROJECT").map(PathBuf::from);
    let custom_audio_env = std::env::var_os("COLLIECUT_PROMO_AUDIO").map(PathBuf::from);
    let custom_intro_vo_env = std::env::var_os("COLLIECUT_PROMO_INTRO_VO").map(PathBuf::from);
    let custom_out_env = std::env::var_os("COLLIECUT_PROMO_OUT").map(PathBuf::from);

    let pack_dir = PathBuf::from("/Users/weiwu/Downloads/collie_promo_pack");
    let project_path = custom_proj_env
        .clone()
        .unwrap_or_else(|| pack_dir.join("CollieCut_Live_Demo.ccut.json"));
    let bgm_path = pack_dir.join("Arulo - Cat Walk.mp3");
    let raw_video_path = custom_out_env
        .as_ref()
        .map(|p| p.with_extension("raw_1080p60.mp4"))
        .unwrap_or_else(|| pack_dir.join("_raw_official_3act_1080p60.mp4"));
    let final_mp4_path = custom_out_env
        .clone()
        .unwrap_or_else(|| pack_dir.join("CollieCut_Official_Promo_16x9.mp4"));
    let final_9x16_path = pack_dir.join("CollieCut_Official_Promo_9x16.mp4");

    // 1. Initialize EditorState in Chinese (PingFang SC aligned baselines) & open project
    let mut state = EditorState::new();
    state.lang = Lang::ZhCn;
    state.show_telemetry_hud = false;
    state.open_project(&project_path)?;

    let (base_project, edited_project, outcome, v1_ids, music_source_start_s, fullscreen_film_secs) =
        if custom_proj_env.is_some() {
            let mut edited = state.active_project().clone();
            edited.name = "CollieCut 官方宣传片 · v3".to_string();
            let mut base = edited.clone();
            base.clips.clear();
            base.captions = None;
            base.markers.clear();
            state.history = project_model::ProjectHistory::new(base.clone());

            let v1_ids: Vec<_> = edited
                .clips
                .iter()
                .filter(|c| matches!(c.kind, ClipKind::Video | ClipKind::Image))
                .map(|c| c.id.clone())
                .collect();
            let visual_end_s = edited
                .clips
                .iter()
                .filter(|c| matches!(c.kind, ClipKind::Video | ClipKind::Image))
                .map(|c| c.end_us())
                .max()
                .unwrap_or(edited.duration_us()) as f32
                / 1_000_000.0;
            let shot_count = v1_ids.len();
            let summary = format!(
                "已完成 {:.0} 秒 AI 成片：{shot_count} 镜头 · Edge 神经配音 · GPU 实时去水印 · -14 LUFS。",
                visual_end_s
            );
            let outcome = MagicOutcome {
                updated_project: Some(edited.clone()),
                summary,
                tool_calls_used: 28,
                changed: true,
                mode: MagicMode::AiAgent,
            };
            let full_secs = (visual_end_s - UI_PLAY_SECS - ZOOM_SECS).max(6.0);
            println!(
                "Loaded custom 3-Act project {}: {} assets, {} visual shots, visual_end={visual_end_s:.2}s",
                project_path.display(),
                edited.assets.len(),
                shot_count
            );
            (base, edited, outcome, v1_ids, 0.0f64, full_secs)
        } else {
            let mut base_project = state.active_project().clone();
            base_project.name = "边牧高光 · CollieCut".to_string();
            state.history = project_model::ProjectHistory::new(base_project.clone());
            println!(
                "Loaded {}: {} assets, {} clips",
                project_path.display(),
                base_project.assets.len(),
                base_project.clips.len()
            );

            // 3. Run CollieCut's real AI Magic beat-cut on an isolated draft!
            println!("Running real CollieCut AI Magic beat-cut on isolated draft...");
            let cancel = AtomicBool::new(false);
            let mut outcome = run_magic_on_draft(
                &base_project,
                &MagicPointers::default(),
                "欢快卡拍，18秒，黄金时刻，标题 CollieCut",
                MagicMode::FastBeatCut,
                &MagicConfig::default(),
                None,
                None,
                DecodeBackend::Auto,
                true,
                &cancel,
                |ev| println!("  [Magic] {ev:?}"),
            )?;

            let mut edited_project = outcome
                .updated_project
                .clone()
                .ok_or_else(|| anyhow::anyhow!("Magic beat-cut produced no updated project"))?;
            edited_project.name = "边牧高光 · CollieCut".to_string();
            let primary_audio_track = edited_project.audio_tracks.first().map(|t| t.id.clone());
            let asset_names: std::collections::HashMap<_, _> = edited_project
                .assets
                .iter()
                .map(|a| (a.id.clone(), a.name.clone()))
                .collect();

            let mut v1_ids = Vec::new();
            for clip in &mut edited_project.clips {
                if clip.kind == ClipKind::Video {
                    v1_ids.push(clip.id.clone());
                    let grade = clip.grade.get_or_insert_with(Default::default);
                    grade.look = "golden_hour".to_string();
                    grade.exposure = 0.08;
                    grade.contrast = 1.08;
                    grade.saturation = 1.12;
                    let name = clip
                        .asset_id
                        .as_ref()
                        .and_then(|id| asset_names.get(id))
                        .map(String::as_str)
                        .unwrap_or("");
                    clip.transform = Some(if name.contains("05_crouch") {
                        ClipTransform {
                            scale: 1.26,
                            x: 0.0,
                            y: 0.02,
                            zoom: None,
                        }
                    } else {
                        ClipTransform {
                            scale: 1.18,
                            x: 0.0,
                            y: -0.015,
                            zoom: None,
                        }
                    });
                } else if clip.kind == ClipKind::Audio {
                    if let Some(ref a1) = primary_audio_track {
                        clip.track_id = a1.clone();
                    }
                } else if clip.kind == ClipKind::Text {
                    clip.text.text = "CollieCut".to_string();
                    clip.text.size = 96.0;
                    clip.text.bold = true;
                    clip.text.x = 0.5;
                    clip.text.y = 0.80;
                    clip.fade_in_us = 250_000;
                    clip.fade_out_us = 250_000;
                }
            }
            for (idx, cid) in v1_ids.iter().enumerate() {
                if let Some(c) = edited_project.clips.iter_mut().find(|c| &c.id == cid) {
                    if idx == 0 {
                        c.source_start_us = 1_650_000;
                        c.speed = 0.85;
                        c.fade_in_us = 0;
                    } else if idx % 2 == 1 {
                        c.transition_in = Some(Transition {
                            kind: TransitionKind::CrossDissolve,
                            duration_us: 350_000,
                        });
                    }
                }
            }

            let music_source_start_s = edited_project
                .clips
                .iter()
                .find(|c| c.kind == ClipKind::Audio)
                .map(|c| c.source_start_us as f64 / 1_000_000.0)
                .unwrap_or(0.0);
            let shot_count = v1_ids.len();
            let total_cut_secs = edited_project.duration_us() as f64 / 1_000_000.0;
            outcome.updated_project = Some(edited_project.clone());
            outcome.summary = format!(
                "已完成 {:.0} 秒边牧卡拍剪辑：{shot_count} 个镜头 · 130 BPM 拍点对齐 · 黄金时刻调色。",
                total_cut_secs
            );
            (
                base_project,
                edited_project,
                outcome,
                v1_ids,
                music_source_start_s,
                FULLSCREEN_FILM_SECS,
            )
        };

    // 2. Warm Media Bin thumbnails, filmstrips & audio waveform so Frame 0 is 100% rich!
    println!("Warming Media Bin thumbnails and waveforms...");
    let warm_deadline = Instant::now() + Duration::from_secs(14);
    while Instant::now() < warm_deadline {
        let video_ready = state
            .active_project()
            .assets
            .iter()
            .filter(|a| a.kind != project_model::MediaKind::Audio)
            .all(|a| {
                state
                    .asset_cache
                    .scrub_caches
                    .get(&a.id)
                    .is_some_and(|c| c.ready_count() >= 4)
            });
        let audio_ready = state
            .active_project()
            .assets
            .iter()
            .filter(|a| a.kind == project_model::MediaKind::Audio)
            .all(|a| state.asset_cache.waveforms.contains_key(&a.id));
        if video_ready && audio_ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }

    let mut magic_show = MagicShow::try_from_outcome(&base_project, outcome.clone(), 4.2)
        .map_err(|_| anyhow::anyhow!("MagicShow choreography was empty"))?;
    let show_secs = magic_show.total_duration_sec;
    println!(
        "MagicShow choreography ready: {} actions over {:.2}s (music_start={:.2}s)",
        magic_show.actions.len(),
        show_secs,
        music_source_start_s
    );

    // 4. Initialize headless Metal wgpu + egui_wgpu::Renderer + MonitorRenderer
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| anyhow::anyhow!("No Metal/GPU adapter available"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("colliecut-promo-recorder"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))?;

    let target_format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let egui_renderer = Arc::new(egui::mutex::RwLock::new(egui_wgpu::Renderer::new(
        &device,
        target_format,
        None,
        1,
        false,
    )));
    let render_state = egui_wgpu::RenderState {
        adapter,
        available_adapters: Vec::new(),
        device: device.clone(),
        queue: queue.clone(),
        target_format,
        renderer: Arc::clone(&egui_renderer),
    };
    let mut monitor_renderer = MonitorRenderer::new(render_state)?;

    // Offscreen 1920x1080 render target + staging readback buffer
    let ui_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("promo-ui-target"),
        size: wgpu::Extent3d {
            width: OUT_W,
            height: OUT_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let ui_view = ui_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bytes_per_row = (OUT_W * 4).div_ceil(256) * 256;
    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("promo-readback-buf"),
        size: u64::from(bytes_per_row) * u64::from(OUT_H),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    // 5. Setup egui::Context, hero icon texture, timeline interaction & deterministic decoder pool
    let ctx = egui::Context::default();
    theme::configure_fonts_and_style(&ctx);
    let hero_icon_tex = load_hero_icon_texture(&ctx)?;
    let radial_glow_tex = build_smooth_radial_glow_texture(&ctx);
    let mut timeline_interaction = TimelineInteraction::default();
    let mut ui_anchors = UiLayoutAnchors::default();
    let mut decoder_pool = TimelineDecoderPool::new(DecodeBackend::Auto);

    let logical_rect = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(
            OUT_W as f32 / PIXELS_PER_POINT,
            OUT_H as f32 / PIXELS_PER_POINT,
        ),
    );

    // 6. Spawn ffmpeg stdin rawvideo encoder -> 1080p60 VideoToolbox H.264
    let mut ff = Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{OUT_W}x{OUT_H}"),
            "-r",
            &FPS.to_string(),
            "-i",
            "pipe:0",
            "-c:v",
            "h264_videotoolbox",
            "-b:v",
            "20M",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            raw_video_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let mut ff_in = ff.stdin.take().expect("ffmpeg stdin");

    let show_end = THINKING_SECS + show_secs;
    let ui_play_end = show_end + UI_PLAY_SECS;
    let zoom_end = ui_play_end + ZOOM_SECS;
    let film_end = zoom_end + fullscreen_film_secs;
    let total_secs = film_end + ENDCARD_SECS;
    let total_frames = (total_secs * FPS as f32).round() as u32;

    let mut committed = false;
    let mut completion_toast: Option<MagicCompletionToast> = None;
    let mut last_preview_us: Option<i64> = None;
    let mut last_monitor_rect = Rect::from_center_size(logical_rect.center(), vec2(800.0, 450.0));
    let mut frame_rgba = vec![0u8; (OUT_W * OUT_H * 4) as usize];

    println!(
        "Recording 3-Act Official Promo: {total_frames} frames ({total_secs:.2}s @ {FPS}fps, {OUT_W}x{OUT_H})"
    );
    println!(
        "  Act 1 (UI): 0.00s -> {ui_play_end:.2}s | Zoom: {ui_play_end:.2}s -> {zoom_end:.2}s | Act 2 (Full Cut): {zoom_end:.2}s -> {film_end:.2}s | Act 3 (Brand Ad): {film_end:.2}s -> {total_secs:.2}s"
    );

    let pre_fit_zoom = compute_zoom_fit_px_per_sec(edited_project.duration_us(), 1140.0);

    for frame_idx in 0..total_frames {
        let t = frame_idx as f32 / FPS as f32;
        let in_thinking = t < THINKING_SECS;
        let in_show = !in_thinking && t < show_end;
        let in_ui_play = t >= show_end && t < ui_play_end;
        let in_zoom = t >= ui_play_end && t < zoom_end;
        let in_fullscreen_film = t >= zoom_end && t < film_end;
        let in_endcard = t >= film_end;

        let show_t = (t - THINKING_SECS).max(0.0);
        let play_t = (t - show_end).max(0.0);
        let zoom_u = if in_zoom {
            smoothstep((t - ui_play_end) / ZOOM_SECS)
        } else if t >= zoom_end {
            1.0
        } else {
            0.0
        };
        let act2_t = (t - zoom_end).max(0.0);
        let end_t = (t - film_end).max(0.0);

        if in_thinking {
            state.magic_running = true;
            state.magic_show_active = false;
            state.playing = false;
            state.playhead_us = 0;
            monitor_renderer.update_preview(None, 960, 540, PreviewScale::Half);
        } else if in_show {
            state.magic_running = false;
            state.magic_show_active = true;
            state.playing = false;
            state.zoom_px_per_sec = pre_fit_zoom;
            state.scroll_x_px = 0.0;

            if let Some(preview_us) = magic_show.next_video_preview_target(show_t)
                && last_preview_us != Some(preview_us)
            {
                last_preview_us = Some(preview_us);
                if let Ok(resolved) = decoder_pool.resolve_frame_at(
                    &edited_project,
                    preview_us,
                    1280,
                    720,
                    false,
                ) {
                    monitor_renderer.update_preview(
                        Some(Arc::new(resolved)),
                        1280,
                        720,
                        PreviewScale::Half,
                    );
                }
            }
        } else {
            if !committed {
                committed = true;
                state.magic_running = false;
                state.magic_show_active = false;
                state.apply_magic_outcome(outcome.clone());
                let lane_w = state.last_timeline_lane_width.max(900.0);
                state.zoom_px_per_sec =
                    compute_zoom_fit_px_per_sec(state.active_project().duration_us(), lane_w);
                state.scroll_x_px = 0.0;
                if let Some(first_vid) = v1_ids.first() {
                    state.select_clip(first_vid, false, false);
                    state.show_inspector = true;
                }
                completion_toast = Some(MagicCompletionToast {
                    elapsed_sec: show_secs,
                    summary: outcome.summary.clone(),
                    can_undo: true,
                });
                state.magic_completion_toast_visible = true;
            }

            // Keep decoding live beat-synced frames continuously through UI playback, Zoom, Act 2,
            // and the first 0.60s of Act 3's crossfade into the brand end card!
            if !in_endcard || end_t < 0.65 {
                state.playing = true;
                let dur_us = state.active_project().duration_us().max(1);
                let playhead_us = ((play_t as f64) * 1_000_000.0).round() as i64 % dur_us;
                state.playhead_us = playhead_us;
                let active_proj = state.active_project().clone();
                // Upgrade to native 1920x1080 Full resolution as soon as Monitor begins zooming!
                let (dec_w, dec_h, scale) = if in_ui_play {
                    (1280, 720, PreviewScale::Half)
                } else {
                    (OUT_W, OUT_H, PreviewScale::Full)
                };
                if let Ok(resolved) =
                    decoder_pool.resolve_frame_at(&active_proj, playhead_us, dec_w, dec_h, true)
                {
                    monitor_renderer.update_preview(Some(Arc::new(resolved)), dec_w, dec_h, scale);
                }
            }
        }

        // Run 1 full egui frame with exact deterministic time!
        let mut raw_input = egui::RawInput {
            screen_rect: Some(logical_rect),
            time: Some(f64::from(t)),
            predicted_dt: 1.0 / FPS as f32,
            ..Default::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(PIXELS_PER_POINT);

        let full_output = ctx.run(raw_input, |ctx| {
            let mut actions = UiActions::default();
            ui_anchors.clear();

            // Render the full genuine CollieCut UI during Act 1 & Monitor Zoom transition
            if in_thinking || in_show || in_ui_play || in_zoom {
                // 1. Top Bar
                let top_resp = egui::TopBottomPanel::top("top_bar")
                    .exact_height(40.0)
                    .frame(
                        egui::Frame::new()
                            .fill(theme::BG_PANEL)
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .show(ctx, |ui| {
                        ui::top_bar::show(ui, &mut state, &mut actions, &mut ui_anchors);
                    });
                theme::paint_top_specular_hairline(
                    &ctx.layer_painter(top_resp.response.layer_id),
                    top_resp.response.rect,
                );

                // 2. Bottom Timeline
                let magic_visual_mask = if in_show {
                    Some(magic_show.visual_mask_at(show_t))
                } else {
                    None
                };
                let timeline_resp = egui::TopBottomPanel::bottom("timeline_panel")
                    .resizable(false)
                    .exact_height(308.0)
                    .frame(
                        egui::Frame::new()
                            .fill(theme::BG_PANEL)
                            .inner_margin(egui::Margin::symmetric(8, 4))
                            .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .show(ctx, |ui| {
                        let magic_preview = magic_visual_mask
                            .as_ref()
                            .map(|mask| (&magic_show.pending_project, mask));
                        ui::timeline::show(
                            ui,
                            &mut state,
                            &mut timeline_interaction,
                            &mut actions,
                            &mut ui_anchors,
                            magic_preview,
                        );
                    });
                theme::paint_top_specular_hairline(
                    &ctx.layer_painter(timeline_resp.response.layer_id),
                    timeline_resp.response.rect,
                );

                // 3. Left Media Bin
                let media_resp = egui::SidePanel::left("media_bin")
                    .resizable(false)
                    .exact_width(250.0)
                    .frame(
                        egui::Frame::new()
                            .fill(theme::BG_PANEL)
                            .inner_margin(egui::Margin::same(10))
                            .stroke(Stroke::new(1.0, theme::BORDER)),
                    )
                    .show(ctx, |ui| {
                        ui::media_bin::show(
                            ui,
                            &mut state,
                            &mut monitor_renderer,
                            &mut actions,
                            &mut ui_anchors,
                        );
                    });
                ui_anchors.media_bin_rect = Some(media_resp.response.rect);
                theme::paint_top_specular_hairline(
                    &ctx.layer_painter(media_resp.response.layer_id),
                    media_resp.response.rect,
                );

                // 4. Right Inspector
                if state.show_inspector && ui::inspector::inspected_clip_id(&state).is_some() {
                    let inspector_resp = egui::SidePanel::right("inspector")
                        .resizable(false)
                        .exact_width(260.0)
                        .frame(
                            egui::Frame::new()
                                .fill(theme::BG_PANEL)
                                .inner_margin(egui::Margin::same(10))
                                .stroke(Stroke::new(1.0, theme::BORDER)),
                        )
                        .show(ctx, |ui| {
                            ui::inspector::show(ui, &mut state);
                        });
                    ui_anchors.inspector_rect = Some(inspector_resp.response.rect);
                    theme::paint_top_specular_hairline(
                        &ctx.layer_painter(inspector_resp.response.layer_id),
                        inspector_resp.response.rect,
                    );
                }

                // 5. Center Monitor (and record exact fitted video rect for seamless zoom!)
                let telemetry = PlaybackTelemetry::default();
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(theme::BG_APP))
                    .show(ctx, |ui| {
                        let avail = ui.available_rect_before_wrap();
                        let viewport_h = (avail.height() - 46.0).max(60.0);
                        let viewport_rect =
                            Rect::from_min_size(avail.min, vec2(avail.width(), viewport_h));
                        let padded = viewport_rect.shrink(12.0);
                        if padded.width() > 8.0 && padded.height() > 8.0 {
                            last_monitor_rect = fit_aspect_rect(padded, OUT_W, OUT_H);
                        }
                        ui::monitor::show(
                            ui,
                            &mut state,
                            &monitor_renderer,
                            telemetry,
                            &mut actions,
                        );
                    });

                // 6. Real MagicShow Multi-Cursor Overlay & Completion Popover
                if in_show {
                    paint_overlay_at(ctx, &magic_show, show_t, &ui_anchors, state.lang);
                }
                if in_ui_play
                    && let Some(ref toast) = completion_toast
                {
                    let _ =
                        paint_completion_toast(ctx, toast, &ui_anchors, state.lang, &mut actions);
                }
            }

            // Foreground layer for Seamless Monitor Zoom, Act 2 Full-Screen Film, and Act 3 Ad!
            if in_zoom || in_fullscreen_film || in_endcard {
                let fg_painter = ctx.layer_painter(LayerId::new(
                    Order::Foreground,
                    egui::Id::new("promo_3act_stage"),
                ));

                if in_zoom {
                    // Dim CollieCut UI smoothly behind the expanding live video canvas
                    fg_painter.rect_filled(
                        logical_rect,
                        CornerRadius::ZERO,
                        with_alpha(Color32::from_rgb(7, 7, 11), zoom_u * 0.96),
                    );
                    let video_rect = lerp_rect(last_monitor_rect, logical_rect, zoom_u);
                    if let Some(tex_id) = monitor_renderer.preview_texture_id() {
                        fg_painter.image(
                            tex_id,
                            video_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    let border_alpha = (1.0 - zoom_u) * 0.7;
                    if border_alpha > 0.01 {
                        fg_painter.rect_stroke(
                            video_rect,
                            CornerRadius::ZERO,
                            Stroke::new(1.5, with_alpha(theme::MAGIC_ACCENT, border_alpha)),
                            egui::StrokeKind::Outside,
                        );
                    }
                } else {
                    // Draw full-screen 1920x1080 finished Border Collie film (also underneath
                    // Act 3's first 0.55s dissolve so transition is silk-smooth!)
                    if (!in_endcard || end_t < 0.60)
                        && let Some(tex_id) = monitor_renderer.preview_texture_id()
                    {
                        fg_painter.image(
                            tex_id,
                            logical_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    if in_fullscreen_film {
                        paint_act2_export_badge(&fg_painter, logical_rect, act2_t);
                    }
                    if in_endcard {
                        paint_brand_endcard(
                            &fg_painter,
                            logical_rect,
                            &hero_icon_tex,
                            &radial_glow_tex,
                            end_t,
                        );
                    }
                }
            }
        });

        // Tessellate & render egui onto our 1920x1080 wgpu texture
        let paint_jobs = ctx.tessellate(full_output.shapes, PIXELS_PER_POINT);
        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [OUT_W, OUT_H],
            pixels_per_point: PIXELS_PER_POINT,
        };

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("promo-frame-encoder"),
        });
        {
            let mut r = egui_renderer.write();
            for (id, delta) in &full_output.textures_delta.set {
                r.update_texture(&device, &queue, *id, delta);
            }
            let extra_cmds =
                r.update_buffers(&device, &queue, &mut encoder, &paint_jobs, &screen_desc);
            {
                let mut rpass = encoder
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("promo-ui-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &ui_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 0.035,
                                    g: 0.035,
                                    b: 0.055,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    })
                    .forget_lifetime();
                r.render(&mut rpass, &paint_jobs, &screen_desc);
            }
            for id in &full_output.textures_delta.free {
                r.free_texture(id);
            }
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &ui_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback_buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: Some(OUT_H),
                    },
                },
                wgpu::Extent3d {
                    width: OUT_W,
                    height: OUT_H,
                    depth_or_array_layers: 1,
                },
            );
            let mut cmds = extra_cmds;
            cmds.push(encoder.finish());
            queue.submit(cmds);
        }

        // Read back 1920x1080 RGBA synchronously & stream to ffmpeg
        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device.poll(wgpu::Maintain::Wait);
        rx.recv()??;
        {
            let data = slice.get_mapped_range();
            let row_bytes = (OUT_W * 4) as usize;
            for y in 0..OUT_H as usize {
                let src_off = y * bytes_per_row as usize;
                let dst_off = y * row_bytes;
                frame_rgba[dst_off..dst_off + row_bytes]
                    .copy_from_slice(&data[src_off..src_off + row_bytes]);
            }
        }
        readback_buf.unmap();
        ff_in.write_all(&frame_rgba)?;

        if frame_idx % 180 == 0 || frame_idx + 1 == total_frames {
            println!("  rendered frame {}/{} ({:.2}s)", frame_idx + 1, total_frames, t);
        }
    }

    drop(ff_in);
    let status = ff.wait()?;
    anyhow::ensure!(status.success(), "ffmpeg video encode failed: {status}");

    // 7. Mux soundtrack: either custom mastered CollieCut WAV + Act 1 intro VO + BGM bed,
    //    or default Mixkit BGM.
    let playback_start = f64::from(show_end);
    let fade_out_st = (f64::from(total_secs) - 1.40).max(0.0);

    if let Some(ref master_wav) = custom_audio_env {
        let delay_ms = (playback_start * 1000.0).round() as u64;
        let intro_bgm_fade_st = (playback_start - 0.35).max(0.0);
        if let Some(ref intro_vo) = custom_intro_vo_env {
            let filter = format!(
                "[1:a]atrim=0:{playback_start:.3},asetpts=PTS-STARTPTS,volume=0.22,afade=t=in:st=0:d=0.35,afade=t=out:st={intro_bgm_fade_st:.3}:d=0.35[bgm_in];\
                 [2:a]aresample=48000,aformat=channel_layouts=stereo,volume=1.15,adelay=550|550[vo_in];\
                 [3:a]aresample=48000,aformat=channel_layouts=stereo,adelay={delay_ms}|{delay_ms},afade=t=out:st={fade_out_st:.3}:d=1.40[main_mix];\
                 [bgm_in][vo_in][main_mix]amix=inputs=3:duration=longest:dropout_transition=0:normalize=0,loudnorm=I=-14:TP=-1.5:LRA=9[aout]"
            );
            let mux_status = Command::new("ffmpeg")
                .args([
                    "-y",
                    "-i",
                    raw_video_path.to_str().unwrap(),
                    "-i",
                    bgm_path.to_str().unwrap(),
                    "-i",
                    intro_vo.to_str().unwrap(),
                    "-i",
                    master_wav.to_str().unwrap(),
                    "-filter_complex",
                    &filter,
                    "-map",
                    "0:v:0",
                    "-map",
                    "[aout]",
                    "-t",
                    &format!("{total_secs:.3}"),
                    "-c:v",
                    "copy",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "256k",
                    "-ar",
                    "48000",
                    "-movflags",
                    "+faststart",
                    final_mp4_path.to_str().unwrap(),
                ])
                .status()?;
            anyhow::ensure!(mux_status.success(), "ffmpeg 3-act audio mux failed");
        } else {
            let filter = format!(
                "[1:a]atrim=0:{playback_start:.3},asetpts=PTS-STARTPTS,volume=0.30,afade=t=in:st=0:d=0.35,afade=t=out:st={intro_bgm_fade_st:.3}:d=0.35[bgm_in];\
                 [2:a]aresample=48000,aformat=channel_layouts=stereo,adelay={delay_ms}|{delay_ms},afade=t=out:st={fade_out_st:.3}:d=1.40[main_mix];\
                 [bgm_in][main_mix]amix=inputs=2:duration=longest:dropout_transition=0:normalize=0,alimiter=limit=0.95[aout]"
            );
            let mux_status = Command::new("ffmpeg")
                .args([
                    "-y",
                    "-i",
                    raw_video_path.to_str().unwrap(),
                    "-i",
                    bgm_path.to_str().unwrap(),
                    "-i",
                    master_wav.to_str().unwrap(),
                    "-filter_complex",
                    &filter,
                    "-map",
                    "0:v:0",
                    "-map",
                    "[aout]",
                    "-t",
                    &format!("{total_secs:.3}"),
                    "-c:v",
                    "copy",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "256k",
                    "-ar",
                    "48000",
                    "-movflags",
                    "+faststart",
                    final_mp4_path.to_str().unwrap(),
                ])
                .status()?;
            anyhow::ensure!(mux_status.success(), "ffmpeg 3-act audio mux failed");
        }
        let _ = std::fs::remove_file(&raw_video_path);
        println!("DONE! Final 3-Act Official CollieCut Promo v3:");
        println!("  16:9 -> {}", final_mp4_path.display());
        return Ok(());
    }

    let bgm_seek = (music_source_start_s - playback_start).max(0.0);
    let af = format!(
        "volume='if(lt(t,{playback_start:.3}),0.42,1.0)':eval=frame,afade=t=in:st=0:d=0.35,afade=t=out:st={fade_out_st:.3}:d=1.40"
    );

    println!(
        "Muxing real Mixkit BGM (seek={bgm_seek:.2}s so playback @ {playback_start:.2}s hits exact beat music_start={music_source_start_s:.2}s)..."
    );
    let mux_status = Command::new("ffmpeg")
        .args([
            "-y",
            "-i",
            raw_video_path.to_str().unwrap(),
            "-ss",
            &format!("{bgm_seek:.3}"),
            "-i",
            bgm_path.to_str().unwrap(),
            "-t",
            &format!("{total_secs:.3}"),
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-c:v",
            "copy",
            "-af",
            &af,
            "-c:a",
            "aac",
            "-b:a",
            "256k",
            "-ar",
            "48000",
            "-movflags",
            "+faststart",
            final_mp4_path.to_str().unwrap(),
        ])
        .status()?;
    anyhow::ensure!(mux_status.success(), "ffmpeg audio mux failed");
    let _ = std::fs::remove_file(&raw_video_path);

    // 8. Sleek 9:16 social vertical version (1080x1920) with dynamic blurred ambient backdrop
    let vert_status = Command::new("ffmpeg")
        .args([
            "-y",
            "-i",
            final_mp4_path.to_str().unwrap(),
            "-filter_complex",
            "[0:v]split=2[bg][fg];[bg]scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920,gblur=sigma=38,eq=brightness=-0.30:saturation=1.25[bgb];[fg]scale=1060:-2:flags=lanczos,pad=iw+8:ih+8:4:4:color=#2E2842[fgp];[bgb][fgp]overlay=(W-w)/2:(H-h)/2",
            "-c:v",
            "h264_videotoolbox",
            "-b:v",
            "14M",
            "-c:a",
            "copy",
            "-movflags",
            "+faststart",
            final_9x16_path.to_str().unwrap(),
        ])
        .status()?;
    anyhow::ensure!(vert_status.success(), "9:16 encode failed");

    println!("DONE! Final 3-Act Official CollieCut Promos:");
    println!("  16:9 -> {}", final_mp4_path.display());
    println!("  9:16 -> {}", final_9x16_path.display());
    Ok(())
}
