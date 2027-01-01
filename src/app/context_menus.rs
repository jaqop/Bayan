//! The menus of a right-click, and the spelling fixes in them.

use crate::*;

impl App {
    /// The right-click menu's rows, for the active tab as it is now: copy
    /// only with a selection, the pane rows only with a split, and the
    /// zoom and broadcast rows saying which way they will flip.
    pub(crate) fn context_rows(&self) -> Vec<(PaletteRow, String)> {
        let (panes, zoomed, broadcast) =
            self.tabs.get(self.active).map_or((1, false, false), |t| {
                (t.panes.len(), t.zoomed, t.broadcast)
            });
        let mut rows = context_menu_rows(
            self.has_selection(),
            panes,
            zoomed,
            broadcast,
            self.menu_can_paste,
        );
        if let Some((_, found)) = &self.menu_word {
            let offered = self.speller.suggestions(&found.word).iter();
            let mut first: Vec<_> = offered
                .map(|s| (PaletteRow::SpellFix(s.clone()), s.clone()))
                .collect();
            first.push((
                PaletteRow::SpellLearn(found.word.clone()),
                tr("إضافة إلى القاموس", "Add to dictionary").to_string(),
            ));
            first.push((PaletteRow::Separator, String::new()));
            rows.splice(0..0, first);
        }
        // Leaving this one session running belongs to the pane clicked.
        if self.config.mux_enabled() && self.focused_is_mux() {
            rows.push((PaletteRow::DetachSession, mux::label_detach().to_string()));
        }
        // Phase 4b: Close pane sits alone at the bottom, in the destructive
        // ink; the confirm-close guard itself is unchanged.
        rows.push((PaletteRow::Separator, String::new()));
        rows.push((
            PaletteRow::Builtin(keybinds::Action::ClosePane),
            keybinds::Action::ClosePane.label().to_string(),
        ));
        rows
    }

    /// The marked word under the pointer, and its pane.
    pub(crate) fn misspelled_at(
        &mut self,
        pos: PhysicalPosition<f64>,
    ) -> Option<(u64, spell::Found)> {
        let (pane, id, row, col) = self.locate(pos)?;
        let row = usize::try_from(row).ok()?;
        let words = &self.tabs.get(self.active)?.panes.get(pane)?.frame.spell;
        let word = words.iter().find(|w| w.covers(row, col))?;
        Some((id, word.clone()))
    }

    /// The next keys of a spelling fix, once they are due.
    pub(crate) fn step_spell_fix(&mut self, now: Instant) {
        let Some(mut fix) = self.spell_fix.take_if(|fix| now >= fix.due()) else {
            return;
        };
        let Some((ti, pi)) = self.find_pane(fix.pane) else {
            return;
        };
        let session = &mut self.tabs[ti].panes[pi].session;
        let mut frame = pane_frame::PaneFrame::new();
        session.fill_frame(&mut frame, None);
        let (keys, done) = fix.step(&spell::scan(&frame), now);
        session.write(&keys);
        if !done {
            self.spell_fix = Some(fix);
        }
    }

    /// The next look of `BAYAN_OUTPUT_LINES`, or `None` once the list is open.
    pub(crate) fn debug_output_step(&mut self, now: Instant) -> Option<Instant> {
        let (query, at) = self.debug_output.take()?;
        let next = now + std::time::Duration::from_secs(1);
        let at = if now < at {
            at
        } else {
            let session = self.session_mut()?;
            if !session.last_output(1).is_empty() {
                self.open_output_lines();
                if let Some(p) = self.palette.as_mut() {
                    p.query = query;
                }
                return None;
            }
            // Enter at the prompt only: before it, nothing notes the command
            if session.at_prompt() {
                session.write(b"\r");
            }
            next
        };
        self.debug_output = Some((query, at));
        Some(at)
    }

    /// `BAYAN_SPELL`, on the focused pane's first marked word.
    pub(crate) fn debug_spell_step(&mut self, now: Instant) {
        let Some(hook) = self.debug_spell else {
            return;
        };
        if self.spell_fix.is_some() || self.palette.is_some() {
            return;
        }
        let Some((pane, at, word)) = self.tabs.get(self.active).and_then(|t| {
            let pane = t.panes.get(t.focused)?;
            Some((pane.id, t.focused, pane.frame.spell.first()?.clone()))
        }) else {
            return;
        };
        match hook {
            DebugSpell::Menu => {
                let rects = self.pane_rects();
                let (Some(r), Some(rect)) = (&self.renderer, rects.get(at)) else {
                    return;
                };
                self.cursor_pos = PhysicalPosition::new(
                    rect.0 as f64 + (word.start.1 as f64 + 0.5) * r.cell_w as f64,
                    rect.1 as f64 + (word.start.0 as f64 + 0.5) * r.cell_h as f64,
                );
                self.debug_spell = None;
                self.open_context_menu();
                self.request_redraw();
            }
            DebugSpell::Fix(left) => {
                let with = self.speller.suggestions(&word.word).first().cloned();
                self.debug_spell = left.checked_sub(1).map(DebugSpell::Fix);
                if let (Some(with), true) = (with, left > 0) {
                    self.spell_fix = Some(spell::Fix::new(pane, word, with, now));
                }
            }
        }
    }

    /// The user types: a fix still under way ends first.
    pub(crate) fn finish_spell_fix(&mut self) {
        if let Some(fix) = self.spell_fix.take() {
            let pane = fix.pane;
            self.write_pane(pane, &fix.hurry());
        }
    }

    /// Right-click: the menu opens under the pointer, on the pane that was
    /// clicked. It is the palette in menu mode, so the keyboard, the wheel
    /// and Esc already work on it.
    pub(crate) fn open_context_menu(&mut self) {
        // Phase 4c: sample the clipboard once, at open time.
        self.menu_can_paste = self.clipboard_has_paste();
        self.menu_word = self.misspelled_at(self.cursor_pos);
        let mut at = (self.cursor_pos.x, self.cursor_pos.y);
        // UI/UX 4g + Phase 4d: the menu never opens past the window edge,
        // and never past the monitor WORK area (taskbar included) either.
        let listed = self.context_rows();
        let width = self.menu_width_of(&listed, true);
        if let Some(w) = &self.window {
            let size = w.inner_size();
            let rows = menu::shapes(&listed, true);
            // the size the menu is really drawn at: an estimate that came out
            // short pushed the pointer up to where the real menu no longer
            // fit below it, so it flipped to the top of the window
            if let Some(r) = &self.renderer {
                let (fw, fh) = (size.width as usize, size.height as usize);
                let (x, y, mw, mh) = r.menu_layout(fw, fh, &rows, 0, at, width).card;
                let pos = w.outer_position().unwrap_or_default();
                let work = monitor_work_areas(&live_monitor_rects());
                let origin = clamp_menu_to_work(
                    (x as f64, y as f64),
                    (mw, mh),
                    (pos.x, pos.y),
                    (size.width, size.height),
                    &work,
                );
                at = render::menu_anchor_for(origin, mw);
            }
        }
        self.open_palette_rows(PaletteMode::ContextMenu { at }, String::new(), Vec::new());
        // UI/UX 4d: nothing is pre-highlighted; hover or the first arrow
        // chooses, so Enter cannot run an item the user never picked.
        if let Some(p) = self.palette.as_mut() {
            p.sel = MENU_NO_SEL;
        }
    }

    pub(crate) fn debug_open_menu(&mut self) {
        let size = self.window.as_ref().map(|w| w.inner_size());
        let Some((which, size)) = self.debug_menu.take().zip(size) else {
            return;
        };
        self.cursor_pos = PhysicalPosition::new(size.width as f64 / 2.0, 120.0);
        self.open_context_menu();
        if let Some(sub) = which.strip_prefix("tab") {
            self.palette = None;
            self.cursor_pos.y = 20.0;
            self.open_tab_menu(self.active);
            let at = |p: &Palette| {
                let colors =
                    |(r, _): &(PaletteRow, String)| *r == PaletteRow::Sub(menu::Sub::TabColors);
                p.extras.iter().position(colors)
            };
            if let ("-colors", Some(p)) = (sub, self.palette.as_mut()) {
                p.sel = at(p).unwrap_or(0);
                self.open_submenu(menu::Sub::TabColors, true);
            }
            return;
        }
        let kind = match which.as_str() {
            "shells" => menu::Sub::Shells,
            "history" => menu::Sub::History,
            "themes" => menu::Sub::Themes,
            _ => return,
        };
        let rows = self.context_rows();
        let row = rows.iter().position(|(r, _)| *r == PaletteRow::Sub(kind));
        if let (Some(row), Some(p)) = (row, self.palette.as_mut()) {
            p.sel = row;
            self.open_submenu(kind, true);
        }
    }

    /// Right-click on the tab bar, or the pane menu's «تبويب جديد بطرفية…»:
    /// the installed shells under the pointer. A row opens a new tab with
    /// that shell in the group on screen, through the same `PaletteRow::Shell`
    /// path the palette's «تبويب جديد — …» rows take.
    pub(crate) fn open_shell_menu(&mut self) {
        let at = (self.cursor_pos.x, self.cursor_pos.y);
        self.open_palette_rows(PaletteMode::ShellMenu { at }, String::new(), Vec::new());
        self.ask_containers();
    }

    /// The bar's menu button: what belongs to the window rather than to one
    /// pane, hanging from the button.
    pub(crate) fn open_bar_menu(&mut self) {
        let Some((r, w)) = self.renderer.as_ref().zip(self.window.as_ref()) else {
            return;
        };
        let (x, y, bw, h) = r.settings_button_rect(w.inner_size().width as usize);
        // the far edge of the card is the far edge of the button
        let at = if lang::rtl() { x } else { x + bw };
        let at = (f64::from(at), f64::from(y + h + 4));
        self.open_palette_rows(PaletteMode::TabMenu { at }, String::new(), bar_menu_rows());
        if let Some(p) = self.palette.as_mut() {
            p.sel = MENU_NO_SEL;
        }
    }

    /// Right-click on a tab: what is done with that tab. It comes on screen
    /// first, as a right-clicked pane takes the focus, so every row acts on
    /// what is seen.
    pub(crate) fn open_tab_menu(&mut self, ti: usize) {
        self.switch_tab(ti);
        let groups = self.tab_groups();
        let beside = |after| !groups::beside(&groups, self.active, after).is_empty();
        let folder = self.session().and_then(|s| s.spawn_cwd()).is_some();
        let rows = menu::tab_rows(folder, beside(false), beside(true));
        let at = (self.cursor_pos.x, self.cursor_pos.y);
        self.open_palette_rows(PaletteMode::TabMenu { at }, String::new(), rows);
        if let Some(p) = self.palette.as_mut() {
            p.sel = MENU_NO_SEL;
        }
    }
}
