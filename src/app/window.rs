//! The window: showing it, hiding it, its frame, its icon, and what closing it does.

use crate::*;

impl App {
    /// Ask winit for one frame.
    ///
    /// Every paint goes through here (heal retries included). A window that
    /// is occluded, minimized, or hidden does not get `Window::request_redraw`
    /// and does not enter `redraw`. The grid, the bell, and the title are
    /// already updated by the caller. Showing the window again is what
    /// asks for the frame: `set_occluded(false)`, a non-zero resize, and
    /// `reveal_window` each call this once they are showing.
    pub(crate) fn request_redraw(&self) {
        if !matches!(gate_paint(self.shown(), true), PaintGate::Redraw) {
            return;
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// The window is on screen. Before the first present the real window is
    /// still hidden on purpose, and this stays true so that frame can land.
    /// After it, a 0×0 size, the iconic bit, or `is_visible() == false`
    /// latches minimized or hidden. Those latches are cleared by the
    /// restore path, not here — a minimize that has not reached
    /// `IsIconic` yet must not be undone by a stale query.
    pub(crate) fn shown(&self) -> bool {
        if self.occluded.get() {
            return false;
        }
        self.observe_window();
        window_paints(false, self.minimized.get(), self.hidden.get())
    }

    pub(crate) fn observe_window(&self) {
        if !self.first_frame {
            return;
        }
        let Some(w) = &self.window else {
            return;
        };
        let size = w.inner_size();
        let empty = size.width == 0 || size.height == 0;
        if minimized_now(empty, w.is_minimized()) {
            self.minimized.set(true);
        }
        if w.is_visible() == Some(false) {
            self.hidden.set(true);
        }
    }

    /// The OS reports a restored window (real size, not iconic) after we
    /// had latched minimized. One paint, and only when nothing else is
    /// still hiding the window.
    pub(crate) fn release_minimized_if_restored(&self) {
        if !self.first_frame || !self.minimized.get() {
            return;
        }
        let Some(w) = &self.window else {
            return;
        };
        let size = w.inner_size();
        let empty = size.width == 0 || size.height == 0;
        if !minimized_cleared(empty, w.is_minimized()) {
            return;
        }
        // The flag was set, so the window was not showing. Clearing it
        // paints only when occlusion and quake-hide are clear too.
        self.minimized.set(false);
        if window_paints(self.occluded.get(), false, self.hidden.get()) {
            self.request_redraw();
        }
    }

    /// Quake summon and the toast click: the window is being put on screen.
    pub(crate) fn reveal_window(&mut self) {
        self.set_kept(false);
        self.hidden.set(false);
        self.minimized.set(false);
        self.occluded.set(false);
        if let Some(w) = &self.window {
            w.set_visible(true);
            w.set_minimized(false);
            w.focus_window();
        }
        self.apply_opacity();
        self.request_redraw();
    }

    pub(crate) fn set_occluded(&self, occluded: bool) {
        let was_shown = self.flags_shown();
        self.occluded.set(occluded);
        if became_shown(was_shown, self.flags_shown()) {
            self.request_redraw();
        }
    }

    pub(crate) fn flags_shown(&self) -> bool {
        window_paints(self.occluded.get(), self.minimized.get(), self.hidden.get())
    }

    /// A pane of the tab that is on screen. Background tabs are not.
    pub(crate) fn pane_on_active_tab(&self, id: u64) -> bool {
        self.find_pane(id).is_some_and(|(ti, _)| ti == self.active)
    }

    /// Re-read High Contrast and the text-size slider. A real change
    /// rebuilds the renderer so chrome colors and font metrics update
    /// without a restart. An unrelated `WM_SETTINGCHANGE` (a wallpaper,
    /// a policy) that leaves both values alone does not rebuild.
    pub(crate) fn reload_a11y(&mut self) {
        let next = a11y::read_snapshot();
        if next == self.a11y {
            return;
        }
        self.a11y = next;
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// The GPU takes the window over from the processor (`screen`). If it does
    /// not open, or would only be the processor again, nothing changes.
    pub(crate) fn raise_gpu(&mut self) {
        use std::sync::mpsc::TryRecvError;
        if !self.gpu.as_ref().is_some_and(screen::Screen::is_software) {
            return;
        }
        let Some(window) = self.window.clone() else {
            return;
        };
        let warm = match self.warm_gpu.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(warm)) => warm,
            Some(Err(TryRecvError::Disconnected)) => None,
            Some(Err(TryRecvError::Empty)) | None => return,
        };
        self.warm_gpu = None;
        let px = window.inner_size();
        #[cfg(windows)]
        if let Some(screen::Screen::Software(software)) = self.gpu.as_mut() {
            software.release();
        }
        match gpu::Gpu::new(window, px.width, px.height, false, warm) {
            Ok(gpu) if !gpu.by_processor() => {
                crate::prof::mark("gpu took over");
                self.gpu = Some(screen::Screen::Gpu(Box::new(gpu)));
            }
            refused => {
                match refused {
                    // its surface goes first: a window has room for one
                    Ok(gpu) => drop(gpu),
                    Err(error) => {
                        eprintln!("bayan: no graphics adapter, drawing without one: {error}")
                    }
                }
                #[cfg(windows)]
                if let Some(screen::Screen::Software(software)) = self.gpu.as_mut() {
                    software.resume();
                }
            }
        }
        self.last_frame_size = None;
        if self.shown() {
            self.redraw();
        }
    }

    /// The driver took the GPU away. An opaque window goes back to the
    /// processor, which asks for a GPU again when frames get dear; one that
    /// needs a GPU opens another.
    pub(crate) fn replace_lost_gpu(&mut self) {
        // its surface goes first: a window has room for one
        self.gpu = None;
        self.last_frame_size = None;
        let Some(window) = self.window.clone() else {
            return;
        };
        let px = window.inner_size();
        let transparent = self.composition_transparent;
        if transparent || cfg!(not(windows)) || self.config.renderer.as_deref() == Some("gpu") {
            match gpu::Gpu::new(window, px.width, px.height, transparent, None) {
                Ok(gpu) => self.gpu = Some(screen::Screen::Gpu(Box::new(gpu))),
                Err(error) => eprintln!("bayan: the graphics adapter did not come back: {error}"),
            }
        }
        #[cfg(windows)]
        if self.gpu.is_none() {
            // never the fast route: it starts by copying to the window, and
            // Windows ignores that once a GPU has shown a frame there
            self.gpu = self.hwnd().map(|h| {
                screen::Screen::Software(Box::new(screen::Software::new(
                    h, px.width, px.height, None,
                )))
            });
        }
        self.request_redraw();
    }

    /// (Re)build the renderer off-thread for the current scale, config and
    /// zoom. One build runs at a time. A newer config that arrives while
    /// it runs is kept by `config_build` and started from `RendererReady`.
    pub(crate) fn rebuild_renderer(&mut self) {
        scroll::apply_font_change(&mut self.smooth);
        self.config_build.note_wanted(&self.config);
        if self.renderer_building {
            return;
        }
        let Some(w) = &self.window else { return };
        if !self.config_build.try_begin(self.font_delta) {
            return;
        }
        self.renderer_building = true;
        let proxy = self.proxy.clone();
        let scale = w.scale_factor() as f32;
        let cfg = self.config_build.snapshot().clone();
        let delta = self.font_delta;
        let snap = self.a11y;
        self.inflight_a11y = snap;
        let first = (self.renderer.is_none()).then(|| w.inner_size().width as usize);
        std::thread::spawn(move || {
            let mut r = render::Renderer::with_a11y(scale, &cfg, delta, snap);
            if let Some(width) = first {
                r.warm(width);
            }
            let _ = proxy.send_event(UserEvent::RendererReady(Box::new(r)));
        });
    }

    /// HWND_TOPMOST / HWND_NOTOPMOST from `always_on_top`. Size, position and
    /// activation are left alone (SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).
    #[cfg(windows)]
    pub(crate) fn apply_always_on_top(&self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        };
        let Some(hwnd) = self.hwnd() else { return };
        let insert_after = if self.config.always_on_top_on() {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        // SAFETY: hwnd is this window's live handle from self.hwnd(); the
        // SWP flags leave the rectangle and activation untouched, and the
        // zero x/y/cx/cy are ignored under SWP_NOMOVE | SWP_NOSIZE.
        unsafe {
            SetWindowPos(
                hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn apply_always_on_top(&self) {}

    /// Window opacity via the layered-window alpha (whole window, text
    /// included — per-pixel background alpha needs a transparent swapchain,
    /// which DX12 flip-model doesn't offer wgpu today).
    /// The window's Win32 handle (tray icon, toasts, layered alpha).
    #[cfg(windows)]
    pub(crate) fn hwnd(&self) -> Option<windows_sys::Win32::Foundation::HWND> {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let w = self.window.as_ref()?;
        let RawWindowHandle::Win32(h) = w.window_handle().ok()?.as_raw() else {
            return None;
        };
        Some(h.hwnd.get() as _)
    }

    /// Show the letter of the interface language on the window, the taskbar
    /// button and the tray icon.
    pub(crate) fn apply_icon(&self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let letter = icon::Letter::of(lang::get());
        let (small, big) = icon::sizes();
        window.set_window_icon(letter.window_icon(small));
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowExtWindows;
            window.set_taskbar_icon(letter.window_icon(big));
            if let Some(h) = self.hwnd() {
                toast::set_icon(h, letter);
            }
        }
        #[cfg(not(windows))]
        let _ = big;
    }

    /// Close the window and leave its programs running. The tabs are written
    /// now, because a sign-out may leave no time for it later.
    pub(crate) fn keep_running(&mut self) {
        self.pending_close = None;
        self.abandon_mouse();
        // a failure raises its card, which is there when the window returns
        self.save_state();
        self.set_kept(true);
        self.hidden.set(true);
        if let Some(w) = &self.window {
            w.set_visible(false);
        }
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            toast::show(
                h,
                tr("بيان", "Bayan"),
                tr(
                    "برامجك ما تزال تعمل. افتح بيان لتعود إليها.",
                    "Your programs are still running. Open Bayan to return to them.",
                ),
            );
        }
    }

    /// The mark a new launch looks for, and the tray icon's hover text.
    pub(crate) fn set_kept(&mut self, kept: bool) {
        if self.kept == kept {
            return;
        }
        self.kept = kept;
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            keep::mark(h, kept);
        }
        self.refresh_tray_tip();
    }

    pub(crate) fn refresh_tray_tip(&self) {
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            let running = if self.kept {
                self.running_names()
            } else {
                Vec::new()
            };
            toast::set_tip(h, &keep::tray_tip(&running));
        }
    }

    /// What the tray icon and Windows asked of a window that may be hidden.
    #[cfg(windows)]
    pub(crate) fn poll_keep(&mut self, el: &ActiveEventLoop) {
        use std::sync::atomic::Ordering::Relaxed;
        if keep::SESSION_END_HIT.swap(false, Relaxed) {
            self.quit(el);
            return;
        }
        if keep::TASKBAR_MADE_HIT.swap(false, Relaxed) {
            if let Some(h) = self.hwnd() {
                toast::init(h, icon::Letter::of(lang::get()));
                self.refresh_tray_tip();
            }
        }
        let menu = keep::TRAY_MENU_HIT.swap(false, Relaxed);
        let hover = keep::TRAY_HOVER_HIT.swap(false, Relaxed);
        if !self.kept {
            return;
        }
        if hover {
            self.refresh_tray_tip();
        }
        let Some(h) = self.hwnd().filter(|_| menu) else {
            return;
        };
        let picked = keep::tray_menu(
            h,
            tr("فتح بيان", "Open Bayan"),
            tr("إيقاف البرامج والخروج", "Stop programs and quit"),
            lang::rtl(),
        );
        match picked {
            Some(keep::TrayPick::Show) => self.reveal_window(),
            Some(keep::TrayPick::Stop) => self.quit(el),
            None => {}
        }
    }

    /// The close card offers to keep the programs: the window's card, when
    /// the setting is "ask", and never for an administrator window.
    pub(crate) fn card_can_keep(&self) -> bool {
        matches!(self.pending_close, Some(CloseTarget::Window))
            && !self.elevated
            && self.config.on_close() == keep::OnClose::Ask
    }

    /// Remove the tray icon, persist the session, leave. Every exit path
    /// funnels here so no ghost icon lingers in the tray.
    pub(crate) fn quit(&mut self, el: &ActiveEventLoop) {
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            toast::remove(h);
        }
        #[cfg(not(test))]
        if elevate::may_write_bayan(self.elevated) {
            save_frecency(&self.frecency);
            save_paste_history(&self.config, &self.paste_history);
        }
        // tabs + cwds greet you tomorrow. An elevated window does not write
        // session.json: that file is the next launch's command list.
        if elevate::may_write_bayan(self.elevated) && !self.save_state() {
            // The window is about to close, so its error card cannot be seen.
            // An explicit save failure must be acknowledged before exit.
            if let Some(error) = &self.blocked_link {
                #[cfg(windows)]
                show_error_dialog(self.hwnd(), &error.reason, &error.shown);
                #[cfg(not(windows))]
                {
                    let _ = error;
                }
            }
        }
        self.session_file.let_go();
        // BAYAN-014: end every shell (and, through ConPTY, its console) now,
        // not whenever the process teardown gets to it
        for t in &mut self.tabs {
            for p in &mut t.panes {
                p.session.kill();
            }
        }
        el.exit();
    }

    pub(crate) fn resolve_close(&mut self, answer: keep::Answer, el: &ActiveEventLoop) {
        match (answer, self.pending_close.take()) {
            (keep::Answer::Keep, Some(CloseTarget::Window)) => self.keep_running(),
            (keep::Answer::Stop, Some(target)) => match target {
                CloseTarget::Pane(ti, pi) => self.remove_pane(ti, pi, el),
                CloseTarget::Tab(ti) => self.remove_tab(ti, el),
                CloseTarget::Beside { keep, after } => {
                    for ti in self.tabs_beside(keep, after).into_iter().rev() {
                        self.remove_tab(ti, el);
                    }
                    self.save_state();
                }
                CloseTarget::Window => self.quit(el),
            },
            _ => {}
        }
        self.request_redraw();
    }

    #[cfg(windows)]
    pub(crate) fn apply_opacity(&mut self) {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(w) = &self.window else { return };
        let Ok(handle) = w.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        let _ = h;
        let level = self.config.opacity_level();
        if self.composition_transparent {
            // UI/UX 2a: only the terminal's sheet carries the alpha; chrome
            // and popups stay opaque (draw_frame).
            let alpha = (level * 255.0).round() as u8;
            if let Some(r) = self.renderer.as_mut() {
                r.content_alpha = alpha;
            }
            self.apply_backdrop();
            self.request_redraw();
            return;
        }
        // An opaque-created window cannot fade per-pixel: a layered fade
        // would ghost the chrome (the bug UI/UX 2a fixes). Transparency is
        // a creation-time decision, so say so once instead of fading.
        if level < 1.0 && !self.opacity_restart_noticed {
            self.opacity_restart_noticed = true;
            if let Some(h) = self.hwnd() {
                toast::show(
                    h,
                    tr("الشفافية", "Transparency"),
                    tr(
                        "تُطبَّق الشفافية بعد إعادة التشغيل",
                        "Transparency applies after restart",
                    ),
                );
            }
        }
    }

    /// UI/UX 2b: Mica behind the content on Win11; unsupported builds keep
    /// the plain per-pixel see-through (clean fallback, no blur).
    #[cfg(windows)]
    pub(crate) fn apply_backdrop(&self) {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(w) = &self.window else { return };
        let Ok(handle) = w.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
        // DWMWA_SYSTEMBACKDROP_TYPE = 38; 0 = none, 2 = mica, 3 = acrylic
        let value: u32 = if self.config.opacity_level() < 1.0 {
            2
        } else {
            0
        };
        // SAFETY: hwnd names our live top-level window for this whole call;
        // `value` is a readable u32, the size DWM expects for this attribute.
        unsafe {
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd,
                38,
                &value as *const u32 as *const core::ffi::c_void,
                4,
            );
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn apply_opacity(&mut self) {}

    pub(crate) fn apply_window_frame(&self) {
        #[cfg(windows)]
        self.set_title_bar_dark(render::resolved_colors(&self.config).title_bar_dark);
    }

    #[cfg(windows)]
    pub(crate) fn set_title_bar_dark(&self, title_bar_dark: bool) {
        let Some(hwnd) = self.hwnd() else { return };
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_ROUND,
        };
        let dark = i32::from(title_bar_dark);
        let corner = DWMWCP_ROUND;
        // Windows 10 ignores unsupported corner preferences; the native
        // resize frame and shadow remain available there.
        // SAFETY: hwnd is this window's live handle from self.hwnd(). Each
        // pvAttribute points at a local i32 that outlives the call, and
        // cbAttribute is that i32's size, the type both attributes expect.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&dark as *const i32).cast(),
                std::mem::size_of_val(&dark) as u32,
            );
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&corner as *const i32).cast(),
                std::mem::size_of_val(&corner) as u32,
            );
        }
    }

    /// F11. Borderless on the monitor the window is on; the same key
    /// returns to the rectangle it had.
    pub(crate) fn toggle_fullscreen(&mut self) {
        if let Some(w) = &self.window {
            let on = w.fullscreen().is_some();
            w.set_fullscreen((!on).then_some(winit::window::Fullscreen::Borderless(None)));
        }
        // a divider or selection drag was measured against the old size
        self.abandon_mouse();
        self.drag_divider = None;
        self.request_redraw();
    }

    /// Ctrl+Shift+N: a second Bayan process. It is the jump list's
    /// "New window" launch; an elevated window opens an elevated one.
    pub(crate) fn open_new_window(&mut self) {
        self.start_window(&new_window_args(self.elevated).map(String::from));
    }

    /// Another Bayan with these arguments.
    pub(crate) fn start_window(&mut self, args: &[String]) {
        let started = std::env::current_exe()
            .and_then(|exe| std::process::Command::new(exe).args(args).spawn());
        if let Err(error) = started {
            self.report_error(
                tr("تعذر فتح نافذة جديدة", "Could not open a new window"),
                &error.to_string(),
            );
        }
    }

    /// Note the window's current rectangle if it is in its normal state
    /// (moved or resized by the user, not maximized).
    pub(crate) fn track_geometry(&mut self) {
        let Some(w) = &self.window else { return };
        // full screen is not a rectangle to come back to either
        if w.is_maximized() || w.is_minimized().unwrap_or(false) || w.fullscreen().is_some() {
            return;
        }
        let (Ok(pos), size) = (w.outer_position(), w.inner_size()) else {
            return;
        };
        if size.width > 0 && size.height > 0 {
            self.normal_geom = Some(WindowGeom {
                x: pos.x,
                y: pos.y,
                w: size.width,
                h: size.height,
                maximized: false,
                scale: w.scale_factor() as f32,
            });
        }
    }
}
