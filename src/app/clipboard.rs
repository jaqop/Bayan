//! Copy, paste, pasted pictures, and a program that asks for the clipboard.

use crate::*;

impl App {
    /// This window's clipboard history, newest first. Selecting an entry
    /// raises the same confirm card a snippet does — never a direct write.
    pub(crate) fn open_paste_history_menu(&mut self) {
        if self.paste_history.is_empty() {
            let title = tr("لا سجل لصق بعد", "No paste history yet");
            self.report_error(
                title,
                tr(
                    "الصق نصًا أولًا ليُحفظ هنا",
                    "Paste some text first and it is remembered here",
                ),
            );
            return;
        }
        let rows = self
            .paste_history
            .iter()
            .map(|text| {
                (
                    PaletteRow::PasteHistoryEntry(text.clone()),
                    term::paste_preview(text, 48),
                )
            })
            .collect();
        self.open_palette_rows(PaletteMode::PasteHistory, String::new(), rows);
    }

    pub(crate) fn open_paste_transform_menu(&mut self) {
        let rows = paste::Transform::ALL
            .into_iter()
            .map(|t| (PaletteRow::PasteTransform(t), t.label().to_string()))
            .collect();
        self.open_palette_rows(PaletteMode::PasteTransform, String::new(), rows);
    }

    /// Apply a transform to the clipboard. The result always waits on the
    /// confirm card, so the encoded or quoted text is visible before Enter
    /// sends it; a failure is an error card, never a partial write.
    pub(crate) fn apply_paste_transform(&mut self, transform: paste::Transform) {
        let text = self.clipboard().and_then(|c| c.get_text().ok());
        match transformed_clipboard(transform, text) {
            Ok(result) => self.insert_pending(result, transform.label().to_string()),
            Err(message) => {
                self.blocked_link = Some(BlockedLink::error(
                    tr("تعذّر تحويل اللصق", "Paste transform failed"),
                    message,
                ));
            }
        }
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.focused_pane().is_some_and(|pane| {
            let sel = pane.session.selection();
            match pane.visual_selection(sel.as_ref()) {
                Some(visual) => !visual.points.is_empty(),
                None => sel.as_ref().is_some_and(|sel| !sel.is_empty()),
            }
        })
    }

    /// Copy the current selection to the system clipboard; optionally clear it.
    ///
    /// `copy.clean` decides whether the TUI margin, trailing spaces and soft
    /// wraps come off. Copy-mode yanks come through here too, so the same
    /// setting covers `y`.
    pub(crate) fn copy_selection(&mut self, clear: bool) -> bool {
        self.copy_clipboard(clear, false)
    }

    /// Copy the selection cleaned, whatever `copy.clean` says.
    pub(crate) fn copy_selection_clean(&mut self) -> bool {
        self.copy_clipboard(false, true)
    }

    pub(crate) fn copy_clipboard(&mut self, clear: bool, force_clean: bool) -> bool {
        let Some(pane) = self.focused_pane() else {
            return false;
        };
        let claude = self.claude_active();
        let clean = force_clean || self.config.clean_copy().enabled(claude);
        let text = pane
            .session
            .copy_text(pane.visual_selection.as_ref(), clean, claude, clear);
        if clear {
            if let Some(pane) = self.focused_pane_mut() {
                pane.visual_selection = None;
            }
        }
        // `copy.trim_trailing` is independent of `copy.clean`: it strips the
        // trailing blanks of every line on the final clipboard text.
        let text = text.map(|t| {
            if self.config.copy_trim_trailing_on() {
                copyclean::trim_trailing_whitespace(&t)
            } else {
                t
            }
        });
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            self.set_clipboard(text);
            true
        } else {
            false
        }
    }

    /// The system clipboard, opened on first use. A failed open is retried
    /// next time rather than remembered.
    pub(crate) fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    /// Which text or picture is on the clipboard, for [`mouse::RightPaste`].
    pub(crate) fn clipboard_key(&mut self) -> Option<u64> {
        match self.clipboard()?.get_text() {
            Ok(text) => Some(mouse::text_key(&text)),
            Err(_) => Some(pasted::clipboard_key()),
        }
    }

    pub(crate) fn clipboard_has_text(&mut self) -> bool {
        self.clipboard()
            .and_then(|c| c.get_text().ok())
            .is_some_and(|t| !t.is_empty())
    }

    /// Would a paste do something: text, or a picture this pane can be given?
    pub(crate) fn clipboard_has_paste(&mut self) -> bool {
        self.clipboard_has_text() || self.takes_picture()
    }

    /// Is there a picture to paste, and is the focused pane one that can open
    /// a file of this PC? A server cannot. An elevated window writes nothing
    /// into `~/.bayan`.
    pub(crate) fn takes_picture(&self) -> bool {
        let Some(session) = self.session() else {
            return false;
        };
        elevate::may_write_bayan(self.elevated) && !session.is_remote() && pasted::on_clipboard()
    }

    /// Save the clipboard's picture on a thread of its own; the answer types
    /// its path into the pane it was pasted in.
    pub(crate) fn paste_picture(&mut self) {
        // One at a time: a held key would save the same picture again and
        // again, and each save keeps the clipboard from the next.
        if self.saving_picture || !self.takes_picture() {
            return;
        }
        let Some(pane) = self.focused_pane_id() else {
            return;
        };
        let proxy = self.proxy.clone();
        let work = move || {
            let saved = pasted::save(&pasted::folder());
            let _ = proxy.send_event(UserEvent::Picture(pane, saved));
        };
        let named = std::thread::Builder::new().name("bayan-picture".into());
        self.saving_picture = named.spawn(work).is_ok();
    }

    pub(crate) fn picture_saved(&mut self, pane: u64, saved: Result<std::path::PathBuf, String>) {
        self.saving_picture = false;
        let path = match saved {
            Ok(path) => path,
            Err(error) => {
                let failed = tr("تعذر لصق الصورة", "Could not paste the picture");
                self.report_error(failed, &error);
                return;
            }
        };
        self.finish_spell_fix(); // its keys go before the path, not into it
        let Some((ti, pi)) = self.find_pane(pane) else {
            return;
        };
        let session = &mut self.tabs[ti].panes[pi].session;
        let mode = session.mode_flags();
        let full_screen = mode.contains(TermMode::ALT_SCREEN);
        let (shell, running) = pasted::reader(
            session.shell().to_string(),
            session.cmd_runs(),
            session.closing_ends(),
        );
        let Some(text) = pasted::argument(&path, &shell, &running, full_screen) else {
            return;
        };
        let body = term::normalize_paste(&text, mode.contains(TermMode::BRACKETED_PASTE));
        session.write(body.as_bytes());
        self.last_input = Instant::now();
        self.request_redraw();
    }

    pub(crate) fn set_clipboard(&mut self, s: String) {
        if let Some(c) = self.clipboard() {
            let _ = c.set_text(s);
        }
    }

    pub(crate) fn paste(&mut self) {
        let txt = self.clipboard().and_then(|c| c.get_text().ok());
        let Some(txt) = txt.filter(|t| !t.is_empty()) else {
            self.paste_picture();
            return;
        };
        self.paste_history.remember(&txt);
        // EasyTer's paste guard: confirm before a multi-line/huge paste.
        // `None` means the text is safe to type.
        self.arm_pending_paste(txt, None);
    }

    /// Hold `txt` for the confirm card. `fallback` is the reason when the
    /// guard itself is quiet — a quoted drop onto vim, or onto a shell that
    /// is not at its prompt. The card draws whenever this is set, including
    /// when the text has no control characters.
    pub(crate) fn arm_pending_paste(&mut self, txt: String, fallback: Option<term::PasteRisk>) {
        self.arm_pending(PendingKind::Paste, txt, fallback);
    }

    /// `arm_pending_paste` for a dropped path (R-01): if it needs a card, the
    /// card sends to the focused pane only; if not, it is typed there now.
    pub(crate) fn arm_pending_drop(&mut self, txt: String, fallback: Option<term::PasteRisk>) {
        self.arm_pending(PendingKind::Drop, txt, fallback);
    }

    pub(crate) fn arm_pending(
        &mut self,
        kind: PendingKind,
        txt: String,
        fallback: Option<term::PasteRisk>,
    ) {
        let (lines, chars, mut reason) = if let Some(g) =
            term::needs_paste_guard_with_limit(&txt, self.config.paste_warn_chars())
        {
            (g.lines, g.chars, g.risk.label().to_string())
        } else if let Some(risk) = fallback {
            (1, txt.chars().count(), risk.label().to_string())
        } else {
            match kind {
                PendingKind::Paste => self.send_paste(&txt),
                PendingKind::Drop | PendingKind::Command => self.send_focused(kind, &txt),
                PendingKind::ApproveLua
                | PendingKind::ReadClipboard
                | PendingKind::Agent
                | PendingKind::Reconnect => {}
            }
            return;
        };
        // R-01: say so when Enter will type this into more than one pane
        if kind == PendingKind::Paste {
            if let Some(note) = broadcast_note(self.broadcast_targets().len()) {
                reason.push_str(&note);
            }
        }
        self.pending_paste = Some(PendingPaste {
            kind,
            pane: self.focused_pane_id(),
            text: txt,
            lines,
            chars,
            reason,
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        });
        self.request_redraw();
    }

    /// Enter on the confirm card (R-02): send it where its kind says, but
    /// only if the pane it was raised for is still the focused one.
    pub(crate) fn confirm_pending(&mut self) {
        let Some(p) = self.pending_paste.take() else {
            return;
        };
        let consent = matches!(p.kind, PendingKind::ReadClipboard | PendingKind::Agent);
        if consent && !approval_ready(self.approve_not_before, Instant::now()) {
            self.pending_paste = Some(p);
            return;
        }
        if consent {
            self.approve_not_before = None;
        }
        if p.kind == PendingKind::ApproveLua {
            self.approve_lua(p);
            self.after_confirm_card();
            self.request_redraw();
            return;
        }
        if p.kind == PendingKind::Agent {
            self.answer_agent(true); // for its own tabs, whichever pane has the keys
        } else if !card_still_targets(p.pane, self.focused_pane_id()) {
            self.request_redraw();
            return;
        }
        match p.kind {
            PendingKind::Paste => self.send_paste(&p.text),
            PendingKind::Drop | PendingKind::Command => self.send_focused(p.kind, &p.text),
            PendingKind::ApproveLua | PendingKind::Agent => {}
            PendingKind::ReadClipboard => self.approve_clipboard_read(p.pane),
            PendingKind::Reconnect => self.confirm_ssh_reconnect(&p),
        }
        self.after_confirm_card();
        self.request_redraw();
    }

    /// Esc on the confirm card. A Lua file that was refused stays unapproved
    /// for this session; the next waiting file is raised. Esc on a reconnect
    /// card closes the dead pane the card was keeping open.
    pub(crate) fn dismiss_paste_card(&mut self, el: &ActiveEventLoop) {
        if let Some(hash) = self
            .pending_paste
            .as_ref()
            .and_then(|p| p.lua.as_ref())
            .map(|s| s.hash.clone())
        {
            self.lua_skipped.push(hash);
        }
        let dead = self
            .pending_paste
            .as_ref()
            .filter(|p| p.kind == PendingKind::Reconnect)
            .and_then(|p| p.pane);
        let card = self.pending_paste.take();
        if card.is_some_and(|p| p.kind == PendingKind::Agent) {
            self.answer_agent(false);
        }
        self.approve_not_before = None;
        if let Some(id) = dead {
            if let Some((ti, pi)) = self.find_pane(id) {
                self.remove_pane(ti, pi, el);
            }
        }
        self.after_confirm_card();
        self.request_redraw();
    }

    pub(crate) fn request_clipboard_read(
        &mut self,
        id: u64,
        kind: alacritty_terminal::term::ClipboardType,
    ) {
        if kind != alacritty_terminal::term::ClipboardType::Clipboard
            || !self.clipboard_read_allowed(id)
            || self.overlay_blocks_mouse()
            || self.search.is_some()
            || self.compose.open
            || self.term_mode().contains(TermMode::VI)
        {
            return;
        }
        let label = self
            .tabs
            .get(self.active)
            .map(|t| t.label())
            .unwrap_or_default();
        self.approve_not_before = Some(Instant::now() + LUA_APPROVE_DELAY);
        self.pending_paste = Some(PendingPaste {
            kind: PendingKind::ReadClipboard,
            pane: Some(id),
            text: format!("{}: {}", tr("الجلسة", "Session"), label),
            lines: 1,
            chars: 0,
            reason: tr(
                "سيتم إرسال نص الحافظة إلى هذه اللوحة مرة واحدة؛ قد يصل إلى جهاز بعيد.",
                "Send clipboard text to this pane once; it may reach a remote host.",
            )
            .into(),
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        });
        self.request_redraw();
    }

    pub(crate) fn clipboard_read_allowed(&self, id: u64) -> bool {
        term::allow_osc52_read(
            self.config.osc52_read_enabled(),
            self.window.as_ref().is_some_and(|w| w.has_focus()),
            self.osc52_pane_is_focused(id),
        )
    }

    pub(crate) fn approve_clipboard_read(&mut self, pane: Option<u64>) {
        let Some(id) = pane.filter(|&id| self.clipboard_read_allowed(id)) else {
            return;
        };
        // Read only here, after approval, and recheck the target. Never cache
        // clipboard contents on a PTY request or send to broadcast panes.
        let Some(text) = self.clipboard().and_then(|c| c.get_text().ok()) else {
            return;
        };
        let Some(reply) = term::approved_clipboard_reply(&text) else {
            self.report_error(
                tr("الحافظة كبيرة جدًا", "Clipboard too large"),
                tr(
                    "الحد الأقصى 64 كيبيبايت؛ لم يُرسل شيء.",
                    "Limit is 64 KiB; nothing was sent.",
                ),
            );
            return;
        };
        if self.focused_pane_id() == Some(id) {
            if let Some(session) = self.session_mut() {
                session.write(reply.as_bytes());
            }
        }
    }

    pub(crate) fn send_paste(&mut self, txt: &str) {
        self.finish_spell_fix();
        self.send_held_tab();
        let bracketed = self.term_mode().contains(TermMode::BRACKETED_PASTE);
        let body = term::normalize_paste(txt, bracketed);
        self.last_input = Instant::now(); // pasting is typing, blink-wise
                                          // broadcast: each other pane gets the paste wrapped for its own
                                          // bracketed-paste mode
        for pi in self.broadcast_targets() {
            let session = &mut self.tabs[self.active].panes[pi].session;
            let bracketed = session.mode_flags().contains(TermMode::BRACKETED_PASTE);
            session.write(term::normalize_paste(txt, bracketed).as_bytes());
        }
        // after the broadcast walk: a submitting Enter stays focused-only
        self.note_submit(body.as_bytes());
        if let Some(s) = self.session_mut() {
            s.write(body.as_bytes());
        }
    }
}
