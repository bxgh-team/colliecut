pub mod decoder;
pub mod probe;
pub mod scheduler;
pub mod scrub_cache;

pub use decoder::{DecodeBackend, DecodedFrame, PixelLayout, VideoDecoder};
pub use probe::{ColorSpace, MediaError, ProbeInfo, probe_file};
pub use project_model;
pub use scheduler::{FrameScheduler, PreviewScale, ScheduledTrack};
pub use scrub_cache::{ScrubCache, ScrubThumb};

pub fn crate_ready() -> bool {
    true
}
