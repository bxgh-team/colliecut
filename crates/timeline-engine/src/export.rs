use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use audio_engine::decode_audio_48k_stereo;
use gpu_compositor::GpuCompositor;
use media_engine::{
    DecodeBackend, ExportCodec, ExportConfig, ExportError, ExportQuality, ExportReport, export_clip,
};
use project_model::{
    AssetId, Project,
    time::{MICROS_PER_SEC, Micros},
};

use crate::player::build_audio_tracks_from_project;
use crate::{TimelineDecoderPool, render_resolved_offscreen_rgba};

/// Configuration for exporting a [`Project`] via [`export_project`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectExportConfig {
    pub output_path: PathBuf,
    pub codec: ExportCodec,
    pub quality: ExportQuality,
    pub use_in_out: bool,
    pub backend: DecodeBackend,
}

/// Reusable GPU compositor, video/image decoder pool, and decoded audio PCM cache shared across
/// multiple segment exports (e.g. `smart_export_project`) to avoid repeating Metal shader init
/// and full-song audio decoding on every segment.
pub(crate) struct ExportSession {
    backend: DecodeBackend,
    compositor: Option<GpuCompositor>,
    pool: TimelineDecoderPool,
    audio_pcm_by_path: HashMap<PathBuf, Arc<Vec<f32>>>,
}

impl ExportSession {
    pub(crate) fn new(backend: DecodeBackend) -> Self {
        Self {
            backend,
            compositor: None,
            pool: TimelineDecoderPool::new(backend),
            audio_pcm_by_path: HashMap::new(),
        }
    }

    fn compositor_mut(&mut self) -> Result<&mut GpuCompositor, ExportError> {
        if self.compositor.is_none() {
            let comp = GpuCompositor::new_headless().map_err(|err| {
                ExportError::EncodeFailed(format!("GPU compositor init failed: {err}"))
            })?;
            self.compositor = Some(comp);
        }
        Ok(self.compositor.as_mut().expect("compositor initialized"))
    }

    fn load_audio_pcm(&mut self, path: &Path) -> Result<Arc<Vec<f32>>, ExportError> {
        if let Some(cached) = self.audio_pcm_by_path.get(path) {
            return Ok(Arc::clone(cached));
        }
        let pcm = decode_audio_48k_stereo(path).map_err(|err| {
            ExportError::EncodeFailed(format!(
                "failed to decode audio asset '{}': {err}",
                path.display()
            ))
        })?;
        let arc = Arc::new(pcm);
        self.audio_pcm_by_path
            .insert(path.to_path_buf(), Arc::clone(&arc));
        Ok(arc)
    }
}

/// Exports `project` using the shared GPU compositor and strict-LGPL [`media_engine::export_clip`].
///
/// When `config.use_in_out` is `true` and the project has a valid In/Out range (`play_range_us`),
/// the project is cropped to that range before rendering and encoding.
pub fn export_project<F>(
    project: &Project,
    config: &ProjectExportConfig,
    progress_cb: F,
) -> Result<ExportReport, ExportError>
where
    F: FnMut(f32),
{
    let mut session = ExportSession::new(config.backend);
    export_project_with_session(project, config, &mut session, progress_cb)
}

pub(crate) fn export_project_with_session<F>(
    project: &Project,
    config: &ProjectExportConfig,
    session: &mut ExportSession,
    mut progress_cb: F,
) -> Result<ExportReport, ExportError>
where
    F: FnMut(f32),
{
    if session.backend != config.backend {
        session.pool.set_backend(config.backend);
        session.backend = config.backend;
    }

    let (effective, duration_us) = if config.use_in_out
        && let Some((in_us, out_us)) = project.play_range_us()
    {
        let cropped = project.cropped_to_range(in_us, out_us);
        (cropped, out_us.saturating_sub(in_us))
    } else {
        let dur = project.duration_us();
        (project.clone(), dur)
    };

    if duration_us <= 0 {
        return Err(ExportError::EncodeFailed(
            "project timeline has zero duration".to_string(),
        ));
    }

    if config.codec != ExportCodec::Wav {
        if effective.width == 0 || effective.height == 0 {
            return Err(ExportError::EncodeFailed(format!(
                "video dimensions must be non-zero, got {}x{}",
                effective.width, effective.height
            )));
        }
        if !effective.width.is_multiple_of(2) || !effective.height.is_multiple_of(2) {
            return Err(ExportError::EncodeFailed(format!(
                "video dimensions must be even for 4:2:0 encoding, got {}x{}",
                effective.width, effective.height
            )));
        }
        if effective.fps.num == 0 || effective.fps.den == 0 {
            return Err(ExportError::EncodeFailed(format!(
                "invalid project fps {}/{}",
                effective.fps.num, effective.fps.den
            )));
        }
    }

    // Decode each unique referenced audio asset once per session into 48 kHz stereo PCM.
    let audible_clips = effective.audible_audio_clips();
    let unique_audio_ids: HashSet<AssetId> = audible_clips
        .iter()
        .map(|clip| clip.asset_id.clone())
        .collect();
    let mut audio_pcm_map: HashMap<AssetId, Arc<Vec<f32>>> =
        HashMap::with_capacity(unique_audio_ids.len());

    for asset_id in unique_audio_ids {
        let Some(asset) = effective.asset(&asset_id) else {
            continue;
        };
        let pcm = session.load_audio_pcm(Path::new(&asset.path))?;
        audio_pcm_map.insert(asset_id, pcm);
    }

    let audio_tracks = build_audio_tracks_from_project(&effective, &audio_pcm_map);

    let export_cfg = ExportConfig {
        output_path: config.output_path.clone(),
        width: effective.width,
        height: effective.height,
        fps: effective.fps,
        codec: config.codec,
        quality: config.quality,
        start_us: 0,
        end_us: duration_us,
    };

    progress_cb(0.0);

    if config.codec == ExportCodec::Wav {
        let report = export_clip(&export_cfg, &audio_tracks, |_| Ok(Vec::new()))?;
        progress_cb(1.0);
        return Ok(report);
    }

    // Ensure Metal/GPU compositor is initialized once for the whole session before frame loop.
    let _ = session.compositor_mut()?;

    let fps_num = effective.fps.num.max(1) as i128;
    let fps_den = effective.fps.den.max(1) as i128;
    let total_frames = (((duration_us as i128) * fps_num
        + (MICROS_PER_SEC as i128 * fps_den) / 2)
        / (MICROS_PER_SEC as i128 * fps_den))
        .max(1) as u64;
    let mut frames_done: u64 = 0;

    let report = export_clip(&export_cfg, &audio_tracks, |t_us: Micros| {
        let resolved = session
            .pool
            .resolve_frame_at(&effective, t_us, effective.width, effective.height, true)
            .map_err(|err| ExportError::EncodeFailed(format!("frame resolve failed: {err}")))?;
        let compositor = session.compositor_mut()?;
        let rgba = render_resolved_offscreen_rgba(
            compositor,
            effective.width,
            effective.height,
            &resolved,
        )
        .map_err(|err| ExportError::EncodeFailed(format!("GPU composite failed: {err}")))?;
        frames_done += 1;
        let progress = (frames_done as f32 / total_frames as f32).clamp(0.0, 1.0);
        progress_cb(progress);
        Ok(rgba)
    })?;

    progress_cb(1.0);
    Ok(report)
}

/// Fast localized range export (`preview_range`): crops `project` to `[start_us, end_us]`
/// and renders only that slice without touching the rest of the timeline.
pub fn export_project_range<F>(
    project: &Project,
    start_us: Micros,
    end_us: Micros,
    config: &ProjectExportConfig,
    progress_cb: F,
) -> Result<ExportReport, ExportError>
where
    F: FnMut(f32),
{
    let total_us = project.duration_us().max(0);
    let lo = start_us.clamp(0, total_us);
    let hi = end_us.clamp(lo, total_us);
    if hi <= lo {
        return Err(ExportError::EncodeFailed(format!(
            "invalid preview range [{:.3}s, {:.3}s] for timeline duration {:.3}s",
            lo as f64 / MICROS_PER_SEC as f64,
            hi as f64 / MICROS_PER_SEC as f64,
            total_us as f64 / MICROS_PER_SEC as f64,
        )));
    }
    let cropped = project.cropped_to_range(lo, hi);
    let mut range_cfg = config.clone();
    range_cfg.use_in_out = false;
    export_project(&cropped, &range_cfg, progress_cb)
}
