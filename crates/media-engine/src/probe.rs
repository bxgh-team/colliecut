use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ffmpeg_next::ffi;
use project_model::MediaKind;
use project_model::time::{FrameRate, Micros, Rational, pts_to_micros};
use thiserror::Error;

/// Transfer / color space classification for decoded video frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorSpace {
    Rec709,
    Bt2020Hlg,
    Bt2020Pq,
    Unknown,
}

/// Container and primary stream metadata extracted via FFmpeg probing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeInfo {
    pub duration_us: Micros,
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub video_codec: String,
    pub color_space: ColorSpace,
    pub has_audio: bool,
    pub audio_sample_rate: Option<u32>,
}

/// Unified media metadata for video, audio-only, and still image files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaProbeInfo {
    pub kind: MediaKind,
    pub duration_us: Micros,
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub has_audio: bool,
    pub color_space: ColorSpace,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
}

/// Errors produced while probing, opening, seeking, or decoding media files.
#[derive(Debug, Error)]
pub enum MediaError {
    #[error("failed to initialize FFmpeg: {0}")]
    FfmpegInit(String),

    #[error("failed to open media file '{path}': {source}")]
    OpenFailed {
        path: PathBuf,
        #[source]
        source: ffmpeg_next::Error,
    },

    #[error("no video stream found in '{0}'")]
    NoVideoStream(PathBuf),

    #[error("no video or audio stream found in '{0}'")]
    NoMediaStream(PathBuf),

    #[error("failed to decode image '{path}': {message}")]
    ImageFailed { path: PathBuf, message: String },

    #[error("video codec not found: {0}")]
    CodecNotFound(String),

    #[error("video decode failed: {0}")]
    DecodeFailed(String),

    #[error("unsupported decoded pixel format: {0}")]
    UnsupportedPixelFormat(i32),

    #[error("video seek failed: {0}")]
    SeekFailed(String),

    #[error("FFmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg_next::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Initializes FFmpeg libraries once per process.
pub(crate) fn ensure_ffmpeg_init() -> Result<(), MediaError> {
    match FFMPEG_INIT.get_or_init(|| ffmpeg_next::init().map_err(|e| e.to_string())) {
        Ok(()) => Ok(()),
        Err(msg) => Err(MediaError::FfmpegInit(msg.clone())),
    }
}

/// Maps an FFmpeg `AVColorTransferCharacteristic` to CollieCut's `ColorSpace`.
pub(crate) fn map_color_transfer(trc: ffi::AVColorTransferCharacteristic) -> ColorSpace {
    match trc {
        ffi::AVColorTransferCharacteristic::AVCOL_TRC_ARIB_STD_B67 => ColorSpace::Bt2020Hlg,
        ffi::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084 => ColorSpace::Bt2020Pq,
        _ => ColorSpace::Rec709,
    }
}

/// Probes container metadata, video stream geometry/FPS/color space, and optional audio metadata.
pub fn probe_file(path: &Path) -> Result<ProbeInfo, MediaError> {
    ensure_ffmpeg_init()?;
    let input = ffmpeg_next::format::input(path).map_err(|source| MediaError::OpenFailed {
        path: path.to_path_buf(),
        source,
    })?;
    let (info, _, _) = probe_from_input(&input, path)?;
    Ok(info)
}

const DEFAULT_IMAGE_DURATION_US: Micros = 5_000_000;
const DEFAULT_MEDIA_FPS: FrameRate = FrameRate { num: 30, den: 1 };

fn codec_name_from_params(params: &ffmpeg_next::codec::Parameters) -> String {
    unsafe {
        let par = params.as_ptr();
        let name_ptr = ffi::avcodec_get_name((*par).codec_id);
        if name_ptr.is_null() {
            "unknown".to_string()
        } else {
            CStr::from_ptr(name_ptr).to_string_lossy().into_owned()
        }
    }
}

/// Probes any supported media file (video, audio-only, or still image PNG/JPEG).
pub fn probe_media(path: &Path) -> Result<MediaProbeInfo, MediaError> {
    if crate::image_loader::is_image_extension(path) {
        let (width, height) = crate::image_loader::probe_image_dimensions(path)?;
        return Ok(MediaProbeInfo {
            kind: MediaKind::Image,
            duration_us: DEFAULT_IMAGE_DURATION_US,
            width,
            height,
            fps: DEFAULT_MEDIA_FPS,
            has_audio: false,
            color_space: ColorSpace::Rec709,
            video_codec: None,
            audio_codec: None,
        });
    }

    ensure_ffmpeg_init()?;
    let input = ffmpeg_next::format::input(path).map_err(|source| MediaError::OpenFailed {
        path: path.to_path_buf(),
        source,
    })?;

    let audio_stream = input.streams().best(ffmpeg_next::media::Type::Audio);
    let audio_codec = audio_stream
        .as_ref()
        .map(|s| codec_name_from_params(&s.parameters()));

    let has_real_video = input
        .streams()
        .best(ffmpeg_next::media::Type::Video)
        .is_some_and(|s| {
            let disposition = unsafe { (*s.as_ptr()).disposition };
            (disposition & ffi::AV_DISPOSITION_ATTACHED_PIC) == 0
        });

    if has_real_video {
        let (info, _, _) = probe_from_input(&input, path)?;
        return Ok(MediaProbeInfo {
            kind: MediaKind::Video,
            duration_us: info.duration_us,
            width: info.width,
            height: info.height,
            fps: info.fps,
            has_audio: info.has_audio,
            color_space: info.color_space,
            video_codec: Some(info.video_codec),
            audio_codec,
        });
    }

    if let Some(audio_s) = audio_stream {
        let tb = audio_s.time_base();
        let audio_tb = Rational {
            num: tb.numerator() as i64,
            den: tb.denominator() as i64,
        };
        let duration_us = extract_duration_us(&input, &audio_s, audio_tb);
        return Ok(MediaProbeInfo {
            kind: MediaKind::Audio,
            duration_us,
            width: 0,
            height: 0,
            fps: DEFAULT_MEDIA_FPS,
            has_audio: true,
            color_space: ColorSpace::Unknown,
            video_codec: None,
            audio_codec,
        });
    }

    Err(MediaError::NoMediaStream(path.to_path_buf()))
}

/// Extracts `ProbeInfo`, best video stream index, and video stream timebase from an open input.
pub(crate) fn probe_from_input(
    input: &ffmpeg_next::format::context::Input,
    path: &Path,
) -> Result<(ProbeInfo, usize, Rational), MediaError> {
    let video_stream = input
        .streams()
        .best(ffmpeg_next::media::Type::Video)
        .ok_or_else(|| MediaError::NoVideoStream(path.to_path_buf()))?;

    let video_stream_index = video_stream.index();
    let tb = video_stream.time_base();
    let stream_time_base = Rational {
        num: tb.numerator() as i64,
        den: tb.denominator() as i64,
    };

    let params = video_stream.parameters();
    let (width, height, color_space, video_codec) = unsafe {
        let par = params.as_ptr();
        let w = (*par).width.max(0) as u32;
        let h = (*par).height.max(0) as u32;
        let cs = map_color_transfer((*par).color_trc);
        let name_ptr = ffi::avcodec_get_name((*par).codec_id);
        let codec_name = if name_ptr.is_null() {
            "unknown".to_string()
        } else {
            CStr::from_ptr(name_ptr).to_string_lossy().into_owned()
        };
        (w, h, cs, codec_name)
    };

    let avg = video_stream.avg_frame_rate();
    let rate = video_stream.rate();
    let fps = if avg.numerator() > 0 && avg.denominator() > 0 {
        FrameRate {
            num: avg.numerator() as u32,
            den: avg.denominator() as u32,
        }
    } else if rate.numerator() > 0 && rate.denominator() > 0 {
        FrameRate {
            num: rate.numerator() as u32,
            den: rate.denominator() as u32,
        }
    } else {
        FrameRate { num: 30, den: 1 }
    };

    let duration_us = extract_duration_us(input, &video_stream, stream_time_base);

    let audio_stream = input.streams().best(ffmpeg_next::media::Type::Audio);
    let has_audio = audio_stream.is_some();
    let audio_sample_rate = audio_stream.and_then(|s| {
        let sr = unsafe { (*s.parameters().as_ptr()).sample_rate };
        (sr > 0).then_some(sr as u32)
    });

    let info = ProbeInfo {
        duration_us,
        width,
        height,
        fps,
        video_codec,
        color_space,
        has_audio,
        audio_sample_rate,
    };

    Ok((info, video_stream_index, stream_time_base))
}

fn extract_duration_us(
    input: &ffmpeg_next::format::context::Input,
    video_stream: &ffmpeg_next::Stream<'_>,
    stream_time_base: Rational,
) -> Micros {
    let container_dur = input.duration();
    if container_dur != ffi::AV_NOPTS_VALUE
        && container_dur >= 0
        && let Some(us) = pts_to_micros(
            container_dur,
            Rational {
                num: 1,
                den: ffi::AV_TIME_BASE as i64,
            },
        )
    {
        return us;
    }

    let stream_dur = video_stream.duration();
    if stream_dur != ffi::AV_NOPTS_VALUE
        && stream_dur >= 0
        && let Some(us) = pts_to_micros(stream_dur, stream_time_base)
    {
        return us;
    }

    0
}
