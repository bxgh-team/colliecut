//! GOP/Beat-aligned Smart Segment Render cache (`smart_export_project`).
//!
//! Splits a timeline cleanly on chapter markers (or ~15 s boundaries), avoids slicing mid-transition,
//! hashes each segment's exact visual/audio/caption/asset content, reuses untouched cached MP4
//! segments in 0 ms, renders ONLY modified segments, and losslessly remux-concatenates all segments
//! into the final MP4 with zero re-encoding.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use media_engine::{ExportCodec, ExportError, concat_mp4_segments};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{AssetId, Project, TrackId};
use serde::{Deserialize, Serialize};

use crate::export::{ExportSession, export_project_with_session};
use crate::{ProjectExportConfig, export_project};

/// Summary returned by [`smart_export_project`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartExportReport {
    pub output_path: String,
    pub cache_dir: String,
    pub total_segments: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub output_bytes: u64,
    pub render_ms: u64,
    pub concat_ms: u64,
    pub total_ms: u64,
}

/// Default persistent cache directory for Smart Segment Render (`<temp_dir>/colliecut_smart_render`).
pub fn default_smart_render_cache_dir() -> PathBuf {
    std::env::temp_dir().join("colliecut_smart_render")
}

/// Snaps `us` to the nearest exact integer frame boundary for `fps`.
fn snap_to_frame_us(us: Micros, fps: FrameRate) -> Micros {
    let num = fps.num.max(1) as i128;
    let den = fps.den.max(1) as i128;
    let frame_idx =
        ((us.max(0) as i128) * num + (MICROS_PER_SEC as i128 * den) / 2) / (MICROS_PER_SEC as i128 * den);
    ((frame_idx * (MICROS_PER_SEC as i128) * den + num / 2) / num) as Micros
}

/// Partitions `[0, total_us]` into frame-aligned, transition-safe `(start_us, end_us)` segments.
pub fn compute_smart_segments(project: &Project) -> Vec<(Micros, Micros)> {
    let total_us = project.duration_us().max(0);
    if total_us <= 0 {
        return Vec::new();
    }
    let min_seg_us: Micros = 1_000_000; // 1.0s minimum segment
    let fallback_chunk_us: Micros = 15 * MICROS_PER_SEC;

    // Collect candidate interior cut boundaries from chapter markers (or uniform 15s chunks).
    let mut raw_cuts: Vec<Micros> = project
        .markers
        .iter()
        .map(|m| m.time_us)
        .filter(|&t| t > min_seg_us && t < total_us.saturating_sub(min_seg_us))
        .collect();
    raw_cuts.sort_unstable();
    raw_cuts.dedup();

    if raw_cuts.is_empty() && total_us > fallback_chunk_us * 2 {
        let mut t = fallback_chunk_us;
        while t < total_us.saturating_sub(min_seg_us) {
            raw_cuts.push(t);
            t += fallback_chunk_us;
        }
    }

    // Collect active transition windows so we never split mid-transition.
    let transition_windows: Vec<(Micros, Micros)> = project
        .clips
        .iter()
        .filter_map(|c| {
            c.transition_in
                .filter(|tr| tr.duration_us > 0)
                .map(|tr| (c.start_us, c.start_us.saturating_add(tr.duration_us)))
        })
        .collect();

    let mut cuts: Vec<Micros> = Vec::with_capacity(raw_cuts.len() + 2);
    cuts.push(0);
    for mut c in raw_cuts {
        for &(ts, te) in &transition_windows {
            if c > ts && c < te {
                c = ts;
            }
        }
        let snapped = snap_to_frame_us(c, project.fps).clamp(0, total_us);
        let prev = *cuts.last().unwrap_or(&0);
        if snapped >= prev + min_seg_us && total_us.saturating_sub(snapped) >= min_seg_us {
            cuts.push(snapped);
        }
    }
    cuts.push(total_us);

    cuts.windows(2)
        .filter_map(|w| if w[1] > w[0] { Some((w[0], w[1])) } else { None })
        .collect()
}

/// Computes a deterministic 128-bit FNV-1a content hash for a cropped segment project + export settings.
pub fn segment_content_hash(
    cropped: &Project,
    config: &ProjectExportConfig,
    seg_dur_us: Micros,
) -> String {
    fn fnv_mix(mut h: u64, bytes: &[u8]) -> u64 {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0xfe;
        h.wrapping_mul(0x100000001b3)
    }

    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x9e3779b97f4a7c15;
    let mut feed = |bytes: &[u8]| {
        h1 = fnv_mix(h1, bytes);
        h2 = fnv_mix(h2.rotate_left(13), bytes);
    };

    // Schema version salt for semantic (UUID-free) cache keys.
    feed(b"colliecut_smart_seg_v2");
    feed(&cropped.width.to_le_bytes());
    feed(&cropped.height.to_le_bytes());
    feed(&cropped.fps.num.to_le_bytes());
    feed(&cropped.fps.den.to_le_bytes());
    feed(&seg_dur_us.to_le_bytes());
    feed(format!("{:?}:{:?}", config.codec, config.quality).as_bytes());

    // Build deterministic semantic track keys (kind + index) so fresh UUIDs on storyboard
    // rebuild never invalidate untouched segments!
    let mut track_key_map: HashMap<TrackId, String> = HashMap::new();
    for (i, t) in cropped.video_tracks.iter().enumerate() {
        let key = format!("V{i}");
        feed(format!("{key}:{}:{}:{}", t.hidden, t.muted, t.solo).as_bytes());
        track_key_map.insert(t.id.clone(), key);
    }
    for (i, t) in cropped.text_tracks.iter().enumerate() {
        let key = format!("T{i}");
        feed(format!("{key}:{}:{}:{}", t.hidden, t.muted, t.solo).as_bytes());
        track_key_map.insert(t.id.clone(), key);
    }
    for (i, t) in cropped.audio_tracks.iter().enumerate() {
        let key = format!("A{i}");
        feed(
            format!("{key}:{}:{}:{}:{:.4}", t.hidden, t.muted, t.solo, t.gain_db).as_bytes(),
        );
        track_key_map.insert(t.id.clone(), key);
    }

    if let Some(ref cap) = cropped.captions
        && let Ok(mut v) = serde_json::to_value(cap)
    {
        if let Some(obj) = v.as_object_mut() {
            obj.remove("id");
        }
        if let Ok(s) = serde_json::to_string(&v) {
            feed(s.as_bytes());
        }
    }

    // Build deterministic asset signatures (path + file size + mtime) keyed by AssetId.
    let mut asset_sig_map: HashMap<AssetId, String> = HashMap::new();
    let mut ref_asset_ids: Vec<AssetId> = cropped
        .clips
        .iter()
        .filter_map(|c| c.asset_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    ref_asset_ids.sort_by(|a, b| {
        let ap = cropped.asset(a).map(|x| x.path.as_str()).unwrap_or("");
        let bp = cropped.asset(b).map(|x| x.path.as_str()).unwrap_or("");
        ap.cmp(bp)
    });

    for aid in &ref_asset_ids {
        let mut sig = String::new();
        if let Some(asset) = cropped.asset(aid) {
            sig.push_str(&asset.path);
            if let Ok(meta) = std::fs::metadata(&asset.path) {
                sig.push_str(&format!("|{}", meta.len()));
                if let Ok(mt) = meta.modified()
                    && let Ok(dur) = mt.duration_since(UNIX_EPOCH)
                {
                    sig.push_str(&format!("|{}", dur.as_nanos()));
                }
            }
        }
        if let Some(tr) = cropped.asset_transcripts.get(aid)
            && let Ok(s) = serde_json::to_string(tr)
        {
            sig.push_str("|tr:");
            sig.push_str(&s);
        }
        if let Some(fixes) = cropped.caption_fixes.get(aid)
            && let Ok(s) = serde_json::to_string(fixes)
        {
            sig.push_str("|fx:");
            sig.push_str(&s);
        }
        asset_sig_map.insert(aid.clone(), sig);
    }

    // Project every clip to a UUID-free semantic record so identical shots produce identical hashes.
    let mut clip_records: Vec<(String, i64, i64, String, String)> =
        Vec::with_capacity(cropped.clips.len());
    for clip in &cropped.clips {
        let t_key = track_key_map
            .get(&clip.track_id)
            .cloned()
            .unwrap_or_else(|| "?".to_string());
        let a_sig = clip
            .asset_id
            .as_ref()
            .and_then(|aid| asset_sig_map.get(aid))
            .cloned()
            .unwrap_or_default();
        let body = if let Ok(mut v) = serde_json::to_value(clip) {
            if let Some(obj) = v.as_object_mut() {
                obj.remove("id");
                obj.remove("track_id");
                obj.remove("asset_id");
                obj.remove("link_id");
            }
            serde_json::to_string(&v).unwrap_or_default()
        } else {
            String::new()
        };
        clip_records.push((t_key, clip.start_us, clip.duration_us, a_sig, body));
    }
    clip_records.sort();
    for (t_key, _st, _dur, a_sig, body) in &clip_records {
        feed(t_key.as_bytes());
        feed(a_sig.as_bytes());
        feed(body.as_bytes());
    }

    if segment_uses_wsola(cropped) {
        feed(b"wsola_stretch_v1");
    }

    format!("{h1:016x}{h2:016x}")
}

fn segment_uses_wsola(project: &Project) -> bool {
    project.audible_audio_clips().iter().any(|clip| {
        clip.preserve_pitch
            && !clip.reversed
            && clip.speed_ramp.is_none()
            && (clip.speed - 1.0).abs() > 1e-3
    })
}

/// Exports `project` using Beat/GOP-aligned Smart Segment Render caching.
///
/// Unmodified segments hit `<cache_dir>/seg_<hash>.mp4` in 0 ms; modified segments render through
/// `export_project` and all segments are losslessly remuxed into `config.output_path`.
pub fn smart_export_project<F>(
    project: &Project,
    config: &ProjectExportConfig,
    cache_dir: Option<&Path>,
    mut progress_cb: F,
) -> Result<SmartExportReport, ExportError>
where
    F: FnMut(f32),
{
    let t_total = Instant::now();
    let cache_root = cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_smart_render_cache_dir);

    // WAV exports bypass video segment caching cleanly.
    if config.codec == ExportCodec::Wav {
        let rep = export_project(project, config, progress_cb)?;
        let elapsed = t_total.elapsed().as_millis() as u64;
        return Ok(SmartExportReport {
            output_path: config.output_path.to_string_lossy().into_owned(),
            cache_dir: cache_root.to_string_lossy().into_owned(),
            total_segments: 1,
            cache_hits: 0,
            cache_misses: 1,
            output_bytes: rep.output_bytes,
            render_ms: elapsed,
            concat_ms: 0,
            total_ms: elapsed,
        });
    }

    let effective = if config.use_in_out
        && let Some((in_us, out_us)) = project.play_range_us()
    {
        project.cropped_to_range(in_us, out_us)
    } else {
        project.clone()
    };

    let segments = compute_smart_segments(&effective);
    if segments.is_empty() {
        return Err(ExportError::EncodeFailed(
            "project timeline has zero duration".to_string(),
        ));
    }

    std::fs::create_dir_all(&cache_root)?;

    let total_segments = segments.len();
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;
    let mut seg_paths: Vec<PathBuf> = Vec::with_capacity(total_segments);
    let mut session: Option<ExportSession> = None;
    let t_render = Instant::now();

    for (idx, &(seg_start, seg_end)) in segments.iter().enumerate() {
        let seg_dur = seg_end.saturating_sub(seg_start);
        let cropped = effective.cropped_to_range(seg_start, seg_end);
        let hash = segment_content_hash(&cropped, config, seg_dur);
        let seg_path = cache_root.join(format!("seg_{hash}.mp4"));

        let is_hit = seg_path.is_file()
            && std::fs::metadata(&seg_path)
                .map(|m| m.len() > 1024)
                .unwrap_or(false);

        if is_hit {
            cache_hits += 1;
            progress_cb(((idx + 1) as f32 / total_segments as f32) * 0.95);
        } else {
            let tmp_path = cache_root.join(format!("seg_{hash}.tmp.mp4"));
            let mut seg_cfg = config.clone();
            seg_cfg.output_path = tmp_path.clone();
            seg_cfg.use_in_out = false;

            let base_p = idx as f32 / total_segments as f32;
            let span_p = 1.0 / total_segments as f32;
            let shared_session = session.get_or_insert_with(|| ExportSession::new(config.backend));
            export_project_with_session(&cropped, &seg_cfg, shared_session, |p| {
                progress_cb(((base_p + p * span_p) * 0.95).clamp(0.0, 0.95));
            })?;

            let _ = std::fs::remove_file(&seg_path);
            std::fs::rename(&tmp_path, &seg_path)?;
            cache_misses += 1;
        }
        seg_paths.push(seg_path);
    }
    let render_ms = t_render.elapsed().as_millis() as u64;

    let t_concat = Instant::now();
    let output_bytes = concat_mp4_segments(&seg_paths, &config.output_path)?;
    let concat_ms = t_concat.elapsed().as_millis() as u64;
    progress_cb(1.0);

    Ok(SmartExportReport {
        output_path: config.output_path.to_string_lossy().into_owned(),
        cache_dir: cache_root.to_string_lossy().into_owned(),
        total_segments,
        cache_hits,
        cache_misses,
        output_bytes,
        render_ms,
        concat_ms,
        total_ms: t_total.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_engine::{DecodeBackend, ExportQuality};
    use project_model::{Clip, ClipKind, MarkerTint, Rgba, Transition, TransitionKind};

    #[test]
    fn compute_smart_segments_respects_markers_and_avoids_splitting_transitions() {
        let mut p = Project::new("SegTest");
        let v1 = p.video_tracks[0].id.clone();
        let mut c1 = Clip::new(v1.clone(), ClipKind::Solid, None, 0, 5 * MICROS_PER_SEC);
        c1.color = Rgba::new(0.2, 0.3, 0.4, 1.0);
        let mut c2 = Clip::new(v1, ClipKind::Solid, None, 5 * MICROS_PER_SEC, 5 * MICROS_PER_SEC);
        c2.color = Rgba::new(0.6, 0.2, 0.2, 1.0);
        c2.transition_in = Some(Transition {
            kind: TransitionKind::CrossDissolve,
            duration_us: 1_000_000, // 5.0s .. 6.0s
        });
        p.clips.push(c1);
        p.clips.push(c2);
        // Marker lands mid-transition at 5.5s -> should snap safely back to 5.0s!
        p.add_marker(5_500_000, "MidTransitionMarker", MarkerTint::Yellow);

        let segs = compute_smart_segments(&p);
        assert_eq!(segs, vec![(0, 5_000_000), (5_000_000, 10_000_000)]);
    }

    #[test]
    fn segment_content_hash_changes_only_for_modified_segment() {
        let mut p = Project::new("HashTest");
        let v1 = p.video_tracks[0].id.clone();
        let mut c1 = Clip::new(v1.clone(), ClipKind::Solid, None, 0, 4 * MICROS_PER_SEC);
        c1.color = Rgba::new(0.1, 0.2, 0.3, 1.0);
        let mut c2 = Clip::new(v1, ClipKind::Solid, None, 4 * MICROS_PER_SEC, 4 * MICROS_PER_SEC);
        c2.color = Rgba::new(0.8, 0.2, 0.2, 1.0);
        let c2_id = c2.id.clone();
        p.clips.push(c1);
        p.clips.push(c2);
        p.add_marker(4 * MICROS_PER_SEC, "Beat2", MarkerTint::Purple);

        let cfg = ProjectExportConfig {
            output_path: PathBuf::from("/tmp/out.mp4"),
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            use_in_out: false,
            backend: DecodeBackend::Auto,
        };

        let seg1_before = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_before = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        let h1_before = segment_content_hash(&seg1_before, &cfg, 4 * MICROS_PER_SEC);
        let h2_before = segment_content_hash(&seg2_before, &cfg, 4 * MICROS_PER_SEC);

        // Mutate ONLY Beat 2!
        p.clip_mut(&c2_id).unwrap().color = Rgba::new(0.1, 0.9, 0.1, 1.0);

        let seg1_after = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_after = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        let h1_after = segment_content_hash(&seg1_after, &cfg, 4 * MICROS_PER_SEC);
        let h2_after = segment_content_hash(&seg2_after, &cfg, 4 * MICROS_PER_SEC);

        assert_eq!(h1_before, h1_after, "untouched Beat 1 must retain exact cache hash");
        assert_ne!(h2_before, h2_after, "modified Beat 2 must invalidate cache hash");
    }

    #[test]
    fn segment_content_hash_survives_fresh_uuids_on_storyboard_rebuild() {
        let build_project = |color: Rgba| {
            let mut p = Project::new("RebuildTest");
            let v1 = p.video_tracks[0].id.clone();
            let mut c = Clip::new(v1, ClipKind::Solid, None, 0, 4 * MICROS_PER_SEC);
            c.color = color;
            p.clips.push(c);
            p
        };
        let cfg = ProjectExportConfig {
            output_path: PathBuf::from("/tmp/out.mp4"),
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            use_in_out: false,
            backend: DecodeBackend::Auto,
        };
        let p1 = build_project(Rgba::new(0.2, 0.4, 0.6, 1.0));
        let p2 = build_project(Rgba::new(0.2, 0.4, 0.6, 1.0));
        // Distinct random UUIDs for tracks & clips, identical semantic content:
        assert_ne!(p1.clips[0].id, p2.clips[0].id);
        let h1 = segment_content_hash(&p1, &cfg, 4 * MICROS_PER_SEC);
        let h2 = segment_content_hash(&p2, &cfg, 4 * MICROS_PER_SEC);
        assert_eq!(h1, h2, "fresh UUIDs on rebuild must still hit smart-render cache");
    }

    #[test]
    fn segment_content_hash_invalidates_when_audio_enhance_changes() {
        let mut p = Project::new("AudioEnhanceHashTest");
        let a1 = p.audio_tracks[0].id.clone();
        let c1 = Clip::new(a1.clone(), ClipKind::Audio, None, 0, 4 * MICROS_PER_SEC);
        let c2 = Clip::new(a1, ClipKind::Audio, None, 4 * MICROS_PER_SEC, 4 * MICROS_PER_SEC);
        let c2_id = c2.id.clone();
        p.clips.push(c1);
        p.clips.push(c2);

        let cfg = ProjectExportConfig {
            output_path: PathBuf::from("/tmp/out.mp4"),
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            use_in_out: false,
            backend: DecodeBackend::Auto,
        };

        let seg1_before = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_before = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        let h1_before = segment_content_hash(&seg1_before, &cfg, 4 * MICROS_PER_SEC);
        let h2_before = segment_content_hash(&seg2_before, &cfg, 4 * MICROS_PER_SEC);

        // Apply ClearVoice EQ preset to segment 2 only.
        p.clip_mut(&c2_id).unwrap().audio_enhance = project_model::AudioEqPreset::ClearVoice.to_enhance();

        let seg1_after = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_after = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        let h1_after = segment_content_hash(&seg1_after, &cfg, 4 * MICROS_PER_SEC);
        let h2_after = segment_content_hash(&seg2_after, &cfg, 4 * MICROS_PER_SEC);

        assert_eq!(h1_before, h1_after, "untouched segment 1 must retain exact cache hash");
        assert_ne!(h2_before, h2_after, "audio_enhance change must invalidate segment 2 cache hash");
    }

    #[test]
    fn segment_content_hash_invalidates_when_blend_mode_changes() {
        let mut p = Project::new("BlendModeHashTest");
        let v1 = p.video_tracks[0].id.clone();
        let c1 = Clip::new(v1.clone(), ClipKind::Solid, None, 0, 4 * MICROS_PER_SEC);
        let c2 = Clip::new(v1, ClipKind::Solid, None, 4 * MICROS_PER_SEC, 4 * MICROS_PER_SEC);
        let c2_id = c2.id.clone();
        p.clips.push(c1);
        p.clips.push(c2);

        let cfg = ProjectExportConfig {
            output_path: PathBuf::from("/tmp/out.mp4"),
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            use_in_out: false,
            backend: DecodeBackend::Auto,
        };

        let seg1_before = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_before = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        let h1_before = segment_content_hash(&seg1_before, &cfg, 4 * MICROS_PER_SEC);
        let h2_before = segment_content_hash(&seg2_before, &cfg, 4 * MICROS_PER_SEC);

        p.clip_mut(&c2_id).unwrap().effects = Some(project_model::ClipEffects {
            blend_mode: project_model::BlendMode::Multiply,
            ..Default::default()
        });

        let seg1_after = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_after = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        let h1_after = segment_content_hash(&seg1_after, &cfg, 4 * MICROS_PER_SEC);
        let h2_after = segment_content_hash(&seg2_after, &cfg, 4 * MICROS_PER_SEC);

        assert_eq!(h1_before, h1_after, "untouched segment 1 must retain exact cache hash");
        assert_ne!(h2_before, h2_after, "blend_mode change must invalidate segment 2 cache hash");
    }

    #[test]
    fn segment_content_hash_invalidates_when_preserve_pitch_changes() {
        let mut p = Project::new("PreservePitchHashTest");
        let a1 = p.audio_tracks[0].id.clone();
        let mut c1 = Clip::new(a1.clone(), ClipKind::Audio, None, 0, 4 * MICROS_PER_SEC);
        c1.speed = 1.5;
        let mut c2 = Clip::new(a1, ClipKind::Audio, None, 4 * MICROS_PER_SEC, 4 * MICROS_PER_SEC);
        c2.speed = 1.5;
        let c2_id = c2.id.clone();
        p.clips.push(c1);
        p.clips.push(c2);

        let cfg = ProjectExportConfig {
            output_path: PathBuf::from("/tmp/out.mp4"),
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            use_in_out: false,
            backend: DecodeBackend::Auto,
        };

        let seg1_before = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_before = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        let h1_before = segment_content_hash(&seg1_before, &cfg, 4 * MICROS_PER_SEC);
        let h2_before = segment_content_hash(&seg2_before, &cfg, 4 * MICROS_PER_SEC);

        p.clip_mut(&c2_id).unwrap().preserve_pitch = false;

        let seg1_after = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_after = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        let h1_after = segment_content_hash(&seg1_after, &cfg, 4 * MICROS_PER_SEC);
        let h2_after = segment_content_hash(&seg2_after, &cfg, 4 * MICROS_PER_SEC);

        assert_eq!(h1_before, h1_after, "untouched segment 1 must retain exact cache hash");
        assert_ne!(
            h2_before, h2_after,
            "preserve_pitch toggle must invalidate segment 2 cache hash"
        );
    }

    #[test]
    fn segment_content_hash_gates_wsola_discriminator_to_audible_stretched_clips() {
        let mut p = Project::new("WsolaDiscriminatorTest");
        let a1 = p.audio_tracks[0].id.clone();
        let asset_id = AssetId::new();
        p.add_asset(project_model::MediaAsset {
            id: asset_id.clone(),
            path: "/tmp/nonexistent_wsola_hash_test.wav".to_string(),
            relative_path: None,
            name: "test.wav".to_string(),
            kind: project_model::MediaKind::Audio,
            duration_us: 10 * MICROS_PER_SEC,
            width: 0,
            height: 0,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: true,
        });

        let c_unity = Clip::new(
            a1.clone(),
            ClipKind::Audio,
            Some(asset_id.clone()),
            0,
            4 * MICROS_PER_SEC,
        );
        let mut c_fast = Clip::new(
            a1,
            ClipKind::Audio,
            Some(asset_id),
            4 * MICROS_PER_SEC,
            4 * MICROS_PER_SEC,
        );
        c_fast.speed = 1.5;
        let c_fast_id = c_fast.id.clone();
        p.clips.push(c_unity);
        p.clips.push(c_fast);

        let cfg = ProjectExportConfig {
            output_path: PathBuf::from("/tmp/out.mp4"),
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            use_in_out: false,
            backend: DecodeBackend::Auto,
        };

        let seg1 = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2 = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        assert!(
            !segment_uses_wsola(&seg1),
            "1.0x clip must not activate WSOLA discriminator (preserves v2 compatibility)"
        );
        assert!(
            segment_uses_wsola(&seg2),
            "audible 1.5x preserve_pitch clip must activate WSOLA discriminator"
        );

        let h1_before = segment_content_hash(&seg1, &cfg, 4 * MICROS_PER_SEC);
        let h2_wsola = segment_content_hash(&seg2, &cfg, 4 * MICROS_PER_SEC);

        // Reversed, speed-ramped, muted, or preserve_pitch=false clips do not use WSOLA.
        p.clip_mut(&c_fast_id).unwrap().reversed = true;
        assert!(!segment_uses_wsola(&p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC)));
        p.clip_mut(&c_fast_id).unwrap().reversed = false;

        p.clip_mut(&c_fast_id).unwrap().speed_ramp = Some(project_model::SpeedRamp::hero_slowmo(0.0, 6.0));
        assert!(!segment_uses_wsola(&p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC)));
        p.clip_mut(&c_fast_id).unwrap().speed_ramp = None;

        p.audio_tracks[0].muted = true;
        assert!(!segment_uses_wsola(&p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC)));
        p.audio_tracks[0].muted = false;

        p.clip_mut(&c_fast_id).unwrap().preserve_pitch = false;
        let seg1_after = p.cropped_to_range(0, 4 * MICROS_PER_SEC);
        let seg2_after = p.cropped_to_range(4 * MICROS_PER_SEC, 8 * MICROS_PER_SEC);
        assert!(!segment_uses_wsola(&seg2_after));
        assert_eq!(h1_before, segment_content_hash(&seg1_after, &cfg, 4 * MICROS_PER_SEC));
        assert_ne!(h2_wsola, segment_content_hash(&seg2_after, &cfg, 4 * MICROS_PER_SEC));
    }
}
