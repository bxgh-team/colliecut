use std::ffi::{CString, c_int, c_void};
use std::path::Path;
use std::ptr;

use ffmpeg_next::ffi;
use project_model::time::{Micros, Rational, micros_to_pts, pts_to_micros};
use tracing::{debug, info, warn};

use crate::probe::{ColorSpace, MediaError, ProbeInfo, ensure_ffmpeg_init, map_color_transfer, probe_from_input};

/// Maximum consecutive packet/frame decode errors tolerated before treating the tail as EOF.
const MAX_CONSECUTIVE_DECODE_ERRORS: usize = 64;

/// Maximum frames decoded during a single `seek_exact` preroll to guard against corrupt/stalled streams.
const MAX_SEEK_PREROLL_FRAMES: usize = 600;

/// Maximum non-monotonic PTS occurrences tolerated during `seek_exact` before breaking safely.
const MAX_NON_MONOTONIC_PTS: usize = 16;

/// Hard cap on a decoded frame's width or height.
///
/// A corrupt container (or a decoder reporting a nonsense `AVFrame` size) used to allocate
/// `width * height` bytes and then hand the buffer to `wgpu::Device::create_texture`, which
/// panics past the device limit. 16384 covers DCI 8K while rejecting multi-gigabyte allocations
/// that abort the process.
pub const MAX_DECODED_FRAME_DIMENSION: u32 = 16_384;

/// Returns `true` when `width`×`height` is non-zero and within [`MAX_DECODED_FRAME_DIMENSION`].
pub fn decoded_frame_dimensions_supported(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_DECODED_FRAME_DIMENSION
        && height <= MAX_DECODED_FRAME_DIMENSION
}

/// Requested or active video decoding backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecodeBackend {
    Auto,
    Qsv,
    D3d11va,
    VideoToolbox,
    Vaapi,
    Cuda,
    Software,
}

/// Semi-planar YUV output layout consumed by `gpu-compositor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelLayout {
    /// 8-bit 4:2:0 semi-planar (Y plane `u8`, interleaved UV plane `u8`).
    Nv12,
    /// 10-bit 4:2:0 semi-planar in MSB-aligned little-endian `u16` (Y plane `u16`, interleaved UV plane `u16`).
    P010,
}

/// CPU-accessible decoded video frame normalized to `Nv12` or `P010`.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub pts_us: Micros,
    pub width: u32,
    pub height: u32,
    pub layout: PixelLayout,
    pub color_space: ColorSpace,
    pub y_plane: Vec<u8>,
    pub y_stride: u32,
    pub uv_plane: Vec<u8>,
    pub uv_stride: u32,
}

/// RAII wrapper around `AVCodecContext*` ensuring leak-free cleanup on drop and error paths.
struct OwnedCodecContext(*mut ffi::AVCodecContext);

// SAFETY: `AVCodecContext` is owned exclusively by one `VideoDecoder` and only mutated via `&mut self`.
unsafe impl Send for OwnedCodecContext {}

impl OwnedCodecContext {
    fn alloc(codec: *const ffi::AVCodec) -> Result<Self, MediaError> {
        let ptr = unsafe { ffi::avcodec_alloc_context3(codec) };
        if ptr.is_null() {
            return Err(MediaError::DecodeFailed(
                "avcodec_alloc_context3 returned null".to_string(),
            ));
        }
        Ok(Self(ptr))
    }

    fn as_mut_ptr(&mut self) -> *mut ffi::AVCodecContext {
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

/// RAII wrapper around `AVBufferRef*` (used for hardware device contexts during setup).
struct OwnedBufferRef(*mut ffi::AVBufferRef);

impl OwnedBufferRef {
    fn create_hwdevice(dev_type: ffi::AVHWDeviceType) -> Result<Self, MediaError> {
        let mut ptr: *mut ffi::AVBufferRef = ptr::null_mut();
        let ret = unsafe {
            ffi::av_hwdevice_ctx_create(&mut ptr, dev_type, ptr::null(), ptr::null_mut(), 0)
        };
        if ret < 0 || ptr.is_null() {
            return Err(MediaError::Ffmpeg(ffmpeg_next::Error::from(ret)));
        }
        Ok(Self(ptr))
    }

    fn as_ptr(&self) -> *mut ffi::AVBufferRef {
        self.0
    }
}

impl Drop for OwnedBufferRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ffi::av_buffer_unref(&mut self.0);
            }
        }
    }
}

/// RAII wrapper around `AVFrame*`.
struct OwnedFrame(*mut ffi::AVFrame);

// SAFETY: `AVFrame` is owned exclusively by one `VideoDecoder` and only accessed via `&mut self`.
unsafe impl Send for OwnedFrame {}

impl OwnedFrame {
    fn new() -> Result<Self, MediaError> {
        let ptr = unsafe { ffi::av_frame_alloc() };
        if ptr.is_null() {
            return Err(MediaError::DecodeFailed(
                "av_frame_alloc returned null".to_string(),
            ));
        }
        Ok(Self(ptr))
    }

    fn as_mut_ptr(&mut self) -> *mut ffi::AVFrame {
        self.0
    }

    fn as_ptr(&self) -> *const ffi::AVFrame {
        self.0
    }

    fn unref(&mut self) {
        unsafe {
            ffi::av_frame_unref(self.0);
        }
    }

    fn move_ref_from(&mut self, src: &mut OwnedFrame) {
        unsafe {
            ffi::av_frame_unref(self.0);
            ffi::av_frame_move_ref(self.0, src.0);
        }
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

/// RAII wrapper around `AVPacket*`.
struct OwnedPacket(*mut ffi::AVPacket);

// SAFETY: `AVPacket` is owned exclusively by one `VideoDecoder` and only accessed via `&mut self`.
unsafe impl Send for OwnedPacket {}

impl OwnedPacket {
    fn new() -> Result<Self, MediaError> {
        let ptr = unsafe { ffi::av_packet_alloc() };
        if ptr.is_null() {
            return Err(MediaError::DecodeFailed(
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

/// FFmpeg hardware-first, SIMD-software-fallback video decoder.
pub struct VideoDecoder {
    input: ffmpeg_next::format::context::Input,
    codec_ctx: OwnedCodecContext,
    video_stream_index: usize,
    stream_time_base: Rational,
    probe_info: ProbeInfo,
    active_backend: DecodeBackend,
    hw_pix_fmt: Option<ffi::AVPixelFormat>,
    raw_frame: OwnedFrame,
    sw_frame: OwnedFrame,
    packet: OwnedPacket,
    pending_frame: Option<DecodedFrame>,
    last_pts_us: Option<Micros>,
    eof_sent: bool,
    #[cfg(test)]
    last_seek_conversions: usize,
}

impl VideoDecoder {
    /// Opens a media file for video decoding using the requested backend or OS-native hardware priority list.
    ///
    /// Hardware initialization or first-packet decode failures log a `tracing::warn!` and fall back
    /// cleanly to multi-threaded SIMD software decoding (`DecodeBackend::Software`).
    pub fn open(path: &Path, backend: DecodeBackend) -> Result<Self, MediaError> {
        ensure_ffmpeg_init()?;

        let candidates = candidate_backends(backend);
        let mut last_err: Option<MediaError> = None;

        for (idx, &candidate) in candidates.iter().enumerate() {
            let is_last = idx + 1 == candidates.len();
            match Self::try_open_with_backend(path, candidate) {
                Ok(decoder) => {
                    info!(
                        path = %path.display(),
                        requested = ?backend,
                        active = ?decoder.active_backend,
                        codec = %decoder.probe_info.video_codec,
                        width = decoder.probe_info.width,
                        height = decoder.probe_info.height,
                        "opened video decoder"
                    );
                    return Ok(decoder);
                }
                Err(err) => {
                    if !is_last && candidate != DecodeBackend::Software {
                        warn!(
                            path = %path.display(),
                            backend = ?candidate,
                            error = %err,
                            "hardware decoder unavailable or failed first-packet probe; falling back"
                        );
                    }
                    last_err = Some(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            MediaError::DecodeFailed("no decoder backend candidates succeeded".to_string())
        }))
    }

    /// Returns the backend actively being used by this decoder instance.
    pub fn active_backend(&self) -> DecodeBackend {
        self.active_backend
    }

    /// Returns probed stream and container metadata for the open clip.
    pub fn probe_info(&self) -> &ProbeInfo {
        &self.probe_info
    }

    /// Decodes and returns the next video frame, or `Ok(None)` on clean EOF.
    ///
    /// Corrupt or truncated packets are logged and skipped without panicking or hanging.
    pub fn next_frame(&mut self) -> Result<Option<DecodedFrame>, MediaError> {
        if let Some(frame) = self.pending_frame.take() {
            return Ok(Some(frame));
        }
        self.decode_next_frame_internal(false)
    }

    /// Seeks to the keyframe at or before `target_us` and decodes forward to the first frame at or after `target_us`.
    ///
    /// Handles VFR streams and guards against stalled or non-monotonic PTS so it never hangs.
    pub fn seek_exact(&mut self, target_us: Micros) -> Result<Option<DecodedFrame>, MediaError> {
        let clamped_target = target_us.max(0);
        self.pending_frame = None;
        self.eof_sent = false;
        self.last_pts_us = None;
        #[cfg(test)]
        {
            self.last_seek_conversions = 0;
        }

        let seek_ts = micros_to_pts(clamped_target, self.stream_time_base);
        let seek_ret = unsafe {
            ffi::av_seek_frame(
                self.input.as_mut_ptr(),
                self.video_stream_index as c_int,
                seek_ts,
                ffi::AVSEEK_FLAG_BACKWARD,
            )
        };

        if seek_ret < 0 {
            if seek_ts > 0 {
                let fallback_ret = unsafe {
                    ffi::av_seek_frame(
                        self.input.as_mut_ptr(),
                        self.video_stream_index as c_int,
                        0,
                        ffi::AVSEEK_FLAG_BACKWARD,
                    )
                };
                if fallback_ret < 0 {
                    return Err(MediaError::SeekFailed(format!(
                        "av_seek_frame failed for target {}us: {}",
                        clamped_target,
                        ffmpeg_next::Error::from(seek_ret)
                    )));
                }
            } else {
                return Err(MediaError::SeekFailed(format!(
                    "av_seek_frame failed for target {}us: {}",
                    clamped_target,
                    ffmpeg_next::Error::from(seek_ret)
                )));
            }
        }

        unsafe {
            ffi::avcodec_flush_buffers(self.codec_ctx.as_mut_ptr());
        }

        // Keep only the latest raw AVFrame reference across discarded preroll frames so we
        // never run GPU->CPU transfer or heap-allocate Y/UV planes until the target frame lands.
        let mut last_raw_frame = OwnedFrame::new()?;
        let mut last_raw_pts_us: Option<Micros> = None;
        let mut max_pts_us: Option<Micros> = None;
        let mut non_monotonic_count: usize = 0;

        for decoded_count in 0..MAX_SEEK_PREROLL_FRAMES {
            let Some(pts_us) = self.decode_next_raw_frame(false)? else {
                return match last_raw_pts_us {
                    Some(last_pts) => {
                        let ptr = last_raw_frame.as_ptr();
                        self.convert_frame(ptr, last_pts).map(Some)
                    }
                    None => Ok(None),
                };
            };

            if pts_us >= clamped_target {
                let raw_ptr = self.raw_frame.as_ptr();
                let res = self.convert_frame(raw_ptr, pts_us);
                self.raw_frame.unref();
                return res.map(Some);
            }

            if let Some(prev_max) = max_pts_us {
                if pts_us <= prev_max {
                    non_monotonic_count += 1;
                    if non_monotonic_count >= MAX_NON_MONOTONIC_PTS {
                        warn!(
                            target_us = clamped_target,
                            frame_pts_us = pts_us,
                            "non-monotonic or stalled PTS during seek_exact; returning latest frame"
                        );
                        let raw_ptr = self.raw_frame.as_ptr();
                        let res = self.convert_frame(raw_ptr, pts_us);
                        self.raw_frame.unref();
                        return res.map(Some);
                    }
                } else {
                    max_pts_us = Some(pts_us);
                }
            } else {
                max_pts_us = Some(pts_us);
            }

            last_raw_frame.move_ref_from(&mut self.raw_frame);
            last_raw_pts_us = Some(pts_us);
            if decoded_count + 1 == MAX_SEEK_PREROLL_FRAMES {
                warn!(
                    target_us = clamped_target,
                    max_preroll = MAX_SEEK_PREROLL_FRAMES,
                    "seek_exact hit preroll limit; returning latest decoded frame"
                );
            }
        }

        match last_raw_pts_us {
            Some(last_pts) => {
                let ptr = last_raw_frame.as_ptr();
                self.convert_frame(ptr, last_pts).map(Some)
            }
            None => Ok(None),
        }
    }

    fn try_open_with_backend(path: &Path, candidate: DecodeBackend) -> Result<Self, MediaError> {
        let input = ffmpeg_next::format::input(path).map_err(|source| MediaError::OpenFailed {
            path: path.to_path_buf(),
            source,
        })?;

        let (probe_info, video_stream_index, stream_time_base) = probe_from_input(&input, path)?;
        let stream = input
            .stream(video_stream_index)
            .ok_or_else(|| MediaError::NoVideoStream(path.to_path_buf()))?;
        let params = stream.parameters();

        let (codec_ctx, hw_pix_fmt) = open_codec_context(&params, candidate)?;

        let mut decoder = Self {
            input,
            codec_ctx,
            video_stream_index,
            stream_time_base,
            probe_info,
            active_backend: candidate,
            hw_pix_fmt,
            raw_frame: OwnedFrame::new()?,
            sw_frame: OwnedFrame::new()?,
            packet: OwnedPacket::new()?,
            pending_frame: None,
            last_pts_us: None,
            eof_sent: false,
            #[cfg(test)]
            last_seek_conversions: 0,
        };

        // For hardware backends, validate end-to-end decode + HW-to-CPU transfer on the first frame
        // so unsupported profiles or broken drivers fall back to software immediately.
        if candidate != DecodeBackend::Software {
            match decoder.decode_next_frame_internal(true)? {
                Some(first_frame) => {
                    decoder.pending_frame = Some(first_frame);
                }
                None => {
                    debug!(
                        path = %path.display(),
                        backend = ?candidate,
                        "empty video stream during hardware first-frame probe"
                    );
                }
            }
        }

        Ok(decoder)
    }

    fn decode_next_frame_internal(
        &mut self,
        strict_errors: bool,
    ) -> Result<Option<DecodedFrame>, MediaError> {
        let Some(pts_us) = self.decode_next_raw_frame(strict_errors)? else {
            return Ok(None);
        };
        let raw_ptr = self.raw_frame.as_ptr();
        let res = self.convert_frame(raw_ptr, pts_us);
        self.raw_frame.unref();
        res.map(Some)
    }

    /// Decodes the next raw `AVFrame` into `self.raw_frame` and returns its presentation timestamp
    /// without transferring HW frames to CPU or packing planes.
    fn decode_next_raw_frame(
        &mut self,
        strict_errors: bool,
    ) -> Result<Option<Micros>, MediaError> {
        let eagain = ffi::AVERROR(ffi::EAGAIN);
        let mut consecutive_errors: usize = 0;

        loop {
            self.raw_frame.unref();
            let recv_ret = unsafe {
                ffi::avcodec_receive_frame(
                    self.codec_ctx.as_mut_ptr(),
                    self.raw_frame.as_mut_ptr(),
                )
            };

            if recv_ret == 0 {
                let pts_us = unsafe { self.extract_pts_us(self.raw_frame.as_ptr()) };
                self.last_pts_us = Some(pts_us);
                return Ok(Some(pts_us));
            } else if recv_ret == ffi::AVERROR_EOF {
                return Ok(None);
            } else if recv_ret != eagain {
                let err = ffmpeg_next::Error::from(recv_ret);
                if strict_errors {
                    return Err(MediaError::DecodeFailed(format!(
                        "avcodec_receive_frame failed: {err}"
                    )));
                }
                warn!(error = %err, "skipping corrupt decoded frame");
                consecutive_errors += 1;
                if consecutive_errors >= MAX_CONSECUTIVE_DECODE_ERRORS {
                    warn!(
                        count = consecutive_errors,
                        "too many consecutive decode errors; ending stream cleanly"
                    );
                    return Ok(None);
                }
                continue;
            }

            if self.eof_sent {
                return Ok(None);
            }

            self.packet.unref();
            let read_ret = unsafe {
                ffi::av_read_frame(self.input.as_mut_ptr(), self.packet.as_mut_ptr())
            };

            if read_ret < 0 {
                if read_ret != ffi::AVERROR_EOF {
                    warn!(
                        error = %ffmpeg_next::Error::from(read_ret),
                        "demux read error (possibly truncated file); flushing decoder"
                    );
                }
                unsafe {
                    let _ = ffi::avcodec_send_packet(self.codec_ctx.as_mut_ptr(), ptr::null());
                }
                self.eof_sent = true;
                continue;
            }

            let pkt_stream_idx = unsafe { (*self.packet.as_mut_ptr()).stream_index };
            if pkt_stream_idx != self.video_stream_index as c_int {
                self.packet.unref();
                continue;
            }

            let send_ret = unsafe {
                ffi::avcodec_send_packet(
                    self.codec_ctx.as_mut_ptr(),
                    self.packet.as_mut_ptr(),
                )
            };
            self.packet.unref();

            if send_ret == 0 {
                consecutive_errors = 0;
            } else if send_ret == ffi::AVERROR_EOF {
                self.eof_sent = true;
            } else if send_ret != eagain {
                let err = ffmpeg_next::Error::from(send_ret);
                if strict_errors {
                    return Err(MediaError::DecodeFailed(format!(
                        "avcodec_send_packet failed: {err}"
                    )));
                }
                warn!(error = %err, "skipping corrupt video packet");
                consecutive_errors += 1;
                if consecutive_errors >= MAX_CONSECUTIVE_DECODE_ERRORS {
                    warn!(
                        count = consecutive_errors,
                        "too many consecutive corrupt packets; ending stream cleanly"
                    );
                    return Ok(None);
                }
            }
        }
    }

    unsafe fn extract_pts_us(&self, f: *const ffi::AVFrame) -> Micros {
        let raw_ts = unsafe {
            if (*f).best_effort_timestamp != ffi::AV_NOPTS_VALUE {
                Some((*f).best_effort_timestamp)
            } else if (*f).pts != ffi::AV_NOPTS_VALUE {
                Some((*f).pts)
            } else if (*f).pkt_dts != ffi::AV_NOPTS_VALUE {
                Some((*f).pkt_dts)
            } else {
                None
            }
        };

        raw_ts
            .and_then(|ts| pts_to_micros(ts, self.stream_time_base))
            .unwrap_or_else(|| {
                self.last_pts_us
                    .map(|p| p.saturating_add(self.probe_info.fps.frame_duration_us()))
                    .unwrap_or(0)
            })
    }

    fn convert_frame(
        &mut self,
        frame_ptr: *const ffi::AVFrame,
        pts_us: Micros,
    ) -> Result<DecodedFrame, MediaError> {
        #[cfg(test)]
        {
            self.last_seek_conversions += 1;
        }

        let (color_space, is_hw_frame) = unsafe {
            let f = frame_ptr;
            let frame_cs = match (*f).color_trc {
                ffi::AVColorTransferCharacteristic::AVCOL_TRC_ARIB_STD_B67 => ColorSpace::Bt2020Hlg,
                ffi::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084 => ColorSpace::Bt2020Pq,
                ffi::AVColorTransferCharacteristic::AVCOL_TRC_UNSPECIFIED => {
                    self.probe_info.color_space
                }
                other => map_color_transfer(other),
            };

            let fmt = (*f).format;
            let matches_hw_fmt = self.hw_pix_fmt.is_some_and(|hw| (hw as c_int) == fmt);
            let is_hw = matches_hw_fmt || !(*f).hw_frames_ctx.is_null();

            (frame_cs, is_hw)
        };

        let cpu_frame_ptr = if is_hw_frame {
            self.sw_frame.unref();
            let ret = unsafe {
                ffi::av_hwframe_transfer_data(self.sw_frame.as_mut_ptr(), frame_ptr, 0)
            };
            if ret < 0 {
                self.sw_frame.unref();
                return Err(MediaError::DecodeFailed(format!(
                    "av_hwframe_transfer_data failed: {}",
                    ffmpeg_next::Error::from(ret)
                )));
            }
            self.sw_frame.as_ptr()
        } else {
            frame_ptr
        };

        let res = unsafe { pack_cpu_frame(cpu_frame_ptr, pts_us, color_space) };
        self.sw_frame.unref();
        res
    }
}

fn candidate_backends(requested: DecodeBackend) -> Vec<DecodeBackend> {
    match requested {
        DecodeBackend::Auto => {
            #[cfg(target_os = "windows")]
            {
                vec![
                    DecodeBackend::Qsv,
                    DecodeBackend::D3d11va,
                    DecodeBackend::Software,
                ]
            }
            #[cfg(target_os = "macos")]
            {
                vec![DecodeBackend::VideoToolbox, DecodeBackend::Software]
            }
            #[cfg(target_os = "linux")]
            {
                vec![
                    DecodeBackend::Vaapi,
                    DecodeBackend::Cuda,
                    DecodeBackend::Software,
                ]
            }
            #[cfg(not(any(
                target_os = "windows",
                target_os = "macos",
                target_os = "linux"
            )))]
            {
                vec![DecodeBackend::Software]
            }
        }
        DecodeBackend::Software => vec![DecodeBackend::Software],
        specific_hw => vec![specific_hw, DecodeBackend::Software],
    }
}

fn backend_to_hw_device_type(backend: DecodeBackend) -> Option<ffi::AVHWDeviceType> {
    match backend {
        DecodeBackend::Qsv => Some(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_QSV),
        DecodeBackend::D3d11va => Some(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA),
        DecodeBackend::VideoToolbox => Some(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX),
        DecodeBackend::Vaapi => Some(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI),
        DecodeBackend::Cuda => Some(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA),
        DecodeBackend::Auto | DecodeBackend::Software => None,
    }
}

fn qsv_named_decoder(codec_id: ffi::AVCodecID) -> Option<&'static str> {
    match codec_id {
        ffi::AVCodecID::AV_CODEC_ID_HEVC => Some("hevc_qsv"),
        ffi::AVCodecID::AV_CODEC_ID_H264 => Some("h264_qsv"),
        ffi::AVCodecID::AV_CODEC_ID_AV1 => Some("av1_qsv"),
        ffi::AVCodecID::AV_CODEC_ID_VP9 => Some("vp9_qsv"),
        _ => None,
    }
}

fn open_codec_context(
    params: &ffmpeg_next::codec::Parameters,
    backend: DecodeBackend,
) -> Result<(OwnedCodecContext, Option<ffi::AVPixelFormat>), MediaError> {
    let codec_id = unsafe { (*params.as_ptr()).codec_id };

    if backend == DecodeBackend::Qsv
        && let Some(qsv_name) = qsv_named_decoder(codec_id)
    {
        return match open_named_qsv_decoder(params, qsv_name) {
            Ok(result) => Ok(result),
            Err(err) => {
                warn!(
                    codec = ?codec_id,
                    decoder = qsv_name,
                    error = %err,
                    "named QSV decoder failed to open"
                );
                Err(err)
            }
        };
    }

    let codec = unsafe { ffi::avcodec_find_decoder(codec_id) };
    if codec.is_null() {
        return Err(MediaError::CodecNotFound(format!("{codec_id:?}")));
    }

    if backend == DecodeBackend::Software {
        let mut ctx = OwnedCodecContext::alloc(codec)?;
        let ret = unsafe { ffi::avcodec_parameters_to_context(ctx.as_mut_ptr(), params.as_ptr()) };
        if ret < 0 {
            return Err(MediaError::Ffmpeg(ffmpeg_next::Error::from(ret)));
        }
        unsafe {
            // Auto multi-threaded SIMD software decoding.
            (*ctx.as_mut_ptr()).thread_count = 0;
            (*ctx.as_mut_ptr()).thread_type =
                (ffi::FF_THREAD_FRAME | ffi::FF_THREAD_SLICE) as c_int;
        }
        let open_ret = unsafe { ffi::avcodec_open2(ctx.as_mut_ptr(), codec, ptr::null_mut()) };
        if open_ret < 0 {
            return Err(MediaError::Ffmpeg(ffmpeg_next::Error::from(open_ret)));
        }
        return Ok((ctx, None));
    }

    let hw_dev_type = backend_to_hw_device_type(backend).ok_or_else(|| {
        MediaError::DecodeFailed(format!("unsupported hardware backend: {backend:?}"))
    })?;

    let hw_pix_fmt = find_hw_pix_fmt(codec, hw_dev_type).ok_or_else(|| {
        MediaError::DecodeFailed(format!(
            "codec {codec_id:?} does not advertise hwaccel {backend:?}"
        ))
    })?;

    let hw_dev = OwnedBufferRef::create_hwdevice(hw_dev_type)?;
    let mut ctx = OwnedCodecContext::alloc(codec)?;

    let ret = unsafe { ffi::avcodec_parameters_to_context(ctx.as_mut_ptr(), params.as_ptr()) };
    if ret < 0 {
        return Err(MediaError::Ffmpeg(ffmpeg_next::Error::from(ret)));
    }

    unsafe {
        let hw_ref = ffi::av_buffer_ref(hw_dev.as_ptr());
        if hw_ref.is_null() {
            return Err(MediaError::DecodeFailed(
                "av_buffer_ref failed for hw_device_ctx".to_string(),
            ));
        }
        (*ctx.as_mut_ptr()).hw_device_ctx = hw_ref;
        (*ctx.as_mut_ptr()).opaque = (hw_pix_fmt as i32 as isize) as *mut c_void;
        (*ctx.as_mut_ptr()).get_format = Some(select_hw_pixel_format);
    }

    let open_ret = unsafe { ffi::avcodec_open2(ctx.as_mut_ptr(), codec, ptr::null_mut()) };
    if open_ret < 0 {
        return Err(MediaError::Ffmpeg(ffmpeg_next::Error::from(open_ret)));
    }

    Ok((ctx, Some(hw_pix_fmt)))
}

fn open_named_qsv_decoder(
    params: &ffmpeg_next::codec::Parameters,
    decoder_name: &str,
) -> Result<(OwnedCodecContext, Option<ffi::AVPixelFormat>), MediaError> {
    let c_name = CString::new(decoder_name)
        .map_err(|_| MediaError::CodecNotFound(decoder_name.to_string()))?;
    let codec = unsafe { ffi::avcodec_find_decoder_by_name(c_name.as_ptr()) };
    if codec.is_null() {
        return Err(MediaError::CodecNotFound(decoder_name.to_string()));
    }

    let hw_dev = OwnedBufferRef::create_hwdevice(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_QSV)?;
    let mut ctx = OwnedCodecContext::alloc(codec)?;
    let ret = unsafe { ffi::avcodec_parameters_to_context(ctx.as_mut_ptr(), params.as_ptr()) };
    if ret < 0 {
        return Err(MediaError::Ffmpeg(ffmpeg_next::Error::from(ret)));
    }

    unsafe {
        let hw_ref = ffi::av_buffer_ref(hw_dev.as_ptr());
        if hw_ref.is_null() {
            return Err(MediaError::DecodeFailed(
                "av_buffer_ref failed for qsv hw_device_ctx".to_string(),
            ));
        }
        (*ctx.as_mut_ptr()).hw_device_ctx = hw_ref;
    }

    let open_ret = unsafe { ffi::avcodec_open2(ctx.as_mut_ptr(), codec, ptr::null_mut()) };
    if open_ret < 0 {
        return Err(MediaError::Ffmpeg(ffmpeg_next::Error::from(open_ret)));
    }

    Ok((ctx, Some(ffi::AVPixelFormat::AV_PIX_FMT_QSV)))
}

fn find_hw_pix_fmt(
    codec: *const ffi::AVCodec,
    dev_type: ffi::AVHWDeviceType,
) -> Option<ffi::AVPixelFormat> {
    let mut index: c_int = 0;
    loop {
        let cfg = unsafe { ffi::avcodec_get_hw_config(codec, index) };
        if cfg.is_null() {
            return None;
        }
        let matches = unsafe {
            ((*cfg).methods & (ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as c_int)) != 0
                && (*cfg).device_type == dev_type
        };
        if matches {
            return Some(unsafe { (*cfg).pix_fmt });
        }
        index += 1;
    }
}

unsafe extern "C" fn select_hw_pixel_format(
    ctx: *mut ffi::AVCodecContext,
    pix_fmts: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    if ctx.is_null() || pix_fmts.is_null() {
        return ffi::AVPixelFormat::AV_PIX_FMT_NONE;
    }
    let wanted = unsafe { ((*ctx).opaque as isize) as i32 };
    let mut p = pix_fmts;
    unsafe {
        while *p != ffi::AVPixelFormat::AV_PIX_FMT_NONE {
            if (*p as i32) == wanted {
                return *p;
            }
            p = p.add(1);
        }
    }
    ffi::AVPixelFormat::AV_PIX_FMT_NONE
}

/// Converts a CPU-resident `AVFrame` into a tightly packed `DecodedFrame` in `Nv12` or `P010` layout.
///
/// # Safety
/// `frame` must point to a valid, populated CPU-memory `AVFrame`.
unsafe fn pack_cpu_frame(
    frame: *const ffi::AVFrame,
    pts_us: Micros,
    color_space: ColorSpace,
) -> Result<DecodedFrame, MediaError> {
    let width = unsafe { (*frame).width };
    let height = unsafe { (*frame).height };
    let width_u = width.max(0) as u32;
    let height_u = height.max(0) as u32;
    if !decoded_frame_dimensions_supported(width_u, height_u) {
        return Err(MediaError::DecodeFailed(format!(
            "decoded frame {width}x{height} is outside the supported range 1..={MAX_DECODED_FRAME_DIMENSION}"
        )));
    }
    let w = width_u as usize;
    let h = height_u as usize;
    let chroma_w = w.div_ceil(2);
    let chroma_h = h.div_ceil(2);

    let fmt = unsafe { (*frame).format };

    if fmt == ffi::AVPixelFormat::AV_PIX_FMT_NV12 as c_int {
        let y_plane = unsafe { copy_plane_2d((*frame).data[0], (*frame).linesize[0], w, h)? };
        let uv_row_bytes = chroma_w * 2;
        let uv_plane =
            unsafe { copy_plane_2d((*frame).data[1], (*frame).linesize[1], uv_row_bytes, chroma_h)? };
        return Ok(DecodedFrame {
            pts_us,
            width: width as u32,
            height: height as u32,
            layout: PixelLayout::Nv12,
            color_space,
            y_plane,
            y_stride: w as u32,
            uv_plane,
            uv_stride: uv_row_bytes as u32,
        });
    }

    if fmt == ffi::AVPixelFormat::AV_PIX_FMT_P010LE as c_int
        || fmt == ffi::AVPixelFormat::AV_PIX_FMT_P016LE as c_int
    {
        let y_row_bytes = w * 2;
        let y_plane =
            unsafe { copy_plane_2d((*frame).data[0], (*frame).linesize[0], y_row_bytes, h)? };
        let uv_row_bytes = chroma_w * 4;
        let uv_plane =
            unsafe { copy_plane_2d((*frame).data[1], (*frame).linesize[1], uv_row_bytes, chroma_h)? };
        return Ok(DecodedFrame {
            pts_us,
            width: width as u32,
            height: height as u32,
            layout: PixelLayout::P010,
            color_space,
            y_plane,
            y_stride: y_row_bytes as u32,
            uv_plane,
            uv_stride: uv_row_bytes as u32,
        });
    }

    if fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as c_int
        || fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P as c_int
    {
        let y_plane = unsafe { copy_plane_2d((*frame).data[0], (*frame).linesize[0], w, h)? };
        let uv_row_bytes = chroma_w * 2;
        let uv_plane = unsafe {
            interleave_uv_8bit(
                (*frame).data[1],
                (*frame).linesize[1],
                (*frame).data[2],
                (*frame).linesize[2],
                chroma_w,
                chroma_h,
            )?
        };
        return Ok(DecodedFrame {
            pts_us,
            width: width as u32,
            height: height as u32,
            layout: PixelLayout::Nv12,
            color_space,
            y_plane,
            y_stride: w as u32,
            uv_plane,
            uv_stride: uv_row_bytes as u32,
        });
    }

    if fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUV420P10LE as c_int {
        let y_row_bytes = w * 2;
        let y_plane = unsafe {
            pack_y_10le_to_p010((*frame).data[0], (*frame).linesize[0], w, h)?
        };
        let uv_row_bytes = chroma_w * 4;
        let uv_plane = unsafe {
            interleave_uv_10le_to_p010(
                (*frame).data[1],
                (*frame).linesize[1],
                (*frame).data[2],
                (*frame).linesize[2],
                chroma_w,
                chroma_h,
            )?
        };
        return Ok(DecodedFrame {
            pts_us,
            width: width as u32,
            height: height as u32,
            layout: PixelLayout::P010,
            color_space,
            y_plane,
            y_stride: y_row_bytes as u32,
            uv_plane,
            uv_stride: uv_row_bytes as u32,
        });
    }

    if fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUV420P16LE as c_int {
        let y_row_bytes = w * 2;
        let y_plane =
            unsafe { copy_plane_2d((*frame).data[0], (*frame).linesize[0], y_row_bytes, h)? };
        let uv_row_bytes = chroma_w * 4;
        let uv_plane = unsafe {
            interleave_uv_16le(
                (*frame).data[1],
                (*frame).linesize[1],
                (*frame).data[2],
                (*frame).linesize[2],
                chroma_w,
                chroma_h,
            )?
        };
        return Ok(DecodedFrame {
            pts_us,
            width: width as u32,
            height: height as u32,
            layout: PixelLayout::P010,
            color_space,
            y_plane,
            y_stride: y_row_bytes as u32,
            uv_plane,
            uv_stride: uv_row_bytes as u32,
        });
    }

    Err(MediaError::UnsupportedPixelFormat(fmt))
}

unsafe fn copy_plane_2d(
    src: *const u8,
    linesize: c_int,
    row_bytes: usize,
    rows: usize,
) -> Result<Vec<u8>, MediaError> {
    if src.is_null() {
        return Err(MediaError::DecodeFailed(
            "decoded frame has null plane pointer".to_string(),
        ));
    }
    let stride = linesize as isize;
    if stride.unsigned_abs() < row_bytes {
        return Err(MediaError::DecodeFailed(format!(
            "plane linesize {linesize} smaller than row bytes {row_bytes}"
        )));
    }

    let total_bytes = row_bytes * rows;
    let mut out = Vec::with_capacity(total_bytes);
    if stride > 0 && stride as usize == row_bytes {
        let src_slice = unsafe { std::slice::from_raw_parts(src, total_bytes) };
        out.extend_from_slice(src_slice);
    } else {
        for row in 0..rows {
            let src_row_ptr = unsafe { src.offset(stride * row as isize) };
            let src_row = unsafe { std::slice::from_raw_parts(src_row_ptr, row_bytes) };
            out.extend_from_slice(src_row);
        }
    }
    Ok(out)
}

unsafe fn interleave_uv_8bit(
    u_src: *const u8,
    u_linesize: c_int,
    v_src: *const u8,
    v_linesize: c_int,
    chroma_w: usize,
    chroma_h: usize,
) -> Result<Vec<u8>, MediaError> {
    if u_src.is_null() || v_src.is_null() {
        return Err(MediaError::DecodeFailed(
            "planar 8-bit frame has null chroma plane".to_string(),
        ));
    }
    let u_stride = u_linesize as isize;
    let v_stride = v_linesize as isize;
    if u_stride.unsigned_abs() < chroma_w || v_stride.unsigned_abs() < chroma_w {
        return Err(MediaError::DecodeFailed(format!(
            "chroma linesize ({u_linesize}, {v_linesize}) smaller than chroma width {chroma_w}"
        )));
    }

    let uv_row_bytes = chroma_w * 2;
    let mut uv = vec![0u8; uv_row_bytes * chroma_h];
    for row in 0..chroma_h {
        let u_row = unsafe { std::slice::from_raw_parts(u_src.offset(u_stride * row as isize), chroma_w) };
        let v_row = unsafe { std::slice::from_raw_parts(v_src.offset(v_stride * row as isize), chroma_w) };
        let dst_row = &mut uv[row * uv_row_bytes..(row + 1) * uv_row_bytes];
        for (dst_pair, (&u, &v)) in dst_row
            .chunks_exact_mut(2)
            .zip(u_row.iter().zip(v_row.iter()))
        {
            dst_pair[0] = u;
            dst_pair[1] = v;
        }
    }
    Ok(uv)
}

/// Converts LSB-aligned 10-bit luma (`YUV420P10LE`) into MSB-aligned 10-bit luma (`P010`, `sample << 6`).
unsafe fn pack_y_10le_to_p010(
    src: *const u8,
    linesize: c_int,
    width: usize,
    height: usize,
) -> Result<Vec<u8>, MediaError> {
    if src.is_null() {
        return Err(MediaError::DecodeFailed(
            "planar 10-bit frame has null luma plane".to_string(),
        ));
    }
    let row_bytes = width * 2;
    let stride = linesize as isize;
    if stride.unsigned_abs() < row_bytes {
        return Err(MediaError::DecodeFailed(format!(
            "10-bit luma linesize {linesize} smaller than row bytes {row_bytes}"
        )));
    }

    let mut out = vec![0u8; row_bytes * height];
    for row in 0..height {
        let src_row =
            unsafe { std::slice::from_raw_parts(src.offset(stride * row as isize), row_bytes) };
        let dst_row = &mut out[row * row_bytes..(row + 1) * row_bytes];
        for (dst_px, src_px) in dst_row.chunks_exact_mut(2).zip(src_row.chunks_exact(2)) {
            let shifted = u16::from_le_bytes([src_px[0], src_px[1]]) << 6;
            dst_px.copy_from_slice(&shifted.to_le_bytes());
        }
    }
    Ok(out)
}

/// Interleaves LSB-aligned 10-bit U/V planes (`YUV420P10LE`) into MSB-aligned `P010` UV (`sample << 6`).
unsafe fn interleave_uv_10le_to_p010(
    u_src: *const u8,
    u_linesize: c_int,
    v_src: *const u8,
    v_linesize: c_int,
    chroma_w: usize,
    chroma_h: usize,
) -> Result<Vec<u8>, MediaError> {
    if u_src.is_null() || v_src.is_null() {
        return Err(MediaError::DecodeFailed(
            "planar 10-bit frame has null chroma plane".to_string(),
        ));
    }
    let src_row_bytes = chroma_w * 2;
    let u_stride = u_linesize as isize;
    let v_stride = v_linesize as isize;
    if u_stride.unsigned_abs() < src_row_bytes || v_stride.unsigned_abs() < src_row_bytes {
        return Err(MediaError::DecodeFailed(format!(
            "10-bit chroma linesize ({u_linesize}, {v_linesize}) smaller than row bytes {src_row_bytes}"
        )));
    }

    let uv_row_bytes = chroma_w * 4;
    let mut uv = vec![0u8; uv_row_bytes * chroma_h];
    for row in 0..chroma_h {
        let u_row = unsafe {
            std::slice::from_raw_parts(u_src.offset(u_stride * row as isize), src_row_bytes)
        };
        let v_row = unsafe {
            std::slice::from_raw_parts(v_src.offset(v_stride * row as isize), src_row_bytes)
        };
        let dst_row = &mut uv[row * uv_row_bytes..(row + 1) * uv_row_bytes];
        for (dst_pair, (u_px, v_px)) in dst_row
            .chunks_exact_mut(4)
            .zip(u_row.chunks_exact(2).zip(v_row.chunks_exact(2)))
        {
            let u = (u16::from_le_bytes([u_px[0], u_px[1]]) << 6).to_le_bytes();
            let v = (u16::from_le_bytes([v_px[0], v_px[1]]) << 6).to_le_bytes();
            dst_pair[0] = u[0];
            dst_pair[1] = u[1];
            dst_pair[2] = v[0];
            dst_pair[3] = v[1];
        }
    }
    Ok(uv)
}

unsafe fn interleave_uv_16le(
    u_src: *const u8,
    u_linesize: c_int,
    v_src: *const u8,
    v_linesize: c_int,
    chroma_w: usize,
    chroma_h: usize,
) -> Result<Vec<u8>, MediaError> {
    if u_src.is_null() || v_src.is_null() {
        return Err(MediaError::DecodeFailed(
            "planar 16-bit frame has null chroma plane".to_string(),
        ));
    }
    let src_row_bytes = chroma_w * 2;
    let u_stride = u_linesize as isize;
    let v_stride = v_linesize as isize;
    if u_stride.unsigned_abs() < src_row_bytes || v_stride.unsigned_abs() < src_row_bytes {
        return Err(MediaError::DecodeFailed(format!(
            "16-bit chroma linesize ({u_linesize}, {v_linesize}) smaller than row bytes {src_row_bytes}"
        )));
    }

    let uv_row_bytes = chroma_w * 4;
    let mut uv = vec![0u8; uv_row_bytes * chroma_h];
    for row in 0..chroma_h {
        let u_row = unsafe {
            std::slice::from_raw_parts(u_src.offset(u_stride * row as isize), src_row_bytes)
        };
        let v_row = unsafe {
            std::slice::from_raw_parts(v_src.offset(v_stride * row as isize), src_row_bytes)
        };
        let dst_row = &mut uv[row * uv_row_bytes..(row + 1) * uv_row_bytes];
        for (dst_pair, (u_px, v_px)) in dst_row
            .chunks_exact_mut(4)
            .zip(u_row.chunks_exact(2).zip(v_row.chunks_exact(2)))
        {
            dst_pair[0] = u_px[0];
            dst_pair[1] = u_px[1];
            dst_pair[2] = v_px[0];
            dst_pair[3] = v_px[1];
        }
    }
    Ok(uv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_frame_dimensions_reject_empty_and_absurd_sizes() {
        assert!(decoded_frame_dimensions_supported(1920, 1080));
        assert!(decoded_frame_dimensions_supported(8192, 4320));
        assert!(decoded_frame_dimensions_supported(
            MAX_DECODED_FRAME_DIMENSION,
            16
        ));
        assert!(!decoded_frame_dimensions_supported(0, 1080));
        assert!(!decoded_frame_dimensions_supported(1920, 0));
        assert!(!decoded_frame_dimensions_supported(100_000, 100_000));
        assert!(!decoded_frame_dimensions_supported(
            MAX_DECODED_FRAME_DIMENSION + 1,
            16
        ));
    }

    #[test]
    fn named_qsv_open_returns_specific_error_instead_of_generic_hwaccel_mismatch() {
        ensure_ffmpeg_init().expect("ffmpeg init");
        let mut params = ffmpeg_next::codec::Parameters::new();
        unsafe {
            (*params.as_mut_ptr()).codec_id = ffi::AVCodecID::AV_CODEC_ID_H264;
        }

        if let Err(err) = open_codec_context(&params, DecodeBackend::Qsv) {
            let msg = err.to_string();
            assert!(
                !msg.contains("does not advertise hwaccel"),
                "expected specific named-QSV error, got generic fallback mismatch: {msg}"
            );
        }
    }

    #[test]
    fn seek_exact_converts_only_target_frame_not_discarded_preroll_frames() {
        let tmp_path = std::env::temp_dir().join(format!(
            "colliecut_seek_preroll_test_{}.mp4",
            std::process::id()
        ));
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30:duration=2",
                "-g",
                "60",
                "-bf",
                "0",
                "-c:v",
                "mpeg4",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&tmp_path)
            .status()
            .expect("ffmpeg must be available to generate synthetic long-GOP clip");
        assert!(status.success(), "ffmpeg failed to generate test clip");

        let mut decoder =
            VideoDecoder::open(&tmp_path, DecodeBackend::Software).expect("open synthetic clip");
        let frame = decoder
            .seek_exact(1_000_000)
            .expect("seek_exact succeeds")
            .expect("target frame exists");
        assert!(
            frame.pts_us >= 1_000_000,
            "expected pts >= 1_000_000, got {}",
            frame.pts_us
        );
        assert_eq!(
            decoder.last_seek_conversions, 1,
            "seek_exact must only convert/pack the target frame, not discarded preroll frames"
        );

        let _ = std::fs::remove_file(&tmp_path);
    }
}
