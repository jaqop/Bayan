//! What changed in a pane's repository, line by line: the view that opens
//! from the side panel's list of changes, for reading what Claude or anyone
//! else wrote before it is committed.
//!
//! Pure but for [`read`], which runs on a thread of its own. Git is run as
//! the side panel runs it: in a folder the user trusted, from an absolute
//! path, with the programs a repository can name for its diffs turned off.
//! Files Git does not know yet are read here, never through a link.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::render::Rect;
use crate::side::{self, SideConfig};

const GIT_LIMIT: Duration = Duration::from_secs(15);
/// More output than this is not shown at all.
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 400;
const MAX_LINES: usize = 3000;
/// A new file longer than this is a note, not a page.
const MAX_NEW: u64 = 1024 * 1024;
/// A line is cut here: one line of a minified file is a page by itself.
const MAX_LINE: usize = 2000;
/// The pane has to be quiet this long before the changes are read again.
const QUIET: Duration = Duration::from_millis(700);
const GAP: Duration = Duration::from_secs(2);
/// How often to look when the pane says nothing.
const LOOK: Duration = Duration::from_secs(4);
/// The tree with nothing in it: what a repository before its first commit is
/// compared with.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Same,
    Added,
    Removed,
    /// Lines were left out here; the text is the place Git names.
    Skip,
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub mark: Mark,
    /// Its number in the file as it is now. A removed line has none.
    pub number: Option<u32>,
    pub text: String,
    /// The bytes that are not in the line it took the place of.
    pub hot: (usize, usize),
}

impl Line {
    fn new(mark: Mark, number: Option<u32>, text: &str) -> Self {
        Self {
            mark,
            number,
            text: shown(text),
            hot: (0, 0),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct File {
    /// As Git writes it, with `/`.
    pub name: String,
    /// The name it had.
    pub was: Option<String>,
    pub path: PathBuf,
    /// Git's letter, as in the side panel.
    pub letter: char,
    pub added: u32,
    pub removed: u32,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Files {
        branch: String,
        files: Vec<File>,
    },
    /// Git may not run in this repository until the user says so.
    Trust(PathBuf),
    Note(String),
}

/// Tabs as spaces, and nothing that moves or hides what is beside it.
fn shown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut column = 0;
    for c in text.chars().take(MAX_LINE) {
        match c {
            '\t' => {
                let to = 4 - column % 4;
                out.extend(std::iter::repeat_n(' ', to));
                column += to;
                continue;
            }
            c if c.is_control() || crate::link::is_forbidden_in_path(c) => out.push('\u{fffd}'),
            c => out.push(c),
        }
        column += 1;
    }
    if text.chars().nth(MAX_LINE).is_some() {
        out.push('…');
    }
    out
}

/// Git puts a name with a quote, a control character or a backslash in it
/// between quotes, in C's escapes.
fn unquote(name: &str) -> String {
    let Some(inner) = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) else {
        return name.to_string();
    };
    let mut out = Vec::new();
    let mut bytes = inner.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match bytes.next() {
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(d @ b'0'..=b'7') => {
                let mut value = u32::from(d - b'0');
                while let Some(d @ b'0'..=b'7') = bytes.peek().copied() {
                    value = value * 8 + u32::from(d - b'0');
                    bytes.next();
                }
                out.push(value as u8);
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `-12,3` or `+12` of a hunk's heading: where it starts and how long it is.
fn span(part: &str) -> Option<(u32, u32)> {
    let part = part.get(1..)?;
    match part.split_once(',') {
        Some((at, count)) => Some((at.parse().ok()?, count.parse().ok()?)),
        None => Some((part.parse().ok()?, 1)),
    }
}

fn more(count: usize) -> Line {
    let text = crate::lang::trf(
        "{n} أخرى لم تُعرض",
        "{n} more not shown",
        &[("n", &count.to_string())],
    );
    Line::new(Mark::Note, None, &text)
}

fn binary() -> Line {
    Line::new(Mark::Note, None, crate::tr("ملف ثنائي", "Binary file"))
}

/// `git diff` with `a/` and `b/` before the names.
fn parse(top: &Path, text: &str) -> Vec<File> {
    let mut files: Vec<File> = Vec::new();
    // what the open hunk still has of the old file and of the new one
    let (mut old_left, mut new_left, mut number) = (0u32, 0u32, 0u32);
    let mut over = 0;
    let finish = |files: &mut Vec<File>, over: &mut usize| {
        if let Some(file) = files.last_mut() {
            if *over > 0 {
                file.lines.push(more(std::mem::take(over)));
            }
            warm(&mut file.lines);
            file.path = top.join(file.name.replace('/', std::path::MAIN_SEPARATOR_STR));
        }
    };
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if old_left + new_left > 0 {
            let Some(file) = files.last_mut() else {
                break;
            };
            let (mark, rest) = match raw.as_bytes().first() {
                Some(b'+') => (Mark::Added, &raw[1..]),
                Some(b'-') => (Mark::Removed, &raw[1..]),
                Some(b'\\') => continue,
                // some tools drop the blank of an empty line
                _ => (Mark::Same, raw.get(1..).unwrap_or("")),
            };
            let line = match mark {
                Mark::Removed => {
                    old_left = old_left.saturating_sub(1);
                    file.removed += 1;
                    None
                }
                _ => {
                    new_left = new_left.saturating_sub(1);
                    if mark == Mark::Added {
                        file.added += 1;
                    } else {
                        old_left = old_left.saturating_sub(1);
                    }
                    number += 1;
                    Some(number - 1)
                }
            };
            if file.lines.len() < MAX_LINES {
                file.lines.push(Line::new(mark, line, rest));
            } else {
                over += 1;
            }
            continue;
        }
        if let Some(names) = raw.strip_prefix("diff --git ") {
            finish(&mut files, &mut over);
            // `a/x b/x`: both halves are the same name unless it was renamed,
            // and then a line of its own says the new one
            let half = names.get(names.len() / 2 + 1..).unwrap_or(names);
            let name = unquote(half);
            files.push(File {
                name: name.strip_prefix("b/").unwrap_or(&name).to_string(),
                letter: 'M',
                ..File::default()
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if let Some(heading) = raw.strip_prefix("@@ ") {
            let mut parts = heading.splitn(4, ' ');
            let old = parts.next().and_then(span);
            let new = parts.next().and_then(span);
            let (Some(old), Some(new)) = (old, new) else {
                continue;
            };
            (old_left, new_left, number) = (old.1, new.1, new.0);
            let place = parts.nth(1).unwrap_or("");
            // the first lines of a file follow nothing that was left out
            if !file.lines.is_empty() || new.0 > 1 {
                file.lines.push(Line::new(Mark::Skip, None, place));
            }
        } else if raw.starts_with("new file") {
            file.letter = 'A';
        } else if raw.starts_with("deleted file") {
            file.letter = 'D';
        } else if let Some(name) = raw.strip_prefix("rename from ") {
            file.was = Some(unquote(name));
        } else if let Some(name) = raw.strip_prefix("rename to ") {
            (file.name, file.letter) = (unquote(name), 'R');
        } else if raw.starts_with("Binary files ") || raw == "GIT binary patch" {
            file.lines.push(binary());
        } else if let Some(name) = raw.strip_prefix("+++ ") {
            let name = unquote(name.trim_end_matches('\t'));
            if let Some(name) = name.strip_prefix("b/") {
                file.name = name.to_string();
            }
        }
    }
    finish(&mut files, &mut over);
    files
}

/// A line that came is taken for the one that went from its place, and the
/// middle that differs is marked when the rest is alike. Plain ASCII only: its columns can
/// be counted without shaping the line.
fn warm(lines: &mut [Line]) {
    let mut i = 0;
    while i < lines.len() {
        let run = |from: usize, mark| {
            let rest = lines[from..].iter();
            rest.take_while(|l| l.mark == mark).count()
        };
        let gone = run(i, Mark::Removed);
        let came = run(i + gone, Mark::Added);
        for k in 0..gone.min(came) {
            let (a, b) = (&lines[i + k].text, &lines[i + gone + k].text);
            if let Some((old, new)) = differs(a, b) {
                lines[i + k].hot = old;
                lines[i + gone + k].hot = new;
            }
        }
        i += (gone + came).max(1);
    }
}

type Span = (usize, usize);

/// The middles of two lines that start and end alike. `None` when too little
/// of them is the same for that to say anything.
fn differs(a: &str, b: &str) -> Option<(Span, Span)> {
    if !a.is_ascii() || !b.is_ascii() || a == b {
        return None;
    }
    let (x, y) = (a.as_bytes(), b.as_bytes());
    let short = x.len().min(y.len());
    let head = x.iter().zip(y).take_while(|(p, q)| p == q).count();
    let tail = x.iter().rev().zip(y.iter().rev());
    let tail = tail.take(short - head).take_while(|(p, q)| p == q).count();
    let blank = a.len() - a.trim_start().len();
    if (head.saturating_sub(blank) + tail) * 3 < a.trim().len().max(b.trim().len()) {
        return None;
    }
    Some(((head, x.len() - tail), (head, y.len() - tail)))
}

/// A file Git does not know yet: every line of it is new.
fn new_file(top: &Path, name: &str) -> File {
    let path = top.join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
    let mut file = File {
        name: name.to_string(),
        letter: 'U',
        ..File::default()
    };
    let plain = path.symlink_metadata().is_ok_and(|m| m.is_file()) && local(&path);
    let long = path.metadata().is_ok_and(|m| m.len() > MAX_NEW);
    let bytes = if plain && !long {
        std::fs::read(&path).ok()
    } else {
        None
    };
    file.path = path;
    match bytes {
        _ if long => file.lines.push(Line::new(Mark::Note, None, too_large())),
        None => {}
        // Git's own test: a zero in the first 8000 bytes
        Some(bytes) if bytes.iter().take(8000).any(|b| *b == 0) => file.lines.push(binary()),
        Some(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let count = text.lines().count();
            file.added = count as u32;
            for (i, line) in text.lines().take(MAX_LINES).enumerate() {
                let line = Line::new(Mark::Added, Some(i as u32 + 1), line);
                file.lines.push(line);
            }
            if count > MAX_LINES {
                file.lines.push(more(count - MAX_LINES));
            }
        }
    }
    file
}

#[cfg(windows)]
fn local(path: &Path) -> bool {
    use crate::localpath::{walk_live, Walk};
    path.to_str().is_some_and(|p| walk_live(p) == Walk::Local)
}

#[cfg(not(windows))]
fn local(_path: &Path) -> bool {
    true
}

fn too_large() -> &'static str {
    crate::tr("أكبر من أن يُعرض", "Too large to show")
}

/// Everything that is not committed in the repository of the first of `roots`
/// that is a local folder.
fn read(roots: &[String], panel: &SideConfig) -> Found {
    let root = roots.iter().find(|p| crate::term::usable_spawn_dir(p));
    let none = || crate::tr("ليس مستودع Git", "Not a Git repository").to_string();
    let Some(root) = root else {
        return Found::Note(none());
    };
    let (git, top) = match side::open_repository(Path::new(root), panel) {
        Ok(found) => found,
        Err(side::Closed::Trust(top)) => return Found::Trust(top),
        Err(side::Closed::Note(why)) => return Found::Note(why),
    };
    let run = |args: &[&str]| {
        let mut cmd = std::process::Command::new(&git);
        cmd.current_dir(&top)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false"])
            .args(args);
        crate::process::run_with_room(cmd, GIT_LIMIT, MAX_BYTES)
    };
    let said = |args: &[&str]| {
        let out = run(args).filter(|out| out.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    };
    let branch = said(&["symbolic-ref", "--short", "-q", "HEAD"]);
    let commit = said(&["rev-parse", "--verify", "-q", "--short", "HEAD"]);
    let base = match commit {
        Some(_) => "HEAD",
        None => EMPTY_TREE,
    };
    let diff = run(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-relative",
        "--find-renames",
        "--ignore-submodules=dirty",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--unified=3",
        base,
        "--",
    ]);
    let Some(diff) = diff else {
        return Found::Note(too_large().into());
    };
    if !diff.status.success() {
        let why = String::from_utf8_lossy(&diff.stderr);
        let failed = crate::tr("تعذرت قراءة التغييرات", "Could not read the changes");
        return Found::Note(why.lines().next().map_or(failed, str::trim).to_string());
    }
    let mut files = parse(&top, &String::from_utf8_lossy(&diff.stdout));
    let new = run(&["ls-files", "--others", "--exclude-standard", "-z"]);
    let new = new.map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
    let new = new.unwrap_or_default();
    let names: Vec<&str> = new.split('\0').filter(|n| !n.is_empty()).collect();
    let all = files.len() + names.len();
    files.truncate(MAX_FILES);
    let room = MAX_FILES - files.len();
    files.extend(names.into_iter().take(room).map(|n| new_file(&top, n)));
    files.sort_by_cached_key(|f| f.name.to_lowercase());
    if all > MAX_FILES {
        if let Some(last) = files.last_mut() {
            last.lines.push(more(all - MAX_FILES));
        }
    }
    if files.is_empty() {
        return Found::Note(crate::tr("لا تغييرات", "No changes").into());
    }
    Found::Files {
        branch: branch.or(commit).unwrap_or_default(),
        files,
    }
}

/// One row on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Head(usize),
    /// Bytes `from..to` of a line, which goes on in the next row when it is
    /// longer than the page is wide.
    Text {
        file: usize,
        line: usize,
        from: usize,
        to: usize,
    },
    Gap(usize),
}

impl Row {
    pub fn file(self) -> usize {
        match self {
            Row::Head(file) | Row::Gap(file) | Row::Text { file, .. } => file,
        }
    }
}

/// Where a line of text is broken so that no part is wider than `cols` cells.
fn breaks(text: &str, cols: usize) -> Vec<Span> {
    if text.len() <= cols {
        return vec![(0, text.len())];
    }
    let (mut out, mut from, mut used) = (Vec::new(), 0, 0);
    for (at, c) in text.char_indices() {
        let wide = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + wide > cols && at > from {
            out.push((from, at));
            (from, used) = (at, 0);
        }
        used += wide;
    }
    out.push((from, text.len()));
    out
}

fn rows_of(files: &[File], cols: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    for (file, f) in files.iter().enumerate() {
        rows.push(Row::Head(file));
        for (line, l) in f.lines.iter().enumerate() {
            let parts = breaks(&l.text, cols.max(8));
            rows.extend(parts.into_iter().map(|(from, to)| Row::Text {
                file,
                line,
                from,
                to,
            }));
        }
        rows.push(Row::Gap(file));
    }
    rows
}

/// Where everything in the view is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geo {
    pub card: Rect,
    pub head: Rect,
    pub close: Rect,
    /// The files, beside the page. Empty where the window is narrow.
    pub list: Rect,
    pub page: Rect,
    pub foot: Rect,
    pub list_row: i32,
    pub row: i32,
    /// From the page's left edge to its text: the number and the sign.
    pub gutter: i32,
    /// The width of one letter of the page.
    pub cell: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Close,
    /// A file in the list: go to it.
    File(usize),
    /// A file's heading on the page: open it in the editor.
    Head(usize),
    /// The question, or nothing that answers a click.
    Page,
    Outside,
}

impl Geo {
    pub fn cols(&self) -> usize {
        ((self.page.2 - self.gutter) as f32 / self.cell.max(1.0)).max(8.0) as usize - 1
    }

    /// Whole rows the page shows.
    pub fn fits(&self) -> usize {
        (self.page.3 / self.row.max(1)).max(1) as usize
    }

    pub fn list_fits(&self) -> usize {
        (self.list.3 / self.list_row.max(1)).max(0) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    Rows(i32),
    Pages(i32),
    First,
    Last,
    NextFile,
    PrevFile,
}

/// The changes, read.
#[derive(Debug)]
pub struct Reply {
    seq: u64,
    took: Duration,
    found: Found,
}

/// The view while it is open.
#[derive(Default)]
pub struct View {
    pub found: Option<Found>,
    pub rows: Vec<Row>,
    /// The first row on the page.
    pub top: usize,
    pub geo: Geo,
    pub hover: Option<Hit>,
    cols: usize,
    /// The file to go to once it is read.
    want: Option<String>,
    seq: u64,
    due: Option<Instant>,
    rest: Option<Instant>,
    waiting: bool,
}

impl View {
    pub fn open(file: Option<String>, now: Instant) -> Self {
        Self {
            want: file,
            due: Some(now),
            ..Self::default()
        }
    }

    pub fn files(&self) -> &[File] {
        match &self.found {
            Some(Found::Files { files, .. }) => files,
            _ => &[],
        }
    }

    pub fn now(&mut self, now: Instant) {
        self.due = Some(now);
        self.waiting = false;
    }

    /// The pane printed something: what it did may have changed a file.
    pub fn output(&mut self, now: Instant) {
        let at = now + QUIET;
        let at = self.rest.map_or(at, |rest| rest.max(at));
        self.due = Some(self.due.map_or(at, |due| due.min(at)));
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.due.filter(|_| !self.waiting)
    }

    /// Read on a thread. `send` hands the answer to the window.
    pub fn ask(
        &mut self,
        seq: u64,
        roots: Vec<String>,
        panel: SideConfig,
        send: impl FnOnce(Reply) + Send + 'static,
    ) {
        self.due = None;
        self.seq = seq;
        let work = move || {
            let started = Instant::now();
            let found = read(&roots, &panel);
            let took = started.elapsed();
            send(Reply { seq, took, found });
        };
        let named = std::thread::Builder::new().name("bayan-diff".into());
        self.waiting = named.spawn(work).is_ok();
    }

    /// True when the view has to be drawn again.
    pub fn answered(&mut self, reply: Reply, now: Instant) -> bool {
        if reply.seq != self.seq {
            return false;
        }
        self.waiting = false;
        self.rest = Some(now + GAP.max(reply.took * 10));
        // an editor or an agent elsewhere prints nothing here
        self.due = Some(now + LOOK.max(reply.took * 40));
        if self.found.as_ref() == Some(&reply.found) {
            return false;
        }
        // the page stays where it was in its file
        let at = self.rows.get(self.top).map(|row| {
            let file = row.file();
            (self.files()[file].name.clone(), self.top - self.head(file))
        });
        self.found = Some(reply.found);
        self.rows = rows_of(self.files(), self.cols);
        let want = self.want.take().map(|name| (name, 0));
        if let Some((name, off)) = want.or(at) {
            // Git names a new folder, not the files in it, and ends it in `/`
            let named =
                |f: &File| f.name == name || name.ends_with('/') && f.name.starts_with(&name);
            if let Some(file) = self.files().iter().position(named) {
                let end = self.next_head(file);
                self.top = (self.head(file) + off).min(end.saturating_sub(1));
            }
        }
        self.clamp();
        true
    }

    /// The window drew the view in this geometry.
    pub fn lay(&mut self, geo: Geo) {
        let fits = geo.fits() != self.geo.fits();
        self.geo = geo;
        if geo.cols() != self.cols {
            let at = self.rows.get(self.top).copied();
            self.cols = geo.cols();
            self.rows = rows_of(self.files(), self.cols);
            let same = |row: &Row| match (at, *row) {
                (
                    Some(Row::Text { file, line, .. }),
                    Row::Text {
                        file: f, line: l, ..
                    },
                ) => (file, line) == (f, l),
                (at, row) => at == Some(row),
            };
            self.top = self.rows.iter().position(same).unwrap_or(0);
            self.clamp();
        } else if fits {
            self.clamp();
        }
    }

    fn head(&self, file: usize) -> usize {
        let head = |row: &Row| *row == Row::Head(file);
        self.rows.iter().position(head).unwrap_or(0)
    }

    fn next_head(&self, file: usize) -> usize {
        let head = |row: &Row| *row == Row::Head(file + 1);
        let next = self.rows.iter().position(head);
        next.unwrap_or(self.rows.len())
    }

    /// The last row that can be first: the last file's heading at least, so
    /// every file can be at the top, which is what makes it the chosen one.
    pub fn last_top(&self) -> usize {
        let full = self.rows.len().saturating_sub(self.geo.fits());
        full.max(self.head(self.files().len().saturating_sub(1)))
    }

    fn clamp(&mut self) {
        self.top = self.top.min(self.last_top());
    }

    /// The file at the top of the page.
    pub fn current(&self) -> Option<usize> {
        self.rows.get(self.top).map(|row| row.file())
    }

    pub fn show(&mut self, file: usize) {
        self.top = self.head(file);
        self.clamp();
    }

    pub fn go(&mut self, to: Go) {
        let page = self.geo.fits().saturating_sub(2).max(1) as i32;
        let by = |n: i32| (self.top as i32 + n).max(0) as usize;
        self.top = match to {
            Go::Rows(n) => by(n),
            Go::Pages(n) => by(n * page),
            Go::First => 0,
            Go::Last => usize::MAX,
            Go::NextFile => {
                self.head((self.current().unwrap_or(0) + 1).min(self.files().len().max(1) - 1))
            }
            Go::PrevFile => {
                let file = self.current().unwrap_or(0);
                // the start of this file first, as a player goes back
                let back = usize::from(self.top == self.head(file));
                self.head(file.saturating_sub(back))
            }
        };
        self.clamp();
    }

    /// The first file in the list, so that the chosen one is in view.
    pub fn list_first(&self) -> usize {
        let fits = self.geo.list_fits().max(1);
        let at = self.current().unwrap_or(0);
        let last = self.files().len().saturating_sub(fits);
        at.saturating_sub(fits / 2).min(last)
    }

    /// The file to open in the editor, and the line: the first changed one on
    /// the page for the file at its top.
    pub fn spot(&self, file: usize) -> Option<(&Path, u32)> {
        let f = self.files().get(file).filter(|f| f.letter != 'D')?;
        let on_page = (self.rows.iter().skip(self.top)).filter_map(|row| match *row {
            Row::Text { file: at, line, .. } if at == file => f.lines.get(line),
            _ => None,
        });
        let added = |l: &&Line| l.mark == Mark::Added;
        let line = on_page.chain(&f.lines).find(added).and_then(|l| l.number);
        Some((&f.path, line.unwrap_or(1)))
    }

    /// The file whose heading stays at the top of the page while its lines
    /// pass under it.
    pub fn pinned(&self) -> Option<usize> {
        match self.rows.get(self.top)? {
            Row::Head(_) => None,
            row => Some(row.file()),
        }
    }

    pub fn hit(&self, x: f64, y: f64) -> Hit {
        let on = |r: Rect| r.2 > 0 && crate::render::rect_hit(r, x, y);
        let geo = &self.geo;
        if !on(geo.card) {
            return Hit::Outside;
        }
        if on(geo.close) {
            return Hit::Close;
        }
        if on(geo.list) {
            let row = ((y as i32 - geo.list.1) / geo.list_row.max(1)) as usize;
            let file = self.list_first() + row;
            if row < geo.list_fits() && file < self.files().len() {
                return Hit::File(file);
            }
        } else if on(geo.page) {
            let row = ((y as i32 - geo.page.1) / geo.row.max(1)) as usize;
            if let Some(file) = self.pinned().filter(|_| row == 0) {
                return Hit::Head(file);
            }
            if let Some(Row::Head(file)) = self.rows.get(self.top + row) {
                return Hit::Head(*file);
            }
        }
        Hit::Page
    }

    /// How long the largest line number is.
    pub fn digits(&self) -> usize {
        let numbers = self.files().iter().flat_map(|f| &f.lines);
        let most = numbers.filter_map(|l| l.number).max().unwrap_or(0);
        most.to_string().len().max(3)
    }

    /// For a screen reader: the file at the top of the page with its counts,
    /// and the lines on the page with their signs.
    pub fn spoken(&self) -> Option<(String, String)> {
        let file = &self.files()[self.current()?];
        let name = format!("{}, +{} -{}", file.name, file.added, file.removed);
        let page = self.rows.iter().skip(self.top).take(self.geo.fits());
        let mut said = String::new();
        for row in page {
            match *row {
                Row::Head(at) => said.push_str(&self.files()[at].name),
                Row::Text {
                    file,
                    line,
                    from: 0,
                    ..
                } => {
                    let line = &self.files()[file].lines[line];
                    said.push_str(match line.mark {
                        Mark::Added => "+ ",
                        Mark::Removed => "- ",
                        _ => "",
                    });
                    said.push_str(&line.text);
                }
                _ => continue,
            }
            said.push('\n');
        }
        Some((name, said))
    }

    /// `+12` and `-3` of everything.
    pub fn totals(&self) -> (u32, u32) {
        let sum = |of: fn(&File) -> u32| self.files().iter().map(of).sum();
        (sum(|f| f.added), sum(|f| f.removed))
    }
}

/// Changes for a picture or a test, without Git.
#[cfg(test)]
pub(crate) fn sample(branch: &str, diff: &str, new: &[(&str, &str)]) -> View {
    let mut files = parse(Path::new("C:\\Projects\\shop"), diff);
    for (name, text) in new {
        let lines = text.lines().enumerate();
        let lines = lines.map(|(i, l)| Line::new(Mark::Added, Some(i as u32 + 1), l));
        files.push(File {
            name: name.to_string(),
            letter: 'U',
            added: text.lines().count() as u32,
            lines: lines.collect(),
            ..File::default()
        });
    }
    files.sort_by_cached_key(|f| f.name.to_lowercase());
    View {
        found: Some(Found::Files {
            branch: branch.into(),
            files,
        }),
        ..View::default()
    }
}

#[cfg(test)]
pub(crate) const SAMPLE: &str = "\
diff --git a/src/cart.rs b/src/cart.rs
index 1111111..2222222 100644
--- a/src/cart.rs
+++ b/src/cart.rs
@@ -12,6 +12,8 @@ impl Cart {
     pub fn total(&self) -> Money {
-        let sum = self.items.iter().map(|i| i.price).sum();
-        sum
+        let sum = self.items.iter().map(|i| i.price * i.count).sum();
+        // a coupon never makes the cart cost less than nothing
+        let off = self.coupon.map_or(Money::ZERO, |c| c.off(sum));
+        (sum - off).max(Money::ZERO)
     }
 
     pub fn is_empty(&self) -> bool {
@@ -40,3 +42,3 @@ mod tests {
     #[test]
-    fn totals() {
+    fn totals_count_every_item() {
         let cart = Cart::with(3);
diff --git a/old name.txt b/new name.txt
similarity index 100%
rename from old name.txt
rename to new name.txt
diff --git a/logo.png b/logo.png
index 1111111..2222222 100644
Binary files a/logo.png and b/logo.png differ
diff --git a/src/gone.rs b/src/gone.rs
deleted file mode 100644
index 1111111..0000000
--- a/src/gone.rs
+++ /dev/null
@@ -1,2 +0,0 @@
---- a line that looks like a heading
-fn gone() {}
";

#[cfg(test)]
mod tests {
    use super::*;

    fn geo(rows: i32, cols: i32) -> Geo {
        Geo {
            card: (0, 0, 2000, 2000),
            list: (0, 100, 200, 500),
            page: (300, 100, cols * 10 + 10, rows * 20),
            list_row: 25,
            row: 20,
            cell: 10.0,
            ..Geo::default()
        }
    }

    fn view(rows: i32) -> View {
        let mut view = sample("main", SAMPLE, &[("notes.md", "one\ntwo")]);
        view.lay(geo(rows, 200));
        view
    }

    #[test]
    fn every_kind_of_change_is_read() {
        let view = view(10);
        let all: Vec<_> = (view.files().iter())
            .map(|f| (f.name.as_str(), f.letter, f.added, f.removed))
            .collect();
        assert_eq!(
            all,
            [
                ("logo.png", 'M', 0, 0),
                ("new name.txt", 'R', 0, 0),
                ("notes.md", 'U', 2, 0),
                ("src/cart.rs", 'M', 5, 3),
                ("src/gone.rs", 'D', 0, 2),
            ]
        );
        assert_eq!(view.totals(), (7, 5));
        let files = view.files();
        assert_eq!(files[0].lines[0].mark, Mark::Note);
        assert_eq!(files[1].was.as_deref(), Some("old name.txt"));
        // a removed line that looks like `--- a/file` is a line
        assert_eq!(
            files[4].lines[0].text,
            "--- a line that looks like a heading"
        );
        let cart = &files[3].lines;
        assert_eq!(
            (cart[0].mark, cart[0].text.as_str()),
            (Mark::Skip, "impl Cart {")
        );
        assert_eq!((cart[1].mark, cart[1].number), (Mark::Same, Some(12)));
        assert_eq!((cart[2].mark, cart[2].number), (Mark::Removed, None));
        assert_eq!((cart[4].mark, cart[4].number), (Mark::Added, Some(13)));
        assert_eq!(cart.last().unwrap().number, Some(44));
    }

    #[test]
    fn names_come_out_of_quotes() {
        assert_eq!(unquote("b/plain"), "b/plain");
        assert_eq!(unquote(r#""b/a \"q\"\tx\\""#), "b/a \"q\"\tx\\");
        assert_eq!(unquote(r#""b/\330\250""#), "b/ب");
    }

    #[test]
    fn the_part_that_changed_is_marked_and_a_whole_new_line_is_not() {
        assert_eq!(
            differs("    fn totals() {", "    fn totals_count() {"),
            Some(((13, 13), (13, 19)))
        );
        assert_eq!(differs("let a = 1;", "return sum(x, y)"), None);
        assert_eq!(differs("سلام one", "سلام two"), None);
        // the same letter is not counted from both ends
        assert_eq!(differs("aa", "aaa"), Some(((2, 2), (2, 3))));
        let view = view(10);
        let cart = &view.files()[3].lines;
        let hot = |l: &Line| l.text[l.hot.0..l.hot.1].to_string();
        // two went and four came: the first is alike, the second is not
        assert_eq!(hot(&cart[4]), " * i.count");
        assert!(cart[5..8].iter().all(|l| l.hot == (0, 0)));
        let one = cart
            .iter()
            .find(|l| l.text.contains("totals_count"))
            .unwrap();
        assert_eq!(&one.text[one.hot.0..one.hot.1], "_count_every_item");
    }

    #[test]
    fn nothing_in_a_file_moves_or_hides_what_is_beside_it() {
        assert_eq!(shown("a\tb"), "a   b");
        assert_eq!(shown("a\u{202e}b\x1b[2J"), "a\u{fffd}b\u{fffd}[2J");
        assert_eq!(
            shown(&"x".repeat(MAX_LINE + 5)).chars().count(),
            MAX_LINE + 1
        );
    }

    #[test]
    fn a_long_line_goes_on_in_the_next_row() {
        assert_eq!(breaks("abcdef", 4), [(0, 4), (4, 6)]);
        assert_eq!(breaks("", 4), [(0, 0)]);
        // wide letters count twice, and a mark stays on its letter
        assert_eq!(breaks("日本語", 4), [(0, 6), (6, 9)]);
        assert_eq!(breaks("ab\u{301}cd", 2), [(0, 4), (4, 6)]);
    }

    #[test]
    fn every_file_can_be_reached_and_the_heading_stays_in_sight() {
        let mut view = view(8);
        for file in 0..5 {
            assert_eq!(view.current(), Some(file));
            assert_eq!(view.pinned(), None);
            view.go(Go::NextFile);
        }
        assert_eq!(view.current(), Some(4), "the last one is the last");
        view.go(Go::PrevFile);
        assert_eq!(view.current(), Some(3));
        view.go(Go::Rows(3));
        assert_eq!(view.pinned(), Some(3));
        view.go(Go::PrevFile);
        assert_eq!((view.current(), view.pinned()), (Some(3), None));
        view.go(Go::First);
        assert_eq!(view.top, 0);
        view.go(Go::Rows(-5));
        assert_eq!(view.top, 0);
        view.go(Go::Last);
        assert_eq!(view.top, view.last_top());
    }

    #[test]
    fn a_click_finds_what_is_drawn() {
        let mut view = view(8);
        view.show(3);
        let first = view.list_first();
        assert_eq!(view.hit(10.0, 101.0), Hit::File(first));
        assert_eq!(view.hit(310.0, 101.0), Hit::Head(3));
        view.go(Go::Rows(2));
        assert_eq!(view.hit(310.0, 101.0), Hit::Head(3), "the one that stays");
        assert_eq!(view.hit(310.0, 125.0), Hit::Page);
        assert_eq!(view.hit(5000.0, 10.0), Hit::Outside);
    }

    #[test]
    fn the_editor_opens_at_the_first_change_on_the_page() {
        let mut view = view(8);
        view.show(3);
        assert_eq!(view.spot(3).unwrap().1, 13);
        view.go(Go::Rows(10));
        assert_eq!(view.spot(3).unwrap().1, 43);
        assert!(view.spot(4).is_none(), "a deleted file is not there");
    }

    #[test]
    fn a_new_reading_keeps_the_place() {
        let t = Instant::now();
        let mut view = view(8);
        view.show(3);
        view.go(Go::Rows(2));
        let reply = |found| Reply {
            seq: 0,
            took: Duration::ZERO,
            found,
        };
        let same = view.found.clone().unwrap();
        assert!(!view.answered(reply(same), t), "nothing new, nothing drawn");
        // it looks again by itself, and sooner when the pane prints
        assert_eq!(view.deadline(), Some(t + LOOK));
        view.output(t);
        assert_eq!(view.deadline(), Some(t + GAP));
        let mut more = sample("main", SAMPLE, &[("a.md", "x"), ("notes.md", "one")]);
        assert!(view.answered(reply(more.found.take().unwrap()), t));
        let at = view.current().unwrap();
        assert_eq!(view.files()[at].name, "src/cart.rs");
        assert_eq!(view.top - view.head(at), 2);
        // and a file asked for by name is what opens
        let mut view = View::open(Some("src/gone.rs".into()), t);
        view.lay(geo(8, 200));
        view.answered(reply(sample("main", SAMPLE, &[]).found.unwrap()), t);
        assert_eq!(view.files()[view.current().unwrap()].name, "src/gone.rs");
    }

    /// Runs the real Git, where there is one.
    #[test]
    #[cfg(windows)]
    fn a_real_repository_is_read_only_when_trusted() {
        let Some(git) = side::git() else {
            return;
        };
        let root = std::env::temp_dir().join(format!("bayan-diff-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let run = |args: &[&str]| {
            let mut cmd = std::process::Command::new(&git);
            cmd.current_dir(&root)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            let done = cmd.args(args).output().unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        run(&["add", "."]);
        let roots = [root.to_string_lossy().into_owned()];
        let mut panel = SideConfig::default();
        assert!(matches!(read(&roots, &panel), Found::Trust(_)));
        panel.trust(&root);
        let count = |found: Found| match found {
            Found::Files { files, .. } => {
                let of = |f: &File| (f.name.clone(), f.letter, f.added, f.removed);
                files.iter().map(of).collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        };
        // before the first commit everything is new
        assert_eq!(count(read(&roots, &panel)), [("a.txt".into(), 'A', 1, 0)]);
        run(&["commit", "-q", "-m", "one"]);
        let note = crate::tr("لا تغييرات", "No changes");
        assert_eq!(read(&roots, &panel), Found::Note(note.into()));
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        std::fs::create_dir(root.join("new")).unwrap();
        std::fs::write(root.join("new/ملف.md"), "x\ny\n").unwrap();
        // a program the repository names for its diffs does not run
        run(&["config", "diff.external", "no-such-program"]);
        assert_eq!(
            count(read(&roots, &panel)),
            [
                ("a.txt".into(), 'M', 1, 1),
                ("new/ملف.md".into(), 'U', 2, 0)
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
