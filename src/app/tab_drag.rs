//! Tabs and panes dragged with the mouse.

use crate::*;

impl App {
    /// Phase C2: a tab drag owns the pointer. Past the threshold it engages
    /// and tracks the drop slot; the insertion caret follows the pointer.
    pub(crate) fn drag_tab_motion(&mut self, position: PhysicalPosition<f64>) {
        // taken, so that showing the other tab does not cancel it
        let Some(mut d) = self.tab_drag.take() else {
            return;
        };
        let threshold = self
            .renderer
            .as_ref()
            .map_or(8.0, |r| (r.cell_w * 0.6).max(6.0) as f64);
        let over = self.over_panes(d.start, position);
        if let (Some(under), Some(position)) = (d.under, over) {
            d.engaged = true;
            self.show_tab(under);
            let dock = self.dock_at(d.tab, position);
            d.dock = dock.map(|(at, _)| at);
            self.tab_drag = Some(d);
            if let Some(r) = self.renderer.as_mut() {
                r.drag_tab_x = None;
                r.pane_swap_rect = dock.map(|(_, half)| half);
            }
            self.request_redraw();
            return;
        }
        d.dock = None;
        if let Some(r) = self.renderer.as_mut() {
            r.pane_swap_rect = None;
        }
        self.show_tab(d.tab); // back on the bar
        self.tab_drag = Some(d);
        if !d.engaged {
            if (position.x - d.start.x).abs() < threshold {
                return;
            }
            d.engaged = true;
        }
        let (labels, pos_active) = self.visible_labels();
        let titles: Vec<&str> = labels.iter().map(String::as_str).collect();
        let width = self
            .window
            .as_ref()
            .map_or(0, |w| w.inner_size().width as usize);
        let spans = self
            .renderer
            .as_ref()
            .map_or_else(Vec::new, |r| r.tab_rects(width, &titles, pos_active));
        d.target = crate::chrome::tab_drop_target(&spans, position.x, lang::rtl());
        // the caret sits at the leading edge of the target slot, or the row's
        // end when the target is past the last drawn tab
        let x = spans
            .iter()
            .find(|&&(i, ..)| i == d.target)
            .map(|&(_, sx, sw)| if lang::rtl() { sx + sw } else { sx })
            .or_else(|| {
                let &(_, sx, sw) = spans.last()?;
                Some(if lang::rtl() { sx } else { sx + sw })
            });
        self.tab_drag = Some(d);
        if let Some(r) = self.renderer.as_mut() {
            r.drag_tab_x = x;
        }
        self.request_redraw();
    }

    /// Phase C2: release an engaged drag — step the dragged tab to its drop
    /// slot with the keyboard primitive, so MRU, groups and the saved layout
    /// follow the already-tested path.
    pub(crate) fn drop_tab_drag(&mut self, d: TabDrag) {
        if self.active != d.tab {
            self.switch_tab(d.tab);
        }
        let (vis, pos) = self.visible_tabs();
        let target = d.target.min(vis.len().saturating_sub(1));
        let back = target < pos;
        for _ in 0..pos.abs_diff(target) {
            self.move_active_tab(back);
        }
    }

    /// Which tab a drag of tab `i` shows when it reaches the panes: the one
    /// on screen, or if that is `i` itself, the one before it.
    pub(crate) fn tab_under_drag(&self, i: usize) -> Option<usize> {
        if self.active != i {
            return Some(self.active);
        }
        let (mut others, _) = self.visible_tabs();
        others.retain(|&t| t != i);
        let last = self.mru.most_recent(&others);
        last.or_else(|| others.first().copied())
    }

    /// Where a tab drag points among the panes, or `None` while it is on the
    /// bar. A press that slips two rows down is still a click. Past an outer
    /// edge counts as that edge: a hand that overshoots means the same.
    pub(crate) fn over_panes(
        &self,
        start: PhysicalPosition<f64>,
        at: PhysicalPosition<f64>,
    ) -> Option<PhysicalPosition<f64>> {
        let (x, y, w, h) = self.content_rect()?;
        let slip = self.renderer.as_ref()?.cell_h as f64 * 2.0;
        if at.y < y as f64 || at.y - start.y < slip {
            return None;
        }
        Some(PhysicalPosition::new(
            at.x.clamp(x as f64, (x + w - 1) as f64),
            at.y.min((y + h - 1) as f64),
        ))
    }

    /// The edge under the pointer where tab `from` can go, and the place it
    /// would take there. A zoomed pane takes no tab: the others are hidden,
    /// so the place could not be shown.
    pub(crate) fn dock_at(
        &self,
        from: usize,
        at: PhysicalPosition<f64>,
    ) -> Option<(layout::Dock, render::Rect)> {
        let tab = self.tabs.get(self.active).filter(|t| !t.zoomed)?;
        let pane = self.pane_at(at)?;
        let rect = *self.pane_rects().get(pane)?;
        let side = layout::Side::at(rect, at.x, at.y)?;
        let dock = layout::Dock { pane, side };
        let tree = self.docked_layout(from, self.active, dock)?;
        let (had, more) = (tab.panes.len(), self.tabs.get(from)?.panes.len());
        let all = tree.rects_spaced(self.content_rect()?, had + more, self.split_gaps());
        let place = all[had..].iter().copied().reduce(|a, b| {
            let (x, y) = (a.0.min(b.0), a.1.min(b.1));
            let (right, low) = ((a.0 + a.2).max(b.0 + b.2), (a.1 + a.3).max(b.1 + b.3));
            (x, y, right - x, low - y)
        })?;
        Some((dock, place))
    }

    /// Tab `into`'s tree with tab `from` docked in it, if it has the room.
    pub(crate) fn docked_layout(
        &self,
        from: usize,
        into: usize,
        at: layout::Dock,
    ) -> Option<layout::Node> {
        let (Some(a), Some(b)) = (self.tabs.get(into), self.tabs.get(from)) else {
            return None;
        };
        if from == into || a.panes.len() + b.panes.len() > MAX_PANES_PER_TAB {
            return None;
        }
        let r = self.renderer.as_ref()?;
        let room = layout::Room {
            content: self.content_rect()?,
            gaps: self.split_gaps(),
            min: (r.cell_w * MIN_SPLIT_CELLS.0, r.cell_h * MIN_SPLIT_CELLS.1),
        };
        a.layout
            .dock(a.panes.len(), at, &b.layout, b.panes.len(), room)
    }

    /// Tab `from` was dropped on the edge of a pane of tab `into`: its panes
    /// go there with their programs running, and the tab is gone. `false` when
    /// it no longer fits.
    pub(crate) fn dock_tab(&mut self, from: usize, into: usize, at: layout::Dock) -> bool {
        let Some(tree) = self.docked_layout(from, into, at) else {
            return false;
        };
        self.abandon_mouse();
        if matches!(
            self.pending_close,
            Some(CloseTarget::Pane(..)) | Some(CloseTarget::Tab(_))
        ) {
            self.pending_close = None; // it names a tab by its place
        }
        let moved = self.tabs.remove(from);
        self.mru.removed(from);
        let into = if from < into { into - 1 } else { into };
        let t = &mut self.tabs[into];
        t.focused = t.panes.len() + moved.focused;
        t.panes.extend(moved.panes);
        t.layout = tree;
        t.zoomed = false;
        // typing to every pane was asked for without these ones
        t.broadcast = false;
        self.active = into;
        self.mru.touch(into);
        self.groups.prune(&self.tab_groups());
        self.enter_tab();
        self.relayout_active();
        self.sync_focus(None);
        self.save_state();
        self.request_redraw();
        true
    }

    /// Cancel a tab drag and drop its caret (resize, focus loss, release).
    /// The tab that was pressed is on screen again.
    pub(crate) fn cancel_tab_drag(&mut self) {
        if let Some(d) = self.tab_drag.take() {
            if d.under == Some(self.active) {
                self.show_tab(d.tab);
            }
        }
        if let Some(r) = self.renderer.as_mut() {
            r.drag_tab_x = None;
            r.pane_swap_rect = None;
        }
    }

    /// Phase C3a/C3b: a pane drag tracks the pane under the pointer and
    /// outlines it (swap preview). Off the pane grid the outline drops and
    /// the drag becomes a detach intent (release pulls the pane into a tab).
    pub(crate) fn pane_swap_motion(&mut self, position: PhysicalPosition<f64>) {
        let Some(mut s) = self.pane_swap else {
            return;
        };
        let over = self.pane_at(position);
        if let Some(pi) = over {
            s.target = pi;
        }
        s.engaged = over != Some(s.src);
        let outline = over
            .filter(|&pi| pi != s.src)
            .and_then(|pi| self.pane_rects().get(pi).copied());
        self.pane_swap = Some(s);
        if let Some(r) = self.renderer.as_mut() {
            r.pane_swap_rect = outline;
        }
        self.request_redraw();
    }

    /// Phase C3a: exchange two panes' layout slots (their sessions stay put).
    pub(crate) fn swap_panes(&mut self, a: usize, b: usize) {
        let swapped = self.tabs.get_mut(self.active).is_some_and(|t| {
            if a >= t.panes.len() || b >= t.panes.len() {
                return false;
            }
            t.layout.swap(a, b);
            true
        });
        if swapped {
            // the slots can differ in size, and each program is told its own
            self.relayout_active();
            self.save_state();
            self.request_redraw();
        }
    }

    /// Cancel a pane swap drag and drop its outline.
    pub(crate) fn cancel_pane_swap(&mut self) {
        self.pane_swap = None;
        if let Some(r) = self.renderer.as_mut() {
            r.pane_swap_rect = None;
        }
    }

    /// Phase C3b: pull pane `pi` of tab `ti` out into a new tab, keeping its
    /// live session. The source tree renumbers (`Node::remove`); a tab keeps
    /// at least one pane, so detaching the only pane is a no-op.
    pub(crate) fn detach_pane(&mut self, ti: usize, pi: usize) {
        if matches!(
            self.pending_close,
            Some(CloseTarget::Pane(..)) | Some(CloseTarget::Tab(_))
        ) {
            self.pending_close = None;
        }
        let pane = {
            let Some(t) = self.tabs.get_mut(ti) else {
                return;
            };
            if pi >= t.panes.len() || t.panes.len() < 2 {
                return;
            }
            let pane = t.panes.remove(pi);
            t.layout.remove(pi);
            t.focused = focused_after_remove(t.focused, pi, t.panes.len());
            t.zoomed = false;
            if t.panes.len() < 2 {
                t.broadcast = false;
            }
            pane
        };
        dismiss_paste_for(&mut self.pending_paste, &[pane.id]);
        // a new tab in the same group adopts the live pane (no session kill)
        self.adopt_tab(None, pane, None);
        self.save_state();
        self.request_redraw();
    }
}
