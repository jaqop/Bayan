//! The compose box: its keys, its clicks, and sending what it holds.

use crate::compose::{self, Hit, To};
use crate::*;
use winit::window::CursorIcon;

/// Two presses this close on one letter select its word.
const DOUBLE: std::time::Duration = std::time::Duration::from_millis(400);

/// What a key does in the box.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Press {
    Type(String),
    Step(To, bool),
    /// A row up or down.
    Row(i32, bool),
    Edge(bool, bool),
    Erase(To),
    Cut,
    Copy,
    Paste,
    All,
    Undo(bool),
    /// To the other choice of where it goes.
    Target,
    Send,
    Hide,
    Nothing,
}

/// `letter` is the key's own letter whatever the layout is, so Ctrl+Z is
/// Ctrl+Z on an Arabic keyboard. `rtl` is the direction of the caret's line:
/// the left arrow goes on in Arabic and back in English.
fn press(
    key: &Key,
    text: Option<&str>,
    letter: Option<char>,
    (ctrl, shift, alt): (bool, bool, bool),
    rtl: bool,
) -> Press {
    use NamedKey as N;
    // AltGr is both, and what it types is text
    let chord = ctrl != alt;
    if !chord {
        let typed = text.filter(|t| !t.is_empty() && !t.contains(char::is_control));
        if let Some(text) = typed {
            return Press::Type(text.to_string());
        }
    }
    let side = |on: bool| match (on, ctrl) {
        (true, false) => To::On,
        (false, false) => To::Back,
        (true, true) => To::WordOn,
        (false, true) => To::WordBack,
    };
    match key {
        Key::Named(key) if !alt => match key {
            N::Escape => Press::Hide,
            N::Enter if ctrl => Press::Send,
            N::Enter => Press::Type("\n".into()),
            N::Tab if !ctrl => Press::Target,
            N::ArrowLeft => Press::Step(side(rtl), shift),
            N::ArrowRight => Press::Step(side(!rtl), shift),
            N::ArrowUp => Press::Row(-1, shift),
            N::ArrowDown => Press::Row(1, shift),
            N::PageUp => Press::Row(-8, shift),
            N::PageDown => Press::Row(8, shift),
            N::Home if ctrl => Press::Step(To::Start, shift),
            N::End if ctrl => Press::Step(To::End, shift),
            N::Home => Press::Edge(false, shift),
            N::End => Press::Edge(true, shift),
            N::Backspace => Press::Erase(side(false)),
            N::Delete => Press::Erase(side(true)),
            _ => Press::Nothing,
        },
        _ if ctrl && !alt => match letter {
            Some('a') => Press::All,
            Some('c') => Press::Copy,
            Some('x') => Press::Cut,
            Some('v') => Press::Paste,
            Some('z') => Press::Undo(shift),
            Some('y') => Press::Undo(true),
            _ => Press::Nothing,
        },
        _ => Press::Nothing,
    }
}

/// The panes a text goes to: never one that waits for a password, when it
/// goes to all of them, nor one whose program has ended.
fn targets(all: bool, focused: usize, panes: &[(bool, bool)]) -> Vec<usize> {
    if !all {
        return vec![focused];
    }
    let open = panes.iter().enumerate();
    open.filter(|(_, (password, ended))| !password && !ended)
        .map(|(i, _)| i)
        .collect()
}

impl App {
    /// Open the box with what was left in it, or put it away.
    pub(crate) fn toggle_compose(&mut self) {
        self.compose.open = !self.compose.open;
        self.compose.hover = None;
        self.compose.dragging = false;
        self.compose.follow = true;
        if self.compose.open {
            self.leave_side();
            self.search = None;
            if self.term_mode().contains(TermMode::VI) {
                self.exit_copy_mode();
            }
            // typing already goes to every pane of this tab: so does this
            self.compose.all = self.tabs.get(self.active).is_some_and(|t| t.broadcast);
        }
        self.request_redraw();
    }

    /// Shape the text and place the box, before it is drawn.
    pub(crate) fn lay_compose(&mut self) {
        if !self.compose.open {
            return;
        }
        self.compose.panes = self.tabs.get(self.active).map_or(1, |t| t.panes.len());
        if self.compose.panes < 2 {
            self.compose.all = false;
        }
        let size = self.window.as_ref().map(|w| w.inner_size());
        if let (Some(r), Some(size)) = (self.renderer.as_mut(), size) {
            r.lay_compose(size.width as usize, size.height as usize, &mut self.compose);
        }
    }

    pub(crate) fn compose_type(&mut self, text: &str) {
        self.compose.draft.insert(text);
        self.compose_moved();
    }

    fn compose_moved(&mut self) {
        self.compose.follow = true;
        self.compose.aim = None;
        self.bump_reader();
        self.request_redraw();
    }

    pub(crate) fn compose_input(&mut self, event: &KeyEvent) {
        let m = self.modifiers;
        let mods = (m.control_key(), m.shift_key(), m.alt_key());
        let rtl = self.compose.draft.rtl_line();
        let text = event.text.as_deref();
        let press = press(&event.logical_key, text, key_letter(event), mods, rtl);
        let draft = &mut self.compose.draft;
        match press {
            Press::Type(text) => draft.insert(&text),
            Press::Step(to, select) => draft.step(to, select),
            Press::Row(by, select) => return self.compose_row(by, select),
            Press::Edge(end, select) => {
                let (line, at) = draft.line_of(draft.caret());
                let start = draft.caret() - at;
                let to = match end {
                    false => start,
                    true => {
                        let text = draft.text().split('\n').nth(line);
                        start + text.map_or(0, str::len)
                    }
                };
                draft.place(to, select);
            }
            Press::Erase(to) => draft.erase(to),
            Press::All => draft.select_all(),
            Press::Undo(again) => draft.undo(again),
            Press::Copy | Press::Cut => {
                let text = draft.selected().to_string();
                if text.is_empty() {
                    return;
                }
                if press == Press::Cut {
                    draft.erase(To::Back);
                }
                self.set_clipboard(text);
            }
            Press::Paste => {
                if let Some(text) = self.clipboard().and_then(|c| c.get_text().ok()) {
                    self.compose.draft.insert(&text);
                }
            }
            Press::Target => {
                let several = self.compose.panes > 1;
                self.compose.all = several && !self.compose.all;
            }
            Press::Send => return self.send_composed(),
            Press::Hide => return self.toggle_compose(),
            Press::Nothing => return,
        }
        self.compose_moved();
    }

    fn compose_row(&mut self, by: i32, select: bool) {
        let Some(r) = self.renderer.as_ref() else {
            return;
        };
        let rows = r.compose_rows();
        let (row, x) = r.compose_caret(&self.compose);
        let aim = self.compose.aim.unwrap_or(x);
        let to = row as i32 + by;
        let last = rows.len().saturating_sub(1) as i32;
        let draft = &mut self.compose.draft;
        if to < 0 && row == 0 {
            draft.step(To::Start, select);
        } else if to > last && row as i32 == last {
            draft.step(To::End, select);
        } else {
            let (line, at) = compose::place_at(rows, to.clamp(0, last) as usize, aim);
            draft.place(draft.line_start(line) + at, select);
        }
        self.compose_moved();
        self.compose.aim = Some(aim);
    }

    /// Everything in the box, in one piece and with Enter after it. A program
    /// that takes pasted text as a whole (Claude Code) gets it as a paste, so
    /// its lines are one message; a shell runs them one after another.
    pub(crate) fn send_composed(&mut self) {
        let text = self.compose.draft.text().trim_end_matches('\n').to_string();
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        let state: Vec<_> = (tab.panes.iter())
            .map(|p| (p.pass_lock, p.ended.is_some()))
            .collect();
        let focused = tab.focused;
        let to = targets(self.compose.all, focused, &state);
        if state.get(focused).is_none_or(|s| s.1) && !self.compose.all {
            return; // it stays in the box
        }
        self.finish_spell_fix();
        self.send_held_tab();
        self.drop_suggestion();
        self.last_input = Instant::now();
        self.paste_history.remember(&text);
        for i in &to {
            let id = self.tabs[self.active].panes[*i].id;
            self.drop_smooth(id);
            let session = &mut self.tabs[self.active].panes[*i].session;
            let whole = session.mode_flags().contains(TermMode::BRACKETED_PASTE);
            let mut body = term::normalize_paste(&text, whole);
            body.push('\r');
            session.snap_to_bottom();
            session.write(body.as_bytes());
        }
        if to.contains(&focused) {
            self.note_submit(b"\r");
        }
        self.invalidate_focused_links();
        self.compose.draft = compose::Draft::default();
        self.compose.top = 0;
        self.toggle_compose();
    }

    /// The box has the pointer where it is, and the terminal everywhere else:
    /// a click on another pane sends the text there.
    pub(crate) fn compose_pointer(&mut self, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let hit = self.compose.geo.hit(position.x, position.y);
                let was = std::mem::replace(&mut self.compose.hover, hit);
                if was != hit {
                    self.request_redraw();
                }
                if self.compose.dragging {
                    self.cursor_pos = *position;
                    self.compose_point(true);
                    return true;
                }
                // a selection that began in a pane goes on over the box
                if hit.is_none() || self.mouse.selecting || self.mouse.grabbed_pane().is_some() {
                    return false;
                }
                self.cursor_pos = *position;
                self.clear_link_hover();
                if let Some(r) = self.renderer.as_mut() {
                    r.tip = None;
                }
                if let Some(w) = &self.window {
                    w.set_cursor(match hit {
                        Some(Hit::Text) => CursorIcon::Text,
                        Some(Hit::Card) => CursorIcon::Default,
                        _ => CursorIcon::Pointer,
                    });
                }
                true
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let left = *button == MouseButton::Left;
                if *state == ElementState::Released {
                    return left && std::mem::take(&mut self.compose.dragging);
                }
                let Some(hit) = self.compose.geo.hit(self.cursor_pos.x, self.cursor_pos.y) else {
                    return false;
                };
                if left {
                    self.abandon_mouse();
                    self.swallow_guard_release = hit != Hit::Text;
                    match hit {
                        Hit::Close => self.toggle_compose(),
                        Hit::All(all) => self.compose.all = all,
                        Hit::Send => self.send_composed(),
                        Hit::Text => self.compose_pressed(),
                        Hit::Card => {}
                    }
                    self.request_redraw();
                }
                true
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let over = self.compose.geo.hit(self.cursor_pos.x, self.cursor_pos.y);
                if over.is_none() {
                    return false;
                }
                let row = self.compose.geo.row.max(1) as f32;
                let step = input::wheel_lines(*delta, row, 1.0);
                let (n, rest) = input::take_whole_lines(self.wheel_accum, step);
                self.wheel_accum = rest;
                if n != 0 {
                    let to = self.compose.top as i32 - n;
                    self.compose.top = to.max(0) as usize;
                    self.request_redraw();
                }
                true
            }
            _ => false,
        }
    }

    fn compose_pressed(&mut self) {
        let now = Instant::now();
        let shift = self.modifiers.shift_key();
        self.compose_point(shift);
        let at = self.compose.draft.caret();
        let again = self.compose.pressed.replace((now, at));
        let twice = again.is_some_and(|(t, was)| was == at && now.duration_since(t) < DOUBLE);
        if twice && !shift {
            self.compose.draft.select_word(at);
            self.compose.pressed = None;
        } else {
            self.compose.dragging = true;
        }
    }

    /// The caret to the letter under the pointer.
    fn compose_point(&mut self, select: bool) {
        let Some(r) = self.renderer.as_ref() else {
            return;
        };
        let geo = self.compose.geo;
        let (x, y) = (self.cursor_pos.x, self.cursor_pos.y);
        let down = (y - f64::from(geo.text.1)) / f64::from(geo.row.max(1));
        let rows = r.compose_rows();
        let row = (self.compose.top as f64 + down.floor()).max(0.0) as usize;
        let row = row.min(rows.len().saturating_sub(1));
        let (line, at) = compose::place_at(rows, row, x as f32 - geo.text.0 as f32);
        let draft = &mut self.compose.draft;
        draft.place(draft.line_start(line) + at, select);
        self.compose_moved();
    }

    /// The box as a reader says it: the line the caret is on.
    pub(crate) fn reader_compose(&self) -> Option<screen_reader::DialogItem> {
        if !self.compose.open {
            return None;
        }
        let draft = &self.compose.draft;
        let (line, _) = draft.line_of(draft.caret());
        let text = draft.text().split('\n').nth(line).unwrap_or("");
        let title = keybinds::Action::Compose.label();
        let name = if text.trim().is_empty() { title } else { text };
        Some(screen_reader::DialogItem {
            name: name.to_string(),
            body: title.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: (bool, bool, bool) = (false, false, false);
    const CTRL: (bool, bool, bool) = (true, false, false);

    #[test]
    fn enter_writes_a_line_and_ctrl_enter_sends() {
        let enter = Key::Named(NamedKey::Enter);
        // winit gives Enter a text of its own
        let on = |mods| press(&enter, Some("\r"), None, mods, false);
        assert_eq!(on(NONE), Press::Type("\n".into()));
        assert_eq!(on(CTRL), Press::Send);
        let esc = Key::Named(NamedKey::Escape);
        assert_eq!(press(&esc, Some("\x1b"), None, NONE, false), Press::Hide);
    }

    #[test]
    fn letters_are_typed_and_chords_go_by_the_key() {
        let arabic = Key::Character("ئ".into());
        let on = |mods| press(&arabic, Some("ئ"), Some('z'), mods, true);
        assert_eq!(on(NONE), Press::Type("ئ".into()));
        assert_eq!(on(CTRL), Press::Undo(false));
        // AltGr is Ctrl and Alt, and types
        let at = Key::Character("@".into());
        assert_eq!(
            press(&at, Some("@"), Some('q'), (true, false, true), false),
            Press::Type("@".into())
        );
        let space = Key::Named(NamedKey::Space);
        assert_eq!(
            press(&space, Some(" "), None, NONE, false),
            Press::Type(" ".into())
        );
    }

    #[test]
    fn the_left_arrow_goes_on_in_arabic() {
        let left = Key::Named(NamedKey::ArrowLeft);
        let on = |rtl| press(&left, None, None, NONE, rtl);
        assert_eq!(on(true), Press::Step(To::On, false));
        assert_eq!(on(false), Press::Step(To::Back, false));
        // Backspace erases what was written last in both
        let back = Key::Named(NamedKey::Backspace);
        assert_eq!(press(&back, None, None, NONE, true), Press::Erase(To::Back));
    }

    #[test]
    fn a_text_for_all_passes_over_a_password_and_an_ended_program() {
        let panes = [(false, false), (true, false), (false, true), (false, false)];
        assert_eq!(targets(true, 1, &panes), [0, 3]);
        assert_eq!(targets(false, 1, &panes), [1]);
    }
}
