//! Tests for the Grid.

use super::*;

use crate::term::cell::Cell;

impl GridCell for usize {
    fn is_empty(&self) -> bool {
        *self == 0
    }

    fn reset(&mut self, template: &Self) {
        *self = *template;
    }

    fn flags(&self) -> &Flags {
        unimplemented!();
    }

    fn flags_mut(&mut self) -> &mut Flags {
        unimplemented!();
    }
}

// Scroll up moves lines upward.
#[test]
fn scroll_up() {
    let mut grid = Grid::<usize>::new(10, 1, 0);
    for i in 0..10 {
        grid[Line(i as i32)][Column(0)] = i;
    }

    grid.scroll_up::<usize>(&(Line(0)..Line(10)), 2);

    assert_eq!(grid[Line(0)][Column(0)], 2);
    assert_eq!(grid[Line(0)].occ, 1);
    assert_eq!(grid[Line(1)][Column(0)], 3);
    assert_eq!(grid[Line(1)].occ, 1);
    assert_eq!(grid[Line(2)][Column(0)], 4);
    assert_eq!(grid[Line(2)].occ, 1);
    assert_eq!(grid[Line(3)][Column(0)], 5);
    assert_eq!(grid[Line(3)].occ, 1);
    assert_eq!(grid[Line(4)][Column(0)], 6);
    assert_eq!(grid[Line(4)].occ, 1);
    assert_eq!(grid[Line(5)][Column(0)], 7);
    assert_eq!(grid[Line(5)].occ, 1);
    assert_eq!(grid[Line(6)][Column(0)], 8);
    assert_eq!(grid[Line(6)].occ, 1);
    assert_eq!(grid[Line(7)][Column(0)], 9);
    assert_eq!(grid[Line(7)].occ, 1);
    assert_eq!(grid[Line(8)][Column(0)], 0); // was 0.
    assert_eq!(grid[Line(8)].occ, 0);
    assert_eq!(grid[Line(9)][Column(0)], 0); // was 1.
    assert_eq!(grid[Line(9)].occ, 0);
}

// Scroll down moves lines downward.
#[test]
fn scroll_down() {
    let mut grid = Grid::<usize>::new(10, 1, 0);
    for i in 0..10 {
        grid[Line(i as i32)][Column(0)] = i;
    }

    grid.scroll_down::<usize>(&(Line(0)..Line(10)), 2);

    assert_eq!(grid[Line(0)][Column(0)], 0); // was 8.
    assert_eq!(grid[Line(0)].occ, 0);
    assert_eq!(grid[Line(1)][Column(0)], 0); // was 9.
    assert_eq!(grid[Line(1)].occ, 0);
    assert_eq!(grid[Line(2)][Column(0)], 0);
    assert_eq!(grid[Line(2)].occ, 1);
    assert_eq!(grid[Line(3)][Column(0)], 1);
    assert_eq!(grid[Line(3)].occ, 1);
    assert_eq!(grid[Line(4)][Column(0)], 2);
    assert_eq!(grid[Line(4)].occ, 1);
    assert_eq!(grid[Line(5)][Column(0)], 3);
    assert_eq!(grid[Line(5)].occ, 1);
    assert_eq!(grid[Line(6)][Column(0)], 4);
    assert_eq!(grid[Line(6)].occ, 1);
    assert_eq!(grid[Line(7)][Column(0)], 5);
    assert_eq!(grid[Line(7)].occ, 1);
    assert_eq!(grid[Line(8)][Column(0)], 6);
    assert_eq!(grid[Line(8)].occ, 1);
    assert_eq!(grid[Line(9)][Column(0)], 7);
    assert_eq!(grid[Line(9)].occ, 1);
}

#[test]
fn scroll_down_with_history() {
    let mut grid = Grid::<usize>::new(10, 1, 1);
    grid.increase_scroll_limit(1);
    for i in 0..10 {
        grid[Line(i as i32)][Column(0)] = i;
    }

    grid.scroll_down::<usize>(&(Line(0)..Line(10)), 2);

    assert_eq!(grid[Line(0)][Column(0)], 0); // was 8.
    assert_eq!(grid[Line(0)].occ, 0);
    assert_eq!(grid[Line(1)][Column(0)], 0); // was 9.
    assert_eq!(grid[Line(1)].occ, 0);
    assert_eq!(grid[Line(2)][Column(0)], 0);
    assert_eq!(grid[Line(2)].occ, 1);
    assert_eq!(grid[Line(3)][Column(0)], 1);
    assert_eq!(grid[Line(3)].occ, 1);
    assert_eq!(grid[Line(4)][Column(0)], 2);
    assert_eq!(grid[Line(4)].occ, 1);
    assert_eq!(grid[Line(5)][Column(0)], 3);
    assert_eq!(grid[Line(5)].occ, 1);
    assert_eq!(grid[Line(6)][Column(0)], 4);
    assert_eq!(grid[Line(6)].occ, 1);
    assert_eq!(grid[Line(7)][Column(0)], 5);
    assert_eq!(grid[Line(7)].occ, 1);
    assert_eq!(grid[Line(8)][Column(0)], 6);
    assert_eq!(grid[Line(8)].occ, 1);
    assert_eq!(grid[Line(9)][Column(0)], 7);
    assert_eq!(grid[Line(9)].occ, 1);
}

// Test that GridIterator works.
#[test]
fn test_iter() {
    let assert_indexed = |value: usize, indexed: Option<Indexed<&usize>>| {
        assert_eq!(Some(&value), indexed.map(|indexed| indexed.cell));
    };

    let mut grid = Grid::<usize>::new(5, 5, 0);
    for i in 0..5 {
        for j in 0..5 {
            grid[Line(i)][Column(j)] = i as usize * 5 + j;
        }
    }

    let mut iter = grid.iter_from(Point::new(Line(0), Column(0)));

    assert_eq!(None, iter.prev());
    assert_indexed(1, iter.next());
    assert_eq!(Column(1), iter.point().column);
    assert_eq!(0, iter.point().line);

    assert_indexed(2, iter.next());
    assert_indexed(3, iter.next());
    assert_indexed(4, iter.next());

    // Test line-wrapping.
    assert_indexed(5, iter.next());
    assert_eq!(Column(0), iter.point().column);
    assert_eq!(1, iter.point().line);

    assert_indexed(4, iter.prev());
    assert_eq!(Column(4), iter.point().column);
    assert_eq!(0, iter.point().line);

    // Make sure iter.cell() returns the current iterator position.
    assert_eq!(&4, iter.cell());

    // Test that iter ends at end of grid.
    let mut final_iter = grid.iter_from(Point { line: Line(4), column: Column(4) });
    assert_eq!(None, final_iter.next());
    assert_indexed(23, final_iter.prev());
}

#[test]
fn shrink_reflow() {
    let mut grid = Grid::<Cell>::new(1, 5, 2);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = cell('2');
    grid[Line(0)][Column(2)] = cell('3');
    grid[Line(0)][Column(3)] = cell('4');
    grid[Line(0)][Column(4)] = cell('5');

    grid.resize(true, 1, 2);

    assert_eq!(grid.total_lines(), 3);

    assert_eq!(grid[Line(-2)].len(), 2);
    assert_eq!(grid[Line(-2)][Column(0)], cell('1'));
    assert_eq!(grid[Line(-2)][Column(1)], wrap_cell('2'));

    assert_eq!(grid[Line(-1)].len(), 2);
    assert_eq!(grid[Line(-1)][Column(0)], cell('3'));
    assert_eq!(grid[Line(-1)][Column(1)], wrap_cell('4'));

    assert_eq!(grid[Line(0)].len(), 2);
    assert_eq!(grid[Line(0)][Column(0)], cell('5'));
    assert_eq!(grid[Line(0)][Column(1)], Cell::default());
}

#[test]
fn shrink_reflow_twice() {
    let mut grid = Grid::<Cell>::new(1, 5, 2);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = cell('2');
    grid[Line(0)][Column(2)] = cell('3');
    grid[Line(0)][Column(3)] = cell('4');
    grid[Line(0)][Column(4)] = cell('5');

    grid.resize(true, 1, 4);
    grid.resize(true, 1, 2);

    assert_eq!(grid.total_lines(), 3);

    assert_eq!(grid[Line(-2)].len(), 2);
    assert_eq!(grid[Line(-2)][Column(0)], cell('1'));
    assert_eq!(grid[Line(-2)][Column(1)], wrap_cell('2'));

    assert_eq!(grid[Line(-1)].len(), 2);
    assert_eq!(grid[Line(-1)][Column(0)], cell('3'));
    assert_eq!(grid[Line(-1)][Column(1)], wrap_cell('4'));

    assert_eq!(grid[Line(0)].len(), 2);
    assert_eq!(grid[Line(0)][Column(0)], cell('5'));
    assert_eq!(grid[Line(0)][Column(1)], Cell::default());
}

#[test]
fn shrink_reflow_empty_cell_inside_line() {
    let mut grid = Grid::<Cell>::new(1, 5, 3);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = Cell::default();
    grid[Line(0)][Column(2)] = cell('3');
    grid[Line(0)][Column(3)] = cell('4');
    grid[Line(0)][Column(4)] = Cell::default();

    grid.resize(true, 1, 2);

    assert_eq!(grid.total_lines(), 2);

    assert_eq!(grid[Line(-1)].len(), 2);
    assert_eq!(grid[Line(-1)][Column(0)], cell('1'));
    assert_eq!(grid[Line(-1)][Column(1)], wrap_cell(' '));

    assert_eq!(grid[Line(0)].len(), 2);
    assert_eq!(grid[Line(0)][Column(0)], cell('3'));
    assert_eq!(grid[Line(0)][Column(1)], cell('4'));

    grid.resize(true, 1, 1);

    assert_eq!(grid.total_lines(), 4);

    assert_eq!(grid[Line(-3)].len(), 1);
    assert_eq!(grid[Line(-3)][Column(0)], wrap_cell('1'));

    assert_eq!(grid[Line(-2)].len(), 1);
    assert_eq!(grid[Line(-2)][Column(0)], wrap_cell(' '));

    assert_eq!(grid[Line(-1)].len(), 1);
    assert_eq!(grid[Line(-1)][Column(0)], wrap_cell('3'));

    assert_eq!(grid[Line(0)].len(), 1);
    assert_eq!(grid[Line(0)][Column(0)], cell('4'));
}

#[test]
fn grow_reflow() {
    let mut grid = Grid::<Cell>::new(2, 2, 0);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = wrap_cell('2');
    grid[Line(1)][Column(0)] = cell('3');
    grid[Line(1)][Column(1)] = Cell::default();

    grid.resize(true, 2, 3);

    assert_eq!(grid.total_lines(), 2);

    assert_eq!(grid[Line(0)].len(), 3);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(0)][Column(1)], cell('2'));
    assert_eq!(grid[Line(0)][Column(2)], cell('3'));

    // Make sure rest of grid is empty.
    assert_eq!(grid[Line(1)].len(), 3);
    assert_eq!(grid[Line(1)][Column(0)], Cell::default());
    assert_eq!(grid[Line(1)][Column(1)], Cell::default());
    assert_eq!(grid[Line(1)][Column(2)], Cell::default());
}

#[test]
fn grow_reflow_multiline() {
    let mut grid = Grid::<Cell>::new(3, 2, 0);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = wrap_cell('2');
    grid[Line(1)][Column(0)] = cell('3');
    grid[Line(1)][Column(1)] = wrap_cell('4');
    grid[Line(2)][Column(0)] = cell('5');
    grid[Line(2)][Column(1)] = cell('6');

    grid.resize(true, 3, 6);

    assert_eq!(grid.total_lines(), 3);

    assert_eq!(grid[Line(0)].len(), 6);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(0)][Column(1)], cell('2'));
    assert_eq!(grid[Line(0)][Column(2)], cell('3'));
    assert_eq!(grid[Line(0)][Column(3)], cell('4'));
    assert_eq!(grid[Line(0)][Column(4)], cell('5'));
    assert_eq!(grid[Line(0)][Column(5)], cell('6'));

    // Make sure rest of grid is empty.
    for r in (1..3).map(Line::from) {
        assert_eq!(grid[r].len(), 6);
        for c in 0..6 {
            assert_eq!(grid[r][Column(c)], Cell::default());
        }
    }
}

#[test]
fn grow_reflow_disabled() {
    let mut grid = Grid::<Cell>::new(2, 2, 0);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = wrap_cell('2');
    grid[Line(1)][Column(0)] = cell('3');
    grid[Line(1)][Column(1)] = Cell::default();

    grid.resize(false, 2, 3);

    assert_eq!(grid.total_lines(), 2);

    assert_eq!(grid[Line(0)].len(), 3);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(0)][Column(1)], wrap_cell('2'));
    assert_eq!(grid[Line(0)][Column(2)], Cell::default());

    assert_eq!(grid[Line(1)].len(), 3);
    assert_eq!(grid[Line(1)][Column(0)], cell('3'));
    assert_eq!(grid[Line(1)][Column(1)], Cell::default());
    assert_eq!(grid[Line(1)][Column(2)], Cell::default());
}

#[test]
fn shrink_reflow_disabled() {
    let mut grid = Grid::<Cell>::new(1, 5, 2);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = cell('2');
    grid[Line(0)][Column(2)] = cell('3');
    grid[Line(0)][Column(3)] = cell('4');
    grid[Line(0)][Column(4)] = cell('5');

    grid.resize(false, 1, 2);

    assert_eq!(grid.total_lines(), 1);

    assert_eq!(grid[Line(0)].len(), 2);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(0)][Column(1)], cell('2'));
}

#[test]
fn accurate_size_hint() {
    let grid = Grid::<Cell>::new(5, 5, 2);

    size_hint_matches_count(grid.iter_from(Point::new(Line(0), Column(0))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(2), Column(3))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(4), Column(4))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(4), Column(2))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(10), Column(10))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(2), Column(10))));

    let mut iterator = grid.iter_from(Point::new(Line(3), Column(1)));
    iterator.next();
    iterator.next();
    size_hint_matches_count(iterator);

    size_hint_matches_count(grid.display_iter());
}

fn size_hint_matches_count<T>(iter: impl Iterator<Item = T>) {
    let iterator = iter.into_iter();
    let (lower, upper) = iterator.size_hint();
    let count = iterator.count();
    assert_eq!(lower, count);
    assert_eq!(upper, Some(count));
}

// https://github.com/rust-lang/rust-clippy/pull/6375
#[allow(clippy::all)]
fn cell(c: char) -> Cell {
    let mut cell = Cell::default();
    cell.c = c;
    cell
}

fn wrap_cell(c: char) -> Cell {
    let mut cell = cell(c);
    cell.flags.insert(Flags::WRAPLINE);
    cell
}

/// Letters from the top of `lines` rows, one string per row, the cursor after `at` of row `row`.
fn screen(lines: usize, columns: usize, text: &[&str], row: i32, at: usize) -> Grid<Cell> {
    let mut grid = Grid::<Cell>::new(lines, columns, 20);
    for (i, line) in text.iter().enumerate() {
        for (j, c) in line.chars().enumerate() {
            grid[Line(i as i32)][Column(j)] = cell(c);
        }
    }
    grid.cursor.point = Point::new(Line(row), Column(at));
    grid
}

fn shown(grid: &Grid<Cell>) -> Vec<String> {
    let first = -(grid.history_size() as i32);
    (first..grid.screen_lines() as i32)
        .map(|i| (0..grid.columns()).map(|j| grid[Line(i)][Column(j)].c).collect::<String>())
        .map(|line| line.trim_end().to_string())
        .collect()
}

#[test]
fn a_narrower_screen_fills_its_blank_rows_first() {
    let mut grid = screen(4, 10, &["prompt>"], 0, 7);
    grid.resize(true, 4, 4);
    assert_eq!(shown(&grid), ["prom", "pt>", "", ""]);
    assert_eq!(grid.cursor.point, Point::new(Line(1), Column(3)));

    // The cursor stays on its letter when it is not at the end of the text.
    let mut grid = screen(4, 10, &["prompt>"], 0, 2);
    grid.resize(true, 4, 4);
    assert_eq!(shown(&grid), ["prom", "pt>", "", ""]);
    assert_eq!(grid.cursor.point, Point::new(Line(0), Column(2)));

    // Text under the cursor is not a blank row.
    let mut grid = screen(4, 10, &["a", "abcdef", "below"], 1, 6);
    grid.resize(true, 4, 4);
    assert_eq!(shown(&grid), ["a", "abcd", "ef", "belo", "w"]);
    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.cursor.point, Point::new(Line(1), Column(2)));
}

#[test]
fn a_full_screen_still_scrolls_when_it_narrows() {
    let mut grid = screen(2, 10, &["abcdef", "prompt>"], 1, 7);
    grid.resize(true, 2, 4);
    assert_eq!(shown(&grid), ["abcd", "ef", "prom", "pt>"]);
    assert_eq!(grid.history_size(), 2);
    assert_eq!(grid.cursor.point, Point::new(Line(1), Column(3)));
}

#[test]
fn a_narrower_screen_keeps_the_cursor_row_of_a_shell_with_no_text_below() {
    // Every row before the cursor is wrapped from the top, as the Windows console host does it.
    for text in [vec!["one", "twotwotwo", "x"], vec!["", "sevenletters", "y"], vec!["z"]] {
        for columns in 2..12 {
            let row = text.len() - 1;
            let mut grid = screen(30, 12, &text, row as i32, 1);
            grid.resize(true, 30, columns);
            let above: usize =
                text[..row].iter().map(|line| line.len().div_ceil(columns).max(1)).sum();
            assert_eq!(grid.cursor.point, Point::new(Line(above as i32), Column(1)), "{columns}");
            assert_eq!(grid.history_size(), 0);
        }
    }
}

#[test]
fn a_wider_or_higher_screen_pulls_nothing_out_of_the_history() {
    let mut grid = screen(4, 4, &["aaaa", "bb", "cccc", "dd"], 3, 2);
    for line in [0, 2] {
        grid[Line(line)][Column(3)].flags.insert(Flags::WRAPLINE);
    }
    grid.scroll_up::<crate::vte::ansi::Color>(&(Line(0)..Line(4)), 2);
    grid.cursor.point.line = Line(1);
    grid.resize(true, 4, 8);
    assert_eq!(shown(&grid), ["aaaabb", "ccccdd", "", "", ""]);
    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.cursor.point, Point::new(Line(0), Column(6)));

    grid.resize(true, 6, 8);
    assert_eq!(shown(&grid), ["aaaabb", "ccccdd", "", "", "", "", ""]);
    assert_eq!(grid.cursor.point, Point::new(Line(0), Column(6)));
}

#[test]
fn a_screen_narrowed_and_widened_again_is_the_one_it_was() {
    // With blank rows left under the text nothing moves into the history, so nothing is lost.
    let text = ["promptprompt", ">", "", "one two", "twelveletter", "", "p>"];
    for columns in 3..12 {
        for (row, at) in [(6, 2), (4, 11), (3, 0)] {
            let mut grid = screen(40, 12, &text, row, at);
            grid[Line(0)][Column(11)].flags.insert(Flags::WRAPLINE);
            let before = shown(&grid);
            grid.resize(true, 40, columns);
            grid.resize(true, 40, 12);
            assert_eq!(shown(&grid), before, "{columns}");
            assert_eq!(grid.cursor.point, Point::new(Line(row), Column(at)), "{columns}");
        }
    }
}

#[test]
fn the_tail_of_a_line_that_starts_in_the_history_stays_on_the_screen() {
    let mut grid = screen(4, 4, &["aaaa", "aabb", "bb", "p>"], 3, 2);
    for line in [0, 1] {
        grid[Line(line)][Column(3)].flags.insert(Flags::WRAPLINE);
    }
    grid.scroll_up::<crate::vte::ansi::Color>(&(Line(0)..Line(4)), 2);
    grid.cursor.point.line = Line(1);
    grid.resize(true, 4, 12);
    assert_eq!(shown(&grid), ["aaaaaabb", "bb", "p>", "", ""]);
    assert_eq!(grid.cursor.point, Point::new(Line(1), Column(2)));

    grid.resize(true, 4, 6);
    assert_eq!(shown(&grid), ["aaaaaa", "bb", "bb", "p>", "", ""]);
    assert_eq!(grid.cursor.point, Point::new(Line(1), Column(2)));

    // All of it in the history, it is one line again, at any width.
    for columns in [5, 7, 20] {
        let mut grid = grid.clone();
        grid.scroll_up::<crate::vte::ansi::Color>(&(Line(0)..Line(4)), 1);
        grid.cursor.point.line = Line(0);
        grid.resize(true, 4, columns);
        let wanted: &[&str] = match columns {
            5 => &["aaaaa", "abbbb", "p>"],
            7 => &["aaaaaab", "bbb", "p>"],
            _ => &["aaaaaabbbb", "p>"],
        };
        assert_eq!(shown(&grid)[..wanted.len()], *wanted, "{columns}");
        assert_eq!(grid.history_size(), wanted.len() - 1);
        assert_eq!(grid.cursor.point, Point::new(Line(0), Column(2)));
    }
}

#[test]
fn a_resize_leaves_the_saved_cursor_and_the_scrolled_back_view_alone() {
    let mut grid = screen(8, 8, &["old", "older", "top", "", "longline", "p>"], 5, 2);
    grid.scroll_up::<crate::vte::ansi::Color>(&(Line(0)..Line(8)), 2);
    grid.cursor.point.line = Line(3);
    grid.saved_cursor.point.line = Line(0);
    grid.scroll_display(Scroll::Delta(2));
    for columns in [5, 8, 5, 12] {
        grid.resize(true, 8, columns);
        assert_eq!(grid.saved_cursor.point.line, Line(0), "{columns}");
        assert_eq!(grid.display_offset(), 2, "{columns}");
        assert_eq!(shown(&grid)[..3], ["old", "older", "top"], "{columns}");
    }

    // What leaves the screen for the history comes between the view and the screen.
    grid.resize(true, 3, 8);
    assert_eq!(shown(&grid)[grid.history_size() - grid.display_offset()], "old");
}

#[test]
fn a_wide_line_broken_at_the_top_joins_without_its_spacer() {
    let mut grid = screen(4, 5, &["aaaa", "bb", "p>"], 2, 2);
    let end = &mut grid[Line(0)][Column(4)];
    end.flags.insert(Flags::WRAPLINE | Flags::LEADING_WIDE_CHAR_SPACER);
    grid.scroll_up::<crate::vte::ansi::Color>(&(Line(0)..Line(4)), 1);
    grid.cursor.point.line = Line(1);
    grid.resize(true, 4, 12);
    assert_eq!(shown(&grid)[..2], ["aaaa", "bb"]);
    grid.scroll_up::<crate::vte::ansi::Color>(&(Line(0)..Line(4)), 1);
    grid.cursor.point.line = Line(0);
    for columns in [9, 20] {
        let mut grid = grid.clone();
        grid.resize(true, 4, columns);
        assert_eq!(shown(&grid)[..2], ["aaaabb", "p>"], "{columns}");
    }
}
