//! Deterministic beat-synced rough-cut planner ported from Editroom's `AutoPlanner.swift`.

use std::cmp::Ordering;

use media_analyzer::{ClipAnalysis, FrameSample, MusicAnalysis};
use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{Clip, MediaAsset, MediaKind, Project};
use serde::{Deserialize, Serialize};

use crate::recipe::{FramePref, LocalRecipe, MusicPref, Pace};

/// A single planned shot before placement onto the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedShot {
    pub asset: MediaAsset,
    /// Where the shot starts inside its source media file.
    pub source_start_us: Micros,
    /// Timeline duration of this shot in microseconds.
    pub duration_us: Micros,
    /// Exposure compensation in EV (`[-0.5, 0.5]`) to match brightness across cuts.
    pub exposure: f32,
    /// Clip audio gain in dB (`-16.0` under music, `0.0` otherwise).
    pub gain_db: f32,
    /// Whether to apply a cross-dissolve entering this shot.
    pub dissolve: bool,
    /// Quality score of the chosen window.
    pub score: f64,
}

/// Planned background music segment aligned to the cut's bar structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedMusic {
    pub asset: MediaAsset,
    pub source_start_us: Micros,
    pub duration_us: Micros,
    pub fade_out_us: Micros,
}

/// Complete deterministic editing decision produced by [`AutoPlanner::decide`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditDecision {
    pub shots: Vec<PlannedShot>,
    pub music: Option<PlannedMusic>,
    pub title: Option<String>,
    pub title_at_end: bool,
    pub look: Option<String>,
    pub frame: FramePref,
    pub speed: Option<f64>,
    pub bpm: Option<f64>,
}

/// Picks the best moments from each clip and cuts them to music with zero API calls.
pub struct AutoPlanner;

struct SourceClip<'a> {
    asset: MediaAsset,
    analysis: &'a ClipAnalysis,
    effective_duration_secs: f64,
    scores: Vec<f64>,
    picked: Vec<(f64, f64)>,
}

impl AutoPlanner {
    /// Plans a complete rough cut from analyzed visual clips, optional music analysis, and a recipe.
    pub fn decide(
        project: &Project,
        clips: &[(MediaAsset, ClipAnalysis)],
        music: Option<&(MediaAsset, MusicAnalysis)>,
        recipe: &LocalRecipe,
    ) -> Option<EditDecision> {
        // Filter usable visual clips respecting `keep_only` and `take_out`.
        let usable: Vec<(usize, &(MediaAsset, ClipAnalysis))> = clips
            .iter()
            .enumerate()
            .filter(|(_, (asset, analysis))| {
                if asset.kind == MediaKind::Audio || analysis.samples.is_empty() {
                    return false;
                }
                if !recipe.keep_only.is_empty() && !recipe.keep_only.contains(&asset.id) {
                    return false;
                }
                if recipe.take_out.contains(&asset.id) {
                    return false;
                }
                true
            })
            .collect();

        if usable.is_empty() {
            return None;
        }

        let effective_music = if recipe.music == MusicPref::Off {
            None
        } else {
            music.filter(|(_, m)| m.beats_us.len() >= 2 && m.bpm.is_finite() && m.bpm > 0.0)
        };

        // Build percentile-normalized quality scorer across all considered samples.
        let all_samples: Vec<FrameSample> = usable
            .iter()
            .flat_map(|(_, (_, analysis))| analysis.samples.iter().cloned())
            .collect();
        let scorer = build_scorer(&all_samples);

        // Sort clips in chronological capture order; undated files keep library order, last.
        let mut indexed_sources: Vec<(usize, SourceClip<'_>)> = usable
            .into_iter()
            .map(|(orig_idx, (asset, analysis))| {
                // Project's recorded duration wins when available.
                let proj_dur_us = project
                    .asset(&asset.id)
                    .map(|a| a.duration_us)
                    .filter(|&d| d > 0)
                    .unwrap_or(asset.duration_us);
                let effective_duration_secs = us_to_secs(proj_dur_us.max(0));
                let scores = analysis.samples.iter().map(&scorer).collect();
                (
                    orig_idx,
                    SourceClip {
                        asset: asset.clone(),
                        analysis,
                        effective_duration_secs,
                        scores,
                        picked: Vec::new(),
                    },
                )
            })
            .collect();

        indexed_sources.sort_by(|(idx_a, a), (idx_b, b)| {
            match (a.analysis.created_unix_secs, b.analysis.created_unix_secs) {
                (Some(x), Some(y)) => x.cmp(&y).then_with(|| idx_a.cmp(idx_b)),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => idx_a.cmp(idx_b),
            }
        });

        let mut sources: Vec<SourceClip<'_>> =
            indexed_sources.into_iter().map(|(_, s)| s).collect();

        let all_scores: Vec<f64> = sources
            .iter()
            .flat_map(|s| s.scores.iter().copied())
            .collect();
        let floor = percentile(&all_scores, 0.30);
        let low_floor = percentile(&all_scores, 0.12);

        // Shot lengths: whole beats with music, natural rhythm without.
        let mut period_secs = effective_music.map(|(_, m)| 60.0 / m.bpm);
        let wanted = if recipe.every_clip {
            Some(recipe.shots.unwrap_or(0).max(sources.len()))
        } else {
            recipe.shots
        };
        let mut sub: usize = 1;
        let pace_mult = match recipe.pace {
            Pace::Fast => 0.55,
            Pace::Calm => 1.7,
            Pace::Unchanged => 1.0,
        };
        let mut long_beats: usize = 4;
        let mut short_beats: usize = 2;
        if let Some(p) = period_secs {
            long_beats = [2usize, 4, 8, 16]
                .into_iter()
                .find(|&b| (b as f64) * p >= 1.5 * pace_mult)
                .unwrap_or(16);
            short_beats = if ((long_beats / 2) as f64) * p >= 0.8 {
                long_beats / 2
            } else {
                long_beats
            };
        }

        let mut per_shot: Option<f64> = None;
        if let Some(n) = wanted {
            let n_f = (n.max(1)) as f64;
            let default_unit = match recipe.pace {
                Pace::Calm => 2.5,
                Pace::Fast => 0.9,
                Pace::Unchanged => 1.5,
            };
            let length = recipe
                .target_duration_us
                .map(us_to_secs)
                .unwrap_or(n_f * default_unit);
            let ps = (length / n_f).max(if recipe.every_clip { 0.2 } else { 0.35 });
            per_shot = Some(ps);
            if recipe.every_clip
                && let Some(p) = period_secs
                && ps < p * 0.9
            {
                sub = 2;
                period_secs = Some(p / 2.0);
            }
            if let Some(p) = period_secs {
                let b = ((ps / p).floor() as usize).max(1);
                long_beats = b;
                short_beats = b;
            }
        }

        const RHYTHM: [bool; 6] = [true, false, false, true, true, false];
        const PER_SHOT_VARIATION: [f64; 6] = [1.08, 0.94, 1.0, 1.06, 0.92, 1.0];
        const NATURAL_LENGTHS: [f64; 6] = [2.4, 1.8, 2.1, 2.8, 1.7, 2.2];

        let beats_for = |k: usize| -> usize {
            if RHYTHM[k % RHYTHM.len()] {
                long_beats
            } else {
                short_beats
            }
        };
        let length_for = |k: usize| -> f64 {
            if let Some(p) = period_secs {
                (beats_for(k) as f64) * p
            } else if let Some(ps) = per_shot {
                ps * PER_SHOT_VARIATION[k % PER_SHOT_VARIATION.len()]
            } else {
                NATURAL_LENGTHS[k % NATURAL_LENGTHS.len()] * pace_mult
            }
        };

        // Target total length: half the good footage clamped to [12, 40]s, bounded by song length.
        let good_secs: f64 = sources
            .iter()
            .map(|s| {
                let step = if s.analysis.samples.len() > 1 {
                    us_to_secs(s.analysis.duration_us) / (s.analysis.samples.len() as f64)
                } else {
                    2.5
                };
                let good_count = s.scores.iter().filter(|&&sc| sc >= floor).count();
                (good_count as f64) * step
            })
            .sum();

        let mut target = recipe
            .target_duration_us
            .map(us_to_secs)
            .or_else(|| per_shot.map(|ps| ps * (wanted.unwrap_or(1) as f64)))
            .unwrap_or_else(|| (good_secs * 0.5).clamp(12.0, 40.0));
        if let Some((_, m)) = effective_music {
            let max_song = (us_to_secs(m.duration_us) - 2.0).max(0.5);
            target = target.min(max_song);
        }

        // Round-robin non-adjacent shot selection.
        let mut shots: Vec<WorkingShot> = Vec::new();
        let mut shot_beats: Vec<usize> = Vec::new();
        let mut total_secs = 0.0_f64;
        let mut round: usize = 0;

        while total_secs < target {
            let mut added = 0usize;
            for i in 0..sources.len() {
                if total_secs >= target && !(recipe.every_clip && round == 0) {
                    break;
                }
                let src_limit = us_to_secs(sources[i].analysis.duration_us)
                    .min(sources[i].effective_duration_secs);
                if round > 0 && src_limit < 12.0 {
                    continue;
                }
                let apart = if round > 0 { 4.0 } else { 0.3 };

                let mut length = length_for(shots.len());
                let mut beats = beats_for(shots.len());
                let wanted_moments_secs: Vec<f64> = recipe
                    .moments
                    .get(&sources[i].asset.id)
                    .map(|ms| ms.iter().copied().map(us_to_secs).collect())
                    .unwrap_or_default();

                let mut found =
                    best_window(&sources[i], length + 0.08, apart, &wanted_moments_secs);
                if found.is_none() && (beats != short_beats || period_secs.is_none()) {
                    beats = short_beats;
                    length = period_secs
                        .map(|p| (short_beats as f64) * p)
                        .unwrap_or_else(|| per_shot.unwrap_or(1.6).min(1.6));
                    found = best_window(&sources[i], length + 0.08, apart, &wanted_moments_secs);
                }

                let Some((w_start, w_score)) = found else {
                    continue;
                };

                let min_score = if round == 0 || total_secs < 18.0 {
                    low_floor
                } else {
                    floor
                };
                if !(recipe.every_clip && round == 0) && w_score < min_score {
                    continue;
                }

                // Never place two shots from the same clip side by side when multiple clips exist.
                if sources.len() > 1
                    && shots
                        .last()
                        .is_some_and(|last| last.asset.id == sources[i].asset.id)
                {
                    continue;
                }

                sources[i].picked.push((w_start, w_start + length));
                let luma_vals: Vec<f64> = sources[i]
                    .analysis
                    .samples
                    .iter()
                    .filter(|s| {
                        let t = us_to_secs(s.time_us);
                        t >= w_start && t <= w_start + length
                    })
                    .map(|s| s.luma)
                    .collect();
                let mean_luma = if luma_vals.is_empty() {
                    0.45
                } else {
                    luma_vals.iter().sum::<f64>() / (luma_vals.len() as f64)
                };
                let raw_exp = ((0.45 / mean_luma.max(0.05)).log2() * 0.5).clamp(-0.5, 0.5);
                let exposure = ((raw_exp * 10.0).round() / 10.0) as f32;

                shots.push(WorkingShot {
                    asset: sources[i].asset.clone(),
                    source_secs: w_start,
                    duration_secs: length,
                    exposure,
                    gain_db: 0.0,
                    dissolve: false,
                    score: w_score,
                });
                shot_beats.push(beats);
                total_secs += length;
                added += 1;
            }
            if added == 0 {
                break;
            }
            round += 1;
            if recipe.every_clip {
                break;
            }
        }

        // Grow shots in turn to fill target length rather than repeating clips unnecessarily.
        {
            let unit = period_secs.unwrap_or(0.25);
            let mut grew = true;
            while total_secs + unit <= target + 0.05 && grew {
                grew = false;
                for i in 0..shots.len() {
                    if total_secs + unit > target + 0.05 {
                        break;
                    }
                    if shots[i].asset.kind != MediaKind::Video {
                        continue;
                    }
                    let max_dur = sources
                        .iter()
                        .find(|src| src.asset.id == shots[i].asset.id)
                        .map(|src| {
                            src.effective_duration_secs
                                .min(us_to_secs(src.analysis.duration_us))
                        })
                        .unwrap_or_else(|| us_to_secs(shots[i].asset.duration_us));

                    let candidate_end = shots[i].source_secs + shots[i].duration_secs + unit;
                    if candidate_end > max_dur - 0.05 {
                        continue;
                    }
                    let clear = shots.iter().enumerate().all(|(j, other)| {
                        j == i
                            || other.asset.id != shots[i].asset.id
                            || candidate_end + 0.1 <= other.source_secs
                            || other.source_secs + other.duration_secs <= shots[i].source_secs
                    });
                    if !clear {
                        continue;
                    }
                    shots[i].duration_secs += unit;
                    shot_beats[i] += 1;
                    total_secs += unit;
                    grew = true;
                }
            }
        }

        // When `every_clip` + explicit duration overshoot, trim extra shots or trim the last shot.
        if recipe.every_clip
            && let Some(limit) = recipe.target_duration_us.map(us_to_secs)
        {
            while total_secs > limit + 0.15 && shots.len() > sources.len() {
                if let Some(removed) = shots.pop() {
                    total_secs -= removed.duration_secs;
                    shot_beats.pop();
                }
            }
            if total_secs > limit + 0.15
                && let Some(last_idx) = shots.len().checked_sub(1)
            {
                if let Some(p) = period_secs {
                    while total_secs > limit + 0.15 && shot_beats[last_idx] > 1 {
                        shot_beats[last_idx] -= 1;
                        shots[last_idx].duration_secs -= p;
                        total_secs -= p;
                    }
                } else {
                    let cut = (total_secs - limit)
                        .min(shots[last_idx].duration_secs - 0.3)
                        .max(0.0);
                    shots[last_idx].duration_secs -= cut;
                }
            }
        }

        if shots.is_empty() {
            return None;
        }

        let title = recipe.title.as_ref().map(|t| {
            let trimmed = t.trim();
            if trimmed.is_empty() {
                "Title".to_string()
            } else {
                trimmed.to_string()
            }
        });

        let look = recipe.look.as_ref().and_then(|l| {
            if l.eq_ignore_ascii_case("none") || l.trim().is_empty() {
                None
            } else {
                Some(l.clone())
            }
        });

        let mut planned_shots: Vec<PlannedShot> = shots
            .iter()
            .map(|s| PlannedShot {
                asset: s.asset.clone(),
                source_start_us: secs_to_us(s.source_secs),
                duration_us: secs_to_us(s.duration_secs).max(1),
                exposure: s.exposure,
                gain_db: s.gain_db,
                dissolve: s.dissolve,
                score: s.score,
            })
            .collect();

        let mut decision = EditDecision {
            shots: planned_shots.clone(),
            music: None,
            title,
            title_at_end: recipe.title_at_end,
            look,
            frame: recipe.frame,
            speed: recipe
                .speed
                .map(|s| s.clamp(Clip::MIN_SPEED, Clip::MAX_SPEED)),
            bpm: None,
        };

        if let Some((music_asset, m)) = effective_music
            && m.beats_us.len() >= 2
        {
            decision.bpm = Some(m.bpm);

            // Build beat grid (whole beats, or half-beat subdivision when `sub == 2`).
            let (grid_us, energy): (Vec<Micros>, Vec<f32>) = if sub == 2 {
                let mut g = Vec::with_capacity(m.beats_us.len() * 2);
                for i in 0..m.beats_us.len() {
                    g.push(m.beats_us[i]);
                    if i + 1 < m.beats_us.len() {
                        g.push(
                            m.beats_us[i]
                                .saturating_add(m.beats_us[i + 1].saturating_sub(m.beats_us[i]) / 2),
                        );
                    }
                }
                let e = m.energy.iter().flat_map(|&v| [v, v]).collect();
                (g, e)
            } else {
                (m.beats_us.clone(), m.energy.clone())
            };

            let bar = 4 * sub;
            let phase = (m.bar_phase % 4) * sub;
            let step_secs = (60.0 / m.bpm) / (sub as f64);

            // End cleanly on a 4-beat bar line unless `every_clip` + explicit length overrides it.
            let beat_sum: usize = shot_beats.iter().sum();
            let extra = if recipe.every_clip && recipe.target_duration_us.is_some() {
                0
            } else {
                (bar - (beat_sum % bar)) % bar
            };

            if extra > 0
                && let Some(last) = shots.len().checked_sub(1)
            {
                let s = &shots[last];
                let needed_secs = s.duration_secs + (extra as f64) * step_secs;
                let asset_dur_secs = sources
                    .iter()
                    .find(|src| src.asset.id == s.asset.id)
                    .map(|src| src.effective_duration_secs)
                    .unwrap_or_else(|| us_to_secs(s.asset.duration_us));

                let fits = |cand_start: f64| -> bool {
                    if s.asset.kind != MediaKind::Video {
                        return true;
                    }
                    if cand_start < 0.0 || cand_start + needed_secs > asset_dur_secs - 0.05 {
                        return false;
                    }
                    shots.iter().enumerate().all(|(j, other)| {
                        j == last
                            || other.asset.id != s.asset.id
                            || cand_start + needed_secs + 0.1 <= other.source_secs
                            || cand_start >= other.source_secs + other.duration_secs + 0.1
                    })
                };

                let alt_start = s.source_secs - (needed_secs - s.duration_secs);
                if fits(s.source_secs) {
                    shot_beats[last] += extra;
                    planned_shots[last].source_start_us = secs_to_us(s.source_secs);
                } else if fits(alt_start) {
                    shot_beats[last] += extra;
                    planned_shots[last].source_start_us = secs_to_us(alt_start);
                } else if shot_beats[last] > bar - extra {
                    shot_beats[last] -= bar - extra;
                } else if shot_beats[last] == bar - extra && last > 0 && !recipe.every_clip {
                    shot_beats.pop();
                    planned_shots.pop();
                }
            }

            // Ensure the song is long enough to hold all beats starting from `phase`.
            let mut total_beats: usize = shot_beats.iter().sum();
            while (total_beats + 2 >= grid_us.len() || phase + total_beats >= grid_us.len())
                && shot_beats.len() > 1
            {
                if let Some(dropped) = shot_beats.pop() {
                    total_beats -= dropped;
                    planned_shots.pop();
                }
            }
            if phase + total_beats >= grid_us.len() && !shot_beats.is_empty() {
                let avail = grid_us.len().saturating_sub(1 + phase).max(1);
                shot_beats[0] = shot_beats[0].min(avail);
                total_beats = shot_beats.iter().sum();
            }

            // Pick a bar start where the song is lively and lifting in energy.
            let max_b0 = grid_us.len().saturating_sub(total_beats + 1);
            let mut best_beat = phase.min(max_b0);
            let mut best_score = f64::NEG_INFINITY;
            let mut b = phase;
            let look_window = 8 * sub;
            while b + total_beats < grid_us.len() && b + total_beats <= energy.len() {
                let window = &energy[b..(b + total_beats)];
                let mean = window.iter().map(|&e| f64::from(e)).sum::<f64>()
                    / (window.len().max(1) as f64);
                let before = if b >= look_window {
                    energy[(b - look_window)..b]
                        .iter()
                        .map(|&e| f64::from(e))
                        .sum::<f64>()
                        / (look_window as f64)
                } else {
                    mean
                };
                let after_end = (b + look_window).min(energy.len());
                let after = energy[b..after_end]
                    .iter()
                    .map(|&e| f64::from(e))
                    .sum::<f64>()
                    / ((after_end - b).max(1) as f64);
                let intro_penalty = if b == phase && b < bar { 0.05 } else { 0.0 };
                let score = mean + 0.5 * (after - before).max(0.0) - intro_penalty;
                if score > best_score {
                    best_score = score;
                    best_beat = b;
                }
                b += bar;
            }
            let b0 = best_beat;

            // Land every cut on exact detected beat timestamps, dissolving on 4-bar phrase boundaries.
            let mut at = b0;
            for (i, shot) in planned_shots.iter_mut().enumerate() {
                let next = (at + shot_beats[i]).min(grid_us.len() - 1);
                shot.duration_us = grid_us[next].saturating_sub(grid_us[at]).max(1);
                shot.dissolve = sub == 1 && i > 0 && (at - b0).is_multiple_of(16);
                if shot.asset.has_audio {
                    shot.gain_db = -16.0;
                }
                at = next;
            }

            let cut_length_us = grid_us[at].saturating_sub(grid_us[b0]).max(0);
            let tail_us = m.duration_us.saturating_sub(grid_us[at]).clamp(0, 1_200_000);
            decision.music = Some(PlannedMusic {
                asset: music_asset.clone(),
                source_start_us: grid_us[b0],
                duration_us: cut_length_us.saturating_add(tail_us),
                fade_out_us: tail_us.saturating_add(600_000),
            });
            decision.shots = planned_shots;
        } else {
            for (i, shot) in decision.shots.iter_mut().enumerate() {
                shot.dissolve = i > 0 && i.is_multiple_of(4);
            }
        }

        // Safely clamp every video shot's source bounds inside its asset duration.
        let speed = decision
            .speed
            .unwrap_or(1.0)
            .clamp(Clip::MIN_SPEED, Clip::MAX_SPEED);
        for shot in &mut decision.shots {
            if shot.asset.kind == MediaKind::Video {
                let asset_dur_us = project
                    .asset(&shot.asset.id)
                    .map(|a| a.duration_us)
                    .filter(|&d| d > 0)
                    .unwrap_or(shot.asset.duration_us);
                let needed_src_us = ((shot.duration_us as f64) * speed).round() as Micros;
                const MARGIN_US: Micros = 20_000;
                if needed_src_us.saturating_add(MARGIN_US) >= asset_dur_us {
                    shot.source_start_us = 0;
                    if needed_src_us > asset_dur_us && asset_dur_us > 0 {
                        shot.duration_us = ((asset_dur_us as f64) / speed).floor().max(1.0) as Micros;
                    }
                } else {
                    let max_start = asset_dur_us
                        .saturating_sub(needed_src_us)
                        .saturating_sub(MARGIN_US)
                        .max(0);
                    shot.source_start_us = shot.source_start_us.clamp(0, max_start);
                }
            } else {
                shot.source_start_us = 0;
            }
        }

        Some(decision)
    }
}

struct WorkingShot {
    asset: MediaAsset,
    source_secs: f64,
    duration_secs: f64,
    exposure: f32,
    gain_db: f32,
    dissolve: bool,
    score: f64,
}

/// Computes the `p`-th percentile (`p` in `[0.0, 1.0]`) of `values`.
pub fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let idx = (((sorted.len() - 1) as f64) * p.clamp(0.0, 1.0)) as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Builds a percentile-normalized quality scoring closure calibrated against `all` samples.
pub fn build_scorer(all: &[FrameSample]) -> impl Fn(&FrameSample) -> f64 {
    let sharp_log: Vec<f64> = all.iter().map(|s| s.sharpness.max(0.0).ln_1p()).collect();
    let s10 = percentile(&sharp_log, 0.1);
    let s90 = percentile(&sharp_log, 0.9).max(s10 + 1e-6);
    let motions: Vec<f64> = all.iter().map(|s| s.motion.max(0.0)).collect();
    let m90 = percentile(&motions, 0.9).max(0.02);
    let colors: Vec<f64> = all.iter().map(|s| s.color.max(0.0)).collect();
    let c90 = percentile(&colors, 0.9).max(0.05);

    move |s: &FrameSample| {
        let sharp = ((s.sharpness.max(0.0).ln_1p() - s10) / (s90 - s10)).clamp(0.0, 1.0);
        let exposure = 1.0 - ((s.luma - 0.45).abs() / 0.38).min(1.0);
        let color = (s.color.max(0.0) / c90).min(1.0);
        let motion = s.motion.max(0.0) / m90;
        let mut q = 0.36 * sharp + 0.20 * exposure + 0.14 * color + 0.12;
        if motion > 1.1 {
            q -= ((motion - 1.1) * 0.3).min(0.3);
        }
        q
    }
}

/// Finds the highest-scoring window of `length_secs` inside `src` clear of already-picked spans,
/// prioritizing any window containing a requested moment in `wanted_moments_secs`.
fn best_window(
    src: &SourceClip<'_>,
    length_secs: f64,
    apart_secs: f64,
    wanted_moments_secs: &[f64],
) -> Option<(f64, f64)> {
    if src.asset.kind == MediaKind::Image {
        return if src.picked.is_empty() {
            Some((0.0, src.scores.first().copied().unwrap_or(0.0)))
        } else {
            None
        };
    }

    let limit = us_to_secs(src.analysis.duration_us).min(src.effective_duration_secs);
    if limit < length_secs + 0.1 {
        return None;
    }

    let mut best: Option<(f64, f64)> = None;
    let mut best_wanted: Option<(f64, f64)> = None;
    let edge_margin = (length_secs / 4.0).min(0.3);

    let mut start = 0.05;
    while start + length_secs <= limit - 0.05 {
        let end = start + length_secs;
        let clear = src
            .picked
            .iter()
            .all(|&(p_start, p_end)| end + apart_secs <= p_start || start >= p_end + apart_secs);
        if clear {
            let mut sum = 0.0_f64;
            let mut min_val = f64::INFINITY;
            let mut count = 0usize;
            for (idx, sample) in src.analysis.samples.iter().enumerate() {
                let t = us_to_secs(sample.time_us);
                if t >= start && t <= end {
                    let sc = src.scores[idx];
                    sum += sc;
                    if sc < min_val {
                        min_val = sc;
                    }
                    count += 1;
                }
            }
            if count > 0 {
                let v = (sum / (count as f64)) * 0.75 + min_val * 0.25;
                if best.is_none_or(|(_, b_score)| v > b_score) {
                    best = Some((start, v));
                }
                let hits_wanted = wanted_moments_secs
                    .iter()
                    .any(|&m| m >= start + edge_margin && m <= end - edge_margin);
                if hits_wanted && best_wanted.is_none_or(|(_, bw_score)| v > bw_score) {
                    best_wanted = Some((start, v));
                }
            }
        }
        start += 0.25;
    }

    best_wanted.or(best)
}

#[inline]
fn us_to_secs(us: Micros) -> f64 {
    (us as f64) / (MICROS_PER_SEC as f64)
}

#[inline]
fn secs_to_us(secs: f64) -> Micros {
    (secs * (MICROS_PER_SEC as f64)).round() as Micros
}
