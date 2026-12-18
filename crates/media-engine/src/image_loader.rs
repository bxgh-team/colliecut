use std::path::Path;
use std::sync::Arc;

use image::ImageReader;

use crate::decoder::{MAX_DECODED_FRAME_DIMENSION, decoded_frame_dimensions_supported};
use crate::probe::MediaError;

/// Tightly-packed sRGB RGBA8 image frame loaded from a still image file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

/// Returns `true` when `path` has a supported still image extension (`.png`, `.jpg`, `.jpeg`, `.svg`, `.svgz`).
pub fn is_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "svg" | "svgz"
            )
        })
}

/// Fast image header probe returning `(width, height)` without decoding full pixel buffers.
pub(crate) fn probe_image_dimensions(path: &Path) -> Result<(u32, u32), MediaError> {
    if crate::svg_loader::is_svg_extension(path) {
        return crate::svg_loader::probe_svg_dimensions(path);
    }
    let reader = ImageReader::open(path)?
        .with_guessed_format()
        .map_err(MediaError::Io)?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|err| MediaError::ImageFailed {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
    if width == 0 || height == 0 {
        return Err(MediaError::ImageFailed {
            path: path.to_path_buf(),
            message: format!("invalid image dimensions {width}x{height}"),
        });
    }
    Ok((width, height))
}

/// Decodes a PNG, JPEG, or vector SVG/SVGZ image at `path` into tightly-packed straight sRGB RGBA8 pixels.
pub fn load_image_rgba(path: &Path) -> Result<RgbaFrame, MediaError> {
    if crate::svg_loader::is_svg_extension(path) {
        return crate::svg_loader::load_svg_rgba(path, None, None);
    }
    // Reject absurd headers before `image` allocates the full bitmap. A 100k×100k PNG
    // otherwise OOM-kills the process while the media bin or timeline is decoding it.
    let (width, height) = probe_image_dimensions(path)?;
    if !decoded_frame_dimensions_supported(width, height) {
        return Err(MediaError::ImageFailed {
            path: path.to_path_buf(),
            message: format!(
                "image {width}x{height} exceeds maximum {MAX_DECODED_FRAME_DIMENSION}px"
            ),
        });
    }
    let reader = ImageReader::open(path)?
        .with_guessed_format()
        .map_err(MediaError::Io)?;
    let decoded = reader.decode().map_err(|err| MediaError::ImageFailed {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err(MediaError::ImageFailed {
            path: path.to_path_buf(),
            message: format!("invalid decoded image dimensions {width}x{height}"),
        });
    }
    Ok(RgbaFrame {
        width,
        height,
        rgba: Arc::new(rgba.into_raw()),
    })
}
