//! `wgpu`-based GPU video compositor supporting NV12/P010 upload,
//! Rec.709 and BT.2020 HLG/PQ tone-mapping, aspect-fit & scale/pan transforms,
//! exposure/contrast/saturation grading, Editroom's 8 baked 3D film LUTs,
//! sRGB RGBA8 image/solid layers, and OS CJK `ab_glyph` text rasterization.

pub mod cube_lut;
pub mod font;
pub mod lut;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
pub use egui_wgpu::wgpu;
use media_engine::{ColorSpace, DecodedFrame, PixelLayout};
pub use project_model;
pub use project_model::BlendMode;
use project_model::LogProfile;
use thiserror::Error;
use tracing::{debug, info, warn};

pub use cube_lut::{
    ParsedCubeLut, bake_composed_lut3d, load_cube_lut_file, log_channel_to_rec709,
    parse_cube_lut_str,
};
pub use font::{
    MAX_TEXT_CACHE_ENTRIES, RasterizedText, SystemFontEntry, TextRasterizer,
    discover_system_fonts, find_system_cjk_font_bytes, find_system_font_bytes,
};
pub use lut::{DEFAULT_LUT_SIZE, LookId, bake_lut3d};

/// Keep workspace smoke test helper intact.
pub fn crate_ready() -> bool {
    true
}

/// Errors returned by [`GpuCompositor`] initialization or rendering.
#[derive(Debug, Error)]
pub enum CompositorError {
    #[error("no suitable wgpu adapter found")]
    NoAdapter,

    #[error("failed to request wgpu device: {0}")]
    DeviceRequest(#[from] wgpu::RequestDeviceError),

    #[error("invalid render target dimensions: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },

    #[error("invalid decoded frame dimensions: {width}x{height}")]
    InvalidFrameDimensions { width: u32, height: u32 },

    #[error("invalid frame {plane} plane: expected at least {expected} bytes, got {actual}")]
    InvalidFramePlane {
        plane: &'static str,
        expected: usize,
        actual: usize,
    },

    #[error("failed to map GPU readback buffer: {0}")]
    BufferMapFailed(String),

    #[error("texture {width}x{height} exceeds device limit {max_dimension}")]
    TextureExceedsDeviceLimit {
        width: u32,
        height: u32,
        max_dimension: u32,
    },
}

/// Returns whether a 2D texture of `width`×`height` can be created under `max_dimension`.
///
/// `wgpu` validates `create_texture` by panicking when a dimension is 0 or larger than
/// `Limits::max_texture_dimension_2d`. Oversized phone/RAW/corrupt frames must be rejected first.
pub fn texture_extent_supported(max_dimension: u32, width: u32, height: u32) -> bool {
    max_dimension > 0 && width > 0 && height > 0 && width <= max_dimension && height <= max_dimension
}

/// Basic exposure/contrast/saturation adjustment applied right before the 3D LUT pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BasicGrade {
    /// Exposure shift in EV stops (`0.0` = identity).
    pub exposure: f32,
    /// Contrast multiplier around mid-gray `0.5` (`1.0` = identity).
    pub contrast: f32,
    /// Saturation mix factor against Rec.709 luma (`1.0` = identity, `0.0` = grayscale).
    pub saturation: f32,
}

impl Default for BasicGrade {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            contrast: 1.0,
            saturation: 1.0,
        }
    }
}

impl BasicGrade {
    /// Returns `true` when this grade performs no visual change.
    pub fn is_identity(&self) -> bool {
        self.exposure.abs() < 1e-6
            && (self.contrast - 1.0).abs() < 1e-6
            && (self.saturation - 1.0).abs() < 1e-6
    }
}

impl From<&project_model::ColorGrade> for BasicGrade {
    fn from(grade: &project_model::ColorGrade) -> Self {
        Self {
            exposure: grade.exposure,
            contrast: grade.contrast,
            saturation: grade.saturation,
        }
    }
}

/// Scale and normalized screen-space pan offset for a composited layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerTransform {
    /// Uniform scale factor (`1.0` = fitted size).
    pub scale: f32,
    /// Normalized horizontal pan offset (`+` moves right).
    pub offset_x: f32,
    /// Normalized vertical pan offset (`+` moves down).
    pub offset_y: f32,
}

impl Default for LayerTransform {
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
        }
    }
}

impl LayerTransform {
    /// Returns `true` when this transform is identity (`scale == 1.0`, zero pan).
    pub fn is_identity(&self) -> bool {
        (self.scale - 1.0).abs() < 1e-6
            && self.offset_x.abs() < 1e-6
            && self.offset_y.abs() < 1e-6
    }
}

impl From<&project_model::ClipTransform> for LayerTransform {
    fn from(xform: &project_model::ClipTransform) -> Self {
        Self {
            scale: xform.scale,
            offset_x: xform.x,
            offset_y: xform.y,
        }
    }
}

/// Pixel source backing a [`RenderLayer`].
#[derive(Debug, Clone, Copy)]
pub enum LayerSource<'a> {
    /// Decoded video frame (`NV12` or `P010`).
    Video(&'a DecodedFrame),
    /// Tightly packed sRGB RGBA8 bitmap (still images, overlays, rasterized text).
    Rgba {
        data: &'a [u8],
        width: u32,
        height: u32,
    },
    /// Uniform sRGB RGBA color in `[0.0, 1.0]`.
    Solid([f32; 4]),
}

/// Creative GPU effects & transition state evaluated per layer in the WGSL shader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerEffects {
    /// Rotation angle in radians (`0.0` = upright).
    pub rotation_rad: f32,
    /// Radial corner vignette intensity `[0.0, 1.0]`.
    pub vignette: f32,
    /// Animated film grain intensity `[0.0, 1.0]`.
    pub film_grain: f32,
    /// Per-frame deterministic seed for animated grain.
    pub grain_seed: f32,
    /// Normalized rounded-corner PiP radius `[0.0, 0.5]`.
    pub corner_radius: f32,
    /// Normalized radial Gaussian blur strength `[0.0, 1.0]` (`0.0` = sharp/off).
    pub blur_radius: f32,
    /// Blend intensity for active 3D LUT `[0.0, 1.0]`.
    pub lut_intensity: f32,
    /// Enables green/blue/custom color Chroma Key matting.
    pub chroma_key_enabled: bool,
    /// Chroma key target RGB in `[0.0, 1.0]`.
    pub chroma_key_rgb: [f32; 3],
    /// Chroma distance threshold `[0.02, 0.8]`.
    pub chroma_key_tolerance: f32,
    /// Chroma key edge feather softness `[0.01, 0.4]`.
    pub chroma_key_softness: f32,
    /// 0 = None / CrossDissolve, 1 = WhipPan, 2 = ZoomBlur
    pub transition_mode: u32,
    /// Normalized creative transition progress `[0.0, 1.0]`.
    pub transition_progress: f32,
    /// 0 = Off, 1 = EdgeInpaint, 2 = SoftBlur, 3 = Mosaic.
    pub delogo_mode: u32,
    /// Normalized watermark rectangle `[x, y, w, h]` in source UV space `[0.0, 1.0]`.
    pub delogo_rect: [f32; 4],
    /// Delogo edge feather width in normalized UV space `[0.0, 0.08]`.
    pub delogo_feather: f32,
    /// Up to 3 additional simultaneous Delogo rectangles `[x, y, w, h]`.
    pub extra_delogo_rects: [[f32; 4]; 3],
    /// Mode (`0..3` as `f32`) and feather `[0.001..0.08]` for each of the 3 extra slots: `[mode, feather, 0, 0]`.
    pub extra_delogo_params: [[f32; 4]; 3],
    /// Dreamy highlight bloom / soft halation glow `[0.0, 1.0]`.
    pub bloom: f32,
    /// Radial lens chromatic aberration `[0.0, 1.0]`.
    pub chromatic_aberration: f32,
    /// Digital glitch RGB split + scanline tear `[0.0, 1.0]`.
    pub glitch: f32,
    /// Warm animated analog lens light leak `[0.0, 1.0]`.
    pub light_leak: f32,
    /// Organic handheld camera micro-shake `[0.0, 1.0]`.
    pub camera_shake: f32,
    /// Retro VHS / CRT scanlines `[0.0, 1.0]`.
    pub vhs: f32,
    /// Timeline / clip elapsed seconds for deterministic animated FX.
    pub time_sec: f32,
    /// Non-destructive source-UV visible crop bounds `[left, top, right, bottom]` (`[0, 0, 1, 1]` = uncropped).
    pub crop_rect: [f32; 4],
}

impl Default for LayerEffects {
    fn default() -> Self {
        Self {
            rotation_rad: 0.0,
            vignette: 0.0,
            film_grain: 0.0,
            grain_seed: 0.0,
            corner_radius: 0.0,
            blur_radius: 0.0,
            lut_intensity: 1.0,
            chroma_key_enabled: false,
            chroma_key_rgb: [0.0, 0.694, 0.251],
            chroma_key_tolerance: 0.26,
            chroma_key_softness: 0.10,
            transition_mode: 0,
            transition_progress: 1.0,
            delogo_mode: 0,
            delogo_rect: [0.0; 4],
            delogo_feather: 0.012,
            extra_delogo_rects: [[0.0; 4]; 3],
            extra_delogo_params: [[0.0; 4]; 3],
            bloom: 0.0,
            chromatic_aberration: 0.0,
            glitch: 0.0,
            light_leak: 0.0,
            camera_shake: 0.0,
            vhs: 0.0,
            time_sec: 0.0,
            crop_rect: [0.0, 0.0, 1.0, 1.0],
        }
    }
}

/// Full compositing layer submitted to [`GpuCompositor`] in bottom-to-top draw order.
#[derive(Debug, Clone, Copy)]
pub struct RenderLayer<'a> {
    pub source: LayerSource<'a>,
    pub opacity: f32,
    pub look: LookId,
    pub grade: BasicGrade,
    pub transform: LayerTransform,
    /// When `true`, aspect-fits the source inside the target canvas at `scale == 1.0`
    /// (letterbox/pillarbox) before applying user `scale` and pan.
    pub apply_aspect_fit: bool,
    /// Creative GPU effects, rotation, chroma key, grain, vignette, and creative transitions.
    pub effects: LayerEffects,
    /// Hardware GPU compositing blend mode for this layer.
    pub blend_mode: BlendMode,
    /// Optional camera Log-to-Rec.709 input transfer profile.
    pub log_profile: LogProfile,
    /// Optional path to an external `.cube` 3D LUT file.
    pub custom_lut_path: Option<&'a str>,
}

impl<'a> RenderLayer<'a> {
    /// Creates a video layer with aspect-fit enabled and identity grade/transform.
    pub fn video(frame: &'a DecodedFrame) -> Self {
        Self {
            source: LayerSource::Video(frame),
            opacity: 1.0,
            look: LookId::None,
            grade: BasicGrade::default(),
            transform: LayerTransform::default(),
            apply_aspect_fit: true,
            effects: LayerEffects::default(),
            blend_mode: BlendMode::Normal,
            log_profile: LogProfile::None,
            custom_lut_path: None,
        }
    }

    /// Creates an sRGB RGBA8 image or text layer with aspect-fit enabled and identity grade/transform.
    pub fn rgba(data: &'a [u8], width: u32, height: u32) -> Self {
        Self {
            source: LayerSource::Rgba {
                data,
                width,
                height,
            },
            opacity: 1.0,
            look: LookId::None,
            grade: BasicGrade::default(),
            transform: LayerTransform::default(),
            apply_aspect_fit: true,
            effects: LayerEffects::default(),
            blend_mode: BlendMode::Normal,
            log_profile: LogProfile::None,
            custom_lut_path: None,
        }
    }

    /// Creates a full-canvas solid color layer (`apply_aspect_fit: false` so 1×1 fills canvas).
    pub fn solid(rgba: [f32; 4]) -> Self {
        Self {
            source: LayerSource::Solid(rgba),
            opacity: 1.0,
            look: LookId::None,
            grade: BasicGrade::default(),
            transform: LayerTransform::default(),
            apply_aspect_fit: false,
            effects: LayerEffects::default(),
            blend_mode: BlendMode::Normal,
            log_profile: LogProfile::None,
            custom_lut_path: None,
        }
    }
}

/// Phase 0 single video layer API kept intact for full backward compatibility.
#[derive(Debug, Clone, Copy)]
pub struct CompositeLayer<'a> {
    pub frame: &'a DecodedFrame,
    pub opacity: f32,
    pub look: LookId,
}

impl<'a> From<&CompositeLayer<'a>> for RenderLayer<'a> {
    fn from(layer: &CompositeLayer<'a>) -> Self {
        Self {
            source: LayerSource::Video(layer.frame),
            opacity: layer.opacity,
            look: layer.look,
            grade: BasicGrade::default(),
            transform: LayerTransform::default(),
            // Preserve exact Phase 0 stretch-to-target behavior for legacy CompositeLayer callers.
            apply_aspect_fit: false,
            effects: LayerEffects::default(),
            blend_mode: BlendMode::Normal,
            log_profile: LogProfile::None,
            custom_lut_path: None,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct LayerUniforms {
    color_space: u32,
    pixel_mode: u32,
    target_is_srgb: u32,
    lut_size: f32,

    opacity: f32,
    exposure: f32,
    contrast: f32,
    saturation: f32,

    uv_scale_x: f32,
    uv_scale_y: f32,
    offset_x: f32,
    offset_y: f32,

    apply_grade: u32,
    apply_lut: u32,
    rotation_cos: f32,
    rotation_sin: f32,

    vignette: f32,
    film_grain: f32,
    grain_seed: f32,
    corner_radius: f32,

    lut_intensity: f32,
    chroma_key_enabled: u32,
    chroma_key_r: f32,
    chroma_key_g: f32,

    chroma_key_b: f32,
    chroma_key_tolerance: f32,
    chroma_key_softness: f32,
    transition_mode: u32,

    transition_progress: f32,
    canvas_aspect: f32,
    delogo_mode: u32,
    delogo_feather: f32,

    delogo_x: f32,
    delogo_y: f32,
    delogo_w: f32,
    delogo_h: f32,

    extra_delogo_rects: [[f32; 4]; 3],
    extra_delogo_params: [[f32; 4]; 3],
    /// `[blur_radius, camera_shake, vhs, time_sec]` — 16-byte aligned WGSL motion/blur controls.
    blur_params: [f32; 4],
    /// `[bloom, chromatic_aberration, glitch, light_leak]` — 16-byte aligned creative FX controls.
    creative_fx: [f32; 4],
    /// `[crop_left, crop_top, crop_right_max, crop_bottom_max]` — 16-byte aligned source UV crop window.
    crop_rect: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SlotLayout {
    width: u32,
    height: u32,
    uv_width: u32,
    uv_height: u32,
    y_format: wgpu::TextureFormat,
    uv_format: wgpu::TextureFormat,
}

/// Reusable GPU upload resources for one composited layer index.
struct LayerGpuSlot {
    layout: SlotLayout,
    y_tex: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_tex: wgpu::Texture,
    uv_view: wgpu::TextureView,
    uniform_buf: wgpu::Buffer,
}

impl LayerGpuSlot {
    fn new(device: &wgpu::Device, layout: SlotLayout) -> Self {
        let y_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compositor-primary-plane"),
            size: wgpu::Extent3d {
                width: layout.width,
                height: layout.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: layout.y_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let uv_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compositor-uv-plane"),
            size: wgpu::Extent3d {
                width: layout.uv_width,
                height: layout.uv_height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: layout.uv_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let uv_view = uv_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compositor-layer-uniforms"),
            size: std::mem::size_of::<LayerUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            layout,
            y_tex,
            y_view,
            uv_tex,
            uv_view,
            uniform_buf,
        }
    }

    fn matches(&self, layout: SlotLayout) -> bool {
        self.layout == layout
    }
}

/// Reusable offscreen RGBA8 render target and aligned CPU readback buffer.
struct OffscreenTarget {
    width: u32,
    height: u32,
    padded_bytes_per_row: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    readback_buf: wgpu::Buffer,
}

impl OffscreenTarget {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let unpadded_bytes_per_row = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;

        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compositor-offscreen-rgba"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compositor-offscreen-readback"),
            size: u64::from(padded_bytes_per_row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        Self {
            width,
            height,
            padded_bytes_per_row,
            texture,
            view,
            readback_buf,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CustomLutKey {
    log_profile: LogProfile,
    look: LookId,
    cube_path: Option<String>,
}

/// Four hardware-exact premultiplied `wgpu::RenderPipeline`s for one target texture format.
struct BlendPipelineSet {
    pipeline_normal: wgpu::RenderPipeline,
    pipeline_multiply: wgpu::RenderPipeline,
    pipeline_screen: wgpu::RenderPipeline,
    pipeline_add: wgpu::RenderPipeline,
}

impl BlendPipelineSet {
    fn new(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        Self {
            pipeline_normal: create_composite_pipeline(
                device,
                layout,
                shader,
                target_format,
                BlendMode::Normal,
            ),
            pipeline_multiply: create_composite_pipeline(
                device,
                layout,
                shader,
                target_format,
                BlendMode::Multiply,
            ),
            pipeline_screen: create_composite_pipeline(
                device,
                layout,
                shader,
                target_format,
                BlendMode::Screen,
            ),
            pipeline_add: create_composite_pipeline(
                device,
                layout,
                shader,
                target_format,
                BlendMode::Add,
            ),
        }
    }

    fn for_mode(&self, mode: BlendMode) -> &wgpu::RenderPipeline {
        match mode {
            BlendMode::Normal => &self.pipeline_normal,
            BlendMode::Multiply => &self.pipeline_multiply,
            BlendMode::Screen => &self.pipeline_screen,
            BlendMode::Add => &self.pipeline_add,
        }
    }
}

/// Shared `wgpu` compositor used for both live `egui` preview and exact offscreen export.
pub struct GpuCompositor {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    surface_format: wgpu::TextureFormat,
    supports_16bit_norm: bool,
    bind_group_layout: wgpu::BindGroupLayout,
    surface_pipelines: BlendPipelineSet,
    offscreen_pipelines: Option<BlendPipelineSet>,
    linear_sampler: wgpu::Sampler,
    // Keep underlying 3D textures alive alongside their views for all 9 LookId entries.
    _lut_textures: Vec<wgpu::Texture>,
    lut_views: Vec<wgpu::TextureView>,
    // Cached composed 3D LUTs for Camera Log IDT and/or external `.cube` LUT files.
    custom_lut_cache: HashMap<CustomLutKey, (wgpu::Texture, wgpu::TextureView)>,
    layer_slots: Vec<LayerGpuSlot>,
    offscreen: Option<OffscreenTarget>,
}

impl GpuCompositor {
    /// Creates a headless compositor targeting `Rgba8UnormSrgb` (for tests, CLI tools, and export).
    pub fn new_headless() -> Result<Self, CompositorError> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .or_else(|| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
            }))
        })
        .ok_or(CompositorError::NoAdapter)?;

        let required_features = if adapter
            .features()
            .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
        {
            wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        } else {
            wgpu::Features::empty()
        };

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("colliecut-headless-compositor"),
                required_features,
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::default(),
            },
            None,
        ))?;

        info!(
            adapter = %adapter.get_info().name,
            backend = ?adapter.get_info().backend,
            supports_16bit_norm = required_features.contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM),
            "initialized headless GpuCompositor"
        );

        Self::new_with_device(
            Arc::new(device),
            Arc::new(queue),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        )
    }

    /// Creates a compositor sharing an existing `wgpu` device and queue (e.g., from `eframe`/`egui-wgpu`).
    ///
    /// Automatically detects `TEXTURE_FORMAT_16BIT_NORM` support and transparently falls back to
    /// portable `Rg8Unorm`/`Rgba8Unorm` 16-bit decoding for `P010` when the feature is not enabled.
    pub fn new_with_device(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        surface_format: wgpu::TextureFormat,
    ) -> Result<Self, CompositorError> {
        let supports_16bit_norm = device
            .features()
            .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("colliecut-composite-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/composite.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compositor-bind-group-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compositor-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let surface_pipelines =
            BlendPipelineSet::new(&device, &pipeline_layout, &shader, surface_format);
        let offscreen_pipelines = if surface_format == wgpu::TextureFormat::Rgba8UnormSrgb {
            None
        } else {
            Some(BlendPipelineSet::new(
                &device,
                &pipeline_layout,
                &shader,
                wgpu::TextureFormat::Rgba8UnormSrgb,
            ))
        };

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("compositor-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let mut lut_textures = Vec::with_capacity(LookId::ALL.len());
        let mut lut_views = Vec::with_capacity(LookId::ALL.len());
        for look in LookId::ALL {
            let lut_bytes = bake_lut3d(look, DEFAULT_LUT_SIZE);
            let size_u32 = DEFAULT_LUT_SIZE as u32;
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(look.display_name()),
                size: wgpu::Extent3d {
                    width: size_u32,
                    height: size_u32,
                    depth_or_array_layers: size_u32,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &lut_bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size_u32 * 4),
                    rows_per_image: Some(size_u32),
                },
                wgpu::Extent3d {
                    width: size_u32,
                    height: size_u32,
                    depth_or_array_layers: size_u32,
                },
            );
            let view = tex.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D3),
                ..Default::default()
            });
            lut_textures.push(tex);
            lut_views.push(view);
        }

        debug!(
            ?surface_format,
            supports_16bit_norm,
            lut_count = lut_textures.len(),
            "created GpuCompositor"
        );

        Ok(Self {
            device,
            queue,
            surface_format,
            supports_16bit_norm,
            bind_group_layout,
            surface_pipelines,
            offscreen_pipelines,
            linear_sampler,
            _lut_textures: lut_textures,
            lut_views,
            custom_lut_cache: HashMap::new(),
            layer_slots: Vec::new(),
            offscreen: None,
        })
    }

    /// Renders Phase 0 `CompositeLayer`s directly into `target` (delegates to [`Self::render_layers_to_texture`]).
    pub fn render_to_texture(
        &mut self,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        layers: &[CompositeLayer<'_>],
    ) -> Result<(), CompositorError> {
        let adapted: Vec<RenderLayer<'_>> = layers.iter().map(RenderLayer::from).collect();
        self.render_layers_to_texture(target, width, height, &adapted)
    }

    /// Renders Phase 0 `CompositeLayer`s offscreen into tightly packed sRGB RGBA8 bytes
    /// (delegates to [`Self::render_layers_offscreen_rgba`]).
    pub fn render_offscreen_rgba(
        &mut self,
        width: u32,
        height: u32,
        layers: &[CompositeLayer<'_>],
    ) -> Result<Vec<u8>, CompositorError> {
        let adapted: Vec<RenderLayer<'_>> = layers.iter().map(RenderLayer::from).collect();
        self.render_layers_offscreen_rgba(width, height, &adapted)
    }

    /// Renders `layers` in bottom-to-top order directly into `target` (for live preview).
    pub fn render_layers_to_texture(
        &mut self,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        layers: &[RenderLayer<'_>],
    ) -> Result<(), CompositorError> {
        if width == 0 || height == 0 {
            return Err(CompositorError::InvalidDimensions { width, height });
        }
        self.ensure_texture_extent(width, height)?;

        let target_is_srgb = self.surface_format.is_srgb();
        let prepared_layers = self.prepare_render_layers(layers, width, height, target_is_srgb)?;

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor-render-to-texture"),
            });
        record_composite_pass(&mut encoder, target, &self.surface_pipelines, &prepared_layers);
        self.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    /// Renders `layers` offscreen into `Rgba8UnormSrgb` using the exact same shader pipeline and
    /// reads back tightly packed `width * height * 4` sRGB-encoded RGBA8 bytes (unpadding 256-byte row alignment).
    pub fn render_layers_offscreen_rgba(
        &mut self,
        width: u32,
        height: u32,
        layers: &[RenderLayer<'_>],
    ) -> Result<Vec<u8>, CompositorError> {
        if width == 0 || height == 0 {
            return Err(CompositorError::InvalidDimensions { width, height });
        }
        self.ensure_texture_extent(width, height)?;

        let recreate = self
            .offscreen
            .as_ref()
            .is_none_or(|o| o.width != width || o.height != height);
        if recreate {
            self.offscreen = Some(OffscreenTarget::new(&self.device, width, height));
        }

        let prepared_layers = self.prepare_render_layers(layers, width, height, true)?;
        let pipelines = self
            .offscreen_pipelines
            .as_ref()
            .unwrap_or(&self.surface_pipelines);
        let offscreen = self.offscreen.as_ref().expect("offscreen target allocated");

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor-render-offscreen-rgba"),
            });
        record_composite_pass(&mut encoder, &offscreen.view, pipelines, &prepared_layers);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &offscreen.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &offscreen.readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(offscreen.padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let buffer_slice = offscreen.readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer_slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device.poll(wgpu::Maintain::Wait);

        let map_result = rx
            .recv()
            .map_err(|e| CompositorError::BufferMapFailed(e.to_string()))?;
        if let Err(err) = map_result {
            return Err(CompositorError::BufferMapFailed(err.to_string()));
        }

        let unpadded_row = (width as usize) * 4;
        let padded_row = offscreen.padded_bytes_per_row as usize;
        let total_bytes = unpadded_row * (height as usize);
        let mut rgba = vec![0u8; total_bytes];
        {
            let mapped = buffer_slice.get_mapped_range();
            if padded_row == unpadded_row {
                rgba.copy_from_slice(&mapped[..total_bytes]);
            } else {
                for row in 0..(height as usize) {
                    let src_start = row * padded_row;
                    let dst_start = row * unpadded_row;
                    rgba[dst_start..dst_start + unpadded_row]
                        .copy_from_slice(&mapped[src_start..src_start + unpadded_row]);
                }
            }
        }
        offscreen.readback_buf.unmap();

        Ok(rgba)
    }

    fn ensure_texture_extent(&self, width: u32, height: u32) -> Result<(), CompositorError> {
        let max_dimension = self.device.limits().max_texture_dimension_2d;
        if texture_extent_supported(max_dimension, width, height) {
            Ok(())
        } else {
            Err(CompositorError::TextureExceedsDeviceLimit {
                width,
                height,
                max_dimension,
            })
        }
    }

    fn ensure_slot(&mut self, slot_idx: usize, layout: SlotLayout) -> Result<(), CompositorError> {
        self.ensure_texture_extent(layout.width, layout.height)?;
        self.ensure_texture_extent(layout.uv_width, layout.uv_height)?;
        if slot_idx == self.layer_slots.len() {
            self.layer_slots.push(LayerGpuSlot::new(&self.device, layout));
        } else if slot_idx < self.layer_slots.len() && !self.layer_slots[slot_idx].matches(layout) {
            self.layer_slots[slot_idx] = LayerGpuSlot::new(&self.device, layout);
        } else if slot_idx > self.layer_slots.len() {
            return Err(CompositorError::InvalidDimensions {
                width: layout.width,
                height: layout.height,
            });
        }
        Ok(())
    }

    fn prepare_render_layers(
        &mut self,
        layers: &[RenderLayer<'_>],
        target_w: u32,
        target_h: u32,
        target_is_srgb: bool,
    ) -> Result<Vec<(wgpu::BindGroup, BlendMode)>, CompositorError> {
        let mut prepared = Vec::with_capacity(layers.len());

        for (slot_idx, layer) in layers.iter().enumerate() {
            let (src_w, src_h, pixel_mode, color_space_code) = match layer.source {
                LayerSource::Video(frame) => {
                    if frame.width == 0 || frame.height == 0 {
                        return Err(CompositorError::InvalidFrameDimensions {
                            width: frame.width,
                            height: frame.height,
                        });
                    }

                    let chroma_w = frame.width.div_ceil(2);
                    let chroma_h = frame.height.div_ceil(2);
                    let (pixel_mode, y_format, uv_format, min_y_row, min_uv_row) =
                        match frame.layout {
                            PixelLayout::Nv12 => (
                                0u32,
                                wgpu::TextureFormat::R8Unorm,
                                wgpu::TextureFormat::Rg8Unorm,
                                frame.width as usize,
                                (chroma_w as usize) * 2,
                            ),
                            PixelLayout::P010 if self.supports_16bit_norm => (
                                1u32,
                                wgpu::TextureFormat::R16Unorm,
                                wgpu::TextureFormat::Rg16Unorm,
                                (frame.width as usize) * 2,
                                (chroma_w as usize) * 4,
                            ),
                            PixelLayout::P010 => (
                                2u32,
                                wgpu::TextureFormat::Rg8Unorm,
                                wgpu::TextureFormat::Rgba8Unorm,
                                (frame.width as usize) * 2,
                                (chroma_w as usize) * 4,
                            ),
                        };

                    let y_stride = frame.y_stride as usize;
                    let uv_stride = frame.uv_stride as usize;
                    let required_y_bytes = if frame.height == 1 {
                        min_y_row
                    } else {
                        y_stride * (frame.height as usize - 1) + min_y_row
                    };
                    if y_stride < min_y_row || frame.y_plane.len() < required_y_bytes {
                        return Err(CompositorError::InvalidFramePlane {
                            plane: "Y",
                            expected: required_y_bytes.max(min_y_row * frame.height as usize),
                            actual: frame.y_plane.len(),
                        });
                    }

                    let required_uv_bytes = if chroma_h == 1 {
                        min_uv_row
                    } else {
                        uv_stride * (chroma_h as usize - 1) + min_uv_row
                    };
                    if uv_stride < min_uv_row || frame.uv_plane.len() < required_uv_bytes {
                        return Err(CompositorError::InvalidFramePlane {
                            plane: "UV",
                            expected: required_uv_bytes.max(min_uv_row * chroma_h as usize),
                            actual: frame.uv_plane.len(),
                        });
                    }

                    self.ensure_slot(
                        slot_idx,
                        SlotLayout {
                            width: frame.width,
                            height: frame.height,
                            uv_width: chroma_w,
                            uv_height: chroma_h,
                            y_format,
                            uv_format,
                        },
                    )?;

                    let slot = &self.layer_slots[slot_idx];
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &slot.y_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &frame.y_plane,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(frame.y_stride),
                            rows_per_image: Some(frame.height),
                        },
                        wgpu::Extent3d {
                            width: frame.width,
                            height: frame.height,
                            depth_or_array_layers: 1,
                        },
                    );
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &slot.uv_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &frame.uv_plane,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(frame.uv_stride),
                            rows_per_image: Some(chroma_h),
                        },
                        wgpu::Extent3d {
                            width: chroma_w,
                            height: chroma_h,
                            depth_or_array_layers: 1,
                        },
                    );

                    let cs = match frame.color_space {
                        ColorSpace::Rec709 | ColorSpace::Unknown => 0u32,
                        ColorSpace::Bt2020Hlg => 1u32,
                        ColorSpace::Bt2020Pq => 2u32,
                    };
                    (frame.width, frame.height, pixel_mode, cs)
                }
                LayerSource::Rgba {
                    data,
                    width,
                    height,
                } => {
                    if width == 0 || height == 0 {
                        return Err(CompositorError::InvalidFrameDimensions { width, height });
                    }
                    let expected = (width as usize) * (height as usize) * 4;
                    if data.len() < expected {
                        return Err(CompositorError::InvalidFramePlane {
                            plane: "RGBA",
                            expected,
                            actual: data.len(),
                        });
                    }

                    self.ensure_slot(
                        slot_idx,
                        SlotLayout {
                            width,
                            height,
                            uv_width: 1,
                            uv_height: 1,
                            y_format: wgpu::TextureFormat::Rgba8Unorm,
                            uv_format: wgpu::TextureFormat::R8Unorm,
                        },
                    )?;
                    let slot = &self.layer_slots[slot_idx];
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &slot.y_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &data[..expected],
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(width * 4),
                            rows_per_image: Some(height),
                        },
                        wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                    );
                    (width, height, 3u32, 0u32)
                }
                LayerSource::Solid(rgba) => {
                    let pixel = [
                        pack_srgb_channel(rgba[0]),
                        pack_srgb_channel(rgba[1]),
                        pack_srgb_channel(rgba[2]),
                        pack_srgb_channel(rgba[3]),
                    ];
                    self.ensure_slot(
                        slot_idx,
                        SlotLayout {
                            width: 1,
                            height: 1,
                            uv_width: 1,
                            uv_height: 1,
                            y_format: wgpu::TextureFormat::Rgba8Unorm,
                            uv_format: wgpu::TextureFormat::R8Unorm,
                        },
                    )?;
                    let slot = &self.layer_slots[slot_idx];
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &slot.y_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &pixel,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(4),
                            rows_per_image: Some(1),
                        },
                        wgpu::Extent3d {
                            width: 1,
                            height: 1,
                            depth_or_array_layers: 1,
                        },
                    );
                    (target_w, target_h, 3u32, 0u32)
                }
            };

            let (fit_w, fit_h) = if layer.apply_aspect_fit {
                let src_aspect = (src_w as f32) / (src_h as f32);
                let dst_aspect = (target_w as f32) / (target_h as f32);
                if src_aspect > dst_aspect {
                    (1.0_f32, dst_aspect / src_aspect)
                } else if src_aspect < dst_aspect {
                    (src_aspect / dst_aspect, 1.0_f32)
                } else {
                    (1.0_f32, 1.0_f32)
                }
            } else {
                (1.0_f32, 1.0_f32)
            };

            let raw_scale = layer.transform.scale;
            let (uv_scale_x, uv_scale_y, effective_opacity) =
                if raw_scale.is_finite() && raw_scale > 1e-4 {
                    (
                        1.0 / (fit_w * raw_scale),
                        1.0 / (fit_h * raw_scale),
                        layer.opacity.clamp(0.0, 1.0),
                    )
                } else {
                    (1.0, 1.0, 0.0)
                };

            let offset_x = if layer.transform.offset_x.is_finite() {
                layer.transform.offset_x
            } else {
                0.0
            };
            let offset_y = if layer.transform.offset_y.is_finite() {
                layer.transform.offset_y
            } else {
                0.0
            };

            let exposure = if layer.grade.exposure.is_finite() {
                layer.grade.exposure
            } else {
                0.0
            };
            let contrast = if layer.grade.contrast.is_finite() {
                layer.grade.contrast
            } else {
                1.0
            };
            let saturation = if layer.grade.saturation.is_finite() {
                layer.grade.saturation
            } else {
                1.0
            };
            let sanitized_grade = BasicGrade {
                exposure,
                contrast,
                saturation,
            };

            let cube_path = layer
                .custom_lut_path
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let needs_custom_lut = layer.log_profile != LogProfile::None || cube_path.is_some();
            let custom_lut_key = if needs_custom_lut {
                let key = CustomLutKey {
                    log_profile: layer.log_profile,
                    look: layer.look,
                    cube_path: cube_path.map(str::to_string),
                };
                if !self.custom_lut_cache.contains_key(&key) {
                    let parsed_cube = cube_path.and_then(|p| match load_cube_lut_file(Path::new(p)) {
                        Ok(lut) => Some(lut),
                        Err(err) => {
                            warn!(path = %p, error = %err, "failed to load .cube LUT");
                            None
                        }
                    });
                    let lut_bytes = bake_composed_lut3d(
                        layer.log_profile,
                        layer.look,
                        parsed_cube.as_ref(),
                        DEFAULT_LUT_SIZE,
                    );
                    let size_u32 = DEFAULT_LUT_SIZE as u32;
                    let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("compositor-custom-composed-lut3d"),
                        size: wgpu::Extent3d {
                            width: size_u32,
                            height: size_u32,
                            depth_or_array_layers: size_u32,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D3,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    });
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &lut_bytes,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(size_u32 * 4),
                            rows_per_image: Some(size_u32),
                        },
                        wgpu::Extent3d {
                            width: size_u32,
                            height: size_u32,
                            depth_or_array_layers: size_u32,
                        },
                    );
                    let view = tex.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D3),
                        ..Default::default()
                    });
                    if self.custom_lut_cache.len() >= 32 {
                        self.custom_lut_cache.clear();
                    }
                    self.custom_lut_cache.insert(key.clone(), (tex, view));
                }
                Some(key)
            } else {
                None
            };

            let fx = layer.effects;
            let rot = if fx.rotation_rad.is_finite() {
                fx.rotation_rad
            } else {
                0.0
            };
            let (rotation_sin, rotation_cos) = rot.sin_cos();
            let apply_lut = layer.look != LookId::None || needs_custom_lut;

            let uniforms = LayerUniforms {
                color_space: color_space_code,
                pixel_mode,
                target_is_srgb: u32::from(target_is_srgb),
                lut_size: DEFAULT_LUT_SIZE as f32,
                opacity: effective_opacity,
                exposure: sanitized_grade.exposure,
                contrast: sanitized_grade.contrast,
                saturation: sanitized_grade.saturation,
                uv_scale_x,
                uv_scale_y,
                offset_x,
                offset_y,
                apply_grade: u32::from(!sanitized_grade.is_identity()),
                apply_lut: u32::from(apply_lut),
                rotation_cos,
                rotation_sin,
                vignette: fx.vignette.clamp(0.0, 1.0),
                film_grain: fx.film_grain.clamp(0.0, 1.0),
                grain_seed: if fx.grain_seed.is_finite() {
                    fx.grain_seed
                } else {
                    0.0
                },
                corner_radius: fx.corner_radius.clamp(0.0, 0.5),
                lut_intensity: fx.lut_intensity.clamp(0.0, 1.0),
                chroma_key_enabled: u32::from(fx.chroma_key_enabled),
                chroma_key_r: fx.chroma_key_rgb[0].clamp(0.0, 1.0),
                chroma_key_g: fx.chroma_key_rgb[1].clamp(0.0, 1.0),
                chroma_key_b: fx.chroma_key_rgb[2].clamp(0.0, 1.0),
                chroma_key_tolerance: fx.chroma_key_tolerance.clamp(0.02, 0.8),
                chroma_key_softness: fx.chroma_key_softness.clamp(0.01, 0.4),
                transition_mode: fx.transition_mode,
                transition_progress: fx.transition_progress.clamp(0.0, 1.0),
                canvas_aspect: (target_w as f32) / (target_h.max(1) as f32),
                delogo_mode: fx.delogo_mode.min(3),
                delogo_feather: fx.delogo_feather.clamp(0.001, 0.08),
                delogo_x: fx.delogo_rect[0].clamp(0.0, 0.995),
                delogo_y: fx.delogo_rect[1].clamp(0.0, 0.995),
                delogo_w: fx.delogo_rect[2].clamp(0.004, 1.0),
                delogo_h: fx.delogo_rect[3].clamp(0.004, 1.0),
                extra_delogo_rects: std::array::from_fn(|i| {
                    let r = fx.extra_delogo_rects[i];
                    [
                        r[0].clamp(0.0, 0.995),
                        r[1].clamp(0.0, 0.995),
                        r[2].clamp(0.004, 1.0),
                        r[3].clamp(0.004, 1.0),
                    ]
                }),
                extra_delogo_params: std::array::from_fn(|i| {
                    let p = fx.extra_delogo_params[i];
                    [
                        p[0].clamp(0.0, 3.0),
                        p[1].clamp(0.001, 0.08),
                        0.0,
                        0.0,
                    ]
                }),
                blur_params: [
                    fx.blur_radius.clamp(0.0, 1.0),
                    fx.camera_shake.clamp(0.0, 1.0),
                    fx.vhs.clamp(0.0, 1.0),
                    if fx.time_sec.is_finite() {
                        fx.time_sec
                    } else {
                        0.0
                    },
                ],
                creative_fx: [
                    fx.bloom.clamp(0.0, 1.0),
                    fx.chromatic_aberration.clamp(0.0, 1.0),
                    fx.glitch.clamp(0.0, 1.0),
                    fx.light_leak.clamp(0.0, 1.0),
                ],
                crop_rect: {
                    let l = fx.crop_rect[0].clamp(0.0, 0.98);
                    let t = fx.crop_rect[1].clamp(0.0, 0.98);
                    let r = fx.crop_rect[2].clamp((l + 0.01).min(1.0), 1.0);
                    let b = fx.crop_rect[3].clamp((t + 0.01).min(1.0), 1.0);
                    [l, t, r, b]
                },
            };

            let slot = &self.layer_slots[slot_idx];
            self.queue
                .write_buffer(&slot.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

            let lut_view_ref = custom_lut_key
                .as_ref()
                .and_then(|k| self.custom_lut_cache.get(k).map(|(_, v)| v))
                .unwrap_or(&self.lut_views[layer.look.index()]);

            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compositor-layer-bind-group"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&slot.y_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&slot.uv_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(lut_view_ref),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: slot.uniform_buf.as_entire_binding(),
                    },
                ],
            });
            prepared.push((bind_group, layer.blend_mode));
        }

        Ok(prepared)
    }
}

/// Returns the hardware-exact premultiplied `wgpu::BlendState` for `mode`.
pub fn blend_state_for(mode: BlendMode) -> wgpu::BlendState {
    let premul_alpha = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    };
    match mode {
        BlendMode::Normal => wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        BlendMode::Multiply => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Dst,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: premul_alpha,
        },
        BlendMode::Screen => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::OneMinusDst,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: premul_alpha,
        },
        BlendMode::Add => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: premul_alpha,
        },
    }
}

#[inline]
fn pack_srgb_channel(v: f32) -> u8 {
    let clamped = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (clamped * 255.0).round() as u8
}

fn create_composite_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    target_format: wgpu::TextureFormat,
    blend_mode: BlendMode,
) -> wgpu::RenderPipeline {
    let label = match blend_mode {
        BlendMode::Normal => "colliecut-composite-pipeline-normal",
        BlendMode::Multiply => "colliecut-composite-pipeline-multiply",
        BlendMode::Screen => "colliecut-composite-pipeline-screen",
        BlendMode::Add => "colliecut-composite-pipeline-add",
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(blend_state_for(blend_mode)),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview: None,
        cache: None,
    })
}

fn record_composite_pass(
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    pipelines: &BlendPipelineSet,
    layers: &[(wgpu::BindGroup, BlendMode)],
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("colliecut-composite-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                }),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
    });

    let mut active_mode: Option<BlendMode> = None;
    for (bg, mode) in layers {
        if active_mode != Some(*mode) {
            pass.set_pipeline(pipelines.for_mode(*mode));
            active_mode = Some(*mode);
        }
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_extent_rejects_zero_and_over_device_limit() {
        assert!(texture_extent_supported(8192, 1920, 1080));
        assert!(texture_extent_supported(8192, 8192, 4320));
        assert!(!texture_extent_supported(8192, 0, 1080));
        assert!(!texture_extent_supported(8192, 1920, 0));
        assert!(!texture_extent_supported(8192, 16384, 4320));
        assert!(!texture_extent_supported(0, 16, 16));
    }

    #[test]
    fn layer_uniforms_matches_wgsl_16_byte_alignment() {
        assert_eq!(std::mem::size_of::<LayerUniforms>(), 288);
        assert_eq!(std::mem::size_of::<LayerUniforms>() % 16, 0);
    }

    #[test]
    fn blend_state_matches_exact_premultiplied_factors_for_all_four_modes() {
        assert_eq!(
            blend_state_for(BlendMode::Normal),
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING
        );

        let expected_alpha = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };

        assert_eq!(
            blend_state_for(BlendMode::Multiply),
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Dst,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: expected_alpha,
            }
        );

        assert_eq!(
            blend_state_for(BlendMode::Screen),
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::OneMinusDst,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: expected_alpha,
            }
        );

        assert_eq!(
            blend_state_for(BlendMode::Add),
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: expected_alpha,
            }
        );
    }
}
