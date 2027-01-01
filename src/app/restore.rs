//! What a restart brings back: session.json, the tabs it holds, and saved layouts.

use crate::*;

impl App {
    /// A tab as a restart, or [`Self::reopen_tab`], brings it back.
    pub(crate) fn saved_tab(&self, t: &Tab) -> SavedTab {
        let (orientation, weights) = saved_split(&t.layout);
        SavedTab {
            // The folder the pane actually lives in: the shell's report, else
            // the folder it started in. Saving only the report wrote `null`
            // for every shell that never sends OSC 7/9;9. spawn_cwd already
            // refuses paths we would refuse to start in (BAYAN-015).
            cwds: t.panes.iter().map(|p| p.session.spawn_cwd()).collect(),
            weights,
            orientation,
            focused: t.focused,
            layout: Some(t.layout.clone()),
            name: t.name.clone(),
            group: self.groups.position(t.group).unwrap_or(0),
            color: t.color,
            shells: saved_shells(
                t.panes.iter().map(|p| p.command.as_str()),
                &self.config.shell_program(),
            ),
        }
    }

    pub(crate) fn save_state(&mut self) -> bool {
        // Every caller (close, rename, group assign) comes through here.
        // An elevated process must not create or replace session.json.
        if !elevate::may_write_bayan(self.elevated) {
            return true;
        }
        // Closing while discovery is pending must not replace the saved
        // session with an empty window that has not restored it yet.
        if self.startup_pending {
            return true;
        }
        let Some(path) = state_path() else {
            return true;
        };
        let state = SavedState {
            tabs: self.tabs.iter().map(|t| self.saved_tab(t)).collect(),
            active: self.active,
            groups: if self.groups.len() > 1 {
                self.groups.iter().map(|g| g.name.clone()).collect()
            } else {
                // one group saves as before: the file stays readable by
                // a build without groups, and its name (if any) is kept
                self.groups
                    .iter()
                    .filter_map(|g| g.name.clone().map(Some))
                    .collect()
            },
            window: self.normal_geom.map(|g| WindowGeom {
                maximized: self.window.as_ref().is_some_and(|w| w.is_maximized()),
                ..g
            }),
            window_id: None,
            others: Vec::new(),
        };
        if let Err(error) = self.session_file.save(&path, state) {
            self.report_error(
                tr("تعذر حفظ الجلسة", "Could not save the session"),
                &error.to_string(),
            );
            return false;
        }
        true
    }

    /// Restore only after the background shell inventory is available.
    pub(crate) fn start_sessions(&mut self) {
        if !self.startup_pending
            || self.window.is_none()
            || (self.config.restore_tabs.unwrap_or(false) && !self.shell_profiles_ready)
        {
            return;
        }
        self.startup_pending = false;
        // the PTY + conhost + PowerShell chain is the slowest dependency:
        // start it immediately with a default grid; the exact grid follows
        // once cell metrics exist (EasyTer starts 110x32 the same way).
        // Start one fresh tab unless saved-tab restoration is explicitly enabled.
        // `#45` opens `--cwd` as the active tab after any restored tabs. A
        // profile or a `--` command rides on that same tab; with neither, and
        // no folder, startup is unchanged.
        if !self.elevated && !self.config.restore_tabs.unwrap_or(false) {
            if let Some(path) = state_path() {
                self.session_file.drop_ended(&path);
            }
        }
        let explicit = self.start_dir.is_some()
            || self.start_profile.is_some()
            || self.start_command.is_some();
        if explicit {
            if !self.elevated && self.config.restore_tabs.unwrap_or(false) {
                self.set_corrupt_session_aside();
            }
            // Elevated: do not replay session.json. Its commands and folders
            // were written by a process that was not elevated.
            if elevate::may_restore_saved_tabs(
                self.elevated,
                self.config.restore_tabs.unwrap_or(false),
                state_path().is_some_and(|p| session_file::Window::has_waiting(&p)),
            ) {
                self.restore_state();
            }
            let default = self.spawn_shell();
            let process = cli::launch_process(
                self.start_profile.as_ref().map(|p| p.command.as_str()),
                self.start_command.as_deref(),
                &default,
            );
            // `--` replaces the shell, so it also replaces the profile. An
            // explicit `-d` wins over the profile's folder; the folder wins
            // over the cwd a split would inherit.
            let profile = if self.start_command.is_some() {
                None
            } else {
                self.start_profile.clone()
            };
            let cwd = self
                .start_dir
                .clone()
                .or_else(|| profile.as_ref().and_then(|p| p.cwd.clone()));
            self.spawn_tab_profile(
                cwd,
                &process.command_line,
                process.raw_argv.as_deref(),
                None,
                profile,
            );
        } else if self.elevated {
            let shell = self.spawn_shell();
            self.spawn_tab_command(self.config.startup_dir(), &shell, None);
        } else {
            self.restore_state();
        }
        if self.tabs.is_empty() {
            // The configured shell is gone. A window without a tab has no bar
            // and no settings to mend that with; every Windows has cmd.
            self.spawn_tab_command(self.config.startup_dir(), "cmd.exe", None);
        }
        // debug hook: BAYAN_SPLIT=1 opens the first tab pre-split, so the
        // pane machinery can be verified without injecting any input
        if dev_hook("BAYAN_SPLIT").is_some() {
            self.split(Orientation::Row);
        }
        // debug hook: BAYAN_GROUPS=1 adds a second tab to the first group,
        // then a second group of one tab, which stays on screen — the chip,
        // the per-group bar and the group rows, reachable without input
        if dev_hook("BAYAN_GROUPS").is_some() {
            self.spawn_tab(None);
            self.new_group();
        }
        // debug hook: BAYAN_MENU=<menu|shells|history|themes> opens the
        // right-click menu in the window's middle, and that menu inside it
        if let Some(v) = dev_hook("BAYAN_MENU") {
            self.debug_menu = v.to_str().map(str::to_string);
        }
        // debug hook: BAYAN_SHELLS=1 opens the tab bar's shell menu as a
        // right-click on the bar would, anchored inside the bar; it fills
        // in when shell detection reports
        if dev_hook("BAYAN_SHELLS").is_some() {
            self.cursor_pos = PhysicalPosition::new(240.0, 20.0);
            self.open_shell_menu();
        }
        // debug hook: BAYAN_SIDE=<tabs|files|changes> starts with the side
        // panel open on that list, config.json untouched
        if let Some(v) = dev_hook("BAYAN_SIDE") {
            self.config.side_panel.open = true;
            self.config.side_panel.section = v.to_string_lossy().into_owned();
            self.relayout_active();
        }
        if dev_hook("BAYAN_COCKPIT").is_some() {
            self.cockpit = true;
            self.cockpit_sel = self.active;
        }
        // debug hook: BAYAN_DIFF=<file|1> opens the view of what changed, at
        // that file, once the first pane knows its folder
        if let Some(v) = dev_hook("BAYAN_DIFF") {
            let file = v.to_str().filter(|v| *v != "1").map(str::to_string);
            self.open_diff(file);
        }
        // debug hook: BAYAN_COMPOSE=<text> opens the compose box with it
        if let Some(v) = dev_hook("BAYAN_COMPOSE") {
            self.toggle_compose();
            self.compose_type(&v.to_string_lossy());
        }
        if dev_hook("BAYAN_GUARD").is_some() {
            self.arm_pending_paste("echo one\necho two\necho three\n".into(), None);
        }
        if dev_hook("BAYAN_SETTINGS").is_some() {
            self.settings = Some(0);
            self.settings_query = String::new();
            self.settings_focus = None;
            self.settings_menu = None;
        }
        if dev_hook("BAYAN_SHORTCUTS").is_some() {
            self.open_shortcuts();
        }
        // BAYAN_TYPE=<text>: feed text into the first pane's PTY — the
        // visual-verification hook (ligatures, shaping) with no keyboard
        if let Some(v) = dev_hook("BAYAN_TYPE") {
            if let Some(t) = v.to_str() {
                let t = t.to_string();
                if let Some(s) = self.session_mut() {
                    s.write(t.as_bytes());
                }
                // BAYAN_COMPLETE=1: then Tab, once cmd has echoed all of it
                self.debug_complete = dev_hook("BAYAN_COMPLETE").map(|_| t);
            }
        }
        // BAYAN_AWAKE=1: the row that keeps the PC awake, for the next command
        if dev_hook("BAYAN_AWAKE").is_some() {
            self.toggle_awake();
        }
        // BAYAN_OUTPUT_LINES=<query>: press Enter on what BAYAN_TYPE typed,
        // then list the lines of its output that hold the query
        if let Some(v) = dev_hook("BAYAN_OUTPUT_LINES") {
            let after = Instant::now() + std::time::Duration::from_secs(1);
            self.debug_output = v.to_str().map(|q| (q.to_string(), after));
        }
        // BAYAN_PASTE=<text>: put text on the clipboard and right-click the
        // focused pane once the renderer exists, so right-click paste can
        // be verified without injecting mouse input. It replaces whatever
        // was on the clipboard.
        if let Some(v) = dev_hook("BAYAN_PASTE") {
            self.debug_paste = v.to_str().map(str::to_string);
        }
        // BAYAN_SPELL=menu|<n>: right-click the first misspelled word, or take
        // the first suggestion for n of them, without injecting input
        if let Some(v) = dev_hook("BAYAN_SPELL") {
            self.debug_spell = match v.to_str() {
                Some("menu") => Some(DebugSpell::Menu),
                n => n.and_then(|n| n.parse().ok()).map(DebugSpell::Fix),
            };
        }
        // BAYAN_POSH=1: open the prompt picker at startup (capture without keys)
        if dev_hook("BAYAN_POSH").is_some() {
            self.open_posh();
        }
        // BAYAN_PALETTE=<query|1>: open the palette at startup, so it can be
        // captured without injecting keystrokes (the debug-hook rule)
        if let Some(v) = dev_hook("BAYAN_PALETTE") {
            let q = v.to_str().unwrap_or("").to_string();
            self.open_palette(if q == "1" { String::new() } else { q });
        }
        // BAYAN_LIST=<tasks|ports|new>: open that list at startup
        if let Some(v) = dev_hook("BAYAN_LIST") {
            match v.to_str() {
                Some("tasks") => self.open_tasks(),
                Some("new") => self.open_new_terminal(),
                _ => self.open_ports(),
            }
        }
        // BAYAN_PROJECT_SEARCH=<query>: open the project-search palette at
        // startup with the query already walking the pane's folder, so hits
        // can be captured without injecting keystrokes (the debug-hook rule)
        if let Some(v) = dev_hook("BAYAN_PROJECT_SEARCH") {
            let q = v.to_str().unwrap_or("").to_string();
            self.open_project_search();
            if self.project.is_some() {
                if let Some(p) = self.palette.as_mut() {
                    p.query = q;
                    p.rewind();
                }
                self.sync_project_search();
            }
        }
        // BAYAN_TOAST=<title|1>: fire a sample toast at startup (M19
        // verification; a custom value becomes the title, so direction
        // experiments run without rebuilding)
        #[cfg(windows)]
        if let Some(v) = dev_hook("BAYAN_TOAST") {
            if let Some(h) = self.hwnd() {
                let t = v.to_str().unwrap_or("1");
                let title = if t == "1" {
                    tr("اكتمل الأمر", "Command finished")
                } else {
                    t
                };
                let ok = toast::show(
                    h,
                    title,
                    tr(
                        "بيان — إشعار تجريبي (M19)",
                        "Bayan — test notification (M19)",
                    ),
                );
                eprintln!("bayan: BAYAN_TOAST show accepted={ok}");
            }
        }
        // BAYAN_PICK_THEME=<n>: open settings and apply theme n, so a click's
        // live effect can be verified in a screenshot without input injection
        if let Some(v) = dev_hook("BAYAN_PICK_THEME") {
            self.settings = Some(0);
            self.settings_query = String::new();
            self.settings_focus = None;
            self.settings_menu = None;
            if let Some(n) = v.to_str().and_then(|s| s.parse::<usize>().ok()) {
                self.apply_theme(n);
            }
        }
        // BAYAN_TAP=<n>: after the prompt is quiet, deliver n keys through
        // type_key (a, Backspace, a, Backspace, …). This is the CI latency
        // path. It does not write the PTY behind key_sent the way BAYAN_TYPE does.
        if let Some(v) = dev_hook("BAYAN_TAP") {
            match v
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| *n > 0)
            {
                Some(n) => self.tap = Some(TapPlan::new(n.min(200))),
                None => eprintln!("bayan: BAYAN_TAP ignored (want a positive count)"),
            }
        }
        // BAYAN_IDLE_BUSY=1: a second tab stays in the background and keeps
        // producing output, so the minimized-redraw probe has a busy tab.
        if dev_hook("BAYAN_IDLE_BUSY").is_some() {
            self.arm_idle_busy();
        }
        // BAYAN_TABS=<n>: n tabs in all, for the many-tabs memory probe.
        // The first tab stays active so the others are background tabs.
        if let Some(v) = dev_hook("BAYAN_TABS") {
            match v.to_str().and_then(|s| s.parse::<usize>().ok()) {
                Some(n) if n >= 1 => {
                    for _ in self.tabs.len()..n.min(32) {
                        self.spawn_start_like_tab();
                    }
                    self.switch_tab(0);
                }
                _ => eprintln!("bayan: BAYAN_TABS ignored (want a positive count)"),
            }
        }
        // Pictures pasted days ago, from windows that are long closed.
        if elevate::may_write_bayan(self.elevated) && pasted::folder().is_dir() {
            std::thread::spawn(|| {
                pasted::sweep(&pasted::folder(), std::time::SystemTime::now());
            });
        }
        // BAYAN_REOPEN=1: close the first tab beside a new one, then bring it
        // back, as × and Ctrl+Shift+T would.
        if dev_hook("BAYAN_REOPEN").is_some() {
            self.spawn_tab(None);
            self.drop_tab(0);
            self.reopen_tab();
        }
        crate::prof::mark("session spawned");
        // the window exists now; if it is already focused and a pane has
        // 1004, say so. has_focus is the same check a later rebase uses.
        self.sync_focus(None);
        if self.renderer.is_some() {
            if let Some(text) = self.debug_paste.take() {
                self.debug_right_click_paste(text);
            }
            self.debug_open_menu();
        }
        self.request_redraw();
    }

    /// Open a tab with a saved one's shells, folders, layout, focus, name and
    /// colour. `false` when no shell started.
    pub(crate) fn open_saved_tab(
        &mut self,
        mut st: SavedTab,
        group: u32,
        profiles: Vec<Option<shells::Shell>>,
        default: &str,
        installed: &[shells::Shell],
    ) -> bool {
        let before = self.tabs.len();
        let mut cwds = std::mem::take(&mut st.cwds).into_iter();
        let mut shells = std::mem::take(&mut st.shells).into_iter();
        let mut shell = || restored_shell(shells.next().flatten(), default, installed);
        self.spawn_group = Some(group);
        let cwd = cwds.next().flatten();
        let first = shell();
        // its environment and badge, only with the command they belong to
        let mut profiles = profiles.into_iter();
        let mut profile_of = |cmd: &str| profiles.next().flatten().filter(|p| p.command == cmd);
        let profile = profile_of(&first);
        self.spawn_tab_profile(cwd.clone(), &first, None, None, profile);
        if self.tabs.len() == before && first != default {
            // the saved shell is gone (PowerShell 7 uninstalled, a WSL distro
            // removed): the tab still comes back
            self.spawn_group = Some(group);
            self.spawn_tab(cwd);
        }
        self.spawn_group = None;
        // N-05: the first shell of this saved tab is what creates it. If that
        // spawn fails, its extra panes, layout, focus and name must not land
        // on another tab. A tab that did open is the active one, and with
        // `new_tab_position` not always the last.
        let started = self.tabs.len() == before + 1;
        let panes_now = self.tabs.get(self.active).map_or(0, |t| t.panes.len());
        let plan = plan_restored_tab(started, panes_now, cwds.len());
        if !plan.apply {
            return false; // its shell failed: no tab to fill in
        }
        for cwd in cwds.take(plan.extra) {
            // re-split with the saved axis; weights come after
            let cmd = shell();
            let profile = profile_of(&cmd);
            let pane = self
                .spawn_pane_launch(cwd.as_deref(), &cmd, None, profile.as_ref())
                .or_else(|| self.spawn_pane(cwd.as_deref()));
            if let (Some(pane), Some(t)) = (pane, self.tabs.get_mut(self.active)) {
                t.panes.push(pane);
            }
        }
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.layout = restored_layout(&st, t.panes.len());
            t.focused = st.focused.min(t.panes.len().saturating_sub(1));
            t.name = st.name.as_deref().and_then(clean_tab_name);
            t.color = st.color.filter(|&c| menu::tab_color(c).is_some());
        }
        true
    }

    /// Move a session file that cannot be read out of the way of the next
    /// save, and say so.
    pub(crate) fn set_corrupt_session_aside(&self) {
        if let Some(notice) = quarantine_corrupt_session() {
            #[cfg(windows)]
            if let Some(h) = self.hwnd() {
                toast::show(h, tr("الجلسة", "Session"), &notice);
            }
            #[cfg(not(windows))]
            eprintln!("bayan: {notice}");
        }
    }

    pub(crate) fn restore_state(&mut self) {
        if !self.config.restore_tabs.unwrap_or(false) || self.new_window {
            self.spawn_tab(None);
            return;
        }
        self.set_corrupt_session_aside();
        let saved = state_path().and_then(|p| self.session_file.take(&p));
        match saved {
            Some(state) if !state.tabs.is_empty() => {
                let group_count = state.groups.len().max(1);
                self.groups = groups::Groups::restored(
                    state
                        .groups
                        .iter()
                        .map(|n| n.as_deref().and_then(clean_tab_name))
                        .collect(),
                );
                // BAYAN-014: a session.json with hundreds of tabs (a bug, a
                // hand edit, a planted file) must not spawn hundreds of shells
                let default = self.config.shell_program();
                let installed = self.shell_profiles.clone();
                for st in state.tabs.into_iter().take(MAX_RESTORED_TABS) {
                    // an index past the saved groups (a hand edit) joins
                    // the first group rather than inventing one
                    let group = if st.group < group_count { st.group } else { 0 };
                    self.open_saved_tab(st, group as u32, Vec::new(), &default, &installed);
                }
                if self.tabs.is_empty() {
                    self.groups = groups::Groups::new();
                    self.spawn_tab(None);
                    return;
                }
                // groups whose every tab failed to come back are dropped
                self.groups.prune(&self.tab_groups());
                self.active = state.active.min(self.tabs.len().saturating_sub(1));
                self.mru.touch(self.active);
                self.relayout_active();
            }
            _ => self.spawn_tab(None),
        }
    }

    /// M46: the saved-layout list, plus the save-current entry.
    pub(crate) fn layout_rows(&self) -> Vec<(PaletteRow, String)> {
        let mut rows: Vec<(PaletteRow, String)> = self
            .layouts
            .iter()
            .flat_map(|l| {
                [
                    (
                        PaletteRow::LayoutApply(l.name.clone()),
                        format!("{}  ({})", chrome_text(&l.name), l.panes.len()),
                    ),
                    (
                        PaletteRow::LayoutDelete(l.name.clone()),
                        format!("{}: {}", tr("حذف", "Delete"), chrome_text(&l.name)),
                    ),
                ]
            })
            .collect();
        rows.push((
            PaletteRow::OpenSaveLayout,
            tr("حفظ التخطيط الحالي…", "Save current layout…").to_string(),
        ));
        rows
    }

    /// M46: snapshot the active tab's tree, commands and gated folders.
    pub(crate) fn capture_layout(&self, name: &str) -> Option<layouts::Layout> {
        let tab = self.tabs.get(self.active)?;
        let panes: Vec<layouts::SavedPane> = tab
            .panes
            .iter()
            .map(|p| layouts::SavedPane {
                command: p.command.clone(),
                cwd: p.session.spawn_cwd(),
            })
            .collect();
        layouts::capture(name, &tab.layout, panes)
    }

    /// Another window may have saved a layout since this one started.
    pub(crate) fn reread_layouts(&mut self) {
        #[cfg(not(test))]
        if elevate::may_write_bayan(self.elevated) {
            if let Some(list) = layouts_path().and_then(|p| layouts::read(&p)) {
                self.layouts = list;
            }
        }
    }

    pub(crate) fn persist_layouts(&self) {
        if elevate::may_write_bayan(self.elevated) {
            save_layouts(&self.layouts);
        }
    }

    /// M46: a new tab with the saved arrangement: pane 0 spawns with the
    /// tab, the remaining leaves spawn in tree order through the same pane
    /// spawn path a split uses, then the saved tree (and its weights) is
    /// installed. A failed spawn keeps what was built, never a wrong tree.
    pub(crate) fn apply_layout(&mut self, name: &str) {
        let Some(layout) = self.layouts.iter().find(|l| l.name == name).cloned() else {
            return;
        };
        let Some(first) = layout.panes.first().cloned() else {
            return;
        };
        let cwd = first.cwd.as_deref().and_then(term::accept_local_cwd);
        let before = self.tabs.len();
        self.spawn_tab_named(cwd, &first.command, None, Some(layout.name.clone()));
        if self.tabs.len() == before {
            return; // no tab came up: the one on screen is not ours to split
        }
        let mut next = 1usize;
        self.build_layout_node(&layout.tree.clone(), 0, &layout.panes, &mut next);
        let built = self
            .tabs
            .get(self.active)
            .map(|t| t.panes.len())
            .unwrap_or(0);
        if built == layout.panes.len() {
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.layout = layout.tree.clone();
            }
        }
        self.relayout_active();
        self.sync_focus(None);
        self.save_state();
        self.request_redraw();
    }

    /// Depth-first leaf order matches the stored leaf indices: child 0 keeps
    /// the current pane, each later child spawns one and splits it off.
    pub(crate) fn build_layout_node(
        &mut self,
        node: &layout::Node,
        at: usize,
        panes: &[layouts::SavedPane],
        next: &mut usize,
    ) {
        let layout::Node::Split { axis, children, .. } = node else {
            return;
        };
        for (i, child) in children.iter().enumerate() {
            let idx = if i == 0 {
                at
            } else {
                let Some(sp) = panes.get(*next).cloned() else {
                    return;
                };
                *next += 1;
                if self
                    .tabs
                    .get(self.active)
                    .is_none_or(|t| t.panes.len() >= MAX_PANES_PER_TAB)
                {
                    return;
                }
                let cwd = sp.cwd.as_deref().and_then(term::accept_local_cwd);
                let Some(pane) = self.spawn_pane_command(cwd.as_deref(), &sp.command, None) else {
                    return;
                };
                let Some(t) = self.tabs.get_mut(self.active) else {
                    return;
                };
                let new = t.panes.len();
                t.layout.split(at, *axis, new);
                t.panes.push(pane);
                new
            };
            self.build_layout_node(child, idx, panes, next);
        }
    }
}
