//! Rows remembered by number (prompts, command marks and their output, where
//! Claude started, when lines arrived) across a resize. A row's number counts every row above it, so lines that
//! wrap anew move it, and so do rows a full scrollback drops on the way.
//!
//! A place is kept as whole lines above the cursor's line and cells into that
//! line. Neither changes when a line is wrapped at another width.

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};

use crate::term::SessionMeta;

/// Row in the whole history, and column.
type Point = (u64, usize);

#[derive(Clone, Copy)]
enum Place {
    /// `up` whole lines above the cursor's, `cells` into it.
    Line { up: usize, cells: usize },
    /// Rows under the cursor.
    Below(i64),
    /// Dropped from the scrollback before: nothing shows it, so it stays.
    Gone,
}

/// The places a pane remembers, taken before a resize.
pub struct Places {
    /// The cursor's row when only the height changes: all rows move as one.
    cursor: Option<i64>,
    places: Vec<Place>,
}

impl Places {
    pub fn before(meta: &mut SessionMeta, grid: &Grid<Cell>, reflow: bool) -> Self {
        let top = top(grid, meta.evicted);
        let mut points = Vec::new();
        each_point(meta, |point| {
            points.push(point);
            Some(point)
        });
        Self {
            cursor: (!reflow).then_some(top + grid.cursor.point.line.0 as i64),
            places: if reflow {
                find(grid, top, &points)
            } else {
                Vec::new()
            },
        }
    }

    /// Point `meta` at the same text again. What the resize dropped from the
    /// scrollback is forgotten.
    pub fn after(self, meta: &mut SessionMeta, grid: &Grid<Cell>) {
        let top = top(grid, meta.evicted);
        let cursor = top + grid.resized_cursor_line().0 as i64;
        if let Some(before) = self.cursor {
            let by = cursor - before;
            if by != 0 {
                let moved = |abs: u64| u64::try_from(abs as i64 + by).ok();
                each_point(meta, |(abs, col)| Some((moved(abs)?, col)));
            }
            return;
        }
        let mut found = resolve(grid, top, &self.places).into_iter();
        each_point(meta, |old| match found.next()? {
            Found::At(point) => Some(point),
            Found::Same => Some(old),
            Found::Dropped => None,
        });
    }
}

/// Every remembered place, always in the same order. `None` forgets it.
fn each_point(meta: &mut SessionMeta, mut f: impl FnMut(Point) -> Option<Point>) {
    meta.marks.retain_mut(|mark| {
        let row = f((mark.abs, 0));
        mark.out = mark.out.and_then(|out| f((out, 0))).map(|(abs, _)| abs);
        mark.abs = row.map_or(mark.abs, |(abs, _)| abs);
        row.is_some()
    });
    if let Some(at) = meta.prompt_abs.zip(meta.prompt_col) {
        (meta.prompt_abs, meta.prompt_col) = f(at).unzip();
    }
    if let Some(at) = meta.unproven_prompt {
        meta.unproven_prompt = f(at);
    }
    if let Some((abs, typed)) = meta.agent_typed.take() {
        meta.agent_typed = f((abs, 0)).map(|(abs, _)| (abs, typed));
    }
    if let Some(abs) = meta.clean_claude_after {
        meta.clean_claude_after = f((abs, 0)).map(|(abs, _)| abs);
    }
    if let Some(abs) = meta.claude_from_abs {
        // rows dropped from under it: Claude's are all that is left
        meta.claude_from_abs = Some(f((abs, 0)).map_or(meta.evicted, |(abs, _)| abs));
    }
    // what triggers have not read yet starts here
    meta.new_lines.to = f((meta.new_lines.to, 0)).map_or(meta.evicted, |(abs, _)| abs);
    (meta.line_times).follow(meta.evicted, |abs| f((abs, 0)).map(|(abs, _)| abs));
}

/// The number of the screen's first row.
fn top(grid: &Grid<Cell>, evicted: u64) -> i64 {
    evicted as i64 + grid.history_size() as i64
}

/// The cells of a row that goes on in the next one. `None`: the line ends here.
fn wrapped_cells(grid: &Grid<Cell>, line: i32) -> Option<usize> {
    let row = &grid[Line(line)];
    let end = row.wrap_end()?;
    // the blank before a wide letter that did not fit is not the line's
    let spacer = row[Column(end - 1)]
        .flags
        .contains(Flags::LEADING_WIDE_CHAR_SPACER);
    Some(end - usize::from(spacer))
}

/// First row of each whole line, from the cursor's line up, and the last row
/// of it that is not below the cursor.
fn lines_up(grid: &Grid<Cell>, cursor: i32) -> impl Iterator<Item = (i32, i32)> + '_ {
    let first = -(grid.history_size() as i32);
    let mut end = cursor;
    std::iter::from_fn(move || {
        if end < first {
            return None;
        }
        let mut start = end;
        while start > first && wrapped_cells(grid, start - 1).is_some() {
            start -= 1;
        }
        let line = (start, end);
        end = start - 1;
        Some(line)
    })
}

fn find(grid: &Grid<Cell>, top: i64, points: &[Point]) -> Vec<Place> {
    let cursor = grid.cursor.point.line.0;
    let mut places = vec![Place::Gone; points.len()];
    let mut left = Vec::new();
    for (i, &(abs, col)) in points.iter().enumerate() {
        let row = abs as i64 - top;
        if row > cursor as i64 {
            places[i] = Place::Below(row - cursor as i64);
        } else if row >= -(grid.history_size() as i64) {
            left.push((row as i32, col, i));
        }
    }
    left.sort_unstable();
    for (up, (start, _)) in lines_up(grid, cursor).enumerate() {
        if left.is_empty() {
            break;
        }
        while let Some((row, col, i)) = left.pop_if(|&mut (row, ..)| row >= start) {
            let above: usize = (start..row).filter_map(|r| wrapped_cells(grid, r)).sum();
            let cells = above + col;
            places[i] = Place::Line { up, cells };
        }
    }
    places
}

enum Found {
    At(Point),
    Same,
    Dropped,
}

fn resolve(grid: &Grid<Cell>, top: i64, places: &[Place]) -> Vec<Found> {
    let cursor = grid.resized_cursor_line().0;
    let mut found = Vec::with_capacity(places.len());
    let mut left = Vec::new();
    for (i, &place) in places.iter().enumerate() {
        found.push(match place {
            Place::Below(rows) => Found::At(((top + cursor as i64 + rows).max(0) as u64, 0)),
            Place::Gone => Found::Same,
            Place::Line { up, cells } => {
                left.push((std::cmp::Reverse(up), cells, i));
                Found::Dropped
            }
        });
    }
    left.sort_unstable();
    // The oldest line of a full scrollback may have lost its first rows, and
    // then no place in it can be told.
    let history = grid.history_size();
    let cut = (history > 0 && history == grid.history_limit()).then_some(-(history as i32));
    for (at, (start, end)) in lines_up(grid, cursor).enumerate() {
        if left.is_empty() || Some(start) == cut {
            break;
        }
        while let Some((_, mut cells, i)) = left.pop_if(|(up, ..)| up.0 == at) {
            let mut row = start;
            while row < end {
                match wrapped_cells(grid, row) {
                    Some(width) if cells >= width => cells -= width,
                    _ => break,
                }
                row += 1;
            }
            // past the last cell where the line ends there: input that has not begun
            let col = cells.min(grid.columns());
            found[i] = Found::At(((top + row as i64).max(0) as u64, col));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{CmdMark, TermSize};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, rows: usize, history: usize) -> Term<VoidListener> {
        let config = Config {
            scrolling_history: history,
            ..Config::default()
        };
        Term::new(config, &TermSize { cols, rows }, VoidListener)
    }

    fn resize(t: &mut Term<VoidListener>, meta: &mut SessionMeta, cols: usize, rows: usize) {
        let reflow = cols != t.primary_grid().columns();
        let places = Places::before(meta, t.primary_grid(), reflow);
        t.resize(TermSize { cols, rows });
        places.after(meta, t.primary_grid());
    }

    /// The letter at a remembered place.
    fn letter(t: &Term<VoidListener>, meta: &SessionMeta, (abs, col): Point) -> char {
        let line = abs as i64 - top(t.primary_grid(), meta.evicted);
        t.primary_grid()[Line(line as i32)][Column(col)].c
    }

    fn mark(abs: u64) -> CmdMark {
        CmdMark {
            abs,
            exit: None,
            out: None,
            cmd: "".into(),
        }
    }

    /// Lines of many lengths, wide letters among them. Each starts with a
    /// letter of its own, and must still do so after every size.
    #[test]
    fn a_remembered_row_keeps_its_text_at_every_width() {
        for history in [500, 12] {
            let mut t = term(40, 8, history);
            let mut p: Processor = Processor::new();
            let mut meta = SessionMeta::default();
            let mut want = Vec::new();
            for i in 0..26u8 {
                let grid = t.primary_grid();
                let row = top(grid, 0) + grid.cursor.point.line.0 as i64;
                if history == 500 || i > 18 {
                    meta.marks.push(mark(row as u64));
                    want.push((b'A' + i) as char);
                }
                let rest = "x你".repeat(i as usize * 7 % 30);
                let line = format!("{}{rest}\r\n", (b'A' + i) as char);
                p.advance(&mut t, line.as_bytes());
            }
            // what fell out of the short scrollback was not counted here
            if history == 12 {
                let grid = t.primary_grid();
                let at = |c: char| {
                    (-(grid.history_size() as i32)..8)
                        .find(|&r| grid[Line(r)][Column(0)].c == c)
                        .map(|r| (top(grid, 0) + r as i64) as u64)
                };
                let marks: Vec<_> = want.iter().map(|&c| (c, at(c))).collect();
                want = marks
                    .iter()
                    .filter(|m| m.1.is_some())
                    .map(|m| m.0)
                    .collect();
                meta.marks = marks.iter().filter_map(|m| m.1).map(mark).collect();
                assert!(!want.is_empty());
            }
            p.advance(&mut t, b"C:\\some\\folder>#git st");
            let grid = t.primary_grid();
            let row = top(grid, 0) + grid.cursor.point.line.0 as i64;
            meta.unproven_prompt = Some((row as u64, 15));
            for (cols, rows) in [
                (17, 8),
                (9, 8),
                (9, 4),
                (31, 4),
                (31, 12),
                (12, 5),
                (80, 5),
                (40, 8),
            ] {
                resize(&mut t, &mut meta, cols, rows);
                let got: Vec<char> = (meta.marks.iter())
                    .map(|m| letter(&t, &meta, (m.abs, 0)))
                    .collect();
                assert!(want.ends_with(&got), "{cols}x{rows}: {got:?} of {want:?}");
                if history == 500 {
                    assert_eq!(got, want, "{cols}x{rows}");
                }
                let at = meta.unproven_prompt.expect("the prompt is on the screen");
                assert_eq!(letter(&t, &meta, at), '#', "{cols}x{rows}");
            }
        }
    }

    /// The fault as it was seen: a long line above the prompt wraps, and the
    /// branch stayed on the row where the prompt had been.
    #[test]
    fn the_prompt_goes_down_with_the_lines_that_wrap_above_it() {
        let mut t = term(40, 10, 100);
        let mut p: Processor = Processor::new();
        let mut meta = SessionMeta::default();
        let text = format!("{}\r\n{}\r\nC:\\>", "a".repeat(35), "b".repeat(35));
        p.advance(&mut t, text.as_bytes());
        meta.unproven_prompt = Some((2, 4));
        meta.claude_from_abs = Some(3);
        resize(&mut t, &mut meta, 20, 10);
        assert_eq!(meta.unproven_prompt, Some((4, 4)));
        assert_eq!(meta.claude_from_abs, Some(5), "the row under the cursor");
        resize(&mut t, &mut meta, 40, 10);
        assert_eq!(meta.unproven_prompt, Some((2, 4)));
    }

    /// A lower pane with a full scrollback drops rows, and no count says so.
    #[test]
    fn a_lower_pane_with_a_full_scrollback_keeps_its_prompt() {
        let mut t = term(20, 10, 5);
        let mut p: Processor = Processor::new();
        let mut meta = SessionMeta::default();
        let text = format!("{}#", "x\r\n".repeat(30));
        p.advance(&mut t, text.as_bytes());
        meta.unproven_prompt = Some((14, 0));
        meta.marks.push(mark(14));
        resize(&mut t, &mut meta, 20, 4);
        let at = meta.unproven_prompt.unwrap();
        assert_eq!((letter(&t, &meta, at), meta.marks[0].abs), ('#', at.0));
    }

    /// Text under the cursor wraps and pushes the cursor's own line off the
    /// screen, where the terminal holds the cursor at the top.
    #[test]
    fn a_cursor_held_at_the_top_does_not_shift_the_places() {
        let mut t = term(20, 6, 100);
        let mut p: Processor = Processor::new();
        let mut meta = SessionMeta::default();
        let mut text = String::from("P\r\n#");
        for _ in 0..4 {
            text.push_str(&format!("\r\n{}", "x".repeat(20)));
        }
        text.push_str("\x1b[2;2H");
        p.advance(&mut t, text.as_bytes());
        meta.marks.push(mark(0));
        meta.unproven_prompt = Some((1, 0));
        resize(&mut t, &mut meta, 7, 6);
        assert_eq!(t.primary_grid().cursor.point.line.0, 0);
        let at = meta.unproven_prompt.unwrap();
        assert_eq!(letter(&t, &meta, at), '#');
        assert_eq!(letter(&t, &meta, (meta.marks[0].abs, 0)), 'P');
    }

    /// A prompt as wide as the new pane: what is typed begins after its last
    /// letter, not on it.
    #[test]
    fn input_after_a_prompt_that_fills_the_row_begins_after_it() {
        let mut t = term(20, 6, 100);
        let mut p: Processor = Processor::new();
        let mut meta = SessionMeta::default();
        p.advance(&mut t, b"C:\\repo>");
        meta.unproven_prompt = Some((0, 8));
        meta.clean_claude_after = Some(1);
        resize(&mut t, &mut meta, 8, 6);
        assert_eq!(meta.unproven_prompt, Some((0, 8)));
        assert_eq!(meta.clean_claude_after, Some(1));
        resize(&mut t, &mut meta, 20, 6);
        assert_eq!(meta.unproven_prompt, Some((0, 8)));
    }
}
