//! The pointer over a pane: which cell, who owns the click, and mouse reports to the program.

use crate::*;

impl App {
    /// Claude mode: auto = a full-screen TUI is active AND the command that
    /// started it is Claude itself (vim/less emit logical Arabic — never
    /// reverse those). Ctrl+F2 overrides manually.
    ///
    /// Explicit BDSM (`CSI 8 l`), when `bidi.honor_bdsm` is set, wins over
    /// both: the application already ordered the text, so this pane does
    /// not reorder.
    pub(crate) fn claude_active(&self) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let Some(pane) = tab.panes.get(tab.focused) else {
            return false;
        };
        self.pane_claude(pane)
    }

    /// Claude restoration for one pane. Term lock, then meta, never both:
    /// the same order as every other pane read. Input paths call this
    /// between frames, so it reads live state; the redraw's reader path
    /// runs the same policy over the frame photograph.
    pub(crate) fn pane_claude(&self, pane: &Pane) -> bool {
        let f = pane.session.claude_facts();
        self.claude_from_facts(
            &f.bidi,
            f.running,
            f.claude,
            f.bidi_reorder,
            f.tracked_alt,
            f.term_alt,
        )
    }

    /// The Claude-restoration policy over one pane's facts — one
    /// implementation for the live query and the frame photograph alike.
    pub(crate) fn claude_from_facts(
        &self,
        bidi_state: &bidi_ctl::BidiState,
        running: bool,
        claude: bool,
        pane_mode: Option<bidi_ctl::BidiReorder>,
        tracked_alt: bool,
        term_alt: bool,
    ) -> bool {
        // Idle explicit mode (a command that forgot to reset) must not
        // suppress restoration at the prompt. A live explicit mode still does.
        // The pane's BiDi mode (off / alt screen) is the same kind of gate.
        // `alt_off` also counts ?47 and ?1047, which do not set the term bit.
        let mode = pane_mode.unwrap_or_else(|| self.config.bidi_mode());
        let alt = mode.effective_alt(term_alt, tracked_alt);
        let (reorder, _) = bidi_state.presentation(mode, self.config.honor_bdsm(), running, alt);
        if !reorder {
            return false;
        }
        if !self.auto_follow {
            return self.claude_manual;
        }
        claude
    }

    /// Pixel offset of one pane. Zero on the alt screen and when smooth
    /// scroll is off, so those paths stay on `cell_at`'s rows.
    pub(crate) fn pane_offset_px(&self, pane_id: u64, cell_h: f32) -> i32 {
        if !self.config.smooth_scroll_on() || self.mode_of(pane_id).contains(TermMode::ALT_SCREEN) {
            return 0;
        }
        let sub = self.smooth.get(&pane_id).map(|s| s.subline).unwrap_or(0.0);
        scroll::offset_px(sub, cell_h)
    }

    /// Viewport row under a pane-local y, including `-1` for the history
    /// line a smooth scroll has pulled into the pane.
    pub(crate) fn signed_row(&self, pane_id: u64, local_y: f64, cell_h: f64, rows: usize) -> i32 {
        scroll::locate_row(
            local_y,
            cell_h,
            self.pane_offset_px(pane_id, cell_h as f32) as f64,
            rows,
        )
    }

    /// Pixel position -> (pane index, viewport row, col, cell side).
    /// None inside the tab bar, the padding, or a divider gap.
    pub(crate) fn pane_cell_at(
        &self,
        pos: PhysicalPosition<f64>,
    ) -> Option<(usize, i32, usize, Side)> {
        let r = self.renderer.as_ref()?;
        let rects = self.pane_rects();
        let hit = mouse::cell_at(pos.x, pos.y, &rects, r.cell_w as f64, r.cell_h as f64)?;
        let rect = rects.get(hit.pane).copied()?;
        let rows = ((rect.3 as f64 / r.cell_h as f64).floor() as usize).max(1);
        let pane_id = self.tabs.get(self.active)?.panes.get(hit.pane)?.id;
        let row = self.signed_row(pane_id, pos.y - rect.1 as f64, r.cell_h as f64, rows);
        let geom_row = if row < 0 {
            scroll::PEEK_ROW
        } else {
            row as usize
        };
        if let Some((source_row, col, side)) = r.flow_hit(rect, geom_row, pos.x) {
            return Some((hit.pane, source_row as i32, col, side));
        }
        if let Some((col, side)) = r.shaped_selection_hit(rect, geom_row, pos.x) {
            return Some((hit.pane, row, col, side));
        }
        let side = if hit.left { Side::Left } else { Side::Right };
        Some((hit.pane, row, hit.col, side))
    }

    pub(crate) fn mode_of(&self, id: u64) -> TermMode {
        let Some((ti, pi)) = self.find_pane(id) else {
            return TermMode::empty();
        };
        self.tabs[ti].panes[pi].session.mode_flags()
    }

    pub(crate) fn write_pane(&mut self, id: u64, bytes: &[u8]) {
        let Some((ti, pi)) = self.find_pane(id) else {
            return;
        };
        self.tabs[ti].panes[pi].session.write(bytes);
    }

    pub(crate) fn mods_now(&self) -> mouse::Mods {
        mouse::Mods {
            shift: self.modifiers.shift_key(),
            alt: self.modifiers.alt_key(),
            ctrl: self.modifiers.control_key(),
        }
    }

    pub(crate) fn emit_mouse(&mut self, outs: impl IntoIterator<Item = mouse::Out>) {
        for out in outs {
            self.write_pane(out.pane, &out.bytes);
        }
    }

    /// `Window::has_focus`, not the `focused` flag. That flag tracks
    /// Focused events and, on the security branch, starts false — CSI I
    /// at startup has to follow the window itself.
    pub(crate) fn window_focused(&self) -> bool {
        self.window.as_ref().is_some_and(|w| w.has_focus())
    }

    pub(crate) fn focus_reporting(&self, id: u64) -> bool {
        self.mode_of(id).contains(TermMode::FOCUS_IN_OUT)
    }

    /// CSI I / CSI O when the focused pane, or the window, changes. A
    /// program that just enabled 1004 hears the current state on the next
    /// wakeup — xterm sends it as the mode turns on, and the chunk that
    /// carried the mode is what wakes us.
    ///
    /// `focused` is the `Focused` event when one just arrived. Other
    /// callers pass `None`, and the window's `has_focus` answers, so a
    /// window that is already focused at startup still sends CSI I.
    /// The event is not checked again against the window: `has_focus`
    /// can stay true for a moment after `Focused(false)` and would
    /// swallow CSI O.
    pub(crate) fn sync_focus(&mut self, focused: Option<bool>) {
        let window_focused = focused.unwrap_or_else(|| self.window_focused());
        let focused_pane = if window_focused {
            self.tabs
                .get(self.active)
                .and_then(|t| t.panes.get(t.focused).map(|p| p.id))
        } else {
            None
        };
        let old = self.mouse.focus_sent();
        let old_reports = old.is_some_and(|id| self.focus_reporting(id));
        let new_reports = focused_pane.is_some_and(|id| self.focus_reporting(id));
        let outs = self
            .mouse
            .apply_focus(window_focused, focused_pane, new_reports, old_reports);
        self.emit_mouse(outs);
    }

    /// Release a reported button if the program is still tracking, then
    /// drop the grab and the local selection drag. Focus loss, a tab
    /// switch, a new tab, and a pane close all go through here —
    /// otherwise the button stays down in vim after Alt+Tab.
    pub(crate) fn abandon_mouse(&mut self) {
        let proto = self
            .mouse
            .grabbed_pane()
            .map(|id| mouse::Proto::from_mode(self.mode_of(id)))
            .unwrap_or_default();
        let mods = self.mods_now();
        let outs = self.mouse.abandon(proto, mods);
        self.emit_mouse(outs);
        self.clear_link_hover();
        self.cancel_tab_drag();
        self.cancel_pane_swap();
        self.side.dragging = false;
    }

    pub(crate) fn focus_pane_at(&mut self, pi: usize) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if pi < t.panes.len() && t.focused != pi {
            t.focused = pi;
            self.request_redraw();
            // #24: the title follows the focused pane (command/shell modes
            // especially; Dir refreshes to its folder).
            self.refresh_tab_title(self.active);
        }
    }

    /// Same mapping, but clamped into `pane_id`'s rect so a drag that
    /// leaves the pane still reports a cell of that pane.
    pub(crate) fn cell_in_pane_clamped(
        &mut self,
        pane_id: u64,
        pos: PhysicalPosition<f64>,
    ) -> Option<(i32, usize)> {
        let (ti, pi) = self.find_pane(pane_id)?;
        if ti != self.active {
            return None;
        }
        let rects = self.pane_rects();
        let rect = *rects.get(pi)?;
        let (x, y, w, h) = rect;
        if w <= 0 || h <= 0 {
            return None;
        }
        let (cw, ch) = {
            let r = self.renderer.as_ref()?;
            (r.cell_w as f64, r.cell_h as f64)
        };
        let cx = pos.x.clamp(x as f64, (x + w - 1) as f64);
        let cy = pos.y.clamp(y as f64, (y + h - 1) as f64);
        let hit = mouse::cell_at(cx, cy, &[rect], cw, ch)?;
        // cell_at's pane index is 0 for the one-rect slice; the real index
        // is `pi`, which finish_locate uses to read the grid.
        let hit = mouse::CellHit { pane: pi, ..hit };
        let rows = ((h as f64 / ch).floor() as usize).max(1);
        let row = self.signed_row(pane_id, cy - y as f64, ch, rows);
        let (_, row, col) = self.finish_locate(hit, row, PhysicalPosition::new(cx, cy), &rects)?;
        Some((row, col))
    }

    /// A confirm card is up: the paste/drop/plugin card or the link card.
    pub(crate) fn card_open(&self) -> bool {
        self.pending_paste.is_some() || self.blocked_link.is_some() || self.ask_visible()
    }

    pub(crate) fn overlay_blocks_mouse(&self) -> bool {
        self.shortcuts.is_some()
            || self.settings.is_some()
            || self.cockpit
            || self.diff.is_some()
            || self.palette.is_some()
            || self.posh.is_some()
            || self.pending_close.is_some()
            // PendingPaste is the confirm card. The refused-link card is the
            // same kind of overlay: a Ctrl+click under either must not open.
            || self.pending_paste.is_some()
            || self.blocked_link.is_some()
            || self.asks.card().is_some()
            || self.hints.is_some()
    }

    /// See [`tooltip::covered`].
    pub(crate) fn tip_covered(&self) -> bool {
        tooltip::covered(
            self.overlay_blocks_mouse(),
            self.settings.is_some(),
            self.settings_menu.is_some(),
        )
    }

    /// Who owns this left click. The cell is the one [`Self::locate`]
    /// already mapped through `column_for_click`, which is the same cell
    /// [`mouse::Route::press`] would report. An overlay short-circuits
    /// before that: the link under a card is not opened.
    pub(crate) fn left_click_owner(&mut self) -> link::ClickOwner {
        let shift = self.modifiers.shift_key();
        let ctrl = self.modifiers.control_key();
        if self.overlay_blocks_mouse() {
            return link::click_owner(true, false, shift, ctrl, false);
        }
        let Some((_, id, row, col)) = self.locate(self.cursor_pos) else {
            return link::click_owner(false, false, shift, ctrl, false);
        };
        let tracking = mouse::Proto::from_mode(self.mode_of(id)).tracking();
        let on_link = self.links_on(id, row).iter().any(|s| s.contains(col));
        link::click_owner(false, tracking, shift, ctrl, on_link)
    }

    /// Who owns this right click, and the pane under the pointer, before
    /// `right_click` in config.json puts the menu in (`right_press`). `None`
    /// off the panes: the tab bar and the padding neither copy nor paste.
    pub(crate) fn right_click_owner(&mut self) -> Option<(usize, mouse::RightClick)> {
        let overlay = self.overlay_blocks_mouse();
        let (pane, id, _, _) = self.locate(self.cursor_pos)?;
        let tracking = mouse::Proto::from_mode(self.mode_of(id)).tracking();
        let shift = self.modifiers.shift_key();
        let sel = self.has_selection();
        let cos = self.config.copy_on_select_on();
        Some((pane, mouse::right_click(overlay, tracking, shift, sel, cos)))
    }

    /// Press in a tracking mode, and not Shift (Shift keeps the gesture
    /// for local selection). Focus moves first so the program sees CSI I
    /// before the click.
    pub(crate) fn try_report_press(&mut self, button: mouse::Btn) -> bool {
        if self.overlay_blocks_mouse() {
            return false;
        }
        let Some((pane, id, row, col)) = self.locate(self.cursor_pos) else {
            return false;
        };
        let Some(row) = scroll::screen_row(row) else {
            return false;
        };
        let proto = mouse::Proto::from_mode(self.mode_of(id));
        let cell = mouse::Cell { pane: id, row, col };
        let Some(bytes) = self.mouse.press(cell, button, proto, self.mods_now()) else {
            return false;
        };
        self.focus_pane_at(pane);
        self.sync_focus(None);
        if let Some(out) = bytes {
            self.write_pane(out.pane, &out.bytes);
        }
        if let Some((ti, pi)) = self.find_pane(id) {
            self.tabs[ti].panes[pi].session.clear_selection();
        }
        true
    }

    /// Release of a button we reported. True when the gesture was ours, so
    /// the selection path must not also copy. Tracking that turned off
    /// still consumes the button and writes nothing.
    pub(crate) fn release_mouse_report(&mut self, button: mouse::Btn) -> bool {
        let Some(pane_id) = self.mouse.grabbed_pane() else {
            return false;
        };
        let proto = mouse::Proto::from_mode(self.mode_of(pane_id));
        let cell = self
            .cell_in_pane_clamped(pane_id, self.cursor_pos)
            .and_then(|(row, col)| {
                scroll::screen_row(row).map(|row| mouse::Cell {
                    pane: pane_id,
                    row,
                    col,
                })
            });
        match self.mouse.release(button, cell, proto, self.mods_now()) {
            mouse::Take::Ignore => false,
            mouse::Take::Consumed(bytes) => {
                if let Some(out) = bytes {
                    self.write_pane(out.pane, &out.bytes);
                }
                true
            }
        }
    }

    pub(crate) fn report_drag(&mut self, pos: PhysicalPosition<f64>) {
        if self.overlay_blocks_mouse() {
            return;
        }
        let Some(pane_id) = self.mouse.grabbed_pane() else {
            return;
        };
        let proto = mouse::Proto::from_mode(self.mode_of(pane_id));
        let Some((row, col)) = self.cell_in_pane_clamped(pane_id, pos) else {
            return;
        };
        let Some(row) = scroll::screen_row(row) else {
            return;
        };
        let cell = mouse::Cell {
            pane: pane_id,
            row,
            col,
        };
        if let Some(out) = self.mouse.drag(cell, proto, self.mods_now()) {
            self.write_pane(out.pane, &out.bytes);
        }
    }

    pub(crate) fn report_motion_at(&mut self, id: u64, row: usize, col: usize) {
        if self.overlay_blocks_mouse() || self.modifiers.shift_key() {
            return;
        }
        let proto = mouse::Proto::from_mode(self.mode_of(id));
        let cell = mouse::Cell { pane: id, row, col };
        if let Some(out) = self.mouse.motion(cell, proto, self.mods_now()) {
            self.write_pane(out.pane, &out.bytes);
        }
    }

    pub(crate) fn wheel_view(&self, id: u64) -> mouse::View {
        let mode = self.mode_of(id);
        mouse::View {
            id,
            proto: mouse::Proto::from_mode(mode),
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            alt_scroll: self.config.alt_screen_scroll_on(),
        }
    }
}
