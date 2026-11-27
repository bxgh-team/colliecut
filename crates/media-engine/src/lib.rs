pub mod decoder;
pub mod probe;

pub use decoder::{DecodeBackend, DecodedFrame, PixelLayout, VideoDecoder};
pub use probe::{ColorSpace, MediaError, ProbeInfo, probe_file};
pub use project_model;

pub fn crate_ready() -> bool {
    true
}
