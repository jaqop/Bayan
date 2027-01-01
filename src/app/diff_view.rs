//! The view of what changed: opening it, its keys and its clicks.

use crate::diff::{Found, Go, Hit, View};
use crate::*;
use winit::window::CursorIcon;

impl App {
    /// Show what is not committed in the focused pane's repository, from
    /// `file` on when it came from the side panel's list.
    pub(crate) fn open_diff(&mut self, file: Option<String>) {
        let name = keybinds::Action::Changes.label();
        if self.elevated {
            // an administrator window runs no Git
            self.report_error(tr("نافذة مسؤول", "Administrator window"), name);
            return;
        }
        self.leave_side();
        self.clear_link_hover();
        self.cockpit = false;
        self.diff = Some(View::open(file, Instant::now()));
        self.request_redraw();
    }

    pub(crate) fn close_diff(&mut self) {
        self.diff = None;
        self.request_redraw();
    }

    /// Ask for the changes when it is time. Returns when to wake for the next.
    pub(crate) fn step_diff(&mut self, now: Instant) -> Option<Instant> {
        let due = self.diff.as_ref()?.deadline()?;
        if now < due {
            return Some(due);
        }
        let roots = self.session().map(|s| s.cwds()).unwrap_or_default();
        let panel = self.config.side_panel.clone();
        let proxy = self.proxy.clone();
        self.diff_seq += 1;
        if let Some(view) = self.diff.as_mut() {
            view.ask(self.diff_seq, roots, panel, move |reply| {
                let _ = proxy.send_event(UserEvent::Diff(reply));
            });
        }
        None
    }

    pub(crate) fn diff_answered(&mut self, reply: diff::Reply) {
        let now = Instant::now();
        if (self.diff.as_mut()).is_some_and(|view| view.answered(reply, now)) {
            self.bump_reader();
            self.request_redraw();
        }
    }

    /// The renderer's place for the view, before it is drawn.
    pub(crate) fn lay_diff(&mut self) {
        let size = self.window.as_ref().map(|w| w.inner_size());
        let (Some(view), Some(r), Some(size)) = (self.diff.as_mut(), self.renderer.as_mut(), size)
        else {
            return;
        };
        let digits = view.digits();
        let files = !view.files().is_empty();
        let geo = r.diff_geo(size.width as usize, size.height as usize, digits, files);
        view.lay(geo);
    }

    pub(crate) fn diff_input(&mut self, event: &KeyEvent) {
        let shift = self.modifiers.shift_key();
        let ctrl = self.modifiers.control_key();
        let Some(view) = self.diff.as_mut() else {
            return;
        };
        let Key::Named(key) = event.logical_key else {
            return;
        };
        let to = match key {
            NamedKey::Escape => return self.close_diff(),
            NamedKey::Enter => {
                let file = view.current();
                return self.open_changed(file);
            }
            NamedKey::ArrowUp if ctrl => Go::PrevFile,
            NamedKey::ArrowDown if ctrl => Go::NextFile,
            NamedKey::ArrowUp => Go::Rows(-1),
            NamedKey::ArrowDown => Go::Rows(1),
            NamedKey::PageUp => Go::Pages(-1),
            NamedKey::PageDown => Go::Pages(1),
            NamedKey::Space if shift => Go::Pages(-1),
            NamedKey::Space => Go::Pages(1),
            NamedKey::Home => Go::First,
            NamedKey::End => Go::Last,
            NamedKey::Tab if shift => Go::PrevFile,
            NamedKey::Tab => Go::NextFile,
            _ => return,
        };
        view.go(to);
        self.request_redraw();
    }

    /// Enter, or a click on a file's name: the file in the editor, at its
    /// first change on the page. On the question, it is the answer.
    fn open_changed(&mut self, file: Option<usize>) {
        let Some(view) = &self.diff else {
            return;
        };
        if let Some(Found::Trust(top)) = &view.found {
            let top = top.clone();
            self.trust_folder(&top);
            if let Some(view) = self.diff.as_mut() {
                view.now(Instant::now());
            }
            return;
        }
        let spot = file.and_then(|file| view.spot(file));
        if let Some((path, line)) = spot.map(|(path, line)| (path.to_path_buf(), line)) {
            self.edit_local_line(&path, line);
        }
    }

    /// The view owns the pointer. What is over it, the window's bar and
    /// edges, goes on working, and a press there closes it.
    pub(crate) fn diff_pointer(&mut self, event: &WindowEvent) -> bool {
        let Some(view) = self.diff.as_mut() else {
            return false;
        };
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_pos = *position;
                let hit = view.hit(position.x, position.y);
                let was = view.hover.replace(hit);
                if hit == Hit::Outside {
                    if was != Some(hit) {
                        self.request_redraw();
                    }
                    return false;
                }
                let asks = matches!(view.found, Some(Found::Trust(_)));
                let link = !matches!(hit, Hit::Page) || asks;
                if let Some(w) = &self.window {
                    w.set_cursor(if link {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    });
                }
                if was != Some(hit) {
                    self.request_redraw();
                }
                true
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let hit = view.hit(self.cursor_pos.x, self.cursor_pos.y);
                if hit == Hit::Outside {
                    if *state == ElementState::Pressed {
                        self.close_diff();
                    }
                    return false;
                }
                if *state == ElementState::Pressed && *button == MouseButton::Left {
                    self.swallow_guard_release = true;
                    match hit {
                        Hit::Close => self.close_diff(),
                        Hit::File(file) => {
                            view.show(file);
                            self.request_redraw();
                        }
                        Hit::Head(file) => self.open_changed(Some(file)),
                        Hit::Page => self.open_question(),
                        Hit::Outside => {}
                    }
                    self.abandon_mouse();
                }
                true
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let row = view.geo.row.max(1) as f32;
                let step = input::wheel_lines(*delta, row, 1.0);
                let (n, rest) = input::take_whole_lines(self.wheel_accum, step);
                self.wheel_accum = rest;
                if n != 0 {
                    view.go(Go::Rows(-n));
                    self.request_redraw();
                }
                true
            }
            WindowEvent::DroppedFile(_) => true,
            _ => false,
        }
    }

    /// A click on the page is an answer only where the page is a question.
    fn open_question(&mut self) {
        let view = self.diff.as_ref();
        if view.is_some_and(|v| matches!(v.found, Some(Found::Trust(_)))) {
            self.open_changed(None);
        }
    }

    /// The view as a reader says it: the file at the top and its changes.
    pub(crate) fn reader_diff(&self) -> Option<screen_reader::DialogItem> {
        let view = self.diff.as_ref()?;
        let title = keybinds::Action::Changes.label();
        let (name, body) = match &view.found {
            Some(Found::Files { .. }) => view.spoken()?,
            Some(Found::Trust(_)) => (side::trust_question().to_string(), title.to_string()),
            Some(Found::Note(text)) => (chrome_text(text), title.to_string()),
            None => (title.to_string(), String::new()),
        };
        Some(screen_reader::DialogItem { name, body })
    }
}
