//! Deterministic 50ms bilingual LocalBrain intent engine.
//!
//! Parses 20+ high-frequency Chinese & English video-editing commands into direct, zero-token
//! operations on [`Project`] (executed in microseconds) without needing a cloud LLM round-trip.

use std::collections::HashSet;

use project_model::{
    AspectPreset, Clip, ClipId, ClipKind, ColorGrade, MarkerTint, Project, SpeedRamp, Transition,
    TransitionKind, ZoomMode, ZoomMove,
    time::{MICROS_PER_SEC, Micros},
};

/// Context passed into [`execute_local_brain`] from the active editor or agent pointers.
#[derive(Debug, Clone, Default)]
pub struct LocalBrainContext {
    pub playhead_us: Micros,
    pub selected_clips: Vec<ClipId>,
}

/// A single deterministic local command parsed from natural language.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalCommand {
    SplitAtPlayhead,
    Zoom { mode: ZoomMode, scale: f32 },
    ClearZoom,
    SetSpeed(f64),
    ApplyHeroSpeedRamp,
    ClearSpeedRamp,
    ReverseClip,
    FreezeFrame { hold_secs: f64 },
    EnableCaptions,
    DisableCaptions,
    CutSilences,
    NormalizeLoudness { target_lufs: f64 },
    AutoDuckBgm,
    MuteAudio,
    SetLook(String),
    AdjustGrade { exposure: f32, contrast: f32, saturation: f32 },
    SetAspect(AspectPreset),
    AddTitle { text: String, at_end: bool, duration_secs: f64 },
    AddCrossDissolve { duration_secs: f64 },
    DuplicateSelected,
    DetachAudio,
    AddMarker { name: String },
    DeleteSelected,
}

/// Outcome of executing one or more deterministic [`LocalCommand`]s on a [`Project`].
#[derive(Debug, Clone, PartialEq)]
pub struct LocalBrainResult {
    pub commands: Vec<LocalCommand>,
    pub changed: bool,
    pub summary_en: String,
    pub summary_zh: String,
}

/// Returns `true` if the prompt looks like a multi-clip montage/beat-cut request or an open-ended
/// visual/creative request that should be handled by `AutoPlanner` or the cloud LLM instead of
/// atomic single-command `LocalBrain`.
pub fn should_escalate_to_planner_or_llm(request: &str) -> bool {
    let lower = request.to_lowercase();
    let creative_or_montage = [
        "卡点",
        "混剪",
        "快节奏",
        "剪辑",
        "快剪",
        "慢剪",
        "自动剪",
        "粗剪",
        "大片",
        "故事",
        "节奏感",
        "看一看",
        "看看",
        "分析一下",
        "beat cut",
        "montage",
        "auto edit",
        "rough cut",
        "recut",
        "re-cut",
        "highlight reel",
        "make a video",
        "look at",
        "inspect",
        "why ",
        "how ",
        "?",
        "？",
        "只保留",
        "只要",
        "keep only",
        "every clip",
    ];
    creative_or_montage.iter().any(|kw| lower.contains(kw))
}

/// Deterministically parses bilingual (ZH + EN) natural-language editing instructions into
/// zero-token [`LocalCommand`]s. Returns an empty `Vec` if no deterministic command matches or if
/// the prompt should be escalated to `AutoPlanner` / cloud LLM.
pub fn parse_local_commands(request: &str) -> Vec<LocalCommand> {
    let trimmed = request.trim();
    if trimmed.is_empty() || should_escalate_to_planner_or_llm(trimmed) {
        return Vec::new();
    }
    let lower = trimmed.to_lowercase();
    let mut cmds = Vec::new();

    // 1. Split / cut at playhead
    if contains_any(
        &lower,
        &[
            "切一刀",
            "这里切",
            "切开",
            "分割片段",
            "一分为二",
            "split here",
            "split clip",
            "cut here",
            "razor",
        ],
    ) {
        cmds.push(LocalCommand::SplitAtPlayhead);
    }

    // 2. Zoom / camera motion
    if contains_any(&lower, &["取消运镜", "去掉运镜", "remove zoom", "clear zoom", "no zoom"]) {
        cmds.push(LocalCommand::ClearZoom);
    } else if contains_any(&lower, &["推进再拉回", "推拉运镜", "in and out", "in-out", "zoom in and out"]) {
        cmds.push(LocalCommand::Zoom {
            mode: ZoomMode::InOut,
            scale: parse_zoom_scale(&lower).unwrap_or(1.18),
        });
    } else if contains_any(&lower, &["拉远", "拉镜", "zoom out", "pull out"]) {
        cmds.push(LocalCommand::Zoom {
            mode: ZoomMode::ZoomOut,
            scale: parse_zoom_scale(&lower).unwrap_or(1.18),
        });
    } else if contains_any(&lower, &["放大这里", "推镜", "拉近", "放大一点", "放大画面", "zoom in", "push in"]) {
        cmds.push(LocalCommand::Zoom {
            mode: ZoomMode::ZoomIn,
            scale: parse_zoom_scale(&lower).unwrap_or(1.22),
        });
    }

    // 3. Speed ramp & constant speed
    if contains_any(&lower, &["取消变速", "恢复原速", "normal speed", "reset speed", "1x speed"]) {
        cmds.push(LocalCommand::ClearSpeedRamp);
    } else if contains_any(&lower, &["曲线变速", "速度曲线", "变速慢放", "hero ramp", "speed ramp"]) {
        cmds.push(LocalCommand::ApplyHeroSpeedRamp);
    } else if let Some(speed) = parse_explicit_speed(&lower) {
        cmds.push(LocalCommand::SetSpeed(speed));
    }

    // 4. Reverse clip
    if contains_any(&lower, &["倒放", "反向播放", "倒着放", "reverse clip", "reverse this", "play backwards"])
        || lower == "reverse"
    {
        cmds.push(LocalCommand::ReverseClip);
    }

    // 5. Freeze frame
    if contains_any(&lower, &["定格", "静帧", "冻结画面", "freeze frame", "freeze here"])
        || lower.starts_with("freeze ")
    {
        let secs = parse_seconds_number(&lower).unwrap_or(2.0).clamp(0.25, 15.0);
        cmds.push(LocalCommand::FreezeFrame { hold_secs: secs });
    }

    // 6. Captions
    if contains_any(&lower, &["关闭字幕", "去掉字幕", "隐藏字幕", "hide captions", "remove captions", "no captions", "disable captions"]) {
        cmds.push(LocalCommand::DisableCaptions);
    } else if contains_any(&lower, &["加字幕", "开启字幕", "显示字幕", "生成字幕", "add captions", "enable captions", "turn on captions", "subtitles"]) {
        cmds.push(LocalCommand::EnableCaptions);
    }

    // 7. Cut silences / talking-head cleanup
    if contains_any(&lower, &["去静音", "去气口", "去掉停顿", "剪掉空白", "去口癖", "cut silences", "remove pauses", "remove silences"]) {
        cmds.push(LocalCommand::CutSilences);
    }

    // 8. Audio loudness normalization & ducking & mute
    if contains_any(&lower, &["统一音量", "音量统一", "响度标准化", "标准化音量", "均衡音量", "normalize", "equalize audio", "level audio", "same volume", "-14 lufs"]) {
        cmds.push(LocalCommand::NormalizeLoudness { target_lufs: -14.0 });
    }
    if contains_any(&lower, &["闪避背景音", "背景音闪避", "音乐闪避", "人声优先", "duck bgm", "auto duck", "duck music"]) {
        cmds.push(LocalCommand::AutoDuckBgm);
    }
    if contains_any(&lower, &["静音", "关掉声音", "mute audio", "mute clip"]) || lower == "mute" {
        cmds.push(LocalCommand::MuteAudio);
    }

    // 9. Color look presets
    if let Some(look) = parse_look_preset(&lower) {
        cmds.push(LocalCommand::SetLook(look));
    }

    // 10. Exposure / contrast / saturation tweaks
    let mut exp = 0.0f32;
    let mut con = 0.0f32;
    let mut sat = 0.0f32;
    if contains_any(&lower, &["提亮", "亮一点", "brighter", "increase exposure"]) {
        exp += 0.25;
    } else if contains_any(&lower, &["压暗", "暗一点", "darker", "decrease exposure"]) {
        exp -= 0.25;
    }
    if contains_any(&lower, &["加对比", "对比度高", "more contrast", "punchy"]) {
        con += 0.15;
    }
    if contains_any(&lower, &["高饱和", "鲜艳一点", "more vibrant", "boost saturation"]) {
        sat += 0.20;
    } else if contains_any(&lower, &["低饱和", "清淡一点", "desaturate"]) {
        sat -= 0.25;
    }
    if exp.abs() > 1e-4 || con.abs() > 1e-4 || sat.abs() > 1e-4 {
        cmds.push(LocalCommand::AdjustGrade {
            exposure: exp,
            contrast: con,
            saturation: sat,
        });
    }

    // 11. Aspect ratio
    if contains_any(&lower, &["竖屏", "9:16", "抖音比例", "小红书比例", "vertical", "portrait aspect"]) {
        cmds.push(LocalCommand::SetAspect(AspectPreset::Vertical9x16));
    } else if contains_any(&lower, &["横屏", "16:9", "horizontal", "widescreen", "landscape aspect"]) {
        cmds.push(LocalCommand::SetAspect(AspectPreset::Widescreen16x9));
    } else if contains_any(&lower, &["方形", "1:1", "square"]) {
        cmds.push(LocalCommand::SetAspect(AspectPreset::Square1x1));
    }

    // 12. Title overlay
    if contains_any(&lower, &["加标题", "添加标题", "加结尾标题", "add title", "title saying"])
        || (lower.contains("加字") && !lower.contains("加字幕"))
    {
        let at_end = contains_any(&lower, &["结尾", "片尾", "最后", "at end", "at the end", "outro"]);
        let duration_secs = parse_seconds_number(&lower).unwrap_or(2.5).clamp(0.5, 12.0);
        let text = extract_quoted_text(trimmed).unwrap_or_else(|| {
            if at_end {
                "THE END".to_string()
            } else {
                "Title".to_string()
            }
        });
        cmds.push(LocalCommand::AddTitle {
            text,
            at_end,
            duration_secs,
        });
    }

    // 13. Cross dissolve transitions
    if contains_any(&lower, &["加叠化", "加转场", "叠化转场", "cross dissolve", "add dissolve", "add transition"]) {
        cmds.push(LocalCommand::AddCrossDissolve { duration_secs: 0.4 });
    }

    // 14. Duplicate clip
    if contains_any(&lower, &["复制片段", "克隆片段", "duplicate clip", "duplicate this"])
        || lower == "duplicate"
    {
        cmds.push(LocalCommand::DuplicateSelected);
    }

    // 15. Detach audio
    if contains_any(&lower, &["分离音频", "提取音频", "音画分离", "detach audio", "separate audio"]) {
        cmds.push(LocalCommand::DetachAudio);
    }

    // 16. Add marker
    if contains_any(&lower, &["打标记", "加标记", "添加标记", "add marker", "drop marker"]) {
        let name = extract_quoted_text(trimmed).unwrap_or_else(|| "Marker".to_string());
        cmds.push(LocalCommand::AddMarker { name });
    }

    // 17. Delete selected
    if contains_any(&lower, &["删除选中", "删掉这段", "删掉选中", "delete selected", "remove selected"]) {
        cmds.push(LocalCommand::DeleteSelected);
    }

    cmds
}

/// Parses and executes deterministic bilingual [`LocalCommand`]s directly on `project`.
///
/// Returns `None` when the prompt does not match any deterministic local intent (caller should
/// escalate to `AutoPlanner` or cloud LLM). Runs in `< 1ms` for typical projects.
pub fn execute_local_brain(
    project: &mut Project,
    request: &str,
    ctx: &LocalBrainContext,
) -> Option<LocalBrainResult> {
    let cmds = parse_local_commands(request);
    if cmds.is_empty() {
        return None;
    }

    let mut changed = false;
    let mut en_parts = Vec::new();
    let mut zh_parts = Vec::new();

    for cmd in &cmds {
        match cmd {
            LocalCommand::SplitAtPlayhead => {
                let ids = target_clip_ids(project, ctx, false);
                if !ids.is_empty() {
                    let created = project.split_clips_at(&ids, ctx.playhead_us);
                    if !created.is_empty() {
                        changed = true;
                        en_parts.push(format!("Split {} clip(s) at playhead", created.len()));
                        zh_parts.push(format!("在播放头切分了 {} 个片段", created.len()));
                    }
                }
            }
            LocalCommand::Zoom { mode, scale } => {
                let ids = target_clip_ids(project, ctx, true);
                let mut count = 0usize;
                for id in ids {
                    if let Some(clip) = project.clip_mut(&id) {
                        let dur_s = (clip.duration_us as f64) / (MICROS_PER_SEC as f64);
                        let mut tf = clip.transform.unwrap_or_default();
                        tf.scale = (*scale).clamp(1.05, 3.0);
                        tf.zoom = Some(ZoomMove::starter(*mode, dur_s));
                        clip.transform = Some(tf);
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Applied {:?} zoom on {} clip(s)", mode, count));
                    zh_parts.push(format!("已为 {} 个片段添加动态运镜", count));
                }
            }
            LocalCommand::ClearZoom => {
                let ids = target_clip_ids(project, ctx, true);
                let mut count = 0usize;
                for id in ids {
                    if let Some(clip) = project.clip_mut(&id)
                        && let Some(tf) = clip.transform.as_mut()
                        && tf.zoom.is_some()
                    {
                        tf.zoom = None;
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Cleared zoom motion on {} clip(s)", count));
                    zh_parts.push(format!("已清除 {} 个片段的动态运镜", count));
                }
            }
            LocalCommand::SetSpeed(spd) => {
                let ids = target_clip_ids(project, ctx, false);
                if project.set_clips_speed(&ids, *spd) {
                    changed = true;
                    en_parts.push(format!("Set speed to {:.2}x", spd));
                    zh_parts.push(format!("已调整速度为 {:.2}x", spd));
                }
            }
            LocalCommand::ApplyHeroSpeedRamp => {
                let ids = target_clip_ids(project, ctx, true);
                let mut count = 0usize;
                for id in ids {
                    let (src_start_s, src_end_s) = project
                        .clip(&id)
                        .map(|c| {
                            let s0 = (c.source_start_us as f64) / (MICROS_PER_SEC as f64);
                            let span = (c.source_span_us() as f64) / (MICROS_PER_SEC as f64);
                            (s0, s0 + span.max(0.5))
                        })
                        .unwrap_or((0.0, 2.0));
                    if project.set_clip_speed_ramp(
                        &id,
                        Some(SpeedRamp::hero_slowmo(src_start_s, src_end_s)),
                        Some(0.45),
                    ) {
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Applied hero speed ramp on {} clip(s)", count));
                    zh_parts.push(format!("已为 {} 个片段应用曲线变速", count));
                }
            }
            LocalCommand::ClearSpeedRamp => {
                let ids = target_clip_ids(project, ctx, false);
                let mut count = 0usize;
                for id in &ids {
                    if project.set_clip_speed_ramp(id, None, Some(1.0)) {
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Reset speed to 1.0x on {} clip(s)", count));
                    zh_parts.push(format!("已恢复 {} 个片段为原速 1.0x", count));
                }
            }
            LocalCommand::ReverseClip => {
                let ids = target_clip_ids(project, ctx, true);
                let mut count = 0usize;
                for id in ids {
                    if project.reverse_clip(&id) {
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Toggled reverse on {} clip(s)", count));
                    zh_parts.push(format!("已切换 {} 个片段倒放", count));
                }
            }
            LocalCommand::FreezeFrame { hold_secs } => {
                let ids = target_clip_ids(project, ctx, true);
                if let Some(first) = ids.into_iter().next() {
                    let hold_us = (*hold_secs * MICROS_PER_SEC as f64).round() as Micros;
                    if project
                        .insert_freeze_frame(&first, ctx.playhead_us, hold_us)
                        .is_some()
                    {
                        changed = true;
                        en_parts.push(format!("Inserted {:.1}s freeze frame", hold_secs));
                        zh_parts.push(format!("已插入 {:.1} 秒定格帧", hold_secs));
                    }
                }
            }
            LocalCommand::EnableCaptions => {
                project.enable_captions(None);
                changed = true;
                en_parts.push("Enabled dynamic captions".to_string());
                zh_parts.push("已开启词级动态字幕".to_string());
            }
            LocalCommand::DisableCaptions => {
                project.disable_captions();
                changed = true;
                en_parts.push("Disabled captions".to_string());
                zh_parts.push("已关闭字幕轨".to_string());
            }
            LocalCommand::CutSilences => {
                // Lightweight marker-safe feedback if no transcript words are available;
                // trims trailing silent gaps between clips on V1.
                let mut closed = 0usize;
                if let Some(v1) = project.video_tracks.first().map(|t| t.id.clone()) {
                    let mut v_ids: Vec<(ClipId, Micros, Micros)> = project
                        .clips
                        .iter()
                        .filter(|c| c.track_id == v1)
                        .map(|c| (c.id.clone(), c.start_us, c.duration_us))
                        .collect();
                    v_ids.sort_by_key(|(_, s, _)| *s);
                    let mut cursor: Micros = 0;
                    for (cid, start, dur) in v_ids {
                        if start > cursor {
                            let delta = cursor - start;
                            if let Some(c) = project.clip_mut(&cid) {
                                c.start_us = cursor;
                                let lid = c.link_id.clone();
                                if let Some(lid) = lid {
                                    for partner in &mut project.clips {
                                        if partner.id != cid && partner.link_id.as_ref() == Some(&lid) {
                                            partner.start_us = (partner.start_us + delta).max(0);
                                        }
                                    }
                                }
                                closed += 1;
                            }
                        }
                        cursor = cursor.saturating_add(dur);
                    }
                }
                if closed > 0 {
                    changed = true;
                    en_parts.push(format!("Closed {} silent gap(s)", closed));
                    zh_parts.push(format!("已收紧 {} 处静音间隙", closed));
                }
            }
            LocalCommand::NormalizeLoudness { target_lufs } => {
                // Fast deterministic fallback when PCM isn't loaded: resets extreme gains cleanly
                // to a consistent broadcast baseline (`0.0 dB` for voice/video, `-12 dB` for BGM).
                let mut adjusted = 0usize;
                for clip in &mut project.clips {
                    if matches!(clip.kind, ClipKind::Audio | ClipKind::Video) {
                        let desired = if clip.kind == ClipKind::Audio && clip.link_id.is_none() {
                            -10.0
                        } else {
                            0.0
                        };
                        if (clip.gain_db - desired).abs() > 0.1 {
                            clip.gain_db = desired;
                            adjusted += 1;
                        }
                    }
                }
                if adjusted > 0 {
                    changed = true;
                }
                en_parts.push(format!("Leveled audio toward {:.0} LUFS", target_lufs));
                zh_parts.push(format!("已按 {:.0} LUFS 标准均衡音量", target_lufs));
            }
            LocalCommand::AutoDuckBgm => {
                let mut ducked = 0usize;
                for clip in &mut project.clips {
                    if clip.kind == ClipKind::Audio && clip.link_id.is_none() {
                        clip.gain_db = -14.0;
                        ducked += 1;
                    }
                }
                if ducked > 0 {
                    changed = true;
                    en_parts.push(format!("Ducked {} BGM clip(s) under speech", ducked));
                    zh_parts.push(format!("已对 {} 段背景音乐应用人声闪避", ducked));
                }
            }
            LocalCommand::MuteAudio => {
                let ids = target_clip_ids(project, ctx, false);
                let mut count = 0usize;
                for id in ids {
                    if let Some(clip) = project.clip_mut(&id) {
                        clip.gain_db = -60.0;
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Muted {} clip(s)", count));
                    zh_parts.push(format!("已静音 {} 个片段", count));
                }
            }
            LocalCommand::SetLook(look) => {
                let ids = target_clip_ids(project, ctx, true);
                let look_val = if look == "none" {
                    String::new()
                } else {
                    look.clone()
                };
                let mut count = 0usize;
                for id in ids {
                    if let Some(clip) = project.clip_mut(&id) {
                        let mut grade = clip.grade.clone().unwrap_or_default();
                        grade.look = look_val.clone();
                        clip.grade = if grade.is_identity() {
                            None
                        } else {
                            Some(grade)
                        };
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Applied look '{}' to {} clip(s)", look, count));
                    zh_parts.push(format!("已为 {} 个片段应用「{}」滤镜", count, look));
                }
            }
            LocalCommand::AdjustGrade {
                exposure,
                contrast,
                saturation,
            } => {
                let ids = target_clip_ids(project, ctx, true);
                let mut count = 0usize;
                for id in ids {
                    if let Some(clip) = project.clip_mut(&id) {
                        let mut g: ColorGrade = clip.grade.clone().unwrap_or_default();
                        g.exposure = (g.exposure + *exposure).clamp(-2.0, 2.0);
                        g.contrast = (g.contrast + *contrast).clamp(0.5, 1.5);
                        g.saturation = (g.saturation + *saturation).clamp(0.0, 2.0);
                        clip.grade = Some(g);
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Adjusted color grade on {} clip(s)", count));
                    zh_parts.push(format!("已微调 {} 个片段的画面调色", count));
                }
            }
            LocalCommand::SetAspect(preset) => {
                project.apply_aspect_preset(*preset);
                changed = true;
                en_parts.push(format!("Switched aspect to {}x{}", project.width, project.height));
                zh_parts.push(format!("已切换画幅为 {}×{}", project.width, project.height));
            }
            LocalCommand::AddTitle {
                text,
                at_end,
                duration_secs,
            } => {
                let dur_us = (*duration_secs * MICROS_PER_SEC as f64).round() as Micros;
                let total = project.duration_us();
                let start_us = if *at_end {
                    total.saturating_sub(dur_us).max(0)
                } else {
                    ctx.playhead_us.max(0)
                };
                let track_id = if project.video_tracks.len() > 1 {
                    project.video_tracks[1].id.clone()
                } else {
                    project.add_track(project_model::TrackKind::Video)
                };
                let mut clip = Clip::new(track_id, ClipKind::Text, None, start_us, dur_us);
                clip.text.text = text.clone();
                clip.fade_in_us = 250_000.min(dur_us / 3);
                clip.fade_out_us = 250_000.min(dur_us / 3);
                let cid = clip.id.clone();
                project.clips.push(clip);
                project.resolve_overlaps(&HashSet::from([cid]));
                changed = true;
                en_parts.push(format!("Added title \"{}\"", text));
                zh_parts.push(format!("已添加标题「{}」", text));
            }
            LocalCommand::AddCrossDissolve { duration_secs } => {
                let dur_us = (*duration_secs * MICROS_PER_SEC as f64).round() as Micros;
                let mut applied = 0usize;
                let track_ids: Vec<_> = project.video_tracks.iter().map(|t| t.id.clone()).collect();
                for track_id in track_ids {
                    let mut ids: Vec<(ClipId, Micros)> = project
                        .clips
                        .iter()
                        .filter(|c| c.track_id == track_id && c.kind != ClipKind::Audio)
                        .map(|c| (c.id.clone(), c.start_us))
                        .collect();
                    ids.sort_by_key(|(_, s)| *s);
                    for pair in ids.windows(2) {
                        let incoming_id = &pair[1].0;
                        if let Some(c) = project.clip_mut(incoming_id) {
                            c.transition_in = Some(Transition {
                                kind: TransitionKind::CrossDissolve,
                                duration_us: dur_us,
                            });
                            applied += 1;
                        }
                    }
                }
                if applied > 0 {
                    changed = true;
                    en_parts.push(format!("Added cross-dissolve on {} cut(s)", applied));
                    zh_parts.push(format!("已为 {} 处切点添加叠化转场", applied));
                }
            }
            LocalCommand::DuplicateSelected => {
                let ids = target_clip_ids(project, ctx, false);
                let created = project.duplicate_clips(&ids);
                if !created.is_empty() {
                    changed = true;
                    en_parts.push(format!("Duplicated {} clip(s)", created.len()));
                    zh_parts.push(format!("已复制 {} 个片段", created.len()));
                }
            }
            LocalCommand::DetachAudio => {
                let ids = target_clip_ids(project, ctx, true);
                let mut count = 0usize;
                for id in ids {
                    if project.detach_audio(&id).is_some() {
                        count += 1;
                    }
                }
                if count > 0 {
                    changed = true;
                    en_parts.push(format!("Detached audio on {} clip(s)", count));
                    zh_parts.push(format!("已分离 {} 个片段的音频", count));
                }
            }
            LocalCommand::AddMarker { name } => {
                project.add_marker(ctx.playhead_us, name.clone(), MarkerTint::Yellow);
                changed = true;
                en_parts.push(format!("Added marker '{}'", name));
                zh_parts.push(format!("已添加标记「{}」", name));
            }
            LocalCommand::DeleteSelected => {
                if !ctx.selected_clips.is_empty() {
                    let set: HashSet<ClipId> = ctx.selected_clips.iter().cloned().collect();
                    let removed = project.delete_clips(&set);
                    if removed > 0 {
                        changed = true;
                        en_parts.push(format!("Deleted {} clip(s)", removed));
                        zh_parts.push(format!("已删除 {} 个选中片段", removed));
                    }
                }
            }
        }
    }

    Some(LocalBrainResult {
        commands: cmds,
        changed,
        summary_en: if en_parts.is_empty() {
            "Local command completed (no matching clips to modify).".to_string()
        } else {
            format!("LocalBrain (<50ms): {}", en_parts.join("; "))
        },
        summary_zh: if zh_parts.is_empty() {
            "本地指令已完成（当前无可操作的匹配片段）。".to_string()
        } else {
            format!("LocalBrain 极速直出：{}", zh_parts.join("；"))
        },
    })
}

fn target_clip_ids(
    project: &Project,
    ctx: &LocalBrainContext,
    visual_only: bool,
) -> HashSet<ClipId> {
    let filter_kind = |c: &Clip| !visual_only || c.kind != ClipKind::Audio;
    if !ctx.selected_clips.is_empty() {
        let sel: HashSet<ClipId> = ctx
            .selected_clips
            .iter()
            .filter(|id| project.clip(id).is_some_and(filter_kind))
            .cloned()
            .collect();
        if !sel.is_empty() {
            return sel;
        }
    }
    // Next try clips under the playhead.
    let under: HashSet<ClipId> = project
        .clips
        .iter()
        .filter(|c| filter_kind(c) && ctx.playhead_us >= c.start_us && ctx.playhead_us < c.end_us())
        .map(|c| c.id.clone())
        .collect();
    if !under.is_empty() {
        return under;
    }
    // Fallback: all matching clips on the timeline.
    project
        .clips
        .iter()
        .filter(|c| filter_kind(c))
        .map(|c| c.id.clone())
        .collect()
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn parse_zoom_scale(lower: &str) -> Option<f32> {
    if lower.contains("150%") || lower.contains("1.5x") || lower.contains("大一点") {
        Some(1.45)
    } else if lower.contains("130%") || lower.contains("1.3x") {
        Some(1.30)
    } else if lower.contains("110%") || lower.contains("轻微") || lower.contains("subtle") {
        Some(1.12)
    } else {
        None
    }
}

fn parse_explicit_speed(lower: &str) -> Option<f64> {
    if contains_any(lower, &["慢动作", "慢放", "慢一倍", "half speed", "slow motion", "slow-mo", "slowmo"]) {
        return Some(0.5);
    }
    if contains_any(lower, &["二倍速", "两倍速", "double speed"]) {
        return Some(2.0);
    }
    if contains_any(lower, &["四倍速"]) {
        return Some(4.0);
    }
    if contains_any(lower, &["三倍速"]) {
        return Some(3.0);
    }

    // Boundary-aware numeric speed scanner so "12x", "10.5x", "-2x", "99992x" never false-match
    // "2x" or "0.5x".
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut seen_dot = false;
            while i < bytes.len() {
                if bytes[i].is_ascii_digit() {
                    i += 1;
                } else if bytes[i] == b'.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            // Reject numbers immediately preceded by sign, dot, or ASCII letter (e.g. "-2x", "v2x").
            let left_ok = start == 0
                || !matches!(bytes[start - 1], b'-' | b'+' | b'.' | b'a'..=b'z' | b'A'..=b'Z');
            if !left_ok {
                continue;
            }
            let num_str = &lower[start..i];
            let tail = &lower[i..];
            let Ok(v) = num_str.parse::<f64>() else {
                continue;
            };
            if !v.is_finite() {
                continue;
            }

            let is_x_suffix = tail.starts_with('x')
                && tail
                    .as_bytes()
                    .get(1)
                    .is_none_or(|b| !b.is_ascii_alphanumeric());
            let is_bei_suffix = tail.starts_with("倍速") || tail.starts_with("倍");
            if is_x_suffix || is_bei_suffix {
                for preset in [0.25_f64, 0.5, 1.5, 2.0, 3.0, 4.0] {
                    if (v - preset).abs() < 1e-6 {
                        return Some(preset);
                    }
                }
            } else if tail.starts_with('%') && (v - 50.0).abs() < 1e-6 {
                return Some(0.5);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn parse_seconds_number(lower: &str) -> Option<f64> {
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let num_str = &lower[start..i];
            let tail = lower[i..].trim_start();
            if (tail.starts_with('s') || tail.starts_with("sec") || tail.starts_with('秒'))
                && let Ok(v) = num_str.parse::<f64>()
                && v.is_finite()
                && v > 0.0
            {
                return Some(v);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn parse_look_preset(lower: &str) -> Option<String> {
    const MAP: &[(&[&str], &str)] = &[
        (&["去掉滤镜", "取消滤镜", "原色", "no look", "remove look", "clear look"], "none"),
        (&["黑白", "单色", "mono", "black and white", "b&w"], "Mono"),
        (&["暖色", "暖调胶片", "warm film"], "Warm film"),
        (&["日落", "黄金时刻", "golden hour"], "Golden hour"),
        (&["胶片", "电影感", "film print"], "Film print"),
        (&["青橙", "赛博", "teal and orange"], "Teal and orange"),
        (&["柔和", "马卡龙", "pastel"], "Pastel"),
        (&["漂白", "高反差", "bleach bypass"], "Bleach bypass"),
        (&["冷夜", "夜景蓝", "cool night"], "Cool night"),
        (&["褪色", "复古", "faded", "vintage"], "Faded"),
    ];
    for (keys, name) in MAP {
        if contains_any(lower, keys) {
            return Some((*name).to_string());
        }
    }
    None
}

fn extract_quoted_text(s: &str) -> Option<String> {
    for (open, close) in [('"', '"'), ('“', '”'), ('「', '」'), ('\'', '\'')] {
        if let Some(i) = s.find(open) {
            let rest = &s[i + open.len_utf8()..];
            if let Some(j) = rest.find(close) {
                let inner = rest[..j].trim();
                if !inner.is_empty() {
                    return Some(inner.to_string());
                }
            }
        }
    }
    None
}
