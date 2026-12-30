//! The lines a pane's output has finished, for triggers and build issues.
//!
//! The reader takes them off the grid right after it wrote them. The window's
//! thread only picks up the text: when it walked the rows itself, the reader
//! waited for it at every read, and a flood of text came a third slower.
//!
//! With no trigger set, a long read is taken only if it can hold a build
//! issue, and every form of one has the word "error" or "warning" in it.

use crate::copyclean::push_cells;
use crate::issues::has_word;
use crate::term::SessionMeta;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{Term, TermMode};
use std::sync::atomic::{AtomicBool, Ordering};

/// A read shorter than this is always taken. Text that comes in small pieces
/// may have a word in parts, with cursor moves or colours between them.
const SHORT: usize = 1024;

/// Most text kept for a window that does not come for it.
const MOST: usize = 4 * 1024 * 1024;

/// Bytes of the longer word but one: what the end of a read can hold of it.
const TAIL: usize = "warning".len() - 1;

/// Is any trigger set? They can match anything, so then every line is taken.
static TRIGGERS: AtomicBool = AtomicBool::new(false);

pub fn set_triggers(any: bool) {
    TRIGGERS.store(any, Ordering::Relaxed);
}

#[derive(Default)]
pub struct NewLines {
    /// The row up to which lines were taken: the cursor's own, whose line may
    /// still grow.
    pub to: u64,
    /// Finished lines nobody has asked for yet.
    text: String,
    /// The line at `to` may hold a word from an earlier read.
    open: bool,
    /// A full-screen program was up, so the reads since the last taking may
    /// have finished lines and left another open with a word in it.
    away: bool,
    /// The last bytes of the read before.
    tail: Vec<u8>,
}

impl NewLines {
    /// Does `read`, or its seam with the one before, have a word that a build
    /// issue needs?
    pub fn has_word(&mut self, read: &[u8]) -> bool {
        self.tail.extend(&read[..read.len().min(TAIL)]);
        let seam = has_word(&self.tail);
        if read.len() > TAIL {
            self.tail.clear();
            self.tail.extend(&read[read.len() - TAIL..]);
        } else {
            self.tail.drain(..self.tail.len().saturating_sub(TAIL));
        }
        seam || has_word(read)
    }

    /// The whole lines that came since the last call.
    pub fn take(&mut self) -> String {
        std::mem::take(&mut self.text)
    }
}

/// After a read of `len` bytes: take the lines it finished. Lines the same read
/// pushed out of a short history are gone by then. The full-screen
/// programs' own grid has no history and shares no row with the primary one,
/// so nothing is taken from it.
pub fn collect<T: EventListener>(t: &Term<T>, meta: &mut SessionMeta, len: usize, word: bool) {
    let new = &mut meta.new_lines;
    new.open |= word;
    if t.mode().contains(TermMode::ALT_SCREEN) {
        new.away = true;
        return;
    }
    let history = t.grid().history_size();
    let cursor = t.grid().cursor.point.line.0;
    let top = (meta.evicted + history as u64) as i64;
    let before = new.to;
    new.to = (top + cursor as i64).max(0) as u64;
    let short = len < SHORT;
    if new.open || short || TRIGGERS.load(Ordering::Relaxed) {
        let from = (before as i64 - top).max(-(history as i64)) as i32;
        push_lines(t, from, cursor, &mut new.text);
        if new.text.len() > MOST {
            let half = new.text.len() / 2;
            let end = new.text.as_bytes()[half..].iter().position(|&b| b == b'\n');
            new.text.drain(..end.map_or(0, |end| half + end + 1));
        }
    }
    new.open = word || short || (new.open && (new.to == before || new.away));
    new.away = false;
}

/// Grid rows `from..end`, one per line.
pub fn push_lines<T>(t: &Term<T>, from: i32, end: i32, out: &mut String) {
    let last = Column(t.columns().saturating_sub(1));
    for line in from.max(-(t.grid().history_size() as i32))..end {
        push_cells(t, Line(line), Column(0), last, out);
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{process_chunk, TermSize};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    struct Pane {
        p: Processor,
        t: Term<VoidListener>,
        meta: SessionMeta,
        carry: Vec<u8>,
    }

    fn pane(history: usize) -> Pane {
        let size = TermSize { cols: 40, rows: 5 };
        let config = Config {
            scrolling_history: history,
            ..Config::default()
        };
        Pane {
            p: Processor::new(),
            t: Term::new(config, &size, VoidListener),
            meta: SessionMeta::default(),
            carry: Vec::new(),
        }
    }

    impl Pane {
        fn feed(&mut self, bytes: &[u8]) -> String {
            process_chunk(
                &mut self.p,
                &mut self.t,
                &mut self.meta,
                &mut self.carry,
                bytes,
            );
            self.meta.new_lines.take()
        }
    }

    #[test]
    fn every_whole_line_comes_once() {
        let mut pane = pane(100);
        assert_eq!(pane.feed(b"first ERROR line\r\n"), "first ERROR line\n");
        assert_eq!(pane.feed(b""), "", "every line once");
        // a line that is not finished waits for its end
        assert_eq!(pane.feed(b"all "), "");
        assert_eq!(pane.feed(b"good\r\n"), "all good\n");
        // a full-screen program is not read, nor is the history again after it
        assert_eq!(pane.feed(b"\x1b[?1049hERROR\r\n\r\n"), "");
        assert_eq!(pane.feed(b"\x1b[?1049l"), "");
        // and it goes on once the history is full
        for i in 0..150 {
            let line = format!("line {i}");
            let new = pane.feed(format!("{line}\r\n").as_bytes());
            assert_eq!(new.trim_end(), line);
        }
        assert_eq!(pane.t.grid().history_size(), 100);
        assert!(pane.meta.evicted > 0);
    }

    /// However a long output is cut into reads, no build issue is lost, and
    /// none comes twice, also once the history is full.
    #[test]
    fn no_cut_loses_a_build_issue() {
        let filler = "plain text with nothing in it\r\n";
        let mut out = String::new();
        for i in 0..12 {
            out.push_str(&filler.repeat(50));
            out.push_str(&format!("src/a.c:{i}:1: error: number {i}\r\n"));
            out.push_str(&filler.repeat(45));
            out.push_str(&format!("\x1b[33mwarning\x1b[0m: number {i}\r\n"));
        }
        for size in (1..60).chain((1024..1100).chain([1500, 4096, 9999])) {
            let mut pane = pane(1000);
            let mut text = String::new();
            for read in out.as_bytes().chunks(size) {
                text.push_str(&pane.feed(read));
            }
            let found: Vec<String> = crate::issues::capture(&text)
                .into_iter()
                .map(|issue| issue.message)
                .collect();
            let all: Vec<String> = (0..12)
                .flat_map(|i| [format!("number {i}"), format!("number {i}")])
                .collect();
            assert_eq!(found, all, "reads of {size} bytes");
        }
    }

    /// The word comes first, the end of its line only in a later read.
    #[test]
    fn a_line_left_open_is_taken_when_it_ends() {
        let plain = "nothing here\r\n".repeat(100);
        for start in ["error: it broke", "erro"] {
            let end = if start == "erro" { "r: it broke" } else { "" };
            let mut pane = pane(1000);
            pane.feed(format!("{plain}{start}").as_bytes());
            pane.feed(b"\x1b[?1049hfull screen\x1b[?1049l");
            // a long read that stays on the line, and has nothing in it
            pane.feed("\x1b[0m".repeat(400).as_bytes());
            pane.feed("\x1b[0m".repeat(400).as_bytes());
            let rest = pane.feed(format!("{end}\r\n{plain}").as_bytes());
            assert!(rest.starts_with("error: it broke\n"), "{start}: {rest:?}");
        }
    }

    /// The same with a full-screen program between, which hides that lines
    /// before it were finished as well.
    #[test]
    fn a_line_left_open_before_a_full_screen_program_is_taken() {
        let plain = "nothing here\r\n".repeat(100);
        let still = "\x1b[0m".repeat(400);
        let mut pane = pane(1000);
        let mut text = pane.feed(format!("{plain}error: it broke\x1b[?1049h").as_bytes());
        text.push_str(&pane.feed(format!("{still}\x1b[?1049l").as_bytes()));
        text.push_str(&pane.feed(format!("\r\n{plain}").as_bytes()));
        assert!(text.contains("\nerror: it broke\n"));
    }

    #[test]
    fn a_long_read_without_the_words_is_passed_over() {
        let plain = "nothing here\r\n".repeat(200);
        let mut pane = pane(1000);
        assert_eq!(pane.feed(plain.as_bytes()), "");
        // and what comes after it is not older than it
        let next = pane.feed(b"next\r\n");
        assert_eq!(next, "next\n");
    }

    #[test]
    fn a_window_that_does_not_come_keeps_the_newest_lines() {
        let mut pane = pane(1000);
        let block = format!("{}\r\n", "error x".repeat(5)).repeat(1000);
        for _ in 0..150 {
            process_chunk(
                &mut pane.p,
                &mut pane.t,
                &mut pane.meta,
                &mut pane.carry,
                block.as_bytes(),
            );
        }
        let text = pane.feed(b"error: last\r\n");
        assert!(text.len() <= MOST);
        assert!(text.starts_with("error x") && text.ends_with("error: last\n"));
    }
}
