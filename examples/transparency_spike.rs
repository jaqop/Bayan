//! Phase 6 transparency spike — NOT wired into Bayan.
//!
//! Question: can a plain winit HWND get a PreMultiplied (per-pixel
//! transparent) swapchain on wgpu 30's DX12 backend, so chrome could stay
//! opaque while only the terminal content is translucent?
//!
//! Mechanism under test: `Dx12BackendOptions::presentation_system =
//! Dx12SwapchainKind::DxgiFromVisual`. wgpu-hal then builds a
//! `SurfaceTarget::VisualFromWndHandle` (DCompositionCreateDevice2 +
//! CreateTargetForHwnd + CreateSwapChainForComposition + SetContent +
//! Commit) whose capabilities list all five CompositeAlphaModes,
//! including PreMultiplied — unlike the default DxgiFromHwnd path, which
//! offers Opaque only.
//!
//! Run on Windows:  cargo run --example transparency_spike
//! Expected if feasible: a window with a MAGENTA border and a "SPIKE"
//! label band (deliberately unlike Bayan's chrome), a translucent teal
//! pane through which whatever is behind shows, and stdout listing the
//! alpha modes with PreMultiplied selected. Over a WHITE backdrop the
//! premultiplied teal composites to a flat light cyan (166,255,255) —
//! that is correct blending, not an opaque fill. The window auto-closes
//! after 30 s so it can never be mistaken for a hung terminal.
//!
//! This example deliberately does NOT touch WS_EX_LAYERED, DWM backdrops,
//! or Bayan's renderer; it isolates the present-layer question.

#[cfg(windows)]
mod imp {
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use wgpu::util::DeviceExt;
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::window::{Window, WindowId};

    /// The spike closes itself after this long: a diagnostic window must
    /// not linger and be mistaken for the terminal.
    pub const SPIKE_LIFETIME: Duration = Duration::from_secs(30);

    pub fn expired(started: Instant, now: Instant) -> bool {
        now.duration_since(started) >= SPIKE_LIFETIME
    }

    /// 5x7 bitmap glyphs for the label, drawn as solid quads — no font
    /// shaping needed in a present-layer probe.
    const GLYPHS: [(char, [u8; 7]); 5] = [
        (
            'S',
            [
                0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
            ],
        ),
        (
            'P',
            [
                0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
            ],
        ),
        (
            'I',
            [
                0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111,
            ],
        ),
        (
            'K',
            [
                0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
            ],
        ),
        (
            'E',
            [
                0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
            ],
        ),
    ];

    const MAGENTA: [f32; 4] = [1.0, 0.0, 1.0, 1.0];
    const BAND: [f32; 4] = [0.13, 0.0, 0.13, 1.0];

    /// Marker geometry in physical pixels: 4px magenta border, a 36px
    /// opaque band, and "SPIKE" in 4px bitmap pixels inside the band.
    pub fn marker_verts(w: f32, h: f32) -> Vec<[f32; 6]> {
        let mut out = Vec::new();
        let mut rect = |x: f32, y: f32, rw: f32, rh: f32, c: [f32; 4]| {
            let (x1, y1) = (x + rw, y + rh);
            for (px, py) in [(x, y), (x1, y), (x1, y1), (x, y), (x1, y1), (x, y1)] {
                out.push([px, py, c[0], c[1], c[2], c[3]]);
            }
        };
        rect(0.0, 0.0, w, 4.0, MAGENTA);
        rect(0.0, h - 4.0, w, 4.0, MAGENTA);
        rect(0.0, 0.0, 4.0, h, MAGENTA);
        rect(w - 4.0, 0.0, 4.0, h, MAGENTA);
        rect(4.0, 4.0, w - 8.0, 36.0, BAND);
        let s = 4.0;
        let mut x = 12.0;
        for (_, rows) in GLYPHS {
            for (ry, bits) in rows.iter().enumerate() {
                for bx in 0..5 {
                    if bits & (1 << (4 - bx)) != 0 {
                        rect(x + bx as f32 * s, 8.0 + ry as f32 * s, s, s, MAGENTA);
                    }
                }
            }
            x += 6.0 * s;
        }
        out
    }

    fn ndc(v: &[[f32; 6]], w: f32, h: f32) -> Vec<[f32; 6]> {
        v.iter()
            .map(|p| {
                [
                    p[0] / w * 2.0 - 1.0,
                    1.0 - p[1] / h * 2.0,
                    p[2],
                    p[3],
                    p[4],
                    p[5],
                ]
            })
            .collect()
    }

    const MARKER_SHADER: &str = r#"
struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) color: vec4<f32> };
@vertex fn vs(@location(0) pos: vec2<f32>, @location(1) color: vec4<f32>) -> VsOut {
    var o: VsOut; o.pos = vec4<f32>(pos, 0.0, 1.0); o.color = color; return o;
}
@fragment fn fs(i: VsOut) -> @location(0) vec4<f32> { return i.color; }
"#;

    struct Spike {
        window: Option<Arc<Window>>,
        surface: Option<wgpu::Surface<'static>>,
        device: Option<wgpu::Device>,
        queue: Option<wgpu::Queue>,
        config: Option<wgpu::SurfaceConfiguration>,
        pipeline: Option<wgpu::RenderPipeline>,
        marker: Option<wgpu::Buffer>,
        marker_len: u32,
        started: Option<Instant>,
    }

    impl Spike {
        fn rebuild_marker(&mut self) {
            let (Some(device), Some(config)) = (&self.device, &self.config) else {
                return;
            };
            let verts = ndc(
                &marker_verts(config.width as f32, config.height as f32),
                config.width as f32,
                config.height as f32,
            );
            self.marker_len = verts.len() as u32;
            self.marker = Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("spike marker"),
                    contents: bytemuck::cast_slice(&verts),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            );
        }
    }

    impl ApplicationHandler for Spike {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            if self.window.is_some() {
                return;
            }
            // winit sets WS_EX_NOREDIRECTIONBITMAP at CreateWindowEx time
            // with this flag — the prerequisite for a composition
            // swapchain's alpha to blend against the desktop. It also
            // skips winit's DwmEnableBlurBehindWindow hack, which fights
            // the visual path (run 1's opaque rectangle).
            use winit::platform::windows::WindowAttributesExtWindows;
            let attrs = Window::default_attributes()
                .with_title("Bayan transparency spike (DxgiFromVisual) - NOT Bayan")
                .with_transparent(true)
                .with_no_redirection_bitmap(true)
                .with_decorations(false)
                // Hidden until configured: no flash of uninitialized content.
                .with_visible(false)
                .with_inner_size(winit::dpi::LogicalSize::new(640.0, 400.0));
            let window = Arc::new(el.create_window(attrs).expect("create_window"));
            {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    GetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOREDIRECTIONBITMAP,
                };
                use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
                if let Ok(handle) = window.window_handle() {
                    if let RawWindowHandle::Win32(h) = handle.as_raw() {
                        let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
                        // SAFETY: read-only style query on our own window.
                        let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
                        println!(
                            "WS_EX_NOREDIRECTIONBITMAP at creation: {}",
                            ex & WS_EX_NOREDIRECTIONBITMAP as isize != 0
                        );
                    }
                }
            }
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::DX12,
                backend_options: wgpu::BackendOptions {
                    dx12: wgpu::Dx12BackendOptions {
                        shader_compiler: wgpu::Dx12Compiler::Fxc,
                        presentation_system: wgpu::Dx12SwapchainKind::DxgiFromVisual,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let surface = instance
                .create_surface(window.clone())
                .expect("create_surface");
            let adapter =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                }))
                .expect("request_adapter");
            let (device, queue) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    label: Some("spike"),
                    ..Default::default()
                }))
                .expect("request_device");
            let caps = surface.get_capabilities(&adapter);
            println!("supported alpha modes: {:?}", caps.alpha_modes);
            let alpha_mode = if caps
                .alpha_modes
                .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
            {
                wgpu::CompositeAlphaMode::PreMultiplied
            } else {
                caps.alpha_modes[0]
            };
            println!("selected alpha mode: {alpha_mode:?}");
            println!("surface format: {:?}", caps.formats[0]);
            let size = window.inner_size();
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: caps.formats[0],
                color_space: wgpu::SurfaceColorSpace::default(),
                width: size.width.max(1),
                height: size.height.max(1),
                present_mode: wgpu::PresentMode::AutoVsync,
                alpha_mode,
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
            };
            surface.configure(&device, &config);
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("spike marker"),
                source: wgpu::ShaderSource::Wgsl(MARKER_SHADER.into()),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[],
                immediate_size: 0,
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("spike marker"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: 24,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &[
                            wgpu::VertexAttribute {
                                offset: 0,
                                shader_location: 0,
                                format: wgpu::VertexFormat::Float32x2,
                            },
                            wgpu::VertexAttribute {
                                offset: 8,
                                shader_location: 1,
                                format: wgpu::VertexFormat::Float32x4,
                            },
                        ],
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: config.format,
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
            self.window = Some(window);
            self.surface = Some(surface);
            self.device = Some(device);
            self.queue = Some(queue);
            self.config = Some(config);
            self.pipeline = Some(pipeline);
            self.rebuild_marker();
            self.started = Some(Instant::now());
            self.window.as_ref().unwrap().set_visible(true);
            self.window.as_ref().unwrap().request_redraw();
        }

        fn about_to_wait(&mut self, el: &ActiveEventLoop) {
            if let Some(t0) = self.started {
                let now = Instant::now();
                if expired(t0, now) {
                    println!("spike lifetime reached; closing");
                    el.exit();
                } else {
                    el.set_control_flow(ControlFlow::WaitUntil(t0 + SPIKE_LIFETIME));
                }
            }
        }

        fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
            match event {
                WindowEvent::CloseRequested => el.exit(),
                WindowEvent::Resized(size) => {
                    if let (Some(surface), Some(device), Some(config)) =
                        (&self.surface, &self.device, &mut self.config)
                    {
                        config.width = size.width.max(1);
                        config.height = size.height.max(1);
                        surface.configure(device, config);
                    }
                    self.rebuild_marker();
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                WindowEvent::RedrawRequested => {
                    let (Some(surface), Some(device), Some(queue)) =
                        (&self.surface, &self.device, &self.queue)
                    else {
                        return;
                    };
                    use wgpu::CurrentSurfaceTexture as Cst;
                    let frame = match surface.get_current_texture() {
                        Cst::Success(f) | Cst::Suboptimal(f) => f,
                        Cst::Outdated | Cst::Lost => {
                            if let Some(config) = &self.config {
                                surface.configure(device, config);
                            }
                            match surface.get_current_texture() {
                                Cst::Success(f) | Cst::Suboptimal(f) => f,
                                _ => return,
                            }
                        }
                        _ => return,
                    };
                    let view = frame
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor::default());
                    let mut encoder =
                        device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                    {
                        // Premultiplied translucent teal: rgb already times a.
                        let a = 0.35;
                        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("spike clear"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &view,
                                resolve_target: None,
                                depth_slice: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color {
                                        r: 0.0,
                                        g: 0.30 * a,
                                        b: 0.35 * a,
                                        a,
                                    }),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                    }
                    if let (Some(pipeline), Some(marker)) = (&self.pipeline, &self.marker) {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("spike marker"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &view,
                                resolve_target: None,
                                depth_slice: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(pipeline);
                        pass.set_vertex_buffer(0, marker.slice(..));
                        pass.draw(0..self.marker_len, 0..1);
                    }
                    queue.submit([encoder.finish()]);
                    queue.present(frame);
                }
                _ => {}
            }
        }
    }

    pub fn main() {
        let el = EventLoop::new().expect("event loop");
        let mut spike = Spike {
            window: None,
            surface: None,
            device: None,
            queue: None,
            config: None,
            pipeline: None,
            marker: None,
            marker_len: 0,
            started: None,
        };
        if let Err(e) = el.run_app(&mut spike) {
            eprintln!("spike failed: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
fn main() {
    imp::main();
}

#[cfg(not(windows))]
fn main() {
    println!("transparency_spike is a Windows/DX12 investigation; nothing to do here");
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn spike_expires_after_its_lifetime() {
        let t0 = std::time::Instant::now();
        assert!(!super::imp::expired(
            t0,
            t0 + std::time::Duration::from_secs(29)
        ));
        assert!(super::imp::expired(t0, t0 + super::imp::SPIKE_LIFETIME));
    }

    #[test]
    fn marker_has_border_band_and_label_quads() {
        let v = super::imp::marker_verts(960.0, 600.0);
        assert!(v.len() > 6 * 5, "border + band + glyphs");
        assert!(v.iter().all(|p| p[5] == 1.0), "marker is opaque");
    }
}
