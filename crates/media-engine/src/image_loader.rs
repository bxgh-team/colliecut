use std::path::Path;
use std::sync::Arc;

use image::ImageReader;

use crate::probe::MediaError;

/// Tightly-packed sRGB RGBA8 image frame loaded from a still image file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

/// Returns `true` when `path` has a supported still image extension (`.png`, `.jpg`, `.jpeg`).
pub fn is_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"))
}

/// Fast image header probe returning `(width, height)` without decoding full pixel buffers.
pub(crate) fn probe_image_dimensions(path: &Path) -> Result<(u32, u32), MediaError> {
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

/// Decodes a PNG or JPEG image at `path` into tightly-packed sRGB RGBA8 pixels.
pub fn load_image_rgba(path: &Path) -> Result<RgbaFrame, MediaError> {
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
