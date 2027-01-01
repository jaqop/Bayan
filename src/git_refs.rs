//! The branch beside cmd's prompt, and the ref names Tab completes: what Git
//! keeps in plain files, read as plain files.
//!
//! Git itself is never run and its configuration is never read, because a
//! folder's own configuration can name programs for Git to start and the
//! shell may stand in a folder that came from anywhere. Every path passes the
//! gate of a new tab's folder (`accept_local_cwd`, then `localpath`), so
//! nothing here opens a file on another machine.
//!
//! It all happens on one thread that starts with the first question. A prompt
//! never waits for it: the branch is drawn when the answer comes.
//!
//! The star of a branch with changes is the exception that runs Git. It is
//! the side panel's list (`side::changed`), only in a repository the user let
//! Git read there, on a second thread so that a slow one never holds a Tab.

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::sync::mpsc::Sender;

use crate::localpath::{walk_live, Walk};

const SMALL_FILE: u64 = 4 * 1024;
const MAX_PACKED: u64 = 8 * 1024 * 1024;
/// Loose refs looked at, over all folders.
const MAX_ENTRIES: usize = 20_000;
const MAX_DEPTH: usize = 8;
const SHORT_HASH: usize = 7;

#[derive(Debug)]
pub enum Ask {
    /// The branch for the prompt numbered `prompt` of a pane.
    Head {
        pane: u64,
        prompt: u64,
        folder: String,
        panel: crate::side::SideConfig,
    },
    /// The names Tab may complete in the line `typed`.
    Names {
        pane: u64,
        folder: String,
        typed: String,
        kinds: &'static [Kind],
    },
}

#[derive(Debug)]
pub enum Reply {
    Head {
        pane: u64,
        prompt: u64,
        folder: String,
        label: String,
    },
    /// Has the folder's repository changes? After its `Head`.
    Changed {
        pane: u64,
        folder: String,
        changed: bool,
    },
    Names {
        pane: u64,
        typed: String,
        names: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Branch,
    Tag,
    /// `origin/main`
    RemoteBranch,
    /// `main` of `origin/main`: what `git switch` makes a branch of.
    BranchOfRemote,
    Remote,
}

/// The worker, and the branch last read for each pane.
#[derive(Default)]
pub struct GitRefs {
    worker: Option<Sender<Ask>>,
    heads: HashMap<u64, Head>,
    focused: Option<u64>,
}

#[derive(Default)]
struct Head {
    folder: String,
    label: String,
    /// `label`, with a star when there are changes.
    shown: String,
    changed: bool,
    /// The prompt on screen.
    prompt: u64,
    /// The prompt the label was read for.
    read_for: Option<u64>,
    waiting: bool,
}

impl Head {
    fn show(&mut self) {
        let star = self.changed && !self.label.is_empty();
        self.shown = format!("{}{}", self.label, if star { "*" } else { "" });
    }
}

impl GitRefs {
    /// The branch to draw at this prompt now, and a question to the worker
    /// when the prompt is a new one. The last answer stays on screen
    /// meanwhile, unless the folder changed.
    pub fn branch(
        &mut self,
        pane: u64,
        prompt: u64,
        folder: &str,
        panel: &crate::side::SideConfig,
        start: impl FnOnce() -> Option<Sender<Ask>>,
    ) -> &str {
        if self.heads.get(&pane).is_some_and(|h| h.prompt != prompt) {
            // the command that ended may have changed the branch of others
            self.look_again();
        }
        let head = self.heads.entry(pane).or_default();
        head.prompt = prompt;
        if head.folder != folder {
            head.folder = folder.to_string();
            head.label.clear();
            head.changed = false;
            head.show();
            head.read_for = None;
        }
        if head.changed && panel.trusted.is_empty() {
            head.changed = false;
            head.show();
        }
        // one question per pane at a time, however fast prompts come
        if head.read_for != Some(prompt) && !head.waiting {
            head.waiting = true;
            let folder = folder.to_string();
            let ask = Ask::Head {
                pane,
                prompt,
                folder,
                panel: panel.clone(),
            };
            self.ask(ask, start);
        }
        self.heads.get(&pane).map_or("", |head| &head.shown)
    }

    /// False when the worker could not start.
    pub fn ask(&mut self, ask: Ask, start: impl FnOnce() -> Option<Sender<Ask>>) -> bool {
        if self.worker.is_none() {
            self.worker = start();
        }
        self.worker.as_ref().is_some_and(|tx| tx.send(ask).is_ok())
    }

    /// An answer about a branch came. It is kept only for the folder the
    /// pane is still in; the next frame asks again when it was too late.
    pub fn answered(&mut self, pane: u64, prompt: u64, folder: &str, label: String) {
        if let Some(head) = self.heads.get_mut(&pane) {
            head.waiting = false;
            if head.folder == folder {
                head.read_for = Some(prompt);
                head.label = label;
                head.show();
            }
        }
    }

    /// Git said whether the folder's repository has changes. True when that
    /// shows in the window.
    pub fn changed(&mut self, pane: u64, folder: &str, changed: bool) -> bool {
        let here = self.heads.get_mut(&pane);
        let Some(head) = here.filter(|h| h.folder == folder && h.changed != changed) else {
            return false;
        };
        head.changed = changed;
        head.show();
        true
    }

    /// The pane the keys go to. A new one is read again.
    pub fn focus(&mut self, pane: Option<u64>) {
        if std::mem::replace(&mut self.focused, pane) != pane {
            self.look_again();
        }
    }

    /// The branches on screen may be old: the window has the focus again, or
    /// a command ended in another pane.
    pub fn look_again(&mut self) {
        for head in self.heads.values_mut() {
            head.read_for = None;
        }
    }

    /// Forget the panes that are closed.
    pub fn keep(&mut self, open: impl Fn(u64) -> bool) {
        self.heads.retain(|pane, _| open(*pane));
    }
}

/// The worker, until the window is gone.
pub fn start(send: impl Fn(Reply) -> bool + Clone + Send + 'static) -> Option<Sender<Ask>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let work = move || {
        let mut star = None;
        while let Ok(ask) = rx.recv() {
            let look = match &ask {
                Ask::Head {
                    pane,
                    folder,
                    panel,
                    ..
                } => Some(Look {
                    pane: *pane,
                    folder: folder.clone(),
                    panel: panel.clone(),
                }),
                Ask::Names { .. } => None,
            };
            let reply = answer(ask);
            // only for a folder whose way passed the gate
            let found = matches!(&reply, Reply::Head { label, .. } if !label.is_empty());
            if !send(reply) {
                return;
            }
            if let Some(look) = look.filter(|look| found && !look.panel.trusted.is_empty()) {
                let star = star.get_or_insert_with(|| start_star(send.clone()));
                if let Some(star) = star {
                    let _ = star.send(look);
                }
            }
        }
    };
    let name = "bayan-git-refs".to_string();
    let thread = std::thread::Builder::new().name(name).spawn(work);
    thread.ok().map(|_| tx)
}

/// A folder to look for changes in.
struct Look {
    pane: u64,
    folder: String,
    panel: crate::side::SideConfig,
}

fn start_star(send: impl Fn(Reply) -> bool + Send + 'static) -> Option<Sender<Look>> {
    let (tx, rx) = std::sync::mpsc::channel::<Look>();
    let work = move || {
        while let Ok(first) = rx.recv() {
            // prompts that came while Git ran: the last of each pane is enough
            let mut looks = vec![first];
            for look in rx.try_iter() {
                looks.retain(|old| old.pane != look.pane);
                looks.push(look);
            }
            for Look {
                pane,
                folder,
                panel,
            } in looks
            {
                let changed = crate::side::changed(folder.as_ref(), &panel).unwrap_or(false);
                let reply = Reply::Changed {
                    pane,
                    folder,
                    changed,
                };
                if !send(reply) {
                    return;
                }
            }
        }
    };
    let name = "bayan-git-star".to_string();
    let thread = std::thread::Builder::new().name(name).spawn(work);
    thread.ok().map(|_| tx)
}

fn answer(ask: Ask) -> Reply {
    match ask {
        Ask::Head {
            pane,
            prompt,
            folder,
            ..
        } => Reply::Head {
            pane,
            prompt,
            label: head_label(&folder).unwrap_or_default(),
            folder,
        },
        Ask::Names {
            pane,
            folder,
            typed,
            kinds,
        } => Reply::Names {
            pane,
            typed,
            names: names(&folder, kinds).unwrap_or_default(),
        },
    }
}

fn head_label(folder: &str) -> Option<String> {
    branch_of(&read(&under(&git_dir(folder)?, "HEAD")?, SMALL_FILE)?)
}

/// What a `HEAD` file says: a branch, or the start of a commit id.
fn branch_of(head: &str) -> Option<String> {
    let line = head.lines().next()?.trim();
    if let Some(name) = line.strip_prefix("ref:") {
        let name = name.trim();
        let name = name.strip_prefix("refs/heads/").unwrap_or(name);
        // a repository in the reftable format keeps its HEAD elsewhere
        let fine = !name.is_empty() && !name.ends_with(".invalid");
        let hidden = |c: char| c.is_control() || crate::term::is_invisible(c);
        return (fine && !name.contains(hidden)).then(|| name.to_string());
    }
    (line.len() >= 40 && line.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| line[..SHORT_HASH].to_string())
}

/// `name` under `dir`, when the whole way there is on this machine.
pub(crate) fn under(dir: &str, name: &str) -> Option<String> {
    let path = crate::term::accept_local_cwd(&format!("{}\\{name}", dir.trim_end_matches('\\')))?;
    (walk_live(&path) == Walk::Local).then_some(path)
}

/// A regular file's text, up to `cap` bytes.
pub(crate) fn read(path: &str, cap: u64) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The Git folder of the repository `folder` is in. `.git` is a file in a
/// worktree and in a submodule, with the real place inside.
fn git_dir(folder: &str) -> Option<String> {
    let mut at = crate::term::accept_local_cwd(folder)?;
    loop {
        let dot_git =
            crate::term::accept_local_cwd(&format!("{}\\.git", at.trim_end_matches('\\')))?;
        match walk_live(&dot_git) {
            Walk::Missing => {}
            Walk::NotLocal => return None,
            Walk::Local => {
                if std::path::Path::new(&dot_git).is_dir() {
                    return Some(dot_git);
                }
                let text = read(&dot_git, SMALL_FILE)?;
                return resolve(&at, text.lines().next()?.strip_prefix("gitdir:")?.trim());
            }
        }
        if at.len() <= 3 {
            return None;
        }
        let up = at.rfind('\\')?;
        // `C:\x` goes up to `C:\`, which keeps its slash
        at.truncate(if up == 2 { 3 } else { up });
    }
}

/// A path written in one of Git's files, relative to `base` or whole.
fn resolve(base: &str, path: &str) -> Option<String> {
    let whole = path.as_bytes().get(1) == Some(&b':');
    if whole {
        let path = crate::term::accept_local_cwd(path)?;
        return (walk_live(&path) == Walk::Local).then_some(path);
    }
    under(base, path)
}

/// Loose and packed refs of the kinds asked for, sorted, each once.
fn names(folder: &str, kinds: &[Kind]) -> Option<Vec<String>> {
    let git = git_dir(folder)?;
    // a worktree's refs are those of the repository it belongs to
    let common = under(&git, "commondir")
        .and_then(|file| read(&file, SMALL_FILE))
        .and_then(|text| resolve(&git, text.trim()))
        .unwrap_or(git);
    let mut refs = Vec::new();
    if let Some(top) = under(&common, "refs") {
        let mut left = MAX_ENTRIES;
        loose(std::path::Path::new(&top), "refs", 0, &mut left, &mut refs);
    }
    if let Some(text) = under(&common, "packed-refs").and_then(|f| read(&f, MAX_PACKED)) {
        refs.extend(packed(&text).map(str::to_string));
    }
    let found: BTreeSet<&str> = refs
        .iter()
        .flat_map(|name| kinds.iter().filter_map(|kind| kind.name(name)))
        .filter(|name| typable(name))
        .collect();
    Some(found.into_iter().map(str::to_string).collect())
}

fn loose(dir: &std::path::Path, name: &str, depth: usize, left: &mut usize, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *left == 0 {
            return;
        }
        *left -= 1;
        // the type of a link is neither, so none is followed
        let (Ok(kind), Ok(file)) = (entry.file_type(), entry.file_name().into_string()) else {
            continue;
        };
        let name = format!("{name}/{file}");
        if kind.is_file() && !file.ends_with(".lock") {
            out.push(name);
        } else if kind.is_dir() && depth < MAX_DEPTH {
            loose(&entry.path(), &name, depth + 1, left, out);
        }
    }
}

/// The names in `packed-refs`: `<id> <name>`, with `#` and `^` lines between.
fn packed(text: &str) -> impl Iterator<Item = &str> {
    // the last line may have been cut by the limit
    let whole = text.rfind('\n').map_or("", |end| &text[..end]);
    whole
        .lines()
        .filter(|line| !line.starts_with(['#', '^']))
        .filter_map(|line| Some(line.split_once(' ')?.1.trim()))
}

impl Kind {
    /// What this kind is called in the full name of a ref.
    fn name(self, full: &str) -> Option<&str> {
        let remote = || {
            let name = full.strip_prefix("refs/remotes/")?;
            let (remote, branch) = name.split_once('/')?;
            Some((name, remote, branch))
        };
        match self {
            Self::Branch => full.strip_prefix("refs/heads/"),
            Self::Tag => full.strip_prefix("refs/tags/"),
            Self::Remote => remote().map(|(_, remote, _)| remote),
            Self::RemoteBranch => remote()
                .filter(|(_, _, branch)| *branch != "HEAD")
                .map(|(name, ..)| name),
            Self::BranchOfRemote => remote()
                .filter(|(_, _, branch)| *branch != "HEAD")
                .map(|(.., branch)| branch),
        }
    }
}

/// Git allows `&`, `|` and `%` in a branch name. Such a name typed at a cmd
/// prompt is a second command, so it is never offered.
fn typable(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./@+#".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_is_a_branch_or_a_short_commit_id() {
        let of = |text: &str| branch_of(text);
        assert_eq!(of("ref: refs/heads/main\n").as_deref(), Some("main"));
        assert_eq!(
            of("ref: refs/heads/fix/a-b\r\n").as_deref(),
            Some("fix/a-b")
        );
        let id = "216ec0a1b2c3d4e5f60718293a4b5c6d7e8f9012\n";
        assert_eq!(of(id).as_deref(), Some("216ec0a"));
        for odd in [
            "",
            "ref: ",
            "ref: refs/heads/.invalid\n",
            "216ec0a\n",
            "MZ\u{0}\u{1}",
            "ref: refs/heads/a\u{202e}b\n",
            "ref: refs/heads/a\u{1b}[31mb\n",
        ] {
            assert_eq!(of(odd), None, "{odd:?}");
        }
    }

    #[test]
    fn a_name_that_cmd_would_run_is_not_offered() {
        for good in ["main", "fix/a_b", "v1.2+3", "فرع", "issue#4", "a@b"] {
            assert!(typable(good), "{good}");
        }
        for bad in [
            "a&calc", "a|b", "%PATH%", "a^b", "a\"b", "a b", "-f", "a;b", "(a)", "",
        ] {
            assert!(!typable(bad), "{bad}");
        }
    }

    #[test]
    fn a_packed_file_cut_short_loses_its_last_line_only() {
        let text =
            "# pack-refs with: peeled\naa refs/heads/main\nbb refs/tags/v1\n^cc\ndd refs/heads/hal";
        let names: Vec<_> = packed(text).collect();
        assert_eq!(names, ["refs/heads/main", "refs/tags/v1"]);
    }

    #[test]
    fn a_pane_asks_once_per_prompt_and_drops_a_late_answer() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut git = GitRefs::default();
        let mut panel = crate::side::SideConfig::default();
        panel.trust("C:\\b".as_ref());
        let look = |git: &mut GitRefs, prompt, folder: &str| {
            git.branch(1, prompt, folder, &panel, || Some(tx.clone()))
                .to_string()
        };
        assert_eq!(look(&mut git, 1, "C:\\a"), "");
        assert_eq!(look(&mut git, 1, "C:\\a"), "");
        assert_eq!(look(&mut git, 2, "C:\\a"), "");
        assert_eq!(rx.try_iter().count(), 1, "one question at a time");
        git.answered(1, 1, "C:\\a", "main".into());
        assert_eq!(look(&mut git, 2, "C:\\a"), "main", "kept while it asks");
        assert_eq!(rx.try_iter().count(), 1);
        assert_eq!(look(&mut git, 3, "C:\\b"), "", "another folder");
        git.answered(1, 2, "C:\\a", "main".into());
        assert_eq!(
            look(&mut git, 3, "C:\\b"),
            "",
            "an answer about the old one"
        );
        assert_eq!(rx.try_iter().count(), 1);
        git.answered(1, 3, "C:\\b", "dev".into());
        assert_eq!(look(&mut git, 3, "C:\\b"), "dev");
        assert_eq!(rx.try_iter().count(), 0);
        assert!(!git.changed(1, "C:\\a", true), "another folder");
        assert!(git.changed(1, "C:\\b", true) && !git.changed(1, "C:\\b", true));
        assert_eq!(look(&mut git, 3, "C:\\b"), "dev*");
        assert!(git.changed(1, "C:\\b", false));
        git.changed(1, "C:\\b", true);
        let none = Default::default();
        let shown = git.branch(1, 3, "C:\\b", &none, || None);
        assert_eq!(shown, "dev", "nothing is trusted any more");
        git.focus(Some(2));
        git.focus(Some(2));
        assert_eq!(look(&mut git, 3, "C:\\b"), "dev");
        assert_eq!(rx.try_iter().count(), 1);

        // a command that ends in one pane has the others read again
        git.answered(1, 3, "C:\\b", "dev".into());
        for prompt in [1, 1, 2] {
            git.branch(2, prompt, "C:\\b", &Default::default(), || None);
            git.answered(2, prompt, "C:\\b", "dev".into());
        }
        rx.try_iter().count();
        look(&mut git, 3, "C:\\b");
        assert_eq!(rx.try_iter().count(), 1);
    }

    /// The path gate is Windows', so the rest needs real folders there.
    #[cfg(windows)]
    #[test]
    fn a_repository_is_read_without_git_from_any_folder_in_it() {
        let top = std::env::temp_dir().join(format!("bayan-git-refs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let put = |path: &str, text: &str| {
            let path = top.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let at = |path: &str| top.join(path).to_str().unwrap().to_string();
        put("repo/.git/HEAD", "ref: refs/heads/main\n");
        put("repo/.git/refs/heads/main", "aa\n");
        put("repo/.git/refs/heads/fix/one", "aa\n");
        put("repo/.git/refs/heads/fix/one.lock", "");
        put("repo/.git/refs/remotes/origin/HEAD", "ref: x\n");
        put(
            "repo/.git/packed-refs",
            "# pack-refs\naa refs/heads/main\nbb refs/tags/v1\ncc refs/remotes/origin/dev\n",
        );
        put("repo/src/deep/x.rs", "");
        put("tree/.git", "gitdir: ../repo/.git/worktrees/tree\n");
        put("repo/.git/worktrees/tree/HEAD", "ref: refs/heads/fix/one\n");
        put("repo/.git/worktrees/tree/commondir", "../..\n");
        put("far/.git", "gitdir: //server/share/repo\n");

        assert_eq!(head_label(&at("repo")).as_deref(), Some("main"));
        assert_eq!(head_label(&at("repo\\src\\deep")).as_deref(), Some("main"));
        assert_eq!(head_label(&at("tree")).as_deref(), Some("fix/one"));
        assert_eq!(head_label(&at("far")), None);

        let of = |folder: &str, kinds: &[Kind]| names(&at(folder), kinds).unwrap();
        assert_eq!(of("repo", &[Kind::Branch]), ["fix/one", "main"]);
        assert_eq!(
            of("tree", &[Kind::Branch, Kind::Tag]),
            ["fix/one", "main", "v1"]
        );
        assert_eq!(of("repo\\src", &[Kind::RemoteBranch]), ["origin/dev"]);
        assert_eq!(of("repo", &[Kind::BranchOfRemote]), ["dev"]);
        assert_eq!(of("repo", &[Kind::Remote]), ["origin"]);
        std::fs::remove_dir_all(&top).unwrap();
    }
}
