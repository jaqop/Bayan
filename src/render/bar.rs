//! The tab bar, its buttons, tooltips, and the frame around the panes.

use super::*;

impl Renderer {
    /// When the cursor's flight wants its next frame, while there is one.
    pub fn trail_deadline(&self, now: Instant) -> Option<Instant> {
        let trail = self.trail.as_ref()?;
        // a pane that is no longer drawn must not keep the window awake
        (now < trail.at + Trail::LIFE * 2).then_some(trail.next)
    }

    /// A frame is built. A trail it did not draw is over: the cursor was hidden
    /// or scrolled away, and the next frame's time would never move on.
    pub fn trail_frame_done(&mut self) {
        self.trail
            .take_if(|trail| !std::mem::take(&mut trail.drawn));
    }

    /// The cursor is at `to` in the pane `clip`. A step of two cells or less,
    /// which is typing, starts no trail.
    pub(super) fn draw_trail(&mut self, out: &mut Vec<Vertex>, clip: Rect, to: Rect) {
        let now = Instant::now();
        let last = self.trail_cursor.replace((clip, to));
        if let Some((_, from)) = last.filter(|&(pane, _)| pane == clip) {
            let far = |a: i32, b: i32, cell: f32| (a - b).abs() as f32 > cell * 2.5;
            if far(from.0, to.0, self.cell_w) || far(from.1, to.1, self.cell_h) {
                let (at, next) = (now, now);
                self.trail = Some(Trail {
                    from,
                    at,
                    next,
                    drawn: false,
                });
            }
        } else {
            self.trail = None;
        }
        let Some(trail) = &mut self.trail else {
            return;
        };
        let age = now - trail.at;
        if age >= Trail::LIFE {
            self.trail = None;
            return;
        }
        trail.next = now + Trail::FRAME;
        trail.drawn = true;
        let corners = Trail::corners(trail.from, to, age.as_secs_f32());
        let color = c4(self.cursor_color(), 120);
        let ys = corners.map(|c| c[1]);
        let top = ys.iter().copied().fold(f32::MAX, f32::min).round() as i32;
        let end = ys.iter().copied().fold(f32::MIN, f32::max).round() as i32;
        for y in top..end {
            if let Some((x0, x1)) = Trail::span(&corners, y as f32 + 0.5) {
                let (x0, x1) = (x0.round() as i32, x1.round() as i32);
                push_rect(out, clip, x0, y, x1 - x0, 1, color);
            }
        }
    }

    /// Window-level chrome: tab bar and search bar.
    pub fn draw_chrome(
        &mut self,
        out: &mut Vec<Vertex>,
        width: usize,
        height: usize,
        tabs: &[TabInfo],
        corner: Option<Corner>,
        elevated_label: Option<&str>,
    ) {
        let oy = self.tab_bar_h().round() as i32;
        let whole: Rect = (0, 0, width as i32, height as i32);

        match corner {
            Some(Corner::Find {
                query,
                regex,
                count,
            }) => self.draw_find(out, whole, query, regex, &count),
            Some(Corner::Hint(text)) => {
                let pad = self.px(12.0);
                let margin = self.px(pt::MARGIN * 2.0);
                let seg = [Seg::plain(text, self.skin.text)];
                let w = self.measure(&seg, true).ceil() as i32 + pad * 2;
                let (right, free) = self.beside_panel(width as i32);
                let w = w.min(free - margin * 2).max(1);
                let h = self.cell_h.ceil() as i32 + self.px(14.0);
                let (x, y) = (right - margin - w, oy + self.px(pt::MARGIN));
                self.card(out, whole, (x, y, w, h), c4(self.skin.card, 255));
                let inner = (x + pad, y + self.px(7.0), (w - pad * 2).max(1));
                let ink = self.skin.text;
                self.card_line(out, (x, y, w, h), inner, text, ink);
            }
            None => {}
        }

        // the tab bar, drawn last (nothing may bleed into it); hidden bar =
        // no chrome at all, the content owns the full window
        if self.bar_hidden {
            return;
        }
        push_rect(out, whole, 0, 0, width as i32, oy, c4(self.skin.frame, 255));
        let (dim, text) = (self.skin.dim, self.skin.text);
        // the group chip: which group's tabs these are. A click steps to the
        // next group; the amber dot is a tab in ANOTHER group waiting on you,
        // which the bar cannot otherwise show.
        if let (Some(chip), Some((label, elsewhere))) =
            (self.group_chip_rect(width), self.group_chip.clone())
        {
            let (gx, _, gw, _) = chip;
            let r = self.px(pt::SMALL_R);
            self.rounded(out, whole, chip, r, true, c4(self.skin.card, 255));
            let (pad, icon) = (self.px(pt::TAB_PAD), self.px(pt::TAB_ICON));
            let lead = pad + icon + self.px(pt::ICON_GAP);
            let at = crate::lang::lead_x(gx, gw, pad, icon);
            let square = (at, chip.1, icon, chip.3);
            self.draw_icon(out, chip, square, crate::icons::FOLDER, pt::TAB_ICON, dim);
            let dot_room = if elsewhere { self.px(14.0) } else { 0 };
            let label = self.fit_title(&label, text, (gw - lead - pad - dot_room) as f32);
            self.draw_label(out, chip, chip, lead, &label, text, 0);
            if elsewhere {
                self.draw_dot(out, chip, self.skin.warn);
            }
        }
        let titles: Vec<_> = tabs.iter().map(|t| t.title.as_str()).collect();
        let active = tabs.iter().position(|t| t.active).unwrap_or(0);
        let mut tip: Option<(Rect, String)> = None;
        // the administrator mark has its place before the tabs share the bar
        self.badge_w = elevated_label.map_or(0, |label| {
            let seg = [Seg::plain(label, self.skin.warn)];
            self.measure(&seg, false).ceil() as i32
        });
        let shown = self.tab_rects(width, &titles, active);
        self.tabs_hidden = tabs.len() - shown.len();
        self.tabs_end = self.end_of_tabs(width, &shown);
        // out of sight and waiting for an answer: only that is a warning
        let unseen = |i: usize| !shown.iter().any(|&(at, ..)| at == i);
        let calls = (tabs.iter().enumerate()).any(|(i, t)| t.attention && unseen(i));
        for (i, x0, tw) in shown {
            let tab = &tabs[i];
            let face = self.tab_face(x0, tw);
            let hovered = self.hover_tab == Some(i);
            // The tab on screen is the filled one; the others are only text
            // until the pointer is on them.
            let (fill, fg) = match (tab.active, hovered) {
                (true, _) => (Some(self.skin.sel), self.skin.sel_text),
                (_, true) => (Some(self.skin.hover), text),
                _ => (None, dim),
            };
            if let Some(fill) = fill {
                let r = self.px(pt::SMALL_R);
                self.rounded(out, whole, face, r, true, c4(fill, 255));
            }
            let (pad, icon) = (self.px(pt::TAB_PAD), self.px(pt::TAB_ICON));
            let lead = pad + icon + self.px(pt::ICON_GAP);
            let at = crate::lang::lead_x(face.0, face.2, pad, icon);
            let tint = match tab.color.filter(|_| !self.high_contrast) {
                // the tab's own colour is its icon's
                Some(c) => crate::a11y::ensure_contrast(c, fill.unwrap_or(self.skin.frame), 3.0),
                None => fg,
            };
            let square = (at, face.1, icon, face.3);
            self.draw_icon(out, face, square, tab.icon, pt::TAB_ICON, tint);
            // The title gets the pixels between its icon and the status dot
            // or close button, and is fitted by MEASURING the shaped text.
            // the close button takes its place only where it is drawn, so
            // the other tabs give that place to their titles
            let has_close = self.tab_has_close(tw) && (tab.active || hovered);
            let has_dot = tab.attention || tab.busy;
            let avail = self.title_room(tw, has_close, has_dot) as f32;
            let title = self.fit_tab_title(i, &titles, fg, avail);
            if hovered && title != tab.title {
                tip = Some((face, tab.title.clone()));
            }
            self.draw_label(out, face, face, lead, &title, fg, 0);
            if has_close {
                let close = self.tab_close_rect(face);
                self.draw_icon(out, face, close, crate::icons::CLOSE, 13.0, fg);
            }
            // dots: amber attention (a Claude waiting on you) beats busy
            if has_dot {
                let mut before = face;
                let room = self.px(if has_close { pt::CLOSE } else { -2.0 });
                before.2 -= room;
                if crate::lang::rtl() {
                    before.0 += room;
                }
                let ink = if tab.attention {
                    self.skin.warn
                } else {
                    self.skin.accent
                };
                self.draw_dot(out, before, ink);
            }
            // progress: a thin bar along the bottom edge, its track dimmed and
            // its fill at the reported percent (full-width dim = indeterminate)
            if let Some(p) = tab.progress {
                use crate::term::ProgressState::{Error, Indeterminate, Paused};
                let h = self.px(2.0).max(2);
                let (bx, bw) = (face.0 + pad, (face.2 - pad * 2).max(0));
                let by = face.1 + face.3 - h;
                let c = match p.state {
                    // the system gives the selection one ink that shows on it
                    _ if self.high_contrast => fg,
                    Paused => self.skin.warn,
                    Error => self.skin.danger,
                    _ => self.skin.accent,
                };
                push_rect(out, whole, bx, by, bw, h, c4(c, 70));
                let (fill, alpha) = match p.state {
                    Indeterminate => (bw, 140),
                    _ => ((bw as f32 * p.percent as f32 / 100.0).round() as i32, 255),
                };
                let fx = crate::lang::lead_x(bx, bw, 0, fill);
                push_rect(out, whole, fx, by, fill, h, c4(c, alpha));
            }
        }

        // Phase C2: the insertion caret for an engaged tab reorder drag.
        if let Some(x) = self.drag_tab_x {
            let (_, y, _, h) = self.tab_face(0, 0);
            push_rect(out, whole, x - 1, y, 2, h, c4(self.skin.accent, 255));
        }

        // Phase C3a: outline the pane a swap drag would drop onto. Drawn here,
        // after the grid, so the border sits on top of the pane content.
        if let Some((x, y, w, h)) = self.pane_swap_rect {
            let c = c4(self.skin.accent, 255);
            let t = 2;
            push_rect(out, whole, x, y, w, t, c);
            push_rect(out, whole, x, y + h - t, w, t, c);
            push_rect(out, whole, x, y, t, h, c);
            push_rect(out, whole, x + w - t, y, t, h, c);
        }

        // M44: hint-jump chips over link starts, after the grid like the
        // swap outline, anchored through the shaped cell geometry.
        self.draw_hint_chips(out, whole);

        if let Some((anchor, full)) = tip {
            // Phase 3: the truncated tab title feeds the one tooltip
            // system; draw_tip paints it topmost after every overlay.
            self.tip = crate::tooltip::retarget(self.tip.take(), anchor, &full, Instant::now());
        }

        // after the last tab: a new tab, and how many tabs are out of sight
        let [plus, more] = self.tab_controls(width);
        self.draw_bar_button(out, width, plus, crate::icons::PLUS, false);
        if more.2 > 0 {
            let badge = hidden_tabs_badge(self.tabs_hidden);
            let ink = if calls { self.skin.warn } else { dim };
            let seg = [Seg::plain(badge, ink)];
            let tw = self.measure(&seg, false);
            let x = more.0 as f32 + (more.2 as f32 - tw) / 2.0;
            let y = more.1 + (more.3 - self.cell_h.ceil() as i32) / 2;
            self.draw_run(&seg, false, out, whole, x, y, 1.0);
        }

        if let Some(label) = elevated_label {
            let ink = self.skin.warn;
            let tw = self.badge_w;
            let (x, _, _, _) = self.flip(self.tabs_button_rect(width), width);
            let gap = self.px(12.0);
            let left = x - tw - gap;
            // the count of hidden tabs is an empty rect while none is hidden,
            // and an empty rect seen from the other edge is not at zero
            let end = (self.tab_controls(width).into_iter())
                .filter(|r| r.2 > 0)
                .map(|r| self.flip(r, width))
                .map(|(x, _, w, _)| x + w);
            if left >= end.max().unwrap_or(0) + gap {
                let (_, y, _, h) = self.tabs_button_rect(width);
                let spot = self.flip((left, y, tw, h), width);
                self.draw_label(out, whole, spot, 0, label, ink, 0);
            }
        }

        // window controls, drawn by us because the OS title bar is gone
        // (M24): minimise, maximise/restore, close — close hovers red, the
        // one convention nobody should have to learn.
        let marks = [
            (crate::icons::MINIMIZE, 15.0),
            (crate::icons::MAXIMIZE, 12.0),
            (crate::icons::CLOSE, 16.0),
        ];
        for (i, (rect, (mark, size))) in self
            .window_buttons(width)
            .into_iter()
            .zip(marks)
            .enumerate()
        {
            let mut ink = text;
            if self.hover_caption == Some(i) {
                let fill = match (i, self.high_contrast) {
                    (2, false) => {
                        ink = (0xff, 0xff, 0xff);
                        CLOSE_HOVER
                    }
                    (2, true) => {
                        ink = self.skin.sel_text;
                        self.skin.sel
                    }
                    _ => self.skin.hover,
                };
                push_rect(out, whole, rect.0, rect.1, rect.2, rect.3, c4(fill, 255));
            }
            self.draw_icon(out, whole, rect, mark, size, ink);
        }

        let side = if crate::lang::rtl() {
            crate::icons::SIDEBAR_RTL
        } else {
            crate::icons::SIDEBAR
        };
        let buttons = [
            (
                self.tabs_button_rect(width),
                crate::icons::SEARCH,
                self.hover_tabs_button,
            ),
            (
                self.settings_button_rect(width),
                crate::icons::MORE,
                self.hover_gear,
            ),
            (self.side_button_rect(width), side, self.hover_side_button),
        ];
        for (rect, icon, lit) in buttons {
            self.draw_bar_button(out, width, rect, icon, lit);
        }
    }

    /// A button of the bar: its icon, on a soft square under the pointer and
    /// while what it opens is open.
    pub(super) fn draw_bar_button(
        &mut self,
        out: &mut Vec<Vertex>,
        width: usize,
        rect: Rect,
        icon: char,
        lit: bool,
    ) {
        let on = self.side_open && rect == self.side_button_rect(width);
        if lit || on {
            let fill = if on { self.skin.sel } else { self.skin.hover };
            let r = self.px(pt::SMALL_R);
            self.rounded(out, rect, rect, r, true, c4(fill, 255));
        }
        let ink = if on {
            self.skin.sel_text
        } else {
            self.skin.text
        };
        self.draw_icon(out, rect, rect, icon, pt::ICON, ink);
    }

    /// `icon` in the middle of `rect`, `points` big whatever the text around
    /// it: every icon of a menu or a bar has one size.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_icon(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        icon: char,
        points: f32,
        ink: (u8, u8, u8),
    ) {
        let size = (points * self.dpi_scale * self.system_text_scale).round();
        let saved = (self.metrics, self.cell_w, self.cell_h);
        self.metrics = Metrics::new(size, size);
        self.cell_h = size;
        let x = rect.0 + (rect.2 - size as i32) / 2;
        let y = rect.1 + (rect.3 - size as i32) / 2;
        let seg = [Seg::plain(icon.to_string(), ink)];
        self.draw_run(&seg, true, out, clip, x as f32, y, 1.0);
        self.restore_panel(saved);
    }

    /// One line of text, centred in the height of `rect` and `inset` from the
    /// edge where reading starts. It is not cut: fit it first.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_label(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        inset: i32,
        text: &str,
        ink: (u8, u8, u8),
        style: u8,
    ) -> i32 {
        let seg = [Seg {
            text: text.into(),
            fg: ink,
            style,
        }];
        let w = self.measure(&seg, true).ceil() as i32;
        let x = crate::lang::lead_x(rect.0, rect.2, inset, w);
        let y = rect.1 + (rect.3 - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&seg, true, out, clip, x as f32, y, 1.0);
        w
    }

    /// The status dot, at the far end of `rect`.
    pub(super) fn draw_dot(&mut self, out: &mut Vec<Vertex>, rect: Rect, ink: (u8, u8, u8)) {
        let d = self.px(4.0).max(3) * 2 - 1;
        let x = crate::lang::trail_x(rect.0, rect.2, self.px(9.0), d);
        let y = rect.1 + (rect.3 - d) / 2;
        self.rounded(out, rect, (x, y, d, d), d / 2, true, c4(ink, 255));
    }

    /// Where the terminal's sheet is in a window this big, `side` pixels of it
    /// taken by the side panel: under the bar, a margin from the edges, or the
    /// whole window while the bar is hidden.
    pub fn sheet_rect(&self, fw: i32, fh: i32, side: i32) -> Rect {
        let x = if crate::lang::rtl() { 0 } else { side };
        if self.bar_hidden {
            return (x, 0, (fw - side).max(1), fh.max(1));
        }
        let (m, top) = (self.px(pt::MARGIN), self.tab_bar_h().round() as i32);
        // beside the panel its own padding is margin enough
        let (lead, trail) = match (side > 0, crate::lang::rtl()) {
            (false, _) => (m, m),
            (true, false) => (0, m),
            (true, true) => (m, 0),
        };
        let w = fw - side - lead - trail;
        (x + lead, top, w.max(1), (fh - top - m).max(1))
    }

    /// The window's frame around the terminal: everything outside `sheet`,
    /// and the sheet's corners. Drawn over the panes' ground, which is the
    /// colour the frame was cleared to. With transparency on that ground is
    /// what shows the desktop, so this is also what keeps the rest solid.
    pub fn draw_frame(&mut self, out: &mut Vec<Vertex>, fw: i32, fh: i32, sheet: Rect) {
        if self.bar_hidden {
            return;
        }
        let whole = (0, 0, fw, fh);
        let (x, y, w, h) = sheet;
        let color = c4(self.skin.frame, 255);
        for strip in [
            (0, 0, fw, y),
            (0, y + h, fw, fh - y - h),
            (0, y, x, h),
            (x + w, y, fw - x - w, h),
        ] {
            push_rect(out, whole, strip.0, strip.1, strip.2, strip.3, color);
        }
        let r = self.card_r().min(w / 2).min(h / 2);
        let d = 2 * r.max(0) as u32;
        if let Some(e) = (d > 0).then(|| self.atlas.drawn(NOTCH, d, d, 0)).flatten() {
            let (um, vm) = ((e.u0 + e.u1) / 2.0, (e.v0 + e.v1) / 2.0);
            let side = r as f32;
            for (cx, u0, u1) in [(x, e.u0, um), (x + w - r, um, e.u1)] {
                for (cy, v0, v1) in [(y, e.v0, vm), (y + h - r, vm, e.v1)] {
                    let (cx, cy) = (cx as f32, cy as f32);
                    push_quad(
                        out, whole, cx, cy, side, side, e.layer, u0, v0, u1, v1, color,
                    );
                }
            }
        }
        if self.high_contrast {
            // the system gives both the same colour: a line between them
            let line = c4(self.skin.line, 255);
            push_rect(out, whole, x, y, w, 1, line);
            push_rect(out, whole, x, y + h - 1, w, 1, line);
            push_rect(out, whole, x, y, 1, h, line);
            push_rect(out, whole, x + w - 1, y, 1, h, line);
        }
    }

    /// Width of one caption button. Windows uses 46dip; match it so the
    /// controls feel native even though we draw them.
    pub fn caption_btn_w(&self) -> i32 {
        self.px(46.0 * self.system_text_scale.max(1.0))
    }

    /// The bar is laid out left to right, and read right to left in Arabic:
    /// the same rect seen from the other edge. Its own inverse.
    pub(super) fn flip(&self, (x, y, w, h): Rect, width: usize) -> Rect {
        if crate::lang::rtl() {
            (width as i32 - x - w, y, w, h)
        } else {
            (x, y, w, h)
        }
    }

    /// A square button of the bar whose near edge is `x` from its start.
    pub(super) fn bar_button(&self, x: i32, width: usize) -> Rect {
        let (w, h) = (self.bar_button_w(), self.tab_h());
        let oy = self.tab_bar_h().round() as i32;
        self.flip((x, (oy - h) / 2, w, h), width)
    }

    pub(super) fn bar_button_w(&self) -> i32 {
        self.px(pt::BUTTON * self.system_text_scale.max(1.0))
    }

    /// The height of a tab and of the bar's buttons.
    pub(super) fn tab_h(&self) -> i32 {
        let line = (self.ui_cell_h() + 8.0 * self.dpi_scale) as i32;
        self.px(pt::TAB_H).max(line)
    }

    /// New tab, and the list of all tabs. The second is there only while some
    /// tab is out of sight. Both follow the last tab `draw_chrome` drew, so
    /// hits and drawing agree.
    pub fn tab_controls(&self, width: usize) -> [Rect; 2] {
        let start = self.tabs_end.max(self.tabs_x0(width));
        let plus = self.bar_button(start, width);
        let more = if self.tabs_hidden > 0 {
            self.bar_button(start + self.bar_button_w(), width)
        } else {
            (0, 0, 0, 0)
        };
        [plus, more]
    }

    pub fn tab_control_hit(&self, width: usize, px: f64, py: f64) -> Option<usize> {
        if self.bar_hidden {
            return None;
        }
        crate::chrome::rect_at(&self.tab_controls(width), px, py)
    }

    /// Where the shown tabs end, from the bar's start.
    pub(super) fn end_of_tabs(&self, width: usize, shown: &[(usize, i32, i32)]) -> i32 {
        shown.last().map_or(0, |&(_, x, w)| {
            let (x, _, w, _) = self.flip((x, 0, w, 0), width);
            x + w
        })
    }

    /// The longest prefix of `title` (with "…" when cut) whose shaped width
    /// fits `avail` pixels. Measured, not counted, so it holds for any font.
    ///
    /// The cut is on a grapheme boundary: a tashkeel or other combining mark
    /// stays with its letter, or the whole cluster is dropped. The result is
    /// cached by `(title, avail)` so a still frame does not walk prefixes
    /// back into the shaped-run cache. The search itself is binary over
    /// those clusters.
    pub(super) fn fit_title(&mut self, title: &str, fg: (u8, u8, u8), avail: f32) -> String {
        let key = (title.to_string(), avail.to_bits());
        if let Some(hit) = self.title_fit.get(&key) {
            return hit.clone();
        }
        let fitted = self.fit_title_uncached(title, fg, avail);
        self.keep_fit(key, &fitted);
        fitted
    }

    /// A tab can hold two entries, and a wide screen shows some seventy tabs:
    /// fewer places than that would empty the cache on every draw.
    pub(super) fn keep_fit(&mut self, key: (String, u32), fitted: &str) {
        if self.title_fit.len() >= 256 {
            self.title_fit.clear();
        }
        self.title_fit.insert(key, fitted.to_string());
    }

    /// A tab's title in `avail` pixels. A cut keeps its start, unless another
    /// tab would then read the same: `project-folder-1` and `project-folder-2`
    /// become `…folder-1` and `…folder-2`.
    pub(super) fn fit_tab_title(
        &mut self,
        tab: usize,
        titles: &[&str],
        fg: (u8, u8, u8),
        avail: f32,
    ) -> String {
        let title = titles[tab];
        let cut = self.fit_title(title, fg, avail);
        // it fits, also when its own last character is an ellipsis
        if cut == title {
            return cut;
        }
        let Some(differs) = differs_after(title, cut.strip_suffix('…'), titles) else {
            return cut;
        };
        // no title holds a NUL, so this key is never a plain title's
        let key = (format!("{title}\0{differs}"), avail.to_bits());
        if let Some(hit) = self.title_fit.get(&key) {
            return hit.clone();
        }
        let chars: Vec<char> = title.chars().collect();
        let from = |start: usize| -> String { ['…'].iter().chain(&chars[start..]).collect() };
        let mut starts = cluster_ends(&chars);
        starts.retain(|&at| at <= differs);
        // the later the start, the narrower: the first one that fits
        let first = starts.partition_point(|&at| {
            self.measure(&[Seg::plain(from(at).as_str(), fg)], true) > avail
        });
        let fitted = match starts.get(first) {
            Some(&at) => from(at),
            None => self.fit_title_uncached(&from(differs), fg, avail),
        };
        self.keep_fit(key, &fitted);
        fitted
    }

    pub(super) fn fit_title_uncached(
        &mut self,
        title: &str,
        fg: (u8, u8, u8),
        avail: f32,
    ) -> String {
        if title.is_empty() {
            return String::new();
        }
        if self.measure(&[Seg::plain(title, fg)], true) <= avail {
            return title.to_string();
        }
        let chars: Vec<char> = title.chars().collect();
        let ends = cluster_ends(&chars);
        // the full string already failed, so the last cluster (the whole
        // title) is not a candidate
        let last = ends.len().saturating_sub(1);
        let mut lo = 0usize;
        let mut hi = last;
        let mut best: Option<usize> = None;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let k = ends[mid];
            let cut: String = chars[..k].iter().chain(std::iter::once(&'…')).collect();
            if self.measure(&[Seg::plain(cut, fg)], true) <= avail {
                best = Some(mid);
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        match best {
            Some(i) => chars[..ends[i]]
                .iter()
                .chain(std::iter::once(&'…'))
                .collect(),
            None => String::new(),
        }
    }

    /// Phase 3: the one hover tooltip, drawn topmost after every overlay.
    /// Opaque surface, window-clamped, reading-direction aligned; shows
    /// only once the pure delay decision says the hover has rested.
    pub fn draw_tip(&mut self, out: &mut Vec<Vertex>, fw: usize, fh: usize) {
        let Some(tip) = self.tip.clone() else {
            return;
        };
        if !crate::tooltip::visible(&tip, Instant::now()) {
            return;
        }
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let tip_fg = self.skin.text;
        let avail = (fw as f32 - 24.0).max(40.0);
        let shown = self.fit_title(&tip.text, tip_fg, avail);
        let segs = [Seg::plain(shown, tip_fg)];
        let tw = self.measure(&segs, true);
        let pad = 8;
        let w = tw.ceil() as i32 + pad * 2;
        let h = self.cell_h.ceil() as i32 + 10;
        let (x, y) = crate::tooltip::place(
            tip.anchor,
            (w, h),
            (fw as i32, fh as i32),
            crate::lang::rtl(),
        );
        let (fill, r) = (c4(self.skin.card, 255), self.card_r() / 2);
        let edge = c4(self.skin.line, 255);
        self.rounded(out, whole, (x - 1, y - 1, w + 2, h + 2), r + 1, true, edge);
        self.rounded(out, whole, (x, y, w, h), r, true, fill);
        let tx = crate::lang::lead_x(x, w, pad, tw.ceil() as i32);
        self.draw_run(&segs, true, out, whole, tx as f32, y + 4, 1.0);
    }

    /// M44: one chip per hint label at the first cell of what it stands for.
    /// The chips lie on the grid, so they are placed and sized by the
    /// terminal's cell, not the chrome's. The anchor comes
    /// from the shaped cell geometry the hit-test uses, so an RTL row lands on
    /// the glyph; a grid row falls back to column-exact math. Nothing is drawn
    /// while `hint_chips` is empty, so an idle frame pays nothing (M14).
    pub(super) fn draw_hint_chips(&mut self, out: &mut Vec<Vertex>, whole: Rect) {
        if self.hint_chips.is_empty() {
            return;
        }
        let drawing_chrome = self.ui_text;
        self.use_ui_metrics(false);
        let chips = self.hint_chips.clone();
        for (pane, row, col, label, copies) in chips {
            // a reflowed paragraph can have put the cell in another place
            let (row, col) = self
                .flow_cells
                .get(&(pane, row, col))
                .copied()
                .filter(|&(row, _)| row != crate::scroll::PEEK_ROW)
                .unwrap_or((row, col));
            let x = self
                .cell_geometry
                .get(&(pane, row, col))
                .and_then(|g| g.first().map(|b| b.0))
                .unwrap_or(pane.0 + (col as f32 * self.cell_w).round() as i32);
            let y = pane.1 + (row as f32 * self.cell_h).round() as i32;
            // Dark letters on a filled chip, so a label stands out from the
            // text beside it. One that opens a link has the colour of links.
            let ink = self.skin.card;
            let fill = if copies {
                self.skin.text
            } else {
                self.link_ink()
            };
            let segs = [Seg::plain(label, ink)];
            let tw = self.measure(&segs, true);
            let pad = 3;
            let w = tw.ceil() as i32 + pad * 2;
            let h = self.cell_h.ceil() as i32;
            push_rect(out, whole, x, y, w, h, c4(fill, 255));
            self.draw_run(&segs, true, out, whole, (x + pad) as f32, y, 1.0);
        }
        self.use_ui_metrics(drawing_chrome);
    }

    /// The part of a tab's slot that is drawn: a gap is left to the next one.
    pub(super) fn tab_face(&self, x: i32, w: i32) -> Rect {
        let (h, gap) = (self.tab_h(), self.px(pt::TAB_GAP));
        let oy = self.tab_bar_h().round() as i32;
        let x = if crate::lang::rtl() { x + gap } else { x };
        (x, (oy - h) / 2, (w - gap).max(0), h)
    }

    /// A 24 by 24 logical minimum hit target, at the tab's far end.
    pub(super) fn tab_close_rect(&self, (x, y, w, h): Rect) -> Rect {
        let side = self.px(pt::CLOSE);
        let at = crate::lang::trail_x(x, w, self.px(4.0), side);
        (at, y + (h - side) / 2, side, side)
    }

    /// Too narrow for a usable close button: the keyboard still closes it.
    pub(super) fn tab_has_close(&self, tw: i32) -> bool {
        tw >= self.px(pt::CLOSE * 3.0)
    }

    /// Pixels the title may take in a tab whose slot is `tw` wide. Drawing and
    /// the tab-title test both ask here, so the numbers cannot drift apart.
    pub(super) fn title_room(&self, tw: i32, has_close: bool, has_dot: bool) -> i32 {
        let lead = pt::TAB_PAD + pt::TAB_ICON + pt::ICON_GAP;
        let close = if has_close {
            pt::CLOSE + 6.0
        } else {
            pt::TAB_PAD
        };
        // with no close button the dot sits in the padding at the tab's end
        let dot = match (has_dot, has_close) {
            (true, true) => 14.0,
            (true, false) => 9.0,
            _ => 0.0,
        };
        (tw - self.px(pt::TAB_GAP) - self.px(lead + close + dot)).max(0)
    }

    /// Close-button rects for each visible tab (same geometry as the draw loop).
    pub fn tab_close_rects(
        &self,
        width: usize,
        titles: &[&str],
        active: usize,
    ) -> Vec<(usize, Rect)> {
        if self.bar_hidden {
            return Vec::new();
        }
        self.tab_rects(width, titles, active)
            .into_iter()
            .filter(|&(_, _, tw)| self.tab_has_close(tw))
            .map(|(i, x, tw)| (i, self.tab_close_rect(self.tab_face(x, tw))))
            .collect()
    }

    /// Tab index whose close control contains (px, py).
    pub fn tab_close_at(
        &self,
        width: usize,
        titles: &[&str],
        active: usize,
        px: f64,
        py: f64,
    ) -> Option<usize> {
        self.tab_close_rects(width, titles, active)
            .into_iter()
            .find_map(|(i, r)| rect_hit(r, px, py).then_some(i))
    }

    /// A shared viewport for rendering and hit testing. Keep the active tab
    /// visible, then fit its neighbours without entering the controls area.
    pub fn tab_rects(
        &self,
        width: usize,
        titles: &[&str],
        active: usize,
    ) -> Vec<(usize, i32, i32)> {
        if titles.is_empty() {
            return Vec::new();
        }
        let active = active.min(titles.len() - 1);
        let x0 = self.tabs_x0(width);
        // room for the new-tab button and the count of tabs out of sight, the
        // administrator mark, then a strip to drag the window by
        let controls = self.bar_button_w() * 2 + self.px(24.0) + self.badge_w;
        let (search, _, _, _) = self.flip(self.tabs_button_rect(width), width);
        let floor = |i: usize| self.tab_floor(i == active);
        // a narrow window gives up the strip before the tab it is about
        let least = floor(active).min(search - x0 - self.bar_button_w() * 2);
        let available = (search - controls - x0).max(least).max(1);
        // which tabs fit at their narrowest, from the active one outwards
        let mut start = active;
        let mut used = floor(active).min(available);
        while start > 0 && used + floor(start - 1) <= available {
            start -= 1;
            used += floor(start);
        }
        let mut end = active + 1;
        while end < titles.len() && used + floor(end) <= available {
            used += floor(end);
            end += 1;
        }
        // then they share the bar: long ones give way first. The close
        // button of the active one is outside its share, so that its title
        // is not the shortest.
        let close = self.px(pt::CLOSE).min(available / 2);
        let wants: Vec<(i32, i32)> = (start..end)
            .map(|i| match i == active {
                true => (floor(i) - close, self.tab_width(titles[i]) - close),
                false => (floor(i), self.tab_width(titles[i])),
            })
            .collect();
        let mut x = 0;
        let mut rects = Vec::new();
        for (i, w) in (start..end).zip(share_bar(&wants, (available - close).max(1))) {
            let w = if i == active { w + close } else { w };
            rects.push((i, self.flip((x0 + x, 0, w, 0), width).0, w));
            x += w;
        }
        rects
    }

    /// minimise, maximise, close: from the middle of the bar to its far end.
    pub fn window_buttons(&self, width: usize) -> [Rect; 3] {
        let oy = self.tab_bar_h().round() as i32;
        let w = self.caption_btn_w();
        let end = width as i32;
        [3, 2, 1].map(|n| self.flip((end - n * w, 0, w, oy), width))
    }

    /// The menu button, beside the window's own.
    pub fn settings_button_rect(&self, width: usize) -> Rect {
        let x = width as i32 - 3 * self.caption_btn_w() - self.px(8.0) - self.bar_button_w();
        self.bar_button(x, width)
    }

    /// The search button, before the menu's.
    pub fn tabs_button_rect(&self, width: usize) -> Rect {
        let x = width as i32 - 3 * self.caption_btn_w() - self.px(8.0) - 2 * self.bar_button_w();
        self.bar_button(x, width)
    }

    /// The search button, hidden together with the tab bar.
    pub fn tabs_button_hit(&self, width: usize, px: f64, py: f64) -> bool {
        if self.bar_hidden {
            return false;
        }
        rect_hit(self.tabs_button_rect(width), px, py)
    }

    /// Is (px, py) on the settings-gear button? Never while the bar is
    /// hidden (the gear hides with it; Ctrl+, still opens the panel).
    pub fn settings_button_hit(&self, width: usize, px: f64, py: f64) -> bool {
        if self.bar_hidden {
            return false;
        }
        rect_hit(self.settings_button_rect(width), px, py)
    }
}
