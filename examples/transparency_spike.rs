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
//! Expected if feasible: a frameless window showing a translucent teal
//! pane (the desktop shows through), and stdout listing the alpha modes
//! with PreMultiplied selected. If the visual path fails, the error is
//! printed and the process exits non-zero — that is the no-go signal.
//!
//! This example deliberately does NOT touch WS_EX_LAYERED, DWM backdrops,
//! or Bayan's renderer; it isolates the present-layer question.

#[cfg(windows)]
mod imp {
    use std::sync::Arc;
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::window::{Window, WindowId};

    struct Spike {
        window: Option<Arc<Window>>,
        surface: Option<wgpu::Surface<'static>>,
        device: Option<wgpu::Device>,
        queue: Option<wgpu::Queue>,
        config: Option<wgpu::SurfaceConfiguration>,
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
                .with_title("Bayan transparency spike (DxgiFromVisual)")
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
            self.window = Some(window);
            self.surface = Some(surface);
            self.device = Some(device);
            self.queue = Some(queue);
            self.config = Some(config);
            self.window.as_ref().unwrap().set_visible(true);
            self.window.as_ref().unwrap().request_redraw();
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
