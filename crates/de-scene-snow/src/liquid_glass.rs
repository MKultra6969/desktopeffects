//! Liquid Glass Dual-Kawase blur pyramid, backdrop resource management, and
//! GPU uniform layouts for `kawase_blur.wgsl` and `rain_glass.wgsl`.

use std::num::NonZeroU64;

use bytemuck::{Pod, Zeroable};
use de_core::types::BackdropImage;
use wgpu::{
    AddressMode, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, Buffer,
    BufferBindingType, BufferDescriptor, BufferUsages, Color, ColorTargetState, ColorWrites,
    CommandEncoder, Device, Extent3d, FilterMode, FragmentState, LoadOp, MipmapFilterMode,
    Operations, Origin3d, PipelineLayoutDescriptor, PrimitiveState, Queue,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor,
    Sampler, SamplerBindingType, SamplerDescriptor, ShaderModuleDescriptor, ShaderSource,
    ShaderStages, StoreOp, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect,
    TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
    TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
};

/// Embedded WGSL source for the Dual-Kawase downsample/upsample shader.
pub const KAWASE_BLUR_WGSL: &str = include_str!("../shaders/kawase_blur.wgsl");

/// Embedded WGSL source for the anti-feedback clean-backdrop filter shader.
pub const CLEAN_BACKDROP_WGSL: &str = include_str!("../shaders/clean_backdrop.wgsl");

/// Embedded WGSL source for the two-pass Liquid Glass droplet shader.
pub const RAIN_GLASS_WGSL: &str = include_str!("../shaders/rain_glass.wgsl");

/// Maximum Dual-Kawase pyramid depth (`1/2`, `1/4`, `1/8`, `1/16`).
pub const MAX_BLUR_LEVELS: u32 = 4;

/// Uniform buffer for `clean_backdrop.wgsl` (32 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct CleanUniforms {
    pub texel_size: [f32; 2],
    pub dt_decay: f32,
    pub has_rain_field: u32,
    pub has_condensation: u32,
    pub _pad0: u32,
    pub _pad1: u32,
    pub _pad2: u32,
}

/// Optional previous-frame overlay mask views used to strip own droplets/condensation from
/// live screen captures that include the overlay (`BackdropImage::includes_overlay == true`).
#[derive(Default, Clone, Copy)]
pub struct OverlayMaskViews<'a> {
    pub rain_field: Option<&'a TextureView>,
    pub condensation: Option<&'a TextureView>,
    pub dt_secs: f32,
}

/// Uniform buffer for `kawase_blur.wgsl` (16 bytes).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct KawaseUniforms {
    pub texel_size: [f32; 2],
    pub offset: f32,
    pub _pad: f32,
}

/// Uniform buffer for `rain_glass.wgsl` (`GlassUniforms`, 96 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct GpuGlassUniforms {
    pub screen_size: [f32; 2],
    pub texel_size: [f32; 2],
    pub premultiplied: u32,
    pub opacity: f32,
    pub refraction_strength: f32,
    pub dispersion: f32,
    pub caustic_intensity: f32,
    pub has_backdrop: u32,
    pub backdrop_is_live: u32,
    pub time_of_day_tint: f32,
    pub time_of_day_hour: f32,
    pub garland_enabled: u32,
    pub bulb_count: u32,
    pub grid_size_x: u32,
    pub grid_size_y: u32,
    pub cell_px: f32,
    pub _pad0: [u32; 2],
    pub wallpaper_tint: [f32; 3],
    pub _pad1: f32,
}

/// Borrowed backdrop texture views returned by [`BackdropPyramid::sync_and_blur`].
pub struct BackdropViews<'a> {
    pub sharp: &'a TextureView,
    pub blur: &'a TextureView,
    pub has_backdrop: bool,
    pub is_live: bool,
    pub revision: u64,
    pub did_blur_pass: bool,
}

struct MipTarget {
    tex: Texture,
    view: TextureView,
    width: u32,
    height: u32,
}

struct CleanBackdropState {
    size: (u32, u32),
    raw_live_tex: Texture,
    raw_live_view: TextureView,
    hold_targets: [MipTarget; 2],
    clean_targets: [MipTarget; 2],
    hold_ping: usize,
    clean_ping: usize,
    initialized: bool,
}

/// Manages a cached RGBA8 backdrop texture and a 1..4 level Dual-Kawase blur pyramid.
///
/// Re-uploads and blurs only when the source image revision, live flag, dimensions,
/// pyramid depth, or blur strength actually changes; otherwise costs 0 GPU passes.
pub struct BackdropPyramid {
    kawase_bgl: BindGroupLayout,
    down_pipeline: RenderPipeline,
    up_pipeline: RenderPipeline,
    clean_bgl: BindGroupLayout,
    hold_pipeline: RenderPipeline,
    clean_pipeline: RenderPipeline,
    clean_uniform_buf: Buffer,
    linear_sampler: Sampler,
    _dummy_tex: Texture,
    dummy_view: TextureView,

    src_tex: Option<Texture>,
    src_view: Option<TextureView>,
    src_size: (u32, u32),
    clean_state: Option<CleanBackdropState>,

    down_mips: Vec<MipTarget>,
    up_mips: Vec<MipTarget>,
    down_uniform_bufs: Vec<Buffer>,
    up_uniform_bufs: Vec<Buffer>,
    down_bgs: Vec<BindGroup>,
    up_bgs: Vec<BindGroup>,

    last_revision: u64,
    last_is_live: bool,
    last_levels: u32,
    last_blur_strength: f32,
    has_valid_backdrop: bool,
    view_generation: u64,
}

impl BackdropPyramid {
    /// Creates Dual-Kawase pipelines, linear sampler, and a 1×1 transparent dummy texture.
    pub fn new(device: &Device, queue: &Queue) -> Self {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("kawase-blur-wgsl"),
            source: ShaderSource::Wgsl(KAWASE_BLUR_WGSL.into()),
        });

        let kawase_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("kawase-blur-bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(std::mem::size_of::<KawaseUniforms>() as u64),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("kawase-blur-pipeline-layout"),
            bind_group_layouts: &[Some(&kawase_bgl)],
            immediate_size: 0,
        });

        let make_pipeline = |label: &str, fs_entry: &str| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some("vs_fullscreen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some(fs_entry),
                    targets: &[Some(ColorTargetState {
                        format: TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let down_pipeline = make_pipeline("kawase-down-pipeline", "fs_kawase_down");
        let up_pipeline = make_pipeline("kawase-up-pipeline", "fs_kawase_up");

        let clean_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("clean-backdrop-wgsl"),
            source: ShaderSource::Wgsl(CLEAN_BACKDROP_WGSL.into()),
        });
        let tex_entry = |binding: u32| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let clean_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("clean-backdrop-bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<CleanUniforms>() as u64
                        ),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(2),
                tex_entry(3),
                tex_entry(4),
            ],
        });
        let clean_pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("clean-backdrop-pipeline-layout"),
            bind_group_layouts: &[Some(&clean_bgl)],
            immediate_size: 0,
        });
        let make_clean_pipeline = |label: &str, fs_entry: &str, format: TextureFormat| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&clean_pipeline_layout),
                vertex: VertexState {
                    module: &clean_shader,
                    entry_point: Some("vs_clean"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &clean_shader,
                    entry_point: Some(fs_entry),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let hold_pipeline = make_clean_pipeline(
            "clean-backdrop-hold-pipeline",
            "fs_overlay_hold",
            TextureFormat::R8Unorm,
        );
        let clean_pipeline = make_clean_pipeline(
            "clean-backdrop-filter-pipeline",
            "fs_clean_backdrop",
            TextureFormat::Rgba8Unorm,
        );
        let clean_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("clean-backdrop-ubuf"),
            size: std::mem::size_of::<CleanUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let linear_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("kawase-linear-sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let dummy_tex = device.create_texture(&TextureDescriptor {
            label: Some("backdrop-dummy-tex"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &dummy_tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &[0u8, 0, 0, 0],
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let dummy_view = dummy_tex.create_view(&TextureViewDescriptor::default());

        let max_passes = MAX_BLUR_LEVELS as usize;
        let make_ubuf = |label: String| {
            device.create_buffer(&BufferDescriptor {
                label: Some(&label),
                size: std::mem::size_of::<KawaseUniforms>() as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let down_uniform_bufs = (0..max_passes)
            .map(|i| make_ubuf(format!("kawase-down-ubuf-{i}")))
            .collect();
        let up_uniform_bufs = (0..max_passes)
            .map(|i| make_ubuf(format!("kawase-up-ubuf-{i}")))
            .collect();

        Self {
            kawase_bgl,
            down_pipeline,
            up_pipeline,
            clean_bgl,
            hold_pipeline,
            clean_pipeline,
            clean_uniform_buf,
            linear_sampler,
            _dummy_tex: dummy_tex,
            dummy_view,
            src_tex: None,
            src_view: None,
            src_size: (0, 0),
            clean_state: None,
            down_mips: Vec::new(),
            up_mips: Vec::new(),
            down_uniform_bufs,
            up_uniform_bufs,
            down_bgs: Vec::new(),
            up_bgs: Vec::new(),
            last_revision: 0,
            last_is_live: false,
            last_levels: 0,
            last_blur_strength: -1.0,
            has_valid_backdrop: false,
            view_generation: 0,
        }
    }

    /// Returns the 1×1 transparent dummy texture view for safe binding when backdrop is off.
    pub fn dummy_view(&self) -> &TextureView {
        &self.dummy_view
    }

    /// Returns `(sharp_view, blur_view, has_backdrop)` for the current cached state.
    pub fn current_views(&self) -> (&TextureView, &TextureView, bool) {
        if self.has_valid_backdrop
            && let (Some(sharp), Some(blur)) = (self.src_view.as_ref(), self.up_mips.first())
        {
            return (sharp, &blur.view, true);
        }
        (&self.dummy_view, &self.dummy_view, false)
    }

    /// Monotonically incremented whenever the returned sharp/blur texture views change.
    ///
    /// Downstream renderers can compare this value to know when to rebuild bind groups.
    pub fn view_generation(&self) -> u64 {
        self.view_generation
    }

    /// Returns `true` when the active cached backdrop originates from live screen capture.
    pub fn is_live(&self) -> bool {
        self.has_valid_backdrop && self.last_is_live
    }

    /// Returns the revision of the currently cached backdrop (or `0` when inactive).
    pub fn revision(&self) -> u64 {
        if self.has_valid_backdrop {
            self.last_revision
        } else {
            0
        }
    }

    /// Synchronizes `image` into GPU textures and encodes Dual-Kawase blur passes if dirty.
    ///
    /// - Returns `has_backdrop = false` and `dummy_view` when `image` is `None`, empty/truncated,
    ///   or `levels == 0`.
    /// - Performs **0 GPU passes** (`did_blur_pass == false`) when `revision`, `is_live`,
    ///   dimensions, `levels`, and `blur_strength` match the previously blurred pyramid.
    pub fn sync_and_blur(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        image: Option<&BackdropImage>,
        levels: u32,
        blur_strength: f32,
    ) -> BackdropViews<'_> {
        self.sync_and_blur_with_overlay_mask(
            device,
            queue,
            encoder,
            image,
            levels,
            blur_strength,
            OverlayMaskViews::default(),
        )
    }

    /// Synchronizes `image` into GPU textures, optionally strips our own overlay when
    /// `image.includes_overlay == true`, and encodes Dual-Kawase blur passes if dirty.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_and_blur_with_overlay_mask(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        image: Option<&BackdropImage>,
        levels: u32,
        blur_strength: f32,
        overlay_mask: OverlayMaskViews<'_>,
    ) -> BackdropViews<'_> {
        let Some(img) = image else {
            if self.has_valid_backdrop {
                self.has_valid_backdrop = false;
                self.view_generation = self.view_generation.wrapping_add(1);
            }
            return BackdropViews {
                sharp: &self.dummy_view,
                blur: &self.dummy_view,
                has_backdrop: false,
                is_live: false,
                revision: 0,
                did_blur_pass: false,
            };
        };

        let expected_bytes = (img.width as usize)
            .checked_mul(img.height as usize)
            .and_then(|px| px.checked_mul(4));
        let valid_image = levels > 0
            && img.width > 0
            && img.height > 0
            && expected_bytes.is_some_and(|n| n > 0 && img.rgba8.len() >= n);

        if !valid_image {
            if self.has_valid_backdrop {
                self.has_valid_backdrop = false;
                self.view_generation = self.view_generation.wrapping_add(1);
            }
            return BackdropViews {
                sharp: &self.dummy_view,
                blur: &self.dummy_view,
                has_backdrop: false,
                is_live: false,
                revision: 0,
                did_blur_pass: false,
            };
        }

        let levels = levels.clamp(1, MAX_BLUR_LEVELS);
        let blur_strength = blur_strength.clamp(0.0, 1.0);
        let expected_bytes = expected_bytes.unwrap();
        let size = (img.width, img.height);
        let size_same = self.src_size == size;
        let levels_same = self.last_levels == levels;
        let strength_same = (blur_strength - self.last_blur_strength).abs() < 1e-3;
        let revision_same = self.last_revision == img.revision && self.last_is_live == img.is_live;

        let use_anti_feedback = img.is_live && img.includes_overlay;
        if use_anti_feedback {
            self.ensure_clean_state(device, img.width, img.height);
            self.run_overlay_hold_pass(device, queue, encoder, img.width, img.height, overlay_mask);
        } else {
            self.clean_state = None;
        }

        if self.has_valid_backdrop
            && self.src_tex.is_some()
            && !self.up_mips.is_empty()
            && size_same
            && levels_same
            && revision_same
            && strength_same
            && (!use_anti_feedback || self.clean_state.as_ref().is_some_and(|c| c.initialized))
        {
            return BackdropViews {
                sharp: self.src_view.as_ref().unwrap(),
                blur: &self.up_mips[0].view,
                has_backdrop: true,
                is_live: img.is_live,
                revision: img.revision,
                did_blur_pass: false,
            };
        }

        let need_rebuild = !size_same
            || !levels_same
            || self.src_tex.is_none()
            || self.up_mips.is_empty();
        if need_rebuild {
            self.rebuild_textures(device, img.width, img.height, levels);
        } else if !self.has_valid_backdrop {
            self.view_generation = self.view_generation.wrapping_add(1);
        }

        if need_rebuild || !revision_same || !self.has_valid_backdrop {
            if use_anti_feedback {
                let raw_tex = &self.clean_state.as_ref().unwrap().raw_live_tex;
                queue.write_texture(
                    TexelCopyTextureInfo {
                        texture: raw_tex,
                        mip_level: 0,
                        origin: Origin3d::ZERO,
                        aspect: TextureAspect::All,
                    },
                    &img.rgba8[..expected_bytes],
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(img.width * 4),
                        rows_per_image: Some(img.height),
                    },
                    Extent3d {
                        width: img.width,
                        height: img.height,
                        depth_or_array_layers: 1,
                    },
                );
                self.run_clean_backdrop_pass(device, encoder, img.width, img.height);
            } else {
                queue.write_texture(
                    TexelCopyTextureInfo {
                        texture: self.src_tex.as_ref().unwrap(),
                        mip_level: 0,
                        origin: Origin3d::ZERO,
                        aspect: TextureAspect::All,
                    },
                    &img.rgba8[..expected_bytes],
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(img.width * 4),
                        rows_per_image: Some(img.height),
                    },
                    Extent3d {
                        width: img.width,
                        height: img.height,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        let offset = (0.75 + blur_strength * 1.25).clamp(0.25, 2.5);
        let n_levels = levels as usize;

        // Write dedicated per-pass uniform buffers before recording render passes.
        for i in 0..n_levels {
            let (in_w, in_h) = if i == 0 {
                (img.width, img.height)
            } else {
                (self.down_mips[i - 1].width, self.down_mips[i - 1].height)
            };
            let u = KawaseUniforms {
                texel_size: [1.0 / in_w.max(1) as f32, 1.0 / in_h.max(1) as f32],
                offset,
                _pad: 0.0,
            };
            queue.write_buffer(&self.down_uniform_bufs[i], 0, bytemuck::bytes_of(&u));
        }

        let up_count = self.up_mips.len();
        for k in 0..up_count {
            let dst = &self.up_mips[k];
            let scale = if n_levels == 1 { 0.5 } else { 1.0 };
            let u = KawaseUniforms {
                texel_size: [
                    scale / dst.width.max(1) as f32,
                    scale / dst.height.max(1) as f32,
                ],
                offset,
                _pad: 0.0,
            };
            queue.write_buffer(&self.up_uniform_bufs[k], 0, bytemuck::bytes_of(&u));
        }

        // Encode Dual-Kawase downsample chain: src -> down[0] -> ... -> down[N - 1].
        for i in 0..n_levels {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("kawase-down-pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.down_mips[i].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.down_pipeline);
            pass.set_bind_group(0, &self.down_bgs[i], &[]);
            pass.draw(0..3, 0..1);
        }

        // Encode Dual-Kawase upsample chain: down[N - 1] -> up[up_count - 1] -> ... -> up[0].
        for k in (0..up_count).rev() {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("kawase-up-pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.up_mips[k].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.up_pipeline);
            pass.set_bind_group(0, &self.up_bgs[k], &[]);
            pass.draw(0..3, 0..1);
        }

        self.src_size = size;
        self.last_revision = img.revision;
        self.last_is_live = img.is_live;
        self.last_levels = levels;
        self.last_blur_strength = blur_strength;
        self.has_valid_backdrop = true;

        BackdropViews {
            sharp: self.src_view.as_ref().unwrap(),
            blur: &self.up_mips[0].view,
            has_backdrop: true,
            is_live: img.is_live,
            revision: img.revision,
            did_blur_pass: true,
        }
    }

    fn ensure_clean_state(&mut self, device: &Device, width: u32, height: u32) {
        if self
            .clean_state
            .as_ref()
            .is_some_and(|st| st.size == (width, height))
        {
            return;
        }
        let raw_live_tex = device.create_texture(&TextureDescriptor {
            label: Some("backdrop-raw-live-tex"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let raw_live_view = raw_live_tex.create_view(&TextureViewDescriptor::default());

        let make_r8 = |label: &str| {
            let tex = device.create_texture(&TextureDescriptor {
                label: Some(label),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R8Unorm,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = tex.create_view(&TextureViewDescriptor::default());
            MipTarget {
                tex,
                view,
                width,
                height,
            }
        };
        let make_clean = |label: &str| {
            let tex = device.create_texture(&TextureDescriptor {
                label: Some(label),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&TextureViewDescriptor::default());
            MipTarget {
                tex,
                view,
                width,
                height,
            }
        };

        self.clean_state = Some(CleanBackdropState {
            size: (width, height),
            raw_live_tex,
            raw_live_view,
            hold_targets: [make_r8("backdrop-hold-0"), make_r8("backdrop-hold-1")],
            clean_targets: [make_clean("backdrop-clean-0"), make_clean("backdrop-clean-1")],
            hold_ping: 0,
            clean_ping: 0,
            initialized: false,
        });
    }

    fn run_overlay_hold_pass(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        width: u32,
        height: u32,
        overlay_mask: OverlayMaskViews<'_>,
    ) {
        let Some(st) = self.clean_state.as_mut() else {
            return;
        };
        let uniforms = CleanUniforms {
            texel_size: [1.0 / width.max(1) as f32, 1.0 / height.max(1) as f32],
            dt_decay: (overlay_mask.dt_secs.clamp(0.0, 0.25) * 3.2),
            has_rain_field: u32::from(overlay_mask.rain_field.is_some()),
            has_condensation: u32::from(overlay_mask.condensation.is_some()),
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };
        queue.write_buffer(&self.clean_uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let read_idx = st.hold_ping;
        let write_idx = read_idx ^ 1;
        let bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("clean-backdrop-hold-bg"),
            layout: &self.clean_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: self.clean_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&self.linear_sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&st.hold_targets[read_idx].view),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(
                        overlay_mask.rain_field.unwrap_or(&self.dummy_view),
                    ),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(
                        overlay_mask.condensation.unwrap_or(&self.dummy_view),
                    ),
                },
            ],
        });

        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("clean-backdrop-hold-pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &st.hold_targets[write_idx].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.hold_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
        st.hold_ping = write_idx;
    }

    fn run_clean_backdrop_pass(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
        width: u32,
        height: u32,
    ) {
        let Some(st) = self.clean_state.as_mut() else {
            return;
        };
        let Some(src_tex) = self.src_tex.as_ref() else {
            return;
        };

        let read_idx = st.clean_ping;
        let write_idx = read_idx ^ 1;
        let bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("clean-backdrop-filter-bg"),
            layout: &self.clean_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: self.clean_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&self.linear_sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&st.raw_live_view),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&st.clean_targets[read_idx].view),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(&st.hold_targets[st.hold_ping].view),
                },
            ],
        });

        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("clean-backdrop-filter-pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &st.clean_targets[write_idx].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.clean_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }

        encoder.copy_texture_to_texture(
            st.clean_targets[write_idx].tex.as_image_copy(),
            src_tex.as_image_copy(),
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        st.clean_ping = write_idx;
        st.initialized = true;
    }

    fn rebuild_textures(&mut self, device: &Device, width: u32, height: u32, levels: u32) {
        let src_tex = device.create_texture(&TextureDescriptor {
            label: Some("backdrop-src-tex"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let src_view = src_tex.create_view(&TextureViewDescriptor::default());

        let n_levels = levels.clamp(1, MAX_BLUR_LEVELS) as usize;
        let mut down_mips = Vec::with_capacity(n_levels);
        let mut mw = width;
        let mut mh = height;
        for i in 0..n_levels {
            mw = (mw / 2).max(1);
            mh = (mh / 2).max(1);
            down_mips.push(create_mip_target(
                device,
                &format!("backdrop-down-mip-{i}"),
                mw,
                mh,
            ));
        }

        let up_count = if n_levels >= 2 { n_levels - 1 } else { 1 };
        let mut up_mips = Vec::with_capacity(up_count);
        for (k, down) in down_mips.iter().take(up_count).enumerate() {
            up_mips.push(create_mip_target(
                device,
                &format!("backdrop-up-mip-{k}"),
                down.width,
                down.height,
            ));
        }

        let mut down_bgs = Vec::with_capacity(n_levels);
        for i in 0..n_levels {
            let src = if i == 0 {
                &src_view
            } else {
                &down_mips[i - 1].view
            };
            down_bgs.push(self.make_kawase_bg(
                device,
                &format!("kawase-down-bg-{i}"),
                &self.down_uniform_bufs[i],
                src,
            ));
        }

        let mut up_bgs = Vec::with_capacity(up_count);
        for k in 0..up_count {
            let src = if k + 1 == up_count {
                &down_mips[n_levels - 1].view
            } else {
                &up_mips[k + 1].view
            };
            up_bgs.push(self.make_kawase_bg(
                device,
                &format!("kawase-up-bg-{k}"),
                &self.up_uniform_bufs[k],
                src,
            ));
        }

        self.src_tex = Some(src_tex);
        self.src_view = Some(src_view);
        self.down_mips = down_mips;
        self.up_mips = up_mips;
        self.down_bgs = down_bgs;
        self.up_bgs = up_bgs;
        self.view_generation = self.view_generation.wrapping_add(1);
    }

    fn make_kawase_bg(
        &self,
        device: &Device,
        label: &str,
        ubuf: &Buffer,
        src_view: &TextureView,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some(label),
            layout: &self.kawase_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: ubuf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(src_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        })
    }
}

fn create_mip_target(device: &Device, label: &str, width: u32, height: u32) -> MipTarget {
    let tex = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = tex.create_view(&TextureViewDescriptor::default());
    MipTarget {
        tex,
        view,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::garland::GpuBulbInstance;
    use crate::rain::GpuGlassBlob;
    use crate::MaskCell;

    fn validate_wgsl(name: &str, src: &str) -> naga::Module {
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| {
            panic!("WGSL parse failed for {name}:\n{}", e.emit_to_string(src))
        });
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("WGSL validation failed for {name}: {e:?}"));
        module
    }

    #[test]
    fn wgsl_shaders_parse_and_validate_cleanly() {
        validate_wgsl("kawase_blur.wgsl", KAWASE_BLUR_WGSL);
        validate_wgsl("rain_glass.wgsl", RAIN_GLASS_WGSL);
    }

    #[test]
    fn uniform_sizes_and_offsets_match_wgsl() {
        assert_eq!(std::mem::size_of::<KawaseUniforms>(), 16);
        assert_eq!(std::mem::size_of::<GpuGlassUniforms>(), 96);
        assert_eq!(std::mem::size_of::<GpuGlassUniforms>() % 16, 0);

        let kawase_mod = validate_wgsl("kawase_blur.wgsl", KAWASE_BLUR_WGSL);
        let (_, kawase_ty) = kawase_mod
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("KawaseUniforms"))
            .expect("KawaseUniforms struct in kawase_blur.wgsl");
        let naga::TypeInner::Struct { members, span } = &kawase_ty.inner else {
            panic!("expected KawaseUniforms struct");
        };
        assert_eq!(*span as usize, std::mem::size_of::<KawaseUniforms>());
        for (name, offset) in [
            ("texel_size", std::mem::offset_of!(KawaseUniforms, texel_size)),
            ("offset", std::mem::offset_of!(KawaseUniforms, offset)),
            ("_pad", std::mem::offset_of!(KawaseUniforms, _pad)),
        ] {
            let m = members
                .iter()
                .find(|m| m.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing KawaseUniforms.{name}"));
            assert_eq!(m.offset as usize, offset, "KawaseUniforms.{name}");
        }

        let glass_mod = validate_wgsl("rain_glass.wgsl", RAIN_GLASS_WGSL);
        let (_, glass_ty) = glass_mod
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("GlassUniforms"))
            .expect("GlassUniforms struct in rain_glass.wgsl");
        let naga::TypeInner::Struct { members, span } = &glass_ty.inner else {
            panic!("expected GlassUniforms struct");
        };
        assert_eq!(*span as usize, std::mem::size_of::<GpuGlassUniforms>());

        macro_rules! check_offsets {
            ($($field:ident),+ $(,)?) => {
                for (name, offset) in [$( (stringify!($field), std::mem::offset_of!(GpuGlassUniforms, $field)) ),+] {
                    let m = members
                        .iter()
                        .find(|m| m.name.as_deref() == Some(name))
                        .unwrap_or_else(|| panic!("missing GlassUniforms.{name}"));
                    assert_eq!(m.offset as usize, offset, "GlassUniforms.{name}");
                }
            };
        }

        check_offsets!(
            screen_size,
            texel_size,
            premultiplied,
            opacity,
            refraction_strength,
            dispersion,
            caustic_intensity,
            has_backdrop,
            backdrop_is_live,
            time_of_day_tint,
            time_of_day_hour,
            garland_enabled,
            bulb_count,
            grid_size_x,
            grid_size_y,
            cell_px,
            _pad0,
            wallpaper_tint,
            _pad1,
        );
    }

    #[test]
    fn headless_wgpu_backdrop_pyramid_blurs_caches_and_renders_liquid_glass() {
        let _gpu_guard = crate::HEADLESS_WGPU_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }));
        let Ok(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

        let mut pyramid = BackdropPyramid::new(&device, &queue);
        let (_, _, active0) = pyramid.current_views();
        assert!(!active0);

        // 1. None image -> no backdrop, 0 passes.
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let v = pyramid.sync_and_blur(&device, &queue, &mut enc, None, 4, 0.65);
        assert!(!v.has_backdrop);
        assert!(!v.did_blur_pass);
        queue.submit(Some(enc.finish()));

        // Build synthetic 128x72 RGBA8 gradient backdrop.
        let (w, h) = (128u32, 72u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = ((x * 255) / w) as u8;
                rgba[idx + 1] = ((y * 255) / h) as u8;
                rgba[idx + 2] = 180;
                rgba[idx + 3] = 255;
            }
        }
        let img_rev1 = BackdropImage {
            width: w,
            height: h,
            rgba8: Arc::from(rgba.clone()),
            revision: 1,
            is_live: false,
            includes_overlay: false,
        };

        // 2. levels == 0 -> disabled, 0 passes.
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let v = pyramid.sync_and_blur(&device, &queue, &mut enc, Some(&img_rev1), 0, 0.65);
        assert!(!v.has_backdrop);
        assert!(!v.did_blur_pass);
        queue.submit(Some(enc.finish()));

        // 3. First valid sync with 4 Dual-Kawase levels -> runs blur passes.
        let gen_before = pyramid.view_generation();
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let v = pyramid.sync_and_blur(&device, &queue, &mut enc, Some(&img_rev1), 4, 0.65);
            assert!(v.has_backdrop);
            assert!(!v.is_live);
            assert_eq!(v.revision, 1);
            assert!(v.did_blur_pass);
        }
        assert!(pyramid.view_generation() > gen_before);
        queue.submit(Some(enc.finish()));

        // 4. Repeated call with identical revision/levels/strength -> 0 GPU passes.
        let gen_cached = pyramid.view_generation();
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let v = pyramid.sync_and_blur(&device, &queue, &mut enc, Some(&img_rev1), 4, 0.65);
            assert!(v.has_backdrop);
            assert_eq!(v.revision, 1);
            assert!(!v.did_blur_pass, "expected 0 blur passes for cached revision");
        }
        assert_eq!(pyramid.view_generation(), gen_cached);
        queue.submit(Some(enc.finish()));

        // 5. Revision bump -> re-blurs without rebuilding textures (same view_generation).
        let img_rev2 = BackdropImage {
            width: w,
            height: h,
            rgba8: Arc::from(rgba.clone()),
            revision: 2,
            is_live: true,
            includes_overlay: false,
        };
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let v = pyramid.sync_and_blur(&device, &queue, &mut enc, Some(&img_rev2), 4, 0.65);
            assert!(v.has_backdrop);
            assert!(v.is_live);
            assert_eq!(v.revision, 2);
            assert!(v.did_blur_pass);
        }
        assert_eq!(pyramid.view_generation(), gen_cached);
        queue.submit(Some(enc.finish()));

        // 5b. Blur strength change -> re-blurs without rebuilding textures.
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let v = pyramid.sync_and_blur(&device, &queue, &mut enc, Some(&img_rev2), 4, 0.90);
            assert!(v.has_backdrop);
            assert!(v.did_blur_pass);
        }
        assert_eq!(pyramid.view_generation(), gen_cached);
        queue.submit(Some(enc.finish()));

        // 5c. Level change (1 level) -> rebuilds pyramid and blurs cleanly.
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let v = pyramid.sync_and_blur(&device, &queue, &mut enc, Some(&img_rev2), 1, 0.90);
            assert!(v.has_backdrop);
            assert!(v.did_blur_pass);
        }
        assert!(pyramid.view_generation() > gen_cached);
        queue.submit(Some(enc.finish()));

        // 5d. Truncated image buffer safely falls back to dummy view without panicking.
        let bad_img = BackdropImage {
            width: 64,
            height: 64,
            rgba8: Arc::from(vec![0u8; 16]),
            revision: 3,
            is_live: false,
            includes_overlay: false,
        };
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let v = pyramid.sync_and_blur(&device, &queue, &mut enc, Some(&bad_img), 4, 0.65);
            assert!(!v.has_backdrop);
            assert!(!v.did_blur_pass);
        }
        queue.submit(Some(enc.finish()));

        // 5e. Anti-feedback clean-backdrop filter path (`includes_overlay = true`) runs cleanly.
        let img_rev4 = BackdropImage {
            width: w,
            height: h,
            rgba8: Arc::from(rgba.clone()),
            revision: 4,
            is_live: true,
            includes_overlay: true,
        };
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let v = pyramid.sync_and_blur_with_overlay_mask(
                &device,
                &queue,
                &mut enc,
                Some(&img_rev4),
                4,
                0.65,
                OverlayMaskViews {
                    rain_field: None,
                    condensation: None,
                    dt_secs: 0.016,
                },
            );
            assert!(v.has_backdrop);
            assert!(v.is_live);
            assert!(v.did_blur_pass);
        }
        queue.submit(Some(enc.finish()));

        // Restore valid 4-level backdrop for Pass B test below.
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let v = pyramid.sync_and_blur(&device, &queue, &mut enc, Some(&img_rev2), 4, 0.65);
            assert!(v.has_backdrop);
            assert!(v.did_blur_pass);
        }
        queue.submit(Some(enc.finish()));

        // 6. Verify rain_glass.wgsl Pass A & Pass B bind groups and pipelines execute cleanly.
        let rain_glass_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("test-rain-glass-wgsl"),
            source: ShaderSource::Wgsl(RAIN_GLASS_WGSL.into()),
        });

        let pass_a_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("test-rain-field-bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<GpuGlassUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pass_b_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("test-rain-glass-bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<GpuGlassUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pass_a_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("test-pass-a-layout"),
            bind_group_layouts: &[Some(&pass_a_bgl)],
            immediate_size: 0,
        });
        let pass_a_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("test-pass-a-pipeline"),
            layout: Some(&pass_a_layout),
            vertex: VertexState {
                module: &rain_glass_mod,
                entry_point: Some("vs_blob"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &rain_glass_mod,
                entry_point: Some("fs_field"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba16Float,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let pass_b_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("test-pass-b-layout"),
            bind_group_layouts: &[Some(&pass_b_bgl)],
            immediate_size: 0,
        });
        let pass_b_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("test-pass-b-pipeline"),
            layout: Some(&pass_b_layout),
            vertex: VertexState {
                module: &rain_glass_mod,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &rain_glass_mod,
                entry_point: Some("fs_glass"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Bgra8Unorm,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let u_glass = GpuGlassUniforms {
            screen_size: [128.0, 72.0],
            texel_size: [1.0 / 64.0, 1.0 / 36.0],
            premultiplied: 1,
            opacity: 1.0,
            refraction_strength: 0.75,
            dispersion: 0.35,
            caustic_intensity: 0.65,
            has_backdrop: 1,
            backdrop_is_live: 1,
            time_of_day_tint: 0.25,
            time_of_day_hour: 19.0,
            garland_enabled: 1,
            bulb_count: 1,
            grid_size_x: 16,
            grid_size_y: 9,
            cell_px: 8.0,
            _pad0: [0, 0],
            wallpaper_tint: [0.3, 0.5, 0.7],
            _pad1: 0.0,
        };
        let glass_ubuf = device.create_buffer(&BufferDescriptor {
            label: Some("test-glass-ubuf"),
            size: std::mem::size_of::<GpuGlassUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&glass_ubuf, 0, bytemuck::bytes_of(&u_glass));

        let blob = GpuGlassBlob {
            pos: [64.0, 36.0],
            radius_px: 10.0,
            stretch_y: 1.2,
            strength: 1.0,
            kind: 0xFFFF_0000,
            angle: 0.0,
            alpha: 0.9,
        };
        let blob_buf = device.create_buffer(&BufferDescriptor {
            label: Some("test-blob-buf"),
            size: std::mem::size_of::<GpuGlassBlob>() as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&blob_buf, 0, bytemuck::bytes_of(&blob));

        let mask_cells = vec![MaskCell::zeroed(); 16 * 9];
        let mask_buf = device.create_buffer(&BufferDescriptor {
            label: Some("test-mask-buf"),
            size: (mask_cells.len() * std::mem::size_of::<MaskCell>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&mask_buf, 0, bytemuck::cast_slice(&mask_cells));

        let bulb = GpuBulbInstance {
            anchor_pos: [64.0, 8.0],
            size: 8.0,
            angle: 0.0,
            color: [1.0, 0.8, 0.3],
            brightness: 1.0,
        };
        let bulb_buf = device.create_buffer(&BufferDescriptor {
            label: Some("test-bulb-buf"),
            size: std::mem::size_of::<GpuBulbInstance>() as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&bulb_buf, 0, bytemuck::bytes_of(&bulb));

        let field_tex = device.create_texture(&TextureDescriptor {
            label: Some("test-field-tex"),
            size: Extent3d {
                width: 64,
                height: 36,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let field_view = field_tex.create_view(&TextureViewDescriptor::default());

        let out_tex = device.create_texture(&TextureDescriptor {
            label: Some("test-out-tex"),
            size: Extent3d {
                width: 128,
                height: 72,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let out_view = out_tex.create_view(&TextureViewDescriptor::default());

        let field_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("test-field-sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });

        let (sharp_view, _blur_view, has_bd) = pyramid.current_views();
        assert!(has_bd);

        let pass_a_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("test-pass-a-bg"),
            layout: &pass_a_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: glass_ubuf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: blob_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: mask_buf.as_entire_binding(),
                },
            ],
        });

        let pass_b_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("test-pass-b-bg"),
            layout: &pass_b_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: glass_ubuf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&field_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&field_sampler),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(sharp_view),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: mask_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: bulb_buf.as_entire_binding(),
                },
            ],
        });

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = enc.begin_render_pass(&RenderPassDescriptor {
                label: Some("test-pass-a"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &field_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pass_a_pipeline);
            pass.set_bind_group(0, &pass_a_bg, &[]);
            pass.draw(0..6, 0..1);
        }
        {
            let mut pass = enc.begin_render_pass(&RenderPassDescriptor {
                label: Some("test-pass-b"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &out_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pass_b_pipeline);
            pass.set_bind_group(0, &pass_b_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(Some(enc.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        let err = pollster::block_on(error_scope.pop());
        assert!(err.is_none(), "unexpected wgpu validation error: {err:?}");
    }
}
