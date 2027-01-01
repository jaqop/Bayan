//! The changes of a repository on one page: the files beside it, each line
//! green where it came and red where it went.

use super::*;
use crate::diff::{File, Found, Geo, Hit, Line, Mark, Row, View};
use crate::skin::{mix, Rgb};

impl Renderer {
    /// Where the view's parts are. `digits` is how long its largest line
    /// number is, and `files` whether there is a list to show.
    pub fn diff_geo(&mut self, fw: usize, fh: usize, digits: usize, files: bool) -> Geo {
        let chrome = self.ui_text;
        self.use_ui_metrics(true);
        // a run's width has room to spare at its end: it is not in the step
        let mut wide = |n: usize| self.quoted_w(&"0".repeat(n), (0, 0, 0)) as f32;
        let cell = (wide(110) - wide(10)) / 100.0;
        self.use_ui_metrics(chrome);
        let (fw, fh) = (fw as i32, fh as i32);
        let bar = self.tab_bar_h() as i32;
        let line = self.ui_cell_h().ceil() as i32;
        let margin = |size: i32| self.px(36.0).min(size / 40).max(self.px(6.0));
        let (mx, my) = (margin(fw), margin(fh));
        let card @ (x, y, w, h) = (
            mx,
            bar + my / 2,
            (fw - mx * 2).max(1),
            (fh - bar - my * 3 / 2).max(1),
        );
        let head_h = (line + self.px(26.0)).min(h / 3);
        let foot_h = (line + self.px(16.0)).min(h / 4);
        let side = self.px(28.0).min(head_h);
        let inset = (head_h - side) / 2;
        let close = (
            crate::lang::trail_x(x, w, inset, side),
            y + inset,
            side,
            side,
        );
        let body = (x, y + head_h, w, (h - head_h - foot_h).max(1));
        let list_w = if files && w >= self.em(700.0) {
            self.em(270.0).min(w * 3 / 10)
        } else {
            0
        };
        let list = (crate::lang::lead_x(x, w, 0, list_w), body.1, list_w, body.3);
        let page_w = w - list_w;
        Geo {
            card,
            head: (x, y, w, head_h),
            close,
            list,
            page: (
                crate::lang::trail_x(x, w, 0, page_w),
                body.1,
                page_w,
                body.3,
            ),
            foot: (x, body.1 + body.3, w, foot_h),
            list_row: line + self.px(12.0),
            row: line + self.px(5.0),
            gutter: ((digits + 4) as f32 * cell).ceil() as i32,
            cell,
        }
    }

    pub fn draw_diff(&mut self, out: &mut Vec<Vertex>, fw: usize, fh: usize, view: &View) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let geo = view.geo;
        let skin = self.skin;
        self.dialog(out, whole, geo.card);
        self.diff_head(out, view);
        let rule = c4(skin.line, 255);
        let (x, y, w, h) = geo.page;
        push_rect(out, whole, x, y, w, h, c4(skin.sheet, 255));
        match &view.found {
            Some(Found::Files { files, .. }) => {
                self.diff_list(out, view, files);
                self.diff_page(out, view, files);
            }
            Some(Found::Trust(_)) => {
                let ask = crate::side::trust_question();
                let label = format!("{} · Enter", crate::lang::part(ask));
                self.diff_word(out, geo.page, &label, skin.accent);
            }
            Some(Found::Note(text)) => {
                let text = crate::chrome_text(text);
                self.diff_word(out, geo.page, &text, skin.dim);
            }
            None => {
                let wait = crate::tr("يبحث…", "Searching…");
                self.diff_word(out, geo.page, wait, skin.dim);
            }
        }
        // the rules go over the page's ground
        let (cx, cw) = (geo.card.0, geo.card.2);
        push_rect(out, whole, cx, y, cw, 1, rule);
        push_rect(out, whole, cx, y + h, cw, 1, rule);
        if geo.list.2 > 0 {
            let seam = if crate::lang::rtl() { x + w } else { x };
            push_rect(out, whole, seam, y, 1, h, rule);
        }
        let keys = crate::tr(
            "Tab الملف التالي · Enter فتح في المحرر · Esc إغلاق",
            "Tab next file · Enter open in the editor · Esc close",
        );
        let (fx, fy, fw, fh) = geo.foot;
        let pad = self.px(pt::CARD_PAD);
        let ty = fy + (fh - self.cell_h.ceil() as i32) / 2;
        let room = (fx + pad, ty, fw - pad * 2);
        self.card_line(out, whole, room, &crate::lang::keys_line(keys), skin.dim);
    }

    /// A sentence in the middle of the page.
    fn diff_word(&mut self, out: &mut Vec<Vertex>, page: Rect, text: &str, ink: Rgb) {
        let (x, y, w, h) = page;
        let seg = [Seg::plain(text, ink)];
        let fit = self.squeeze(&seg, w - self.px(pt::CARD_PAD) * 2);
        let tw = self.measure(&seg, true) * fit;
        let at = x as f32 + (w as f32 - tw) / 2.0;
        let ty = y + (h - self.cell_h.ceil() as i32) * 2 / 5;
        self.draw_run(&seg, true, out, page, at, ty, fit);
    }

    /// `+12 −3` at the far end of `rect`, and how much room it took.
    fn diff_counts(
        &mut self,
        out: &mut Vec<Vertex>,
        rect: Rect,
        (added, removed): (u32, u32),
        ink: Option<Rgb>,
    ) -> i32 {
        let mut segs = Vec::new();
        for (sign, count, tint) in [
            ('+', added, self.skin.accent),
            ('−', removed, self.skin.danger),
        ] {
            if count > 0 {
                let gap = if segs.is_empty() { "" } else { "  " };
                segs.push(Seg {
                    text: format!("{gap}{sign}{count}"),
                    fg: ink.unwrap_or(tint),
                    style: ST_BOLD,
                });
            }
        }
        if segs.is_empty() {
            return 0;
        }
        let w = self.measure(&segs, true).ceil() as i32;
        let x = crate::lang::trail_x(rect.0, rect.2, 0, w);
        let y = rect.1 + (rect.3 - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&segs, true, out, rect, x as f32, y, 1.0);
        w
    }

    fn diff_head(&mut self, out: &mut Vec<Vertex>, view: &View) {
        let geo = view.geo;
        let skin = self.skin;
        let (x, y, w, h) = geo.head;
        let pad = self.px(pt::CARD_PAD);
        let icon = self.em(18.0);
        let at = crate::lang::lead_x(x, w, pad, icon);
        let mark = crate::icons::CHANGES;
        self.draw_icon(out, geo.head, (at, y, icon, h), mark, 18.0, skin.accent);
        let title = crate::keybinds::Action::Changes.label();
        let mut inset = pad + icon + self.px(10.0);
        inset += self.draw_label(out, geo.head, geo.head, inset, title, skin.text, ST_BOLD);
        inset += self.px(14.0);
        let gap = self.px(14.0);
        let end = (h - geo.close.2) / 2 + geo.close.2 + gap;
        let counts = (if crate::lang::rtl() { x + end } else { x }, y, w - end, h);
        let used = self.diff_counts(out, counts, view.totals(), None);
        if let Some(Found::Files { branch, .. }) = &view.found {
            let room = (w - inset - end - used - gap).max(0) as f32;
            let branch = self.fit_title(&crate::chrome_text(branch), skin.dim, room);
            self.draw_label(out, geo.head, geo.head, inset, &branch, skin.dim, 0);
        }
        let over = view.hover == Some(Hit::Close);
        if over {
            let r = self.px(pt::SMALL_R);
            self.rounded(out, geo.head, geo.close, r, true, c4(skin.sel, 255));
        }
        let ink = if over { skin.sel_text } else { skin.dim };
        self.draw_icon(out, geo.head, geo.close, crate::icons::CLOSE, pt::ICON, ink);
    }

    fn letter_ink(&self, letter: char) -> Rgb {
        match letter {
            'A' | 'U' => self.skin.accent,
            'D' | '!' => self.skin.danger,
            _ => self.skin.warn,
        }
    }

    fn diff_list(&mut self, out: &mut Vec<Vertex>, view: &View, files: &[File]) {
        let geo = view.geo;
        let (x, y, w, _) = geo.list;
        if w == 0 {
            return;
        }
        let first = view.list_first();
        let (edge, pad) = (self.px(6.0), self.px(12.0));
        for (i, file) in files.iter().enumerate().skip(first).take(geo.list_fits()) {
            let top = y + (i - first) as i32 * geo.list_row;
            let row = (x + edge, top + 2, w - edge * 2, geo.list_row - 2);
            let picked = view.current() == Some(i);
            if !picked && view.hover == Some(Hit::File(i)) {
                let r = self.px(pt::SMALL_R);
                self.rounded(out, geo.list, row, r, true, c4(self.skin.raise, 255));
            }
            let (ink, soft) = self.list_row(out, geo.list, row, picked);
            let only = self.high_contrast.then_some(ink);
            let inner = (row.0 + pad, row.1, row.2 - pad * 2, row.3);
            let counts = (file.added, file.removed);
            let used = self.diff_counts(out, inner, counts, only);
            let room = (inner.2 - used - pad).max(0) as f32;
            let style = if picked { ST_BOLD } else { 0 };
            let segs = self.file_label(&file.name, (ink, soft), room, style);
            self.diff_segs(out, inner, 0, &segs);
        }
        let hidden = files.len().saturating_sub(geo.list_fits()) as i32;
        let at = first as i32 * geo.list_row;
        self.page_thumb(out, geo.list, at, hidden * geo.list_row);
    }

    /// Like `draw_label`, for a label in more than one colour.
    fn diff_segs(&mut self, out: &mut Vec<Vertex>, rect: Rect, inset: i32, segs: &[Seg]) {
        let w = self.measure(segs, true).ceil() as i32;
        let x = crate::lang::lead_x(rect.0, rect.2, inset, w);
        let y = rect.1 + (rect.3 - self.cell_h.ceil() as i32) / 2;
        self.draw_run(segs, true, out, rect, x as f32, y, 1.0);
    }

    fn diff_page(&mut self, out: &mut Vec<Vertex>, view: &View, files: &[File]) {
        let geo = view.geo;
        let (x, y, w, h) = geo.page;
        for (i, row) in (view.rows.iter().skip(view.top))
            .take(geo.fits() + 1)
            .enumerate()
        {
            let strip = (x, y + i as i32 * geo.row, w, geo.row);
            match *row {
                Row::Head(file) => self.diff_title(out, view, strip, file, &files[file]),
                Row::Gap(_) => {}
                Row::Text {
                    file,
                    line,
                    from,
                    to,
                } => self.diff_line(out, view, strip, &files[file].lines[line], (from, to)),
            }
        }
        if let Some(file) = view.pinned() {
            self.diff_title(out, view, (x, y, w, geo.row), file, &files[file]);
        }
        let all = view.last_top() as i32 * geo.row;
        // code runs left to right in every language: its thumb is at the right
        let end = self.px(12.0);
        let edge = (x + w - end, y, end, h);
        self.page_thumb(out, edge, view.top as i32 * geo.row, all);
    }

    /// A file's name over its lines, and over the page while they pass.
    fn diff_title(
        &mut self,
        out: &mut Vec<Vertex>,
        view: &View,
        strip: Rect,
        i: usize,
        file: &File,
    ) {
        let geo = view.geo;
        let (x, y, w, h) = strip;
        let over = view.hover == Some(Hit::Head(i)) && file.letter != 'D';
        let skin = self.skin;
        let (fill, ink, soft) = match (over, self.high_contrast) {
            (true, true) => (skin.sel, skin.sel_text, skin.sel_text),
            (true, false) => (skin.sel, skin.sel_text, skin.dim),
            _ => (skin.raise, skin.text, skin.dim),
        };
        push_rect(out, geo.page, x, y, w, h, c4(fill, 255));
        if y + h > geo.page.1 + geo.page.3 {
            return; // half a name under the page's last line
        }
        let pad = self.px(12.0);
        let only = self.high_contrast.then_some(ink);
        let letter = [Seg {
            text: file.letter.to_string(),
            fg: only.unwrap_or(self.letter_ink(file.letter)),
            style: ST_BOLD,
        }];
        self.diff_segs(out, strip, pad, &letter);
        let inset = pad + self.em(18.0);
        let end = (x + pad, y, w - pad * 2, h);
        let used = self.diff_counts(out, end, (file.added, file.removed), only);
        let room = (w - inset - pad * 2 - used).max(0) as f32;
        let mut segs = self.file_label(&file.name, (ink, soft), room, ST_BOLD);
        if let Some(was) = &file.was {
            let left = room - self.measure(&segs, true) - self.cell_w * 3.0;
            if left > self.cell_w * 4.0 {
                let was = self.fit_title(&crate::chrome_text(was), soft, left);
                // the arrow points from the old name to the new one
                if crate::lang::rtl() {
                    segs.insert(0, Seg::plain(format!("{was} \u{2192} "), soft));
                } else {
                    segs.push(Seg::plain(format!("  \u{2190} {was}"), soft));
                }
            }
        }
        self.diff_segs(out, strip, inset, &segs);
    }

    fn diff_line(
        &mut self,
        out: &mut Vec<Vertex>,
        view: &View,
        strip: Rect,
        line: &Line,
        (from, to): (usize, usize),
    ) {
        let geo = view.geo;
        let clip = geo.page;
        let (x, y, w, h) = strip;
        let skin = self.skin;
        let (tint, sign) = match line.mark {
            Mark::Added => (Some(skin.accent), "+"),
            Mark::Removed => (Some(skin.danger), "−"),
            _ => (None, ""),
        };
        let text_x = x + geo.gutter;
        // a contrast theme tells the lines apart by their sign alone
        if let Some(tint) = tint.filter(|_| !self.high_contrast) {
            push_rect(out, clip, x, y, w, h, c4(mix(skin.sheet, tint, 15), 255));
            push_rect(out, clip, x, y, self.px(3.0), h, c4(tint, 255));
            let (hot_from, hot_to) = (line.hot.0.max(from), line.hot.1.min(to));
            if hot_from < hot_to {
                let at = |byte: usize| text_x + ((byte - from) as f32 * geo.cell).round() as i32;
                let (a, b) = (at(hot_from), at(hot_to));
                let spot = (a, y + 1, b - a, h - 2);
                let fill = c4(mix(skin.sheet, tint, 38), 255);
                self.rounded(out, clip, spot, self.px(3.0), true, fill);
            }
        }
        let ty = y + (h - self.cell_h.ceil() as i32) / 2;
        let mono = |text: &str, fg| {
            [Seg {
                text: text.into(),
                fg,
                style: ST_MONO,
            }]
        };
        if matches!(line.mark, Mark::Skip | Mark::Note) {
            let text = match line.mark {
                Mark::Skip if line.text.is_empty() => "⋯".to_string(),
                Mark::Skip => format!("⋯  {}", &line.text[from..to]),
                _ => line.text[from..to].to_string(),
            };
            if line.mark == Mark::Skip {
                self.draw_run(
                    &mono(&text, skin.dim),
                    true,
                    out,
                    clip,
                    text_x as f32,
                    ty,
                    1.0,
                );
            } else if y + h <= clip.1 + clip.3 {
                let inset = self.px(12.0) + self.em(18.0);
                self.diff_segs(out, strip, inset, &[Seg::plain(text, skin.dim)]);
            }
            return;
        }
        if from == 0 {
            if let Some(number) = line.number {
                let seg = mono(&number.to_string(), skin.dim);
                let nw = self.measure(&seg, true).ceil() as i32;
                let nx = text_x - (geo.cell * 3.0) as i32 - nw;
                self.draw_run(&seg, true, out, clip, nx as f32, ty, 1.0);
            }
            if !sign.is_empty() {
                let ink = if self.high_contrast {
                    self.fg
                } else {
                    tint.unwrap_or(self.fg)
                };
                let sx = text_x as f32 - geo.cell * 2.0;
                self.draw_run(&mono(sign, ink), true, out, clip, sx, ty, 1.0);
            }
        }
        let part = &line.text[from..to];
        if part.trim().is_empty() {
            return;
        }
        let seg = mono(part, self.fg);
        // a line that starts in Arabic starts at the right
        let first = line.text.chars().find(|c| c.is_alphabetic());
        let at = if first.is_some_and(is_rtl) {
            let tw = self.measure(&seg, true).ceil() as i32;
            x + w - self.px(12.0) - tw
        } else {
            text_x
        };
        self.draw_run(&seg, true, out, clip, at as f32, ty, 1.0);
    }
}
