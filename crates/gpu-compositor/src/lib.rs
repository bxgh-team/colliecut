//! `wgpu`-based GPU video compositor supporting NV12/P010 upload,
//! Rec.709 and BT.2020 HLG/PQ tone-mapping, and Editroom's 8 baked 3D film LUTs.

pub mod lut;

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
pub use egui_wgpu::wgpu;
use media_engine::{ColorSpace, DecodedFrame, PixelLayout};
pub use project_model;
use thiserror::Error;
use tracing::{debug, info};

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
}

/// A single video layer submitted to [`GpuCompositor`] in bottom-to-top draw order.
#[derive(Debug, Clone, Copy)]
pub struct CompositeLayer<'a> {
    pub frame: &'a DecodedFrame,
    pub opacity: f32,
    pub look: LookId,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct LayerUniforms {
    color_space: u32,
    pixel_mode: u32,
    target_is_srgb: u32,
    lut_size: f32,
    opacity: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

/// Reusable GPU upload resources for one composited layer index.
struct LayerGpuSlot {
    width: u32,
    height: u32,
    y_format: wgpu::TextureFormat,
    uv_format: wgpu::TextureFormat,
    y_tex: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_tex: wgpu::Texture,
    uv_view: wgpu::TextureView,
    uniform_buf: wgpu::Buffer,
}

impl LayerGpuSlot {
    fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        y_format: wgpu::TextureFormat,
        uv_format: wgpu::TextureFormat,
    ) -> Self {
        let chroma_w = width.div_ceil(2);
        let chroma_h = height.div_ceil(2);

        let y_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compositor-y-plane"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: y_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let uv_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compositor-uv-plane"),
            size: wgpu::Extent3d {
                width: chroma_w,
                height: chroma_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: uv_format,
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
            width,
            height,
            y_format,
            uv_format,
            y_tex,
            y_view,
            uv_tex,
            uv_view,
            uniform_buf,
        }
    }

    fn matches(
        &self,
        width: u32,
        height: u32,
        y_format: wgpu::TextureFormat,
        uv_format: wgpu::TextureFormat,
    ) -> bool {
        self.width == width
            && self.height == height
            && self.y_format == y_format
            && self.uv_format == uv_format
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

/// Shared `wgpu` compositor used for both live `egui` preview and exact offscreen export.
pub struct GpuCompositor {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    surface_format: wgpu::TextureFormat,
    supports_16bit_norm: bool,
    bind_group_layout: wgpu::BindGroupLayout,
    surface_pipeline: wgpu::RenderPipeline,
    offscreen_pipeline: Option<wgpu::RenderPipeline>,
    linear_sampler: wgpu::Sampler,
    // Keep underlying 3D textures alive alongside their views for all 9 LookId entries.
    _lut_textures: Vec<wgpu::Texture>,
    lut_views: Vec<wgpu::TextureView>,
    layer_slots: Vec<LayerGpuSlot>,
    offscreen: Option<OffscreenTarget>,
}

impl GpuCompositor {
    /// Creates a headless compositor targeting `Rgba8UnormSrgb` (for tests, CLI tools, and export).
    pub fn new_headless() -> Result<Self, CompositorError> {
        let instance = wgpu::Instance::default();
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

        let surface_pipeline =
            create_composite_pipeline(&device, &pipeline_layout, &shader, surface_format);
        let offscreen_pipeline = if surface_format == wgpu::TextureFormat::Rgba8UnormSrgb {
            None
        } else {
            Some(create_composite_pipeline(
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
            surface_pipeline,
            offscreen_pipeline,
            linear_sampler,
            _lut_textures: lut_textures,
            lut_views,
            layer_slots: Vec::new(),
            offscreen: None,
        })
    }

    /// Renders `layers` in bottom-to-top order directly into `target` (for live preview).
    pub fn render_to_texture(
        &mut self,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        layers: &[CompositeLayer<'_>],
    ) -> Result<(), CompositorError> {
        if width == 0 || height == 0 {
            return Err(CompositorError::InvalidDimensions { width, height });
        }

        let target_is_srgb = self.surface_format.is_srgb();
        let bind_groups = self.prepare_layers(layers, target_is_srgb)?;

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor-render-to-texture"),
            });
        record_composite_pass(&mut encoder, target, &self.surface_pipeline, &bind_groups);
        self.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    /// Renders `layers` offscreen into `Rgba8UnormSrgb` using the exact same shader pipeline and
    /// reads back tightly packed `width * height * 4` sRGB-encoded RGBA8 bytes (unpadding 256-byte row alignment).
    pub fn render_offscreen_rgba(
        &mut self,
        width: u32,
        height: u32,
        layers: &[CompositeLayer<'_>],
    ) -> Result<Vec<u8>, CompositorError> {
        if width == 0 || height == 0 {
            return Err(CompositorError::InvalidDimensions { width, height });
        }

        let recreate = self
            .offscreen
            .as_ref()
            .is_none_or(|o| o.width != width || o.height != height);
        if recreate {
            self.offscreen = Some(OffscreenTarget::new(&self.device, width, height));
        }

        let bind_groups = self.prepare_layers(layers, true)?;
        let pipeline = self
            .offscreen_pipeline
            .as_ref()
            .unwrap_or(&self.surface_pipeline);
        let offscreen = self.offscreen.as_ref().expect("offscreen target allocated");

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor-render-offscreen-rgba"),
            });
        record_composite_pass(&mut encoder, &offscreen.view, pipeline, &bind_groups);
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

    fn prepare_layers(
        &mut self,
        layers: &[CompositeLayer<'_>],
        target_is_srgb: bool,
    ) -> Result<Vec<wgpu::BindGroup>, CompositorError> {
        let mut bind_groups = Vec::with_capacity(layers.len());

        for (slot_idx, layer) in layers.iter().enumerate() {
            let frame = layer.frame;
            if frame.width == 0 || frame.height == 0 {
                return Err(CompositorError::InvalidFrameDimensions {
                    width: frame.width,
                    height: frame.height,
                });
            }

            let chroma_w = frame.width.div_ceil(2);
            let chroma_h = frame.height.div_ceil(2);
            let (pixel_mode, y_format, uv_format, min_y_row, min_uv_row) = match frame.layout {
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

            if slot_idx == self.layer_slots.len() {
                self.layer_slots.push(LayerGpuSlot::new(
                    &self.device,
                    frame.width,
                    frame.height,
                    y_format,
                    uv_format,
                ));
            } else if !self.layer_slots[slot_idx]
                .matches(frame.width, frame.height, y_format, uv_format)
            {
                self.layer_slots[slot_idx] = LayerGpuSlot::new(
                    &self.device,
                    frame.width,
                    frame.height,
                    y_format,
                    uv_format,
                );
            }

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

            let uniforms = LayerUniforms {
                color_space: match frame.color_space {
                    ColorSpace::Rec709 | ColorSpace::Unknown => 0,
                    ColorSpace::Bt2020Hlg => 1,
                    ColorSpace::Bt2020Pq => 2,
                },
                pixel_mode,
                target_is_srgb: u32::from(target_is_srgb),
                lut_size: DEFAULT_LUT_SIZE as f32,
                opacity: layer.opacity.clamp(0.0, 1.0),
                _pad0: 0.0,
                _pad1: 0.0,
                _pad2: 0.0,
            };
            self.queue
                .write_buffer(&slot.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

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
                        resource: wgpu::BindingResource::TextureView(
                            &self.lut_views[layer.look.index()],
                        ),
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
            bind_groups.push(bind_group);
        }

        Ok(bind_groups)
    }
}

fn create_composite_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    target_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("colliecut-composite-pipeline"),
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
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
    pipeline: &wgpu::RenderPipeline,
    bind_groups: &[wgpu::BindGroup],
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

    pass.set_pipeline(pipeline);
    for bg in bind_groups {
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }
}
