//! The command palette, the menus and the prompt picker.

use super::*;

impl Renderer {
    /// Shared geometry for painting and pointer input, independent of terminal zoom.
    pub fn palette_layout(
        &self,
        fw: usize,
        fh: usize,
        count: usize,
        selected: usize,
    ) -> PaletteLayout {
        let (fw, fh) = (fw as i32, fh as i32);
        let dpi = self.dpi_scale;
        let margin = (16.0 * dpi).round() as i32;
        let margin = margin.min(fw / 8).min(fh / 8).max(0);
        let top = (self.tab_bar_h() as i32).min(fh / 5) + margin;
        let available = (fh - top - margin).max(0);
        // `compact` is the short-window squeeze. System text size is a
        // separate multiplier, so a 150% slider on a tall window stays at
        // compact 1.0 and the face simply gets larger.
        let preferred = 240.0 * dpi * self.system_text_scale;
        let compact = (available as f32 / preferred).min(1.0);
        let px = |n: f32| {
            (n * dpi * self.system_text_scale * compact)
                .round()
                .max(1.0) as i32
        };
        let pad = px(12.0);
        let (title_h, query_h, footer_h, row_h) = (px(36.0), px(38.0), px(28.0), px(38.0));
        let fixed = title_h + query_h + footer_h + pad * 4;
        let capacity = ((available - fixed).max(0) / row_h) as usize;
        let shown = count.min(12).min(capacity);
        let width = ((fw as f32 * 0.7).round() as i32)
            .clamp(
                (560.0 * dpi * self.system_text_scale) as i32,
                (900.0 * dpi * self.system_text_scale) as i32,
            )
            .min((fw - margin * 2).max(0));
        let height = (fixed + row_h * shown as i32).min(available);
        let x = (fw - width) / 2;
        let y = top + (available - height) / 5;
        let inner_w = (width - pad * 2).max(0);
        let first = selected
            .saturating_sub(shown.saturating_sub(1))
            .min(count.saturating_sub(shown));
        let rows = (0..shown)
            .map(|i| {
                (
                    first + i,
                    (
                        x + pad,
                        y + title_h + query_h + pad * 3 + i as i32 * row_h,
                        inner_w,
                        row_h,
                    ),
                )
            })
            .collect();
        PaletteLayout {
            card: (x, y, width, height),
            title: (x + pad, y + pad, inner_w, title_h),
            query: (x + pad, y + title_h + pad * 2, inner_w, query_h),
            rows,
            footer: (x + pad, y + height - footer_h - pad, inner_w, footer_h),
            text_scale: compact.max(0.01),
        }
    }

    /// How wide a menu of these rows is: its longest name and shortcut side by
    /// side, whole in every language, up to a limit that a name a user or a
    /// plugin wrote can reach. The first actions' names may go past it.
    pub(crate) fn menu_width(&mut self, rows: &[MenuNeed<'_>]) -> i32 {
        let (mut name, mut end, mut quick, mut quicks) = (0, 0, 0, 0);
        for row in rows {
            let label = self.ui_width(&[Seg::plain(row.label, (0, 0, 0))]);
            if row.quick {
                // drawn a little smaller than the rest
                quick = quick.max((label as f32 * QUICK_TEXT).ceil() as i32);
                quicks += 1;
                continue;
            }
            name = name.max(label);
            let hint = match row.hint {
                "" => 0,
                hint => self.ui_width(&[Seg::plain(hint, (0, 0, 0))]) + self.px(24.0),
            };
            let unit = (self.ui_cell_h() * 0.5).round() as i32;
            end = end.max(hint).max(match row.end {
                MenuEnd::Nothing => 0,
                MenuEnd::Arrow => self.px(pt::ICON) + unit,
                MenuEnd::Colors => unit * 6,
            });
        }
        let edges = (self.px(pt::MENU_PAD) + self.px(10.0)) * 2;
        let icon = self.em(pt::ICON) + self.px(11.0);
        let row = edges + icon + name + end + 2;
        let quick_row = |cell: i32| self.px(pt::MENU_PAD) * 2 + quicks * cell;
        // Bayan's own words, narrowed by a fifth at most: Tamil's need more
        // than the limit
        let least = quick_row((quick * 4 + 4) / 5 + self.px(4.0) + 1);
        (row.max(quick_row(quick + self.px(12.0))))
            .clamp(self.em(220.0), self.em(520.0))
            .max(least)
    }

    /// How tall a menu's rows are here, and the room the window has for them.
    pub(crate) fn menu_fit<'a>(
        &self,
        fh: usize,
        shapes: &'a [crate::menu::Shape],
    ) -> crate::menu::Fit<'a> {
        let line = self.ui_cell_h();
        crate::menu::Fit {
            shapes,
            quick: (shapes.iter())
                .take_while(|s| **s == crate::menu::Shape::Quick)
                .count(),
            quick_h: self
                .px(pt::MENU_QUICK)
                .max((line * 1.6 + self.px(pt::ICON) as f32) as i32),
            row_h: self
                .px(pt::MENU_ROW)
                .max((line + 14.0 * self.dpi_scale) as i32),
            rule_h: self.px(pt::MENU_RULE),
            room: (fh as i32 - self.px(pt::MENU_PAD) * 2 - 8).max(0),
        }
    }

    /// The right-click menu: a narrow card at the pointer. Only `card` and
    /// `rows` mean anything; the title, query and footer are empty, so the
    /// palette's hit-testing works on it unchanged. Every row is shown (the
    /// list is short) unless the window is too short, and then the rows
    /// that fit, from `first` on.
    pub(crate) fn menu_layout(
        &self,
        fw: usize,
        fh: usize,
        shapes: &[crate::menu::Shape],
        first: usize,
        anchor: (f64, f64),
        width: i32,
    ) -> PaletteLayout {
        let pad = self.px(pt::MENU_PAD);
        let width = width.min((fw as i32 - 8).max(0));
        let fit = self.menu_fit(fh, shapes);
        let (quick, quick_h) = (fit.quick, fit.quick_h);
        let first = fit.first(first);
        let (shown, used) = fit.shown(first);
        let (x, y) = menu_origin(anchor, (width, pad * 2 + used), (fw as i32, fh as i32));
        // clear of the window's edges, which a card would seem to be cut by
        let off = |at: i32, size: i32, all: usize| at.min(all as i32 - size - 4).max(4);
        let (x, y) = (off(x, width, fw), off(y, pad * 2 + used, fh));
        let inner = width - pad * 2;
        let mut top = y + pad;
        let rows = (first..first + shown)
            .map(|i| {
                if i < quick {
                    let each = inner / quick as i32;
                    let at = crate::lang::lead_x(x + pad, inner, i as i32 * each, each);
                    if i + 1 == quick {
                        top += quick_h;
                    }
                    return (i, (at, y + pad, each, quick_h));
                }
                let rect = (x + pad, top, inner, fit.height(i));
                top += rect.3;
                (i, rect)
            })
            .collect();
        PaletteLayout {
            card: (x, y, width, pad * 2 + used),
            title: (x, y, 0, 0),
            query: (x, y, 0, 0),
            rows,
            footer: (x, y + pad * 2 + used, 0, 0),
            text_scale: 1.0,
        }
    }

    /// Pixel width a row's shortcut takes, gap included (0 for none).
    pub(super) fn hint_width(&mut self, hint: &str) -> i32 {
        if hint.is_empty() {
            return 0;
        }
        let seg = [Seg::plain(hint, (0, 0, 0))];
        self.measure(&seg, true).ceil() as i32 + (16.0 * self.dpi_scale) as i32
    }

    /// Draw a row's shortcut ("Ctrl+Shift+E") at `x`, muted; returns the
    /// width it took including the gap before the label.
    pub(super) fn draw_row_hint(
        &mut self,
        out: &mut Vec<Vertex>,
        hint: &str,
        rect: Rect,
        x: i32,
        picked: bool,
    ) -> i32 {
        if hint.is_empty() {
            return 0;
        }
        let w = self.hint_width(hint);
        let seg = [Seg::plain(
            hint,
            if picked {
                self.skin.sel_text
            } else {
                self.skin.dim
            },
        )];
        self.draw_run(
            &seg,
            true,
            out,
            rect,
            x as f32,
            rect.1 + (rect.3 - self.cell_h as i32) / 2,
            1.0,
        );
        w
    }

    /// The icon at a row's reading edge; returns the room it takes. A row
    /// without one keeps its label in line with the others.
    pub(super) fn draw_row_icon(
        &mut self,
        out: &mut Vec<Vertex>,
        row: &MenuRow,
        icons: bool,
        rect: Rect,
        inset: i32,
        picked: bool,
    ) -> i32 {
        if !icons {
            return 0;
        }
        let size = (pt::ICON * self.dpi_scale * self.system_text_scale).round() as i32;
        if let Some(icon) = row.icon {
            let ink = if row.destructive {
                self.skin.danger
            } else if picked {
                self.skin.sel_text
            } else {
                self.skin.text
            };
            let x = crate::lang::lead_x(rect.0, rect.2, inset, size);
            self.draw_icon(out, rect, (x, rect.1, size, rect.3), icon, pt::ICON, ink);
        }
        size + self.px(11.0)
    }

    /// What closes a row at its far edge when it has no shortcut: an arrow for
    /// a menu inside, a theme's colours. Returns the room it takes.
    pub(super) fn draw_row_end(
        &mut self,
        out: &mut Vec<Vertex>,
        row: &MenuRow,
        rect: Rect,
        inset: i32,
        picked: bool,
    ) -> i32 {
        let unit = (self.cell_h * 0.5).round() as i32;
        if row.submenu {
            let ink = if picked {
                self.skin.sel_text
            } else {
                self.skin.dim
            };
            let arrow = if crate::lang::rtl() {
                crate::icons::CHEVRON_LEFT
            } else {
                crate::icons::CHEVRON_RIGHT
            };
            let size = self.px(pt::ICON);
            let x = crate::lang::trail_x(rect.0, rect.2, inset, size);
            self.draw_icon(out, rect, (x, rect.1, size, rect.3), arrow, 15.0, ink);
            return size + unit;
        }
        let Some(colors) = row.swatch else {
            return 0;
        };
        let w = unit * colors.len() as i32;
        let x = crate::lang::trail_x(rect.0, rect.2, inset, w);
        let y = rect.1 + (rect.3 - unit) / 2;
        let edge = c4(self.skin.line, 255);
        push_rect(out, rect, x - 1, y - 1, w + 2, unit + 2, edge);
        for (i, &color) in colors.iter().enumerate() {
            push_rect(
                out,
                rect,
                x + i as i32 * unit,
                y,
                unit,
                unit,
                c4(color, 255),
            );
        }
        w + unit
    }

    /// The right-click menu. No backdrop: the terminal stays readable around
    /// it, as under any native popup. Labels are right-aligned (the UI is
    /// Arabic); a typed filter shows as an accent line under the card.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_menu(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        rows: &[MenuRow],
        sel: usize,
        first: usize,
        anchor: (f64, f64),
        width: i32,
        query: &str,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let shapes: Vec<_> = rows.iter().map(MenuRow::shape).collect();
        let layout = self.menu_layout(fw, fh, &shapes, first, anchor, width);
        let saved = (self.metrics, self.cell_w, self.cell_h);
        self.metrics = Metrics::new(self.ui_font_px(), self.ui_cell_h());
        self.cell_w = self.ui_cell_w();
        self.cell_h = self.metrics.line_height;
        let (x, y, w, h) = layout.card;
        let accent = self.skin.accent;
        let inset = self.px(10.0);
        let r = self.px(pt::SMALL_R);
        let fill = c4(self.skin.card, 255);
        self.card(out, whole, (x, y, w, h), fill);
        // where in a list too long for the window these rows are
        let shown = layout.rows.len();
        if let Some(&(first, (_, top, _, rh))) = layout.rows.first() {
            if shown < rows.len() {
                let track = rh * shown as i32;
                let at = |i: usize| (track as i64 * i as i64 / rows.len() as i64) as i32;
                push_rect(
                    out,
                    whole,
                    crate::lang::trail_x(x, w, 2, 3),
                    top + at(first),
                    3,
                    at(shown).max(8),
                    c4(self.skin.dim, 255),
                );
            }
        }
        let icons = rows.iter().any(|r| r.icon.is_some());
        for &(idx, rect @ (rx, ry, rw, rh)) in &layout.rows {
            // Phase 4a: a divider is a hairline, never a selected row.
            if rows[idx].separator {
                let line = c4(self.skin.line, 255);
                let w = (rw - inset * 2).max(0);
                push_rect(out, layout.card, rx + inset, ry + rh / 2, w, 1, line);
                continue;
            }
            let picked = idx == sel;
            if picked {
                let fill = c4(self.skin.sel, 255);
                self.rounded(out, layout.card, rect, r, true, fill);
            }
            if rows[idx].quick {
                self.draw_quick(out, &rows[idx], rect, picked);
                continue;
            }
            // the shortcut sits at the far end, muted, in reading order;
            // the label keeps the rest of the row
            let gap = (16.0 * self.dpi_scale) as i32;
            let hint_x = if crate::lang::rtl() {
                rx + inset
            } else {
                rx + rw - inset - self.hint_width(&rows[idx].hint) + gap
            };
            let hint_w = self.draw_row_hint(out, &rows[idx].hint, rect, hint_x, picked)
                + self.draw_row_end(out, &rows[idx], rect, inset, picked);
            let icon_w = self.draw_row_icon(out, &rows[idx], icons, rect, inset, picked);
            let room = (rw - inset * 2 - hint_w - icon_w).max(0) as f32;
            let label = self.guard_label(&rows[idx].label, room);
            let normal = if rows[idx].destructive {
                self.skin.danger
            } else {
                self.skin.text
            };
            let seg = [Seg {
                text: label,
                fg: if picked { self.skin.sel_text } else { normal },
                style: 0,
            }];
            let tw = self.measure(&seg, true);
            self.draw_run(
                &seg,
                true,
                out,
                rect,
                crate::lang::lead_x(rx, rw, inset + icon_w, tw.ceil() as i32) as f32,
                ry + (rh - self.cell_h as i32) / 2,
                1.0,
            );
        }
        if !query.is_empty() {
            push_rect(out, whole, x, y + h, w, 2, c4(accent, 255));
        }
        self.restore_panel(saved);
    }

    /// One of the menu's first actions: its icon over its name.
    pub(super) fn draw_quick(
        &mut self,
        out: &mut Vec<Vertex>,
        row: &MenuRow,
        rect: Rect,
        picked: bool,
    ) {
        let ink = if picked {
            self.skin.sel_text
        } else {
            self.skin.text
        };
        let line = self.cell_h.ceil() as i32;
        let icon_h = self.px(pt::ICON + 6.0);
        let top = rect.1 + (rect.3 - line - icon_h) / 2;
        if let Some(icon) = row.icon {
            let spot = (rect.0, top, rect.2, self.px(pt::ICON));
            self.draw_icon(out, rect, spot, icon, 17.0, ink);
        }
        let saved = self.apply_panel_fit(QUICK_TEXT);
        // four long names side by side are narrowed, never cut
        let seg = [Seg::plain(row.label.as_str(), ink)];
        let fit = self.squeeze(&seg, rect.2 - self.px(4.0));
        let w = self.measure(&seg, true) * fit;
        let x = rect.0 as f32 + (rect.2 as f32 - w) / 2.0;
        self.draw_run(&seg, true, out, rect, x, top + icon_h, fit);
        self.restore_panel(saved);
    }

    /// The command palette (Ctrl+Shift+P). Query line, filtered rows, hint.
    /// `rows` is already filtered by the caller — the renderer never decides
    /// what matches, so the list drawn and the list Enter runs cannot differ.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_palette(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        query: &str,
        rows: &[MenuRow],
        sel: usize,
        head: crate::PaletteHead,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 110));
        let layout = self.palette_layout(fw, fh, rows.len(), sel);
        let saved_metrics = self.metrics;
        let saved_cells = (self.cell_w, self.cell_h);
        // This drawer also works outside the chrome pass: terminal zoom
        // never sizes palette text. Very short windows scale the UI together.
        self.metrics = Metrics::new(
            self.ui_font_px() * layout.text_scale,
            self.ui_cell_h() * layout.text_scale,
        );
        self.cell_w = self.ui_cell_w() * layout.text_scale;
        self.cell_h = self.metrics.line_height;
        let (x, y, w, h) = layout.card;
        let inset = (12.0 * self.dpi_scale * layout.text_scale).round() as i32;
        let fill = c4(self.skin.card, 255);
        self.card(out, whole, (x, y, w, h), fill);
        let (tx, ty, twidth, th) = layout.title;
        for i in
            (0..crate::PALETTE_TABS.len()).filter(|_| matches!(head, crate::PaletteHead::Tabs(_)))
        {
            let rect @ (x, y, w, h) = layout.tab(i);
            let on = head == crate::PaletteHead::Tabs(i);
            let fg = if on {
                let fill = c4(self.skin.sel, 255);
                let pill = (x + 2, y + 2, w - 4, h - 4);
                self.rounded(out, layout.card, pill, self.card_r() / 2, true, fill);
                self.skin.sel_text
            } else {
                self.skin.dim
            };
            let label = crate::palette_tab_label(crate::PALETTE_TABS[i]);
            let seg = [Seg {
                text: self.guard_label(label, (w - inset) as f32),
                fg,
                style: if on { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let lx = x as f32 + (w as f32 - lw) / 2.0;
            let ly = y + (h - self.cell_h as i32) / 2;
            self.draw_run(&seg, true, out, rect, lx, ly, 1.0);
        }
        if let crate::PaletteHead::Title(title) = head {
            let title = [Seg {
                text: title.into(),
                fg: self.skin.text,
                style: ST_BOLD,
            }];
            let tw = self.measure(&title, true);
            self.draw_run(
                &title,
                true,
                out,
                layout.title,
                crate::lang::lead_x(tx, twidth, 0, tw.ceil() as i32) as f32,
                ty + (th - self.cell_h as i32) / 2,
                1.0,
            );
        }
        let hint = match head {
            crate::PaletteHead::Tabs(0) => {
                crate::lang::tr("ابحث عن أمر أو طرفية…", "Search for a command or shell…")
            }
            _ => crate::lang::tr("بحث…", "Search…"),
        };
        self.search_field(out, layout.query, query, hint, true);
        let icons = rows.iter().any(|r| r.icon.is_some());
        for &(idx, rect @ (rx, ry, rw, rh)) in &layout.rows {
            if rows[idx].separator {
                // the title of a part, on the lower half of its line
                let seg = [Seg {
                    text: self.guard_label(&rows[idx].label, (rw - inset * 2) as f32),
                    fg: self.skin.dim,
                    style: ST_BOLD,
                }];
                let small = 0.88;
                let tw = (self.measure(&seg, true) * small).ceil() as i32;
                let x = crate::lang::lead_x(rx, rw, inset, tw) as f32;
                let y = ry + rh - self.cell_h as i32 - 2;
                self.draw_run(&seg, true, out, rect, x, y, small);
                continue;
            }
            let picked = idx == sel;
            if picked {
                let fill = c4(self.skin.sel, 255);
                self.rounded(
                    out,
                    layout.card,
                    (rx, ry + 1, rw, rh - 2),
                    self.card_r() / 2,
                    true,
                    fill,
                );
            }
            // the name at the reading edge, its shortcut at the other one
            let gap = (16.0 * self.dpi_scale) as i32;
            let hw = self.hint_width(&rows[idx].hint);
            let hint_w = self.draw_row_hint(
                out,
                &rows[idx].hint,
                rect,
                crate::lang::trail_x(rx, rw, inset, hw - gap),
                picked,
            ) + self.draw_row_end(out, &rows[idx], rect, inset, picked);
            let icon_w = self.draw_row_icon(out, &rows[idx], icons, rect, inset, picked);
            let text = self.guard_label(
                &rows[idx].label,
                (rw - inset * 2 - hint_w - icon_w).max(0) as f32,
            );
            let seg = [Seg {
                text,
                fg: if picked {
                    self.skin.sel_text
                } else {
                    self.skin.text
                },
                style: 0,
            }];
            let label_w = self.measure(&seg, true).ceil() as i32;
            self.draw_run(
                &seg,
                true,
                out,
                rect,
                crate::lang::lead_x(rx, rw, inset + icon_w, label_w) as f32,
                ry + (rh - self.cell_h as i32) / 2,
                1.0,
            );
        }
        let hint = if w < (500.0 * self.dpi_scale) as i32 {
            "Enter · Esc".into()
        } else {
            palette_hint(rows.iter().filter(|r| !r.separator && !r.aside).count())
        };
        let hint = self.guard_label(&hint, (layout.footer.2 - inset * 2).max(0) as f32);
        // In the interface's own direction, so each key sits before what it
        // does: an Arabic line forced left to right read "تشغيل Esc إغلاق".
        let hint = [Seg::plain(hint, self.skin.dim)];
        let hint_w = self.measure(&hint, true).ceil() as i32;
        self.draw_run(
            &hint,
            true,
            out,
            layout.footer,
            crate::lang::lead_x(layout.footer.0, layout.footer.2, inset, hint_w) as f32,
            layout.footer.1 + (layout.footer.3 - self.cell_h as i32).max(0) / 2,
            1.0,
        );
        self.metrics = saved_metrics;
        (self.cell_w, self.cell_h) = saved_cells;
    }

    /// Minimal SGR reader for preview text: enough of oh-my-posh's output to
    /// colour it faithfully (24-bit foreground, reset). Background runs are
    /// dropped rather than approximated — a preview that invents colours it
    /// cannot draw is worse than one that shows the shapes honestly.
    pub(super) fn ansi_segments(&self, bytes: &[u8], default_fg: (u8, u8, u8)) -> Vec<Seg> {
        let text = String::from_utf8_lossy(bytes);
        let mut segs = Vec::new();
        let mut fg = default_fg;
        let mut buf = String::new();
        let mut it = text.chars().peekable();
        while let Some(c) = it.next() {
            if c != ESC {
                if c != '\n' && c != '\r' {
                    buf.push(c);
                }
                continue;
            }
            // OSC (ESC ]) carries title and hyperlink payloads, not colour.
            // Skip to its terminator, or the text leaks into the preview:
            // the first render showed ']8;;file:C:/...' and ']0; ~\\Bayan'.
            if it.peek() == Some(&']') {
                let mut prev = '\0';
                for c in it.by_ref() {
                    if c == '\u{7}' || (c == '\\' && prev == ESC) {
                        break;
                    }
                    prev = c;
                }
                continue;
            }
            if it.peek() != Some(&'[') {
                continue;
            }
            it.next();
            let mut code = String::new();
            for c in it.by_ref() {
                if c.is_ascii_alphabetic() {
                    if c == 'm' {
                        if !buf.is_empty() {
                            segs.push(Seg {
                                text: std::mem::take(&mut buf),
                                fg,
                                style: ST_MONO,
                            });
                        }
                        let n: Vec<u32> = code.split(';').filter_map(|p| p.parse().ok()).collect();
                        match n.as_slice() {
                            [] | [0] => fg = default_fg,
                            [38, 2, r, g, b, ..] => fg = (*r as u8, *g as u8, *b as u8),
                            _ => {}
                        }
                    }
                    break;
                }
                code.push(c);
            }
        }
        if !buf.is_empty() {
            segs.push(Seg {
                text: buf,
                fg,
                style: ST_MONO,
            });
        }
        segs
    }

    /// The prompt picker: each theme's name above its REAL rendered prompt.
    pub fn draw_posh(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        names: &[String],
        previews: &[Option<Vec<u8>>],
        sel: usize,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        const MAX: usize = 9;
        let (pad, edge) = (self.px(pt::CARD_PAD), self.px(pt::PANEL_PAD));
        let line = self.cell_h.ceil() as i32;
        let rh = line * 2 + self.px(14.0);
        let (title_h, gap) = (self.dialog_title_h(), self.px(12.0));
        let bar = self.tab_bar_h() as i32;
        let fixed = pad * 2 + title_h + gap * 2 + line;
        let room = ((fh as i32 - bar - self.px(16.0) - fixed) / rh).max(1) as usize;
        let shown = names.len().min(MAX).min(room);
        let w = self.em(640.0).min(fw as i32 - self.px(40.0));
        let h = fixed + rh * shown as i32;
        let x = (fw as i32 - w) / 2;
        let y = self.dialog_y(fh as i32, h);
        self.dialog(out, whole, (x, y, w, h));
        let (left, inner) = (x + pad, w - pad * 2);
        let title = crate::lang::tr("شكل الموجِّه — معاينة حيّة", "Prompt style — live preview");
        let icon = (crate::icons::PALETTE, self.skin.accent);
        self.dialog_title(out, whole, (left, y + pad, inner), icon, title);

        let first = sel
            .saturating_sub(shown.saturating_sub(1))
            .min(names.len().saturating_sub(shown));
        for i in 0..shown {
            let idx = first + i;
            let row = (
                x + edge,
                y + pad + title_h + gap + rh * i as i32,
                w - edge * 2,
                rh,
            );
            let picked = idx == sel;
            let (ink, soft) = self.list_row(out, whole, row, picked);
            let name_y = row.1 + self.px(7.0);
            let name = self.fit_title(&names[idx], soft, inner as f32);
            self.card_line(out, whole, (left, name_y, inner), &name, soft);
            let clip = (left, row.1, inner, rh);
            match &previews[idx] {
                Some(bytes) => {
                    // oh-my-posh's own bytes, through our own renderer: the
                    // preview and the real prompt cannot disagree, and a
                    // prompt starts at the left in every language
                    let segs = self.ansi_segments(bytes, ink);
                    self.draw_run(&segs, false, out, clip, left as f32, name_y + line, 1.0);
                }
                None => {
                    let text = crate::lang::tr("(تعذّر التصيير)", "(could not render)");
                    self.card_line(out, clip, (left, name_y + line, inner), text, soft);
                }
            }
        }
        let hint = crate::lang::tr(
            "Enter تطبيق · ↑↓ تنقّل · Esc إغلاق",
            "Enter apply · ↑↓ move · Esc close",
        );
        let dim = self.skin.dim;
        let foot = (left, y + h - pad - line, inner);
        self.card_line(out, whole, foot, &crate::lang::keys_line(hint), dim);
    }
}
