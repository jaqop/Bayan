//! Cards and dialogs: shortcuts, closing, pasting, errors, links, search.

use super::*;

impl Renderer {
    /// Geometry of the shortcuts editor: one column of clickable rows, which
    /// scrolls when the window is too short for all of them. Draw and hit-test
    /// agree.
    pub fn shortcuts_layout(&self, fw: usize, fh: usize, n: usize) -> ShortcutsLayout {
        let (fw, fh) = (fw as i32, fh as i32);
        let bar = self.tab_bar_h() as i32;
        let gap = self.px(12.0);
        let line = self.ui_cell_h().ceil() as i32;
        let rowh = line + self.px(16.0);
        let most = (fh - bar - 2 * gap).max(1);
        let head_h = self.em(56.0).min(most / 4);
        let foot_h = (line + self.px(18.0)).min(most / 4);
        let all = rowh * n as i32;
        let w = self.em(620.0).min(fw - 2 * gap).max(1);
        let h = (head_h + all + foot_h).min(self.em(640.0)).min(most);
        let card = ((fw - w) / 2, bar + (fh - bar - h) / 2, w, h);
        let view = (card.0, card.1 + head_h, w, (h - head_h - foot_h).max(1));
        let scroll_max = (all - view.3).max(0);
        let scroll = self.shortcuts_scroll.clamp(0, scroll_max);
        let edge = self.px(10.0);
        let rows = (0..n as i32)
            .map(|i| {
                (
                    view.0 + edge,
                    view.1 + rowh * i - scroll,
                    w - 2 * edge,
                    rowh,
                )
            })
            .collect();
        ShortcutsLayout {
            card,
            rowh,
            view,
            rows,
            scroll_max,
            scroll,
        }
    }

    /// Scroll the shortcuts by `rows`, from where they are.
    pub fn scroll_shortcuts(&mut self, (fw, fh): (usize, usize), n: usize, rows: i32) {
        let lay = self.shortcuts_layout(fw, fh, n);
        let to = lay.scroll.saturating_add(rows.saturating_mul(lay.rowh));
        self.shortcuts_scroll = to.clamp(0, lay.scroll_max);
    }

    /// Scroll just far enough to see row `i`.
    pub fn reveal_shortcut(&mut self, (fw, fh): (usize, usize), n: usize, i: usize) {
        let lay = self.shortcuts_layout(fw, fh, n);
        let top = i as i32 * lay.rowh;
        let low = top + lay.rowh - lay.view.3;
        self.shortcuts_scroll = lay.scroll.max(low).min(top).clamp(0, lay.scroll_max);
    }

    /// The shortcuts editor: what a key does at the edge where reading
    /// starts, the key itself as keycaps at the other. The selected row is
    /// filled; a capturing row swaps its keycaps for "press the new chord".
    #[allow(clippy::too_many_arguments)]
    pub fn draw_shortcuts(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        rows: &[ShortcutRow],
        sel: usize,
        capturing: bool,
        flash: Option<&str>,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let lay = self.shortcuts_layout(fw, fh, rows.len());
        let skin = self.skin;
        let (x, y, w, h) = lay.card;
        self.dialog(out, whole, lay.card);

        let icon = self.em(18.0);
        let pad = self.px(pt::CARD_PAD);
        let clip = lay.view;
        let head_h = clip.1 - y;
        let head = (x + pad, y, w - pad * 2, head_h);
        let at = crate::lang::lead_x(head.0, head.2, 0, icon);
        let (mark, size) = (crate::icons::KEYBOARD, 18.0);
        self.draw_icon(out, whole, (at, y, icon, head_h), mark, size, skin.accent);
        let title = crate::lang::tr("الاختصارات", "Shortcuts");
        let inset = icon + self.px(10.0);
        self.draw_label(out, whole, head, inset, title, skin.text, ST_BOLD);

        let (inset, gap, cap_pad) = (self.px(12.0), self.px(5.0), self.px(8.0));
        let cap_h = (self.cell_h.ceil() as i32 + self.px(4.0)).min(lay.rowh - 2);
        for (i, row) in rows.iter().enumerate() {
            let strip @ (rx, ry, rw, rh) = lay.rows[i];
            if ry + rh <= clip.1 || ry >= clip.1 + clip.3 {
                continue;
            }
            let selected = i == sel;
            if selected {
                let r = self.px(pt::SMALL_R);
                let pill = (rx, ry + 1, rw, rh - 2);
                self.rounded(out, clip, pill, r, true, c4(skin.sel, 255));
            }
            let ink = if selected { skin.sel_text } else { skin.text };
            let used = if selected && capturing {
                let prompt = crate::lang::tr("اضغط الاختصار الجديد…", "Press the new shortcut…");
                let warn = if self.high_contrast { ink } else { skin.warn };
                let seg = [Seg {
                    text: prompt.into(),
                    fg: warn,
                    style: ST_BOLD,
                }];
                let fit = self.squeeze(&seg, rw / 2);
                let pw = (self.measure(&seg, true) * fit).ceil() as i32;
                let px = crate::lang::trail_x(rx, rw, inset, pw);
                let ty = ry + (rh - self.cell_h.ceil() as i32) / 2;
                self.draw_run(&seg, true, out, clip, px as f32, ty, fit);
                pw
            } else {
                // one keycap per key, in the order they are pressed, which
                // is left to right in every language
                let color = if row.custom { skin.accent } else { skin.text };
                let caps: Vec<([Seg; 1], i32)> = (row.chord.split('+'))
                    .map(|key| {
                        let seg = [Seg::plain(key, color)];
                        let w = self.measure(&seg, false).ceil() as i32 + cap_pad * 2;
                        (seg, w.max(cap_h))
                    })
                    .collect();
                let all = caps.iter().map(|c| c.1 + gap).sum::<i32>() - gap;
                let mut cx = crate::lang::trail_x(rx, rw, inset, all);
                let cy = ry + (rh - cap_h) / 2;
                let r = self.px(5.0);
                for (seg, cw) in &caps {
                    let edge = (cx, cy, *cw, cap_h);
                    self.rounded(out, clip, edge, r, true, c4(skin.line, 255));
                    let face = (cx + 1, cy + 1, cw - 2, cap_h - 2);
                    self.rounded(out, clip, face, r - 1, true, c4(skin.raise, 255));
                    let tw = self.measure(seg, false);
                    let tx = cx as f32 + (*cw as f32 - tw) / 2.0;
                    let ty = cy + (cap_h - self.cell_h.ceil() as i32) / 2;
                    self.draw_run(seg, false, out, clip, tx.round(), ty, 1.0);
                    cx += cw + gap;
                }
                all
            };
            let room = (rw - inset * 2 - used - self.px(16.0)).max(0);
            let label = self.fit_title(&row.label, ink, room as f32);
            self.draw_label(out, clip, strip, inset, &label, ink, 0);
        }

        self.page_thumb(out, clip, lay.scroll, lay.scroll_max);

        // what a refused chord ran into, or the keys of this card
        let keys = crate::lang::tr(
            "Enter تغيير · Delete افتراضي · Esc إغلاق",
            "Enter change · Delete default · Esc close",
        );
        let (text, color) = match flash {
            Some(f) => (f.to_string(), skin.warn),
            None => (crate::lang::keys_line(keys), skin.dim),
        };
        let top = clip.1 + clip.3;
        push_rect(out, whole, x + 1, top, w - 2, 1, c4(skin.line, 255));
        let ty = top + (y + h - top - self.cell_h.ceil() as i32) / 2;
        self.card_line(out, whole, (x + pad, ty, w - pad * 2), &text, color);
    }

    /// Corner radius of a card. What sits inside one takes less.
    pub(super) fn card_r(&self) -> i32 {
        self.px(pt::CARD_R)
    }

    /// Corners of radius `r`, for closures that cannot borrow the renderer.
    pub(super) fn disc(&mut self, r: i32) -> Disc {
        let d = 2 * r.max(0) as u32;
        let entry = (d > 0).then(|| self.atlas.drawn(DISC, d, d, 0)).flatten();
        Disc { r, entry }
    }

    /// [`Disc::fill`] with a radius the rect has room for.
    pub(super) fn rounded(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        r: i32,
        bottom: bool,
        color: [f32; 4],
    ) {
        self.disc(r.min(rect.2 / 2).min(rect.3 / 2))
            .fill(out, clip, rect, bottom, color);
    }

    /// The ground of one row of a list, and the inks of its text: the main
    /// one and the softer one.
    pub(super) fn list_row(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        row: Rect,
        picked: bool,
    ) -> (crate::skin::Rgb, crate::skin::Rgb) {
        if !picked {
            return (self.skin.text, self.skin.dim);
        }
        let r = self.px(pt::SMALL_R);
        self.rounded(out, clip, row, r, true, c4(self.skin.sel, 255));
        if self.high_contrast {
            (self.skin.sel_text, self.skin.sel_text)
        } else {
            (self.skin.sel_text, self.skin.dim)
        }
    }

    /// A floating card: a soft shadow, a one-pixel edge, and the fill.
    pub(super) fn card(&mut self, out: &mut Vec<Vertex>, whole: Rect, rect: Rect, fill: [f32; 4]) {
        let (x, y, w, h) = rect;
        let r = self.card_r();
        // A shadow that fades out: rings of the same faint black, each wider
        // than the last and a little lower than the card.
        let alpha = if crate::theme::title_bar_dark_for(self.skin.card) {
            14
        } else {
            6
        };
        for i in (1..=6).rev() {
            let g = (i as f32 * 2.0 * self.dpi_scale).round() as i32;
            let rect = (x - g, y - g + self.px(4.0), w + 2 * g, h + 2 * g);
            self.rounded(out, whole, rect, r + g, true, c4((0, 0, 0), alpha));
        }
        let edge = c4(self.skin.line, 255);
        self.rounded(out, whole, (x - 1, y - 1, w + 2, h + 2), r + 1, true, edge);
        self.rounded(out, whole, rect, r, true, fill);
    }

    /// A card that asks or tells something, over a dimmed window.
    pub(super) fn dialog(&mut self, out: &mut Vec<Vertex>, whole: Rect, rect: Rect) {
        push_rect(out, whole, 0, 0, whole.2, whole.3, c4((0, 0, 0), 130));
        self.card(out, whole, rect, c4(self.skin.card, 255));
    }

    /// The first line of a dialog: what kind of card it is as an icon, and
    /// its title, from the edge where reading starts. `(x, y, w)` is the room.
    pub(super) fn dialog_title(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        (x, y, w): (i32, i32, i32),
        (icon, ink): (char, (u8, u8, u8)),
        title: &str,
    ) {
        let (size, line) = (self.em(18.0), self.dialog_title_h());
        let at = crate::lang::lead_x(x, w, 0, size);
        self.draw_icon(out, clip, (at, y, size, line), icon, 18.0, ink);
        let saved = self.apply_panel_fit(DIALOG_TITLE);
        let seg = [Seg {
            text: title.into(),
            fg: self.skin.text,
            style: ST_BOLD,
        }];
        let inset = size + self.px(10.0);
        let fit = self.squeeze(&seg, w - inset);
        let tw = (self.measure(&seg, true) * fit).ceil() as i32;
        let tx = crate::lang::lead_x(x, w, inset, tw);
        let ty = y + (line - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&seg, true, out, clip, tx as f32, ty, fit);
        self.restore_panel(saved);
    }

    pub(super) fn dialog_title_h(&self) -> i32 {
        (self.ui_cell_h() * DIALOG_TITLE).ceil() as i32
    }

    /// The room a dialog's title takes, its icon included.
    pub(super) fn dialog_title_w(&mut self, title: &str) -> i32 {
        let saved = self.apply_panel_fit(DIALOG_TITLE);
        let seg = [Seg {
            text: title.into(),
            fg: self.skin.text,
            style: ST_BOLD,
        }];
        let w = self.measure(&seg, true).ceil() as i32;
        self.restore_panel(saved);
        w + self.em(18.0) + self.px(10.0)
    }

    /// One line of a card, whole: from the edge where reading starts, and
    /// narrowed when the card has no room for it.
    pub(super) fn card_line(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        (x, y, w): (i32, i32, i32),
        text: &str,
        ink: (u8, u8, u8),
    ) {
        let seg = [Seg::plain(text, ink)];
        let fit = self.squeeze(&seg, w);
        let tw = (self.measure(&seg, true) * fit).ceil() as i32;
        let x = crate::lang::lead_x(x, w, 0, tw);
        self.draw_run(&seg, true, out, clip, x as f32, y, fit);
    }

    /// The box on a card that quotes a program or a path, in the terminal's
    /// own type and on its own ground. Commands and paths read left to right
    /// whatever the interface's language is; a line of Arabic does not.
    /// `whole` draws a line with no room for it small instead of cutting it:
    /// what a card asks about, down to its last letter.
    pub(super) fn quote(
        &mut self,
        out: &mut Vec<Vertex>,
        rect: Rect,
        lines: &[(String, (u8, u8, u8))],
        whole: bool,
    ) {
        let (x, y, w, _) = rect;
        let r = self.px(pt::SMALL_R);
        self.rounded(out, rect, rect, r, true, c4(self.skin.line, 255));
        let inner = (x + 1, y + 1, w - 2, rect.3 - 2);
        self.rounded(out, inner, inner, r - 1, true, c4(self.skin.sheet, 255));
        let (pad, line) = (self.px(QUOTE_PAD), self.cell_h.ceil() as i32);
        let clip = (x + pad, y, (w - pad * 2).max(1), rect.3);
        for (i, (text, ink)) in lines.iter().enumerate() {
            let mut seg = [Seg {
                text: text.clone(),
                fg: *ink,
                style: ST_MONO,
            }];
            // A fingerprint cut short cannot be compared: one word is small,
            // but whole. Any other line that goes on says so.
            let chars: Vec<char> = text.chars().collect();
            let whole = whole || (chars.len() <= 80 && !text.contains(char::is_whitespace));
            let mut keep = chars.len();
            let mut tw = self.measure(&seg, true).ceil() as i32;
            while !whole && tw > clip.2 && keep > 0 {
                keep = (keep * clip.2 as usize / tw as usize).min(keep - 1);
                while keep > 0 && is_combining_mark(chars[keep]) {
                    keep -= 1;
                }
                seg[0].text = chars[..keep].iter().chain(&['…']).collect();
                tw = self.measure(&seg, true).ceil() as i32;
            }
            let fit = self.squeeze(&seg, clip.2);
            let tw = (tw as f32 * fit).ceil() as i32;
            let first = text.chars().find(|c| c.is_alphabetic());
            let at = if first.is_some_and(is_rtl) {
                clip.0 + clip.2 - tw
            } else {
                clip.0
            };
            let top = y + pad + i as i32 * line;
            self.draw_run(&seg, true, out, clip, at as f32, top, fit);
        }
    }

    pub(super) fn quoted_w(&mut self, text: &str, ink: (u8, u8, u8)) -> i32 {
        let seg = [Seg {
            text: text.into(),
            fg: ink,
            style: ST_MONO,
        }];
        self.measure(&seg, true).ceil() as i32
    }

    pub(super) fn quote_h(&self, lines: usize) -> i32 {
        self.px(QUOTE_PAD) * 2 + self.cell_h.ceil() as i32 * lines as i32
    }

    /// The close guard (same family as the paste guard): a pane or the
    /// window is about to close while a command still runs — confirm.
    pub fn draw_close_guard(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        msg: &str,
        can_keep: bool,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let layout = self.close_guard_layout(fw, fh, can_keep);
        self.dialog(out, whole, layout.card);
        let (x, y, w, h) = layout.text;
        let icon = (crate::icons::WARN, self.skin.warn);
        let room = (w - self.em(18.0) - self.px(10.0)) as f32 / DIALOG_TITLE;
        let msg = self.guard_label(msg, room.max(1.0));
        self.dialog_title(out, layout.text, (x, y, w), icon, &msg);
        let note = if can_keep {
            keep_note()
        } else {
            crate::lang::tr(
                "الإغلاق سيوقف الأوامر الجارية.",
                "Closing stops the running commands.",
            )
        };
        let top = self.dialog_title_h() + self.px(8.0);
        if h >= top + self.cell_h.ceil() as i32 {
            let ink = self.skin.dim;
            self.card_line(out, layout.text, (x, y + top, w), note, ink);
        }
        let [run, close, keep] = keep_card_labels();
        let two = [
            crate::lang::tr("إغلاق · Enter", "Close · Enter").to_string(),
            crate::lang::tr("إبقاء · Esc", "Keep · Esc").to_string(),
        ];
        let [close, keep] = if can_keep { [close, keep] } else { two };
        for (rect, label, role) in [
            (layout.run, run, Role::Main),
            (layout.close, close, Role::Danger),
            (layout.keep, keep, Role::Plain),
        ] {
            if rect.2 == 0 {
                continue;
            }
            self.draw_button(out, whole, rect, &label, role, false);
        }
    }

    /// A button of a card. The one that does what the card asks about is
    /// filled, in the accent or in red; the others are quiet.
    pub(super) fn draw_button(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        label: &str,
        role: Role,
        lit: bool,
    ) {
        let white = (0xff, 0xff, 0xff);
        let (fill, ink) = match role {
            _ if self.high_contrast && lit => (self.skin.sel, self.skin.sel_text),
            _ if self.high_contrast => (self.skin.raise, self.skin.text),
            Role::Main => (self.skin.accent, self.skin.on_accent),
            Role::Danger => (DANGER_FILL, white),
            Role::Plain if lit => (self.skin.sel, self.skin.sel_text),
            Role::Plain => (self.skin.raise, self.skin.text),
        };
        let r = self.px(pt::SMALL_R);
        if self.high_contrast || (lit && role != Role::Plain) {
            // a ring in place of a second shade of the fill
            let (x, y, w, h) = rect;
            let ring = c4(self.skin.text, 255);
            self.rounded(out, clip, (x - 1, y - 1, w + 2, h + 2), r + 1, true, ring);
        }
        self.rounded(out, clip, rect, r, true, c4(fill, 255));
        let room = rect.2 - self.px(12.0);
        let seg = [Seg::plain(label, ink)];
        let fit = self.squeeze(&seg, room.max(1));
        let w = self.measure(&seg, true) * fit;
        let x = rect.0 as f32 + (rect.2 as f32 - w) / 2.0;
        let y = rect.1 + (rect.3 - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&seg, true, out, clip, x, y, fit);
    }

    /// Bound command previews without squeezing the Arabic glyphs.
    pub(super) fn guard_label(&mut self, text: &str, width: f32) -> String {
        let chars: Vec<char> = text.chars().take(160).collect();
        let label: String = chars.iter().collect();
        let measure = |r: &mut Self, text: &str| {
            r.measure(
                &[Seg {
                    text: text.into(),
                    fg: r.fg,
                    style: ST_BOLD,
                }],
                true,
            )
        };
        if label.len() == text.len() && measure(self, &label) <= width {
            return label;
        }
        let (mut lo, mut hi) = (0, chars.len());
        let mut best = String::new();
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let candidate = format!("{}…", chars[..mid].iter().collect::<String>());
            if measure(self, &candidate) <= width {
                best = candidate;
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        best
    }

    /// Drawing and pointer input share these exact rectangles.
    ///
    /// `can_keep` adds the button that keeps the programs. The card is then
    /// as wide as its labels need in this language, and stacks the buttons
    /// where the window has no room for a row of three.
    pub fn close_guard_layout(&mut self, fw: usize, fh: usize, can_keep: bool) -> CloseGuardLayout {
        let (pad, gap) = (self.px(pt::CARD_PAD), self.px(10.0));
        let margin = self.px(16.0);
        let (fw, fh) = (fw as i32, fh as i32);
        let room = (fw - margin * 2).max(1);
        let line = self.ui_cell_h().ceil() as i32;
        let bh = (line + self.px(18.0)).max(44);
        let count = if can_keep { 3 } else { 2 };
        let mut w = self.em(460.0).min(room);
        let mut widest = 0;
        if can_keep {
            // measured bold, as `guard_label` measures before it cuts
            widest = keep_card_labels()
                .iter()
                .map(|l| {
                    self.ui_width(&[Seg {
                        text: l.clone(),
                        fg: (0, 0, 0),
                        style: ST_BOLD,
                    }])
                })
                .max()
                .unwrap_or(0)
                + self.px(24.0);
            let note = self.segment_width(&[keep_note()]);
            w = w.max(widest.max(note) + pad * 2);
            w = w.max(widest * 3 + gap * 2 + pad * 2).min(room);
        }
        let inner = (w - pad * 2).max(1);
        let row = widest * count + gap * (count - 1) <= inner;
        let buttons_h = if row {
            bh
        } else {
            bh * count + gap * (count - 1)
        };
        let text_h = self.dialog_title_h() + self.px(8.0) + line;
        let h = pad * 2 + text_h + self.px(20.0) + buttons_h;
        let h = h.min((fh - margin * 2).max(1));
        let (x, y) = ((fw - w) / 2, (fh - h) / 2);
        let bottom = y + h - pad - buttons_h;
        // the first one is where reading starts
        let button = |i: i32| {
            if row {
                let bw = (inner - gap * (count - 1)) / count;
                let at = crate::lang::lead_x(x + pad, inner, i * (bw + gap), bw);
                (at, bottom, bw, bh)
            } else {
                (x + pad, bottom + i * (bh + gap), inner, bh)
            }
        };
        let first = count - 2;
        CloseGuardLayout {
            card: (x, y, w, h),
            text: (x + pad, y + pad, inner, text_h.min(bottom - y - pad).max(0)),
            run: if can_keep { button(0) } else { (0, 0, 0, 0) },
            close: button(first),
            keep: button(first + 1),
        }
    }

    pub(super) fn wrap_error_detail<'a>(&mut self, detail: &'a str, width: f32) -> Vec<&'a str> {
        let mut rows = Vec::new();
        for line in detail.lines() {
            let mut rest = line.trim();
            while !rest.is_empty() {
                if self.measure(&[Seg::plain(rest, self.fg)], true) <= width {
                    rows.push(rest);
                    break;
                }
                let mut fit = 0;
                for (offset, ch) in rest.char_indices() {
                    let end = offset + ch.len_utf8();
                    if self.measure(&[Seg::plain(&rest[..end], self.fg)], true) > width {
                        break;
                    }
                    fit = end;
                }
                // Prefer a word boundary, but split a long token when needed.
                let end = if rest[fit..].starts_with(char::is_whitespace) {
                    fit
                } else {
                    rest[..fit].rfind(char::is_whitespace).unwrap_or(fit)
                };
                let end = if end == 0 {
                    rest.chars().next().map_or(0, char::len_utf8)
                } else {
                    end
                };
                rows.push(&rest[..end]);
                rest = rest[end..].trim_start();
            }
        }
        rows
    }

    pub fn draw_app_error(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: i32,
        fh: i32,
        title: &str,
        detail: &str,
    ) {
        let pad = self.px(pt::CARD_PAD);
        let row_h = self.cell_h.ceil() as i32;
        let w = self.em(520.0).min(fw - 2 * pad);
        let (title_h, button_h) = (self.dialog_title_h(), self.card_button_h());
        let (gap, foot) = (self.px(8.0), self.px(18.0));
        let fixed = 2 * pad + title_h + gap + foot + button_h;
        let max_rows = ((fh - 2 * pad - fixed) / row_h).max(0) as usize;
        if w <= 2 * pad || max_rows == 0 {
            return;
        }
        let inner_w = w - 2 * pad;
        let rows = self.wrap_error_detail(detail, inner_w as f32);
        let shown = rows.len().min(max_rows) as i32;
        let h = fixed + shown * row_h;
        let (x, y) = ((fw - w) / 2, (fh - h) / 2);
        let whole = (0, 0, fw, fh);
        self.dialog(out, whole, (x, y, w, h));
        let (left, top) = (x + pad, y + pad);
        let clip = (left, top, inner_w, h - 2 * pad);
        let icon = (crate::icons::WARN, self.skin.danger);
        self.dialog_title(out, clip, (left, top, inner_w), icon, title);
        let ink = self.skin.text;
        for (i, row) in rows.iter().take(max_rows).enumerate() {
            let ry = top + title_h + gap + i as i32 * row_h;
            self.card_line(out, clip, (left, ry, inner_w), row, ink);
        }
        let keys = crate::lang::tr("Enter أو Esc للإغلاق", "Enter or Esc closes");
        let keys_y = y + h - pad - button_h;
        self.draw_card_buttons(out, whole, keys, (left, keys_y), inner_w);
    }

    /// A small card under the bar, no wider than its text. A parse error has
    /// the amber mark and stays; a "later" notice has the accent and expires.
    /// It does not dim the terminal, and it is at the top because the last
    /// lines are the ones being read and typed on.
    pub fn draw_config_notice(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: i32,
        fh: i32,
        text: &str,
        error: bool,
    ) {
        if fw < 40 || fh < 20 || text.is_empty() {
            return;
        }
        let (pad, icon) = (self.px(12.0), self.px(pt::ICON));
        let lead = pad + icon + self.px(pt::ICON_GAP);
        let seg = [Seg::plain(text, self.skin.text)];
        let tw = self.measure(&seg, true).ceil() as i32;
        let w = (lead + tw + pad).min(fw - self.px(20.0));
        let h = self.cell_h.ceil() as i32 + self.px(14.0);
        let top = self.tab_bar_h().round() as i32 + self.px(10.0);
        let rect = ((fw - w) / 2, top.min(fh - h).max(0), w, h);
        let whole = (0, 0, fw, fh);
        self.card(out, whole, rect, c4(self.skin.card, 255));
        let (mark, ink) = if error {
            (crate::icons::WARN, self.skin.warn)
        } else {
            (crate::icons::INFO, self.skin.accent)
        };
        let at = crate::lang::lead_x(rect.0, w, pad, icon);
        self.draw_icon(out, whole, (at, rect.1, icon, h), mark, pt::ICON, ink);
        let room = (w - lead - pad).max(1);
        let fit = self.squeeze(&seg, room);
        let shown = (tw as f32 * fit).ceil() as i32;
        let x = crate::lang::lead_x(rect.0, w, lead, shown);
        let y = rect.1 + (h - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&seg, true, out, rect, x as f32, y, fit);
    }

    /// A link card. `may_open` is the confirm card (a globe, Enter opens).
    /// A refusal has the warning sign, and Enter only dismisses it.
    pub fn draw_link_block(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        reason: &str,
        target: &str,
        may_open: bool,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let pad = self.px(pt::CARD_PAD);
        let (keys, _) = crate::link::card_key_lines(may_open);
        // Both keys close a refused link, so it has one button.
        let keys = match keys.split_once('·') {
            Some((enter, _)) if !may_open => enter,
            _ => keys,
        };
        let title = crate::link::card_title_prefix(may_open);
        let widest = [
            self.dialog_title_w(title),
            self.measure(&[Seg::plain(reason, self.skin.text)], true)
                .ceil() as i32,
            self.card_buttons_w(keys),
        ];
        let widest = widest.into_iter().fold(self.em(480.0), i32::max);
        let w = (widest + pad * 2).min(fw as i32 - self.px(40.0));
        let inner = w - pad * 2;
        // Host on its own line. A second line is the path/query only.
        let (host_line, rest_line) = match target.split_once('\n') {
            Some((host, rest)) => (host, Some(rest)),
            None => (target, None),
        };
        // Wider than the card: drop characters from the left so the
        // registrable suffix stays visible. Refuse cards are unchanged.
        let warn = self.skin.warn;
        let host = if may_open {
            let room = (inner - self.px(QUOTE_PAD) * 2 - 2).max(8);
            self.elide_left(host_line, room as f32, warn)
        } else {
            host_line.to_string()
        };
        let mut quoted = vec![(host, warn)];
        quoted.extend(rest_line.map(|rest| (rest.to_string(), self.skin.text)));

        let (title_h, quote_h) = (self.dialog_title_h(), self.quote_h(quoted.len()));
        let (line, button_h) = (self.cell_h.ceil() as i32, self.card_button_h());
        let (gap, wide, foot) = (self.px(6.0), self.px(12.0), self.px(18.0));
        let h = pad * 2 + title_h + gap + line + wide + quote_h + foot + button_h;
        let x = (fw as i32 - w) / 2;
        let y = self.dialog_y(fh as i32, h);
        self.dialog(out, whole, (x, y, w, h));
        let (left, mut top) = (x + pad, y + pad);
        let icon = if may_open {
            (crate::icons::LINK, self.skin.accent)
        } else {
            (crate::icons::WARN, self.skin.danger)
        };
        self.dialog_title(out, whole, (left, top, inner), icon, title);
        top += title_h + gap;
        let ink = self.skin.text;
        self.card_line(out, whole, (left, top, inner), reason, ink);
        top += line + wide;
        self.quote(out, (left, top, inner, quote_h), &quoted, false);
        let keys_y = y + h - pad - button_h;
        self.draw_card_buttons(out, whole, keys, (left, keys_y), inner);
    }

    /// Where a dialog `h` tall stands: above the middle, under the bar, and
    /// whole when the window has the room.
    pub(super) fn dialog_y(&self, fh: i32, h: i32) -> i32 {
        let bar = self.tab_bar_h() as i32;
        (bar + (fh - bar - h) / 3).min(fh - h).max(0)
    }

    /// Keep the end of `text` when it is wider than `max_w`. Stable for a
    /// given width, so the shaped-run cache hits on the next frame.
    pub(super) fn elide_left(&mut self, text: &str, max_w: f32, fg: (u8, u8, u8)) -> String {
        let fits = |r: &mut Self, s: &str| {
            let seg = [Seg {
                text: s.into(),
                fg,
                style: ST_MONO,
            }];
            r.measure(&seg, false) <= max_w
        };
        if text.is_empty() || fits(self, text) {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        let mut lo = 0usize;
        let mut hi = chars.len();
        let mut best = 0usize;
        while lo <= hi {
            let mid = (lo + hi) / 2;
            let suffix: String = chars[chars.len() - mid..].iter().collect();
            let candidate = format!("…{suffix}");
            if fits(self, &candidate) {
                best = mid;
                if mid == chars.len() {
                    break;
                }
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        let suffix: String = chars[chars.len() - best..].iter().collect();
        format!("…{suffix}")
    }

    /// Forget the last frame's card buttons, before this frame draws its own.
    pub fn clear_card_buttons(&mut self) {
        self.card_buttons.clear();
    }

    /// The button of the confirm card at a point, as its place in the hint.
    pub fn card_button_at(&self, x: f64, y: f64) -> Option<usize> {
        self.card_buttons.iter().position(|r| rect_hit(*r, x, y))
    }

    /// Light the button under the pointer. True when that changes the card.
    pub fn hover_card_button(&mut self, at: Option<usize>) -> bool {
        std::mem::replace(&mut self.card_hover, at) != at
    }

    pub(super) fn card_button_h(&self) -> i32 {
        self.cell_h.ceil() as i32 + self.px(14.0)
    }

    /// The width of `hint` drawn as buttons.
    pub(super) fn card_buttons_w(&mut self, hint: &str) -> i32 {
        let labels: Vec<_> = hint.split('·').map(str::trim).collect();
        let (gap, pad) = (self.px(CARD_BUTTON_GAP), self.px(CARD_BUTTON_PAD));
        labels
            .iter()
            .fold(gap * (labels.len() as i32 - 1), |w, label| {
                let seg = [Seg::plain(*label, self.fg)];
                w + self.measure(&seg, true).ceil() as i32 + pad * 2
            })
    }

    /// A card's key hint ("Enter confirm · Esc cancel") as one button per
    /// key, at the end of the `room` pixels from `x` where reading ends, the
    /// first key first. The key stays in the label, so one string in each
    /// language serves the keyboard and the mouse. A row too wide for the
    /// card is squeezed, never cut.
    pub(super) fn draw_card_buttons(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        hint: &str,
        (x, y): (i32, i32),
        room: i32,
    ) {
        let whole = self.card_buttons_w(hint);
        let scale = (room.max(1) as f32 / whole.max(1) as f32).min(1.0);
        let px = |v: i32| (v as f32 * scale) as i32;
        let (gap, pad) = (self.px(CARD_BUTTON_GAP), self.px(CARD_BUTTON_PAD));
        let h = self.card_button_h();
        let row = px(whole);
        let start = crate::lang::trail_x(x, room, 0, row);
        let mut along = 0;
        for (i, label) in hint.split('·').map(str::trim).enumerate() {
            let label = &crate::lang::keys_line(label);
            let seg = [Seg::plain(label, self.skin.text)];
            let w = px(self.measure(&seg, true).ceil() as i32 + pad * 2);
            let left = crate::lang::lead_x(start, row, along, w);
            let role = if i == 0 { Role::Main } else { Role::Plain };
            let lit = self.card_hover == Some(i);
            self.draw_button(out, clip, (left, y, w, h), label, role, lit);
            self.card_buttons.push((left, y, w, h));
            along += w + px(gap);
        }
    }

    /// The paste guard (EasyTer's protection): a multi-line/huge paste, or a
    /// drop into a program that is not a cooked prompt, can execute on arrival.
    /// `reason` says why (Enter, controls, not at a prompt). `preview` is the
    /// text with controls drawn as visible symbols — the card used to hide it.
    pub fn draw_paste_guard(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        card: &PasteCard<'_>,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let (lines, chars) = match crate::lang::get() {
            crate::lang::Lang::Ar => (arabic_lines(card.lines), arabic_chars(card.chars)),
            crate::lang::Lang::En => (
                english_count(card.lines, "line"),
                english_count(card.chars, "char"),
            ),
            // the sentence carries the nouns, so the counts stay bare
            _ => (card.lines.to_string(), card.chars.to_string()),
        };
        let paste_title = crate::lang::trf(
            "لصق {lines} ({chars})؟",
            "Paste {lines} ({chars})?",
            &[("lines", &lines), ("chars", &chars)],
        );
        let keys = card.hint.unwrap_or(crate::lang::tr(
            "Enter تأكيد   ·   Esc إلغاء",
            "Enter confirm   ·   Esc cancel",
        ));
        let pad = self.px(pt::CARD_PAD);
        // The card is as wide as its longest sentence, which depends on the
        // language; a window too narrow for that squeezes the line instead
        // of cutting it, because this text is a warning.
        let title = card.heading.unwrap_or(&paste_title);
        let warn = self.skin.warn;
        let widest = [
            self.dialog_title_w(title),
            self.measure(&[Seg::plain(card.reason, warn)], true).ceil() as i32,
            self.card_buttons_w(keys),
        ];
        let mut widest = widest.into_iter().fold(self.em(480.0), i32::max);
        let quoted: Vec<_> = (card.preview.iter())
            .map(|line| (line.clone(), self.skin.text))
            .collect();
        for (line, ink) in &quoted {
            widest = widest.max(self.quoted_w(line, *ink) + self.px(QUOTE_PAD) * 2);
        }
        let w = (widest + pad * 2).min(fw as i32 - self.px(40.0));
        let inner = w - pad * 2;
        let (title_h, quote_h) = (self.dialog_title_h(), self.quote_h(quoted.len().max(1)));
        let (line, button_h) = (self.cell_h.ceil() as i32, self.card_button_h());
        let (gap, wide, foot) = (self.px(6.0), self.px(12.0), self.px(18.0));
        let h = pad * 2 + title_h + gap + line + wide + quote_h + foot + button_h;
        let x = (fw as i32 - w) / 2;
        let y = self.dialog_y(fh as i32, h);
        self.dialog(out, whole, (x, y, w, h));
        let (left, mut top) = (x + pad, y + pad);
        let icon = (crate::icons::WARN, warn);
        self.dialog_title(out, whole, (left, top, inner), icon, title);
        top += title_h + gap;
        self.card_line(out, whole, (left, top, inner), card.reason, warn);
        top += line + wide;
        self.quote(out, (left, top, inner, quote_h), &quoted, true);
        let keys_y = y + h - pad - button_h;
        self.draw_card_buttons(out, whole, keys, (left, keys_y), inner);
    }

    /// The right edge and the width of what the side panel leaves free.
    pub(super) fn beside_panel(&self, width: i32) -> (i32, i32) {
        let right = if crate::lang::rtl() {
            width - self.side_w
        } else {
            width
        };
        (right, width - self.side_w)
    }

    /// Where the search is: a card in the top right corner, which output that
    /// starts on the left seldom reaches, in every language. The side panel,
    /// which is at that side in a right-to-left language, stays beside it. The buttons are
    /// those of [`FIND_BUTTONS`]; a narrow window keeps only the last.
    pub fn find_layout(&self, width: usize) -> FindLayout {
        let width = width as i32;
        let margin = self.px(pt::MARGIN * 2.0);
        let (right, free) = self.beside_panel(width);
        let w = self.em(440.0).min(free - margin * 2).max(1);
        let h = self.em(44.0);
        let y = self.tab_bar_h().round() as i32 + self.px(pt::MARGIN);
        let card = (right - margin - w, y, w, h);
        let pad = self.px(7.0);
        let side = self.em(28.0);
        let shown = if w < self.em(300.0) {
            1
        } else {
            FIND_BUTTONS.len() as i32
        };
        let place = |from_start: i32, wide: i32| {
            let x = crate::lang::lead_x(card.0, w, from_start, wide);
            (x, y + (h - side) / 2, wide, side)
        };
        let first = w - pad - shown * side;
        let mut buttons = [(0, 0, 0, 0); FIND_BUTTONS.len()];
        let hidden = FIND_BUTTONS.len() - shown as usize;
        for (i, b) in buttons.iter_mut().skip(hidden).enumerate() {
            *b = place(first + i as i32 * side, side);
        }
        let field = place(pad, (first - pad - self.px(4.0)).max(1));
        FindLayout {
            card,
            field,
            buttons,
        }
    }

    pub(super) fn draw_find(
        &mut self,
        out: &mut Vec<Vertex>,
        whole: Rect,
        query: &str,
        regex: bool,
        count: &str,
    ) {
        let lay = self.find_layout(whole.2 as usize);
        let skin = self.skin;
        self.card(out, whole, lay.card, c4(skin.card, 255));
        // the count stands between the field and the buttons
        let mut field = lay.field;
        if !count.is_empty() {
            let seg = [Seg::plain(count, skin.dim)];
            let gap = self.px(8.0);
            let most = field.2 / 2;
            let fit = self.squeeze(&seg, most);
            let w = (self.measure(&seg, true) * fit).ceil() as i32;
            let x = crate::lang::trail_x(field.0, field.2, gap / 2, w);
            let y = field.1 + (field.3 - self.cell_h.ceil() as i32) / 2;
            self.draw_run(&seg, true, out, lay.card, x as f32, y, fit);
            let left = (field.2 - w - gap - gap / 2).max(1);
            field.0 = crate::lang::lead_x(field.0, field.2, 0, left);
            field.2 = left;
        }
        let hint = crate::lang::tr("بحث…", "Search…");
        self.search_field(out, field, query, hint, true);
        for (i, (rect, icon)) in lay.buttons.into_iter().zip(FIND_BUTTONS).enumerate() {
            if rect.2 == 0 {
                continue;
            }
            let on = regex && i == 0;
            let fill = match (on, self.hover_find == Some(i)) {
                (true, _) => Some(skin.sel),
                (_, true) => Some(skin.hover),
                _ => None,
            };
            if let Some(fill) = fill {
                let r = self.px(pt::SMALL_R);
                self.rounded(out, lay.card, rect, r, true, c4(fill, 255));
            }
            let ink = match on {
                true if self.high_contrast => skin.sel_text,
                true => skin.accent,
                false => skin.text,
            };
            self.draw_icon(out, lay.card, rect, icon, 15.0, ink);
        }
    }
}
