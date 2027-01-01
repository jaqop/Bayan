use super::*;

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

/// A word in two fonts or weights is shaped in pieces, and the pieces have
/// to follow the word's direction: a menu read `PowerShell מהיר)(`.
#[test]
fn a_right_to_left_word_in_two_styles_stays_in_order() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let seg = |text: &str, style| Seg {
        text: text.into(),
        fg: FG,
        style,
    };
    // Bold needs a weight of its own whatever fonts are installed.
    for segs in [
        [seg("(", 0), seg("מהיר)", ST_BOLD)],
        [seg("ملاحظة", ST_BOLD), seg(":", 0)],
        [seg("חשוב", ST_BOLD), seg("!", 0)],
    ] {
        for before in ["", "שלום ", "שלום PowerShell "] {
            let line = [&[seg(before, 0)], &segs[..]].concat();
            let key = r.ensure_shaped(&line, true);
            let run = &r.cache_hot[&key];
            let split = before.len() + segs[0].text.len();
            let of = |second: bool| {
                run.buffer
                    .layout_runs()
                    .flat_map(|l| l.glyphs.iter())
                    .filter(|g| g.start >= before.len() && (g.start >= split) == second)
                    .map(|g| g.x)
                    .collect::<Vec<_>>()
            };
            let first = of(false).into_iter().fold(f32::MAX, f32::min);
            let second = of(true).into_iter().fold(f32::MIN, f32::max);
            let text: String = line.iter().map(|s| s.text.as_str()).collect();
            assert!(second < first, "{text}: {second} is not left of {first}");
        }
    }
}

/// A line is as wide as its letters. A number before the first
/// right-to-left word was not counted, so the line was drawn that much
/// too far left, over the icon before it.
#[test]
fn a_number_before_a_right_to_left_word_has_its_width() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for text in [
        "#2 · عملي · cmd.exe",
        "50% مكتمل",
        "12 שלום",
        "عملي 12",
        "٣ ملفات",
    ] {
        for ltr in [false, true] {
            let key = r.ensure_shaped_dir(&[Seg::plain(text, FG)], true, ltr);
            let run = &r.cache_hot[&key];
            let glyphs = || run.buffer.layout_runs().flat_map(|l| l.glyphs.iter());
            let sum: f32 = glyphs().map(|g| g.w).sum();
            let first = glyphs().map(|g| g.x).fold(f32::MAX, f32::min);
            assert!((run.natw - sum).abs() < 0.5, "{text}: {} {sum}", run.natw);
            assert!(first > -0.5, "{text} starts at {first}");
        }
    }
}

/// A row of the tab search keeps its order whatever a tab is called: the
/// number first, the folder last, from the side the interface reads from.
#[test]
fn a_tab_search_row_keeps_its_order_beside_an_arabic_name() {
    use crate::lang::Lang;
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for lang in [Lang::Ar, Lang::En] {
        crate::lang::set(lang);
        for name in ["عملي", "work"] {
            let text = crate::quick_open_label("#2", name, "cmd.exe", "", r"C:\عمل\work");
            let key = r.ensure_shaped(&[Seg::plain(text.clone(), FG)], true);
            let run = &r.cache_hot[&key];
            let x = |part: &str| {
                let at = text.find(part).unwrap();
                (run.buffer.layout_runs())
                    .flat_map(|l| l.glyphs.iter())
                    .find(|g| g.start == at)
                    .map(|g| g.x)
                    .unwrap()
            };
            let order = [x("#2"), x(name), x("cmd.exe"), x(r"C:\")];
            let forward = order.windows(2).all(|p| p[0] < p[1]);
            let back = order.windows(2).all(|p| p[0] > p[1]);
            let right = if lang == Lang::Ar { back } else { forward };
            assert!(right, "{lang:?} {name}: {order:?}");
        }
    }
    crate::lang::set(Lang::Ar);
}

/// An RTL paragraph's glyphs end on the pane's right edge. An LTR
/// paragraph, including Arabic inside an LTR line, stays on the left.
/// SCP 2 forces the right edge even for Latin; SCP 1 forces the left
/// edge even for Arabic.
#[test]
fn rtl_paragraph_glyphs_flush_right_and_ltr_stays_left() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane_w = 600;
    let pane = (0, 0, pane_w, 80);
    let extents = |r: &mut Renderer, text: &str, dir: ParagraphDir| -> (i32, i32) {
        let cells = row_cells(text, 0);
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane_w,
            &cells,
            false,
            None,
            dir,
            None,
            true,
        );
        let boxes: Vec<_> = cells
            .iter()
            .filter(|c| c.c != ' ')
            .map(|c| r.cell_geometry[&(pane, 0, c.col)][0])
            .collect();
        let left = boxes.iter().map(|b| b.0).min().unwrap();
        let right = boxes.iter().map(|b| b.0 + b.1).max().unwrap();
        (left, right)
    };
    let (left, right) = extents(&mut r, "سلام", ParagraphDir::Default);
    assert!(
        (right - pane_w).abs() <= 2,
        "auto RTL (first strong is Arabic) must end at {pane_w}, got {right}"
    );
    assert!(
        left > pane_w / 4,
        "auto RTL must leave the left edge, left={left}"
    );
    let (left, right) = extents(&mut r, "hello", ParagraphDir::Rtl);
    assert!(
        (right - pane_w).abs() <= 2,
        "SCP 2 must flush right, got {right}"
    );
    assert!(left > pane_w / 4, "SCP 2 left the left edge, left={left}");
    let (left, right) = extents(&mut r, "سلام", ParagraphDir::Ltr);
    assert!(left <= 2, "SCP 1 stays on the left, left={left}");
    assert!(
        right < pane_w - 40,
        "SCP 1 is not flush right, right={right}"
    );
    let (left, right) = extents(&mut r, "C:\\>مرحبا", ParagraphDir::Default);
    assert!(left <= 2, "an LTR prompt stays on the left, left={left}");
    assert!(
        right < pane_w / 2,
        "an LTR prompt is not flush right, right={right}"
    );
}

/// English then Arabic is an LTR paragraph and stays left. Arabic then
/// English is an RTL paragraph: the Arabic starts at the right edge and
/// the English sits to its left.
#[test]
fn mixed_arabic_and_english_follow_the_paragraph_direction() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane_w = 600;
    let pane = (0, 0, pane_w, 80);
    let place = |r: &mut Renderer, text: &str| {
        let cells = row_cells(text, 0);
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane_w,
            &cells,
            false,
            None,
            ParagraphDir::Default,
            None,
            true,
        );
        cells
            .iter()
            .map(|c| {
                let (x, w, _) = r.cell_geometry[&(pane, 0, c.col)][0];
                (c.c, x, w)
            })
            .collect::<Vec<_>>()
    };
    let ltr = place(&mut r, "hello سلام");
    let h = ltr.iter().find(|c| c.0 == 'h').unwrap();
    let meem = ltr.iter().find(|c| c.0 == 'م').unwrap();
    assert!(h.1 <= 2, "English-first stays on the left, h at {}", h.1);
    assert!(
        meem.1 > h.1,
        "the Arabic follows hello, م at {} h at {}",
        meem.1,
        h.1
    );
    let line_right = ltr.iter().map(|c| c.1 + c.2).max().unwrap();
    assert!(
        line_right < pane_w / 2,
        "an LTR mixed line is not flush right, right={line_right}"
    );

    let rtl = place(&mut r, "سلام hello");
    let seen = rtl.iter().find(|c| c.0 == 'س').unwrap();
    let h = rtl.iter().find(|c| c.0 == 'h').unwrap();
    let line_right = rtl.iter().map(|c| c.1 + c.2).max().unwrap();
    assert!(
        (line_right - pane_w).abs() <= 2,
        "Arabic-first must end at {pane_w}, got {line_right}"
    );
    assert!(
        seen.1 + seen.2 >= h.1 + h.2,
        "س must be right of hello (س {}, h {})",
        seen.1,
        h.1
    );
}

/// The cursor, a click, and a copy all use the logical column. On a
/// right-aligned `سلام` the first letter is the rightmost glyph.
#[test]
fn right_aligned_cursor_hit_test_and_copy_use_logical_columns() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Column, Line, Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane_w = 600;
    let pane = (0, 0, pane_w, 80);
    let text = "سلام";
    let cells = row_cells(text, 0);
    let end = cells.len();
    r.mapping_context = Some((pane, 0));
    let cursor = r
        .draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane_w,
            &cells,
            false,
            Some(end),
            ParagraphDir::Default,
            None,
            true,
        )
        .expect("end cursor maps");
    r.finish_pane_layout(pane);
    let box_of = |col: usize| r.cell_geometry[&(pane, 0, col)][0];
    let right = (0..end).map(|c| box_of(c).0 + box_of(c).1).max().unwrap();
    let left = (0..end).map(|c| box_of(c).0).min().unwrap();
    assert!((right - pane_w).abs() <= 2, "flush right, got {right}");
    assert!(
        cursor.0 + cursor.1 <= left + 1,
        "cursor {cursor:?} must sit left of the word (x={left})"
    );
    assert!(cursor.0 >= pane.0, "cursor left the pane at {}", cursor.0);
    // س is column 0 and the rightmost glyph; م is the leftmost.
    assert!(box_of(0).0 > box_of(end - 1).0);
    let hit = |col: usize| {
        let (x, w, _) = box_of(col);
        r.hit_cell(pane, 0, x as f64 + w as f64 / 2.0).map(|h| h.0)
    };
    assert_eq!(hit(0), Some(0), "a click on the rightmost glyph is س");
    assert_eq!(
        hit(end - 1),
        Some(end - 1),
        "a click on the leftmost glyph is م"
    );

    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 40, rows: 3 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, text.as_bytes());
    let snaps = snapshot_row(&term, 0);
    let (x, w, _) = box_of(0);
    assert_eq!(
        r.logical_column_for(
            &snaps,
            x as f32 + w as f32 / 2.0,
            pane_w,
            false,
            ParagraphDir::Default,
            40,
            true,
        ),
        Some(0)
    );
    let mut sel = Selection::new(
        SelectionType::Simple,
        Point::new(Line(0), Column(0)),
        Side::Left,
    );
    sel.update(Point::new(Line(0), Column(end - 1)), Side::Right);
    term.selection = Some(sel);
    let copied = term.selection_to_string().unwrap_or_default();
    assert_eq!(
        copied.trim(),
        text,
        "copying the hit columns returns logical order, got {copied:?}"
    );
}

/// Right alignment is a shift of the same shaped boxes. Lam stays right
/// of alef, and a fatha on the first letter is still part of that cell.
#[test]
fn right_align_keeps_lam_alef_and_tashkeel() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut cells = row_cells("إصلاح", 0);
    cells[0].zw = Some(vec!['\u{064e}']);
    let pane_w = 600;
    let pane = (0, 0, pane_w, 80);
    let boxes = |r: &mut Renderer, align: bool| {
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane_w,
            &cells,
            false,
            None,
            ParagraphDir::Default,
            None,
            align,
        );
        cells
            .iter()
            .map(|c| {
                let spans = r
                    .cell_geometry
                    .get(&(pane, 0, c.col))
                    .unwrap_or_else(|| panic!("col {} ({}) has no box", c.col, c.c));
                let (x, w, _) = spans[0];
                (x, w)
            })
            .collect::<Vec<_>>()
    };
    let left_aligned = boxes(&mut r, false);
    let right_aligned = boxes(&mut r, true);
    let shift = right_aligned[0].0 - left_aligned[0].0;
    assert!(shift > 100, "the line did not move right, shift={shift}");
    for (a, b) in left_aligned.iter().zip(&right_aligned) {
        assert_eq!(a.1, b.1, "a cell changed width");
        assert!(
            (b.0 - a.0 - shift).abs() <= 1,
            "alignment reshaped the line ({a:?} -> {b:?}, shift {shift})"
        );
    }
    let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
    assert_eq!(cells[lam + 1].c, 'ا');
    assert!(left_aligned[lam].0 > left_aligned[lam + 1].0);
    assert!(right_aligned[lam].0 > right_aligned[lam + 1].0);
    let edge = right_aligned.iter().map(|(x, w)| x + w).max().unwrap();
    assert!((edge - pane_w).abs() <= 2, "flush right, got {edge}");
}

/// `bidi.mode = off` draws stored order. A line an external tool already
/// ordered (`ابحرم`, the visual of مرحبا) stays left to right instead of
/// being reversed again and pushed to the right edge.
#[test]
fn bidi_off_keeps_logical_order() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 40, rows: 3 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, "ابحرم".as_bytes());
    let pane = (0, 0, 600, 80);
    let view = |reorder: bool, mode: crate::bidi_ctl::BidiReorder| PaneView {
        rect: pane,
        focused: false,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: false,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder,
        bidi_mode: mode,
        line_dir: &[],
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    let glyph_xs = |out: &[Vertex]| -> Vec<f32> {
        out.iter()
            .filter(|v| v.uv != [WHITE_UV, WHITE_UV])
            .map(|v| v.pos[0])
            .collect()
    };
    let mut off_out = Vec::new();
    r.begin_frame();
    // `reorder: false` is what `off` selects. The mode stays `full` here
    // so the corner chip does not add glyphs on the right.
    r.draw_pane(
        &mut off_out,
        &view(false, crate::bidi_ctl::BidiReorder::Full),
        &term,
    );
    assert!(
        r.cell_geometry.is_empty(),
        "off takes the grid path and does not shape the row"
    );
    let off = glyph_xs(&off_out);
    let off_min = off.iter().copied().fold(f32::MAX, f32::min);
    let off_max = off.iter().copied().fold(0.0_f32, f32::max);
    assert!(
        off_min < r.cell_w,
        "the first stored cell stays on the left, x={off_min}"
    );
    assert!(
        off_max < 8.0 * r.cell_w && off_max > 3.0 * r.cell_w,
        "later cells follow it in storage order, max={off_max}"
    );

    let mut full_out = Vec::new();
    r.begin_frame();
    r.draw_pane(
        &mut full_out,
        &view(true, crate::bidi_ctl::BidiReorder::Full),
        &term,
    );
    let full = glyph_xs(&full_out);
    let full_max = full.iter().copied().fold(0.0_f32, f32::max);
    assert!(
        full_max > pane.2 as f32 - 2.0 * r.cell_w,
        "full reorders and flush-right is a different picture, max={full_max}"
    );
}

/// The corner chip is the per-pane indicator. The default mode draws none.
#[test]
fn bidi_badge_is_drawn_only_when_the_mode_is_not_full() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 20, rows: 2 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, b"ok");
    let pane = (0, 0, 400, 80);
    let quads = |r: &mut Renderer, mode: crate::bidi_ctl::BidiReorder| {
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            bidi_mode: mode,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let mut out = Vec::new();
        r.begin_frame();
        r.draw_pane(&mut out, &view, &term);
        out.len()
    };
    let full = quads(&mut r, crate::bidi_ctl::BidiReorder::Full);
    let off = quads(&mut r, crate::bidi_ctl::BidiReorder::Off);
    let alt = quads(&mut r, crate::bidi_ctl::BidiReorder::AltOff);
    assert!(off > full, "off must draw the BiDi 0 chip");
    assert!(alt > full, "alt_off must draw the BiDi 1 chip");
    assert_eq!(crate::bidi_ctl::BidiReorder::Off.badge(), Some("BiDi 0"));
    assert_eq!(crate::bidi_ctl::BidiReorder::AltOff.badge(), Some("BiDi 1"));
    assert_eq!(crate::bidi_ctl::BidiReorder::Full.badge(), None);
}

pub(super) fn pane_view(rect: Rect, reorder: bool) -> PaneView<'static> {
    PaneView {
        rect,
        focused: false,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: false,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder,
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        line_dir: &[],
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    }
}

/// What a pane of 24 columns draws after `text`, minus the cursor.
fn drawn_after(r: &mut Renderer, text: &str, view: &PaneView) -> Vec<Vertex> {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let size = crate::term::TermSize { cols: 24, rows: 6 };
    let mut term = Term::new(Config::default(), &size, VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, text.as_bytes());
    let mut out = Vec::new();
    r.begin_frame();
    r.draw_pane(&mut out, view, &term);
    out
}

fn places(out: &[Vertex]) -> Vec<[f32; 2]> {
    out.iter().map(|v| v.pos).collect()
}

#[test]
fn a_direction_mark_in_a_row_without_arabic_hides_nothing() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let view = pane_view((0, 0, 600, 160), true);
    let plain = drawn_after(&mut r, "30/12/2026", &view);
    for mark in ['\u{200f}', '\u{61c}', '\u{200e}'] {
        let text = format!("30{mark}/12{mark}/2026");
        assert_eq!(places(&drawn_after(&mut r, &text, &view)), places(&plain));
    }
}

#[test]
fn digits_are_drawn_in_the_shape_the_setting_names() {
    let draw = |mode: Option<&str>, text: &str| {
        let cfg = crate::config::UserConfig {
            digit_shaping: mode.map(str::to_string),
            ..Default::default()
        };
        let mut r = Renderer::new(1.0, &cfg, 0.0);
        let out = drawn_after(&mut r, text, &pane_view((0, 0, 600, 160), true));
        places(&out)
    };
    let (row, arabic_row) = ("n 175", "عدد 175");
    // no Arabic letter: the row stays on the grid, digits and all
    let shaped = draw(Some("arabic"), row);
    assert_ne!(shaped, draw(None, row));
    assert_eq!(shaped.len(), draw(None, "n ١٧٥").len());
    assert_eq!(draw(Some("context"), row), draw(None, row));
    for mode in ["arabic", "context"] {
        assert_eq!(draw(Some(mode), arabic_row), draw(None, "عدد ١٧٥"));
    }
    assert_ne!(draw(None, arabic_row), draw(None, "عدد ١٧٥"));
}

#[test]
fn command_lights_stay_off_a_full_screen_program() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let marks = [(0, Some(0)), (1, Some(1))];
    let mut view = pane_view((0, 0, 600, 160), true);
    view.marks = &marks;
    let light = c4(exit_light(Some(0)), 255);
    let lit = |out: Vec<Vertex>| out.iter().any(|v| v.color == light);
    assert!(lit(drawn_after(&mut r, "a", &view)));
    assert!(!lit(drawn_after(&mut r, "a\u{1b}[?1049hb", &view)));
}

#[test]
fn a_composition_at_the_edge_shows_its_end() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let pane = (0, 0, (r.cell_w * 24.0) as i32, 160);
    let mut view = pane_view(pane, true);
    view.focused = true;
    let bare = drawn_after(&mut r, &"x".repeat(22), &view).len();
    r.preedit = Some("日本語入力".into());
    let out = drawn_after(&mut r, &"x".repeat(22), &view);
    // the composition's own quads are the last ones
    let left = out[bare.min(out.len() - 1)..]
        .iter()
        .map(|v| v.pos[0])
        .fold(f32::MAX, f32::min);
    let text = [Seg::plain("日本語入力".to_string(), r.fg)];
    let w = r.measure(&text, true).ceil();
    assert!(w > 2.0 * r.cell_w, "wider than the room at the cursor");
    assert_eq!(left, pane.2 as f32 - w);
}

#[test]
fn a_wrapped_paragraph_keeps_its_direction_when_its_start_is_off_screen() {
    use ParagraphDir::{Default as Unset, Ltr, Rtl};
    let mut walk = ParagraphWalk::default();
    // the rows on screen all continue the one above
    assert_eq!(walk.row(Unset, true, Unset, |dir| dir).0, Unset);
    assert_eq!(walk.row(Unset, true, Rtl, |dir| dir), (Rtl, true));
    assert_eq!(walk.row(Unset, true, Ltr, |dir| dir), (Rtl, true));
    assert_eq!(walk.row(Unset, false, Ltr, |dir| dir), (Ltr, false));
}

#[test]
fn a_link_is_underlined_only_in_the_piece_of_the_row_that_holds_it() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let cell = |col: usize, c: char, r: &Renderer| CellInfo {
        col,
        w: 1,
        c,
        zw: None,
        fg: r.fg,
        bg: r.bg,
        style: 0,
        ul: r.fg,
    };
    let line = c4(link_underline(r.bg), 255);
    let clip = (0, 0, 600, 160);
    for (col, drawn) in [(0, false), (5, true)] {
        let mut out = Vec::new();
        let cells = [cell(col, '│', &r)];
        r.draw_line_grid(&mut out, clip, 0, 0, &cells, Some((4, 9)));
        let xs: Vec<f32> = out
            .iter()
            .filter(|v| v.color == line)
            .map(|v| v.pos[0])
            .collect();
        assert_eq!(!xs.is_empty(), drawn);
        assert!(xs.iter().all(|x| *x <= (col + 1) as f32 * r.cell_w + 1.0));
    }
}

#[test]
fn copy_cursor_follows_visual_neighbors_on_wrapped_mixed_text() {
    use crate::copymode::Cmd;
    use alacritty_terminal::{
        event::VoidListener,
        index::{Column, Line, Point},
        selection::SelectionType,
        term::Config,
        vi_mode::ViMotion,
        vte::ansi::Processor,
    };

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 18, rows: 8 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(
        &mut term,
        "هذه تجربة الإنجليزية مع العربية report-12.txt ثم نعيد الاختبار 123 ready".as_bytes(),
    );
    let pane = (0, 0, 500, 300);
    renderer.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
    assert!(line_wrapped_into(&term, 1, 0));
    term.toggle_vi_mode();

    let mut crosses_direction = false;
    let mut crosses_grid_wrap = false;
    for row in 0..term.screen_lines() {
        let Some(spans) = renderer.row_hits.get(&(pane, row)) else {
            continue;
        };
        let cols = renderer.flow_rows.get(&(pane, row)).copied();
        let point = |col| match cols {
            Some(cols) => Point::new(Line((col / cols) as i32), Column(col % cols)),
            None => Point::new(Line(row as i32), Column(col)),
        };
        for pair in spans.windows(2) {
            let [(left_x, _, left_col, left_rtl), (right_x, _, right_col, right_rtl)] =
                [pair[0], pair[1]];
            if left_x == right_x || left_col == right_col {
                continue;
            }
            let (left, right) = (point(left_col), point(right_col));
            crosses_direction |= left_rtl != right_rtl;
            crosses_grid_wrap |= left.line != right.line;
            term.selection = None;
            term.vi_goto_point(left);
            crate::copymode::apply(&mut term, Cmd::Select(SelectionType::Simple));
            crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Right);
            assert_eq!(
                term.vi_mode_cursor.point, right,
                "right on painted row {row}"
            );
            let selection = term.selection.as_ref().unwrap().to_range(&term).unwrap();
            assert!(selection.contains(left) && selection.contains(right));
            crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Left);
            assert_eq!(term.vi_mode_cursor.point, left, "left on painted row {row}");
        }
    }
    assert!(crosses_direction, "fixture must cross LTR/RTL");
    assert!(crosses_grid_wrap, "fixture must cross a reflowed grid wrap");

    // The first paragraph is RTL: left off row 0 enters row 1 at
    // its right edge, and right retraces the same soft break.
    let (_, _, first_col, _) = renderer.row_hits[&(pane, 0)][0];
    let &(_, _, second_col, _) = renderer.row_hits[&(pane, 1)].last().unwrap();
    let point = |packed| Point::new(Line((packed / 18) as i32), Column(packed % 18));
    let (first, second) = (point(first_col), point(second_col));
    term.selection = None;
    term.vi_goto_point(first);
    crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Left);
    assert_eq!(term.vi_mode_cursor.point, second);
    crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Right);
    assert_eq!(term.vi_mode_cursor.point, first);
}

#[test]
fn copy_cursor_retraces_a_wrap_between_shaped_and_grid_rows() {
    use alacritty_terminal::{
        event::VoidListener,
        index::{Column, Line, Point},
        term::Config,
        vi_mode::ViMotion,
        vte::ansi::Processor,
    };
    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 9, rows: 3 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, "ABC سلام report".as_bytes());
    let pane = (0, 0, 500, 300);
    renderer.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
    assert!(line_wrapped_into(&term, 1, 0));
    assert!(!renderer.row_hits.contains_key(&(pane, 1)));

    let &(_, _, col, _) = renderer.row_hits[&(pane, 0)].last().unwrap();
    let shaped_edge = Point::new(Line(0), Column(col));
    term.toggle_vi_mode();
    term.vi_goto_point(shaped_edge);
    crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Right);
    assert_eq!(term.vi_mode_cursor.point, Point::new(Line(1), Column(0)));
    crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Left);
    assert_eq!(term.vi_mode_cursor.point, shaped_edge);
}

#[test]
fn mouse_drag_copies_the_painted_mixed_wrap_in_both_directions() {
    use alacritty_terminal::{
        event::VoidListener,
        index::{Column, Line, Point},
        term::Config,
        vte::ansi::Processor,
    };

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 9, rows: 3 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, "ABC سلام report".as_bytes());
    let pane = (0, 0, 500, 300);
    let view = pane_view(pane, true);
    let mut plain = Vec::new();
    renderer.draw_pane(&mut plain, &view, &term);
    assert!(line_wrapped_into(&term, 1, 0));

    // The last two on-screen letters of سلام are its first two in
    // storage. Drag from their left edge through "rep" on the next row.
    let point = |row, col| Point::new(Line(row), Column(col));
    let (x, width, _) = renderer.cell_geometry[&(pane, 0, 5)][0];
    let (col, side) = renderer
        .hit_cell(pane, 0, x as f64 + width as f64 * 0.25)
        .unwrap();
    assert_eq!(col, 5);
    let start = (point(0, col), side);
    let end = (point(1, 2), alacritty_terminal::index::Side::Right);
    let forward = renderer.mouse_drag_cells(pane, &term, start, end).unwrap();
    let backward = renderer.mouse_drag_cells(pane, &term, end, start).unwrap();
    assert_eq!(forward, backward);
    assert_eq!(
        forward.points,
        [
            point(0, 4),
            point(0, 5),
            point(0, 8),
            point(1, 0),
            point(1, 1),
            point(1, 2)
        ]
        .into()
    );
    assert_eq!(
        crate::copyclean::visual_selection_text(&term, &forward, false),
        "سل rep"
    );

    let mut shaded = Vec::new();
    let mut frame = crate::pane_frame::PaneFrame::new();
    frame.capture_grid(&term);
    renderer.draw_pane_with_selection(&mut shaded, &view, &frame, Some(&forward));
    let color = c4(SELECTION_RGBA.0, SELECTION_RGBA.1 as u8);
    assert_eq!(shaded.iter().filter(|v| v.color == color).count(), 6 * 6);
}

#[test]
fn unfocused_bordered_pane_gets_a_dim_overlay() {
    use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 20, rows: 4 },
        VoidListener,
    );
    let mut p: Processor = Processor::new();
    p.advance(&mut term, b"hello");
    let mut frame = crate::pane_frame::PaneFrame::new();
    frame.capture_grid(&term);
    let pane = (10, 20, 200, 80);
    let draw = |renderer: &mut Renderer, focused: bool| {
        let mut out = Vec::new();
        let line_dir = [ParagraphDir::Ltr; 4];
        renderer.draw_pane_with_selection(
            &mut out,
            &PaneView {
                rect: pane,
                focused,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: true,
                claude: false,
                claude_from: None,
                reorder: true,
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                line_dir: &line_dir,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px: 0,
                peek_dir: ParagraphDir::Ltr,
            },
            &frame,
            None,
        );
        out
    };
    let focused = draw(&mut renderer, true);
    let unfocused = draw(&mut renderer, false);
    let overlay = c4(renderer.bg, 64);
    assert!(
        !focused.iter().any(|v| v.color == overlay),
        "focused pane should not be dimmed"
    );
    assert!(
        unfocused.iter().any(|v| v.color == overlay),
        "unfocused pane should be dimmed"
    );
}

#[test]
fn mouse_drag_round_trips_a_reflowed_rtl_paragraph() {
    use alacritty_terminal::{
        event::VoidListener,
        index::{Column, Line, Point, Side},
        term::Config,
        vte::ansi::Processor,
    };

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 18, rows: 8 },
        VoidListener,
    );
    let text = "هذه تجربة الإنجليزية مع العربية report-12.txt ثم نعيد الاختبار 123 ready";
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, text.as_bytes());
    let pane = (0, 0, 500, 300);
    renderer.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);

    let cols = term.columns();
    let last_row = renderer
        .flow_rows
        .keys()
        .map(|&(_, row)| row)
        .max()
        .unwrap();
    let hit = |row, right_edge| {
        let spans = &renderer.row_hits[&(pane, row)];
        let &(_, _, col, rtl) = if right_edge {
            spans.last()
        } else {
            spans.first()
        }
        .unwrap();
        let side = if right_edge ^ rtl {
            Side::Right
        } else {
            Side::Left
        };
        (
            Point::new(Line((col / cols) as i32), Column(col % cols)),
            side,
        )
    };
    let start = hit(0, true);
    let end = hit(last_row, false);
    let forward = renderer.mouse_drag_cells(pane, &term, start, end).unwrap();
    let backward = renderer.mouse_drag_cells(pane, &term, end, start).unwrap();
    assert_eq!(forward, backward);
    assert_eq!(
        crate::copyclean::visual_selection_text(&term, &forward, false),
        text
    );
}

#[test]
fn mouse_drag_uses_the_full_claude_row_to_order_a_partial_copy() {
    use alacritty_terminal::{
        event::VoidListener,
        index::{Column, Line, Point, Side},
        term::Config,
        vte::ansi::Processor,
    };

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 14, rows: 3 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, "ABC مالس done report".as_bytes());
    let pane = (0, 0, 500, 300);
    let view = PaneView {
        claude: true,
        ..pane_view(pane, true)
    };
    renderer.draw_pane(&mut Vec::new(), &view, &term);
    let start = (Point::new(Line(0), Column(6)), Side::Left);
    let end = (Point::new(Line(1), Column(2)), Side::Right);
    let forward = renderer.mouse_drag_cells(pane, &term, start, end).unwrap();
    let backward = renderer.mouse_drag_cells(pane, &term, end, start).unwrap();
    assert_eq!(forward, backward);
    assert_eq!(
        &forward.logical[..2],
        &[
            Point::new(Line(0), Column(7)),
            Point::new(Line(0), Column(6))
        ]
    );
    assert_eq!(
        crate::copyclean::visual_selection_text(&term, &forward, false),
        "سل done rep"
    );
}

#[test]
fn claude_composer_drag_ignores_padding_at_an_application_wrap() {
    use alacritty_terminal::{
        event::VoidListener,
        index::{Column, Line, Point, Side},
        term::Config,
        vte::ansi::Processor,
    };

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 34, rows: 4 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    // Claude preorders Arabic and positions each editor row separately.
    processor.advance(
        &mut term,
        "❯\u{a0}xxxxxxxxxxxx ABC مالس\r\n  report-12.txt end\r\n──────────────────────────────────"
            .as_bytes(),
    );
    let pane = (0, 0, 500, 300);
    let view = PaneView {
        claude: true,
        ..pane_view(pane, true)
    };
    renderer.draw_pane(&mut Vec::new(), &view, &term);

    let (x, w, _) = renderer.cell_geometry[&(pane, 0, 21)][0];
    let (col, side) = renderer
        .shaped_selection_hit(pane, 0, x as f64 + w as f64 * 0.25)
        .unwrap();
    assert_eq!(col, 21, "the selection starts inside the Arabic glyph");
    let start = (Point::new(Line(0), Column(col)), side);
    let end = (Point::new(Line(1), Column(7)), Side::Right);
    for (start, end) in [(start, end), (end, start)] {
        let drag = renderer.mouse_drag_cells(pane, &term, start, end).unwrap();
        assert_eq!(
            drag.points,
            [
                Point::new(Line(0), Column(21)),
                Point::new(Line(0), Column(22)),
                Point::new(Line(1), Column(2)),
                Point::new(Line(1), Column(3)),
                Point::new(Line(1), Column(4)),
                Point::new(Line(1), Column(5)),
                Point::new(Line(1), Column(6)),
                Point::new(Line(1), Column(7)),
            ]
            .into()
        );
        assert_eq!(
            crate::copyclean::visual_selection_text(&term, &drag, true),
            "سل report"
        );
    }
}

/// Exercise the production painter rather than a parallel wrapping model.
#[test]
fn soft_wrapping_does_not_split_arabic_words_in_the_painted_runs() {
    use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 18, rows: 8 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    let text = "هذه تجربة الإنجليزية مع العربية ثم نعيد الاختبار 123 ready";
    processor.advance(&mut term, text.as_bytes());
    let pane = (0, 0, 500, 300);
    r.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
    let painted: Vec<String> = r
        .row_shape
        .values()
        .map(|row| row.key.0.iter().map(|s| s.text.as_str()).collect())
        .collect();
    for word in ["الإنجليزية", "العربية", "نعيد", "الاختبار"] {
        assert!(
            painted.iter().any(|row| row.contains(word)),
            "{word} was split in actual draw_pane: {painted:?}"
        );
    }
    // A letter moved across a display break still resolves to the cell
    // the PTY owns, including the RTL selection side.
    let moved: Vec<_> = r
        .flow_cells
        .iter()
        .filter(|((_, source, _), (paint, _))| source != paint)
        .map(|(&(p, source, col), &(paint, packed))| (p, source, col, paint, packed))
        .collect();
    assert!(!moved.is_empty());
    let mut checked = 0;
    for &(p, source, col, paint, packed) in &moved {
        let Some(spans) = r.cell_geometry.get(&(p, paint, packed)) else {
            continue;
        };
        let (x, width, _) = spans[0];
        if width < 3 {
            continue;
        }
        let hit = r.flow_hit(p, paint, x as f64 + width as f64 / 2.0).unwrap();
        assert_eq!((hit.0, hit.1), (source, col));
        checked += 1;
    }
    assert!(checked > 0);
    // Drawing cannot add newlines, spaces or join controls to the grid.
    let mut stored = String::new();
    for row in 0..term.screen_lines() {
        for col in 0..term.columns() {
            stored.push(
                term.grid()[alacritty_terminal::index::Line(row as i32)]
                    [alacritty_terminal::index::Column(col)]
                .c,
            );
        }
    }
    assert_eq!(stored.trim_end(), text);
    // The application moves its native cursor onto a letter that the
    // view put on another row. IME/caret must follow the painted row.
    let &(_, source, col, paint, _) = moved
        .iter()
        .find(|&&(p, _, _, row, packed)| r.cell_geometry.contains_key(&(p, row, packed)))
        .unwrap();
    processor.advance(
        &mut term,
        format!("\x1b[{};{}H", source + 1, col + 1).as_bytes(),
    );
    let mut view = pane_view(pane, true);
    view.focused = true;
    view.cursor_on = true;
    r.begin_frame();
    r.draw_pane(&mut Vec::new(), &view, &term);
    let (_, y, _, _) = r.ime_spot.expect("cursor stays visible after reflow");
    assert_eq!(y, crate::scroll::content_y(0, paint as i32, r.cell_h, 0));
}

#[test]
fn mixed_corpus_keeps_arabic_words_whole_at_multiple_widths() {
    use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};
    let corpus = include_str!("../../tests/fixtures/mixed-arabic-english.txt");
    assert!(corpus.split_whitespace().count() > 100);
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for cols in [32, 70, 100] {
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols, rows: 100 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(
            &mut term,
            corpus
                .replace("\r\n", "\n")
                .replace('\n', "\r\n")
                .as_bytes(),
        );
        r.begin_frame();
        r.draw_pane(
            &mut Vec::new(),
            &pane_view((0, 0, cols as i32 * 15, 4000), true),
            &term,
        );
        let painted: Vec<String> = r
            .row_shape
            .values()
            .map(|row| row.key.0.iter().map(|s| s.text.as_str()).collect())
            .collect();
        for word in corpus.split_whitespace().filter(|word| {
            word.chars().any(is_arabic)
                && word
                    .chars()
                    .all(|c| is_arabic(c) || c.is_ascii_punctuation())
        }) {
            assert!(
                painted.iter().any(|line| line.contains(word)),
                "word {word:?} split at {cols} columns: {painted:?}"
            );
        }
    }
}

#[test]
fn scrolling_inside_a_paragraph_keeps_visible_words_whole() {
    use alacritty_terminal::{
        event::VoidListener, grid::Scroll, term::Config, vte::ansi::Processor,
    };
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 30, rows: 4 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    let corpus =
        include_str!("../../tests/fixtures/mixed-arabic-english.txt").replace("\r\n", "\n");
    let text = corpus.split("\n\n").nth(1).unwrap();
    processor.advance(&mut term, text.as_bytes());
    term.scroll_display(Scroll::Delta(3));
    let off = term.grid().display_offset() as i32;
    assert!(off > 0);
    assert!(line_wrapped_into(&term, 0, off));
    assert!(line_wrapped_into(&term, 4, off));
    let mut visible = String::new();
    for row in 0..4 {
        for cell in r.cells_of_line(&term, alacritty_terminal::index::Line(row - off)) {
            cell.push_text(&mut visible);
        }
    }
    let pane = (0, 0, 600, 160);
    r.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
    assert!(
        !r.flow_rows.is_empty(),
        "viewport edges must not disable prose reflow"
    );
    let painted: Vec<String> = r
        .row_shape
        .values()
        .map(|row| row.key.0.iter().map(|s| s.text.as_str()).collect())
        .collect();
    let words: Vec<_> = visible.split_whitespace().collect();
    let mut checked = 0;
    // The first/last token can be clipped by the viewport, not a break
    // introduced inside it. Every complete Arabic word stays whole.
    for word in &words[1..words.len() - 1] {
        if word
            .chars()
            .all(|c| is_arabic(c) || c.is_ascii_punctuation())
        {
            assert!(
                painted.iter().any(|row| row.contains(word)),
                "split visible {word}: {painted:?}"
            );
            checked += 1;
        }
    }
    assert!(checked > 0);
}

#[test]
#[ignore = "real Windows ConPTY and Python; run explicitly with BAYAN_TEST_PYTHON"]
fn native_conpty_mixed_corpus_word_wrapping() {
    use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};
    use std::io::{Read, Write};
    const COLS: u16 = 102;
    let mut command = CommandBuilder::new(
        std::env::var_os("BAYAN_TEST_PYTHON").expect("Python fixture interpreter"),
    );
    command.arg(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/native_corpus_console.py"),
    );
    command.arg(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/mixed-arabic-english.txt"),
    );
    let pty = native_pty_system()
        .openpty(PtySize {
            rows: 60,
            cols: COLS,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut child = pty.slave.spawn_command(command).unwrap();
    drop(pty.slave);
    let mut reader = pty.master.try_clone_reader().unwrap();
    let mut writer = pty.master.take_writer().unwrap();
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let mut bytes = [0; 4096];
        let mut answered = false;
        while let Ok(n) = reader.read(&mut bytes) {
            if n == 0 {
                break;
            }
            all.extend_from_slice(&bytes[..n]);
            if !answered && all.windows(4).any(|w| w == b"\x1b[6n") {
                let _ = writer.write_all(b"\x1b[1;1R");
                let _ = writer.flush();
                answered = true;
            }
            if all.windows(17).any(|w| w == b"BAYAN-CORPUS-DONE") || all.len() > 65536 {
                break;
            }
        }
        let _ = send.send(all);
    });
    let received = recv.recv_timeout(std::time::Duration::from_secs(15));
    let _ = child.kill();
    let _ = child.wait();
    let bytes = received.expect("native corpus output deadline");
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize {
            cols: COLS as usize,
            rows: 60,
        },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, &bytes);
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    r.draw_pane(&mut Vec::new(), &pane_view((0, 0, 1100, 1800), true), &term);
    let painted: Vec<String> = r
        .row_shape
        .values()
        .map(|row| row.key.0.iter().map(|s| s.text.as_str()).collect())
        .collect();
    eprintln!(
        "native mixed corpus: {} PTY bytes, {COLS} columns",
        bytes.len()
    );
    for word in ["تقريبًا", "الإنجليزية", "نعيد", "كتابته."] {
        assert!(
            painted.iter().any(|row| row.contains(word)),
            "native word split {word}: {painted:?}"
        );
    }
}

/// A soft-wrapped RTL paragraph keeps one direction. The tail is flush
/// right too, not re-detected as its own paragraph.

#[test]
fn wrapped_rtl_line_keeps_paragraph_alignment() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 8, rows: 4 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    // 5 Arabic + space + hello = 11 columns. At width 8 the tail is
    // the Latin `llo`, which would re-detect as LTR if the wrap were
    // a new paragraph.
    processor.advance(&mut term, "مرحبا hello".as_bytes());
    let pane = (0, 0, 600, 160);
    r.begin_frame();
    r.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
    for row in 0..2 {
        let boxes: Vec<_> = (0..8)
            .filter_map(|col| r.cell_geometry.get(&(pane, row, col)).map(|s| s[0]))
            .collect();
        assert!(
            !boxes.is_empty(),
            "row {row} left the bidi path (a wrap must keep the paragraph)"
        );
        let left = boxes.iter().map(|b| b.0).min().unwrap();
        let right = boxes.iter().map(|b| b.0 + b.1).max().unwrap();
        assert!(
            (right - pane.2).abs() <= 2,
            "row {row} must stay flush right, right={right}"
        );
        assert!(left > 40, "row {row} left the left edge, left={left}");
    }
    let arabic_first = r.cell_geometry[&(pane, 0, 0)][0].0;
    let arabic_later = (1..5)
        .filter_map(|col| r.cell_geometry.get(&(pane, 0, col)).map(|s| s[0].0))
        .min()
        .unwrap();
    assert!(
        arabic_first > arabic_later,
        "the Arabic head lost RTL order"
    );
    let latin = (0..3)
        .map(|col| r.cell_geometry[&(pane, 1, col)][0].0)
        .collect::<Vec<_>>();
    assert!(
        latin.windows(2).all(|w| w[0] < w[1]),
        "the Latin tail was reversed: {latin:?}"
    );
}

/// A click on the Latin tail of a wrapped RTL paragraph, resolved by the
/// shaping fallback (no recorded box), lands on the glyph drawn there:
/// the hit-test takes the row's direction and path from the same walk
/// `draw_pane` used, not from the SCP stamp alone.
#[test]
fn a_click_on_a_wrapped_rtl_tail_maps_through_the_drawn_layout() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 8, rows: 4 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, "مرحبا hello".as_bytes());
    let pane = (0, 0, 600, 160);
    r.begin_frame();
    r.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
    let no_stamp = |_| ParagraphDir::Default;
    assert_eq!(
        viewport_row_layout(&term, 1, no_stamp),
        (ParagraphDir::Rtl, true),
        "the Latin tail is drawn as an RTL bidi row"
    );
    assert_eq!(
        viewport_row_layout(&term, 2, no_stamp),
        (ParagraphDir::Default, false)
    );
    let (dir, _) = viewport_row_layout(&term, 1, no_stamp);
    let snaps = snapshot_row(&term, 1);
    for col in 0..3 {
        let (x, w, _) = r.cell_geometry[&(pane, 1, col)][0];
        let click = x as f32 + w as f32 / 2.0;
        assert_eq!(
            r.logical_column_for(&snaps, click, pane.2, false, dir, 8, true),
            Some(col),
            "a click on the drawn glyph of column {col} at x={click}"
        );
    }
}

/// ZWJ and ZWNJ travel with the Arabic. `full` still orders the word
/// right to left. `off` draws storage order from the left.
#[test]
fn zwj_and_zwnj_keep_order_in_full_and_storage_order_when_off() {
    for joiner in ['\u{200D}', '\u{200C}'] {
        let text = format!("مر{joiner}حبا");
        let (full_first, full_last, full_right) = edge_of(&text, true);
        assert!(
            full_first > full_last,
            "{joiner:?}: full mode lost RTL order ({full_first} vs {full_last})"
        );
        assert!(
            (full_right - 600).abs() <= 2,
            "{joiner:?}: full mode not flush right ({full_right})"
        );
        let (off_first, off_last, off_right) = edge_of(&text, false);
        assert!(
            off_first < off_last,
            "{joiner:?}: off mode reordered storage ({off_first} vs {off_last})"
        );
        assert!(
            off_right < 300,
            "{joiner:?}: off mode was pushed right ({off_right})"
        );
    }
}

/// European digits inside Arabic stay in numeric order under `full`
/// (an LTR run) and in storage order under `off`.
#[test]
fn digits_inside_arabic_keep_order_in_full_and_storage_order_when_off() {
    let text = "عام 2026";
    let full = digit_xs(text, true);
    assert!(
        full.windows(2).all(|w| w[0] < w[1]),
        "full mode reversed 2026: {full:?}"
    );
    let off = digit_xs(text, false);
    assert!(
        off.windows(2).all(|w| w[0] < w[1]),
        "off mode did not keep storage order of 2026: {off:?}"
    );
    assert!(
        off[0] < 8.0 * 20.0,
        "off mode did not start at the left, x={}",
        off[0]
    );
}

/// x of the first logical glyph, the last logical glyph, and the row's
/// right edge. `reorder` selects full vs off.
fn edge_of(text: &str, reorder: bool) -> (i32, i32, i32) {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 40, rows: 2 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, text.as_bytes());
    let pane = (0, 0, 600, 80);
    r.begin_frame();
    r.draw_pane(&mut Vec::new(), &pane_view(pane, reorder), &term);
    let mut xs = Vec::new();
    for col in 0..20 {
        if let Some(spans) = r.cell_geometry.get(&(pane, 0, col)) {
            xs.push(spans[0].0);
        }
    }
    if reorder {
        assert!(!xs.is_empty(), "full mode drew no Arabic boxes");
        let right = (0..20)
            .filter_map(|col| r.cell_geometry.get(&(pane, 0, col)))
            .map(|s| s[0].0 + s[0].1)
            .max()
            .unwrap();
        (*xs.first().unwrap(), *xs.last().unwrap(), right)
    } else {
        let mut out = Vec::new();
        r.begin_frame();
        r.draw_pane(&mut out, &pane_view(pane, false), &term);
        let at = |col: usize| ink_in_column(&out, r.cell_w, col);
        let first = at(0).expect("off mode drew nothing in column 0");
        let last_col = (1..20).rev().find(|col| at(*col).is_some()).unwrap();
        let last = at(last_col).unwrap();
        (first as i32, last as i32, last as i32)
    }
}

fn ink_in_column(out: &[Vertex], cell_w: f32, col: usize) -> Option<f32> {
    let x0 = col as f32 * cell_w;
    let x1 = x0 + cell_w;
    out.iter()
        .filter(|v| v.uv != [WHITE_UV, WHITE_UV] && v.pos[0] >= x0 - 1.0 && v.pos[0] < x1)
        .map(|v| v.pos[0])
        .reduce(f32::min)
}

fn digit_xs(text: &str, reorder: bool) -> Vec<f32> {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Column;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut term = Term::new(
        Config::default(),
        &crate::term::TermSize { cols: 40, rows: 2 },
        VoidListener,
    );
    let mut processor: Processor = Processor::new();
    processor.advance(&mut term, text.as_bytes());
    let pane = (0, 0, 600, 80);
    let mut out = Vec::new();
    r.begin_frame();
    r.draw_pane(&mut out, &pane_view(pane, reorder), &term);
    let row = &term.grid()[alacritty_terminal::index::Line(0)];
    let mut cols = Vec::new();
    for col in 0..20 {
        if row[Column(col)].c.is_ascii_digit() {
            cols.push(col);
        }
    }
    assert_eq!(cols.len(), 4, "expected the four digits of 2026");
    if reorder {
        cols.iter()
            .map(|col| r.cell_geometry[&(pane, 0, *col)][0].0 as f32)
            .collect()
    } else {
        cols.iter()
            .map(|col| ink_in_column(&out, r.cell_w, *col).unwrap_or(f32::MAX))
            .collect()
    }
}
