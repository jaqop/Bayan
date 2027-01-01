//! The command palette and the menus: opening them, their rows, and what a chosen row does.

use crate::*;

impl App {
    /// Ctrl+Shift+P's palette: the search list. Every other mode goes through
    /// `open_palette_rows`, so it cannot open with two lists half-set.
    pub(crate) fn open_palette(&mut self, query: String) {
        let extras = self.default_palette_extras();
        self.open_palette_rows(PaletteMode::Search, query, extras);
    }

    /// Ctrl+Shift+I: jump across the whole session. Every row carries the
    /// tab title, pane command, running command (often the SSH host), and
    /// directory, so the ordinary palette filter can find any of them.
    pub(crate) fn open_quick_open(&mut self) {
        let mut rows = Vec::new();
        for (ti, tab) in self.tabs.iter().enumerate() {
            for (pi, pane) in tab.panes.iter().enumerate() {
                let command = if pane.command.is_empty() {
                    pane.session.shell()
                } else {
                    &pane.command
                };
                let running = pane.session.running_cmd();
                let cwd = pane.session.cwd().unwrap_or_default();
                let label = quick_open_label(
                    &tab_number(ti, pi, tab.panes.len()),
                    &tab.label(),
                    command,
                    &running,
                    &cwd,
                );
                rows.push((PaletteRow::QuickTab(ti, pi), label));
            }
        }
        self.open_palette_rows(PaletteMode::QuickOpen, String::new(), rows);
    }

    /// Ctrl+Shift+M: scrollback search across every tab and pane. Prefix the
    /// query with `re:` for a regular expression (`re:ERROR|FAIL`).
    pub(crate) fn open_global_search(&mut self) {
        self.open_palette_rows(PaletteMode::GlobalSearch, String::new(), Vec::new());
    }

    pub(crate) fn global_search_rows(&self, query: &str) -> Vec<(PaletteRow, String)> {
        let (needle, regex) = global_query_mode(query);
        if needle.is_empty() {
            return Vec::new();
        }
        let mut rows = Vec::new();
        for (ti, tab) in self.tabs.iter().enumerate() {
            for (pi, pane) in tab.panes.iter().enumerate() {
                let Some((_, preview)) = pane.session.search_peek(needle, regex) else {
                    continue;
                };
                rows.push((
                    PaletteRow::GlobalHit(ti, pi, needle.to_string(), regex),
                    lang::keys_line(&format!(
                        "{} · {} — {}",
                        lang::part(&tab_number(ti, pi, tab.panes.len())),
                        lang::part(&tab.label()),
                        lang::part(&link::preview(&preview, 160))
                    )),
                ));
                if rows.len() >= 50 {
                    return rows;
                }
            }
        }
        rows
    }

    /// The extra rows the search palette appends to the built-ins.
    /// Open workspace project search rooted at the focused pane's folder.
    /// The root passes `accept_local_cwd` (no UNC/SMB), and the walk runs on
    /// a background thread; the palette only renders collected hits.
    pub(crate) fn open_project_search(&mut self) {
        let root = self
            .session()
            .and_then(|s| s.spawn_cwd())
            .map(std::path::PathBuf::from);
        let root = match root {
            Some(r) if project_search::root_ok(&r) => r,
            _ => {
                self.report_error(
                    tr("لا مجلد محلي للبحث", "No local folder to search"),
                    tr("افتح لوحة في مجلد أولًا", "Open a pane in a folder first"),
                );
                return;
            }
        };
        self.cancel_project_search();
        self.project = Some(ProjectState {
            root,
            query: String::new(),
            hits: Vec::new(),
            truncated: false,
            done: true,
            error: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        self.open_palette_rows(PaletteMode::ProjectSearch, String::new(), Vec::new());
    }

    /// Restart the background walk when the palette query changes. The old
    /// walk is cancelled and a new generation begins, so stale batches drop.
    pub(crate) fn sync_project_search(&mut self) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        if p.mode != PaletteMode::ProjectSearch {
            return;
        }
        let query = p.query.clone();
        let Some(state) = self.project.as_mut() else {
            return;
        };
        if state.query == query {
            return;
        }
        state
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.project_gen += 1;
        let gen = self.project_gen;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let root = state.root.clone();
        state.query = query.clone();
        state.hits.clear();
        state.truncated = false;
        state.error = None;
        state.cancel = cancel.clone();
        state.done = query.trim().is_empty();
        if let Some(p) = self.palette.as_mut() {
            p.rewind();
        }
        if query.trim().is_empty() {
            self.request_redraw();
            return;
        }
        let (pattern, kind) = project_search::query_mode(&query);
        let opts = project_search::Opts {
            root,
            pattern,
            kind,
            max_hits: project_search::MAX_HITS,
        };
        let proxy = self.proxy.clone();
        let spawned = project_search::run(opts, cancel, move |batch| {
            let _ = proxy.send_event(UserEvent::ProjectSearch { gen, batch });
        });
        if spawned.is_none() {
            if let Some(s) = self.project.as_mut() {
                s.done = true;
                s.error = Some(tr("تعذر بدء البحث", "Could not start the search").to_string());
            }
        }
        self.request_redraw();
    }

    /// Rows for the project-search mode: the collected hits, each opening
    /// `path:line:col` through the link route, plus a status line.
    pub(crate) fn project_search_rows(&self) -> Vec<(PaletteRow, String)> {
        let Some(state) = self.project.as_ref() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        if let Some(err) = &state.error {
            rows.push((
                PaletteRow::SftpStatus(err.clone()),
                chrome_text(&format!("⚠ {err}")),
            ));
            return rows;
        }
        for hit in &state.hits {
            let full = state.root.join(&hit.path);
            let path = full.to_string_lossy().into_owned();
            let rel = hit.path.to_string_lossy();
            let label = format!("{}:{}:{}  {}", rel, hit.line, hit.col, hit.text);
            rows.push((
                PaletteRow::ProjectHit {
                    path,
                    line: hit.line,
                    col: hit.col,
                },
                chrome_text(&label),
            ));
        }
        if state.hits.is_empty() {
            let msg = if state.done {
                tr("لا نتائج", "No matches")
            } else {
                tr("يبحث…", "Searching…")
            };
            rows.push((PaletteRow::SftpStatus(msg.to_string()), chrome_text(msg)));
        } else if state.truncated {
            let msg = tr("نتائج أكثر — ضيّق البحث", "More matches — narrow the search");
            rows.push((PaletteRow::SftpStatus(msg.to_string()), chrome_text(msg)));
        }
        rows
    }

    /// A background batch arrived. A stale generation (the query moved on,
    /// or the search closed) is dropped without touching anything.
    pub(crate) fn apply_project_batch(&mut self, gen: u64, batch: project_search::Batch) {
        if gen != self.project_gen {
            return;
        }
        let Some(state) = self.project.as_mut() else {
            return;
        };
        if !batch.hits.is_empty() {
            state.hits.extend(batch.hits);
        }
        state.truncated = batch.truncated;
        if batch.done {
            state.done = true;
        }
        if batch.error.is_some() {
            state.error = batch.error;
            state.done = true;
        }
        self.request_redraw();
    }

    /// Stop the walk and forget the search. Bumping the generation drops any
    /// batch still in flight.
    pub(crate) fn cancel_project_search(&mut self) {
        if let Some(state) = self.project.as_ref() {
            state
                .cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.project = None;
        self.project_gen += 1;
    }

    pub(crate) fn default_palette_extras(&self) -> Vec<(PaletteRow, String)> {
        let links = self
            .session()
            .map(|session| session.palette_links())
            .unwrap_or_default();
        let mut extras =
            palette_extras(&self.shell_profiles, &links, &self.config.favorite_commands);
        extras.extend(self.frecency_rows());
        extras.extend(self.history_rows(20));
        extras.extend(self.issue_rows());
        for row in LIST_ROWS {
            let label = list_row_label(&row, lang::get()).unwrap_or_default();
            extras.push((row, label.to_string()));
        }
        // after "Open SSH": typing "ssh" and Enter connects, it does not
        // open the key list
        extras.push((
            PaletteRow::OpenSshIdentity,
            ssh_identity_label(&self.ssh_identity),
        ));
        if self.config.mux_enabled() {
            if self.focused_is_mux() {
                extras.push((PaletteRow::DetachSession, mux::label_detach().to_string()));
            }
            extras.push((PaletteRow::OpenDetached, mux::label_reattach().to_string()));
        }
        let prefix = format!("{} — ", tr("السمة", "Theme"));
        extras.extend(theme_rows(self.active_theme(), &prefix));
        extras
    }

    /// Directories used often and recently, newest score first. Selecting
    /// one opens a tab there, the same as "new tab in the same directory"
    /// without remembering the path.
    pub(crate) fn frecency_rows(&self) -> Vec<(PaletteRow, String)> {
        self.frecency
            .top(unix_now(), 8)
            .into_iter()
            .map(|path| {
                let shown = chrome_text(&path);
                (
                    PaletteRow::OpenPath(path),
                    format!("{} — {shown}", tr("فتح مجلد", "Open folder")),
                )
            })
            .collect()
    }

    /// Finished commands from shell integration, deduplicated per host.
    /// A remote command is labelled with its host, which is what makes the
    /// list per host rather than one global history.
    pub(crate) fn history_rows(&self, most: usize) -> Vec<(PaletteRow, String)> {
        let mut seen = std::collections::HashSet::new();
        let mut rows = Vec::new();
        for tab in &self.tabs {
            for pane in &tab.panes {
                let pane_identity = pane.session.identity();
                for record in pane.session.recent_commands(most) {
                    let identity = if record.identity.is_empty() {
                        &pane_identity
                    } else {
                        &record.identity
                    };
                    let host = identity.label();
                    let key = format!("{host}\u{0}{}", record.command);
                    if !seen.insert(key) {
                        continue;
                    }
                    let label = if host.is_empty() {
                        tr("سجل", "History").to_string()
                    } else {
                        format!("{} · {host}", tr("سجل", "History"))
                    };
                    rows.push((
                        PaletteRow::HistoryCommand(record.command.clone()),
                        format!("{label} — {}", chrome_text(&record.command)),
                    ));
                    if rows.len() >= most {
                        return rows;
                    }
                }
            }
        }
        rows
    }

    /// Captured compiler/linter diagnostics from the active pane. A row with
    /// a location jumps to it through the link route; one without copies its
    /// label. The captured source line rides along as a preview. Never typed.
    /// Newest first, capped.
    pub(crate) fn issue_rows(&self) -> Vec<(PaletteRow, String)> {
        let Some(tab) = self.tabs.get(self.active) else {
            return Vec::new();
        };
        let Some(pane) = tab.panes.get(tab.focused) else {
            return Vec::new();
        };
        pane.issues
            .iter()
            .rev()
            .take(12)
            .map(|issue| {
                let mut label = format!("⚠ {}", chrome_text(&issue.label()));
                if let Some(preview) = &issue.preview {
                    label.push_str(&format!("  │ {}", chrome_text(preview)));
                }
                let row = match &issue.location {
                    Some(location) => PaletteRow::IssueJump(location.clone()),
                    None => PaletteRow::CopyText(issue.label()),
                };
                (row, label)
            })
            .collect()
    }

    /// The one constructor: mode, query, and the rows that mode lists. A child
    /// list passes its own rows; search passes `default_palette_extras`.
    pub(crate) fn open_palette_rows(
        &mut self,
        mode: PaletteMode,
        query: String,
        extras: Vec<(PaletteRow, String)>,
    ) {
        self.abandon_mouse();
        if mode != PaletteMode::ProjectSearch {
            self.cancel_project_search();
        }
        self.palette = Some(Palette {
            query,
            mode,
            sel: 0,
            extras,
            pressed: None,
            wheel: 0.0,
            first: 0,
            width: 0,
            under: None,
        });
        self.measure_menu();
        self.request_redraw();
    }

    /// The width a menu of these rows needs.
    pub(crate) fn menu_width_of(&mut self, rows: &[(PaletteRow, String)], quick: bool) -> i32 {
        let shapes = menu::shapes(rows, quick);
        let hints: Vec<String> = (rows.iter())
            .map(|(row, _)| row_shortcut(&self.keymap, row))
            .collect();
        let needs: Vec<_> = (rows.iter().zip(&hints).zip(shapes))
            .map(|(((row, label), hint), shape)| render::MenuNeed {
                label,
                hint,
                end: match row {
                    PaletteRow::Sub(_) => render::MenuEnd::Arrow,
                    PaletteRow::Theme(_) | PaletteRow::TabColor(Some(_)) => render::MenuEnd::Colors,
                    _ => render::MenuEnd::Nothing,
                },
                quick: shape == menu::Shape::Quick,
            })
            .collect();
        (self.renderer.as_mut()).map_or(0, |r| r.menu_width(&needs))
    }

    /// Make room for every row of the menu on top. Filtering does not narrow
    /// it, and shells found while it is open may widen it.
    pub(crate) fn measure_menu(&mut self) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        if p.mode.menu_anchor().is_none() {
            return;
        }
        let rows = self.rows_of(p, "");
        let quick = matches!(p.mode, PaletteMode::ContextMenu { .. });
        let width = self.menu_width_of(&rows, quick);
        if let Some(p) = self.palette.as_mut() {
            p.width = p.width.max(width);
        }
    }

    /// Open the menu a row holds, beside that row. By key it opens on its
    /// first row (the current theme, among themes); under the pointer nothing
    /// is chosen yet.
    pub(crate) fn open_submenu(&mut self, kind: menu::Sub, by_key: bool) {
        if self.palette.is_none() {
            return;
        }
        let current = self.active_theme();
        let rows = match kind {
            menu::Sub::Shells => {
                self.ask_containers();
                self.shell_rows()
            }
            menu::Sub::History => menu::HISTORY
                .iter()
                .map(|&a| (PaletteRow::Builtin(a), a.label().to_string()))
                .collect(),
            menu::Sub::TabColors => menu::color_rows(),
            menu::Sub::Groups => {
                let groups: Vec<_> = (self.groups.iter())
                    .map(|g| (g.id, self.groups.label(g.id)))
                    .collect();
                group_rows(&groups, self.active_group())
                    .into_iter()
                    .filter(|(row, _)| matches!(row, PaletteRow::MoveToGroup(_)))
                    .collect()
            }
            menu::Sub::Themes => {
                let mut rows: Vec<_> = theme::APPEARANCE_SEGMENTS
                    .iter()
                    .map(|&c| (PaletteRow::Theme(ThemePick::Mode(c)), c.label().to_string()))
                    .collect();
                rows.push((PaletteRow::Separator, String::new()));
                rows.extend(theme_rows(current, ""));
                rows
            }
        };
        let width = self.menu_width_of(&rows, false);
        let Some(parent) = self.palette.as_ref() else {
            return;
        };
        let shown = self.rows_of(parent, &parent.query);
        let Some(layout) = self.geometry_of(parent, &shown) else {
            return;
        };
        let Some(&(_, row)) = layout.rows.iter().find(|(i, _)| *i == parent.sel) else {
            return;
        };
        let Some((r, w)) = self.renderer.as_ref().zip(self.window.as_ref()) else {
            return;
        };
        let size = w.inner_size();
        let (fw, fh) = (size.width as usize, size.height as usize);
        let (_, _, mw, mh) = r
            .menu_layout(fw, fh, &menu::shapes(&rows, false), 0, (0.0, 0.0), width)
            .card;
        let frame = (fw as i32, fh as i32);
        let (x, y) = menu::beside(layout.card, row, (mw, mh), frame, lang::rtl());
        let at = render::menu_anchor_for((x as f64, y as f64), mw);
        // on the theme in use, because the row it opens on is previewed
        let now = match current {
            Some(i) => Some(ThemePick::Named(i)),
            None => theme::appearance_highlight(&self.config).map(ThemePick::Mode),
        };
        let sel = if by_key {
            rows.iter()
                .position(|(r, _)| now.is_some_and(|now| *r == PaletteRow::Theme(now)))
                .unwrap_or(0)
        } else {
            MENU_NO_SEL
        };
        self.palette = Some(Palette {
            query: String::new(),
            mode: PaletteMode::SubMenu { at },
            sel,
            extras: rows,
            pressed: None,
            wheel: 0.0,
            first: 0,
            width,
            under: self.palette.take().map(Box::new),
        });
        self.keep_menu_row_in_view();
        self.request_redraw();
    }

    pub(crate) fn menu_fit<'a>(&self, shapes: &'a [menu::Shape]) -> Option<menu::Fit<'a>> {
        let (r, w) = self.renderer.as_ref().zip(self.window.as_ref())?;
        Some(r.menu_fit(w.inner_size().height as usize, shapes))
    }

    /// Scroll a long menu so the selected row is on screen.
    pub(crate) fn keep_menu_row_in_view(&mut self) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        let rows = self.palette_rows(&p.query);
        let shapes = menu::shapes(&rows, p.quick());
        let first = self.menu_fit(&shapes).map(|f| f.reveal(p.first, p.sel));
        if let Some((p, first)) = self.palette.as_mut().zip(first) {
            p.first = first;
        }
    }

    /// Back to the menu under this one. False when there is none.
    pub(crate) fn close_submenu(&mut self) -> bool {
        let Some(under) = self.palette.as_mut().and_then(|p| p.under.take()) else {
            return false;
        };
        self.palette = Some(*under);
        self.request_redraw();
        true
    }

    /// A theme row that is selected shows on the window at once; leaving it
    /// brings the user's own colours back. Nothing is saved until it is run.
    pub(crate) fn sync_theme_preview(&mut self) {
        let row = self.palette.as_ref().and_then(|p| {
            let on = p.sel != MENU_NO_SEL;
            on.then(|| self.palette_rows(&p.query).into_iter().nth(p.sel))?
        });
        let want = match row {
            Some((PaletteRow::Theme(pick), _)) => Some(pick),
            _ => None,
        };
        if want == self.theme_preview {
            return;
        }
        self.theme_preview = want;
        let colors = match want {
            Some(ThemePick::Mode(choice)) => theme::pair(choice, self.config.system_apps_light),
            Some(ThemePick::Named(i)) => match render::gallery().get(i) {
                Some(t) => theme::Colors::from_parts(t.bg, t.fg, t.palette),
                None => return,
            },
            None => render::resolved_colors(&self.config),
        };
        if let Some(r) = self.renderer.as_mut() {
            r.set_colors(colors.bg, colors.fg, colors.palette);
        }
    }

    /// Show another of the palette's tabs, with what was typed kept.
    pub(crate) fn show_palette_tab(&mut self, tab: usize) {
        let mode = PALETTE_TABS[tab];
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        if p.mode == mode {
            return;
        }
        let query = p.query.clone();
        match mode {
            PaletteMode::QuickOpen => self.open_quick_open(),
            PaletteMode::ProjectSearch => self.open_project_search(),
            PaletteMode::GlobalSearch => self.open_global_search(),
            PaletteMode::History => {
                let rows = self.history_rows(200);
                self.open_palette_rows(mode, String::new(), rows);
            }
            _ => self.open_palette(String::new()),
        }
        // a pane with no local folder has no files to search: the list stays
        if let Some(p) = self.palette.as_mut() {
            p.query = query;
        }
        self.sync_project_search();
        self.request_redraw();
    }

    /// The palette owns the keyboard while open: type to filter, arrows to
    /// move, Enter to run, Esc to dismiss.
    pub(crate) fn palette_input(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        use winit::keyboard::{Key, NamedKey};
        if let Some(p) = self.palette.as_mut() {
            p.pressed = None;
            p.wheel = 0.0;
        }
        if self.modifiers.control_key()
            && !self.modifiers.alt_key()
            && event.physical_key
                == winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyV)
        {
            if let Some(text) = self.clipboard().and_then(|c| c.get_text().ok()) {
                if let Some(p) = self.palette.as_mut() {
                    p.query
                        .extend(text.chars().filter(|c| !c.is_control()).take(256));
                    p.rewind();
                }
            }
            self.sync_project_search();
            self.request_redraw();
            return;
        }
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        match &event.logical_key {
            Key::Named(k @ (NamedKey::ArrowLeft | NamedKey::ArrowRight))
                if p.mode.menu_anchor().is_some() =>
            {
                // toward the reading end goes in, the other way comes back
                let inward = (*k == NamedKey::ArrowLeft) == lang::rtl();
                let (q, sel, quick) = (p.query.clone(), p.sel, p.quick());
                let shapes = menu::shapes(&self.palette_rows(&q), quick);
                if let Some(next) = menu::along_quick(&shapes, sel, inward) {
                    if let Some(p) = self.palette.as_mut() {
                        p.sel = next;
                    }
                    self.request_redraw();
                } else if !inward {
                    self.close_submenu();
                } else if let Some((PaletteRow::Sub(kind), _)) =
                    self.palette_rows(&q).into_iter().nth(sel)
                {
                    self.open_submenu(kind, true);
                }
                return;
            }
            Key::Named(NamedKey::Escape) => {
                let mode = p.mode;
                if self.close_submenu() {
                    return;
                }
                self.palette = None;
                match mode {
                    // the upload input backs out to the listing, not out
                    // of the browser
                    PaletteMode::SftpUpload => self.reopen_sftp_palette(),
                    PaletteMode::Sftp | PaletteMode::SftpHosts => {
                        self.close_sftp();
                    }
                    PaletteMode::ProjectSearch => self.cancel_project_search(),
                    PaletteMode::Port => self.open_ports(),
                    PaletteMode::NewTerminalShell | PaletteMode::NewTerminalFolder => {
                        self.show_new_terminal();
                    }
                    _ => {}
                }
            }
            Key::Named(NamedKey::Tab) => {
                if let Some(tab) = palette_tab(p.mode) {
                    let step = if self.modifiers.shift_key() { -1 } else { 1 };
                    self.show_palette_tab(keyroute::cycle(tab, step, PALETTE_TABS.len()));
                }
                return;
            }
            Key::Named(NamedKey::Backspace) => {
                p.query.pop();
                p.rewind();
            }
            Key::Named(k @ (NamedKey::ArrowDown | NamedKey::ArrowUp)) => {
                let step = if *k == NamedKey::ArrowUp { -1 } else { 1 };
                let rows = self.palette_rows(&self.palette.as_ref().unwrap().query.clone());
                let selectable: Vec<bool> = rows
                    .iter()
                    .map(|(r, _)| !matches!(r, PaletteRow::Separator))
                    .collect();
                if !selectable.is_empty() {
                    let p = self.palette.as_mut().unwrap();
                    let shapes = menu::shapes(&rows, p.quick());
                    let (quick, from) = menu::quick_line(&shapes, chosen_row(&rows, p.sel), step);
                    p.sel = menu_arrow_sel(from, step, &selectable);
                    if p.sel < quick {
                        p.sel = 0;
                    }
                    self.keep_menu_row_in_view();
                }
            }
            Key::Named(NamedKey::Enter) => {
                let q = p.query.clone();
                let sel = p.sel;
                let mode = p.mode;
                if sel == MENU_NO_SEL {
                    // nothing chosen yet: Enter must not run a row
                    self.request_redraw();
                    return;
                }
                let rows = self.palette_rows(&q);
                let sel = chosen_row(&rows, sel);
                if let Some((row, _)) = rows.into_iter().nth(sel) {
                    match row {
                        PaletteRow::Sub(kind) => self.open_submenu(kind, true),
                        row => self.palette_run(row, el),
                    }
                    return;
                }
                self.palette = None;
                if mode == PaletteMode::SftpUpload {
                    self.reopen_sftp_palette();
                }
            }
            Key::Character(c) => {
                let c = c.clone();
                self.palette_type(&c);
                return;
            }
            // winit names the space bar; without this a label with a space
            // in it (most Arabic labels, every tab name of two words) could
            // not be typed
            Key::Named(NamedKey::Space) => {
                p.query.push(' ');
                p.rewind();
            }
            _ => {}
        }
        self.sync_project_search();
        self.request_redraw();
    }

    /// Palette rows matching the query. The mode picks the source once: rename
    /// rows, a menu, a child list, or the built-ins plus search extras. Matching
    /// is case-insensitive and substring, on the label the user actually sees —
    /// searching a hidden id would be a guessing game.
    pub(crate) fn palette_rows(&self, query: &str) -> Vec<(PaletteRow, String)> {
        match self.palette.as_ref() {
            Some(p) => self.rows_of(p, query),
            None => self.search_palette_rows(query, &[]),
        }
    }

    /// A list of shells: those installed, then the running containers.
    pub(super) fn shell_rows(&self) -> Vec<(PaletteRow, String)> {
        let mut rows = shell_menu_rows(&self.shell_profiles, &self.config.shell_program());
        rows.extend(super::project_lists::container_rows(&self.containers));
        rows
    }

    pub(crate) fn rows_of(&self, p: &Palette, query: &str) -> Vec<(PaletteRow, String)> {
        match p.mode {
            PaletteMode::Rename(target) => rename_rows(target, query),
            PaletteMode::ContextMenu { .. } => filter_palette_rows(self.context_rows(), query),
            PaletteMode::ShellMenu { .. } => filter_palette_rows(self.shell_rows(), query),
            PaletteMode::AddSshHost => add_ssh_host_rows(query),
            PaletteMode::SftpUpload => sftp_upload_rows(query),
            PaletteMode::Telnet => telnet_rows(query),
            PaletteMode::NewTerminalFolder => {
                super::new_terminal::typed_folder_rows(p.extras.clone(), query)
            }
            PaletteMode::GlobalSearch => self.global_search_rows(query),
            PaletteMode::OutputLines => output_list::rows(&p.extras, query),
            PaletteMode::ProjectSearch => self.project_search_rows(),
            PaletteMode::Layouts => filter_palette_rows(self.layout_rows(), query),
            PaletteMode::SaveLayout => {
                let q = query.trim();
                if q.is_empty() {
                    Vec::new()
                } else {
                    vec![(
                        PaletteRow::LayoutSaveAs(q.to_string()),
                        format!("{}: {}", tr("حفظ باسم", "Save as"), chrome_text(q)),
                    )]
                }
            }
            PaletteMode::SubMenu { .. }
            | PaletteMode::TabMenu { .. }
            | PaletteMode::SshHosts
            | PaletteMode::SshIdentity
            | PaletteMode::Detached
            | PaletteMode::QuickOpen
            | PaletteMode::NewTerminal
            | PaletteMode::NewTerminalShell
            | PaletteMode::Tasks
            | PaletteMode::Ports
            | PaletteMode::Port
            | PaletteMode::History
            | PaletteMode::Snippets
            | PaletteMode::PasteHistory
            | PaletteMode::CommandHistory
            | PaletteMode::PasteTransform
            | PaletteMode::SftpHosts
            | PaletteMode::Sftp
            | PaletteMode::Forwards => filter_palette_rows(p.extras.clone(), query),
            PaletteMode::Search => self.search_palette_rows(query, &p.extras),
        }
    }

    /// The Ctrl+Shift+P row set: built-ins, groups, plugin actions, then the
    /// search extras. The live BiDi row names the current mode; the static
    /// label still matches, so a search for the shortcut's name finds it.
    pub(crate) fn search_palette_rows(
        &self,
        query: &str,
        extras: &[(PaletteRow, String)],
    ) -> Vec<(PaletteRow, String)> {
        let q = query.trim().to_lowercase();
        let hit = |label: &str| q.is_empty() || label.to_lowercase().contains(&q);
        let mut rows: Vec<(PaletteRow, String)> = Vec::new();
        if !self.elevated {
            rows.extend(alias_rows(&self.config.aliases, query));
        }
        let bidi_now = self.focused_bidi_mode();
        for a in keybinds::Action::ALL {
            let label = if a == keybinds::Action::BidiToggle {
                bidi_now.palette_label()
            } else {
                a.label().to_string()
            };
            let row = PaletteRow::Builtin(a);
            if palette_row_matches(&row, &label, &q) {
                rows.push((row, label));
            }
        }
        let group_labels: Vec<(u32, String)> = self
            .groups
            .iter()
            .map(|g| (g.id, self.groups.label(g.id)))
            .collect();
        rows.extend(
            group_rows(&group_labels, self.active_group())
                .into_iter()
                .filter(|(_, label)| hit(label)),
        );
        for (i, act) in plugins::registry().actions.iter().enumerate() {
            if hit(&plugin_row_label(&act.label)) {
                // BAYAN-007: badged, so a plugin row never reads as built-in
                rows.push((PaletteRow::Plugin(i), plugin_row_label(&act.label)));
            }
        }
        rows.extend(
            extras
                .iter()
                .filter(|(row, label)| palette_row_matches(row, label, &q))
                .cloned(),
        );
        if q.is_empty() {
            return with_sections(rows);
        }
        rows
    }

    pub(crate) fn palette_run(&mut self, row: PaletteRow, el: &ActiveEventLoop) {
        if let PaletteRow::Sub(kind) = row {
            return self.open_submenu(kind, false);
        }
        let list = self.palette.take();
        // Leaving the project-search mode (any row but a hit, which cancels
        // itself) stops the background walk.
        if self.project.is_some() && !matches!(row, PaletteRow::ProjectHit { .. }) {
            self.cancel_project_search();
        }
        match row {
            // Phase 4a: a divider does nothing, ever.
            PaletteRow::Separator | PaletteRow::Sub(_) => {}
            PaletteRow::Theme(ThemePick::Named(i)) => {
                self.apply_theme(i);
                self.save_config();
            }
            PaletteRow::Theme(ThemePick::Mode(choice)) => {
                self.set_appearance(choice);
                self.save_config();
            }
            PaletteRow::OpenSessionFile => self.open_session_file(),
            PaletteRow::SpellFix(with) => {
                if let Some((pane, word)) = self.menu_word.take() {
                    self.spell_fix = Some(spell::Fix::new(pane, word, with, Instant::now()));
                }
            }
            PaletteRow::SpellLearn(word) => self.speller.learn(word),
            PaletteRow::SpellToggle => {
                let on = !self.config.spell_check_on();
                self.remember(on, |c, v| c.spell_check = Some(v));
                self.save_config();
            }
            PaletteRow::SuggestToggle => {
                let on = !self.config.command_suggestions_on();
                self.remember(on, |c, v| c.command_suggestions = Some(v));
                self.save_config();
            }
            PaletteRow::CompleteToggle => self.toggle_tab_completion(),
            PaletteRow::BranchToggle => self.toggle_git_branch(),
            PaletteRow::Recall(command) => self.recall_command(&command),
            PaletteRow::SetAlias(name, value) => {
                self.remember((name, value), |c, (name, value)| {
                    if value.is_empty() {
                        c.aliases.remove(&name);
                    } else {
                        c.aliases.insert(name, value);
                    }
                });
                self.save_config();
            }
            PaletteRow::MoreCommands => self.open_palette(String::new()),
            // the SAME dispatch a keybinding uses, not a parallel copy
            PaletteRow::Builtin(a) => self.perform_action(a, el),
            PaletteRow::Shell(command) => {
                let cwd = self.session().and_then(|s| s.spawn_cwd());
                // A custom row's token is its name; a detected row's is its
                // command. Both resolve through the same `find_profile`, so
                // the profile's cwd/env travel with the spawn.
                let profile = shells::find_profile(&self.shell_profiles, &command).cloned();
                // a container is no profile, but a split of its tab goes into
                // it too, and the tab has its name
                let container = self.containers.iter().find(|s| s.command == command);
                let name = container.map(|s| s.name.clone());
                let profile = profile.or_else(|| container.cloned());
                let before = self.tabs.len();
                match profile {
                    Some(profile) => {
                        let cwd = profile.cwd.clone().or(cwd);
                        let spawn = profile.command.clone();
                        self.spawn_tab_profile(cwd, &spawn, None, name, Some(profile));
                    }
                    None => self.spawn_tab_command(cwd, &command, None),
                }
                if self.tabs.len() == before && self.blocked_link.is_none() {
                    let title = tr("تعذر تشغيل الطرفية", "Could not start the shell");
                    self.report_error(title, &command);
                }
            }
            PaletteRow::CopyText(text) => self.set_clipboard(text),
            PaletteRow::QuickTab(tab, pane) => {
                self.switch_tab(tab);
                self.focus_pane_at(pane);
                self.sync_focus(None);
            }
            PaletteRow::GlobalHit(tab, pane, query, regex) => {
                self.switch_tab(tab);
                self.focus_pane_at(pane);
                if let Some(session) = self.session() {
                    let (hl, status) = session.search_step(
                        &query,
                        &None,
                        alacritty_terminal::index::Direction::Left,
                        regex,
                    );
                    self.search = Some(SearchState {
                        query,
                        regex,
                        hl,
                        selected_needle: None,
                        status: status.map_or(SearchStatus::Idle, SearchStatus::Counted),
                    });
                }
                self.sync_focus(None);
            }
            PaletteRow::RenameTab(name) => self.rename_tab(name),
            PaletteRow::ShowGroup(g) => self.show_group(g),
            PaletteRow::MoveToGroup(g) => self.move_tab_to_group(g),
            PaletteRow::TabColor(color) => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.color = color;
                }
                self.save_state();
            }
            PaletteRow::CopyFolder => {
                if let Some(cwd) = self.session().and_then(|s| s.spawn_cwd()) {
                    self.set_clipboard(cwd);
                }
            }
            PaletteRow::CloseTabs(menu::Closing::This) => self.request_close_tab(self.active, el),
            PaletteRow::CloseTabs(which) => {
                self.request_close_beside(which == menu::Closing::After, el);
            }
            PaletteRow::OpenRenameGroup => self.open_rename_group(),
            PaletteRow::RenameGroup(name) => self.rename_group(name),
            PaletteRow::OpenSsh => self.open_ssh_menu(),
            PaletteRow::SshHost(token) => self.open_ssh_host(&token),
            PaletteRow::OpenSshIdentity => self.open_ssh_identity_menu(),
            PaletteRow::SshIdentity(identity) => self.ssh_identity = identity,
            PaletteRow::SshNewHost(None) => self.open_add_ssh_host(),
            PaletteRow::SshNewHost(Some(token)) => self.add_ssh_host(&token),
            PaletteRow::OpenSshConfig => self.open_ssh_config_file(),
            PaletteRow::OpenSshHostsConfig => self.open_bayan_config_file(),
            PaletteRow::DetachSession => self.detach_focused(el),
            PaletteRow::OpenDetached => self.open_detached_menu(),
            PaletteRow::Reattach(id) => self.reattach_session(id),
            PaletteRow::KillSession(id) => self.kill_detached(id),
            PaletteRow::OpenSnippets => self.open_snippets_menu(),
            PaletteRow::Snippet(text) => {
                // User-authored text, but it still waits on the paste-guard
                // card like a palette command (Enter sends, Esc drops).
                self.insert_pending(
                    text,
                    tr("إدراج قصاصة من اللوحة", "Insert a snippet from the palette").into(),
                );
            }
            PaletteRow::OpenTelnet => {
                self.open_palette_rows(PaletteMode::Telnet, String::new(), Vec::new());
            }
            PaletteRow::TelnetConnect(token) => {
                if let Some((host, port)) = telnet::target(&token) {
                    self.spawn_telnet(&host, port);
                }
            }
            PaletteRow::OpenForwards => self.open_forwards_menu(),
            PaletteRow::ForwardToggle(i) => {
                if let Some(spec) = self.config.ssh_forwards.get(i).cloned() {
                    if self.forward_running(&spec) {
                        self.stop_forward(&spec);
                    } else {
                        self.start_forward(&spec);
                    }
                }
            }
            PaletteRow::OpenSftp => self.open_sftp_hosts(),
            PaletteRow::SftpHost(token) => self.start_sftp_browser(&token),
            PaletteRow::SftpDir(name) => self.sftp_list(Some(&name)),
            PaletteRow::SftpUp => self.sftp_list(Some("..")),
            PaletteRow::SftpRefresh => self.sftp_list(None),
            PaletteRow::SftpFile(name) => self.sftp_download(&name),
            PaletteRow::SftpUpload => {
                self.open_palette_rows(PaletteMode::SftpUpload, String::new(), Vec::new());
            }
            PaletteRow::SftpUploadPath(path) => self.sftp_upload(&path),
            PaletteRow::SftpStatus(_) => {}
            PaletteRow::OpenPasteHistory => self.open_paste_history_menu(),
            PaletteRow::ConnectClaude => self.connect_claude(),
            PaletteRow::OpenNewTerminal => self.open_new_terminal(),
            PaletteRow::NewTerminal(step) => self.new_terminal_step(step),
            PaletteRow::SaveSettingsAs => self.save_settings_as(),
            PaletteRow::OpenSettingsFrom => self.open_settings_from(),
            PaletteRow::OpenTasks => self.open_tasks(),
            PaletteRow::Task(task) => self.write_task(&task),
            PaletteRow::OpenPorts => self.open_ports(),
            PaletteRow::Port(listener) => self.open_port(listener),
            PaletteRow::PortBrowse(listener) => self.browse_port(&listener),
            PaletteRow::PortStop(listener) => self.stop_port(&listener),
            PaletteRow::ShowPane(pane) => self.show_pane(pane),
            PaletteRow::OpenOutputLines => self.open_output_lines(),
            PaletteRow::KeepAwake => self.toggle_awake(),
            PaletteRow::OutputLine(abs) => {
                if let Some(pane) = self.tabs.get(self.active).map(|t| t.focused) {
                    self.back_to_command(pane, abs);
                }
            }
            PaletteRow::CopyOutputLines(query) => {
                let lines = list.map(|p| p.extras).unwrap_or_default();
                self.set_clipboard(output_list::text(&lines, &query));
            }
            PaletteRow::PasteHistoryEntry(text) => {
                self.insert_pending(
                    text,
                    tr("إدراج من سجل اللصق", "Insert from paste history").into(),
                );
            }
            PaletteRow::OpenPasteTransform => self.open_paste_transform_menu(),
            PaletteRow::PasteTransform(transform) => self.apply_paste_transform(transform),
            PaletteRow::OpenProjectSearch => self.open_project_search(),
            PaletteRow::OpenLayouts => {
                let rows = self.layout_rows();
                self.open_palette_rows(PaletteMode::Layouts, String::new(), rows);
            }
            PaletteRow::LayoutApply(name) => self.apply_layout(&name),
            PaletteRow::LayoutDelete(name) => {
                self.reread_layouts();
                layouts::remove(&mut self.layouts, &name);
                self.persist_layouts();
                let rows = self.layout_rows();
                self.open_palette_rows(PaletteMode::Layouts, String::new(), rows);
            }
            PaletteRow::LayoutSaveAs(name) => {
                if let Some(layout) = self.capture_layout(&name) {
                    self.reread_layouts();
                    layouts::upsert(&mut self.layouts, layout);
                    self.persist_layouts();
                }
                self.palette = None;
            }
            PaletteRow::OpenSaveLayout => {
                self.open_palette_rows(PaletteMode::SaveLayout, String::new(), Vec::new());
            }
            PaletteRow::ProjectHit { path, line, col } => {
                // The SAME route a Ctrl+click on a path:line:col link uses:
                // plan_file gates the path, settle re-checks it off the UI
                // thread (walk_live), and the editor template opens it. No
                // second opener, and the search state is cancelled on close.
                self.cancel_project_search();
                let span = link::LinkSpan {
                    start_col: 0,
                    end_col: 0,
                    kind: link::LinkKind::File {
                        path,
                        line,
                        col: Some(col),
                    },
                };
                let action = span.activate(
                    None,
                    elevate::configured_editor(self.elevated, self.config.editor.as_deref()),
                );
                match action {
                    link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
                    other => self.spawn_link_open(other),
                }
            }
            PaletteRow::IssueJump(location) => {
                // Same link route as a project hit: the scanner's own
                // path:line:col rules, plan_file's gate, walk_live off the UI
                // thread. A relative location joins the pane's folder first.
                let cwd = self.session().and_then(|s| s.spawn_cwd());
                if let Some(span) = issue_jump_span(cwd.as_deref(), &location) {
                    let action = span.activate(
                        None,
                        elevate::configured_editor(self.elevated, self.config.editor.as_deref()),
                    );
                    match action {
                        link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
                        other => self.spawn_link_open(other),
                    }
                }
            }
            PaletteRow::InsertCommand(text) => {
                self.paste_palette_command(text.to_string());
            }
            PaletteRow::FavoriteCommand(text) | PaletteRow::HistoryCommand(text) => {
                self.paste_palette_command(text);
            }
            PaletteRow::OpenPath(path) => {
                self.spawn_tab(Some(path));
            }
            PaletteRow::PinnedTab(token) => {
                let profile = shells::find_profile(&self.shell_profiles, &token).cloned();
                if let Some(profile) = profile {
                    let cwd = profile
                        .cwd
                        .clone()
                        .or_else(|| self.session().and_then(|s| s.spawn_cwd()));
                    let name = Some(profile.name.clone());
                    let command = profile.command.clone();
                    self.spawn_tab_profile(cwd, &command, None, name, Some(profile));
                }
            }
            PaletteRow::Plugin(i) => {
                // BAYAN-007: never a raw PTY write. Like InsertCommand, the
                // text waits on the paste-guard card (Enter sends it through
                // send_paste → normalize_paste, Esc drops it), and the card
                // names the plugin action that asked.
                if let Some(act) = plugins::registry().actions.get(i) {
                    let pane = self.focused_pane_id();
                    self.pending_paste = Some(plugin_pending(&act.label, &act.send, pane));
                }
            }
        }
        self.request_redraw();
    }

    /// Insert a palette command at the focused prompt through the paste guard.
    pub(crate) fn paste_palette_command(&mut self, text: String) {
        self.insert_pending(
            text,
            tr(
                "إدراج أمر من لوحة الأوامر",
                "Insert a command from the palette",
            )
            .into(),
        );
    }

    /// Typed or IME-committed text into the search query, controls dropped.
    /// Text for the palette's filter, or for the path an upload asks for.
    pub(crate) fn palette_type(&mut self, text: &str) {
        if let Some(p) = self.palette.as_mut() {
            p.query.extend(text.chars().filter(|c| !c.is_control()));
            p.rewind(); // a new filter invalidates the old position
        }
        self.sync_project_search();
        self.request_redraw();
    }
}
