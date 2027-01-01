//! Panes: starting a shell in one, splitting, resizing, removing, and what happens when a program ends.

use crate::*;

impl App {
    pub(crate) fn focused_pane(&self) -> Option<&Pane> {
        let tab = self.tabs.get(self.active)?;
        tab.panes.get(tab.focused)
    }

    pub(crate) fn focused_pane_mut(&mut self) -> Option<&mut Pane> {
        let tab = self.tabs.get_mut(self.active)?;
        tab.panes.get_mut(tab.focused)
    }

    /// The focused pane's session in the active tab.
    pub(crate) fn session(&self) -> Option<&Session> {
        self.focused_pane().map(|pane| &pane.session)
    }

    pub(crate) fn session_mut(&mut self) -> Option<&mut Session> {
        self.focused_pane_mut().map(|pane| &mut pane.session)
    }

    /// (tab index, pane index) for a pane id, wherever it lives.
    pub(crate) fn find_pane(&self, id: u64) -> Option<(usize, usize)> {
        for (ti, t) in self.tabs.iter().enumerate() {
            if let Some(pi) = t.panes.iter().position(|p| p.id == id) {
                return Some((ti, pi));
            }
        }
        None
    }

    /// Rebuild the picker's list from the detected inventory and the current
    /// `config.profiles`. Custom profiles never merge into an elevated window:
    /// their command lines are read from a file a standard user can write.
    pub(crate) fn refresh_shell_profiles(&mut self) {
        let custom: &[config::ProfileConfig] = if self.elevated {
            &[]
        } else {
            &self.config.profiles
        };
        self.shell_profiles = profiles::merge(&self.detected_shells, custom);
        // An already-open palette must not keep offering a profile that was
        // just removed from the file, or a command that has since changed.
        let rows: Vec<_> = self
            .shell_profiles
            .iter()
            .map(|shell| {
                (
                    PaletteRow::Shell(shell.token()),
                    format!(
                        "{} — {}",
                        tr("تبويب جديد", "New tab"),
                        shell.display_label()
                    ),
                )
            })
            .collect();
        if let Some(palette) = self.palette.as_mut() {
            palette.pressed = None;
            palette
                .extras
                .retain(|(row, _)| !matches!(row, PaletteRow::Shell(_)));
            if palette.mode == PaletteMode::Search {
                palette.extras.extend(rows);
            }
        }
        self.refresh_new_terminal();
    }

    pub(crate) fn set_detected_shells(&mut self, detected: Vec<shells::Shell>) {
        self.detected_shells = detected;
        self.refresh_shell_profiles();
        if let Err(error) = jumplist::refresh(
            &self.shell_profiles,
            elevate::may_write_bayan(self.elevated),
        ) {
            eprintln!("bayan: jump list: {error}");
        }
        self.shell_profiles_ready = true;
        self.bump_reader();
        self.start_sessions();
        self.request_redraw();
    }

    pub(crate) fn spawn_pane(&mut self, cwd: Option<&str>) -> Option<Pane> {
        // A split inherits the focused pane's profile: same shell, same extra
        // environment. Its `cwd` still follows the pane being split, so a
        // profile's starting folder does not keep pulling the split back.
        let profile = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.panes.get(tab.focused))
            .and_then(|pane| pane.profile.clone())
            .or_else(|| self.start_profile.clone());
        match profile {
            Some(profile) => {
                let command = profile.command.clone();
                self.spawn_pane_launch(cwd, &command, None, Some(&profile))
            }
            None => {
                let shell = self.spawn_shell();
                self.spawn_pane_command(cwd, &shell, None)
            }
        }
    }

    /// The shell a new tab starts. Elevated windows use the profile this
    /// process already resolved from its own detection, never `config.shell`.
    pub(crate) fn spawn_shell(&self) -> String {
        elevate::spawn_shell_command(
            self.elevated,
            self.start_profile.as_ref().map(|p| p.command.as_str()),
            &self.shell_profiles,
            &self.config.shell_program(),
        )
    }

    pub(crate) fn spawn_pane_command(
        &mut self,
        cwd: Option<&str>,
        command: &str,
        raw: Option<&[String]>,
    ) -> Option<Pane> {
        self.spawn_pane_launch(cwd, command, raw, None)
    }

    pub(crate) fn spawn_pane_launch(
        &mut self,
        cwd: Option<&str>,
        command: &str,
        raw: Option<&[String]>,
        profile: Option<&shells::Shell>,
    ) -> Option<Pane> {
        let id = self.next_id;
        self.next_id += 1;
        let env = profile.map(|p| p.env.as_slice()).unwrap_or(&[]);
        let started = match telnet::pane_target(command) {
            Some((host, port)) => {
                let size = (self.size.cols as u16, self.size.rows as u16);
                self.session_from_io(id, command, telnet::connect(host, port, size))
            }
            None => Session::spawn(
                self.size,
                self.proxy.clone(),
                id,
                cwd,
                self.config.scrollback_lines(),
                command,
                self.config.kitty_protocol_on(),
                raw,
                self.elevated,
                Arc::clone(&self.image_budget),
                self.config.shell_integration_on(),
                &self.config.aliases,
                env,
            ),
        };
        match started {
            Ok(session) => Some(Pane {
                profile: profile.cloned(),
                ..Pane::new(id, session, command)
            }),
            Err(e) => {
                self.report_error(
                    tr("تعذر تشغيل الطرفية", "Could not start the shell"),
                    &format!("{command}\n{e}"),
                );
                None
            }
        }
    }

    /// The window's content area: below the tab bar, inside the padding.
    pub(crate) fn content_rect(&self) -> Option<render::Rect> {
        #[cfg(test)]
        if let Some(rect) = self.test_content {
            return Some(rect);
        }
        let (r, w) = (self.renderer.as_ref()?, self.window.as_ref()?);
        let px = w.inner_size();
        // the padding setting insets the whole content area evenly
        let pad = self.padding_physical();
        let (x, y, w, h) = r.sheet_rect(px.width as i32, px.height as i32, self.side_width());
        Some((x + pad, y + pad, (w - pad * 2).max(1), (h - pad * 2).max(1)))
    }

    /// The seams: a line with the same room on each side of it, enough for
    /// the scrollbar and for text to stand clear of the line. No padding
    /// means the user wants every column, so the seam is one pixel.
    pub(crate) fn split_gaps(&self) -> layout::Gaps {
        let room = self.seam_room();
        if room <= 0 {
            return layout::Gaps::HAIRLINE;
        }
        let gap = room * 2 + self.config.pane_border_px() as i32;
        layout::Gaps {
            beside: gap,
            stacked: gap,
        }
    }

    /// The room between a pane and the line beside it.
    pub(crate) fn seam_room(&self) -> i32 {
        let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
        let least = (8.0 * scale).round() as i32;
        self.scrollbar_gutter()
            .max(least.min(self.padding_physical()))
    }

    /// The line of each seam: in its middle, on to the window's edge or to
    /// the line it meets.
    pub(crate) fn divider_lines(&self) -> Vec<render::Rect> {
        let Some(content) = self.content_rect() else {
            return Vec::new();
        };
        let (room, pad) = (self.seam_room(), self.padding_physical());
        let line = |d: layout::Divider| divider_line(&d, content, room, pad);
        self.dividers().into_iter().map(line).collect()
    }

    /// Configured thickness in physical pixels (`width` × the window scale).
    pub(crate) fn scrollbar_width_px(&self) -> i32 {
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0);
        self.config.scrollbar.width_px_at(scale)
    }

    /// Bar thickness that fits in the padding. Never wider than the padding,
    /// so the outer bar cannot enter the grid.
    pub(crate) fn scrollbar_gutter(&self) -> i32 {
        if self.config.scrollbar.side() == scrollbar::Side::Hidden {
            return 0;
        }
        let pad = self.padding_physical();
        if pad <= 0 {
            return 0;
        }
        let width = self.scrollbar_width_px();
        if width <= 1 {
            return 0;
        }
        width.min(pad)
    }

    pub(crate) fn padding_physical(&self) -> i32 {
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0);
        self.config.padding_px_at(scale)
    }

    /// Pane rects for the active tab within the window's content area.
    pub(crate) fn pane_rects(&self) -> Vec<render::Rect> {
        let (Some(content), Some(t)) = (self.content_rect(), self.tabs.get(self.active)) else {
            return Vec::new();
        };
        if t.zoomed && t.panes.len() > 1 {
            zoom_rects(content, t.panes.len(), t.focused)
        } else {
            t.layout
                .rects_spaced(content, t.panes.len(), self.split_gaps())
        }
    }

    /// The active tab's dividers (none while zoomed: one pane shows).
    pub(crate) fn dividers(&self) -> Vec<layout::Divider> {
        match (self.content_rect(), self.tabs.get(self.active)) {
            (Some(content), Some(t)) if t.panes.len() > 1 && !t.zoomed => {
                t.layout.dividers_spaced(content, self.split_gaps())
            }
            _ => Vec::new(),
        }
    }

    /// Drag divider `i` (an index into `dividers()`) to the pointer: the two
    /// sides of that one split trade size.
    pub(crate) fn drag_divider_to(&mut self, i: usize, pos: PhysicalPosition<f64>) {
        let Some(d) = self.dividers().get(i).cloned() else {
            return;
        };
        let Some(content) = self.content_rect() else {
            return;
        };
        let gaps = self.split_gaps();
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let p = match d.axis {
            Orientation::Row => pos.x,
            Orientation::Column => pos.y,
        };
        t.layout.drag_spaced(&d, content, p, gaps);
        self.relayout_active();
        self.request_redraw();
    }

    /// Resize every pane of the ACTIVE tab to its rect (background tabs
    /// re-layout when they become active — the standard terminal tradeoff).
    pub(crate) fn relayout_active(&mut self) {
        // Pane rows moved. Cached link spans would underline the wrong cells,
        // and a pixel offset belongs to the old cell height.
        self.link_cache.clear();
        // a list of rows, too
        let rows = |p: &mut Palette| p.mode == PaletteMode::OutputLines;
        self.palette.take_if(rows);
        scroll::apply_resize(&mut self.smooth);
        // A wrap changes what the reader sees even when the cursor does not.
        self.bump_reader();
        // resolve "hide the bar with one tab" BEFORE measuring the content
        let hide = self.config.hide_single_tab_on() && self.tabs.len() <= 1;
        if let Some(r) = self.renderer.as_mut() {
            r.set_bar_hidden(hide);
        }
        let rects = self.pane_rects();
        let Some(r) = self.renderer.as_ref() else {
            return;
        };
        let (cw, ch) = (r.cell_w, r.cell_h);
        // Same cell the grid was measured with. `CSI 14 t` multiplies it
        // by each pane's columns and rows.
        term::set_text_area_cell(cw, ch);
        if let Some(t) = self.tabs.get_mut(self.active) {
            for (pane, rect) in t.panes.iter_mut().zip(&rects) {
                if !rect_visible(rect) {
                    continue; // zoomed away: keep the size it had
                }
                let g = TermSize {
                    // the grid only: the scrollbar lives in the padding or
                    // the seam, so it is not a column
                    cols: scrollbar::grid_columns(rect.2, cw),
                    rows: ((rect.3 as f32 / ch) as usize).max(3),
                };
                pane.session.resize(g);
            }
        }
    }

    /// The active tab's tree after splitting its focused pane, or `None` when
    /// there is no room (`Node::split_to_fit`) or at `MAX_PANES_PER_TAB`.
    pub(crate) fn split_layout(&self, orientation: Orientation) -> Option<layout::Node> {
        let t = self.tabs.get(self.active)?;
        let n = t.panes.len();
        if n >= MAX_PANES_PER_TAB {
            return None;
        }
        // nothing to measure before the first frame
        let (Some(content), Some(r)) = (self.content_rect(), self.renderer.as_ref()) else {
            let mut tree = t.layout.clone();
            tree.split(t.focused, orientation, n);
            return Some(tree);
        };
        let min = (r.cell_w * MIN_SPLIT_CELLS.0, r.cell_h * MIN_SPLIT_CELLS.1);
        t.layout
            .split_to_fit(t.focused, orientation, n, content, self.split_gaps(), min)
    }

    /// Split the active tab (EasyTer: Ctrl+Shift+E side-by-side, O stacked).
    pub(crate) fn split(&mut self, orientation: Orientation) {
        let cwd = self.session().and_then(|s| s.spawn_cwd());
        self.split_with(orientation, |app| app.spawn_pane(cwd.as_deref()));
    }

    /// Split the focused pane and put the pane `open` starts in the new half.
    pub(crate) fn split_with(
        &mut self,
        orientation: Orientation,
        open: impl FnOnce(&mut Self) -> Option<Pane>,
    ) {
        let Some(tree) = self.split_layout(orientation) else {
            self.config_notice = Some(ConfigNotice {
                text: tr("لا يتسع المكان للوح آخر", "No room for another pane here").into(),
                until: Some(Instant::now() + std::time::Duration::from_secs(5)),
            });
            self.request_redraw();
            return;
        };
        let Some(pane) = open(self) else {
            return;
        };
        if let Some(t) = self.tabs.get_mut(self.active) {
            // the FOCUSED pane splits the way that was asked, and only it:
            // side by side and stacked mix freely in one tab
            t.layout = tree;
            t.panes.push(pane);
            t.focused = t.panes.len() - 1;
            // the new pane has to be seen: a split ends the zoom
            t.zoomed = false;
        }
        self.relayout_active();
        self.sync_focus(None);
        self.request_redraw();
    }

    /// Remove one pane; a tab with no panes closes, the last tab closes Bayan.
    pub(crate) fn remove_pane(&mut self, ti: usize, pi: usize, el: &ActiveEventLoop) {
        // before the pane is gone, so a tracked button can still be released
        self.abandon_mouse();
        let Some(t) = self.tabs.get_mut(ti) else {
            return;
        };
        if pi >= t.panes.len() {
            return;
        }
        // Pane indices can shift when a background shell exits. Dismiss an
        // index-based confirmation rather than letting it target a neighbour.
        if matches!(
            self.pending_close,
            Some(CloseTarget::Pane(..)) | Some(CloseTarget::Tab(_))
        ) {
            self.pending_close = None;
        }
        let removed = t.panes[pi].id;
        if t.panes.len() == 1 {
            self.remember_closed(ti); // its last pane: the tab goes with it
        }
        dismiss_paste_for(&mut self.pending_paste, &[removed]);
        let Some(t) = self.tabs.get_mut(ti) else {
            return;
        };
        let mut pane = t.panes.remove(pi);
        t.layout.remove(pi);
        drop_log_notice(&mut self.config_notice, &pane.session);
        pane.session.kill();
        if t.panes.is_empty() {
            let gone = self.tabs.remove(ti);
            if self.tabs.is_empty() {
                self.quit(el);
                return;
            }
            self.after_tab_removed(ti, gone.group);
        } else {
            // a pane before the focused one closing must not hand the keys to
            // its neighbour
            t.focused = focused_after_remove(t.focused, pi, t.panes.len());
            // the layout changed under the zoom: show the panes that are left
            t.zoomed = false;
            if t.panes.len() < 2 {
                t.broadcast = false; // nothing left to broadcast to
            }
        }
        self.relayout_active();
        self.sync_focus(None);
        self.request_redraw();
    }

    /// The pane whose rect holds `pos`, if any (Phase C3a hit test).
    pub(crate) fn pane_at(&self, pos: PhysicalPosition<f64>) -> Option<usize> {
        let r = self.renderer.as_ref()?;
        let rects = self.pane_rects();
        Some(mouse::cell_at(pos.x, pos.y, &rects, r.cell_w as f64, r.cell_h as f64)?.pane)
    }

    /// Ctrl+Shift+Z: the focused pane fills the tab, or the split comes back.
    pub(crate) fn toggle_zoom(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.zoomed = !t.zoomed && t.panes.len() > 1;
        }
        // a drag in progress was measured against the old rects
        self.abandon_mouse();
        self.drag_divider = None;
        self.relayout_active();
        self.request_redraw();
    }

    /// Rebalance every split in the active tab so panes share space evenly.
    pub(crate) fn equalize_panes(&mut self) {
        let changed = self.tabs.get_mut(self.active).is_some_and(|t| {
            let many = t.panes.len() > 1;
            if many {
                t.layout.equalize();
            }
            many
        });
        if changed {
            self.abandon_mouse();
            self.drag_divider = None;
            self.relayout_active();
            self.request_redraw();
        }
    }

    /// That pane's program ended: close it; the last pane of the last tab
    /// closes Bayan. A lost SSH connection is made again or asked about
    /// (`ssh::ssh_exit_choice`), and output nobody has read yet stays. The
    /// second call for a pane that stayed is the key that closes it.
    pub(crate) fn pane_ended(&mut self, id: u64, el: &ActiveEventLoop) {
        let Some((ti, pi)) = self.find_pane(id) else {
            return;
        };
        let auto = self.config.ssh_auto_reconnect_on();
        let pane = &mut self.tabs[ti].panes[pi];
        if pane.ended.is_some() {
            self.remove_pane(ti, pi, el);
            return;
        }
        let code = pane.session.exit_code();
        let host = shellintel::ssh_destination(&pane.command).map(|(_, host)| host);
        let choice = if host.is_some() {
            let ended = ssh::Ended {
                code,
                last: &pane.session.last_lines(6),
                one_command: ssh::runs_one_command(&pane.command),
                stable: pane.born.elapsed() >= std::time::Duration::from_secs(60),
            };
            let attempt = self.ssh_reconnects.get(&pane.command).copied();
            ssh::ssh_exit_choice(&ended, auto, attempt.unwrap_or(0))
        } else if code.is_some_and(|c| c != 0) && pane.born.elapsed() < FAILED_AT_ONCE {
            ssh::SshExit::Keep
        } else {
            ssh::SshExit::Close
        };
        match choice {
            ssh::SshExit::Close => self.remove_pane(ti, pi, el),
            ssh::SshExit::Retry(attempt) => {
                self.ssh_reconnects.insert(pane.command.clone(), attempt);
                if !self.respawn_in_place(ti, pi) {
                    self.remove_pane(ti, pi, el);
                    return;
                }
                self.toast_from_pty(
                    tr("بيان — SSH", "Bayan — SSH"),
                    &format!("{} ({attempt})", tr("إعادة الاتصال", "Reconnecting")),
                );
            }
            ssh::SshExit::Card => {
                pane.ended = Some(Ended::Reconnect);
                if self.focused_pane_id() != Some(id) {
                    if ti != self.active {
                        self.tabs[ti].attention = true;
                    }
                    self.toast_from_pty(
                        tr("بيان — SSH", "Bayan — SSH"),
                        &format!(
                            "{} — {}",
                            tr("انقطع الاتصال", "The connection dropped"),
                            host.unwrap_or_default()
                        ),
                    );
                }
                // `redraw` raises the card once the pane is in front
                self.request_redraw();
            }
            ssh::SshExit::Keep => {
                pane.ended = Some(Ended::Keep);
                let close = tr("Enter أو Esc للإغلاق", "Enter or Esc closes");
                pane.session.note(&match code {
                    Some(code) => format!("[{code}]  {close}"),
                    None => close.to_string(),
                });
                self.request_redraw();
            }
        }
    }

    /// Start a pane's command again where the pane is. The argv is re-split
    /// from the stored line, the same quoting it was built with.
    pub(crate) fn respawn_in_place(&mut self, ti: usize, pi: usize) -> bool {
        let old = &self.tabs[ti].panes[pi];
        let (command, cwd) = (old.command.clone(), old.session.spawn_cwd());
        let (program, args) = term::split_command(&command);
        let mut argv = vec![program];
        argv.extend(args);
        let Some(new) = self.spawn_pane_command(cwd.as_deref(), &command, Some(&argv)) else {
            return false;
        };
        self.abandon_mouse();
        let mut old = std::mem::replace(&mut self.tabs[ti].panes[pi], new);
        // Asked for as long as the program in this pane runs: it is the same one.
        if old.awake == awake::Wish::Program {
            self.tabs[ti].panes[pi].awake = old.awake;
        }
        drop_log_notice(&mut self.config_notice, &old.session);
        old.session.kill();
        self.relayout_active();
        self.sync_focus(None);
        self.request_redraw();
        true
    }
}
