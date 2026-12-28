//! Claude Code's input box: which rows it is on, and which way the row at the
//! caret runs.
//!
//! Claude reorders each row of the box on its own, and a row of Latin then
//! Arabic arrives as the same bytes whether it runs left to right
//! («test مرحبا») or right to left («مرحبا test»). The caret tells them
//! apart. Claude reorders the blank it stands on together with the text, so
//! at the end of a right-to-left row that blank is on the left. [`learn`]
//! reads it while the row is typed, and `bidi.rs` remembers the answer.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::CursorShape;

use crate::pane_frame::{FrameCell, PaneFrame};

/// The prompt and its nonbreaking space, or the margin under them.
const TEXT_COL: usize = 2;

pub(crate) fn row_cells(frame: &PaneFrame, row: usize) -> &[FrameCell] {
    &frame.cells[frame.row_spans[row].clone()]
}

/// The rows of Claude's input box: `❯` and a nonbreaking space, then rows
/// with a margin of two, closed by a rule as wide as the pane. The painter
/// knows the box by the same marks (`record_claude_draft`).
pub(crate) fn rows(frame: &PaneFrame) -> Option<std::ops::Range<usize>> {
    let first = (0..frame.rows).rev().find(|&row| {
        let cells = row_cells(frame, row);
        matches!(cells.first(), Some(c) if c.col == 0 && c.c == '❯')
            && matches!(cells.get(1), Some(c) if c.c == '\u{a0}')
    })?;
    for row in first + 1..frame.rows {
        let cells = row_cells(frame, row);
        if cells.first().is_some_and(|c| c.c == '─')
            && cells.iter().filter(|c| c.c == '─').count() >= frame.columns.saturating_sub(5)
        {
            return Some(first..row);
        }
        if !cells
            .get(..TEXT_COL)
            .is_some_and(|m| m.iter().all(|c| c.c == ' '))
        {
            return None;
        }
    }
    None
}

/// Note the direction of the row the caret is on.
pub(crate) fn learn(frame: &mut PaneFrame) {
    if !frame.claude {
        return;
    }
    let Some(rows) = rows(frame) else {
        frame.box_base = None;
        return;
    };
    let row = frame.grid_cursor.line.0 as i64 + frame.display_offset as i64;
    let Some(row) = usize::try_from(row).ok().filter(|r| rows.contains(r)) else {
        return;
    };
    let cells = &row_cells(frame, row)[TEXT_COL..];
    let Some(last) = cells.iter().rposition(|c| !c.c.is_whitespace()) else {
        frame.box_base = None;
        return;
    };
    // Between two writes the cursor stands wherever the last one ended. The
    // caret is there when the cursor shows, or when Claude drew its own.
    let shown = frame.cursor.shape != CursorShape::Hidden
        || cells.iter().any(|c| c.flags.contains(Flags::INVERSE));
    if !shown {
        return;
    }
    let width = cells[last].col + cells[last].w() - TEXT_COL;
    let caret = frame.grid_cursor.column.0.saturating_sub(TEXT_COL);
    let seen = match cells[0].c == ' ' {
        true if width == caret + 1 => Some(true),
        false if width <= caret => Some(false),
        // inside the text both directions look alike
        _ => None,
    };
    let line = row - rows.start;
    let before = frame.box_base.filter(|b| b.0 == line).map(|b| b.1);
    let Some(rtl) = seen.or(before) else {
        return;
    };
    let text: String = cells[..=last].iter().map(|c| c.c).collect();
    frame.box_base = Some((line, rtl));
    // A row being repainted can pass for a left-to-right one for a moment, so
    // that reading replaces the other only when it is seen again.
    if rtl || before == Some(false) || crate::bidi::learned_base(&text).is_none() {
        crate::bidi::learn_base(&text, rtl);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bidi::line_is_rtl_visual;
    use crate::spell::tests::claude;

    /// The same bytes but for the caret's blank, as Claude Code 2.1.358 sent
    /// them for «widget متحركة» and «متحركة widget».
    #[test]
    fn the_carets_blank_tells_which_word_was_typed_first() {
        let row = "widget ةكرحتم";
        let mut f = claude(&[row], (0, 2 + 13));
        learn(&mut f);
        assert_eq!(f.box_base, Some((0, false)));
        assert!(!line_is_rtl_visual(row));
        let mut f = claude(&[&format!(" {row}")], (0, 2 + 13));
        learn(&mut f);
        assert_eq!(f.box_base, Some((0, true)));
        assert!(line_is_rtl_visual(row));
    }

    #[test]
    fn a_row_keeps_its_direction_when_the_caret_goes_back_into_it() {
        let mut f = claude(&["gadget ةليوط"], (0, 2 + 12));
        learn(&mut f);
        let known = f.box_base;
        // a letter deleted in the middle
        let mut f = claude(&["gadget ةلوط"], (0, 2 + 9));
        f.box_base = known;
        learn(&mut f);
        assert!(!line_is_rtl_visual("gadget ةلوط"));
        // and it says nothing about another row
        let mut f = claude(&["x", "gizmo ةليوط"], (1, 2 + 5));
        f.box_base = known;
        learn(&mut f);
        assert_eq!(crate::bidi::learned_base("gizmo ةليوط"), None);
    }

    /// A right-to-left row the cursor has just finished writing looks like a
    /// left-to-right one with the caret at its end.
    #[test]
    fn a_row_being_repainted_does_not_change_its_direction() {
        let row = "sprocket ةليمج";
        let mut f = claude(&[&format!(" {row}"), "x"], (0, 2 + 14));
        learn(&mut f);
        let mut f = claude(&[row, "x"], (0, 2 + 14));
        f.box_base = Some((1, false));
        learn(&mut f);
        assert!(line_is_rtl_visual(row));
        f.cursor.shape = CursorShape::Hidden;
        f.box_base = None;
        learn(&mut f);
        assert_eq!(f.box_base, None, "no caret in the row");
    }
}
