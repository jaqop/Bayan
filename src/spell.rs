//! English spell check of the line being typed: Claude's input box, and the
//! quoted prose of a shell command (`git commit -m "…"`). Program output is
//! never checked.
//!
//! [`scan`] finds the words in a frame's photograph and is pure. [`Speller`]
//! remembers a verdict per word, so painting is a map lookup: Windows'
//! own spell checker runs on one thread that starts with the first word.
//! [`Fix`] replaces a word the way a person would, with the arrow keys and
//! Backspace, and looks at the screen before it deletes anything.
//!
//! A terminal line is mostly not prose, so a word is checked only when it
//! cannot be a name: letters alone, lowercase (or a capital that opens a
//! sentence), and not one of [`TECH`].

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use alacritty_terminal::term::cell::Flags;

use crate::pane_frame::{FrameCell, PaneFrame};

/// A checkable word on the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub word: String,
    /// First cell, as (viewport row, column).
    pub start: (usize, usize),
    /// The cell after the last one. On a later row when a command wrapped.
    pub end: (usize, usize),
    /// The caret position before the first letter and after the last one, in
    /// Left/Right presses from the start of the text.
    pub from: usize,
    pub to: usize,
}

impl Found {
    pub fn covers(&self, row: usize, col: usize) -> bool {
        (self.start..self.end).contains(&(row, col))
    }
}

#[derive(Debug, Default)]
pub struct Scan {
    pub words: Vec<Found>,
    /// Where the caret is, in the same presses.
    pub caret: Option<usize>,
}

/// One typed character, in logical order.
#[derive(Clone, Copy)]
struct Tok {
    c: char,
    row: usize,
    col: usize,
    w: usize,
    step: usize,
    /// Typed text, not a dim hint or a letter carrying a mark.
    ok: bool,
}

pub fn scan(frame: &PaneFrame) -> Scan {
    if let Some(rows) = frame.claude.then(|| claude_box(frame)).flatten() {
        return scan_claude(frame, rows);
    }
    if frame.claude || frame.alt_screen {
        return Scan::default();
    }
    scan_command(frame).unwrap_or_default()
}

fn row_cells(frame: &PaneFrame, row: usize) -> &[FrameCell] {
    &frame.cells[frame.row_spans[row].clone()]
}

fn tok(cell: &FrameCell, row: usize, step: usize) -> Tok {
    Tok {
        c: cell.c,
        row,
        col: cell.col,
        w: cell.w(),
        step,
        ok: cell.zw.is_empty() && !cell.flags.intersects(Flags::DIM | Flags::HIDDEN),
    }
}

/// The rows of Claude's input box: `❯` and a nonbreaking space, then rows
/// with a margin of two, closed by a rule as wide as the pane. The painter
/// knows the box by the same marks (`record_claude_draft`).
fn claude_box(frame: &PaneFrame) -> Option<std::ops::Range<usize>> {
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
        if !cells.get(..2).is_some_and(|m| m.iter().all(|c| c.c == ' ')) {
            return None;
        }
    }
    None
}

fn scan_claude(frame: &PaneFrame, rows: std::ops::Range<usize>) -> Scan {
    let cursor_row = frame.grid_cursor.line.0 as i64 + frame.display_offset as i64;
    let mut toks = Vec::new();
    let mut caret = None;
    // Claude that hides the terminal's cursor draws its own, an inverse cell
    let mut drawn_caret = None;
    let mut base = 0;
    for row in rows {
        let cells = &row_cells(frame, row)[2..];
        let len = cells
            .iter()
            .rposition(|c| !c.c.is_whitespace())
            .map_or(0, |i| i + 1);
        // the blank in front says "input box": no list marker to look for
        let text: String = std::iter::once(' ')
            .chain(cells[..len].iter().map(|c| c.c))
            .collect();
        let order: Vec<usize> = match crate::bidi::restore_field_map(&text, 2) {
            Some((_, order)) => order.into_iter().filter_map(|i| i.checked_sub(1)).collect(),
            None => (0..len).collect(),
        };
        // Claude parks the cursor at the logical offset, not over the letter
        if cursor_row == row as i64 {
            let offset = frame.grid_cursor.column.0.saturating_sub(2);
            let mut width = 0;
            let before = order
                .iter()
                .take_while(|&&i| {
                    width += cells[i].w();
                    width <= offset
                })
                .count();
            let typed: usize = cells[..len].iter().map(FrameCell::w).sum();
            caret = Some(base + before + offset.saturating_sub(typed));
        }
        if let Some(i) = cells.iter().position(|c| c.flags.contains(Flags::INVERSE)) {
            let rank = order.iter().position(|&o| o == i).unwrap_or(len);
            drawn_caret = Some(base + rank);
        }
        toks.extend(
            order
                .iter()
                .enumerate()
                .map(|(rank, &i)| tok(&cells[i], row, base + rank)),
        );
        // the break, typed or a wrap's blank, is one press
        base += len;
        toks.push(blank(row, base));
        base += 1;
    }
    Scan {
        words: words(&toks),
        caret: caret.or(drawn_caret),
    }
}

fn blank(row: usize, step: usize) -> Tok {
    Tok {
        c: ' ',
        row,
        col: 0,
        w: 0,
        step,
        ok: false,
    }
}

/// The command being typed, up to the cursor: what stands after it can be
/// the shell's own suggestion.
fn scan_command(frame: &PaneFrame) -> Option<Scan> {
    let (first, col) = frame.input_at?;
    let first = usize::try_from(first).ok()?;
    let last = usize::try_from(frame.grid_cursor.line.0 as i64 + frame.display_offset as i64)
        .ok()
        .filter(|&row| row < frame.rows && first <= row)?;
    let mut toks = Vec::new();
    let mut step = 0;
    for row in first..=last {
        let from = if row == first { col } else { 0 };
        let to = if row == last {
            frame.grid_cursor.column.0
        } else {
            frame.columns
        };
        for cell in row_cells(frame, row) {
            if (from..to).contains(&cell.col) {
                toks.push(tok(cell, row, step));
                step += 1 + cell.zw.len();
            }
        }
        if row < last && !frame.wrapped.get(row + 1).copied().unwrap_or(false) {
            toks.push(blank(row, step));
            step += 1;
        }
    }
    let mut found = Vec::new();
    for prose in quoted(&toks) {
        found.extend(words(&toks[prose]));
    }
    Some(Scan {
        words: found,
        caret: Some(step),
    })
}

/// The insides of the quoted arguments that read as prose: a blank in them,
/// and not a program handed to an interpreter.
fn quoted(toks: &[Tok]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let q = toks[i].c;
        let opens =
            matches!(q, '"' | '\'') && (i == 0 || matches!(toks[i - 1].c, ' ' | '=' | '(' | '$'));
        if !opens {
            i += 1;
            continue;
        }
        let end = (i + 1..toks.len())
            .find(|&j| toks[j].c == q)
            .unwrap_or(toks.len());
        let before: String = toks[..i].iter().map(|t| t.c).collect();
        let code = before.split_whitespace().next_back().is_some_and(|flag| {
            let flag = flag.to_ascii_lowercase();
            matches!(flag.as_str(), "-c" | "-e" | "/c" | "/k" | "-command")
        });
        if !code && toks[i + 1..end].iter().any(|t| t.c == ' ') {
            out.push(i + 1..end);
        }
        i = end + 1;
    }
    out
}

fn words(toks: &[Tok]) -> Vec<Found> {
    let mut out = Vec::new();
    let mut in_code = false;
    let mut opens = true;
    let splits = |t: &Tok| t.c.is_whitespace() || crate::render::is_rtl(t.c);
    let mut i = 0;
    while i < toks.len() {
        if splits(&toks[i]) {
            // an English word inside an Arabic sentence opens nothing
            opens &= toks[i].c.is_whitespace();
            i += 1;
            continue;
        }
        let end = (i..toks.len())
            .find(|&j| splits(&toks[j]))
            .unwrap_or(toks.len());
        let token = &toks[i..end];
        i = end;
        let ticks = token.iter().filter(|t| t.c == '`').count();
        let code = in_code || ticks > 0;
        in_code ^= ticks % 2 == 1;
        let at_start = std::mem::take(&mut opens);
        opens = token
            .iter()
            .rev()
            .find(|t| !is_closing(t.c))
            .is_some_and(|t| matches!(t.c, '.' | '!' | '?'));
        if !code {
            check_token(token, at_start, &mut out);
        }
    }
    out
}

fn is_closing(c: char) -> bool {
    matches!(c, '"' | '\'' | ')' | ']' | '»' | '”' | '’')
}

fn is_edge(c: char) -> bool {
    is_closing(c)
        || matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | '(' | '[' | '«' | '“' | '‘' | '…' | '*' | '—' | '–'
        )
}

/// A token is words joined by `-`, or it is not prose and none is checked.
fn check_token(token: &[Tok], at_start: bool, out: &mut Vec<Found>) {
    let Some(a) = token.iter().position(|t| !is_edge(t.c)) else {
        return;
    };
    let b = token.iter().rposition(|t| !is_edge(t.c)).unwrap_or(a) + 1;
    let parts: Vec<&[Tok]> = token[a..b].split(|t| t.c == '-').collect();
    let letter = |t: &Tok| t.ok && t.c.is_ascii_alphabetic();
    let word = |p: &&[Tok]| {
        p.first().is_some_and(letter)
            && p.last().is_some_and(letter)
            && p.iter()
                .all(|t| letter(t) || (t.ok && matches!(t.c, '\'' | '’')))
    };
    if !parts.iter().all(word) {
        return;
    }
    for (n, part) in parts.iter().enumerate() {
        let text: String = part
            .iter()
            .map(|t| if t.c == '’' { '\'' } else { t.c })
            .collect();
        let capital = text.starts_with(|c: char| c.is_ascii_uppercase());
        let plain = text[1..].bytes().all(|b| !b.is_ascii_uppercase());
        if !(3..=40).contains(&text.len())
            || !plain
            || (capital && !(at_start && n == 0))
            || is_tech(&text)
        {
            continue;
        }
        let (first, last) = (part[0], part[part.len() - 1]);
        out.push(Found {
            word: text,
            start: (first.row, first.col),
            end: (last.row, last.col + last.w),
            from: first.step,
            to: last.step + 1,
        });
    }
}

/// Everyday words of this trade that a general dictionary calls mistakes.
const TECH: &str = "\
    admin allowlist analytics ansi api apis app apps arg args async auth autocomplete \
    autosave backend backends backtrace bash bidi bitmask blog bool boolean booleans bugfix \
    cargo changelog chatbot checkbox checkboxes checksum chmod chrome classname claude cli \
    clippy cmd codebase codebases codec commit config configs const cron css csv curl daemon \
    dataset datasets datetime dedup deduplicate deps deserialize dev devs diff diffs dir \
    dirs dll dlls docker docs dotfiles dropdown emoji emojis endpoint endpoints enum enums \
    env eslint exe favicon filename filenames filesystem formatter frontend frontends func \
    git github gitignore gpu gradle grep gui hardcode hardcoded hash hashmap hostname hotfix \
    hotkey hotkeys html http https impl init inline int ints ios iterator java javascript \
    json jwt keybinding keybindings keymap kubernetes lifecycle linter linters linux \
    localhost login logout lookup lua macos makefile markdown metadata microservice \
    microservices middleware mkdir monorepo mutex mypy mysql namespace namespaces nginx node \
    npm npx null nullable oauth onboarding opcode param params parser parsers perf pip \
    plaintext plugin plugins png pnpm popup popups postgres powershell pre prefetch preload \
    prepend proc prod psql pwsh pytest python readme readonly realtime recurse redis \
    refactor refactored refactoring refactors regex regexes renderer repo repos roadmap \
    rollout rustc rustfmt sandboxed schema schemas scrollback scrollbar scrollbars serde \
    serialize serializer sidebar smtp sql sqlite src ssh sso startup stderr stdin stdout str \
    struct structs stylesheet submodule submodules subprocess sudo svg symlink symlinks \
    syntax tauri timestamp timestamps tmp todo todos tokenize tokenizer toml toolbar \
    toolchain tooltip tooltips traceback tuple tuples txt typescript ubuntu uid unicode unix \
    unmount untracked uri url urls username usernames utf util utils uuid validator venv \
    viewport vim vite vue webhook webhooks webpack webview whitelist whitespace widget \
    widgets winget workflow workflows wsl xml yaml yml zsh";

fn is_tech(word: &str) -> bool {
    let word = word.to_ascii_lowercase();
    let word = word.strip_suffix("'s").unwrap_or(&word);
    static WORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| TECH.split_whitespace().collect());
    WORDS.contains(word)
}

/// What the spell checker's thread is asked.
#[derive(Debug, PartialEq, Eq)]
pub enum Job {
    Check(String),
    /// Add to the user's Windows dictionary.
    Learn(String),
}

/// `None` is a correct word; otherwise the suggestions, which may be none.
pub type Verdict = Option<Vec<String>>;

/// Words asked about at once, and remembered. A paste into Claude's box is
/// folded by Claude, so neither is reached by typing.
const REMEMBER: usize = 20_000;

/// The verdicts so far.
#[derive(Default)]
pub struct Speller {
    /// `None` while the question is out.
    seen: HashMap<String, Option<Verdict>>,
    jobs: Option<std::sync::mpsc::Sender<Job>>,
}

impl Speller {
    /// The misspelled words of `frame`, for the painter and the menu. A new
    /// word goes to the thread and is marked once [`Self::answered`] has its
    /// verdict. The word at the caret is still being typed.
    pub fn marks(
        &mut self,
        frame: &PaneFrame,
        start: impl FnOnce() -> std::sync::mpsc::Sender<Job>,
    ) -> Vec<Found> {
        let Scan { mut words, caret } = scan(frame);
        words.retain(|w| !caret.is_some_and(|c| (w.from..=w.to).contains(&c)));
        if words.is_empty() {
            return words;
        }
        let jobs = self.jobs.get_or_insert_with(start);
        if self.seen.len() > REMEMBER {
            self.seen.clear();
        }
        words.retain(|w| match self.seen.get(&w.word) {
            Some(verdict) => matches!(verdict, Some(Some(_))),
            None => {
                self.seen.insert(w.word.clone(), None);
                let _ = jobs.send(Job::Check(w.word.clone()));
                false
            }
        });
        words
    }

    /// The thread's answer. True when a word on the screen may need its mark.
    pub fn answered(&mut self, word: String, verdict: Verdict) -> bool {
        let wrong = verdict.is_some();
        self.seen.insert(word, Some(verdict));
        wrong
    }

    pub fn suggestions(&self, word: &str) -> &[String] {
        match self.seen.get(word) {
            Some(Some(Some(list))) => list,
            _ => &[],
        }
    }

    /// The user says the word is right.
    pub fn learn(&mut self, word: String) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Job::Learn(word.clone()));
        }
        self.seen.insert(word, Some(None));
    }
}

/// How many suggestions the menu offers.
const SUGGESTIONS: usize = 4;

/// Start the thread. `answer` returns false once the window is gone.
pub fn start(
    answer: impl Fn(String, Verdict) -> bool + Send + 'static,
) -> std::sync::mpsc::Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("bayan-spell".into())
        .spawn(move || {
            let dictionary = os::Dictionary::open();
            for job in rx {
                match job {
                    Job::Check(word) => {
                        // no English in this Windows: nothing is a mistake
                        let verdict = dictionary.as_ref().and_then(|d| d.check(&word));
                        if !answer(word, verdict) {
                            return;
                        }
                    }
                    Job::Learn(word) => {
                        if let Some(d) = &dictionary {
                            d.learn(&word);
                        }
                    }
                }
            }
        });
    tx
}

/// A suggestion is typed into the program, so it is letters and what joins
/// them, whatever the dictionary holds.
#[cfg_attr(not(windows), allow(dead_code))]
fn typeable(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphabetic() || matches!(c, '\'' | '-' | ' '))
}

#[cfg(windows)]
mod os {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Globalization::{ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };

    /// Windows' own spell checker for English. It works on this PC only.
    pub struct Dictionary {
        /// American first: it suggests, and it learns.
        english: Vec<ISpellChecker>,
    }

    impl Dictionary {
        /// `None` when Windows has no English spell checker installed.
        pub fn open() -> Option<Self> {
            // SAFETY: called once, on the spell thread, which keeps every
            // interface made here and never hands one to another thread. The
            // apartment lasts as long as the thread.
            let factory: ISpellCheckerFactory = unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
                CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?
            };
            let english: Vec<_> = ["en-US", "en-GB"]
                .into_iter()
                .filter_map(|tag| {
                    let tag = HSTRING::from(tag);
                    // SAFETY: `factory` is live and the tag is a terminated
                    // string that outlives both calls.
                    unsafe {
                        factory.IsSupported(&tag).ok()?.as_bool().then_some(())?;
                        factory.CreateSpellChecker(&tag).ok()
                    }
                })
                .collect();
            (!english.is_empty()).then_some(Self { english })
        }

        /// A word is wrong when every English there is says so: `colour`
        /// and `color` are both right.
        pub fn check(&self, word: &str) -> super::Verdict {
            let text = HSTRING::from(word);
            let wrong = self.english.iter().all(|checker| {
                let mut error = None;
                // SAFETY: the interfaces are live, the text is terminated,
                // and `error` is a slot the call may fill.
                unsafe {
                    if let Ok(errors) = checker.Check(&text) {
                        let _ = errors.Next(&mut error);
                    }
                }
                error.is_some()
            });
            wrong.then(|| self.suggest(&text))
        }

        fn suggest(&self, word: &HSTRING) -> Vec<String> {
            let mut out = Vec::new();
            // SAFETY: as in `check`.
            let Ok(list) = (unsafe { self.english[0].Suggest(word) }) else {
                return out;
            };
            while out.len() < super::SUGGESTIONS {
                let mut item = [PWSTR::null()];
                let mut got = 0;
                // SAFETY: one slot is offered, and `got` says if it was
                // filled. A filled one is a terminated string from the COM
                // allocator that is ours to free, after it is copied.
                let text = unsafe {
                    let _ = list.Next(&mut item, Some(&mut got));
                    if got == 0 || item[0].is_null() {
                        break;
                    }
                    let text = item[0].to_string();
                    CoTaskMemFree(Some(item[0].0 as *const _));
                    text
                };
                out.extend(text.ok().filter(|t| super::typeable(t)));
            }
            out
        }

        pub fn learn(&self, word: &str) {
            // SAFETY: as in `check`.
            let _ = unsafe { self.english[0].Add(&HSTRING::from(word)) };
        }
    }
}

#[cfg(not(windows))]
mod os {
    pub struct Dictionary;

    impl Dictionary {
        pub fn open() -> Option<Self> {
            None
        }

        pub fn check(&self, _: &str) -> super::Verdict {
            None
        }

        pub fn learn(&self, _: &str) {}
    }
}

/// How long the program's output has to be still before the caret is read.
const SETTLE: Duration = Duration::from_millis(90);
/// The longest wait for that: a busy Claude never stops drawing.
const PATIENCE: Duration = Duration::from_millis(700);
/// Between the deletes, the new word and the way back, so that a program
/// reads each as keys and not as one paste.
const BEAT: Duration = Duration::from_millis(40);
/// How often the caret is sent again to a word it did not reach.
const TRIES: u8 = 3;

/// Replacing one word: walk the caret to its end, see on the screen that it
/// arrived, delete, type, walk back.
pub struct Fix {
    pub pane: u64,
    target: Found,
    with: String,
    phase: Phase,
    /// Presses to the right so far; the way back is its opposite.
    walked: isize,
    due: Instant,
    /// The latest `due` that more output can lead to.
    limit: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// Walks sent so far.
    Walk(u8),
    Type,
    Back,
}

impl Fix {
    pub fn new(pane: u64, target: Found, with: String, now: Instant) -> Self {
        Self {
            pane,
            target,
            with,
            phase: Phase::Walk(0),
            walked: 0,
            due: now,
            limit: now,
        }
    }

    pub fn due(&self) -> Instant {
        self.due
    }

    /// The pane printed something: the caret may still be moving.
    pub fn output(&mut self, now: Instant) {
        if matches!(self.phase, Phase::Walk(_)) {
            self.due = (now + SETTLE).max(self.due).min(self.limit);
        }
    }

    /// The next keys, and whether that was the last step. `scan` is the
    /// screen as it is now.
    pub fn step(&mut self, scan: &Scan, now: Instant) -> (Vec<u8>, bool) {
        match self.phase {
            Phase::Walk(tries) => {
                // By its place in the text, not its cell: Claude draws an
                // Arabic row again from its left edge once the caret leaves
                // the end, and every letter in it moves.
                let there = scan
                    .words
                    .iter()
                    .find(|w| w.from == self.target.from && w.word == self.target.word);
                let (Some(word), Some(caret)) = (there, scan.caret) else {
                    return (self.way_back(), true);
                };
                let away = word.to as isize - caret as isize;
                if away == 0 {
                    self.phase = Phase::Type;
                    self.due = now + BEAT;
                    return (vec![0x7f; word.to - word.from], false);
                }
                if tries == TRIES {
                    return (self.way_back(), true);
                }
                self.phase = Phase::Walk(tries + 1);
                self.walked += away;
                self.due = now + 2 * SETTLE;
                self.limit = now + PATIENCE;
                (walk(away), false)
            }
            Phase::Type => {
                self.phase = Phase::Back;
                self.due = now + BEAT;
                (self.with.clone().into_bytes(), self.walked == 0)
            }
            Phase::Back => (self.way_back(), true),
        }
    }

    fn way_back(&self) -> Vec<u8> {
        walk(-self.walked)
    }

    /// A key was pressed meanwhile. What is left goes out ahead of it, so it
    /// lands where the caret was; a word not reached yet stays as it is.
    pub fn hurry(self) -> Vec<u8> {
        let mut out = Vec::new();
        if self.phase == Phase::Type {
            out.extend(self.with.bytes());
        }
        out.extend(self.way_back());
        out
    }
}

fn walk(presses: isize) -> Vec<u8> {
    let n = presses.unsigned_abs();
    if presses < 0 {
        crate::term::prompt_arrow_keys(n, 0)
    } else {
        crate::term::prompt_arrow_keys(0, n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    const COLS: usize = 60;

    fn frame(bytes: &str) -> PaneFrame {
        let size = crate::term::TermSize {
            cols: COLS,
            rows: 8,
        };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, bytes.as_bytes());
        let mut f = PaneFrame::new();
        f.capture_grid(&term);
        f
    }

    /// Claude's box holding `rows`, with the cursor at (row, column) in it.
    fn claude(rows: &[&str], cursor: (usize, usize)) -> PaneFrame {
        let rule = "─".repeat(COLS);
        let body = rows.join("\r\n  ");
        let mut f = frame(&format!(
            "{rule}\r\n❯\u{a0}{body}\r\n{rule}\r\n  ? for shortcuts\x1b[{};{}H",
            cursor.0 + 2,
            cursor.1 + 1
        ));
        f.claude = true;
        f
    }

    /// A shell line typed after `C:\>`.
    fn command(typed: &str) -> PaneFrame {
        let mut f = frame(&format!("C:\\>{typed}"));
        f.input_at = Some((0, 4));
        f
    }

    fn found(f: &PaneFrame) -> Vec<String> {
        scan(f).words.into_iter().map(|w| w.word).collect()
    }

    #[test]
    fn claudes_box_is_read_and_nothing_around_it() {
        let f = claude(&["fix teh parser wich", "breaks on"], (0, 2));
        assert_eq!(found(&f), ["fix", "teh", "wich", "breaks"]);
        let mut shell = claude(&["fix teh bug"], (0, 2));
        shell.claude = false;
        assert!(found(&shell).is_empty(), "not Claude, no prompt mark");
        let mut answer = frame("● I will recieve teh file\r\n");
        answer.claude = true;
        assert!(
            found(&answer).is_empty(),
            "Claude's own text is not checked"
        );
    }

    #[test]
    fn names_code_and_paths_are_not_words() {
        let f = claude(
            &["/model src/main.rs fooBar SQL utf8 --flg @fil Jagy `teh x` a_b"],
            (0, 2),
        );
        assert!(found(&f).is_empty(), "{:?}", found(&f));
        let f = claude(&["Helo there. Thier config's well-knwon, dont."], (0, 2));
        assert_eq!(
            found(&f),
            ["Helo", "there", "Thier", "well", "knwon", "dont"]
        );
    }

    #[test]
    fn words_of_the_trade_are_not_mistakes() {
        assert!(is_tech("Repo's") && is_tech("async") && !is_tech("teh"));
    }

    /// Claude sends the row in visual order. The words keep their grid cells,
    /// and the caret counts from the right, where the sentence starts.
    #[test]
    fn an_english_word_in_an_arabic_sentence() {
        // logical: "صلح teh ملف"
        let f = claude(&["فلم teh حلص"], (0, 2 + 11));
        let s = scan(&f);
        assert_eq!(s.words.len(), 1);
        let w = &s.words[0];
        assert_eq!((w.word.as_str(), w.start, w.end), ("teh", (1, 6), (1, 9)));
        assert_eq!((w.from, w.to), (4, 7));
        assert_eq!(s.caret, Some(11));
        assert!(w.covers(1, 8) && !w.covers(1, 9));
    }

    #[test]
    fn a_caret_claude_draws_itself_is_found() {
        let mut f = claude(&["fix teh \x1b[7mb\x1b[0mug"], (0, 2));
        f.grid_cursor.line.0 = 7;
        assert_eq!(scan(&f).caret, Some(8));
    }

    #[test]
    fn a_command_is_checked_inside_its_quotes_only() {
        assert_eq!(
            found(&command("git comit -m \"fix teh bug\" --amnd")),
            ["fix", "teh", "bug"]
        );
        assert_eq!(
            found(&command("git commit -m \"still typng it")),
            ["still", "typng"]
        );
        assert!(found(&command("python -c \"imprt os\"")).is_empty());
        assert!(found(&command("cd \"C:\\Program Files\"")).is_empty());
        assert!(found(&command("echo don't do thsi")).is_empty());
        assert!(found(&command("findstr \"teh\" x")).is_empty());
    }

    #[test]
    fn a_command_that_wraps_keeps_its_word_whole() {
        let typed = format!("git commit -m \"{} recieve it\"", "a".repeat(37));
        let s = scan(&command(&typed));
        let w = s.words.iter().find(|w| w.word == "recieve").unwrap();
        assert_eq!(w.start.0, 0);
        assert_eq!(w.end.0, 1);
        assert_eq!(w.to - w.from, 7);
        assert_eq!(s.caret, Some(typed.len()));
    }

    #[test]
    fn a_word_is_asked_once_and_marked_when_the_answer_comes() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut speller = Speller::default();
        let f = claude(&["fix teh bug"], (0, 2 + 11));
        // `bug` is at the caret: still being typed
        assert!(speller.marks(&f, || tx).is_empty());
        let asked: Vec<Job> = rx.try_iter().collect();
        assert_eq!(asked, [Job::Check("fix".into()), Job::Check("teh".into())]);
        assert!(!speller.answered("fix".into(), None));
        assert!(speller.answered("teh".into(), Some(vec!["the".into()])));
        let marks = speller.marks(&f, || unreachable!());
        assert_eq!(marks.len(), 1);
        assert_eq!(speller.suggestions(&marks[0].word), ["the"]);
        assert!(rx.try_iter().next().is_none(), "nothing is asked twice");
        speller.learn("teh".into());
        assert!(speller.marks(&f, || unreachable!()).is_empty());
    }

    fn at(caret: usize) -> Scan {
        scan(&claude(&["fix teh bug"], (0, 2 + caret)))
    }

    fn fix(now: Instant) -> Fix {
        Fix::new(1, at(11).words[1].clone(), "the".into(), now)
    }

    #[test]
    fn a_fix_walks_deletes_types_and_walks_back() {
        let now = Instant::now();
        let mut f = fix(now);
        assert_eq!(f.step(&at(11), now), (b"\x1b[D".repeat(4), false));
        assert!(f.due() > now);
        assert_eq!(f.step(&at(7), now), (b"\x7f\x7f\x7f".to_vec(), false));
        assert_eq!(f.step(&at(4), now), (b"the".to_vec(), false));
        assert_eq!(f.step(&at(7), now), (b"\x1b[C".repeat(4), true));
    }

    #[test]
    fn a_fix_deletes_nothing_until_the_caret_is_at_the_word() {
        let now = Instant::now();
        let mut f = fix(now);
        f.step(&at(11), now);
        // it stopped one short: only the difference is sent
        assert_eq!(f.step(&at(8), now), (b"\x1b[D".to_vec(), false));
        assert_eq!(f.step(&at(8), now), (b"\x1b[D".to_vec(), false));
        // never arrives: back where it was, the word untouched
        assert_eq!(f.step(&at(8), now), (b"\x1b[C".repeat(6), true));

        let mut f = fix(now);
        f.step(&at(11), now);
        let other = scan(&claude(&["fix the bug"], (0, 2 + 7)));
        assert_eq!(f.step(&other, now), (b"\x1b[C".repeat(4), true));
    }

    /// The rows as Claude Code drew them on Windows: the caret at the end takes
    /// a cell and the typed blank another, both at the left, and both go when
    /// the caret walks into the sentence.
    #[test]
    fn a_fix_finds_its_word_after_an_arabic_row_moves() {
        let now = Instant::now();
        // logical: "أريد أن recieve الملف الآن "
        let row = "نآلا فلملا recieve نأ ديرأ";
        let before = scan(&claude(&[&format!("  {row}")], (0, 29)));
        let after = scan(&claude(&[row], (0, 17)));
        let (was, is) = (&before.words[0], &after.words[0]);
        assert_eq!((was.start, is.start), ((1, 15), (1, 13)));
        assert_eq!((was.from, was.to, before.caret), (8, 15, Some(27)));

        let mut f = Fix::new(1, was.clone(), "receive".into(), now);
        assert_eq!(f.step(&before, now), (b"\x1b[D".repeat(12), false));
        assert_eq!(f.step(&after, now), (vec![0x7f; 7], false));
        assert_eq!(f.step(&after, now), (b"receive".to_vec(), false));
        assert_eq!(f.step(&after, now), (b"\x1b[C".repeat(12), true));
    }

    /// The same mistake twice: the one that was clicked is the one replaced.
    #[test]
    fn a_fix_takes_the_clicked_one_of_two() {
        let now = Instant::now();
        let s = scan(&claude(&["teh cat and teh dog"], (0, 2 + 19)));
        let second = s.words.iter().rfind(|w| w.word == "teh").unwrap();
        let mut f = Fix::new(1, second.clone(), "the".into(), now);
        assert_eq!(f.step(&s, now), (b"\x1b[D".repeat(4), false));
    }

    #[test]
    fn a_key_pressed_meanwhile_lands_after_the_fix() {
        let now = Instant::now();
        let mut f = fix(now);
        f.step(&at(11), now);
        f.step(&at(7), now);
        assert_eq!(f.hurry(), b"the\x1b[C\x1b[C\x1b[C\x1b[C");
        let mut f = fix(now);
        f.step(&at(11), now);
        assert_eq!(f.hurry(), b"\x1b[C".repeat(4));
    }

    #[test]
    fn output_puts_the_look_off_but_not_forever() {
        let now = Instant::now();
        let mut f = fix(now);
        f.step(&at(11), now);
        f.output(now + Duration::from_millis(150));
        assert_eq!(f.due(), now + Duration::from_millis(150) + SETTLE);
        f.output(now + Duration::from_secs(5));
        assert_eq!(f.due(), now + PATIENCE);
    }

    #[test]
    fn suggestions_are_letters() {
        assert!(typeable("don't") && typeable("a lot") && typeable("well-known"));
        assert!(!typeable("") && !typeable("rm\r") && !typeable("a;b"));
    }

    /// Windows' own answer. A Windows without English has none to give.
    #[cfg(windows)]
    #[test]
    fn windows_knows_english() {
        let Some(d) = os::Dictionary::open() else {
            println!("no English spell checker in this Windows");
            return;
        };
        assert_eq!(d.check("receive"), None);
        assert_eq!(d.check("don't"), None);
        let offered = d.check("recieve").expect("recieve is wrong");
        assert!(offered.contains(&"receive".to_string()), "{offered:?}");
    }
}
