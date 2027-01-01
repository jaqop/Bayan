//! Tabs and their groups: opening, closing, switching, renaming, reopening.

use crate::*;

impl App {
    pub(crate) fn spawn_tab(&mut self, cwd: Option<String>) {
        // The global startup directory is the first tab's default folder.
        // Later tabs inherit the active pane's cwd; restored sessions pass
        // their own saved cwds through spawn_tab_command and never reach this.
        let cwd = cwd.or_else(|| {
            if self.tabs.is_empty() {
                self.config.startup_dir()
            } else {
                None
            }
        });
        if let Some(profile) = self.start_profile.clone() {
            let cwd = profile.cwd.clone().or(cwd);
            let command = profile.command.clone();
            self.spawn_tab_profile(cwd, &command, None, None, Some(profile));
            return;
        }
        // A configured `match` can choose the profile for this folder or the
        // SSH host the active pane is on. No rule, no switch: the ordinary
        // configured shell stays the default.
        let effective = cwd
            .clone()
            .or_else(|| self.session().and_then(|s| s.spawn_cwd()));
        if let Some(profile) = self.auto_profile_for(effective.as_deref()) {
            let cwd = profile.cwd.clone().or(effective);
            let command = profile.command.clone();
            let name = Some(profile.name.clone());
            self.spawn_tab_profile(cwd, &command, None, name, Some(profile));
            return;
        }
        let shell = self.spawn_shell();
        self.spawn_tab_command(cwd, &shell, None);
    }

    /// The first custom profile whose automatic rules match this new tab.
    /// The active pane supplies its SSH host/user, or the local user and
    /// machine name for an ordinary shell.
    pub(crate) fn auto_profile_for(&self, cwd: Option<&str>) -> Option<shells::Shell> {
        let identity = self.session().map(|s| s.identity()).unwrap_or_default();
        profiles::auto_profile(
            &self.shell_profiles,
            cwd,
            identity.host.as_deref(),
            identity.user.as_deref(),
        )
        .cloned()
    }

    pub(crate) fn spawn_tab_command(
        &mut self,
        cwd: Option<String>,
        command: &str,
        raw: Option<&[String]>,
    ) {
        self.spawn_tab_named(cwd, command, raw, None);
    }

    pub(crate) fn spawn_tab_named(
        &mut self,
        cwd: Option<String>,
        command: &str,
        raw: Option<&[String]>,
        name: Option<String>,
    ) {
        self.spawn_tab_profile(cwd, command, raw, name, None);
    }

    /// The spawn every tab shares, plus the profile it came from. `cwd` has
    /// already been decided by the caller (an explicit `-d` beats a profile's
    /// folder; a profile's folder beats the inherited one).
    pub(crate) fn spawn_tab_profile(
        &mut self,
        cwd: Option<String>,
        command: &str,
        raw: Option<&[String]>,
        name: Option<String>,
        profile: Option<shells::Shell>,
    ) {
        let cwd_for_spawn = cwd.as_deref().and_then(term::accept_local_cwd);
        match self.spawn_pane_launch(cwd_for_spawn.as_deref(), command, raw, profile.as_ref()) {
            Some(pane) => self.adopt_tab_profile(cwd, pane, name, profile),
            // The group this tab was being made for is not kept for the
            // next one: no tab opened in it.
            None => self.spawn_group = None,
        }
    }

    /// Put `pane` in a new tab in the group on screen. `name` wins over the
    /// folder title (an SSH tab is named for the host).
    pub(crate) fn adopt_tab(&mut self, cwd: Option<String>, pane: Pane, name: Option<String>) {
        self.adopt_tab_profile(cwd, pane, name, None);
    }

    pub(crate) fn adopt_tab_profile(
        &mut self,
        cwd: Option<String>,
        pane: Pane,
        name: Option<String>,
        profile: Option<shells::Shell>,
    ) {
        // a new tab joins the group on screen, or the one being made for it
        let group = self
            .spawn_group
            .take()
            .unwrap_or_else(|| self.active_group());
        // this becomes the active tab without switch_tab, so a button
        // held on the previous tab has to go up first
        self.abandon_mouse();
        self.active = self.place_tab(cwd, pane, name, profile, group);
        self.mru.touch(self.active);
        self.enter_tab();
        self.relayout_active();
        self.sync_focus(None);
        let index = self.active.to_string();
        // A tab the user opened, not bytes from the pane.
        self.emit_lua_event("tab-opened", &[("index", &index)]);
    }

    /// The same behind the tab on screen, which keeps the keys.
    pub(crate) fn adopt_behind(
        &mut self,
        cwd: Option<String>,
        pane: Pane,
        name: Option<String>,
        profile: Option<shells::Shell>,
        group: u32,
    ) {
        self.abandon_mouse(); // the bar moves under the pointer
        let at = self.place_tab(cwd, pane, name, profile, group);
        if at <= self.active {
            self.active += 1;
        }
        self.mru.touch(self.active);
        self.relayout_active();
        self.request_redraw();
    }

    /// Put `pane` in the list of tabs and say where. What is on screen is the
    /// caller's.
    fn place_tab(
        &mut self,
        cwd: Option<String>,
        pane: Pane,
        name: Option<String>,
        profile: Option<shells::Shell>,
        group: u32,
    ) -> usize {
        // Same gate as spawn: a restored UNC path must not become the tab
        // title either. accept_local_cwd does not touch the filesystem.
        let cwd = cwd.and_then(|c| term::accept_local_cwd(&c));
        let dir_title = cwd
            .as_deref()
            .and_then(|c| c.rsplit(['\\', '/']).next().map(str::to_string))
            .unwrap_or_else(|| tr("بيان", "Bayan").to_string());
        // #24: the tab title mode picks folder (default), command or shell.
        let title = match self.config.tab_title_mode() {
            config::TabTitleMode::Dir => dir_title,
            config::TabTitleMode::Command => {
                pane.program_title.clone().unwrap_or(pane.command.clone())
            }
            config::TabTitleMode::Shell => shell_program_name(&pane.command),
        };
        // `new_tab_position` lands it after the tab on screen, or appends
        // at the end (the historical behavior).
        let at = groups::insert_index(
            self.config.new_tab_after_current(),
            self.active,
            self.tabs.len(),
        );
        self.tabs.insert(
            at,
            Tab {
                group,
                panes: vec![pane],
                layout: layout::Node::single(),
                focused: 0,
                title,
                name: name.and_then(|n| clean_tab_name(&n)),
                attention: false,
                broadcast: false,
                zoomed: false,
                profile,
                color: None,
            },
        );
        self.mru.inserted(at);
        if matches!(
            self.pending_close,
            Some(CloseTarget::Pane(..)) | Some(CloseTarget::Tab(_))
        ) {
            // the card names a tab by its place, and the places moved
            self.pending_close = None;
        }
        at
    }

    /// Close a whole tab (the tab-bar ×). Confirms when any pane still runs.
    pub(crate) fn request_close_tab(&mut self, ti: usize, el: &ActiveEventLoop) {
        let Some(t) = self.tabs.get(ti) else {
            return;
        };
        let running = t.panes.iter().any(|p| p.running().is_some());
        if self.config.confirm_close_on() && running {
            self.pending_close = Some(CloseTarget::Tab(ti));
            self.request_redraw();
            return;
        }
        self.remove_tab(ti, el);
    }

    /// The tabs in the group of the tab that holds pane `keep`, without that
    /// tab: all of them, or only those after it.
    pub(crate) fn tabs_beside(&self, keep: u64, after: bool) -> Vec<usize> {
        self.find_pane(keep).map_or_else(Vec::new, |(ti, _)| {
            groups::beside(&self.tab_groups(), ti, after)
        })
    }

    /// Close the tabs beside the active one. Confirms when a command runs in
    /// any of them.
    pub(crate) fn request_close_beside(&mut self, after: bool, el: &ActiveEventLoop) {
        let keep = self.tabs.get(self.active).and_then(|t| t.panes.first());
        let Some(keep) = keep.map(|p| p.id) else {
            return;
        };
        let target = CloseTarget::Beside { keep, after };
        self.pending_close = Some(target);
        if !self.config.confirm_close_on() || self.running_beside(keep, after) == 0 {
            self.resolve_close(keep::Answer::Stop, el);
        }
        self.request_redraw();
    }

    /// How many panes still run a command in those tabs.
    pub(crate) fn running_beside(&self, keep: u64, after: bool) -> usize {
        self.tabs_beside(keep, after)
            .iter()
            .flat_map(|&ti| &self.tabs[ti].panes)
            .filter(|p| p.running().is_some())
            .count()
    }

    /// Kill every pane in a tab and drop the tab; the last tab closes Bayan.
    pub(crate) fn remove_tab(&mut self, ti: usize, el: &ActiveEventLoop) {
        self.drop_tab(ti);
        if self.tabs.is_empty() {
            self.quit(el);
        }
    }

    /// [`Self::remove_tab`] without the end of the program.
    pub(crate) fn drop_tab(&mut self, ti: usize) {
        self.abandon_mouse();
        self.remember_closed(ti);
        let Some(mut t) = (ti < self.tabs.len()).then(|| self.tabs.remove(ti)) else {
            return;
        };
        if matches!(self.pending_close, Some(CloseTarget::Tab(i)) if i == ti)
            || matches!(self.pending_close, Some(CloseTarget::Pane(i, _)) if i == ti)
        {
            self.pending_close = None;
        }
        let removed: Vec<u64> = t.panes.iter().map(|p| p.id).collect();
        dismiss_paste_for(&mut self.pending_paste, &removed);
        for mut pane in t.panes.drain(..) {
            drop_log_notice(&mut self.config_notice, &pane.session);
            pane.session.kill();
        }
        if self.tabs.is_empty() {
            return;
        }
        self.after_tab_removed(ti, t.group);
        self.relayout_active();
        self.sync_focus(None);
        self.request_redraw();
    }

    /// The per-tab resets for whichever tab just came on screen.
    pub(crate) fn enter_tab(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.attention = false; // you're looking at it now
        }
        self.search = None; // the bar belongs to the tab that opened it
    }

    /// Tab `ti` (of group `gid`) has just left `self.tabs`, which is not
    /// empty: pick what is shown next, staying in the group while it has
    /// tabs (`groups::after_close`), and drop the group once it has none.
    pub(crate) fn after_tab_removed(&mut self, ti: usize, gid: u32) {
        self.mru.removed(ti);
        if self.side_section() == side::Section::Tabs {
            self.side.tab_removed(ti, self.tabs.len());
        }
        let (shifted, was_active) = active_after_remove(self.active, ti, self.tabs.len());
        self.active = groups::after_close(was_active, shifted, gid, &self.tab_groups(), &self.mru);
        self.mru.touch(self.active);
        self.groups.prune(&self.tab_groups());
        if was_active {
            self.enter_tab(); // on screen now, perhaps from another group
        }
    }

    /// Each tab's group id, in tab order.
    pub(crate) fn tab_groups(&self) -> Vec<u32> {
        self.tabs.iter().map(|t| t.group).collect()
    }

    /// The group on screen: the active tab's.
    pub(crate) fn active_group(&self) -> u32 {
        self.tabs
            .get(self.active)
            .map_or_else(|| self.groups.first(), |t| t.group)
    }

    /// The tabs the bar shows (the active group's), as indices into
    /// `self.tabs`, and where the active tab sits among them.
    pub(crate) fn visible_tabs(&self) -> (Vec<usize>, usize) {
        let vis = groups::members(&self.tab_groups(), self.active_group());
        let pos = vis.iter().position(|&i| i == self.active).unwrap_or(0);
        (vis, pos)
    }

    /// The bar's labels, the active group's tabs only — the same list the
    /// renderer measured, so hit tests land where the tabs were drawn.
    pub(crate) fn visible_labels(&self) -> (Vec<String>, usize) {
        let (vis, pos) = self.visible_tabs();
        (vis.iter().map(|&i| self.tabs[i].label()).collect(), pos)
    }

    /// The optional countdown drawn beside a tab's title. `command_timeout`
    /// is a visual deadline, not a kill timer: after zero the tab says
    /// `timeout` and the command keeps running.
    pub(crate) fn command_timeout_text(&self, tab: &Tab, now: Instant) -> Option<String> {
        let timeout = self.config.command_timeout.filter(|secs| *secs > 0)?;
        let started = tab.panes.get(tab.focused)?.frame.cmd_started?;
        let left = command_timeout_remaining(started, now, timeout);
        Some(if left == 0 {
            tr("انتهت المهلة", "timeout").to_string()
        } else {
            format!("{left}s")
        })
    }

    /// A quiet command still needs one paint per second while its countdown
    /// is moving. Once it says `timeout`, there is nothing left to tick.
    pub(crate) fn command_timeout_ticking(&self, now: Instant) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let Some(timeout) = self.config.command_timeout.filter(|secs| *secs > 0) else {
            return false;
        };
        tab.panes
            .get(tab.focused)
            .and_then(|pane| pane.frame.cmd_started)
            .is_some_and(|started| command_timeout_remaining(started, now, timeout) > 0)
    }

    /// The group chip's text and its amber dot, while there is more than
    /// one group: one group is the plain tab bar, unchanged.
    pub(crate) fn group_chip(&self) -> Option<(String, bool)> {
        if self.groups.len() < 2 {
            return None;
        }
        let g = self.active_group();
        let elsewhere = self.tabs.iter().any(|t| t.group != g && t.attention);
        Some((self.groups.label(g), elsewhere))
    }

    /// Show group `gid` at the tab it was last on (else its first tab).
    pub(crate) fn show_group(&mut self, gid: u32) {
        let members = groups::members(&self.tab_groups(), gid);
        let Some(&first) = members.first() else {
            return;
        };
        let target = self.mru.most_recent(&members).unwrap_or(first);
        self.switch_tab(target);
    }

    /// Ctrl+Shift+PageDown / PageUp and the chip: the next or previous group.
    pub(crate) fn step_group(&mut self, back: bool) {
        let target = self.groups.neighbor(self.active_group(), back);
        if target != self.active_group() {
            self.show_group(target);
        }
    }

    /// Ctrl+Shift+G: a new group, opened on one fresh tab in the active
    /// pane's directory (the same start NewTab gives).
    pub(crate) fn new_group(&mut self) {
        let cwd = self.session().and_then(|s| s.spawn_cwd());
        self.spawn_group = Some(self.groups.add());
        self.spawn_tab(cwd);
        self.spawn_group = None;
        // a failed spawn leaves the new group empty: drop it again
        self.groups.prune(&self.tab_groups());
        self.request_redraw();
    }

    /// Reorder the active tab one slot within its group (Phase C): swap it
    /// with its neighbour in the tab vector, follow it, and remap the MRU.
    /// Groups ride along with their tabs; the bar order is the tab order.
    pub(crate) fn move_active_tab(&mut self, back: bool) {
        self.cancel_tab_drag(); // it names tabs by their place
        let (vis, pos) = self.visible_tabs();
        if vis.is_empty() {
            return;
        }
        let target = if back {
            pos.saturating_sub(1)
        } else {
            (pos + 1).min(vis.len() - 1)
        };
        if target == pos {
            return;
        }
        let from = self.active;
        let to = vis[target];
        self.tabs.swap(from, to);
        self.active = to;
        self.mru.remap(&|i| {
            if i == from {
                to
            } else if i == to {
                from
            } else {
                i
            }
        });
        self.save_state();
        self.request_redraw();
    }

    /// Move the active tab into group `gid` (`None`: a new group). The
    /// view follows the tab; a group it leaves empty is dropped.
    pub(crate) fn move_tab_to_group(&mut self, gid: Option<u32>) {
        let gid = match gid {
            Some(g) if self.groups.contains(g) => g,
            Some(_) => return,
            None => self.groups.add(),
        };
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        t.group = gid;
        self.groups.prune(&self.tab_groups());
        self.mru.touch(self.active);
        self.save_state();
        self.request_redraw();
    }

    pub(crate) fn open_rename_group(&mut self) {
        let current = self
            .groups
            .name(self.active_group())
            .unwrap_or_default()
            .to_string();
        self.open_palette_rows(
            PaletteMode::Rename(RenameTarget::Group),
            current,
            Vec::new(),
        );
    }

    pub(crate) fn rename_group(&mut self, name: Option<String>) {
        let g = self.active_group();
        self.groups
            .set_name(g, name.as_deref().and_then(clean_tab_name));
        self.save_state();
        self.request_redraw();
    }

    pub(crate) fn switch_tab(&mut self, idx: usize) {
        self.show_tab(idx);
        self.mru.touch(self.active);
    }

    /// Show tab `idx` without touching the MRU history — the Ctrl+Tab walk
    /// passes through tabs; only the one it ends on (Ctrl released) counts.
    pub(crate) fn show_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() || idx == self.active {
            return;
        }
        self.abandon_mouse();
        self.active = idx;
        self.enter_tab();
        self.relayout_active(); // this tab's layout may differ
        self.sync_focus(None);
        self.request_redraw();
    }

    /// Keep what [`Self::reopen_tab`] needs of a tab that is about to close.
    pub(crate) fn remember_closed(&mut self, ti: usize) {
        let Some(t) = self.tabs.get(ti) else { return };
        let mut saved = self.saved_tab(t);
        // the shell each pane had, by name: the default may be another by then
        saved.shells = t.panes.iter().map(|p| Some(p.command.clone())).collect();
        let closed = ClosedTab {
            saved,
            group: t.group,
            group_name: self.groups.name(t.group).map(str::to_string),
            profiles: t.panes.iter().map(|p| p.profile.clone()).collect(),
        };
        remember_closed_tab(&mut self.closed_tabs, closed);
    }

    /// Ctrl+Shift+T: the tab closed last comes back with its splits, folders,
    /// shells and name. Shells only: what ran in them is not started again.
    /// With nothing to bring back the keys open a new tab, as they did before
    /// there was anything to reopen.
    pub(crate) fn reopen_tab(&mut self) {
        let Some(closed) = self.closed_tabs.pop() else {
            let cwd = self.session().and_then(|s| s.spawn_cwd());
            self.spawn_tab(cwd);
            self.request_redraw();
            return;
        };
        let default = self.spawn_shell();
        let installed = self.shell_profiles.clone();
        let mut saved = closed.saved.clone();
        if !closed.comes_back_whole(&default, &installed) {
            // an SSH tab comes back as a local shell: it must not wear the
            // name of the server
            saved.name = None;
        }
        let (group, profiles) = (closed.group, closed.profiles.clone());
        self.groups.revive(group, closed.group_name.clone());
        if self.open_saved_tab(saved, group, profiles, &default, &installed) {
            self.relayout_active();
            self.sync_focus(None);
        } else {
            // no shell started, and one may the next time
            self.closed_tabs.push(closed);
        }
        self.groups.prune(&self.tab_groups()); // no shell started: no group either
        self.request_redraw();
    }

    /// #24: recompute a tab's title from the configured mode and its focused
    /// pane. Dir keeps the current title until a cwd is known.
    pub(crate) fn refresh_tab_title(&mut self, ti: usize) {
        let mode = self.config.tab_title_mode();
        let Some(t) = self.tabs.get(ti) else {
            return;
        };
        let pane = t.panes.get(t.focused);
        let title = match mode {
            config::TabTitleMode::Command => {
                pane.map(|p| p.program_title.clone().unwrap_or(p.command.clone()))
            }
            config::TabTitleMode::Shell => pane.map(|p| shell_program_name(&p.command)),
            config::TabTitleMode::Dir => pane
                .and_then(|p| p.session.spawn_cwd())
                .map(|c| c.rsplit(['\\', '/']).next().unwrap_or(&c).to_string()),
        };
        if let Some(title) = title {
            if let Some(t) = self.tabs.get_mut(ti) {
                t.title = title;
            }
        }
    }

    /// Ctrl+Shift+R: the palette, in naming mode. Whatever is typed becomes
    /// the tab's name on Enter; the first row restores the folder name.
    pub(crate) fn open_rename_tab(&mut self) {
        let current = self
            .tabs
            .get(self.active)
            .and_then(|t| t.name.clone())
            .unwrap_or_default();
        self.open_palette_rows(PaletteMode::Rename(RenameTarget::Tab), current, Vec::new());
    }

    pub(crate) fn rename_tab(&mut self, name: Option<String>) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.name = name.as_deref().and_then(clean_tab_name);
        }
        self.save_state();
        self.request_redraw();
    }
}
