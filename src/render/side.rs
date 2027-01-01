//! The cockpit and the side panel.

use super::*;

impl Renderer {
    /// Cockpit panel geometry (shared with the app's click hit-test).
    pub fn cockpit_rect(&self, fw: usize, fh: usize, n: usize) -> Rect {
        let w = self.em(600.0).min(fw as i32 - self.px(40.0));
        let row_h = self.cockpit_row_h();
        let shown = self.cockpit_shown(fh, n) as i32;
        let h = self.cockpit_head_h() + row_h * shown + self.px(pt::PANEL_PAD);
        let x = (fw as i32 - w) / 2;
        let y = (self.tab_bar_h() as i32 + (fh as i32 - h) / 4).max(self.tab_bar_h() as i32 + 8);
        (x, y, w, h)
    }

    /// The cockpit's title, down to its first row.
    pub(super) fn cockpit_head_h(&self) -> i32 {
        self.dialog_title_h() + self.px(26.0)
    }

    pub fn cockpit_row_h(&self) -> i32 {
        self.ui_cell_h() as i32 + self.px(18.0)
    }

    /// How many of the cockpit's `n` rows the window has room for.
    pub(super) fn cockpit_shown(&self, fh: usize, n: usize) -> usize {
        let around = self.cockpit_head_h() + self.px(pt::PANEL_PAD) + 16;
        let room = fh as i32 - self.tab_bar_h() as i32 - around;
        n.clamp(1, (room / self.cockpit_row_h()).max(1) as usize)
    }

    /// The first row in view: the chosen one is always among them.
    pub(super) fn cockpit_first(&self, fh: usize, n: usize, sel: usize) -> usize {
        let shown = self.cockpit_shown(fh, n);
        (sel + 1).saturating_sub(shown).min(n.saturating_sub(shown))
    }

    /// Which cockpit row a pixel position lands on.
    pub fn cockpit_row_at(
        &self,
        fw: usize,
        fh: usize,
        (n, sel): (usize, usize),
        (px, py): (f64, f64),
    ) -> Option<usize> {
        let (x, y, w, _h) = self.cockpit_rect(fw, fh, n);
        let row_h = self.cockpit_row_h();
        let rows_top = y + self.cockpit_head_h();
        if px < x as f64 || px >= (x + w) as f64 || py < rows_top as f64 {
            return None;
        }
        let row = ((py - rows_top as f64) / row_h as f64) as usize;
        let first = self.cockpit_first(fh, n, sel);
        (row < self.cockpit_shown(fh, n) && first + row < n).then_some(first + row)
    }

    /// The agent cockpit: every tab's state on one card, in columns from the
    /// edge where reading starts: its icon, its name, what it is doing, and a
    /// dot. Amber = waiting for you, accent = working. Enter/click jumps.
    pub fn draw_cockpit(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        entries: &[CockpitEntry],
        sel: usize,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let card @ (x, y, w, _) = self.cockpit_rect(fw, fh, entries.len());
        self.dialog(out, whole, card);
        let row_h = self.cockpit_row_h();
        let (edge, pad) = (self.px(pt::PANEL_PAD), self.px(12.0));
        let left = x + edge + pad;
        let inner = w - (edge + pad) * 2;
        let icon = (crate::icons::OVERVIEW, self.skin.accent);
        let title = crate::lang::tr("مقصورة الوكلاء", "Agent cockpit");
        let head_y = y + self.px(16.0);
        self.dialog_title(out, whole, (left, head_y, inner), icon, title);

        // every name in one column, as wide as the longest up to a limit
        let (icon_w, gap) = (self.em(pt::ICON), self.px(12.0));
        let dot = self.px(5.0).max(3) * 2;
        let lead = icon_w + gap;
        let bold = |text: &str, fg| {
            [Seg {
                text: text.into(),
                fg,
                style: ST_BOLD,
            }]
        };
        let limit = (inner - lead - dot - gap * 2) * 2 / 5;
        let names: Vec<String> = entries
            .iter()
            .map(|e| e.title.chars().take(60).collect())
            .collect();
        let mut column = 0;
        for name in &names {
            let seg = bold(name, self.skin.text);
            column = column.max(self.measure(&seg, true).ceil() as i32);
        }
        let column = column.min(limit).max(1);

        let rows_top = y + self.cockpit_head_h();
        let shown = self.cockpit_shown(fh, entries.len());
        let first = self.cockpit_first(fh, entries.len(), sel);
        let rows = entries.iter().zip(&names).enumerate();
        for (i, (e, name)) in rows.skip(first).take(shown) {
            let top = rows_top + (i - first) as i32 * row_h;
            let row = (x + edge, top, w - edge * 2, row_h);
            let picked = i == sel;
            let (ink, soft) = self.list_row(out, whole, row, picked);
            let at = crate::lang::lead_x(left, inner, 0, icon_w);
            let spot = (at, row.1, icon_w, row_h);
            let tint = if e.active { self.skin.accent } else { soft };
            let tint = if self.high_contrast { ink } else { tint };
            self.draw_icon(out, whole, spot, e.icon, pt::ICON, tint);
            // cut a little early: the tab on screen is written in bold
            let name = self.guard_label(name, column as f32);
            let style = if e.active { ST_BOLD } else { 0 };
            let line = (left, row.1, inner, row_h);
            self.draw_label(out, whole, line, lead, &name, ink, style);
            let mut inset = lead + column + gap + self.px(6.0);
            if let Some(p) = e.progress {
                let fg = match p.state {
                    _ if self.high_contrast => ink,
                    crate::term::ProgressState::Paused => self.skin.warn,
                    crate::term::ProgressState::Error => self.skin.danger,
                    _ => self.skin.accent,
                };
                let label = progress_label(p);
                let used = self.draw_label(out, whole, line, inset, &label, fg, ST_BOLD);
                inset += used + gap;
            }
            // A program's own message can be long; it ends before the dot.
            let status: String = e.status.chars().take(200).collect();
            let room = (inner - inset - dot - gap).max(0);
            let status = self.fit_title(&status, soft, room as f32);
            self.draw_label(out, whole, line, inset, &status, soft, 0);
            if e.attention || e.busy {
                let fill = if e.attention {
                    self.skin.warn
                } else {
                    self.skin.accent
                };
                let fill = if self.high_contrast { ink } else { fill };
                let dx = crate::lang::trail_x(left, inner, 0, dot);
                let spot = (dx, row.1 + (row_h - dot) / 2, dot, dot);
                self.rounded(out, whole, spot, dot / 2, true, c4(fill, 255));
            }
        }
        let list = (x, rows_top, w, shown as i32 * row_h);
        let hidden = entries.len().saturating_sub(shown) as i32;
        self.page_thumb(out, list, first as i32 * row_h, hidden * row_h);
    }

    /// The window's scale, 1.0 at 100%.
    pub fn scale(&self) -> f32 {
        self.dpi_scale
    }

    /// When the list is one sentence (a question or a remark), break it into
    /// lines of the panel's `width`: a question is read whole or not answered.
    pub fn wrap_side_sentence(&mut self, width: i32, rows: &[crate::side::Row]) {
        use crate::side::Kind;
        let text = match rows {
            [row] if matches!(row.kind, Kind::Note | Kind::Trust) => crate::chrome_text(&row.name),
            _ => String::new(),
        };
        let key = (text, width);
        if key == self.side_sentence.0 {
            return;
        }
        let chrome = self.ui_text;
        self.use_ui_metrics(true);
        // `pad` of `draw_side`, on both sides
        let room = width as f32 - (20.0 * self.dpi_scale).ceil();
        let lines = self.wrap_error_detail(&key.0, room.max(1.0));
        let lines = lines.into_iter().map(String::from).collect();
        self.use_ui_metrics(chrome);
        self.side_sentence = (key, lines);
    }

    /// The side panel's geometry in a window `w` by `h`, `width` pixels wide.
    pub fn side_geo(
        &self,
        width: i32,
        (win_w, h): (i32, i32),
        section: crate::side::Section,
        elevated: bool,
    ) -> crate::side::Geo {
        let bar = self.tab_bar_h().round() as i32;
        let x = if crate::lang::rtl() { win_w - width } else { 0 };
        let mut geo = crate::side::Geo::new(
            (x, bar, width, (h - bar).max(0)),
            self.ui_cell_h().round() as i32,
            section,
            crate::side::Section::all(elevated),
        );
        // a sentence alone in the list takes the lines it needs
        if section != crate::side::Section::Tabs {
            let more = self.side_sentence.1.len().saturating_sub(1) as i32;
            geo.row_h += more * self.ui_cell_h().round() as i32;
        }
        geo
    }

    /// Is a row of the panel's list too long to be read whole? A guess by
    /// columns, good enough to decide whether its path is worth a tooltip.
    pub fn side_row_cut(&self, geo: &crate::side::Geo, row: &crate::side::Row) -> bool {
        let columns = 5 + row.depth.min(12) as usize * 2 + cells_of(&row.name);
        row.kind != crate::side::Kind::Note && columns as f32 * self.ui_cell_w() > geo.list.2 as f32
    }

    /// A file of a repository in `room` pixels. Its own name is what is looked
    /// for: it comes first, and its folder gives way when there is no room.
    pub(super) fn file_label(
        &mut self,
        path: &str,
        (ink, soft): (crate::skin::Rgb, crate::skin::Rgb),
        room: f32,
        style: u8,
    ) -> Vec<Seg> {
        let (folder, name) = match path.rsplit_once('/') {
            Some((folder, name)) if !name.is_empty() => (folder, name),
            _ => ("", path),
        };
        let name = self.fit_title(&crate::chrome_text(name), ink, room);
        let mut segs = vec![Seg {
            text: name,
            fg: ink,
            style,
        }];
        if folder.is_empty() {
            return segs;
        }
        segs[0].text.push_str("  ");
        let left = room - self.measure(&segs, true);
        if left > self.cell_w * 3.0 {
            let folder = self.fit_title(&crate::chrome_text(folder), soft, left);
            segs.push(Seg::plain(folder, soft));
            // first means rightmost where rows start on the right
            if crate::lang::rtl() {
                segs[0].text = format!("  {}", segs[0].text.trim_end());
                segs.swap(0, 1);
            }
        }
        segs
    }

    /// The optional side panel: its sections, what the list is about, the list.
    pub fn draw_side(
        &mut self,
        out: &mut Vec<Vertex>,
        geo: &crate::side::Geo,
        section: crate::side::Section,
        side: &crate::side::Side,
        tabs: &[CockpitEntry],
    ) {
        use crate::side::{Hit, Kind, Section};
        let ground = self.skin.frame;
        let ink = self.skin.text;
        let muted = self.skin.dim;
        let picked_fill = c4(self.skin.sel, 255);
        // the system's hover colour is its card's, and the ink on it is not
        let hover_fill = if self.high_contrast {
            picked_fill
        } else {
            c4(self.skin.hover, 255)
        };
        let on_fill = self.skin.sel_text;
        let line = self.cell_h.ceil() as i32;
        let icon_w = (self.cell_h * 1.2).round() as i32;
        let r = self.card_r() / 2;
        let pad = (10.0 * self.dpi_scale).round() as i32;
        let lead = crate::lang::lead_x;
        let trail = crate::lang::trail_x;

        let (px, py, pw, ph) = geo.panel;
        push_rect(out, geo.panel, px, py, pw, ph, c4(ground, 255));

        for (i, &s) in geo.shown.iter().enumerate() {
            let (x, y, w, h) = geo.sections[i];
            let pill = (x + 4, y + 5, w - 8, h - 8);
            let fill = if s == section {
                Some(picked_fill)
            } else {
                (side.hover == Some(Hit::Section(s))).then_some(hover_fill)
            };
            if let Some(fill) = fill {
                self.rounded(out, geo.panel, pill, r, true, fill);
            }
            let fg = if fill.is_some() { on_fill } else { muted };
            self.draw_icon(out, geo.panel, pill, s.icon(), pt::ICON, fg);
        }

        let (hx, hy, hw, hh) = geo.head;
        let ty = hy + (hh - line) / 2;
        let label = [Seg {
            text: section.label().into(),
            fg: ink,
            style: ST_BOLD,
        }];
        let label_w = self.measure(&label, true).ceil() as i32;
        let x = lead(hx, hw, pad, label_w);
        self.draw_run(&label, true, out, geo.head, x as f32, ty, 1.0);
        let about = match section {
            Section::Tabs => tabs.len().to_string(),
            _ => crate::chrome_text(&side.title),
        };
        let about = self.fit_title(&about, muted, (hw - pad * 3 - label_w) as f32);
        let about = [Seg::plain(about, muted)];
        let about_w = self.measure(&about, true).ceil() as i32;
        let x = trail(hx, hw, pad, about_w);
        self.draw_run(&about, true, out, geo.head, x as f32, ty, 1.0);

        let count = match section {
            Section::Tabs => tabs.len(),
            _ => side.rows.len(),
        };
        let first = (side.scroll / geo.row_h.max(1)).max(0) as usize;
        let fits = (geo.list.3 / geo.row_h.max(1)) as usize + 2;
        let clip = geo.list;
        for i in first..count.min(first + fits) {
            let (x, y, w, h) = geo.row(i, side.scroll);
            let closing = side.hover == Some(Hit::Close(i));
            let hovered = closing || side.hover == Some(Hit::Row(i));
            let active = section == Section::Tabs && tabs[i].active;
            let note = section != Section::Tabs && side.rows[i].kind == Kind::Note;
            let lit = active || (hovered && !note);
            if lit {
                let fill = if active { picked_fill } else { hover_fill };
                self.rounded(out, clip, (x + 4, y + 1, w - 8, h - 2), r, true, fill);
            }
            if side.sel == Some(i) {
                // where the keyboard is: a frame, so it is told from the
                // filled row of the tab on screen
                let line = c4(self.skin.accent, 255);
                let t = (1.5 * self.dpi_scale).round().max(1.0) as i32;
                let (fx, fy, fw, fh) = (x + 4, y + 1, w - 8, h - 2);
                push_rect(out, clip, fx, fy, fw, t, line);
                push_rect(out, clip, fx, fy + fh - t, fw, t, line);
                push_rect(out, clip, fx, fy, t, fh, line);
                push_rect(out, clip, fx + fw - t, fy, t, fh, line);
            }
            // High Contrast fills a row with the selection colour, and only
            // the text colour that goes with it may be on that
            let (fg, soft) = match lit {
                true => (on_fill, if self.high_contrast { on_fill } else { muted }),
                false => (ink, muted),
            };
            if section == Section::Tabs {
                let tab = &tabs[i];
                let top = y + (h - line * 2) / 2;
                let icon = self.em(pt::ICON);
                let at = lead(x, w, pad, icon);
                let tint = if active && !self.high_contrast {
                    self.skin.accent
                } else {
                    soft
                };
                self.draw_icon(out, clip, (at, y, icon, h), tab.icon, pt::ICON, tint);
                // the state where the close button comes under the pointer
                let d = self.px(4.0).max(3) * 2;
                let state = tab.attention || tab.busy;
                if state && !hovered {
                    let fill = match (self.high_contrast, tab.attention) {
                        (true, _) => fg,
                        (_, true) => self.skin.warn,
                        _ => self.skin.accent,
                    };
                    let spot = (trail(x, w, pad, d), y + (h - d) / 2, d, d);
                    self.rounded(out, clip, spot, d / 2, true, c4(fill, 255));
                }
                let inset = pad + icon + pad;
                let end = match (hovered, state) {
                    (true, _) => geo.close(i, 0).2 + 6,
                    (_, true) => pad * 2 + d,
                    _ => pad,
                };
                let room = (w - inset - end) as f32;
                for (n, (text, fg)) in [(&tab.title, fg), (&tab.status, soft)]
                    .into_iter()
                    .enumerate()
                {
                    let text: String = text.chars().take(200).collect();
                    let seg = [Seg::plain(self.fit_title(&text, fg, room), fg)];
                    let tw = self.measure(&seg, true).ceil() as i32;
                    let tx = lead(x, w, inset, tw) as f32;
                    self.draw_run(&seg, true, out, clip, tx, top + n as i32 * line, 1.0);
                }
                if hovered {
                    let (cx, cy, cw, ch) = geo.close(i, side.scroll);
                    if closing {
                        let fill = c4(self.skin.raise, 255);
                        self.rounded(out, clip, (cx, cy, cw, ch), r, true, fill);
                    }
                    self.draw_icon(out, clip, (cx, cy, cw, ch), crate::icons::CLOSE, 13.0, fg);
                }
                continue;
            }
            let row = &side.rows[i];
            if self.side_sentence.1.len() > 1 {
                let color = match row.kind {
                    Kind::Trust => self.skin.accent,
                    _ => muted,
                };
                let lines = self.side_sentence.1.clone();
                let top = y + (h - line * lines.len() as i32) / 2;
                for (n, text) in lines.into_iter().enumerate() {
                    let seg = [Seg::plain(text, color)];
                    let tw = self.measure(&seg, true).ceil() as i32;
                    let tx = lead(x, w, pad, tw) as f32;
                    let ty = top + n as i32 * line;
                    self.draw_run(&seg, true, out, clip, tx, ty, 1.0);
                }
                continue;
            }
            let ty = y + (h - line) / 2;
            let mut inset = pad + row.depth.min(12) * icon_w * 2 / 3;
            let mut end = pad;
            let icon = match row.kind {
                Kind::Folder { open: true } => Some(crate::icons::FOLDER_OPEN),
                Kind::Folder { open: false } => Some(crate::icons::FOLDER),
                Kind::File => Some(crate::icons::FILE),
                Kind::Change(_) | Kind::Note | Kind::Trust => None,
            };
            if let Some(icon) = icon {
                let side = self.em(pt::ICON);
                let square = (lead(x, w, inset, side), y, side, h);
                self.draw_icon(out, clip, square, icon, pt::ICON, soft);
                inset += side + self.px(pt::ICON_GAP);
            }
            if let Kind::Change(letter) = row.kind {
                let color = match letter {
                    'A' | 'U' => self.skin.accent,
                    'D' | '!' => self.skin.danger,
                    _ => self.skin.warn,
                };
                let color = if self.high_contrast { fg } else { color };
                let seg = [Seg {
                    text: letter.to_string(),
                    fg: color,
                    style: ST_BOLD,
                }];
                let lw = self.measure(&seg, true).ceil() as i32;
                let lx = trail(x, w, pad, lw) as f32;
                self.draw_run(&seg, true, out, clip, lx, ty, 1.0);
                end += lw + pad / 2;
            }
            let room = (w - inset - end) as f32;
            let segs = match row.kind {
                Kind::Change(_) => self.file_label(&row.name, (fg, soft), room, 0),
                _ => {
                    // a row that does something when pressed looks like a link
                    let color = match row.kind {
                        Kind::Note => muted,
                        Kind::Trust => self.skin.accent,
                        _ => fg,
                    };
                    let name = self.fit_title(&crate::chrome_text(&row.name), color, room);
                    vec![Seg::plain(name, color)]
                }
            };
            let tw = self.measure(&segs, true).ceil() as i32;
            let tx = lead(x, w, inset, tw) as f32;
            self.draw_run(&segs, true, out, clip, tx, ty, 1.0);
        }

        let hidden = geo.max_scroll(count);
        if hidden > 0 {
            let (x, y, w, h) = clip;
            let bar = (3.0 * self.dpi_scale).round() as i32;
            let long = (i64::from(h) * i64::from(h) / i64::from(h + hidden)) as i32;
            let long = long.max(bar * 6).min(h);
            let at = i64::from(h - long) * i64::from(side.scroll.min(hidden)) / i64::from(hidden);
            let thumb = (trail(x, w, 2, bar), y + at as i32, bar, long);
            self.rounded(
                out,
                clip,
                thumb,
                bar / 2,
                true,
                c4(self.toggle_off_track(), 255),
            );
        }
    }
}
