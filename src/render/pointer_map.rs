//! From a pixel to a cell, through the shaped line where a row has Arabic.

use super::*;

impl Renderer {
    /// One shaped span, so a test can click a column `hit_cell` returns
    /// without drawing a frame.
    #[cfg(test)]
    pub(crate) fn plant_hit(&mut self, pane: Rect, row: usize, x: i32, width: i32, col: usize) {
        self.row_hits
            .entry((pane, row))
            .or_default()
            .push((x, width, col, false));
    }

    pub fn hit_cell(
        &self,
        pane: Rect,
        row: usize,
        x: f64,
    ) -> Option<(usize, alacritty_terminal::index::Side)> {
        use alacritty_terminal::index::Side;
        let contains = |bx: i32, bw: i32| bx as f64 <= x && x < (bx + bw) as f64;
        let advance_contains = |col: usize| {
            self.cell_geometry
                .get(&(pane, row, col))
                .is_some_and(|spans| spans.iter().any(|&(bx, bw, _)| contains(bx, bw)))
        };
        // Ink that also covers its own cell wins over a neighbor's ink that
        // merely reaches in («م» must not take the left of «ك»). Ink that
        // sticks out of its cell is what a click there hits (reh's overhang).
        let mut inks = Vec::new();
        for (&(p, r, col), &(bx, bw, rtl)) in &self.click_boxes {
            if p == pane && r == row && contains(bx, bw) {
                inks.push((bx, bw, col, rtl));
            }
        }
        let on_own_cell = inks.iter().copied().filter(|hit| advance_contains(hit.2));
        let (left, width, col, rtl) =
            if let Some(hit) = on_own_cell.min_by_key(|hit| (hit.1, hit.2)) {
                hit
            } else if let Some(hit) = inks.iter().copied().min_by_key(|hit| (hit.1, hit.2)) {
                hit
            } else {
                self.row_hits.get(&(pane, row)).and_then(|spans| {
                    spans
                        .iter()
                        .take_while(|s| s.0 as f64 <= x)
                        .filter(|s| contains(s.0, s.1))
                        .min_by_key(|s| (s.1, s.2))
                        .copied()
                })?
            };
        let right_half = x >= left as f64 + width as f64 / 2.0;
        Some((
            col,
            if right_half ^ rtl {
                Side::Right
            } else {
                Side::Left
            },
        ))
    }

    /// Find the next point in screen order, translating reflowed cells back
    /// to their grid coordinates. At a hard line edge the cursor stays put.
    /// Use native grid motion when neither side of the step is shaped.
    pub(crate) fn visual_horizontal_target<T: alacritty_terminal::event::EventListener>(
        &self,
        pane: Rect,
        term: &Term<T>,
        right: bool,
    ) -> Option<alacritty_terminal::index::Point> {
        use alacritty_terminal::index::{Column, Line, Point};

        let point = term.vi_mode_cursor.point;
        let off = term.grid().display_offset() as i32;
        if self.pane_offsets.get(&pane) != Some(&off) {
            return None;
        }
        let source_row = usize::try_from(point.line.0 + off).ok()?;
        let (row, col) = self
            .flow_cells
            .get(&(pane, source_row, point.column.0))
            .copied()
            .unwrap_or((source_row, point.column.0));
        // Pick one position per grid cell, even if shaping gave it several
        // spans. This makes walking left and walking right reversible.
        let canonical = |row, (x, w, col, rtl)| {
            self.cell_geometry
                .get(&(pane, row, col))
                .and_then(|spans| spans.first())
                == Some(&(x, w, rtl))
        };
        let source_point = |row, col| {
            let (row, col) = self
                .flow_rows
                .get(&(pane, row))
                .map_or((row, col), |cols| (col / cols, col % cols));
            Point::new(Line(row as i32 - off), Column(col))
        };
        let spans = self.row_hits.get(&(pane, row));
        let painted = if let Some(spans) = spans {
            let at = spans
                .iter()
                .position(|&span| span.2 == col && canonical(row, span))?;
            let next = if right {
                spans[at + 1..].iter().find(|&&span| canonical(row, span))
            } else {
                spans[..at].iter().rev().find(|&&span| canonical(row, span))
            };
            if let Some(&(_, _, col, _)) = next {
                return Some(source_point(row, col));
            }
            true
        } else {
            let edge = if right {
                term.columns().saturating_sub(1)
            } else {
                0
            };
            if col != edge {
                return None;
            }
            false
        };

        let forward = right != (painted && self.rtl_rows.contains(&(pane, row)));
        let boundary = row + usize::from(forward);
        if !line_wrapped_into(term, boundary, off) {
            return painted.then_some(point);
        }
        let adjacent = row as i32 + if forward { 1 } else { -1 };
        if adjacent - off < term.topmost_line().0 || adjacent >= term.screen_lines() as i32 {
            return painted.then_some(point);
        }
        if let Ok(adjacent_row) = usize::try_from(adjacent) {
            if let Some(spans) = self.row_hits.get(&(pane, adjacent_row)) {
                let mut spans = spans.iter().filter(|&&span| canonical(adjacent_row, span));
                let entry = if right {
                    spans.next()
                } else {
                    spans.next_back()
                };
                if let Some(&(_, _, col, _)) = entry {
                    return Some(source_point(adjacent_row, col));
                }
            }
        }
        let col = if forward {
            0
        } else {
            term.columns().saturating_sub(1)
        };
        painted.then_some(Point::new(Line(adjacent - off), Column(col)))
    }

    /// Map the two drag boundaries into the actual drawn cell order. A
    /// wrapped RTL paragraph is traversed from the right edge of each row.
    /// Unshaped selections keep the native grid selection path.
    pub(crate) fn mouse_drag_cells<T: alacritty_terminal::event::EventListener>(
        &self,
        pane: Rect,
        term: &Term<T>,
        start: (GridPoint, alacritty_terminal::index::Side),
        end: (GridPoint, alacritty_terminal::index::Side),
    ) -> Option<VisualSelection> {
        use alacritty_terminal::index::{Column, Line, Point, Side};

        let off = term.grid().display_offset() as i32;
        if self.pane_offsets.get(&pane) != Some(&off) {
            return None;
        }
        let normalize = |(mut point, mut side): (GridPoint, Side)| {
            if point.line < term.topmost_line()
                || point.line.0 >= term.screen_lines() as i32
                || point.column.0 >= term.columns()
            {
                return None;
            }
            if point.column.0 > 0
                && term.grid()[point.line][point.column]
                    .flags
                    .contains(Flags::WIDE_CHAR_SPACER)
            {
                point.column -= 1;
                side = Side::Right;
            }
            Some((point, side))
        };
        let (start, end) = (normalize(start)?, normalize(end)?);
        let key = |row| {
            if row == -1 {
                crate::scroll::PEEK_ROW
            } else {
                row as usize
            }
        };
        let display_row = |point: GridPoint| {
            let row = point.line.0 + off;
            self.flow_cells
                .get(&(pane, key(row), point.column.0))
                .map_or(row, |&(row, _)| row as i32)
        };
        let start_row = display_row(start.0);
        let end_row = display_row(end.0);
        let first = start_row.min(end_row);
        let last = start_row.max(end_row);
        if first < -1
            || last >= term.screen_lines() as i32
            || !(first..=last).any(|row| self.row_hits.contains_key(&(pane, key(row))))
        {
            return None;
        }

        let in_claude_draft =
            (first..=last).all(|row| self.claude_draft_rows.contains_key(&(pane, key(row))));
        let mut claude_word_wraps = std::collections::BTreeSet::new();
        let mut cells = Vec::new();
        let mut bounds = [None, None];
        for row in first..=last {
            let render_row = key(row);
            let line = Line(row - off);
            if line < term.topmost_line() {
                return None;
            }
            let mut spans = self
                .row_hits
                .get(&(pane, render_row))
                .cloned()
                .unwrap_or_default();
            let packed_cols = self.flow_rows.get(&(pane, render_row));
            if !self.whole_bidi_rows.contains_key(&(pane, render_row)) && packed_cols.is_none() {
                let mapped: std::collections::HashSet<_> =
                    spans.iter().map(|&(_, _, col, _)| col).collect();
                for col in 0..term.columns() {
                    let cell = &term.grid()[line][Column(col)];
                    if !mapped.contains(&col)
                        && !cell
                            .flags
                            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        let x = pane.0 + (col as f32 * self.cell_w).round() as i32;
                        spans.push((x, 0, col, false));
                    }
                }
            }
            if in_claude_draft {
                let draft = &self.claude_draft_rows[&(pane, render_row)];
                spans.retain(|&(_, _, col, _)| draft.content.contains(&col));
                if row < last && draft.wraps_word {
                    claude_word_wraps.insert(line);
                }
            }
            spans.sort_unstable();
            let row_rtl = self.whole_bidi_rows.contains_key(&(pane, render_row))
                && self.rtl_rows.contains(&(pane, render_row));
            if row_rtl {
                spans.reverse();
            }
            let mut seen = std::collections::HashSet::new();
            for (_, _, col, rtl) in spans {
                if !seen.insert(col) {
                    continue;
                }
                let (source_line, source_col) = packed_cols.map_or((line, col), |cols| {
                    (Line((col / cols) as i32 - off), col % cols)
                });
                let point = Point::new(source_line, Column(source_col));
                let order = self
                    .restored_columns
                    .get(&(pane, render_row, col))
                    .copied()
                    .unwrap_or((source_col, 0));
                for (slot, (endpoint, side)) in bounds.iter_mut().zip([start, end]) {
                    if endpoint == point {
                        let after = (side == Side::Right) ^ rtl ^ row_rtl;
                        *slot = Some(cells.len() + usize::from(after));
                    }
                }
                cells.push((point, order));
            }
        }
        let [Some(start), Some(end)] = bounds else {
            return None;
        };
        let selected = &mut cells[start.min(end)..start.max(end)];
        selected.sort_unstable_by_key(|(point, order)| (point.line, *order));
        let logical: Vec<_> = selected.iter().map(|&(point, _)| point).collect();
        Some(VisualSelection {
            points: logical.iter().copied().collect(),
            logical,
            claude_word_wraps,
        })
    }

    /// A whole shaped row can sit against either edge of the pane. Clicks
    /// beyond its ink resolve to the nearest painted cell and its outer side.
    pub(crate) fn shaped_selection_hit(
        &self,
        pane: Rect,
        row: usize,
        x: f64,
    ) -> Option<(usize, alacritty_terminal::index::Side)> {
        use alacritty_terminal::index::Side;
        self.hit_cell(pane, row, x).or_else(|| {
            if !self.whole_bidi_rows.contains_key(&(pane, row)) {
                return None;
            }
            let &(left, width, col, rtl) =
                self.row_hits.get(&(pane, row))?.iter().min_by(|a, b| {
                    let distance = |&(left, width, _, _): &RowHit| {
                        (left as f64 - x).max(x - (left + width) as f64).max(0.0)
                    };
                    distance(a).total_cmp(&distance(b))
                })?;
            let right = x >= left as f64 + width as f64 / 2.0;
            Some((col, if right ^ rtl { Side::Right } else { Side::Left }))
        })
    }

    /// A reflowed row can contain cells from adjacent grid rows. Return the
    /// original source point for selection, links, and mouse reports.
    pub fn flow_hit(
        &self,
        pane: Rect,
        row: usize,
        x: f64,
    ) -> Option<(usize, usize, alacritty_terminal::index::Side)> {
        use alacritty_terminal::index::Side;
        let cols = *self.flow_rows.get(&(pane, row))?;
        let (col, side) = self.hit_cell(pane, row, x).or_else(|| {
            let spans = self.row_hits.get(&(pane, row))?;
            let &(left, width, col, rtl) = spans.iter().min_by_key(|s| {
                if x < s.0 as f64 {
                    (s.0 as f64 - x) as i64
                } else {
                    (x - (s.0 + s.1) as f64).max(0.0) as i64
                }
            })?;
            let right = x >= left as f64 + width as f64 / 2.0;
            Some((col, if right ^ rtl { Side::Right } else { Side::Left }))
        })?;
        Some((col / cols, col % cols, side))
    }
}
