//! Sizes that follow the font, the DPI and the text scale.

use super::*;

impl Renderer {
    /// The unit the interface is laid out in: a wide letter of its font.
    pub(super) fn ui_cell_w(&self) -> f32 {
        self.ui_font_px() * UI_CELL
    }

    pub(super) fn ui_cell_h(&self) -> f32 {
        crate::a11y::compose_ui_line_px(
            crate::a11y::UI_LINE_PX,
            self.system_text_scale,
            self.dpi_scale,
        )
    }

    /// Chrome face size. Terminal zoom does not move this; the system text
    /// size and the monitor DPI both do, as separate multipliers.
    pub fn ui_font_px(&self) -> f32 {
        crate::a11y::compose_ui_font_px(
            crate::a11y::UI_FONT_PX,
            self.system_text_scale,
            self.dpi_scale,
        )
    }

    pub fn use_ui_metrics(&mut self, active: bool) {
        self.metrics = if active {
            Metrics::new(self.ui_font_px(), self.ui_cell_h())
        } else {
            self.terminal_metrics
        };
        self.cell_w = if active {
            self.ui_cell_w()
        } else {
            self.terminal_cell_w
        };
        self.cell_h = self.metrics.line_height;
        self.ui_text = active;
    }

    pub(super) fn finish_pane_layout(&mut self, pane_rect: Rect) {
        self.row_hits.retain(|(pane, _), _| *pane != pane_rect);
        for (&(pane, row, col), spans) in &self.cell_geometry {
            if pane != pane_rect {
                continue;
            }
            self.row_hits
                .entry((pane, row))
                .or_default()
                .extend(spans.iter().map(|&(x, w, rtl)| (x, w, col, rtl)));
        }
        for ((pane, _), spans) in &mut self.row_hits {
            if *pane == pane_rect {
                spans.sort_unstable();
                spans.dedup();
            }
        }
    }

    /// Width of the tab holding `title`: the title plus its icon, status dot
    /// and close button, clamped between TAB_MIN_CELLS and TAB_CELLS. Counted
    /// in cells rather than measured, because measuring here would cost a
    /// shape on every frame.
    pub fn tab_width(&self, title: &str) -> i32 {
        let around = pt::TAB_GAP + pt::TAB_PAD + pt::TAB_ICON + pt::ICON_GAP + pt::CLOSE + 8.0;
        let cell = self.ui_cell_w();
        let w = cell * cells_of(title) as f32 + around * self.dpi_scale;
        w.clamp(cell * TAB_MIN_CELLS, cell * TAB_CELLS) as i32
    }

    /// The narrowest a tab gets when there are many: its icon and a few
    /// letters, and for the one on screen its close button too.
    pub(super) fn tab_floor(&self, active: bool) -> i32 {
        let around = pt::TAB_GAP + pt::TAB_PAD * 2.0 + pt::TAB_ICON + pt::ICON_GAP;
        let close = if active { pt::CLOSE } else { 0.0 };
        (self.ui_cell_w() * TAB_FLOOR_CELLS) as i32 + self.px(around + close)
    }

    /// Height of the tab bar in pixels — pane content starts below it.
    /// Zero while hidden (single tab + the hide_single_tab setting).
    pub fn tab_bar_h(&self) -> f32 {
        if self.bar_hidden {
            0.0
        } else {
            (self.ui_cell_h() + 18.0 * self.dpi_scale).max(pt::BAR * self.dpi_scale)
        }
    }

    /// `points` in the window's pixels.
    pub(super) fn px(&self, points: f32) -> i32 {
        (points * self.dpi_scale).round() as i32
    }

    /// `points` that grow with the system's text size too.
    pub(super) fn em(&self, points: f32) -> i32 {
        (points * self.dpi_scale * self.system_text_scale).round() as i32
    }
}
