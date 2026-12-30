//! Lua: the approval cards, chords and events, and what a script sends.

use crate::*;

impl App {
    pub(crate) fn after_confirm_card(&mut self) {
        if self.pending_paste.is_some() {
            return;
        }
        self.show_next_lua_card();
        if self.pending_paste.is_none() {
            self.pump_lua_sends();
        }
    }

    pub(crate) fn show_next_lua_card(&mut self) {
        if self.pending_paste.is_some() {
            return;
        }
        let skipped = self.lua_skipped.clone();
        let Some(index) = self
            .lua_pending
            .iter()
            .position(|p| !skipped.iter().any(|h| h == &p.hash))
        else {
            return;
        };
        let script = self.lua_pending.remove(index);
        self.raise_lua_card(script);
    }

    pub(crate) fn raise_lua_card(&mut self, script: lua_host::PendingScript) {
        let text = script.preview.clone();
        let rows = card_preview(PendingKind::ApproveLua, &text);
        let saw_end = rows.len() <= LUA_CARD_ROWS;
        let mut reason = script.reason();
        if !saw_end {
            reason.push_str(tr(" — مرّر حتى آخر السكربت", " — scroll to the end"));
        }
        let lines = text.lines().count().max(1);
        let chars = text.chars().count();
        self.pending_paste = Some(PendingPaste {
            kind: PendingKind::ApproveLua,
            pane: None,
            text,
            lines,
            chars,
            reason,
            lua: Some(script),
            scroll: 0,
            saw_end,
            editing: false,
        });
    }

    /// Wheel and arrows while the approval card is up. Returns whether the
    /// card consumed the input.
    pub(crate) fn scroll_lua_card(&mut self, delta: i32) -> bool {
        let Some(p) = self.pending_paste.as_mut() else {
            return false;
        };
        if p.kind != PendingKind::ApproveLua {
            return false;
        }
        let rows = card_preview(p.kind, &p.text);
        let (_, scroll, _) = lua_card_window(&rows, p.scroll);
        if rows.len() <= LUA_CARD_ROWS {
            p.saw_end = true;
            p.scroll = scroll;
            return true;
        }
        let max = rows.len() - LUA_CARD_ROWS;
        let next = (scroll as i32 + delta).clamp(0, max as i32) as usize;
        p.scroll = next;
        if next >= max {
            p.saw_end = true;
        }
        true
    }

    pub(crate) fn scroll_lua_card_key(&mut self, key: &winit::keyboard::Key) -> bool {
        let lua = self
            .pending_paste
            .as_ref()
            .is_some_and(|p| p.kind == PendingKind::ApproveLua);
        if !lua {
            return false;
        }
        let delta = match key {
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::ArrowDown) => 1,
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::ArrowUp) => -1,
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::PageDown) => {
                LUA_CARD_ROWS as i32
            }
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::PageUp) => {
                -(LUA_CARD_ROWS as i32)
            }
            _ => return false,
        };
        self.scroll_lua_card(delta);
        true
    }

    pub(crate) fn approve_lua(&mut self, card: PendingPaste) {
        let Some(script) = card.lua.clone() else {
            return;
        };
        if !script.shows_everything() {
            self.approve_not_before = Some(std::time::Instant::now() + LUA_APPROVE_DELAY);
            self.raise_lua_card(script.reveal());
            self.request_redraw();
            return;
        }
        if !approval_ready(self.approve_not_before, std::time::Instant::now()) || !card.saw_end {
            self.pending_paste = Some(card);
            self.request_redraw();
            return;
        }
        self.approve_not_before = None;
        match lua_host::unchanged(&script) {
            Ok(()) => {
                lua_host::grant(&mut self.json_config, &script.hash);
                self.save_config();
                let outcome = lua_host::reload(&self.json_config, &config::bayan_dir());
                self.apply_lua_outcome(outcome);
            }
            Err(err) => {
                eprintln!("bayan: {err}");
                self.report_error(
                    tr("تعذر اعتماد السكربت", "Could not approve the script"),
                    tr(
                        "تغيّر الملف ويحتاج اعتمادًا جديدًا.",
                        "The file changed and needs approval again.",
                    ),
                );
                let outcome = lua_host::reload(&self.json_config, &config::bayan_dir());
                self.apply_lua_outcome(outcome);
            }
        }
    }

    pub(crate) fn apply_lua_outcome(&mut self, outcome: lua_host::Outcome) {
        self.json_config = outcome.persisted;
        self.config = outcome.config;
        self.triggers = trigger::TriggerSet::compile(&self.config.triggers);
        new_lines::set_triggers(!self.triggers.is_empty());
        self.keymap = keybinds::effective_map(&self.config);
        lang::set(self.config.lang());
        self.apply_icon();
        self.lua_plugins = outcome.plugins;
        self.lua_pending = outcome.pending;
        self.lua_errors = outcome.shown;
        self.lua_notice = outcome.notice;
        for ti in 0..self.tabs.len() {
            self.refresh_tab_title(ti);
        }
        self.refresh_shell_profiles();
        self.reapply_image_limits();
        self.apply_always_on_top();
        if self.renderer.is_some() && !self.renderer_building {
            self.rebuild_renderer();
        }
        self.apply_opacity();
        self.report_lua_errors();
    }

    pub(crate) fn report_lua_errors(&mut self) {
        if let Some(notice) = self.lua_notice.take() {
            self.report_error(tr("مسؤول", "Administrator"), &notice);
        }
        if self.lua_errors.is_empty() {
            return;
        }
        let detail = self.lua_errors.join("\n");
        self.lua_errors.clear();
        self.report_error(tr("تعذر تشغيل لوا", "Lua did not run"), &detail);
    }

    pub(crate) fn fire_lua_chord(&mut self, chord: &str) -> bool {
        if !self.lua_plugins.has_binding(chord) {
            return false;
        }
        let sends = self.lua_plugins.fire(chord);
        self.lua_send_queue.extend(sends);
        if self.pending_paste.is_none() {
            self.pump_lua_sends();
        }
        self.request_redraw();
        true
    }

    pub(crate) fn pump_lua_sends(&mut self) {
        if self.pending_paste.is_some() {
            return;
        }
        if let Some(send) = self.lua_send_queue.pop_front() {
            let pane = self.focused_pane_id();
            self.pending_paste = Some(plugin_pending(&send.plugin, &send.text, pane));
        }
    }

    pub(crate) fn emit_lua_event(&mut self, event: &str, fields: &[(&str, &str)]) {
        let sends = self.lua_plugins.emit(event, fields);
        if sends.is_empty() {
            return;
        }
        self.lua_send_queue.extend(sends);
        if self.pending_paste.is_none() {
            self.pump_lua_sends();
        }
    }

    /// A drop or a plugin command into the FOCUSED pane only. A drop keeps
    /// the pane's own bracketed-paste mode; a plugin command is typed
    /// unbracketed so its CR runs it.
    pub(crate) fn send_focused(&mut self, kind: PendingKind, txt: &str) {
        let bracketed =
            kind == PendingKind::Drop && self.term_mode().contains(TermMode::BRACKETED_PASTE);
        let body = term::normalize_paste(txt, bracketed);
        self.last_input = Instant::now();
        if let Some(s) = self.session_mut() {
            s.write(body.as_bytes());
        }
        self.note_submit(body.as_bytes());
    }
}
