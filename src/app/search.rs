//! Search in a pane, and the labels that open or copy what is on screen.

use crate::*;

impl App {
    /// Find the next search hit. Enter walks UP from the bottom (the match
    /// you can see is the one you want), Shift+Enter walks back down.
    /// The query of the open search bar and whether it is a regex.
    pub(crate) fn search_needle(&self) -> Option<(String, bool)> {
        let st = self.search.as_ref()?;
        if let Some(cells) = &st.selected_needle {
            return Some((cells.clone(), st.regex));
        }
        if !st.regex && self.claude_active() {
            if let Some(either) = claude_search_pattern(&st.query) {
                return Some((either, true));
            }
        }
        Some((st.query.clone(), st.regex))
    }

    pub(crate) fn search_step(&mut self, dir: Direction) {
        let Some((query, regex)) = self.search_needle().filter(|n| !n.0.is_empty()) else {
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        let hl = self.search.as_ref().and_then(|s| s.hl.clone());
        let (found, count) = session.search_step(&query, &hl, dir, regex);
        let status = match count {
            Some(c) => SearchStatus::Counted(c),
            None => SearchStatus::BadPattern,
        };
        if let Some(id) = self.focused_pane_id() {
            self.drop_smooth(id);
        }
        self.invalidate_focused_links();
        if let Some(st) = self.search.as_mut() {
            st.hl = found;
            st.status = status;
        }
        self.request_redraw();
    }

    /// A button of the search ([`render::FIND_BUTTONS`]).
    pub(crate) fn press_find(&mut self, button: Option<usize>) {
        match button {
            Some(0) => {
                if let Some(st) = self.search.as_mut() {
                    st.regex = !st.regex;
                    st.hl = None;
                    st.selected_needle = None;
                    st.status = SearchStatus::Idle;
                }
                self.search_refresh();
            }
            Some(1) => self.search_step(Direction::Left),
            Some(2) => self.search_step(Direction::Right),
            Some(_) => self.search = None,
            None => {}
        }
        self.request_redraw();
    }

    /// Keyboard handling while the search bar is open.
    pub(crate) fn search_input(&mut self, event: &KeyEvent, shift: bool) {
        if self.modifiers.control_key()
            && !self.modifiers.alt_key()
            && key_letter(event) == Some('v')
        {
            if let Some(text) = self.clipboard().and_then(|c| c.get_text().ok()) {
                self.search_push(&text);
            }
            self.request_redraw();
            return;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.search = None;
            }
            Key::Named(NamedKey::Enter) => {
                self.search_step(if shift {
                    Direction::Right
                } else {
                    Direction::Left
                });
                return; // search_step already redraws
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(st) = self.search.as_mut() {
                    st.query.pop();
                    st.hl = None;
                    st.selected_needle = None;
                    st.status = SearchStatus::Idle;
                }
                self.search_refresh();
            }
            _ => {
                if let Some(t) = event.text.as_ref() {
                    self.search_push(t);
                }
            }
        }
        self.request_redraw();
    }

    pub(crate) fn search_push(&mut self, t: &str) {
        let Some(st) = self.search.as_mut() else {
            return;
        };
        st.push(t);
        self.search_refresh();
    }

    /// Live highlight and count while the bar is typed: the nearest hit at
    /// or above the current view, without moving it. Enter then steps from
    /// that highlight, so typing and stepping share one current hit.
    pub(crate) fn search_refresh(&mut self) {
        let Some((query, regex)) = self.search_needle() else {
            return;
        };
        if query.trim().is_empty() {
            if let Some(st) = self.search.as_mut() {
                st.hl = None;
                st.status = SearchStatus::Idle;
            }
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        let (hl, count) = session.search_live(&query, regex);
        if let Some(st) = self.search.as_mut() {
            st.hl = hl;
            st.status = match count {
                Some(c) => SearchStatus::Counted(c),
                None => SearchStatus::BadPattern,
            };
        }
    }

    /// M44: label every visible link of the focused pane, and what else can
    /// be copied from it, and own the keys until a label completes, Esc
    /// cancels, or the rows go stale.
    pub(crate) fn arm_hints(&mut self) {
        // labels stand on whole rows
        if let Some(id) = self.focused_pane_id() {
            self.snap_smooth(id);
        }
        let Some(session) = self.session() else {
            return;
        };
        let mut picks = session.viewport_picks();
        if picks.is_empty() {
            return;
        }
        // The short labels go to links, then to what stands nearest the prompt.
        picks.sort_by_key(|(row, pick)| (pick.link.is_none(), std::cmp::Reverse(*row)));
        picks.truncate(26 * 26);
        let labels = hint_labels(picks.len());
        self.hints = Some(HintState {
            chips: picks
                .into_iter()
                .zip(labels)
                .map(|((row, pick), label)| HintChip { row, label, pick })
                .collect(),
            prefix: String::new(),
        });
        self.sync_hint_chips();
        self.request_redraw();
    }

    /// The chips still matching the typed prefix, handed to the renderer.
    pub(crate) fn sync_hint_chips(&mut self) {
        let rect = self
            .tabs
            .get(self.active)
            .and_then(|t| self.pane_rects().get(t.focused).copied());
        let chips: Vec<HintChipView> = match (&self.hints, rect) {
            (Some(h), Some(rect)) => h
                .chips
                .iter()
                .filter(|c| c.label.starts_with(&h.prefix))
                .map(|c| {
                    let copies = hint_opens(&c.pick, false).is_none();
                    (rect, c.row, c.pick.start_col, c.label.clone(), copies)
                })
                .collect(),
            _ => Vec::new(),
        };
        if let Some(r) = self.renderer.as_mut() {
            r.hint_chips = chips;
        }
    }

    /// M44: a letter narrows the labels; one match opens its link through the
    /// same route a Ctrl+click uses, or copies what it stands for
    /// ([`hint_opens`]); none cancels, Esc always cancels.
    pub(crate) fn hint_input(&mut self, event: &KeyEvent, shift: bool) {
        if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            self.cancel_hints();
            return;
        }
        let Some(c) = hint_letter(event.physical_key) else {
            return;
        };
        enum Next {
            Cancel,
            Narrow,
            Take(link::Pick),
        }
        let next = {
            let Some(h) = self.hints.as_mut() else {
                return;
            };
            h.prefix.push(c);
            let mut matching = h.chips.iter().filter(|ch| ch.label.starts_with(&h.prefix));
            match (matching.next(), matching.next()) {
                (None, _) => Next::Cancel,
                (Some(one), None) => Next::Take(one.pick.clone()),
                _ => Next::Narrow,
            }
        };
        match next {
            Next::Cancel => self.cancel_hints(),
            Next::Narrow => {
                self.sync_hint_chips();
                self.request_redraw();
            }
            Next::Take(pick) => {
                self.cancel_hints();
                let Some(span) = hint_opens(&pick, shift) else {
                    self.set_clipboard(pick.text);
                    return;
                };
                // a relative path is in the folder of the pane it was read in
                let cwd = self.focused_pane_id().and_then(|id| self.pane_link_cwd(id));
                let action = span.activate(
                    cwd.as_deref(),
                    elevate::configured_editor(self.elevated, self.config.editor.as_deref()),
                );
                match action {
                    link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
                    other => self.spawn_link_open(other),
                }
            }
        }
    }

    pub(crate) fn cancel_hints(&mut self) {
        if self.hints.take().is_some() {
            if let Some(r) = self.renderer.as_mut() {
                r.hint_chips = Vec::new();
            }
            self.request_redraw();
        }
    }
}
