//! Test-only: what control sequences do to the engine's screen and what it
//! answers, one line per rule. The rules are the ones the conformance suites
//! check (see `docs/CONFORMANCE.md`), written here from the DEC and xterm
//! documentation so that Windows runs them too.

use super::*;
use alacritty_terminal::index::Line;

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
        ("\x1b[3;8r\x1b[5;5H\x1b[99e", (8, 5)),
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
