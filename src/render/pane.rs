//! One pane: its ground, rows, cursor, badges and scrollbar.

use super::*;

impl Renderer {
    /// Draw one pane's terminal into its rect. Test adapter: production
    /// draws from the pane's frame photograph; a bare `Term` is captured
    /// into a fresh frame here so the render tests keep their seam.
    /// UI/UX 2a: a content background at the user's opacity, PREMULTIPLIED
    /// because the composition surface blends src-over with premultiplied
    /// alpha. At 255 this is exactly `c4(bg, 255)`.
    pub(super) fn content_bg(&self, bg: (u8, u8, u8)) -> [f32; 4] {
        let a = self.content_alpha as f32 / 255.0;
        [
            bg.0 as f32 / 255.0 * a,
            bg.1 as f32 / 255.0 * a,
            bg.2 as f32 / 255.0 * a,
            a,
        ]
    }

    #[cfg(test)]
    pub fn draw_pane<T: alacritty_terminal::event::EventListener>(
        &mut self,
        out: &mut Vec<Vertex>,
        view: &PaneView,
        term: &Term<T>,
    ) {
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(term);
        self.draw_pane_with_selection(out, view, &frame, None);
    }

    pub(crate) fn draw_pane_with_selection(
        &mut self,
        out: &mut Vec<Vertex>,
        view: &PaneView,
        frame: &crate::pane_frame::PaneFrame,
        visual_selection: Option<&VisualSelection>,
    ) {
        self.cell_geometry
            .retain(|(pane, _, _), _| *pane != view.rect);
        self.flow_rows.retain(|(pane, _), _| *pane != view.rect);
        self.flow_cells.retain(|(pane, _, _), _| *pane != view.rect);
        let (px, py, pw, ph) = view.rect;
        let clip = view.rect;
        // UI/UX 2a: the pane's base tint is the frame CLEAR (below inline
        // images, which the GPU draws first); a quad here would cover them.
        let rows = frame.rows;
        let history = frame.history as usize;
        let cursor = frame.cursor;
        let selection = frame.selection_range;
        let selected = |point| match visual_selection {
            Some(visual) => visual.points.contains(&point),
            None => selection.is_some_and(|range| range.contains(point)),
        };
        // scrolled into history: viewport row = grid line + display offset.
        // `shift` is the sub-line remainder, in pixels downward. Zero keeps
        // every y on the row it had before smooth scroll.
        let off = frame.display_offset as i32;
        self.pane_offsets.insert(view.rect, off);
        self.rtl_rows.retain(|(pane, _)| *pane != view.rect);
        self.whole_bidi_rows
            .retain(|(pane, _), _| *pane != view.rect);
        self.restored_columns
            .retain(|(pane, _, _), _| *pane != view.rect);
        let shift = view.scroll_px.max(0);
        let cell_h = self.cell_h;
        let y_at = |row: i32| crate::scroll::content_y(py, row, cell_h, shift);
        let alt = frame.alt_screen;

        // collect the visible grid; paint non-default cell backgrounds as
        // pixel-snapped rects (EasyTer lesson: snap both edges so adjacent
        // cells share a boundary — no 1px seams)
        let mut lines: Vec<Vec<CellInfo>> = Vec::with_capacity(rows);
        lines.resize_with(rows, Vec::new);
        let mut sel_cells: Vec<(usize, usize, usize)> = Vec::new(); // (vrow, col, w)
        let mut hit_cells: Vec<(usize, usize, usize)> = Vec::new();
        let mut other_cells: Vec<(usize, usize, usize)> = Vec::new();
        for (li, span) in frame.row_spans.iter().enumerate() {
            for fc in &frame.cells[span.start..span.end] {
                let point = alacritty_terminal::index::Point::new(
                    alacritty_terminal::index::Line(li as i32 - off),
                    alacritty_terminal::index::Column(fc.col),
                );
                let col = fc.col;
                let w = fc.w();
                // text attributes -> style bits (weight/slant shape into the run;
                // under/strike draw as rects; DIM fades the color; HIDDEN blanks).
                // cell_paint is shared with the mouse hit-test so a click resolves
                // through the same shaped run this frame drew.
                let (mut fg, mut bg, style) = self.cell_paint(fc.fg, fc.bg, fc.flags);
                let ch = if fc.flags.intersects(Flags::HIDDEN) {
                    ' '
                } else {
                    fc.c
                };
                if selected(point) {
                    sel_cells.push((li, col, w));
                    // The overlay path is translucent and sits on top of the
                    // glyphs. High Contrast needs an opaque system selection
                    // with system text, painted as the cell itself.
                    if self.grid_follows_hc {
                        fg = self.chrome.selection_text;
                        bg = self.chrome.selection;
                    }
                }
                if self.grid_follows_hc {
                    fg = self.cached_cell_contrast(fg, bg);
                }
                if view
                    .search_match
                    .is_some_and(|m| *m.start() <= point && point <= *m.end())
                {
                    hit_cells.push((li, col, w));
                } else if in_a_match(view.search_all, point) {
                    other_cells.push((li, col, w));
                }
                let zw = if fc.zw.is_empty() {
                    None
                } else {
                    Some(fc.zw.clone())
                };
                let ul = fc.ul.map_or(fg, |c| self.ansi_rgb(c));
                lines[li].push(CellInfo {
                    col,
                    w,
                    c: ch,
                    zw,
                    fg,
                    bg,
                    style,
                    ul,
                });
            }
        }

        let ink = if self.grid_follows_hc {
            self.fg
        } else {
            spell_underline(self.bg)
        };
        for word in &frame.spell {
            for (row, cells) in lines.iter_mut().enumerate().skip(word.start.0) {
                if row > word.end.0 {
                    break;
                }
                for cell in cells.iter_mut().filter(|c| word.covers(row, c.col)) {
                    cell.style = (cell.style & !UL_KIND) | ST_UNDERLINE | (UL_CURLY << UL_SHIFT);
                    cell.ul = ink;
                }
            }
        }

        // Into the row's own cells, so an Arabic folder in the prompt shapes
        // and orders the row with the suggestion in it.
        if let Some(cells) = lines
            .get_mut((frame.grid_cursor.line.0 + off) as usize)
            .filter(|_| !frame.ghost.is_empty())
        {
            let from = frame.grid_cursor.column.0;
            let shown = crate::suggest::shown(&frame.ghost, frame.columns.saturating_sub(from));
            let faded = if self.grid_follows_hc {
                self.fg
            } else {
                faded(self.fg, self.bg)
            };
            for (cell, c) in cells.iter_mut().filter(|c| c.col >= from).zip(shown) {
                cell.c = c;
                cell.fg = faded;
            }
        }

        // The branch, only where the row is empty: what is typed comes first.
        if let Some(cells) = frame
            .input_at
            .and_then(|(row, _)| lines.get_mut(usize::try_from(row).ok()?))
            .filter(|_| !frame.branch.is_empty())
        {
            let label = crate::suggest::shown(&frame.branch, MAX_BRANCH);
            let from = frame.columns.saturating_sub(label.len() + 3);
            let empty = |c: &CellInfo| c.col < from || c.c.is_whitespace();
            if from > 0 && cells.iter().all(empty) {
                let ink = if self.grid_follows_hc {
                    self.fg
                } else {
                    faded(self.fg, self.bg)
                };
                let label = std::iter::once('(').chain(label).chain([')']);
                for (cell, c) in cells.iter_mut().filter(|c| c.col > from).zip(label) {
                    cell.c = c;
                    cell.fg = ink;
                }
            }
        }

        self.claude_draft_rows
            .retain(|(pane, _), _| *pane != view.rect);
        if view.claude {
            self.record_claude_draft(view.rect, &lines, frame.columns.saturating_sub(1));
        }

        let native_cursor_row = cursor.point.line.0 + off;
        let native_ccol = cursor.point.column.0;
        let continued_rows = &frame.wrapped;
        // Positioned TUIs and visual-order application output retain their
        // grid. Prose reflow is view-only and keeps the same row budget.
        if view.reorder
            && !alt
            && !view.claude
            && view.line_dir.iter().all(|d| *d == ParagraphDir::Default)
        {
            for row in flow::reflow(&mut lines, continued_rows, frame.columns) {
                let cols = frame.columns;
                self.flow_rows.insert((view.rect, row), cols);
                for cell in &lines[row] {
                    self.flow_cells.insert(
                        (view.rect, cell.col / cols, cell.col % cols),
                        (row, cell.col),
                    );
                }
            }
        }
        let (cursor_vrow, ccol) = self
            .flow_cells
            .get(&(view.rect, native_cursor_row as usize, native_ccol))
            .map(|&(row, col)| (row as i32, col))
            .unwrap_or((native_cursor_row, native_ccol));
        let mut cursor_rect: Option<(i32, i32)> = None; // (x, w) via shaped layout
        let mut walk = ParagraphWalk::default();
        for (li, cells) in lines.iter().enumerate() {
            // The row's direction: SCP stamp, then the wrapped paragraph's
            // direction, then its own first strong letter.
            let explicit = view.line_dir.get(li).copied().unwrap_or_default();
            let continued = continued_rows[li];
            let row_claude = view.claude && view.claude_from.is_none_or(|start| li as i64 >= start);
            let chars = cells
                .iter()
                .flat_map(|ci| std::iter::once(ci.c).chain(ci.zw.iter().flatten().copied()));
            let rtl = cells.iter().any(|ci| is_rtl(ci.c));
            let auto = if !rtl {
                auto_paragraph_dir(chars.clone())
            } else if row_claude {
                // the first letter of a visual row can be its last word
                let text: String = cells.iter().map(|ci| ci.c).collect();
                if crate::bidi::line_is_rtl_visual(&text) {
                    ParagraphDir::Rtl
                } else {
                    ParagraphDir::Ltr
                }
            } else {
                row_dir(chars.clone())
            };
            let rule = if row_claude {
                crate::bidi_table::nearest_rule(lines.len(), li, |i| {
                    lines[i].iter().map(|c| (c.col, c.c))
                })
            } else {
                Vec::new()
            };
            let (dir, follow_rtl) = walk.row(explicit, continued, auto, |dir| {
                if row_claude || !rtl {
                    dir
                } else {
                    row_tail(chars, dir)
                }
            });
            if dir == ParagraphDir::Rtl {
                self.rtl_rows.insert((view.rect, li));
            }
            if let Some(r) = self.paint_row(
                out,
                clip,
                px,
                pw,
                y_at(li as i32),
                li as i32,
                cells,
                view,
                alt,
                cursor_vrow,
                ccol,
                dir,
                follow_rtl,
                continued_rows[li + 1],
                &rule,
            ) {
                cursor_rect = Some(r);
            }
        }
        // One extra history row, shifted into the pane by `shift` and
        // clipped to the pane rect by every quad. A zero shift draws nothing
        // here, so the frame matches the unshifted viewport.
        if shift > 0 && off >= 0 && (off as usize) < history {
            let line = alacritty_terminal::index::Line(-(off + 1));
            let mut extra = self.cells_of_frame(&frame.peek);
            if self.grid_follows_hc {
                // the colours the rows under it get
                for c in &mut extra {
                    let column = alacritty_terminal::index::Column(c.col);
                    if selected(alacritty_terminal::index::Point::new(line, column)) {
                        c.fg = self.chrome.selection_text;
                        c.bg = self.chrome.selection;
                    }
                    c.fg = self.cached_cell_contrast(c.fg, c.bg);
                }
            }
            for c in &extra {
                let point = alacritty_terminal::index::Point::new(
                    line,
                    alacritty_terminal::index::Column(c.col),
                );
                if selected(point) {
                    sel_cells.push((crate::scroll::PEEK_ROW, c.col, c.w));
                }
                if view
                    .search_match
                    .is_some_and(|m| *m.start() <= point && point <= *m.end())
                {
                    hit_cells.push((crate::scroll::PEEK_ROW, c.col, c.w));
                } else if in_a_match(view.search_all, point) {
                    other_cells.push((crate::scroll::PEEK_ROW, c.col, c.w));
                }
            }
            // The peek row starts its own walk: an SCP stamp, else its
            // first strong letter. Row 0 does the same when the line above
            // it is off screen.
            let peek_dir =
                if view.peek_dir != ParagraphDir::Default {
                    view.peek_dir
                } else {
                    row_dir(extra.iter().flat_map(|ci| {
                        std::iter::once(ci.c).chain(ci.zw.iter().flatten().copied())
                    }))
                };
            let rule = if view.claude {
                crate::bidi_table::nearest_rule(lines.len() + 1, 0, |i| {
                    let line = if i == 0 { &extra } else { &lines[i - 1] };
                    line.iter().map(|c| (c.col, c.c))
                })
            } else {
                Vec::new()
            };
            if peek_dir == ParagraphDir::Rtl {
                self.rtl_rows.insert((view.rect, crate::scroll::PEEK_ROW));
            }
            if let Some(r) = self.paint_row(
                out,
                clip,
                px,
                pw,
                y_at(-1),
                -1,
                &extra,
                view,
                alt,
                cursor_vrow,
                ccol,
                peek_dir,
                false,
                continued_rows[0],
                &rule,
            ) {
                cursor_rect = Some(r);
            }
        }
        self.mapping_context = None;
        self.finish_pane_layout(view.rect);

        // translucent overlays above the text (EasyTer's stacking): selection
        // blue, the current search hit amber and the others a fainter amber
        let overlays = [
            (
                sel_cells.as_slice(),
                if self.grid_follows_hc {
                    None
                } else {
                    Some(SELECTION_RGBA)
                },
            ),
            (other_cells.as_slice(), Some((SEARCH_RGBA.0, 48))),
            (hit_cells.as_slice(), Some(SEARCH_RGBA)),
        ];
        for (cells, paint) in overlays {
            let Some(((r, g, b), a)) = paint else {
                continue;
            };
            for &(source_li, source_col, w) in cells.iter() {
                let (li, col) = self
                    .flow_cells
                    .get(&(view.rect, source_li, source_col))
                    .copied()
                    .unwrap_or((source_li, source_col));
                let vis = if li == crate::scroll::PEEK_ROW {
                    -1
                } else {
                    li as i32
                };
                let y0 = y_at(vis);
                if let Some(spans) = self.cell_geometry.get(&(view.rect, li, col)) {
                    for &(x0, width, _) in spans {
                        push_rect(
                            out,
                            clip,
                            x0,
                            y0,
                            width,
                            self.cell_h.ceil() as i32,
                            c4((r, g, b), a as u8),
                        );
                    }
                    continue;
                }
                // Trimmed presentation whitespace has no painted box.
                if self.flow_rows.contains_key(&(view.rect, li)) {
                    continue;
                }
                let x0 = px + (col as f32 * self.cell_w).round() as i32;
                let x1 = px + ((col + w) as f32 * self.cell_w).round() as i32;
                let y1 = y_at(vis + 1);
                push_rect(out, clip, x0, y0, x1 - x0, y1 - y0, c4((r, g, b), a as u8));
            }
        }

        // IME: the candidate window follows the focused cursor, and the
        // composition text covers it, blink or not
        let mut composing = false;
        if view.focused && cursor_vrow >= 0 && (cursor_vrow as usize) < rows {
            let (x0, wpx) = cursor_rect.unwrap_or((
                px + (ccol as f32 * self.cell_w).round() as i32,
                self.cell_w.round() as i32,
            ));
            let y0 = y_at(cursor_vrow);
            let hpx = self.cell_h.round() as i32;
            self.ime_spot = Some((x0, y0, wpx, hpx));
            if let Some(text) = self.preedit.clone().filter(|t| !t.is_empty()) {
                let segs = [Seg::plain(text, self.fg)];
                let w = self.measure(&segs, true).ceil() as i32;
                // Near the edge it moves back, so what was typed last shows.
                let x0 = x0.min(px + pw - w);
                push_rect(out, clip, x0, y0, w, hpx, self.content_bg(self.bg));
                self.draw_run(&segs, true, out, clip, x0 as f32, y0, 1.0);
                let uh = ((self.cell_h * 0.08).round() as i32).max(1);
                push_rect(out, clip, x0, y0 + hpx - uh, w, uh, c4(self.fg, 230));
                composing = true;
            }
        }

        if self.cursor_trail
            && view.focused
            && !composing
            && cursor.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden
            && cursor_vrow >= 0
            && (cursor_vrow as usize) < rows
        {
            let (x0, w) = cursor_rect.unwrap_or((
                px + (ccol as f32 * self.cell_w).round() as i32,
                self.cell_w.round() as i32,
            ));
            let to = (x0, y_at(cursor_vrow), w, self.cell_h.round() as i32);
            self.draw_trail(out, clip, to);
        }

        // cursor: only the focused pane shows it (the block is translucent,
        // so the glyph stays legible); grid rows are column-exact, Arabic
        // rows map through the shaped layout
        if view.focused
            && !composing
            && view.cursor_on
            && cursor.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden
            && cursor_vrow >= 0
            && (cursor_vrow as usize) < rows
        {
            let (x0, wpx) = cursor_rect.unwrap_or((
                px + (ccol as f32 * self.cell_w).round() as i32,
                self.cell_w.round() as i32,
            ));
            let y0 = y_at(cursor_vrow);
            let hpx = self.cell_h.round() as i32;
            use crate::config::CursorStyle::*;
            match view.cursor {
                Block => push_rect(out, clip, x0, y0, wpx, hpx, c4(self.cursor_color(), 170)),
                // thin shapes don't cover the glyph, so they draw opaque.
                // `cursor_thickness` scales the historical width (100 = as-is).
                Bar => {
                    let factor = self.cursor_thickness as f32 / 100.0;
                    let bw = ((self.cell_w * 0.15 * factor).round() as i32).max(2);
                    push_rect(out, clip, x0, y0, bw, hpx, c4(self.cursor_color(), 230));
                }
                Underline => {
                    let factor = self.cursor_thickness as f32 / 100.0;
                    let bh = ((self.cell_h * 0.1 * factor).round() as i32).max(2);
                    push_rect(
                        out,
                        clip,
                        x0,
                        y0 + hpx - bh,
                        wpx,
                        bh,
                        c4(self.cursor_color(), 230),
                    );
                }
            }
        }

        // An unfocused pane can show a hollow outline cursor so the reader
        // keeps their place in a split. "none" (the default) draws nothing.
        // It does not blink and never covers the glyph.
        if !view.focused
            && self.unfocused_cursor_hollow
            && cursor.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden
            && cursor_vrow >= 0
            && (cursor_vrow as usize) < rows
        {
            let (x0, wpx) = cursor_rect.unwrap_or((
                px + (ccol as f32 * self.cell_w).round() as i32,
                self.cell_w.round() as i32,
            ));
            let y0 = y_at(cursor_vrow);
            let hpx = self.cell_h.round() as i32;
            let c = c4(self.cursor_color(), 230);
            push_rect(out, clip, x0, y0, wpx, 1, c);
            push_rect(out, clip, x0, y0 + hpx - 1, wpx, 1, c);
            push_rect(out, clip, x0, y0, 1, hpx, c);
            push_rect(out, clip, x0 + wpx - 1, y0, 1, hpx, c);
        }

        // command-block lights in the pane's left gutter (EasyTer's bars),
        // beside the first letter and not over it. The marks are the shell's;
        // a full-screen program has other rows.
        let light = light_rect((px, py, pw, ph), self.light_room);
        let marks = if alt { &[] } else { view.marks };
        for &(abs, exit) in marks {
            let vrow = abs as i64 - history as i64 + off as i64;
            let min_row = if shift > 0 { -1 } else { 0 };
            if vrow < min_row || vrow >= rows as i64 {
                continue;
            }
            let color = exit_light(exit);
            let y0 = y_at(vrow as i32);
            push_rect(
                out,
                light,
                light.0,
                y0,
                light.2,
                self.cell_h.round() as i32,
                c4(color, 255),
            );
        }

        // Beside another pane, the ones without the keyboard are faded toward
        // their ground, so the one with it is plain to see and no box is
        // needed round it.
        if view.bordered && !view.focused {
            push_rect(out, clip, px, py, pw, ph, c4(self.bg, self.fade()));
        }

        self.draw_bidi_badge(out, clip, view.bidi_mode);

        if let Some(tip) = view.link_tip {
            self.draw_link_status(out, clip, tip);
        }
    }

    /// The alpha that fades a pane without the keyboard. High Contrast has a
    /// stronger one at the default, and scales with it.
    pub(super) fn fade(&self) -> u8 {
        let alpha = match self.high_contrast {
            true => self.inactive_dim * 9 / 8,
            false => self.inactive_dim,
        };
        alpha.min(255) as u8
    }

    /// The lines between the panes of a split tab, and under High Contrast,
    /// where fading is not enough, a frame just inside `focused`: the pane with
    /// the keyboard and its room.
    pub fn draw_dividers(&self, out: &mut Vec<Vertex>, lines: &[Rect], focused: Option<Rect>) {
        let color = c4(self.skin.line, 255);
        for &line @ (x, y, w, h) in lines {
            push_rect(out, line, x, y, w, h, color);
        }
        if let Some((x, y, w, h)) = focused.filter(|_| self.high_contrast) {
            let (c, t) = (c4(self.skin.accent, 255), self.px(2.0).max(1));
            let frame = (x, y, w, h);
            for side in [
                (x, y, w, t),
                (x, y + h - t, w, t),
                (x, y, t, h),
                (x + w - t, y, t, h),
            ] {
                push_rect(out, frame, side.0, side.1, side.2, side.3, c);
            }
        }
    }

    /// A small chip in the pane's top corner when this pane is not on the
    /// default BiDi mode. `Full` draws nothing.
    pub(super) fn draw_bidi_badge(
        &mut self,
        out: &mut Vec<Vertex>,
        rect: Rect,
        mode: crate::bidi_ctl::BidiReorder,
    ) {
        let Some(label) = mode.badge() else {
            return;
        };
        let (px, py, pw, ph) = rect;
        if pw < 64 || ph < 16 {
            return;
        }
        let segs = [Seg::plain(label.to_string(), self.skin.text)];
        let text_w = self.measure(&segs, true).ceil() as i32;
        let pad = 6;
        let bw = text_w + pad * 2;
        let bh = (self.cell_h.round() as i32).max(1);
        let bx = px + pw - bw - 8;
        let by = py + 4;
        if bx <= px {
            return;
        }
        push_rect(out, rect, bx, by, bw, bh, c4(self.skin.card, 230));
        self.draw_run(&segs, true, out, rect, (bx + pad) as f32, by, 1.0);
    }

    /// The pane's scrollbar: a faint track and a thumb, both solid quads on
    /// the same pipeline as the cells. `clip` is the gutter outside the grid,
    /// so the bar cannot land on a cell. Geometry comes from `scrollbar`.
    pub fn draw_scrollbar(
        &self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        track: Rect,
        thumb: Rect,
        hot: bool,
    ) {
        let (tx, ty, tw, th) = track;
        let (ux, uy, uw, uh) = thumb;
        // High Contrast: an opaque thumb in the system colour, no tint
        let (color, solid) = self.scrollbar_paint();
        if solid {
            push_rect(out, clip, ux, uy, uw, uh, c4(color, 255));
            return;
        }
        push_rect(out, clip, tx, ty, tw, th, c4(color, 40));
        let alpha = if hot { 200 } else { 130 };
        push_rect(out, clip, ux, uy, uw, uh, c4(color, alpha));
    }

    /// The command whose output fills a scrolled-back pane, on the pane's
    /// first row ([`sticky_rect`]). The stripe is the gutter light of the
    /// command: how it ended, or grey.
    pub fn draw_sticky(&mut self, out: &mut Vec<Vertex>, pane: Rect, sticky: &crate::term::Sticky) {
        let rect = sticky_rect(pane, self.cell_h);
        let (x, y, w, h) = rect;
        let band = self.skin.frame;
        push_rect(out, rect, x, y, w, h, c4(band, 255));
        let edge = self.skin.text;
        push_rect(out, rect, x, y + h - 1, w, 1, c4(edge, 70));
        push_rect(out, rect, x, y, 3, h, c4(exit_light(sticky.exit), 255));
        let ink = self.skin.text;
        let text = self.fit_title(&sticky.cmd, ink, (w - 16) as f32);
        if !text.is_empty() {
            let key = self.ensure_shaped_dir(&[Seg::plain(text, ink)], true, true);
            self.draw_key(key, out, rect, (x + 8) as f32, y, 1.0);
        }
    }

    /// The link under the pointer, pinned to the bottom of the pane so a
    /// moving cursor does not rebuild the quad set on every pixel. The
    /// text is the target (URI or resolved path), which is what makes a
    /// link whose label differs from its destination visible.
    pub(super) fn draw_link_status(
        &mut self,
        out: &mut Vec<Vertex>,
        rect: Rect,
        parts: &crate::link::StatusParts,
    ) {
        let (px, py, pw, ph) = rect;
        if pw < 8 || ph < 8 || (parts.host.is_empty() && parts.rest.is_empty()) {
            return;
        }
        let th = self.cell_h.round() as i32 + 4;
        let y = py + ph - th;
        push_rect(out, rect, px, y, pw, th, c4(self.skin.sheet, 255));
        let link_c = self.link_ink();
        push_rect(out, rect, px, y, pw, 1, c4(link_c, 255));
        // Columns, not pixels: the host is kept whole unless it alone is
        // wider than the pane, and the path is cut from the right. The
        // line is then shaped LTR with the path isolated.
        let inner = (pw as f32 - 16.0).max(8.0);
        let cols = ((inner / self.cell_w).floor() as usize).max(1);
        let text = status_line_text(parts, cols);
        if text.is_empty() {
            return;
        }
        let seg = [Seg::plain(text, link_c)];
        let key = self.ensure_shaped_dir(&seg, false, true);
        self.draw_key(key, out, rect, (px + 8) as f32, y + 2, 1.0);
    }
}
