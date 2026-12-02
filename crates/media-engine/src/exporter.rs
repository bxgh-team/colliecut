use std::ffi::{CStr, CString, c_int, c_void};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::ptr;

use audio_engine::{AudioTrackSource, MasterBusMixer};
use ffmpeg_next::ffi;
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};
use thiserror::Error;
use tracing::{debug, info};

use crate::probe::ensure_ffmpeg_init;

const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: usize = 2;
const AUDIO_BIT_RATE: i64 = 192_000;
const WAV_CHUNK_FRAMES: usize = 4_096;

/// Hard legal blocklist: GPL encoders must never be probed, selected, or opened.
const FORBIDDEN_GPL_ENCODERS: &[&str] = &["libx264", "libx264rgb", "libx265"];

/// Output container/codec target for [`export_clip`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportCodec {
    H264,
    Hevc,
    Wav,
}

/// Bitrate quality tier for video export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportQuality {
    High,
    Web,
}

/// Configuration describing an export job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportConfig {
    pub output_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub codec: ExportCodec,
    pub quality: ExportQuality,
    pub start_us: Micros,
    pub end_us: Micros,
}

/// Errors returned during LGPL encoder selection or media export.
#[derive(Debug, Error)]
pub enum ExportError {
    #[error("HEVC hardware encoder unavailable: {0}")]
    HevcHardwareUnavailable(String),

    #[error("media encode failed: {0}")]
    EncodeFailed(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Summary returned upon successful export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    pub encoder_name: String,
    pub frames_written: u64,
    pub output_bytes: u64,
}

/// RAII guard for `AVFormatContext*` opened for output muxing.
struct OwnedFormatContext {
    ptr: *mut ffi::AVFormatContext,
    io_opened: bool,
}

impl OwnedFormatContext {
    fn alloc_mp4(path_c: &CString) -> Result<Self, ExportError> {
        let mut ptr: *mut ffi::AVFormatContext = ptr::null_mut();
        let fmt_name = c"mp4";
        let ret = unsafe {
            ffi::avformat_alloc_output_context2(
                &mut ptr,
                ptr::null(),
                fmt_name.as_ptr(),
                path_c.as_ptr(),
            )
        };
        if ret < 0 || ptr.is_null() {
            return Err(ExportError::EncodeFailed(format!(
                "avformat_alloc_output_context2 failed: {}",
                ffmpeg_err(ret)
            )));
        }
        Ok(Self {
            ptr,
            io_opened: false,
        })
    }

    fn as_mut_ptr(&mut self) -> *mut ffi::AVFormatContext {
        self.ptr
    }

    fn needs_global_header(&self) -> bool {
        unsafe {
            let oformat = (*self.ptr).oformat;
            !oformat.is_null() && ((*oformat).flags & (ffi::AVFMT_GLOBALHEADER as c_int)) != 0
        }
    }

    fn open_io(&mut self, path_c: &CString) -> Result<(), ExportError> {
        unsafe {
            let oformat = (*self.ptr).oformat;
            if oformat.is_null() {
                return Err(ExportError::EncodeFailed(
                    "output format context has null oformat".to_string(),
                ));
            }
            if ((*oformat).flags & (ffi::AVFMT_NOFILE as c_int)) != 0 {
                return Ok(());
            }
            let ret = ffi::avio_open(&mut (*self.ptr).pb, path_c.as_ptr(), ffi::AVIO_FLAG_WRITE);
            if ret < 0 {
                return Err(ExportError::EncodeFailed(format!(
                    "avio_open failed: {}",
                    ffmpeg_err(ret)
                )));
            }
            self.io_opened = true;
        }
        Ok(())
    }

    fn close_io(&mut self) -> Result<(), ExportError> {
        if self.io_opened && !self.ptr.is_null() {
            self.io_opened = false;
            let ret = unsafe { ffi::avio_closep(&mut (*self.ptr).pb) };
            if ret < 0 {
                return Err(ExportError::EncodeFailed(format!(
                    "avio_closep failed: {}",
                    ffmpeg_err(ret)
                )));
            }
        }
        Ok(())
    }
}

impl Drop for OwnedFormatContext {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            if self.io_opened {
                unsafe {
                    ffi::avio_closep(&mut (*self.ptr).pb);
                }
                self.io_opened = false;
            }
            unsafe {
                ffi::avformat_free_context(self.ptr);
            }
            self.ptr = ptr::null_mut();
        }
    }
}

/// RAII guard for `AVCodecContext*`.
struct OwnedCodecContext(*mut ffi::AVCodecContext);

impl OwnedCodecContext {
    fn alloc(codec: *const ffi::AVCodec) -> Result<Self, ExportError> {
        let ptr = unsafe { ffi::avcodec_alloc_context3(codec) };
        if ptr.is_null() {
            return Err(ExportError::EncodeFailed(
                "avcodec_alloc_context3 returned null".to_string(),
            ));
        }
        Ok(Self(ptr))
    }

    fn as_mut_ptr(&mut self) -> *mut ffi::AVCodecContext {
        self.0
    }

    fn as_ptr(&self) -> *const ffi::AVCodecContext {
        self.0
    }
}

impl Drop for OwnedCodecContext {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ffi::avcodec_free_context(&mut self.0);
            }
        }
    }
}

/// RAII guard for `AVFrame*`.
struct OwnedFrame(*mut ffi::AVFrame);

impl OwnedFrame {
    fn new() -> Result<Self, ExportError> {
        let ptr = unsafe { ffi::av_frame_alloc() };
        if ptr.is_null() {
            return Err(ExportError::EncodeFailed(
                "av_frame_alloc returned null".to_string(),
            ));
        }
        Ok(Self(ptr))
    }

    fn as_mut_ptr(&mut self) -> *mut ffi::AVFrame {
        self.0
    }
}

impl Drop for OwnedFrame {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ffi::av_frame_free(&mut self.0);
            }
        }
    }
}

/// RAII guard for `AVPacket*`.
struct OwnedPacket(*mut ffi::AVPacket);

impl OwnedPacket {
    fn new() -> Result<Self, ExportError> {
        let ptr = unsafe { ffi::av_packet_alloc() };
        if ptr.is_null() {
            return Err(ExportError::EncodeFailed(
                "av_packet_alloc returned null".to_string(),
            ));
        }
        Ok(Self(ptr))
    }

    fn as_mut_ptr(&mut self) -> *mut ffi::AVPacket {
        self.0
    }

    fn unref(&mut self) {
        unsafe {
            ffi::av_packet_unref(self.0);
        }
    }
}

impl Drop for OwnedPacket {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ffi::av_packet_free(&mut self.0);
            }
        }
    }
}

/// RAII guard for `SwsContext*`.
struct OwnedSwsContext(*mut ffi::SwsContext);

impl OwnedSwsContext {
    fn new(
        width: c_int,
        height: c_int,
        dst_fmt: ffi::AVPixelFormat,
    ) -> Result<Self, ExportError> {
        let ptr = unsafe {
            ffi::sws_getContext(
                width,
                height,
                ffi::AVPixelFormat::AV_PIX_FMT_RGBA,
                width,
                height,
                dst_fmt,
                ffi::SwsFlags::SWS_BILINEAR as c_int,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ptr.is_null() {
            return Err(ExportError::EncodeFailed(
                "sws_getContext returned null".to_string(),
            ));
        }

        // Configure RGB -> Rec.709 limited-range YUV conversion coefficients.
        unsafe {
            let coeffs = ffi::sws_getCoefficients(ffi::SWS_CS_ITU709 as c_int);
            if !coeffs.is_null() {
                ffi::sws_setColorspaceDetails(
                    ptr,
                    coeffs,
                    1, // full-range RGBA source
                    coeffs,
                    0, // limited-range MPEG YUV destination
                    0,
                    1 << 16,
                    1 << 16,
                );
            }
        }

        Ok(Self(ptr))
    }

    fn as_mut_ptr(&mut self) -> *mut ffi::SwsContext {
        self.0
    }
}

impl Drop for OwnedSwsContext {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ffi::sws_freeContext(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

/// RAII guard for `AVDictionary*`.
struct OwnedDictionary(*mut ffi::AVDictionary);

impl OwnedDictionary {
    fn new() -> Self {
        Self(ptr::null_mut())
    }

    fn set(&mut self, key: &CStr, value: &CStr) -> Result<(), ExportError> {
        let ret = unsafe { ffi::av_dict_set(&mut self.0, key.as_ptr(), value.as_ptr(), 0) };
        if ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "av_dict_set failed: {}",
                ffmpeg_err(ret)
            )));
        }
        Ok(())
    }

    fn as_mut_ptr_ptr(&mut self) -> *mut *mut ffi::AVDictionary {
        &mut self.0
    }
}

impl Drop for OwnedDictionary {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ffi::av_dict_free(&mut self.0);
            }
        }
    }
}

fn ffmpeg_err(code: c_int) -> String {
    ffmpeg_next::Error::from(code).to_string()
}

fn is_forbidden_gpl(name: &str) -> bool {
    FORBIDDEN_GPL_ENCODERS
        .iter()
        .any(|&blocked| blocked.eq_ignore_ascii_case(name))
}

fn h264_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &["h264_qsv", "h264_mf", "h264_nvenc", "h264_amf", "libopenh264"]
    }
    #[cfg(target_os = "macos")]
    {
        &["h264_videotoolbox", "libopenh264"]
    }
    #[cfg(target_os = "linux")]
    {
        &["h264_vaapi", "h264_nvenc", "libopenh264"]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        &["libopenh264"]
    }
}

fn hevc_hw_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &["hevc_qsv", "hevc_mf", "hevc_nvenc", "hevc_amf"]
    }
    #[cfg(target_os = "macos")]
    {
        &["hevc_videotoolbox"]
    }
    #[cfg(target_os = "linux")]
    {
        &["hevc_vaapi", "hevc_nvenc"]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        &[]
    }
}

/// Returns preferred software upload pixel formats supported by `codec` in priority order.
fn candidate_pixel_formats(
    encoder_name: &str,
    codec: *const ffi::AVCodec,
) -> Vec<ffi::AVPixelFormat> {
    let mut supported: Vec<ffi::AVPixelFormat> = Vec::new();
    unsafe {
        let mut out_ptr: *const c_void = ptr::null();
        let mut count: c_int = 0;
        let ret = ffi::avcodec_get_supported_config(
            ptr::null(),
            codec,
            ffi::AVCodecConfig::AV_CODEC_CONFIG_PIX_FORMAT,
            0,
            &mut out_ptr,
            &mut count,
        );
        if ret >= 0 && !out_ptr.is_null() && count > 0 {
            let fmts = std::slice::from_raw_parts(out_ptr as *const ffi::AVPixelFormat, count as usize);
            supported.extend_from_slice(fmts);
        }
    }

    let preferred = if encoder_name == "libopenh264" {
        [
            ffi::AVPixelFormat::AV_PIX_FMT_YUV420P,
            ffi::AVPixelFormat::AV_PIX_FMT_NV12,
        ]
    } else {
        [
            ffi::AVPixelFormat::AV_PIX_FMT_NV12,
            ffi::AVPixelFormat::AV_PIX_FMT_YUV420P,
        ]
    };

    if supported.is_empty() {
        return preferred.to_vec();
    }

    let filtered: Vec<ffi::AVPixelFormat> = preferred
        .into_iter()
        .filter(|fmt| supported.contains(fmt))
        .collect();
    if filtered.is_empty() {
        preferred.to_vec()
    } else {
        filtered
    }
}

fn configure_video_context(
    ctx: *mut ffi::AVCodecContext,
    width: u32,
    height: u32,
    fps: FrameRate,
    pix_fmt: ffi::AVPixelFormat,
    bit_rate: i64,
    global_header: bool,
) {
    unsafe {
        (*ctx).width = width as c_int;
        (*ctx).height = height as c_int;
        (*ctx).pix_fmt = pix_fmt;
        (*ctx).time_base = ffi::AVRational {
            num: fps.den as c_int,
            den: fps.num as c_int,
        };
        (*ctx).framerate = ffi::AVRational {
            num: fps.num as c_int,
            den: fps.den as c_int,
        };
        (*ctx).bit_rate = bit_rate;
        (*ctx).gop_size = ((fps.num as f64 / fps.den as f64).round() as c_int).clamp(1, 240);
        (*ctx).max_b_frames = 0;
        (*ctx).color_primaries = ffi::AVColorPrimaries::AVCOL_PRI_BT709;
        (*ctx).color_trc = ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        (*ctx).colorspace = ffi::AVColorSpace::AVCOL_SPC_BT709;
        (*ctx).color_range = ffi::AVColorRange::AVCOL_RANGE_MPEG;
        if global_header {
            (*ctx).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
        }
    }
}

struct OpenedVideoEncoder {
    name: String,
    pix_fmt: ffi::AVPixelFormat,
    ctx: OwnedCodecContext,
}

fn try_open_video_encoder(
    name: &str,
    width: u32,
    height: u32,
    fps: FrameRate,
    bit_rate: i64,
    global_header: bool,
) -> Result<OpenedVideoEncoder, String> {
    if is_forbidden_gpl(name) {
        return Err(format!("refusing forbidden GPL encoder '{name}'"));
    }

    let c_name = CString::new(name).map_err(|_| format!("invalid encoder name '{name}'"))?;
    let codec = unsafe { ffi::avcodec_find_encoder_by_name(c_name.as_ptr()) };
    if codec.is_null() {
        return Err(format!("encoder '{name}' not built into FFmpeg"));
    }

    let mut last_err = String::new();
    for pix_fmt in candidate_pixel_formats(name, codec) {
        let mut ctx = OwnedCodecContext::alloc(codec).map_err(|e| e.to_string())?;
        configure_video_context(
            ctx.as_mut_ptr(),
            width,
            height,
            fps,
            pix_fmt,
            bit_rate,
            global_header,
        );
        let ret = unsafe { ffi::avcodec_open2(ctx.as_mut_ptr(), codec, ptr::null_mut()) };
        if ret >= 0 {
            debug!(
                encoder = name,
                ?pix_fmt,
                width,
                height,
                bit_rate,
                global_header,
                "opened LGPL video encoder"
            );
            return Ok(OpenedVideoEncoder {
                name: name.to_string(),
                pix_fmt,
                ctx,
            });
        }
        last_err = ffmpeg_err(ret);
    }

    Err(format!("avcodec_open2 failed for '{name}': {last_err}"))
}

fn open_lgpl_video_encoder(
    codec: ExportCodec,
    width: u32,
    height: u32,
    fps: FrameRate,
    bit_rate: i64,
    global_header: bool,
) -> Result<OpenedVideoEncoder, ExportError> {
    ensure_ffmpeg_init().map_err(|e| ExportError::EncodeFailed(e.to_string()))?;

    let candidates = match codec {
        ExportCodec::H264 => h264_candidates(),
        ExportCodec::Hevc => hevc_hw_candidates(),
        ExportCodec::Wav => {
            return Err(ExportError::EncodeFailed(
                "WAV export does not use a video encoder".to_string(),
            ));
        }
    };

    let mut failures = Vec::new();
    for &candidate in candidates {
        if is_forbidden_gpl(candidate) {
            continue;
        }
        match try_open_video_encoder(candidate, width, height, fps, bit_rate, global_header) {
            Ok(opened) => {
                info!(
                    encoder = %opened.name,
                    ?codec,
                    width,
                    height,
                    "selected strict-LGPL video encoder"
                );
                return Ok(opened);
            }
            Err(reason) => {
                debug!(encoder = candidate, reason = %reason, "encoder candidate skipped");
                failures.push(format!("{candidate}: {reason}"));
            }
        }
    }

    let detail = if failures.is_empty() {
        "no LGPL candidates configured for this platform".to_string()
    } else {
        failures.join("; ")
    };

    match codec {
        ExportCodec::Hevc => Err(ExportError::HevcHardwareUnavailable(detail)),
        ExportCodec::H264 => Err(ExportError::EncodeFailed(format!(
            "no LGPL H.264 encoder available ({detail})"
        ))),
        ExportCodec::Wav => unreachable!(),
    }
}

/// Probes and selects the first available strict-LGPL encoder for `codec`.
///
/// Strictly forbids GPL encoders (`libx264`, `libx265`).
pub fn select_lgpl_encoder(codec: ExportCodec) -> Result<String, ExportError> {
    match codec {
        ExportCodec::Wav => Ok("pcm_s16le".to_string()),
        ExportCodec::H264 | ExportCodec::Hevc => {
            let opened = open_lgpl_video_encoder(
                codec,
                640,
                360,
                FrameRate { num: 30, den: 1 },
                1_500_000,
                false,
            )?;
            debug_assert!(!is_forbidden_gpl(&opened.name));
            Ok(opened.name)
        }
    }
}

fn compute_target_bitrate(
    width: u32,
    height: u32,
    fps: FrameRate,
    codec: ExportCodec,
    quality: ExportQuality,
) -> i64 {
    let fps_f64 = (fps.num as f64) / (fps.den as f64);
    let bpp = match quality {
        ExportQuality::High => 0.2,
        ExportQuality::Web => 0.085,
    };
    let codec_factor = match codec {
        ExportCodec::Hevc => 0.62,
        ExportCodec::H264 | ExportCodec::Wav => 1.0,
    };
    let raw = (width as f64) * (height as f64) * fps_f64 * bpp * codec_factor;
    (raw.round() as i64).clamp(250_000, 100_000_000)
}

fn validate_config(config: &ExportConfig) -> Result<Micros, ExportError> {
    if config.start_us < 0 {
        return Err(ExportError::EncodeFailed(format!(
            "start_us must be non-negative, got {}",
            config.start_us
        )));
    }
    if config.end_us <= config.start_us {
        return Err(ExportError::EncodeFailed(format!(
            "end_us ({}) must be greater than start_us ({})",
            config.end_us, config.start_us
        )));
    }

    if config.codec != ExportCodec::Wav {
        if config.width == 0 || config.height == 0 {
            return Err(ExportError::EncodeFailed(format!(
                "video dimensions must be non-zero, got {}x{}",
                config.width, config.height
            )));
        }
        if !config.width.is_multiple_of(2) || !config.height.is_multiple_of(2) {
            return Err(ExportError::EncodeFailed(format!(
                "video dimensions must be even for 4:2:0 encoding, got {}x{}",
                config.width, config.height
            )));
        }
        if config.fps.num == 0 || config.fps.den == 0 {
            return Err(ExportError::EncodeFailed(format!(
                "invalid fps {}/{}",
                config.fps.num, config.fps.den
            )));
        }
    }

    Ok(config.end_us - config.start_us)
}

fn us_to_48k_sample_index(us: Micros) -> usize {
    let num = (us.max(0) as i128) * (AUDIO_SAMPLE_RATE as i128);
    let den = MICROS_PER_SEC as i128;
    ((num + den / 2) / den).max(0) as usize
}

/// Exports the configured timeline slice to either a 48 kHz 16-bit stereo RIFF WAV file or
/// a strict-LGPL MP4 container (H.264/HEVC video + optional AAC audio).
pub fn export_clip<F>(
    config: &ExportConfig,
    audio_tracks: &[AudioTrackSource],
    render_frame: F,
) -> Result<ExportReport, ExportError>
where
    F: FnMut(Micros) -> Result<Vec<u8>, ExportError>,
{
    let duration_us = validate_config(config)?;
    match config.codec {
        ExportCodec::Wav => export_wav(config, audio_tracks, duration_us),
        ExportCodec::H264 | ExportCodec::Hevc => {
            export_mp4(config, audio_tracks, duration_us, render_frame)
        }
    }
}

fn export_wav(
    config: &ExportConfig,
    audio_tracks: &[AudioTrackSource],
    duration_us: Micros,
) -> Result<ExportReport, ExportError> {
    let start_sample = us_to_48k_sample_index(config.start_us);
    let total_frames = us_to_48k_sample_index(duration_us).max(1);
    let bytes_per_frame = AUDIO_CHANNELS * 2; // 16-bit stereo = 4 bytes/frame
    let data_bytes_u64 = (total_frames as u64)
        .checked_mul(bytes_per_frame as u64)
        .ok_or_else(|| ExportError::EncodeFailed("WAV payload size overflow".to_string()))?;
    let data_bytes = u32::try_from(data_bytes_u64)
        .map_err(|_| ExportError::EncodeFailed("WAV payload exceeds 4 GiB RIFF limit".to_string()))?;
    let riff_size = data_bytes
        .checked_add(36)
        .ok_or_else(|| ExportError::EncodeFailed("WAV RIFF size exceeds 4 GiB limit".to_string()))?;

    let file = File::create(&config.output_path)?;
    let mut writer = BufWriter::new(file);

    let byte_rate: u32 = AUDIO_SAMPLE_RATE * (bytes_per_frame as u32);
    let block_align: u16 = bytes_per_frame as u16;
    let bits_per_sample: u16 = 16;

    // Standard 44-byte RIFF WAVE header (PCM format = 1).
    writer.write_all(b"RIFF")?;
    writer.write_all(&riff_size.to_le_bytes())?;
    writer.write_all(b"WAVE")?;
    writer.write_all(b"fmt ")?;
    writer.write_all(&16u32.to_le_bytes())?;
    writer.write_all(&1u16.to_le_bytes())?;
    writer.write_all(&(AUDIO_CHANNELS as u16).to_le_bytes())?;
    writer.write_all(&AUDIO_SAMPLE_RATE.to_le_bytes())?;
    writer.write_all(&byte_rate.to_le_bytes())?;
    writer.write_all(&block_align.to_le_bytes())?;
    writer.write_all(&bits_per_sample.to_le_bytes())?;
    writer.write_all(b"data")?;
    writer.write_all(&data_bytes.to_le_bytes())?;

    let mut mix_buf = vec![0.0f32; WAV_CHUNK_FRAMES * AUDIO_CHANNELS];
    let mut pcm_bytes = Vec::with_capacity(WAV_CHUNK_FRAMES * bytes_per_frame);
    let mut master_bus = MasterBusMixer::broadcast_default();
    let end_sample = start_sample.saturating_add(total_frames);
    let mut written_frames = 0usize;

    while written_frames < total_frames {
        let chunk = (total_frames - written_frames).min(WAV_CHUNK_FRAMES);
        let slice = &mut mix_buf[..chunk * AUDIO_CHANNELS];
        master_bus.mix_limited_window(
            audio_tracks,
            start_sample + written_frames,
            chunk,
            end_sample,
            slice,
        );

        pcm_bytes.clear();
        for &sample in slice.iter() {
            let clamped = if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            let s16 = (clamped * 32767.0).round() as i16;
            pcm_bytes.extend_from_slice(&s16.to_le_bytes());
        }
        writer.write_all(&pcm_bytes)?;
        written_frames += chunk;
    }

    writer.flush()?;
    drop(writer);

    let output_bytes = std::fs::metadata(&config.output_path)?.len();
    Ok(ExportReport {
        encoder_name: "pcm_s16le".to_string(),
        frames_written: total_frames as u64,
        output_bytes,
    })
}

struct AudioEncoderState {
    ctx: OwnedCodecContext,
    frame: OwnedFrame,
    stream_index: c_int,
    stream_time_base: ffi::AVRational,
    frame_size: usize,
    small_last_frame: bool,
    start_sample: usize,
    total_samples: usize,
    samples_sent: usize,
    mix_buf: Vec<f32>,
    master_bus: MasterBusMixer,
}

fn init_audio_encoder(
    fmt_ctx: &mut OwnedFormatContext,
    global_header: bool,
    start_us: Micros,
    duration_us: Micros,
) -> Result<AudioEncoderState, ExportError> {
    let codec = unsafe { ffi::avcodec_find_encoder_by_name(c"aac".as_ptr()) };
    if codec.is_null() {
        return Err(ExportError::EncodeFailed(
            "built-in LGPL 'aac' encoder not found in FFmpeg".to_string(),
        ));
    }

    let mut ctx = OwnedCodecContext::alloc(codec)?;
    unsafe {
        let c = ctx.as_mut_ptr();
        (*c).sample_fmt = ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP;
        (*c).sample_rate = AUDIO_SAMPLE_RATE as c_int;
        (*c).bit_rate = AUDIO_BIT_RATE;
        (*c).time_base = ffi::AVRational {
            num: 1,
            den: AUDIO_SAMPLE_RATE as c_int,
        };
        ffi::av_channel_layout_default(&mut (*c).ch_layout, AUDIO_CHANNELS as c_int);
        if global_header {
            (*c).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
        }
    }

    let open_ret = unsafe { ffi::avcodec_open2(ctx.as_mut_ptr(), codec, ptr::null_mut()) };
    if open_ret < 0 {
        return Err(ExportError::EncodeFailed(format!(
            "failed to open AAC encoder: {}",
            ffmpeg_err(open_ret)
        )));
    }

    let stream = unsafe { ffi::avformat_new_stream(fmt_ctx.as_mut_ptr(), ptr::null()) };
    if stream.is_null() {
        return Err(ExportError::EncodeFailed(
            "avformat_new_stream failed for audio stream".to_string(),
        ));
    }

    let stream_index = unsafe { (*stream).index };
    unsafe {
        (*stream).time_base = (*ctx.as_ptr()).time_base;
        let ret = ffi::avcodec_parameters_from_context((*stream).codecpar, ctx.as_ptr());
        if ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "avcodec_parameters_from_context failed for audio: {}",
                ffmpeg_err(ret)
            )));
        }
    }

    let raw_frame_size = unsafe { (*ctx.as_ptr()).frame_size };
    let frame_size = if raw_frame_size > 0 {
        raw_frame_size as usize
    } else {
        1_024
    };
    let caps = unsafe { (*codec).capabilities as u32 };
    let small_last_frame = (caps & ffi::AV_CODEC_CAP_SMALL_LAST_FRAME) != 0
        || (caps & ffi::AV_CODEC_CAP_VARIABLE_FRAME_SIZE) != 0;

    let mut frame = OwnedFrame::new()?;
    unsafe {
        let f = frame.as_mut_ptr();
        (*f).format = ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP as c_int;
        (*f).sample_rate = AUDIO_SAMPLE_RATE as c_int;
        (*f).nb_samples = frame_size as c_int;
        let copy_ret = ffi::av_channel_layout_copy(&mut (*f).ch_layout, &(*ctx.as_ptr()).ch_layout);
        if copy_ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "av_channel_layout_copy failed: {}",
                ffmpeg_err(copy_ret)
            )));
        }
        let buf_ret = ffi::av_frame_get_buffer(f, 0);
        if buf_ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "av_frame_get_buffer failed for audio: {}",
                ffmpeg_err(buf_ret)
            )));
        }
    }

    Ok(AudioEncoderState {
        ctx,
        frame,
        stream_index,
        stream_time_base: ffi::AVRational {
            num: 1,
            den: AUDIO_SAMPLE_RATE as c_int,
        },
        frame_size,
        small_last_frame,
        start_sample: us_to_48k_sample_index(start_us),
        total_samples: us_to_48k_sample_index(duration_us).max(1),
        samples_sent: 0,
        mix_buf: vec![0.0f32; frame_size * AUDIO_CHANNELS],
        master_bus: MasterBusMixer::broadcast_default(),
    })
}

fn drain_encoder_packets(
    fmt_ctx: &mut OwnedFormatContext,
    codec_ctx: &mut OwnedCodecContext,
    stream_index: c_int,
    stream_time_base: ffi::AVRational,
    packet: &mut OwnedPacket,
) -> Result<(), ExportError> {
    let enc_tb = unsafe { (*codec_ctx.as_ptr()).time_base };
    loop {
        packet.unref();
        let ret = unsafe { ffi::avcodec_receive_packet(codec_ctx.as_mut_ptr(), packet.as_mut_ptr()) };
        if ret == ffi::AVERROR(ffi::EAGAIN) || ret == ffi::AVERROR_EOF {
            break;
        }
        if ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "avcodec_receive_packet failed: {}",
                ffmpeg_err(ret)
            )));
        }

        unsafe {
            let p = packet.as_mut_ptr();
            if (*p).dts == ffi::AV_NOPTS_VALUE && (*p).pts != ffi::AV_NOPTS_VALUE {
                (*p).dts = (*p).pts;
            }
            ffi::av_packet_rescale_ts(p, enc_tb, stream_time_base);
            (*p).stream_index = stream_index;
            let write_ret = ffi::av_interleaved_write_frame(fmt_ctx.as_mut_ptr(), p);
            if write_ret < 0 {
                return Err(ExportError::EncodeFailed(format!(
                    "av_interleaved_write_frame failed: {}",
                    ffmpeg_err(write_ret)
                )));
            }
        }
    }
    Ok(())
}

fn send_frame_and_drain(
    fmt_ctx: &mut OwnedFormatContext,
    codec_ctx: &mut OwnedCodecContext,
    stream_index: c_int,
    stream_time_base: ffi::AVRational,
    frame: *const ffi::AVFrame,
    packet: &mut OwnedPacket,
    label: &str,
) -> Result<(), ExportError> {
    loop {
        let send_ret = unsafe { ffi::avcodec_send_frame(codec_ctx.as_mut_ptr(), frame) };
        if send_ret == 0 {
            break;
        }
        if send_ret == ffi::AVERROR(ffi::EAGAIN) {
            drain_encoder_packets(fmt_ctx, codec_ctx, stream_index, stream_time_base, packet)?;
            continue;
        }
        return Err(ExportError::EncodeFailed(format!(
            "avcodec_send_frame failed for {label}: {}",
            ffmpeg_err(send_ret)
        )));
    }
    drain_encoder_packets(fmt_ctx, codec_ctx, stream_index, stream_time_base, packet)
}

fn flush_encoder_and_drain(
    fmt_ctx: &mut OwnedFormatContext,
    codec_ctx: &mut OwnedCodecContext,
    stream_index: c_int,
    stream_time_base: ffi::AVRational,
    packet: &mut OwnedPacket,
    label: &str,
) -> Result<(), ExportError> {
    loop {
        let flush_ret = unsafe { ffi::avcodec_send_frame(codec_ctx.as_mut_ptr(), ptr::null()) };
        if flush_ret == 0 || flush_ret == ffi::AVERROR_EOF {
            break;
        }
        if flush_ret == ffi::AVERROR(ffi::EAGAIN) {
            drain_encoder_packets(fmt_ctx, codec_ctx, stream_index, stream_time_base, packet)?;
            continue;
        }
        return Err(ExportError::EncodeFailed(format!(
            "avcodec_send_frame(flush) failed for {label}: {}",
            ffmpeg_err(flush_ret)
        )));
    }
    drain_encoder_packets(fmt_ctx, codec_ctx, stream_index, stream_time_base, packet)
}

fn encode_audio_chunk(
    fmt_ctx: &mut OwnedFormatContext,
    audio: &mut AudioEncoderState,
    audio_tracks: &[AudioTrackSource],
    packet: &mut OwnedPacket,
) -> Result<(), ExportError> {
    let remaining = audio.total_samples.saturating_sub(audio.samples_sent);
    if remaining == 0 {
        return Ok(());
    }

    let mix_frames = remaining.min(audio.frame_size);
    let encode_frames = if mix_frames < audio.frame_size && !audio.small_last_frame {
        audio.frame_size
    } else {
        mix_frames
    };

    let mix_slice = &mut audio.mix_buf[..mix_frames * AUDIO_CHANNELS];
    let end_sample = audio.start_sample.saturating_add(audio.total_samples);
    audio.master_bus.mix_limited_window(
        audio_tracks,
        audio.start_sample + audio.samples_sent,
        mix_frames,
        end_sample,
        mix_slice,
    );

    unsafe {
        let f = audio.frame.as_mut_ptr();
        let writable_ret = ffi::av_frame_make_writable(f);
        if writable_ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "av_frame_make_writable failed for audio: {}",
                ffmpeg_err(writable_ret)
            )));
        }
        (*f).nb_samples = encode_frames as c_int;
        (*f).pts = audio.samples_sent as i64;

        let left_ptr = (*f).data[0] as *mut f32;
        let right_ptr = (*f).data[1] as *mut f32;
        if left_ptr.is_null() || right_ptr.is_null() {
            return Err(ExportError::EncodeFailed(
                "audio frame planar buffers are null".to_string(),
            ));
        }

        let left = std::slice::from_raw_parts_mut(left_ptr, encode_frames);
        let right = std::slice::from_raw_parts_mut(right_ptr, encode_frames);
        for i in 0..mix_frames {
            left[i] = mix_slice[i * 2];
            right[i] = mix_slice[i * 2 + 1];
        }
        if encode_frames > mix_frames {
            left[mix_frames..encode_frames].fill(0.0);
            right[mix_frames..encode_frames].fill(0.0);
        }
    }

    let frame_ptr = audio.frame.as_mut_ptr() as *const ffi::AVFrame;
    send_frame_and_drain(
        fmt_ctx,
        &mut audio.ctx,
        audio.stream_index,
        audio.stream_time_base,
        frame_ptr,
        packet,
        "audio",
    )?;
    audio.samples_sent += mix_frames;
    Ok(())
}

fn export_mp4<F>(
    config: &ExportConfig,
    audio_tracks: &[AudioTrackSource],
    duration_us: Micros,
    mut render_frame: F,
) -> Result<ExportReport, ExportError>
where
    F: FnMut(Micros) -> Result<Vec<u8>, ExportError>,
{
    ensure_ffmpeg_init().map_err(|e| ExportError::EncodeFailed(e.to_string()))?;

    let path_str = config.output_path.to_str().ok_or_else(|| {
        ExportError::EncodeFailed("output path is not valid UTF-8".to_string())
    })?;
    let path_c = CString::new(path_str)
        .map_err(|_| ExportError::EncodeFailed("output path contains interior NUL".to_string()))?;

    let mut fmt_ctx = OwnedFormatContext::alloc_mp4(&path_c)?;
    let global_header = fmt_ctx.needs_global_header();

    let bit_rate = compute_target_bitrate(
        config.width,
        config.height,
        config.fps,
        config.codec,
        config.quality,
    );

    let OpenedVideoEncoder {
        name: encoder_name,
        pix_fmt,
        ctx: mut video_ctx,
    } = open_lgpl_video_encoder(
        config.codec,
        config.width,
        config.height,
        config.fps,
        bit_rate,
        global_header,
    )?;
    if is_forbidden_gpl(&encoder_name) {
        return Err(ExportError::EncodeFailed(format!(
            "strict-LGPL violation: refusing GPL encoder '{encoder_name}'"
        )));
    }

    let video_stream = unsafe { ffi::avformat_new_stream(fmt_ctx.as_mut_ptr(), ptr::null()) };
    if video_stream.is_null() {
        return Err(ExportError::EncodeFailed(
            "avformat_new_stream failed for video stream".to_string(),
        ));
    }

    let video_stream_index = unsafe { (*video_stream).index };
    unsafe {
        (*video_stream).time_base = (*video_ctx.as_ptr()).time_base;
        (*video_stream).avg_frame_rate = (*video_ctx.as_ptr()).framerate;
        let par_ret =
            ffi::avcodec_parameters_from_context((*video_stream).codecpar, video_ctx.as_ptr());
        if par_ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "avcodec_parameters_from_context failed for video: {}",
                ffmpeg_err(par_ret)
            )));
        }
        if config.codec == ExportCodec::Hevc {
            // Tag HEVC streams as hvc1 for QuickTime / Apple / web MP4 compatibility.
            (*(*video_stream).codecpar).codec_tag = u32::from_le_bytes(*b"hvc1");
        }
    }

    let mut audio_state = if !audio_tracks.is_empty() {
        Some(init_audio_encoder(
            &mut fmt_ctx,
            global_header,
            config.start_us,
            duration_us,
        )?)
    } else {
        None
    };

    fmt_ctx.open_io(&path_c)?;

    let mut mux_opts = OwnedDictionary::new();
    mux_opts.set(c"movflags", c"faststart")?;

    let hdr_ret = unsafe {
        ffi::avformat_write_header(fmt_ctx.as_mut_ptr(), mux_opts.as_mut_ptr_ptr())
    };
    if hdr_ret < 0 {
        return Err(ExportError::EncodeFailed(format!(
            "avformat_write_header failed: {}",
            ffmpeg_err(hdr_ret)
        )));
    }

    // Read post-header stream time bases (MP4 muxer typically adjusts them, e.g., to 1/15360).
    let video_stream_tb = unsafe { (*video_stream).time_base };
    if let Some(audio) = audio_state.as_mut() {
        let streams = unsafe { (*fmt_ctx.as_mut_ptr()).streams };
        let audio_stream = unsafe { *streams.add(audio.stream_index as usize) };
        audio.stream_time_base = unsafe { (*audio_stream).time_base };
    }

    let mut video_frame = OwnedFrame::new()?;
    unsafe {
        let f = video_frame.as_mut_ptr();
        (*f).format = pix_fmt as c_int;
        (*f).width = config.width as c_int;
        (*f).height = config.height as c_int;
        (*f).color_primaries = ffi::AVColorPrimaries::AVCOL_PRI_BT709;
        (*f).color_trc = ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        (*f).colorspace = ffi::AVColorSpace::AVCOL_SPC_BT709;
        (*f).color_range = ffi::AVColorRange::AVCOL_RANGE_MPEG;
        let buf_ret = ffi::av_frame_get_buffer(f, 0);
        if buf_ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "av_frame_get_buffer failed for video: {}",
                ffmpeg_err(buf_ret)
            )));
        }
    }

    let mut sws = OwnedSwsContext::new(config.width as c_int, config.height as c_int, pix_fmt)?;
    let mut packet = OwnedPacket::new()?;

    let fps_num = config.fps.num as i128;
    let fps_den = config.fps.den as i128;
    let total_video_frames = (((duration_us as i128) * fps_num
        + (MICROS_PER_SEC as i128 * fps_den) / 2)
        / (MICROS_PER_SEC as i128 * fps_den))
        .max(1) as u64;

    let expected_rgba_len = (config.width as usize)
        .checked_mul(config.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ExportError::EncodeFailed("frame buffer size overflow".to_string()))?;
    let rgba_stride = (config.width as c_int) * 4;

    let mut frames_written: u64 = 0;

    for frame_idx in 0..total_video_frames {
        let rel_us = ((frame_idx as i128 * MICROS_PER_SEC as i128 * fps_den) / fps_num) as Micros;
        let t_us = config.start_us + rel_us;

        let rgba = render_frame(t_us)?;
        if rgba.len() != expected_rgba_len {
            return Err(ExportError::EncodeFailed(format!(
                "render_frame returned {} bytes, expected {} for {}x{} RGBA",
                rgba.len(),
                expected_rgba_len,
                config.width,
                config.height
            )));
        }

        unsafe {
            let f = video_frame.as_mut_ptr();
            let writable_ret = ffi::av_frame_make_writable(f);
            if writable_ret < 0 {
                return Err(ExportError::EncodeFailed(format!(
                    "av_frame_make_writable failed for video: {}",
                    ffmpeg_err(writable_ret)
                )));
            }

            let src_data: [*const u8; 4] = [rgba.as_ptr(), ptr::null(), ptr::null(), ptr::null()];
            let src_linesize: [c_int; 4] = [rgba_stride, 0, 0, 0];

            let scaled_h = ffi::sws_scale(
                sws.as_mut_ptr(),
                src_data.as_ptr(),
                src_linesize.as_ptr(),
                0,
                config.height as c_int,
                (*f).data.as_mut_ptr(),
                (*f).linesize.as_mut_ptr(),
            );
            if scaled_h <= 0 {
                return Err(ExportError::EncodeFailed(format!(
                    "sws_scale failed (returned {scaled_h})"
                )));
            }

            (*f).pts = frame_idx as i64;
            (*f).duration = 1;
        }

        let frame_ptr = video_frame.as_mut_ptr() as *const ffi::AVFrame;
        send_frame_and_drain(
            &mut fmt_ctx,
            &mut video_ctx,
            video_stream_index,
            video_stream_tb,
            frame_ptr,
            &mut packet,
            "video",
        )?;
        frames_written += 1;

        // Interleave AAC audio chunks up to the current video frame timestamp.
        if let Some(audio) = audio_state.as_mut() {
            let target_audio_samples = us_to_48k_sample_index(rel_us).min(audio.total_samples);
            while audio.samples_sent < target_audio_samples {
                encode_audio_chunk(&mut fmt_ctx, audio, audio_tracks, &mut packet)?;
            }
        }
    }

    // Flush video encoder.
    flush_encoder_and_drain(
        &mut fmt_ctx,
        &mut video_ctx,
        video_stream_index,
        video_stream_tb,
        &mut packet,
        "video",
    )?;

    // Finish and flush audio encoder if active.
    if let Some(audio) = audio_state.as_mut() {
        while audio.samples_sent < audio.total_samples {
            encode_audio_chunk(&mut fmt_ctx, audio, audio_tracks, &mut packet)?;
        }
        flush_encoder_and_drain(
            &mut fmt_ctx,
            &mut audio.ctx,
            audio.stream_index,
            audio.stream_time_base,
            &mut packet,
            "audio",
        )?;
    }

    let trailer_ret = unsafe { ffi::av_write_trailer(fmt_ctx.as_mut_ptr()) };
    if trailer_ret < 0 {
        return Err(ExportError::EncodeFailed(format!(
            "av_write_trailer failed: {}",
            ffmpeg_err(trailer_ret)
        )));
    }

    // Close output I/O before measuring final file length (faststart rewrites the file on trailer/close).
    fmt_ctx.close_io()?;

    let output_bytes = std::fs::metadata(&config.output_path)?.len();
    Ok(ExportReport {
        encoder_name,
        frames_written,
        output_bytes,
    })
}

fn path_to_cstr(path: &std::path::Path) -> Result<CString, ExportError> {
    CString::new(path.to_string_lossy().as_bytes()).map_err(|_| {
        ExportError::EncodeFailed(format!("path contains interior NUL: '{}'", path.display()))
    })
}

/// RAII wrapper for an input `AVFormatContext*` opened for lossless segment remuxing.
struct OwnedInputContext {
    ptr: *mut ffi::AVFormatContext,
}

impl OwnedInputContext {
    fn open(path: &std::path::Path) -> Result<Self, ExportError> {
        let path_c = path_to_cstr(path)?;
        let mut ptr: *mut ffi::AVFormatContext = ptr::null_mut();
        let ret = unsafe {
            ffi::avformat_open_input(&mut ptr, path_c.as_ptr(), ptr::null(), ptr::null_mut())
        };
        if ret < 0 || ptr.is_null() {
            return Err(ExportError::EncodeFailed(format!(
                "avformat_open_input failed for '{}': {}",
                path.display(),
                ffmpeg_err(ret)
            )));
        }
        let guard = Self { ptr };
        let info_ret = unsafe { ffi::avformat_find_stream_info(guard.ptr, ptr::null_mut()) };
        if info_ret < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "avformat_find_stream_info failed for '{}': {}",
                path.display(),
                ffmpeg_err(info_ret)
            )));
        }
        Ok(guard)
    }
}

impl Drop for OwnedInputContext {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                ffi::avformat_close_input(&mut self.ptr);
            }
        }
    }
}

/// Losslessly concatenates homogeneous MP4 segment files (produced by [`export_clip`] with
/// identical codec, dimensions, fps, and 48 kHz stereo AAC) into `output_path` via pure
/// strict-LGPL `libavformat` packet-copy remuxing with `+faststart` and zero re-encoding.
pub fn concat_mp4_segments(
    segment_paths: &[PathBuf],
    output_path: &std::path::Path,
) -> Result<u64, ExportError> {
    if segment_paths.is_empty() {
        return Err(ExportError::EncodeFailed(
            "concat_mp4_segments requires at least one segment".to_string(),
        ));
    }
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    if segment_paths.len() == 1 {
        std::fs::copy(&segment_paths[0], output_path)?;
        return Ok(std::fs::metadata(output_path)?.len());
    }

    ensure_ffmpeg_init().map_err(|e| ExportError::EncodeFailed(format!("ffmpeg init failed: {e}")))?;

    let first = OwnedInputContext::open(&segment_paths[0])?;
    let out_path_c = path_to_cstr(output_path)?;
    let mut out_ctx = OwnedFormatContext::alloc_mp4(&out_path_c)?;

    let mut out_stream_tbs: Vec<ffi::AVRational> = Vec::new();
    let mut out_media_types: Vec<ffi::AVMediaType> = Vec::new();

    unsafe {
        let nb = (*first.ptr).nb_streams as usize;
        for i in 0..nb {
            let in_st = *(*first.ptr).streams.add(i);
            let codecpar = (*in_st).codecpar;
            let mtype = (*codecpar).codec_type;
            if mtype != ffi::AVMediaType::AVMEDIA_TYPE_VIDEO
                && mtype != ffi::AVMediaType::AVMEDIA_TYPE_AUDIO
            {
                continue;
            }
            let out_st = ffi::avformat_new_stream(out_ctx.as_mut_ptr(), ptr::null());
            if out_st.is_null() {
                return Err(ExportError::EncodeFailed(
                    "avformat_new_stream failed during concat".to_string(),
                ));
            }
            let cp = ffi::avcodec_parameters_copy((*out_st).codecpar, codecpar);
            if cp < 0 {
                return Err(ExportError::EncodeFailed(format!(
                    "avcodec_parameters_copy failed: {}",
                    ffmpeg_err(cp)
                )));
            }
            (*(*out_st).codecpar).codec_tag = 0;
            (*out_st).time_base = (*in_st).time_base;
            out_media_types.push(mtype);
            out_stream_tbs.push((*out_st).time_base);
        }
    }
    drop(first);

    out_ctx.open_io(&out_path_c)?;

    unsafe {
        let mut opts: *mut ffi::AVDictionary = ptr::null_mut();
        let k = c"movflags";
        let v = c"+faststart";
        let _ = ffi::av_dict_set(&mut opts, k.as_ptr(), v.as_ptr(), 0);
        let hdr = ffi::avformat_write_header(out_ctx.as_mut_ptr(), &mut opts);
        if !opts.is_null() {
            ffi::av_dict_free(&mut opts);
        }
        if hdr < 0 {
            return Err(ExportError::EncodeFailed(format!(
                "concat avformat_write_header failed: {}",
                ffmpeg_err(hdr)
            )));
        }
        // Read back the actual muxer-assigned output time_bases after write_header.
        for (idx, tb) in out_stream_tbs.iter_mut().enumerate() {
            let out_st = *(*out_ctx.as_mut_ptr()).streams.add(idx);
            *tb = (*out_st).time_base;
        }
    }

    let n_out = out_stream_tbs.len();
    let mut stream_offsets: Vec<i64> = vec![0; n_out];
    let mut last_dts: Vec<Option<i64>> = vec![None; n_out];
    let mut packet = OwnedPacket::new()?;

    for seg_path in segment_paths {
        let inp = OwnedInputContext::open(seg_path)?;
        // Map input stream index -> output stream index by media type.
        let mut in_to_out: Vec<Option<(usize, ffi::AVRational)>> = Vec::new();
        unsafe {
            let nb = (*inp.ptr).nb_streams as usize;
            for i in 0..nb {
                let in_st = *(*inp.ptr).streams.add(i);
                let mtype = (*(*in_st).codecpar).codec_type;
                let mapped = out_media_types
                    .iter()
                    .position(|&mt| mt == mtype)
                    .map(|oidx| (oidx, (*in_st).time_base));
                in_to_out.push(mapped);
            }
        }

        let mut seg_max_end: Vec<i64> = stream_offsets.clone();
        let mut seg_first_dts: Vec<Option<i64>> = vec![None; n_out];

        loop {
            let r = unsafe { ffi::av_read_frame(inp.ptr, packet.as_mut_ptr()) };
            if r == ffi::AVERROR_EOF {
                break;
            }
            if r < 0 {
                return Err(ExportError::EncodeFailed(format!(
                    "concat av_read_frame failed for '{}': {}",
                    seg_path.display(),
                    ffmpeg_err(r)
                )));
            }

            unsafe {
                let pkt = packet.as_mut_ptr();
                let in_idx = (*pkt).stream_index as usize;
                if let Some((out_idx, in_tb)) = in_to_out.get(in_idx).copied().flatten() {
                    let out_tb = out_stream_tbs[out_idx];
                    let raw_dts = if (*pkt).dts != ffi::AV_NOPTS_VALUE {
                        (*pkt).dts
                    } else if (*pkt).pts != ffi::AV_NOPTS_VALUE {
                        (*pkt).pts
                    } else {
                        0
                    };
                    let raw_pts = if (*pkt).pts != ffi::AV_NOPTS_VALUE {
                        (*pkt).pts
                    } else {
                        raw_dts
                    };
                    let raw_dur = (*pkt).duration.max(0);

                    let dts_rescaled = ffi::av_rescale_q(raw_dts, in_tb, out_tb);
                    let pts_rescaled = ffi::av_rescale_q(raw_pts, in_tb, out_tb);
                    let dur_rescaled = ffi::av_rescale_q(raw_dur, in_tb, out_tb).max(1);

                    // Normalize any negative AAC priming DTS within segment relative to 0.
                    let base = *seg_first_dts[out_idx].get_or_insert(dts_rescaled.min(0));
                    let mut out_dts = stream_offsets[out_idx] + (dts_rescaled - base);
                    let mut out_pts = stream_offsets[out_idx] + (pts_rescaled - base);

                    if let Some(prev) = last_dts[out_idx]
                        && out_dts <= prev
                    {
                        let bump = (prev + 1) - out_dts;
                        out_dts += bump;
                        out_pts += bump;
                    }
                    if out_pts < out_dts {
                        out_pts = out_dts;
                    }

                    last_dts[out_idx] = Some(out_dts);
                    seg_max_end[out_idx] = seg_max_end[out_idx].max(out_pts + dur_rescaled);

                    (*pkt).stream_index = out_idx as c_int;
                    (*pkt).dts = out_dts;
                    (*pkt).pts = out_pts;
                    (*pkt).duration = dur_rescaled;
                    (*pkt).pos = -1;

                    let wr = ffi::av_interleaved_write_frame(out_ctx.as_mut_ptr(), pkt);
                    if wr < 0 {
                        ffi::av_packet_unref(pkt);
                        return Err(ExportError::EncodeFailed(format!(
                            "concat av_interleaved_write_frame failed: {}",
                            ffmpeg_err(wr)
                        )));
                    }
                }
                ffi::av_packet_unref(pkt);
            }
        }

        // Advance per-stream offsets for the next segment.
        stream_offsets[..n_out].copy_from_slice(&seg_max_end[..n_out]);
    }

    let tr = unsafe { ffi::av_write_trailer(out_ctx.as_mut_ptr()) };
    if tr < 0 {
        return Err(ExportError::EncodeFailed(format!(
            "concat av_write_trailer failed: {}",
            ffmpeg_err(tr)
        )));
    }
    out_ctx.close_io()?;
    Ok(std::fs::metadata(output_path)?.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_gpl_encoders_never_in_candidate_lists() {
        for &name in h264_candidates().iter().chain(hevc_hw_candidates().iter()) {
            assert!(
                !is_forbidden_gpl(name),
                "GPL encoder {name} must never be in candidate list"
            );
        }
        assert!(is_forbidden_gpl("libx264"));
        assert!(is_forbidden_gpl("LIBX264"));
        assert!(is_forbidden_gpl("libx264rgb"));
        assert!(is_forbidden_gpl("libx265"));
        assert!(!is_forbidden_gpl("h264_videotoolbox"));
        assert!(!is_forbidden_gpl("libopenh264"));
    }

    #[test]
    fn bitrate_matches_editroom_bpp_formula() {
        let fps = FrameRate { num: 30, den: 1 };
        let h264_high = compute_target_bitrate(1920, 1080, fps, ExportCodec::H264, ExportQuality::High);
        let h264_web = compute_target_bitrate(1920, 1080, fps, ExportCodec::H264, ExportQuality::Web);
        let hevc_high = compute_target_bitrate(1920, 1080, fps, ExportCodec::Hevc, ExportQuality::High);

        assert_eq!(h264_high, 12_441_600);
        assert_eq!(h264_web, 5_287_680);
        assert_eq!(hevc_high, (12_441_600.0_f64 * 0.62).round() as i64);
    }
}
