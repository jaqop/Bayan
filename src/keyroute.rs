//! Keyboard routing: who a key press belongs to, and which window-level
//! chord it is before it is encoded for the PTY.
//!
//! Overlays own the keyboard in a fixed order (`key_owner`). With none
//! open, a press walks the palette and prompt-picker chords, the rebindable
//! keymap, pane focus, tab cycling, zoom, copy and scrollback paging, and
//! only then reaches `encode_key_event`. Every chord resolves by PHYSICAL
//! key, so an Arabic layout keeps them all. The byte encoding itself lives
//! in `keys.rs` and `kitty.rs`; the keymap in `keybinds.rs`.

use alacritty_terminal::term::TermMode;
use std::time::Instant;
use winit::event::{ElementState, Ime, KeyEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, KeyCode, KeyLocation, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use crate::input::zoomed;
use crate::{askpass, copymode, keep, key_letter, keybinds, keyboard_zoom, link, App, UserEvent};

/// Which open overlay a key press belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyOwner {
    /// A pending close; `keep::card_key` reads its keys.
    CloseGuard,
    /// A pending paste or drop: Enter sends, Esc drops.
    PasteGuard,
    /// A refused or confirm link card. Nothing is typed into the PTY.
    LinkCard,
    /// ssh's question: a password, or whether to trust a new server.
    Ask,
    Posh,
    Palette,
    Shortcuts,
    Settings,
    Cockpit,
    /// The view of what changed (`diff.rs`).
    Diff,
    /// Hint-jump labels over the focused pane's links (`main.rs`).
    Hints,
    /// The compose box (`compose.rs`).
    Compose,
    /// The keyboard is in the side panel's list (`side.rs`).
    SidePanel,
    Search,
    /// The focused pane is in copy mode (`copymode.rs`).
    CopyMode,
}

/// The overlays that are open right now.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Open {
    pub close_guard: bool,
    pub paste_guard: bool,
    pub link_card: bool,
    pub ask: bool,
    pub posh: bool,
    pub palette: bool,
    pub shortcuts: bool,
    pub settings: bool,
    pub cockpit: bool,
    pub diff: bool,
    pub hints: bool,
    pub compose: bool,
    pub side_panel: bool,
    pub search: bool,
    pub copy_mode: bool,
}

/// The close guard, the link card, the paste card, then the panels from the most
/// modal to the least. `None`: the press is the terminal's.
pub(crate) fn key_owner(open: &Open) -> Option<KeyOwner> {
    [
        (open.close_guard, KeyOwner::CloseGuard),
        // drawn over a paste card, so Enter is for it: the paste under it is
        // not on screen
        (open.link_card, KeyOwner::LinkCard),
        (open.paste_guard, KeyOwner::PasteGuard),
        (open.ask, KeyOwner::Ask),
        (open.posh, KeyOwner::Posh),
        (open.palette, KeyOwner::Palette),
        (open.shortcuts, KeyOwner::Shortcuts),
        (open.settings, KeyOwner::Settings),
        (open.cockpit, KeyOwner::Cockpit),
        (open.diff, KeyOwner::Diff),
        (open.hints, KeyOwner::Hints),
        (open.compose, KeyOwner::Compose),
        (open.side_panel, KeyOwner::SidePanel),
        (open.search, KeyOwner::Search),
        (open.copy_mode, KeyOwner::CopyMode),
    ]
    .into_iter()
    .find_map(|(is_open, owner)| is_open.then_some(owner))
}

/// Where IME-committed text goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommitTo {
    Pane,
    Search,
    Palette,
    Settings,
    Ask,
    Compose,
    /// A guard, card or panel owns the keys: text must not reach the PTY
    /// behind it, and these overlays have no text field that takes it.
    Drop,
}

pub(crate) fn commit_target(owner: Option<KeyOwner>) -> CommitTo {
    match owner {
        None => CommitTo::Pane,
        Some(KeyOwner::Search) => CommitTo::Search,
        Some(KeyOwner::Palette) => CommitTo::Palette,
        Some(KeyOwner::Ask) => CommitTo::Ask,
        Some(KeyOwner::Settings) => CommitTo::Settings,
        Some(KeyOwner::Compose) => CommitTo::Compose,
        Some(
            KeyOwner::CloseGuard
            | KeyOwner::PasteGuard
            | KeyOwner::LinkCard
            | KeyOwner::Posh
            | KeyOwner::Shortcuts
            | KeyOwner::Cockpit
            | KeyOwner::Diff
            // hint labels are consumed by the jump, never typed
            | KeyOwner::Hints
            // the list has no text field
            | KeyOwner::SidePanel
            // copy mode moves a cursor over the scrollback; nothing is typed
            | KeyOwner::CopyMode,
        ) => CommitTo::Drop,
    }
}

/// The cursor box last handed to `set_ime_cursor_area`, in physical pixels.
pub(crate) type ImeSpot = (i32, i32, i32, i32);

/// Windows reports a key the IME has already consumed as
/// `NamedKey::Process` (`VK_PROCESSKEY`). winit 0.30.13 still delivers
/// that `KeyboardInput` (winit#4508), often before `Ime::Preedit` stores
/// a composition string. The text arrives separately as preedit or
/// commit, so the key must not be encoded for the PTY.
pub(crate) fn is_ime_process_key(key: &Key) -> bool {
    matches!(key, Key::Named(NamedKey::Process))
}

/// Swallow a key the IME owns. A visible preedit owns every key (the
/// IME is composing). `NamedKey::Process` is swallowed even before that
/// string exists, which is when Windows emits it.
pub(crate) fn ime_swallows_key(composing: bool, key: &Key) -> bool {
    composing || is_ime_process_key(key)
}

/// The touch keyboard, dictation and typing tools send a letter that is on no
/// key (`VK_PACKET`): winit gives it as text and names no key. A pane takes
/// the text; an overlay reads the key, so the letter is made one.
fn text_without_key(key: &Key, text: Option<&str>) -> Option<Key> {
    let text = text.filter(|t| !t.is_empty() && !t.chars().any(char::is_control))?;
    matches!(key, Key::Unidentified(_)).then(|| Key::Character(text.into()))
}

/// A window event that may rebuild the IME context.
///
/// `ImeEnabled` is `WindowEvent::Ime(Ime::Enabled)`. `FocusGained` is
/// `WindowEvent::Focused(true)`, handled in `input::focus_changed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CursorAreaEvent {
    ImeEnabled,
    ImePreedit,
    ImeCommit,
    ImeDisabled,
    FocusGained,
    FocusLost,
}

/// Windows drops the composition window on these two events, so the
/// cursor box has to be sent again even when it has not moved
/// (winit#2569). Every other IME phase and a focus loss leave it.
pub(crate) fn cursor_area_reset(event: CursorAreaEvent) -> bool {
    matches!(
        event,
        CursorAreaEvent::ImeEnabled | CursorAreaEvent::FocusGained
    )
}

/// The rectangle to pass to `set_ime_cursor_area`, if a call is due.
///
/// An unchanged box is not sent again. `reset` comes from
/// [`cursor_area_reset`]: `Ime::Enabled` and a focus return both set it.
/// `None` current means there is no cell to anchor yet; the caller keeps
/// `reset` set.
pub(crate) fn ime_area_due(
    last_sent: Option<ImeSpot>,
    current: Option<ImeSpot>,
    reset: bool,
) -> Option<ImeSpot> {
    let current = current?;
    if reset || last_sent != Some(current) {
        Some(current)
    } else {
        None
    }
}

/// Enter is `Some(true)`, Esc `Some(false)`, anything else `None`.
pub(crate) fn enter_or_escape(key: &Key) -> Option<bool> {
    match key {
        Key::Named(NamedKey::Enter) => Some(true),
        Key::Named(NamedKey::Escape) => Some(false),
        _ => None,
    }
}

/// What a key press does while the paste card is in pre-send edit mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PasteEdit {
    /// Append this text to the payload.
    Type(String),
    /// Append clipboard text; the caller reads it explicitly.
    Clipboard,
    Backspace,
    Newline,
    /// Enter: send the edited text through the usual confirm path.
    Send,
    /// Esc or Ctrl+E: back to the plain card, edits kept.
    Exit,
    /// Consumed, nothing changes.
    Ignore,
}

/// `letter` is the physical-first resolution (`key_letter`), so Ctrl+E and
/// Ctrl+V keep working on an Arabic layout, where the logical key is a
/// C0 control char or an Arabic letter.
pub(crate) fn paste_edit_decision(
    key: &Key,
    letter: Option<char>,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> PasteEdit {
    match key {
        Key::Named(NamedKey::Escape) => PasteEdit::Exit,
        Key::Named(NamedKey::Enter) if shift => PasteEdit::Newline,
        Key::Named(NamedKey::Enter) => PasteEdit::Send,
        Key::Named(NamedKey::Backspace) => PasteEdit::Backspace,
        _ if ctrl && !alt && letter == Some('v') => PasteEdit::Clipboard,
        _ if ctrl && !alt && letter == Some('e') => PasteEdit::Exit,
        Key::Character(c) if !ctrl && !alt => PasteEdit::Type(c.to_string()),
        // winit names this one instead of giving its character
        Key::Named(NamedKey::Space) if !ctrl && !alt => PasteEdit::Type(" ".into()),
        _ => PasteEdit::Ignore,
    }
}

/// An overlay a fixed chord opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opens {
    /// Ctrl+Shift+P
    Palette,
}

/// Physical key, like every other chord here, so an Arabic layout does
/// not break it.
pub(crate) fn overlay_chord(key: PhysicalKey, ctrl: bool, shift: bool) -> Option<Opens> {
    if !(ctrl && shift) {
        return None;
    }
    match key {
        PhysicalKey::Code(KeyCode::KeyP) => Some(Opens::Palette),
        _ => None,
    }
}

/// A keymap Copy on plain Ctrl+C copies and clears in place instead of
/// running the action.
pub(crate) fn is_plain_ctrl_c_copy(action: keybinds::Action, chord: keybinds::Chord) -> bool {
    action == keybinds::Action::Copy
        && chord.is_plain_ctrl_letter()
        && chord.key == keybinds::ChordKey::Letter('c')
}

/// Alt+arrows move pane focus (EasyTer's binding): left and up go back,
/// right and down forward.
pub(crate) fn pane_step(key: &Key) -> Option<i32> {
    match key {
        Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp) => Some(-1),
        Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown) => Some(1),
        _ => None,
    }
}

/// `index` moved by `step` (±1) around a ring of `len`.
pub(crate) fn cycle(index: usize, step: i32, len: usize) -> usize {
    let n = len as i32;
    ((index as i32 + step + n) % n) as usize
}

/// Ctrl+0 resets the font zoom. The physical digit key, so it works on
/// the Arabic layout too.
pub(crate) fn is_zoom_reset(key: PhysicalKey, shift: bool) -> bool {
    !shift && matches!(key, PhysicalKey::Code(KeyCode::Digit0))
}

/// Ctrl+C copies when a selection exists (Windows convention); otherwise
/// it falls through to \x03. The caller checks the selection.
pub(crate) fn is_plain_ctrl_c(letter: Option<char>, shift: bool, alt: bool) -> bool {
    !shift && !alt && letter == Some('c')
}

/// A press reduced to what the encoder and `type_key` actually read.
/// winit 0.30's `KeyEvent` cannot be built outside that crate (its
/// platform fields are private), so `BAYAN_TAP` builds one of these and
/// the real key path converts into the same shape.
pub(crate) struct RoutedKey<'a> {
    pub logical: &'a Key,
    pub unmod: &'a Key,
    pub physical: PhysicalKey,
    pub location: KeyLocation,
    pub text: Option<&'a str>,
    pub repeat: bool,
}

impl<'a> RoutedKey<'a> {
    pub(crate) fn from_event(event: &'a KeyEvent, unmod: &'a Key) -> Self {
        Self {
            logical: &event.logical_key,
            unmod,
            physical: event.physical_key,
            location: event.location,
            text: event.text.as_deref(),
            repeat: event.repeat,
        }
    }
}

/// Shift+PageUp pages back through the scrollback, Shift+PageDown forward.
pub(crate) fn page_direction(key: &Key) -> Option<i32> {
    match key {
        Key::Named(NamedKey::PageUp) => Some(1),
        Key::Named(NamedKey::PageDown) => Some(-1),
        _ => None,
    }
}

/// A key that types nothing by itself.
fn is_modifier(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Super
        )
    )
}

/// Which keys take the faded suggestion: Right and End all of it, Ctrl+Right
/// one word. The caller has ruled out Shift and Alt.
fn takes_suggestion(key: &Key, ctrl: bool) -> Option<bool> {
    match (key, ctrl) {
        (Key::Named(NamedKey::ArrowRight | NamedKey::End), false) => Some(true),
        (Key::Named(NamedKey::ArrowRight), true) => Some(false),
        _ => None,
    }
}

impl App {
    /// `WindowEvent::KeyboardInput`.
    pub(crate) fn key_input(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        match event.state {
            ElementState::Pressed => {
                // Typing after a right-click paste: the next right-click
                // pastes again. A modifier alone types nothing.
                if !is_modifier(&event.logical_key) {
                    self.right_paste = None;
                }
                // Hide-mouse-on-typing: a key press hides the pointer; the
                // next pointer move (window_event) brings it back.
                if self.config.hide_mouse_on_typing_on() {
                    if let Some(w) = self.window.as_ref() {
                        w.set_cursor_visible(false);
                    }
                }
                self.key_pressed(event, el)
            }
            ElementState::Released => self.key_released(event),
        }
    }

    fn open_overlays(&self) -> Open {
        Open {
            close_guard: self.pending_close.is_some(),
            paste_guard: self.pending_paste.is_some(),
            link_card: self.blocked_link.is_some(),
            ask: self.ask_visible() || self.asks.cut_off(Instant::now()),
            posh: self.posh.is_some(),
            palette: self.palette.is_some(),
            shortcuts: self.shortcuts.is_some(),
            settings: self.settings.is_some(),
            cockpit: self.cockpit,
            diff: self.diff.is_some(),
            hints: self.hints.is_some(),
            compose: self.compose.open,
            side_panel: self.side.sel.is_some(),
            search: self.search.is_some(),
            copy_mode: self.term_mode().contains(TermMode::VI),
        }
    }

    /// IME composition and commits: CJK input, the emoji panel, dictation.
    pub(crate) fn ime_input(&mut self, ime: Ime) {
        let area = match &ime {
            Ime::Enabled => CursorAreaEvent::ImeEnabled,
            Ime::Preedit(_, _) => CursorAreaEvent::ImePreedit,
            Ime::Commit(_) => CursorAreaEvent::ImeCommit,
            Ime::Disabled => CursorAreaEvent::ImeDisabled,
        };
        // Only Enabled rebuilds the IME context. The other phases leave
        // the candidate window where it is (winit#2569).
        self.note_cursor_area(area);
        match ime {
            // a password is never drawn, not even half composed
            Ime::Preedit(_, _) if self.ask_visible() => self.set_preedit(None),
            Ime::Preedit(text, _) => self.set_preedit(Some(text)),
            Ime::Disabled => self.set_preedit(None),
            Ime::Enabled => {}
            Ime::Commit(text) => {
                self.right_paste = None;
                self.set_preedit(None);
                if self.pending_paste.as_ref().is_some_and(|p| p.editing) {
                    // Arabic and CJK input reach the edit field as commits,
                    // not as Key::Character presses.
                    if let Some(p) = self.pending_paste.as_mut() {
                        p.edit_push(&text);
                    }
                } else {
                    match commit_target(key_owner(&self.open_overlays())) {
                        CommitTo::Pane => self.send_text(text.as_bytes()),
                        CommitTo::Search => self.search_push(&text),
                        CommitTo::Palette => self.palette_type(&text),
                        CommitTo::Ask => self.ask_type(&text),
                        CommitTo::Settings => self.settings_type(&text),
                        CommitTo::Compose => self.compose_type(&text),
                        CommitTo::Drop => {}
                    }
                }
            }
        }
        self.request_redraw();
    }

    /// Ask for `set_ime_cursor_area` again when `event` rebuilt the context.
    pub(crate) fn note_cursor_area(&mut self, event: CursorAreaEvent) {
        if cursor_area_reset(event) {
            self.ime_area_reset = true;
        }
    }

    fn set_preedit(&mut self, text: Option<String>) {
        if let Some(r) = self.renderer.as_mut() {
            r.preedit = text.filter(|t| !t.is_empty());
        }
    }

    fn composing(&self) -> bool {
        self.renderer.as_ref().is_some_and(|r| r.preedit.is_some())
    }

    /// Committed text to the focused pane and the broadcast targets, as
    /// typing would send it: snap to the bottom, drop the selection.
    fn send_text(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.finish_spell_fix();
        self.send_held_tab();
        self.drop_suggestion();
        self.last_input = Instant::now();
        let mut targets = self.broadcast_targets();
        if let Some(t) = self.tabs.get(self.active) {
            targets.push(t.focused);
        }
        for pi in targets {
            let Some(pane) = self.tabs[self.active].panes.get_mut(pi) else {
                continue;
            };
            pane.session.snap_to_bottom();
            pane.session.write(bytes);
        }
        self.note_submit(bytes);
        self.invalidate_focused_links();
    }

    fn key_pressed(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        let arrived = Instant::now();
        // Assume the press is swallowed until bytes actually go out. Every
        // early return above the write leaves the key here, so its release
        // stays out of the PTY too.
        self.note_held_away(event);
        // Preedit owns every key. `NamedKey::Process` is the IME's too,
        // and it arrives before the preedit string does (winit#4508).
        if ime_swallows_key(self.composing(), &event.logical_key) {
            return;
        }
        let m = self.modifiers;
        let (ctrl, shift, alt) = (m.control_key(), m.shift_key(), m.alt_key());
        // BAYAN-010: that a key went down, and its modifiers — never which
        // key. The logical key, `text` and even the physical key code
        // (KeyA, KeyP…) spell out what was TYPED, passwords at an ssh or
        // sudo prompt included, and must not reach a log file.
        if crate::prof::on() {
            crate::prof::mark(&format!("key ctrl={ctrl} shift={shift} alt={alt}"));
        }
        if let Some(owner) = key_owner(&self.open_overlays()) {
            self.overlay_key(owner, event, shift, el);
            return;
        }
        match overlay_chord(event.physical_key, ctrl, shift) {
            Some(Opens::Palette) => {
                self.open_palette(String::new());
                self.request_redraw();
                return;
            }
            None => {}
        }
        if self.keymap_key(event, ctrl, shift, alt, el) {
            return;
        }
        let key = &event.logical_key;
        if alt && !ctrl {
            if let Some(step) = pane_step(key) {
                if self.step_pane_focus(step) {
                    return;
                }
            }
        } else if ctrl && self.ctrl_key(event, shift, alt) {
            return;
        }
        // by the focused pane's REAL height (self.size is only the spawn grid)
        if shift && !ctrl {
            if let Some(dir) = page_direction(key) {
                let rows = self
                    .session()
                    .map_or(self.size.rows, |s| s.scroll_facts().rows)
                    as i32;
                self.scroll_lines(dir * rows);
                return;
            }
        }
        if !shift && !alt {
            if let Some(all) = takes_suggestion(key, ctrl) {
                if self.take_suggestion(all) {
                    return;
                }
            }
            if !ctrl && *key == Key::Named(NamedKey::Tab) && self.complete_command() {
                return;
            }
            if ctrl && key_letter(event) == Some('r') && self.open_command_history() {
                return;
            }
        }
        let unmod = event.key_without_modifiers();
        self.type_key(RoutedKey::from_event(event, &unmod), arrived);
    }

    fn overlay_key(
        &mut self,
        owner: KeyOwner,
        event: &KeyEvent,
        shift: bool,
        el: &ActiveEventLoop,
    ) {
        let named;
        let event = match text_without_key(&event.logical_key, event.text.as_deref()) {
            Some(key) => {
                let mut with_key = event.clone();
                with_key.logical_key = key;
                named = with_key;
                &named
            }
            None => event,
        };
        match owner {
            KeyOwner::CloseGuard => {
                if let Some(answer) = keep::card_key(&event.logical_key, self.card_can_keep()) {
                    self.resolve_close(answer, el);
                }
                self.request_redraw();
            }
            KeyOwner::PasteGuard => {
                if !self.paste_edit_key(event) && !self.scroll_lua_card_key(&event.logical_key) {
                    match enter_or_escape(&event.logical_key) {
                        Some(true) => self.confirm_pending(),
                        Some(false) => self.dismiss_paste_card(el),
                        None => self.typing_over_card(),
                    }
                }
                self.request_redraw();
            }
            KeyOwner::LinkCard => self.link_card_key(event),
            KeyOwner::Ask => self.ask_key(event),
            KeyOwner::Posh => self.posh_input(event),
            KeyOwner::Palette => self.palette_input(event, el),
            KeyOwner::Shortcuts => self.shortcuts_input(event, el),
            KeyOwner::Settings => self.settings_input(event),
            KeyOwner::Cockpit => self.cockpit_input(event),
            KeyOwner::Diff => self.diff_input(event),
            KeyOwner::Hints => self.hint_input(event, shift),
            KeyOwner::Compose => self.compose_input(event),
            KeyOwner::SidePanel => self.side_input(event, el),
            KeyOwner::Search => self.search_input(event, shift),
            KeyOwner::CopyMode => self.copy_mode_key(event, shift),
        }
    }

    /// Text for the answer ssh waits for. Nobody types into a card that asks
    /// for yes or no.
    fn ask_type(&mut self, text: &str) {
        if !self.ask_visible() {
            return self.asks.swallow(Instant::now());
        }
        let shown = self.card_read(Instant::now());
        if let Some(card) = self.asks.card_mut() {
            if card.hears(Instant::now()) && shown {
                if let askpass::Kind::Secret { .. } = card.kind {
                    card.entry.push(text);
                }
            }
        }
        self.request_redraw();
    }

    fn ask_key(&mut self, event: &KeyEvent) {
        if is_modifier(&event.logical_key) {
            return;
        }
        if !self.ask_visible() {
            // the rest of an answer whose card went away
            return self.asks.swallow(Instant::now());
        }
        let m = self.modifiers;
        let ctrl = m.control_key() && !m.alt_key(); // AltGr is both
                                                    // `text` has both letters where a dead key did not combine
        let typed = event
            .text
            .as_deref()
            .filter(|t| !ctrl && !t.is_empty() && !t.contains(char::is_control));
        match &event.logical_key {
            _ if ctrl && key_letter(event) == Some('v') => {
                if let Some(text) = self.clipboard().and_then(|c| c.get_text().ok()) {
                    self.ask_type(&text);
                    askpass::wipe(&mut text.into_bytes());
                }
            }
            _ if typed.is_some() => self.ask_type(typed.unwrap_or_default()),
            Key::Character(text) if !ctrl => self.ask_type(text),
            Key::Named(NamedKey::Space) => self.ask_type(" "),
            Key::Named(key @ (NamedKey::Enter | NamedKey::Escape | NamedKey::Backspace)) => {
                let now = Instant::now();
                let shown = self.card_read(now);
                let Some(card) = self.asks.card_mut() else {
                    return;
                };
                // a held Enter would answer the next card as well
                if !card.hears(now) || !shown || (event.repeat && *key != NamedKey::Backspace) {
                    return;
                }
                if *key == NamedKey::Backspace {
                    card.entry.pop();
                    self.request_redraw();
                } else {
                    self.answer_ask(*key == NamedKey::Enter);
                }
            }
            _ => {}
        }
    }

    /// Ctrl+E enters pre-send editing on an editable card; while editing,
    /// the card owns every key. Returns whether the press was consumed.
    fn paste_edit_key(&mut self, event: &KeyEvent) -> bool {
        let ctrl = self.modifiers.control_key();
        let alt = self.modifiers.alt_key();
        let shift = self.modifiers.shift_key();
        let Some(editing) = self
            .pending_paste
            .as_ref()
            .filter(|p| p.editable())
            .map(|p| p.editing)
        else {
            return false;
        };
        if !editing {
            if ctrl && !alt && !shift && key_letter(event) == Some('e') {
                if let Some(p) = self.pending_paste.as_mut() {
                    p.editing = true;
                }
                return true;
            }
            return false;
        }
        match paste_edit_decision(&event.logical_key, key_letter(event), ctrl, alt, shift) {
            PasteEdit::Type(text) => {
                if let Some(p) = self.pending_paste.as_mut() {
                    p.edit_push(&text);
                }
            }
            PasteEdit::Clipboard => {
                let text = self.clipboard().and_then(|c| c.get_text().ok());
                if let (Some(text), Some(p)) = (text, self.pending_paste.as_mut()) {
                    p.edit_push(&text);
                }
            }
            PasteEdit::Backspace => {
                if let Some(p) = self.pending_paste.as_mut() {
                    p.edit_backspace();
                }
            }
            PasteEdit::Newline => {
                if let Some(p) = self.pending_paste.as_mut() {
                    p.edit_push("\n");
                }
            }
            PasteEdit::Send => self.confirm_pending(),
            PasteEdit::Exit => {
                if let Some(p) = self.pending_paste.as_mut() {
                    p.editing = false;
                }
            }
            PasteEdit::Ignore => {}
        }
        true
    }

    /// Ctrl+Shift+X: the focused pane enters copy mode with the cursor where
    /// the shell's is, or leaves it.
    pub(crate) fn toggle_copy_mode(&mut self) {
        let entering = !self.term_mode().contains(TermMode::VI);
        if entering {
            self.copy_count = 0;
            if let Some(id) = self.focused_pane_id() {
                self.snap_smooth(id);
            }
            if let Some(s) = self.session() {
                s.enter_copy_mode();
            }
            self.clear_link_hover();
            self.request_redraw();
        } else {
            self.exit_copy_mode();
        }
    }

    /// Leave copy mode: the selection goes and the view returns to the
    /// prompt, where typing would have taken it anyway.
    pub(crate) fn exit_copy_mode(&mut self) {
        self.copy_count = 0;
        if let Some(id) = self.focused_pane_id() {
            self.drop_smooth(id);
        }
        if let Some(s) = self.session() {
            s.exit_copy_mode();
        }
        self.invalidate_focused_links();
        self.request_redraw();
    }

    /// A press while the focused pane is in copy mode. Nothing reaches the
    /// PTY: a key copy mode does not know is swallowed.
    fn copy_mode_key(&mut self, event: &KeyEvent, shift: bool) {
        use copymode::Cmd;
        let ctrl = self.modifiers.control_key();
        let alt = self.modifiers.alt_key();
        // The copy-clean chord yanks and leaves even when `copy.clean` is
        // off, and even though copy mode would otherwise swallow it. `y`,
        // Enter and Ctrl+C stay on copy_selection, so the setting (including
        // claude_mode) covers an ordinary copy-mode yank.
        if let Some(chord) = keybinds::chord_from(event.physical_key, ctrl, shift, alt) {
            if keybinds::lookup(&self.keymap, chord) == Some(keybinds::Action::CopyClean) {
                self.copy_selection_clean();
                self.exit_copy_mode();
                return;
            }
        }
        // M45: `q` records into the register letter that follows, `@` replays
        // it (`@@` the last). Recorded commands are pure copy-mode data.
        if !ctrl && !alt {
            // the key's own letter on a layout without Latin ones, as the
            // motions have it
            let own = match keybinds::chord_from(event.physical_key, false, shift, false) {
                Some(keybinds::Chord {
                    key: keybinds::ChordKey::Letter(c),
                    ..
                }) => Some(c),
                _ => None,
            };
            let typed = event.text.as_ref().and_then(|t| t.chars().next());
            let c = match typed.filter(char::is_ascii) {
                None => own.or(typed),
                typed => typed,
            };
            if let Some(c) = c {
                match self.macro_await.take() {
                    Some(copymode::MacroAwait::Record) => {
                        self.macros.start(c);
                        return;
                    }
                    Some(copymode::MacroAwait::Replay) => {
                        if let Some(log) = self.macros.replay(c) {
                            self.replay_macro(log);
                        }
                        return;
                    }
                    None => {}
                }
                if c == 'q' {
                    if self.macros.recording().is_some() {
                        self.macros.stop();
                    } else {
                        self.macro_await = Some(copymode::MacroAwait::Record);
                    }
                    return;
                }
                if c == '@' {
                    self.macro_await = Some(copymode::MacroAwait::Replay);
                    return;
                }
            }
        }
        // Vim count prefix: an unshifted digit accumulates (`5j`, `3w`). A
        // leading 0 with no count stays the First motion. Ctrl/Alt digits are
        // chords, not counts.
        if !ctrl && !alt {
            if let Some(d) = copymode::count_digit(event.physical_key, shift) {
                if let Some(next) = copymode::fold_count(self.copy_count, d) {
                    self.copy_count = next;
                    return;
                }
            }
        }
        let Some(cmd) = copymode::command(event.physical_key, &event.logical_key, ctrl, shift)
        else {
            self.copy_count = 0;
            return;
        };
        let count = self.copy_count.max(1);
        self.copy_count = 0;
        match cmd {
            Cmd::CopyAndExit => {
                self.copy_selection(false);
                self.exit_copy_mode();
                return;
            }
            Cmd::Exit => {
                self.exit_copy_mode();
                return;
            }
            _ => {
                if let Some(id) = self.focused_pane_id() {
                    self.snap_smooth(id);
                }
            }
        }
        if let Some(s) = self.session() {
            let layout = self.renderer.as_ref().zip(
                self.tabs
                    .get(self.active)
                    .and_then(|tab| self.pane_rects().get(tab.focused).copied()),
            );
            // A count repeats a motion; other commands ignore it.
            let times = if matches!(cmd, Cmd::Motion(_)) {
                count
            } else {
                1
            };
            for _ in 0..times {
                s.copy_mode_apply(cmd, layout);
            }
            self.macros.push(cmd, times);
        }
        self.invalidate_focused_links();
        self.request_redraw();
    }

    /// Esc dismisses. Enter dismisses a refusal and opens only a confirm
    /// card (userinfo, or a non-ASCII host).
    fn link_card_key(&mut self, event: &KeyEvent) {
        let enter = matches!(&event.logical_key, Key::Named(NamedKey::Enter));
        let escape = matches!(&event.logical_key, Key::Named(NamedKey::Escape));
        self.answer_link_card(enter, escape);
    }

    /// Enter or Esc on the link card, from the keyboard or from its buttons.
    pub(crate) fn answer_link_card(&mut self, enter: bool, escape: bool) {
        let may_open = self
            .blocked_link
            .as_ref()
            .is_some_and(|c| c.confirm.is_some());
        match link::card_decision(enter, escape, may_open) {
            link::CardDecision::Open => {
                if let Some(card) = self.blocked_link.take() {
                    if let Some(open) = card.confirm {
                        let action = link::confirm_enter(&open);
                        if link::confirm_enter_settles(&open) {
                            self.spawn_link_open(action);
                        } else if let link::Action::Reveal(path) = action {
                            // Direct explorer /select. settle would classify
                            // config.json as an association open.
                            self.spawn_reveal_only(&path);
                        }
                    }
                }
                self.request_redraw();
            }
            link::CardDecision::Dismiss => {
                self.blocked_link = None;
                self.request_redraw();
            }
            link::CardDecision::Ignore => {}
        }
    }

    /// The rebindable shortcuts (Ctrl+, ⌨ edits them). Plain Ctrl+letters
    /// belong to TUIs, except clipboard paste. True when one ran.
    pub(crate) fn keymap_key(
        &mut self,
        event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        alt: bool,
        el: &ActiveEventLoop,
    ) -> bool {
        let Some(chord) = keybinds::chord_from(event.physical_key, ctrl, shift, alt) else {
            return false;
        };
        let alt_screen = self.term_mode().contains(TermMode::ALT_SCREEN);
        let Some(action) = keybinds::resolve(&self.keymap, chord, alt_screen, self.has_selection())
        else {
            // A plain Ctrl+letter on the alt screen belongs to the TUI, the
            // same rule as the built-in map. Any other chord may be a Lua
            // plugin binding. The binding's send still waits on the card.
            if !(alt_screen && chord.is_plain_ctrl_letter())
                && self.fire_lua_chord(&chord.to_config())
            {
                return true;
            }
            return false;
        };
        if is_plain_ctrl_c_copy(action, chord) {
            self.copy_selection(true);
            self.request_redraw();
        } else {
            self.perform_action(action, el);
        }
        true
    }

    /// Alt+arrow. True when the tab has more than one pane to move between.
    fn step_pane_focus(&mut self, step: i32) -> bool {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return false;
        };
        if t.panes.len() <= 1 {
            return false;
        }
        t.focused = cycle(t.focused, step, t.panes.len());
        // zoomed, the zoom follows focus: the newly focused pane is the
        // one that fills the tab, and it is resized to that rect
        let zoomed = t.zoomed;
        if zoomed {
            self.relayout_active();
        }
        self.sync_focus(None);
        self.request_redraw();
        true
    }

    /// The window's own Ctrl chords: tab cycling, zoom, copy. True when
    /// one ran.
    fn ctrl_key(&mut self, event: &KeyEvent, shift: bool, alt: bool) -> bool {
        // Ctrl+Tab / Ctrl+Shift+Tab cycle tabs (shift handled here because
        // winit reports Tab+shift with the shift modifier)
        if matches!(event.logical_key, Key::Named(NamedKey::Tab)) && !self.tabs.is_empty() {
            // both orders stay inside the group on screen
            let (vis, pos) = self.visible_tabs();
            if self.config.tab_switch_recent() {
                // stack-like: the previous tab first, deeper while Ctrl
                // stays down; ModifiersChanged commits the stop
                if let Some(next) = self.mru.step_among(!shift, self.tabs.len(), &vis) {
                    self.show_tab(next);
                }
            } else if !vis.is_empty() {
                self.switch_tab(vis[cycle(pos, if shift { -1 } else { 1 }, vis.len())]);
            }
            return true;
        }
        if let Some(step) = keyboard_zoom(event.physical_key, true, alt, shift) {
            self.font_delta = zoomed(self.font_delta, step as f32);
            self.rebuild_renderer();
            return true;
        }
        if is_zoom_reset(event.physical_key, shift) {
            self.font_delta = 0.0;
            self.rebuild_renderer();
            return true;
        }
        if is_plain_ctrl_c(key_letter(event), shift, alt) && self.has_selection() {
            self.copy_selection(true);
            self.request_redraw();
            return true;
        }
        false
    }

    /// Legacy Ctrl+letter still resolves by PHYSICAL key inside
    /// encode_input (Arabic: Ctrl+C interrupts even though the C key's
    /// logical char is "ؤ"). A child that pushed kitty flags gets CSI u
    /// instead, from the same call.
    /// `arrived`: when winit delivered the key, for `BAYAN_PROFILE` latency.
    /// `BAYAN_TAP` calls this with the same `arrived` a winit press uses
    /// (`Instant::now()` at the call), not a PTY write that skips `key_sent`.
    pub(crate) fn type_key(&mut self, event: RoutedKey<'_>, arrived: Instant) {
        if self.close_ended_pane(event.logical) {
            return;
        }
        let Some(bytes) = self.encode_routed(&event, false, self.term_mode()) else {
            return;
        };
        self.finish_spell_fix();
        self.send_held_tab();
        self.drop_suggestion();
        // typing snaps to the bottom and clears any selection; it also
        // restarts the blink window, cursor visible
        self.last_input = Instant::now();
        // The press reached the encoder. Drop it from the swallowed set
        // before borrowing the session.
        self.take_held_away_key(event.physical);
        // Broadcast: every other pane of the tab gets the key too, encoded
        // for its own modes, and snaps to its bottom like the focused one.
        for pi in self.broadcast_targets() {
            let mode = self.tabs[self.active].panes[pi].session.mode_flags();
            let Some(other) = self.encode_routed(&event, false, mode) else {
                continue;
            };
            let id = self.tabs[self.active].panes[pi].id;
            self.drop_smooth(id);
            let session = &mut self.tabs[self.active].panes[pi].session;
            session.snap_to_bottom();
            session.write(&other);
        }
        // after the broadcast walk: a submitting Enter stays focused-only
        self.note_submit(&bytes);
        if let Some(id) = self.focused_pane_id() {
            self.drop_smooth(id);
        }
        if let Some(s) = self.session_mut() {
            s.snap_to_bottom();
            s.write(&bytes);
            crate::prof::key_sent(arrived);
        }
        self.invalidate_focused_links();
    }

    /// A pane that stays after its program takes no typing: Enter or Esc
    /// closes it, through the event that would have closed it at the end.
    fn close_ended_pane(&mut self, key: &Key) -> bool {
        let pane = self.tabs.get(self.active);
        let Some(pane) = pane.and_then(|t| t.panes.get(t.focused)) else {
            return false;
        };
        if pane.ended.is_none() {
            return false;
        }
        if matches!(key, Key::Named(NamedKey::Enter | NamedKey::Escape)) {
            let _ = self.proxy.send_event(UserEvent::Exit(pane.id));
        }
        true
    }

    /// `BAYAN_TAP` entry. `a` then Backspace, through [`Self::type_key`],
    /// timed from this call the way a winit press is timed from `key_pressed`.
    pub(crate) fn tap_key(&mut self, backspace: bool) {
        let arrived = Instant::now();
        if backspace {
            let logical = Key::Named(NamedKey::Backspace);
            self.type_key(
                RoutedKey {
                    logical: &logical,
                    unmod: &logical,
                    physical: PhysicalKey::Code(KeyCode::Backspace),
                    location: KeyLocation::Standard,
                    text: None,
                    repeat: false,
                },
                arrived,
            );
        } else {
            let logical = Key::Character("a".into());
            self.type_key(
                RoutedKey {
                    logical: &logical,
                    unmod: &logical,
                    physical: PhysicalKey::Code(KeyCode::KeyA),
                    location: KeyLocation::Standard,
                    text: Some("a"),
                    repeat: false,
                },
                arrived,
            );
        }
    }

    /// Key-up is invisible until the child asks for event types. Presses
    /// still own every shortcut; a release only reports, and only when the
    /// press itself reached the PTY.
    fn key_released(&mut self, event: &KeyEvent) {
        // A Process release must not be reported either: the press was
        // the IME's, and a TUI that asked for key-up would see a release
        // whose press it never got.
        if is_ime_process_key(&event.logical_key) {
            let _ = self.take_held_away(event);
            return;
        }
        let held_away = self.take_held_away(event);
        if held_away {
            return;
        }
        // a broadcast press owes its release to every pane that asked for
        // event types, not only the focused one
        for pi in self.broadcast_targets() {
            let mode = self.tabs[self.active].panes[pi].session.mode_flags();
            if !mode.contains(TermMode::REPORT_EVENT_TYPES) {
                continue;
            }
            if let Some(bytes) = self.encode_key_event_for(event, true, mode) {
                self.tabs[self.active].panes[pi].session.write(&bytes);
            }
        }
        if !self.term_mode().contains(TermMode::REPORT_EVENT_TYPES) {
            return;
        }
        if let Some(bytes) = self.encode_key_event(event, true) {
            if let Some(s) = self.session_mut() {
                s.write(&bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::SmolStr;

    #[test]
    fn a_letter_no_key_carries_still_types_into_an_overlay() {
        let none = Key::Unidentified(winit::keyboard::NativeKey::Windows(0xE7));
        let letter = Some(Key::Character("م".into()));
        assert_eq!(text_without_key(&none, Some("م")), letter);
        assert_eq!(text_without_key(&none, Some("\r")), None);
        assert_eq!(text_without_key(&none, None), None);
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(text_without_key(&enter, Some("x")), None);
    }

    #[test]
    fn ime_text_reaches_the_pane_or_a_text_field_and_nothing_behind_a_guard() {
        assert_eq!(commit_target(None), CommitTo::Pane);
        assert_eq!(commit_target(Some(KeyOwner::Search)), CommitTo::Search);
        assert_eq!(commit_target(Some(KeyOwner::Palette)), CommitTo::Palette);
        assert_eq!(commit_target(Some(KeyOwner::Settings)), CommitTo::Settings);
        for owner in [
            KeyOwner::CloseGuard,
            KeyOwner::PasteGuard,
            KeyOwner::LinkCard,
            KeyOwner::CopyMode,
        ] {
            assert_eq!(commit_target(Some(owner)), CommitTo::Drop, "{owner:?}");
        }
        // a pending paste beats search: the commit must not slip past it
        let both = Open {
            paste_guard: true,
            search: true,
            ..Open::default()
        };
        assert_eq!(commit_target(key_owner(&both)), CommitTo::Drop);
    }

    #[test]
    fn paste_edit_keys_route_by_meaning_not_layout() {
        let space = Key::Named(NamedKey::Space);
        assert_eq!(
            paste_edit_decision(&space, None, false, false, false),
            PasteEdit::Type(" ".into())
        );
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(
            paste_edit_decision(&enter, None, false, false, false),
            PasteEdit::Send
        );
        assert_eq!(
            paste_edit_decision(&enter, None, false, false, true),
            PasteEdit::Newline
        );
        assert_eq!(
            paste_edit_decision(&Key::Named(NamedKey::Escape), None, false, false, false),
            PasteEdit::Exit
        );
        assert_eq!(
            paste_edit_decision(&Key::Named(NamedKey::Backspace), None, false, false, false),
            PasteEdit::Backspace
        );
        // Arabic layout: Ctrl+V / Ctrl+E arrive as C0 control chars, but
        // the physical letter still resolves the chord.
        assert_eq!(
            paste_edit_decision(
                &Key::Character(SmolStr::new("\u{16}")),
                Some('v'),
                true,
                false,
                false
            ),
            PasteEdit::Clipboard
        );
        assert_eq!(
            paste_edit_decision(
                &Key::Character(SmolStr::new("\u{5}")),
                Some('e'),
                true,
                false,
                false
            ),
            PasteEdit::Exit
        );
        assert_eq!(
            paste_edit_decision(
                &Key::Character(SmolStr::new("ب")),
                None,
                false,
                false,
                false
            ),
            PasteEdit::Type("ب".into())
        );
        // other chords and navigation are consumed without changing text
        assert_eq!(
            paste_edit_decision(
                &Key::Character(SmolStr::new("a")),
                Some('a'),
                true,
                false,
                false
            ),
            PasteEdit::Ignore
        );
        assert_eq!(
            paste_edit_decision(&Key::Named(NamedKey::ArrowLeft), None, false, false, false),
            PasteEdit::Ignore
        );
    }

    #[test]
    fn ime_process_keys_are_swallowed_and_ordinary_letters_are_not() {
        let process = Key::Named(NamedKey::Process);
        let arabic = Key::Character(SmolStr::new("ب"));
        let ctrl_letter = Key::Character(SmolStr::new("ؤ"));
        // Process is the IME's even before a preedit string exists, so it
        // is not encoded beside the later Commit.
        assert!(is_ime_process_key(&process));
        assert!(ime_swallows_key(false, &process));
        assert!(ime_swallows_key(true, &process));
        // a visible composition still owns every other key
        assert!(ime_swallows_key(true, &arabic));
        // Arabic letters and the logical char of an Arabic-layout Ctrl
        // chord are not Process, so they keep the normal key path
        assert!(!is_ime_process_key(&arabic));
        assert!(!ime_swallows_key(false, &arabic));
        assert!(!is_ime_process_key(&ctrl_letter));
        assert!(!ime_swallows_key(false, &ctrl_letter));
        assert!(!ime_swallows_key(false, &Key::Named(NamedKey::Enter)));
    }

    #[test]
    fn ime_cursor_area_is_sent_again_after_the_context_is_rebuilt() {
        let spot = (40, 80, 10, 20);
        let moved = (50, 80, 10, 20);
        // unchanged and no reset: winit already has this rectangle
        assert_eq!(ime_area_due(Some(spot), Some(spot), false), None);
        // Ime::Enabled or a focus return: Windows dropped it, send again
        assert_eq!(ime_area_due(Some(spot), Some(spot), true), Some(spot));
        // a real move is sent whether or not the context was rebuilt
        assert_eq!(ime_area_due(Some(spot), Some(moved), false), Some(moved));
        assert_eq!(ime_area_due(None, Some(spot), false), Some(spot));
        // nothing to anchor yet: the caller keeps the reset flag
        assert_eq!(ime_area_due(Some(spot), None, true), None);
    }

    /// Both context rebuilds ask for the candidate window again, and the
    /// other IME phases and a blur do not. The handlers call
    /// `cursor_area_reset` with these same variants: `Ime::Enabled` in
    /// `ime_input`, and `Focused(true)` in `input::focus_changed`.
    #[test]
    fn ime_enabled_and_focus_regained_both_resend_the_cursor_area() {
        let spot = (12, 48, 9, 18);
        // already on screen, and the cell has not moved
        assert_eq!(ime_area_due(Some(spot), Some(spot), false), None);
        for event in [CursorAreaEvent::ImeEnabled, CursorAreaEvent::FocusGained] {
            assert!(
                cursor_area_reset(event),
                "{event:?} rebuilds the IME context"
            );
            assert_eq!(
                ime_area_due(Some(spot), Some(spot), cursor_area_reset(event)),
                Some(spot),
                "{event:?} re-sends the same cursor box"
            );
        }
        for event in [
            CursorAreaEvent::ImePreedit,
            CursorAreaEvent::ImeCommit,
            CursorAreaEvent::ImeDisabled,
            CursorAreaEvent::FocusLost,
        ] {
            assert!(
                !cursor_area_reset(event),
                "{event:?} must leave the candidate window where it is"
            );
        }
    }

    #[test]
    fn guards_beat_cards_which_beat_panels_and_copy_mode_comes_last() {
        assert_eq!(key_owner(&Open::default()), None);
        let all = Open {
            close_guard: true,
            paste_guard: true,
            link_card: true,
            ask: true,
            posh: true,
            palette: true,
            shortcuts: true,
            settings: true,
            cockpit: true,
            diff: true,
            hints: true,
            compose: true,
            side_panel: true,
            search: true,
            copy_mode: true,
        };
        let order = [
            KeyOwner::CloseGuard,
            KeyOwner::LinkCard,
            KeyOwner::PasteGuard,
            KeyOwner::Ask,
            KeyOwner::Posh,
            KeyOwner::Palette,
            KeyOwner::Shortcuts,
            KeyOwner::Settings,
            KeyOwner::Cockpit,
            KeyOwner::Diff,
            KeyOwner::Hints,
            KeyOwner::Compose,
            KeyOwner::SidePanel,
            KeyOwner::Search,
            KeyOwner::CopyMode,
        ];
        // close each owner in turn: the next one in line takes over
        let mut open = all;
        for (i, owner) in order.iter().enumerate() {
            assert_eq!(key_owner(&open), Some(*owner), "step {i}");
            match owner {
                KeyOwner::CloseGuard => open.close_guard = false,
                KeyOwner::PasteGuard => open.paste_guard = false,
                KeyOwner::LinkCard => open.link_card = false,
                KeyOwner::Ask => open.ask = false,
                KeyOwner::Posh => open.posh = false,
                KeyOwner::Palette => open.palette = false,
                KeyOwner::Shortcuts => open.shortcuts = false,
                KeyOwner::Settings => open.settings = false,
                KeyOwner::Cockpit => open.cockpit = false,
                KeyOwner::Diff => open.diff = false,
                KeyOwner::Hints => open.hints = false,
                KeyOwner::Compose => open.compose = false,
                KeyOwner::SidePanel => open.side_panel = false,
                KeyOwner::Search => open.search = false,
                KeyOwner::CopyMode => open.copy_mode = false,
            }
        }
        assert_eq!(key_owner(&open), None);
    }

    #[test]
    fn only_enter_and_escape_answer_a_guard() {
        assert_eq!(enter_or_escape(&Key::Named(NamedKey::Enter)), Some(true));
        assert_eq!(enter_or_escape(&Key::Named(NamedKey::Escape)), Some(false));
        assert_eq!(enter_or_escape(&Key::Named(NamedKey::Space)), None);
        assert_eq!(enter_or_escape(&Key::Character(SmolStr::new("y"))), None);
    }

    #[test]
    fn the_palette_chord_needs_ctrl_shift_and_the_physical_key() {
        let p = PhysicalKey::Code(KeyCode::KeyP);
        let o = PhysicalKey::Code(KeyCode::KeyO);
        assert_eq!(overlay_chord(p, true, true), Some(Opens::Palette));
        // the stacked split's: the prompt picker once took it from there
        assert_eq!(overlay_chord(o, true, true), None);
        assert_eq!(overlay_chord(p, true, false), None);
        assert_eq!(overlay_chord(p, false, true), None);
        assert_eq!(
            overlay_chord(PhysicalKey::Code(KeyCode::KeyQ), true, true),
            None
        );
    }

    #[test]
    fn only_a_plain_ctrl_c_bound_to_copy_copies_in_place() {
        let chord = |ctrl, shift, key| keybinds::Chord {
            ctrl,
            shift,
            alt: false,
            key,
        };
        let c = keybinds::ChordKey::Letter('c');
        let copy = keybinds::Action::Copy;
        assert!(is_plain_ctrl_c_copy(copy, chord(true, false, c)));
        assert!(!is_plain_ctrl_c_copy(copy, chord(true, true, c)));
        assert!(!is_plain_ctrl_c_copy(
            copy,
            chord(true, false, keybinds::ChordKey::Letter('x'))
        ));
        assert!(!is_plain_ctrl_c_copy(
            keybinds::Action::NewTab,
            chord(true, false, c)
        ));
    }

    #[test]
    fn alt_arrows_step_and_wrap_around_the_panes() {
        assert_eq!(pane_step(&Key::Named(NamedKey::ArrowLeft)), Some(-1));
        assert_eq!(pane_step(&Key::Named(NamedKey::ArrowUp)), Some(-1));
        assert_eq!(pane_step(&Key::Named(NamedKey::ArrowRight)), Some(1));
        assert_eq!(pane_step(&Key::Named(NamedKey::ArrowDown)), Some(1));
        assert_eq!(pane_step(&Key::Named(NamedKey::Home)), None);
        assert_eq!(cycle(0, -1, 3), 2);
        assert_eq!(cycle(2, 1, 3), 0);
        assert_eq!(cycle(1, 1, 3), 2);
        assert_eq!(cycle(0, -1, 1), 0); // Ctrl+Shift+Tab with one tab
    }

    #[test]
    fn zoom_reset_is_the_physical_zero_without_shift() {
        let zero = PhysicalKey::Code(KeyCode::Digit0);
        assert!(is_zoom_reset(zero, false));
        assert!(!is_zoom_reset(zero, true));
        assert!(!is_zoom_reset(PhysicalKey::Code(KeyCode::Numpad0), false));
    }

    #[test]
    fn ctrl_c_copies_only_without_shift_or_alt() {
        assert!(is_plain_ctrl_c(Some('c'), false, false));
        assert!(!is_plain_ctrl_c(Some('c'), true, false));
        assert!(!is_plain_ctrl_c(Some('c'), false, true));
        assert!(!is_plain_ctrl_c(Some('v'), false, false));
        assert!(!is_plain_ctrl_c(None, false, false));
    }

    #[test]
    fn page_keys_page_up_into_history_and_down_out_of_it() {
        assert_eq!(page_direction(&Key::Named(NamedKey::PageUp)), Some(1));
        assert_eq!(page_direction(&Key::Named(NamedKey::PageDown)), Some(-1));
        assert_eq!(page_direction(&Key::Named(NamedKey::End)), None);
    }
}
