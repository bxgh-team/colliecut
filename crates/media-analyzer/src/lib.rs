//! Pure-Rust video quality analysis, FFT beat/BPM/bar detection, disk fingerprint cache,
//! and timestamped JPEG contact sheets.

pub mod cache;
pub mod contact_sheet;
pub mod fft;
pub mod music;
pub mod reframe;
pub mod scene_tags;
pub mod video;

use project_model::MediaKind;
use thiserror::Error;

pub use cache::{
    ANALYSIS_CACHE_VERSION, cache_file_path, default_cache_dir, fast_content_hash,
    file_fingerprint_hash, load_cached, store_cached,
};
pub use contact_sheet::{ContactSheetResult, make_contact_sheet, make_contact_sheet_with_grid};
pub use fft::{fft_radix2, hann_window, real_fft_magnitudes};
pub use music::{
    MusicAnalysis, analyze_music, analyze_music_pcm, downsample_stereo_48k_to_mono_22050,
};
pub use reframe::{
    ReframeReport, SubjectSample, auto_reframe_project, compute_frame_saliency_center,
    track_clip_subject,
};
pub use scene_tags::{
    FrameVisualCues, SceneTag, SceneTagReport, build_scene_tags_from_cues, extract_rgba_cues,
    tag_media_file,
};
pub use video::{ClipAnalysis, FrameMeasure, FrameSample, analyze_clip};

/// Errors produced while analyzing video, audio, or generating contact sheets.
#[derive(Debug, Error)]
pub enum AnalyzerError {
    #[error("media error: {0}")]
    Media(#[from] media_engine::MediaError),

    #[error("audio error: {0}")]
    Audio(#[from] audio_engine::AudioError),

    #[error("image error: {0}")]
    Image(#[from] image::ImageError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("unsupported media kind: {0:?}")]
    UnsupportedMediaKind(MediaKind),

    #[error("analysis failed: {0}")]
    AnalysisFailed(String),
}
