//! One pane's output written to a file while it runs (Ctrl+Shift+F6).
//!
//! Off until the user starts it for a pane, because output can hold secrets;
//! the tab carries `● ` for as long as it runs.
//!
//! The file gets lines, not bytes. ConPTY repaints with absolute cursor
//! moves, so its stream with the escapes taken out is not the text on the
//! screen. A line is written when it leaves the screen for the scrollback,
//! where nothing can change it any more, and what is still on the screen is
//! written when logging stops. Full-screen programs have no scrollback and
//! leave nothing in the file.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::{Term, TermMode};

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
    pub fn start<T: EventListener>(
        dir: &Path,
        t: &Term<T>,
        evicted: u64,
    ) -> std::io::Result<PaneLog> {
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
            next: evicted + t.grid().history_size() as u64,
        })
    }

    /// Take the lines that left the screen since the last call. One that
    /// still wraps onto the screen waits for its end, so a new width finds
    /// every line either written or not; a line longer than half of the
    /// scrollback does not wait.
    pub fn collect<T: EventListener>(&mut self, t: &Term<T>, evicted: u64, claude: Option<u64>) {
        // the alternate screen has a grid of its own, with no history
        if t.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let history = t.grid().history_size() as u64;
        let top = evicted + history;
        let from = self.next.max(evicted);
        if top.saturating_sub(from) == 0 {
            return;
        }
        let mut end = top;
        while end > from && copyclean::row_wraps(t, Line((end as i64 - top as i64) as i32 - 1)) {
            end -= 1;
        }
        if top - end > history / 2 {
            end = top;
        }
        self.take_until(t, evicted, claude, end);
    }

    /// Take the rest: the screen down to its last line with text.
    pub fn finish<T: EventListener>(&mut self, t: &Term<T>, evicted: u64, claude: Option<u64>) {
        if t.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let top = evicted + t.grid().history_size() as u64;
        let used = copyclean::rows(t, 0, t.screen_lines() as i32, None)
            .iter()
            .rposition(|row| !row.text.trim().is_empty())
            .map_or(0, |i| i as u64 + 1);
        self.take_until(t, evicted, claude, top + used);
    }

    fn take_until<T: EventListener>(
        &mut self,
        t: &Term<T>,
        evicted: u64,
        claude: Option<u64>,
        end: u64,
    ) {
        if self.next >= end {
            return;
        }
        let mut out = String::new();
        // one read brought lines and then cleared the scrollback
        if self.next < evicted {
            out.push_str(&format!("[... {} ...]\n", evicted - self.next));
            self.next = evicted;
        }
        let top = (evicted + t.grid().history_size() as u64) as i64;
        let line = |abs: u64| (abs as i64 - top) as i32;
        for row in copyclean::rows(t, line(self.next), line(end), claude.map(line)) {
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

    /// How many whole lines on the screen are not written yet, before a new
    /// width reflows them.
    pub fn before_reflow<T: EventListener>(&self, t: &Term<T>, evicted: u64) -> usize {
        let top = (evicted + t.grid().history_size() as u64) as i64;
        let from = (self.next as i64 - top).max(0) as i32;
        copyclean::rows(t, from, t.screen_lines() as i32, None)
            .iter()
            .filter(|row| !row.wrapped)
            .count()
    }

    /// Find the same place after the reflow: that many whole lines up from
    /// the bottom.
    pub fn after_reflow<T: EventListener>(&mut self, t: &Term<T>, evicted: u64, whole: usize) {
        let top = (evicted + t.grid().history_size() as u64) as i64;
        let first = -(t.grid().history_size() as i32);
        let mut line = t.screen_lines() as i32;
        let mut seen = 0;
        while line > first {
            if !copyclean::row_wraps(t, Line(line - 1)) {
                if seen == whole {
                    break;
                }
                seen += 1;
            }
            line -= 1;
        }
        self.next = (top + line as i64).max(0) as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{process_chunk, SessionMeta, TermSize};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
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
            self.meta.log = Some(PaneLog::start(&self.dir, &self.t, self.meta.evicted).unwrap());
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

        fn stop(mut self) -> String {
            let mut log = self.meta.log.take().unwrap();
            log.finish(&self.t, self.meta.evicted, self.meta.claude_from_abs);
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
    fn a_full_screen_program_leaves_nothing_and_lines_cleared_in_one_read_are_counted() {
        let mut pane = Pane::new("alt", 10, 3, 4);
        pane.start();
        pane.feed("a\r\n\x1b[?1049h\x1b[Hsecret\r\n1\r\n2\r\n3\r\n4\r\n\x1b[?1049l");
        pane.feed("b\r\n");
        let burst: String = (0..6).map(|i| format!("{i}\r\n")).collect();
        pane.feed(&format!("{burst}\x1b[3J"));
        let text = pane.stop();
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("[... "), "{text}");
        assert!(text.ends_with("4\n5\n"), "{text}");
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
            let whole = pane
                .meta
                .log
                .as_ref()
                .unwrap()
                .before_reflow(&pane.t, pane.meta.evicted);
            pane.t.resize(TermSize { cols: to, rows: 4 });
            let evicted = pane.meta.evicted;
            pane.meta
                .log
                .as_mut()
                .unwrap()
                .after_reflow(&pane.t, evicted, whole);
            pane.feed("after\r\n");
            want.push_str("after\n");
            assert_eq!(pane.stop(), want, "{from} to {to}");
        }
    }
}
