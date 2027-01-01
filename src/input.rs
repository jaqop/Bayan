//! Pointer routing: what a mouse button, a move or a wheel notch does,
//! from the window edge inward to the cell under the pointer.
//!
//! `App::window_event` dispatches here. Each decision that can be stated
//! without the window (`press_route`, `motion_route`, `hover_cursor`,
//! `selection_type`, the wheel arithmetic) is a pure function with tests;
//! the `App` methods carry out what they decide. Chrome geometry and the
//! left-press order live in `chrome.rs`; link, program and selection
//! ownership in `link::click_owner` and `mouse::right_click`.

use std::time::Instant;

use alacritty_terminal::index::Side;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::{CursorIcon, ResizeDirection};

use crate::chrome::{self, Caption, LeftPress};
use crate::keyroute::CursorAreaEvent;
use crate::render::settings::{Control, Spot, Value};
use crate::{
    blur_forgets_held_keys, consume_guard_release, keep, keybinds, link, menu, mouse, palette_tab,
    render, scrollbar, term, App, CloseTarget, Orientation, Palette, PaletteRow, PALETTE_TABS,
};

/// The font zoom range, in points on top of the configured size.
const FONT_DELTA_MIN: f32 = -7.0;
const FONT_DELTA_MAX: f32 = render::MAX_FONT_SIZE - render::DEFAULT_FONT_SIZE;

/// The buttons a program can hear. Back, forward and the rest are not
/// reported and do nothing locally.
pub(crate) fn button_of(button: MouseButton) -> Option<mouse::Btn> {
    match button {
        MouseButton::Left => Some(mouse::Btn::Left),
        MouseButton::Middle => Some(mouse::Btn::Middle),
        MouseButton::Right => Some(mouse::Btn::Right),
        _ => None,
    }
}

/// Where a press goes before anything is hit-tested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    /// Right pastes, opens a menu, copies or reports.
    Right,
    /// Middle never touches chrome; it only reports when the program asked.
    Report(mouse::Btn),
    /// Left walks the chrome first, then the terminal.
    Left,
    Ignore,
}

pub(crate) fn press_route(button: MouseButton) -> Press {
    match button {
        MouseButton::Right => Press::Right,
        MouseButton::Left => Press::Left,
        other => button_of(other).map_or(Press::Ignore, Press::Report),
    }
}

/// What a pointer move feeds, in priority order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Motion {
    /// A divider drag follows the pointer and nothing else happens.
    Divider(usize),
    /// A local selection drag, Shift+drag included even while the program
    /// tracks the mouse — the bypass is the whole point of Shift.
    Select,
    /// 1002/1003: the program owns the drag. No local selection, and no
    /// redraw — a still frame stays still.
    ProgramDrag,
    /// No button held: link hover, cursor shape, caption hover, 1003.
    Hover,
}

pub(crate) fn motion_route(divider: Option<usize>, selecting: bool, grabbed: bool) -> Motion {
    match divider {
        Some(i) => Motion::Divider(i),
        None if selecting => Motion::Select,
        None if grabbed => Motion::ProgramDrag,
        None => Motion::Hover,
    }
}

/// The pointer shape over a spot. M24: an undecorated window has to
/// advertise its own edges, or the user has no way to learn they can grab.
pub(crate) fn hover_cursor(
    edge: Option<ResizeDirection>,
    on_divider: bool,
    orientation: Option<Orientation>,
    on_link: bool,
) -> CursorIcon {
    let press = if let Some(dir) = edge {
        chrome::LeftPress::Resize(dir)
    } else if on_divider {
        chrome::LeftPress::Divider(0)
    } else {
        chrome::LeftPress::Terminal
    };
    chrome::cursor_for_press(press, orientation, on_link && edge.is_none() && !on_divider)
}

/// A button of the paste card, by its place in the card's hint: "Enter
/// confirm · Esc cancel · Ctrl+E edit", or while editing "Enter send · Esc
/// back · Shift+Enter new line".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardButton {
    Send,
    Dismiss,
    /// Into the editor, or back out of it.
    Edit(bool),
    Newline,
}

pub(crate) fn card_button(place: usize, editing: bool) -> CardButton {
    match (place, editing) {
        (0, _) => CardButton::Send,
        (1, false) => CardButton::Dismiss,
        (1, true) => CardButton::Edit(false),
        (_, false) => CardButton::Edit(true),
        (_, true) => CardButton::Newline,
    }
}

/// The cards with buttons. A link card can come up over a paste card that has
/// been there for a while; ssh's question waits for both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardKind {
    Paste,
    Link,
    Ask,
}

/// The card on screen and when it was first drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CardShown {
    pub kind: CardKind,
    pub at: Instant,
}

/// Follow the cards from one frame to the next. `up` is the card this frame
/// draws.
pub(crate) fn card_shown(
    was: Option<CardShown>,
    up: Option<CardKind>,
    now: Instant,
) -> Option<CardShown> {
    let kind = up?;
    was.filter(|shown| shown.kind == kind)
        .or(Some(CardShown { kind, at: now }))
}

/// A card can come up under the pointer: a double Ctrl+click on a link that
/// asks first, or one answered card raising the next. A click made before
/// anyone could have read the card answers nothing.
pub(crate) fn card_click_counts(shown: Option<CardShown>, now: Instant) -> bool {
    shown.is_some_and(|s| now.saturating_duration_since(s.at).as_millis() >= 500)
}

/// 1 click = simple drag anchor, 2 = word, 3 = line.
pub(crate) fn selection_type(clicks: u8) -> SelectionType {
    match clicks {
        2 => SelectionType::Semantic,
        3 => SelectionType::Lines,
        _ => SelectionType::Simple,
    }
}

/// A wheel delta in terminal lines: three per notch, or the touchpad's
/// pixels over the cell height, scaled by the configured speed multiplier
/// (`scroll.wheel_multiplier`, 1.0 = the historical speed).
pub(crate) fn wheel_lines(delta: MouseScrollDelta, cell_h: f32, mult: f32) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => y * 3.0 * mult,
        MouseScrollDelta::PixelDelta(p) => p.y as f32 / cell_h * mult,
    }
}

/// Add `lines` to the running remainder and take the whole lines out.
/// Precision touchpads send many sub-line deltas; they add up here.
pub(crate) fn take_whole_lines(accum: f32, lines: f32) -> (i32, f32) {
    let accum = accum + lines;
    let n = accum as i32;
    (n, accum - n as f32)
}

/// The font zoom after `step` points, kept in range.
pub(crate) fn zoomed(font_delta: f32, step: f32) -> f32 {
    (font_delta + step).clamp(FONT_DELTA_MIN, FONT_DELTA_MAX)
}

/// One palette wheel notch in rows. Pixel deltas count 30px a row.
pub(crate) fn palette_wheel_rows(delta: MouseScrollDelta) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => y,
        MouseScrollDelta::PixelDelta(p) => (p.y / 30.0) as f32,
    }
}

/// The tab `notches` of the wheel away from tab `at` of `len`. Up goes back;
/// it stops at both ends, so a long spin finds the first or the last tab.
pub(crate) fn tab_by_wheel(at: usize, notches: i32, len: usize) -> usize {
    let to = at as i64 - i64::from(notches);
    to.clamp(0, len.saturating_sub(1) as i64) as usize
}

/// The palette selection after a wheel step, and the fraction of a row
/// kept for the next one. Up moves toward row 0, at most 12 rows a step;
/// any nonzero step also clamps the selection to the last of `count` rows.
pub(crate) fn palette_scroll(sel: usize, wheel: f32, step: f32, count: usize) -> (usize, f32) {
    if step == 0.0 {
        return (sel, wheel);
    }
    let wheel = wheel + step;
    let whole = wheel.trunc();
    let distance = whole.abs().min(12.0) as usize;
    let sel = if whole > 0.0 {
        sel.saturating_sub(distance)
    } else {
        sel.saturating_add(distance).min(count.saturating_sub(1))
    };
    (sel, wheel - whole)
}

/// A palette row runs only when the release lands on the row the press
/// did, and that row still holds the same action.
pub(crate) fn palette_release<T: PartialEq>(
    pressed: Option<(usize, T)>,
    hit: Option<usize>,
    rows: &[(T, String)],
) -> Option<T> {
    let (index, action) = pressed?;
    let hit = hit?;
    (index == hit && rows.get(hit).is_some_and(|(row, _)| *row == action)).then_some(action)
}

impl App {
    /// CloseRequested and the caption X alike: a running command deserves
    /// a second look before the kill.
    pub(crate) fn request_close(&mut self, el: &ActiveEventLoop) {
        match keep::close_step(
            matches!(self.pending_close, Some(CloseTarget::Window)),
            self.config.on_close(),
            self.config.confirm_close_on(),
            self.running_count(),
            self.elevated,
            self.kept,
        ) {
            keep::CloseStep::Quit => self.quit(el),
            keep::CloseStep::Keep => self.keep_running(),
            keep::CloseStep::Ask => {
                self.pending_close = Some(CloseTarget::Window);
                self.request_redraw();
            }
        }
    }

    /// Pointer events a modal owns, before the main dispatch: the release
    /// of a press that dismissed a guard, the close guard, the palette.
    /// True when the event was consumed.
    pub(crate) fn modal_pointer(&mut self, event: &WindowEvent, el: &ActiveEventLoop) -> bool {
        if matches!(
            event,
            WindowEvent::Focused(false) | WindowEvent::CursorLeft { .. }
        ) {
            self.swallow_guard_release = false;
            if let Some(p) = self.palette.as_mut() {
                p.pressed = None;
                p.wheel = 0.0;
            }
        }
        if let WindowEvent::MouseInput { state, button, .. } = event {
            if consume_guard_release(&mut self.swallow_guard_release, *state, *button) {
                return true;
            }
        }
        if self.pending_close.is_some() && self.close_guard_pointer(event, el) {
            return true;
        }
        // A card lies over the palette, as in the SFTP browser. Without one
        // the window's own edges and buttons go on working beside the card.
        if self.palette.is_some() && self.card_open() {
            self.card_pointer(event, el);
            return matches!(
                event,
                WindowEvent::CursorMoved { .. }
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::DroppedFile(_)
            );
        }
        if self.ask_visible() && matches!(event, WindowEvent::DroppedFile(_)) {
            return true;
        }
        if self.palette.is_some() {
            return self.palette_pointer(event, el);
        }
        if self.card_open() {
            return self.card_pointer(event, el);
        }
        if self.diff.is_some() {
            return self.diff_pointer(event);
        }
        self.compose.open && !self.overlay_blocks_mouse() && self.compose_pointer(event)
    }

    /// The buttons of the confirm card and the link card. Only they take the
    /// pointer; the rest of the window goes on as it does under a card.
    fn card_pointer(&mut self, event: &WindowEvent, el: &ActiveEventLoop) -> bool {
        if let WindowEvent::CursorMoved { position, .. } = event {
            self.cursor_pos = *position;
        }
        let (x, y) = (self.cursor_pos.x, self.cursor_pos.y);
        let at = self.renderer.as_ref().and_then(|r| r.card_button_at(x, y));
        match event {
            WindowEvent::CursorMoved { .. } => {
                if self
                    .renderer
                    .as_mut()
                    .is_some_and(|r| r.hover_card_button(at))
                {
                    self.request_redraw();
                }
                if let (Some(_), Some(w)) = (at, &self.window) {
                    w.set_cursor(CursorIcon::Pointer);
                }
                at.is_some()
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let Some(button) = at else {
                    return false;
                };
                self.abandon_mouse();
                self.right_paste = None;
                self.swallow_guard_release = true;
                if self.card_read(Instant::now()) {
                    // whatever the next frame draws is a card not read yet
                    self.card_shown = None;
                    self.press_card_button(button, el);
                }
                true
            }
            _ => false,
        }
    }

    /// What the key named on the button does.
    fn press_card_button(&mut self, button: usize, el: &ActiveEventLoop) {
        // the next card starts with no button lit
        if let Some(r) = self.renderer.as_mut() {
            r.hover_card_button(None);
        }
        if self.ask_visible() {
            self.answer_ask(button == 0);
            return;
        }
        // A link card is drawn over a paste card, so the button is its own.
        if self.blocked_link.is_some() {
            self.answer_link_card(button == 0, button == 1);
        } else if let Some(p) = self.pending_paste.as_mut() {
            match card_button(button, p.editing) {
                CardButton::Send => self.confirm_pending(),
                CardButton::Dismiss => self.dismiss_paste_card(el),
                CardButton::Edit(on) => p.editing = on,
                CardButton::Newline => p.edit_push("\n"),
            }
        }
        self.request_redraw();
    }

    /// A modal owns pointer input too: no tab changes, selections, dropped
    /// commands or wheel reports may reach the terminal below.
    fn close_guard_pointer(&mut self, event: &WindowEvent, el: &ActiveEventLoop) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_pos = *position;
                self.abandon_mouse();
                self.drag_divider = None;
                if let Some(w) = &self.window {
                    w.set_cursor(CursorIcon::Default);
                }
                true
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.abandon_mouse();
                self.drag_divider = None;
                if *state == ElementState::Pressed && *button == MouseButton::Left {
                    self.swallow_guard_release = true;
                    let can_keep = self.card_can_keep();
                    let hit =
                        self.renderer
                            .as_mut()
                            .zip(self.window.as_ref())
                            .and_then(|(r, w)| {
                                let size = w.inner_size();
                                let (fw, fh) = (size.width as usize, size.height as usize);
                                r.close_guard_layout(fw, fh, can_keep)
                                    .hit(self.cursor_pos.x, self.cursor_pos.y)
                            });
                    if let Some(answer) = hit {
                        self.resolve_close(answer, el);
                    }
                }
                true
            }
            WindowEvent::MouseWheel { .. } | WindowEvent::DroppedFile(_) => true,
            _ => false,
        }
    }

    /// The palette owns the pointer while open: press and release on the
    /// same row runs it, a press outside closes it, the wheel moves the
    /// selection.
    fn palette_pointer(&mut self, event: &WindowEvent, el: &ActiveEventLoop) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let from = std::mem::replace(&mut self.cursor_pos, *position);
                self.menu_hover(from);
                true
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if *button == MouseButton::Left {
                    self.palette_click(*state, el);
                } else if *button == MouseButton::Right
                    && *state == ElementState::Pressed
                    && self
                        .palette
                        .as_ref()
                        .is_some_and(|p| p.mode.menu_anchor().is_some())
                {
                    // a second right-click moves the menu to the new spot,
                    // on whichever pane is under it now
                    self.palette = None;
                    self.right_press(true);
                    self.request_redraw();
                }
                true
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let step = palette_wheel_rows(*delta);
                let Some(p) = self.palette.as_ref() else {
                    return true;
                };
                let rows = self.palette_rows(&p.query);
                let count = rows.len();
                let shapes = menu::shapes(&rows, p.quick());
                let fit = (self.menu_fit(&shapes))
                    .filter(|f| p.mode.menu_anchor().is_some() && f.last() > 0);
                let long_menu = fit.is_some();
                if let Some(p) = self.palette.as_mut() {
                    p.pressed = None;
                    if let Some(fit) = fit {
                        // the rows move, and the pointer chooses among them
                        let (line, last) = (fit.line(p.first), fit.line(fit.last()));
                        let (line, wheel) = palette_scroll(line, p.wheel, step, last + 1);
                        (p.first, p.wheel) = (fit.at(line), wheel);
                    } else {
                        (p.sel, p.wheel) = palette_scroll(p.sel, p.wheel, step, count);
                    }
                }
                if long_menu {
                    self.menu_hover(self.cursor_pos);
                }
                self.request_redraw();
                true
            }
            WindowEvent::DroppedFile(_) => true,
            WindowEvent::Resized(_)
            | WindowEvent::ScaleFactorChanged { .. }
            | WindowEvent::Focused(false) => {
                if let Some(p) = self.palette.as_mut() {
                    p.pressed = None;
                }
                false
            }
            _ => false,
        }
    }

    fn palette_click(&mut self, state: ElementState, el: &ActiveEventLoop) {
        let (x, y) = (self.cursor_pos.x, self.cursor_pos.y);
        if state == ElementState::Pressed {
            // A press on a menu underneath closes the ones over it, unless it
            // is on the row that opened them.
            if let Some((depth, row)) = self.menu_under(x, y) {
                let opened_from = self.palette.iter().flat_map(|p| p.chain()).nth(depth);
                if opened_from.is_some_and(|p| Some(p.sel) == row) {
                    return;
                }
                for _ in 0..depth {
                    self.close_submenu();
                }
            }
        }
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        let rows = self.palette_rows(&p.query);
        let layout = self.geometry_of(p, &rows);
        let hit = layout
            .as_ref()
            .and_then(|l| l.row_at(x, y))
            // Phase 4a: a divider is not a pressable row.
            .filter(|&i| !matches!(rows.get(i), Some((PaletteRow::Separator, _))));
        if state == ElementState::Pressed {
            let tab = palette_tab(p.mode)
                .and(layout.as_ref())
                .and_then(|l| (0..PALETTE_TABS.len()).find(|&i| l.tab_hit(i, x, y)));
            if let Some(i) = tab {
                self.show_palette_tab(i);
                return;
            }
            if layout.is_some_and(|l| !l.contains(x, y)) {
                self.palette = None;
                self.swallow_guard_release = true;
            } else if let Some(p) = self.palette.as_mut() {
                p.wheel = 0.0;
                p.pressed = hit.and_then(|i| rows.get(i).map(|(row, _)| (i, row.clone())));
            }
        } else {
            let pressed = self.palette.as_mut().and_then(|p| p.pressed.take());
            if let Some(action) = palette_release(pressed, hit, &rows) {
                self.palette_run(action, el);
            }
        }
        self.request_redraw();
    }

    /// Where the palette is on screen: centred, or as the right-click
    /// popup at its anchor. Painting and hit-testing both ask here.
    pub(crate) fn geometry_of(
        &self,
        p: &Palette,
        rows: &[(PaletteRow, String)],
    ) -> Option<render::PaletteLayout> {
        let (r, w) = self.renderer.as_ref().zip(self.window.as_ref())?;
        let size = w.inner_size();
        let (fw, fh) = (size.width as usize, size.height as usize);
        Some(match p.mode.menu_anchor() {
            Some(anchor) => {
                let shapes = menu::shapes(rows, p.quick());
                r.menu_layout(fw, fh, &shapes, p.first, anchor, p.width)
            }
            None => r.palette_layout(fw, fh, rows.len(), crate::chosen_row(rows, p.sel)),
        })
    }

    /// The menu under the topmost one that is at this point, by how many
    /// menus are over it, and its row there. `None` over the topmost menu,
    /// and off all of them.
    fn menu_under(&self, x: f64, y: f64) -> Option<(usize, Option<usize>)> {
        let menus = self.palette.iter().flat_map(|p| p.chain());
        let (depth, layout) = menus.enumerate().find_map(|(depth, p)| {
            let layout = self.geometry_of(p, &self.rows_of(p, &p.query))?;
            layout.contains(x, y).then_some((depth, layout))
        })?;
        (depth > 0).then(|| (depth, layout.row_at(x, y)))
    }

    /// In the menu the row under the pointer is the selected one, like any
    /// native popup. A redraw only when it changed.
    fn menu_hover(&mut self, from: PhysicalPosition<f64>) {
        let (x, y) = (self.cursor_pos.x, self.cursor_pos.y);
        if let Some((depth, row)) = self.menu_under(x, y) {
            let card = |depth: usize| {
                let p = self.palette.iter().flat_map(|p| p.chain()).nth(depth)?;
                let rows = self.rows_of(p, &p.query);
                Some((p.sel, self.geometry_of(p, &rows)?.card))
            };
            if let (Some((_, child)), Some((opener, parent))) = (card(depth - 1), card(depth)) {
                let on_the_way = menu::heading_in((from.x, from.y), (x, y), parent, child);
                if row.is_none_or(|row| row == opener) || on_the_way {
                    return;
                }
            }
            for _ in 0..depth {
                self.close_submenu();
            }
        }
        let Some(p) = self
            .palette
            .as_ref()
            .filter(|p| p.mode.menu_anchor().is_some())
        else {
            return;
        };
        let rows = self.palette_rows(&p.query);
        let hit = self
            .geometry_of(p, &rows)
            .and_then(|l| l.row_at(self.cursor_pos.x, self.cursor_pos.y))
            // Phase 4a: hovering a divider selects nothing.
            .filter(|&i| !matches!(rows.get(i), Some((PaletteRow::Separator, _))));
        if let (Some(i), Some(p)) = (hit, self.palette.as_mut()) {
            if p.sel != i {
                p.sel = i;
                self.request_redraw();
                if let Some((PaletteRow::Sub(kind), _)) = rows.get(i) {
                    self.open_submenu(*kind, false);
                }
            }
        }
    }

    /// `WindowEvent::CursorMoved`, after the modals.
    pub(crate) fn cursor_moved(&mut self, position: PhysicalPosition<f64>) {
        self.cursor_pos = position;
        // The side panel's edge, held since the press on it.
        if self.side.dragging {
            self.drag_side_edge(position.x);
            return;
        }
        // A tab reorder drag owns the pointer from the press on the bar.
        if self.tab_drag.is_some() {
            self.drag_tab_motion(position);
            return;
        }
        // A pane swap drag owns the pointer from a Ctrl+Alt press in a pane.
        if self.pane_swap.is_some() {
            self.pane_swap_motion(position);
            return;
        }
        // A divider drag wins: its grab is wider than the gap and sits next
        // to the bar. A thumb drag otherwise owns the pointer, including
        // once it leaves the strip.
        if self.drag_divider.is_none() && self.bars.drag.is_some() {
            self.drag_scrollbar(position.y);
            return;
        }
        match motion_route(
            self.drag_divider,
            self.mouse.selecting,
            self.mouse.grabbed_pane().is_some(),
        ) {
            Motion::Divider(i) => self.drag_divider_to(i, position),
            Motion::Select => {
                self.clear_link_hover();
                self.extend_selection(position);
            }
            Motion::ProgramDrag => {
                self.report_drag(position);
                self.clear_link_hover();
            }
            Motion::Hover => {
                // Focus follows mouse (opt-in): hovering a pane focuses it
                // without a click. Only free hover reaches here — no drag,
                // selection or program grab is active.
                if self.config.focus_follows_mouse_on() {
                    if let Some(pi) = self.pane_at(position) {
                        self.focus_pane_at(pi);
                        self.sync_focus(None);
                    }
                }
                self.hover(position)
            }
        }
    }

    /// The drag stays in the pane where it started.
    pub(crate) fn extend_selection(&mut self, position: PhysicalPosition<f64>) {
        let start = self
            .tabs
            .get(self.active)
            .and_then(|t| t.panes.iter().position(|p| Some(p.id) == self.sel_pane));
        let Some(rect) = start.and_then(|pi| self.pane_rects().get(pi).copied()) else {
            return;
        };
        let (x, y) = mouse::clamp_into(rect, position.x, position.y);
        let position = PhysicalPosition::new(x, y);
        let Some((pi, row, col, side)) = self.pane_cell_at(position) else {
            return;
        };
        let layout = self
            .renderer
            .as_ref()
            .zip(self.pane_rects().get(pi).copied());
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(pane) = tab.panes.get_mut(pi) else {
            return;
        };
        if Some(pane.id) != self.sel_pane {
            return;
        }
        pane.visual_selection =
            pane.session
                .extend_selection_drag(row, col, side, layout.zip(self.drag_anchor));
        self.request_redraw();
    }

    /// A wheel scroll while a local selection drag is held. No CursorMoved
    /// fires during a wheel scroll, so the endpoint must follow the pointer
    /// into the newly scrolled viewport here: the anchor stays fixed in
    /// history (the native selection is absolute), only the endpoint moves.
    /// The endpoint maps through the offset the gesture will SETTLE at
    /// (offset + subline + pending), not the intermediate easing offset: the
    /// selection takes its final shape once per notch and rides with the
    /// content while the view eases. Re-mapping through every intermediate
    /// offset animated the endpoint across the anchor line and blinked the
    /// highlight to nothing mid-scroll. A repaint is requested only when the
    /// selection actually changed, so the shaped-run cache (M9) and the idle
    /// redraw skip (M14) are intact.
    pub(crate) fn reextend_selection_after_scroll(&mut self, id: u64) {
        if !self.mouse.selecting || self.sel_pane != Some(id) {
            return;
        }
        let Some((pi, row, col, side)) = self.pane_cell_at(self.cursor_pos) else {
            return;
        };
        if self
            .tabs
            .get(self.active)
            .and_then(|t| t.panes.get(pi))
            .map(|p| p.id)
            != Some(id)
        {
            return;
        }
        let layout = self
            .renderer
            .as_ref()
            .zip(self.pane_rects().get(pi).copied());
        let drag = layout.zip(self.drag_anchor);
        let smooth = self.smooth.get(&id).copied().unwrap_or_default();
        let cursor_pos = self.cursor_pos;
        let changed = {
            let Some(pane) = self
                .tabs
                .get_mut(self.active)
                .and_then(|t| t.panes.get_mut(pi))
            else {
                return;
            };
            let facts = pane.session.scroll_facts();
            let live_off = facts.offset as i32;
            let (target_off, target_sub) = smooth.settled(live_off, facts.history as i32);
            // The viewport row the pointer will sit on when the gesture
            // settles. Column and side are scroll-invariant, so the current
            // hit supplies them; only the row needs the settle shift. While
            // a notch is pending, `row` was hit at this frame's fraction, so
            // it is the settle row only once nothing is left to ease.
            let row_arg = if target_off == live_off && smooth.pending == 0.0 {
                row
            } else if let Some((r, rect)) = layout {
                let rows = ((rect.3 as f64 / r.cell_h as f64).floor() as usize).max(1);
                let settle_shift = crate::scroll::offset_px(target_sub, r.cell_h) as f64;
                let settle_row = crate::scroll::selection_row(
                    cursor_pos.y - rect.1 as f64,
                    r.cell_h as f64,
                    settle_shift,
                    rows,
                );
                (settle_row - target_off).max(-(facts.history as i32)) + live_off
            } else {
                row
            };
            let before = pane.session.selection();
            let result = pane.session.extend_selection_drag(row_arg, col, side, drag);
            let after = pane.session.selection();
            match result {
                Some((sel, visual)) => {
                    let next = Some((sel, visual));
                    if pane.visual_selection != next {
                        pane.visual_selection = next;
                        true
                    } else {
                        false
                    }
                }
                None => {
                    // The renderer's frame maps may still hold the old
                    // offset (or there is no renderer at all): the native
                    // selection moved regardless. Drop a snapshot that no
                    // longer matches it so the draw falls back to the
                    // native range instead of stale visual cells.
                    let stale = pane
                        .visual_selection
                        .as_ref()
                        .is_some_and(|(snap, _)| Some(snap) != after.as_ref());
                    if stale {
                        pane.visual_selection = None;
                    }
                    before != after || stale
                }
            }
        };
        if changed {
            self.request_redraw();
        }
    }

    /// No button held. One hit-test: the hover and the 1003 report share
    /// the logical cell `locate` mapped through column_for_click.
    fn hover(&mut self, position: PhysicalPosition<f64>) {
        self.update_scrollbar_hover(position.x, position.y);
        // The gutter is the bar's, even while it is faded. A cell, including
        // the last column, is not in that gutter. A kept command line covers
        // the cells under it.
        let sticky = self.sticky_at(position).is_some();
        let cell = if self.bars.hover.is_some() || sticky {
            self.clear_link_hover();
            None
        } else {
            self.refresh_link_hover(position)
        };
        if let Some(w) = &self.window {
            // The same `left_press` the click uses. A side edge over a
            // caption button stays a resize, for the cursor and the press.
            let hits = self.chrome_hits(position);
            let press = chrome::left_press(&hits);
            let edge = match press {
                LeftPress::Resize(dir) => Some(dir),
                _ => None,
            };
            let orientation = match press {
                LeftPress::Divider(i) => self.dividers().get(i).map(|d| d.axis),
                _ => None,
            };
            w.set_cursor(match press {
                LeftPress::Side(_) => chrome::cursor_for_press(press, None, false),
                _ => hover_cursor(
                    edge,
                    matches!(press, LeftPress::Divider(_)),
                    orientation,
                    self.link_hover.is_some() || matches!(press, LeftPress::StickyCommand(..)),
                ),
            });
            let side = match press {
                LeftPress::Side(hit) => Some(hit),
                _ => None,
            };
            let side_button = press == LeftPress::SidePanel;
            // caption/gear hover feedback; a redraw only when it changed.
            // Light the button only when the press will actually use it.
            let cap = match press {
                LeftPress::Caption(_) => hits.caption,
                _ => None,
            };
            let find = match press {
                LeftPress::Find(button) => button,
                _ => None,
            };
            let pw = w.inner_size().width as usize;
            let gear = self
                .renderer
                .as_ref()
                .is_some_and(|r| r.settings_button_hit(pw, position.x, position.y));
            let session = self
                .renderer
                .as_ref()
                .is_some_and(|r| r.tabs_button_hit(pw, position.x, position.y));
            let tab = if edge.is_none() && !matches!(press, LeftPress::Divider(_)) {
                self.tab_at(position)
            } else {
                None
            };
            if self.side.hover != side {
                self.side.hover = side;
                self.request_redraw();
            }
            if let Some(r) = self.renderer.as_mut() {
                if r.hover_caption != cap
                    || r.hover_find != find
                    || r.hover_side_button != side_button
                    || r.hover_gear != gear
                    || r.hover_tabs_button != session
                    || r.hover_tab != tab
                {
                    r.hover_caption = cap;
                    r.hover_find = find;
                    r.hover_side_button = side_button;
                    r.hover_gear = gear;
                    r.hover_tabs_button = session;
                    r.hover_tab = tab;
                    self.request_redraw();
                }
            }
            // Phase 3: retarget the one hover tooltip (icon buttons, theme
            // tiles, dropdown values). The truncated tab title retargets
            // in the draw pass, which knows the truncation.
            self.update_hover_tooltip(position);
        }
        // 1003: motion with no button. Shift and overlays already dropped
        // out inside the report.
        if let Some((id, row, col)) = cell {
            if let Some(row) = crate::scroll::screen_row(row) {
                self.report_motion_at(id, row, col);
            }
        }
    }

    /// Phase 3: one tooltip target per hover. The tab bar's icon-only
    /// buttons first, then the settings panel's theme tiles and dropdown
    /// values. Same target keeps the hover clock; leaving clears it.
    fn update_hover_tooltip(&mut self, position: PhysicalPosition<f64>) {
        let Some(w) = self.window.as_ref() else {
            return;
        };
        let size = w.inner_size();
        let (pw, ph) = (size.width as usize, size.height as usize);
        let (px, py) = (position.x, position.y);
        let now = Instant::now();
        let mut target: Option<(render::Rect, String)> = None;
        let covered = self.tip_covered();
        if let Some(r) = self.renderer.as_ref().filter(|_| !covered) {
            let caps = r.window_buttons(pw);
            let cap_labels = [
                crate::tr("تصغير", "Minimize"),
                crate::tr("تكبير", "Maximize"),
                crate::tr("إغلاق", "Close"),
            ];
            let controls = r.tab_controls(pw);
            let ctl_labels = [
                crate::tr("تبويب جديد", "New tab"),
                crate::tr("كل التبويبات", "All tabs"),
            ];
            if let Some(i) = caps.iter().position(|&c| render::rect_hit(c, px, py)) {
                target = Some((caps[i], cap_labels[i].to_string()));
            } else if r.settings_button_hit(pw, px, py) {
                target = Some((
                    r.settings_button_rect(pw),
                    crate::tr("القائمة", "Menu").to_string(),
                ));
            } else if r.side_button_hit(pw, px, py) && !r.side_open {
                let label = crate::tr("اللوحة الجانبية", "Side panel");
                target = Some((r.side_button_rect(pw), label.to_string()));
            } else if let Some(tip) = self.side_tip(position) {
                target = Some(tip);
            } else if r.tabs_button_hit(pw, px, py) {
                target = Some((
                    r.tabs_button_rect(pw),
                    crate::tr("ابحث عن أمر أو طرفية…", "Search for a command or shell…")
                        .to_string(),
                ));
            } else if let Some(i) = controls.iter().position(|&c| render::rect_hit(c, px, py)) {
                target = Some((controls[i], ctl_labels[i].to_string()));
            }
        }
        if self.settings.is_some() {
            target = target.or(self.hover_settings(pw, ph, px, py));
        }
        if let Some(r) = self.renderer.as_mut() {
            let before = r.tip.clone();
            r.tip = match target {
                Some((rect, text)) => crate::tooltip::retarget(r.tip.take(), rect, &text, now),
                None => None,
            };
            if r.tip != before {
                self.request_redraw();
            }
        }
    }

    /// The pointer over the settings card: light up what it is on. A value
    /// that may be cut short, and a page with only its icon, get a tooltip.
    fn hover_settings(
        &mut self,
        pw: usize,
        ph: usize,
        px: f64,
        py: f64,
    ) -> Option<(render::Rect, String)> {
        if let Some(list) = self.settings_menu_box(pw, ph) {
            let row = list.rows.iter().position(|&r| render::rect_hit(r, px, py));
            if let (Some(row), Some(m)) = (row, self.settings_menu.as_mut()) {
                if m.2 != list.first + row {
                    m.2 = list.first + row;
                    self.request_redraw();
                }
            }
            return None;
        }
        let r = self.renderer.as_mut()?;
        let lay = r.settings_layout(pw, ph, &self.settings_query);
        let spot = Some(lay.hit(px, py));
        if self.settings_hover != spot {
            self.settings_hover = spot;
            self.request_redraw();
        }
        match spot? {
            Spot::Part(row, _) if row.control() == Control::Choice => {
                match self.setting_value(row) {
                    Value::Text(text) => Some((lay.line(row)?.control, text)),
                    _ => None,
                }
            }
            spot if lay.compact => lay.nav_label(spot),
            _ => None,
        }
    }

    /// `WindowEvent::MouseWheel`, after the modals.
    pub(crate) fn mouse_wheel(&mut self, delta: MouseScrollDelta) {
        let cell_h = self.renderer.as_ref().map_or(20.0, |r| r.cell_h);
        let lines = wheel_lines(delta, cell_h, self.config.wheel_multiplier());
        // The settings scroll the open page, not the pane behind them, at the
        // base wheel speed and not the terminal's.
        if self.settings.is_some() {
            let step = wheel_lines(delta, cell_h, 1.0);
            let (n, rest) = take_whole_lines(self.wheel_accum, step);
            self.wheel_accum = rest;
            if n != 0 && self.settings_menu.is_some() {
                self.scroll_settings_menu(-n);
            } else if n != 0 {
                if let Some(r) = self.renderer.as_mut() {
                    let rowh = r.settings_rowh.max(1);
                    r.settings_scroll =
                        (r.settings_scroll - n * rowh).clamp(0, r.settings_scroll_max);
                }
                self.request_redraw();
            }
            return;
        }
        if self.shortcuts.is_some() {
            let step = wheel_lines(delta, cell_h, 1.0);
            let (n, rest) = take_whole_lines(self.wheel_accum, step);
            self.wheel_accum = rest;
            if n != 0 {
                self.scroll_shortcuts(-n);
            }
            return;
        }
        if self.cockpit {
            let step = wheel_lines(delta, cell_h, 1.0);
            let (n, rest) = take_whole_lines(self.wheel_accum, step);
            self.wheel_accum = rest;
            if n != 0 {
                let last = self.tabs.len().saturating_sub(1) as i32;
                self.cockpit_sel = (self.cockpit_sel as i32 - n).clamp(0, last) as usize;
                self.request_redraw();
            }
            return;
        }
        // The approval card scrolls instead of the pane behind it. Whole
        // lines, like the zoom below.
        if self
            .pending_paste
            .as_ref()
            .is_some_and(|p| p.kind == crate::PendingKind::ApproveLua)
        {
            let (n, rest) = take_whole_lines(self.wheel_accum, lines);
            self.wheel_accum = rest;
            if n != 0 {
                self.scroll_lua_card(-n);
                self.request_redraw();
            }
            return;
        }
        // A card that waits for an answer keeps the wheel from what is under it.
        if self.pending_paste.is_some()
            || self.blocked_link.is_some()
            || self.pending_close.is_some()
            || self.asks.card().is_some()
        {
            return;
        }
        // Ctrl+wheel = live font zoom (EasyTer's favorite). Whole lines,
        // whether or not scrollback itself eases.
        if self.modifiers.control_key() {
            let (n, rest) = take_whole_lines(self.wheel_accum, lines);
            self.wheel_accum = rest;
            if n == 0 {
                return;
            }
            self.font_delta = zoomed(self.font_delta, n as f32);
            self.rebuild_renderer();
            return;
        }
        // Over the tab bar it goes from tab to tab: down is the next one.
        if self.on_tab_bar(self.cursor_pos) && !self.overlay_blocks_mouse() {
            let step = match delta {
                MouseScrollDelta::LineDelta(_, y) => y,
                MouseScrollDelta::PixelDelta(p) => (p.y / 60.0) as f32,
            };
            let (n, rest) = take_whole_lines(self.wheel_accum, step);
            self.wheel_accum = rest;
            let (tabs, at) = self.visible_tabs();
            let to = tab_by_wheel(at, n, tabs.len());
            if to != at {
                self.switch_tab(tabs[to]);
            }
            return;
        }
        // Over the side panel the wheel is its list's.
        if self.side_at(self.cursor_pos).is_some() && !self.overlay_blocks_mouse() {
            self.scroll_side((lines * cell_h).round() as i32);
            return;
        }
        // the pane under the pointer, else the focused one. A notch over
        // the tab bar or the padding is not a cell: tracking programs do
        // not hear 1;1. Shift scrolls locally, including on the alt screen.
        let (at, view_id) = match self.locate(self.cursor_pos) {
            Some((_, id, row, col)) => (
                crate::scroll::screen_row(row).map(|row| mouse::Cell { pane: id, row, col }),
                Some(id),
            ),
            None => (None, self.focused_pane_id()),
        };
        let Some(id) = view_id else {
            return;
        };
        let view = self.wheel_view(id);
        let reports = view.proto.wants(mouse::What::Wheel, false);
        let pixel = matches!(delta, MouseScrollDelta::PixelDelta(_));
        match crate::scroll::wheel_plan(
            self.config.smooth_scroll_on(),
            view.alt_screen,
            reports,
            self.modifiers.shift_key(),
            self.wheel_accum,
            lines,
            pixel,
        ) {
            crate::scroll::WheelPlan::Classic { lines: n, accum } => {
                self.wheel_accum = accum;
                if n == 0 {
                    return;
                }
                self.apply_classic_wheel(at, id, n);
            }
            crate::scroll::WheelPlan::Smooth { pixel } => {
                if lines == 0.0 {
                    return;
                }
                self.smooth_scroll_pane(id, lines, pixel);
            }
        }
    }

    /// Whole-line wheel: mouse report, alt-screen arrows, or an immediate
    /// `scroll_display`. Unchanged from the path that ignored sub-line motion.
    fn apply_classic_wheel(&mut self, at: Option<mouse::Cell>, id: u64, n: i32) {
        // A report or an alt-screen wheel draws the integer viewport, so a
        // leftover fraction cannot disagree with the cell those paths use.
        self.drop_smooth(id);
        match mouse::Route::wheel(at, self.wheel_view(id), n, self.mods_now()) {
            Some(mouse::Wheel::Report { pane, bytes })
            | Some(mouse::Wheel::Arrows { pane, bytes }) => {
                self.write_pane(pane, &bytes);
            }
            Some(mouse::Wheel::Scroll { pane, lines }) => {
                if pane != id {
                    self.drop_smooth(pane);
                }
                if let Some((ti, pi)) = self.find_pane(pane) {
                    self.tabs[ti].panes[pi].session.scroll_display_by(lines);
                }
                self.link_cache.invalidate_pane(pane);
                self.reextend_selection_after_scroll(pane);
                self.request_redraw();
            }
            None => {}
        }
    }

    /// Sub-line scrollback for one pane. Pixel deltas move now; a wheel
    /// notch waits in `pending` for [`Self::tick_smooth_scroll`].
    pub(crate) fn smooth_scroll_pane(&mut self, id: u64, lines: f32, pixel: bool) {
        let Some((ti, pi)) = self.find_pane(id) else {
            return;
        };
        let mut st = self.smooth.remove(&id).unwrap_or_default();
        let delta = self.tabs[ti].panes[pi]
            .session
            .smooth_scroll(&mut st, lines, pixel);
        if st.idle() {
            self.smooth.remove(&id);
        } else {
            self.smooth.insert(id, st);
        }
        if delta != 0 {
            self.link_cache.invalidate_pane(id);
        }
        self.reextend_selection_after_scroll(id);
        self.request_redraw();
    }

    /// Drop a pane's pixel offset. A keyboard page, a search jump, or typing
    /// has just put the viewport on a whole line.
    pub(crate) fn drop_smooth(&mut self, id: u64) {
        self.smooth.remove(&id);
    }

    /// Spend a pending notch and round onto a line before a copy-mode key,
    /// so the vi cursor is not left between two rows.
    pub(crate) fn snap_smooth(&mut self, id: u64) {
        let Some(mut st) = self.smooth.remove(&id) else {
            return;
        };
        if st.idle() {
            return;
        }
        let Some((ti, pi)) = self.find_pane(id) else {
            return;
        };
        let delta = self.tabs[ti].panes[pi].session.snap_smooth(&mut st);
        if delta != 0 {
            self.link_cache.invalidate_pane(id);
            self.request_redraw();
        }
    }

    /// Ease wheel notches. Returns when the next sample should run.
    pub(crate) fn tick_smooth_scroll(&mut self) -> Option<Instant> {
        if !self.config.smooth_scroll_on() {
            if !self.smooth.is_empty() {
                self.smooth.clear();
                self.request_redraw();
            }
            self.smooth_at = None;
            return None;
        }
        let now = Instant::now();
        let dt = self
            .smooth_at
            .map(|t| now.saturating_duration_since(t).as_secs_f32() * 1000.0)
            .unwrap_or(0.0);
        let ids: Vec<u64> = self.smooth.keys().copied().collect();
        let mut any_pending = false;
        let mut moved = false;
        for id in ids {
            let Some(mut st) = self.smooth.get(&id).copied() else {
                continue;
            };
            if st.pending == 0.0 {
                continue;
            }
            if dt > 0.0 {
                let Some((ti, pi)) = self.find_pane(id) else {
                    self.smooth.remove(&id);
                    continue;
                };
                let old_sub = st.subline;
                let Some(delta) = self.tabs[ti].panes[pi].session.tick_smooth(&mut st, dt) else {
                    self.smooth.remove(&id);
                    continue;
                };
                if delta != 0 {
                    self.link_cache.invalidate_pane(id);
                }
                let moved_now = delta != 0 || (st.subline - old_sub).abs() > f32::EPSILON;
                // Publish the eased state before reextend reads it: the
                // gesture's target is offset + subline + pending, and mixing
                // the new offset with the old fraction overshoots the target
                // by exactly the step this tick consumed.
                if st.idle() {
                    self.smooth.remove(&id);
                } else {
                    self.smooth.insert(id, st);
                }
                if moved_now {
                    moved = true;
                    // the easing viewport moved under a held drag: keep the
                    // endpoint on the pointer's settle cell
                    self.reextend_selection_after_scroll(id);
                }
            }
            if st.pending != 0.0 {
                any_pending = true;
            }
        }
        if moved {
            self.request_redraw();
        }
        if any_pending {
            self.smooth_at = Some(now);
            Some(now + std::time::Duration::from_millis(8))
        } else {
            self.smooth_at = None;
            None
        }
    }

    /// Quote for the shell this pane was spawned with. A name like $(calc)
    /// must arrive as a literal; a control character is not typed at all.
    /// vim, less, and a shell that is not at its prompt (cmd inside
    /// PowerShell never emits OSC 133 B) confirm first. A program that
    /// asked for bracketed paste gets the wrap.
    pub(crate) fn drop_file(&mut self, path: &std::path::Path) {
        let (arg, mode, at_prompt) = {
            let Some(session) = self.session() else {
                return;
            };
            let Some(arg) = term::dropped_path_arg(path, session.shell()) else {
                return;
            };
            // term, then meta — the lock order the reader uses too.
            let mode = session.mode_flags();
            let at_prompt = session.at_prompt();
            (arg, mode, at_prompt)
        };
        let alt = mode.contains(TermMode::ALT_SCREEN);
        if term::drop_needs_confirm(alt, at_prompt, &arg, self.config.paste_warn_chars()) {
            let why = if alt {
                term::PasteRisk::AltScreen
            } else {
                term::PasteRisk::NotAtPrompt
            };
            // R-01: quoted for THIS pane's shell, so it goes to this pane
            // only, even with broadcast on
            self.arm_pending_drop(arg, Some(why));
        } else if let Some(s) = self.session_mut() {
            let body = term::normalize_paste(&arg, mode.contains(TermMode::BRACKETED_PASTE));
            s.write(body.as_bytes());
        }
    }

    pub(crate) fn focus_changed(&mut self, focused: bool) {
        self.focused = focused;
        // A blur drops keys we were holding back. The matching release may
        // never arrive (the user alt-tabbed mid-chord), and a later focus
        // must not swallow an unrelated press.
        blur_forgets_held_keys(focused, &mut self.keys_held_away);
        if focused {
            // you're here now: the active tab's attention is served
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.attention = false;
            }
            // Focus drops and rebuilds the IME context. The candidate
            // window is back at the origin until the cursor box is sent
            // again, even when the cell has not moved (winit#2569).
            self.note_cursor_area(CursorAreaEvent::FocusGained);
            self.git.look_again();
            self.request_redraw();
        } else {
            // A blur does not rebuild the candidate window. Alt+Tab with
            // the button down must not keep dragging.
            self.note_cursor_area(CursorAreaEvent::FocusLost);
            self.abandon_mouse();
            self.clear_scrollbar_pointer();
        }
        // The event bit, not has_focus: that query can still say true
        // after Focused(false) and would drop CSI O.
        self.sync_focus(Some(focused));
    }

    pub(crate) fn modifiers_changed(&mut self, state: ModifiersState) {
        self.modifiers = state;
        self.refresh_link_hover(self.cursor_pos);
        if !self.modifiers.control_key() && self.mru.walking() {
            self.mru.release(self.active); // the Ctrl+Tab walk ends here
        }
    }

    pub(crate) fn resized(&mut self, px: PhysicalSize<u32>) {
        // A minimized window reports 0×0, and `is_minimized` covers the
        // case where the size has not caught up yet. Do not relayout to
        // nothing: the PTY would see a 0-column resize. The restore below
        // is the one paint; a busy background tab does not paint until then.
        let iconic = self.window.as_ref().and_then(|w| w.is_minimized());
        let empty = px.width == 0 || px.height == 0;
        if crate::minimized_now(empty, iconic) {
            self.minimized.set(true);
            return;
        }
        let was_shown = self.flags_shown();
        self.minimized.set(false);
        self.track_geometry();
        self.relayout_active();
        if crate::became_shown(was_shown, self.flags_shown()) || was_shown {
            self.request_redraw();
        }
    }

    /// `WindowEvent::MouseInput`, after the guard and the modals.
    pub(crate) fn mouse_input(
        &mut self,
        state: ElementState,
        button: MouseButton,
        el: &ActiveEventLoop,
    ) {
        if state == ElementState::Pressed && button != MouseButton::Right {
            self.right_paste = None;
        }
        match state {
            ElementState::Pressed => match press_route(button) {
                Press::Right => self.right_press(false),
                Press::Report(b) => {
                    // middle-click on a tab closes it (browser convention);
                    // otherwise report to the program when it asked
                    // R-02: not while a confirm card is up — closing a tab
                    // under it would hand the card to another pane
                    if b == mouse::Btn::Middle && !self.card_open() {
                        if let Some(i) = self.tab_at(self.cursor_pos) {
                            self.request_close_tab(i, el);
                            return;
                        }
                        // Opt-in middle-click paste (WezTerm/Alacritty): in the
                        // pane it pastes like a right-click, but a program that
                        // tracks the mouse still hears the button (Shift forces
                        // local, exactly as for right-click).
                        if self.config.middle_click_paste_on()
                            && !self.on_scrollbar(MouseButton::Middle)
                        {
                            match self.right_click_owner() {
                                Some((_, mouse::RightClick::Program)) => {
                                    let _ = self.try_report_press(b);
                                }
                                Some((_, mouse::RightClick::Blocked)) | None => {}
                                Some((pane, _)) => {
                                    self.focus_pane_at(pane);
                                    self.leave_side();
                                    self.sync_focus(None);
                                    self.paste();
                                }
                            }
                            return;
                        }
                    }
                    if self.on_scrollbar(MouseButton::Middle) {
                        return;
                    }
                    let _ = self.try_report_press(b);
                }
                Press::Left => self.left_press(el),
                Press::Ignore => {}
            },
            ElementState::Released => self.mouse_release(button),
        }
    }

    /// The first right-click pastes and a second one opens the menu
    /// (`mouse::with_menu`), unless the program tracks the mouse and Shift
    /// is up. `menu_up` is a click that moves a menu already open. The
    /// release is reported or ignored in `mouse_release`.
    pub(crate) fn right_press(&mut self, menu_up: bool) {
        let under = self.locate(self.cursor_pos).map(|(_, id, _, _)| id);
        let first = self
            .right_paste
            .take()
            .filter(|p| p.again(under, || self.clipboard_key()));
        // The first click only got as far as the confirm card. Nothing was
        // typed, and the second click asks for the menu instead.
        if first.is_some_and(|p| p.card)
            && self
                .pending_paste
                .as_ref()
                .is_some_and(|p| p.kind == crate::PendingKind::Paste)
        {
            self.pending_paste = None;
            self.after_confirm_card();
            self.request_redraw();
        }
        // the tab bar first: a tab's menu, or the shell menu
        let hits = self.chrome_hits(self.cursor_pos);
        match chrome::right_press(&hits, self.overlay_blocks_mouse()) {
            chrome::RightPress::ShellMenu => {
                self.open_shell_menu();
                return;
            }
            chrome::RightPress::Tab(ti) => {
                self.open_tab_menu(ti);
                return;
            }
            chrome::RightPress::Side(row) => {
                if self.side_section() == crate::side::Section::Tabs {
                    if let Some(ti) = Some(row).filter(|&i| i < self.tabs.len()) {
                        self.open_tab_menu(ti);
                    }
                    return;
                }
                self.side_insert(row);
                return;
            }
            chrome::RightPress::Ignore => return,
            chrome::RightPress::Terminal => {
                if self.on_scrollbar(MouseButton::Right) {
                    return;
                }
            }
        }
        let mode = self.config.right_click_mode();
        let decided = self.right_click_owner().map(|(pane, decision)| {
            let decision = mouse::with_menu(decision, mode, || {
                menu_up
                    || first.is_some()
                    || self.modifiers.shift_key()
                    || self.misspelled_at(self.cursor_pos).is_some()
                    || !self.clipboard_has_paste()
            });
            (pane, decision)
        });
        match decided {
            Some((_, mouse::RightClick::Program)) => {
                let _ = self.try_report_press(mouse::Btn::Right);
            }
            Some((_, mouse::RightClick::Copy)) => {
                self.copy_selection(true);
                self.request_redraw();
            }
            Some((pane, mouse::RightClick::Paste)) => {
                self.focus_pane_at(pane);
                // Enter has to run what was pasted, not a row of the panel
                self.leave_side();
                self.sync_focus(None);
                self.paste();
                self.right_paste = under
                    .filter(|_| mode == mouse::RightMode::PasteThenMenu)
                    .map(|pane| mouse::RightPaste {
                        pane,
                        text: self.clipboard_key(),
                        card: self.pending_paste.is_some(),
                    });
            }
            Some((pane, mouse::RightClick::Menu)) => {
                // the menu acts on the pane that was clicked
                self.focus_pane_at(pane);
                self.leave_side();
                self.sync_focus(None);
                self.open_context_menu();
            }
            // on a seam or the padding: the menu of the pane with the keyboard
            None if !self.overlay_blocks_mouse() => self.open_context_menu(),
            Some((_, mouse::RightClick::Blocked)) | None => {}
        }
    }

    /// BAYAN_PASTE: put `text` (or, for `@picture`, a picture) on the clipboard and right-click the centre
    /// of the focused pane, through the same `right_press` a real click
    /// takes. A pane whose program tracks the mouse hears the click instead.
    pub(crate) fn debug_right_click_paste(&mut self, text: String) {
        let Some(focused) = self.tabs.get(self.active).map(|t| t.focused) else {
            return;
        };
        let Some(&(x, y, w, h)) = self.pane_rects().get(focused) else {
            return;
        };
        if text == "@picture" {
            let picture = arboard::ImageData {
                width: 64,
                height: 32,
                bytes: [200, 80, 20, 255].repeat(64 * 32).into(),
            };
            let put = self.clipboard().map(|c| c.set_image(picture));
            eprintln!("bayan: BAYAN_PASTE picture {put:?}");
        } else {
            self.set_clipboard(text);
        }
        self.cursor_pos =
            PhysicalPosition::new(x as f64 + w as f64 / 2.0, y as f64 + h as f64 / 2.0);
        self.right_press(false);
        // Where the click opened the menu (`"right_click": "menu"`), take
        // its لصق row, which is what the user would click next.
        if self
            .palette
            .as_ref()
            .is_some_and(|p| p.mode.menu_anchor().is_some())
        {
            self.palette = None;
            self.paste();
        }
    }

    /// The chrome first, in `chrome::left_press` order, then the terminal.
    fn left_press(&mut self, el: &ActiveEventLoop) {
        let pos = self.cursor_pos;
        // the mouse says where the keys go next
        self.leave_side();
        // a press answers what a tooltip would have said
        if let Some(r) = self.renderer.as_mut() {
            r.tip = None;
        }
        // Ctrl+Alt+drag swaps panes (Phase C3a); claim it before chrome or
        // the terminal so a tracking program does not hear the gesture.
        let mods = self.mods_now();
        if mods.ctrl && mods.alt && !mods.shift && !self.overlay_blocks_mouse() {
            if let Some(pi) = self.pane_at(pos) {
                self.pane_swap = Some(crate::PaneSwap {
                    src: pi,
                    target: pi,
                    engaged: false,
                });
                return;
            }
        }
        match chrome::left_press(&self.chrome_hits(pos)) {
            LeftPress::Resize(dir) => {
                if let Some(w) = self.window.as_ref() {
                    let _ = w.drag_resize_window(dir);
                }
            }
            LeftPress::Caption(caption) => {
                if let Some(w) = self.window.clone() {
                    match caption {
                        Caption::Minimize => {
                            // Latch before ShowWindow returns, so a paint
                            // queued in this same turn cannot enter `redraw`.
                            self.minimized.set(true);
                            w.set_minimized(true);
                        }
                        Caption::Maximize => w.set_maximized(!w.is_maximized()),
                        // identical to CloseRequested: the running-command
                        // guard must not be bypassed just because the
                        // button is ours now
                        Caption::Close => self.request_close(el),
                    }
                }
            }
            LeftPress::Shortcuts => self.shortcuts_click(pos.x, pos.y),
            LeftPress::Settings => self.settings_click(pos.x, pos.y),
            LeftPress::TabControl(control) => {
                match control {
                    0 => self.perform_action(keybinds::Action::NewTab, el),
                    _ => self.open_quick_open(),
                }
                self.request_redraw();
            }
            LeftPress::Menu => self.open_bar_menu(),
            LeftPress::Palette => self.open_palette(String::new()),
            LeftPress::Cockpit(row) => {
                self.cockpit = false;
                if let Some(row) = row {
                    self.switch_tab(row);
                }
                self.request_redraw();
            }
            LeftPress::Scrollbar => {
                let _ = self.on_scrollbar(MouseButton::Left);
            }
            LeftPress::Divider(i) => {
                // The seam is the scrollbar. The divider stays grabbable from
                // the cell-edge slop, which is inside a pane and not on the bar.
                if !self.on_scrollbar(MouseButton::Left) {
                    self.drag_divider = Some(i);
                }
            }
            LeftPress::Tab(i) => {
                let under = self.tab_under_drag(i);
                self.switch_tab(i);
                // arm a drag; a press that never moves is just a click
                let (_, slot) = self.visible_tabs();
                self.tab_drag = Some(crate::TabDrag {
                    tab: i,
                    start: pos,
                    target: slot,
                    engaged: false,
                    under,
                    dock: None,
                });
            }
            LeftPress::CloseTab(i) => self.request_close_tab(i, el),
            LeftPress::NextGroup => self.perform_action(keybinds::Action::NextGroup, el),
            LeftPress::Blocked => {}
            LeftPress::SidePanel => self.toggle_side(),
            LeftPress::Side(hit) => self.side_click(hit, el),
            LeftPress::DragStrip => {
                // the two gestures a real title bar owes the user
                if let Some(w) = self.window.as_ref() {
                    let now = Instant::now();
                    let dbl = chrome::strip_double_click(self.last_strip_click, now);
                    self.last_strip_click = Some(now);
                    if dbl {
                        w.set_maximized(!w.is_maximized());
                    } else {
                        let _ = w.drag_window();
                    }
                }
            }
            LeftPress::Find(button) => self.press_find(button),
            LeftPress::StickyCommand(pane, abs) => self.back_to_command(pane, abs),
            LeftPress::Terminal => self.terminal_left_press(),
        }
    }

    /// Link, program, or local selection. Shift wins over Ctrl. An overlay
    /// (including the refused-link card) is neither a link open nor a
    /// selection. The cell is the one Route::press reports.
    fn terminal_left_press(&mut self) {
        // Chrome, including a divider, already had this press. The bar is
        // the one part of the pane a tracking program does not hear.
        if self.on_scrollbar(MouseButton::Left) {
            return;
        }
        match self.left_click_owner() {
            link::ClickOwner::Blocked => return,
            link::ClickOwner::Link => {
                let _ = self.activate_link_at(self.cursor_pos);
                return;
            }
            link::ClickOwner::Program => {
                let _ = self.try_report_press(mouse::Btn::Left);
                return;
            }
            link::ClickOwner::Local => {}
        }
        if self.config.click_to_cursor_on() {
            if let Some((pi, row, col, _)) = self.pane_cell_at(self.cursor_pos) {
                let arrows = self
                    .tabs
                    .get(self.active)
                    .and_then(|tab| tab.panes.get(pi))
                    .and_then(|pane| pane.session.prompt_click_target(row, col));
                if let Some(arrows) = arrows {
                    if let Some(tab) = self.tabs.get_mut(self.active) {
                        tab.focused = pi;
                    }
                    if let Some(pane) = self.focused_pane_mut() {
                        pane.session.write(&arrows);
                    }
                    self.sync_focus(None);
                    self.request_redraw();
                    return;
                }
            }
        }
        if let Some((pi, row, col, side)) = self.pane_cell_at(self.cursor_pos) {
            self.start_selection(pi, row, col, side);
        }
    }

    /// A local press in pane `pi`: focus it and anchor a selection whose
    /// kind follows the click count.
    fn start_selection(&mut self, pi: usize, row: i32, col: usize, side: Side) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.focused = pi;
        }
        self.sync_focus(None);
        let n = self.clicks.click(Instant::now(), (row, col));
        let ty = selection_type(n);
        let Some(pane) = self.focused_pane_mut() else {
            return;
        };
        pane.visual_selection = None;
        let id = pane.id;
        let point = pane.session.start_selection(ty, row, col, side);
        self.sel_pane = Some(id);
        self.drag_anchor = (ty == SelectionType::Simple).then_some((point, side));
        self.mouse.selecting = true;
        self.clear_link_hover();
        if n >= 2 && self.config.copy_on_select_on() {
            // word/line selections are complete on click
            self.copy_selection(false);
        }
        self.request_redraw();
    }

    fn mouse_release(&mut self, button: MouseButton) {
        if button == MouseButton::Left && self.side.dragging {
            self.side.dragging = false;
            self.save_side();
            return;
        }
        if button == MouseButton::Left && self.bars.drag.is_some() {
            self.end_scrollbar_drag();
            return;
        }
        if self.drag_divider.take().is_some() {
            return; // a resize drag copies nothing
        }
        if button == MouseButton::Left {
            if let Some(d) = self.tab_drag.take() {
                if let (Some(into), Some(at)) = (d.under, d.dock) {
                    if !self.dock_tab(d.tab, into, at) {
                        self.show_tab(d.tab);
                    }
                } else if d.engaged && self.active == d.tab {
                    self.drop_tab_drag(d);
                } else if d.engaged {
                    // let go over the panes, but at no edge: nothing changes
                    self.show_tab(d.tab);
                }
                self.cancel_tab_drag();
                self.request_redraw();
                return;
            }
            if let Some(s) = self.pane_swap.take() {
                if s.engaged {
                    match self.pane_at(self.cursor_pos) {
                        // over another pane: exchange the two slots (C3a)
                        Some(t) if t != s.src => self.swap_panes(s.src, t),
                        // off the pane grid: pull the pane into a new tab (C3b)
                        None => self.detach_pane(self.active, s.src),
                        _ => {}
                    }
                }
                self.cancel_pane_swap();
                self.request_redraw();
                return;
            }
        }
        if let Some(b) = button_of(button) {
            if self.release_mouse_report(b) {
                return;
            }
        }
        if button != MouseButton::Left {
            return;
        }
        // a press on a link, the side panel or a card selects nothing, and
        // must not put an older selection back on the clipboard
        let selected = std::mem::take(&mut self.mouse.selecting);
        self.sel_pane = None;
        self.drag_anchor = None;
        // EasyTer convention: auto-copy the selection on release (the
        // settings panel can turn this off; explicit Ctrl+C / Ctrl+Shift+C
        // always copy)
        if selected && self.config.copy_on_select_on() {
            self.copy_selection(false);
        }
    }
}

/// One pane's bar, when it exists: not the alternate screen, not hidden,
/// and not a viewport that already shows every line.
struct SbTarget {
    index: usize,
    id: u64,
    geom: scrollbar::Geom,
    viewport: usize,
    max_offset: usize,
}

impl App {
    /// The bar for pane `index` of the active tab.
    fn scrollbar_target(&self, index: usize) -> Option<SbTarget> {
        let rects = self.pane_rects();
        let rect = *rects.get(index)?;
        if rect.2 <= 0 || rect.3 <= 0 {
            return None;
        }
        let side = self.config.scrollbar.side();
        if side == scrollbar::Side::Hidden {
            return None;
        }
        let pane = self.tabs.get(self.active)?.panes.get(index)?;
        let f = pane.session.scroll_facts();
        let (alt, total, viewport, offset, id) = (
            f.alt,
            f.history as usize + f.rows,
            f.rows,
            f.offset as usize,
            pane.id,
        );
        let content = self.content_rect()?;
        let room = scrollbar::room_px(index, &rects, side, content, self.padding_physical());
        let place = scrollbar::Place::new(total, viewport, offset);
        let geom = scrollbar::layout(rect, side, self.scrollbar_width_px(), room, place, alt)?;
        Some(SbTarget {
            index,
            id,
            geom,
            viewport,
            max_offset: total - viewport,
        })
    }

    pub(crate) fn pointer_on_scrollbar(&self, x: f64, y: f64) -> bool {
        self.scrollbar_at(x, y).is_some()
    }

    fn scrollbar_at(&self, x: f64, y: f64) -> Option<(SbTarget, scrollbar::Part)> {
        let n = self.tabs.get(self.active)?.panes.len();
        for index in 0..n {
            let Some(target) = self.scrollbar_target(index) else {
                continue;
            };
            if let Some(part) = scrollbar::hit(&target.geom, x, y) {
                return Some((target, part));
            }
        }
        None
    }

    fn scrollbar_for(&self, id: u64) -> Option<SbTarget> {
        let tab = self.tabs.get(self.active)?;
        let index = tab.panes.iter().position(|p| p.id == id)?;
        self.scrollbar_target(index)
    }

    /// True when the press landed on a bar. Left drags the thumb or pages
    /// the track. Any other button is consumed and not reported: the strip
    /// is not a cell, and the rest of the pane still is.
    fn on_scrollbar(&mut self, button: MouseButton) -> bool {
        if self.overlay_blocks_mouse() {
            return false;
        }
        let Some((target, part)) = self.scrollbar_at(self.cursor_pos.x, self.cursor_pos.y) else {
            return false;
        };
        if button != MouseButton::Left {
            return true;
        }
        self.focus_pane_at(target.index);
        self.sync_focus(None);
        let now = Instant::now();
        self.bars.note(target.id, now);
        match part {
            scrollbar::Part::Thumb => {
                let grab = self.cursor_pos.y - target.geom.thumb.1 as f64;
                self.bars.drag = Some(scrollbar::Drag {
                    pane: target.id,
                    grab,
                });
            }
            other => {
                if let Some(delta) = scrollbar::page_lines(other, target.viewport) {
                    self.scroll_pane_by(target.id, delta);
                }
            }
        }
        self.request_redraw();
        true
    }

    fn drag_scrollbar(&mut self, pointer_y: f64) {
        let Some(drag) = self.bars.drag else {
            return;
        };
        let Some(target) = self.scrollbar_for(drag.pane) else {
            return;
        };
        let offset =
            scrollbar::offset_from_pointer(&target.geom, pointer_y, drag.grab, target.max_offset);
        self.scroll_pane_to(drag.pane, offset);
        self.bars.note(drag.pane, Instant::now());
    }

    fn end_scrollbar_drag(&mut self) {
        let now = Instant::now();
        if let Some(drag) = self.bars.drag.take() {
            self.bars.note(drag.pane, now);
        }
        let id = self
            .scrollbar_at(self.cursor_pos.x, self.cursor_pos.y)
            .map(|(t, _)| t.id);
        self.bars.set_hover(id, now);
        self.request_redraw();
    }

    fn update_scrollbar_hover(&mut self, x: f64, y: f64) {
        let id = self.scrollbar_at(x, y).map(|(t, _)| t.id);
        if self.bars.hover == id {
            return;
        }
        self.bars.set_hover(id, Instant::now());
        self.request_redraw();
    }

    /// The pointer left the window, or the window lost focus. Drop the drag
    /// and start the idle timer.
    pub(crate) fn clear_scrollbar_pointer(&mut self) {
        let hovered = self.bars.hover.take();
        let dragged = self.bars.drag.take().map(|d| d.pane);
        if hovered.is_none() && dragged.is_none() {
            return;
        }
        let now = Instant::now();
        if let Some(id) = dragged.or(hovered) {
            self.bars.note(id, now);
        }
        self.request_redraw();
    }

    /// `Scroll::Delta`, the same call a wheel notch and Shift+Page use.
    fn scroll_pane_by(&mut self, id: u64, delta: i32) {
        if delta == 0 {
            return;
        }
        let Some((ti, pi)) = self.find_pane(id) else {
            return;
        };
        // a track click lands on a whole line: drop smooth scroll's
        // sub-line remainder and any notch still easing
        self.snap_smooth(id);
        self.tabs[ti].panes[pi].session.scroll_display_by(delta);
        self.link_cache.invalidate_pane(id);
        self.request_redraw();
    }

    fn scroll_pane_to(&mut self, id: u64, offset: usize) {
        let Some((ti, pi)) = self.find_pane(id) else {
            return;
        };
        // the thumb names a whole line; an easing wheel notch must not
        // keep moving the view under the drag
        self.drop_smooth(id);
        let changed = self.tabs[ti].panes[pi].session.scroll_display_to(offset);
        if changed {
            self.link_cache.invalidate_pane(id);
            self.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::dpi::PhysicalPosition;

    #[test]
    fn right_and_left_route_apart_and_only_middle_reports_alone() {
        assert_eq!(press_route(MouseButton::Right), Press::Right);
        assert_eq!(press_route(MouseButton::Left), Press::Left);
        assert_eq!(
            press_route(MouseButton::Middle),
            Press::Report(mouse::Btn::Middle)
        );
        assert_eq!(press_route(MouseButton::Back), Press::Ignore);
        assert_eq!(press_route(MouseButton::Forward), Press::Ignore);
        assert_eq!(press_route(MouseButton::Other(7)), Press::Ignore);
        assert_eq!(button_of(MouseButton::Back), None);
        assert_eq!(button_of(MouseButton::Right), Some(mouse::Btn::Right));
    }

    #[test]
    fn a_divider_drag_beats_a_selection_which_beats_a_program_drag() {
        assert_eq!(motion_route(Some(1), true, true), Motion::Divider(1));
        assert_eq!(motion_route(None, true, true), Motion::Select);
        assert_eq!(motion_route(None, false, true), Motion::ProgramDrag);
        assert_eq!(motion_route(None, false, false), Motion::Hover);
    }

    #[test]
    fn edges_beat_dividers_which_beat_links() {
        assert_eq!(
            hover_cursor(Some(ResizeDirection::West), true, None, true),
            CursorIcon::from(ResizeDirection::West)
        );
        assert_eq!(
            hover_cursor(None, true, Some(Orientation::Column), true),
            CursorIcon::NsResize
        );
        assert_eq!(
            hover_cursor(None, true, Some(Orientation::Row), true),
            CursorIcon::EwResize
        );
        assert_eq!(hover_cursor(None, true, None, false), CursorIcon::EwResize);
        assert_eq!(hover_cursor(None, false, None, true), CursorIcon::Pointer);
        assert_eq!(hover_cursor(None, false, None, false), CursorIcon::Default);
    }

    #[test]
    fn click_counts_pick_simple_word_and_line() {
        assert_eq!(selection_type(1), SelectionType::Simple);
        assert_eq!(selection_type(2), SelectionType::Semantic);
        assert_eq!(selection_type(3), SelectionType::Lines);
        assert_eq!(selection_type(0), SelectionType::Simple);
    }

    #[test]
    fn wheel_notches_are_three_lines_and_pixels_divide_by_the_cell() {
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, 1.0), 20.0, 1.0),
            3.0
        );
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, -2.0), 20.0, 1.0),
            -6.0
        );
        let px = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 30.0));
        assert_eq!(wheel_lines(px, 20.0, 1.0), 1.5);
    }

    /// The speed multiplier scales both notches and touchpad pixels; 1.0 is
    /// the historical speed and the sign is preserved.
    #[test]
    fn wheel_speed_multiplier_scales_notches_and_pixels() {
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, 1.0), 20.0, 2.0),
            6.0
        );
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, -1.0), 20.0, 0.5),
            -1.5
        );
        let px = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 30.0));
        assert_eq!(wheel_lines(px, 20.0, 2.0), 3.0);
        // 1.0 leaves the historical values byte for byte
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, 1.0), 20.0, 1.0),
            3.0
        );
    }

    #[test]
    fn sub_line_deltas_accumulate_and_keep_their_sign() {
        let (n, rest) = take_whole_lines(0.0, 0.4);
        assert_eq!(n, 0);
        let (n, rest) = take_whole_lines(rest, 0.7);
        assert_eq!(n, 1);
        assert!((rest - 0.1).abs() < 1e-6);
        let (n, rest) = take_whole_lines(0.0, -2.5);
        assert_eq!(n, -2);
        assert!((rest + 0.5).abs() < 1e-6);
    }

    #[test]
    fn font_zoom_stays_in_range() {
        assert_eq!(zoomed(0.0, 3.0), 3.0);
        assert_eq!(zoomed(24.0, 3.0), 27.0);
        assert_eq!(zoomed(55.0, 3.0), 56.0);
        assert_eq!(zoomed(-6.0, -3.0), -7.0);
    }

    #[test]
    fn the_wheel_over_the_bar_goes_from_tab_to_tab_and_stops_at_the_ends() {
        assert_eq!(tab_by_wheel(1, -1, 4), 2);
        assert_eq!(tab_by_wheel(1, 1, 4), 0);
        assert_eq!(tab_by_wheel(1, 0, 4), 1);
        assert_eq!(tab_by_wheel(3, -1, 4), 3);
        assert_eq!(tab_by_wheel(0, 9, 4), 0);
        assert_eq!(tab_by_wheel(0, -1, 0), 0);
    }

    #[test]
    fn palette_wheel_moves_whole_rows_and_keeps_the_fraction() {
        assert_eq!(
            palette_wheel_rows(MouseScrollDelta::LineDelta(0.0, -1.0)),
            -1.0
        );
        let px = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 45.0));
        assert_eq!(palette_wheel_rows(px), 1.5);
        // down two rows
        assert_eq!(palette_scroll(3, 0.0, -2.0, 10), (5, 0.0));
        // up past the top stops at row 0
        assert_eq!(palette_scroll(1, 0.0, 3.0, 10), (0, 0.0));
        // down past the end stops at the last row
        assert_eq!(palette_scroll(8, 0.0, -5.0, 10), (9, 0.0));
        // at most 12 rows a step
        assert_eq!(palette_scroll(0, 0.0, -40.0, 100), (12, 0.0));
        // half a row waits for the next half
        let (sel, rest) = palette_scroll(4, 0.0, 0.5, 10);
        assert_eq!((sel, rest), (4, 0.5));
        assert_eq!(palette_scroll(sel, rest, 0.5, 10), (3, 0.0));
        // a zero step changes nothing, not even an out-of-range sel
        assert_eq!(palette_scroll(20, 0.25, 0.0, 10), (20, 0.25));
        // a nonzero step that moves no whole row still clamps to the list
        assert_eq!(palette_scroll(20, 0.0, -0.5, 10), (9, -0.5));
    }

    #[test]
    fn a_card_button_does_what_its_key_does() {
        use CardButton::*;
        let row = |editing| [0, 1, 2].map(|place| card_button(place, editing));
        assert_eq!(row(false), [Send, Dismiss, Edit(true)]);
        assert_eq!(row(true), [Send, Edit(false), Newline]);
    }

    #[test]
    fn a_click_answers_no_card_that_just_came_up() {
        use std::time::Duration;
        let t = Instant::now();
        let after = |ms| t + Duration::from_millis(ms);
        assert!(!card_click_counts(None, t), "not drawn yet");
        let paste = card_shown(None, Some(CardKind::Paste), t);
        assert!(!card_click_counts(paste, after(200)));
        assert!(card_click_counts(paste, after(500)));
        // drawing the same card again does not start the wait over
        let paste = card_shown(paste, Some(CardKind::Paste), after(400));
        assert!(card_click_counts(paste, after(500)));
        // a link card over it does
        let link = card_shown(paste, Some(CardKind::Link), after(600));
        assert!(!card_click_counts(link, after(700)));
        assert!(card_click_counts(link, after(1100)));
        // and so does any card after none
        assert_eq!(card_shown(link, None, after(1200)), None);
    }

    #[test]
    fn a_palette_row_runs_only_on_a_release_over_the_pressed_row() {
        let rows = vec![('a', String::new()), ('b', String::new())];
        assert_eq!(palette_release(Some((1, 'b')), Some(1), &rows), Some('b'));
        assert_eq!(palette_release(Some((1, 'b')), Some(0), &rows), None);
        assert_eq!(palette_release(Some((1, 'b')), None, &rows), None);
        assert_eq!(palette_release(None, Some(1), &rows), None);
        // the list was refiltered under the press: same index, other action
        assert_eq!(palette_release(Some((1, 'c')), Some(1), &rows), None);
        assert_eq!(palette_release(Some((2, 'c')), Some(2), &rows), None);
    }
}
