//! The optional side panel: the open tabs, the files under the focused pane's
//! folder, and that folder's Git changes.
//!
//! Hidden until its button (or Ctrl+F8) is pressed, and the same press
//! hides it again. Everything here but [`answer`] is pure: the geometry, what
//! the pointer is on, and when the lists are read again. [`answer`] runs on
//! one thread that starts with the first list, so a slow disk or a large
//! repository never holds the window.
//!
//! A folder is read only when `term::usable_spawn_dir` calls it local, and a
//! link inside it opens only under the same rule. Git runs for the changes
//! list alone, never for the other two, from an absolute path and with its
//! file-watcher hook off. An administrator window has no changes list at all.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use crate::icons;
use crate::render::Rect;

/// Width before the edge is dragged, in points.
const WIDTH: u32 = 260;
const MIN_WIDTH: u32 = 170;
/// A list longer than this ends there.
const MAX_ROWS: usize = 4000;
/// The focused pane has to be quiet this long before the lists are read again.
const QUIET: Duration = Duration::from_millis(700);
/// And they are read at most this often, or a tenth of the time.
const GAP: Duration = Duration::from_secs(2);
const GIT_LIMIT: Duration = Duration::from_secs(10);
/// How far either side of the edge still grabs it.
const EDGE_GRAB: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Tabs,
    Files,
    Changes,
}

impl Section {
    /// An administrator window does not run Git.
    pub fn all(elevated: bool) -> &'static [Section] {
        if elevated {
            &[Section::Tabs, Section::Files]
        } else {
            &[Section::Tabs, Section::Files, Section::Changes]
        }
    }

    pub fn icon(self) -> char {
        match self {
            Section::Tabs => icons::LIST,
            Section::Files => icons::FOLDER,
            Section::Changes => icons::CHANGES,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::Tabs => crate::tr("التبويبات", "Tabs"),
            Section::Files => crate::tr("الملفات", "Files"),
            Section::Changes => crate::tr("التغييرات", "Changes"),
        }
    }
}

/// `side_panel` in config.json. Written the first time the panel is used.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SideConfig {
    pub open: bool,
    /// Text, so a mistyped name does not reject the whole file.
    pub section: String,
    /// In points. 0 is the default width.
    pub width: u32,
    /// Repositories the user let Git read here. Git runs programs that a
    /// repository's own settings name, so a folder nobody vouched for is not
    /// opened with it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trusted: Vec<String>,
}

impl SideConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn section(&self) -> Section {
        match self.section.as_str() {
            "files" => Section::Files,
            "changes" => Section::Changes,
            _ => Section::Tabs,
        }
    }

    pub fn set_section(&mut self, section: Section) {
        self.section = match section {
            Section::Tabs => "tabs",
            Section::Files => "files",
            Section::Changes => "changes",
        }
        .into();
    }

    fn trusts(&self, repository: &Path) -> bool {
        let path = repository.to_string_lossy();
        self.trusted.iter().any(|t| t.eq_ignore_ascii_case(&path))
    }

    pub fn trust(&mut self, repository: &Path) {
        if !self.trusts(repository) {
            self.trusted.push(repository.to_string_lossy().into_owned());
        }
    }

    /// Pixels in a window `win_w` wide: never more than 45% of it.
    pub fn width_px(&self, win_w: i32, scale: f32) -> i32 {
        let points = if self.width == 0 { WIDTH } else { self.width };
        let px = |points: u32| (points as f32 * scale).round() as i32;
        px(points.max(MIN_WIDTH)).min(win_w * 45 / 100).max(0)
    }

    /// The edge was dragged to `x` pixels from the window's side.
    pub fn drag_to(&mut self, x: f64, scale: f32) {
        self.width = ((x / f64::from(scale.max(0.1))) as u32).clamp(MIN_WIDTH, 2000);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder {
        open: bool,
    },
    File,
    /// Git's letter for what happened to the file.
    Change(char),
    /// A sentence in place of a list.
    Note,
    /// The row that lets Git read the repository at `path`.
    Trust,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub depth: i32,
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
}

impl Row {
    fn note(text: &str) -> Self {
        Self {
            depth: 0,
            name: text.into(),
            path: PathBuf::new(),
            kind: Kind::Note,
        }
    }
}

/// What the pointer is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The border with the panes: dragging it sets the width.
    Edge,
    Section(Section),
    Row(usize),
    /// The × of a row in the tab list.
    Close(usize),
    /// The panel, and nothing in it.
    Blank,
}

/// Where everything in the panel is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geo {
    pub panel: Rect,
    pub sections: [Rect; 3],
    pub shown: &'static [Section],
    pub head: Rect,
    pub list: Rect,
    pub row_h: i32,
}

impl Geo {
    /// `line` is the height of a line of interface text.
    pub fn new(
        (x, y, w, h): (i32, i32, i32, i32),
        line: i32,
        section: Section,
        shown: &'static [Section],
    ) -> Self {
        let bar = line + 14;
        let each = w / shown.len() as i32;
        let mut sections = [(0, 0, 0, 0); 3];
        for (i, rect) in sections.iter_mut().take(shown.len()).enumerate() {
            *rect = (
                crate::lang::lead_x(x, w, i as i32 * each, each),
                y,
                each,
                bar,
            );
        }
        let head = (x, y + bar, w, line + 10);
        let top = head.1 + head.3;
        Self {
            panel: (x, y, w, h),
            sections,
            shown,
            head,
            list: (x, top, w, (y + h - top).max(0)),
            row_h: match section {
                Section::Tabs => line * 2 + 12,
                _ => line + 10,
            },
        }
    }

    pub fn row(&self, index: usize, scroll: i32) -> Rect {
        let (x, y, w, _) = self.list;
        (x, y + index as i32 * self.row_h - scroll, w, self.row_h)
    }

    /// The square a tab row's × takes, at the end of the row.
    pub fn close(&self, index: usize, scroll: i32) -> Rect {
        let (x, y, w, h) = self.row(index, scroll);
        let side = h / 2;
        (
            crate::lang::trail_x(x, w, 6, side),
            y + (h - side) / 2,
            side,
            side,
        )
    }

    /// Whole rows the list has room for.
    pub fn page(&self) -> usize {
        (self.list.3 / self.row_h.max(1)).max(1) as usize
    }

    /// `scroll`, moved as little as shows the whole of row `index`.
    pub fn reveal(&self, index: usize, scroll: i32) -> i32 {
        let top = index as i32 * self.row_h;
        scroll.min(top).max(top + self.row_h - self.list.3).max(0)
    }

    pub fn max_scroll(&self, rows: usize) -> i32 {
        (rows as i32 * self.row_h - self.list.3).max(0)
    }

    pub fn hit(&self, section: Section, rows: usize, scroll: i32, x: f64, y: f64) -> Option<Hit> {
        let on = |r: Rect| crate::render::rect_hit(r, x, y);
        // the border with the panes: the panel is on the reading side
        let edge = f64::from(crate::lang::trail_x(self.panel.0, self.panel.2, 0, 0));
        let tall = y >= f64::from(self.panel.1) && y < f64::from(self.panel.1 + self.panel.3);
        if tall && (x - edge).abs() <= EDGE_GRAB {
            return Some(Hit::Edge);
        }
        if !on(self.panel) {
            return None;
        }
        if let Some(i) = self.sections.iter().position(|&r| on(r)) {
            return self.shown.get(i).copied().map(Hit::Section);
        }
        if on(self.list) {
            let row = ((y as i32 - self.list.1 + scroll) / self.row_h.max(1)) as usize;
            if row < rows {
                let close = section == Section::Tabs && on(self.close(row, scroll));
                return Some(if close {
                    Hit::Close(row)
                } else {
                    Hit::Row(row)
                });
            }
        }
        Some(Hit::Blank)
    }
}

/// What a key asks of the list while the keyboard is in the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
}

/// The row `to` leads to from `at`, in a list of `count` rows, `page` on screen.
pub fn step(at: usize, to: Move, count: usize, page: usize) -> usize {
    let last = count.saturating_sub(1);
    match to {
        Move::Up => at.saturating_sub(1),
        Move::Down => at + 1,
        Move::PageUp => at.saturating_sub(page.max(1)),
        Move::PageDown => at + page.max(1),
        Move::First => 0,
        Move::Last => last,
    }
    .min(last)
}

/// What an arrow across the reading direction does in the folder tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Across {
    /// Open or close the folder of the row.
    Toggle,
    Go(usize),
    Stay,
}

/// `inward` opens a folder, or goes to its first row when it is open. The
/// other way closes it, or goes to the folder that holds the row.
pub fn across(rows: &[Row], at: usize, inward: bool) -> Across {
    let Some(row) = rows.get(at) else {
        return Across::Stay;
    };
    match (row.kind, inward) {
        (Kind::Folder { open }, _) if open != inward => Across::Toggle,
        (Kind::Folder { .. }, true) => match rows.get(at + 1) {
            Some(next) if next.depth > row.depth => Across::Go(at + 1),
            _ => Across::Stay,
        },
        (_, true) => Across::Stay,
        (_, false) => rows[..at]
            .iter()
            .rposition(|up| up.depth < row.depth)
            .map_or(Across::Stay, Across::Go),
    }
}

/// A list to read.
pub struct Ask {
    seq: u64,
    section: Section,
    /// Where the pane is, best first.
    roots: Vec<String>,
    open: HashSet<PathBuf>,
    panel: SideConfig,
}

/// The list that was read.
#[derive(Debug)]
pub struct Reply {
    seq: u64,
    took: Duration,
    title: String,
    rows: Vec<Row>,
}

/// The lists on screen and when to read them again.
#[derive(Default)]
pub struct Side {
    pub rows: Vec<Row>,
    /// The folder, or the branch.
    pub title: String,
    pub scroll: i32,
    pub hover: Option<Hit>,
    /// The row the keyboard is on. `None` while the keys are the terminal's.
    pub sel: Option<usize>,
    pub dragging: bool,
    open: HashSet<PathBuf>,
    /// The pane the lists belong to.
    pane: Option<u64>,
    worker: Option<Sender<Ask>>,
    seq: u64,
    due: Option<Instant>,
    /// Not before this, unless the user asked.
    rest: Option<Instant>,
    waiting: bool,
}

impl Side {
    /// The user did something the list has to answer, whatever is being read.
    pub fn now(&mut self, now: Instant) {
        self.due = Some(now);
        self.waiting = false;
    }

    /// The pane printed something. The first line of a burst sets the time,
    /// so output that never stops still gets a list every [`GAP`].
    pub fn output(&mut self, now: Instant) {
        let at = now + QUIET;
        self.due
            .get_or_insert(self.rest.map_or(at, |rest| rest.max(at)));
    }

    /// Another pane has the focus: its folder is another list.
    pub fn follow(&mut self, pane: Option<u64>, now: Instant) {
        if self.pane != pane {
            self.pane = pane;
            self.now(now);
        }
    }

    pub fn section_changed(&mut self, now: Instant) {
        self.rows.clear();
        self.title.clear();
        self.scroll = 0;
        self.sel = self.sel.map(|_| 0);
        self.now(now);
    }

    /// Tab `i` closed while the list shows the tabs, and `left` stay: the
    /// keyboard keeps its own tab.
    pub fn tab_removed(&mut self, i: usize, left: usize) {
        if let Some(sel) = &mut self.sel {
            *sel -= usize::from(i < *sel);
            *sel = (*sel).min(left.saturating_sub(1));
        }
    }

    /// config.json was changed by another window or by hand.
    pub fn reconfigured(&mut self, was: &SideConfig, is: &SideConfig, now: Instant) {
        if !is.open {
            self.sel = None;
            self.hover = None;
            self.dragging = false;
        }
        if was.section != is.section {
            self.section_changed(now);
        } else if was.open != is.open || was.trusted != is.trusted {
            self.now(now);
        }
    }

    /// When the next list is wanted. `None` while one is being read.
    pub fn deadline(&self) -> Option<Instant> {
        self.due.filter(|_| !self.waiting)
    }

    /// Open a closed folder, or close an open one.
    pub fn toggle(&mut self, folder: &Path, now: Instant) {
        if !self.open.remove(folder) {
            self.open.insert(folder.to_path_buf());
        }
        self.now(now);
    }

    /// Read the list on the worker, which `start` makes the first time.
    pub fn ask(
        &mut self,
        section: Section,
        roots: Vec<String>,
        panel: SideConfig,
        start: impl FnOnce() -> Option<Sender<Ask>>,
    ) {
        self.due = None;
        self.seq += 1;
        let ask = Ask {
            seq: self.seq,
            section,
            roots,
            open: self.open.clone(),
            panel,
        };
        if self.worker.is_none() {
            self.worker = start();
        }
        self.waiting = self.worker.as_ref().is_some_and(|tx| tx.send(ask).is_ok());
    }

    /// True when the panel has to be drawn again.
    pub fn answered(&mut self, reply: Reply, section: Section, now: Instant) -> bool {
        if reply.seq != self.seq {
            return false;
        }
        self.waiting = false;
        self.rest = Some(now + GAP.max(reply.took * 10));
        // the section was changed to the tab list while this was being read
        if section == Section::Tabs || (self.rows == reply.rows && self.title == reply.title) {
            return false;
        }
        // the keyboard stays on its file when files come or go above it
        let on = self.sel.and_then(|i| self.rows.get(i));
        let moved = on.and_then(|on| reply.rows.iter().position(|r| r.path == on.path));
        if moved.is_some() {
            self.sel = moved;
        }
        (self.rows, self.title) = (reply.rows, reply.title);
        true
    }
}

/// The worker: the latest question only, until the window is gone.
pub fn start(send: impl Fn(Reply) -> bool + Send + 'static) -> Option<Sender<Ask>> {
    let (tx, rx): (_, Receiver<Ask>) = std::sync::mpsc::channel();
    let work = move || {
        while let Ok(mut ask) = rx.recv() {
            while let Ok(later) = rx.try_recv() {
                ask = later;
            }
            if !send(answer(&ask)) {
                return;
            }
        }
    };
    let name = "bayan-side".to_string();
    let thread = std::thread::Builder::new().name(name).spawn(work);
    thread.ok().map(|_| tx)
}

fn answer(ask: &Ask) -> Reply {
    let started = Instant::now();
    let root = ask.roots.iter().find(|p| crate::term::usable_spawn_dir(p));
    let (title, rows) = match (root, ask.section) {
        (Some(root), Section::Files) => {
            let root = Path::new(root);
            let mut rows = Vec::new();
            tree(root, 0, &ask.open, &mut rows);
            (file_name(root), rows)
        }
        (Some(root), Section::Changes) => changes(Path::new(root), &ask.panel),
        _ => (String::new(), Vec::new()),
    };
    Reply {
        seq: ask.seq,
        took: started.elapsed(),
        title,
        rows,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The folders first, then by name without regard to case.
fn tree(folder: &Path, depth: i32, open: &HashSet<PathBuf>, out: &mut Vec<Row>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut found: Vec<(bool, String, PathBuf)> = entries
        .take(MAX_ROWS)
        .flatten()
        .filter(|entry| !hidden(entry))
        .map(|entry| {
            let path = entry.path();
            let kind = entry.file_type().ok();
            // a link or a junction is a folder when it leads to a local one
            let folder = kind.is_some_and(|kind| {
                kind.is_dir()
                    || kind.is_symlink() && path.to_str().is_some_and(crate::term::usable_spawn_dir)
            });
            let name = entry.file_name().to_string_lossy().into_owned();
            (!folder, name, path)
        })
        .collect();
    found.sort_by_cached_key(|(file, name, _)| (*file, name.to_lowercase()));
    for (file, name, path) in found {
        if out.len() >= MAX_ROWS {
            return;
        }
        let is_open = !file && open.contains(&path);
        out.push(Row {
            depth,
            name,
            path: path.clone(),
            kind: if file {
                Kind::File
            } else {
                Kind::Folder { open: is_open }
            },
        });
        // a junction to its own parent would never end
        if is_open && depth < 32 {
            tree(&path, depth + 1, open, out);
        }
    }
}

#[cfg(windows)]
fn hidden(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 2;
    entry.file_name() == ".git"
        || entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & HIDDEN != 0)
}

#[cfg(not(windows))]
fn hidden(entry: &std::fs::DirEntry) -> bool {
    entry.file_name() == ".git"
}

/// Only an absolute entry of PATH: a relative one would run a `git.exe` that
/// came with the folder being looked at.
pub(crate) fn git() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute() && !dir.to_str().is_none_or(crate::term::unc_or_device))
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}

/// Why Git does not read a repository.
pub enum Closed {
    /// The user has not let it. This is the folder to ask about.
    Trust(PathBuf),
    /// In words for the user.
    Note(String),
}

pub fn trust_question() -> &'static str {
    crate::tr(
        "ثق بهذا المجلد واعرض تغييراته",
        "Trust this folder and show its changes",
    )
}

/// The Git to run and the top of the repository `folder` is in, once the user
/// trusts it: the one way to a Git that reads someone's repository.
pub fn open_repository(folder: &Path, panel: &SideConfig) -> Result<(PathBuf, PathBuf), Closed> {
    let none = || Closed::Note(crate::tr("ليس مستودع Git", "Not a Git repository").into());
    let top = repository(folder).ok_or_else(none)?;
    if !panel.trusts(top) {
        return Err(Closed::Trust(top.to_path_buf()));
    }
    let missing = || Closed::Note(crate::tr("لم يُعثر على Git", "Git was not found").into());
    let git = git().ok_or_else(missing)?;
    if !is_its_own(&git, top) {
        return Err(none());
    }
    Ok((git, top.to_path_buf()))
}

/// The branch, and a row for every changed file.
fn changes(folder: &Path, panel: &SideConfig) -> (String, Vec<Row>) {
    let note = |text: &str| (String::new(), vec![Row::note(text)]);
    let (git, top) = match open_repository(folder, panel) {
        Ok(found) => found,
        Err(Closed::Note(why)) => return note(&why),
        Err(Closed::Trust(top)) => {
            let row = Row {
                path: top.clone(),
                kind: Kind::Trust,
                ..Row::note(trust_question())
            };
            return (file_name(&top), vec![row]);
        }
    };
    let top = top.as_path();
    let mut cmd = std::process::Command::new(git);
    cmd.current_dir(top)
        // this looks, and must not get in the way of a Git the user runs
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "core.fsmonitor=false", "status", "--porcelain=v1"])
        .args(["-z", "--branch", "--ignore-submodules=dirty"]);
    match crate::process::run_with_timeout(cmd, GIT_LIMIT) {
        Some(out) if out.status.success() => {
            let (branch, mut rows) = parse_status(top, &String::from_utf8_lossy(&out.stdout));
            if rows.is_empty() {
                rows.push(Row::note(crate::tr("لا تغييرات", "No changes")));
            }
            (branch, rows)
        }
        // Git says why in its first line: a folder of another account, …
        failed => {
            let said = failed.map(|out| String::from_utf8_lossy(&out.stderr).into_owned());
            let why = said.as_deref().and_then(|said| said.lines().next());
            note(why.unwrap_or(crate::tr(
                "تعذرت قراءة التغييرات",
                "Could not read the changes",
            )))
        }
    }
}

/// Are there changes in the repository `folder` is in? `None` where the user
/// did not let Git read it.
pub fn changed(folder: &Path, panel: &SideConfig) -> Option<bool> {
    if !panel.trusts(repository(folder)?) {
        return None;
    }
    let (_, rows) = changes(folder, panel);
    Some(rows.iter().any(|row| matches!(row.kind, Kind::Change(_))))
}

/// Does Git, started in `top`, read the `.git` that stands there? One that is
/// no repository is passed over, and Git goes on to a folder above, which the
/// user was not asked about. A `.git` file is followed or refused, never passed.
fn is_its_own(git: &Path, top: &Path) -> bool {
    if top.join(".git").is_file() {
        return true;
    }
    let mut cmd = std::process::Command::new(git);
    // finds the repository and runs nothing in it
    cmd.current_dir(top).args(["rev-parse", "--git-dir"]);
    crate::process::run_with_timeout(cmd, GIT_LIMIT)
        .is_some_and(|out| out.status.success() && out.stdout.trim_ascii() == b".git")
}

/// The folder at or above `folder` that holds a `.git`. The entry itself is
/// looked at, never what a link there leads to.
fn repository(folder: &Path) -> Option<&Path> {
    folder
        .ancestors()
        .find(|p| p.join(".git").symlink_metadata().is_ok())
}

/// `git status --porcelain=v1 -z --branch`.
fn parse_status(top: &Path, text: &str) -> (String, Vec<Row>) {
    let mut branch = String::new();
    let mut rows = Vec::new();
    let mut records = text.split('\0');
    while let Some(record) = records.next() {
        if let Some(head) = record.strip_prefix("## ") {
            let head = head.strip_prefix("No commits yet on ").unwrap_or(head);
            branch = head.split("...").next().unwrap_or(head).to_string();
            continue;
        }
        let (Some(state), Some(file)) = (record.get(..2), record.get(3..)) else {
            continue;
        };
        // a rename or a copy is followed by the name it had
        if state.contains(['R', 'C']) {
            records.next();
        }
        if rows.len() >= MAX_ROWS {
            break;
        }
        let letter = match state {
            "??" => 'U',
            "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU" => '!',
            // what is in the folder says more than what is staged
            _ => state.chars().rev().find(|c| *c != ' ').unwrap_or('M'),
        };
        rows.push(Row {
            depth: 0,
            name: file.to_string(),
            path: top.join(file.replace('/', std::path::MAIN_SEPARATOR_STR)),
            kind: Kind::Change(letter),
        });
    }
    (branch, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geo(section: Section) -> Geo {
        Geo::new((0, 40, 300, 600), 20, section, Section::all(false))
    }

    #[test]
    fn the_panel_starts_hidden_and_a_strange_config_is_still_a_panel() {
        let none: SideConfig = serde_json::from_str("{}").unwrap();
        assert!(!none.open && none.is_default());
        let odd: SideConfig =
            serde_json::from_str(r#"{"open":true,"section":"later","width":9}"#).unwrap();
        assert_eq!(odd.section(), Section::Tabs);
        assert_eq!(odd.width_px(2000, 1.0), MIN_WIDTH as i32);
        for section in Section::all(false) {
            let mut c = SideConfig::default();
            c.set_section(*section);
            assert_eq!(c.section(), *section);
        }
    }

    #[test]
    fn the_width_follows_the_edge_and_leaves_the_panes_most_of_the_window() {
        let mut c = SideConfig::default();
        assert_eq!(c.width_px(2000, 1.5), 390);
        c.drag_to(600.0, 1.5);
        assert_eq!(c.width_px(2000, 1.5), 600);
        assert_eq!(c.width_px(1000, 1.5), 450);
        c.drag_to(-50.0, 1.5);
        assert_eq!(c.width, MIN_WIDTH);
    }

    #[test]
    fn the_pointer_finds_what_is_drawn_under_it() {
        crate::lang::set(crate::lang::Lang::En);
        let g = geo(Section::Files);
        let hit = |x, y| g.hit(Section::Files, 3, 0, x, y);
        assert_eq!(hit(10.0, 50.0), Some(Hit::Section(Section::Tabs)));
        assert_eq!(hit(150.0, 50.0), Some(Hit::Section(Section::Files)));
        assert_eq!(hit(280.0, 50.0), Some(Hit::Section(Section::Changes)));
        let mid = |i| f64::from(g.row(i, 0).1 + g.row_h / 2);
        assert_eq!(hit(50.0, mid(0)), Some(Hit::Row(0)));
        assert_eq!(hit(50.0, mid(2)), Some(Hit::Row(2)));
        assert_eq!(hit(50.0, mid(3)), Some(Hit::Blank));
        assert_eq!(hit(302.0, 300.0), Some(Hit::Edge));
        assert_eq!(hit(320.0, 300.0), None);
        // above the panel is the tab bar
        assert_eq!(hit(300.0, 20.0), None);
        // in Arabic the panel is on the right: its first section too, and the
        // border with the panes is its left edge
        crate::lang::set(crate::lang::Lang::Ar);
        let g = Geo::new((700, 40, 300, 600), 20, Section::Files, Section::all(false));
        let hit = |x, y| g.hit(Section::Files, 3, 0, x, y);
        assert_eq!(hit(980.0, 50.0), Some(Hit::Section(Section::Tabs)));
        assert_eq!(hit(710.0, 50.0), Some(Hit::Section(Section::Changes)));
        assert_eq!(hit(699.0, 300.0), Some(Hit::Edge));
        assert_eq!(hit(998.0, 300.0), Some(Hit::Blank));
    }

    #[test]
    fn a_scrolled_list_is_hit_where_it_moved_to() {
        let g = geo(Section::Changes);
        let y = f64::from(g.list.1 + 2);
        let hit = |scroll| g.hit(Section::Changes, 100, scroll, 50.0, y);
        assert_eq!(hit(0), Some(Hit::Row(0)));
        assert_eq!(hit(g.row_h * 5), Some(Hit::Row(5)));
        assert_eq!(g.max_scroll(3), 0);
        assert_eq!(g.max_scroll(100), 100 * g.row_h - g.list.3);
    }

    #[test]
    fn only_a_tab_row_has_a_close_button() {
        for (section, close) in [(Section::Tabs, true), (Section::Files, false)] {
            let g = geo(section);
            let (x, y, w, h) = g.close(1, 0);
            let at = (f64::from(x + w / 2), f64::from(y + h / 2));
            let hit = g.hit(section, 3, 0, at.0, at.1);
            let want = if close { Hit::Close(1) } else { Hit::Row(1) };
            assert_eq!(hit, Some(want));
        }
    }

    #[test]
    fn an_administrator_window_never_runs_git() {
        assert!(!Section::all(true).contains(&Section::Changes));
    }

    #[test]
    fn output_that_never_stops_is_read_every_so_often_and_a_quiet_pane_never() {
        let t = Instant::now();
        let mut side = Side::default();
        assert_eq!(side.deadline(), None);
        side.output(t);
        side.output(t + Duration::from_millis(500));
        assert_eq!(side.deadline(), Some(t + QUIET));
        side.ask(Section::Files, Vec::new(), SideConfig::default(), || {
            start(|_| true)
        });
        assert_eq!(side.deadline(), None);
        side.output(t + Duration::from_secs(1));
        // not while the last one is still being read
        assert_eq!(side.deadline(), None);
        let slow = Reply {
            seq: side.seq,
            took: Duration::from_secs(1),
            title: "x".into(),
            rows: Vec::new(),
        };
        side.due = None;
        assert!(side.answered(slow, Section::Files, t));
        side.output(t);
        assert_eq!(side.deadline(), Some(t + Duration::from_secs(10)));
        // the user does not wait
        side.now(t);
        assert_eq!(side.deadline(), Some(t));
    }

    #[test]
    fn a_late_or_equal_answer_draws_nothing() {
        let t = Instant::now();
        let mut side = Side::default();
        let reply = |seq| Reply {
            seq,
            took: Duration::ZERO,
            title: "main".into(),
            rows: vec![Row::note("x")],
        };
        side.seq = 2;
        assert!(!side.answered(reply(1), Section::Changes, t));
        assert!(side.rows.is_empty());
        assert!(side.answered(reply(2), Section::Changes, t));
        assert!(!side.answered(reply(2), Section::Changes, t));
    }

    #[test]
    fn the_keyboard_walks_the_list_and_the_tree() {
        assert_eq!(step(0, Move::Up, 5, 3), 0);
        assert_eq!(step(4, Move::Down, 5, 3), 4);
        assert_eq!(step(1, Move::PageDown, 5, 3), 4);
        assert_eq!(step(4, Move::PageUp, 5, 3), 1);
        assert_eq!(step(2, Move::Last, 5, 3), 4);
        assert_eq!(step(9, Move::Down, 0, 3), 0, "an empty list");
        let row = |depth, kind| Row {
            depth,
            name: String::new(),
            path: PathBuf::new(),
            kind,
        };
        let open = |open| Kind::Folder { open };
        let rows = [
            row(0, open(true)),
            row(1, open(false)),
            row(1, Kind::File),
            row(0, open(true)),
            row(0, Kind::File),
        ];
        assert_eq!(across(&rows, 0, true), Across::Go(1));
        assert_eq!(across(&rows, 0, false), Across::Toggle);
        assert_eq!(across(&rows, 1, true), Across::Toggle);
        assert_eq!(across(&rows, 1, false), Across::Go(0));
        assert_eq!(across(&rows, 2, false), Across::Go(0));
        assert_eq!(across(&rows, 2, true), Across::Stay);
        assert_eq!(across(&rows, 3, true), Across::Stay, "an empty folder");
        assert_eq!(across(&rows, 4, false), Across::Stay);
        assert_eq!(across(&[], 0, true), Across::Stay);
    }

    #[test]
    fn the_keyboard_row_stays_on_screen_and_on_its_file() {
        let geo = Geo::new((0, 40, 260, 300), 20, Section::Files, Section::all(false));
        assert_eq!(geo.reveal(0, 500), 0);
        let far = geo.reveal(50, 0);
        let (_, y, _, h) = geo.row(50, far);
        assert_eq!(y + h, geo.list.1 + geo.list.3);
        assert_eq!(geo.reveal(50, far), far, "a row on screen moves nothing");

        let file = |name: &str| Row {
            depth: 0,
            name: name.into(),
            path: name.into(),
            kind: Kind::File,
        };
        let now = Instant::now();
        let mut side = Side {
            rows: vec![file("b"), file("c")],
            sel: Some(1),
            ..Side::default()
        };
        let reply = Reply {
            seq: 0,
            took: Duration::ZERO,
            title: String::new(),
            rows: vec![file("a"), file("b"), file("c")],
        };
        assert!(side.answered(reply, Section::Files, now));
        assert_eq!(side.sel, Some(2));
    }

    #[test]
    fn git_reads_only_a_repository_the_user_trusted() {
        let root = std::env::temp_dir().join(format!("bayan-trust-{}", std::process::id()));
        let inner = root.join("a").join("b");
        std::fs::create_dir_all(&inner).unwrap();
        // not a repository Git would accept: only finding it matters here
        std::fs::write(root.join(".git"), "gitdir: nowhere").unwrap();
        let mut panel = SideConfig::default();
        let (_, rows) = changes(&inner, &panel);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].kind, &rows[0].path), (Kind::Trust, &root));

        panel.trust(&root);
        panel.trust(&root);
        assert_eq!(panel.trusted.len(), 1);
        assert!(!panel.trusts(&inner), "a repository inside asks for itself");
        let (_, rows) = changes(&inner, &panel);
        assert_eq!(rows[0].kind, Kind::Note);
        let saved = serde_json::to_string(&panel).unwrap();
        assert_eq!(serde_json::from_str::<SideConfig>(&saved).unwrap(), panel);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Git runs a program named by the repository's own settings while it
    /// only compares files. None of that before the user said yes.
    #[test]
    fn opening_the_list_runs_nothing_the_repository_names() {
        let Some(git) = git() else {
            assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "Git");
            return;
        };
        let root = std::env::temp_dir().join(format!("bayan-filter-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let run = |args: &[&str]| {
            let mut cmd = std::process::Command::new(&git);
            assert!(cmd
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        run(&["init", "-q"]);
        std::fs::write(root.join("f"), "one").unwrap();
        run(&["add", "f"]);
        run(&["config", "filter.x.clean", "echo ran > ran; cat"]);
        std::fs::write(root.join(".gitattributes"), "f filter=x").unwrap();
        std::fs::write(root.join("f"), "two").unwrap();
        let mut panel = SideConfig::default();
        changes(&root, &panel);
        assert_eq!(changed(&root, &panel), None);
        assert!(!root.join("ran").exists());
        // the test can tell: a trusted repository's filter does run
        panel.trust(&root);
        changes(&root, &panel);
        assert!(root.join("ran").exists());
        assert_eq!(changed(&root, &panel), Some(true));

        // Trust in a folder whose `.git` is none does not reach the one above.
        std::fs::remove_file(root.join("ran")).unwrap();
        let inner = root.join("inner");
        std::fs::create_dir_all(inner.join(".git")).unwrap();
        let mut panel = SideConfig::default();
        panel.trust(&inner);
        let (_, rows) = changes(&inner, &panel);
        assert_eq!(rows[0].kind, Kind::Note);
        assert!(!root.join("ran").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_keyboard_keeps_its_tab_when_another_closes() {
        let after = |sel, removed, left| {
            let mut side = Side {
                sel: Some(sel),
                ..Side::default()
            };
            side.tab_removed(removed, left);
            side.sel
        };
        assert_eq!(after(2, 0, 3), Some(1), "a tab before it");
        assert_eq!(after(2, 3, 3), Some(2), "a tab after it");
        assert_eq!(after(3, 3, 3), Some(2), "the last one itself");
    }

    #[test]
    fn a_config_changed_elsewhere_drops_the_old_list() {
        let t = Instant::now();
        let config = |section: &str| SideConfig {
            open: true,
            section: section.into(),
            ..SideConfig::default()
        };
        let mut side = Side {
            rows: vec![Row::note("x")],
            sel: Some(0),
            ..Side::default()
        };
        side.reconfigured(&config("files"), &config("files"), t);
        assert_eq!((side.rows.len(), side.deadline()), (1, None));
        side.reconfigured(&config("files"), &config("changes"), t);
        assert_eq!((side.rows.len(), side.deadline()), (0, Some(t)));
        side.reconfigured(&config("changes"), &SideConfig::default(), t);
        assert_eq!(side.sel, None, "the keys go back to the terminal");
    }

    #[test]
    fn git_status_becomes_a_branch_and_a_letter_per_file() {
        let text = "## main...origin/main [ahead 1]\0 M src/a.rs\0A  new.rs\0?? مجلد/ملف.txt\0R  b.rs\0a.rs\0UU c.rs\0";
        let (branch, rows) = parse_status(Path::new("C:\\r"), text);
        assert_eq!(branch, "main");
        let got: Vec<_> = rows.iter().map(|r| (r.kind, r.name.as_str())).collect();
        assert_eq!(
            got,
            [
                (Kind::Change('M'), "src/a.rs"),
                (Kind::Change('A'), "new.rs"),
                (Kind::Change('U'), "مجلد/ملف.txt"),
                (Kind::Change('R'), "b.rs"),
                (Kind::Change('!'), "c.rs"),
            ]
        );
        assert_eq!(
            parse_status(Path::new("r"), "## No commits yet on dev\0").0,
            "dev"
        );
    }

    #[test]
    fn the_tree_lists_folders_first_and_opens_only_what_was_opened() {
        let root = std::env::temp_dir().join(format!("bayan-side-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Zed").join("deep")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        for file in ["b.txt", "A.txt", "Zed/in.txt"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let list = |open: &HashSet<PathBuf>| {
            let mut rows = Vec::new();
            tree(&root, 0, open, &mut rows);
            rows.iter()
                .map(|r| (r.depth, r.name.clone()))
                .collect::<Vec<_>>()
        };
        let named = |want: &[(i32, &str)]| -> Vec<(i32, String)> {
            want.iter().map(|(d, n)| (*d, n.to_string())).collect()
        };
        assert_eq!(
            list(&HashSet::new()),
            named(&[(0, "Zed"), (0, "A.txt"), (0, "b.txt")])
        );
        assert_eq!(
            list(&HashSet::from([root.join("Zed")])),
            named(&[
                (0, "Zed"),
                (1, "deep"),
                (1, "in.txt"),
                (0, "A.txt"),
                (0, "b.txt")
            ])
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
