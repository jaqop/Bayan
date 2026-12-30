use alacritty_terminal::event::VoidListener;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::Handler;

/// Print `text` in a terminal `columns` wide: the cells with something in
/// them, and the column the cursor ends at.
fn print(text: &str, columns: usize) -> (Vec<String>, usize) {
    let mut term = Term::new(Config::default(), &TermSize::new(columns, 3), VoidListener);
    text.chars().for_each(|c| term.input(c));
    let row = &term.grid()[Line(0)];
    let cells = (0..columns)
        .map(|i| &row[Column(i)])
        .filter(|cell| !cell.flags.contains(Flags::WIDE_CHAR_SPACER) && cell.c != ' ')
        .map(|cell| std::iter::once(cell.c).chain(cell.zerowidth().into_iter().flatten().copied()))
        .map(String::from_iter)
        .collect();
    (cells, term.grid().cursor.point.column.0)
}

/// `Handler::input_str` writes a run of text at once. `input`, one
/// character at a time, is the reference: every cell, the cursor and the
/// scrollback have to come out the same.
#[test]
fn a_run_of_text_leaves_the_grid_as_single_characters_do() {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::vte::ansi::{CharsetIndex, Processor, StandardCharset};
    const PIECES: [&str; 24] = [
        "plain text ",
        "a",
        "مرحبا ",
        "بِسْمِ ",
        "日本",
        "é",
        "e\u{301}",
        "👩\u{200d}💻",
        "❤\u{fe0f}",
        "🇸🇦",
        "\u{200f}",
        "═╗",
        "0123456789012345678901234567890123456789",
        "ก็",
        "漢",
        "漢字한글中文字符한국어漢字中文",
        "한글\u{301}",
        "─│█▓",
        "\u{200d}",
        "💻🚀",
        "🚀\u{200d}",
        "⣿⠋",
        "✅ ❌",
        "🚀🚀👍\u{1f3fd}",
    ];
    const CONTROLS: [&str; 12] = [
        "\r\n",
        "\r",
        "\x08",
        "\t",
        "\x1b[31;1m",
        "\x1b[0m",
        "\x1b[4h",
        "\x1b[4l",
        "\x1b[?7l",
        "\x1b[?7h",
        "\x1b[2;7H",
        "\x1b]8;id=1;https://a.example\x1b\\",
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut pick = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for round in 0..300 {
        let size = crate::term::TermSize {
            cols: 2 + pick(30),
            rows: 2 + pick(6),
        };
        let new = || Term::new(Config::default(), &size, VoidListener);
        let (mut runs, mut singles) = (new(), new());
        let (mut p, mut q): (Processor, Processor) = (Processor::new(), Processor::new());
        for step in 0..60 {
            if pick(3) == 0 {
                let control = CONTROLS[pick(CONTROLS.len())].as_bytes();
                p.advance(&mut runs, control);
                q.advance(&mut singles, control);
            } else if pick(20) == 0 {
                let set = [
                    StandardCharset::Ascii,
                    StandardCharset::SpecialCharacterAndLineDrawing,
                ][pick(2)];
                runs.configure_charset(CharsetIndex::G0, set);
                singles.configure_charset(CharsetIndex::G0, set);
            } else {
                let text: String = (0..1 + pick(5))
                    .map(|_| PIECES[pick(PIECES.len())])
                    .collect();
                runs.input_str(&text);
                text.chars().for_each(|c| singles.input(c));
            }
            assert_eq!(
                (
                    runs.grid().cursor.point,
                    runs.grid().cursor.input_needs_wrap
                ),
                (
                    singles.grid().cursor.point,
                    singles.grid().cursor.input_needs_wrap
                ),
                "round {round} step {step}"
            );
        }
        assert_eq!(runs.grid().history_size(), singles.grid().history_size());
        for line in -(runs.grid().history_size() as i32)..size.rows as i32 {
            for col in 0..size.cols {
                let (line, col) = (alacritty_terminal::index::Line(line), Column(col));
                assert_eq!(
                    runs.grid()[line][col],
                    singles.grid()[line][col],
                    "round {round} line {line} column {col}"
                );
            }
        }
    }
}

/// Which characters go in a run is a list by hand. Every one of the first
/// two planes has to come out as `input` leaves it.
#[test]
fn every_character_in_a_run_keeps_its_width_and_its_cell() {
    use alacritty_terminal::grid::Dimensions;
    let size = crate::term::TermSize { cols: 9, rows: 2 };
    let new = || Term::new(Config::default(), &size, VoidListener);
    let (mut runs, mut singles) = (new(), new());
    for c in (' '..='\u{1ffff}').filter(|c| !c.is_control()) {
        for t in [&mut runs, &mut singles] {
            t.goto(0, 0);
            t.clear_screen(alacritty_terminal::vte::ansi::ClearMode::All);
        }
        let text: String = ['a', c, c, 'b'].iter().collect();
        runs.input_str(&text);
        text.chars().for_each(|c| singles.input(c));
        assert_eq!(
            runs.grid().cursor.point,
            singles.grid().cursor.point,
            "{:x}",
            c as u32
        );
        for line in 0..size.rows as i32 {
            let line = alacritty_terminal::index::Line(line);
            for col in 0..runs.columns() {
                let col = Column(col);
                let (run, single) = (&runs.grid()[line][col], &singles.grid()[line][col]);
                assert_eq!(run, single, "{:x}", c as u32);
            }
        }
    }
}

#[test]
fn a_cluster_takes_the_columns_the_console_host_gives_it() {
    // measured in OpenConsole, by asking it where its cursor is
    for (text, columns) in [
        ("🚀", 2),
        ("👩‍💻", 2),
        ("👨‍👩‍👧‍👦", 2),
        ("🇸🇦", 2),
        ("🇸", 1),
        ("❤️", 2),
        ("❤", 1),
        ("⚠️", 2),
        ("👍🏽", 2),
        ("☝🏽", 2),
        ("1️⃣", 2),
        ("🏳️‍🌈", 2),
        ("नि", 2),
        ("क्षि", 2),
        ("กำ", 2),
    ] {
        assert_eq!(print(text, 20), (vec![text.to_owned()], columns), "{text}");
    }
    assert_eq!(print("🇸🇦🇪", 20).1, 3);
    assert_eq!(print("👩\u{200d}a", 20).1, 3);
    assert_eq!(print("a\u{200d}b", 20).1, 2);
}

#[test]
fn letters_that_stand_alone_keep_their_cells() {
    assert_eq!(
        print("مرحبا", 20),
        (["م", "ر", "ح", "ب", "ا"].map(String::from).into(), 5)
    );
    assert_eq!(print("سَلا", 20).1, 3);
    assert_eq!(print("你好한", 20).1, 6);
    assert_eq!(print("┌─█", 20).1, 3);
}

#[test]
fn widening_writes_over_what_was_there() {
    let mut term = Term::new(Config::default(), &TermSize::new(6, 3), VoidListener);
    "abcdef".chars().for_each(|c| term.input(c));
    term.goto(0, 0);
    "❤️".chars().for_each(|c| term.input(c));
    let row = &term.grid()[Line(0)];
    assert!(row[Column(0)].flags.contains(Flags::WIDE_CHAR));
    assert!(row[Column(1)].flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!(
        (row[Column(2)].c, term.grid().cursor.point.column.0),
        ('c', 2)
    );
    // over the first half of a wide character, whose second half goes too
    term.goto(0, 0);
    "a你".chars().for_each(|c| term.input(c));
    term.goto(0, 0);
    "❤️".chars().for_each(|c| term.input(c));
    let row = &term.grid()[Line(0)];
    assert!(!row[Column(2)].flags.contains(Flags::WIDE_CHAR_SPACER));
}

#[test]
fn the_last_column_has_no_room_to_widen() {
    let (cells, _) = print("abc❤️", 4);
    assert_eq!(cells, ["a", "b", "c", "❤️"]);
    assert_eq!(
        print("ab❤️", 4),
        (["a", "b", "❤️"].map(String::from).into(), 3)
    );
}
