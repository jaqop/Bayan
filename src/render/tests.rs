use super::*;

#[test]
fn cells_after_the_text_leave_no_gap_and_do_not_overlap() {
    for cell_w in [9.6_f32, 14.4, 14.45, 14.5, 15.0, 8.05] {
        for past in 0..200 {
            let (left, width) = cell_past_text(500, past, cell_w, false);
            assert_eq!(left + width, cell_past_text(500, past + 1, cell_w, false).0);
            let (left, _) = cell_past_text(500, past, cell_w, true);
            let next = cell_past_text(500, past + 1, cell_w, true);
            assert_eq!(next.0 + next.1, left, "{cell_w} {past}");
        }
        assert_eq!(cell_past_text(500, 0, cell_w, false).0, 500);
        let (left, width) = cell_past_text(500, 0, cell_w, true);
        assert_eq!(left + width, 500);
    }
}

#[test]
fn palette_rows_fit_the_card_and_hit_the_drawn_indices() {
    for dpi in [1.0, 1.5, 2.0] {
        let r = Renderer::new(dpi, &crate::config::UserConfig::default(), 0.0);
        for (w, h) in [(400, 300), (1100, 700), (1800, 1200)] {
            for selected in [0, 7, 39] {
                let layout = r.palette_layout(w, h, 40, selected);
                let (x, y, cw, ch) = layout.card;
                assert!(x >= 0 && y >= 0 && x + cw <= w as i32 && y + ch <= h as i32);
                assert!(layout.rows.iter().any(|(index, _)| *index == selected));
                for &(index, (rx, ry, rw, rh)) in &layout.rows {
                    assert!(
                        rh as f32 >= 22.4 * dpi * layout.text_scale,
                        "palette row must fit its UI line height"
                    );
                    assert!(rx >= x && ry >= y && rx + rw <= x + cw && ry + rh <= y + ch);
                    assert_eq!(
                        layout.row_at((rx + rw / 2) as f64, (ry + rh / 2) as f64),
                        Some(index)
                    );
                }
                assert!(layout.row_at((x + 2) as f64, (y + 2) as f64).is_none());
            }
        }
    }
}

#[test]
fn the_palette_tabs_fill_the_title_and_leave_the_rows_alone() {
    let r = Renderer::new(1.5, &crate::config::UserConfig::default(), 0.0);
    let layout = r.palette_layout(1650, 1100, 40, 0);
    let count = crate::PALETTE_TABS.len();
    for i in 0..count {
        let (x, y, w, h) = layout.tab(i);
        let (cx, cy) = (f64::from(x + w / 2), f64::from(y + h / 2));
        let hit: Vec<_> = (0..count).filter(|&t| layout.tab_hit(t, cx, cy)).collect();
        assert_eq!(hit, [i]);
        assert!(layout.contains(cx, cy) && layout.row_at(cx, cy).is_none());
    }
}

#[test]
fn settings_remain_readable_when_terminal_font_is_eight() {
    let cfg = crate::config::UserConfig {
        font_size: Some(8.0),
        ..Default::default()
    };
    let mut small = Renderer::new(1.0, &cfg, 0.0);
    let mut normal = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let layout = small.settings_layout(1100, 700, "");
    assert_eq!(layout.card, normal.settings_layout(1100, 700, "").card);
    assert!(layout.card.1 + layout.card.3 <= 700);
    let terminal_height = small.cell_h;
    small.use_ui_metrics(true);
    assert_eq!(small.metrics.font_size, crate::a11y::UI_FONT_PX);
    assert!(small.cell_h > terminal_height);
    small.use_ui_metrics(false);
    assert_eq!(small.metrics.font_size, 8.0);
    assert_eq!(small.cell_h, terminal_height);
}

#[test]
fn restored_arabic_cursor_and_hit_testing_use_the_same_layout() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 500, 200);
    r.mapping_context = Some((pane, 0));
    let cells = row_cells("ابحرم", 3);
    let mut out = Vec::new();
    let cursor = r.draw_line_bidi(
        &mut out,
        pane,
        30,
        40,
        300,
        &cells,
        true,
        Some(3),
        ParagraphDir::Default,
        None,
        true,
    );
    r.finish_pane_layout(pane);
    assert!(
        cursor.is_some(),
        "restoration must not discard cursor mapping"
    );
    for ci in &cells {
        let spans = &r.cell_geometry[&(pane, 0, ci.col)];
        let (x, w, _) = spans[0];
        assert_eq!(
            r.hit_cell(pane, 0, x as f64 + w as f64 / 2.0)
                .map(|hit| hit.0),
            Some(ci.col)
        );
    }
    r.begin_frame();
    assert!(
        r.hit_cell(pane, 0, 35.0).is_none(),
        "no stale hit map after a frame change"
    );
}

#[test]
fn claude_cursor_after_arabic_uses_the_logical_end() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let cells = row_cells("ابحرم", 3);
    let cursor = r
        .draw_line_bidi(
            &mut Vec::new(),
            (0, 0, 500, 200),
            30,
            40,
            300,
            &cells,
            true,
            Some(8),
            ParagraphDir::Default,
            None,
            true,
        )
        .unwrap();
    // The paragraph is RTL, so the word sits on the right of the 300px
    // field and the cursor waits one cell to its left.
    r.mapping_context = Some(((0, 0, 500, 200), 0));
    r.draw_line_bidi(
        &mut Vec::new(),
        (0, 0, 500, 200),
        30,
        40,
        300,
        &cells,
        true,
        None,
        ParagraphDir::Default,
        None,
        true,
    );
    let right = cells
        .iter()
        .map(|c| {
            let (x, w, _) = r.cell_geometry[&((0, 0, 500, 200), 0, c.col)][0];
            x + w
        })
        .max()
        .unwrap();
    let left = cells
        .iter()
        .map(|c| r.cell_geometry[&((0, 0, 500, 200), 0, c.col)][0].0)
        .min()
        .unwrap();
    assert!(
        (right - (30 + 300)).abs() <= 2,
        "RTL word must end at the field's right edge, got {right}"
    );
    assert!(
        cursor.0 + cursor.1 <= left + 1,
        "cursor {cursor:?} must sit left of the word (x={left})"
    );
}

/// Typing Arabic at a shell prompt (`$ الامر`): the prompt stays at the left
/// edge and the cursor waits left of the last letter, where the next one
/// comes, also after a space. It has a cell of its own there, between the
/// prompt and the word, and the text it pushes right must still hit-test to
/// its own columns.
#[test]
fn shell_cursor_after_rtl_input_stays_inside_the_pane() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 600, 120);
    let cells = row_cells("$ الامر    ", 0);
    let end = cells.len() - 4;
    for cursor_col in [end, end + 1] {
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        let cursor = r
            .draw_line_bidi(
                &mut Vec::new(),
                pane,
                pane.0,
                0,
                pane.2,
                &cells,
                false,
                Some(cursor_col),
                ParagraphDir::Default,
                None,
                true,
            )
            .expect("a cursor past the text still maps");
        r.finish_pane_layout(pane);
        assert!(
            cursor.0 >= pane.0,
            "cursor at col {cursor_col} drawn at x={} left of the pane",
            cursor.0
        );
        let arabic_left = (2..end)
            .map(|col| r.cell_geometry[&(pane, 0, col)][0].0)
            .min()
            .unwrap();
        assert!(
            cursor.0 + cursor.1 <= arabic_left,
            "cursor {cursor:?} must sit left of the Arabic (x={arabic_left})"
        );
        for ci in &cells {
            let (x, w, _) = r.cell_geometry[&(pane, 0, ci.col)][0];
            assert_eq!(
                r.hit_cell(pane, 0, x as f64 + w as f64 / 2.0)
                    .map(|hit| hit.0),
                Some(ci.col)
            );
        }
    }
    // a cursor inside the text does not shift anything
    r.begin_frame();
    let inside = r.draw_line_bidi(
        &mut Vec::new(),
        pane,
        pane.0,
        0,
        pane.2,
        &cells,
        false,
        Some(3),
        ParagraphDir::Default,
        None,
        true,
    );
    assert!(inside.is_some_and(|c| c.0 >= pane.0));
}

/// «لا» is one glyph for two cells. Its FIRST logical letter, ل, is the
/// right half of an RTL ligature; cosmic-text's own split gave ل the
/// left half, so the cursor and a click landed on the wrong letter.
#[test]
fn lam_alef_ligature_splits_from_the_right() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 600, 120);
    let cells = row_cells("go إصلاح", 0);
    let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
    let alef = lam + 1;
    assert_eq!(cells[alef].c, 'ا');
    r.mapping_context = Some((pane, 0));
    r.draw_line_bidi(
        &mut Vec::new(),
        pane,
        0,
        0,
        pane.2,
        &cells,
        false,
        None,
        ParagraphDir::Default,
        None,
        true,
    );
    r.finish_pane_layout(pane);
    let lam_x = r.cell_geometry[&(pane, 0, lam)][0].0;
    let alef_x = r.cell_geometry[&(pane, 0, alef)][0].0;
    assert!(
        lam_x > alef_x,
        "ل at {lam_x} must be right of ا at {alef_x}"
    );
    for col in [lam, alef] {
        let (x, w, _) = r.cell_geometry[&(pane, 0, col)][0];
        assert_eq!(
            r.hit_cell(pane, 0, x as f64 + w as f64 / 2.0)
                .map(|hit| hit.0),
            Some(col)
        );
    }
}

/// The end cursor attaches to the LOGICALLY last cell, on the side that
/// cell's direction grows toward. cosmic's past-the-end position reads
/// the visually last glyph, which put the cursor on top of a letter
/// whenever a line ended in the other direction than its paragraph.
#[test]
fn end_cursor_never_covers_a_letter_on_mixed_lines() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 800, 120);
    for text in [
        "السعر 45 - total",
        "עברית + عربي + English",
        "ls مع العربية",
    ] {
        let cells = row_cells(text, 0);
        let end = cells.len();
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        let (cx, cw) = r
            .draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane.2,
                &cells,
                false,
                Some(end),
                ParagraphDir::Default,
                None,
                true,
            )
            .expect("end cursor maps");
        r.finish_pane_layout(pane);
        assert!(cx >= pane.0, "{text}: cursor x={cx} left of the pane");
        let last = &cells[end - 1];
        let (lx, lw, _) = r.cell_geometry[&(pane, 0, last.col)][0];
        assert!(
            cx + cw <= lx + 1 || cx >= lx + lw - 1,
            "{text}: end cursor {cx}..{} covers its last letter {lx}..{}",
            cx + cw,
            lx + lw
        );
        // no letter under it either: past-end blocks narrow to the gap
        for ci in cells.iter().filter(|c| c.c != ' ') {
            let (x, w, _) = r.cell_geometry[&(pane, 0, ci.col)][0];
            assert!(
                cx + cw <= x + 1 || cx >= x + w - 1,
                "{text}: end cursor {cx}..{} covers {:?} at {x}..{}",
                cx + cw,
                ci.c,
                x + w
            );
        }
        assert!(cw >= 2, "{text}: cursor narrowed away");
        // and it sits on the side the last letter's direction grows to
        let rtl_end = is_arabic(last.c);
        assert!(
            if rtl_end { cx < lx } else { cx >= lx + lw - 1 },
            "{text}: end cursor at {cx} on the wrong side of {lx}..{}",
            lx + lw
        );
    }
}

/// Some fonts draw «لا» as two glyphs: ل with the whole width and ا with
/// none. Dropping the empty one left the ا cell with no box at all, so a
/// cursor parked on it was not drawn and no click could reach it.
#[test]
fn cursor_on_the_empty_half_of_lam_alef_is_drawn() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 600, 120);
    let cells = row_cells("go إصلاح", 0);
    let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
    let cursor_at = |r: &mut Renderer, col| {
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane.2,
            &cells,
            false,
            Some(col),
            ParagraphDir::Default,
            None,
            true,
        )
    };
    let on_lam = cursor_at(&mut r, lam).expect("cursor on ل");
    let on_alef = cursor_at(&mut r, lam + 1).expect("cursor on ا");
    assert!(on_alef.1 > 0);
    assert!(
        on_alef.0 < on_lam.0,
        "ا at x={} must be left of ل at x={}",
        on_alef.0,
        on_lam.0
    );
}

/// Spaces typed after the text are trailing neutrals: UAX#9 gives them
/// the paragraph's direction, not the last letter's. The first one is the
/// space before the next word, so the cursor stays left of the Arabic in a
/// cell of its own; from the second on a new field would start, right of the
/// line.
#[test]
fn blanks_after_the_text_follow_the_paragraph_direction() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 800, 120);
    let draw = |r: &mut Renderer, cells: &[CellInfo], cursor_col: usize| {
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        let cursor = r
            .draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane.2,
                cells,
                false,
                Some(cursor_col),
                ParagraphDir::Default,
                None,
                true,
            )
            .expect("a cursor past the text still maps");
        r.finish_pane_layout(pane);
        let boxes: Vec<_> = cells
            .iter()
            .filter(|c| c.c != ' ')
            .map(|c| r.cell_geometry[&(pane, 0, c.col)][0])
            .collect();
        let left = boxes.iter().map(|b| b.0).min().unwrap();
        let right = boxes.iter().map(|b| b.0 + b.1).max().unwrap();
        (cursor, left, right)
    };

    // LTR paragraph ending in Arabic: blanks grow right, off the line end
    let cells = row_cells(&format!("C:\\>مرحبا{}", " ".repeat(12)), 0);
    let end = cells.len() - 12;
    let word_left = |r: &Renderer| r.cell_geometry[&(pane, 0, end - 1)][0].0;
    let (cursor, ..) = draw(&mut r, &cells, end + 1);
    assert!(
        cursor.0 >= (4.0 * r.cell_w) as i32 - 1,
        "{cursor:?} is on the prompt"
    );
    assert!(
        cursor.0 + cursor.1 < word_left(&r),
        "{cursor:?} is on the word"
    );
    for blanks in [2usize, 9] {
        let (cursor, _, right) = draw(&mut r, &cells, end + blanks);
        let want = right + (blanks as f32 * r.cell_w).round() as i32;
        assert!(
            (cursor.0 - want).abs() <= 1,
            "{blanks} blanks: cursor at x={} must be at x={want}",
            cursor.0
        );
    }
    // with no blank the cursor is the next letter's slot: the Arabic's
    // logical end, which is its left edge
    let (cursor, _, right) = draw(&mut r, &cells, end);
    assert!(
        cursor.0 < right - r.cell_w as i32,
        "end cursor at x={} left the Arabic's logical end",
        cursor.0
    );

    // RTL paragraphs, whichever way they end: blanks grow left of the
    // whole line, and the text shifts right so the cursor stays visible
    for text in ["السعر 45 - total", "* مرحبا"] {
        let cells = row_cells(text, 0);
        let end = cells.len();
        let (cursor, left, _) = draw(&mut r, &cells, end + 3);
        assert!(
            cursor.0 >= pane.0,
            "{text}: cursor x={} left of the pane",
            cursor.0
        );
        assert!(
            cursor.0 + cursor.1 <= left + 1,
            "{text}: cursor {cursor:?} must sit left of the whole line (x={left})"
        );
    }
}

/// `مرحبا … hello` at a prompt: Latin typed after Arabic and one to three
/// blanks. The cursor stays on the end of `hello`, not on the Arabic's
/// logical end, and every blank still widens the gap beside `hello`. One
/// blank keeps the sentence, which goes on to the left; two end it.
#[test]
fn latin_after_arabic_and_blanks_keeps_the_cursor_after_the_latin() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 800, 120);
    let mut last_gap = 0;
    for blanks in 1..=3usize {
        let text = format!("C:\\>مرحبا{}hello", " ".repeat(blanks));
        let cells = row_cells(&text, 0);
        let end = cells.len();
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        let cursor = r
            .draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane.2,
                &cells,
                false,
                Some(end),
                ParagraphDir::Default,
                None,
                true,
            )
            .expect("the end cursor maps");
        r.finish_pane_layout(pane);
        let box_of = |col: usize| r.cell_geometry[&(pane, 0, col)][0];
        let arabic_right = cells
            .iter()
            .filter(|c| is_arabic(c.c))
            .map(|c| box_of(c.col))
            .map(|b| b.0 + b.1)
            .max()
            .unwrap();
        let h = box_of(end - 5);
        let o = box_of(end - 1);
        assert!(
            (cursor.0 - (o.0 + o.1)).abs() <= 1,
            "{blanks} blanks: cursor x={} must follow hello's o (ends at {})",
            cursor.0,
            o.0 + o.1
        );
        let gap = if blanks == 1 {
            box_of(end - 7).0 - (o.0 + o.1)
        } else {
            h.0 - arabic_right
        };
        assert!(
            gap > last_gap,
            "{blanks} blanks: the gap before hello ({gap}) did not grow past {last_gap}"
        );
        last_gap = gap;
    }
}

#[test]
fn ime_composition_covers_the_cursor_and_anchors_the_candidates() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 40, rows: 3 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    p.advance(&mut t, b"ab");
    let pane = (0, 0, 600, 120);
    let view = PaneView {
        rect: pane,
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: true,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    let block = c4(r.fg, 170);
    let opaque_bg = c4(r.bg, 255);
    let spot = (
        (2.0 * r.cell_w).round() as i32,
        0,
        r.cell_w.round() as i32,
        r.cell_h.round() as i32,
    );

    let mut plain = Vec::new();
    r.begin_frame();
    r.draw_pane(&mut plain, &view, &t);
    assert_eq!(r.ime_spot, Some(spot), "the candidates sit at the cursor");
    assert!(plain.iter().any(|v| v.color == block));

    r.preedit = Some("日本".into());
    let mut composing = Vec::new();
    r.begin_frame();
    r.draw_pane(&mut composing, &view, &t);
    assert_eq!(r.ime_spot, Some(spot));
    assert!(
        !composing.iter().any(|v| v.color == block),
        "the cursor block gives way to the composition"
    );
    let cover = composing
        .iter()
        .filter(|v| v.color == opaque_bg)
        .map(|v| v.pos[0])
        .fold(f32::MIN, f32::max);
    assert!(
        cover >= spot.0 as f32 + 2.0 * r.cell_w - 1.0,
        "the backing reaches past both wide glyphs ({cover})"
    );
    assert!(
        composing.len() > plain.len(),
        "the composed glyphs are drawn"
    );

    // blink off: the composition still shows
    let off = PaneView {
        cursor_on: false,
        ..view
    };
    let mut blink = Vec::new();
    r.draw_pane(&mut blink, &off, &t);
    assert!(blink.iter().any(|v| v.color == opaque_bg));
}

/// DECTCEM (`CSI ? 25 l`) hides the cursor. Claude Code does this.
/// The candidate window still has to sit on the cell the program is
/// writing into, not on the origin and not on nothing.
#[test]
fn ime_spot_stays_on_the_real_cell_when_the_cursor_is_hidden() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 40, rows: 3 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    p.advance(&mut t, b"ab\x1b[?25l");
    assert!(
        !t.mode()
            .contains(alacritty_terminal::term::TermMode::SHOW_CURSOR),
        "DECTCEM cleared"
    );
    let pane = (0, 0, 600, 120);
    let view = PaneView {
        rect: pane,
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: true,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    let mut out = Vec::new();
    r.begin_frame();
    r.draw_pane(&mut out, &view, &t);
    let spot = (
        (2.0 * r.cell_w).round() as i32,
        0,
        r.cell_w.round() as i32,
        r.cell_h.round() as i32,
    );
    assert_eq!(
        r.ime_spot,
        Some(spot),
        "a hidden cursor still anchors the candidates on column 2"
    );
    let block = c4(r.fg, 170);
    assert!(
        !out.iter().any(|v| v.color == block),
        "DECTCEM hides the block; the spot above is the cell, not the glyph"
    );
}

#[test]
fn claude_inverse_space_cursor_stays_attached_to_arabic_input() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 40, rows: 3 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    p.advance(&mut t, "> ابحرم\x1b[7m \x1b[0m  \x1b[?25l".as_bytes());
    let pane = (0, 0, 600, 120);
    let view = PaneView {
        rect: pane,
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: true,
        bordered: false,
        claude: true,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    r.draw_pane(&mut Vec::new(), &view, &t);
    let inverse = r
        .cell_geometry
        .get(&(pane, 0, 7))
        .expect("Claude's inverse cursor must use the shaped cell map")[0];
    assert_eq!(inverse.0, (2.0 * r.cell_w).round() as i32);
    for col in 2..7 {
        assert!(r.cell_geometry[&(pane, 0, col)][0].0 >= inverse.0 + inverse.1);
    }
}

/// A Hebrew word takes the BiDi path like Arabic: its first letter is
/// drawn rightmost, and the Latin after it goes on to its left.
#[test]
fn hebrew_rows_are_laid_out_right_to_left() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 40, rows: 3 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    // `C` opens an LTR paragraph, as at a cmd prompt
    p.advance(&mut t, "C:\\> שלום ab".as_bytes());
    let pane = (0, 0, 600, 120);
    let view = PaneView {
        rect: pane,
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: true,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    r.draw_pane(&mut Vec::new(), &view, &t);
    let x = |col: usize| {
        r.cell_geometry
            .get(&(pane, 0, col))
            .unwrap_or_else(|| panic!("col {col}: a Hebrew row must use the shaped cell map"))[0]
            .0
    };
    // ש ל ו ם sit at columns 5..=8 in logical order, `a` at 10
    assert!(
        x(5) > x(6) && x(6) > x(7) && x(7) > x(8),
        "Hebrew drawn left to right"
    );
    assert!(x(10) < x(8), "the sentence goes on left of its first word");
    assert!(x(8) > x(3), "the Hebrew moved left of the prompt");
    for c in ['ש', 'ﬠ', 'ܐ', 'ހ', 'ߊ'] {
        assert!(is_rtl(c), "{c:?} is a right-to-left letter");
        assert!(!is_arabic(c), "{c:?} must not take the Arabic font");
    }
    assert!(is_rtl('م') && !is_rtl('a') && !is_rtl('─'));
}

/// Draw Claude's input box holding `rows`, with the terminal's cursor at
/// (row, column): the drawn cursor's x and the letters' cells by x.
fn drawn_box(
    r: &mut Renderer,
    rows: &[&str],
    cursor: (usize, usize),
) -> (i32, Vec<Vec<usize>>, Vec<Vec<i32>>) {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let size = crate::term::TermSize { cols: 60, rows: 8 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    let rule = "─".repeat(60);
    let text = format!(
        "{rule}❯\u{a0}{}\r\n{rule}\x1b[{};{}H",
        rows.join("\r\n  "),
        cursor.0 + 2,
        cursor.1 + 1
    );
    p.advance(&mut t, text.as_bytes());
    let mut frame = crate::pane_frame::PaneFrame::new();
    frame.capture_grid(&t);
    frame.claude = true;
    crate::claude_box::learn(&mut frame);
    let pane = (0, 0, (60.0 * r.cell_w) as i32, (8.0 * r.cell_h) as i32);
    let view = PaneView {
        rect: pane,
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: true,
        bordered: false,
        claude: true,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    r.draw_pane_with_selection(&mut Vec::new(), &view, &frame, None);
    let (mut cols, mut xs) = (Vec::new(), Vec::new());
    for row in 1..=rows.len() {
        let mut boxes: Vec<(i32, usize)> = crate::claude_box::row_cells(&frame, row)[2..]
            .iter()
            .filter(|c| c.c != ' ')
            .map(|c| (r.cell_geometry[&(pane, row, c.col)][0].0, c.col))
            .collect();
        boxes.sort_unstable();
        cols.push(boxes.iter().map(|b| b.1).collect());
        xs.push(boxes.iter().map(|b| b.0).collect());
    }
    (r.ime_spot.unwrap().0, cols, xs)
}

/// Rows as Claude Code 2.1.358 sent them for a sentence that wraps: at
/// its end, one letter back, and at the start of the second row.
#[test]
fn the_cursor_of_a_wrapped_arabic_draft_stands_at_its_place_in_the_text() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let first = "عبرم يف دحاو رطس نم رثكأ ىلع دتمي ادج ليوط يبرع صن اذه";
    let second = "رشؤملا ىرن ىتح لاخدإلا";
    let at_end = format!(" {second}");
    let (cursor, _, xs) = drawn_box(&mut r, &[first, &at_end], (1, 24));
    assert!(
        cursor < xs[1][0],
        "at the end the cursor is left of the last letter: {cursor} {xs:?}"
    );
    let (cursor, _, xs) = drawn_box(&mut r, &[first, second], (1, 23));
    assert!(cursor < xs[1][1], "on the last letter: {cursor} {xs:?}");
    let (cursor, _, xs) = drawn_box(&mut r, &[first, second], (1, 2));
    assert!(
        cursor >= xs[1][xs[1].len() - 2],
        "on the first letter, at the right: {cursor} {xs:?}"
    );
    // both rows start from the same edge, wherever the caret is
    assert!(xs[1][0] < (4.0 * r.cell_w) as i32, "{xs:?}");
}

/// Claude sends the row as it should look, so the letters have to come
/// out in the order of their columns.
#[test]
fn a_draft_that_starts_in_english_is_drawn_in_the_order_claude_sent() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for (row, caret) in [
        (
            "Bayan رثكأ ىلع دتمي )اليوط اصن( اهيف بتكت ةيبرع ةيفرط وه",
            58,
        ),
        ("Bayan اليوط اصن( اهيف", 23),
        ("test (صن) رطس 12 )معن( ةملك", 29),
    ] {
        let (_, cols, xs) = drawn_box(&mut r, &[row], (0, caret));
        assert!(cols[0].is_sorted(), "{row}: {cols:?} {xs:?}");
    }
}

#[test]
fn claude_prompt_cursor_uses_logical_offset_with_a_nonbreaking_separator() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    // Captured from the live Claude input: visual cells include a
    // leading cursor placeholder, but CSI positions the cursor by its
    // logical offset from column 2, not by the visual cell's column.
    let cells = row_cells(">  رشؤملاو ةيبرعلا رابتخا", 0);
    assert_eq!(
        cells[24].c, 'ا',
        "fixture must match the live visual cell under CSI's cursor"
    );
    let cursor = r
        .draw_line_tui(
            &mut Vec::new(),
            (0, 0, 900, 120),
            0,
            40,
            &cells,
            true,
            false,
            Some(24),
            ParagraphDir::Default,
            None,
        )
        .unwrap();
    assert!(
        cursor.0 <= (3.0 * r.cell_w).round() as i32,
        "end cursor must be at the left edge of Arabic, got {cursor:?}"
    );
    let home = r
        .draw_line_tui(
            &mut Vec::new(),
            (0, 0, 900, 120),
            0,
            40,
            &cells,
            true,
            false,
            Some(2),
            ParagraphDir::Default,
            None,
        )
        .unwrap();
    assert!(
        home.0 > cursor.0,
        "Home must reach the logical start on the right"
    );
}

#[test]
fn hidden_terminal_cursor_is_not_drawn_over_an_apps_own_cursor() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 30, rows: 3 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    p.advance(&mut t, b"\x1b[?25lclaude");
    let view = PaneView {
        rect: (0, 0, 500, 120),
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: true,
        bordered: false,
        claude: true,
        claude_from: None,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    let mut out = Vec::new();
    r.draw_pane(&mut out, &view, &t);
    assert!(!out.iter().any(|v| v.color == c4(r.fg, 170)));
}

fn row_cells(text: &str, start: usize) -> Vec<CellInfo> {
    text.chars()
        .enumerate()
        .map(|(i, c)| CellInfo {
            col: start + i,
            w: 1,
            c,
            zw: None,
            fg: FG,
            bg: BG,
            style: 0,
            ul: FG,
        })
        .collect()
}

#[test]
fn tui_fields_respect_pane_edges_and_leave_vertical_room_for_marks() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let clip = (100, 20, 90, 150);
    let cells = row_cells("مَرْحَبًا بالعالم", 6);
    let mut out = Vec::new();
    r.draw_line_tui(
        &mut out,
        clip,
        100,
        40,
        &cells,
        false,
        false,
        None,
        ParagraphDir::Default,
        None,
    );
    assert!(!out.is_empty());
    assert!(out
        .iter()
        .all(|v| v.pos[0] >= 100.0 && v.pos[0] <= 190.0 && v.pos[1] >= 20.0 && v.pos[1] <= 170.0));
}

#[test]
fn prose_with_double_spaces_is_not_classified_as_tui() {
    assert!(!is_tui_row(&row_cells("مرحبا بالعالم  هذا نثر عربي", 0)));
    assert!(is_tui_row(&row_cells("│ مرحبا بالعالم │", 0)));
    assert!(is_tui_row(&row_cells("مرحبا   STATUS", 0)));
}

#[test]
fn claude_visual_arabic_field_renders_like_its_logical_text() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let cells = row_cells("ابحرم", 2);
    let logical = row_cells("مرحبا", 2);
    let clip = (0, 0, 500, 200);
    let left = (2.0 * r.cell_w).round() as i32;
    let width = (7.0 * r.cell_w).round() as i32 - left;
    let mut actual = Vec::new();
    r.draw_line_tui(
        &mut actual,
        clip,
        0,
        40,
        &cells,
        true,
        false,
        None,
        ParagraphDir::Default,
        None,
    );
    let mut expected = Vec::new();
    r.draw_line_bidi(
        &mut expected,
        (left, 0, width, 200),
        left,
        40,
        width,
        &logical,
        false,
        None,
        ParagraphDir::Default,
        None,
        false,
    );
    assert!(!actual.is_empty());
    let geometry = |out: Vec<Vertex>| {
        out.into_iter()
            .map(|v| (v.pos, v.uv, v.color, v.layer))
            .collect::<Vec<_>>()
    };
    assert_eq!(geometry(actual), geometry(expected));
}

/// An Arabic line that ends in a Latin word starts with that word in
/// Claude's visual order. Reading the direction there made the row LTR
/// and drew the sentence backwards. The rows are what Claude Code
/// 2.1.358 sent for these texts, its caret cell first.
#[test]
fn claude_arabic_ending_in_latin_keeps_claudes_own_order() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let size = crate::term::TermSize { cols: 40, rows: 3 };
    let pane = (0, 0, 800, 120);
    for sent in [
        "❯\u{a0} test 123 ابحرم",
        "❯\u{a0} test ابحرم 123",
        "❯\u{a0} 123 ابحرم",
        "❯\u{a0} 45 مث test بتكا",
        "❯\u{a0}test 123 ابحرمو الهاو ab",
        "● test ملاعلاب ابحرم",
    ] {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, sent.as_bytes());
        // Claude's caret, on the last cell of the first two rows
        p.advance(&mut t, b"\x1b[17G");
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: true,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.draw_pane(&mut Vec::new(), &view, &t);
        // and none of it left of the field, where the clip hides it
        let left = (2.0 * r.cell_w).round() as i32;
        for (i, c) in sent.chars().enumerate().skip(2) {
            let x = r.cell_geometry[&(pane, 0, i)][0].0;
            assert!(x >= left, "{sent:?} hides {c:?} at {x}");
        }
        // words are drawn in the order Claude sent them, left to right
        let words: Vec<i32> = sent
            .chars()
            .collect::<Vec<_>>()
            .iter()
            .enumerate()
            .filter(|(i, c)| {
                **c != ' ' && (*i == 0 || matches!(sent.chars().nth(i - 1), Some(' ' | '\u{a0}')))
            })
            .skip(1)
            .map(|(i, _)| {
                let (x, w, _) = r.cell_geometry[&(pane, 0, i)][0];
                x + w / 2
            })
            .collect();
        assert!(words.len() >= 2, "{sent:?}");
        assert!(words.is_sorted(), "{sent:?} drew its words at {words:?}");
    }
}

/// A table left on the screen after Claude, or printed by any program:
/// an Arabic cell that starts with a number has it on the right, also
/// when the first cell of the row is English.
#[test]
fn a_box_cell_has_a_direction_of_its_own() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let size = crate::term::TermSize { cols: 60, rows: 3 };
    let pane = (0, 0, 1200, 120);
    let row = "│ D │ 256 سطرا │";
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    p.advance(&mut t, row.as_bytes());
    let mut digit_right_of_word = |line_dir: &[ParagraphDir]| {
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.draw_pane(&mut Vec::new(), &view, &t);
        let x = |col: usize| r.cell_geometry[&(pane, 0, col)][0].0;
        x(6) > x(10)
    };
    assert!(digit_right_of_word(&[]));
    assert!(!digit_right_of_word(&[ParagraphDir::Ltr; 3]));
}

/// A header Claude mirrored: its inner border is drawn under the one of
/// the rows around it, and each letter is still found by its grid column.
#[test]
fn a_mirrored_claude_table_row_is_drawn_in_its_columns() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let size = crate::term::TermSize { cols: 60, rows: 3 };
    let pane = (0, 0, 1200, 120);
    let sent = "  │             فصولا             │ ةادألا │";
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    p.advance(&mut t, sent.as_bytes());
    let view = PaneView {
        rect: pane,
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: true,
        bordered: false,
        claude: true,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    r.draw_pane(&mut Vec::new(), &view, &t);
    let x = |col: usize| r.cell_geometry[&(pane, 0, col)][0].0;
    let at = |col: usize| (col as f32 * r.cell_w).round() as i32;
    let borders: Vec<usize> = (sent.chars().enumerate())
        .filter(|(_, c)| *c == '│')
        .map(|(i, _)| i)
        .collect();
    assert_eq!(borders, [2, 34, 43]);
    assert_eq!(x(2), at(2));
    assert_eq!(x(34), at(11), "the inner border goes back to its column");
    assert_eq!(x(43), at(43));
    // the first header word is left of that border, the second right
    for col in 36..42 {
        assert!(x(col) > at(2) && x(col) < at(11), "column {col}");
    }
    for col in 16..21 {
        assert!(x(col) > at(11) && x(col) < at(43), "column {col}");
    }
}

/// Marks take no column of their own, whichever side of the text the
/// padding ends up on.
#[test]
fn a_table_row_with_marks_keeps_its_last_border() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    for logical in [
        "│ A    │ قديم عند الهدوء │ 256 سطرًا لكل قفل │",
        "│ C    │ قديم عند الهدوء │ سطرًا لكل قفل     │",
        "│ C    │ قديم عند الهدوء │ سطرا لكل قفل     │",
        "│ D    │ قديم جدًا        │ 256 سطرا لكل قفل │",
    ] {
        let clusters = |s: &str| {
            let mut v: Vec<String> = Vec::new();
            for c in s.chars() {
                match v.last_mut() {
                    Some(l) if crate::bidi::is_combining(c) => l.push(c),
                    _ => v.push(c.to_string()),
                }
            }
            v
        };
        let info = unicode_bidi::BidiInfo::new(logical, None);
        let para = &info.paragraphs[0];
        let (levels, runs) = info.visual_runs(para, para.range.clone());
        let sent: String = runs
            .into_iter()
            .flat_map(|run| {
                let mut c = clusters(&logical[run.clone()]);
                if levels[run.start].is_rtl() {
                    c.reverse();
                }
                c
            })
            .collect();
        let size = crate::term::TermSize { cols: 60, rows: 3 };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, sent.as_bytes());
        let view = PaneView {
            rect: (0, 0, 1200, 120),
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: true,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.draw_pane(&mut Vec::new(), &view, &t);
        let last = clusters(&sent).len() - 1;
        let x = r.cell_geometry[&((0, 0, 1200, 120), 0, last)][0].0;
        assert_eq!(x, (last as f32 * r.cell_w).round() as i32, "{logical}");
    }
}

#[test]
fn close_guard_buttons_stay_inside_and_hit_the_drawn_regions() {
    use crate::keep::Answer;
    for scale in [1.0, 1.5, 2.0] {
        let mut r = Renderer::new(scale, &crate::config::UserConfig::default(), 0.0);
        for (fw, fh) in [(300, 400), (800, 600), (1600, 900)] {
            let lay = r.close_guard_layout(fw, fh, false);
            let (x, y, w, h) = lay.card;
            assert!(x >= 0 && y >= 0 && x + w <= fw as i32 && y + h <= fh as i32);
            for (rect, confirm) in [(lay.keep, Answer::Cancel), (lay.close, Answer::Stop)] {
                let (bx, by, bw, bh) = rect;
                assert!(bx >= x && by >= y && bw > 0 && bh >= 44);
                assert!(bx + bw <= x + w && by + bh <= y + h);
                assert_eq!(
                    lay.hit((bx + bw / 2) as f64, (by + bh / 2) as f64),
                    Some(confirm)
                );
            }
            // Arabic: the first answer is the one on the right, or on top
            // where the window has no room for a row
            let (stop, stay) = (lay.close, lay.keep);
            assert!(stay.0 + stay.2 <= stop.0 || stop.1 + stop.3 <= stay.1);
            assert!(lay.text.1 + lay.text.3 <= lay.keep.1);
            assert_eq!(lay.hit(0.0, 0.0), None);
        }
    }
}

/// The card that can keep the programs: three buttons that never touch,
/// and labels whole in every language, in a row or stacked.
#[test]
fn theme_names_are_arabic_only_in_the_arabic_interface() {
    let before = crate::lang::get();
    for lang in crate::lang::Lang::ALL {
        crate::lang::set(lang);
        for t in THEMES {
            let arabic = t.label().chars().any(crate::bidi::is_rtl_script);
            assert!(!arabic || lang.id() == "ar", "{}: {}", lang.id(), t.label());
        }
    }
    crate::lang::set(before);
}

#[test]
fn the_keep_card_shows_every_label_whole_in_every_language() {
    use crate::keep::Answer;
    use crate::lang::{set, Lang};
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for lang in Lang::ALL {
        set(lang);
        r.language_changed();
        for (fw, fh) in [(420, 420), (1100, 700)] {
            let lay = r.close_guard_layout(fw, fh, true);
            let (x, y, w, h) = lay.card;
            assert!(x >= 0 && y >= 0 && x + w <= fw as i32 && y + h <= fh as i32);
            let buttons = [
                (lay.run, Answer::Keep),
                (lay.close, Answer::Stop),
                (lay.keep, Answer::Cancel),
            ];
            for (i, (rect, answer)) in buttons.into_iter().enumerate() {
                let (bx, by, bw, bh) = rect;
                assert!(bx >= x + 16 && bx + bw <= x + w - 16, "{lang:?}");
                assert!(by >= lay.text.1 + lay.text.3 && by + bh <= y + h);
                let middle = ((bx + bw / 2) as f64, (by + bh / 2) as f64);
                assert_eq!(lay.hit(middle.0, middle.1), Some(answer));
                for (other, _) in &buttons[i + 1..] {
                    let apart = bx + bw < other.0 || other.0 + other.2 < bx;
                    assert!(apart || by + bh < other.1, "{lang:?} {fw}: buttons touch");
                }
                let label = &keep_card_labels()[i];
                r.use_ui_metrics(true); // as the card is drawn
                let shown = r.guard_label(label, (bw - 12) as f32);
                r.use_ui_metrics(false);
                assert_eq!(&shown, label, "{lang:?} {fw}");
            }
        }
    }
    set(Lang::Ar);
}

#[test]
fn close_guard_truncates_long_commands_without_overflow() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let label = r.guard_label(&"أمر طويل جداً mixed-command ".repeat(100), 180.0);
    assert!(label.ends_with('…'));
    let seg = [Seg {
        text: label,
        fg: r.fg,
        style: ST_BOLD,
    }];
    assert!(r.measure(&seg, true) <= 180.0);
}

#[test]
fn arabic_tui_text_does_not_move_an_anchored_status() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 80, rows: 4 };
    let mut status_x = |prefix: &str, claude: bool| {
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let bytes = format!("\x1b[?1049h\x1b[2;3H{prefix}\x1b[2;41H\x1b[31mSTATUS");
        let mut processor: Processor = Processor::new();
        processor.advance(&mut t, bytes.as_bytes());
        let view = PaneView {
            rect: (0, 0, 1000, 120),
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude,
            claude_from: None,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let mut out = Vec::new();
        r.draw_pane(&mut out, &view, &t);
        let red = c4(r.ansi_rgb(AnsiColor::Named(NamedColor::Red)), 255);
        out.iter()
            .filter(|v| v.color == red)
            .map(|v| v.pos[0])
            .fold(f32::INFINITY, f32::min)
    };
    for claude in [false, true] {
        let expected = status_x("", claude);
        let actual = status_x("مرحبا بالعالم", claude);
        assert!(expected.is_finite() && actual.is_finite());
        assert!(
            (expected - actual).abs() <= 1.0,
            "Arabic moved the status from {expected} to {actual}, claude={claude}"
        );
    }
}

/// On the primary screen Box Drawing makes a row TUI fields, and so do
/// columns set with blanks (`ls`). One gap of two blanks between two Arabic
/// sentences, Powerline prompts, and block-element bars stay one line, and so
/// does the row being typed.
#[test]
fn primary_screen_box_rows_take_the_field_path() {
    let p = |t: &str| tui_path(false, false, false, &row_cells(t, 0));
    assert!(p("│ 1. Trust folder (سلام abc مرحبا) │"));
    assert!(p("╭── سلام"));
    assert!(p("├── ملف.txt"));
    assert!(p("───── مرحبا"));
    assert!(!p("مرحبا بالعالم  هذا نثر"));
    assert!(p("مرحبا   STATUS"));
    assert!(p("تقرير.pdf  main.rs"));
    assert!(!p("    مرحبا بالعالم"));
    assert!(!p("رمز `│` في النص"));
    let typed = row_cells("مرحبا   STATUS", 0);
    assert!(!tui_path(false, false, true, &typed));
    assert!(!p("\u{e0b0} C:\\سلام"));
    assert!(!p("████ تحميل"));
    for (claude, alt) in [(true, false), (false, true), (true, true)] {
        for t in [
            "│ مرحبا بالعالم │",
            "مرحبا   STATUS",
            "مرحبا بالعالم  هذا نثر",
        ] {
            let cells = row_cells(t, 0);
            assert_eq!(
                tui_path(claude, alt, false, &cells),
                is_tui_row(&cells),
                "{t:?} claude={claude} alt={alt}"
            );
        }
    }
}

/// An inline TUI (Gemini CLI's dialogs) draws boxes on the primary
/// screen. Arabic inside the box must not drag its closing border.
#[test]
fn primary_screen_box_border_stays_on_its_column() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 80, rows: 4 };
    let mut border_x = |prefix: &str| {
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let bytes = format!("\x1b[2;1H│ {prefix}\x1b[2;41H\x1b[31m│");
        let mut processor: Processor = Processor::new();
        processor.advance(&mut t, bytes.as_bytes());
        let view = PaneView {
            rect: (0, 0, 1000, 120),
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let mut out = Vec::new();
        r.draw_pane(&mut out, &view, &t);
        let red = c4(r.ansi_rgb(AnsiColor::Named(NamedColor::Red)), 255);
        out.iter()
            .filter(|v| v.color == red)
            .map(|v| v.pos[0])
            .fold(f32::INFINITY, f32::min)
    };
    let expected = border_x("");
    let actual = border_x("1. Trust (سلام abc مرحبا)");
    assert!(expected.is_finite() && actual.is_finite());
    assert!(
        (expected - actual).abs() <= 1.0,
        "Arabic moved the border from {expected} to {actual}"
    );
}

/// Grid-drawn cells of a field row (borders, box glyphs) answer
/// `hit_cell` with their own column, so a click there does not fall
/// back to whole-line shaping and land cells away.
#[test]
fn primary_screen_field_rows_click_on_their_grid_cells() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 80, rows: 4 };
    let rect = (0, 0, 1000, 120);
    for (bytes, col) in [
        ("\x1b[2;1H\x1b[31m├\x1b[0m── ملف.txt", 0),
        ("\x1b[2;1H│ 1. Trust (سلام abc مرحبا)\x1b[2;41H\x1b[31m│", 40),
    ] {
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut processor: Processor = Processor::new();
        processor.advance(&mut t, bytes.as_bytes());
        let view = PaneView {
            rect,
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.begin_frame();
        let mut out = Vec::new();
        r.draw_pane(&mut out, &view, &t);
        let red = c4(r.ansi_rgb(AnsiColor::Named(NamedColor::Red)), 255);
        let x = out
            .iter()
            .filter(|v| v.color == red)
            .map(|v| v.pos[0])
            .fold(f32::INFINITY, f32::min);
        assert!(x.is_finite(), "{bytes:?}: no red glyph drawn");
        assert_eq!(
            r.hit_cell(rect, 1, x as f64 + 1.0).map(|h| h.0),
            Some(col),
            "{bytes:?}"
        );
    }
}

/// A prompt glyph after a box's left border (`│ > …`, Gemini's input)
/// stays on its column instead of joining the Arabic field.
#[test]
fn boxed_prompt_glyph_stays_on_its_column() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let marker = (250, 10, 10);
    let mut cells = row_cells("│ > مرحبا      │", 0);
    cells[2].fg = marker;
    let mut out = Vec::new();
    r.draw_line_tui(
        &mut out,
        (0, 0, 1000, 120),
        100,
        40,
        &cells,
        false,
        false,
        None,
        ParagraphDir::Rtl,
        None,
    );
    let x = out
        .iter()
        .filter(|v| v.color == c4(marker, 255))
        .map(|v| v.pos[0])
        .fold(f32::INFINITY, f32::min);
    let grid = 100.0 + 2.0 * r.cell_w;
    assert!(
        x.is_finite() && (x - grid).abs() < r.cell_w,
        "prompt at {x}, its column starts at {grid}"
    );
}

/// A click resolves through the path the row was drawn with.
#[test]
fn snapshot_and_paint_agree_on_the_tui_path() {
    let texts = [
        "│ 1. Trust folder (سلام abc مرحبا) │",
        "╭── سلام",
        "├── ملف.txt",
        "───── مرحبا",
        "مرحبا بالعالم  هذا نثر",
        "مرحبا   STATUS",
        "\u{e0b0} C:\\سلام",
        "████ تحميل",
    ];
    for t in texts {
        let snaps: Vec<SnapCell> = t
            .chars()
            .enumerate()
            .map(|(i, c)| SnapCell {
                col: i,
                w: 1,
                c,
                zw: vec![],
                fg: AnsiColor::Named(NamedColor::Foreground),
                bg: AnsiColor::Named(NamedColor::Background),
                flags: Flags::empty(),
            })
            .collect();
        for (claude, alt) in [(false, false), (true, false), (false, true)] {
            assert_eq!(
                snap_tui_path(claude, alt, &snaps),
                tui_path(claude, alt, false, &row_cells(t, 0)),
                "{t:?} claude={claude} alt={alt}"
            );
        }
    }
}

#[test]
fn tab_viewport_keeps_active_visible_and_clear_of_controls() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let titles = vec!["a long terminal title"; 20];
    for width in [400, 800, 1600] {
        for active in 0..titles.len() {
            let rects = r.tab_rects(width, &titles, active);
            assert!(rects.iter().any(|(i, _, _)| *i == active));
            r.tabs_hidden = titles.len() - rects.len();
            r.tabs_end = r.end_of_tabs(width, &rects);
            let search = r.tabs_button_rect(width);
            for control in r.tab_controls(width) {
                let apart = |a: Rect, b: Rect| a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0;
                assert!(apart(control, search), "{control:?} over {search:?}");
                for &(_, x, w) in &rects {
                    assert!(x >= 0 && w > 0 && x + w <= width as i32);
                    assert!(control.2 == 0 || apart(control, (x, 0, w, 0)));
                }
            }
        }
    }
}

#[test]
fn the_new_tab_button_follows_the_last_tab_and_the_count_follows_it() {
    let tab = |i: usize| TabInfo {
        title: format!("tab number {i}"),
        color: None,
        busy: false,
        attention: false,
        active: i == 0,
        progress: None,
        icon: crate::icons::TERMINAL,
    };
    for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
        crate::lang::set(lang);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for count in [1, 40] {
            let tabs: Vec<_> = (0..count).map(tab).collect();
            r.draw_chrome(&mut Vec::new(), 1000, 700, &tabs, None, None);
            let titles: Vec<_> = tabs.iter().map(|t| t.title.as_str()).collect();
            let shown = r.tab_rects(1000, &titles, 0);
            let end = r.end_of_tabs(1000, &shown);
            let [plus, more] = r.tab_controls(1000);
            assert_eq!(r.flip(plus, 1000).0, end);
            let centre = |b: Rect| ((b.0 + b.2 / 2) as f64, (b.1 + b.3 / 2) as f64);
            let hit = |r: &Renderer, b| {
                let (x, y) = centre(b);
                r.tab_control_hit(1000, x, y)
            };
            assert_eq!(hit(&r, plus), Some(0));
            assert_eq!(
                more.2 > 0,
                shown.len() < count,
                "only for tabs out of sight"
            );
            if more.2 > 0 {
                assert_eq!(hit(&r, more), Some(1));
            }
            r.set_bar_hidden(true);
            assert_eq!(hit(&r, plus), None);
            r.set_bar_hidden(false);
        }
    }
    crate::lang::set(crate::lang::Lang::Ar);
}

#[test]
fn chrome_buttons_hit_where_they_were_drawn() {
    // Drawn under UI metrics, hit-tested from event handlers under the
    // terminal's: the geometry must not depend on which is active.
    let mut r = Renderer::new(1.5, &crate::config::UserConfig::default(), 0.0);
    r.use_ui_metrics(true);
    let drawn = (r.settings_button_rect(1200), r.tab_controls(1200));
    r.use_ui_metrics(false);
    assert_eq!((r.settings_button_rect(1200), r.tab_controls(1200)), drawn);
}

#[test]
fn tab_close_hits_the_drawn_control_and_misses_the_title() {
    let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let titles = ["shell-one", "shell-two", "shell-three"];
    let closes = r.tab_close_rects(900, &titles, 1);
    assert_eq!(closes.len(), 3, "each tab gets a close control");
    for &(i, (x, y, w, h)) in &closes {
        assert_eq!(
            r.tab_close_at(900, &titles, 1, (x + w / 2) as f64, (y + h / 2) as f64),
            Some(i)
        );
    }
    // the icon of the active tab is not the close control
    let rects = r.tab_rects(900, &titles, 1);
    let &(_, tx, tw) = rects.iter().find(|(i, _, _)| *i == 1).unwrap();
    let icon = crate::lang::lead_x(tx, tw, 20, 0);
    assert_eq!(r.tab_close_at(900, &titles, 1, icon as f64, 20.0), None);
}

#[test]
fn english_counts_and_menus_open_toward_the_reading_direction() {
    use crate::lang::{set, Lang};
    assert_eq!(english_count(1, "line"), "1 line");
    assert_eq!(english_count(3, "char"), "3 chars");
    assert_eq!(english_count(0, "line"), "0 lines");
    let frame = (1000, 800);
    set(Lang::En);
    // room on the right: the menu opens right of the pointer
    assert_eq!(menu_origin((600.0, 300.0), (250, 400), frame), (600, 300));
    // no room on the right: it flips left
    assert_eq!(menu_origin((900.0, 300.0), (250, 400), frame), (650, 300));
    assert_eq!(palette_hint(0), "No results · Esc close");
    set(Lang::Ar);
    assert_eq!(menu_origin((600.0, 300.0), (250, 400), frame), (350, 300));
}

#[test]
fn the_group_chip_pushes_the_tabs_along_and_hits_where_it_is_drawn() {
    const W: usize = 900;
    let titles = ["shell-one", "shell-two"];
    for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
        crate::lang::set(lang);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        // read from the bar's start, whichever edge that is
        let start = |r: &Renderer, rect: Rect| r.flip(rect, W).0;
        let end = |r: &Renderer, rect: Rect| r.flip(rect, W).0 + rect.2;
        let slot = |(_, x, w): (usize, i32, i32)| (x, 0, w, 0);
        let mid = |rect: Rect| (rect.0 + rect.2 / 2) as f64;
        let first = r.tab_rects(W, &titles, 0)[0];
        let button = r.side_button_rect(W);
        assert!(start(&r, slot(first)) >= end(&r, button));
        assert!(r.side_button_hit(W, mid(button), 20.0));
        assert!(!r.side_button_hit(W, mid(slot(first)), 20.0));
        assert!(!r.group_chip_hit(W, mid(slot(first)), 20.0));
        r.set_group_chip(Some(("مجموعة 2".into(), false)));
        let chip = r.group_chip_rect(W).unwrap();
        let rects = r.tab_rects(W, &titles, 0);
        assert!(start(&r, slot(rects[0])) >= end(&r, chip));
        assert_eq!(rects.len(), 2);
        assert!(r.group_chip_hit(W, mid(chip), 20.0));
        assert!(!r.group_chip_hit(W, mid(slot(rects[0])), 20.0));
        // the close controls moved with their tabs
        for (_, close) in r.tab_close_rects(W, &titles, 0) {
            assert!(start(&r, close) > end(&r, chip));
        }
        // a hidden bar has no chip to hit
        r.set_bar_hidden(true);
        assert!(!r.group_chip_hit(W, mid(chip), 20.0));
        assert!(!r.side_button_hit(W, mid(button), 20.0));
    }
    crate::lang::set(crate::lang::Lang::Ar);
}

/// An image in some cells of a row must not change how the Arabic in
/// the other cells is shaped. The grid still holds logical text, and
/// the bidi path produces the same boxes it would without the image.
#[test]
fn arabic_beside_an_image_keeps_the_same_shaping() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    use base64::Engine;

    let size = crate::term::TermSize { cols: 40, rows: 4 };
    let mut with_img = Term::new(Config::default(), &size, VoidListener);
    let mut plain = Term::new(Config::default(), &size, VoidListener);
    let mut p1 = Processor::new();
    let mut p2 = Processor::new();
    let mut m1 = crate::term::SessionMeta::default();
    let mut m2 = crate::term::SessionMeta::default();
    let mut c1 = Vec::new();
    let mut c2 = Vec::new();
    let px = base64::engine::general_purpose::STANDARD.encode([255u8, 0, 0]);
    let img = format!("\x1b_Ga=T,f=24,s=1,v=1,c=2,r=1,C=1,q=2;{px}\x1b\\");
    let arabic = "\x1b[1;12Hمرحبا";
    crate::term::process_chunk(&mut p1, &mut with_img, &mut m1, &mut c1, img.as_bytes());
    crate::term::process_chunk(&mut p1, &mut with_img, &mut m1, &mut c1, arabic.as_bytes());
    crate::term::process_chunk(&mut p2, &mut plain, &mut m2, &mut c2, arabic.as_bytes());
    assert_eq!(m1.images.placement_count(), 1);

    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 800, 200);
    let view = PaneView {
        rect: pane,
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: false,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    let boxes = |r: &mut Renderer, term: &Term<VoidListener>| {
        r.begin_frame();
        r.draw_pane(&mut Vec::new(), &view, term);
        (11..16)
            .map(|col| r.cell_geometry.get(&(pane, 0, col)).cloned())
            .collect::<Vec<_>>()
    };
    let shaped = boxes(&mut r, &with_img);
    let alone = boxes(&mut r, &plain);
    assert!(
        shaped.iter().any(|b| b.is_some()),
        "the row took the bidi path"
    );
    assert_eq!(
        shaped, alone,
        "Arabic boxes changed because an image shared the row"
    );
}

/// Arabic must shape to real glyphs (no .notdef) through the fallback
/// chain — this is Bayan's reason to exist. If this fails, the renderer
/// is drawing blank lines for Arabic output.
#[test]
fn arabic_shapes_to_real_glyphs() {
    let mut fs = FontSystem::new();
    fs.db_mut().load_font_data(AMIRI.to_vec());
    let metrics = Metrics::new(15.0, 21.0);
    let mut b = Buffer::new(&mut fs, metrics);
    b.set_wrap(Wrap::None);
    b.set_size(Some(500.0), Some(21.0));
    b.set_text("مرحبا بالعالم", &base_attrs(), Shaping::Advanced, None);
    b.shape_until_scroll(&mut fs, false);
    let run = b.layout_runs().next().expect("one layout run");
    assert!(!run.glyphs.is_empty(), "no glyphs laid out at all");
    let notdef = run.glyphs.iter().filter(|g| g.glyph_id == 0).count();
    assert_eq!(
        notdef, 0,
        ".notdef glyphs: Arabic fell through the fallback"
    );
    assert!(
        run.line_w > 10.0,
        "line width {} suspiciously small",
        run.line_w
    );
}

/// Latin text must keep working through the same path.
#[test]
fn latin_shapes_to_real_glyphs() {
    let mut fs = FontSystem::new();
    fs.db_mut().load_font_data(AMIRI.to_vec());
    let metrics = Metrics::new(15.0, 21.0);
    let mut b = Buffer::new(&mut fs, metrics);
    b.set_wrap(Wrap::None);
    b.set_size(Some(500.0), Some(21.0));
    b.set_text("Hello Bayan 123", &base_attrs(), Shaping::Advanced, None);
    b.shape_until_scroll(&mut fs, false);
    let run = b.layout_runs().next().expect("one layout run");
    assert_eq!(run.glyphs.iter().filter(|g| g.glyph_id == 0).count(), 0);
}

/// The cursor on an RTL row must map through the layout: logical char 0
/// (rightmost visually) sits at a HIGHER x than the last logical char.
/// This is what makes the block cursor land on the letter it edits.
#[test]
fn rtl_cursor_maps_through_the_layout() {
    let mut fs = FontSystem::new();
    fs.db_mut().load_font_data(AMIRI.to_vec());
    let mut b = Buffer::new(&mut fs, Metrics::new(15.0, 21.0));
    b.set_wrap(Wrap::None);
    b.set_size(Some(1_000_000.0), Some(21.0));
    let text = "مرحبا"; // 5 chars x 2 bytes
    b.set_text(text, &base_attrs(), Shaping::Advanced, Some(Align::Left));
    b.shape_until_scroll(&mut fs, false);
    let hl = |b: &Buffer, b0: usize, b1: usize| -> f32 {
        for run in b.layout_runs() {
            // 0.19: highlight is an iterator of segment rects
            if let Some((x, _)) = run
                .highlight(
                    cosmic_text::Cursor::new(0, b0),
                    cosmic_text::Cursor::new(0, b1),
                )
                .next()
            {
                return x;
            }
        }
        panic!("no highlight for byte range {b0}..{b1}");
    };
    let first = hl(&b, 0, 2); // م — visually rightmost
    let last = hl(&b, 8, 10); // ا — visually leftmost
    assert!(
        first > last,
        "RTL mapping inverted: first logical char at x={first}, last at x={last}"
    );
}

/// A numeric host has no strong LTR character. One Hebrew or Arabic
/// letter in the path used to make the whole status line RTL, so
/// `github.com` drew on the left. The status line forces paragraph LTR
/// and isolates the path, so the host stays first.
#[test]
fn status_bar_shapes_ipv4_host_before_rtl_path() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let parts = crate::link::host_tooltip("https://1.2.3.4/א/github.com/ا/login");
    let line = status_line_text(&parts, 80);
    assert!(line.starts_with("https://1.2.3.4"), "{line}");
    assert!(
        line.contains('\u{2066}') && line.contains('\u{2069}'),
        "{line}"
    );
    let key = r.ensure_shaped_dir(&[Seg::plain(line.clone(), FG)], false, true);
    let buffer = &r.cache_hot[&key].buffer;
    assert_eq!(buffer.is_rtl(0), Some(false));
    let host_end = "https://1.2.3.4".len();
    let git = line.find("github.com").expect("path tail");
    let host_x = min_glyph_x(buffer, 0, host_end);
    let git_x = min_glyph_x(buffer, git, git + "github.com".len());
    assert!(
        host_x < git_x,
        "host x {host_x} is not left of github x {git_x}: {line}"
    );

    let raw = "1.2.3.4/א/github.com/ا/login";
    let raw_key = r.ensure_shaped(&[Seg::plain(raw, FG)], false);
    assert_eq!(
        r.cache_hot[&raw_key].buffer.is_rtl(0),
        Some(true),
        "auto direction should still flip a numeric host"
    );
    // The scheme is a strong LTR letter. This line has none, so only the
    // forced paragraph level keeps it LTR.
    let forced = r.ensure_shaped_dir(&[Seg::plain("א/1.2.3.4", FG)], false, true);
    assert_eq!(r.cache_hot[&forced].buffer.is_rtl(0), Some(false));
    let auto = r.ensure_shaped(&[Seg::plain("א/1.2.3.4", FG)], false);
    assert_eq!(r.cache_hot[&auto].buffer.is_rtl(0), Some(true));
}

fn min_glyph_x(buffer: &Buffer, start: usize, end: usize) -> f32 {
    let mut best = f32::MAX;
    for run in buffer.layout_runs() {
        for g in run.glyphs {
            if g.end > start && g.start < end {
                best = best.min(g.x);
            }
        }
    }
    assert!(best < f32::MAX, "no glyphs in {start}..{end}");
    best
}

/// A click on the left of an RTL word is the last logical column, and
/// Arabic-Indic digits stay left-to-right. This is the inverse of the
/// cursor mapping above: the pointer has to land on the glyph it sees.
#[test]
fn shaped_rtl_pointer_maps_to_the_logical_column() {
    let mut fs = FontSystem::new();
    fs.db_mut().load_font_data(AMIRI.to_vec());
    let shape = |fs: &mut FontSystem, text: &str| {
        let mut b = Buffer::new(fs, Metrics::new(15.0, 21.0));
        b.set_wrap(Wrap::None);
        b.set_size(Some(1_000_000.0), Some(21.0));
        b.set_text(text, &base_attrs(), Shaping::Advanced, Some(Align::Left));
        b.shape_until_scroll(fs, false);
        let mut spans = Vec::new();
        let mut bstart = 0usize;
        for (i, ch) in text.chars().enumerate() {
            let len = ch.len_utf8();
            spans.push((bstart, bstart + len, i));
            bstart += len;
        }
        let mut glyphs = Vec::new();
        for run in b.layout_runs() {
            for g in run.glyphs.iter() {
                glyphs.push(crate::mouse::GlyphSpan {
                    x: g.x,
                    w: g.w,
                    start: g.start,
                    end: g.end,
                    rtl: g.level.is_rtl(),
                });
            }
        }
        crate::mouse::boxes_for_glyphs(&glyphs, 1.0, |byte| {
            crate::mouse::col_for_byte(&spans, byte)
        })
    };
    let boxes = shape(&mut fs, "مرحبا");
    assert!(!boxes.is_empty(), "Arabic shaped to no glyphs");
    let left = boxes
        .iter()
        .min_by(|a, c| a.x0.partial_cmp(&c.x0).unwrap())
        .unwrap();
    let right = boxes
        .iter()
        .max_by(|a, c| a.x1.partial_cmp(&c.x1).unwrap())
        .unwrap();
    assert_eq!(
        left.col, 4,
        "leftmost glyph should be the last logical char"
    );
    assert_eq!(
        right.col, 0,
        "rightmost glyph should be the first logical char"
    );
    assert_eq!(
        crate::mouse::column_for_click(left.x0 + 0.1, &boxes, 10.0, 5, 80, 0),
        4
    );
    assert_eq!(
        crate::mouse::column_for_click(right.x0 + 0.1, &boxes, 10.0, 5, 80, 0),
        0
    );

    // ١٧٥ is a weak LTR run. Mirroring it would hand the program ٥.
    let digits = shape(&mut fs, "١٧٥");
    assert!(!digits.is_empty());
    let dleft = digits
        .iter()
        .min_by(|a, c| a.x0.partial_cmp(&c.x0).unwrap())
        .unwrap();
    let dright = digits
        .iter()
        .max_by(|a, c| a.x1.partial_cmp(&c.x1).unwrap())
        .unwrap();
    assert_eq!(dleft.col, 0, "digit ١ stays on the left");
    assert_eq!(dright.col, 2, "digit ٥ stays on the right");
}

/// Claude stores visual order. After restoration the shaped string is
/// logical, but each byte still names the grid column Claude wrote.
#[test]
fn claude_plan_maps_shaped_bytes_back_to_grid_columns() {
    let cells = |s: &str| -> Vec<CellInfo> {
        s.chars()
            .enumerate()
            .map(|(col, c)| CellInfo {
                col,
                w: 1,
                c,
                zw: None,
                fg: (0, 0, 0),
                bg: BG,
                style: 0,
                ul: (0, 0, 0),
            })
            .collect()
    };
    // non-Claude: the grid IS logical, byte 0 is column 0
    let logical = bidi_plan(
        &cells("مرحبا"),
        false,
        (1, 1, 1),
        None,
        ParagraphDir::Default,
        crate::config::DigitShaping::None,
    )
    .unwrap();
    assert_eq!(logical.byte_cols[0].2, 0);
    assert_eq!(logical.byte_cols.last().unwrap().2, 4);
    assert_eq!(logical.first_blank, 5);

    // Claude wrote the visual order of مرحبا, which is ابحرم.
    // Restoration yields مرحبا; its first char (م) is grid column 4
    // and its last char (ا) is grid column 0 — the left of the screen
    // once cosmic-text shapes the restored line.
    let claude = bidi_plan(
        &cells("ابحرم"),
        true,
        (1, 1, 1),
        None,
        ParagraphDir::Default,
        crate::config::DigitShaping::None,
    )
    .unwrap();
    assert_eq!(claude.segs.len(), 1);
    assert_eq!(claude.segs[0].text, "مرحبا");
    assert_eq!(claude.byte_cols[0].2, 4);
    assert_eq!(claude.byte_cols.last().unwrap().2, 0);
    assert!(claude.cursor_bytes.is_none());

    // trailing blanks are not part of the shaped run
    let mut padded = cells("مرحبا");
    padded.push(CellInfo {
        col: 5,
        w: 1,
        c: ' ',
        zw: None,
        fg: (0, 0, 0),
        bg: BG,
        style: 0,
        ul: (0, 0, 0),
    });
    let plan = bidi_plan(
        &padded,
        false,
        (1, 1, 1),
        Some(0),
        ParagraphDir::Default,
        crate::config::DigitShaping::None,
    )
    .unwrap();
    assert_eq!(plan.first_blank, 5);
    assert_eq!(plan.cursor_bytes, Some((0, "م".len())));

    // SCP's RLM sits in front of the line. Cursor bytes and the column
    // map shift by the mark; the mark itself names the first cell.
    let rtl = bidi_plan(
        &cells("مرحبا"),
        false,
        (1, 1, 1),
        Some(0),
        ParagraphDir::Rtl,
        crate::config::DigitShaping::None,
    )
    .unwrap();
    let n = '\u{200F}'.len_utf8();
    assert!(rtl.segs[0].text.starts_with('\u{200F}'));
    assert_eq!(rtl.cursor_bytes, Some((n, n + "م".len())));
    assert_eq!(rtl.byte_cols[0], (0, n, 0));
    assert_eq!(rtl.byte_cols[1].2, 0);
}

/// Cairo Regular, subset to Arabic, SIL OFL (`tests/fixtures/OFL-Cairo.txt`).
/// The block-cursor test loads it itself so CI does not need the font installed.
const CAIRO_ARABIC: &[u8] = include_bytes!("../../tests/fixtures/Cairo-Arabic.ttf");

fn box_of(r: &Renderer, pane: Rect, col: usize) -> (i32, i32) {
    if let Some(&(x, w, _)) = r.click_boxes.get(&(pane, 0, col)) {
        return (x, w);
    }
    let spans = &r.cell_geometry[&(pane, 0, col)];
    let left = spans.iter().map(|s| s.0).min().unwrap();
    let right = spans.iter().map(|s| s.0 + s.1).max().unwrap();
    (left, right - left)
}

fn cairo_renderer() -> Renderer {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    r.font_system.db_mut().load_font_data(CAIRO_ARABIC.to_vec());
    r.arabic_family = Some("Cairo".into());
    r
}

/// The advance box `draw_line_bidi` stored before ink was united with it.
/// Rounded the same way as the cell quads: each edge, then the gap.
fn advance_box(r: &mut Renderer, text: &str, ch: char) -> (i32, i32) {
    let b0 = text.find(ch).unwrap_or_else(|| panic!("no {ch}"));
    let b1 = b0 + ch.len_utf8();
    let key = r.ensure_shaped(&[Seg::plain(text, FG)], true);
    let mut left = i32::MAX;
    let mut right = i32::MIN;
    let buffer = &r.cache_hot[&key].buffer;
    for run in buffer.layout_runs() {
        let spans = run_spans(&run);
        for (x, w) in highlight_spans(&spans, run.text, b0, b1) {
            left = left.min(x.round() as i32);
            right = right.max((x + w).round() as i32);
        }
    }
    (left, (right - left).max(1))
}

fn cursor_on(r: &mut Renderer, pane: Rect, cells: &[CellInfo], col: usize) -> (i32, i32) {
    r.draw_line_bidi(
        &mut Vec::new(),
        pane,
        0,
        0,
        pane.2,
        cells,
        false,
        Some(col),
        ParagraphDir::Default,
        None,
        true,
    )
    .unwrap_or_else(|| panic!("no block on col {col}"))
}

/// Cairo reh joins outside its advance. The block must be that ink,
/// which is wider than the cell box the advance path draws. On
/// 22bc5d66 the block is the cell box, so this fails there.
#[test]
fn cairo_reh_block_extends_outside_its_cell() {
    let mut r = cairo_renderer();
    let pane = (0, 0, 800, 140);
    let text = "go مرحبا";
    let cells = row_cells(text, 0);
    let reh = cells.iter().position(|c| c.c == 'ر').unwrap();
    r.mapping_context = Some((pane, 0));
    let (bx, bw) = advance_box(&mut r, text, 'ر');
    let cursor = cursor_on(&mut r, pane, &cells, cells[reh].col);
    r.finish_pane_layout(pane);
    let (hx, hw) = box_of(&r, pane, cells[reh].col);
    assert_eq!(
        (hx, hw),
        cursor,
        "a click on reh must use the same box as the block"
    );
    assert!(
        cursor.0 < bx,
        "reh block x {} did not move left of the cell {bx}",
        cursor.0
    );
    let overhang = (cursor.0..bx)
        .find(|&x| r.hit_cell(pane, 0, x as f64 + 0.5).map(|hit| hit.0) == Some(cells[reh].col));
    assert!(
        overhang.is_some(),
        "no point of the ink left of the cell hits reh"
    );
    assert!(
        cursor.1 >= bw + 2,
        "reh block width {} is not wider than its cell {bw}",
        cursor.1
    );
    assert!(
        cursor.0 < bx + bw / 2 && cursor.0 + cursor.1 > bx + bw / 2,
        "reh block {cursor:?} does not cover the cell center {bx}+{bw}"
    );
    assert_ne!(
        (cursor.0, cursor.1),
        (bx, bw),
        "reh block is still the cell box"
    );
}

/// Cairo seen is the wide join. Its ink runs past the cell on both
/// sides; the base build's block is that cell.
#[test]
fn cairo_seen_block_extends_outside_its_cell() {
    let mut r = cairo_renderer();
    let pane = (0, 0, 800, 140);
    let text = "go السلام";
    let cells = row_cells(text, 0);
    let seen = cells.iter().position(|c| c.c == 'س').unwrap();
    r.mapping_context = Some((pane, 0));
    let (bx, bw) = advance_box(&mut r, text, 'س');
    let cursor = cursor_on(&mut r, pane, &cells, cells[seen].col);
    r.finish_pane_layout(pane);
    assert!(
        cursor.1 >= bw + 2,
        "seen block width {} is not wider than its cell {bw}",
        cursor.1
    );
    assert!(
        cursor.0 < bx && cursor.0 + cursor.1 > bx + bw,
        "seen block {cursor:?} does not stick out of the cell {bx}+{bw}"
    );
}

/// Each half of Cairo «لا» is half of one ink box, lam on the right and
/// alef on the left. The base build's halves are the advance split, which
/// is a different width from the ink split.
#[test]
fn cairo_lam_alef_halves_split_the_ink_right_to_left() {
    let mut r = cairo_renderer();
    let pane = (0, 0, 800, 140);
    let text = "go لا";
    let cells = row_cells(text, 0);
    let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
    r.mapping_context = Some((pane, 0));
    let (lx, lw) = advance_box(&mut r, text, 'ل');
    let (ax, aw) = advance_box(&mut r, text, 'ا');
    let on_lam = cursor_on(&mut r, pane, &cells, cells[lam].col);
    let on_alef = cursor_on(&mut r, pane, &cells, cells[lam + 1].col);
    assert!(
        on_alef.0 + on_alef.1 <= on_lam.0 + 1,
        "ا {on_alef:?} must be the left half of ل {on_lam:?}"
    );
    assert!(
        on_lam.0 - on_alef.0 >= 4,
        "the halves are not split, ا {on_alef:?} ل {on_lam:?}"
    );
    assert!(
        (on_lam.1 - lw).abs() >= 1 || (on_alef.1 - aw).abs() >= 1 || on_lam.0 != lx,
        "lam-alef block is still the cell split ل {on_lam:?}/{lx}+{lw} ا {on_alef:?}/{ax}+{aw}"
    );
    let cell_w = r.cell_w.round() as i32;
    assert!(
        on_lam.1 + 2 < cell_w && on_alef.1 + 2 < cell_w,
        "a half is still a cell: ل {on_lam:?} ا {on_alef:?} cell {cell_w}"
    );
}

/// Beh's ink is a pixel narrower than its advance. The block is the
/// union, so it still covers the cell instead of shrinking into a bar.
#[test]
fn cairo_beh_block_covers_its_cell() {
    let mut r = cairo_renderer();
    let pane = (0, 0, 800, 140);
    let text = "go ب";
    let cells = row_cells(text, 0);
    let beh = cells.iter().position(|c| c.c == 'ب').unwrap();
    let (bx, bw) = advance_box(&mut r, text, 'ب');
    let cursor = cursor_on(&mut r, pane, &cells, cells[beh].col);
    assert!(
        cursor.1 >= bw,
        "beh block width {} shrank under its cell {bw}",
        cursor.1
    );
    assert!(
        cursor.0 <= bx && cursor.0 + cursor.1 >= bx + bw,
        "beh block {cursor:?} does not cover its cell {bx}+{bw}"
    );
}

/// A mixed line shapes the Latin too. `l` and `.` have ink a few pixels
/// wide; the block must stay at least the advance cell, or it reads as
/// the bar cursor. Fails when the block is the ink alone.
#[test]
fn mixed_line_thin_latin_block_keeps_the_cell() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, 900, 140);
    let text = "C:\\Users\\me.l>مرحبا";
    let cells = row_cells(text, 0);
    for ch in ['.', 'l'] {
        let col = cells.iter().position(|c| c.c == ch).unwrap();
        let (bx, bw) = advance_box(&mut r, text, ch);
        let cursor = cursor_on(&mut r, pane, &cells, cells[col].col);
        assert!(
            cursor.1 >= bw,
            "{ch:?} block width {} shrank under its cell {bw}",
            cursor.1
        );
        assert!(
            cursor.0 <= bx && cursor.0 + cursor.1 >= bx + bw,
            "{ch:?} block {cursor:?} does not cover its cell {bx}+{bw}"
        );
    }
}

/// «لَا» is lam, a fatha, then alef. The fatha used to hide the lam from
/// the ligature check, so the two halves were not one ink box.
#[test]
fn lam_alef_with_fatha_still_splits_right_to_left() {
    let text = "لَا";
    let lam_end = "لَ".len();
    let spans = vec![
        crate::mouse::GlyphSpan {
            x: 8.0,
            w: 10.0,
            start: 0,
            end: lam_end,
            rtl: true,
        },
        crate::mouse::GlyphSpan {
            x: 0.0,
            w: 6.0,
            start: lam_end,
            end: text.len(),
            rtl: true,
        },
    ];
    let merged = merge_lam_alef(spans, text);
    assert_eq!(merged.len(), 1, "fatha kept lam and alef apart: {merged:?}");
    assert_eq!(merged[0].start, 0);
    assert_eq!(merged[0].end, text.len());
    assert!(merged[0].rtl);
}

/// Amiri, the bundled face, gets the same union: a thin alef does not
/// shrink under its cell, and «لا» still splits with alef on the left.
#[test]
fn amiri_block_covers_the_cell_and_splits_lam_alef() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    r.font_system.db_mut().load_font_data(AMIRI.to_vec());
    r.arabic_family = Some("Amiri".into());
    let pane = (0, 0, 800, 140);
    let text = "go ا";
    let cells = row_cells(text, 0);
    let alef = cells.iter().position(|c| c.c == 'ا').unwrap();
    let (bx, bw) = advance_box(&mut r, text, 'ا');
    let cursor = cursor_on(&mut r, pane, &cells, cells[alef].col);
    assert!(
        cursor.1 >= bw,
        "Amiri alef width {} shrank under its cell {bw}",
        cursor.1
    );
    assert!(
        cursor.0 <= bx && cursor.0 + cursor.1 >= bx + bw,
        "Amiri alef {cursor:?} does not cover its cell {bx}+{bw}"
    );

    let lig = "go لا";
    let lig_cells = row_cells(lig, 0);
    let lam = lig_cells.iter().position(|c| c.c == 'ل').unwrap();
    let on_lam = cursor_on(&mut r, pane, &lig_cells, lig_cells[lam].col);
    let on_alef = cursor_on(&mut r, pane, &lig_cells, lig_cells[lam + 1].col);
    assert!(
        on_alef.0 + on_alef.1 <= on_lam.0 + 1,
        "Amiri ا {on_alef:?} must be left of ل {on_lam:?}"
    );
    assert!(
        on_lam.0 - on_alef.0 >= 4,
        "Amiri halves are not split, ا {on_alef:?} ل {on_lam:?}"
    );
}

/// Amiri puts tanween on the alef inside the lam's cluster, so the two
/// byte ranges share an end. They still have to merge, or the alef block
/// overlaps the lam. «أهلاً» and «مثلاً» are the same cluster.
#[test]
fn lam_alef_with_tanween_is_one_cluster() {
    let text = "abcلاً";
    assert_eq!("abc".len(), 3, "the lam cluster starts at byte 3");
    let lam_cluster = crate::mouse::GlyphSpan {
        x: 37.0,
        w: 7.0,
        start: 3,
        end: 9,
        rtl: true,
    };
    let alef_cluster = crate::mouse::GlyphSpan {
        x: 30.0,
        w: 11.0,
        start: 5,
        end: 9,
        rtl: true,
    };
    let merged = merge_lam_alef(vec![lam_cluster, alef_cluster], text);
    assert_eq!(
        merged.len(),
        1,
        "tanween kept lam and alef apart: {merged:?}"
    );
    assert_eq!(merged[0].start, 3);
    assert_eq!(merged[0].end, 9);
    assert!(merged[0].rtl);
}

/// The live Amiri face: «لاً» splits with alef on the left and the two
/// blocks do not overlap.
#[test]
fn amiri_lam_alef_tanween_halves_do_not_overlap() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    r.font_system.db_mut().load_font_data(AMIRI.to_vec());
    r.arabic_family = Some("Amiri".into());
    let pane = (0, 0, 800, 140);
    let text = "go لاً";
    let cells = row_cells(text, 0);
    let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
    let on_lam = cursor_on(&mut r, pane, &cells, cells[lam].col);
    let on_alef = cursor_on(&mut r, pane, &cells, cells[lam + 1].col);
    assert!(
        on_alef.0 < on_lam.0,
        "Amiri اً {on_alef:?} is not left of ل {on_lam:?}"
    );
    assert!(
        on_alef.0 + on_alef.1 <= on_lam.0 + 1,
        "Amiri اً {on_alef:?} overlaps ل {on_lam:?}"
    );
}

/// A click in the left quarter of «ك» belongs to «ك» even when «م»'s ink
/// reaches it. The advance wins; ink is only the overhang.
#[test]
fn amiri_click_on_the_left_of_kaf_stays_on_kaf() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    r.font_system.db_mut().load_font_data(AMIRI.to_vec());
    r.arabic_family = Some("Amiri".into());
    let pane = (0, 0, 800, 140);
    let text = "مرحبا بكم";
    let cells = row_cells(text, 0);
    let kaf = cells.iter().position(|c| c.c == 'ك').unwrap();
    let meem = cells.iter().rposition(|c| c.c == 'م').unwrap();
    r.begin_frame();
    r.mapping_context = Some((pane, 0));
    r.draw_line_bidi(
        &mut Vec::new(),
        pane,
        0,
        0,
        pane.2,
        &cells,
        false,
        None,
        ParagraphDir::Default,
        None,
        true,
    );
    r.finish_pane_layout(pane);
    r.warm_row_ink(pane, 0);
    let (kx, kw, _) = r.cell_geometry[&(pane, 0, cells[kaf].col)][0];
    let x = kx as f64 + (kw as f64 / 8.0);
    let meem_box = r.click_boxes[&(pane, 0, cells[meem].col)];
    assert!(
        (meem_box.0 as f64) <= x && x < (meem_box.0 + meem_box.1) as f64,
        "meem ink {meem_box:?} does not cover the left quarter of kaf at {x} ({kx}+{kw})"
    );
    assert_eq!(
        r.hit_cell(pane, 0, x).map(|hit| hit.0),
        Some(cells[kaf].col),
        "the left of kaf was given to meem"
    );
}

/// Paint measures ink for the cursor cell and no other. The next frame
/// reuses the box cached on the shaped line.
#[test]
fn ink_is_measured_only_for_the_cursor_cell() {
    let mut r = cairo_renderer();
    let pane = (0, 0, 1600, 140);
    let text = "مرحبا بالعالم مرحبا بالعالم مرحبا بالعالم";
    let cells = row_cells(text, 0);
    assert!(
        cells.len() > 8,
        "the line has to be long enough to show the old cost"
    );
    let draw = |r: &mut Renderer, col: Option<usize>| {
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane.2,
            &cells,
            false,
            col,
            ParagraphDir::Default,
            None,
            true,
        );
    };
    draw(&mut r, None);
    assert_eq!(r.ink_cells, 0, "a frame with no cursor measured ink");
    draw(&mut r, Some(cells[0].col));
    assert_eq!(
        r.ink_cells, 1,
        "a frame measured ink for cells other than the cursor"
    );
    draw(&mut r, Some(cells[0].col));
    assert_eq!(
        r.ink_cells, 0,
        "the cursor cell was measured again instead of using the shaped line"
    );
    draw(&mut r, Some(cells[4].col));
    assert_eq!(
        r.ink_cells, 1,
        "moving the cursor measured more than that cell"
    );
}

/// Selection (and search, which reads the same spans) draws one rect per
/// cell. On 80e64f0 the ink box was stored next to the advance, so an
/// Arabic line went from 78 rect-vertices to 156 and a mixed line from
/// 114 to 228.
#[test]
fn selection_on_arabic_and_mixed_lines_is_one_rect_per_cell() {
    fn rects_for(text: &str) -> usize {
        use alacritty_terminal::{
            event::VoidListener,
            index::{Column, Point, Side},
            selection::{Selection, SelectionType},
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 80, rows: 3 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, text.as_bytes());
        let n = text.chars().count();
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(alacritty_terminal::index::Line(0), Column(0)),
            Side::Left,
        );
        sel.update(
            Point::new(alacritty_terminal::index::Line(0), Column(n - 1)),
            Side::Right,
        );
        t.selection = Some(sel);
        let pane = (0, 0, 2400, 400);
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let mut out = Vec::new();
        r.begin_frame();
        r.draw_pane(&mut out, &view, &t);
        let color = c4(SELECTION_RGBA.0, SELECTION_RGBA.1 as u8);
        let verts = out.iter().filter(|v| v.color == color).count();
        assert_eq!(verts % 6, 0, "{text}: a selection rect is 6 vertices");
        let rects = verts / 6;
        let spans: usize = r
            .cell_geometry
            .iter()
            .filter(|((p, row, col), _)| *p == pane && *row == 0 && *col < n)
            .map(|(_, spans)| spans.len())
            .sum();
        // A Latin row is a grid: it has no shaped spans and the overlay
        // draws one rect per cell anyway. An Arabic or mixed row stores
        // the spans the overlay walks, and there must be one per cell.
        if spans > 0 {
            assert_eq!(spans, n, "{text}: overlay source has one span per cell");
        }
        assert!(
            r.ink_cells <= 1,
            "{text}: painting measured ink for {} cells",
            r.ink_cells
        );
        rects
    }
    let arabic = "مرحبا بالعالم";
    let mixed = r"C:\Users\me.l>مرحبا";
    let latin = "hello world abc";
    assert_eq!(rects_for(arabic), arabic.chars().count());
    assert_eq!(rects_for(mixed), mixed.chars().count());
    assert_eq!(rects_for(latin), latin.chars().count());
}

/// The line classifier: Arabic rows take the BiDi path, others the grid.
#[test]
fn arabic_detection_ranges() {
    assert!(is_arabic('م'));
    assert!(is_arabic('ﻻ')); // presentation form
    assert!(is_arabic('\u{0870}'), "Arabic Extended-B");
    assert!(is_arabic('\u{10EC0}'), "Arabic Extended-C");
    assert!(!is_arabic('a'));
    assert!(!is_arabic('\u{e0b0}')); // powerline triangle -> grid path
    assert!(!is_arabic('─')); // box drawing -> grid path
}
