pub mod decoder;
pub mod exporter;
pub mod image_loader;
pub mod probe;
pub mod proxy;
pub mod scheduler;
pub mod scrub_cache;
pub mod waveform;

pub use decoder::{DecodeBackend, DecodedFrame, PixelLayout, VideoDecoder};
pub use exporter::{
    ExportCodec, ExportConfig, ExportError, ExportQuality, ExportReport, concat_mp4_segments,
    export_clip, select_lgpl_encoder,
};
pub use image_loader::{RgbaFrame, is_image_extension, load_image_rgba};
pub use probe::{ColorSpace, MediaError, MediaProbeInfo, ProbeInfo, probe_file, probe_media};
pub use project_model;
pub use proxy::{
    PROXY_MAX_HEIGHT, default_proxy_dir, generate_720p_proxy, needs_proxy, proxy_path_for,
    resolve_playback_path,
};
pub use scheduler::{FrameScheduler, PreviewScale, ScheduledTrack};
pub use scrub_cache::{ScrubCache, ScrubThumb};
pub use waveform::extract_waveform_peaks;

pub fn crate_ready() -> bool {
    true
}
