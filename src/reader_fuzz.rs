//! The reader against made-up output. Two properties, from a seeded generator
//! so a failure names the seed that repeats it:
//!
//! - where a read ends never changes the screen, the replies or what the
//!   window is told;
//! - no bytes, sizes or resizes panic.
//!
//! `BAYAN_FUZZ_SEEDS=<n>` runs more seeds than the suite does.

use super::*;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Cell;

/// xorshift64*: enough for picking cases, and no new crate.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n
    }

    fn pick<'a, T: ?Sized>(&mut self, from: &[&'a T]) -> &'a T {
        from[self.below(from.len())]
    }
}

const TEXT: &[&str] = &[
    "a",
    "word ",
    "مرحبا ",
    "لا",
    "你好",
    "é",
    "e\u{301}",
    "👩\u{200d}💻",
    "🇸🇦",
    "❤\u{fe0f}",
    "\u{202e}",
    "\u{200b}",
    "\r\n",
    "\n",
    "\r",
    "\t",
    "\u{8}",
    "\u{7}",
    "\u{e}",
    "\u{f}",
    "C:\\Users> ",
    "https://example.com/a ",
    "┌─┐",
    "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
];

/// Whole sequences Bayan or the engine acts on, and close misses.
const SEQUENCES: &[&str] = &[
    "\x1b]0;title\x07",
    "\x1b]2;عنوان\x1b\\",
    "\x1b]7;file:///C:/Users\x07",
    "\x1b]8;;https://example.com\x1b\\",
    "\x1b]8;;\x1b\\",
    "\x1b]9;4;1;50\x07",
    "\x1b]9;4;0\x1b\\",
    "\x1b]9;9;C:\\\x1b\\",
    "\x1b]9;done\x07",
    "\x1b]10;?\x07",
    "\x1b]52;c;aGk=\x07",
    "\x1b]133;A\x07",
    "\x1b]133;B\x1b\\",
    "\x1b]133;D;1\x07",
    "\x1b]777;notify;a;b\x07",
    "\x1b]1337;File=inline=1:AAAA\x07",
    "\x1b]7501;?\x1b\\",
    "\x1b]unfinished",
    "\x1bPq#0;2;0;0;0#0~~@@vv$-\x1b\\",
    "\x1bP$qm\x1b\\",
    "\x1bP$q q\x1b\\",
    "\x1bP$qr\x1b\\",
    "\x1b[20h",
    "\x1b[20l",
    "\x1bP+q544e\x1b\\",
    "\x1b_Gi=1,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
    "\x1b_Ga=T,f=24,s=1,v=1,m=1;AA\x1b\\",
    "\x1b_Gm=0;AA\x1b\\",
    "\x1b^private\x1b\\",
    "\x1bXstring\x1b\\",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1b[?1049;25h",
    "\x1b[?2026h",
    "\x1b[?2026l",
    "\x1b[?2004h",
    "\x1b[?1006;1003h",
    "\x1b[?1003l",
    "\x1b[?6h",
    "\x1b[?6l",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[?u",
    "\x1b[>1u",
    "\x1b[<u",
    "\x1b[=5;1u",
    "\x1b[>1\0u",
    "\x1b[8h",
    "\x1b[8l",
    "\x1b[2 k",
    "\x1b[1 k",
    "\x1b[c",
    "\x1b[>c",
    "\x1b[>q",
    "\x1b[6n",
    "\x1b[5n",
    "\x1b[14t",
    "\x1b[18t",
    "\x1b[?2027$p",
    "\x1b[4h",
    "\x1b[4l",
    "\x1b[!p",
    "\x1b[2;4r",
    "\x1b[r",
    "\x1b[m",
    "\x1b[1;38;5;9;48;2;1;2;3m",
    "\x1b[4:3;58:2::1:2:3m",
    "\x1b[3J",
    "\x1b[5 q",
    "\x1b[3\x185H",
    "\x1b[1\x1b[2;2H",
    "\x1b(0",
    "\x1b(B",
    "\x1b)0",
    "\x1b#8",
    "\x1bc",
    "\x1b7",
    "\x1b8",
    "\x1bD",
    "\x1bM",
    "\x1bE",
    "\x1bH",
    "\x1b",
    "\x1b[",
    "\x1b]",
];

fn stream(rng: &mut Rng) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for _ in 0..rng.below(60) + 1 {
        out.push(match rng.below(20) {
            0..=8 => rng.pick(TEXT).as_bytes().to_vec(),
            9..=14 => rng.pick(SEQUENCES).as_bytes().to_vec(),
            15..=17 => {
                let last = *b"ABCDEFGHIJKLMPSTXZ@`abdefghlmnrsu"
                    .get(rng.below(33))
                    .unwrap();
                format!("\x1b[{};{}{}", rng.below(9), rng.below(24), last as char).into_bytes()
            }
            // Broken UTF-8, C1 bytes, controls.
            _ => (0..rng.below(4) + 1)
                .map(|_| rng.below(256) as u8)
                .collect(),
        });
    }
    out
}

/// Everything a read can change that the window or the program would see.
#[derive(Debug, PartialEq)]
struct Seen {
    rows: Vec<String>,
    cursor: (i32, usize),
    mode: TermMode,
    replies: String,
    /// clipboard, folder, notification, progress
    told: [Option<String>; 4],
}

impl Seen {
    /// What differs from `other`.
    fn brief(&self, other: &Self) -> String {
        let row = |s: &Self| {
            let at = s.rows.iter().zip(&other.rows).position(|(a, b)| a != b);
            at.map(|y| format!("row {y}: {}", s.rows[y]))
        };
        format!(
            "{} rows, cursor {:?}, replies {:?}, told {:?}, mode {:?}, {:?}",
            self.rows.len(),
            self.cursor,
            self.replies,
            self.told,
            self.mode.difference(other.mode),
            row(self)
        )
    }
}

fn feed(data: &[u8], cuts: &mut dyn FnMut() -> usize) -> Seen {
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<String>>);
    impl EventListener for Log {
        fn send_event(&self, event: Event) {
            if let Event::PtyWrite(text) = event {
                self.0.lock_or_recover().push_str(&text);
            }
        }

        fn reply(&self, text: String) -> Option<String> {
            self.0.lock_or_recover().push_str(&text);
            None
        }
    }
    let log = Log::default();
    let config = Config {
        scrolling_history: 50,
        kitty_keyboard: true,
        ..Config::default()
    };
    let mut t = Term::new(config, &TermSize { cols: 20, rows: 6 }, log.clone());
    let mut meta = SessionMeta {
        kitty_protocol: true,
        ..SessionMeta::default()
    };
    let (mut parser, mut carry) = (Processor::new(), Vec::new());
    let mut told = [None, None, None, None];
    let mut rest = data;
    while !rest.is_empty() {
        let (now, later) = rest.split_at(cuts().clamp(1, rest.len()));
        rest = later;
        let ev = process_chunk(&mut parser, &mut t, &mut meta, &mut carry, now);
        assert!(ev.pty_replies.is_empty(), "{:?}", ev.pty_replies);
        // One read may tell the window the last of several; so the last counts.
        for (what, say) in told.iter_mut().zip([
            ev.clipboard,
            ev.cwd,
            ev.notify.map(|n| format!("{n:?}")),
            ev.progress.map(|p| format!("{p:?}")),
        ]) {
            if say.is_some() {
                *what = say;
            }
        }
    }
    // A held synchronized update is drawn after a time, not by a byte count.
    parser.stop_sync(&mut t);
    let top = -(t.grid().history_size() as i32);
    let rows = (top..t.screen_lines() as i32)
        .map(|y| {
            (0..t.columns())
                .map(|x| {
                    let c = &t.grid()[Line(y)][Column(x)];
                    let plain = Cell::default();
                    let mut text = String::from(c.c);
                    text.extend(c.zerowidth().into_iter().flatten());
                    if (c.fg, c.bg, c.flags) != (plain.fg, plain.bg, plain.flags) {
                        text += &format!("<{:?} {:?} {:?}>", c.fg, c.bg, c.flags);
                    }
                    text
                })
                .collect()
        })
        .collect();
    let at = t.grid().cursor.point;
    let replies = std::mem::take(&mut *log.0.lock_or_recover());
    Seen {
        rows,
        cursor: (at.line.0, at.column.0),
        mode: *t.mode(),
        replies,
        told,
    }
}

fn seeds(default: u64) -> u64 {
    std::env::var("BAYAN_FUZZ_SEEDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(default)
}

/// The shortest stream with the same fault: pieces are taken out while it holds.
fn shrink(mut pieces: Vec<Vec<u8>>, fault: &dyn Fn(&[u8]) -> bool) -> Vec<u8> {
    let mut i = 0;
    while i < pieces.len() {
        let piece = pieces.remove(i);
        if !fault(&pieces.concat()) {
            pieces.insert(i, piece);
            i += 1;
        }
    }
    pieces.concat()
}

#[test]
fn where_a_read_ends_changes_nothing() {
    let mut faults = Vec::new();
    for seed in 0..seeds(400) {
        let pieces = stream(&mut Rng::new(seed + 1));
        for size in [1, 2, 7] {
            let cut = |data: &[u8]| feed(data, &mut || size);
            let whole = |data: &[u8]| feed(data, &mut || usize::MAX);
            let fault = |data: &[u8]| cut(data) != whole(data);
            if fault(&pieces.concat()) {
                let data = shrink(pieces.clone(), &fault);
                faults.push(format!(
                    "seed {seed}, reads of {size}: \"{}\"\n  whole {}\n  cut   {}",
                    data.escape_ascii(),
                    whole(&data).brief(&cut(&data)),
                    cut(&data).brief(&whole(&data)),
                ));
                break;
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

#[test]
fn no_output_or_resize_panics() {
    for seed in 0..seeds(300) {
        let mut rng = Rng::new(seed + 1_000_000);
        let size = TermSize { cols: 20, rows: 6 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let (mut parser, mut meta, mut carry) =
            (Processor::new(), SessionMeta::default(), Vec::new());
        for _ in 0..12 {
            let data = stream(&mut rng).concat();
            process_chunk(&mut parser, &mut t, &mut meta, &mut carry, &data);
            t.resize(TermSize {
                cols: rng.below(40) + 2,
                rows: rng.below(12) + 1,
            });
        }
    }
}

/// Reads as they are when much is printed: long, mostly colours and text, and
/// cut inside a sequence. Such a read is taken apart, and only the cut
/// sequence goes through the filters.
#[test]
fn a_long_read_cut_inside_a_colour_changes_nothing() {
    for seed in 0..seeds(300) {
        let mut rng = Rng::new(seed + 2_000_000);
        let mut data = Vec::new();
        while data.len() < 1500 {
            let n = rng.below(256);
            let piece = match rng.below(12) {
                0..=5 => format!("\x1b[38;5;{n}m word{n} \x1b[0m"),
                6 | 7 => format!("\x1b[1;4:3;48;2;{n};2;3mسطر 你好\x1b[m"),
                8 => format!("\x1b[{};{}H", n % 6 + 1, n % 20 + 1),
                9 => "\r\n".to_string(),
                10 => format!("\x1b[{}K", n % 3),
                // the one difference that is known: a folder told while an
                // update is held (docs/CONFORMANCE.md)
                _ => SEQUENCES[n % SEQUENCES.len()].replace("\x1b[?2026h", ""),
            };
            data.extend(piece.into_bytes());
        }
        let single = feed(&data, &mut || 1);
        let long = feed(&data, &mut || rng.below(500) + 65);
        assert!(
            single == long,
            "seed {seed}: \"{}\"\n  single {}\n  long   {}",
            data.escape_ascii(),
            single.brief(&long),
            long.brief(&single)
        );
    }
}
