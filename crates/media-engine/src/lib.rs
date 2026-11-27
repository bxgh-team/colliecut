pub mod decoder;
pub mod exporter;
pub mod probe;
pub mod scheduler;
pub mod scrub_cache;

pub use decoder::{DecodeBackend, DecodedFrame, PixelLayout, VideoDecoder};
pub use exporter::{
    ExportCodec, ExportConfig, ExportError, ExportQuality, ExportReport, export_clip,
    select_lgpl_encoder,
};
pub use probe::{ColorSpace, MediaError, ProbeInfo, probe_file};
pub use project_model;
pub use scheduler::{FrameScheduler, PreviewScale, ScheduledTrack};
pub use scrub_cache::{ScrubCache, ScrubThumb};

pub fn crate_ready() -> bool {
    true
}
