//! Multi-Agent Studio Orchestrator (`run_multi_agent_studio`).
//!
//! Coordinates 5 specialized autonomous editing roles on an isolated timeline draft:
//! 1. **RoughCutDirector** (`Director`) — rough cut / LocalBrain edits + Smart Auto-Reframe
//! 2. **Colorist** (`Colorist`) — cohesive look grade & subtle cinematic polish
//! 3. **Captionist** (`Captionist`) — dynamic karaoke captions & safe-zone typography
//! 4. **AudioMixer** (`Mixer`) — ITU-R BS.1770 `-14 LUFS` loudness normalization + BGM ducking
//! 5. **VisualCritic** (`Critic`) — GPU offscreen frame self-critique + automatic self-repair
//!
//! Each specialist emits live [`AgentPresenceEvent`] cursor updates on [`SharedProjectHost`]
//! when running against the live editor, while committing the complete multi-agent pass cleanly.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use audio_engine::{
    apply_dialogue_ducking, decode_audio_48k_stereo, normalize_project_loudness,
};
use auto_planner::{LocalBrainContext, execute_local_brain, parse_recipe};
use media_analyzer::auto_reframe_project;
use media_engine::DecodeBackend;
use project_model::{AspectPreset, AssetId, MediaKind, ClipEffects, ClipKind, ColorGrade, Project};
use serde::{Deserialize, Serialize};
use speech_engine::{TranscriptCache, load_cached_or_sidecar_transcript};
use timeline_engine::{apply_self_critique_fixes, audit_project_visual_and_audio};

use crate::tools::SharedProjectHost;

/// Specialized creative role inside CollieCut's Multi-Agent Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StudioRole {
    RoughCutDirector,
    Colorist,
    Captionist,
    AudioMixer,
    VisualCritic,
}

impl StudioRole {
    pub const fn agent_name(self) -> &'static str {
        match self {
            Self::RoughCutDirector => "Director",
            Self::Colorist => "Colorist",
            Self::Captionist => "Captionist",
            Self::AudioMixer => "Mixer",
            Self::VisualCritic => "Critic",
        }
    }
}

/// Per-agent execution record emitted by [`run_multi_agent_studio`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioStepReport {
    pub role: StudioRole,
    pub agent_name: String,
    pub actions: Vec<String>,
    pub changed: bool,
    pub elapsed_ms: u64,
}

/// Complete Multi-Agent Studio run report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultiAgentStudioReport {
    pub steps: Vec<StudioStepReport>,
    pub critique_before: Option<u32>,
    pub critique_after: Option<u32>,
    pub changed: bool,
    pub summary_en: String,
    pub summary_zh: String,
}

/// Executes the 5-specialist Multi-Agent Studio pipeline directly on `project` (in-place on a
/// draft clone), optionally emitting live `AgentPresence` cursor events onto `presence_host`.
pub fn run_multi_agent_studio(
    project: &mut Project,
    brief: &str,
    target_aspect: Option<AspectPreset>,
    auto_fix: bool,
    backend: DecodeBackend,
    presence_host: Option<&SharedProjectHost>,
) -> MultiAgentStudioReport {
    let initial_snapshot = project.clone();
    let mut steps = Vec::with_capacity(5);
    let lower = brief.to_lowercase();

    let emit_presence = |role: StudioRole, tool: &str, proj: &Project| {
        if let Some(host) = presence_host {
            let first_visual = proj
                .clips
                .iter()
                .find(|c| c.kind != ClipKind::Audio)
                .map(|c| c.id.clone());
            host.record_agent_presence(role.agent_name(), tool, first_visual, Some(0));
        }
    };

    // ---- Role 1: RoughCutDirector ----
    {
        let t0 = Instant::now();
        let mut actions = Vec::new();
        let before_step = project.clone();
        emit_presence(StudioRole::RoughCutDirector, "studio_direct", project);

        // If timeline is empty but assets exist, assemble visual clips first, then trim any
        // standalone BGM/audio assets to the visual timeline end with a clean fade-out so the
        // export never ends in an unintended trailing black screen.
        if project.clips.is_empty() && !project.assets.is_empty() {
            let visual_ids: Vec<AssetId> = project
                .assets
                .iter()
                .filter(|a| !matches!(a.kind, MediaKind::Audio))
                .map(|a| a.id.clone())
                .collect();
            let audio_ids: Vec<AssetId> = project
                .assets
                .iter()
                .filter(|a| matches!(a.kind, MediaKind::Audio))
                .map(|a| a.id.clone())
                .collect();

            let mut appended = 0usize;
            for aid in visual_ids {
                if !project.append_asset(&aid).is_empty() {
                    appended += 1;
                }
            }
            let visual_end_us = project
                .clips
                .iter()
                .filter(|c| c.kind != ClipKind::Audio)
                .map(|c| c.end_us())
                .max()
                .unwrap_or(0);

            let min_dur = project.min_clip_duration_us();
            let mut trimmed_bgm = 0usize;
            for aid in audio_ids {
                let inserted = project.append_asset(&aid);
                if !inserted.is_empty() {
                    appended += 1;
                    if visual_end_us > 0 {
                        for cid in inserted {
                            if let Some(clip) = project.clip_mut(&cid)
                                && clip.kind == ClipKind::Audio
                                && clip.end_us() > visual_end_us
                            {
                                if clip.start_us >= visual_end_us {
                                    clip.duration_us = 0;
                                } else {
                                    clip.duration_us =
                                        (visual_end_us - clip.start_us).max(min_dur);
                                    clip.fade_out_us = clip.fade_out_us.max(500_000);
                                    clip.clamp_fades();
                                }
                                trimmed_bgm += 1;
                            }
                        }
                        project.clips.retain(|c| c.duration_us > 0);
                    }
                }
            }
            if appended > 0 {
                actions.push(format!("Assembled {appended} library asset(s) onto timeline"));
            }
            if trimmed_bgm > 0 {
                actions.push(format!(
                    "Trimmed {trimmed_bgm} standalone audio clip(s) to visual end ({:.2}s) with fade-out",
                    visual_end_us as f64 / 1_000_000.0
                ));
            }
        }

        // Apply any deterministic LocalBrain instructions from the brief.
        if !brief.trim().is_empty() {
            let ctx = LocalBrainContext {
                playhead_us: 0,
                selected_clips: Vec::new(),
            };
            if let Some(res) = execute_local_brain(project, brief, &ctx)
                && res.changed
            {
                actions.push(res.summary_en);
            }
        }

        // Apply Smart Subject-Tracking Auto-Reframe if requested via parameter or brief.
        let inferred_aspect = target_aspect.or_else(|| {
            if lower.contains("9:16") || lower.contains("竖屏") || lower.contains("vertical") {
                Some(AspectPreset::Vertical9x16)
            } else if lower.contains("1:1") || lower.contains("方形") || lower.contains("square") {
                Some(AspectPreset::Square1x1)
            } else if lower.contains("4:5") {
                Some(AspectPreset::Portrait4x5)
            } else {
                None
            }
        });
        if let Some(preset) = inferred_aspect {
            let reframe = auto_reframe_project(project, preset, true, backend);
            actions.push(format!(
                "Smart Auto-Reframe -> {}x{} ({} clip(s), {} tracking KF)",
                reframe.target_width,
                reframe.target_height,
                reframe.reframed_clips.len(),
                reframe.total_keyframes_created
            ));
        }

        steps.push(StudioStepReport {
            role: StudioRole::RoughCutDirector,
            agent_name: StudioRole::RoughCutDirector.agent_name().to_string(),
            changed: *project != before_step,
            actions,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        });
    }

    // ---- Role 2: Colorist ----
    {
        let t0 = Instant::now();
        let mut actions = Vec::new();
        let before_step = project.clone();
        emit_presence(StudioRole::Colorist, "set_grade", project);

        let recipe = parse_recipe(brief, project);
        let desired_look = recipe.look.clone().or_else(|| {
            if lower.contains("电影") || lower.contains("cinema") || lower.contains("filmic") {
                Some("Film print".to_string())
            } else if lower.contains("暖") || lower.contains("warm") {
                Some("Warm film".to_string())
            } else {
                None
            }
        });
        let want_vignette = lower.contains("电影") || lower.contains("cinema") || lower.contains("暗角") || lower.contains("vignette");

        if let Some(ref look) = desired_look {
            let mut graded = 0usize;
            for clip in &mut project.clips {
                if matches!(clip.kind, ClipKind::Video | ClipKind::Image) {
                    let mut g = clip.grade.clone().unwrap_or_else(ColorGrade::default);
                    g.look = if look == "none" {
                        String::new()
                    } else {
                        look.clone()
                    };
                    clip.grade = (!g.is_identity()).then_some(g);
                    graded += 1;
                }
            }
            if graded > 0 {
                actions.push(format!("Graded {graded} visual clip(s) with '{look}'"));
            }
        }
        if want_vignette {
            let mut fx_count = 0usize;
            for clip in &mut project.clips {
                if matches!(clip.kind, ClipKind::Video | ClipKind::Image) {
                    let mut fx = clip.effects.unwrap_or_else(ClipEffects::default);
                    if fx.vignette < 0.25 {
                        fx.vignette = 0.28;
                        clip.effects = Some(fx);
                        fx_count += 1;
                    }
                }
            }
            if fx_count > 0 {
                actions.push(format!("Added subtle cinematic vignette to {fx_count} clip(s)"));
            }
        }

        steps.push(StudioStepReport {
            role: StudioRole::Colorist,
            agent_name: StudioRole::Colorist.agent_name().to_string(),
            changed: *project != before_step,
            actions,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        });
    }

    // ---- Role 3: Captionist ----
    {
        let t0 = Instant::now();
        let mut actions = Vec::new();
        let before_step = project.clone();
        emit_presence(StudioRole::Captionist, "set_captions", project);

        let wants_captions = (lower.contains("字幕")
            || lower.contains("caption")
            || lower.contains("subtitle")
            || !project.asset_transcripts.is_empty()
            || project.captions.is_some())
            && !lower.contains("不要字幕")
            && !lower.contains("no captions");
        if wants_captions {
            // Hydrate missing transcripts from sidecar .srt / .transcript.json, disk cache, or
            // local Whisper/WhisperKit CLI before enabling/styling dynamic captions.
            let cache = TranscriptCache::default_location();
            let pending_assets: Vec<(AssetId, String)> = project
                .assets
                .iter()
                .filter(|a| {
                    matches!(a.kind, MediaKind::Video | MediaKind::Audio)
                        && !project.asset_transcripts.contains_key(&a.id)
                })
                .map(|a| (a.id.clone(), a.path.clone()))
                .collect();
            let mut hydrated = 0usize;
            for (aid, path) in pending_assets {
                if let Ok(Some(tr)) =
                    load_cached_or_sidecar_transcript(Path::new(&path), None, &cache)
                    && !tr.words.is_empty()
                {
                    project.set_asset_transcript(aid, tr);
                    hydrated += 1;
                }
            }
            if hydrated > 0 {
                actions.push(format!("Loaded transcript/sidecar .srt for {hydrated} asset(s)"));
            }

            let was_none = project.captions.is_none();
            if was_none {
                project.enable_captions(None);
            }
            let safe_y = if project.width < project.height {
                0.76
            } else {
                0.84
            };
            if let Some(cap) = project.captions.as_mut() {
                cap.style.y = safe_y;
            }
            if was_none {
                actions.push("Enabled transcript-derived dynamic karaoke captions".to_string());
            } else if hydrated > 0 {
                actions.push(format!(
                    "Aligned dynamic karaoke captions to safe zone (y={safe_y:.2})"
                ));
            }
        }

        steps.push(StudioStepReport {
            role: StudioRole::Captionist,
            agent_name: StudioRole::Captionist.agent_name().to_string(),
            changed: *project != before_step,
            actions,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        });
    }

    // ---- Role 4: AudioMixer ----
    let mut pcm_map: HashMap<AssetId, Arc<Vec<f32>>> = HashMap::new();
    {
        let t0 = Instant::now();
        let mut actions = Vec::new();
        let before_step = project.clone();
        emit_presence(StudioRole::AudioMixer, "normalize_loudness", project);

        for ac in project.audible_audio_clips() {
            if pcm_map.contains_key(&ac.asset_id) {
                continue;
            }
            if let Some(asset) = project.asset(&ac.asset_id)
                && let Ok(pcm) = decode_audio_48k_stereo(Path::new(&asset.path))
            {
                pcm_map.insert(ac.asset_id.clone(), Arc::new(pcm));
            }
        }
        if !pcm_map.is_empty() {
            let norm = normalize_project_loudness(project, &pcm_map, -14.0);
            if !norm.adjusted_clips.is_empty() {
                actions.push(format!(
                    "Normalized {} audio clip(s) to -14 LUFS",
                    norm.adjusted_clips.len()
                ));
            }
            let ducked = apply_dialogue_ducking(project, -9.0);
            if ducked > 0 {
                actions.push(format!("Applied dialogue auto-ducking (-9 dB) to {ducked} BGM clip(s)"));
            }
        }

        steps.push(StudioStepReport {
            role: StudioRole::AudioMixer,
            agent_name: StudioRole::AudioMixer.agent_name().to_string(),
            changed: *project != before_step,
            actions,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        });
    }

    // ---- Role 5: VisualCritic ----
    let mut critique_before = None;
    let mut critique_after = None;
    {
        let t0 = Instant::now();
        let mut actions = Vec::new();
        let before_step = project.clone();
        emit_presence(StudioRole::VisualCritic, "visual_critique", project);

        let pcm_opt = (!pcm_map.is_empty()).then_some(&pcm_map);
        if let Ok(before_rep) = audit_project_visual_and_audio(project, pcm_opt, backend, 6) {
            critique_before = Some(before_rep.score);
            actions.push(before_rep.summary.clone());
            if auto_fix && !before_rep.issues.is_empty() {
                let fixes = apply_self_critique_fixes(project, &before_rep, pcm_opt);
                actions.extend(fixes);
                if let Ok(after_rep) = audit_project_visual_and_audio(project, pcm_opt, backend, 6) {
                    critique_after = Some(after_rep.score);
                    actions.push(format!("Post-repair score: {}/100", after_rep.score));
                }
            } else {
                critique_after = critique_before;
            }
        }

        steps.push(StudioStepReport {
            role: StudioRole::VisualCritic,
            agent_name: StudioRole::VisualCritic.agent_name().to_string(),
            changed: *project != before_step,
            actions,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        });
    }

    let changed = *project != initial_snapshot;
    let score_str = match (critique_before, critique_after) {
        (Some(b), Some(a)) if a != b => format!(" (Visual Critique {b} -> {a}/100)"),
        (Some(b), _) => format!(" (Visual Critique {b}/100)"),
        _ => String::new(),
    };
    let active_roles = steps.iter().filter(|s| !s.actions.is_empty()).count();
    let summary_en = format!(
        "Multi-Agent Studio completed across {active_roles}/5 specialist agents{score_str}"
    );
    let summary_zh = format!(
        "多 Agent 协同画布完成（{active_roles}/5 专精角色参与）{score_str}"
    );

    MultiAgentStudioReport {
        steps,
        critique_before,
        critique_after,
        changed,
        summary_en,
        summary_zh,
    }
}
