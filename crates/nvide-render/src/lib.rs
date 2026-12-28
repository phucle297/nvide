//! One-atlas shaped-text renderer for a grid of monospace rows.

use cosmic_text::{
    Attrs, Buffer as ShapingBuffer, CacheKey, Family, FontSystem, Metrics, Shaping, SwashCache,
    SwashContent, Wrap,
};
use std::{
    collections::HashMap,
    error::Error,
    fmt,
    future::Future,
    mem::size_of,
    sync::{mpsc, Arc, Mutex},
    task::{Context, Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};
use wgpu::util::DeviceExt;

/// The atlas grows from the first size to the second when a frame shows many different glyphs.
const ATLAS_SIZE: u32 = 1_024;
const MAX_ATLAS_SIZE: u32 = 4_096;
/// The atlas starts with opaque white texels, so filled rectangles share the glyph pipeline.
const WHITE_TEXELS: u32 = 2;
/// The sizes in pixels that the Phase 0 benchmark was approved with.
const FONT_SIZE: f32 = 24.0;
const LINE_HEIGHT: f32 = 32.0;
/// The font size on a screen that is not scaled.
const LOGICAL_FONT_SIZE: f32 = 16.0;
const FLOATS_PER_VERTEX: usize = 8;

/// An sRGB color with straight alpha.
pub type Color = [u8; 4];

const TEXT_COLOR: Color = [238, 241, 255, 255];
const WHITE: Color = [255; 4];

/// A filled part of one row, drawn below the text. Columns count characters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Highlight {
    pub row: usize,
    pub start: usize,
    pub end: usize,
    pub color: Color,
    /// Fills only the left edge, as an insertion caret.
    pub caret: bool,
}

/// Text placed on the grid. Every row is one line; what passes `columns` is not drawn. Highlights
/// count rows and columns from the block's own corner.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Block {
    pub row: usize,
    pub column: usize,
    pub columns: usize,
    pub lines: Vec<String>,
    pub highlights: Vec<Highlight>,
    /// Text colors, sorted by row and column without overlaps. Other text has the default color.
    pub colors: Vec<TextColor>,
}

/// Colors the characters `start..end` of one row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextColor {
    pub row: usize,
    pub start: usize,
    pub end: usize,
    pub color: Color,
}
const SHADER: &str = r#"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@group(0) @binding(0) var atlas: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

@vertex
fn vs_main(@location(0) input: vec4<f32>, @location(1) color: vec4<f32>) -> VertexOutput {
    var output: VertexOutput;
    output.position = vec4<f32>(input.xy, 0.0, 1.0);
    output.uv = input.zw;
    output.color = color;
    return output;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(atlas, atlas_sampler, input.uv) * input.color;
}
"#;

#[derive(Debug)]
pub enum RenderError {
    Initialization(String),
    AtlasFull,
    SurfaceLost,
    Timeout,
    OutOfMemory,
    DeviceLost(String),
    Timestamp(String),
    ReadbackUnsupported,
    Readback(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Initialization(message) => {
                write!(formatter, "renderer initialization failed: {message}")
            }
            Self::AtlasFull => formatter.write_str("the Phase 0 glyph atlas is full"),
            Self::SurfaceLost => {
                formatter.write_str("render surface remained unavailable after reconfigure")
            }
            Self::Timeout => formatter.write_str("render surface timed out"),
            Self::OutOfMemory => formatter.write_str("GPU is out of memory"),
            Self::DeviceLost(message) => write!(formatter, "GPU device was lost: {message}"),
            Self::Timestamp(message) => {
                write!(formatter, "presentation timestamp failed: {message}")
            }
            Self::ReadbackUnsupported => {
                formatter.write_str("the render surface does not support frame readback")
            }
            Self::Readback(message) => write!(formatter, "frame readback failed: {message}"),
        }
    }
}

impl Error for RenderError {}

pub struct Renderer {
    adapter_info: wgpu::AdapterInfo,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    atlas: wgpu::Texture,
    atlas_size: u32,
    atlas_layout: wgpu::BindGroupLayout,
    atlas_sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    font_system: FontSystem,
    shaping: ShapingBuffer,
    swash_cache: SwashCache,
    cell_width: f32,
    line_height: f32,
    scene: Vec<Block>,
    /// The next frame must shape and upload `scene` first.
    scene_changed: bool,
    text: String,
    benchmark_marker: Option<u64>,
    glyph_count: usize,
    frame_sequence: u64,
    readback_supported: bool,
    device_loss: Arc<Mutex<Option<String>>>,
}

pub struct PresentedFrame {
    pub sequence: u64,
    pub present_ns: u64,
    pub readback: Option<FrameReadback>,
}

pub struct FrameReadback {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Renderer {
    pub fn new<W>(window: Arc<W>, width: u32, height: u32) -> Result<Self, RenderError>
    where
        W: wgpu::rwh::HasDisplayHandle + wgpu::rwh::HasWindowHandle + Send + Sync + 'static,
    {
        block_on(Self::new_async(window, width, height))
    }

    async fn new_async<W>(window: Arc<W>, width: u32, height: u32) -> Result<Self, RenderError>
    where
        W: wgpu::rwh::HasDisplayHandle + wgpu::rwh::HasWindowHandle + Send + Sync + 'static,
    {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::default());
        let surface = instance
            .create_surface(window)
            .map_err(|error| RenderError::Initialization(error.to_string()))?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .ok_or_else(|| RenderError::Initialization("no compatible GPU adapter".to_owned()))?;
        let adapter_info = adapter.get_info();
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("nvide-device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                    memory_hints: wgpu::MemoryHints::MemoryUsage,
                },
                None,
            )
            .await
            .map_err(|error| RenderError::Initialization(error.to_string()))?;
        let capabilities = surface.get_capabilities(&adapter);
        let format = capabilities
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| capabilities.formats.first().copied())
            .ok_or_else(|| RenderError::Initialization("surface exposes no format".to_owned()))?;
        let alpha_mode = capabilities.alpha_modes.first().copied().ok_or_else(|| {
            RenderError::Initialization("surface exposes no alpha mode".to_owned())
        })?;
        let readback_supported = capabilities.usages.contains(wgpu::TextureUsages::COPY_SRC)
            && (is_bgra(format)
                || matches!(
                    format,
                    wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
                ));
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | if readback_supported {
                    wgpu::TextureUsages::COPY_SRC
                } else {
                    wgpu::TextureUsages::empty()
                },
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);
        let device_loss = Arc::new(Mutex::new(None));
        let callback_state = Arc::clone(&device_loss);
        device.set_device_lost_callback(move |reason, message| {
            if let Ok(mut state) = callback_state.lock() {
                *state = Some(format!("{reason:?}: {message}"));
            }
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("nvide-atlas-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nvide-atlas-layout"),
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
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let (atlas, bind_group) = create_atlas(&device, &bind_group_layout, &sampler, ATLAS_SIZE);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nvide-text-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nvide-text-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("nvide-text-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: (FLOATS_PER_VERTEX * size_of::<f32>()) as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let vertex_buffer =
            empty_buffer(&device, "nvide-empty-vertices", wgpu::BufferUsages::VERTEX);
        let index_buffer = empty_buffer(&device, "nvide-empty-indices", wgpu::BufferUsages::INDEX);
        let mut font_system = FontSystem::new();
        let mut shaping =
            ShapingBuffer::new(&mut font_system, Metrics::new(FONT_SIZE, LINE_HEIGHT));
        let cell_width = measure_cell(&mut shaping, &mut font_system, FONT_SIZE);
        Ok(Self {
            adapter_info,
            surface,
            device,
            queue,
            config,
            pipeline,
            atlas,
            atlas_size: ATLAS_SIZE,
            atlas_layout: bind_group_layout,
            atlas_sampler: sampler,
            bind_group,
            vertex_buffer,
            index_buffer,
            index_count: 0,
            font_system,
            shaping,
            swash_cache: SwashCache::new(),
            cell_width,
            line_height: LINE_HEIGHT,
            scene: Vec::new(),
            scene_changed: false,
            text: String::new(),
            benchmark_marker: None,
            glyph_count: 0,
            frame_sequence: 0,
            readback_supported,
            device_loss,
        })
    }

    pub fn benchmark_adapter_manifest(&self) -> String {
        adapter_manifest(&self.adapter_info)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        self.config.width = width.max(1);
        self.config.height = height.max(1);
        self.surface.configure(&self.device, &self.config);
        match self.benchmark_marker {
            Some(sequence) => self.shape(&format!("{}\nframe:{sequence}", self.text)),
            None => {
                self.scene_changed = true;
                Ok(())
            }
        }
    }

    /// Sizes text for a screen, where `scale` is physical pixels for each logical one. Until the
    /// first call the text has the benchmark's size.
    pub fn set_scale(&mut self, scale: f64) {
        let (font_size, line_height) = text_metrics(scale);
        self.shaping
            .set_metrics(&mut self.font_system, Metrics::new(font_size, line_height));
        self.cell_width = measure_cell(&mut self.shaping, &mut self.font_system, font_size);
        self.line_height = line_height;
        self.scene_changed = true;
    }

    /// The whole rows and columns that fit the surface, at least one of each.
    pub fn grid(&self) -> (usize, usize) {
        (
            ((self.config.height as f32 / self.line_height) as usize).max(1),
            ((self.config.width as f32 / self.cell_width) as usize).max(1),
        )
    }

    /// The width and height of one cell in physical pixels.
    pub fn cell_size(&self) -> (f32, f32) {
        (self.cell_width, self.line_height)
    }

    /// Replaces what the next frame shows. Fast input can replace it many times for each frame, and
    /// the GPU keeps every upload until a frame is drawn, so the work waits for `render`.
    pub fn set_scene(&mut self, scene: Vec<Block>) {
        self.scene = scene;
        self.scene_changed = true;
        self.benchmark_marker = None;
        self.shaping.set_wrap(&mut self.font_system, Wrap::None);
    }

    fn shape_scene(&mut self) -> Result<(), RenderError> {
        self.fit_shaping();
        loop {
            match self.scene_atlas() {
                Ok(atlas) => return self.upload(atlas),
                Err(RenderError::AtlasFull) if self.atlas_size < MAX_ATLAS_SIZE => {
                    self.atlas_size *= 2;
                    (self.atlas, self.bind_group) = create_atlas(
                        &self.device,
                        &self.atlas_layout,
                        &self.atlas_sampler,
                        self.atlas_size,
                    );
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn scene_atlas(&mut self) -> Result<Atlas, RenderError> {
        let mut atlas = Atlas::new(self.config.width, self.config.height, self.atlas_size);
        for block in &self.scene {
            let plain = Attrs::new().family(Family::Monospace);
            let runs = colored_runs(&block.lines, &block.colors);
            let runs = runs.iter().map(|(text, color)| {
                let attrs = match color {
                    Some([r, g, b, a]) => plain
                        .clone()
                        .color(cosmic_text::Color::rgba(*r, *g, *b, *a)),
                    None => plain.clone(),
                };
                (text.as_str(), attrs)
            });
            self.shaping.set_rich_text(
                &mut self.font_system,
                runs,
                &plain,
                Shaping::Advanced,
                None,
            );
            let left = block.column as f32 * self.cell_width;
            atlas.add(
                &self.shaping,
                &mut self.font_system,
                &mut self.swash_cache,
                &Placement {
                    left,
                    top: block.row as f32 * self.line_height,
                    right: left + block.columns as f32 * self.cell_width,
                    cell_width: self.cell_width,
                    line_height: self.line_height,
                    highlights: &block.highlights,
                },
            )?;
        }
        Ok(atlas)
    }

    pub fn set_benchmark_text(&mut self, text: &str) -> Result<u64, RenderError> {
        self.text.clear();
        self.text.push_str(text);
        let sequence = self.frame_sequence.saturating_add(1);
        self.benchmark_marker = Some(sequence);
        self.shape(&format!("{text}\nframe:{sequence}"))?;
        Ok(sequence)
    }

    fn shape(&mut self, text: &str) -> Result<(), RenderError> {
        self.scene_changed = false;
        self.fit_shaping();
        self.shaping.set_text(
            &mut self.font_system,
            text,
            &Attrs::new().family(Family::Monospace),
            Shaping::Advanced,
        );
        let mut atlas = Atlas::new(self.config.width, self.config.height, self.atlas_size);
        atlas.add(
            &self.shaping,
            &mut self.font_system,
            &mut self.swash_cache,
            &Placement {
                left: 0.0,
                top: 0.0,
                right: self.config.width as f32,
                cell_width: self.cell_width,
                line_height: self.line_height,
                highlights: &[],
            },
        )?;
        self.upload(atlas)
    }

    fn fit_shaping(&mut self) {
        self.shaping.set_size(
            &mut self.font_system,
            Some(self.config.width as f32),
            Some(self.config.height as f32),
        );
    }

    fn upload(&mut self, atlas: Atlas) -> Result<(), RenderError> {
        self.queue.write_texture(
            wgpu::ImageCopyTexture {
                texture: &self.atlas,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &atlas.pixels,
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(atlas.size * 4),
                rows_per_image: Some(atlas.size),
            },
            wgpu::Extent3d {
                width: atlas.size,
                height: atlas.size,
                depth_or_array_layers: 1,
            },
        );
        self.vertex_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("nvide-glyph-vertices"),
                contents: &atlas.quads.vertices,
                usage: wgpu::BufferUsages::VERTEX,
            });
        self.index_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("nvide-glyph-indices"),
                contents: &atlas.quads.indices,
                usage: wgpu::BufferUsages::INDEX,
            });
        self.index_count =
            u32::try_from(atlas.quads.indices.len() / 4).map_err(|_| RenderError::AtlasFull)?;
        self.glyph_count = atlas.glyphs;
        Ok(())
    }

    pub fn glyph_count(&self) -> usize {
        self.glyph_count
    }

    pub fn first_line_glyph_count(&self) -> usize {
        self.shaping
            .layout_runs()
            .next()
            .map_or(0, |run| run.glyphs.len())
    }

    pub fn render(
        &mut self,
        capture_deadline: Option<Instant>,
    ) -> Result<PresentedFrame, RenderError> {
        self.check_device()?;
        if capture_deadline.is_some() && !self.readback_supported {
            return Err(RenderError::ReadbackUnsupported);
        }
        if std::mem::take(&mut self.scene_changed) {
            self.shape_scene()?;
        }
        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                self.surface.get_current_texture().map_err(surface_error)?
            }
            Err(error) => return Err(surface_error(error)),
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nvide-frame"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nvide-clear-and-text"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.035,
                            g: 0.04,
                            b: 0.055,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if self.index_count > 0 {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
                pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.index_count, 0, 0..1);
            }
        }
        let readback = capture_deadline
            .map(|deadline| (self.encode_readback(&mut encoder, &frame.texture), deadline));
        self.queue.submit([encoder.finish()]);
        frame.present();
        let present_ns = nvide_platform::monotonic_ns()
            .map_err(|error| RenderError::Timestamp(error.to_string()))?;
        self.frame_sequence = self.frame_sequence.saturating_add(1);
        let readback = readback
            .map(|(pending, deadline)| self.finish_readback(pending, deadline))
            .transpose()?;
        self.check_device()?;
        Ok(PresentedFrame {
            sequence: self.frame_sequence,
            present_ns,
            readback,
        })
    }

    fn check_device(&self) -> Result<(), RenderError> {
        let state = self
            .device_loss
            .lock()
            .map_err(|_| RenderError::DeviceLost("device-loss state is poisoned".to_owned()))?;
        match state.as_ref() {
            Some(message) => Err(RenderError::DeviceLost(message.clone())),
            None => Ok(()),
        }
    }

    fn encode_readback(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> PendingReadback {
        let width = self.config.width;
        let height = self.config.height.min(64);
        let row_bytes = width * 4;
        let padded_row_bytes = row_bytes.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nvide-frame-readback"),
            size: u64::from(padded_row_bytes) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::ImageCopyTexture {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::ImageCopyBuffer {
                buffer: &buffer,
                layout: wgpu::ImageDataLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        PendingReadback {
            buffer,
            width,
            height,
            row_bytes,
            padded_row_bytes,
        }
    }

    fn finish_readback(
        &self,
        pending: PendingReadback,
        deadline: Instant,
    ) -> Result<FrameReadback, RenderError> {
        let slice = pending.buffer.slice(..);
        let (sender, receiver) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        let mapped = loop {
            self.device.poll(wgpu::Maintain::Poll);
            if Instant::now() >= deadline {
                return Err(readback_deadline_error());
            }
            match receiver.try_recv() {
                Ok(result) => break result,
                Err(mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(mpsc::TryRecvError::Empty) => return Err(readback_deadline_error()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(RenderError::Readback(
                        "mapping callback disconnected".to_owned(),
                    ))
                }
            }
        };
        mapped.map_err(|error| RenderError::Readback(error.to_string()))?;
        if Instant::now() >= deadline {
            return Err(readback_deadline_error());
        }
        let mapped = slice.get_mapped_range();
        let mut rgba = Vec::with_capacity((pending.row_bytes * pending.height) as usize);
        for row in mapped.chunks_exact(pending.padded_row_bytes as usize) {
            rgba.extend_from_slice(&row[..pending.row_bytes as usize]);
        }
        drop(mapped);
        pending.buffer.unmap();
        if is_bgra(self.config.format) {
            bgra_to_rgba(&mut rgba);
        }
        if Instant::now() >= deadline {
            return Err(readback_deadline_error());
        }
        Ok(FrameReadback {
            width: pending.width,
            height: pending.height,
            rgba,
        })
    }
}

fn is_bgra(format: wgpu::TextureFormat) -> bool {
    matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    )
}

fn bgra_to_rgba(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
}

fn adapter_manifest(info: &wgpu::AdapterInfo) -> String {
    let one_line = |value: &str| value.replace(['\r', '\n'], " ");
    format!(
        "format=nvide-phase0-renderer-v1\nwgpu_backend={:?}\nadapter_name={}\nadapter_vendor=0x{:04X}\nadapter_device=0x{:04X}\nadapter_type={:?}\nadapter_driver={}\nadapter_driver_info={}\n",
        info.backend,
        one_line(&info.name),
        info.vendor,
        info.device,
        info.device_type,
        one_line(&info.driver),
        one_line(&info.driver_info)
    )
}

fn readback_deadline_error() -> RenderError {
    RenderError::Readback("mapping exceeded the trace deadline".to_owned())
}

struct PendingReadback {
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    row_bytes: u32,
    padded_row_bytes: u32,
}

fn empty_buffer(device: &wgpu::Device, label: &str, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: 4,
        usage,
        mapped_at_creation: false,
    })
}

fn surface_error(error: wgpu::SurfaceError) -> RenderError {
    match error {
        wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated => RenderError::SurfaceLost,
        wgpu::SurfaceError::Timeout => RenderError::Timeout,
        wgpu::SurfaceError::OutOfMemory => RenderError::OutOfMemory,
    }
}

/// Joins lines into runs of one color. `None` is the default color.
fn colored_runs(lines: &[String], colors: &[TextColor]) -> Vec<(String, Option<Color>)> {
    let mut runs: Vec<(String, Option<Color>)> = Vec::new();
    let mut colors = colors.iter().peekable();
    for (row, line) in lines.iter().enumerate() {
        let line_break = (row + 1 < lines.len()).then_some('\n');
        for (column, c) in line.chars().chain(line_break).enumerate() {
            while colors
                .next_if(|next| (next.row, next.end) <= (row, column))
                .is_some()
            {}
            let color = colors
                .peek()
                .filter(|next| next.row == row && next.start <= column)
                .map(|next| next.color);
            match runs.last_mut() {
                Some((text, same)) if *same == color => text.push(c),
                _ => runs.push((c.to_string(), color)),
            }
        }
    }
    runs
}

/// Where one shaped buffer goes, in pixels.
struct Placement<'a> {
    left: f32,
    top: f32,
    right: f32,
    cell_width: f32,
    line_height: f32,
    highlights: &'a [Highlight],
}

/// The glyph images and rectangles of one frame.
struct Atlas {
    /// Width and height in texels.
    size: u32,
    pixels: Vec<u8>,
    quads: Quads,
    glyphs: usize,
    placed: HashMap<CacheKey, (u32, u32)>,
    x: u32,
    y: u32,
    row_height: u32,
}

impl Atlas {
    fn new(width: u32, height: u32, size: u32) -> Self {
        let mut pixels = vec![0_u8; (size * size * 4) as usize];
        for row in 0..WHITE_TEXELS {
            let start = (row * size * 4) as usize;
            pixels[start..start + (WHITE_TEXELS * 4) as usize].fill(255);
        }
        Self {
            size,
            pixels,
            quads: Quads {
                width,
                height,
                ..Quads::default()
            },
            glyphs: 0,
            placed: HashMap::new(),
            x: WHITE_TEXELS + 1,
            y: 1,
            row_height: 0,
        }
    }

    fn add(
        &mut self,
        shaping: &ShapingBuffer,
        font_system: &mut FontSystem,
        cache: &mut SwashCache,
        at: &Placement<'_>,
    ) -> Result<(), RenderError> {
        // The corner shared by all four white texels samples as white under linear filtering.
        let white = 1.0 / self.size as f32;
        for highlight in at.highlights {
            let x = |column| at.left + column_x(shaping, highlight.row, column, at.cell_width);
            let left = x(highlight.start);
            let right = if highlight.caret {
                left + (at.line_height / 16.0).round().max(2.0)
            } else {
                x(highlight.end)
            };
            let top = at.top + highlight.row as f32 * at.line_height;
            self.quads.push(
                [
                    left.min(at.right),
                    top,
                    right.min(at.right),
                    top + at.line_height,
                ],
                [white; 4],
                highlight.color,
            )?;
        }
        for run in shaping.layout_runs() {
            for glyph in run.glyphs {
                if at.left + glyph.x + glyph.w > at.right + 0.5 {
                    continue;
                }
                let physical = glyph.physical((at.left, at.top), 1.0);
                let Some(image) = cache.get_image(font_system, physical.cache_key) else {
                    continue;
                };
                let (width, height) = (image.placement.width, image.placement.height);
                if width == 0 || height == 0 {
                    continue;
                }
                let (u, v) = self.place(physical.cache_key, image)?;
                let x = physical.x + image.placement.left;
                let y = run.line_y as i32 + physical.y - image.placement.top;
                let color = match image.content {
                    SwashContent::Mask => {
                        glyph.color_opt.map_or(TEXT_COLOR, |color| color.as_rgba())
                    }
                    SwashContent::SubpixelMask | SwashContent::Color => WHITE,
                };
                let size = self.size as f32;
                let texel = |value: u32| value as f32 / size;
                self.quads.push(
                    [
                        x as f32,
                        y as f32,
                        (x + width as i32) as f32,
                        (y + height as i32) as f32,
                    ],
                    [texel(u), texel(v), texel(u + width), texel(v + height)],
                    color,
                )?;
                self.glyphs += 1;
            }
        }
        Ok(())
    }

    /// Stores each glyph image once.
    fn place(
        &mut self,
        key: CacheKey,
        image: &cosmic_text::SwashImage,
    ) -> Result<(u32, u32), RenderError> {
        if let Some(&origin) = self.placed.get(&key) {
            return Ok(origin);
        }
        let (width, height) = (image.placement.width, image.placement.height);
        if self.x + width + 1 > self.size {
            self.x = 1;
            self.y = self.y.saturating_add(self.row_height + 1);
            self.row_height = 0;
        }
        if self.x + width + 1 > self.size || self.y + height + 1 > self.size {
            return Err(RenderError::AtlasFull);
        }
        let origin = (self.x, self.y);
        copy_glyph(&mut self.pixels, self.size, self.x, self.y, image);
        self.placed.insert(key, origin);
        self.row_height = self.row_height.max(height);
        self.x += width + 1;
        Ok(origin)
    }
}

#[derive(Default)]
struct Quads {
    vertices: Vec<u8>,
    indices: Vec<u8>,
    count: u32,
    width: u32,
    height: u32,
}

impl Quads {
    /// Adds a rectangle given as left, top, right, bottom in pixels and in atlas coordinates.
    fn push(
        &mut self,
        [left, top, right, bottom]: [f32; 4],
        [u0, v0, u1, v1]: [f32; 4],
        color: Color,
    ) -> Result<(), RenderError> {
        let (x0, x1) = (
            pixel_to_ndc_x(left, self.width),
            pixel_to_ndc_x(right, self.width),
        );
        let (y0, y1) = (
            pixel_to_ndc_y(top, self.height),
            pixel_to_ndc_y(bottom, self.height),
        );
        let [r, g, b, a] = color;
        let color = [linear(r), linear(g), linear(b), f32::from(a) / 255.0];
        for corner in [
            [x0, y0, u0, v0],
            [x1, y0, u1, v0],
            [x1, y1, u1, v1],
            [x0, y1, u0, v1],
        ] {
            for value in corner.into_iter().chain(color) {
                self.vertices.extend(value.to_ne_bytes());
            }
        }
        for index in [0, 1, 2, 0, 2, 3] {
            self.indices.extend((self.count * 4 + index).to_ne_bytes());
        }
        self.count = self.count.checked_add(1).ok_or(RenderError::AtlasFull)?;
        Ok(())
    }
}

/// Decodes one sRGB channel, because blending happens in linear light.
fn linear(channel: u8) -> f32 {
    let value = f32::from(channel) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Where a character column starts. Wide glyphs make this differ from a fixed grid.
fn column_x(shaping: &ShapingBuffer, row: usize, column: usize, cell_width: f32) -> f32 {
    let Some(run) = shaping.layout_runs().find(|run| run.line_i == row) else {
        return column as f32 * cell_width;
    };
    match run.text.char_indices().nth(column) {
        Some((byte, _)) => run
            .glyphs
            .iter()
            .find(|glyph| (glyph.start..glyph.end).contains(&byte))
            .map_or(run.line_w, |glyph| glyph.x),
        None => run.line_w + (column - run.text.chars().count()) as f32 * cell_width,
    }
}

/// The font size and line height in pixels. Whole lines keep the edges of filled rows sharp.
fn text_metrics(scale: f64) -> (f32, f32) {
    let font_size = LOGICAL_FONT_SIZE * scale.clamp(0.5, 8.0) as f32;
    (font_size, (font_size * LINE_HEIGHT / FONT_SIZE).round())
}

fn create_atlas(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    size: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let atlas = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("nvide-glyph-atlas"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = atlas.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("nvide-atlas-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (atlas, bind_group)
}

fn measure_cell(shaping: &mut ShapingBuffer, font_system: &mut FontSystem, font_size: f32) -> f32 {
    shaping.set_text(
        font_system,
        "M",
        &Attrs::new().family(Family::Monospace),
        Shaping::Advanced,
    );
    shaping.shape_until_scroll(font_system, false);
    let width = shaping.layout_runs().next().map_or(0.0, |run| run.line_w);
    // Without any usable font there is still a grid.
    if width >= 1.0 {
        width
    } else {
        font_size / 2.0
    }
}

fn copy_glyph(atlas: &mut [u8], size: u32, x: u32, y: u32, image: &cosmic_text::SwashImage) {
    let width = image.placement.width as usize;
    let height = image.placement.height as usize;
    for row in 0..height {
        for column in 0..width {
            let destination = ((y as usize + row) * size as usize + x as usize + column) * 4;
            match image.content {
                SwashContent::Mask => {
                    let alpha = image.data[row * width + column];
                    atlas[destination..destination + 4].copy_from_slice(&[255, 255, 255, alpha]);
                }
                SwashContent::SubpixelMask | SwashContent::Color => {
                    let source = (row * width + column) * 4;
                    atlas[destination..destination + 4]
                        .copy_from_slice(&image.data[source..source + 4]);
                }
            }
        }
    }
}

fn pixel_to_ndc_x(value: f32, width: u32) -> f32 {
    value * 2.0 / width.max(1) as f32 - 1.0
}

fn pixel_to_ndc_y(value: f32, height: u32) -> f32 {
    1.0 - value * 2.0 / height.max(1) as f32
}

pub fn shape_text(text: &str) -> usize {
    let mut font_system = FontSystem::new();
    let mut buffer = ShapingBuffer::new(&mut font_system, Metrics::new(16.0, 22.0));
    buffer.set_size(&mut font_system, Some(800.0), Some(600.0));
    buffer.set_text(&mut font_system, text, &Attrs::new(), Shaping::Advanced);
    buffer.layout_runs().map(|run| run.glyphs.len()).sum()
}

fn block_on<F: Future>(future: F) -> F::Output {
    struct ThreadWake(thread::Thread);
    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => thread::park(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosmic_text_shapes_bidi_and_fallback_text() {
        assert!(shape_text("NVide → λ مرحبا") > 5);
    }

    #[test]
    fn a_full_screen_of_repeated_glyphs_fits_the_atlas() -> Result<(), RenderError> {
        let (width, height) = (3_840, 2_160);
        let mut font_system = FontSystem::new();
        let mut shaping = ShapingBuffer::new(&mut font_system, Metrics::new(24.0, 32.0));
        shaping.set_size(&mut font_system, Some(width as f32), Some(height as f32));
        shaping.set_text(
            &mut font_system,
            &"The quick brown fox jumps over the lazy dog. ".repeat(400),
            &Attrs::new().family(Family::Monospace),
            Shaping::Advanced,
        );
        let mut atlas = Atlas::new(width, height, ATLAS_SIZE);
        let at = Placement {
            left: 0.0,
            top: 0.0,
            right: width as f32,
            cell_width: FONT_SIZE,
            line_height: LINE_HEIGHT,
            highlights: &[],
        };
        let mut cache = SwashCache::new();
        atlas.add(&shaping, &mut font_system, &mut cache, &at)?;
        assert_eq!(atlas.pixels.len(), (ATLAS_SIZE * ATLAS_SIZE * 4) as usize);
        let vertex_bytes = FLOATS_PER_VERTEX * size_of::<f32>();
        let quads = atlas.quads.vertices.len() / (4 * vertex_bytes);
        assert_eq!(quads, atlas.quads.indices.len() / (6 * 4));
        assert_eq!(quads, atlas.glyphs);

        // A narrow block draws only what fits, and its highlights stop at its edge.
        let mut clipped = Atlas::new(width, height, ATLAS_SIZE);
        let highlight = Highlight {
            row: 0,
            start: 0,
            end: 100,
            color: WHITE,
            caret: false,
        };
        let narrow = Placement {
            right: 100.0,
            highlights: &[highlight],
            ..at
        };
        clipped.add(&shaping, &mut font_system, &mut cache, &narrow)?;
        assert!(clipped.glyphs > 0 && clipped.glyphs < atlas.glyphs / 4);
        let corner = &clipped.quads.vertices[vertex_bytes..vertex_bytes + 4];
        assert_eq!(corner, pixel_to_ndc_x(100.0, width).to_ne_bytes());
        Ok(())
    }

    #[test]
    fn many_different_glyphs_fit_a_larger_atlas() -> Result<(), RenderError> {
        let image = cosmic_text::SwashImage {
            placement: cosmic_text::Placement {
                left: 0,
                top: 0,
                width: 48,
                height: 48,
            },
            data: vec![255; 48 * 48],
            ..cosmic_text::SwashImage::new()
        };
        let fill = |size| {
            let mut atlas = Atlas::new(100, 100, size);
            for glyph in 0..1_000 {
                let (key, _, _) = CacheKey::new(
                    cosmic_text::fontdb::ID::dummy(),
                    glyph,
                    24.0,
                    (0.0, 0.0),
                    cosmic_text::CacheKeyFlags::empty(),
                );
                atlas.place(key, &image)?;
            }
            Ok(atlas.placed.len())
        };
        assert!(matches!(fill(ATLAS_SIZE), Err(RenderError::AtlasFull)));
        assert_eq!(fill(ATLAS_SIZE * 2)?, 1_000);
        Ok(())
    }

    #[test]
    fn text_follows_the_screen_scale() {
        assert_eq!(text_metrics(1.0), (16.0, 21.0));
        assert_eq!(text_metrics(1.5), (FONT_SIZE, LINE_HEIGHT));
        assert_eq!(text_metrics(2.0), (32.0, 43.0));
        let mut font_system = FontSystem::new();
        let mut shaping =
            ShapingBuffer::new(&mut font_system, Metrics::new(FONT_SIZE, LINE_HEIGHT));
        let width = measure_cell(&mut shaping, &mut font_system, FONT_SIZE);
        shaping.set_metrics(&mut font_system, Metrics::new(FONT_SIZE * 2.0, 64.0));
        let doubled = measure_cell(&mut shaping, &mut font_system, FONT_SIZE * 2.0);
        assert!((doubled - width * 2.0).abs() < 0.5, "{width} {doubled}");
    }

    #[test]
    fn colors_split_text_into_runs() {
        let color = |row, start, end| TextColor {
            row,
            start,
            end,
            color: WHITE,
        };
        let lines = ["aβc".to_owned(), String::new(), "de".to_owned()];
        let runs = colored_runs(&lines, &[color(0, 1, 2), color(2, 0, 9), color(7, 0, 1)]);
        let runs: Vec<_> = runs
            .iter()
            .map(|(t, c)| (t.as_str(), c.is_some()))
            .collect();
        assert_eq!(
            runs,
            [("a", false), ("β", true), ("c\n\n", false), ("de", true)]
        );
    }

    #[test]
    fn columns_follow_the_shaped_text() {
        let mut font_system = FontSystem::new();
        let mut shaping =
            ShapingBuffer::new(&mut font_system, Metrics::new(FONT_SIZE, LINE_HEIGHT));
        let cell = measure_cell(&mut shaping, &mut font_system, FONT_SIZE);
        shaping.set_text(
            &mut font_system,
            "abc\n\nd",
            &Attrs::new().family(Family::Monospace),
            Shaping::Advanced,
        );
        shaping.shape_until_scroll(&mut font_system, false);
        for (row, column) in [(0, 0), (0, 2), (0, 5), (1, 0), (1, 3), (2, 1), (9, 4)] {
            let x = column_x(&shaping, row, column, cell);
            assert!((x - column as f32 * cell).abs() < 0.5, "{row}:{column} {x}");
        }
    }

    #[test]
    fn bgra_readback_becomes_rgba() {
        let mut pixels = vec![3, 2, 1, 255, 6, 5, 4, 0];
        bgra_to_rgba(&mut pixels);
        assert_eq!(pixels, [1, 2, 3, 255, 4, 5, 6, 0]);
    }

    #[test]
    fn coordinates_cover_the_surface() {
        assert_eq!(pixel_to_ndc_x(0.0, 100), -1.0);
        assert_eq!(pixel_to_ndc_x(100.0, 100), 1.0);
        assert_eq!(pixel_to_ndc_y(0.0, 100), 1.0);
        assert_eq!(pixel_to_ndc_y(100.0, 100), -1.0);
    }

    #[test]
    fn device_loss_is_a_typed_error() {
        assert_eq!(
            RenderError::DeviceLost("reset".to_owned()).to_string(),
            "GPU device was lost: reset"
        );
    }

    #[test]
    fn adapter_manifest_is_single_line_per_field() {
        let manifest = adapter_manifest(&wgpu::AdapterInfo {
            name: "AMD\n860M".to_owned(),
            vendor: 0x1002,
            device: 0x150E,
            device_type: wgpu::DeviceType::IntegratedGpu,
            driver: "AMD\rdriver".to_owned(),
            driver_info: "32.0".to_owned(),
            backend: wgpu::Backend::Vulkan,
        });
        assert!(manifest.contains("wgpu_backend=Vulkan\nadapter_name=AMD 860M\n"));
        assert!(manifest.contains("adapter_vendor=0x1002\nadapter_device=0x150E\n"));
        assert!(manifest.contains("adapter_driver=AMD driver\n"));
    }
}
