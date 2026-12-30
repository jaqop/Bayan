//! One pane's output written to a file while it runs (Ctrl+Shift+F6).
//!
//! Off until the user starts it for a pane, because output can hold secrets;
//! the tab carries `● ` for as long as it runs.
//!
//! The file gets lines, not bytes. ConPTY repaints with absolute cursor
//! moves, so its stream with the escapes taken out is not the text on the
//! screen. A line is written when it leaves the screen for the scrollback,
//! where nothing can change it any more, and what is still on the screen is
//! written when logging stops. Every call takes the primary screen's grid
//! (`Term::primary_grid`), also while a full-screen program shows the other
//! one: that has no scrollback and leaves nothing in the file.
//!
//! The reader takes less than half a scrollback at a time while a log is on,
//! so nothing is dropped before it is written. The exception is a synchronized
//! update (`?2026`) longer than the scrollback: the parser holds it and lets
//! all of it go at once, and its first lines are not in the file.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Cell;

use crate::copyclean;

/// The file and the text on its way to it. Text is added under the terminal
/// lock and written without it, so a slow disk does not hold up drawing.
#[derive(Debug)]
pub struct Sink {
    pending: Mutex<String>,
    file: Mutex<File>,
}

impl Sink {
    /// Write what is pending. The file is locked first: two callers cannot
    /// then write their parts in the wrong order.
    pub fn flush(&self) -> std::io::Result<()> {
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let text = std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()));
        file.write_all(text.as_bytes())
    }
}

/// Where the next line to write is, seen from the line the cursor is on. A
/// resize moves both, and cuts or adds rows above and below them.
pub enum Place {
    /// So many whole lines above it.
    Above(usize),
    /// So many rows under its start.
    Below(i32),
}

/// Lives in the pane's `SessionMeta`, so it is read under the locks the
/// reader already holds.
#[derive(Debug)]
pub struct PaneLog {
    pub path: PathBuf,
    pub sink: Arc<Sink>,
    /// The next absolute line (`evicted + history + row`) to write.
    next: u64,
}

impl PaneLog {
    /// A new file in `dir`. It starts with what is on the screen now, not
    /// with the history from before.
    pub fn start(dir: &Path, grid: &Grid<Cell>, evicted: u64) -> std::io::Result<PaneLog> {
        std::fs::create_dir_all(dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = dir.join(format!("bayan-{stamp}-{}.txt", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(PaneLog {
            path,
            sink: Arc::new(Sink {
                pending: Mutex::new(String::new()),
                file: Mutex::new(file),
            }),
            next: evicted + grid.history_size() as u64,
        })
    }

    /// Take the lines that left the screen since the last call. One that
    /// still wraps onto the screen waits for its end, so a new width finds
    /// every line either written or not; a line longer than half of the
    /// scrollback does not wait.
    pub fn collect(&mut self, grid: &Grid<Cell>, evicted: u64, claude: Option<u64>) {
        let top = evicted + grid.history_size() as u64;
        let from = self.next.max(evicted);
        if from >= top {
            return;
        }
        let mut end = top;
        while end > from && copyclean::row_wraps(grid, Line((end as i64 - top as i64) as i32 - 1)) {
            end -= 1;
        }
        if top - end > grid.history_limit() as u64 / 2 {
            end = top;
        }
        self.take_until(grid, evicted, claude, end);
    }

    /// Take every line that left the screen, wrapped or not: the scrollback is
    /// about to be thrown away.
    pub fn collect_all(&mut self, grid: &Grid<Cell>, evicted: u64, claude: Option<u64>) {
        self.take_until(grid, evicted, claude, evicted + grid.history_size() as u64);
    }

    /// Take the rest: the screen down to its last line with text.
    pub fn finish(&mut self, grid: &Grid<Cell>, evicted: u64, claude: Option<u64>) {
        let top = evicted + grid.history_size() as u64;
        let used = copyclean::rows(grid, 0, grid.screen_lines() as i32, None)
            .iter()
            .rposition(|row| !row.text.trim().is_empty())
            .map_or(0, |i| i as u64 + 1);
        self.take_until(grid, evicted, claude, top + used);
    }

    /// The program reset the terminal: the screen is empty, and what is
    /// written on it from here on is new.
    pub fn screen_was_reset(&mut self, grid: &Grid<Cell>, evicted: u64) {
        self.next = evicted + grid.history_size() as u64;
    }

    fn take_until(&mut self, grid: &Grid<Cell>, evicted: u64, claude: Option<u64>, end: u64) {
        if self.next >= end {
            return;
        }
        let mut out = String::new();
        self.next = self.next.max(evicted);
        let top = (evicted + grid.history_size() as u64) as i64;
        let line = |abs: u64| (abs as i64 - top).max(i32::MIN as i64) as i32;
        for row in copyclean::rows(grid, line(self.next), line(end), claude.map(line)) {
            if row.wrapped {
                out.push_str(&row.text);
            } else {
                out.push_str(row.text.trim_end());
                out.push('\n');
            }
        }
        self.next = end;
        self.sink
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_str(&out);
    }

    /// Where `next` is, before the grid changes its size.
    pub fn before_resize(&self, grid: &Grid<Cell>, evicted: u64) -> Place {
        let top = (evicted + grid.history_size() as u64) as i64;
        let first = -(grid.history_size() as i32);
        let next = (self.next as i64 - top).max(first as i64) as i32;
        let cursor = line_start(grid, grid.cursor.point.line.0);
        if next > cursor {
            return Place::Below(next - cursor);
        }
        let whole = (next..cursor).filter(|&i| !copyclean::row_wraps(grid, Line(i)));
        Place::Above(whole.count())
    }

    /// Find it again. The resize may have dropped the oldest lines without
    /// counting them in `evicted`: nothing else looks at them.
    pub fn after_resize(&mut self, grid: &Grid<Cell>, evicted: u64, place: Place) {
        let first = -(grid.history_size() as i32);
        let mut line = line_start(grid, grid.cursor.point.line.0);
        match place {
            Place::Below(rows) => line = (line + rows).min(grid.screen_lines() as i32),
            Place::Above(whole) => {
                for _ in 0..whole {
                    if line == first {
                        break;
                    }
                    line = line_start(grid, line - 1);
                }
            }
        }
        let top = (evicted + grid.history_size() as u64) as i64;
        self.next = (top + line as i64).max(0) as u64;
    }
}

/// The first row of the soft-wrapped line that row `line` belongs to.
fn line_start(grid: &Grid<Cell>, mut line: i32) -> i32 {
    let first = -(grid.history_size() as i32);
    while line > first && copyclean::row_wraps(grid, Line(line - 1)) {
        line -= 1;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{process_chunk, SessionMeta, TermSize};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    struct Pane {
        t: Term<VoidListener>,
        p: Processor,
        meta: SessionMeta,
        dir: PathBuf,
    }

    impl Pane {
        fn new(name: &str, cols: usize, rows: usize, history: usize) -> Self {
            let config = Config {
                scrolling_history: history,
                ..Config::default()
            };
            let dir = std::env::temp_dir().join(format!("bayan_log_{name}_{}", std::process::id()));
            Pane {
                t: Term::new(config, &TermSize { cols, rows }, VoidListener),
                p: Processor::new(),
                meta: SessionMeta::default(),
                dir,
            }
        }

        fn start(&mut self) {
            self.meta.log =
                Some(PaneLog::start(&self.dir, self.t.primary_grid(), self.meta.evicted).unwrap());
        }

        fn feed(&mut self, bytes: &str) {
            process_chunk(
                &mut self.p,
                &mut self.t,
                &mut self.meta,
                &mut Vec::new(),
                bytes.as_bytes(),
            );
        }

        fn resize(&mut self, cols: usize, rows: usize) {
            let evicted = self.meta.evicted;
            let log = self.meta.log.as_mut().unwrap();
            let place = log.before_resize(self.t.primary_grid(), evicted);
            self.t.resize(TermSize { cols, rows });
            log.after_resize(self.t.primary_grid(), evicted, place);
        }

        fn stop(mut self) -> String {
            let mut log = self.meta.log.take().unwrap();
            log.finish(
                self.t.primary_grid(),
                self.meta.evicted,
                self.meta.claude_from_abs,
            );
            log.sink.flush().unwrap();
            let text = std::fs::read_to_string(&log.path).unwrap();
            let _ = std::fs::remove_file(&log.path);
            let _ = std::fs::remove_dir(&self.dir);
            text
        }
    }

    #[test]
    fn every_line_is_written_once_however_it_is_split_into_reads() {
        let mut pane = Pane::new("once", 20, 4, 5);
        pane.feed("before\r\n");
        pane.start();
        let mut want = String::from("before\n");
        for i in 0..40 {
            pane.feed(&format!("line {i}\r"));
            pane.feed("\n");
            want.push_str(&format!("line {i}\n"));
        }
        assert_eq!(pane.stop(), want);
    }

    #[test]
    fn a_redrawn_line_is_written_as_it_ended_and_a_wrapped_one_whole() {
        let mut pane = Pane::new("redrawn", 10, 3, 50);
        pane.start();
        pane.feed("10%\r50%\r100%\r\n\x1b[31mabcdefghijklmno\x1b[0m\r\n");
        pane.feed("مرحبا\r\n1\r\n2\r\n3\r\n");
        assert_eq!(pane.stop(), "100%\nabcdefghijklmno\nمرحبا\n1\n2\n3\n");
    }

    #[test]
    fn a_full_screen_program_leaves_nothing() {
        let mut pane = Pane::new("alt", 10, 3, 4);
        pane.start();
        pane.feed("a\r\n\x1b[?1049h\x1b[Hsecret\r\n1\r\n2\r\n3\r\n4\r\n\x1b[?1049l");
        pane.feed("b\r\n");
        assert_eq!(pane.stop(), "a\nb\n");
    }

    #[test]
    fn a_new_width_neither_loses_nor_repeats_a_line() {
        for (from, to) in [(20, 8), (8, 20)] {
            let mut pane = Pane::new(&format!("width{from}"), from, 4, 100);
            pane.start();
            let mut want = String::new();
            for i in 0..12 {
                pane.feed(&format!("number {i:02} long\r\n"));
                want.push_str(&format!("number {i:02} long\n"));
            }
            pane.resize(to, 4);
            pane.feed("after\r\n");
            want.push_str("after\n");
            assert_eq!(pane.stop(), want, "{from} to {to}");
        }
    }

    #[test]
    fn a_wider_pane_with_nothing_scrolled_loses_no_line() {
        let mut pane = Pane::new("wider", 8, 4, 50);
        pane.start();
        pane.feed("abcdefghij\r\nx\r\n");
        pane.resize(20, 4);
        assert_eq!(pane.stop(), "abcdefghij\nx\n");
    }

    #[test]
    fn a_new_height_neither_loses_nor_repeats_a_line() {
        // the scrollback is full, so what a lower pane pushes up drops others
        for heights in [&[3][..], &[12], &[3, 12, 5], &[12, 3]] {
            let mut pane = Pane::new(&format!("height{heights:?}"), 20, 8, 10);
            pane.start();
            let mut want = String::new();
            for i in 0..30 {
                pane.feed(&format!("line {i}\r\n"));
                want.push_str(&format!("line {i}\n"));
            }
            for &rows in heights {
                pane.resize(20, rows);
            }
            pane.feed("after\r\n");
            want.push_str("after\n");
            assert_eq!(pane.stop(), want, "{heights:?}");
        }
    }

    #[test]
    fn nothing_from_before_the_start_is_written_after_a_full_screen_program() {
        // started inside it, or resized inside it
        for start_inside in [true, false] {
            let mut pane = Pane::new(&format!("inside{start_inside}"), 20, 4, 100);
            for i in 0..30 {
                pane.feed(&format!("old {i}\r\n"));
            }
            if !start_inside {
                pane.start();
            }
            pane.feed("\x1b[?1049h\x1b[Hprogram");
            if start_inside {
                pane.start();
            }
            pane.resize(12, 4);
            pane.feed("\x1b[?1049l");
            pane.feed("new\r\n");
            assert_eq!(
                pane.stop(),
                "old 27\nold 28\nold 29\nnew\n",
                "{start_inside}"
            );
        }
    }

    #[test]
    fn stopping_inside_a_full_screen_program_keeps_the_lines_under_it() {
        let mut pane = Pane::new("under", 20, 4, 100);
        pane.start();
        pane.feed("kept\r\n\x1b[?1049h\x1b[Hprogram");
        assert_eq!(pane.stop(), "kept\n");
    }

    #[test]
    fn a_cleared_screen_is_written_before_it_goes() {
        for (i, clear) in [
            "\x1b[H\x1b[2J\x1b[3J",
            "\x1b[?2J\x1b[?3J\x1b[H",
            "\x1bc",
            // held by the parser until the update ends
            "\x1b[?2026h\x1b[2J\x1b[3J\x1b[H\x1b[?2026l",
        ]
        .into_iter()
        .enumerate()
        {
            let mut pane = Pane::new(&format!("clear{i}"), 20, 4, 100);
            pane.start();
            pane.feed("one\r\ntwo\r\n");
            pane.feed(&format!("{clear}three\r\nfour\r\n"));
            pane.feed("five\r\n");
            let text = pane.stop();
            let lines: Vec<_> = text.lines().filter(|l| !l.is_empty()).collect();
            assert_eq!(lines, ["one", "two", "three", "four", "five"], "{clear:?}");
        }
    }

    #[test]
    fn the_users_own_clear_does_not_lose_a_wrapped_line() {
        let mut pane = Pane::new("own", 10, 3, 100);
        pane.start();
        pane.feed("a line that wraps over more rows than the screen has");
        let clear = crate::term::CLEAR_SCROLLBACK;
        crate::term::feed_local(&mut pane.p, &mut pane.t, &mut pane.meta, clear);
        pane.feed("\r\nend\r\n");
        let want = "a line that wraps over more rows than the screen has\nend\n";
        assert_eq!(pane.stop(), want);
    }

    #[test]
    fn a_table_of_claude_is_whole_when_its_rows_leave_one_at_a_time() {
        let table = [
            "\u{250c}\u{2500}\u{2500}\u{2500}\u{252c}\u{2500}\u{2500}\u{2500}\u{2510}",
            "\u{2502} a \u{2502} b \u{2502}",
            "\u{2514}\u{2500}\u{2500}\u{2500}\u{2534}\u{2500}\u{2500}\u{2500}\u{2518}",
        ];
        let mut pane = Pane::new("table", 20, 2, 100);
        pane.meta.claude_from_abs = Some(0);
        pane.start();
        for row in table {
            pane.feed(&format!("{row}\r\n"));
        }
        pane.feed("end\r\n");
        assert_eq!(pane.stop(), format!("{}\nend\n", table.join("\n")));
    }

    #[test]
    fn a_line_broken_at_the_top_of_the_screen_stays_one_line() {
        // its first row ends in a space, as wide as the pane
        let mut pane = Pane::new("broken", 8, 4, 100);
        pane.start();
        pane.feed("one two three four five\r\n1\r\n2");
        assert_eq!(pane.t.grid().history_size(), 1);
        for cols in [20, 7, 30] {
            pane.resize(cols, 4);
        }
        pane.feed("\r\nend\r\n");
        assert_eq!(pane.stop(), "one two three four five\n1\n2\nend\n");
    }
}
