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
    demand: Demand,
    /// The GPU was asked for, or is known to be no help.
    asked: bool,
    /// The request itself, until [`Screen::take_gpu_request`] collects it.
    wants: bool,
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

/// EXPERIMENT: `BAYAN_PRESENT` = any of `hw`, `blt`, `tear`, joined by `-`.
#[cfg(windows)]
#[derive(Clone, Copy)]
struct Trial {
    hw: bool,
    blt: bool,
    tear: bool,
    lean: bool,
    fl9: bool,
    crop: bool,
    trim: bool,
    gdi: bool,
    flush: bool,
}

#[cfg(windows)]
fn trial() -> Trial {
    static T: std::sync::OnceLock<Trial> = std::sync::OnceLock::new();
    *T.get_or_init(|| {
        let v = crate::dev_hook("BAYAN_PRESENT")
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_default();
        Trial {
            hw: v.contains("hw"),
            blt: v.contains("blt"),
            tear: v.contains("tear"),
            lean: v.contains("lean"),
            fl9: v.contains("fl9"),
            crop: v.contains("crop"),
            trim: v.contains("trim"),
            gdi: v.contains("gdi"),
            flush: v.contains("flush"),
        }
    })
}

/// A swapchain on WARP. Nothing is rendered by the device: it only carries
/// finished pixels to the desktop.
#[cfg(windows)]
struct Flip {
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    chain: windows::Win32::Graphics::Dxgi::IDXGISwapChain1,
    size: (u32, u32),
    /// Rows of the frame before, which the other of the two buffers lacks.
    /// `None`: that buffer has never been filled.
    before: Option<Vec<(u32, u32)>>,
    shown: u32,
}

#[cfg(windows)]
impl Flip {
    const BUFFERS: u32 = 2;

    fn open(
        hwnd: windows_sys::Win32::Foundation::HWND,
        size: (u32, u32),
    ) -> windows::core::Result<Self> {
        use windows::core::Interface;
        use windows::Win32::Foundation::{E_FAIL, HMODULE, HWND};
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_SDK_VERSION,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
        };
        use windows::Win32::Graphics::Dxgi::{
            IDXGIDevice, IDXGIFactory2, DXGI_MWA_NO_ALT_ENTER, DXGI_MWA_NO_WINDOW_CHANGES,
            DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            DXGI_USAGE_RENDER_TARGET_OUTPUT,
        };
        let (mut device, mut context) = (None, None);
        let trial = trial();
        if trial.gdi {
            return Err(E_FAIL.into());
        }
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1 - u32::from(trial.crop),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: if trial.blt { 1 } else { Self::BUFFERS },
            // Sequential, because a buffer has to keep its rows: only the ones
            // that changed are sent.
            SwapEffect: if trial.blt {
                windows::Win32::Graphics::Dxgi::DXGI_SWAP_EFFECT_SEQUENTIAL
            } else {
                DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL
            },
            Flags: if trial.tear { 2048 } else { 0 },
            ..Default::default()
        };
        // SAFETY: every pointer is to a local that outlives the call. The
        // device is made and used on the window's thread alone, which is what
        // SINGLETHREADED promises. `hwnd` is the app's own live window.
        unsafe {
            D3D11CreateDevice(
                None,
                if trial.hw {
                    windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE
                } else {
                    D3D_DRIVER_TYPE_WARP
                },
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT
                    | D3D11_CREATE_DEVICE_SINGLETHREADED
                    | windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_FLAG(
                        if trial.lean { 8 } else { 0 },
                    ),
                trial
                    .fl9
                    .then_some(&[windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_9_3][..]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let (Some(device), Some(context)) = (device, context) else {
                return Err(E_FAIL.into());
            };
            let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let hwnd = HWND(hwnd);
            let chain = factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)?;
            // Alt+Enter is a key for the program, not DXGI's fullscreen switch.
            factory
                .MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES)?;
            Ok(Self {
                context,
                chain,
                size,
                before: None,
                shown: 0,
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
                size.1 - u32::from(trial().crop),
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(if trial().tear { 2048 } else { 0 }),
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
        let stale = match self.before.replace(runs) {
            Some(before) => before,
            None => vec![(0, height)],
        };
        let new = self.before.as_deref().unwrap_or_default();
        let runs = together(&stale, new);
        // SAFETY: `rows` is `rows` rows of `width` 32-bit pixels, the box is
        // inside the buffer, which has `drawing`'s size, and the copy is made
        // before the call returns.
        unsafe {
            let buffer: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            for (top, rows) in runs {
                let rows = rows.min(height - u32::from(trial().crop) - top);
                if rows == 0 {
                    continue;
                }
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
            self.chain
                .Present(0, DXGI_PRESENT(if trial().tear { 512 } else { 0 }))
                .ok()?;
            self.shown += 1;
            if trial().trim && self.shown == 8 {
                use windows::core::Interface;
                self.context.ClearState();
                self.context.Flush();
                self.context
                    .GetDevice()?
                    .cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice3>()?
                    .Trim();
            }
            Ok(())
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
    pub fn new(hwnd: windows_sys::Win32::Foundation::HWND, width: u32, height: u32) -> Self {
        let size = (width.max(1), height.max(1));
        Self {
            hwnd,
            drawing: Drawing::new(size.0, size.1, true),
            flip: Self::open_flip(hwnd, size),
            demand: Demand::default(),
            asked: false,
            wants: false,
        }
    }

    fn open_flip(hwnd: windows_sys::Win32::Foundation::HWND, size: (u32, u32)) -> Option<Flip> {
        Flip::open(hwnd, size)
            .map_err(|error| eprintln!("bayan: drawing through GDI: {error}"))
            .ok()
    }

    /// Give the window up, so the GPU can take it.
    pub fn release(&mut self) {
        self.flip = None;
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
                self.release();
                self.flip = Self::open_flip(self.hwnd, size);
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
        let started = Instant::now();
        let runs = self.drawing.draw(verts, images, pages, (bg, 255));
        let shown = match &mut self.flip {
            Some(_) if runs.is_empty() => true,
            Some(flip) => match flip.show(&self.drawing, runs) {
                Ok(()) => true,
                Err(error) => {
                    // the desktop's graphics were restarted: a new device,
                    // and the caller asks for the frame again
                    eprintln!("bayan: the window's surface was lost: {error}");
                    self.release();
                    self.flip = Self::open_flip(self.hwnd, self.drawing.size);
                    false
                }
            },
            None => self.show_gdi(runs),
        };
        if !shown {
            self.drawing.invalidate();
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
        if trial().flush {
            // SAFETY: takes nothing and only drains this thread's batch.
            unsafe { windows_sys::Win32::Graphics::Gdi::GdiFlush() };
        }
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
    Software(Software),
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
            Self::Software(software) => software.drawing.invalidate(),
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
            Self::Software(_) => atlas.uploads(false).next().is_some(),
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

#[cfg(test)]
mod tests {
    use super::*;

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
