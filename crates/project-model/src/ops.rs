use std::collections::{BTreeSet, HashMap, HashSet};

use crate::id::{AssetId, ClipId, FolderId, LinkId, MarkerId, TrackId};
use crate::model::{
    AudioEnhance, Clip, ClipKind, FadeCurve, Marker, MarkerTint, MediaAsset, MediaFolder,
    MediaKind, Project, Rgba, Track, TrackKind, TransitionKind, db_to_linear,
};
use crate::time::{MICROS_PER_SEC, Micros, snap_to_frame};

/// Minimum clip duration floor (1/60s in microseconds) matching Editroom.
const MIN_CLIP_FLOOR_US: Micros = 16_667;
/// Default duration for still image assets when none is provided (5 seconds).
const DEFAULT_IMAGE_DURATION_US: Micros = 5 * MICROS_PER_SEC;

/// Resolved transition window between two touching visual clips on the same track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionSpan {
    pub start_us: Micros,
    pub end_us: Micros,
    /// `true` when the incoming clip leads in before its cut using head handle;
    /// `false` when the outgoing clip extends across `[cut, cut + duration)`.
    pub from_head: bool,
}

/// Active visual layer evaluated at a specific timeline timestamp, emitted bottom-to-top.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveVideoLayer {
    pub clip_id: ClipId,
    pub track_index: usize,
    pub source_time_us: Micros,
    pub opacity: f32,
    pub kind: ClipKind,
    /// Active incoming creative transition `(kind, progress ∈ [0, 1])` when inside a transition window.
    pub active_transition: Option<(TransitionKind, f32)>,
}

/// Audible audio clip ready for timeline mixing or export.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveAudioClip {
    pub clip_id: ClipId,
    pub track_id: TrackId,
    pub asset_id: AssetId,
    pub start_us: Micros,
    pub duration_us: Micros,
    pub source_start_us: Micros,
    pub speed: f64,
    pub preserve_pitch: bool,
    pub gain_linear: f32,
    pub fade_in_us: Micros,
    pub fade_out_us: Micros,
    pub fade_in_curve: FadeCurve,
    pub fade_out_curve: FadeCurve,
    pub speed_ramp: Option<crate::SpeedRamp>,
    pub reversed: bool,
    pub audio_enhance: AudioEnhance,
}

impl Project {
    // -------------------------------------------------------------------------
    // Queries & Inspection
    // -------------------------------------------------------------------------

    /// Snaps a microsecond timestamp to the nearest project frame boundary.
    pub fn snap_frame_us(&self, t_us: Micros) -> Micros {
        snap_to_frame(t_us, self.fps)
    }

    /// Minimum allowed duration for a clip in this project (at least one frame and 1/60s).
    pub fn min_clip_duration_us(&self) -> Micros {
        self.fps.frame_duration_us().max(MIN_CLIP_FLOOR_US)
    }

    /// Total timeline duration (end of the latest clip, or `0` if empty).
    pub fn duration_us(&self) -> Micros {
        self.clips.iter().map(Clip::end_us).max().unwrap_or(0)
    }

    /// Active In/Out play range if either point is set and the span is at least one frame.
    pub fn play_range_us(&self) -> Option<(Micros, Micros)> {
        if self.in_point_us.is_none() && self.out_point_us.is_none() {
            return None;
        }
        let a = self.in_point_us.unwrap_or(0).max(0);
        let b = self.out_point_us.unwrap_or_else(|| self.duration_us()).max(0);
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let min_span = self.fps.frame_duration_us().max(1);
        (hi.saturating_sub(lo) >= min_span).then_some((lo, hi))
    }

    pub fn asset(&self, id: &AssetId) -> Option<&MediaAsset> {
        self.assets.iter().find(|a| &a.id == id)
    }

    pub fn clip(&self, id: &ClipId) -> Option<&Clip> {
        self.clips.iter().find(|c| &c.id == id)
    }

    pub fn clip_mut(&mut self, id: &ClipId) -> Option<&mut Clip> {
        self.clips.iter_mut().find(|c| &c.id == id)
    }

    pub fn track(&self, id: &TrackId) -> Option<&Track> {
        self.video_tracks
            .iter()
            .chain(self.text_tracks.iter())
            .chain(self.audio_tracks.iter())
            .find(|t| &t.id == id)
    }

    pub fn track_mut(&mut self, id: &TrackId) -> Option<&mut Track> {
        self.video_tracks
            .iter_mut()
            .chain(self.text_tracks.iter_mut())
            .chain(self.audio_tracks.iter_mut())
            .find(|t| &t.id == id)
    }

    pub fn tracks(&self, kind: TrackKind) -> &[Track] {
        match kind {
            TrackKind::Video => &self.video_tracks,
            TrackKind::Audio => &self.audio_tracks,
            TrackKind::Text => &self.text_tracks,
        }
    }

    /// Human-readable short track label such as `V1`, `T1`, or `A1`.
    pub fn track_label(&self, id: &TrackId) -> Option<String> {
        if let Some(i) = self.text_tracks.iter().position(|t| &t.id == id) {
            return Some(format!("T{}", i + 1));
        }
        if let Some(i) = self.video_tracks.iter().position(|t| &t.id == id) {
            return Some(format!("V{}", i + 1));
        }
        if let Some(i) = self.audio_tracks.iter().position(|t| &t.id == id) {
            return Some(format!("A{}", i + 1));
        }
        None
    }

    pub fn is_track_locked(&self, track_id: &TrackId) -> bool {
        self.track(track_id).is_some_and(|t| t.locked)
    }

    /// Returns whether an audio track is audible taking mute and solo into account.
    pub fn is_track_audible(&self, track_id: &TrackId) -> bool {
        let Some(track) = self.audio_tracks.iter().find(|t| &t.id == track_id) else {
            return false;
        };
        if track.muted {
            return false;
        }
        let any_solo = self.audio_tracks.iter().any(|t| t.solo);
        !any_solo || track.solo
    }

    /// Display name for a clip (text snippet, `"Solid"`, or media asset filename).
    pub fn clip_name(&self, clip: &Clip) -> String {
        match clip.kind {
            ClipKind::Text => {
                let s = clip.text.text.replace('\n', " ");
                if s.trim().is_empty() {
                    "Text".to_string()
                } else {
                    s
                }
            }
            ClipKind::Solid => "Solid".to_string(),
            ClipKind::Video | ClipKind::Audio | ClipKind::Image => clip
                .asset_id
                .as_ref()
                .and_then(|id| self.asset(id))
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "Missing".to_string()),
        }
    }

    /// Expands `ids` to include every clip sharing a [`LinkId`] with any clip in `ids`.
    pub fn linked_clip_ids(&self, ids: &HashSet<ClipId>) -> HashSet<ClipId> {
        let links: HashSet<&LinkId> = self
            .clips
            .iter()
            .filter(|c| ids.contains(&c.id))
            .filter_map(|c| c.link_id.as_ref())
            .collect();
        if links.is_empty() {
            return ids.clone();
        }
        let mut out = ids.clone();
        for c in &self.clips {
            if let Some(link) = c.link_id.as_ref()
                && links.contains(link)
            {
                out.insert(c.id.clone());
            }
        }
        out
    }

    /// Filters `ids` to keep only existing clips whose track is unlocked.
    pub fn unlocked_clip_ids(&self, ids: &HashSet<ClipId>) -> HashSet<ClipId> {
        let locked_tracks: HashSet<&TrackId> = self
            .video_tracks
            .iter()
            .chain(self.text_tracks.iter())
            .chain(self.audio_tracks.iter())
            .filter(|t| t.locked)
            .map(|t| &t.id)
            .collect();
        self.clips
            .iter()
            .filter(|c| ids.contains(&c.id) && !locked_tracks.contains(&c.track_id))
            .map(|c| c.id.clone())
            .collect()
    }

    /// Candidate snap timestamps (timeline start `0`, markers, In/Out, and edges of non-excluded clips).
    pub fn snap_targets(&self, excluding: &HashSet<ClipId>) -> Vec<Micros> {
        let mut set = BTreeSet::new();
        set.insert(0);
        for m in &self.markers {
            set.insert(m.time_us);
        }
        if let Some(in_pt) = self.in_point_us {
            set.insert(in_pt);
        }
        if let Some(out_pt) = self.out_point_us {
            set.insert(out_pt);
        }
        for c in &self.clips {
            if !excluding.contains(&c.id) {
                set.insert(c.start_us);
                set.insert(c.end_us());
            }
        }
        set.into_iter().collect()
    }

    /// Sorted, deduplicated edit points (`0`, clip starts/ends, markers) for playhead jumping.
    pub fn edit_points(&self) -> Vec<Micros> {
        let mut set = BTreeSet::new();
        set.insert(0);
        for c in &self.clips {
            set.insert(c.start_us);
            set.insert(c.end_us());
        }
        for m in &self.markers {
            set.insert(m.time_us);
        }
        set.into_iter().collect()
    }

    fn source_limit_us(&self, clip: &Clip) -> Option<Micros> {
        if !clip.kind.uses_source() {
            return None;
        }
        clip.asset_id
            .as_ref()
            .and_then(|id| self.asset(id))
            .map(|a| a.duration_us.max(0))
    }

    /// Allowed `(min_delta_us, max_delta_us)` range when dragging a clip's head (`left == true`)
    /// or tail (`left == false`) edge.
    pub fn trim_limits(
        &self,
        clip_id: &ClipId,
        left: bool,
        excluding: &HashSet<ClipId>,
    ) -> Option<(Micros, Micros)> {
        let c = self.clip(clip_id)?;
        let min_dur = self.min_clip_duration_us();
        let others = self.clips.iter().filter(|other| {
            other.track_id == c.track_id && &other.id != clip_id && !excluding.contains(&other.id)
        });

        if left {
            let prev_end = others
                .filter(|other| other.end_us() <= c.start_us)
                .map(Clip::end_us)
                .max()
                .unwrap_or(0);
            let mut lo = prev_end.saturating_sub(c.start_us);
            if c.kind.uses_source() {
                let head_room_timeline = c.timeline_span_for_source_us(c.source_start_us);
                lo = lo.max(-head_room_timeline);
            }
            let hi = c.duration_us.saturating_sub(min_dur);
            Some((lo.min(hi), hi))
        } else {
            let next_start = others
                .filter(|other| other.start_us >= c.end_us())
                .map(|other| other.start_us)
                .min();
            let mut hi = match next_start {
                Some(ns) => ns.saturating_sub(c.end_us()),
                None => Micros::MAX / 4,
            };
            if let Some(limit) = self.source_limit_us(c) {
                let avail_source = limit.saturating_sub(c.source_start_us).max(0);
                let max_dur = c.timeline_span_for_source_us(avail_source);
                hi = hi.min(max_dur.saturating_sub(c.duration_us));
            }
            let lo = min_dur.saturating_sub(c.duration_us);
            Some((lo, hi.max(lo)))
        }
    }

    /// First unlocked track of `kind` with no clip overlapping `[start_us, start_us + duration_us)`.
    pub fn free_track(
        &self,
        kind: TrackKind,
        start_us: Micros,
        duration_us: Micros,
    ) -> Option<TrackId> {
        let end_us = start_us.saturating_add(duration_us);
        for track in self.tracks(kind) {
            if track.locked {
                continue;
            }
            let busy = self.clips.iter().any(|c| {
                c.track_id == track.id && c.start_us < end_us && c.end_us() > start_us
            });
            if !busy {
                return Some(track.id.clone());
            }
        }
        None
    }

    // -------------------------------------------------------------------------
    // Track & Asset Management
    // -------------------------------------------------------------------------

    /// Registers a media asset in the project (replacing any existing entry with the same ID).
    pub fn add_asset(&mut self, asset: MediaAsset) -> AssetId {
        let id = asset.id.clone();
        if let Some(existing) = self.assets.iter_mut().find(|a| a.id == id) {
            *existing = asset;
        } else {
            self.assets.push(asset);
        }
        id
    }

    /// Appends a new track of `kind` and returns its [`TrackId`].
    pub fn add_track(&mut self, kind: TrackKind) -> TrackId {
        let track = Track::new(kind);
        let id = track.id.clone();
        match kind {
            TrackKind::Video => self.video_tracks.push(track),
            TrackKind::Audio => self.audio_tracks.push(track),
            TrackKind::Text => self.text_tracks.push(track),
        }
        id
    }

    /// Removes a track and all clips on it. Refuses to remove the last Video or Audio track,
    /// while dedicated Text/Subtitle tracks may be removed down to zero.
    pub fn remove_track(&mut self, track_id: &TrackId) -> bool {
        if let Some(idx) = self.text_tracks.iter().position(|t| &t.id == track_id) {
            self.text_tracks.remove(idx);
            self.clips.retain(|c| &c.track_id != track_id);
            return true;
        }
        if let Some(idx) = self.video_tracks.iter().position(|t| &t.id == track_id) {
            if self.video_tracks.len() <= 1 {
                return false;
            }
            self.video_tracks.remove(idx);
            self.clips.retain(|c| &c.track_id != track_id);
            return true;
        }
        if let Some(idx) = self.audio_tracks.iter().position(|t| &t.id == track_id) {
            if self.audio_tracks.len() <= 1 {
                return false;
            }
            self.audio_tracks.remove(idx);
            self.clips.retain(|c| &c.track_id != track_id);
            return true;
        }
        false
    }

    /// Sets or clears a custom display name on `track_id`.
    ///
    /// Surrounding whitespace is trimmed; empty or whitespace-only values normalize to `None`
    /// (reverting to the default `V1`/`A1`/`T1` badge). Returns `false` if the track does not
    /// exist or if the normalized value is unchanged.
    pub fn rename_track(&mut self, track_id: &TrackId, name: Option<String>) -> bool {
        let normalized = name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let Some(track) = self.track_mut(track_id) else {
            return false;
        };
        if track.name == normalized {
            return false;
        }
        track.name = normalized;
        true
    }

    // -------------------------------------------------------------------------
    // Overwrite Overlap Resolution
    // -------------------------------------------------------------------------

    /// Editroom overwrite edit: clips in `keeping` win; overlapped clips on the same track are
    /// trimmed, split into left/right pieces, or removed.
    pub fn resolve_overlaps(&mut self, keeping: &HashSet<ClipId>) {
        let movers: Vec<Clip> = self
            .clips
            .iter()
            .filter(|c| keeping.contains(&c.id))
            .cloned()
            .collect();

        for m in movers {
            let m_start = m.start_us;
            let m_end = m.end_us();
            let mut result = Vec::with_capacity(self.clips.len() + 1);
            for mut c in self.clips.drain(..) {
                if keeping.contains(&c.id)
                    || c.track_id != m.track_id
                    || c.end_us() <= m_start
                    || c.start_us >= m_end
                {
                    result.push(c);
                    continue;
                }
                let has_head = c.start_us < m_start;
                let has_tail = c.end_us() > m_end;
                if has_head && has_tail {
                    let mut right = c.clone();
                    right.id = ClipId::new();
                    right.link_id = None;
                    right.fade_in_us = 0;
                    right.transition_in = None;
                    right.trim_head_unchecked(m_end);

                    c.fade_out_us = 0;
                    c.trim_tail_unchecked(m_start);

                    if c.duration_us > 0 {
                        result.push(c);
                    }
                    if right.duration_us > 0 {
                        result.push(right);
                    }
                } else if has_head {
                    c.trim_tail_unchecked(m_start);
                    if c.duration_us > 0 {
                        result.push(c);
                    }
                } else if has_tail {
                    c.transition_in = None;
                    c.trim_head_unchecked(m_end);
                    if c.duration_us > 0 {
                        result.push(c);
                    }
                }
            }
            self.clips = result;
        }
    }

    // -------------------------------------------------------------------------
    // Insertion Operations
    // -------------------------------------------------------------------------

    fn pick_target_track(
        &self,
        kind: TrackKind,
        requested: Option<&TrackId>,
    ) -> Option<TrackId> {
        if let Some(tid) = requested {
            let track = self.tracks(kind).iter().find(|t| &t.id == tid)?;
            if track.locked {
                return None;
            }
            return Some(track.id.clone());
        }
        self.tracks(kind)
            .iter()
            .find(|t| !t.locked)
            .map(|t| t.id.clone())
    }

    /// Inserts an asset at `start_us` on `track_id` (or the first unlocked compatible track).
    /// When inserting a `MediaKind::Video` asset with `has_audio == true`, also inserts a linked
    /// `ClipKind::Audio` clip on a free audio track (creating one if all audio tracks are busy).
    pub fn insert_asset_at(
        &mut self,
        asset_id: &AssetId,
        track_id: Option<&TrackId>,
        start_us: Micros,
    ) -> Vec<ClipId> {
        let Some(asset) = self.asset(asset_id).cloned() else {
            return Vec::new();
        };
        let start_us = start_us.max(0);
        let min_dur = self.min_clip_duration_us();

        match asset.kind {
            MediaKind::Video => {
                let Some(video_track_id) = self.pick_target_track(TrackKind::Video, track_id)
                else {
                    return Vec::new();
                };
                let duration_us = asset.duration_us.max(min_dur);
                let mut video_clip = Clip::new(
                    video_track_id,
                    ClipKind::Video,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                let mut inserted = Vec::with_capacity(2);
                let video_id = video_clip.id.clone();

                if asset.has_audio {
                    let link_id = LinkId::new();
                    video_clip.link_id = Some(link_id.clone());
                    let audio_track_id = self
                        .free_track(TrackKind::Audio, start_us, duration_us)
                        .unwrap_or_else(|| self.add_track(TrackKind::Audio));
                    let mut audio_clip = Clip::new(
                        audio_track_id,
                        ClipKind::Audio,
                        Some(asset.id.clone()),
                        start_us,
                        duration_us,
                    );
                    audio_clip.link_id = Some(link_id);
                    let audio_id = audio_clip.id.clone();
                    self.clips.push(video_clip);
                    self.clips.push(audio_clip);
                    inserted.push(video_id);
                    inserted.push(audio_id);
                } else {
                    self.clips.push(video_clip);
                    inserted.push(video_id);
                }

                let keeping: HashSet<ClipId> = inserted.iter().cloned().collect();
                self.resolve_overlaps(&keeping);
                inserted
            }
            MediaKind::Image => {
                let Some(video_track_id) = self.pick_target_track(TrackKind::Video, track_id)
                else {
                    return Vec::new();
                };
                let raw_dur = if asset.duration_us > 0 {
                    asset.duration_us
                } else {
                    DEFAULT_IMAGE_DURATION_US
                };
                let duration_us = raw_dur.max(min_dur);
                let clip = Clip::new(
                    video_track_id,
                    ClipKind::Image,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                let cid = clip.id.clone();
                self.clips.push(clip);
                self.resolve_overlaps(&HashSet::from([cid.clone()]));
                vec![cid]
            }
            MediaKind::Audio => {
                let Some(audio_track_id) = self.pick_target_track(TrackKind::Audio, track_id)
                else {
                    return Vec::new();
                };
                let duration_us = asset.duration_us.max(min_dur);
                let clip = Clip::new(
                    audio_track_id,
                    ClipKind::Audio,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                let cid = clip.id.clone();
                self.clips.push(clip);
                self.resolve_overlaps(&HashSet::from([cid.clone()]));
                vec![cid]
            }
        }
    }

    /// Appends an asset to the end of the first unlocked compatible track.
    pub fn append_asset(&mut self, asset_id: &AssetId) -> Vec<ClipId> {
        let Some(asset) = self.asset(asset_id).cloned() else {
            return Vec::new();
        };
        let track_kind = match asset.kind {
            MediaKind::Audio => TrackKind::Audio,
            MediaKind::Video | MediaKind::Image => TrackKind::Video,
        };
        let Some(target_track) = self.pick_target_track(track_kind, None) else {
            return Vec::new();
        };
        let start_us = self
            .clips
            .iter()
            .filter(|c| c.track_id == target_track)
            .map(Clip::end_us)
            .max()
            .unwrap_or(0);
        self.insert_asset_at(asset_id, Some(&target_track), start_us)
    }

    fn pick_overlay_video_track(
        &self,
        requested: Option<&TrackId>,
        start_us: Micros,
        duration_us: Micros,
    ) -> Option<TrackId> {
        if requested.is_some() {
            return self.pick_target_track(TrackKind::Video, requested);
        }
        self.free_track(TrackKind::Video, start_us, duration_us)
            .or_else(|| {
                self.video_tracks
                    .iter()
                    .rev()
                    .find(|t| !t.locked)
                    .map(|t| t.id.clone())
            })
    }

    /// Inserts a text/subtitle clip onto a dedicated `Text` track (or an explicitly requested
    /// unlocked `Text` or legacy `Video` track) and resolves overlaps.
    pub fn insert_text_clip(
        &mut self,
        text: impl Into<String>,
        track_id: Option<&TrackId>,
        start_us: Micros,
        duration_us: Micros,
    ) -> Option<ClipId> {
        let start_us = start_us.max(0);
        let duration_us = duration_us.max(self.min_clip_duration_us());
        let tid = if let Some(req) = track_id {
            let track = self.track(req)?;
            if track.locked || !ClipKind::Text.is_compatible_with(track.kind) {
                return None;
            }
            track.id.clone()
        } else if let Some(free) = self.free_track(TrackKind::Text, start_us, duration_us) {
            free
        } else if let Some(unlocked_text) = self
            .text_tracks
            .iter()
            .rev()
            .find(|t| !t.locked)
            .map(|t| t.id.clone())
        {
            unlocked_text
        } else {
            self.add_track(TrackKind::Text)
        };
        let mut clip = Clip::new(tid, ClipKind::Text, None, start_us, duration_us);
        clip.text.text = text.into();
        let cid = clip.id.clone();
        self.clips.push(clip);
        self.resolve_overlaps(&HashSet::from([cid.clone()]));
        Some(cid)
    }

    /// Inserts a solid color clip onto a video track and resolves overlaps.
    pub fn insert_solid_clip(
        &mut self,
        color: Rgba,
        track_id: Option<&TrackId>,
        start_us: Micros,
        duration_us: Micros,
    ) -> Option<ClipId> {
        let start_us = start_us.max(0);
        let duration_us = duration_us.max(self.min_clip_duration_us());
        let tid = self.pick_overlay_video_track(track_id, start_us, duration_us)?;
        let mut clip = Clip::new(tid, ClipKind::Solid, None, start_us, duration_us);
        clip.color = color;
        let cid = clip.id.clone();
        self.clips.push(clip);
        self.resolve_overlaps(&HashSet::from([cid.clone()]));
        Some(cid)
    }

    // -------------------------------------------------------------------------
    // Editing Mutations
    // -------------------------------------------------------------------------

    /// Moves unlocked clips by `delta_us` and optional per-clip target tracks, resolving overlaps.
    pub fn move_clips(
        &mut self,
        ids: &HashSet<ClipId>,
        delta_us: Micros,
        target_tracks: &HashMap<ClipId, TrackId>,
    ) -> bool {
        let movable = self.unlocked_clip_ids(ids);
        if movable.is_empty() {
            return false;
        }
        let min_start = self
            .clips
            .iter()
            .filter(|c| movable.contains(&c.id))
            .map(|c| c.start_us)
            .min()
            .unwrap_or(0);
        let effective_delta = delta_us.max(-min_start);

        // Validate target tracks before mutating.
        let mut validated_tracks: HashMap<ClipId, TrackId> = HashMap::new();
        for (cid, dest_tid) in target_tracks {
            if !movable.contains(cid) {
                continue;
            }
            let Some(clip) = self.clip(cid) else {
                continue;
            };
            let Some(dest_track) = self.track(dest_tid) else {
                continue;
            };
            if !dest_track.locked && clip.kind.is_compatible_with(dest_track.kind) {
                validated_tracks.insert(cid.clone(), dest_tid.clone());
            }
        }

        let mut changed = false;
        for c in &mut self.clips {
            if !movable.contains(&c.id) {
                continue;
            }
            let new_start = c.start_us.saturating_add(effective_delta).max(0);
            if new_start != c.start_us {
                c.start_us = new_start;
                changed = true;
            }
            if let Some(dest) = validated_tracks.get(&c.id)
                && &c.track_id != dest
            {
                c.track_id = dest.clone();
                changed = true;
            }
        }

        if changed {
            self.resolve_overlaps(&movable);
        }
        changed
    }

    /// Trims a clip's head edge to `new_start_us`, clamped to [`Project::trim_limits`].
    pub fn trim_clip_head(&mut self, clip_id: &ClipId, new_start_us: Micros) -> bool {
        let Some(c) = self.clip(clip_id) else {
            return false;
        };
        if self.is_track_locked(&c.track_id) {
            return false;
        }
        let Some((lo, hi)) = self.trim_limits(clip_id, true, &HashSet::new()) else {
            return false;
        };
        let current_start = c.start_us;
        let delta = new_start_us.saturating_sub(current_start).clamp(lo, hi);
        let clamped_start = current_start.saturating_add(delta).max(0);
        if let Some(clip) = self.clip_mut(clip_id) {
            clip.trim_head_unchecked(clamped_start);
            return true;
        }
        false
    }

    /// Trims a clip's tail edge to `new_end_us`, clamped to [`Project::trim_limits`].
    pub fn trim_clip_tail(&mut self, clip_id: &ClipId, new_end_us: Micros) -> bool {
        let Some(c) = self.clip(clip_id) else {
            return false;
        };
        if self.is_track_locked(&c.track_id) {
            return false;
        }
        let Some((lo, hi)) = self.trim_limits(clip_id, false, &HashSet::new()) else {
            return false;
        };
        let current_end = c.end_us();
        let delta = new_end_us.saturating_sub(current_end).clamp(lo, hi);
        let clamped_end = current_end.saturating_add(delta);
        if let Some(clip) = self.clip_mut(clip_id) {
            clip.trim_tail_unchecked(clamped_end);
            return true;
        }
        false
    }

    /// Performs an NLE Q/W ripple trim at `playhead_us` on selected straddling clip(s), along
    /// with any linked audio/video partner, closing the trimmed gap by pulling downstream clips
    /// (and their linked partners) leftward.
    ///
    /// Target resolution:
    /// - When any clip in `selected_clips` strictly straddles `playhead_us`, trims those selected
    ///   straddling clips (and their linked partners).
    /// - When `selected_clips` is non-empty but none of them straddles `playhead_us`, restricts
    ///   fallback to the topmost unlocked straddling clip on the track(s) of `selected_clips`
    ///   (matching `split_at_playhead` so unrelated tracks are never silently trimmed).
    /// - Only when `selected_clips` is empty does it fall back across all unlocked tracks
    ///   (`video_tracks` top-down, then `audio_tracks`, then `text_tracks`).
    ///
    /// - `trim_head == true` (`Q`): trims head `[clip.start_us .. playhead_us)`, keeping the clip
    ///   anchored at its original `start_us` and advancing `source_start_us` for source-backed
    ///   clips; returns `Some(clip.start_us)` so the playhead lands at the cut point.
    /// - `trim_head == false` (`W`): trims tail `[playhead_us .. clip.end_us())` and pulls
    ///   downstream clips left to `playhead_us`; returns `Some(playhead_us)`.
    ///
    /// Returns `None` without mutating the project if no clip strictly straddles `playhead_us`,
    /// if any target clip, linked partner, or downstream linked partner resides on a locked track,
    /// if trimming would leave a clip shorter than [`Project::min_clip_duration_us`], or if
    /// shifting downstream clips (and their linked partners) would collide with an earlier clip
    /// or shift past `0`.
    pub fn ripple_trim_to_playhead(
        &mut self,
        playhead_us: Micros,
        selected_clips: &HashSet<ClipId>,
        trim_head: bool,
    ) -> Option<Micros> {
        let straddles = |c: &Clip| c.start_us < playhead_us && playhead_us < c.end_us();

        // 1. Resolve seed clips: prefer selected clips that strictly straddle playhead_us.
        let selected_straddling: HashSet<ClipId> = self
            .clips
            .iter()
            .filter(|c| selected_clips.contains(&c.id) && straddles(c))
            .map(|c| c.id.clone())
            .collect();

        let (seeds, primary_id) = if !selected_straddling.is_empty() {
            let primary = self
                .video_tracks
                .iter()
                .rev()
                .chain(self.audio_tracks.iter())
                .chain(self.text_tracks.iter().rev())
                .find_map(|t| {
                    self.clips
                        .iter()
                        .find(|c| c.track_id == t.id && selected_straddling.contains(&c.id))
                        .map(|c| c.id.clone())
                })?;
            (selected_straddling, primary)
        } else {
            // When selection is non-empty, only fall back onto tracks of selected_clips so
            // unrelated tracks (e.g. BGM on A1) are never silently trimmed.
            let selected_tracks: Option<HashSet<&TrackId>> = (!selected_clips.is_empty()).then(
                || {
                    selected_clips
                        .iter()
                        .filter_map(|cid| self.clip(cid).map(|c| &c.track_id))
                        .collect()
                },
            );
            let fallback = self
                .video_tracks
                .iter()
                .rev()
                .chain(self.audio_tracks.iter())
                .chain(self.text_tracks.iter().rev())
                .filter(|t| {
                    !t.locked
                        && selected_tracks
                            .as_ref()
                            .is_none_or(|tracks| tracks.contains(&t.id))
                })
                .find_map(|t| {
                    self.clips
                        .iter()
                        .find(|c| c.track_id == t.id && straddles(c))
                        .map(|c| c.id.clone())
                })?;
            (HashSet::from([fallback.clone()]), fallback)
        };

        // 2. Expand linked partners and validate all trim targets atomically before mutating.
        let expanded = self.linked_clip_ids(&seeds);
        let min_dur = self.min_clip_duration_us();
        let mut trim_ids: HashSet<ClipId> = HashSet::new();

        for cid in &expanded {
            let clip = self.clip(cid)?;
            if self.is_track_locked(&clip.track_id) {
                return None;
            }
            if straddles(clip) {
                let (delta, remaining) = if trim_head {
                    let d = playhead_us.saturating_sub(clip.start_us);
                    (d, clip.duration_us.saturating_sub(d))
                } else {
                    let d = clip.end_us().saturating_sub(playhead_us);
                    (d, playhead_us.saturating_sub(clip.start_us))
                };
                if delta <= 0 || remaining < min_dur {
                    return None;
                }
                trim_ids.insert(cid.clone());
            }
        }

        if trim_ids.is_empty() {
            return None;
        }

        let primary_start_us = self.clip(&primary_id)?.start_us;

        // 3. Stage trimmed clips and record downstream ripple shifts per affected track.
        let mut proposed: HashMap<ClipId, Clip> = HashMap::new();
        let mut track_shifts: Vec<(TrackId, Micros, Micros)> = Vec::with_capacity(trim_ids.len());
        for clip in &self.clips {
            if !trim_ids.contains(&clip.id) {
                continue;
            }
            let mut updated = clip.clone();
            let old_start = updated.start_us;
            let old_end = updated.end_us();
            let delta = if trim_head {
                let d = playhead_us.saturating_sub(old_start);
                if let Some(ref kf) = updated.keyframes {
                    let (_, right_kf) = kf.split_at(d);
                    updated.keyframes = (!right_kf.is_empty()).then_some(right_kf);
                }
                updated.trim_head_unchecked(playhead_us);
                updated.start_us = old_start;
                d
            } else {
                let d = old_end.saturating_sub(playhead_us);
                let new_dur = playhead_us.saturating_sub(old_start);
                if let Some(ref kf) = updated.keyframes {
                    let (left_kf, _) = kf.split_at(new_dur);
                    updated.keyframes = (!left_kf.is_empty()).then_some(left_kf);
                }
                updated.trim_tail_unchecked(playhead_us);
                d
            };
            track_shifts.push((updated.track_id.clone(), old_end, delta));
            proposed.insert(updated.id.clone(), updated);
        }

        // 4. Collect downstream clips on each affected track and expand their linked partners
        //    so downstream A/V pairs stay in sync, deduplicating shifts across tracks and
        //    rejecting cleanly on locked partner tracks or conflicting deltas.
        let mut downstream_shifts: HashMap<ClipId, Micros> = HashMap::new();
        for (track_id, old_end, delta) in track_shifts {
            if delta <= 0 || self.is_track_locked(&track_id) {
                continue;
            }
            let downstream_seeds: HashSet<ClipId> = self
                .clips
                .iter()
                .filter(|other| {
                    !trim_ids.contains(&other.id)
                        && other.track_id == track_id
                        && other.start_us >= old_end
                })
                .map(|other| other.id.clone())
                .collect();
            if downstream_seeds.is_empty() {
                continue;
            }
            for cid in self.linked_clip_ids(&downstream_seeds) {
                if trim_ids.contains(&cid) {
                    continue;
                }
                let clip = self.clip(&cid)?;
                if self.is_track_locked(&clip.track_id) {
                    return None;
                }
                if let Some(&prev_delta) = downstream_shifts.get(&cid) {
                    if prev_delta != delta {
                        return None;
                    }
                } else {
                    downstream_shifts.insert(cid, delta);
                }
            }
        }

        for (cid, delta) in downstream_shifts {
            let mut moved = self.clip(&cid)?.clone();
            moved.start_us = moved.start_us.checked_sub(delta)?;
            if moved.start_us < 0 {
                return None;
            }
            proposed.insert(cid, moved);
        }

        // 5. Verify no collisions or negative positions across all tracks before mutating.
        if !self.fits(&proposed) {
            return None;
        }

        // 6. Commit all staged changes atomically.
        for clip in &mut self.clips {
            if let Some(updated) = proposed.remove(&clip.id) {
                *clip = updated;
            }
        }

        Some(if trim_head {
            primary_start_us
        } else {
            playhead_us
        })
    }

    /// Splits unlocked clips in `ids` at `t_us`, preserving `source_start_us` and `speed`,
    /// and assigning a fresh shared [`LinkId`] to right-hand halves of linked pairs.
    pub fn split_clips_at(&mut self, ids: &HashSet<ClipId>, t_us: Micros) -> Vec<ClipId> {
        let targets = self.unlocked_clip_ids(ids);
        if targets.is_empty() {
            return Vec::new();
        }
        let min_piece = (self.fps.frame_duration_us() / 2).max(1);
        let mut link_map: HashMap<LinkId, LinkId> = HashMap::new();
        let mut new_clips = Vec::new();
        let mut created_ids = Vec::new();

        for clip in &mut self.clips {
            if !targets.contains(&clip.id) {
                continue;
            }
            if t_us <= clip.start_us.saturating_add(min_piece)
                || t_us >= clip.end_us().saturating_sub(min_piece)
            {
                continue;
            }

            let split_local_us = t_us.saturating_sub(clip.start_us);
            let mut right = clip.clone();
            right.id = ClipId::new();
            right.fade_in_us = 0;
            right.transition_in = None;
            right.trim_head_unchecked(t_us);
            if let Some(ref kf) = clip.keyframes {
                let (left_kf, right_kf) = kf.split_at(split_local_us);
                clip.keyframes = (!left_kf.is_empty()).then_some(left_kf);
                right.keyframes = (!right_kf.is_empty()).then_some(right_kf);
            }
            if let Some(old_link) = clip.link_id.as_ref() {
                let new_link = link_map.entry(old_link.clone()).or_default().clone();
                right.link_id = Some(new_link);
            }

            clip.fade_out_us = 0;
            clip.trim_tail_unchecked(t_us);

            created_ids.push(right.id.clone());
            new_clips.push(right);
        }

        self.clips.extend(new_clips);
        created_ids
    }

    /// Removes unlocked clips in `ids` without shifting remaining clips.
    pub fn delete_clips(&mut self, ids: &HashSet<ClipId>) -> usize {
        let removable = self.unlocked_clip_ids(ids);
        if removable.is_empty() {
            return 0;
        }
        let before = self.clips.len();
        self.clips.retain(|c| !removable.contains(&c.id));
        before - self.clips.len()
    }

    /// Removes unlocked clips in `ids` and shifts later clips on each affected track left to close
    /// the deleted spans.
    pub fn ripple_delete_clips(&mut self, ids: &HashSet<ClipId>) -> usize {
        let removable = self.unlocked_clip_ids(ids);
        if removable.is_empty() {
            return 0;
        }
        let mut removed: Vec<Clip> = self
            .clips
            .iter()
            .filter(|c| removable.contains(&c.id))
            .cloned()
            .collect();
        removed.sort_by_key(|c| std::cmp::Reverse(c.start_us));
        let count = removed.len();
        self.clips.retain(|c| !removable.contains(&c.id));

        for r in removed {
            let r_end = r.end_us();
            let r_dur = r.duration_us;
            for c in &mut self.clips {
                if c.track_id == r.track_id && c.start_us >= r_end {
                    c.start_us = c.start_us.saturating_sub(r_dur).max(0);
                }
            }
        }
        count
    }

    /// Returns `true` when applying `changed` leaves no clip starting before `0` and no two clips
    /// overlapping on any track.
    fn fits(&self, changed: &HashMap<ClipId, Clip>) -> bool {
        if changed.values().any(|c| c.start_us < 0) {
            return false;
        }
        let mut by_track: HashMap<&TrackId, Vec<&Clip>> = HashMap::new();
        for c in &self.clips {
            let effective = changed.get(&c.id).unwrap_or(c);
            by_track
                .entry(&effective.track_id)
                .or_default()
                .push(effective);
        }
        for mut group in by_track.into_values() {
            group.sort_by_key(|c| c.start_us);
            for pair in group.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if (changed.contains_key(&a.id) || changed.contains_key(&b.id))
                    && a.end_us() > b.start_us
                {
                    return false;
                }
            }
        }
        true
    }

    /// Pulls clips on `track_id` at or after `from_us` (and their unlocked linked partners) left by
    /// up to `amount_us`, stopping before any collision with unmoved clips. Returns actual shift.
    pub fn pull_left(&mut self, track_id: &TrackId, from_us: Micros, amount_us: Micros) -> Micros {
        if self.is_track_locked(track_id) || amount_us <= 0 {
            return 0;
        }
        let seeds: HashSet<ClipId> = self
            .clips
            .iter()
            .filter(|c| &c.track_id == track_id && c.start_us >= from_us)
            .map(|c| c.id.clone())
            .collect();
        let movers = self.unlocked_clip_ids(&self.linked_clip_ids(&seeds));
        if movers.is_empty() {
            return 0;
        }

        let make_moved = |shift: Micros| -> HashMap<ClipId, Clip> {
            let mut out = HashMap::with_capacity(movers.len());
            for c in &self.clips {
                if movers.contains(&c.id) {
                    let mut m = c.clone();
                    m.start_us = m.start_us.saturating_sub(shift);
                    out.insert(c.id.clone(), m);
                }
            }
            out
        };

        let mut shift = amount_us;
        if !self.fits(&make_moved(shift)) {
            let mut ok: Micros = 0;
            let mut bad: Micros = shift;
            while bad - ok > 1 {
                let mid = ok + (bad - ok) / 2;
                if self.fits(&make_moved(mid)) {
                    ok = mid;
                } else {
                    bad = mid;
                }
            }
            let snapped = self.snap_frame_us(ok);
            shift = if snapped <= ok && self.fits(&make_moved(snapped)) {
                snapped
            } else {
                ok
            };
        }

        if shift <= 0 {
            return 0;
        }
        let applied = make_moved(shift);
        for c in &mut self.clips {
            if let Some(updated) = applied.get(&c.id) {
                *c = updated.clone();
            }
        }
        shift
    }

    /// Closes every gap between clips on `track_id` so they run back-to-back from the first clip,
    /// pulling linked clips along while respecting collisions and locked tracks.
    pub fn close_gaps(&mut self, track_id: &TrackId) -> bool {
        if self.is_track_locked(track_id) {
            return false;
        }
        let mut any_moved = false;
        for _ in 0..500 {
            let mut here: Vec<(Micros, Micros)> = self
                .clips
                .iter()
                .filter(|c| &c.track_id == track_id)
                .map(|c| (c.start_us, c.end_us()))
                .collect();
            here.sort_by_key(|&(start, _)| start);
            let gap = here.windows(2).find_map(|pair| {
                let prev_end = pair[0].1;
                let next_start = pair[1].0;
                (next_start > prev_end).then_some((next_start, next_start - prev_end))
            });
            let Some((next_start, shift)) = gap else {
                break;
            };
            let moved = self.pull_left(track_id, next_start, shift);
            if moved <= 0 {
                break;
            }
            any_moved = true;
        }
        any_moved
    }

    /// Breaks the link on a linked V+A clip pair (returning the audio clip's ID), or creates a new
    /// detached audio clip on a free audio track if `clip_id` is an unlinked video clip with audio.
    pub fn detach_audio(&mut self, clip_id: &ClipId) -> Option<ClipId> {
        let clip = self.clip(clip_id)?.clone();
        if self.is_track_locked(&clip.track_id) {
            return None;
        }

        if let Some(link) = clip.link_id.as_ref() {
            let linked_audio = self
                .clips
                .iter()
                .find(|c| c.link_id.as_ref() == Some(link) && c.kind == ClipKind::Audio)
                .map(|c| c.id.clone());
            let linked_partner_exists = self
                .clips
                .iter()
                .any(|c| c.id != clip.id && c.link_id.as_ref() == Some(link));

            if linked_partner_exists {
                for c in &mut self.clips {
                    if c.link_id.as_ref() == Some(link) {
                        c.link_id = None;
                    }
                }
                return linked_audio.or(Some(clip.id));
            }
        }

        // No linked audio partner: create one if this is a video clip whose asset has audio.
        if clip.kind != ClipKind::Video || clip.freeze_frame_us.is_some() {
            return None;
        }
        let asset_id = clip.asset_id.as_ref()?;
        let asset = self.asset(asset_id)?;
        if !asset.has_audio {
            return None;
        }

        let audio_track_id = self
            .free_track(TrackKind::Audio, clip.start_us, clip.duration_us)
            .unwrap_or_else(|| self.add_track(TrackKind::Audio));

        let mut audio_clip = Clip::new(
            audio_track_id,
            ClipKind::Audio,
            Some(asset_id.clone()),
            clip.start_us,
            clip.duration_us,
        );
        audio_clip.source_start_us = clip.source_start_us;
        audio_clip.speed = clip.speed;
        audio_clip.speed_ramp = clip.speed_ramp;
        audio_clip.reversed = clip.reversed;
        audio_clip.fade_in_us = clip.fade_in_us;
        audio_clip.fade_out_us = clip.fade_out_us;
        audio_clip.fade_in_curve = clip.fade_in_curve;
        audio_clip.fade_out_curve = clip.fade_out_curve;
        audio_clip.gain_db = clip.gain_db;
        audio_clip.link_id = None;
        let audio_id = audio_clip.id.clone();

        if let Some(video_mut) = self.clip_mut(clip_id) {
            video_mut.link_id = None;
        }
        self.clips.push(audio_clip);
        self.resolve_overlaps(&HashSet::from([audio_id.clone()]));
        Some(audio_id)
    }

    /// Duplicates unlocked clips immediately after their bounding span, preserving relative timing
    /// and internal link pairs under fresh [`LinkId`]s.
    pub fn duplicate_clips(&mut self, ids: &HashSet<ClipId>) -> Vec<ClipId> {
        let targets = self.unlocked_clip_ids(ids);
        if targets.is_empty() {
            return Vec::new();
        }
        let originals: Vec<Clip> = self
            .clips
            .iter()
            .filter(|c| targets.contains(&c.id))
            .cloned()
            .collect();
        let min_start = originals.iter().map(|c| c.start_us).min().unwrap_or(0);
        let max_end = originals.iter().map(Clip::end_us).max().unwrap_or(0);
        let span = max_end.saturating_sub(min_start).max(self.min_clip_duration_us());

        let mut link_map: HashMap<LinkId, LinkId> = HashMap::new();
        let mut created = Vec::with_capacity(originals.len());
        let mut created_set = HashSet::with_capacity(originals.len());

        for mut copy in originals {
            copy.id = ClipId::new();
            copy.start_us = copy.start_us.saturating_add(span);
            if let Some(old_link) = copy.link_id.as_ref() {
                let new_link = link_map.entry(old_link.clone()).or_default().clone();
                copy.link_id = Some(new_link);
            }
            created.push(copy.id.clone());
            created_set.insert(copy.id.clone());
            self.clips.push(copy);
        }

        self.resolve_overlaps(&created_set);
        created
    }

    /// Retimes unlocked clips in `ids` to `new_speed` (clamped to `[0.25, 4.0]`), keeping each
    /// clip's source span and pushing overlapped subsequent clips on the same track later.
    pub fn set_clips_speed(&mut self, ids: &HashSet<ClipId>, new_speed: f64) -> bool {
        let targets = self.unlocked_clip_ids(ids);
        if targets.is_empty() {
            return false;
        }
        let speed = if new_speed.is_finite() {
            new_speed.clamp(Clip::MIN_SPEED, Clip::MAX_SPEED)
        } else {
            return false;
        };
        let min_dur = self.min_clip_duration_us();
        let all_track_ids: Vec<TrackId> = self
            .video_tracks
            .iter()
            .chain(self.text_tracks.iter())
            .chain(self.audio_tracks.iter())
            .map(|t| t.id.clone())
            .collect();

        let mut changed = false;
        for tid in all_track_ids {
            let mut order: Vec<usize> = self
                .clips
                .iter()
                .enumerate()
                .filter(|(_, c)| c.track_id == tid)
                .map(|(idx, _)| idx)
                .collect();
            if !order.iter().any(|&i| {
                targets.contains(&self.clips[i].id)
                    && (self.clips[i].kind.uses_source() || self.clips[i].kind == ClipKind::Image)
            }) {
                continue;
            }
            order.sort_by_key(|&i| self.clips[i].start_us);

            let mut shift: Micros = 0;
            let mut prev_end: Micros = 0;
            for i in order {
                let is_target = targets.contains(&self.clips[i].id);
                if is_target && self.clips[i].kind.uses_source() {
                    let source_span = self.clips[i].source_span_us();
                    let old_dur = self.clips[i].duration_us;
                    self.clips[i].speed = speed;
                    let raw_dur = self.clips[i].timeline_span_for_source_us(source_span);
                    let new_dur = self.snap_frame_us(raw_dur).max(min_dur);
                    self.clips[i].duration_us = new_dur;
                    self.clips[i].clamp_fades();
                    self.clips[i].start_us =
                        self.clips[i].start_us.saturating_add(shift).max(0);
                    shift = shift.saturating_add(new_dur - old_dur);
                    changed = true;
                } else if is_target && self.clips[i].kind == ClipKind::Image {
                    let old_speed = self.clips[i].clamped_speed();
                    let old_dur = self.clips[i].duration_us;
                    let base_dur_us = (old_dur as f64) * old_speed;
                    self.clips[i].speed = speed;
                    let raw_dur = (base_dur_us / speed).round() as Micros;
                    let new_dur = self.snap_frame_us(raw_dur).max(min_dur);
                    self.clips[i].duration_us = new_dur;
                    self.clips[i].clamp_fades();
                    self.clips[i].start_us =
                        self.clips[i].start_us.saturating_add(shift).max(0);
                    shift = shift.saturating_add(new_dur - old_dur);
                    changed = true;
                } else if is_target || shift != 0 {
                    self.clips[i].start_us =
                        self.clips[i].start_us.saturating_add(shift).max(0);
                }
                if self.clips[i].start_us < prev_end {
                    self.clips[i].start_us = prev_end;
                }
                prev_end = self.clips[i].end_us();
            }
        }
        changed
    }

    /// Convenience wrapper around [`Project::set_clips_speed`] for a single clip.
    pub fn set_clip_speed(&mut self, clip_id: &ClipId, new_speed: f64) -> bool {
        self.set_clips_speed(&HashSet::from([clip_id.clone()]), new_speed)
    }

    /// Applies a relative group speed multiplier (`factor`, e.g. `2.0` = 2x faster, `0.5` = half speed)
    /// across an entire multi-clip selection (Video, Audio, Image, Solid, and Text), scaling each
    /// clip's speed, duration, and relative offset from the selection's earliest start so internal
    /// sync is preserved with zero gaps or overlaps, and rippling downstream clips on affected tracks.
    pub fn scale_clips_group_speed(&mut self, ids: &HashSet<ClipId>, factor: f64) -> bool {
        if !factor.is_finite() || factor <= 0.0 || (factor - 1.0).abs() < 1e-6 {
            return false;
        }
        let expanded = self.linked_clip_ids(ids);
        let targets = self.unlocked_clip_ids(&expanded);
        if targets.is_empty() {
            return false;
        }

        let origin_us = self
            .clips
            .iter()
            .filter(|c| targets.contains(&c.id))
            .map(|c| c.start_us)
            .min()
            .unwrap_or(0);
        let old_group_end_us = self
            .clips
            .iter()
            .filter(|c| targets.contains(&c.id))
            .map(|c| c.end_us())
            .max()
            .unwrap_or(origin_us);

        let min_dur = self.min_clip_duration_us();
        let mut affected_tracks: HashSet<TrackId> = HashSet::new();
        let mut new_group_end_us = origin_us;
        let mut changed = false;

        for idx in 0..self.clips.len() {
            if !targets.contains(&self.clips[idx].id) {
                continue;
            }
            let tid = self.clips[idx].track_id.clone();
            affected_tracks.insert(tid);
            let old_start = self.clips[idx].start_us;
            let rel_start = old_start.saturating_sub(origin_us);
            let scaled_rel = ((rel_start as f64) / factor).round() as Micros;
            let new_start = self.snap_frame_us(origin_us.saturating_add(scaled_rel)).max(0);

            let old_speed = self.clips[idx].clamped_speed();
            let old_dur = self.clips[idx].duration_us;
            let kind = self.clips[idx].kind;
            let (next_speed, raw_dur) = if kind.uses_source() {
                let source_span = self.clips[idx].source_span_us();
                let ns = (old_speed * factor).clamp(Clip::MIN_SPEED, Clip::MAX_SPEED);
                self.clips[idx].speed = ns;
                (ns, self.clips[idx].timeline_span_for_source_us(source_span))
            } else if kind == ClipKind::Image {
                let ns = (old_speed * factor).clamp(Clip::MIN_SPEED, Clip::MAX_SPEED);
                let eff_ratio = ns / old_speed.max(1e-6);
                self.clips[idx].speed = ns;
                (ns, ((old_dur as f64) / eff_ratio).round() as Micros)
            } else {
                (old_speed, ((old_dur as f64) / factor).round() as Micros)
            };
            let new_dur = self.snap_frame_us(raw_dur).max(min_dur);

            if new_start != old_start || new_dur != old_dur || (next_speed - old_speed).abs() > 1e-6
            {
                self.clips[idx].start_us = new_start;
                self.clips[idx].duration_us = new_dur;
                self.clips[idx].clamp_fades();
                changed = true;
            }
            new_group_end_us = new_group_end_us.max(self.clips[idx].end_us());
        }

        if !changed {
            return false;
        }

        // Ripple non-selected downstream clips on affected unlocked tracks and enforce non-overlap.
        let group_delta = new_group_end_us - old_group_end_us;
        for tid in affected_tracks {
            if self.is_track_locked(&tid) {
                continue;
            }
            let mut order: Vec<usize> = self
                .clips
                .iter()
                .enumerate()
                .filter(|(_, c)| c.track_id == tid)
                .map(|(idx, _)| idx)
                .collect();
            order.sort_by_key(|&i| self.clips[i].start_us);

            let mut prev_end: Micros = 0;
            for i in order {
                if !targets.contains(&self.clips[i].id) && self.clips[i].start_us >= old_group_end_us
                {
                    self.clips[i].start_us =
                        self.clips[i].start_us.saturating_add(group_delta).max(0);
                }
                if self.clips[i].start_us < prev_end {
                    self.clips[i].start_us = prev_end;
                }
                prev_end = self.clips[i].end_us();
            }
        }
        true
    }

    /// Returns a new [`Project`] cropped to `[start_us, end_us)` shifted to start at `0`.
    pub fn cropped_to_range(&self, start_us: Micros, end_us: Micros) -> Project {
        let lo = start_us.max(0);
        let hi = end_us.max(lo);
        let mut p = self.clone();

        if hi <= lo {
            p.clips.clear();
        } else {
            p.clips.retain_mut(|c| {
                if c.end_us() <= lo || c.start_us >= hi {
                    return false;
                }
                if c.start_us < lo {
                    c.fade_in_us = 0;
                    c.transition_in = None;
                    c.trim_head_unchecked(lo);
                }
                if c.end_us() > hi {
                    c.fade_out_us = 0;
                    c.trim_tail_unchecked(hi);
                }
                c.start_us = c.start_us.saturating_sub(lo).max(0);
                c.clamp_fades();
                c.duration_us > 0
            });
        }

        p.markers.retain(|m| m.time_us >= lo && m.time_us <= hi);
        for m in &mut p.markers {
            m.time_us = m.time_us.saturating_sub(lo).max(0);
        }
        p.in_point_us = None;
        p.out_point_us = None;
        p
    }

    /// Adds a named timeline marker at `time_us` (clamped `>= 0`).
    pub fn add_marker(
        &mut self,
        time_us: Micros,
        name: impl Into<String>,
        tint: MarkerTint,
    ) -> MarkerId {
        let marker = Marker {
            id: MarkerId::new(),
            time_us: time_us.max(0),
            name: name.into(),
            tint,
        };
        let id = marker.id.clone();
        self.markers.push(marker);
        self.markers.sort_by_key(|m| m.time_us);
        id
    }

    /// Removes a marker by ID.
    pub fn remove_marker(&mut self, marker_id: &MarkerId) -> bool {
        let before = self.markers.len();
        self.markers.retain(|m| &m.id != marker_id);
        self.markers.len() != before
    }

    // -------------------------------------------------------------------------
    // Timeline Evaluation (Video Layers & Audible Audio)
    // -------------------------------------------------------------------------

    /// Computes the clamped source media timestamp for `clip_id` at `timeline_us`.
    pub fn clip_source_time_us(&self, clip_id: &ClipId, timeline_us: Micros) -> Option<Micros> {
        let clip = self.clip(clip_id)?;
        Some(self.source_time_for_clip(clip, timeline_us))
    }

    fn source_time_for_clip(&self, clip: &Clip, timeline_us: Micros) -> Micros {
        if !clip.kind.uses_source() {
            return 0;
        }
        let raw = clip.source_time_at_us(timeline_us).max(0);
        if let Some(limit) = self.source_limit_us(clip)
            && limit > 0
        {
            return raw.min(limit);
        }
        raw
    }

    fn head_room_us(&self, clip: &Clip) -> Micros {
        if clip.kind.uses_source() {
            clip.timeline_span_for_source_us(clip.source_start_us).max(0)
        } else {
            Micros::MAX / 4
        }
    }

    fn tail_room_us(&self, clip: &Clip) -> Micros {
        if !clip.kind.uses_source() {
            return Micros::MAX / 4;
        }
        let Some(limit) = self.source_limit_us(clip) else {
            return Micros::MAX / 4;
        };
        let used_end = clip.source_start_us.saturating_add(clip.source_span_us());
        let rem_source = limit.saturating_sub(used_end).max(0);
        clip.timeline_span_for_source_us(rem_source).max(0)
    }

    /// Resolves the active Cross-Dissolve window between touching visual clips `outgoing` and
    /// `incoming` on the same track.
    pub fn transition_span(&self, outgoing: &Clip, incoming: &Clip) -> Option<TransitionSpan> {
        let transition = incoming.transition_in?;
        if outgoing.kind == ClipKind::Audio || incoming.kind == ClipKind::Audio {
            return None;
        }
        if outgoing.track_id != incoming.track_id || outgoing.id == incoming.id {
            return None;
        }
        let tol = (self.fps.frame_duration_us() / 2).max(1);
        if (outgoing.end_us() - incoming.start_us).abs() > tol {
            return None;
        }

        let _ = transition.kind;
        let min_span = self.fps.frame_duration_us().max(1);
        let want = transition
            .duration_us
            .min(outgoing.duration_us)
            .min(incoming.duration_us);
        if want < min_span {
            return None;
        }
        let cut = incoming.start_us;
        let tail = self.tail_room_us(outgoing);
        let head = self.head_room_us(incoming);

        if tail >= want {
            Some(TransitionSpan {
                start_us: cut,
                end_us: cut.saturating_add(want),
                from_head: false,
            })
        } else if head >= want {
            Some(TransitionSpan {
                start_us: cut.saturating_sub(want).max(0),
                end_us: cut,
                from_head: true,
            })
        } else if head > tail && head >= min_span {
            Some(TransitionSpan {
                start_us: cut.saturating_sub(head).max(0),
                end_us: cut,
                from_head: true,
            })
        } else {
            // Extend outgoing across `[cut, cut + want)` (holding tail frame if source ends)
            // so full-length clips back-to-back still cross-dissolve cleanly.
            Some(TransitionSpan {
                start_us: cut,
                end_us: cut.saturating_add(want),
                from_head: false,
            })
        }
    }

    /// Evaluates active visual layers at `t_us` in bottom-to-top (`V1..Vn`, then `T1..Tn`) draw
    /// order, skipping hidden tracks, applying `FadeCurve` envelopes, and expanding Cross-Dissolve
    /// overlaps so the outgoing clip remains visible underneath while the incoming clip fades
    /// `0 -> 1` on top.
    pub fn active_video_layers_at(&self, t_us: Micros) -> Vec<ActiveVideoLayer> {
        let mut layers = Vec::new();
        for (track_index, track) in self
            .video_tracks
            .iter()
            .chain(self.text_tracks.iter())
            .enumerate()
        {
            if track.hidden {
                continue;
            }
            let mut track_clips: Vec<&Clip> = self
                .clips
                .iter()
                .filter(|c| c.track_id == track.id && c.kind != ClipKind::Audio)
                .collect();
            track_clips.sort_by_key(|c| c.start_us);

            // Precompute transition spans between consecutive touching clips on this track.
            let mut incoming_spans: Vec<Option<TransitionSpan>> = vec![None; track_clips.len()];
            let mut outgoing_spans: Vec<Option<TransitionSpan>> = vec![None; track_clips.len()];
            for i in 1..track_clips.len() {
                if let Some(span) = self.transition_span(track_clips[i - 1], track_clips[i]) {
                    outgoing_spans[i - 1] = Some(span);
                    incoming_spans[i] = Some(span);
                }
            }

            for (i, clip) in track_clips.iter().enumerate() {
                let mut draw_start = clip.start_us;
                let mut draw_end = clip.end_us();

                if let Some(span) = incoming_spans[i]
                    && span.from_head
                {
                    draw_start = draw_start.min(span.start_us);
                }
                if let Some(span) = outgoing_spans[i]
                    && !span.from_head
                {
                    draw_end = draw_end.max(span.end_us);
                }

                if t_us < draw_start || t_us >= draw_end {
                    continue;
                }

                let clamped_t = t_us.clamp(clip.start_us, clip.end_us());
                let mut opacity = clip.fade_gain_at(clamped_t);
                if let Some(ref kf) = clip.keyframes
                    && let Some(kf_op) = kf.opacity.evaluate(clamped_t.saturating_sub(clip.start_us))
                {
                    opacity *= kf_op.clamp(0.0, 1.0);
                }

                let mut active_transition = None;
                if let Some(span) = incoming_spans[i]
                    && t_us >= span.start_us
                    && t_us < span.end_us
                {
                    let dur = span.end_us.saturating_sub(span.start_us).max(1);
                    let progress =
                        ((t_us.saturating_sub(span.start_us)) as f64 / (dur as f64)) as f32;
                    let p = progress.clamp(0.0, 1.0);
                    let kind = clip
                        .transition_in
                        .map(|tr| tr.kind)
                        .unwrap_or(TransitionKind::CrossDissolve);
                    opacity *= p;
                    active_transition = Some((kind, p));
                }

                layers.push(ActiveVideoLayer {
                    clip_id: clip.id.clone(),
                    track_index,
                    source_time_us: self.source_time_for_clip(clip, t_us),
                    opacity: opacity.clamp(0.0, 1.0),
                    kind: clip.kind,
                    active_transition,
                });
            }
        }
        layers
    }

    /// Returns all audible audio clips with effective linear gain combining track and clip dB.
    pub fn audible_audio_clips(&self) -> Vec<ActiveAudioClip> {
        let mut out = Vec::new();
        for track in &self.audio_tracks {
            if !self.is_track_audible(&track.id) {
                continue;
            }
            let mut track_clips: Vec<&Clip> = self
                .clips
                .iter()
                .filter(|c| c.track_id == track.id && c.kind == ClipKind::Audio)
                .collect();
            track_clips.sort_by_key(|c| c.start_us);

            for clip in track_clips {
                if clip.freeze_frame_us.is_some() {
                    continue;
                }
                let Some(asset_id) = clip.asset_id.as_ref() else {
                    continue;
                };
                let gain_linear = if track.gain_db <= -59.5 || clip.gain_db <= -59.5 {
                    0.0
                } else {
                    db_to_linear(track.gain_db + clip.gain_db)
                };
                out.push(ActiveAudioClip {
                    clip_id: clip.id.clone(),
                    track_id: track.id.clone(),
                    asset_id: asset_id.clone(),
                    start_us: clip.start_us,
                    duration_us: clip.duration_us,
                    source_start_us: clip.source_start_us,
                    speed: clip.clamped_speed(),
                    preserve_pitch: clip.preserve_pitch,
                    gain_linear,
                    fade_in_us: clip.fade_in_us,
                    fade_out_us: clip.fade_out_us,
                    fade_in_curve: clip.fade_in_curve,
                    fade_out_curve: clip.fade_out_curve,
                    speed_ramp: clip.speed_ramp,
                    reversed: clip.reversed,
                    audio_enhance: clip.audio_enhance,
                });
            }
        }
        out
    }

    /// Stores or replaces the word-level [`crate::Transcript`] for `asset_id`.
    pub fn set_asset_transcript(&mut self, asset_id: AssetId, transcript: crate::Transcript) {
        self.asset_transcripts.insert(asset_id, transcript);
    }

    /// Enables the sequence caption track, optionally updating its style, and marks all clips
    /// whose asset currently has a non-empty transcript as captioned (or all video/audio clips if
    /// none have transcripts yet so future transcripts appear automatically).
    pub fn enable_captions(&mut self, style: Option<crate::CaptionStyle>) {
        let track = self.captions.get_or_insert_with(crate::CaptionTrack::default);
        track.hidden = false;
        if let Some(s) = style {
            track.style = s.clamped();
        }
        let any_has_transcript = self.clips.iter().any(|c| {
            c.asset_id
                .as_ref()
                .and_then(|id| self.asset_transcripts.get(id))
                .is_some_and(|t| !t.is_empty())
        });
        let linked_video_links: HashSet<_> = self
            .clips
            .iter()
            .filter(|c| c.kind == ClipKind::Video)
            .filter_map(|c| c.link_id.clone())
            .collect();
        for clip in &mut self.clips {
            if !matches!(clip.kind, ClipKind::Video | ClipKind::Audio) {
                continue;
            }
            // Avoid duplicate captions on audio clips that are linked to a video clip.
            if clip.kind == ClipKind::Audio
                && clip
                    .link_id
                    .as_ref()
                    .is_some_and(|lid| linked_video_links.contains(lid))
            {
                clip.captioned = false;
                continue;
            }
            let has_tr = clip
                .asset_id
                .as_ref()
                .and_then(|id| self.asset_transcripts.get(id))
                .is_some_and(|t| !t.is_empty());
            if has_tr || !any_has_transcript {
                clip.captioned = true;
            }
        }
    }

    /// Disables the sequence caption track (clears track & clip captioned flags).
    pub fn disable_captions(&mut self) {
        self.captions = None;
        for clip in &mut self.clips {
            clip.captioned = false;
        }
    }

    /// Adds or replaces a per-asset word [`crate::CaptionFix`] keyed by `source_start_us`.
    pub fn set_caption_fix(&mut self, asset_id: AssetId, fix: crate::CaptionFix) {
        let fixes = self.caption_fixes.entry(asset_id).or_default();
        if let Some(existing) = fixes
            .iter_mut()
            .find(|f| f.source_start_us == fix.source_start_us)
        {
            *existing = fix;
        } else {
            fixes.push(fix);
            fixes.sort_by_key(|f| f.source_start_us);
        }
    }

    /// Derives all visible timeline [`crate::CaptionBlock`]s.
    pub fn derive_caption_blocks(&self) -> Vec<crate::CaptionBlock> {
        crate::derive_caption_blocks(self)
    }

    /// Evaluates the active [`crate::ActiveCaption`] at `timeline_t_us`.
    pub fn active_caption_at(&self, timeline_t_us: Micros) -> Option<crate::ActiveCaption> {
        crate::active_caption_at(self, timeline_t_us)
    }

    /// Toggles `reversed` playback on `clip_id` (and any linked partner clip).
    pub fn reverse_clip(&mut self, clip_id: &ClipId) -> bool {
        let Some(target) = self.clip(clip_id).cloned() else {
            return false;
        };
        if self.is_track_locked(&target.track_id) || !target.kind.uses_source() {
            return false;
        }
        let ids = self.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let unlocked = self.unlocked_clip_ids(&ids);
        let new_state = !target.reversed;
        let mut changed = false;
        for c in &mut self.clips {
            if unlocked.contains(&c.id) && c.kind.uses_source() {
                c.reversed = new_state;
                changed = true;
            }
        }
        changed
    }

    /// Applies or clears a source-time [`crate::SpeedRamp`] (and optional base `mid_speed`) on
    /// `clip_id` and its linked partner, recalculating timeline duration to preserve source footage.
    pub fn set_clip_speed_ramp(
        &mut self,
        clip_id: &ClipId,
        ramp: Option<crate::SpeedRamp>,
        mid_speed: Option<f64>,
    ) -> bool {
        let Some(target) = self.clip(clip_id).cloned() else {
            return false;
        };
        if self.is_track_locked(&target.track_id) || !target.kind.uses_source() {
            return false;
        }
        let linked = self.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let ids = self.unlocked_clip_ids(&linked);
        let min_dur = self.min_clip_duration_us();
        let mut changed = false;
        for c in &mut self.clips {
            if !ids.contains(&c.id) || !c.kind.uses_source() {
                continue;
            }
            let src_span = c.source_span_us().max(min_dur);
            if let Some(ms) = mid_speed
                && ms.is_finite()
            {
                c.speed = ms.clamp(Clip::MIN_SPEED, Clip::MAX_SPEED);
            }
            c.speed_ramp = ramp;
            let new_dur = c.timeline_span_for_source_us(src_span).max(min_dur);
            c.duration_us = new_dur;
            c.clamp_fades();
            changed = true;
        }
        if changed {
            self.resolve_overlaps(&ids);
        }
        changed
    }

    /// Applies a smooth speed ramp strictly to the timeline window `[range_in_us, range_out_us]`
    /// overlapping `clip_id`: outside the window plays at `around_speed` (typically `1.0x`), while
    /// inside smoothly eases over `ease_s` into `segment_speed` (e.g. `0.5x` slow-mo or `3.0x` fast).
    pub fn apply_speed_ramp_to_timeline_range(
        &mut self,
        clip_id: &ClipId,
        range_in_us: Micros,
        range_out_us: Micros,
        segment_speed: f64,
        around_speed: f64,
        ease_s: f64,
    ) -> bool {
        let Some(clip) = self.clip(clip_id).cloned() else {
            return false;
        };
        if !clip.kind.uses_source() || self.is_track_locked(&clip.track_id) {
            return false;
        }
        let clip_start = clip.start_us;
        let clip_end = clip.end_us();
        let ov_start = range_in_us.max(clip_start);
        let ov_end = range_out_us.min(clip_end);
        if ov_end <= ov_start + 50_000 {
            return false;
        }
        let src_start_s = (clip.source_start_us as f64) / (MICROS_PER_SEC as f64);
        let src_end_s = ((clip.source_start_us + clip.source_span_us()) as f64) / (MICROS_PER_SEC as f64);
        let seg_start_s = (clip.source_time_at_us(ov_start) as f64) / (MICROS_PER_SEC as f64);
        let seg_end_s = (clip.source_time_at_us(ov_end) as f64) / (MICROS_PER_SEC as f64);
        let (a, b) = if seg_start_s <= seg_end_s {
            (seg_start_s, seg_end_s)
        } else {
            (seg_end_s, seg_start_s)
        };
        let ramp = crate::SpeedRamp::segment_window(
            src_start_s,
            src_end_s,
            a,
            b,
            around_speed,
            around_speed,
            ease_s,
        );
        self.set_clip_speed_ramp(clip_id, Some(ramp), Some(segment_speed))
    }

    /// Inserts a frozen-frame hold clip of `hold_duration_us` at timeline timestamp `at_us` inside
    /// `clip_id`, shifting the trailing half and subsequent clips on the same track right cleanly.
    pub fn insert_freeze_frame(
        &mut self,
        clip_id: &ClipId,
        at_us: Micros,
        hold_duration_us: Micros,
    ) -> Option<ClipId> {
        let hold = hold_duration_us.max(self.min_clip_duration_us());
        let orig = self.clip(clip_id)?.clone();
        if orig.kind != ClipKind::Video || self.is_track_locked(&orig.track_id) {
            return None;
        }
        let clamped_at = at_us.clamp(orig.start_us, orig.end_us());
        let frozen_src_us = orig.source_time_at_us(clamped_at);

        // Split clip if freezing strictly inside it; otherwise insert at the boundary.
        let min_piece = (self.fps.frame_duration_us() / 2).max(1);
        let split_created = if clamped_at > orig.start_us + min_piece
            && clamped_at < orig.end_us() - min_piece
        {
            self.split_clips_at(&HashSet::from([clip_id.clone()]), clamped_at)
        } else {
            Vec::new()
        };

        // Shift clips starting at/after `clamped_at` on the video track (and linked audio clips).
        let mut shifted_links: HashSet<LinkId> = HashSet::new();
        for c in &mut self.clips {
            let is_after_on_track = c.track_id == orig.track_id
                && (c.start_us >= clamped_at - 1 || split_created.contains(&c.id));
            if is_after_on_track {
                c.start_us = c.start_us.saturating_add(hold);
                if let Some(lid) = c.link_id.clone() {
                    shifted_links.insert(lid);
                }
            }
        }
        let locked_tracks: HashSet<TrackId> = self
            .video_tracks
            .iter()
            .chain(self.text_tracks.iter())
            .chain(self.audio_tracks.iter())
            .filter(|t| t.locked)
            .map(|t| t.id.clone())
            .collect();
        for c in &mut self.clips {
            if c.track_id != orig.track_id
                && !locked_tracks.contains(&c.track_id)
                && let Some(ref lid) = c.link_id
                && shifted_links.contains(lid)
            {
                c.start_us = c.start_us.saturating_add(hold);
            }
        }

        let mut freeze = orig.clone();
        freeze.id = ClipId::new();
        freeze.start_us = clamped_at;
        freeze.duration_us = hold;
        freeze.source_start_us = frozen_src_us;
        freeze.freeze_frame_us = Some(frozen_src_us);
        freeze.speed = 1.0;
        freeze.speed_ramp = None;
        freeze.reversed = false;
        freeze.link_id = None;
        freeze.fade_in_us = 0;
        freeze.fade_out_us = 0;
        freeze.transition_in = None;
        let freeze_id = freeze.id.clone();
        self.clips.push(freeze);
        Some(freeze_id)
    }

    // -------------------------------------------------------------------------
    // Phase 6: Media Folders, Track Controls, Title/Solid Styling & Markers
    // -------------------------------------------------------------------------

    /// Creates a new Media Library folder with `name` (or returns existing folder ID if identical
    /// case-insensitive name already exists).
    pub fn create_media_folder(&mut self, name: impl Into<String>) -> FolderId {
        let trimmed = name.into().trim().to_string();
        let final_name = if trimmed.is_empty() {
            format!("Folder {}", self.media_folders.len() + 1)
        } else {
            trimmed
        };
        if let Some(existing) = self
            .media_folders
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(&final_name))
        {
            return existing.id.clone();
        }
        let id = FolderId::new();
        self.media_folders.push(MediaFolder {
            id: id.clone(),
            name: final_name,
            asset_ids: Vec::new(),
        });
        id
    }

    /// Renames a Media Library folder.
    pub fn rename_media_folder(&mut self, folder_id: &FolderId, name: impl Into<String>) -> bool {
        let trimmed = name.into().trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(folder) = self.media_folders.iter_mut().find(|f| &f.id == folder_id) {
            folder.name = trimmed;
            true
        } else {
            false
        }
    }

    /// Removes a Media Library folder (assets remain in the library, unassigned to any folder).
    pub fn delete_media_folder(&mut self, folder_id: &FolderId) -> bool {
        let before = self.media_folders.len();
        self.media_folders.retain(|f| &f.id != folder_id);
        self.media_folders.len() != before
    }

    /// Assigns `asset_id` to `folder_id` (or removes it from all folders when `folder_id` is `None`).
    pub fn assign_asset_to_folder(
        &mut self,
        asset_id: &AssetId,
        folder_id: Option<&FolderId>,
    ) -> bool {
        if self.asset(asset_id).is_none() {
            return false;
        }
        for folder in &mut self.media_folders {
            folder.asset_ids.retain(|id| id != asset_id);
        }
        if let Some(fid) = folder_id {
            if let Some(target) = self.media_folders.iter_mut().find(|f| &f.id == fid) {
                target.asset_ids.push(asset_id.clone());
                return true;
            }
            return false;
        }
        true
    }

    /// Returns the Media Library folder currently containing `asset_id`, if any.
    pub fn asset_folder(&self, asset_id: &AssetId) -> Option<&MediaFolder> {
        self.media_folders
            .iter()
            .find(|f| f.asset_ids.iter().any(|id| id == asset_id))
    }

    /// Deletes timeline markers by explicit IDs, inclusive `[start_us, end_us]` range, or all markers
    /// if both filters are `None`. Returns how many markers were removed.
    pub fn delete_markers(
        &mut self,
        ids: Option<&HashSet<MarkerId>>,
        range_us: Option<(Micros, Micros)>,
    ) -> usize {
        let before = self.markers.len();
        self.markers.retain(|m| {
            let match_id = ids.is_some_and(|set| set.contains(&m.id));
            let match_range =
                range_us.is_some_and(|(lo, hi)| m.time_us >= lo.min(hi) && m.time_us <= lo.max(hi));
            if ids.is_none() && range_us.is_none() {
                false
            } else {
                !(match_id || match_range)
            }
        });
        before.saturating_sub(self.markers.len())
    }

    /// Updates a solid-color clip's fill color.
    pub fn set_solid_color(&mut self, clip_id: &ClipId, color: Rgba) -> bool {
        let Some(clip) = self.clip(clip_id) else {
            return false;
        };
        if clip.kind != ClipKind::Solid || self.is_track_locked(&clip.track_id) {
            return false;
        }
        if let Some(clip_mut) = self.clip_mut(clip_id) {
            clip_mut.color = Rgba::new(
                color.r.clamp(0.0, 1.0),
                color.g.clamp(0.0, 1.0),
                color.b.clamp(0.0, 1.0),
                color.a.clamp(0.0, 1.0),
            );
            true
        } else {
            false
        }
    }

    /// Updates typography/layout properties of a text title clip.
    #[allow(clippy::too_many_arguments)]
    pub fn set_title_style(
        &mut self,
        clip_id: &ClipId,
        text: Option<String>,
        font_name: Option<String>,
        bold: Option<bool>,
        size: Option<f32>,
        color: Option<Rgba>,
        x: Option<f32>,
        y: Option<f32>,
    ) -> bool {
        let Some(clip) = self.clip(clip_id) else {
            return false;
        };
        if clip.kind != ClipKind::Text || self.is_track_locked(&clip.track_id) {
            return false;
        }
        let Some(clip_mut) = self.clip_mut(clip_id) else {
            return false;
        };
        let style = &mut clip_mut.text;
        if let Some(t) = text {
            style.text = t;
        }
        if let Some(f) = font_name {
            style.font_name = f;
        }
        if let Some(b) = bold {
            style.bold = b;
        }
        if let Some(s) = size
            && s.is_finite()
        {
            style.size = s.clamp(12.0, 400.0);
        }
        if let Some(c) = color {
            style.color = Rgba::new(
                c.r.clamp(0.0, 1.0),
                c.g.clamp(0.0, 1.0),
                c.b.clamp(0.0, 1.0),
                c.a.clamp(0.0, 1.0),
            );
        }
        if let Some(px) = x
            && px.is_finite()
        {
            style.x = px.clamp(0.0, 1.0);
        }
        if let Some(py) = y
            && py.is_finite()
        {
            style.y = py.clamp(0.0, 1.0);
        }
        true
    }

    /// Updates track flags (`hidden`, `muted`, `solo`, `locked`, `gain_db`) on a video or audio track.
    pub fn set_track_flags(
        &mut self,
        track_id: &TrackId,
        hidden: Option<bool>,
        muted: Option<bool>,
        solo: Option<bool>,
        locked: Option<bool>,
        gain_db: Option<f32>,
    ) -> bool {
        let Some(track) = self.track_mut(track_id) else {
            return false;
        };
        if let Some(v) = hidden {
            track.hidden = v;
        }
        if let Some(v) = muted {
            track.muted = v;
        }
        if let Some(v) = solo {
            track.solo = v;
        }
        if let Some(v) = locked {
            track.locked = v;
        }
        if let Some(g) = gain_db
            && g.is_finite()
        {
            track.gain_db = g.clamp(-60.0, 18.0);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::FrameRate;

    fn make_video_asset(name: &str, duration_us: Micros, has_audio: bool) -> MediaAsset {
        MediaAsset {
            id: AssetId::new(),
            path: format!("/tmp/{name}"),
            relative_path: None,
            name: name.to_string(),
            kind: MediaKind::Video,
            duration_us,
            width: 1920,
            height: 1080,
            fps: FrameRate { num: 30, den: 1 },
            has_audio,
        }
    }

    #[test]
    fn ripple_trim_head_trims_clip_and_shifts_following_clips_and_linked_audio() {
        let mut p = Project::new("RippleTrimHead");
        let a1 = p.add_asset(make_video_asset("clip1.mp4", 10 * MICROS_PER_SEC, true));
        let a2 = p.add_asset(make_video_asset("clip2.mp4", 5 * MICROS_PER_SEC, true));

        let c1_ids = p.append_asset(&a1);
        let c1_video = c1_ids[0].clone();
        let c1_audio = c1_ids[1].clone();

        let c2_ids = p.append_asset(&a2);
        let c2_video = c2_ids[0].clone();
        let c2_audio = c2_ids[1].clone();

        // Confirm initial layout: [0..10s] and [10s..15s]
        assert_eq!(p.clip(&c1_video).unwrap().start_us, 0);
        assert_eq!(p.clip(&c1_video).unwrap().duration_us, 10 * MICROS_PER_SEC);
        assert_eq!(p.clip(&c2_video).unwrap().start_us, 10 * MICROS_PER_SEC);
        assert_eq!(p.clip(&c2_audio).unwrap().start_us, 10 * MICROS_PER_SEC);

        let selected = HashSet::from([c1_video.clone()]);
        let new_playhead = p.ripple_trim_to_playhead(3 * MICROS_PER_SEC, &selected, true);
        assert_eq!(new_playhead, Some(0));

        let v1 = p.clip(&c1_video).unwrap();
        assert_eq!(v1.start_us, 0);
        assert_eq!(v1.duration_us, 7 * MICROS_PER_SEC);
        assert_eq!(v1.source_start_us, 3 * MICROS_PER_SEC);

        let aud1 = p.clip(&c1_audio).unwrap();
        assert_eq!(aud1.start_us, 0);
        assert_eq!(aud1.duration_us, 7 * MICROS_PER_SEC);
        assert_eq!(aud1.source_start_us, 3 * MICROS_PER_SEC);

        let v2 = p.clip(&c2_video).unwrap();
        assert_eq!(v2.start_us, 7 * MICROS_PER_SEC);
        assert_eq!(v2.end_us(), 12 * MICROS_PER_SEC);

        let aud2 = p.clip(&c2_audio).unwrap();
        assert_eq!(aud2.start_us, 7 * MICROS_PER_SEC);
        assert_eq!(aud2.end_us(), 12 * MICROS_PER_SEC);
    }

    #[test]
    fn ripple_trim_tail_trims_clip_and_pulls_following_clips_left() {
        let mut p = Project::new("RippleTrimTail");
        let a1 = p.add_asset(make_video_asset("clip1.mp4", 10 * MICROS_PER_SEC, true));
        let a2 = p.add_asset(make_video_asset("clip2.mp4", 5 * MICROS_PER_SEC, true));

        let c1_ids = p.append_asset(&a1);
        let c1_video = c1_ids[0].clone();
        let c1_audio = c1_ids[1].clone();

        let c2_ids = p.append_asset(&a2);
        let c2_video = c2_ids[0].clone();
        let c2_audio = c2_ids[1].clone();

        // Empty selection should fall back to topmost unlocked video clip straddling playhead.
        let empty = HashSet::new();
        let new_playhead = p.ripple_trim_to_playhead(6 * MICROS_PER_SEC, &empty, false);
        assert_eq!(new_playhead, Some(6 * MICROS_PER_SEC));

        let v1 = p.clip(&c1_video).unwrap();
        assert_eq!(v1.start_us, 0);
        assert_eq!(v1.duration_us, 6 * MICROS_PER_SEC);
        assert_eq!(v1.source_start_us, 0);

        let aud1 = p.clip(&c1_audio).unwrap();
        assert_eq!(aud1.start_us, 0);
        assert_eq!(aud1.duration_us, 6 * MICROS_PER_SEC);

        let v2 = p.clip(&c2_video).unwrap();
        assert_eq!(v2.start_us, 6 * MICROS_PER_SEC);
        assert_eq!(v2.end_us(), 11 * MICROS_PER_SEC);

        let aud2 = p.clip(&c2_audio).unwrap();
        assert_eq!(aud2.start_us, 6 * MICROS_PER_SEC);
        assert_eq!(aud2.end_us(), 11 * MICROS_PER_SEC);
    }

    #[test]
    fn ripple_trim_rejects_locked_track_outside_playhead_and_tiny_remainder() {
        let mut p = Project::new("RippleTrimGuards");
        let a1 = p.add_asset(make_video_asset("clip1.mp4", 10 * MICROS_PER_SEC, true));
        let c1_ids = p.append_asset(&a1);
        let c1_video = c1_ids[0].clone();
        let c1_audio_track = p.clip(&c1_ids[1]).unwrap().track_id.clone();
        let c1_video_track = p.clip(&c1_video).unwrap().track_id.clone();
        let selected = HashSet::from([c1_video.clone()]);

        let snapshot = p.clone();

        // 1. Playhead at or outside boundaries -> None, no mutation.
        assert_eq!(p.ripple_trim_to_playhead(0, &selected, true), None);
        assert_eq!(p.ripple_trim_to_playhead(10 * MICROS_PER_SEC, &selected, false), None);
        assert_eq!(p.ripple_trim_to_playhead(12 * MICROS_PER_SEC, &selected, true), None);
        assert_eq!(p, snapshot);

        // 2. Remainder smaller than min_clip_duration_us -> None, no mutation.
        let min_dur = p.min_clip_duration_us();
        assert_eq!(
            p.ripple_trim_to_playhead(10 * MICROS_PER_SEC - (min_dur - 1), &selected, true),
            None
        );
        assert_eq!(
            p.ripple_trim_to_playhead(min_dur - 1, &selected, false),
            None
        );
        assert_eq!(p, snapshot);

        // 3. Locked linked audio track -> rejects cleanly without mutating video or audio.
        p.track_mut(&c1_audio_track).unwrap().locked = true;
        let locked_audio_snap = p.clone();
        assert_eq!(p.ripple_trim_to_playhead(4 * MICROS_PER_SEC, &selected, true), None);
        assert_eq!(p.ripple_trim_to_playhead(4 * MICROS_PER_SEC, &HashSet::new(), false), None);
        assert_eq!(p, locked_audio_snap);

        // 4. Locked video track -> rejects cleanly without mutation.
        p.track_mut(&c1_audio_track).unwrap().locked = false;
        p.track_mut(&c1_video_track).unwrap().locked = true;
        let locked_video_snap = p.clone();
        assert_eq!(p.ripple_trim_to_playhead(4 * MICROS_PER_SEC, &selected, true), None);
        assert_eq!(p, locked_video_snap);
    }

    #[test]
    fn ripple_trim_scales_source_start_by_speed_and_handles_non_source_clips() {
        let mut p = Project::new("RippleTrimSpeedAndText");
        let a1 = p.add_asset(make_video_asset("fast.mp4", 20 * MICROS_PER_SEC, false));
        let v1_track = p.video_tracks[0].id.clone();

        // Clip 0 at [0..2s], Clip 1 at [2s..12s] at 2.0x speed, Clip 2 at [12s..16s]
        let c0 = p
            .insert_solid_clip(Rgba::BLACK, Some(&v1_track), 0, 2 * MICROS_PER_SEC)
            .expect("solid");
        let c1 = p.insert_asset_at(&a1, Some(&v1_track), 2 * MICROS_PER_SEC)[0].clone();
        {
            let clip1 = p.clip_mut(&c1).unwrap();
            clip1.duration_us = 10 * MICROS_PER_SEC;
            clip1.source_start_us = MICROS_PER_SEC;
            clip1.speed = 2.0;
        }
        let c2 = p
            .insert_solid_clip(Rgba::WHITE, Some(&v1_track), 12 * MICROS_PER_SEC, 4 * MICROS_PER_SEC)
            .expect("solid 2");

        // Head trim at 5s (delta = 3s) on Clip 1 -> source_start advances by 3s * 2.0 = 6s (to 7s),
        // Clip 0 stays at [0..2s], Clip 1 becomes [2s..9s], Clip 2 shifts to [9s..13s].
        let new_ph = p.ripple_trim_to_playhead(5 * MICROS_PER_SEC, &HashSet::from([c1.clone()]), true);
        assert_eq!(new_ph, Some(2 * MICROS_PER_SEC));
        assert_eq!(p.clip(&c0).unwrap().start_us, 0);
        assert_eq!(p.clip(&c0).unwrap().duration_us, 2 * MICROS_PER_SEC);
        assert_eq!(p.clip(&c1).unwrap().start_us, 2 * MICROS_PER_SEC);
        assert_eq!(p.clip(&c1).unwrap().duration_us, 7 * MICROS_PER_SEC);
        assert_eq!(p.clip(&c1).unwrap().source_start_us, 7 * MICROS_PER_SEC);
        assert_eq!(p.clip(&c2).unwrap().start_us, 9 * MICROS_PER_SEC);

        // Text clip (non-source): head trim shrinks duration without mutating source_start_us.
        let t1 = p
            .insert_text_clip("Title", None, 0, 6 * MICROS_PER_SEC)
            .expect("text");
        let t_ph = p.ripple_trim_to_playhead(2 * MICROS_PER_SEC, &HashSet::from([t1.clone()]), true);
        assert_eq!(t_ph, Some(0));
        let text_clip = p.clip(&t1).unwrap();
        assert_eq!(text_clip.start_us, 0);
        assert_eq!(text_clip.duration_us, 4 * MICROS_PER_SEC);
        assert_eq!(text_clip.source_start_us, 0);
    }

    #[test]
    fn ripple_trim_selection_fallback_stays_on_selected_tracks_and_spares_unrelated_bgm() {
        let mut p = Project::new("RippleTrimSelectionScope");
        let v1_track = p.video_tracks[0].id.clone();
        let a1_track = p.audio_tracks[0].id.clone();

        // V1: [0..4s], A1: unselected BGM [0..20s]
        let v_clip = p
            .insert_solid_clip(Rgba::BLACK, Some(&v1_track), 0, 4 * MICROS_PER_SEC)
            .expect("v1 clip");
        let bgm_asset = p.add_asset(MediaAsset {
            id: AssetId::new(),
            path: "/tmp/bgm.mp3".to_string(),
            relative_path: None,
            name: "bgm.mp3".to_string(),
            kind: MediaKind::Audio,
            duration_us: 20 * MICROS_PER_SEC,
            width: 0,
            height: 0,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: true,
        });
        let bgm_clip = p.insert_asset_at(&bgm_asset, Some(&a1_track), 0)[0].clone();

        let selected = HashSet::from([v_clip.clone()]);
        let snapshot = p.clone();

        // Playhead at 8s (past V1, over A1 BGM): Q and W must return None and leave A1 untouched.
        assert_eq!(
            p.ripple_trim_to_playhead(8 * MICROS_PER_SEC, &selected, true),
            None
        );
        assert_eq!(
            p.ripple_trim_to_playhead(8 * MICROS_PER_SEC, &selected, false),
            None
        );
        assert_eq!(p, snapshot);
        assert_eq!(p.clip(&bgm_clip).unwrap().start_us, 0);
        assert_eq!(p.clip(&bgm_clip).unwrap().duration_us, 20 * MICROS_PER_SEC);

        // Another clip on the SAME selected track (V1 [4..10s]) is still reachable via fallback,
        // without touching A1 BGM.
        let v_clip2 = p
            .insert_solid_clip(
                Rgba::WHITE,
                Some(&v1_track),
                4 * MICROS_PER_SEC,
                6 * MICROS_PER_SEC,
            )
            .expect("v1 clip 2");
        assert_eq!(
            p.ripple_trim_to_playhead(6 * MICROS_PER_SEC, &selected, false),
            Some(6 * MICROS_PER_SEC)
        );
        assert_eq!(p.clip(&v_clip2).unwrap().duration_us, 2 * MICROS_PER_SEC);
        assert_eq!(p.clip(&bgm_clip).unwrap().start_us, 0);
        assert_eq!(p.clip(&bgm_clip).unwrap().duration_us, 20 * MICROS_PER_SEC);

        // Empty selection falls back across all unlocked tracks and can trim A1 BGM at 12s.
        assert_eq!(
            p.ripple_trim_to_playhead(12 * MICROS_PER_SEC, &HashSet::new(), false),
            Some(12 * MICROS_PER_SEC)
        );
        assert_eq!(p.clip(&bgm_clip).unwrap().duration_us, 12 * MICROS_PER_SEC);
    }

    #[test]
    fn ripple_trim_unlinked_clip_keeps_downstream_linked_av_pair_in_sync() {
        let mut base = Project::new("RippleTrimDownstreamLinked");
        let v1_track = base.video_tracks[0].id.clone();
        let a1_track = base.audio_tracks[0].id.clone();

        // Unlinked V1 clip [0..4s] preceding a linked V1+A1 pair [4s..10s].
        let v_only_asset = base.add_asset(make_video_asset("intro.mp4", 4 * MICROS_PER_SEC, false));
        let av_asset = base.add_asset(make_video_asset("main.mp4", 6 * MICROS_PER_SEC, true));

        let c1_ids = base.insert_asset_at(&v_only_asset, Some(&v1_track), 0);
        assert_eq!(c1_ids.len(), 1);
        let c1 = c1_ids[0].clone();

        let c2_ids = base.insert_asset_at(&av_asset, Some(&v1_track), 4 * MICROS_PER_SEC);
        assert_eq!(c2_ids.len(), 2);
        let c2_v = c2_ids[0].clone();
        let c2_a = c2_ids[1].clone();
        assert_eq!(base.clip(&c2_v).unwrap().start_us, 4 * MICROS_PER_SEC);
        assert_eq!(base.clip(&c2_a).unwrap().start_us, 4 * MICROS_PER_SEC);
        assert_eq!(base.clip(&c2_a).unwrap().track_id, a1_track);

        let selected = HashSet::from([c1.clone()]);

        // 1. Head trim (Q) at 2s pulls BOTH downstream V1 clip and its linked A1 partner to [2s..8s].
        let mut head_proj = base.clone();
        assert_eq!(
            head_proj.ripple_trim_to_playhead(2 * MICROS_PER_SEC, &selected, true),
            Some(0)
        );
        assert_eq!(head_proj.clip(&c1).unwrap().start_us, 0);
        assert_eq!(head_proj.clip(&c1).unwrap().duration_us, 2 * MICROS_PER_SEC);
        assert_eq!(
            head_proj.clip(&c1).unwrap().source_start_us,
            2 * MICROS_PER_SEC
        );
        assert_eq!(head_proj.clip(&c2_v).unwrap().start_us, 2 * MICROS_PER_SEC);
        assert_eq!(head_proj.clip(&c2_a).unwrap().start_us, 2 * MICROS_PER_SEC);

        // 2. Tail trim (W) at 2s also pulls BOTH downstream V1 clip and its linked A1 partner to [2s..8s].
        let mut tail_proj = base.clone();
        assert_eq!(
            tail_proj.ripple_trim_to_playhead(2 * MICROS_PER_SEC, &selected, false),
            Some(2 * MICROS_PER_SEC)
        );
        assert_eq!(tail_proj.clip(&c1).unwrap().duration_us, 2 * MICROS_PER_SEC);
        assert_eq!(tail_proj.clip(&c2_v).unwrap().start_us, 2 * MICROS_PER_SEC);
        assert_eq!(tail_proj.clip(&c2_a).unwrap().start_us, 2 * MICROS_PER_SEC);

        // 3. Locked downstream partner track (A1) rejects cleanly without desync or partial edit.
        let mut locked_proj = base.clone();
        locked_proj.track_mut(&a1_track).unwrap().locked = true;
        let locked_snap = locked_proj.clone();
        assert_eq!(
            locked_proj.ripple_trim_to_playhead(2 * MICROS_PER_SEC, &selected, true),
            None
        );
        assert_eq!(locked_proj, locked_snap);

        // 4. Earlier clip on A1 blocking linked partner shift rejects cleanly without overlap/desync.
        let mut blocked_proj = base.clone();
        let sfx = Clip::new(
            a1_track.clone(),
            ClipKind::Audio,
            None,
            0,
            3 * MICROS_PER_SEC,
        );
        blocked_proj.clips.push(sfx);
        let blocked_snap = blocked_proj.clone();
        assert_eq!(
            blocked_proj.ripple_trim_to_playhead(2 * MICROS_PER_SEC, &selected, false),
            None
        );
        assert_eq!(blocked_proj, blocked_snap);
    }

    #[test]
    fn rename_track_sets_trims_and_clears_custom_name() {
        let mut p = Project::new("TrackRename");
        let v1 = p.video_tracks[0].id.clone();

        // Default track name is None and omitted from JSON for backward compatibility.
        assert_eq!(p.track(&v1).unwrap().name, None);
        let default_track_json = serde_json::to_string(p.track(&v1).unwrap()).unwrap();
        assert!(
            !default_track_json.contains("\"name\""),
            "default Track::name=None should be skipped in serialized JSON: {default_track_json}"
        );

        // Setting a padded name trims surrounding whitespace and returns true.
        assert!(p.rename_track(&v1, Some("  B-Roll  ".to_string())));
        assert_eq!(p.track(&v1).unwrap().name.as_deref(), Some("B-Roll"));

        // Setting the same normalized name is a no-op (returns false).
        assert!(!p.rename_track(&v1, Some("B-Roll".to_string())));
        assert!(!p.rename_track(&v1, Some("  B-Roll \t".to_string())));

        // JSON round-trip preserves custom name; legacy JSON without `name` deserializes to None.
        let roundtrip: Track =
            serde_json::from_str(&serde_json::to_string(p.track(&v1).unwrap()).unwrap()).unwrap();
        assert_eq!(roundtrip.name.as_deref(), Some("B-Roll"));
        let legacy: Track = serde_json::from_str(&default_track_json).unwrap();
        assert_eq!(legacy.name, None);

        // Whitespace-only clears custom name back to None.
        assert!(p.rename_track(&v1, Some("   ".to_string())));
        assert_eq!(p.track(&v1).unwrap().name, None);

        // Clearing when already None is a no-op.
        assert!(!p.rename_track(&v1, None));
        assert!(!p.rename_track(&v1, Some(String::new())));

        // Unknown track id returns false.
        let unknown = TrackId::new();
        assert!(!p.rename_track(&unknown, Some("Ghost".to_string())));
    }
}
