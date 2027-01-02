//! Claude's rows, once Claude has gone.
//!
//! Claude Code writes Arabic in visual order and the painter restores it for
//! as long as Claude runs (`bidi.rs`). The shell that follows writes logical
//! order, so restoration ends with the program, and the rows Claude left
//! above the prompt would then read backwards. [`settle`] rewrites those rows
//! into logical order in the grid, once, when the prompt comes back: drawing,
//! copy, search, the screen reader and the export then need no memory of who
//! wrote which row.
//!
//! [`TuiSplit`] is the field rule the painter uses for a row laid out in
//! columns. Both sides take it from here, because a row has to be settled in
//! the same pieces it was restored in.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::{Color, NamedColor};

/// One cell as the field rule sees it.
#[derive(Clone, Copy)]
pub(crate) struct FieldCell {
    pub col: usize,
    pub w: usize,
    pub c: char,
    /// A blank here can part two fields. In a row of Claude's only one with
    /// the pane's own background does.
    pub plain: bool,
}

/// Where the fields of a TUI row are.
pub(crate) struct TuiSplit {
    prompt_col: Option<usize>,
    /// The prompt is followed by a nonbreaking space: Claude's input box.
    pub logical_prompt: bool,
    /// The row is in the input box: its text starts here and is one field up
    /// to a border, because Claude reordered it as one line.
    text_col: Option<usize>,
}

impl TuiSplit {
    /// `boxed` says the row is known to belong to the input box. Its first row
    /// tells by itself, the ones it wraps to do not.
    pub fn new(n: usize, at: impl Fn(usize) -> FieldCell, claude: bool, boxed: bool) -> Self {
        // A box's left border may come first (`│ > …`, `╰─❯`). Claude's own
        // prompt row is left as it was: its logical-prompt mapping keys on it.
        let prompt_col = (0..n)
            .map(&at)
            .find(|c| c.c != ' ' && (claude || !matches!(c.c, '\u{2500}'..='\u{257f}')))
            .filter(|c| matches!(c.c, '>' | '❯' | '›'))
            .map(|c| c.col);
        let logical_prompt = claude
            && prompt_col
                .is_some_and(|col| (0..n).map(&at).any(|c| c.col == col + 1 && c.c == '\u{a0}'));
        Self {
            prompt_col,
            logical_prompt,
            text_col: (boxed || (logical_prompt && prompt_col == Some(0))).then_some(2),
        }
    }

    fn border(&self, c: FieldCell) -> bool {
        Some(c.col) == self.prompt_col
            || (self.logical_prompt && self.prompt_col.is_some_and(|col| c.col == col + 1))
            || matches!(c.c, '\u{2500}'..='\u{259f}' | '\u{e000}'..='\u{f8ff}')
    }

    /// The piece that starts at cell `i`: its end, and whether it is a text
    /// field. A blank or a border is a piece of one cell.
    pub fn piece(&self, i: usize, n: usize, at: impl Fn(usize) -> FieldCell) -> (usize, bool) {
        let first = at(i);
        if self.text_col == Some(first.col) {
            let end = (i + 1..n).find(|&k| self.border(at(k))).unwrap_or(n);
            return (end, true);
        }
        let gap = first.c == ' ' && !(self.logical_prompt && i > 0 && at(i - 1).c == '\u{a0}');
        if gap || self.border(first) {
            return (i + 1, false);
        }
        let mut prev = first;
        let mut end = i + 1;
        while end < n {
            let c = at(end);
            if self.border(c)
                || c.col != prev.col + prev.w
                || (c.c == ' '
                    && c.plain
                    && end + 1 < n
                    && at(end + 1).c == ' '
                    && at(end + 1).plain)
            {
                break;
            }
            prev = c;
            end += 1;
        }
        (end, true)
    }
}

/// Put the rows from `first` up to and excluding `end` into logical order.
/// Rows with no right-to-left letter are not touched.
pub(crate) fn settle<T: EventListener>(t: &mut Term<T>, first: Line, end: Line) {
    let mut line = first.max(t.topmost_line());
    let end = end.min(Line(t.screen_lines() as i32));
    while line < end {
        settle_row(t, line);
        line += 1;
    }
}

fn settle_row<T: EventListener>(t: &mut Term<T>, line: Line) {
    let cols = t.columns();
    let row = &t.grid()[line];
    if !(0..cols).any(|c| crate::bidi::is_rtl_script(row[Column(c)].c)) {
        return;
    }
    let mut cells: Vec<FieldCell> = Vec::with_capacity(cols);
    for col in 0..cols {
        let cell = &row[Column(col)];
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        cells.push(FieldCell {
            col,
            w: 1 + usize::from(cell.flags.contains(Flags::WIDE_CHAR)),
            c: if cell.flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            },
            plain: cell.bg == Color::Named(NamedColor::Background)
                && !cell.flags.contains(Flags::INVERSE),
        });
    }
    while cells.last().is_some_and(|c| c.c == ' ') {
        cells.pop();
    }
    let n = cells.len();
    // A table row was laid out as a whole and is undone as a whole.
    if cells.iter().filter(|c| c.c == '│').count() > 2 {
        let top = t.topmost_line().0;
        let count = t.screen_lines() as i32 - top;
        let rule = crate::bidi_table::nearest_rule(count as usize, (line.0 - top) as usize, |i| {
            let row = &t.grid()[Line(top + i as i32)];
            (0..cols).map(|col| (col, row[Column(col)].c))
        });
        let chars: Vec<char> = cells.iter().map(|c| c.c).collect();
        if let Some(order) = crate::bidi_table::logical_order(&chars, &rule) {
            permute(t, line, &cells, &order);
            return;
        }
    }
    let at = |i: usize| cells[i];
    if !crate::render::tui_path_at(n, |i| (cells[i].col, cells[i].w, cells[i].c), true, false) {
        reorder(t, line, &cells);
        return;
    }
    let split = TuiSplit::new(n, at, true, false);
    let mut i = 0;
    while i < n {
        let (end, field) = split.piece(i, n, at);
        if field {
            reorder(t, line, &cells[i..end]);
        }
        i = end;
    }
}

/// Move the cells of one restored piece into logical order. A cell keeps its
/// colors, its marks and its spacer; the soft-wrap flag belongs to the
/// column, not to the letter in it.
fn reorder<T: EventListener>(t: &mut Term<T>, line: Line, cells: &[FieldCell]) {
    // as the painter does: blanks after the text are no part of the line
    let len = cells.iter().rposition(|c| c.c != ' ').map_or(0, |i| i + 1);
    if len == 0 {
        return;
    }
    let cells = &cells[..len];
    let row = &t.grid()[line];
    let mut text = String::new();
    let mut owner = Vec::new();
    for (i, cell) in cells.iter().enumerate() {
        text.push(cell.c);
        owner.push(Some(i));
        for &mark in row[Column(cell.col)].zerowidth().into_iter().flatten() {
            text.push(mark);
            owner.push(None);
        }
    }
    let Some((_, order)) = crate::bidi::restore_field_map(&text, cells[0].col) else {
        return;
    };
    let order: Vec<usize> = order.into_iter().filter_map(|i| owner[i]).collect();
    permute(t, line, cells, &order);
}

/// Put `cells`, which follow one another in `line`, into `order`.
fn permute<T: EventListener>(t: &mut Term<T>, line: Line, cells: &[FieldCell], order: &[usize]) {
    if order.len() != cells.len() || order.is_sorted() {
        return;
    }
    let row = &t.grid()[line];
    let mut moved: Vec<Cell> = Vec::new();
    for &i in order {
        let from = cells[i];
        for col in from.col..from.col + from.w {
            let mut cell = row[Column(col)].clone();
            cell.flags.remove(Flags::WRAPLINE);
            moved.push(cell);
        }
    }
    let start = cells[0].col;
    let row = &mut t.grid_mut()[line];
    for (i, mut cell) in moved.into_iter().enumerate() {
        let slot = &mut row[Column(start + i)];
        cell.flags |= slot.flags & Flags::WRAPLINE;
        *slot = cell;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, text: &str) -> Term<VoidListener> {
        let size = crate::term::TermSize { cols, rows: 6 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, text.as_bytes());
        t
    }

    fn row(t: &Term<VoidListener>, line: i32) -> String {
        let row = &t.grid()[Line(line)];
        let mut out = String::new();
        for c in 0..t.columns() {
            let cell = &row[Column(c)];
            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                out.push(cell.c);
                out.extend(cell.zerowidth().into_iter().flatten());
            }
        }
        out.trim_end().to_string()
    }

    fn settled(text: &str) -> String {
        let mut t = term(40, text);
        settle(&mut t, Line(0), Line(1));
        row(&t, 0)
    }

    #[test]
    fn a_row_of_claudes_becomes_the_text_it_stood_for() {
        for (sent, logical) in [
            ("ملاعلاب ابحرم", "مرحبا بالعالم"),
            ("● test ملاعلاب ابحرم", "● مرحبا بالعالم test"),
            ("❯\u{a0} 45 مث test بتكا", "❯\u{a0}اكتب test ثم 45"),
            ("❯\u{a0}  - ابحرم", "❯\u{a0}مرحبا -"),
            // an empty input box, with Arabic further along the row
            ("❯\u{a0}   │ ابحرم", "❯\u{a0}   │ مرحبا"),
            // English around Arabic: only the Arabic was reversed
            ("read ابحرم in a.txt", "read مرحبا in a.txt"),
            // fields of boxes side by side stay in their columns
            ("│ ابحرم   │ ok │ ملاع   │", "│ مرحبا   │ ok │ عالم   │"),
            // with no padding to say otherwise, it is a table row
            ("│ ابحرم │ ok │ ملاع │", "│ عالم │ ok │ مرحبا │"),
            // a table row Claude mirrored gets its cells and borders back
            ("│ فصو │  نايب │", "│ بيان  │ وصف │"),
            // the digits of a number keep their order
            ("2026 ماع", "عام 2026"),
            ("plain English", "plain English"),
        ] {
            assert_eq!(settled(sent), logical, "{sent:?}");
        }
    }

    /// A row's number goes back to the cell the rule above leaves room for.
    #[test]
    fn a_settled_table_row_keeps_its_borders_under_the_rule() {
        let rows = "├───┼───────┼─────────────┤\r\n│ I │ 10 ىلإ 5 نم │ ريبكت │";
        let mut t = term(40, rows);
        settle(&mut t, Line(0), Line(2));
        assert_eq!(row(&t, 1), "│ I │ تكبير │ من 5 إلى 10 │");
    }

    #[test]
    fn marks_wide_characters_and_colors_move_with_their_letter() {
        // shadda and fatha on the second letter; a wide character; red م
        let t0 = "日 اّبَح\x1b[31mم\x1b[0m";
        let mut t = term(40, t0);
        settle(&mut t, Line(0), Line(1));
        assert_eq!(row(&t, 0), "محبَاّ 日");
        let first = &t.grid()[Line(0)][Column(0)];
        assert_eq!(first.fg, Color::Named(NamedColor::Red));
        let wide = &t.grid()[Line(0)][Column(5)];
        assert!(wide.c == '日' && wide.flags.contains(Flags::WIDE_CHAR));
        assert!(t.grid()[Line(0)][Column(6)]
            .flags
            .contains(Flags::WIDE_CHAR_SPACER));
    }

    #[test]
    fn a_soft_wrap_stays_at_the_end_of_the_row() {
        let mut t = term(8, "ملاع ابحرم");
        assert!(t.grid()[Line(0)][Column(7)].flags.contains(Flags::WRAPLINE));
        settle(&mut t, Line(0), Line(2));
        let flags: Vec<bool> = (0..8)
            .map(|c| t.grid()[Line(0)][Column(c)].flags.contains(Flags::WRAPLINE))
            .collect();
        assert_eq!(
            flags,
            [false, false, false, false, false, false, false, true]
        );
    }

    #[test]
    fn rows_in_history_and_packed_rows_are_settled_too() {
        let mut t = term(40, &format!("ابحرم{}", "\r\n".repeat(9)));
        let top = t.topmost_line();
        assert!(top < Line(0));
        t.grid_mut()[top].pack();
        assert!(t.grid()[top].is_packed());
        settle(&mut t, Line(top.0 - 50), Line(0));
        assert_eq!(row(&t, top.0), "مرحبا");
    }
}
