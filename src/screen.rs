//! What puts the window's frames on screen: the processor until it falls
//! behind, and then the GPU.
//!
//! A terminal is a page of small pictures that rarely all change at once.
//! [`crate::paint`] draws one in a millisecond or two, while an open DX12
//! device costs 150 MB and 160 ms of the start inside the driver whether or
//! not anything moves. So the window opens drawn by the processor, and the GPU
//! is opened, in the background, the first time frames get expensive
//! ([`Demand`]): a large window that keeps scrolling, or a picture.
//!
//! The pixels go through a flip-model swapchain on Windows' software device
//! ([`Flip`]), because the desktop shows those a frame sooner than what GDI
//! draws: 8.7 ms from key to screen against 12.4. GDI is what is left if that
//! device does not open.
//!
//! `"renderer": "fast"` trades memory for the last millisecond. The desktop
//! takes a flip-model frame when it starts composing, but reads a window's
//! own surface when the GPU gets to it, which is later. So a frame *copied*
//! there by the graphics card ([`Route::Copy`]) shows sooner. The copy is only
//! quick on the card: on WARP it gained nothing. The driver takes memory.
//!
//! A window made for transparency needs a composition surface, so it is the
//! GPU's from the start.

use crate::gpu::{background, Gpu, ImageQuad, Vertex};
use crate::paint::{Canvas, Texels};
use crate::render::{Atlas, ATLAS_SIZE};
use std::time::{Duration, Instant};

/// A frame dearer than this is worth a GPU: a 144 Hz screen shows one every
/// 6.9 ms.
const DEAR: Duration = Duration::from_micros(6900);
/// This many of them...
const DEAR_FRAMES: usize = 12;
/// ...in this long. One big repaint, or a few, is not a reason.
const DEAR_WITHIN: Duration = Duration::from_secs(2);

/// Decides when the processor has fallen behind. Pure: fed with every frame.
#[derive(Debug, Default)]
pub struct Demand {
    dear: std::collections::VecDeque<Instant>,
}

impl Demand {
    /// A frame that ended `now` took `cost`. `true`: open the GPU.
    pub fn frame(&mut self, now: Instant, cost: Duration) -> bool {
        if cost <= DEAR {
            return false;
        }
        self.dear.push_back(now);
        if self.dear.len() > DEAR_FRAMES {
            self.dear.pop_front();
        }
        self.dear.len() == DEAR_FRAMES && now.saturating_duration_since(self.dear[0]) <= DEAR_WITHIN
    }
}

/// A frame's quads as pixels, painting only the rows that changed.
pub struct Drawing {
    size: (u32, u32),
    canvas: Canvas,
    bands: crate::damage::Bands,
    /// What else a pixel depends on. A change redraws the window.
    backdrop: Option<((u8, u8, u8), u8)>,
}

impl Drawing {
    pub fn new(width: u32, height: u32, bgr: bool) -> Self {
        Self {
            size: (width, height),
            canvas: Canvas::new(width, height, bgr),
            bands: Default::default(),
            backdrop: None,
        }
    }

    /// The next frame is drawn whole.
    pub fn invalidate(&mut self) {
        self.bands.invalidate();
    }

    pub fn rows(&self, top: u32, rows: u32) -> &[u8] {
        self.canvas.rows(top, rows)
    }

    /// Paint the frame and return the rows that are new, as `(top, height)`.
    pub fn draw(
        &mut self,
        verts: &[Vertex],
        images: &[ImageQuad<'_>],
        pages: &[Vec<u8>],
        bg: ((u8, u8, u8), u8),
    ) -> Vec<(u32, u32)> {
        // Inline images are not in `verts`, so a frame with one is drawn whole,
        // and so is the frame after the last of them.
        let backdrop = images.is_empty().then_some(bg);
        if backdrop.is_none() || self.backdrop != backdrop {
            self.bands.invalidate();
        }
        self.backdrop = backdrop;
        let runs = self.bands.changed(verts, self.size.0, self.size.1);
        for &run in &runs {
            self.canvas.draw(run, |strip| {
                strip.clear(background(bg).map(|c| c as f32));
                for img in images {
                    strip.paint(img.verts, |_| {
                        Some(Texels {
                            width: img.width,
                            height: img.height,
                            rgba: img.rgba,
                        })
                    });
                }
                strip.paint(verts, |page| {
                    Some(Texels {
                        width: ATLAS_SIZE,
                        height: ATLAS_SIZE,
                        rgba: pages.get(page as usize)?,
                    })
                });
            });
        }
        runs
    }
}

/// The window drawn by the processor. See the module.
#[cfg(windows)]
pub struct Software {
    hwnd: windows_sys::Win32::Foundation::HWND,
    drawing: Drawing,
    flip: Option<Flip>,
    card: Card,
    /// Told when the graphics card is ready. `None`: it is not used.
    wake: Option<winit::event_loop::EventLoopProxy<crate::UserEvent>>,
    demand: Demand,
    /// The GPU was asked for, or is known to be no help.
    asked: bool,
    /// The request itself, until [`Screen::take_gpu_request`] collects it.
    wants: bool,
    /// [`Atlas::changes`] as of the last frame.
    atlas_seen: Option<u64>,
    lost: Lost,
}

/// A frame that was lost with the surface has to be drawn again, or a quiet
/// window stays without it. Once: a surface that fails again right away would
/// keep the processor busy for nothing.
#[derive(Debug, Default)]
struct Lost {
    again: bool,
    last_failed: bool,
}

impl Lost {
    fn frame(&mut self, failed: bool) {
        self.again = failed && !self.last_failed;
        self.last_failed = failed;
    }
}

/// Two frames' rows as one list, no row in it twice.
fn together(a: &[(u32, u32)], b: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut all = [a, b].concat();
    all.sort_unstable();
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(all.len());
    for (top, rows) in all {
        match out.last_mut() {
            Some(last) if top <= last.0 + last.1 => {
                last.1 = last.1.max(top + rows - last.0);
            }
            _ => out.push((top, rows)),
        }
    }
    out
}

/// How a finished frame gets to the desktop.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    /// Handed over whole, on Windows' software device.
    Flip,
    /// Copied into the window's own surface by the graphics card.
    Copy,
}

impl Route {
    /// The rows to send, given the ones that changed and the ones that changed
    /// the frame before (`None`: nothing was sent yet). A flip chain has two
    /// buffers, and this frame's was last filled two frames ago.
    fn rows(
        self,
        before: Option<&[(u32, u32)]>,
        new: &[(u32, u32)],
        height: u32,
    ) -> Vec<(u32, u32)> {
        match (self, before) {
            (_, None) => vec![(0, height)],
            (Self::Flip, Some(before)) => together(before, new),
            (Self::Copy, Some(_)) => new.to_vec(),
        }
    }
}

/// What [`Route::rows`] is told next time: the rows that really went out.
fn sent(before: Option<&[(u32, u32)]>, new: Vec<(u32, u32)>, height: u32) -> Vec<(u32, u32)> {
    match before {
        None => vec![(0, height)],
        Some(_) => new,
    }
}

/// The graphics card's side of [`Route::Copy`]. Once a window has shown a flip
/// chain, Windows ignores copies to it, so such a window starts through GDI
/// and never goes back to `Copy` after a flip.
#[cfg(windows)]
enum Card {
    /// Not asked for, or it did not open.
    Unused,
    /// Asked for, and opened behind the first picture, not in front of it.
    Wanted,
    Opening(std::sync::mpsc::Receiver<Option<Device>>),
    InUse,
}

#[cfg(windows)]
struct Device {
    device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
}

#[cfg(windows)]
impl Device {
    fn open(route: Route) -> windows::core::Result<Self> {
        use windows::Win32::Foundation::{E_FAIL, HMODULE};
        use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
            D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_SDK_VERSION,
        };
        let mut flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;
        let driver = match route {
            Route::Flip => D3D_DRIVER_TYPE_WARP,
            Route::Copy => {
                // The driver's worker threads are 40 MB, for one copy a frame.
                flags |= D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
                D3D_DRIVER_TYPE_HARDWARE
            }
        };
        let (mut device, mut context) = (None, None);
        // SAFETY: every pointer is to a local that outlives the call. One
        // thread at a time uses the device, which is what SINGLETHREADED
        // promises: one opened elsewhere is moved to the window's thread and
        // nothing of it stays behind.
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        match (device, context) {
            (Some(device), Some(context)) => Ok(Self { device, context }),
            _ => Err(E_FAIL.into()),
        }
    }
}

/// A swapchain that renders nothing: its device only carries finished pixels
/// to the desktop.
#[cfg(windows)]
struct Flip {
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    chain: windows::Win32::Graphics::Dxgi::IDXGISwapChain1,
    route: Route,
    size: (u32, u32),
    /// Rows of the frame before. `None`: nothing has been sent yet.
    before: Option<Vec<(u32, u32)>>,
}

#[cfg(windows)]
impl Flip {
    fn open(
        hwnd: windows_sys::Win32::Foundation::HWND,
        size: (u32, u32),
        route: Route,
        device: Device,
    ) -> windows::core::Result<Self> {
        use windows::core::Interface;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
        };
        use windows::Win32::Graphics::Dxgi::{
            IDXGIDevice, IDXGIFactory2, DXGI_MWA_NO_ALT_ENTER, DXGI_MWA_NO_WINDOW_CHANGES,
            DXGI_SCALING_NONE, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
            DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_SWAP_EFFECT_SEQUENTIAL,
            DXGI_USAGE_RENDER_TARGET_OUTPUT,
        };
        let Device { device, context } = device;
        // Sequential, because a buffer has to keep its rows: only the ones
        // that changed are sent.
        // The window hides the picture's last row (see `shown_rows`), and a flip
        // chain squeezes the whole picture to bring it in unless told not to.
        // A copy is not squeezed, and takes no other mode.
        let (buffers, effect, scaling) = match route {
            Route::Flip => (2, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_SCALING_NONE),
            Route::Copy => (1, DXGI_SWAP_EFFECT_SEQUENTIAL, DXGI_SCALING_STRETCH),
        };
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: buffers,
            Scaling: scaling,
            SwapEffect: effect,
            ..Default::default()
        };
        // SAFETY: `desc` outlives the call, and `hwnd` is the app's own live
        // window.
        unsafe {
            let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let hwnd = HWND(hwnd);
            let chain = factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)?;
            // Alt+Enter is a key for the program, not DXGI's fullscreen switch.
            factory
                .MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES)?;
            Ok(Self {
                context,
                chain,
                route,
                size,
                before: None,
            })
        }
    }

    fn resize(&mut self, size: (u32, u32)) -> windows::core::Result<()> {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
        use windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG;
        // SAFETY: no reference to a buffer outlives `show`, and the flush lets
        // go of the ones the device itself was still holding.
        unsafe {
            self.context.Flush();
            self.chain.ResizeBuffers(
                0,
                size.0,
                size.1,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
        }
        self.size = size;
        self.before = None;
        Ok(())
    }

    /// Send the rows that changed, and show the frame.
    fn show(&mut self, drawing: &Drawing, runs: Vec<(u32, u32)>) -> windows::core::Result<()> {
        use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_BOX};
        use windows::Win32::Graphics::Dxgi::DXGI_PRESENT;
        let (width, height) = self.size;
        let send = self.route.rows(self.before.as_deref(), &runs, height);
        self.before = Some(sent(self.before.as_deref(), runs, height));
        // SAFETY: `rows` is `rows` rows of `width` 32-bit pixels, the box is
        // inside the buffer, which has `drawing`'s size, and the copy is made
        // before the call returns.
        unsafe {
            let buffer: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            for (top, rows) in send {
                let area = D3D11_BOX {
                    left: 0,
                    top,
                    front: 0,
                    right: width,
                    bottom: top + rows,
                    back: 1,
                };
                self.context.UpdateSubresource(
                    &buffer,
                    0,
                    Some(&area),
                    drawing.rows(top, rows).as_ptr().cast(),
                    width * 4,
                    0,
                );
            }
            self.chain.Present(0, DXGI_PRESENT(0)).ok()
        }
    }
}

#[cfg(windows)]
impl Drop for Flip {
    fn drop(&mut self) {
        // A window takes one flip swapchain at a time, and this one is only
        // gone once the device has let go of it.
        // SAFETY: the context is alive until the fields are dropped.
        unsafe {
            self.context.ClearState();
            self.context.Flush();
        }
    }
}

#[cfg(windows)]
impl Software {
    /// `wake`: go through the graphics card once it is open ([`Route::Copy`]).
    /// It hears [`crate::UserEvent::CardReady`] then.
    pub fn new(
        hwnd: windows_sys::Win32::Foundation::HWND,
        width: u32,
        height: u32,
        wake: Option<winit::event_loop::EventLoopProxy<crate::UserEvent>>,
    ) -> Self {
        let fast = wake.is_some();
        let size = (width.max(1), height.max(1));
        Self {
            hwnd,
            drawing: Drawing::new(size.0, size.1, true),
            flip: if fast {
                None
            } else {
                Self::open_flip(hwnd, size)
            },
            card: if fast { Card::Wanted } else { Card::Unused },
            wake,
            demand: Demand::default(),
            asked: false,
            wants: false,
            atlas_seen: None,
            lost: Lost::default(),
        }
    }

    fn open_flip(hwnd: windows_sys::Win32::Foundation::HWND, size: (u32, u32)) -> Option<Flip> {
        Device::open(Route::Flip)
            .and_then(|device| Flip::open(hwnd, size, Route::Flip, device))
            .map_err(|error| eprintln!("bayan: drawing through GDI: {error}"))
            .ok()
    }

    /// Open the graphics card once a picture is up, and use it from the first
    /// frame after it is ready. Until then GDI draws. The wake asks for that
    /// frame: a quiet window draws none, and the first key would still go
    /// through GDI.
    fn step_card(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let device = match &self.card {
            Card::Unused | Card::InUse => return,
            Card::Wanted => {
                let (tx, rx) = std::sync::mpsc::channel();
                let wake = self.wake.clone();
                std::thread::spawn(move || {
                    let device = Device::open(Route::Copy)
                        .map_err(|error| eprintln!("bayan: no graphics card: {error}"));
                    let _ = tx.send(device.ok());
                    if let Some(wake) = wake {
                        let _ = wake.send_event(crate::UserEvent::CardReady);
                    }
                });
                self.card = Card::Opening(rx);
                return;
            }
            Card::Opening(rx) => match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                answer => answer.ok().flatten(),
            },
        };
        self.flip = device.and_then(|device| {
            Flip::open(self.hwnd, self.drawing.size, Route::Copy, device)
                .map_err(|error| eprintln!("bayan: no copy through the graphics card: {error}"))
                .ok()
        });
        self.card = if self.flip.is_some() {
            crate::prof::mark("fast route ready");
            Card::InUse
        } else {
            self.flip = Self::open_flip(self.hwnd, self.drawing.size);
            Card::Unused
        };
    }

    /// The surface is gone. Open the same kind again.
    fn reopen(&mut self) {
        self.flip = None;
        match self.card {
            Card::Unused => self.flip = Self::open_flip(self.hwnd, self.drawing.size),
            _ => self.card = Card::Wanted,
        }
    }

    /// Give the window up, so the GPU can take it.
    pub fn release(&mut self) {
        self.flip = None;
        // the GPU's chain is a flip chain
        self.card = Card::Unused;
    }

    /// The GPU did not work out. Go on, and do not ask for it again.
    pub fn resume(&mut self) {
        self.asked = true;
        self.flip = Self::open_flip(self.hwnd, self.drawing.size);
        self.drawing.invalidate();
    }

    fn resize(&mut self, width: u32, height: u32) -> bool {
        let size = (width, height);
        if width == 0 || height == 0 || size == self.drawing.size {
            return false;
        }
        self.drawing = Drawing::new(width, height, true);
        if let Some(flip) = &mut self.flip {
            if flip.resize(size).is_err() {
                self.reopen();
            }
        }
        true
    }

    fn render(
        &mut self,
        verts: &[Vertex],
        images: &[ImageQuad<'_>],
        pages: &[Vec<u8>],
        bg: (u8, u8, u8),
    ) -> bool {
        if matches!(self.card, Card::Opening(_)) {
            self.step_card();
        }
        let started = Instant::now();
        let runs = self.drawing.draw(verts, images, pages, (bg, 255));
        let shown = match &mut self.flip {
            Some(flip) if runs.is_empty() && flip.before.is_some() => true,
            Some(flip) => match flip.show(&self.drawing, runs) {
                Ok(()) => {
                    self.lost.frame(false);
                    true
                }
                Err(error) => {
                    // the desktop's graphics were restarted: a new device,
                    // and the caller asks for the frame again (`take_lost`)
                    eprintln!("bayan: the window's surface was lost: {error}");
                    self.lost.frame(true);
                    self.reopen();
                    false
                }
            },
            None => self.show_gdi(runs),
        };
        if !shown {
            self.drawing.invalidate();
        } else if matches!(self.card, Card::Wanted) {
            self.step_card();
        }
        let now = Instant::now();
        let dear = self.demand.frame(now, now - started);
        if dear && !self.asked {
            self.asked = true;
            self.wants = true;
        }
        shown
    }

    fn show_gdi(&self, runs: Vec<(u32, u32)>) -> bool {
        use windows_sys::Win32::Graphics::Gdi::{
            GetDC, ReleaseDC, SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
            DIB_RGB_COLORS,
        };
        // SAFETY: `hwnd` is the app's own window, alive as long as the app
        // that holds this value. A null DC is checked.
        let dc = unsafe { GetDC(self.hwnd) };
        if dc.is_null() {
            return false;
        }
        let width = self.drawing.size.0;
        let mut shown = true;
        for (top, rows) in runs {
            let pixels = self.drawing.rows(top, rows);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(rows as i32), // top row first
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: `pixels` holds exactly `rows` rows of `width` 32-bit
            // pixels, which is what `info` describes, and outlives the call.
            shown &= unsafe {
                SetDIBitsToDevice(
                    dc,
                    0,
                    top as i32,
                    width,
                    rows,
                    0,
                    0,
                    0,
                    rows,
                    pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                )
            } != 0;
        }
        // SAFETY: `dc` came from GetDC on the same window just above.
        unsafe { ReleaseDC(self.hwnd, dc) };
        shown
    }
}

/// Hide a window from the screen while Windows treats it as shown, so its
/// first picture can be drawn before anyone sees an empty one.
#[cfg(windows)]
pub fn cloak(hwnd: windows_sys::Win32::Foundation::HWND, on: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
    let on = i32::from(on);
    // SAFETY: a live window handle, and the attribute is a BOOL of this size.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK as u32,
            (&on as *const i32).cast(),
            std::mem::size_of_val(&on) as u32,
        );
    }
}

/// What the window's frames go through.
pub enum Screen {
    #[cfg(windows)]
    Software(Box<Software>),
    Gpu(Box<Gpu>),
}

impl Screen {
    /// Drawn by the processor straight to the window.
    pub fn is_software(&self) -> bool {
        !matches!(self, Self::Gpu(_))
    }

    /// `true` once, when the frames have become too much for the processor.
    pub fn take_gpu_request(&mut self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Software(software) => std::mem::take(&mut software.wants),
            Self::Gpu(_) => false,
        }
    }

    /// `true` once, when the last frame was lost and can be drawn again.
    pub fn take_lost(&mut self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Software(software) => std::mem::take(&mut software.lost.again),
            Self::Gpu(_) => false,
        }
    }

    /// The GPU was taken away: see [`Gpu::is_lost`].
    pub fn is_dead(&self) -> bool {
        matches!(self, Self::Gpu(gpu) if gpu.is_lost())
    }

    /// How long the last `render` waited for a buffer to draw into.
    pub fn waited(&self) -> Duration {
        match self {
            #[cfg(windows)]
            Self::Software(_) => Default::default(),
            Self::Gpu(gpu) => gpu.waited,
        }
    }

    pub fn forget_wait(&mut self) {
        match self {
            #[cfg(windows)]
            Self::Software(_) => {}
            Self::Gpu(gpu) => gpu.waited = Default::default(),
        }
    }

    pub fn redraw_whole(&mut self) {
        match self {
            #[cfg(windows)]
            Self::Software(software) => {
                software.atlas_seen = None;
                software.drawing.invalidate();
            }
            Self::Gpu(gpu) => gpu.redraw_whole(),
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        match self {
            #[cfg(windows)]
            Self::Software(software) => software.resize(width, height),
            Self::Gpu(gpu) => gpu.resize(width, height),
        }
    }

    pub fn upload_atlas(&mut self, atlas: &mut Atlas) -> bool {
        match self {
            // Painted straight from the pages. They stay marked, because the
            // GPU that takes over has seen none of them.
            #[cfg(windows)]
            Self::Software(software) => {
                software.atlas_seen.replace(atlas.changes) != Some(atlas.changes)
            }
            Self::Gpu(gpu) => gpu.upload_atlas(atlas),
        }
    }

    pub fn render(
        &mut self,
        verts: &[Vertex],
        images: &[ImageQuad<'_>],
        pages: &[Vec<u8>],
        bg: (u8, u8, u8),
        content_alpha: u8,
    ) -> bool {
        match self {
            #[cfg(windows)]
            Self::Software(software) => software.render(verts, images, pages, bg),
            Self::Gpu(gpu) => gpu.render(verts, images, pages, bg, content_alpha),
        }
    }
}

/// The rows of a client area `height` high that its window really shows.
/// winit puts the client area of an undecorated window one pixel lower than
/// the window itself, for the shadow. A buffer as tall as the client area is
/// then a row too tall, and Windows resamples it to fit, which blurs the text.
pub fn shown_rows(window: &winit::window::Window, height: u32) -> u32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{POINT, RECT};
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(RawWindowHandle::Win32(h)) = window.window_handle().map(|h| h.as_raw()) {
            let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
            let mut top = POINT { x: 0, y: 0 };
            let mut frame = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: the window is alive while it is borrowed, and both
            // calls only write to the locals above.
            let known = unsafe {
                ClientToScreen(hwnd, &mut top) != 0 && GetWindowRect(hwnd, &mut frame) != 0
            };
            if known {
                return rows_above(frame.bottom - top.y, height);
            }
        }
    }
    let _ = window;
    height
}

/// `room` is what lies between the client area's top and the window's bottom.
/// Only a hidden edge is cut off: a window caught between two sizes is not.
fn rows_above(room: i32, height: u32) -> u32 {
    let hidden = i64::from(height) - i64::from(room);
    if (1..=2).contains(&hidden) && height > 2 {
        height - hidden as u32
    } else {
        height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_row_under_the_window_edge_is_cut() {
        assert_eq!(rows_above(1149, 1150), 1149, "a normal window");
        assert_eq!(rows_above(2100, 2100), 2100);
        assert_eq!(rows_above(2110, 2100), 2100, "maximized");
        assert_eq!(rows_above(700, 1150), 1150, "caught in a resize");
        assert_eq!(rows_above(0, 1), 1, "never an empty buffer");
    }

    fn fed(costs_ms: &[u64], every_ms: u64) -> bool {
        let start = Instant::now();
        let mut demand = Demand::default();
        costs_ms.iter().enumerate().any(|(i, &ms)| {
            let at = start + Duration::from_millis(i as u64 * every_ms);
            demand.frame(at, Duration::from_millis(ms))
        })
    }

    #[test]
    fn steady_dear_frames_ask_for_the_gpu() {
        assert!(fed(&[12; 12], 16));
        assert!(!fed(&[12; 11], 16), "a short burst is over before it helps");
    }

    #[test]
    fn a_copy_sends_only_what_changed_and_a_flip_the_frame_before_too() {
        let (before, new) = ([(0, 16)], [(64, 16)]);
        assert_eq!(Route::Copy.rows(Some(&before), &new, 100), [(64, 16)]);
        assert_eq!(
            Route::Flip.rows(Some(&before), &new, 100),
            [(0, 16), (64, 16)]
        );
        for route in [Route::Copy, Route::Flip] {
            assert_eq!(route.rows(None, &new, 100), [(0, 100)], "{route:?}");
        }
    }

    /// A new chain has two empty buffers. The second is filled by the second
    /// frame, whatever little that one changed.
    #[test]
    fn the_frame_after_the_first_fills_the_other_buffer() {
        let height = 100;
        assert_eq!(Route::Flip.rows(None, &[], height), [(0, height)]);
        let before = sent(None, Vec::new(), height);
        let second = Route::Flip.rows(Some(&before), &[(64, 16)], height);
        assert_eq!(second, [(0, height)]);
        let before = sent(Some(&before), vec![(64, 16)], height);
        assert_eq!(before, [(64, 16)]);
    }

    #[test]
    fn a_lost_frame_is_drawn_again_once() {
        let mut lost = Lost::default();
        lost.frame(true);
        assert!(std::mem::take(&mut lost.again));
        lost.frame(true);
        assert!(!lost.again, "the new surface failed too");
        lost.frame(false);
        lost.frame(true);
        assert!(lost.again);
    }

    #[test]
    fn rows_of_two_frames_are_sent_once() {
        assert_eq!(together(&[(0, 100)], &[(0, 100)]), [(0, 100)]);
        assert_eq!(
            together(&[(0, 16), (64, 16)], &[(16, 16), (60, 8)]),
            [(0, 32), (60, 20)]
        );
        assert_eq!(together(&[], &[(5, 1)]), [(5, 1)]);
        assert_eq!(together(&[(0, 90)], &[(10, 5)]), [(0, 90)]);
    }

    #[test]
    fn cheap_or_rare_frames_never_do() {
        assert!(!fed(&[2; 500], 7));
        assert!(!fed(&[40; 50], 500), "one big repaint now and then");
    }
}
