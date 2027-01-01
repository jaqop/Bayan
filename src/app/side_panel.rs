//! The side panel and the cockpit.

use crate::*;

impl App {
    /// Cockpit row under the pointer (needs renderer + tab count).
    pub(crate) fn cockpit_row_hit(&self, pos: PhysicalPosition<f64>) -> Option<usize> {
        let r = self.renderer.as_ref()?;
        let w = self.window.as_ref()?;
        let px = w.inner_size();
        r.cockpit_row_at(
            px.width as usize,
            px.height as usize,
            (self.tabs.len(), self.cockpit_sel),
            (pos.x, pos.y),
        )
    }

    /// One cockpit row per tab: focused pane's command or idle directory.
    pub(crate) fn cockpit_entries(&self) -> Vec<render::CockpitEntry> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (status, badges) = t
                    .panes
                    .get(t.focused)
                    .map(|p| {
                        let f = &p.frame;
                        // BAYAN-012: running_cmd is screen text and the cwd
                        // a program report; both go through chrome_text
                        let said = t
                            .status()
                            .and_then(|s| status::line(s, &chrome_text(&f.running_cmd)));
                        let status = if let Some(said) = said {
                            said
                        } else if !f.running_cmd.is_empty() {
                            format!("▶ {}", chrome_text(&f.running_cmd))
                        } else if let Some(cwd) = &f.cwd {
                            format!("{} · {}", tr("خامل", "idle"), chrome_text(cwd))
                        } else {
                            tr("خامل", "idle").to_string()
                        };
                        let badges = session_status_badges(&p.session.identity(), p.issues.len());
                        (status, badges)
                    })
                    .unwrap_or_default();
                let status = format!("{status}{badges}");
                let n = t.panes.len();
                let status = if n > 1 {
                    format!("{status}   ({n} {})", tr("لوحات", "panes"))
                } else {
                    status
                };
                render::CockpitEntry {
                    // the cockpit spans every group, so with more than one
                    // it says which group each agent's tab lives in
                    title: if self.groups.len() > 1 {
                        format!("{} · {}", self.groups.label(t.group), t.label())
                    } else {
                        t.label()
                    },
                    icon: t.icon(),
                    status,
                    busy: t.busy(i == self.active),
                    // in this list of all agents the active one counts too
                    attention: t.wants_you(false),
                    active: i == self.active,
                    progress: t.progress(),
                }
            })
            .collect()
    }

    /// Pixels the open side panel takes from the panes.
    pub(crate) fn side_width(&self) -> i32 {
        let (Some(r), Some(w)) = (self.renderer.as_ref(), self.window.as_ref()) else {
            return 0;
        };
        if !self.config.side_panel.open {
            return 0;
        }
        let win_w = w.inner_size().width as i32;
        self.config.side_panel.width_px(win_w, r.scale())
    }

    /// The list the panel shows. An administrator window has fewer.
    pub(crate) fn side_section(&self) -> side::Section {
        let section = self.config.side_panel.section();
        if side::Section::all(self.elevated).contains(&section) {
            section
        } else {
            side::Section::Tabs
        }
    }

    pub(crate) fn side_geo(&self) -> Option<(side::Geo, side::Section)> {
        let width = self.side_width();
        let (r, w) = (self.renderer.as_ref()?, self.window.as_ref()?);
        let section = self.side_section();
        let size = (w.inner_size().width as i32, w.inner_size().height as i32);
        (width > 0).then(|| (r.side_geo(width, size, section, self.elevated), section))
    }

    pub(crate) fn side_count(&self) -> usize {
        match self.side_section() {
            side::Section::Tabs => self.tabs.len(),
            _ => self.side.rows.len(),
        }
    }

    pub(crate) fn side_at(&self, pos: PhysicalPosition<f64>) -> Option<side::Hit> {
        let (geo, section) = self.side_geo()?;
        geo.hit(section, self.side_count(), self.side.scroll, pos.x, pos.y)
    }

    /// The button and Ctrl+F8: show the panel, or hide it.
    pub(crate) fn toggle_side(&mut self) {
        let mut panel = self.config.side_panel.clone();
        panel.open = !panel.open;
        self.remember(panel, |c, v| c.side_panel = v);
        self.side.hover = None;
        self.side.sel = None;
        self.side.now(Instant::now());
        self.relayout_active();
        self.save_side();
        self.request_redraw();
    }

    /// Ctrl+Shift+F8: the keyboard goes to the panel, which opens if it is
    /// closed, and back to the terminal the second time.
    pub(crate) fn focus_side(&mut self) {
        if self.side.sel.is_some() {
            self.leave_side();
            return;
        }
        if !self.config.side_panel.open {
            self.toggle_side();
        }
        let on_tabs = self.side_section() == side::Section::Tabs;
        self.select_side(if on_tabs { self.active } else { 0 });
    }

    /// The keys are the terminal's again.
    pub(crate) fn leave_side(&mut self) {
        if self.side.sel.take().is_some() {
            self.request_redraw();
        }
    }

    pub(crate) fn select_side(&mut self, row: usize) {
        self.side.sel = Some(row);
        if let Some((geo, _)) = self.side_geo() {
            self.side.scroll = geo.reveal(row, self.side.scroll);
        }
        self.request_redraw();
    }

    /// A key while the keyboard is in the panel. Esc goes back to the
    /// terminal, and so does a shortcut, which then does its own work.
    pub(crate) fn side_input(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        use side::{Across, Hit, Move, Section};
        let Some((geo, section)) = self.side_geo() else {
            self.leave_side();
            return;
        };
        let m = self.modifiers;
        let (ctrl, shift, alt) = (m.control_key(), m.shift_key(), m.alt_key());
        if ctrl || alt {
            if keyroute::overlay_chord(event.physical_key, ctrl, shift).is_some() {
                self.leave_side();
                self.open_palette(String::new());
            } else if self.keymap_key(event, ctrl, shift, alt, el) {
                self.leave_side();
            }
            return;
        }
        let count = self.side_count();
        let at = self.side.sel.unwrap_or(0).min(count.saturating_sub(1));
        let go = |to| Some(side::step(at, to, count, geo.page()));
        let Key::Named(key) = event.logical_key else {
            return;
        };
        let to = match key {
            NamedKey::ArrowUp => go(Move::Up),
            NamedKey::ArrowDown => go(Move::Down),
            NamedKey::PageUp => go(Move::PageUp),
            NamedKey::PageDown => go(Move::PageDown),
            NamedKey::Home => go(Move::First),
            NamedKey::End => go(Move::Last),
            NamedKey::ArrowLeft | NamedKey::ArrowRight if section == Section::Files => {
                let inward = (key == NamedKey::ArrowLeft) == lang::rtl();
                match side::across(&self.side.rows, at, inward) {
                    Across::Go(row) => Some(row),
                    Across::Toggle => {
                        self.side_click(Hit::Row(at), el);
                        None
                    }
                    Across::Stay => None,
                }
            }
            NamedKey::Tab => {
                let step = if shift { -1 } else { 1 };
                let i = geo.shown.iter().position(|&s| s == section).unwrap_or(0);
                let next = keyroute::cycle(i, step, geo.shown.len());
                self.side_click(Hit::Section(geo.shown[next]), el);
                None
            }
            NamedKey::Enter if at < count => {
                if section == Section::Tabs {
                    self.leave_side();
                }
                self.side_click(Hit::Row(at), el);
                None
            }
            NamedKey::Space => {
                self.side_insert(at);
                None
            }
            NamedKey::Delete if section == Section::Tabs && at < count => {
                self.request_close_tab(at, el);
                None
            }
            NamedKey::Escape => {
                self.leave_side();
                None
            }
            _ => None,
        };
        if let Some(row) = to {
            self.select_side(row);
        }
    }

    /// The panel for the screen reader: the rows on screen.
    pub(crate) fn reader_side(&self) -> Option<screen_reader::SideItem> {
        let (geo, section) = self.side_geo()?;
        let count = self.side_count();
        let first = (self.side.scroll / geo.row_h.max(1)).max(0) as usize;
        let rows = (first..count.min(first + geo.page() + 2))
            .map(|i| {
                if section == side::Section::Tabs {
                    return (i, self.tabs[i].label(), 0, None);
                }
                let row = &self.side.rows[i];
                let name = chrome_text(&row.name);
                match row.kind {
                    side::Kind::Folder { open } => (i, name, row.depth, Some(open)),
                    side::Kind::Change(letter) => (i, format!("{name}, {letter}"), 0, None),
                    side::Kind::File | side::Kind::Note | side::Kind::Trust => {
                        (i, name, row.depth, None)
                    }
                }
            })
            .collect();
        Some(screen_reader::SideItem {
            name: section.label().to_string(),
            rows,
            count,
            selected: self.side.sel.map(|at| at.min(count.saturating_sub(1))),
        })
    }

    /// The panel's state is not worth an error card: an administrator window
    /// and a broken config.json keep it for this run only.
    pub(crate) fn save_side(&mut self) {
        if elevate::may_write_bayan(self.elevated) && self.config_load_error.is_none() {
            self.save_config();
        }
    }

    pub(crate) fn drag_side_edge(&mut self, x: f64) {
        let Some(scale) = self.renderer.as_ref().map(|r| r.scale()) else {
            return;
        };
        let win_w = self.window.as_ref().map_or(0, |w| w.inner_size().width);
        let x = if lang::rtl() { f64::from(win_w) - x } else { x };
        let mut panel = self.config.side_panel.clone();
        panel.drag_to(x, scale);
        if panel != self.config.side_panel {
            self.remember(panel, |c, v| c.side_panel = v);
            self.relayout_active();
            self.request_redraw();
        }
    }

    pub(crate) fn side_click(&mut self, hit: side::Hit, el: &ActiveEventLoop) {
        match hit {
            side::Hit::Edge => self.side.dragging = true,
            side::Hit::Section(section) => {
                if section != self.side_section() {
                    let mut panel = self.config.side_panel.clone();
                    panel.set_section(section);
                    self.remember(panel, |c, v| c.side_panel = v);
                    self.side.section_changed(Instant::now());
                    self.save_side();
                }
            }
            side::Hit::Row(i) if self.side_section() == side::Section::Tabs => self.switch_tab(i),
            side::Hit::Row(i) => {
                let Some(row) = self.side.rows.get(i).cloned() else {
                    return;
                };
                match row.kind {
                    side::Kind::Folder { .. } => self.side.toggle(&row.path, Instant::now()),
                    side::Kind::File => self.edit_local_file(&row.path),
                    side::Kind::Change(_) => self.open_diff(Some(row.name)),
                    side::Kind::Trust => self.trust_folder(&row.path),
                    side::Kind::Note => {}
                }
            }
            side::Hit::Close(i) => self.request_close_tab(i, el),
            side::Hit::Blank => {}
        }
        self.request_redraw();
    }

    /// Let Git read the repository at `folder`, from now on.
    pub(crate) fn trust_folder(&mut self, folder: &std::path::Path) {
        let mut panel = self.config.side_panel.clone();
        panel.trust(folder);
        self.remember(panel, |c, v| c.side_panel = v);
        self.side.now(Instant::now());
        self.save_side();
    }

    /// A right click on a file writes its path at the prompt, as dropping the
    /// file on the pane would.
    pub(crate) fn side_insert(&mut self, i: usize) {
        if self.side_section() == side::Section::Tabs {
            return;
        }
        let row = self.side.rows.get(i);
        if let Some(path) = row
            .filter(|row| !matches!(row.kind, side::Kind::Note | side::Kind::Trust))
            .map(|row| row.path.clone())
        {
            self.drop_file(&path);
            self.request_redraw();
        }
    }

    pub(crate) fn scroll_side(&mut self, by: i32) {
        let Some((geo, _)) = self.side_geo() else {
            return;
        };
        let to = (self.side.scroll - by).clamp(0, geo.max_scroll(self.side_count()));
        if to != self.side.scroll {
            self.side.scroll = to;
            self.side.hover = self.side_at(self.cursor_pos);
            self.request_redraw();
        }
    }

    /// The section's name, or the whole path of a row.
    pub(crate) fn side_tip(&self, pos: PhysicalPosition<f64>) -> Option<(render::Rect, String)> {
        let (geo, section) = self.side_geo()?;
        match self.side_at(pos)? {
            side::Hit::Section(s) => {
                let i = geo.shown.iter().position(|&shown| shown == s)?;
                Some((geo.sections[i], s.label().to_string()))
            }
            // only what is cut short: a card over the list hides the next rows
            side::Hit::Row(i) if section != side::Section::Tabs => {
                let row = self.side.rows.get(i)?;
                let cut = self.renderer.as_ref()?.side_row_cut(&geo, row);
                let path = chrome_text(&row.path.display().to_string());
                cut.then(|| (geo.row(i, self.side.scroll), path))
            }
            _ => None,
        }
    }

    /// Ask for a new list when it is time. Returns when to wake for the next.
    pub(crate) fn step_side(&mut self, now: Instant) -> Option<Instant> {
        let section = self.side_section();
        if !self.config.side_panel.open || section == side::Section::Tabs {
            return None;
        }
        self.side.follow(self.focused_pane_id(), now);
        let due = self.side.deadline()?;
        if now < due {
            return Some(due);
        }
        let roots = self.session().map(|s| s.cwds()).unwrap_or_default();
        let proxy = self.proxy.clone();
        let panel = self.config.side_panel.clone();
        self.side.ask(section, roots, panel, || {
            side::start(move |reply| proxy.send_event(UserEvent::Side(reply)).is_ok())
        });
        None
    }

    pub(crate) fn side_answered(&mut self, reply: side::Reply) {
        let section = self.side_section();
        if self.side.answered(reply, section, Instant::now()) {
            if let Some((geo, _)) = self.side_geo() {
                self.side.scroll = self.side.scroll.min(geo.max_scroll(self.side_count()));
            }
            self.request_redraw();
        }
    }

    /// Keyboard handling while the cockpit is open.
    pub(crate) fn cockpit_input(&mut self, event: &KeyEvent) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => self.cockpit = false,
            Key::Named(NamedKey::Enter) => {
                self.cockpit = false;
                let sel = self.cockpit_sel;
                self.switch_tab(sel);
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.cockpit_sel = self.cockpit_sel.saturating_sub(1);
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.cockpit_sel = (self.cockpit_sel + 1).min(self.tabs.len().saturating_sub(1));
            }
            _ => {}
        }
        self.request_redraw();
    }
}
