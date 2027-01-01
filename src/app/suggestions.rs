//! Suggested commands, git names at the prompt, and Tab at an idle cmd prompt.

use crate::*;

impl App {
    /// A CR/LF written to the focused pane submits whatever it was typing.
    /// At a password prompt the secret is on its way: drop the lock now;
    /// the next output re-arms it if the prompt comes back.
    /// From the photographs just taken: remember what was entered, then find
    /// the rest of what is being typed in the focused pane.
    pub(crate) fn refresh_suggestions(&mut self) {
        let on = self.config.command_suggestions_on() && !self.elevated;
        for pane in self.tabs.iter_mut().flat_map(|tab| &mut tab.panes) {
            pane.frame.ghost.clear();
            let kind = suggest::Kind::of(pane.session.shell()).filter(|_| on);
            for entered in pane.frame.submitted.drain(..) {
                if let Some(kind) = kind {
                    self.history.record(kind, &entered);
                }
            }
        }
        // a broadcast types in several panes, each at its own place
        if !on || !self.broadcast_targets().is_empty() {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(pane) = tab.panes.get_mut(tab.focused) else {
            return;
        };
        let typed = suggest::Kind::of(pane.session.shell()).zip(suggest::typed(&pane.frame));
        if let Some((kind, typed)) = typed {
            let rest = self.history.rest_of(kind, &typed).unwrap_or_default();
            pane.frame.ghost.push_str(rest);
        }
    }

    /// Take the suggestion on screen, or its first word. False when there is
    /// none, and the key is the shell's.
    pub(crate) fn take_suggestion(&mut self, all: bool) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return false;
        };
        let Some(pane) = tab.panes.get_mut(tab.focused) else {
            return false;
        };
        let ghost = std::mem::take(&mut pane.frame.ghost);
        if ghost.is_empty() {
            return false;
        }
        let taken = if all { &ghost } else { suggest::word(&ghost) };
        pane.session.write(taken.as_bytes());
        self.last_input = Instant::now();
        true
    }

    /// A key went out, so the suggestion on screen is about older text. The
    /// echo's frame brings the next one.
    pub(crate) fn drop_suggestion(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if let Some(pane) = tab.panes.get_mut(tab.focused) {
                pane.frame.ghost.clear();
            }
        }
    }

    /// Ctrl+R at an idle cmd prompt: the earlier commands, filtered by what
    /// is typed already. bash and PowerShell have their own.
    pub(crate) fn open_command_history(&mut self) -> bool {
        if self.elevated || !self.config.command_suggestions_on() {
            return false;
        }
        let Some(pane) = self
            .tabs
            .get(self.active)
            .and_then(|t| t.panes.get(t.focused))
        else {
            return false;
        };
        let kind = suggest::Kind::Cmd;
        if suggest::Kind::of(pane.session.shell()) != Some(kind) {
            return false;
        }
        let Some(typed) = suggest::typed(&pane.frame) else {
            return false;
        };
        let rows: Vec<_> = self
            .history
            .recent(kind)
            .map(|command| (PaletteRow::Recall(command.into()), chrome_text(command)))
            .collect();
        if rows.is_empty() {
            return false;
        }
        self.open_palette_rows(PaletteMode::CommandHistory, typed.trim().into(), rows);
        true
    }

    /// The branch of the folder each idle cmd prompt on screen stands in.
    pub(crate) fn refresh_branches(&mut self) {
        let on = self.config.git_branch_on() && !self.elevated;
        self.git.focus(self.focused_pane_id());
        let proxy = &self.proxy;
        let panel = &self.config.side_panel;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        for pane in &mut tab.panes {
            let frame = &mut pane.frame;
            frame.branch.clear();
            let idle = on && frame.input_at.is_some() && !frame.alt_screen && !frame.claude;
            if !idle || suggest::Kind::of(pane.session.shell()) != Some(suggest::Kind::Cmd) {
                continue;
            }
            if let Some((prompt, folder)) = &frame.prompt_cwd {
                let start = || start_git_refs(proxy);
                let branch = self.git.branch(pane.id, *prompt, folder, panel, start);
                frame.branch.push_str(branch);
            }
        }
    }

    pub(crate) fn git_answered(&mut self, reply: git_refs::Reply) {
        match reply {
            git_refs::Reply::Head {
                pane,
                prompt,
                folder,
                label,
            } => {
                let tabs = &self.tabs;
                self.git
                    .keep(|id| tabs.iter().flat_map(|t| &t.panes).any(|p| p.id == id));
                self.git.answered(pane, prompt, &folder, label);
                self.request_redraw();
            }
            git_refs::Reply::Changed {
                pane,
                folder,
                changed,
            } => {
                if self.git.changed(pane, &folder, changed) {
                    self.request_redraw();
                }
            }
            git_refs::Reply::Names { pane, typed, names } => {
                // Only for the Tab that waits, and only once: the user may
                // have typed on, pressed Tab twice or gone elsewhere.
                let asked = |wait: &TabWait| wait.typed.as_ref() == Some(&typed);
                if !self.tab_waits(pane) || !self.tab_wait.as_ref().is_some_and(asked) {
                    return;
                }
                self.tab_wait = None;
                if self.command_at_cmd().is_none_or(|(now, _)| now != typed) {
                    return;
                }
                let part = complete::need(&typed).map_or("", |(part, _)| part);
                let step = complete::step(part, names.iter().map(String::as_str));
                if !self.complete_with(&typed, step) {
                    // no such name: a file's, perhaps, and that is cmd's
                    self.write_to_focused(b"\t");
                }
            }
        }
    }

    /// What is typed at the focused pane's idle cmd prompt, and its folder.
    /// Read again, because keys may have come since the last frame.
    pub(crate) fn command_at_cmd(&mut self) -> Option<(String, String)> {
        let tab = self.tabs.get_mut(self.active)?;
        let pane = tab.panes.get_mut(tab.focused)?;
        if suggest::Kind::of(pane.session.shell()) != Some(suggest::Kind::Cmd) {
            return None;
        }
        pane.session.fill_frame(&mut pane.frame, None);
        let (_, folder) = pane.frame.prompt_cwd.clone()?;
        Some((suggest::typed(&pane.frame)?, folder))
    }

    /// Tab at an idle cmd prompt. False when the key is cmd's own.
    pub(crate) fn complete_command(&mut self) -> bool {
        if self.elevated || !self.config.tab_completion_on() || !self.broadcast_targets().is_empty()
        {
            return false;
        }
        let Some(pane) = self.focused_pane_id() else {
            return false;
        };
        if self.command_at_cmd().is_none() {
            return false;
        }
        if self.tab_waits(pane) {
            return true;
        }
        // The line can be a server's, painted to look like cmd's prompt, and
        // what is completed here would be sent to it.
        if self.session().is_none_or(|s| s.cmd_is_busy()) {
            return false;
        }
        let now = Instant::now();
        if self.echo_due(now).is_none() {
            return self.complete_now();
        }
        let wrote = self.session().map_or(now, |s| s.wrote_at);
        self.tab_wait = Some(TabWait {
            pane,
            wrote,
            typed: None,
        });
        true
    }

    /// Does a Tab wait in this pane, with nothing sent to it since, and the
    /// pane still the one that is typed in?
    pub(crate) fn tab_waits(&self, pane: u64) -> bool {
        let wait = self.tab_wait.as_ref();
        wait.is_some_and(|wait| wait.pane == pane)
            && self.palette.is_none()
            && self.focused_pane_id() == Some(pane)
            && self.session().map(|s| s.wrote_at) == wait.map(|wait| wait.wrote)
    }

    /// Something else is about to be sent to the pane: a Tab that waits goes
    /// first, to cmd, which reads its keys in the order they were pressed.
    pub(crate) fn send_held_tab(&mut self) {
        let Some(pane) = self.focused_pane_id() else {
            return;
        };
        if self.tab_waits(pane) {
            self.tab_wait = None;
            self.write_to_focused(b"\t");
        }
    }

    /// The line on screen lacks the keys cmd has not echoed yet, and a word
    /// finished from it would be wrong. When to look again, or `None` once
    /// everything sent is on it: output has come since and a moment passed,
    /// or none came for long, as after a key that changes nothing.
    pub(crate) fn echo_due(&self, now: Instant) -> Option<Instant> {
        let pane = self.focused_pane()?;
        let wrote = pane.session.wrote_at;
        let answered = pane.last_output.is_some_and(|at| at > wrote);
        let due = wrote + if answered { ECHO } else { NO_ECHO };
        (due > now).then_some(due)
    }

    /// The Tab that waited for the echo. Returns when to look again.
    pub(crate) fn step_tab(&mut self, now: Instant) -> Option<Instant> {
        let wait = self.tab_wait.as_ref()?;
        let (pane, asked) = (wait.pane, wait.typed.is_some());
        if !self.tab_waits(pane) {
            self.tab_wait = None;
            return None;
        }
        if asked {
            return None;
        }
        let due = self.echo_due(now);
        if due.is_none() {
            self.tab_wait = None;
            if !self.complete_now() {
                self.write_to_focused(b"\t");
            }
        }
        due
    }

    pub(crate) fn complete_now(&mut self) -> bool {
        let Some((typed, folder)) = self.command_at_cmd() else {
            return false;
        };
        match complete::need(&typed) {
            Some((part, complete::Source::Words(words))) => {
                let step = complete::step(part, words.split_whitespace());
                self.complete_with(&typed, step)
            }
            Some((_, complete::Source::Refs(kinds))) => {
                let Some(pane) = self.focused_pane_id() else {
                    return false;
                };
                let ask = git_refs::Ask::Names {
                    pane,
                    folder,
                    typed: typed.clone(),
                    kinds,
                };
                let proxy = &self.proxy;
                let asked = self.git.ask(ask, || start_git_refs(proxy));
                self.tab_wait = self.session().filter(|_| asked).map(|s| TabWait {
                    pane,
                    wrote: s.wrote_at,
                    typed: Some(typed),
                });
                asked
            }
            None => false,
        }
    }

    pub(crate) fn complete_with(&mut self, typed: &str, step: Option<complete::Step>) -> bool {
        match step {
            None => return false,
            Some(complete::Step::Write(rest)) => self.write_to_focused(rest.as_bytes()),
            Some(complete::Step::Choose(names)) => {
                let part = complete::need(typed).map_or("", |(part, _)| part);
                let before = &typed[..typed.len() - part.len()];
                let row = |name: String| {
                    let whole = format!("{before}{name} ");
                    (PaletteRow::Recall(whole), name)
                };
                // the whole list is copied for every frame it is on screen
                let more = names.len().saturating_sub(MAX_NAMES);
                let mut rows: Vec<_> = names.into_iter().take(MAX_NAMES).map(row).collect();
                if more > 0 {
                    let as_typed = PaletteRow::Recall(typed.to_string());
                    rows.push((as_typed, format!("… +{more}")));
                }
                self.open_palette_rows(PaletteMode::CommandHistory, String::new(), rows);
            }
        }
        true
    }

    pub(crate) fn write_to_focused(&mut self, bytes: &[u8]) {
        self.drop_suggestion();
        if let Some(session) = self.session_mut() {
            session.snap_to_bottom();
            session.write(bytes);
        }
        self.last_input = Instant::now();
    }

    /// Rub out what is typed and write `command` in its place, without Enter.
    pub(crate) fn recall_command(&mut self, command: &str) {
        let Some(pane) = self
            .tabs
            .get_mut(self.active)
            .and_then(|t| t.panes.get_mut(t.focused))
        else {
            return;
        };
        // read again: the prompt may have changed while the list was open
        pane.session.fill_frame(&mut pane.frame, None);
        let Some(typed) = suggest::typed(&pane.frame) else {
            return;
        };
        let mut keys = vec![0x7f; typed.chars().count()];
        keys.extend(command.as_bytes());
        pane.session.snap_to_bottom();
        pane.session.write(&keys);
    }
}
