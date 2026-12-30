//! Links under the pointer: finding, showing, opening.

use crate::*;

impl App {
    /// Viewport cell under `pos`, with a bidi row's column mapped back to
    /// the grid cell the program stored. `row` is the offset-aware viewport
    /// row (`-1` is the history line above the screen). `hit` still names
    /// the pane and the unshifted column.
    pub(crate) fn finish_locate(
        &mut self,
        hit: mouse::CellHit,
        row: i32,
        pos: PhysicalPosition<f64>,
        rects: &[render::Rect],
    ) -> Option<(u64, i32, usize)> {
        // copy what the locks need, then drop the pane borrow so the term
        // lock below can re-borrow the tab
        let (pane_id, f) = {
            let pane = self.tabs.get(self.active)?.panes.get(hit.pane)?;
            (pane.id, pane.session.claude_facts())
        };
        let (auto, manual) = (self.auto_follow, self.claude_manual);
        let honor = self.config.honor_bdsm();
        let mode = f.bidi_reorder.unwrap_or_else(|| self.config.bidi_mode());
        let geom_row = if row < 0 {
            scroll::PEEK_ROW
        } else {
            row as usize
        };
        if let Some(rect) = rects.get(hit.pane) {
            if let Some(r) = self.renderer.as_mut() {
                r.warm_row_ink(*rect, geom_row);
                if let Some((source_row, col, _)) = r.flow_hit(*rect, geom_row, pos.x) {
                    return Some((pane_id, source_row as i32, col));
                }
            }
        }
        if row < 0 {
            let snap = self.tabs[self.active].panes[hit.pane]
                .session
                .peek_row_snapshot(row, mode, &f);
            let (cols, alt, cells) = (snap.cols, snap.alt, snap.cells);
            // Same gate as a fully visible row: explicit BDSM (`CSI 8 l`),
            // and the `off` and `alt_off` modes, do not reorder, so the
            // column is the grid's.
            let (reorder, use_stamps) = f.bidi.presentation(mode, honor, f.running, alt);
            let abs = bidi_ctl::peek_line_abs(f.evicted, snap.history, snap.offset);
            let mut claude = reorder && if !auto { manual } else { f.claude };
            if !alt && auto {
                claude &= f.claude_from_abs.is_none_or(|start| abs >= start);
            }
            // The painter's direction for this row: its SCP stamp, else
            // its own first strong letter.
            let stamped = if use_stamps {
                f.bidi.direction_at(abs)
            } else {
                bidi_ctl::ParagraphDir::Default
            };
            let dir = if stamped == bidi_ctl::ParagraphDir::Default {
                render::snap_paragraph_dir(&cells)
            } else {
                stamped
            };
            // Same split as draw_pane (`render::tui_path`): TUI fields and
            // the alternate screen are not flush-right.
            let align_edge = reorder && !alt && !render::snap_tui_path(claude, alt, &cells);
            let shaped = rects.get(hit.pane).and_then(|rect| {
                self.renderer
                    .as_mut()
                    .and_then(|r| {
                        r.warm_row_ink(*rect, geom_row);
                        r.hit_cell(*rect, geom_row, pos.x)
                    })
                    .map(|h| h.0)
            });
            let shaped = shaped.or_else(|| {
                if !reorder || !cells.iter().any(|c| render::is_rtl(c.c)) {
                    return None;
                }
                let rect = rects.get(hit.pane).copied().unwrap_or((0, 0, 1, 1));
                let x = (pos.x - rect.0 as f64) as f32;
                self.renderer.as_mut().and_then(|r| {
                    r.logical_column_for(&cells, x, rect.2, claude, dir, cols, align_edge)
                })
            });
            let col = scroll::history_click_column(reorder, shaped, hit.col.min(cols - 1));
            return Some((pane_id, row, col.min(cols - 1)));
        }
        let (cols, row, cells, claude, vis, reorder, dir, align_edge, bidi_row) = {
            let snap = self.tabs[self.active].panes[hit.pane]
                .session
                .visible_row_snapshot(row, mode, honor, &f);
            // Explicit BDSM draws Arabic on the grid, so the click column
            // is x / cell_w. Implicit mode uses the same plan as the painter,
            // SCP mark included. Neither applies once the command has ended
            // and the pane is back on the primary screen. `off` and
            // `alt_off` on the alternate screen take the grid path too.
            let mut claude = snap.reorder && if !auto { manual } else { f.claude };
            if !snap.alt && auto {
                let abs = bidi_ctl::viewport_line_abs(
                    f.evicted,
                    snap.history,
                    snap.offset,
                    snap.row as u64,
                );
                claude &= f.claude_from_abs.is_none_or(|start| abs >= start);
            }
            // Same split as draw_pane (`render::tui_path`): TUI fields and
            // the alternate screen are not flush-right, so a click must not
            // assume they are.
            let align_edge =
                snap.reorder && !snap.alt && !render::snap_tui_path(claude, snap.alt, &snap.cells);
            (
                snap.cols,
                snap.row,
                snap.cells,
                claude,
                hit.col.min(snap.cols - 1),
                snap.reorder,
                snap.dir,
                align_edge,
                snap.bidi_row,
            )
        };
        let mapped = rects
            .get(hit.pane)
            .and_then(|rect| {
                self.renderer.as_mut().and_then(|r| {
                    // Ink for the row is measured here, on the click, not
                    // while the frame was painted.
                    r.warm_row_ink(*rect, row as usize);
                    r.hit_cell(*rect, row as usize, pos.x)
                })
            })
            .map(|h| h.0);
        let col = if let Some(col) = mapped {
            col
        } else if reorder && bidi_row {
            let rect = rects.get(hit.pane).copied().unwrap_or((0, 0, 1, 1));
            let x = (pos.x - rect.0 as f64) as f32;
            self.renderer
                .as_mut()
                .and_then(|r| {
                    r.logical_column_for(&cells, x, rect.2, claude, dir, cols, align_edge)
                })
                .unwrap_or(vis)
        } else {
            vis
        };
        Some((pane_id, row, col.min(cols - 1)))
    }

    /// The cell under the pointer, or None when it isn't over a pane.
    /// The row is offset-aware and may be `-1`.
    pub(crate) fn locate(
        &mut self,
        pos: PhysicalPosition<f64>,
    ) -> Option<(usize, u64, i32, usize)> {
        let rects = self.pane_rects();
        let (cw, ch) = {
            let r = self.renderer.as_ref()?;
            (r.cell_w as f64, r.cell_h as f64)
        };
        let hit = mouse::cell_at(pos.x, pos.y, &rects, cw, ch)?;
        let pane = hit.pane;
        let rect = *rects.get(pane)?;
        let rows = ((rect.3 as f64 / ch).floor() as usize).max(1);
        let pane_id = self.tabs.get(self.active)?.panes.get(pane)?.id;
        let row = self.signed_row(pane_id, pos.y - rect.1 as f64, ch, rows);
        let (id, row, col) = self.finish_locate(hit, row, pos, &rects)?;
        Some((pane, id, row, col))
    }

    pub(crate) fn clear_link_hover(&mut self) {
        if self.link_hover.take().is_some() {
            self.request_redraw();
        }
    }

    /// Working directory for a relative file link. OSC 9;9 fills it today;
    /// OSC 7 (PR5) writes the same field and this is the only reader.
    pub(crate) fn pane_link_cwd(&self, id: u64) -> Option<String> {
        let (ti, pi) = self.find_pane(id)?;
        let raw = self.tabs[ti].panes[pi].session.cwd();
        link::cwd_hook(raw.as_deref())
    }

    pub(crate) fn links_on(&mut self, id: u64, row: i32) -> Vec<link::LinkSpan> {
        let key = if row < 0 {
            scroll::PEEK_ROW
        } else {
            row as usize
        };
        if let Some(spans) = self.link_cache.get(id, key) {
            return spans;
        }
        let Some((ti, pi)) = self.find_pane(id) else {
            return Vec::new();
        };
        let spans = self.tabs[ti].panes[pi].session.viewport_links(row);
        self.link_cache.insert(id, key, spans.clone());
        spans
    }

    pub(crate) fn invalidate_focused_links(&mut self) {
        if let Some(id) = self.focused_pane_id() {
            self.link_cache.invalidate_pane(id);
        }
        // M44: the chips' spans are only valid while the link cache is.
        self.cancel_hints();
    }

    pub(crate) fn focused_pane_id(&self) -> Option<u64> {
        let t = self.tabs.get(self.active)?;
        Some(t.panes.get(t.focused)?.id)
    }

    /// Recompute the hover from `pos`. Returns the logical cell so mouse
    /// motion can be reported without a second hit-test. `None` when the
    /// pointer is not over a pane.
    pub(crate) fn refresh_link_hover(
        &mut self,
        pos: PhysicalPosition<f64>,
    ) -> Option<(u64, i32, usize)> {
        if self.overlay_blocks_mouse() {
            self.clear_link_hover();
            return None;
        }
        let Some((pane, id, row, col)) = self.locate(pos) else {
            self.clear_link_hover();
            return None;
        };
        let _ = pane;
        let spans = self.links_on(id, row);
        if let Some(span) = spans.into_iter().find(|s| s.contains(col)) {
            let cwd = self.pane_link_cwd(id);
            let next = LinkHover {
                pane_id: id,
                row,
                start_col: span.start_col,
                end_col: span.end_col,
                target: span.tooltip(cwd.as_deref()),
            };
            if self.link_hover.as_ref() != Some(&next) {
                self.link_hover = Some(next);
                self.request_redraw();
            }
        } else {
            self.clear_link_hover();
        }
        Some((id, row, col))
    }

    /// Ctrl+click. True when the cell is a link, whether or not it opened:
    /// the program does not also hear the click, and it does not start a
    /// selection. A refused target raises the card instead.
    pub(crate) fn activate_link_at(&mut self, pos: PhysicalPosition<f64>) -> bool {
        if self.overlay_blocks_mouse() {
            return false;
        }
        let Some((pane, id, row, col)) = self.locate(pos) else {
            return false;
        };
        let spans = self.links_on(id, row);
        let Some(span) = spans.into_iter().find(|s| s.contains(col)) else {
            return false;
        };
        self.focus_pane_at(pane);
        self.sync_focus(None);
        let cwd = self.pane_link_cwd(id);
        // `exists` and `find_code_exe` run on the link thread. A disconnected
        // network drive must not stall this handler.
        match span.activate(
            cwd.as_deref(),
            elevate::configured_editor(self.elevated, self.config.editor.as_deref()),
        ) {
            action @ (link::Action::Browse(_)
            | link::Action::OpenPath(_)
            | link::Action::Reveal(_)
            | link::Action::Edit { .. }
            | link::Action::EditDefault { .. }) => self.spawn_link_open(action),
            link::Action::Confirm { uri, host } => {
                self.blocked_link = Some(BlockedLink {
                    reason: link::host_confirm().to_string(),
                    shown: link::confirm_card_shown(&host, &uri),
                    confirm: Some(link::confirm_open_from_uri(&uri)),
                    is_app_error: false,
                });
                self.clear_link_hover();
                self.request_redraw();
            }
            link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
        }
        true
    }

    /// Browser, association-open, editor, and explorer. A network path must
    /// not stall the window, so the call happens on `bayan-link`.
    pub(crate) fn spawn_link_open(&mut self, action: link::Action) {
        if !link::runs_off_ui_thread(&action) {
            return;
        }
        let shown = match &action {
            link::Action::Browse(s) | link::Action::OpenPath(s) | link::Action::Reveal(s) => {
                s.clone()
            }
            link::Action::Edit { argv, .. } => argv.join(" "),
            link::Action::EditDefault { path, line, col } => match col {
                Some(c) => format!("{path}:{line}:{c}"),
                None => format!("{path}:{line}"),
            },
            link::Action::Confirm { .. } | link::Action::Refuse { .. } => return,
        };
        let proxy = self.proxy.clone();
        let shown_for_fail = shown.clone();
        let elevated = self.elevated;
        let spawned = std::thread::Builder::new()
            .name("bayan-link".into())
            .spawn(move || {
                link::init_link_thread();
                let action = link::settle_live(action, elevated);
                if let link::Action::Confirm { uri, host } = &action {
                    if link::is_browser_uri(uri) {
                        if !link::perform_open(&link::Action::Browse(uri.clone())) {
                            let _ = proxy.send_event(UserEvent::LinkFailed {
                                reason: link::RefuseReason::Editor.label().to_string(),
                                shown: uri.clone(),
                            });
                        }
                    } else {
                        let _ = proxy.send_event(UserEvent::LinkConfirm { path: host.clone() });
                    }
                    return;
                }
                if let link::Action::Refuse { reason, shown } = &action {
                    let _ = proxy.send_event(UserEvent::LinkFailed {
                        reason: reason.label().to_string(),
                        shown: shown.clone(),
                    });
                    return;
                }
                if !link::perform_open(&action) {
                    let _ = proxy.send_event(UserEvent::LinkFailed {
                        reason: link::RefuseReason::Editor.label().to_string(),
                        shown: shown_for_fail,
                    });
                }
            });
        if spawned.is_err() {
            self.refuse_link(link::RefuseReason::Editor, &shown);
        }
    }

    /// Explorer `/select` for a reveal-only card. This does not call
    /// `settle`: an allowlisted extension would become an association open.
    pub(crate) fn spawn_reveal_only(&mut self, path: &str) {
        if self.elevated {
            self.refuse_link(link::RefuseReason::PrivilegedOpen, path);
            return;
        }
        let path = path.to_string();
        let proxy = self.proxy.clone();
        let owned = path.clone();
        let spawned = std::thread::Builder::new()
            .name("bayan-link".into())
            .spawn(move || {
                link::init_link_thread();
                if link::spawn_reveal(&owned).is_err() {
                    let _ = proxy.send_event(UserEvent::LinkFailed {
                        reason: link::RefuseReason::Editor.label().to_string(),
                        shown: owned,
                    });
                }
            });
        if spawned.is_err() {
            self.refuse_link(link::RefuseReason::Editor, &path);
        }
    }

    pub(crate) fn refuse_link(&mut self, reason: link::RefuseReason, shown: &str) {
        self.blocked_link = Some(BlockedLink::note(reason.label(), link::preview(shown, 160)));
        self.clear_link_hover();
        self.request_redraw();
    }
}
