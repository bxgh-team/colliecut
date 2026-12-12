//! GOP/Beat-aligned Smart Segment Render cache (`smart_export_project`).
//!
//! Splits a timeline cleanly on chapter markers (or ~15 s boundaries), avoids slicing mid-transition,
//! hashes each segment's exact visual/audio/caption/asset content, reuses untouched cached MP4
//! segments in 0 ms, renders ONLY modified segments, and losslessly remux-concatenates all segments
//! into the final MP4 with zero re-encoding.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use media_engine::{ExportCodec, ExportError, concat_mp4_segments};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use project_model::{AssetId, Project};
use serde::{Deserialize, Serialize};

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

    // Schema version salt for cache format evolution.
    feed(b"colliecut_smart_seg_v1");
    feed(&cropped.width.to_le_bytes());
    feed(&cropped.height.to_le_bytes());
    feed(&cropped.fps.num.to_le_bytes());
    feed(&cropped.fps.den.to_le_bytes());
    feed(&seg_dur_us.to_le_bytes());
    feed(format!("{:?}:{:?}", config.codec, config.quality).as_bytes());

    // Tracks, captions, caption fixes, clips (sorted deterministically by track + start + id).
    if let Ok(s) = serde_json::to_string(&cropped.video_tracks) {
        feed(s.as_bytes());
    }
    if let Ok(s) = serde_json::to_string(&cropped.text_tracks) {
        feed(s.as_bytes());
    }
    if let Ok(s) = serde_json::to_string(&cropped.audio_tracks) {
        feed(s.as_bytes());
    }
    if let Ok(s) = serde_json::to_string(&cropped.captions) {
        feed(s.as_bytes());
    }

    let mut clips_sorted = cropped.clips.clone();
    clips_sorted.sort_by(|a, b| {
        a.track_id
            .as_str()
            .cmp(b.track_id.as_str())
            .then_with(|| a.start_us.cmp(&b.start_us))
            .then_with(|| a.id.as_str().cmp(b.id.as_str()))
    });
    if let Ok(s) = serde_json::to_string(&clips_sorted) {
        feed(s.as_bytes());
    }

    // Referenced media asset files: include path + file size + mtime so asset updates invalidate cache!
    let mut ref_asset_ids: Vec<AssetId> = clips_sorted
        .iter()
        .filter_map(|c| c.asset_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    ref_asset_ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));

    for aid in &ref_asset_ids {
        if let Some(asset) = cropped.asset(aid) {
            feed(asset.path.as_bytes());
            if let Ok(meta) = std::fs::metadata(&asset.path) {
                feed(&meta.len().to_le_bytes());
                if let Ok(mt) = meta.modified()
                    && let Ok(dur) = mt.duration_since(UNIX_EPOCH)
                {
                    feed(&dur.as_nanos().to_le_bytes());
                }
            }
        }
        if let Some(tr) = cropped.asset_transcripts.get(aid)
            && let Ok(s) = serde_json::to_string(tr)
        {
            feed(s.as_bytes());
        }
        if let Some(fixes) = cropped.caption_fixes.get(aid)
            && let Ok(s) = serde_json::to_string(fixes)
        {
            feed(s.as_bytes());
        }
    }

    format!("{h1:016x}{h2:016x}")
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
            export_project(&cropped, &seg_cfg, |p| {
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
}
