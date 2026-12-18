pub mod critique;
pub mod export;
pub mod player;
pub mod smart_export;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

pub use audio_engine;
use gpu_compositor::{
    BasicGrade, BlendMode, CompositorError, GpuCompositor, LayerEffects, LayerSource,
    LayerTransform, LookId, RasterizedText, RenderLayer, TextRasterizer, wgpu,
};
pub use gpu_compositor;
use media_engine::{
    DecodeBackend, DecodedFrame, MediaError, RgbaFrame, VideoDecoder, load_image_rgba,
    resolve_playback_path,
};
pub use media_engine;
use project_model::{
    AssetId, Clip, ClipKind, FitMode, LogProfile, Project, TransitionKind, time::Micros,
};
pub use project_model;
use tracing::warn;

pub use critique::{
    CritiqueIssue, CritiqueIssueKind, CritiqueReport, CritiqueSeverity, apply_self_critique_fixes,
    audit_project_visual_and_audio,
};
pub use export::{ProjectExportConfig, export_project, export_project_range};
pub use smart_export::{
    SmartExportReport, compute_smart_segments, default_smart_render_cache_dir,
    segment_content_hash, smart_export_project,
};
pub use player::{PlaybackTelemetry, TimelinePlaybackController, build_audio_tracks_from_project};

/// Maximum number of open [`VideoDecoder`] instances retained in [`TimelineDecoderPool`].
pub const MAX_OPEN_DECODERS: usize = 8;

/// Maximum number of decoded still images cached in [`TimelineDecoderPool`].
const MAX_CACHED_IMAGES: usize = 32;

/// Maximum forward sequential frames stepped via `next_frame()` before falling back to `seek_exact`.
/// Sized to cover up to 4.0x playback speed without triggering keyframe seeks.
const SEQUENTIAL_STEP_LIMIT_FRAMES: i64 = 8;

/// Maximum `next_frame()` calls allowed inside one sequential step (guards VFR streams).
const MAX_SEQUENTIAL_NEXT_CALLS: usize = 16;

/// Resolved CPU-side pixel payload for a single visual layer at a timeline timestamp.
#[derive(Debug, Clone)]
pub enum ResolvedLayerSource {
    Video(Arc<DecodedFrame>),
    Image(Arc<RgbaFrame>),
    Solid([f32; 4]),
    Text(Arc<RasterizedText>),
}

/// Fully resolved visual layer ready to submit to [`GpuCompositor`].
#[derive(Debug, Clone)]
pub struct ResolvedLayer {
    pub source: ResolvedLayerSource,
    pub opacity: f32,
    pub look: LookId,
    pub grade: BasicGrade,
    pub transform: LayerTransform,
    pub apply_aspect_fit: bool,
    pub effects: LayerEffects,
    pub blend_mode: BlendMode,
    pub log_profile: LogProfile,
    pub custom_lut_path: Option<String>,
}

/// All visual layers evaluated and decoded for one timeline timestamp.
#[derive(Debug, Clone)]
pub struct ResolvedFrame {
    pub timeline_pts_us: Micros,
    pub layers: Vec<ResolvedLayer>,
    pub primary_backend: Option<DecodeBackend>,
}

type DecoderKey = (AssetId, usize, usize);

struct DecoderEntry {
    path: PathBuf,
    decoder: VideoDecoder,
    last_pts_us: Option<Micros>,
    last_frame: Option<Arc<DecodedFrame>>,
    last_used: u64,
}

struct ImageCacheEntry {
    path: PathBuf,
    frame: Arc<RgbaFrame>,
    last_used: u64,
}

/// Bounded LRU decoder pool + still-image cache + OS-font text rasterizer for resolving timeline frames.
pub struct TimelineDecoderPool {
    backend: DecodeBackend,
    use_proxies: bool,
    proxy_dir: Option<PathBuf>,
    decoders: HashMap<DecoderKey, DecoderEntry>,
    images: HashMap<AssetId, ImageCacheEntry>,
    text_rasterizer: TextRasterizer,
    access_seq: u64,
}

impl TimelineDecoderPool {
    /// Creates an empty decoder pool using `backend` for video decoding.
    pub fn new(backend: DecodeBackend) -> Self {
        Self {
            backend,
            use_proxies: false,
            proxy_dir: None,
            decoders: HashMap::new(),
            images: HashMap::new(),
            text_rasterizer: TextRasterizer::new(),
            access_seq: 0,
        }
    }

    /// Toggles 720p proxy preference for live preview decoding (never enabled during final export).
    pub fn set_use_proxies(&mut self, enabled: bool) {
        if self.use_proxies != enabled {
            self.use_proxies = enabled;
            self.decoders.clear();
        }
    }

    /// Overrides the proxy cache directory (useful for isolated tests).
    pub fn set_proxy_dir(&mut self, dir: Option<PathBuf>) {
        self.proxy_dir = dir;
        self.decoders.clear();
    }

    /// Updates the preferred decode backend, clearing cached decoders if it changed.
    pub fn set_backend(&mut self, backend: DecodeBackend) {
        if self.backend != backend {
            self.backend = backend;
            self.decoders.clear();
        }
    }

    /// Drops all open FFmpeg video decoders.
    pub fn clear_decoders(&mut self) {
        self.decoders.clear();
    }

    /// Number of currently open video decoders in the bounded LRU pool.
    pub fn open_decoder_count(&self) -> usize {
        self.decoders.len()
    }

    fn next_seq(&mut self) -> u64 {
        self.access_seq = self.access_seq.wrapping_add(1);
        self.access_seq
    }

    fn load_image_cached(
        &mut self,
        asset_id: &AssetId,
        path: &Path,
    ) -> Result<Arc<RgbaFrame>, MediaError> {
        let seq = self.next_seq();
        if let Some(entry) = self.images.get_mut(asset_id)
            && entry.path == path
        {
            entry.last_used = seq;
            return Ok(Arc::clone(&entry.frame));
        }

        let loaded = Arc::new(load_image_rgba(path)?);
        if !self.images.contains_key(asset_id)
            && self.images.len() >= MAX_CACHED_IMAGES
            && let Some(lru_id) = self
                .images
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
        {
            self.images.remove(&lru_id);
        }
        self.images.insert(
            asset_id.clone(),
            ImageCacheEntry {
                path: path.to_path_buf(),
                frame: Arc::clone(&loaded),
                last_used: seq,
            },
        );
        Ok(loaded)
    }

    fn evict_lru_decoders(&mut self) {
        while self.decoders.len() > MAX_OPEN_DECODERS {
            let Some(lru_key) = self
                .decoders
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.decoders.remove(&lru_key);
        }
    }

    /// Evaluates active visual layers at `timeline_t_us`, decodes video layers (in parallel when
    /// `>= 2` video clips overlap such as V1+V2 or Cross-Dissolve), loads cached still images,
    /// and rasterizes text clips at `(canvas_w, canvas_h)`.
    pub fn resolve_frame_at(
        &mut self,
        project: &Project,
        timeline_t_us: Micros,
        canvas_w: u32,
        canvas_h: u32,
        sequential: bool,
    ) -> Result<ResolvedFrame, MediaError> {
        let active_layers = project.active_video_layers_at(timeline_t_us);
        let active_caption = project.active_caption_at(timeline_t_us);
        if active_layers.is_empty() && active_caption.is_none() {
            return Ok(ResolvedFrame {
                timeline_pts_us: timeline_t_us,
                layers: Vec::new(),
                primary_backend: None,
            });
        }

        struct VideoJob {
            layer_idx: usize,
            key: DecoderKey,
            path: PathBuf,
            source_time_us: Micros,
            allow_sequential: bool,
            existing: Option<DecoderEntry>,
        }

        let mut key_occurrences: HashMap<(AssetId, usize), usize> = HashMap::new();
        let mut video_jobs: Vec<VideoJob> = Vec::new();

        for (layer_idx, active) in active_layers.iter().enumerate() {
            if active.kind != ClipKind::Video {
                continue;
            }
            let Some(clip) = project.clip(&active.clip_id) else {
                continue;
            };
            let Some(asset_id) = clip.asset_id.as_ref() else {
                continue;
            };
            let Some(asset) = project.asset(asset_id) else {
                continue;
            };

            let base = (asset_id.clone(), active.track_index);
            let occ_ref = key_occurrences.entry(base).or_insert(0);
            let occurrence = *occ_ref;
            *occ_ref += 1;
            let key = (asset_id.clone(), active.track_index, occurrence);
            let path = resolve_playback_path(
                Path::new(&asset.path),
                self.use_proxies,
                self.proxy_dir.as_deref(),
            );

            let existing = self.decoders.remove(&key).filter(|entry| entry.path == path);

            video_jobs.push(VideoJob {
                layer_idx,
                key,
                path,
                source_time_us: active.source_time_us,
                allow_sequential: sequential
                    && !clip.reversed
                    && clip.speed_ramp.is_none()
                    && clip.freeze_frame_us.is_none(),
                existing,
            });
        }

        struct DecodedVideoResult {
            layer_idx: usize,
            key: DecoderKey,
            entry: DecoderEntry,
            frame: Option<Arc<DecodedFrame>>,
            backend: DecodeBackend,
        }

        let backend = self.backend;
        let decode_job = |job: VideoJob| -> Result<DecodedVideoResult, MediaError> {
            let mut entry = match job.existing {
                Some(entry) => entry,
                None => {
                    let decoder = VideoDecoder::open(&job.path, backend)?;
                    DecoderEntry {
                        path: job.path,
                        decoder,
                        last_pts_us: None,
                        last_frame: None,
                        last_used: 0,
                    }
                }
            };
            let active_backend = entry.decoder.active_backend();
            let frame = decode_entry_at(&mut entry, job.source_time_us, job.allow_sequential)?;
            Ok(DecodedVideoResult {
                layer_idx: job.layer_idx,
                key: job.key,
                entry,
                frame,
                backend: active_backend,
            })
        };

        let mut decoded_video: HashMap<usize, (Arc<DecodedFrame>, DecodeBackend)> =
            HashMap::with_capacity(video_jobs.len());

        let mut owner_jobs = Vec::new();
        let mut parallel_jobs = Vec::new();
        for job in video_jobs {
            let backend = job.existing.as_ref().map(|entry| entry.decoder.active_backend());
            if video_job_stays_on_owner_thread(backend) {
                owner_jobs.push(job);
            } else {
                parallel_jobs.push(job);
            }
        }
        // A single clip stays on this thread. Parallelism is only for already-open software
        // decoders; hardware and first-open jobs stay here so their FFmpeg contexts are never
        // created, used, or destroyed on another thread.
        let results = if parallel_jobs.is_empty() || owner_jobs.len() + parallel_jobs.len() < 2 {
            owner_jobs
                .into_iter()
                .chain(parallel_jobs)
                .map(decode_job)
                .collect()
        } else {
            thread::scope(|s| {
                let handles: Vec<_> = parallel_jobs
                    .into_iter()
                    .map(|job| s.spawn(move || decode_job(job)))
                    .collect();
                let mut combined: Vec<_> = owner_jobs.into_iter().map(decode_job).collect();
                for handle in handles {
                    combined.push(handle.join().unwrap_or_else(|_| {
                        Err(MediaError::DecodeFailed(
                            "parallel video decode thread panicked".to_string(),
                        ))
                    }));
                }
                combined
            })
        };
        let mut first_err: Option<MediaError> = None;
        for res in results {
            match res {
                Ok(mut item) => {
                    item.entry.last_used = self.next_seq();
                    self.decoders.insert(item.key, item.entry);
                    if let Some(frame) = item.frame {
                        decoded_video.insert(item.layer_idx, (frame, item.backend));
                    }
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        self.evict_lru_decoders();
        if let Some(err) = first_err {
            return Err(err);
        }

        let mut layers = Vec::with_capacity(active_layers.len());
        let mut primary_backend: Option<DecodeBackend> = None;

        for (layer_idx, active) in active_layers.iter().enumerate() {
            if active.opacity <= 0.0005 {
                continue;
            }
            let Some(clip) = project.clip(&active.clip_id) else {
                continue;
            };
            let (look, grade) = resolve_clip_color(clip);
            let mut transform = resolve_clip_transform(clip, timeline_t_us);
            let (effects, log_profile, custom_lut_path) =
                resolve_clip_effects_and_pipeline(clip, timeline_t_us, active.active_transition);
            let fit_mode = clip
                .effects
                .map(|e| e.fit_mode)
                .unwrap_or(FitMode::Fit);
            let blend_mode = clip
                .effects
                .map(|e| e.blend_mode)
                .unwrap_or(BlendMode::Normal);
            let canvas_aspect = (canvas_w.max(1) as f32) / (canvas_h.max(1) as f32);

            match active.kind {
                ClipKind::Video => {
                    if let Some((frame, dec_backend)) = decoded_video.remove(&layer_idx) {
                        if primary_backend.is_none() {
                            primary_backend = Some(dec_backend);
                        }
                        let src_aspect =
                            (frame.width.max(1) as f32) / (frame.height.max(1) as f32);
                        let cover_scale = (src_aspect / canvas_aspect)
                            .max(canvas_aspect / src_aspect)
                            .max(1.0);
                        match fit_mode {
                            FitMode::Fill => {
                                transform.scale *= cover_scale;
                            }
                            FitMode::ContainBlurredBg if (cover_scale - 1.0).abs() > 0.03 => {
                                let bg_fx = LayerEffects {
                                    blur_radius: 0.95,
                                    vignette: 0.55,
                                    ..Default::default()
                                };
                                let mut bg_grade = grade;
                                bg_grade.exposure = (bg_grade.exposure - 0.85).clamp(-2.0, 2.0);
                                bg_grade.contrast = (bg_grade.contrast * 1.06).clamp(0.5, 2.0);
                                layers.push(ResolvedLayer {
                                    source: ResolvedLayerSource::Video(Arc::clone(&frame)),
                                    opacity: active.opacity,
                                    look,
                                    grade: bg_grade,
                                    transform: LayerTransform {
                                        scale: cover_scale * 1.24,
                                        offset_x: 0.0,
                                        offset_y: 0.0,
                                    },
                                    apply_aspect_fit: true,
                                    effects: bg_fx,
                                    blend_mode: BlendMode::Normal,
                                    log_profile,
                                    custom_lut_path: custom_lut_path.clone(),
                                });
                            }
                            _ => {}
                        }
                        layers.push(ResolvedLayer {
                            source: ResolvedLayerSource::Video(frame),
                            opacity: active.opacity,
                            look,
                            grade,
                            transform,
                            apply_aspect_fit: true,
                            effects,
                            blend_mode,
                            log_profile,
                            custom_lut_path,
                        });
                    }
                }
                ClipKind::Image => {
                    let Some(asset_id) = clip.asset_id.as_ref() else {
                        continue;
                    };
                    let Some(asset) = project.asset(asset_id) else {
                        continue;
                    };
                    match self.load_image_cached(asset_id, Path::new(&asset.path)) {
                        Ok(img) => {
                            let src_aspect =
                                (img.width.max(1) as f32) / (img.height.max(1) as f32);
                            let cover_scale = (src_aspect / canvas_aspect)
                                .max(canvas_aspect / src_aspect)
                                .max(1.0);
                            match fit_mode {
                                FitMode::Fill => {
                                    transform.scale *= cover_scale;
                                }
                                FitMode::ContainBlurredBg if (cover_scale - 1.0).abs() > 0.03 => {
                                    let bg_fx = LayerEffects {
                                        blur_radius: 0.95,
                                        vignette: 0.55,
                                        ..Default::default()
                                    };
                                    let mut bg_grade = grade;
                                    bg_grade.exposure =
                                        (bg_grade.exposure - 0.85).clamp(-2.0, 2.0);
                                    bg_grade.contrast =
                                        (bg_grade.contrast * 1.06).clamp(0.5, 2.0);
                                    layers.push(ResolvedLayer {
                                        source: ResolvedLayerSource::Image(Arc::clone(&img)),
                                        opacity: active.opacity,
                                        look,
                                        grade: bg_grade,
                                        transform: LayerTransform {
                                            scale: cover_scale * 1.24,
                                            offset_x: 0.0,
                                            offset_y: 0.0,
                                        },
                                        apply_aspect_fit: true,
                                        effects: bg_fx,
                                        blend_mode: BlendMode::Normal,
                                        log_profile,
                                        custom_lut_path: custom_lut_path.clone(),
                                    });
                                }
                                _ => {}
                            }
                            layers.push(ResolvedLayer {
                                source: ResolvedLayerSource::Image(img),
                                opacity: active.opacity,
                                look,
                                grade,
                                transform,
                                apply_aspect_fit: true,
                                effects,
                                blend_mode,
                                log_profile,
                                custom_lut_path,
                            });
                        }
                        Err(err) => {
                            warn!(
                                path = %asset.path,
                                error = %err,
                                "failed to load still image layer; skipping"
                            );
                        }
                    }
                }
                ClipKind::Solid => {
                    layers.push(ResolvedLayer {
                        source: ResolvedLayerSource::Solid(clip.color.to_array()),
                        opacity: active.opacity,
                        look,
                        grade,
                        transform,
                        apply_aspect_fit: false,
                        effects,
                        blend_mode,
                        log_profile,
                        custom_lut_path,
                    });
                }
                ClipKind::Text => {
                    let raster = self.text_rasterizer.rasterize(&clip.text, canvas_w, canvas_h);
                    let local_s = (timeline_t_us.saturating_sub(clip.start_us) as f32) / 1_000_000.0;
                    let clip_dur_s = (clip.duration_us.max(100_000) as f32) / 1_000_000.0;
                    let mut text_opacity = active.opacity;
                    let mut text_transform = LayerTransform::default();
                    let mut text_fx = LayerEffects::default();
                    match clip.text.animation {
                        project_model::TextAnimation::None => {}
                        project_model::TextAnimation::FadeUp => {
                            let p = (local_s / 0.35).clamp(0.0, 1.0);
                            let ease = 1.0 - (1.0 - p).powi(3);
                            text_opacity *= ease;
                            text_transform.offset_y = (1.0 - ease) * 0.045;
                        }
                        project_model::TextAnimation::PopBounce => {
                            let p = (local_s / 0.38).clamp(0.0, 1.0);
                            let ease_op = (local_s / 0.14).clamp(0.0, 1.0);
                            // Overshoot spring curve peaking ~1.08 around p=0.6
                            let scale = if p < 0.65 {
                                let k = p / 0.65;
                                0.62 + (1.08 - 0.62) * (1.0 - (1.0 - k).powi(3))
                            } else {
                                let k = (p - 0.65) / 0.35;
                                1.08 - 0.08 * (1.0 - (1.0 - k).powi(2))
                            };
                            text_opacity *= ease_op;
                            text_transform.scale = scale;
                        }
                        project_model::TextAnimation::SlideLeft => {
                            let p = (local_s / 0.35).clamp(0.0, 1.0);
                            let ease = 1.0 - (1.0 - p).powi(3);
                            text_opacity *= ease;
                            text_transform.offset_x = (1.0 - ease) * 0.12;
                        }
                        project_model::TextAnimation::BlurReveal => {
                            let p = (local_s / 0.42).clamp(0.0, 1.0);
                            let ease = 1.0 - (1.0 - p).powi(2);
                            text_opacity *= ease;
                            text_fx.blur_radius = (1.0 - ease) * 0.55;
                        }
                        project_model::TextAnimation::ZoomIn => {
                            let fade = (local_s / 0.30).clamp(0.0, 1.0);
                            let drift = (local_s / clip_dur_s).clamp(0.0, 1.0);
                            text_opacity *= fade;
                            text_transform.scale = 0.90 + drift * 0.12;
                        }
                    }
                    layers.push(ResolvedLayer {
                        source: ResolvedLayerSource::Text(raster),
                        opacity: text_opacity,
                        look: LookId::None,
                        grade: BasicGrade::default(),
                        transform: text_transform,
                        apply_aspect_fit: false,
                        effects: text_fx,
                        blend_mode,
                        log_profile: LogProfile::None,
                        custom_lut_path: None,
                    });
                }
                ClipKind::Audio => {}
            }
        }

        // Composite active sequence caption track above all video/title layers so preview and
        // hardware export render identical word-highlighted outlined subtitles.
        if let Some(caption) = active_caption {
            let raster = self
                .text_rasterizer
                .rasterize_caption(&caption, canvas_w, canvas_h);
            layers.push(ResolvedLayer {
                source: ResolvedLayerSource::Text(raster),
                opacity: 1.0,
                look: LookId::None,
                grade: BasicGrade::default(),
                transform: LayerTransform::default(),
                apply_aspect_fit: false,
                effects: LayerEffects::default(),
                blend_mode: BlendMode::Normal,
                log_profile: LogProfile::None,
                custom_lut_path: None,
            });
        }

        Ok(ResolvedFrame {
            timeline_pts_us: timeline_t_us,
            layers,
            primary_backend,
        })
    }
}

/// Hardware and not-yet-opened decoders must stay on the playback thread.
///
/// VideoToolbox, D3D11VA, VAAPI, QSV, and CUDA contexts crash intermittently when they are
/// created, used, or destroyed on a different thread. That happens as soon as two video layers
/// overlap (cross-dissolve, PiP, stacked tracks) because those jobs used to be `thread::scope`'d
/// unconditionally. Already-open software decoders are safe to run in parallel.
pub(crate) fn video_job_stays_on_owner_thread(existing_backend: Option<DecodeBackend>) -> bool {
    !matches!(existing_backend, Some(DecodeBackend::Software))
}

fn resolve_clip_color(clip: &Clip) -> (LookId, BasicGrade) {
    match clip.grade.as_ref() {
        Some(g) => (LookId::from_name(&g.look), BasicGrade::from(g)),
        None => (LookId::None, BasicGrade::default()),
    }
}

fn resolve_clip_transform(clip: &Clip, timeline_t_us: Micros) -> LayerTransform {
    let local_us = timeline_t_us.saturating_sub(clip.start_us);
    let mut tf = match clip.transform.as_ref() {
        Some(t) => LayerTransform::from(&t.evaluate_at_us(local_us)),
        None => LayerTransform::default(),
    };
    if let Some(ref kf) = clip.keyframes {
        if let Some(s) = kf.scale.evaluate(local_us) {
            tf.scale = s.clamp(0.05, 8.0);
        }
        if let Some(x) = kf.x.evaluate(local_us) {
            tf.offset_x = x.clamp(-2.0, 2.0);
        }
        if let Some(y) = kf.y.evaluate(local_us) {
            tf.offset_y = y.clamp(-2.0, 2.0);
        }
    }
    tf
}

fn resolve_clip_effects_and_pipeline(
    clip: &Clip,
    timeline_t_us: Micros,
    active_transition: Option<(TransitionKind, f32)>,
) -> (LayerEffects, LogProfile, Option<String>) {
    let local_us = timeline_t_us.saturating_sub(clip.start_us);
    let mut fx = LayerEffects {
        time_sec: (timeline_t_us.max(0) as f32) / 1_000_000.0,
        ..Default::default()
    };

    if let Some(ref e) = clip.effects {
        fx.rotation_rad = e.rotation_deg.to_radians();
        fx.vignette = e.vignette;
        fx.film_grain = e.film_grain;
        fx.grain_seed = ((timeline_t_us / 16_667) % 10_000) as f32;
        fx.corner_radius = e.corner_radius;
        fx.blur_radius = e.blur_radius;
        fx.bloom = e.bloom;
        fx.chromatic_aberration = e.chromatic_aberration;
        fx.glitch = e.glitch;
        fx.light_leak = e.light_leak;
        fx.camera_shake = e.camera_shake;
        fx.vhs = e.vhs;
        fx.crop_rect = e.sanitized_crop_rect();
        fx.chroma_key_enabled = e.chroma_key_enabled;
        fx.chroma_key_rgb = [
            e.chroma_key_color.r,
            e.chroma_key_color.g,
            e.chroma_key_color.b,
        ];
        fx.chroma_key_tolerance = e.chroma_key_tolerance;
        fx.chroma_key_softness = e.chroma_key_softness;
        let regions = e.active_delogos_at(local_us);
        if let Some(d) = regions.first() {
            fx.delogo_mode = d.mode.shader_id();
            fx.delogo_rect = [d.x, d.y, d.w, d.h];
            fx.delogo_feather = d.feather;
        }
        for (i, d) in regions.iter().skip(1).take(3).enumerate() {
            fx.extra_delogo_rects[i] = [d.x, d.y, d.w, d.h];
            fx.extra_delogo_params[i] = [d.mode.shader_id() as f32, d.feather, 0.0, 0.0];
        }
    }

    if let Some(ref kf) = clip.keyframes
        && let Some(rot_deg) = kf.rotation_deg.evaluate(local_us)
    {
        fx.rotation_rad = rot_deg.to_radians();
    }

    if let Some((kind, p)) = active_transition {
        fx.transition_mode = kind.shader_id();
        fx.transition_progress = p;
    }

    let (log_profile, custom_lut_path) = match clip.color_pipeline.as_ref() {
        Some(cp) => {
            fx.lut_intensity = cp.lut_intensity.clamp(0.0, 1.0);
            (
                cp.log_profile,
                cp.custom_lut_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            )
        }
        None => (LogProfile::None, None),
    };

    (fx, log_profile, custom_lut_path)
}

fn decode_entry_at(
    entry: &mut DecoderEntry,
    source_time_us: Micros,
    sequential: bool,
) -> Result<Option<Arc<DecodedFrame>>, MediaError> {
    let target_us = source_time_us.max(0);
    let frame_dur_us = entry.decoder.probe_info().fps.frame_duration_us().max(1);
    let half_frame_us = (frame_dur_us / 2).max(1);

    if let (Some(last_pts), Some(last_frame)) = (entry.last_pts_us, entry.last_frame.as_ref()) {
        let delta = target_us - last_pts;
        // Reuse cached frame with zero decode when target lands within half a frame (or slightly
        // precedes last_pts during slow-motion < 1.0x or PTS quantization).
        if delta.abs() <= half_frame_us || (sequential && delta < 0 && -delta <= frame_dur_us) {
            return Ok(Some(Arc::clone(last_frame)));
        }

        // During sequential playback/export, step forward cheaply via next_frame() when slightly
        // ahead instead of paying for a full keyframe seek + preroll.
        if sequential && delta > 0 && delta <= frame_dur_us.saturating_mul(SEQUENTIAL_STEP_LIMIT_FRAMES)
        {
            for _ in 0..MAX_SEQUENTIAL_NEXT_CALLS {
                match entry.decoder.next_frame()? {
                    Some(frame) => {
                        let pts = frame.pts_us;
                        let arc = Arc::new(frame);
                        entry.last_pts_us = Some(pts);
                        entry.last_frame = Some(Arc::clone(&arc));
                        if pts.saturating_add(half_frame_us) >= target_us {
                            return Ok(Some(arc));
                        }
                    }
                    None => {
                        // Hold the tail frame cleanly on EOF (e.g. end of a cross-dissolve tail).
                        return Ok(entry.last_frame.clone());
                    }
                }
            }
            // Exhausted sequential next_frame() budget (e.g., dense VFR burst); fall through to exact seek.
        }
    }

    match entry.decoder.seek_exact(target_us)? {
        Some(frame) => {
            let pts = frame.pts_us;
            let arc = Arc::new(frame);
            entry.last_pts_us = Some(pts);
            entry.last_frame = Some(Arc::clone(&arc));
            Ok(Some(arc))
        }
        None => Ok(entry.last_frame.clone()),
    }
}

fn to_render_layers(frame: &ResolvedFrame) -> Vec<RenderLayer<'_>> {
    frame
        .layers
        .iter()
        .map(|layer| {
            let source = match &layer.source {
                ResolvedLayerSource::Video(decoded) => LayerSource::Video(decoded.as_ref()),
                ResolvedLayerSource::Image(img) => LayerSource::Rgba {
                    data: img.rgba.as_slice(),
                    width: img.width,
                    height: img.height,
                },
                ResolvedLayerSource::Solid(color) => LayerSource::Solid(*color),
                ResolvedLayerSource::Text(text) => LayerSource::Rgba {
                    data: text.rgba.as_slice(),
                    width: text.width,
                    height: text.height,
                },
            };
            RenderLayer {
                source,
                opacity: layer.opacity,
                look: layer.look,
                grade: layer.grade,
                transform: layer.transform,
                apply_aspect_fit: layer.apply_aspect_fit,
                effects: layer.effects,
                blend_mode: layer.blend_mode,
                log_profile: layer.log_profile,
                custom_lut_path: layer.custom_lut_path.as_deref(),
            }
        })
        .collect()
}

/// Renders a [`ResolvedFrame`] directly into an on-screen or preview `wgpu::TextureView`.
pub fn render_resolved_to_texture(
    compositor: &mut GpuCompositor,
    target_view: &wgpu::TextureView,
    width: u32,
    height: u32,
    frame: &ResolvedFrame,
) -> Result<(), CompositorError> {
    let layers = to_render_layers(frame);
    compositor.render_layers_to_texture(target_view, width, height, &layers)
}

/// Renders a [`ResolvedFrame`] offscreen into tightly-packed sRGB RGBA8 bytes.
pub fn render_resolved_offscreen_rgba(
    compositor: &mut GpuCompositor,
    width: u32,
    height: u32,
    frame: &ResolvedFrame,
) -> Result<Vec<u8>, CompositorError> {
    let layers = to_render_layers(frame);
    compositor.render_layers_offscreen_rgba(width, height, &layers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::{BlendMode, ClipEffects, Rgba, time::MICROS_PER_SEC};

    #[test]
    fn resolved_layer_propagates_blend_mode_to_render_layer() {
        let mut project = Project::new("BlendModePropagation");
        let v1 = project.video_tracks[0].id.clone();
        let v2 = project.video_tracks[1].id.clone();

        let base = project
            .insert_solid_clip(Rgba::new(0.4, 0.5, 0.6, 1.0), Some(&v1), 0, 2 * MICROS_PER_SEC)
            .expect("insert base");
        let top = project
            .insert_solid_clip(Rgba::new(0.8, 0.2, 0.1, 1.0), Some(&v2), 0, 2 * MICROS_PER_SEC)
            .expect("insert top");
        let _ = base;
        project.clip_mut(&top).unwrap().effects = Some(ClipEffects {
            blend_mode: BlendMode::Add,
            ..Default::default()
        });

        let mut pool = TimelineDecoderPool::new(DecodeBackend::Auto);
        let frame = pool
            .resolve_frame_at(&project, MICROS_PER_SEC, 640, 360, false)
            .expect("resolve solid frame");
        assert_eq!(frame.layers.len(), 2);
        assert_eq!(frame.layers[0].blend_mode, BlendMode::Normal);
        assert_eq!(frame.layers[1].blend_mode, BlendMode::Add);

        let render_layers = to_render_layers(&frame);
        assert_eq!(render_layers[0].blend_mode, BlendMode::Normal);
        assert_eq!(render_layers[1].blend_mode, BlendMode::Add);
    }

    #[test]
    fn overlapping_hardware_decoders_stay_on_the_owner_thread() {
        assert!(video_job_stays_on_owner_thread(None));
        assert!(video_job_stays_on_owner_thread(Some(DecodeBackend::VideoToolbox)));
        assert!(video_job_stays_on_owner_thread(Some(DecodeBackend::D3d11va)));
        assert!(video_job_stays_on_owner_thread(Some(DecodeBackend::Vaapi)));
        assert!(video_job_stays_on_owner_thread(Some(DecodeBackend::Cuda)));
        assert!(video_job_stays_on_owner_thread(Some(DecodeBackend::Qsv)));
        assert!(video_job_stays_on_owner_thread(Some(DecodeBackend::Auto)));
        assert!(!video_job_stays_on_owner_thread(Some(
            DecodeBackend::Software
        )));
    }

    #[test]
    fn delogo_window_gates_gpu_slots_without_detecting_pixels() {
        use project_model::{ClipKind, DelogoMode, DelogoRegion};

        let project = Project::new("DelogoWindow");
        let track = project.video_tracks[0].id.clone();
        let mut clip = Clip::new(track, ClipKind::Video, None, 1_000_000, 5_000_000);
        let mut subtitle = DelogoRegion::subtitle_band();
        subtitle.set_window_secs(0.0, 1.0);
        let mut watermark = DelogoRegion::default();
        watermark.set_window_secs(2.0, 4.0);
        let mut fx = ClipEffects::default();
        fx.set_delogos(&[subtitle, watermark]);
        clip.effects = Some(fx);

        let (early, _, _) = resolve_clip_effects_and_pipeline(&clip, 1_500_000, None);
        assert_eq!(early.delogo_mode, DelogoMode::EdgeInpaint.shader_id());
        assert!((early.delogo_rect[1] - subtitle.y).abs() < 1e-4);
        assert_eq!(early.extra_delogo_params[0][0], 0.0);

        let (late, _, _) = resolve_clip_effects_and_pipeline(&clip, 4_000_000, None);
        assert!((late.delogo_rect[0] - watermark.x).abs() < 1e-4);
        assert_eq!(late.extra_delogo_params[0][0], 0.0);

        let (gap, _, _) = resolve_clip_effects_and_pipeline(&clip, 2_500_000, None);
        assert_eq!(gap.delogo_mode, 0);
        assert_eq!(gap.extra_delogo_params[0][0], 0.0);

        fx.set_delogos(&[DelogoRegion::default()]);
        clip.effects = Some(fx);
        let (full, _, _) = resolve_clip_effects_and_pipeline(&clip, 5_000_000, None);
        assert_eq!(full.delogo_mode, DelogoMode::EdgeInpaint.shader_id());
    }
}
