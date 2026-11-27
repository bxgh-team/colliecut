use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::OnceLock;

use ffmpeg_next::ffi;
use ffmpeg_next::format::sample::{Sample, Type as SampleType};
use ffmpeg_next::software::resampling;
use ffmpeg_next::{ChannelLayout, Error as FfmpegError, frame, media};
use thiserror::Error;

/// Canonical output sample rate produced by [`decode_audio_48k_stereo`].
pub const TARGET_SAMPLE_RATE: u32 = 48_000;

/// Canonical output channel count (stereo L/R).
pub const TARGET_CHANNELS: usize = 2;

/// Errors returned while initializing FFmpeg or decoding/resampling audio streams.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("failed to initialize FFmpeg: {0}")]
    FfmpegInit(String),

    #[error("failed to open media file '{path}': {source}")]
    OpenFailed {
        path: PathBuf,
        #[source]
        source: FfmpegError,
    },

    #[error("audio decode failed: {0}")]
    DecodeFailed(String),

    #[error("audio resample failed: {0}")]
    ResampleFailed(String),

    #[error("FFmpeg error: {0}")]
    Ffmpeg(#[from] FfmpegError),
}

static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();

fn ensure_ffmpeg_init() -> Result<(), AudioError> {
    match FFMPEG_INIT.get_or_init(|| ffmpeg_next::init().map_err(|e| e.to_string())) {
        Ok(()) => Ok(()),
        Err(msg) => Err(AudioError::FfmpegInit(msg.clone())),
    }
}

fn is_eagain(err: &FfmpegError) -> bool {
    matches!(err, FfmpegError::Other { errno } if *errno == ffi::EAGAIN)
}

fn resolve_channel_layout(frame: &frame::Audio) -> ChannelLayout {
    let layout = frame.channel_layout();
    if !layout.is_empty() && layout.channels() > 0 {
        return layout;
    }
    let ch = frame.channels().max(1) as i32;
    let default_layout = ChannelLayout::default(ch);
    if !default_layout.is_empty() && default_layout.channels() > 0 {
        default_layout
    } else {
        ChannelLayout::STEREO
    }
}

fn convert_and_append(
    resampler: &mut resampling::Context,
    input: Option<&frame::Audio>,
    out: &mut Vec<f32>,
) -> Result<usize, AudioError> {
    let mut resampled = frame::Audio::empty();
    resampled.set_format(Sample::F32(SampleType::Packed));
    resampled.set_channel_layout(ChannelLayout::STEREO);
    resampled.set_rate(TARGET_SAMPLE_RATE);

    let in_ptr = match input {
        Some(f) => unsafe { f.as_ptr() },
        None => ptr::null(),
    };

    // SAFETY: `resampler` is valid and `resampled` has format/layout/rate configured with an
    // unallocated buffer so `swr_convert_frame` allocates exact capacity for all output samples.
    let rc = unsafe {
        ffi::swr_convert_frame(resampler.as_mut_ptr(), resampled.as_mut_ptr(), in_ptr)
    };
    if rc < 0 {
        return Err(AudioError::ResampleFailed(FfmpegError::from(rc).to_string()));
    }

    let nb_samples = resampled.samples();
    if nb_samples > 0 {
        let total_floats = nb_samples * TARGET_CHANNELS;
        // SAFETY: `resampled` is `AV_SAMPLE_FMT_FLT` packed stereo with `nb_samples` frames.
        unsafe {
            let ptr_data = (*resampled.as_ptr()).data[0] as *const f32;
            if ptr_data.is_null() {
                return Err(AudioError::ResampleFailed(
                    "swr_convert_frame returned null sample buffer".to_string(),
                ));
            }
            let samples = std::slice::from_raw_parts(ptr_data, total_floats);
            out.extend_from_slice(samples);
        }
    }
    Ok(nb_samples)
}

fn flush_resampler(resampler: &mut resampling::Context, out: &mut Vec<f32>) -> Result<(), AudioError> {
    while convert_and_append(resampler, None, out)? > 0 {}
    Ok(())
}

/// Decodes the primary audio stream of `path` into interleaved 48 kHz `f32` stereo samples.
///
/// Returns `Ok(Vec::new())` when the container has no audio stream.
pub fn decode_audio_48k_stereo(path: &Path) -> Result<Vec<f32>, AudioError> {
    ensure_ffmpeg_init()?;

    let mut ictx = ffmpeg_next::format::input(path).map_err(|source| AudioError::OpenFailed {
        path: path.to_path_buf(),
        source,
    })?;

    let stream = match ictx.streams().best(media::Type::Audio) {
        Some(s) => s,
        None => return Ok(Vec::new()),
    };
    let audio_stream_index = stream.index();

    let decoder_ctx = ffmpeg_next::codec::context::Context::from_parameters(stream.parameters())?;
    let mut decoder = decoder_ctx.decoder().audio()?;

    let mut resampler: Option<resampling::Context> = None;
    let mut out = Vec::new();
    let mut decoded = frame::Audio::empty();

    let mut process_decoded_frames =
        |decoder: &mut ffmpeg_next::decoder::Audio,
         resampler: &mut Option<resampling::Context>,
         out: &mut Vec<f32>|
         -> Result<(), AudioError> {
            loop {
                match decoder.receive_frame(&mut decoded) {
                    Ok(()) => {
                        if decoded.samples() == 0 || decoded.rate() == 0 {
                            continue;
                        }
                        let src_fmt = decoded.format();
                        let src_rate = decoded.rate();
                        let src_layout = resolve_channel_layout(&decoded);
                        if decoded.channel_layout().is_empty() {
                            decoded.set_channel_layout(src_layout);
                        }

                        let needs_new = match resampler.as_ref() {
                            Some(r) => {
                                let inp = r.input();
                                inp.format != src_fmt
                                    || inp.channel_layout != src_layout
                                    || inp.rate != src_rate
                            }
                            None => true,
                        };

                        if needs_new {
                            if let Some(prev) = resampler.as_mut() {
                                flush_resampler(prev, out)?;
                            }
                            let ctx = resampling::Context::get(
                                src_fmt,
                                src_layout,
                                src_rate,
                                Sample::F32(SampleType::Packed),
                                ChannelLayout::STEREO,
                                TARGET_SAMPLE_RATE,
                            )?;
                            *resampler = Some(ctx);
                        }

                        if let Some(r) = resampler.as_mut() {
                            convert_and_append(r, Some(&decoded), out)?;
                        }
                    }
                    Err(FfmpegError::Eof) => break,
                    Err(ref e) if is_eagain(e) => break,
                    Err(e) => return Err(AudioError::DecodeFailed(e.to_string())),
                }
            }
            Ok(())
        };

    for (pkt_stream, packet) in ictx.packets() {
        if pkt_stream.index() != audio_stream_index {
            continue;
        }
        loop {
            match decoder.send_packet(&packet) {
                Ok(()) => break,
                Err(ref e) if is_eagain(e) => {
                    process_decoded_frames(&mut decoder, &mut resampler, &mut out)?;
                }
                Err(e) => return Err(AudioError::DecodeFailed(e.to_string())),
            }
        }
        process_decoded_frames(&mut decoder, &mut resampler, &mut out)?;
    }

    match decoder.send_eof() {
        Ok(()) | Err(FfmpegError::Eof) => {}
        Err(e) => return Err(AudioError::DecodeFailed(e.to_string())),
    }
    process_decoded_frames(&mut decoder, &mut resampler, &mut out)?;

    if let Some(mut r) = resampler {
        flush_resampler(&mut r, &mut out)?;
    }

    Ok(out)
}
