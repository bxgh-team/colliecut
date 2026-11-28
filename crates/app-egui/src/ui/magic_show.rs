use std::collections::{HashMap, HashSet};
use std::time::Instant;

use egui::{
    Align, Color32, CornerRadius, FontId, Layout, Mesh, Pos2, Rect, RichText, Shape,
    Stroke, Vec2, pos2, vec2,
};
use magic_agent::{MagicMode, MagicOutcome};
use project_model::time::Micros;
use project_model::{AssetId, Clip, ClipId, ClipKind, Project};

use crate::i18n::{Lang, TextKey, tr};
use crate::theme;
use crate::ui::UiActions;

/// Six crisp, harmonious cursor colors for multiplayer-style choreography.
pub const CURSOR_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x9B, 0x5D, 0xF7), // CollieCut Purple
    Color32::from_rgb(0xF2, 0x5C, 0x3B), // Coral
    Color32::from_rgb(0x38, 0xBD, 0xF8), // Sky
    Color32::from_rgb(0x34, 0xD3, 0x99), // Emerald
    Color32::from_rgb(0xFB, 0xBF, 0x24), // Amber
    Color32::from_rgb(0xF4, 0x72, 0xB6), // Rose
];

const MIN_SHOW_DURATION_SEC: f32 = 2.4;
const MAX_SHOW_DURATION_SEC: f32 = 4.6;
const POP_DURATION_SEC: f32 = 0.18;
const CURSOR_FADE_SEC: f32 = 0.15;
const MAX_WAVE2_ACTIONS: usize = 12;

pub const fn cursor_color(slot: usize) -> Color32 {
    CURSOR_COLORS[slot % CURSOR_COLORS.len()]
}

/// Live UI layout rectangles refreshed each frame so `MagicShow` cursors and popovers anchor
/// precisely onto Media Bin cards, timeline clips, Inspector, and the top-bar Magic button.
#[derive(Debug, Default, Clone)]
pub struct UiLayoutAnchors {
    pub media_bin_rect: Option<Rect>,
    pub asset_card_rects: HashMap<AssetId, Rect>,
    pub timeline_lanes_rect: Option<Rect>,
    pub clip_rects: HashMap<ClipId, Rect>,
    pub inspector_rect: Option<Rect>,
    pub magic_button_rect: Option<Rect>,
}

impl UiLayoutAnchors {
    pub fn clear(&mut self) {
        self.media_bin_rect = None;
        self.asset_card_rects.clear();
        self.timeline_lanes_rect = None;
        self.clip_rects.clear();
        self.inspector_rect = None;
        self.magic_button_rect = None;
    }
}

/// Action badge displayed next to each animated choreography cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChoreoVerb {
    Place,
    Trim,
    Title,
    Grade,
    Dissolve,
    Fade,
    Speed,
    Audio,
}

impl ChoreoVerb {
    pub const ALL: [ChoreoVerb; 8] = [
        ChoreoVerb::Place,
        ChoreoVerb::Trim,
        ChoreoVerb::Title,
        ChoreoVerb::Grade,
        ChoreoVerb::Dissolve,
        ChoreoVerb::Fade,
        ChoreoVerb::Speed,
        ChoreoVerb::Audio,
    ];

    pub const fn text_key(self) -> TextKey {
        match self {
            ChoreoVerb::Place => TextKey::ChoreoPlace,
            ChoreoVerb::Trim => TextKey::ChoreoTrim,
            ChoreoVerb::Title => TextKey::ChoreoTitle,
            ChoreoVerb::Grade => TextKey::ChoreoGrade,
            ChoreoVerb::Dissolve => TextKey::ChoreoDissolve,
            ChoreoVerb::Fade => TextKey::ChoreoFade,
            ChoreoVerb::Speed => TextKey::ChoreoSpeed,
            ChoreoVerb::Audio => TextKey::ChoreoAudio,
        }
    }

    pub fn label(self, lang: Lang) -> &'static str {
        tr(lang, self.text_key())
    }
}

/// A single timed cursor gesture inside a [`MagicShow`] choreography sequence.
#[derive(Debug, Clone, PartialEq)]
pub struct ChoreoAction {
    pub cursor_slot: usize,
    pub verb: ChoreoVerb,
    pub clip_id: Option<ClipId>,
    pub asset_id: Option<AssetId>,
    pub target_time_us: Micros,
    pub start_sec: f32,
    pub end_sec: f32,
    pub visits_inspector: bool,
}

/// Lightweight per-frame visual mask for the timeline during `MagicShow` (zero `Project` clones).
#[derive(Debug, Default, Clone)]
pub struct MagicShowVisualMask {
    pub ghost_clips: HashSet<ClipId>,
    pub popping_clips: HashMap<ClipId, f32>,
    pub highlight_clips: HashMap<ClipId, Color32>,
}

/// Floating Editroom-style completion popover shown after `MagicShow` commits.
#[derive(Debug, Clone)]
pub struct MagicCompletionToast {
    pub elapsed_sec: f32,
    pub summary: String,
    pub can_undo: bool,
}

/// Active 60fps multi-cursor choreography state machine.
pub struct MagicShow {
    pub pending_outcome: MagicOutcome,
    pub pending_project: Project,
    pub commit_label: String,
    pub actions: Vec<ChoreoAction>,
    pub total_duration_sec: f32,
    pub started_at: Instant,
    pub run_elapsed_sec: f32,
    pub last_previewed_clip_idx: Option<usize>,
    pub base_live_rev: u64,
    placement_end_by_clip: HashMap<ClipId, f32>,
}

/// Cubic ease-out curve mapping `[0, 1] -> [0, 1]`.
pub fn cubic_ease_out(t: f32) -> f32 {
    if !t.is_finite() {
        return 0.0;
    }
    let u = t.clamp(0.0, 1.0);
    let inv = 1.0 - u;
    1.0 - inv * inv * inv
}

/// Evaluates a smooth cubic-eased quadratic Bezier arc from `start` to `end` with upward arc lift.
/// Guaranteed finite for all inputs and lands exactly on `end` when `t >= 1.0`.
pub fn interpolate_cursor_pos(start: Pos2, end: Pos2, t: f32, arc_lift_px: f32) -> Pos2 {
    if !t.is_finite() {
        return start;
    }
    let u = cubic_ease_out(t);
    let lift = if arc_lift_px.is_finite() {
        arc_lift_px
    } else {
        0.0
    };
    let control = pos2(
        (start.x + end.x) * 0.5,
        (start.y + end.y) * 0.5 - lift,
    );
    let inv = 1.0 - u;
    let w0 = inv * inv;
    let w1 = 2.0 * inv * u;
    let w2 = u * u;
    pos2(
        w0 * start.x + w1 * control.x + w2 * end.x,
        w0 * start.y + w1 * control.y + w2 * end.y,
    )
}

#[derive(Clone)]
struct PendingPolish {
    verb: ChoreoVerb,
    clip_id: ClipId,
    asset_id: Option<AssetId>,
    target_time_us: Micros,
    visits_inspector: bool,
}

fn select_balanced_polish(candidates: Vec<PendingPolish>, max_count: usize) -> Vec<PendingPolish> {
    if candidates.len() <= max_count {
        return candidates;
    }
    // Group candidates by verb so every applied polish effect (Grade, Dissolve, Fade, Speed, etc.)
    // gets represented cleanly across the timeline instead of all slots being consumed by one verb.
    let mut by_verb: Vec<Vec<PendingPolish>> = Vec::new();
    let verb_order = [
        ChoreoVerb::Grade,
        ChoreoVerb::Dissolve,
        ChoreoVerb::Fade,
        ChoreoVerb::Speed,
        ChoreoVerb::Trim,
        ChoreoVerb::Audio,
        ChoreoVerb::Title,
        ChoreoVerb::Place,
    ];
    for verb in verb_order {
        let mut group: Vec<PendingPolish> = candidates
            .iter()
            .filter(|c| c.verb == verb)
            .cloned()
            .collect();
        if !group.is_empty() {
            group.sort_by_key(|c| c.target_time_us);
            by_verb.push(group);
        }
    }

    let mut selected = Vec::with_capacity(max_count);
    let mut cursors = vec![0usize; by_verb.len()];
    while selected.len() < max_count {
        let mut progressed = false;
        for (g_idx, group) in by_verb.iter().enumerate() {
            if selected.len() >= max_count {
                break;
            }
            if cursors[g_idx] < group.len() {
                selected.push(group[cursors[g_idx]].clone());
                cursors[g_idx] += 1;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    selected.sort_by_key(|c| c.target_time_us);
    selected
}

/// Compares `before` and `after` deterministically and generates a two-wave multi-cursor
/// choreography bounded cleanly in `[2.4s, 4.6s]`.
pub fn build_magic_choreography(before: &Project, after: &Project) -> (Vec<ChoreoAction>, f32) {
    if before == after {
        return (Vec::new(), 0.0);
    }

    let before_map: HashMap<&ClipId, &Clip> = before.clips.iter().map(|c| (&c.id, c)).collect();

    // Wave 1: every newly added clip, sorted by (is_title, is_audio, start_us, clip_id)
    let mut new_clips: Vec<&Clip> = after
        .clips
        .iter()
        .filter(|c| !before_map.contains_key(&c.id))
        .collect();
    new_clips.sort_by(|a, b| {
        let ka = (
            a.kind == ClipKind::Text,
            a.kind == ClipKind::Audio,
            a.start_us,
            a.id.as_str(),
        );
        let kb = (
            b.kind == ClipKind::Text,
            b.kind == ClipKind::Audio,
            b.start_us,
            b.id.as_str(),
        );
        ka.cmp(&kb)
    });

    // Wave 2: newly added or changed polish/edits on clips in `after`
    let mut polish_raw: Vec<PendingPolish> = Vec::new();
    for clip in &after.clips {
        let prev = before_map.get(&clip.id).copied();

        // Trimmed / moved existing clip
        if let Some(p) = prev
            && (p.start_us != clip.start_us
                || p.duration_us != clip.duration_us
                || p.source_start_us != clip.source_start_us)
        {
            polish_raw.push(PendingPolish {
                verb: ChoreoVerb::Trim,
                clip_id: clip.id.clone(),
                asset_id: clip.asset_id.clone(),
                target_time_us: clip.start_us,
                visits_inspector: false,
            });
        }

        // Color grade added or changed
        if let Some(ref grade) = clip.grade
            && !grade.is_identity()
            && prev.and_then(|p| p.grade.as_ref()) != Some(grade)
        {
            polish_raw.push(PendingPolish {
                verb: ChoreoVerb::Grade,
                clip_id: clip.id.clone(),
                asset_id: clip.asset_id.clone(),
                target_time_us: clip.start_us,
                visits_inspector: true,
            });
        }

        // Cross-dissolve transition added or changed
        if let Some(tr_in) = clip.transition_in
            && tr_in.duration_us > 0
            && prev.and_then(|p| p.transition_in) != Some(tr_in)
        {
            polish_raw.push(PendingPolish {
                verb: ChoreoVerb::Dissolve,
                clip_id: clip.id.clone(),
                asset_id: clip.asset_id.clone(),
                target_time_us: clip.start_us,
                visits_inspector: false,
            });
        }

        // Fade-in or fade-out added or changed
        if (clip.fade_in_us > 0 || clip.fade_out_us > 0)
            && prev.is_none_or(|p| p.fade_in_us != clip.fade_in_us || p.fade_out_us != clip.fade_out_us)
        {
            polish_raw.push(PendingPolish {
                verb: ChoreoVerb::Fade,
                clip_id: clip.id.clone(),
                asset_id: clip.asset_id.clone(),
                target_time_us: clip.start_us,
                visits_inspector: false,
            });
        }

        // Speed changed / non-1.0
        let speed = clip.clamped_speed();
        if (speed - 1.0).abs() > 0.01
            && prev.is_none_or(|p| (p.clamped_speed() - speed).abs() > 0.01)
        {
            polish_raw.push(PendingPolish {
                verb: ChoreoVerb::Speed,
                clip_id: clip.id.clone(),
                asset_id: clip.asset_id.clone(),
                target_time_us: clip.start_us,
                visits_inspector: true,
            });
        }

        // Existing audio clip gain adjusted
        if let Some(p) = prev
            && (p.gain_db - clip.gain_db).abs() > 0.1
        {
            polish_raw.push(PendingPolish {
                verb: ChoreoVerb::Audio,
                clip_id: clip.id.clone(),
                asset_id: clip.asset_id.clone(),
                target_time_us: clip.start_us,
                visits_inspector: true,
            });
        }

        // Existing text clip content or style edited
        if let Some(p) = prev
            && clip.kind == ClipKind::Text
            && p.text != clip.text
        {
            polish_raw.push(PendingPolish {
                verb: ChoreoVerb::Title,
                clip_id: clip.id.clone(),
                asset_id: None,
                target_time_us: clip.start_us,
                visits_inspector: true,
            });
        }
    }

    let wave2 = select_balanced_polish(polish_raw, MAX_WAVE2_ACTIONS);

    if new_clips.is_empty() && wave2.is_empty() {
        return (Vec::new(), 0.0);
    }

    let n1 = new_clips.len();
    let n2 = wave2.len();
    let mut actions = Vec::with_capacity(n1 + n2);
    let mut clip_land_sec: HashMap<ClipId, f32> = HashMap::with_capacity(n1);
    let mut wave1_max_end = 0.0_f32;

    // Schedule Wave 1 (~0.08s..2.65s)
    if n1 > 0 {
        let wave1_end_target = if n2 == 0 {
            (2.25 + (n1 as f32) * 0.05).clamp(2.25, 3.4)
        } else {
            (1.95 + (n1 as f32) * 0.045).clamp(1.95, 2.65)
        };
        let flight_dur = if n1 == 1 && n2 == 0 {
            1.75
        } else {
            (0.82 - (n1 as f32) * 0.008).clamp(0.52, 0.80)
        };
        let first_start = 0.08_f32;
        let last_start = (wave1_end_target - flight_dur).max(first_start);
        let stagger = if n1 > 1 {
            (last_start - first_start) / ((n1 - 1) as f32)
        } else {
            0.0
        };

        for (i, clip) in new_clips.iter().enumerate() {
            let start_sec = first_start + (i as f32) * stagger;
            let end_sec = start_sec + flight_dur;
            let verb = match clip.kind {
                ClipKind::Text => ChoreoVerb::Title,
                ClipKind::Audio => ChoreoVerb::Audio,
                ClipKind::Video | ClipKind::Image | ClipKind::Solid => ChoreoVerb::Place,
            };
            clip_land_sec.insert(clip.id.clone(), end_sec);
            wave1_max_end = wave1_max_end.max(end_sec);
            actions.push(ChoreoAction {
                cursor_slot: i % CURSOR_COLORS.len(),
                verb,
                clip_id: Some(clip.id.clone()),
                asset_id: clip.asset_id.clone(),
                target_time_us: clip.start_us,
                start_sec,
                end_sec,
                visits_inspector: false,
            });
        }
    }

    // Schedule Wave 2 (overlapping tail of Wave 1, ~1.9s..4.2s)
    if n2 > 0 {
        let wave2_start_base = if n1 > 0 {
            (wave1_max_end - 0.65).max(0.85)
        } else {
            0.12
        };
        let polish_dur = if n2 == 1 && n1 == 0 { 1.65 } else { 0.76 };
        let wave2_end_target = if n1 > 0 {
            (wave2_start_base + 1.45 + (n2 as f32) * 0.06).clamp(2.9, 4.25)
        } else {
            (2.2 + (n2 as f32) * 0.12).clamp(2.2, 3.6)
        };
        let last_start2 = (wave2_end_target - polish_dur).max(wave2_start_base);
        let stagger2 = if n2 > 1 {
            (last_start2 - wave2_start_base) / ((n2 - 1) as f32)
        } else {
            0.0
        };

        for (j, item) in wave2.into_iter().enumerate() {
            let mut start_sec = wave2_start_base + (j as f32) * stagger2;
            // Ensure a polish cursor never touches a newly placed clip before it lands
            if let Some(&land_sec) = clip_land_sec.get(&item.clip_id) {
                start_sec = start_sec.max(land_sec + 0.05);
            }
            let dur = if item.visits_inspector {
                polish_dur + 0.08
            } else {
                polish_dur
            };
            let end_sec = start_sec + dur;
            actions.push(ChoreoAction {
                cursor_slot: (n1 + j) % CURSOR_COLORS.len(),
                verb: item.verb,
                clip_id: Some(item.clip_id),
                asset_id: item.asset_id,
                target_time_us: item.target_time_us,
                start_sec,
                end_sec,
                visits_inspector: item.visits_inspector,
            });
        }
    }

    // Enforce sleek total duration strictly inside [2.4s, 4.6s]
    let settle_tail = 0.25_f32;
    let max_action_end = actions
        .iter()
        .map(|a| a.end_sec)
        .fold(0.0_f32, f32::max);
    let max_allowed_action_end = MAX_SHOW_DURATION_SEC - settle_tail;
    if max_action_end > max_allowed_action_end && max_action_end > 0.0 {
        let scale = max_allowed_action_end / max_action_end;
        for action in &mut actions {
            action.start_sec *= scale;
            action.end_sec *= scale;
        }
    }

    let final_max_end = actions
        .iter()
        .map(|a| a.end_sec)
        .fold(0.0_f32, f32::max);
    let total_duration = (final_max_end + settle_tail).clamp(MIN_SHOW_DURATION_SEC, MAX_SHOW_DURATION_SEC);

    (actions, total_duration)
}

impl MagicShow {
    /// Builds a [`MagicShow`] if `outcome` contains a modified project with visualizable actions.
    /// Otherwise returns `Err(outcome)` so the caller can commit synchronously without cloning.
    #[allow(clippy::result_large_err)]
    pub fn try_from_outcome(
        before: &Project,
        outcome: MagicOutcome,
        run_elapsed_sec: f32,
    ) -> Result<Self, MagicOutcome> {
        let Some(ref pending_project) = outcome.updated_project else {
            return Err(outcome);
        };
        if pending_project == before {
            return Err(outcome);
        }
        let (actions, total_duration_sec) = build_magic_choreography(before, pending_project);
        if actions.is_empty() || total_duration_sec <= 0.0 {
            return Err(outcome);
        }

        let before_ids: HashSet<&ClipId> = before.clips.iter().map(|c| &c.id).collect();
        let mut placement_end_by_clip = HashMap::new();
        for action in &actions {
            if let Some(ref cid) = action.clip_id
                && !before_ids.contains(cid)
            {
                placement_end_by_clip.entry(cid.clone()).or_insert(action.end_sec);
            }
        }

        let pending_project = pending_project.clone();
        let commit_label = match outcome.mode {
            MagicMode::AiAgent => "Magic AI Edit".to_string(),
            MagicMode::FastBeatCut => "Magic Beat Cut".to_string(),
        };

        Ok(Self {
            pending_outcome: outcome,
            pending_project,
            commit_label,
            actions,
            total_duration_sec,
            started_at: Instant::now(),
            run_elapsed_sec: run_elapsed_sec.max(0.1),
            last_previewed_clip_idx: None,
            base_live_rev: 0,
            placement_end_by_clip,
        })
    }

    pub fn with_base_live_rev(mut self, base_live_rev: u64) -> Self {
        self.base_live_rev = base_live_rev;
        self
    }

    pub fn elapsed_sec(&self) -> f32 {
        self.started_at.elapsed().as_secs_f32()
    }

    pub fn is_finished_at(&self, elapsed_sec: f32) -> bool {
        elapsed_sec >= self.total_duration_sec
    }

    /// Computes which clips are hidden ghosts, popping in, or highlighted at `elapsed_sec`.
    pub fn visual_mask_at(&self, elapsed_sec: f32) -> MagicShowVisualMask {
        let mut mask = MagicShowVisualMask::default();

        for (cid, &land_sec) in &self.placement_end_by_clip {
            if elapsed_sec < land_sec {
                mask.ghost_clips.insert(cid.clone());
            } else if elapsed_sec < land_sec + POP_DURATION_SEC {
                let raw = ((elapsed_sec - land_sec) / POP_DURATION_SEC).clamp(0.0, 1.0);
                mask.popping_clips.insert(cid.clone(), cubic_ease_out(raw));
            }
        }

        for action in &self.actions {
            if elapsed_sec >= action.start_sec
                && elapsed_sec <= action.end_sec
                && let Some(ref cid) = action.clip_id
                && !mask.ghost_clips.contains(cid)
            {
                mask.highlight_clips
                    .insert(cid.clone(), cursor_color(action.cursor_slot));
            }
        }

        mask
    }

    /// Returns the timeline timestamp of the most recently landed visual clip (at most once per
    /// landed clip) so the Monitor can smoothly flash real footage during the show without spamming decode.
    pub fn next_video_preview_target(&mut self, elapsed_sec: f32) -> Option<Micros> {
        let mut latest_new: Option<(usize, Micros)> = None;
        for (idx, action) in self.actions.iter().enumerate() {
            if !matches!(action.verb, ChoreoVerb::Place | ChoreoVerb::Title) {
                continue;
            }
            if elapsed_sec < action.end_sec {
                continue;
            }
            if self.last_previewed_clip_idx.is_some_and(|prev| idx <= prev) {
                continue;
            }
            latest_new = Some((idx, action.target_time_us));
        }

        if let Some((idx, target_us)) = latest_new {
            self.last_previewed_clip_idx = Some(idx);
            // Offset slightly inside the clip so fade-ins at t=0 never flash solid black.
            let sample_us = self.actions[idx]
                .clip_id
                .as_ref()
                .and_then(|cid| self.pending_project.clips.iter().find(|c| &c.id == cid))
                .map(|c| {
                    let half = (c.duration_us / 2).clamp(0, 500_000);
                    c.start_us.saturating_add(half)
                })
                .unwrap_or(target_us);
            Some(sample_us)
        } else {
            None
        }
    }
}

fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    let a = ((color.a() as f32) * alpha.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

fn clamp_ordered(v: f32, lo: f32, hi: f32) -> f32 {
    if !v.is_finite() || !lo.is_finite() || !hi.is_finite() {
        return if lo.is_finite() { lo } else { 0.0 };
    }
    if lo <= hi {
        v.clamp(lo, hi)
    } else {
        0.5 * (lo + hi)
    }
}

fn safe_rect(min: Pos2, max: Pos2) -> Rect {
    Rect::from_min_max(
        pos2(min.x.min(max.x), min.y.min(max.y)),
        pos2(min.x.max(max.x), min.y.max(max.y)),
    )
}

fn resolve_cursor_endpoints(
    action: &ChoreoAction,
    anchors: &UiLayoutAnchors,
    screen: Rect,
) -> (Pos2, Pos2, Pos2) {
    let slot_f = action.cursor_slot as f32;
    let lanes = anchors.timeline_lanes_rect.unwrap_or_else(|| {
        let min_x = clamp_ordered(screen.min.x + 150.0, screen.min.x, screen.max.x);
        let max_x = clamp_ordered(screen.max.x - 20.0, min_x, screen.max.x);
        let min_y = clamp_ordered(screen.max.y - 240.0, screen.min.y, screen.max.y);
        let max_y = clamp_ordered(screen.max.y - 24.0, min_y, screen.max.y);
        safe_rect(pos2(min_x, min_y), pos2(max_x, max_y))
    });
    let media_bin = anchors.media_bin_rect.unwrap_or_else(|| {
        let min_x = clamp_ordered(screen.min.x + 12.0, screen.min.x, screen.max.x);
        let max_x = clamp_ordered(screen.min.x + 240.0, min_x, screen.max.x);
        let min_y = clamp_ordered(screen.min.y + 60.0, screen.min.y, screen.max.y);
        let max_y = clamp_ordered(lanes.min.y - 12.0, min_y, screen.max.y);
        safe_rect(pos2(min_x, min_y), pos2(max_x, max_y))
    });
    let inspector_pt = anchors
        .inspector_rect
        .map(|r| {
            let y_frac = 0.28 + (slot_f * 0.11) % 0.44;
            pos2(r.center().x, r.min.y + r.height() * y_frac)
        })
        .unwrap_or_else(|| {
            pos2(
                clamp_ordered(screen.max.x - 110.0, screen.center().x, screen.max.x),
                clamp_ordered(screen.min.y + 150.0 + slot_f * 36.0, screen.min.y, screen.max.y),
            )
        });

    let clip_rect = action
        .clip_id
        .as_ref()
        .and_then(|cid| anchors.clip_rects.get(cid).copied());

    let target = if let Some(rect) = clip_rect {
        let clamped_x = clamp_ordered(rect.center().x, lanes.min.x + 12.0, lanes.max.x - 12.0);
        let clamped_y = clamp_ordered(rect.center().y, lanes.min.y + 8.0, lanes.max.y - 8.0);
        match action.verb {
            ChoreoVerb::Dissolve => pos2(
                clamp_ordered(rect.min.x + 6.0, lanes.min.x + 6.0, lanes.max.x - 6.0),
                clamped_y,
            ),
            ChoreoVerb::Fade => pos2(
                clamp_ordered(rect.max.x - 8.0, lanes.min.x + 6.0, lanes.max.x - 6.0),
                clamp_ordered(rect.min.y + 8.0, lanes.min.y, lanes.max.y),
            ),
            ChoreoVerb::Trim => pos2(
                clamp_ordered(rect.max.x - 4.0, lanes.min.x + 6.0, lanes.max.x - 6.0),
                clamped_y,
            ),
            _ => pos2(clamped_x, clamped_y),
        }
    } else {
        let x_frac = 0.15 + ((slot_f * 0.14) % 0.72);
        let y_frac = if action.verb == ChoreoVerb::Audio {
            0.72
        } else if action.verb == ChoreoVerb::Title {
            0.22
        } else {
            0.44
        };
        pos2(
            lanes.min.x + lanes.width() * x_frac,
            lanes.min.y + lanes.height() * y_frac,
        )
    };

    let start = match action.verb {
        ChoreoVerb::Place | ChoreoVerb::Audio => action
            .asset_id
            .as_ref()
            .and_then(|aid| anchors.asset_card_rects.get(aid).copied())
            .map(|r| r.center())
            .unwrap_or_else(|| {
                let y = media_bin.min.y
                    + 90.0
                    + ((slot_f * 46.0) % (media_bin.height() - 120.0).max(40.0));
                pos2(
                    media_bin.center().x,
                    clamp_ordered(y, media_bin.min.y + 24.0, media_bin.max.y - 24.0),
                )
            }),
        ChoreoVerb::Title => pos2(
            media_bin.min.x + media_bin.width() * 0.35,
            clamp_ordered(media_bin.min.y + 52.0, media_bin.min.y, media_bin.max.y),
        ),
        ChoreoVerb::Grade | ChoreoVerb::Speed => {
            // Start near clip (or inspector) so it swoops naturally between clip and inspector
            pos2(
                clamp_ordered(target.x - 28.0, screen.min.x, screen.max.x),
                clamp_ordered(target.y - 44.0, screen.min.y + 48.0, screen.max.y),
            )
        }
        ChoreoVerb::Dissolve | ChoreoVerb::Fade | ChoreoVerb::Trim => pos2(
            clamp_ordered(
                target.x - 56.0 + slot_f * 12.0,
                screen.min.x + 20.0,
                screen.max.x - 20.0,
            ),
            clamp_ordered(target.y - 68.0, screen.min.y + 52.0, screen.max.y),
        ),
    };

    (start, target, inspector_pt)
}

fn evaluate_action_cursor_pos(
    action: &ChoreoAction,
    elapsed_sec: f32,
    anchors: &UiLayoutAnchors,
    screen: Rect,
) -> Pos2 {
    let (start, target, inspector_pt) = resolve_cursor_endpoints(action, anchors, screen);
    let dur = (action.end_sec - action.start_sec).max(0.001);
    let t = ((elapsed_sec - action.start_sec) / dur).clamp(0.0, 1.0);
    let arc_lift = 42.0 + ((action.cursor_slot as f32) % 3.0) * 18.0;

    if action.visits_inspector {
        if t < 0.45 {
            let seg_t = t / 0.45;
            interpolate_cursor_pos(target, inspector_pt, seg_t, arc_lift * 0.7)
        } else if t < 0.65 {
            // Subtle horizontal slider adjustment motion inside Inspector
            let seg_t = (t - 0.45) / 0.20;
            let wiggle_x = (seg_t * std::f32::consts::TAU).sin() * 14.0;
            pos2(inspector_pt.x + wiggle_x, inspector_pt.y)
        } else {
            let seg_t = (t - 0.65) / 0.35;
            interpolate_cursor_pos(inspector_pt, target, seg_t, arc_lift * 0.6)
        }
    } else {
        interpolate_cursor_pos(start, target, t, arc_lift)
    }
}

/// Paints a crisp Figma-style diagonal multiplayer cursor dart + colored verb pill badge.
fn paint_figma_cursor(
    painter: &egui::Painter,
    tip: Pos2,
    color: Color32,
    label: &str,
    alpha: f32,
    landing_ripple: Option<f32>,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return;
    }

    // Subtle landing click ripple when cursor drops a clip
    if let Some(ripple_t) = landing_ripple {
        let r = 4.0 + ripple_t * 16.0;
        let ring_a = ((1.0 - ripple_t) * 180.0 * alpha).round() as u8;
        painter.circle_stroke(
            tip,
            r,
            Stroke::new(
                1.5,
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), ring_a),
            ),
        );
    }

    // Figma-style 4-vertex dart polygon (rendered as 2 convex triangles in a Mesh so the concave
    // inner notch stays razor-sharp without convex hull artifacts).
    let pts = [
        tip,
        tip + vec2(12.5, 9.2),
        tip + vec2(5.6, 10.2),
        tip + vec2(1.8, 15.8),
    ];

    // Drop shadow
    let shadow_offset = vec2(1.5, 2.5);
    let shadow_col = Color32::from_rgba_unmultiplied(0, 0, 0, (115.0 * alpha).round() as u8);
    let mut shadow_mesh = Mesh::default();
    for p in pts {
        shadow_mesh.vertices.push(egui::epaint::Vertex {
            pos: p + shadow_offset,
            uv: egui::epaint::WHITE_UV,
            color: shadow_col,
        });
    }
    shadow_mesh.add_triangle(0, 1, 2);
    shadow_mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(shadow_mesh));

    // Filled colored pointer
    let fill_col = with_alpha(color, alpha);
    let mut fill_mesh = Mesh::default();
    for p in pts {
        fill_mesh.vertices.push(egui::epaint::Vertex {
            pos: p,
            uv: egui::epaint::WHITE_UV,
            color: fill_col,
        });
    }
    fill_mesh.add_triangle(0, 1, 2);
    fill_mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(fill_mesh));

    // Crisp 1.5px white outline
    painter.add(Shape::closed_line(
        pts.to_vec(),
        Stroke::new(1.5, with_alpha(Color32::WHITE, alpha)),
    ));

    // Rounded colored verb pill badge right below-right of cursor tip
    let font = FontId::proportional(10.5);
    let text_col = with_alpha(Color32::WHITE, alpha);
    let galley = painter.layout_no_wrap(label.to_string(), font, text_col);
    let pad_x = 7.0;
    let pad_y = 3.0;
    let pill_size = vec2(galley.size().x + pad_x * 2.0, galley.size().y + pad_y * 2.0);
    let pill_pos = tip + vec2(11.0, 13.0);
    let pill_rect = Rect::from_min_size(pill_pos, pill_size);
    let rounding = CornerRadius::same(9);

    // Subtle pill shadow
    painter.rect_filled(
        pill_rect.translate(vec2(1.0, 2.0)),
        rounding,
        Color32::from_rgba_unmultiplied(0, 0, 0, (105.0 * alpha).round() as u8),
    );
    painter.rect_filled(pill_rect, rounding, fill_col);
    painter.rect_stroke(
        pill_rect,
        rounding,
        Stroke::new(0.8, with_alpha(Color32::from_rgba_unmultiplied(255, 255, 255, 90), alpha)),
        egui::StrokeKind::Inside,
    );
    let text_pos = pos2(
        pill_rect.min.x + pad_x,
        pill_rect.center().y - galley.size().y * 0.5,
    );
    painter.galley(text_pos, galley, text_col);
}

/// Paints the full-screen non-interactive `MagicShow` multi-cursor overlay + bottom skip hint pill.
pub fn paint_overlay(
    ctx: &egui::Context,
    show: &MagicShow,
    anchors: &UiLayoutAnchors,
    lang: Lang,
) {
    paint_overlay_at(ctx, show, show.elapsed_sec(), anchors, lang);
}

/// Deterministic timestamp variant of [`paint_overlay`] for offline/fixed-step rendering & tests.
pub fn paint_overlay_at(
    ctx: &egui::Context,
    show: &MagicShow,
    elapsed: f32,
    anchors: &UiLayoutAnchors,
    lang: Lang,
) {
    let screen = ctx.screen_rect();

    egui::Area::new(egui::Id::new("colliecut_magic_show_overlay"))
        .order(egui::Order::Foreground)
        .interactable(false)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let painter = ui.painter().with_clip_rect(screen);

            // Render active cursors (smooth fade-in/out over 0.15s)
            for action in &show.actions {
                if elapsed < action.start_sec - 0.04 || elapsed > action.end_sec + CURSOR_FADE_SEC {
                    continue;
                }
                let fade_in = if elapsed < action.start_sec + CURSOR_FADE_SEC {
                    ((elapsed - (action.start_sec - 0.04)) / (CURSOR_FADE_SEC + 0.04)).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let fade_out = if elapsed > action.end_sec {
                    (1.0 - (elapsed - action.end_sec) / CURSOR_FADE_SEC).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let alpha = fade_in.min(fade_out);
                let tip = evaluate_action_cursor_pos(action, elapsed, anchors, screen);
                let landing_ripple = if elapsed >= action.end_sec && elapsed <= action.end_sec + POP_DURATION_SEC {
                    Some(((elapsed - action.end_sec) / POP_DURATION_SEC).clamp(0.0, 1.0))
                } else {
                    None
                };

                paint_figma_cursor(
                    &painter,
                    tip,
                    cursor_color(action.cursor_slot),
                    action.verb.label(lang),
                    alpha,
                    landing_ripple,
                );
            }

            // Subtle compact bottom-center hint pill
            let hint_text = tr(lang, TextKey::MagicShowSkipHint);
            let hint_font = FontId::proportional(11.5);
            let galley = painter.layout_no_wrap(hint_text.to_string(), hint_font, theme::TEXT_PRIMARY);
            let pill_w = galley.size().x + 24.0;
            let pill_h = galley.size().y + 10.0;
            let pill_center = pos2(screen.center().x, (screen.max.y - 28.0).max(screen.min.y + 40.0));
            let pill_rect = Rect::from_center_size(pill_center, vec2(pill_w, pill_h));
            let rounding = CornerRadius::same(14);

            painter.rect_filled(
                pill_rect.translate(vec2(0.0, 2.0)),
                rounding,
                Color32::from_rgba_unmultiplied(0, 0, 0, 110),
            );
            painter.rect_filled(
                pill_rect,
                rounding,
                Color32::from_rgba_unmultiplied(22, 22, 26, 232),
            );
            painter.rect_stroke(
                pill_rect,
                rounding,
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, 155)),
                egui::StrokeKind::Inside,
            );
            painter.galley(
                pos2(
                    pill_rect.center().x - galley.size().x * 0.5,
                    pill_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                theme::TEXT_PRIMARY,
            );
        });
}

fn concise_toast_summary(raw: &str) -> String {
    let trimmed = raw.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 110 {
        trimmed.to_string()
    } else {
        let prefix: String = chars[..109].iter().collect();
        format!("{prefix}…")
    }
}

/// Renders the dark Editroom-style floating completion popover anchored below the top-right
/// `✦ Magic` button. Returns `true` to keep displaying, or `false` when dismissed.
pub fn paint_completion_toast(
    ctx: &egui::Context,
    toast: &MagicCompletionToast,
    anchors: &UiLayoutAnchors,
    lang: Lang,
    actions: &mut UiActions,
) -> bool {
    let screen = ctx.screen_rect();
    let toast_w = (screen.width() - 24.0).clamp(1.0, 304.0);
    let x_lo = screen.min.x + 12.0;
    let x_hi = screen.max.x - toast_w - 12.0;
    let y_lo = screen.min.y + 44.0;
    let y_hi = screen.max.y - 120.0;
    let pos = if let Some(btn_rect) = anchors.magic_button_rect {
        let desired_x = btn_rect.max.x - toast_w;
        let x = clamp_ordered(desired_x, x_lo, x_hi);
        let y = clamp_ordered(btn_rect.max.y + 8.0, y_lo, y_hi);
        pos2(x, y)
    } else {
        let x = clamp_ordered(screen.max.x - toast_w - 16.0, x_lo, x_hi);
        let y = clamp_ordered(screen.min.y + 48.0, screen.min.y, screen.max.y);
        pos2(x, y)
    };

    let mut keep_open = true;

    egui::Area::new(egui::Id::new("colliecut_magic_completion_toast"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            let frame = egui::Frame::new()
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, 155),
                ))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 18,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
                });

            frame.show(ui, |ui| {
                ui.set_width((toast_w - 24.0).max(1.0));
                ui.spacing_mut().item_spacing.y = 8.0;

                // Header: purple dot + "Magic · {sec:.1}s"
                ui.horizontal(|ui| {
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(dot_rect.center(), 4.0, theme::MAGIC_ACCENT);
                    ui.label(
                        RichText::new(format!("Magic · {:.1}s", toast.elapsed_sec.max(0.1)))
                            .size(12.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                });

                // Concise summary (1-2 lines)
                let summary = concise_toast_summary(&toast.summary);
                if !summary.is_empty() {
                    ui.label(
                        RichText::new(summary)
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                }

                // Bottom action row: Undo + Done
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        let done_btn = egui::Button::new(
                            RichText::new(tr(lang, TextKey::MagicToastDone))
                                .size(11.5)
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(theme::MAGIC_ACCENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(12))
                        .min_size(Vec2::new(62.0, 24.0));
                        if ui.add(done_btn).clicked() {
                            keep_open = false;
                        }

                        if toast.can_undo {
                            let undo_btn = egui::Button::new(
                                RichText::new(tr(lang, TextKey::Undo))
                                    .size(11.5)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(CornerRadius::same(12))
                            .min_size(Vec2::new(58.0, 24.0));
                            if ui.add(undo_btn).clicked() {
                                actions.undo = true;
                                keep_open = false;
                            }
                        }
                    });
                });
            });
        });

    keep_open
}

/// Paints a crisp dashed rectangle outline (used for ghost clips and AI thinking placeholders).
pub fn paint_dashed_rect(
    painter: &egui::Painter,
    rect: Rect,
    stroke: Stroke,
    dash_len: f32,
    gap_len: f32,
) {
    if rect.width() <= 2.0 || rect.height() <= 2.0 {
        return;
    }
    let step = (dash_len + gap_len).max(2.0);
    let inset = 0.5;
    let r = rect.shrink(inset);

    // Top & bottom horizontal edges
    let mut x = r.min.x;
    while x < r.max.x {
        let x1 = (x + dash_len).min(r.max.x);
        painter.line_segment([pos2(x, r.min.y), pos2(x1, r.min.y)], stroke);
        painter.line_segment([pos2(x, r.max.y), pos2(x1, r.max.y)], stroke);
        x += step;
    }

    // Left & right vertical edges
    let mut y = r.min.y;
    while y < r.max.y {
        let y1 = (y + dash_len).min(r.max.y);
        painter.line_segment([pos2(r.min.x, y), pos2(r.min.x, y1)], stroke);
        painter.line_segment([pos2(r.max.x, y), pos2(r.max.x, y1)], stroke);
        y += step;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::time::FrameRate;
    use project_model::{
        Clip, ClipKind, ColorGrade, MediaAsset, MediaKind, Transition, TransitionKind,
    };

    fn make_asset(name: &str, kind: MediaKind, dur_us: Micros) -> MediaAsset {
        MediaAsset {
            id: AssetId::new(),
            path: format!("/tmp/{name}"),
            relative_path: None,
            name: name.to_string(),
            kind,
            duration_us: dur_us,
            width: if kind == MediaKind::Audio { 0 } else { 1920 },
            height: if kind == MediaKind::Audio { 0 } else { 1080 },
            fps: FrameRate { num: 30, den: 1 },
            has_audio: kind != MediaKind::Image,
        }
    }

    fn build_beat_cut_montage() -> (Project, Project) {
        let mut before = Project::new("BeatCut");
        let v1_asset = make_asset("shot_a.mp4", MediaKind::Video, 4_000_000);
        let v2_asset = make_asset("shot_b.mp4", MediaKind::Video, 4_000_000);
        let a1_asset = make_asset("bgm.wav", MediaKind::Audio, 12_000_000);
        before.add_asset(v1_asset.clone());
        before.add_asset(v2_asset.clone());
        before.add_asset(a1_asset.clone());

        let mut after = before.clone();
        let v1_track = after.video_tracks[0].id.clone();
        let v2_track = after.video_tracks[1].id.clone();
        let a1_track = after.audio_tracks[0].id.clone();

        // 4 V1 video clips with grade, cross-dissolve, fades, and speed ramp
        for i in 0..4 {
            let aid = if i % 2 == 0 {
                v1_asset.id.clone()
            } else {
                v2_asset.id.clone()
            };
            let mut clip = Clip::new(
                v1_track.clone(),
                ClipKind::Video,
                Some(aid),
                i * 2_000_000,
                2_000_000,
            );
            clip.grade = Some(ColorGrade {
                look: "kodak".to_string(),
                exposure: 0.15,
                contrast: 1.1,
                saturation: 1.05,
            });
            if i > 0 {
                clip.transition_in = Some(Transition {
                    kind: TransitionKind::CrossDissolve,
                    duration_us: 400_000,
                });
            }
            if i == 0 {
                clip.fade_in_us = 300_000;
            }
            if i == 3 {
                clip.fade_out_us = 500_000;
                clip.speed = 1.5;
            }
            after.clips.push(clip);
        }

        // 1 A1 BGM clip with fade-out
        let mut bgm = Clip::new(
            a1_track,
            ClipKind::Audio,
            Some(a1_asset.id.clone()),
            0,
            8_000_000,
        );
        bgm.fade_out_us = 800_000;
        after.clips.push(bgm);

        // 1 V2 title clip
        let mut title = Clip::new(v2_track, ClipKind::Text, None, 500_000, 2_500_000);
        title.text.text = "SUMMER REEL".to_string();
        after.clips.push(title);

        (before, after)
    }

    #[test]
    fn build_magic_choreography_on_identical_projects_returns_empty() {
        let project = Project::new("Empty");
        let (actions, dur) = build_magic_choreography(&project, &project);
        assert!(actions.is_empty());
        assert_eq!(dur, 0.0);
    }

    #[test]
    fn build_magic_choreography_on_beat_cut_montage_generates_two_waves_and_bounded_duration() {
        let (before, after) = build_beat_cut_montage();
        let (actions, total_dur) = build_magic_choreography(&before, &after);

        assert!(!actions.is_empty(), "expected choreography actions");
        assert!(
            (2.0..=5.0).contains(&total_dur),
            "expected duration in [2.0, 5.0], got {total_dur}"
        );
        assert!(
            (2.4..=4.6).contains(&total_dur),
            "expected sleek duration in [2.4, 4.6], got {total_dur}"
        );

        let verbs: HashSet<ChoreoVerb> = actions.iter().map(|a| a.verb).collect();
        assert!(verbs.contains(&ChoreoVerb::Place), "missing Place verb");
        assert!(verbs.contains(&ChoreoVerb::Title), "missing Title verb");
        assert!(verbs.contains(&ChoreoVerb::Grade), "missing Grade verb");
        assert!(verbs.contains(&ChoreoVerb::Dissolve), "missing Dissolve verb");
        assert!(verbs.contains(&ChoreoVerb::Fade), "missing Fade verb");
        assert!(verbs.contains(&ChoreoVerb::Speed), "missing Speed verb");

        let used_slots: HashSet<usize> = actions.iter().map(|a| a.cursor_slot).collect();
        assert!(used_slots.len() >= 3, "expected multiple cursor slots");
        assert!(used_slots.iter().all(|&s| s < CURSOR_COLORS.len()));

        // Grade and Speed actions should visit the right Inspector
        assert!(
            actions
                .iter()
                .filter(|a| matches!(a.verb, ChoreoVerb::Grade | ChoreoVerb::Speed))
                .all(|a| a.visits_inspector)
        );

        // Video placements should precede the V2 title placement
        let last_video_start = actions
            .iter()
            .filter(|a| a.verb == ChoreoVerb::Place)
            .map(|a| a.start_sec)
            .fold(0.0_f32, f32::max);
        let first_title_start = actions
            .iter()
            .filter(|a| a.verb == ChoreoVerb::Title)
            .map(|a| a.start_sec)
            .fold(f32::INFINITY, f32::min);
        assert!(
            first_title_start >= last_video_start,
            "expected V2 title ({first_title_start}) after V1 video ({last_video_start})"
        );
    }

    #[test]
    fn build_magic_choreography_with_30_clips_stays_within_4_6_seconds() {
        let mut before = Project::new("ManyClips");
        let asset = make_asset("clip.mp4", MediaKind::Video, 5_000_000);
        before.add_asset(asset.clone());
        let mut after = before.clone();
        let v1 = after.video_tracks[0].id.clone();

        for i in 0..30 {
            let mut c = Clip::new(
                v1.clone(),
                ClipKind::Video,
                Some(asset.id.clone()),
                i * 1_000_000,
                1_000_000,
            );
            c.grade = Some(ColorGrade {
                look: "fuji".to_string(),
                exposure: 0.1,
                contrast: 1.05,
                saturation: 1.1,
            });
            c.transition_in = Some(Transition::default());
            c.fade_in_us = 200_000;
            after.clips.push(c);
        }

        let (actions, total_dur) = build_magic_choreography(&before, &after);
        assert!(actions.len() >= 30);
        assert!(
            (2.4..=4.6).contains(&total_dur),
            "30-clip duration should stay in [2.4, 4.6], got {total_dur}"
        );
        assert!(
            actions.iter().all(|a| a.end_sec <= total_dur + 0.001),
            "all actions must finish within total_duration"
        );
    }

    #[test]
    fn visual_mask_hides_new_clips_at_zero_and_reveals_all_after_completion() {
        let (before, after) = build_beat_cut_montage();
        let expected_ids: HashSet<ClipId> = after.clips.iter().map(|c| c.id.clone()).collect();
        let outcome = MagicOutcome {
            updated_project: Some(after),
            summary: "Cut 6 clips to the beat.".to_string(),
            tool_calls_used: 5,
            changed: true,
            mode: MagicMode::FastBeatCut,
        };
        let show = MagicShow::try_from_outcome(&before, outcome, 1.2)
            .expect("should construct MagicShow");

        let mask_start = show.visual_mask_at(0.0);
        assert_eq!(
            mask_start.ghost_clips, expected_ids,
            "all newly added clips must start as ghosts at t=0.0"
        );

        // Mid-show: after first clip lands, it pops in and leaves ghost_clips
        let first_place = show
            .actions
            .iter()
            .find(|a| a.verb == ChoreoVerb::Place)
            .expect("place action");
        let mid_mask = show.visual_mask_at(first_place.end_sec + 0.05);
        let first_cid = first_place.clip_id.as_ref().unwrap();
        assert!(!mid_mask.ghost_clips.contains(first_cid));
        assert!(mid_mask.popping_clips.contains_key(first_cid));

        // During a Wave 2 polish action, the touched clip receives a colored highlight border
        let polish = show
            .actions
            .iter()
            .find(|a| a.verb == ChoreoVerb::Grade)
            .expect("grade polish action");
        let polish_mid = (polish.start_sec + polish.end_sec) * 0.5;
        let polish_mask = show.visual_mask_at(polish_mid);
        let polish_cid = polish.clip_id.as_ref().unwrap();
        let active_colors_for_clip: HashSet<Color32> = show
            .actions
            .iter()
            .filter(|a| {
                a.clip_id.as_ref() == Some(polish_cid)
                    && polish_mid >= a.start_sec
                    && polish_mid <= a.end_sec
            })
            .map(|a| cursor_color(a.cursor_slot))
            .collect();
        let actual_color = polish_mask
            .highlight_clips
            .get(polish_cid)
            .expect("polished clip should be highlighted while cursor touches it");
        assert!(active_colors_for_clip.contains(actual_color));

        let mask_end = show.visual_mask_at(show.total_duration_sec + 0.5);
        assert!(
            mask_end.ghost_clips.is_empty(),
            "ghost_clips must be empty after show finishes"
        );
        assert!(
            mask_end.popping_clips.is_empty(),
            "popping_clips must be empty well after show finishes"
        );
    }

    #[test]
    fn next_video_preview_target_throttles_to_once_per_landed_visual_clip() {
        let (before, after) = build_beat_cut_montage();
        let outcome = MagicOutcome {
            updated_project: Some(after),
            summary: "Beat cut".to_string(),
            tool_calls_used: 3,
            changed: true,
            mode: MagicMode::FastBeatCut,
        };
        let mut show = MagicShow::try_from_outcome(&before, outcome, 1.0).expect("show");

        assert!(show.next_video_preview_target(0.0).is_none());

        let first_end = show
            .actions
            .iter()
            .find(|a| a.verb == ChoreoVerb::Place)
            .unwrap()
            .end_sec;
        assert!(show.next_video_preview_target(first_end + 0.01).is_some());
        // Calling again at the same time does not re-trigger decode seek
        assert!(show.next_video_preview_target(first_end + 0.01).is_none());
    }

    #[test]
    fn bezier_cursor_interpolation_stays_finite_and_lands_exactly_on_target() {
        let start = egui::pos2(120.0, 260.0);
        let end = egui::pos2(840.0, 720.0);

        let p0 = interpolate_cursor_pos(start, end, 0.0, 64.0);
        assert!((p0.x - start.x).abs() < 1e-4 && (p0.y - start.y).abs() < 1e-4);

        let p_mid = interpolate_cursor_pos(start, end, 0.5, 64.0);
        assert!(p_mid.x.is_finite() && p_mid.y.is_finite());

        let p1 = interpolate_cursor_pos(start, end, 1.0, 64.0);
        assert!(
            (p1.x - end.x).abs() < 1e-4 && (p1.y - end.y).abs() < 1e-4,
            "expected exact landing on {end:?}, got {p1:?}"
        );

        // Edge inputs: out-of-range and NaN stay finite without panicking
        let p_nan = interpolate_cursor_pos(start, end, f32::NAN, 64.0);
        assert!(p_nan.x.is_finite() && p_nan.y.is_finite());
        let p_over = interpolate_cursor_pos(start, end, 2.5, 64.0);
        assert!((p_over.x - end.x).abs() < 1e-4 && (p_over.y - end.y).abs() < 1e-4);
    }

    #[test]
    fn overlay_and_completion_toast_render_safely_even_with_missing_anchors() {
        let (before, after) = build_beat_cut_montage();
        let outcome = MagicOutcome {
            updated_project: Some(after),
            summary: "Assembled 4 clips, added BGM and title.".to_string(),
            tool_calls_used: 4,
            changed: true,
            mode: MagicMode::AiAgent,
        };
        let show = MagicShow::try_from_outcome(&before, outcome, 2.3).expect("show");
        let toast = MagicCompletionToast {
            elapsed_sec: 2.3,
            summary: "Assembled 4 clips, added BGM and title.".to_string(),
            can_undo: true,
        };

        let ctx = egui::Context::default();
        let empty_anchors = UiLayoutAnchors::default();
        let mut actions = UiActions::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            paint_overlay(ctx, &show, &empty_anchors, Lang::ZhCn);
            paint_overlay(ctx, &show, &empty_anchors, Lang::En);
            let keep = paint_completion_toast(ctx, &toast, &empty_anchors, Lang::ZhCn, &mut actions);
            assert!(keep);
        });
    }

    #[test]
    fn overlay_and_completion_toast_do_not_panic_on_tiny_20x20_viewport() {
        let (before, after) = build_beat_cut_montage();
        let outcome = MagicOutcome {
            updated_project: Some(after),
            summary: "Tiny viewport test".to_string(),
            tool_calls_used: 2,
            changed: true,
            mode: MagicMode::FastBeatCut,
        };
        let mut show = MagicShow::try_from_outcome(&before, outcome, 1.5).expect("show");
        // Shift started_at back slightly so Wave 1 & Wave 2 cursors are actively evaluated
        show.started_at = Instant::now() - std::time::Duration::from_millis(500);
        let toast = MagicCompletionToast {
            elapsed_sec: 1.5,
            summary: "Tiny viewport test".to_string(),
            can_undo: true,
        };

        let ctx = egui::Context::default();
        let tiny_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(20.0, 20.0))),
            ..Default::default()
        };
        let empty_anchors = UiLayoutAnchors::default();
        let mut actions = UiActions::default();
        let _ = ctx.run(tiny_input.clone(), |ctx| {
            paint_overlay(ctx, &show, &empty_anchors, Lang::ZhCn);
            paint_overlay(ctx, &show, &empty_anchors, Lang::En);
            let keep =
                paint_completion_toast(ctx, &toast, &empty_anchors, Lang::En, &mut actions);
            assert!(keep);
        });

        // Also test with populated clip_rects & magic_button_rect on a tiny 20x20 viewport
        let mut anchored = UiLayoutAnchors {
            magic_button_rect: Some(Rect::from_min_size(pos2(2.0, 2.0), vec2(12.0, 10.0))),
            ..Default::default()
        };
        if let Some(first_clip) = show.pending_project.clips.first() {
            anchored
                .clip_rects
                .insert(first_clip.id.clone(), Rect::from_min_size(pos2(2.0, 10.0), vec2(10.0, 8.0)));
        }
        let _ = ctx.run(tiny_input, |ctx| {
            paint_overlay(ctx, &show, &anchored, Lang::ZhCn);
            let keep = paint_completion_toast(ctx, &toast, &anchored, Lang::ZhCn, &mut actions);
            assert!(keep);
        });
    }

    #[test]
    fn all_choreo_verbs_and_magic_show_i18n_keys_are_bilingual_and_non_empty() {
        for verb in ChoreoVerb::ALL {
            let zh = verb.label(Lang::ZhCn);
            let en = verb.label(Lang::En);
            assert!(!zh.trim().is_empty(), "empty ZhCn label for {verb:?}");
            assert!(!en.trim().is_empty(), "empty En label for {verb:?}");
            assert!(TextKey::ALL.contains(&verb.text_key()));
        }
        for key in [
            TextKey::MagicButtonThinking,
            TextKey::MagicButtonEditing,
            TextKey::MagicShowSkipHint,
            TextKey::MagicToastDone,
        ] {
            assert!(TextKey::ALL.contains(&key));
            assert!(!tr(Lang::ZhCn, key).trim().is_empty());
            assert!(!tr(Lang::En, key).trim().is_empty());
        }
    }
}
