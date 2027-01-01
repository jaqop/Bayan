//! The compose box: a long command or message written and corrected over the
//! terminal, then sent in one piece to the focused pane or to every pane of
//! the tab.
//!
//! Pure: the text with its caret, selection and undo, and where the caret is
//! in lines that are already shaped. Shaping and drawing are in
//! `render/compose.rs`, keys and sending in `app/compose.rs`.

use unicode_segmentation::UnicodeSegmentation;

use crate::render::Rect;

/// What the box holds at most: a paste beyond it is cut.
const MAX_TEXT: usize = 256 * 1024;
const MAX_UNDO: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    /// The letter before the caret, or after it, in reading order.
    Back,
    On,
    WordBack,
    WordOn,
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Did {
    Typed,
    Erased,
    Other,
}

/// The text being written. Lines end in `\n` and nothing else.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    text: String,
    caret: usize,
    /// The other end of the selection.
    anchor: Option<usize>,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    did: Option<Did>,
}

impl Draft {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The selected bytes, when there are any.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor.filter(|a| *a != self.caret)?;
        Some((anchor.min(self.caret), anchor.max(self.caret)))
    }

    pub fn selected(&self) -> &str {
        self.selection().map_or("", |(a, b)| &self.text[a..b])
    }

    /// Put the caret at `to`. `select` leaves the other end where it was.
    pub fn place(&mut self, to: usize, select: bool) {
        self.anchor = select.then(|| self.anchor.unwrap_or(self.caret));
        self.caret = self.near(to);
        self.did = None;
    }

    pub fn select_all(&mut self) {
        (self.anchor, self.caret) = (Some(0), self.text.len());
        self.did = None;
    }

    /// The word at `at`, as a double click selects it.
    pub fn select_word(&mut self, at: usize) {
        let words = self.text.split_word_bound_indices();
        let found = words
            .map(|(i, w)| (i, i + w.len()))
            .find(|(from, to)| (*from..*to).contains(&at) && !self.text[*from..*to].contains('\n'));
        let (from, to) = found.unwrap_or((at, at));
        (self.anchor, self.caret) = (Some(from), to);
        self.did = None;
    }

    pub fn step(&mut self, to: To, select: bool) {
        // an arrow with a selection goes to its end, not past it
        if let Some((from, end)) = self.selection().filter(|_| !select) {
            match to {
                To::Back => return self.place(from, false),
                To::On => return self.place(end, false),
                _ => {}
            }
        }
        self.place(self.reach(to), select);
    }

    fn reach(&self, to: To) -> usize {
        let (before, after) = self.text.split_at(self.caret);
        match to {
            To::Back => self.caret - before.graphemes(true).next_back().map_or(0, str::len),
            To::On => self.caret + after.graphemes(true).next().map_or(0, str::len),
            To::WordBack => {
                let mut words = before.split_word_bound_indices().rev();
                words.find(|(_, w)| !w.trim().is_empty()).map_or(0, |w| w.0)
            }
            To::WordOn => {
                let mut words = after.split_word_bound_indices();
                let end = words.find(|(_, w)| !w.trim().is_empty());
                self.caret + end.map_or(after.len(), |(i, w)| i + w.len())
            }
            To::Start => 0,
            To::End => self.text.len(),
        }
    }

    /// The nearest place at or before `to` where a letter starts.
    fn near(&self, to: usize) -> usize {
        let mut at = to.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn change(&mut self, did: Did) {
        // one undo takes back a run of letters, not each of them
        if self.did != Some(did) || did == Did::Other {
            self.undo.push((self.text.clone(), self.caret));
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
        }
        self.did = Some(did);
        self.redo.clear();
    }

    fn cut_selection(&mut self) -> bool {
        let Some((from, to)) = self.selection() else {
            self.anchor = None;
            return false;
        };
        self.text.replace_range(from..to, "");
        (self.caret, self.anchor) = (from, None);
        true
    }

    /// Write `text` at the caret, over the selection. What could not be seen
    /// is left out: the box shows all that will be sent.
    pub fn insert(&mut self, text: &str) {
        let text = clean(text);
        let held = self.selection().map_or(0, |(a, b)| b - a);
        let mut room = (MAX_TEXT + held)
            .saturating_sub(self.text.len())
            .min(text.len());
        while !text.is_char_boundary(room) {
            room -= 1;
        }
        let text = &text[..room];
        if text.is_empty() {
            return;
        }
        let letter = text.chars().nth(1).is_none() && !text.trim().is_empty();
        self.change(match letter && held == 0 {
            true => Did::Typed,
            false => Did::Other,
        });
        self.cut_selection();
        self.text.insert_str(self.caret, text);
        self.caret += text.len();
    }

    /// Erase the selection, or from the caret to where `to` leads.
    pub fn erase(&mut self, to: To) {
        if self.selection().is_some() {
            self.change(Did::Other);
            self.cut_selection();
            return;
        }
        let other = self.reach(to);
        let (from, end) = (other.min(self.caret), other.max(self.caret));
        if from == end {
            return;
        }
        self.change(Did::Erased);
        self.text.replace_range(from..end, "");
        (self.caret, self.anchor) = (from, None);
    }

    /// Ctrl+Z, or Ctrl+Y for `again`.
    pub fn undo(&mut self, again: bool) {
        let (from, to) = match again {
            false => (&mut self.undo, &mut self.redo),
            true => (&mut self.redo, &mut self.undo),
        };
        if let Some((text, caret)) = from.pop() {
            to.push((std::mem::replace(&mut self.text, text), self.caret));
            (self.caret, self.anchor, self.did) = (caret, None, None);
        }
    }

    /// The line of the caret, and the byte of that line it stands at.
    pub fn line_of(&self, at: usize) -> (usize, usize) {
        let before = &self.text[..at];
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        (before.matches('\n').count(), at - start)
    }

    /// The byte at which line `line` starts.
    pub fn line_start(&self, line: usize) -> usize {
        let mut ends = self.text.match_indices('\n').map(|(i, _)| i + 1);
        match line {
            0 => 0,
            n => ends.nth(n - 1).unwrap_or(self.text.len()),
        }
    }

    /// Does the line of the caret run right to left?
    pub fn rtl_line(&self) -> bool {
        let (line, _) = self.line_of(self.caret);
        starts_rtl(self.text.split('\n').nth(line).unwrap_or(""))
    }
}

/// An empty line starts where the interface's own lines start.
pub fn starts_rtl(line: &str) -> bool {
    let first = line.chars().find(|c| c.is_alphabetic());
    first.map_or_else(crate::lang::rtl, crate::render::is_rtl)
}

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            '\n' | '\u{85}' | '\u{2028}' | '\u{2029}' | '\u{b}' | '\u{c}' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() || crate::link::is_forbidden_in_path(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// One cluster of a shaped line: its bytes, and its place on the row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub from: usize,
    pub to: usize,
    pub x: f32,
    pub w: f32,
    pub rtl: bool,
}

/// One row of a shaped line: a long line goes on in the next.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Which line of the text it is a part of.
    pub line: usize,
    pub rtl: bool,
    /// From left to right.
    pub glyphs: Vec<Glyph>,
}

impl Line {
    /// Where the caret stands before byte `at`, when this row has it.
    fn caret(&self, at: usize, width: f32) -> Option<f32> {
        if self.glyphs.is_empty() {
            return (at == 0).then_some(if self.rtl { width } else { 0.0 });
        }
        let edge = |g: &Glyph, end: bool| if end != g.rtl { g.x + g.w } else { g.x };
        // after the letter before it: where the next one typed will go
        if let Some(g) = self.glyphs.iter().find(|g| g.to == at) {
            return Some(edge(g, true));
        }
        if let Some(g) = self.glyphs.iter().find(|g| g.from == at) {
            return Some(edge(g, false));
        }
        // inside a ligature: its part of the way
        let g = self.glyphs.iter().find(|g| g.from < at && at < g.to)?;
        let part = g.w * (at - g.from) as f32 / (g.to - g.from) as f32;
        Some(if g.rtl { g.x + g.w - part } else { g.x + part })
    }

    /// The byte of the line nearest to `x`.
    fn at(&self, x: f32) -> usize {
        let Some(first) = self.glyphs.first() else {
            return 0;
        };
        let last = self.glyphs.last().unwrap_or(first);
        let g = match x {
            x if x <= first.x => first,
            x if x >= last.x + last.w => last,
            x => (self.glyphs.iter()).find(|g| x < g.x + g.w).unwrap_or(last),
        };
        let right = x > g.x + g.w / 2.0;
        if right != g.rtl {
            g.to
        } else {
            g.from
        }
    }
}

/// The row and the place on it of byte `at` of line `line`. Where a long line
/// was broken, the start of the next row.
pub fn caret_at(rows: &[Line], line: usize, at: usize, width: f32) -> (usize, f32) {
    let mut found = (0, 0.0);
    for (i, row) in rows.iter().enumerate().filter(|(_, r)| r.line == line) {
        // a blank where the line was broken may not be on any row: then the
        // end of the last letter before it
        let end = row.glyphs.iter().map(|g| g.to).max();
        let end = end.filter(|end| *end < at);
        if let Some(x) = row.caret(end.unwrap_or(at), width) {
            found = (i, x);
        }
    }
    found
}

/// The line and the byte of it under `(x, row)`.
pub fn place_at(rows: &[Line], row: usize, x: f32) -> (usize, usize) {
    let row = rows.get(row).or(rows.last());
    row.map_or((0, 0), |row| (row.line, row.at(x)))
}

/// Where everything in the box is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Geo {
    pub card: Rect,
    pub head: Rect,
    pub close: Rect,
    /// This pane, and every pane. Empty in a tab with one pane.
    pub to: [Rect; 2],
    /// The field and, inside it, its text.
    pub field: Rect,
    pub text: Rect,
    pub row: i32,
    pub send: Rect,
    pub foot: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Close,
    /// Send to every pane, or to this one alone.
    All(bool),
    Send,
    Text,
    Card,
}

impl Geo {
    /// `None` off the card: the terminal behind it goes on as it was.
    pub fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        let on = |r: Rect| r.2 > 0 && crate::render::rect_hit(r, x, y);
        if !on(self.card) {
            return None;
        }
        let parts = [
            (self.close, Hit::Close),
            (self.to[0], Hit::All(false)),
            (self.to[1], Hit::All(true)),
            (self.send, Hit::Send),
            (self.field, Hit::Text),
        ];
        let part = parts.into_iter().find(|(r, _)| on(*r));
        Some(part.map_or(Hit::Card, |(_, hit)| hit))
    }

    pub fn fits(&self) -> usize {
        (self.text.3 / self.row.max(1)).max(1) as usize
    }
}

/// The box while it is open, and its text while it is not.
#[derive(Default)]
pub struct Compose {
    pub open: bool,
    pub draft: Draft,
    /// Every pane of the tab, and not the focused one alone.
    pub all: bool,
    /// How many panes that is.
    pub panes: usize,
    pub geo: Geo,
    pub hover: Option<Hit>,
    /// The first row in the field.
    pub top: usize,
    /// The pointer is selecting.
    pub dragging: bool,
    /// The last press in the field, to tell a double one.
    pub pressed: Option<(std::time::Instant, usize)>,
    /// Where up and down keep to, while only they are pressed.
    pub aim: Option<f32>,
    /// The caret moved: bring its row into view.
    pub follow: bool,
}

impl Compose {
    /// Show as much of `count` rows as there is room for, the caret's row
    /// among them once it has moved.
    pub fn settle(&mut self, count: usize, caret: usize) {
        let fits = self.geo.fits();
        if std::mem::take(&mut self.follow) {
            self.top = self.top.min(caret).max((caret + 1).saturating_sub(fits));
        }
        self.top = self.top.min(count.saturating_sub(fits));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str) -> Draft {
        let mut d = Draft::default();
        d.insert(text);
        d
    }

    #[test]
    fn the_caret_steps_over_letters_with_their_marks_and_over_words() {
        let mut d = draft("مُدّ 👨‍👩‍👧 end");
        d.step(To::WordBack, false);
        assert_eq!(&d.text()[d.caret()..], "end");
        d.step(To::Back, false);
        d.step(To::Back, false);
        assert_eq!(&d.text()[d.caret()..], "👨‍👩‍👧 end");
        d.step(To::Start, false);
        d.step(To::On, false);
        assert_eq!(&d.text()[..d.caret()], "مُ");
        d.step(To::WordOn, true);
        assert_eq!(d.selected(), "دّ");
    }

    #[test]
    fn what_is_typed_takes_the_place_of_the_selection() {
        let mut d = draft("one two");
        d.step(To::WordBack, true);
        d.insert("2");
        assert_eq!(d.text(), "one 2");
        d.select_all();
        d.erase(To::Back);
        assert_eq!(d.text(), "");
        d.undo(false);
        assert_eq!(d.text(), "one 2");
        d.select_word(1);
        assert_eq!(d.selected(), "one");
        d.step(To::On, false);
        assert_eq!((d.caret(), d.selected()), (3, ""));
    }

    #[test]
    fn one_undo_takes_back_a_run_of_letters() {
        let mut d = draft("git ");
        for c in ["d", "i", "f", "f"] {
            d.insert(c);
        }
        d.erase(To::Back);
        d.erase(To::Back);
        assert_eq!(d.text(), "git di");
        d.undo(false);
        assert_eq!(d.text(), "git diff");
        d.undo(false);
        assert_eq!(d.text(), "git ");
        d.undo(true);
        assert_eq!(d.text(), "git diff");
        d.insert("!");
        d.undo(true);
        assert_eq!(
            d.text(),
            "git diff!",
            "a new letter ends what can be redone"
        );
    }

    #[test]
    fn nothing_unseen_gets_into_the_box() {
        let d = draft("a\r\nb\rc\td\x1b[201~\u{202e}e\x07");
        assert_eq!(d.text(), "a\nb\nc    d[201~e");
        let d = draft(&"ا".repeat(MAX_TEXT));
        assert!(d.text().len() <= MAX_TEXT && d.text().len() > MAX_TEXT - 2);
    }

    #[test]
    fn lines_are_counted_from_the_text() {
        let mut d = draft("ab\n\nمرحبا");
        assert_eq!(d.line_of(1), (0, 1));
        assert_eq!(d.line_of(3), (1, 0));
        assert_eq!(d.line_of(6), (2, 2));
        assert_eq!([0, 1, 2, 9].map(|l| d.line_start(l)), [0, 3, 4, 14]);
        assert!(d.rtl_line());
        d.place(0, false);
        assert!(!d.rtl_line());
    }

    /// `abابcd` as it stands on a row: Latin, Arabic turned, Latin.
    fn mixed() -> Line {
        let g = |from, to, x, rtl| Glyph {
            from,
            to,
            x,
            w: 10.0,
            rtl,
        };
        Line {
            line: 0,
            rtl: false,
            glyphs: vec![
                g(0, 1, 0.0, false),
                g(1, 2, 10.0, false),
                g(4, 6, 20.0, true),
                g(2, 4, 30.0, true),
                g(6, 7, 40.0, false),
            ],
        }
    }

    #[test]
    fn the_caret_stands_after_the_letter_before_it() {
        let row = mixed();
        let x = |at| row.caret(at, 99.0).unwrap();
        assert_eq!([0, 1, 2].map(x), [0.0, 10.0, 20.0]);
        // after the first Arabic letter is its left side
        assert_eq!([4, 6, 7].map(x), [30.0, 20.0, 50.0]);
        assert_eq!(x(3), 35.0, "half of a letter of two bytes");
    }

    #[test]
    fn a_click_lands_beside_the_letter_it_touched() {
        let row = mixed();
        assert_eq!(row.at(-5.0), 0);
        assert_eq!(row.at(3.0), 0);
        assert_eq!(row.at(8.0), 1);
        // the right half of an Arabic letter is where it starts
        assert_eq!(row.at(38.0), 2);
        assert_eq!(row.at(32.0), 4);
        assert_eq!(row.at(500.0), 7);
    }

    #[test]
    fn a_broken_line_has_its_caret_at_the_start_of_the_next_row() {
        let glyph = |from, x| Glyph {
            from,
            to: from + 1,
            x,
            w: 10.0,
            rtl: false,
        };
        let row = |glyphs| Line {
            line: 0,
            rtl: false,
            glyphs,
        };
        let rows = [
            row(vec![glyph(0, 0.0), glyph(1, 10.0)]),
            row(vec![glyph(2, 0.0)]),
            Line {
                line: 1,
                rtl: true,
                glyphs: Vec::new(),
            },
        ];
        assert_eq!(caret_at(&rows, 0, 1, 99.0), (0, 10.0));
        assert_eq!(caret_at(&rows, 0, 2, 99.0), (1, 0.0));
        assert_eq!(caret_at(&rows, 1, 0, 99.0), (2, 99.0));
        assert_eq!(place_at(&rows, 1, 50.0), (0, 3));
        assert_eq!(place_at(&rows, 9, 50.0), (1, 0));
    }

    #[test]
    fn the_field_follows_the_caret_and_not_the_wheel() {
        let mut c = Compose::default();
        c.geo.text = (0, 0, 100, 60);
        c.geo.row = 20;
        c.follow = true;
        c.settle(10, 9);
        assert_eq!(c.top, 7);
        c.top = 2;
        c.settle(10, 9);
        assert_eq!(c.top, 2, "scrolled by hand");
        c.follow = true;
        c.settle(10, 1);
        assert_eq!(c.top, 1);
        c.settle(2, 1);
        assert_eq!(c.top, 0);
    }
}
