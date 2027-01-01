//! Test-only: what control sequences do to the engine's screen and what it
//! answers, one line per rule. The rules are the ones the conformance suites
//! check (see `docs/CONFORMANCE.md`), written here from the DEC and xterm
//! documentation so that Windows runs them too.

use super::*;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Flags;

#[derive(Clone, Default)]
struct Replies(Arc<Mutex<String>>);

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            self.0.lock_or_recover().push_str(&text);
        }
    }
}

/// Twelve numbered rows of 20 columns, then `bytes`.
fn run(bytes: &str) -> (Term<Replies>, String) {
    let replies = Replies::default();
    let size = TermSize { cols: 20, rows: 12 };
    let mut t = Term::new(Config::default(), &size, replies.clone());
    let mut parser: Processor = Processor::new();
    let rows: String = (1..=12).map(|n| format!("\x1b[{n};1Hr{n:02}")).collect();
    parser.advance(&mut t, rows.as_bytes());
    parser.advance(&mut t, bytes.as_bytes());
    let answers = std::mem::take(&mut *replies.0.lock_or_recover());
    (t, answers)
}

/// The cursor's row and column, counted from 1 at the top of the screen.
fn cursor(bytes: &str) -> (i32, usize) {
    let (t, _) = run(bytes);
    let at = t.grid().cursor.point;
    (at.line.0 + 1, at.column.0 + 1)
}

fn row(t: &Term<Replies>, n: i32) -> String {
    let row = &t.grid()[Line(n - 1)];
    let text: String = (0..t.columns()).map(|c| row[Column(c)].c).collect();
    text.trim_end().to_string()
}

#[test]
fn cursor_moves_stop_at_the_margins() {
    // margins at rows 3 to 8
    for (bytes, at) in [
        // from inside the margins, relative moves stop at them
        ("\x1b[3;8r\x1b[5;5H\x1b[99A", (3, 5)),
        ("\x1b[3;8r\x1b[5;5H\x1b[99B", (8, 5)),
        ("\x1b[3;8r\x1b[5;5H\x1b[99F", (3, 1)),
        ("\x1b[3;8r\x1b[5;5H\x1b[99E", (8, 1)),
        // but VPR does not
        ("\x1b[3;8r\x1b[5;5H\x1b[99e", (12, 5)),
        // from outside, a margin that is ahead stops them, one behind does not
        ("\x1b[3;8r\x1b[2;5H\x1b[99A", (1, 5)),
        ("\x1b[3;8r\x1b[10;5H\x1b[99B", (12, 5)),
        ("\x1b[3;8r\x1b[2;5H\x1b[99B", (8, 5)),
        ("\x1b[3;8r\x1b[10;5H\x1b[99A", (3, 5)),
        // origin mode counts absolute rows from the margin, relative moves alone
        ("\x1b[3;8r\x1b[?6h", (3, 1)),
        ("\x1b[3;8r\x1b[?6h\x1b[2;5H", (4, 5)),
        ("\x1b[3;8r\x1b[?6h\x1b[2;5H\x1b[A", (3, 5)),
        ("\x1b[3;8r\x1b[?6h\x1b[2;5H\x1b[B", (5, 5)),
        ("\x1b[3;8r\x1b[?6h\x1b[2;5H\x1b[9G", (4, 9)),
        ("\x1b[3;8r\x1b[?6h\x1b[99;5H", (8, 5)),
        // leaving it goes to the top of the screen
        ("\x1b[3;8r\x1b[?6h\x1b[2;5H\x1b[?6l", (1, 1)),
    ] {
        assert_eq!(cursor(bytes), at, "{bytes:?}");
    }
}

#[test]
fn a_saved_cursor_keeps_origin_mode_and_charset() {
    // saved with origin mode on, restored after it went off
    let saved = "\x1b[3;8r\x1b[?6h\x1b[2;5H\x1b7\x1b[?6l\x1b8";
    assert_eq!(cursor(saved), (4, 5));
    assert_eq!(cursor(&format!("{saved}\x1b[1;1H")), (3, 1));

    // the margin set since is below it: the report has no row under 1
    let (_, replies) = run("\x1b[2;5r\x1b[?6h\x1b7\x1b[8;12r\x1b8\x1b[6n");
    assert_eq!(replies, "\x1b[1;1R");

    // line drawing was in use when the cursor was saved
    let (t, _) = run("\x1b[1;1H\x1b)0\x0e\x1b7\x0f\x1b8q");
    assert_eq!(row(&t, 1), "─01");
    // and with nothing saved a restore goes home with the defaults
    assert_eq!(cursor("\x1b[3;8r\x1b[?6h\x1b[2;5H\x1b8\x1b[2;2H"), (2, 2));

    // a full-screen program cannot leave its origin mode behind
    let left = "\x1b[?1049h\x1b[3;8r\x1b[?6h\x1b[?1049l\x1b[1;1H";
    assert_eq!(cursor(left), (1, 1));
}

#[test]
fn a_soft_reset_ends_modes_and_keeps_the_screen() {
    let modes = "\x1b[3;8r\x1b[?6h\x1b[4h\x1b[?25l\x1b[?7l\x1b[?1h\x1b[1;31m\x1b)0\x0e";
    let (t, _) = run(&format!("{modes}\x1b[2;5H\x1b[!p"));
    let mode = *t.mode();
    assert!(!mode.intersects(TermMode::ORIGIN | TermMode::INSERT | TermMode::APP_CURSOR));
    assert!(mode.contains(TermMode::SHOW_CURSOR | TermMode::LINE_WRAP));
    assert_eq!((row(&t, 1), row(&t, 12)), ("r01".into(), "r12".into()));
    let at = t.grid().cursor.point;
    assert_eq!((at.line.0, at.column.0), (3, 4), "the cursor stays");

    // text after it is plain, and the whole screen scrolls again
    let (t, _) = run(&format!("{modes}\x1b[!p\x1b[12;1Hq\nx"));
    assert_eq!((row(&t, 11), row(&t, 12)), ("q12".into(), " x".into()));
    let cell = &t.grid()[Line(10)][Column(0)];
    assert_eq!(format!("{:?}", cell.flags), "Flags(0x0)");
}

#[test]
fn a_line_feed_returns_to_the_first_column_only_in_new_line_mode() {
    assert_eq!(cursor("\x1b[2;5H\n"), (3, 5));
    assert_eq!(cursor("\x1b[2;5H\x1b[20h\n"), (3, 1));
    assert_eq!(cursor("\x1b[2;5H\x1b[20h\x0b"), (3, 1));
    assert_eq!(cursor("\x1b[2;5H\x1b[20h\x1b[20l\n"), (3, 5));
}

#[test]
fn the_alignment_pattern_drops_the_margins() {
    let (t, _) = run("\x1b[3;8r\x1b[?6h\x1b[2;5H\x1b#8");
    assert_eq!(row(&t, 1), "E".repeat(20));
    assert_eq!(
        t.grid().cursor.point,
        alacritty_terminal::index::Point::default()
    );
    assert_eq!(cursor("\x1b[3;8r\x1b#8\x1b[5;5H\x1b[99B"), (12, 5));
}

#[test]
fn settings_and_the_cursor_are_reported_as_they_are() {
    for (bytes, answer) in [
        ("\x1b[3;8r\x1b[?6h\x1b[2;5H\x1b[6n", "\x1b[2;5R"),
        ("\x1b[3;8r\x1b[2;5H\x1b[6n", "\x1b[2;5R"),
        ("\x1bP$qm\x1b\\", "\x1bP1$r0m\x1b\\"),
        // Neovim's test for 24-bit colour when COLORTERM did not come along
        (
            "\x1b[0m\x1b[48;2;1;2;3m\x1bP$qm\x1b\\",
            "\x1bP1$r0;48:2::1:2:3m\x1b\\",
        ),
        (
            "\x1b[1;2;3;4:3;7;8;9;31;102m\x1bP$qm\x1b\\",
            "\x1bP1$r0;1;2;3;4:3;7;8;9;31;102m\x1b\\",
        ),
        (
            "\x1b[4;38;5;200;48;5;3;58:5:7m\x1bP$qm\x1b\\",
            "\x1bP1$r0;4;38:5:200;48:5:3;58:5:7m\x1b\\",
        ),
        ("\x1b[3;8r\x1bP$qr\x1b\\", "\x1bP1$r3;8r\x1b\\"),
        ("\x1b[5 q\x1bP$q q\x1b\\", "\x1bP1$r5 q\x1b\\"),
        ("\x1b[4 q\x1bP$q q\x1b\\", "\x1bP1$r4 q\x1b\\"),
        // unknown, too long, and none
        ("\x1bP$qz\x1b\\", "\x1bP0$r\x1b\\"),
        ("\x1bP$q mm\x1b\\", "\x1bP0$r\x1b\\"),
        ("\x1bP$q\x1b\\", "\x1bP0$r\x1b\\"),
        // another device control string is not a question
        ("\x1bP+q544e\x1b\\", ""),
    ] {
        assert_eq!(run(bytes).1, answer, "{bytes:?}");
    }
}

/// Twelve rows of 20 columns with `bytes` on an empty screen: the rows, with
/// `.` for a blank.
fn rows(bytes: &str) -> Vec<String> {
    let (t, _) = run(&format!("\x1b[2J\x1b[H{bytes}"));
    let rows: Vec<_> = (1..=12).map(|n| row(&t, n).replace(' ', ".")).collect();
    let last = rows
        .iter()
        .rposition(|r| !r.is_empty())
        .map_or(0, |n| n + 1);
    rows[..last].to_vec()
}

#[test]
fn an_edit_after_the_last_column_keeps_the_next_letter_in_the_row() {
    let full = format!("{}Z", "a".repeat(19));
    for (edit, first) in [
        ("\x1b[@", format!("{}X", "a".repeat(19))),
        ("\x1b[P", format!("{}X", "a".repeat(19))),
        ("\x1b[X", format!("{}X", "a".repeat(19))),
        ("\x1b[J", format!("{}X", "a".repeat(19))),
        ("\x1b[1K", format!("{}X", ".".repeat(19))),
        ("\x1b[2K", format!("{}X", ".".repeat(19))),
        ("\x1b[1J", format!("{}X", ".".repeat(19))),
        ("\x1b[2J", format!("{}X", ".".repeat(19))),
    ] {
        assert_eq!(rows(&format!("{full}{edit}X")), [first], "{edit:?}");
    }
    // `CSI K` is the exception. grep sends it after a match, and the last
    // letter of a match that ends at the edge must stay.
    assert_eq!(rows(&format!("{full}\x1b[KX")), [full, "X".into()]);
}

#[test]
fn deleting_more_than_the_rest_of_a_row_keeps_what_is_before_the_cursor() {
    assert_eq!(rows("abcdefghijklmnopqrst\x1b[1;5H\x1b[99P"), ["abcd"]);
    assert_eq!(
        rows("abcdefghijklmnopqrst\x1b[1;15H\x1b[10P"),
        ["abcdefghijklmn"]
    );
    assert_eq!(
        rows("abcdefghijklmnopqrst\x1b[1;5H\x1b[2P"),
        ["abcdghijklmnopqrst"]
    );
}

#[test]
fn inserted_and_deleted_lines_leave_the_cursor_in_the_first_column() {
    assert_eq!(cursor("\x1b[5;3H\x1b[2L"), (5, 1));
    assert_eq!(cursor("\x1b[5;3H\x1b[2M"), (5, 1));
    // outside the margins nothing happens
    assert_eq!(cursor("\x1b[6;8r\x1b[5;3H\x1b[2L"), (5, 3));
}

#[test]
fn half_a_wide_character_is_never_left_behind() {
    // 你 is in columns 1 and 2, 好 in 3 and 4; its second column prints blank
    for (bytes, left) in [
        ("\x1b[1;2H\x1b[K", vec![]),
        ("\x1b[1;2H\x1b[J", vec![]),
        ("\x1b[1;3H\x1b[1K", vec!["....ab"]),
        ("\x1b[1;3H\x1b[1J", vec!["....ab"]),
        ("\x1b[1;2H\x1b[X", vec!["..好.ab"]),
        ("\x1b[1;1H\x1b[X", vec!["..好.ab"]),
        // the far edge lands inside 好
        ("\x1b[1;1H\x1b[3X", vec!["....ab"]),
        ("\x1b[1;1H\x1b[3P", vec![".ab"]),
        ("\x1b[1;2H\x1b[P", vec![".好.ab"]),
        ("\x1b[1;2H\x1b[2P", vec!["..ab"]),
        ("\x1b[1;2H\x1b[@", vec!["...好.ab"]),
        // pushed over the right edge by one column
        ("\x1b[1;19H界\x1b[1;5H\x1b[2X\x1b[@", vec!["你.好"]),
    ] {
        assert_eq!(rows(&format!("你好ab{bytes}")), left, "{bytes:?}");
        // a second column on its own looks blank, but is no cell of its own
        let (t, _) = run(&format!("你好ab{bytes}"));
        let line = &t.grid()[Line(0)];
        for x in 0..20 {
            let has = |x: usize, flag| line[Column(x)].flags.contains(flag);
            if has(x, Flags::WIDE_CHAR_SPACER) {
                assert!(x > 0 && has(x - 1, Flags::WIDE_CHAR), "{bytes:?}, {x}");
            }
        }
    }
}

#[test]
fn a_repeat_needs_the_character_right_before_it() {
    assert_eq!(rows("ab\x1b[3b"), ["abbbb"]);
    assert_eq!(rows("ab\x1b[2;1H\x1b[3bx"), ["ab", "x"]);
    assert_eq!(rows("ab\r\n\x1b[3bx"), ["ab", "x"]);
}

#[test]
fn selective_erase_erases_what_is_not_protected() {
    assert_eq!(rows("abcdef\x1b[1;3H\x1b[?K"), ["ab"]);
    assert_eq!(rows("ab\r\ncd\r\nef\x1b[2;2H\x1b[?J"), ["ab", "c"]);
}

/// Cells as the bundled console host counts them, read off the host itself
/// with a probe. Where the two differ, the cursor and all that follows on the
/// row are off by one.
#[test]
fn a_word_takes_the_cells_the_console_host_gives_it() {
    for (word, cells) in [
        // a vowel written after its letter
        ("\u{9ac}\u{9be}\u{982}\u{9b2}\u{9be}", 4), // Bengali
        ("\u{995}\u{9be}", 2),
        ("\u{b95}\u{bbe}", 2), // Tamil
        ("\u{c95}\u{cc0}", 2), // Kannada
        ("\u{915}\u{93e}", 2), // Hindi
        // stacked consonants: one cluster in Hindi, each its own in Khmer
        ("\u{915}\u{94d}\u{937}\u{93e}", 2),
        ("\u{1781}\u{17d2}\u{1798}\u{17c2}\u{179a}", 4),
        ("\u{179f}\u{17d2}\u{178f}\u{17d2}\u{179a}\u{17b8}", 3),
        ("\u{a99a}\u{a9c0}\u{a99a}", 3), // Javanese
        // half-width katakana with voiced marks
        ("\u{ff76}\u{ff9e}\u{ff77}\u{ff9e}", 4),
        // a mark above takes none, a soft hyphen takes one
        ("e\u{301}", 1),
        ("co\u{ad}op", 5),
        ("\u{e01}\u{e33}\u{e25}\u{e31}\u{e07}", 4),
        ("\u{1112}\u{1161}\u{11ab}", 2),
    ] {
        assert_eq!(cursor(&format!("\x1b[1;1H{word}")).1 - 1, cells, "{word}");
    }
}

#[test]
fn a_title_and_its_stack_are_short() {
    #[derive(Clone, Default)]
    struct Titles(Arc<Mutex<Vec<String>>>);
    impl EventListener for Titles {
        fn send_event(&self, event: Event) {
            if let Event::Title(title) = event {
                self.0.lock_or_recover().push(title);
            }
        }
    }
    let titles = Titles::default();
    let size = TermSize { cols: 20, rows: 12 };
    let mut t = Term::new(Config::default(), &size, titles.clone());
    let mut parser: Processor = Processor::new();
    // letters of two bytes after one of one: the limit falls inside a letter
    let long = format!(
        "\x1b]2;a{}\x07\x1b[22t\x1b]2;b\x07\x1b[23t",
        "ع".repeat(9000)
    );
    parser.advance(&mut t, long.as_bytes());
    let seen = titles.0.lock_or_recover().clone();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].len(), 4095);
    assert_eq!(seen[2], seen[0], "the stack gives back what was set");
}

#[test]
fn an_osc_without_an_end_is_not_kept_whole() {
    let (mut t, _) = run("");
    let mut parser: Processor = Processor::new();
    parser.advance(&mut t, b"\x1b]2;");
    let part = vec![b'x'; 1 << 20];
    for _ in 0..12 {
        parser.advance(&mut t, &part);
    }
    parser.advance(&mut t, b"\x07\x1b[1;1Hok");
    assert!(row(&t, 1).starts_with("ok"), "the pane goes on after it");
}

// The tests below were asked for by mutation testing: each line of the engine
// they cover could be taken out with every other test still passing.

#[test]
fn a_reset_forgets_the_saved_cursor_and_the_charsets() {
    // soft reset: the saved cursor and what is saved with it
    assert_eq!(cursor("\x1b[5;5H\x1b7\x1b[!p\x1b8"), (1, 1));
    let (t, _) = run("\x1b[?6h\x1b7\x1b[!p\x1b8");
    assert!(!t.mode().contains(TermMode::ORIGIN));
    // the charset in use, and what the first one was set to
    assert_eq!(rows("\x1b)0\x0e\x1b[!p\x1b)0q"), ["q"]);
    assert_eq!(rows("\x1b(0\x1b[!pq"), ["q"]);
    // and the wait to wrap
    let full = "a".repeat(20);
    assert_eq!(
        rows(&format!("{full}\x1b[!pX")),
        [format!("{}X", &full[1..])]
    );
    // a full reset forgets the same
    let (t, _) = run("\x1b[?6h\x1b7\x1bc\x1b8");
    assert!(!t.mode().contains(TermMode::ORIGIN));
    // as does the alignment pattern
    let (t, _) = run("\x1b[?6h\x1b#8");
    assert!(!t.mode().contains(TermMode::ORIGIN));
}

#[test]
fn a_full_screen_programs_saved_cursor_is_its_own() {
    // saved there with origin mode on: leaving must not bring that back
    let left = "\x1b[?1049h\x1b[3;8r\x1b[?6h\x1b7\x1b[?1049l\x1b[1;1H";
    assert_eq!(cursor(left), (1, 1));
}

#[test]
fn a_move_after_the_last_column_ends_the_wait_to_wrap() {
    let full = "a".repeat(20);
    for go in ["\x1b[20G", "\x1b[1d", "\x1b[1;20H", "\x1b[A"] {
        let shown = rows(&format!("{full}{go}X"));
        assert_eq!(shown, [format!("{}X", &full[1..])], "{go:?}");
    }
}

/// A run of letters is written into its row at once. Letter by letter is the
/// plain way, and the two must agree wherever the run starts and ends.
#[test]
fn a_run_of_letters_is_what_its_letters_are_one_by_one() {
    let runs = [
        "你好世界你好世界你好世界",
        "ab你好cd世界",
        "你é好e\u{301}界",
        "abcdefghijklmnopqrstuvwxyz",
        "سلام你好",
        "한국어 text 한국어",
    ];
    for before in ["", "\x1b[?7l", "\x1b[4h", "\x1b[1;31;44m", "\x1b)0\x0e"] {
        // on blank cells, and over wide ones that a run may cut in half
        for under in ["", "界界界界界界界界界界", " 界界界界界界界界界"] {
            for start in [1, 2, 11, 16, 17, 18, 19, 20] {
                for text in runs {
                    let setup = format!("\x1b[1;1H{under}{before}\x1b[1;{start}H");
                    let (mut whole, _) = run(&setup);
                    let (mut single, _) = run(&setup);
                    let mut parser: Processor = Processor::new();
                    parser.advance(&mut whole, text.as_bytes());
                    for c in text.chars() {
                        parser.advance(&mut single, c.to_string().as_bytes());
                    }
                    let (a, b) = (whole.grid(), single.grid());
                    let at = format!("{setup:?} {text}");
                    assert_eq!(a.cursor.point, b.cursor.point, "{at}");
                    for y in 0..12 {
                        assert!(a[Line(y)] == b[Line(y)], "{at}, row {y}");
                    }
                    parser.advance(&mut whole, b"!");
                    parser.advance(&mut single, b"!");
                    let (a, b) = (whole.grid(), single.grid());
                    assert_eq!(a.cursor.point, b.cursor.point, "{at}, one more");
                }
            }
        }
    }
}

/// The user reads old lines while the window changes size: the first line in
/// view stays there, whatever the lines above and below it are cut into.
#[test]
fn a_resize_keeps_the_old_line_that_is_being_read() {
    use alacritty_terminal::grid::Scroll;
    let first = |t: &Term<Replies>| {
        let top = -(t.grid().display_offset() as i32);
        row(t, top + 1).chars().take(4).collect::<String>()
    };
    let text: String = (0..60)
        .map(|n| format!("n{n:02} {}\r\n", "x".repeat(n % 5 * 9)))
        .collect();
    for (cols, lines) in [(10, 12), (40, 12), (20, 6), (20, 24), (9, 5), (50, 20)] {
        for back in [10, 25, 40] {
            let (mut t, _) = run("");
            let mut parser: Processor = Processor::new();
            parser.advance(&mut t, text.as_bytes());
            t.scroll_display(Scroll::Delta(back));
            // to the start of a line, not the middle of one cut in two
            while !first(&t).starts_with('n') {
                t.scroll_display(Scroll::Delta(1));
            }
            let before = first(&t);
            t.resize(TermSize { cols, rows: lines });
            assert_eq!(first(&t), before, "{cols}x{lines}, {back} back");
        }
    }
}

/// Vim sends the joined shape of each Arabic letter. The grid keeps the
/// letters, or nothing searches and copies them; a word sign stays one.
#[test]
fn shaped_arabic_letters_become_the_letters() {
    // سلام as vim sends it, its lam and alef one character in one cell
    let (t, _) = run("\x1b[2J\x1b[1;1H\u{feb3}\u{fefc}\u{fee1}|\u{fb58}\u{fdf2}");
    assert_eq!(row(&t, 1), "سلم|پ\u{fdf2}");
    let lam = &t.grid()[Line(0)][Column(1)];
    assert_eq!(lam.zerowidth(), Some(&['ا'][..]));
    // every form of one letter, and what stands between the blocks
    let (t, _) = run("\x1b[2J\x1b[1;1H\u{fe8f}\u{fe90}\u{fe91}\u{fe92}\u{fbb2}\u{fe70}");
    assert_eq!(row(&t, 1), "بببب\u{fbb2}\u{fe70}");
}

#[test]
fn a_program_can_ask_to_hear_of_light_and_dark() {
    let (t, answers) = run("\x1b[?2031$p\x1b[?2031h\x1b[?2031$p");
    assert_eq!(answers, "\x1b[?2031;2$y\x1b[?2031;1$y");
    assert!(t.mode().contains(TermMode::COLOR_SCHEME_UPDATES));
    for off in ["\x1b[?2031l", "\x1bc"] {
        let (t, _) = run(&format!("\x1b[?2031h{off}"));
        assert!(
            !t.mode().contains(TermMode::COLOR_SCHEME_UPDATES),
            "{off:?}"
        );
    }
}

/// A program that turns Bayan's ordering off has joined its letters itself,
/// and the cells show what it sent.
#[test]
fn shaped_arabic_stays_as_sent_where_nothing_is_reordered() {
    let first = |bytes: &str, mode: Option<crate::bidi_ctl::BidiReorder>| {
        let mut t = Term::new(
            Config::default(),
            &TermSize { cols: 20, rows: 4 },
            Replies::default(),
        );
        let mut meta = SessionMeta {
            running_cmd: "viewer".into(),
            bidi_reorder: mode,
            ..Default::default()
        };
        let (mut parser, mut carry) = (Processor::new(), Vec::new());
        process_chunk(&mut parser, &mut t, &mut meta, &mut carry, bytes.as_bytes());
        t.grid()[Line(0)][Column(0)].c
    };
    use crate::bidi_ctl::BidiReorder::{AltOff, Off};
    assert_eq!(first("\u{fee3}", None), 'م');
    assert_eq!(first("\x1b[8l\u{fee3}", None), '\u{fee3}');
    assert_eq!(first("\x1b[8l\x1b[8h\u{fee3}", None), 'م');
    assert_eq!(first("\u{fee3}", Some(Off)), '\u{fee3}');
    assert_eq!(first("\u{fee3}", Some(AltOff)), 'م');
}
