//! The wgpu presentation layer (M10): one pipeline, one atlas texture, one
//! draw call. Everything on screen — glyphs, cell backgrounds, overlays,
//! cursor, tab bar — is a quad; solid quads sample the atlas's white texel.
//! Draw order in the vertex buffer is the painter's order the CPU renderer
//! already used, so translucent overlays blend identically.
//!
//! With no GPU behind the adapter, [`crate::paint`] draws the same quads and
//! wgpu only puts the picture on screen.

use crate::render::{Atlas, ATLAS_SIZE};
use std::collections::HashMap;
use std::sync::Arc;

use winit::window::Window;

/// One vertex: pixel-space position, atlas uv, atlas page (layer), and
/// straight-alpha color.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub layer: f32,
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    screen: [f32; 2],
    _pad: [f32; 2],
}

const SHADER: &str = r#"
struct Globals { screen: vec2<f32>, pad: vec2<f32> };
@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var atlas_tex: texture_2d_array<f32>;
@group(0) @binding(2) var atlas_smp: sampler;

struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) layer: f32,
    @location(3) color: vec4<f32>,
};
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: i32,
    @location(2) color: vec4<f32>,
};

@vertex
fn vs(in: VsIn) -> VsOut {
    var out: VsOut;
    let ndc = vec2<f32>(
        in.pos.x / globals.screen.x * 2.0 - 1.0,
        1.0 - in.pos.y / globals.screen.y * 2.0,
    );
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = in.uv;
    out.layer = i32(in.layer + 0.5);
    out.color = in.color;
    return out;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    return in.color * textureSample(atlas_tex, atlas_smp, in.uv, in.layer);
}
"#;

pub struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    /// UI/UX 2a/2b: the window was created without a redirection bitmap, so
    /// the surface composites per-pixel alpha against the desktop / DWM
    /// backdrop. The clear is transparent and only pane content carries the
    /// user's opacity; chrome stays opaque.
    transparent: bool,
    /// How long the last `render` waited for a buffer to draw into.
    pub waited: std::time::Duration,
    painter: Painter,
    window: Arc<Window>,
    /// Set when the driver took the device away (an update, a reset, a GPU
    /// that was unplugged). Nothing this value draws is shown from then on.
    lost: Arc<std::sync::atomic::AtomicBool>,
}

/// Who turns the quads into pixels.
enum Painter {
    Shader(Box<Shader>),
    Processor(Picture),
}

/// The GPU path: one pipeline, the atlas as a texture, one draw call.
struct Shader {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    globals_buf: wgpu::Buffer,
    atlas_tex: wgpu::Texture,
    /// Atlas pages in use. The texture can hold more: see [`array_layers`].
    layers: u32,
    /// The texture has had every page once. A GPU can take over from another
    /// screen that has told the atlas its changes were seen.
    fed: bool,
    backend: wgpu::Backend,
    /// Inline-image textures, keyed by the store's cookie. Dropped when the
    /// frame's panes no longer hold that image; one scrolled out of view
    /// arrives with no verts and keeps its texture.
    images: HashMap<u64, CachedImage>,
    /// The frame's quads. Kept between frames and only ever grown, so a frame
    /// does not allocate GPU memory.
    vbuf: wgpu::Buffer,
}

/// The path for an adapter that itself runs on the processor (WARP), which
/// takes 50 times longer over a screen of text than [`crate::paint`] does.
/// The device then only shows the picture: no shader, no atlas texture.
///
/// The swapchain's buffers do not keep the last frame, so the picture lives
/// in a texture of our own. The rows that changed are painted and sent to it,
/// and the whole of it is copied to the window.
struct Picture {
    drawing: crate::screen::Drawing,
    texture: wgpu::Texture,
}

/// DX12 found and opened before there is a window to show it in.
///
/// Opening the device is the longest wait of a start (160 ms inside the NVIDIA
/// driver on the PC this was measured on, whatever wgpu does around it) and it
/// needs no window, so it runs on its own thread from the first moment.
pub struct Warm {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    /// Only for a real GPU: WARP may still lose to OpenGL.
    device: Option<(wgpu::Device, wgpu::Queue)>,
}

/// Runs on a background thread. `None`: no DX12 adapter, or it did not open;
/// [`Gpu::new`] then looks for itself.
pub fn warm() -> Option<Warm> {
    let instance = Gpu::instance(wgpu::Backends::DX12);
    let adapter = Gpu::adapter(&instance, None).ok()?;
    let device = if opengl_worth_trying(Some(adapter.get_info().device_type)) {
        None
    } else {
        Some(Gpu::device(&adapter).ok()?)
    };
    crate::prof::mark("graphics warm");
    Some(Warm {
        instance,
        adapter,
        device,
    })
}

/// Room for the quads of an ordinary window, so most never grow the buffer.
const VBUF_START: u64 = 512 * 1024;

struct CachedImage {
    _texture: wgpu::Texture,
    bind: wgpu::BindGroup,
}

/// One image draw. The vertices are already clipped to the pane.
pub struct ImageQuad<'a> {
    pub cookie: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
    pub verts: &'a [Vertex],
}

/// Is it worth opening OpenGL too, given what DX12 offered? `None` is no DX12
/// adapter at all; a CPU adapter is WARP, which a real GPU behind OpenGL beats.
fn opengl_worth_trying(dx12: Option<wgpu::DeviceType>) -> bool {
    matches!(dx12, None | Some(wgpu::DeviceType::Cpu))
}

/// With both opened, does OpenGL win?
fn opengl_wins(dx12: Option<wgpu::DeviceType>, gl: wgpu::DeviceType) -> bool {
    opengl_worth_trying(dx12) && (dx12.is_none() || gl != wgpu::DeviceType::Cpu)
}

impl Gpu {
    /// DX12 on its own first, and OpenGL only when DX12 has no hardware
    /// adapter. One instance holding both backends makes `request_adapter`
    /// enumerate both, so every start loaded the vendor's OpenGL driver and
    /// created a context, only to pick DX12. This Windows build does not
    /// enable wgpu's vulkan feature, so vulkan-1.dll is not opened.
    fn open_adapter(
        window: &Arc<Window>,
        warm: Option<(wgpu::Surface<'static>, wgpu::Adapter)>,
    ) -> Result<(wgpu::Surface<'static>, wgpu::Adapter), String> {
        let dx12 = match warm {
            Some(warm) => Ok(warm),
            None => Self::open_backend(window, wgpu::Backends::DX12),
        };
        let dx12_type = dx12
            .as_ref()
            .ok()
            .map(|(_, adapter)| adapter.get_info().device_type);
        if !opengl_worth_trying(dx12_type) {
            return dx12;
        }
        match (dx12, Self::open_backend(window, wgpu::Backends::GL)) {
            (dx12, Ok(gl)) => {
                if opengl_wins(dx12_type, gl.1.get_info().device_type) {
                    Ok(gl)
                } else {
                    dx12
                }
            }
            (Ok(dx12), Err(_)) => Ok(dx12),
            (Err(dx12), Err(gl)) => Err(format!("DX12: {dx12}; OpenGL: {gl}")),
        }
    }

    fn instance(backends: wgpu::Backends) -> wgpu::Instance {
        // wgpu 30 dropped Default for InstanceDescriptor (a display handle is
        // now an explicit choice); DX12/GL ignore it, so "without" is ours.
        //
        // `Dx12Compiler::Auto` (the descriptor default) loads the bare name
        // `dxcompiler.dll`, and the application directory is searched first.
        // FXC uses `d3dcompiler_47.dll`, which `dll_search::harden_dll_search`
        // has already mapped from System32. A missing dxcompiler.dll is the
        // normal case and still renders. `WGPU_DX12_COMPILER` is not applied:
        // `dxc` would put the bare name back.
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            backend_options: wgpu::BackendOptions {
                dx12: wgpu::Dx12BackendOptions {
                    shader_compiler: match crate::dll_search::dx12_shader_compiler() {
                        crate::dll_search::Dx12ShaderCompiler::Fxc => wgpu::Dx12Compiler::Fxc,
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        })
    }

    fn adapter(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'static>>,
    ) -> Result<wgpu::Adapter, String> {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: surface,
            force_fallback_adapter: false,
            // browser-style fingerprinting defence; a native terminal wants
            // the adapter's real limits, not a bucketed approximation
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("no graphics adapter: {e}"))
    }

    fn open_surface(
        window: &Arc<Window>,
        instance: &wgpu::Instance,
    ) -> Result<wgpu::Surface<'static>, String> {
        instance
            .create_surface(window.clone())
            .map_err(|e| format!("create_surface: {e}"))
    }

    fn open_backend(
        window: &Arc<Window>,
        backends: wgpu::Backends,
    ) -> Result<(wgpu::Surface<'static>, wgpu::Adapter), String> {
        let instance = Self::instance(backends);
        let surface = Self::open_surface(window, &instance)?;
        let adapter = Self::adapter(&instance, Some(&surface))?;
        Ok((surface, adapter))
    }

    fn device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue), String> {
        // wgpu 30 dropped the trace-path argument
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("bayan"),
            // The default reserves 128 MB blocks for games that stream
            // textures. A glyph page and one vertex buffer do not need them,
            // and on integrated graphics and WARP they are the PC's own RAM.
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(|e| format!("request_device: {e}"))
    }

    pub fn new(
        window: Arc<Window>,
        width: u32,
        height: u32,
        transparent: bool,
        warm: Option<Warm>,
    ) -> Result<Self, String> {
        // A warm adapter was chosen without a window; one that cannot show
        // this window counts as not found.
        let (warm, device) = warm
            .and_then(|warm| {
                let surface = Self::open_surface(&window, &warm.instance).ok()?;
                let shows = warm.adapter.is_surface_supported(&surface);
                shows.then_some((Some((surface, warm.adapter)), warm.device))
            })
            .unwrap_or_default();
        let (surface, adapter, device) = match (warm, device) {
            (Some((surface, adapter)), Some(device)) => (surface, adapter, device),
            (warm, _) => {
                let (surface, adapter) = Self::open_adapter(&window, warm)?;
                crate::prof::mark("graphics adapter ready");
                let device = Self::device(&adapter)?;
                (surface, adapter, device)
            }
        };
        let (device, queue) = device;
        crate::prof::mark("graphics device ready");
        // wgpu says it nowhere else: a frame on a lost device only fails.
        let lost = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&lost);
        device.set_device_lost_callback(move |_, _| {
            flag.store(true, std::sync::atomic::Ordering::Release)
        });

        let caps = surface.get_capabilities(&adapter);
        // prefer a non-sRGB surface so our u8 colors hit the framebuffer
        // unshifted (identical to the CPU renderer's look)
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let info = adapter.get_info();
        crate::prof::mark(&format!(
            "graphics: {:?} {:?} {}",
            info.backend, info.device_type, info.name
        ));
        let by_cpu = info.device_type == wgpu::DeviceType::Cpu
            && caps.usages.contains(wgpu::TextureUsages::COPY_DST)
            && Picture::holds(format)
            && crate::dev_hook("BAYAN_SHADER").is_none();
        let config = wgpu::SurfaceConfiguration {
            usage: if by_cpu {
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST
            } else {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            },
            format,
            // wgpu 30 made the color space explicit. Its Default variant is
            // documented as reproducing wgpu's historical behavior (Srgb for
            // our non-sRGB-format case), which is what M10 verified as
            // pixel-identical to the CPU renderer. Anything else changes the look.
            color_space: wgpu::SurfaceColorSpace::default(),
            width: width.max(1),
            height: crate::screen::shown_rows(&window, height).max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            // UI/UX 2a/2b: premultiplied per-pixel alpha only when the HWND
            // was created without a redirection bitmap; otherwise the
            // historical opaque mode (M10 pixel-identical look).
            alpha_mode: if transparent
                && caps
                    .alpha_modes
                    .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
            {
                wgpu::CompositeAlphaMode::PreMultiplied
            } else {
                caps.alpha_modes[0]
            },
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let painter = if by_cpu {
            Painter::Processor(Picture::new(&device, &config))
        } else {
            Painter::Shader(Box::new(Shader::new(&device, format, info.backend)))
        };
        Ok(Self {
            surface,
            device,
            queue,
            config,
            transparent,
            waited: Default::default(),
            painter,
            window,
            lost,
        })
    }

    /// The device is gone for good and the window needs another screen.
    pub fn is_lost(&self) -> bool {
        self.lost.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Lose the device on purpose (`BAYAN_LOSE_GPU`).
    pub fn lose(&self) {
        // wgpu tells of it only once the frames on their way are done, and in
        // a poll. A device the driver takes away is told of at once.
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        self.device.destroy();
        let _ = self.device.poll(wgpu::PollType::Poll);
    }

    /// The adapter is the processor in disguise.
    pub fn by_processor(&self) -> bool {
        matches!(self.painter, Painter::Processor(_))
    }

    /// The next frame is drawn whole. For a frame whose quads pointed at
    /// atlas slots that have been given away since.
    pub fn redraw_whole(&mut self) {
        if let Painter::Processor(picture) = &mut self.painter {
            picture.drawing.invalidate();
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        let height = crate::screen::shown_rows(&self.window, height);
        if width == 0 || height == 0 || (width, height) == (self.config.width, self.config.height) {
            return false;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        if let Painter::Processor(picture) = &mut self.painter {
            *picture = Picture::new(&self.device, &self.config);
        }
        true
    }

    /// Sync changed CPU atlas pages. Return whether sampled pixels changed,
    /// so identical quad geometry cannot hide an atlas update.
    pub fn upload_atlas(&mut self, atlas: &mut Atlas) -> bool {
        let changed = match &mut self.painter {
            Painter::Shader(shader) => shader.upload_atlas(&self.device, &self.queue, atlas),
            // painted straight from the pages
            Painter::Processor(_) => atlas.uploads(false).next().is_some(),
        };
        atlas.uploaded();
        changed
    }

    /// Render one frame of quads (painter's order). Images are drawn first,
    /// so cell text and the cursor stay on top. BG is the clear color, and
    /// `pages` the atlas the quads point into.
    pub fn render(
        &mut self,
        verts: &[Vertex],
        images: &[ImageQuad<'_>],
        pages: &[Vec<u8>],
        bg: (u8, u8, u8),
        content_alpha: u8,
    ) -> bool {
        // wgpu 30 replaced Result<SurfaceTexture, SurfaceError> with an enum.
        // Suboptimal still carries a usable texture — render it rather than
        // dropping the frame, or a resize would blink.
        use wgpu::CurrentSurfaceTexture as Cst;
        let waited = crate::prof::span(2);
        let wait_from = std::time::Instant::now();
        let frame = match self.surface.get_current_texture() {
            Cst::Success(f) | Cst::Suboptimal(f) => f,
            Cst::Outdated | Cst::Lost => {
                self.surface.configure(&self.device, &self.config);
                match self.surface.get_current_texture() {
                    Cst::Success(f) | Cst::Suboptimal(f) => f,
                    _ => return false,
                }
            }
            // Timeout, Occluded (window hidden), Validation: skip this frame.
            _ => return false,
        };
        drop(waited);
        self.waited = wait_from.elapsed();
        // UI/UX 2a: on a composition window the background IS the content
        // tint (premultiplied), below inline images; the opaque complement
        // verts cover chrome/margins.
        let alpha = if self.transparent { content_alpha } else { 255 };
        let commands = match &mut self.painter {
            Painter::Shader(shader) => shader.render(
                &self.device,
                &self.queue,
                &frame.texture,
                verts,
                images,
                (bg, alpha),
            ),
            Painter::Processor(picture) => picture.render(
                &self.device,
                &self.queue,
                &frame.texture,
                verts,
                images,
                pages,
                (bg, alpha),
            ),
        };
        self.queue.submit([commands]);
        // wgpu 30 moved present() from SurfaceTexture onto Queue
        self.queue.present(frame);
        true
    }
}

/// The window's background, premultiplied.
pub fn background(((r, g, b), alpha): ((u8, u8, u8), u8)) -> [f64; 4] {
    let a = f64::from(alpha) / 255.0;
    let c = |c: u8| f64::from(c) / 255.0 * a;
    [c(r), c(g), c(b), a]
}

impl Picture {
    /// Can [`crate::paint`] write this format? It needs four 8-bit channels.
    fn holds(format: wgpu::TextureFormat) -> bool {
        matches!(
            format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
        )
    }

    fn new(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> Self {
        Self {
            drawing: crate::screen::Drawing::new(
                config.width,
                config.height,
                config.format == wgpu::TextureFormat::Bgra8Unorm,
            ),
            texture: Self::make_texture(device, config),
        }
    }

    fn make_texture(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("window picture"),
            size: wgpu::Extent3d {
                width: config.width,
                height: config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: config.format,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        verts: &[Vertex],
        images: &[ImageQuad<'_>],
        pages: &[Vec<u8>],
        bg: ((u8, u8, u8), u8),
    ) -> wgpu::CommandBuffer {
        let size = self.texture.size();
        for run in self.drawing.draw(verts, images, pages, bg) {
            let (top, rows) = run;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: top, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                self.drawing.rows(top, rows),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: Some(rows),
                },
                wgpu::Extent3d {
                    width: size.width,
                    height: rows,
                    depth_or_array_layers: 1,
                },
            );
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(self.texture.as_image_copy(), target.as_image_copy(), size);
        encoder.finish()
    }
}

impl Shader {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, backend: wgpu::Backend) -> Self {
        let layers = 1u32;
        let atlas_tex = Self::make_atlas(device, array_layers(backend, layers));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bind_group = Self::bind_group(device, &bgl, &globals_buf, &atlas_tex, &sampler);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bayan quad shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            // wgpu 30 replaced push_constant_ranges with immediate data;
            // the quad pipeline uses neither
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bayan quads"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x2, 1 => Float32x2, 2 => Float32, 3 => Float32x4
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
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
            multiview_mask: None,
            cache: None,
        });
        let vbuf = Self::make_vbuf(device, VBUF_START);
        Self {
            pipeline,
            bind_group,
            bgl,
            sampler,
            globals_buf,
            atlas_tex,
            layers,
            fed: false,
            backend,
            images: HashMap::new(),
            vbuf,
        }
    }

    fn make_vbuf(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame quads"),
            size,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn make_atlas(device: &wgpu::Device, layers: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glyph atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    fn bind_group(
        device: &wgpu::Device,
        bgl: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        atlas: &wgpu::Texture,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        let view = atlas.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// Copy changed atlas pages; a clean page is copied only when growth
    /// recreated the texture array. Return whether sampled pixels changed,
    /// so identical quad geometry cannot hide an atlas update.
    fn upload_atlas(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, atlas: &Atlas) -> bool {
        let n = atlas.pages.len() as u32;
        let recreated = n != self.layers;
        if recreated {
            self.atlas_tex = Self::make_atlas(device, array_layers(self.backend, n));
            self.layers = n;
            self.bind_group = Self::bind_group(
                device,
                &self.bgl,
                &self.globals_buf,
                &self.atlas_tex,
                &self.sampler,
            );
        }
        let mut changed = false;
        let whole = recreated || !std::mem::replace(&mut self.fed, true);
        for (layer, page, rect) in atlas.uploads(whole) {
            changed = true;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: rect.x0,
                        y: rect.y0,
                        z: layer,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                page,
                wgpu::TexelCopyBufferLayout {
                    offset: u64::from((rect.y0 * ATLAS_SIZE + rect.x0) * 4),
                    bytes_per_row: Some(ATLAS_SIZE * 4),
                    rows_per_image: Some(ATLAS_SIZE),
                },
                wgpu::Extent3d {
                    width: rect.x1 - rect.x0,
                    height: rect.y1 - rect.y0,
                    depth_or_array_layers: 1,
                },
            );
        }
        changed
    }

    /// Upload any image the cache does not have yet, and drop the rest.
    /// A bad buffer (wrong length, zero size) is skipped rather than
    /// submitted: a corrupt placement must not fail the frame.
    fn sync_images(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        images: &[ImageQuad<'_>],
    ) {
        let live: Vec<u64> = images.iter().map(|img| img.cookie).collect();
        self.images.retain(|cookie, _| live.contains(cookie));
        for img in images {
            if img.verts.is_empty()
                || img.width == 0
                || img.height == 0
                || self.images.contains_key(&img.cookie)
            {
                continue;
            }
            let pixels = (img.width as usize)
                .saturating_mul(img.height as usize)
                .saturating_mul(4);
            if img.rgba.len() != pixels {
                continue;
            }
            let Some(cached) = self.upload_image(device, queue, img) else {
                continue;
            };
            self.images.insert(img.cookie, cached);
        }
    }

    fn upload_image(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        img: &ImageQuad<'_>,
    ) -> Option<CachedImage> {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("inline image"),
            size: wgpu::Extent3d {
                width: img.width,
                height: img.height,
                depth_or_array_layers: array_layers(self.backend, 1),
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // write_texture rows must be 256-aligned. Padding is not sampled:
        // the quad's uvs stay inside the real width.
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let tight = img.width.saturating_mul(4);
        let bpr = tight.div_ceil(align) * align;
        let padded;
        let bytes: &[u8] = if bpr == tight {
            img.rgba
        } else {
            padded = pad_rows(img.rgba, img.width, img.height, bpr);
            &padded
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: Some(img.height),
            },
            wgpu::Extent3d {
                width: img.width,
                height: img.height,
                depth_or_array_layers: 1,
            },
        );
        let bind = Self::bind_group(
            device,
            &self.bgl,
            &self.globals_buf,
            &texture,
            &self.sampler,
        );
        Some(CachedImage {
            _texture: texture,
            bind,
        })
    }

    fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        verts: &[Vertex],
        images: &[ImageQuad<'_>],
        bg: ((u8, u8, u8), u8),
    ) -> wgpu::CommandBuffer {
        use wgpu::util::DeviceExt;
        let globals = Globals {
            screen: [target.width() as f32, target.height() as f32],
            _pad: [0.0; 2],
        };
        queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&globals));
        self.sync_images(device, queue, images);
        let image_bufs: Vec<(u64, wgpu::Buffer, u32)> = images
            .iter()
            .filter(|img| !img.verts.is_empty() && self.images.contains_key(&img.cookie))
            .map(|img| {
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("image quad"),
                    contents: bytemuck::cast_slice(img.verts),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (img.cookie, buf, img.verts.len() as u32)
            })
            .collect();
        let quads: &[u8] = bytemuck::cast_slice(verts);
        let wanted = quads.len() as u64;
        if wanted > self.vbuf.size() {
            self.vbuf = Self::make_vbuf(device, wanted.next_power_of_two());
        }
        if !quads.is_empty() {
            queue.write_buffer(&self.vbuf, 0, quads);
        }
        let [r, g, b, a] = background(bg);
        let view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bayan frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    // 2D surface texture: no 3D/array slice to select
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                // single-view rendering: view 0 only
                multiview_mask: None,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            for (cookie, buf, n) in &image_bufs {
                if let Some(cached) = self.images.get(cookie) {
                    pass.set_bind_group(0, &cached.bind, &[]);
                    pass.set_vertex_buffer(0, buf.slice(..));
                    pass.draw(0..*n, 0..1);
                }
            }
            if !verts.is_empty() {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, self.vbuf.slice(..wanted));
                pass.draw(0..verts.len() as u32, 0..1);
            }
        }
        encoder.finish()
    }
}

/// How many layers to allocate for `wanted` pages.
///
/// The shader samples a 2D array. wgpu's OpenGL backend picks the texture
/// target from the size alone: one layer becomes a plain 2D texture, and a
/// square texture whose layer count divides by six becomes a cube map. Either
/// one samples as nothing through the array view, so a machine that falls back
/// to OpenGL drew every rectangle and not one letter. DX12 keeps the exact
/// count, because a spare 2048x2048 page is 16 MB.
fn array_layers(backend: wgpu::Backend, wanted: u32) -> u32 {
    if backend != wgpu::Backend::Gl {
        return wanted;
    }
    let n = wanted.max(2);
    if n.is_multiple_of(6) {
        n + 1
    } else {
        n
    }
}

fn pad_rows(rgba: &[u8], width: u32, height: u32, bpr: u32) -> Vec<u8> {
    let tight = width as usize * 4;
    let mut buf = vec![0u8; bpr as usize * height as usize];
    for row in 0..height as usize {
        let src = row * tight;
        let dst = row * bpr as usize;
        buf[dst..dst + tight].copy_from_slice(&rgba[src..src + tight]);
    }
    buf
}

#[cfg(test)]
mod backend_tests {
    #[test]
    fn opengl_never_gets_a_layer_count_it_reads_as_another_kind_of_texture() {
        use super::array_layers;
        for pages in 1..=24 {
            let gl = array_layers(wgpu::Backend::Gl, pages);
            assert!(
                gl >= pages && gl > 1 && !gl.is_multiple_of(6),
                "{pages} -> {gl}"
            );
            assert_eq!(array_layers(wgpu::Backend::Dx12, pages), pages);
        }
    }

    use super::{opengl_wins, opengl_worth_trying};
    use wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other};

    #[test]
    fn a_real_dx12_gpu_never_opens_opengl() {
        for gpu in [IntegratedGpu, DiscreteGpu, Other] {
            assert!(!opengl_worth_trying(Some(gpu)));
            assert!(!opengl_wins(Some(gpu), DiscreteGpu));
        }
    }

    #[test]
    fn opengl_is_the_fallback_for_no_dx12_and_for_warp() {
        assert!(opengl_worth_trying(None));
        assert!(opengl_worth_trying(Some(Cpu)));
        assert!(opengl_wins(None, Cpu));
        assert!(opengl_wins(Some(Cpu), DiscreteGpu));
        assert!(opengl_wins(Some(Cpu), Other));
        // software either way: stay on DX12
        assert!(!opengl_wins(Some(Cpu), Cpu));
    }

    /// The same frame through both painters: the shader on Windows' software
    /// adapter, and [`crate::paint`]. `None` where there is no such adapter.
    #[cfg(windows)]
    fn both_painters() -> Option<(Vec<u8>, Vec<u8>)> {
        use super::*;
        let (width, height) = (256u32, 96u32);
        let format = wgpu::TextureFormat::Bgra8Unorm;
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: true,
            ..Default::default()
        }))
        .ok()?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).ok()?;

        // a page of uneven texels, so a wrong pick or a wrong blend shows
        let page: Vec<u8> = (0..ATLAS_SIZE * ATLAS_SIZE)
            .flat_map(|i| {
                let n = i.wrapping_mul(2_654_435_761) >> 8;
                [n as u8, (n >> 8) as u8, 255, (n >> 16) as u8]
            })
            .collect();
        let picture: Vec<u8> = (0..64 * 4u32).map(|i| (i * 37) as u8 | 1).collect();
        let quad = |[x0, y0, x1, y1]: [f32; 4], [u0, v0, u1, v1]: [f32; 4], color| {
            let v = |x, y, u, v| Vertex {
                pos: [x, y],
                uv: [u, v],
                layer: 0.0,
                color,
            };
            let (a, b) = (v(x0, y0, u0, v0), v(x1, y0, u1, v0));
            let (c, d) = (v(x0, y1, u0, v1), v(x1, y1, u1, v1));
            [a, b, c, b, d, c]
        };
        let size = ATLAS_SIZE as f32;
        let mut verts = Vec::new();
        for i in 0..40u32 {
            // letters texel for pixel, some cut by an edge, each in its colour
            let (x, y) = ((i % 10) as f32 * 25.0, (i / 10) as f32 * 24.0);
            let (u, v) = (100.0 + i as f32 * 31.0, 300.0 + i as f32 * 17.0);
            let (w, h) = (9.0 + (i % 5) as f32, 20.0);
            let uv = [u / size, v / size, (u + w) / size, (v + h) / size];
            let shade = i as f32 / 40.0;
            let color = [shade, 1.0 - shade, 0.5, 1.0 - shade / 2.0];
            verts.extend(quad([x, y, x + w, y + h], uv, color));
        }
        let white = [u8::MAX; 4];
        let mut page = page;
        for y in 0..3 {
            for x in 0..3 {
                let at = (y * ATLAS_SIZE as usize + x) * 4;
                page[at..at + 4].copy_from_slice(&white);
            }
        }
        let one = 1.0 / size;
        verts.extend(quad(
            [5.0, 5.0, 90.0, 70.0],
            [one; 4],
            [0.2, 0.6, 0.9, 0.35],
        ));
        verts.extend(quad(
            [200.0, 40.0, 300.0, 90.0],
            [one; 4],
            [0.9, 0.1, 0.3, 1.0],
        ));
        let image_verts = quad(
            [100.0, 10.0, 175.3, 61.7],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
        );
        let image = ImageQuad {
            cookie: 1,
            width: 8,
            height: 8,
            rgba: &picture,
            verts: &image_verts,
        };
        let backdrop = ((30, 40, 50), 200);

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut shader = Shader::new(&device, format, wgpu::Backend::Dx12);
        queue.write_texture(
            shader.atlas_tex.as_image_copy(),
            &page,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ATLAS_SIZE * 4),
                rows_per_image: None,
            },
            shader.atlas_tex.size(),
        );
        let images = [image];
        let frame = shader.render(&device, &queue, &target, &verts, &images, backdrop);
        let back = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(width * height * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &back,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        queue.submit([frame, encoder.finish()]);
        back.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        let by_shader = back.slice(..).get_mapped_range().expect("mapped").to_vec();

        let mut canvas = crate::paint::Canvas::new(width, height, true);
        let whole = (0, height);
        canvas.draw(whole, |strip| {
            strip.clear(background(backdrop).map(|c| c as f32));
            strip.paint(&image_verts, |_| {
                Some(crate::paint::Texels {
                    width: 8,
                    height: 8,
                    rgba: &picture,
                })
            });
            strip.paint(&verts, |_| {
                Some(crate::paint::Texels {
                    width: ATLAS_SIZE,
                    height: ATLAS_SIZE,
                    rgba: &page,
                })
            });
        });
        Some((by_shader, canvas.rows(0, height).to_vec()))
    }

    #[cfg(windows)]
    #[test]
    fn both_painters_draw_the_same_picture() {
        let Some((shader, processor)) = both_painters() else {
            // the runners have one; a test that compares nothing is no test
            assert!(std::env::var_os("CI").is_none(), "no software adapter");
            return;
        };
        let worst = shader
            .iter()
            .zip(&processor)
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        // two roundings (the tint, then the blend) against the shader's one
        assert!(worst <= Some(2), "a channel differs by {worst:?}");
        assert!(shader.iter().any(|&c| c != shader[0]), "nothing was drawn");
    }
}
