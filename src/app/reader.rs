//! What a screen reader is told about the window.

use crate::*;

impl App {
    /// Push a full tree when a client is connected and the stamp changed.
    /// Before the first client this returns without taking the terminal
    /// lock. Afterwards an unchanged frame does not build, and a burst is
    /// at most one build per [`screen_reader::TREE_MIN_MS`], with the last stamp
    /// delivered on [`Self::reader_tree_at`].
    pub(crate) fn publish_reader(&mut self) {
        if !self.reader_seen_client || self.reader.is_none() {
            return;
        }
        let now_ms = self.reader_origin.elapsed().as_millis() as u64;
        let announce_due = self.reader_deadline.is_some_and(|t| Instant::now() >= t);
        let fp = self.reader_fp();
        let pace = self.reader_pace.consider(fp, now_ms);
        let build = pace.publish || announce_due;
        if build && !pace.publish {
            self.reader_pace.note_published(fp, now_ms);
        }
        if build {
            let Some(mut adapter) = self.reader.take() else {
                return;
            };
            adapter.update_if_active(|| self.reader_update(now_ms));
            self.reader = Some(adapter);
            self.reader_tree_at = None;
        } else {
            self.reader_tree_at = pace
                .wake_ms
                .map(|ms| self.reader_origin + std::time::Duration::from_millis(ms));
        }
    }

    /// Cursor, selection, focus, tabs, palette, and card. Not the cells.
    pub(crate) fn reader_fp(&self) -> u64 {
        let mut h = screen_reader::stamp_mix(self.reader_gen, self.active as u64);
        h = screen_reader::stamp_mix(h, u64::from(lang::rtl()));
        let (vis, _) = self.visible_tabs();
        for i in vis {
            h = screen_reader::stamp_str(h, &self.tabs[i].label());
            h = screen_reader::stamp_mix(h, u64::from(i == self.active));
        }
        if let Some(tab) = self.tabs.get(self.active) {
            h = screen_reader::stamp_mix(h, tab.focused as u64);
            for pane in &tab.panes {
                h = screen_reader::stamp_mix(h, screen_reader::pane_stamp(&pane.frame));
            }
        }
        h = match &self.palette {
            None => screen_reader::stamp_mix(h, 0),
            Some(p) => {
                let mut h = screen_reader::stamp_mix(h, 1);
                h = screen_reader::stamp_mix(h, p.sel as u64);
                h = screen_reader::stamp_mix(h, p.chain().count() as u64);
                h = screen_reader::stamp_mix(h, u64::from(p.mode.menu_anchor().is_some()));
                h = screen_reader::stamp_mix(h, u64::from(p.mode.is_shell_menu()));
                h = screen_reader::stamp_mix(h, palette_tab(p.mode).map_or(0, |i| i as u64 + 1));
                h = screen_reader::stamp_str(h, &p.query);
                screen_reader::stamp_mix(h, p.extras.len() as u64)
            }
        };
        h = match self.pending_close {
            None => screen_reader::stamp_mix(h, 0),
            Some(CloseTarget::Pane(ti, pi)) => {
                let h = screen_reader::stamp_mix(h, 1);
                let h = screen_reader::stamp_mix(h, ti as u64);
                screen_reader::stamp_mix(h, pi as u64)
            }
            Some(CloseTarget::Tab(ti)) => {
                let h = screen_reader::stamp_mix(h, 2);
                screen_reader::stamp_mix(h, ti as u64)
            }
            Some(CloseTarget::Window) => screen_reader::stamp_mix(h, 3),
            Some(CloseTarget::Beside { keep, after }) => {
                let h = screen_reader::stamp_mix(h, 4 + u64::from(after));
                screen_reader::stamp_mix(h, keep)
            }
        };
        if let Some(block) = &self.blocked_link {
            h = screen_reader::stamp_str(h, &block.reason);
            h = screen_reader::stamp_str(h, &block.shown);
            h = screen_reader::stamp_mix(h, u64::from(block.confirm.is_some()));
        } else {
            h = screen_reader::stamp_mix(h, 0);
        }
        if let Some(paste) = &self.pending_paste {
            h = screen_reader::stamp_mix(h, paste.lines as u64);
            h = screen_reader::stamp_mix(h, paste.chars as u64);
            h = screen_reader::stamp_str(h, &paste.reason);
        }
        if let Some(card) = self.asks.card().filter(|_| self.ask_visible()) {
            h = screen_reader::stamp_str(h, &card.title());
            h = screen_reader::stamp_str(h, &card.text().0);
        }
        if let Some(side) = self.reader_side() {
            h = screen_reader::stamp_str(h, &side.name);
            h = screen_reader::stamp_mix(h, side.count as u64);
            h = screen_reader::stamp_mix(h, side.selected.map_or(0, |at| at as u64 + 1));
            for (index, name, depth, open) in &side.rows {
                h = screen_reader::stamp_mix(h, *index as u64);
                h = screen_reader::stamp_str(h, name);
                h = screen_reader::stamp_mix(h, *depth as u64);
                h = screen_reader::stamp_mix(h, open.map_or(2, u64::from));
            }
        }
        if let Some(card) = self.reader_card() {
            h = screen_reader::stamp_str(h, &card.name);
            h = screen_reader::stamp_str(h, &card.body);
        }
        h
    }

    pub(crate) fn bump_reader(&mut self) {
        self.reader_gen = self.reader_gen.wrapping_add(1);
    }

    pub(crate) fn reader_update(&mut self, now_ms: u64) -> accesskit::TreeUpdate {
        let view = self.reader_view(now_ms);
        self.reader_deadline = self
            .reader_gate
            .flush_at_ms()
            .map(|ms| self.reader_origin + std::time::Duration::from_millis(ms));
        screen_reader::build_tree(&view)
    }

    pub(crate) fn reader_view(&mut self, now_ms: u64) -> screen_reader::View {
        let (vis, _) = self.visible_tabs();
        let tabs: Vec<screen_reader::TabItem> = vis
            .iter()
            .map(|&i| screen_reader::TabItem {
                index: i,
                name: self.tabs[i].label(),
                selected: i == self.active,
            })
            .collect();
        let active = self.active;
        let focused = self.tabs.get(active).map(|t| t.focused).unwrap_or(0);
        let mut bodies = Vec::new();
        let mut focused_lines = Vec::new();
        let mut focused_id = None;
        let mut finished = None;
        let mut running = String::new();
        // Magnifier: the focused caret's box. The renderer records it in
        // physical pixels (ime_spot); accesskit bounds are logical window
        // pixels, so divide by the window scale factor.
        let caret_bounds = self
            .renderer
            .as_ref()
            .and_then(|r| r.ime_spot)
            .map(|(x, y, w, h)| {
                let s = self
                    .window
                    .as_ref()
                    .map(|w| w.scale_factor() as f32)
                    .filter(|s| *s > 0.0)
                    .unwrap_or(1.0);
                (
                    (x as f32 / s).round() as i32,
                    (y as f32 / s).round() as i32,
                    (w as f32 / s).round() as i32,
                    (h as f32 / s).round() as i32,
                )
            });
        if let Some(tab) = self.tabs.get(active) {
            let count = tab.panes.len();
            for (pi, pane) in tab.panes.iter().enumerate() {
                let claude = self.claude_from_facts(
                    &pane.frame.bidi,
                    !pane.frame.running_cmd.is_empty(),
                    pane.frame.claude,
                    pane.frame.bidi_reorder,
                    pane.frame.tracked_alt,
                    pane.frame.alt_screen,
                );
                // The photograph was taken at the top of this redraw; BiDi
                // restoration and node building read it without locks.
                // A reader must not stall the PTY.
                let raw = screen_reader::copy_pane(&pane.frame);
                let text = screen_reader::pane_text(raw, claude);
                if pi == focused {
                    focused_id = Some(pane.id);
                    focused_lines = text.lines.iter().map(|line| line.text.clone()).collect();
                    running = pane.frame.running_cmd.clone();
                    finished = pane.frame.last_finished;
                }
                bodies.push(screen_reader::PaneItem {
                    index: pi,
                    name: screen_reader::pane_name(pi, count),
                    text,
                    caret_bounds: if pi == focused { caret_bounds } else { None },
                });
            }
        }
        if focused_id != self.reader_pane {
            self.reader_gate.reset();
            self.reader_pane = focused_id;
            self.reader_mark = None;
            self.reader_mark_ready = false;
            self.reader_cmd.clear();
            self.reader_bodies.clear();
        }
        if !running.is_empty() {
            self.reader_cmd = running;
        }
        if let Some((number, exit)) = finished {
            if self.reader_mark != Some(number) {
                let announce = self.reader_mark_ready;
                self.reader_mark = Some(number);
                if announce {
                    self.reader_gate
                        .command_finished(exit, &self.reader_cmd, now_ms);
                }
            }
        }
        self.reader_mark_ready = true;
        let update = self.reader_gate.push(&focused_lines, now_ms);
        // A selection is the user's, not the flood's: show it immediately.
        let selecting = bodies.iter().any(|pane| pane.text.selection.is_some());
        let panes =
            if selecting || update.refresh_document || self.reader_bodies.len() != bodies.len() {
                self.reader_bodies = bodies;
                self.reader_bodies.clone()
            } else {
                self.reader_bodies.clone()
            };
        if let Some(live) = update.live.clone() {
            let on_screen = self
                .reader_live
                .as_deref()
                .unwrap_or(screen_reader::live_name());
            self.reader_live = Some(screen_reader::live_label(on_screen, live));
        }
        let palette = self.palette.as_ref().map(|p| {
            let menu = p.mode.menu_anchor().is_some();
            let rows = self.palette_rows(&p.query);
            screen_reader::PaletteItem {
                name: match (menu, palette_head(p.mode)) {
                    (true, _) => screen_reader::menu_name().to_string(),
                    (_, PaletteHead::Title(title)) => title.to_string(),
                    (_, PaletteHead::Tabs(_)) => {
                        let tab = palette_tab_label(p.mode);
                        format!("{}, {tab}", screen_reader::palette_name())
                    }
                },
                query: p.query.clone(),
                selected: chosen_row(&rows, p.sel),
                rows: rows.into_iter().map(|(_, label)| label).collect(),
                menu,
            }
        });
        let dialog = self.reader_dialog();
        let side = self.reader_side();
        screen_reader::View {
            tabs,
            active_tab: active,
            panes,
            focused_pane: focused,
            live: self
                .reader_live
                .clone()
                .unwrap_or_else(|| screen_reader::live_name().to_string()),
            side,
            palette,
            dialog,
        }
    }

    pub(crate) fn reader_dialog(&self) -> Option<screen_reader::DialogItem> {
        if let Some(target) = self.pending_close {
            let name = self.close_message(target);
            return Some(screen_reader::DialogItem {
                body: name.clone(),
                name,
            });
        }
        if let Some(card) = self.asks.card().filter(|_| self.ask_visible()) {
            let (line, below) = card.text();
            let mut body = vec![line];
            if matches!(card.kind, askpass::Kind::NewHost(_)) {
                body.extend(below);
            }
            body.push(
                tr(
                    "Enter تأكيد   ·   Esc إلغاء",
                    "Enter confirm   ·   Esc cancel",
                )
                .into(),
            );
            return Some(screen_reader::DialogItem {
                name: card.title(),
                body: body.join("\n"),
            });
        }
        if let Some(block) = &self.blocked_link {
            if block.is_app_error {
                return Some(screen_reader::DialogItem {
                    name: block.reason.clone(),
                    body: block.shown.clone(),
                });
            }
            let name = format!(
                "{} — {}",
                link::card_title_prefix(block.confirm.is_some()),
                block.reason
            );
            let (ar, en) = link::card_key_lines(block.confirm.is_some());
            return Some(screen_reader::DialogItem {
                name,
                body: format!("{}\n{ar}\n{en}", block.shown)
                    .trim_end()
                    .to_string(),
            });
        }
        let Some(paste) = self.pending_paste.as_ref() else {
            return self.reader_card();
        };
        let preview = card_preview(paste.kind, &paste.text);
        let shown = preview.first().map(String::as_str).unwrap_or("");
        Some(screen_reader::DialogItem {
            name: (paste.kind.heading())
                .unwrap_or_else(screen_reader::paste_dialog_name)
                .to_string(),
            body: format!("{}\n{shown}", paste.reason),
        })
    }

    /// The settings, the shortcuts editor and the cockpit, as what the
    /// keyboard is on in them. It is the dialog's name, which is what a
    /// reader says again when it changes.
    pub(crate) fn reader_card(&self) -> Option<screen_reader::DialogItem> {
        let card = |on: String, card: &str| {
            let on = on.trim().trim_end_matches(':').to_string();
            let name = if on.is_empty() { card.to_string() } else { on };
            Some(screen_reader::DialogItem {
                name,
                body: card.to_string(),
            })
        };
        if let Some(st) = &self.shortcuts {
            let title = tr("الاختصارات", "Shortcuts");
            if let Some(flash) = &st.flash {
                return card(flash.clone(), title);
            }
            if st.capturing {
                let ask = tr("اضغط الاختصار الجديد…", "Press the new shortcut…");
                return card(ask.to_string(), title);
            }
            let row = self.keymap.get(st.sel);
            let row = row.map(|(a, c)| format!("{}: {}", a.label(), c.display()));
            return card(row.unwrap_or_default(), title);
        }
        if self.settings.is_some() {
            let title = keybinds::Action::Settings.label();
            if let Some((kind, query, sel, _)) = &self.settings_menu {
                let item = self.settings_menu_items(*kind, query).into_iter().nth(*sel);
                return card(item.unwrap_or_default(), title);
            }
            if self.settings_focus.is_none() && !self.settings_query.is_empty() {
                return card(self.settings_query.clone(), title);
            }
            let page = self.renderer.as_ref().map_or(0, |r| r.settings_page);
            let spot = self.settings_focus.unwrap_or(Spot::Page(page));
            let on = render::settings::spoken(spot, |row| self.setting_value(row));
            return card(on, title);
        }
        if self.diff.is_some() {
            return self.reader_diff();
        }
        if self.cockpit {
            let entry = self.cockpit_entries().into_iter().nth(self.cockpit_sel)?;
            let on = format!("{}: {}", entry.title, entry.status);
            return card(on, keybinds::Action::Cockpit.label());
        }
        self.reader_compose()
    }
}
