//! Workspace project search — pure Rust, no external helper binary.
//!
//! Backend: the `ignore` crate's walker (the same one ripgrep uses) plus the
//! `regex` crate already in the tree. Ignore files (`.gitignore`, `.ignore`,
//! the global gitignore, and parent ignore files) are honored even OUTSIDE a
//! git repository (`require_git(false)`), which is the documented policy for
//! this feature. Symlinks are not followed, hidden files are skipped, and
//! file size, recursion depth, and match counts are all bounded.
//!
//! Security: the caller passes a root that already went through
//! [`crate::term::accept_local_cwd`]; [`run`] re-checks it on the worker, so a
//! UNC/SMB path can never reach the walker (no NTLM leak). Hit text is
//! sanitized with [`crate::issues::clean`] — the same control/bidi strip the
//! build-issue capture uses, not a second standard. Hits feed the EXISTING
//! link/editor route (`link.rs`); this module never opens a file itself.
//!
//! Threading: a background thread starts [`workers`] walkers, which share one
//! hit budget and deliver a file's hits as one batch through a sink; the UI
//! thread never blocks on them. Files therefore arrive in no fixed order, but
//! the hits of one file stay together and in line order. A cancel flag stops
//! the walk promptly. M9 (shaped-run cache) and M14 (idle redraw skip)
//! are untouched: the UI redraws only when a batch arrives.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Most hits one search returns.
pub const MAX_HITS: usize = 200;
/// Most matches reported from a single file.
pub const MAX_PER_FILE: usize = 20;
/// Files larger than this are skipped.
pub const MAX_FILESIZE: u64 = 2 * 1024 * 1024;
/// Deepest directory recursion.
pub const MAX_DEPTH: usize = 64;
/// Longest query (matches the palette's 256-char cap).
pub const MAX_QUERY_CHARS: usize = 256;
/// Most threads one search uses, however many the PC has: past this the disk
/// is the limit, and the terminal still has output to read.
const MAX_WORKERS: usize = 8;

/// Threads for a PC with `cores` logical processors: one is left for the
/// window and the PTY readers, and there is always at least one.
fn workers(cores: usize) -> usize {
    cores.saturating_sub(1).clamp(1, MAX_WORKERS)
}

/// One match. `path` is relative to the search root; the caller joins it to
/// the root and routes the absolute path through `link.rs` to open it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column, counted in chars (not bytes), so Arabic lands right.
    pub col: u32,
    /// Sanitized line text (controls and bidi overrides stripped, capped).
    pub text: String,
}

/// How the query is interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Literal substring, case-insensitive.
    Literal,
    /// An explicit regular expression, as written.
    Regex,
    /// Arabic loose matching: tashkeel/tatweel-insensitive, alef/ya/ha
    /// equivalence, and ASCII/Arabic-Indic/Persian digits treated alike.
    ArabicLoose,
}

/// A search request. `root` must already be a local, accepted directory.
#[derive(Clone, Debug)]
pub struct Opts {
    pub root: PathBuf,
    pub pattern: String,
    pub kind: Kind,
    pub max_hits: usize,
}

/// A bounded delivery from the background walk. `done` marks the last batch;
/// `truncated` means a cap stopped the walk early; `error` is a refusal or a
/// bad pattern (the walk produced nothing usable).
#[derive(Clone, Debug)]
pub struct Batch {
    pub hits: Vec<Hit>,
    pub truncated: bool,
    pub done: bool,
    pub error: Option<String>,
}

impl Batch {
    fn error(msg: impl Into<String>) -> Batch {
        Batch {
            hits: Vec::new(),
            truncated: false,
            done: true,
            error: Some(msg.into()),
        }
    }
}

// ---------------------------------------------------------------------------
// Arabic-aware loose pattern. ripgrep/regex compare codepoints; they do not
// know that المَدْرَسَة and المدرسه are the same word to a reader.

const TASHKEEL: &str = "\u{064B}\u{064C}\u{064D}\u{064E}\u{064F}\u{0650}\u{0651}\u{0652}\u{0653}\u{0654}\u{0655}\u{0670}";
const TATWEEL: char = '\u{0640}';

fn is_mark(c: char) -> bool {
    c == TATWEEL || TASHKEEL.contains(c)
}

fn push_literal(out: &mut String, c: char) {
    if "\\.+*?()|[]{}^$#&-~".contains(c) {
        out.push('\\');
    }
    out.push(c);
}

/// The letters people write for one another, as a regex class.
pub fn spellings(c: char) -> Option<&'static str> {
    Some(match c {
        'ا' | 'أ' | 'إ' | 'آ' | 'ٱ' => "[اأإآٱ]",
        'ي' | 'ى' => "[يى]",
        'ه' | 'ة' => "[هة]",
        _ => return None,
    })
}

/// Turn a plain word/phrase into a regex that ignores tashkeel and tatweel
/// and treats alef forms, ya/alef-maqsura, ha/ta-marbuta and Arabic-Indic
/// digits as equivalent. Input diacritics are dropped first. Metacharacters
/// stay literal. The `regex` crate guarantees linear time, so the inserted
/// mark classes cannot backtrack catastrophically.
pub fn arabic_loose_pattern(input: &str) -> String {
    let marks = format!("[{}{}]*", TASHKEEL, TATWEEL);
    let mut out = String::new();
    let mut first = true;
    for c in input.chars().filter(|c| !is_mark(*c)) {
        if !first {
            out.push_str(&marks);
        }
        first = false;
        match c {
            '0'..='9' => {
                let i = c as u32 - '0' as u32;
                let arabic_indic = char::from_u32(0x0660 + i).unwrap();
                let persian = char::from_u32(0x06F0 + i).unwrap();
                out.push_str(&format!("[{}{}{}]", c, arabic_indic, persian));
            }
            _ => match spellings(c) {
                Some(class) => out.push_str(class),
                None => push_literal(&mut out, c),
            },
        }
    }
    out
}

/// Pick the query kind the way the global search picks its mode: an `re:`
/// prefix is an explicit regex; a query carrying Arabic script uses loose
/// matching (so tashkeel and alef/ya/ha variants still match); anything else
/// is a literal substring.
pub fn query_mode(query: &str) -> (String, Kind) {
    if let Some(rest) = query.strip_prefix("re:") {
        return (rest.to_string(), Kind::Regex);
    }
    let arabic = query.chars().any(|c| {
        ('\u{0600}'..='\u{06FF}').contains(&c)
            || ('\u{0750}'..='\u{077F}').contains(&c)
            || ('\u{FB50}'..='\u{FDFF}').contains(&c)
            || ('\u{FE70}'..='\u{FEFF}').contains(&c)
    });
    if arabic {
        (query.to_string(), Kind::ArabicLoose)
    } else {
        (query.to_string(), Kind::Literal)
    }
}

/// Compile the query for the chosen kind. Literal and loose matching are
/// case-insensitive; an explicit regex is taken as written.
pub fn build_regex(pattern: &str, kind: Kind) -> Result<regex::Regex, String> {
    let built = match kind {
        Kind::Literal => regex::RegexBuilder::new(&regex::escape(pattern))
            .case_insensitive(true)
            .build(),
        Kind::ArabicLoose => regex::RegexBuilder::new(&arabic_loose_pattern(pattern))
            .case_insensitive(true)
            .build(),
        Kind::Regex => regex::Regex::new(pattern),
    };
    built.map_err(|e| e.to_string())
}

/// Run a search on a background thread, delivering bounded batches to `sink`.
/// The returned handle is detached: cancellation is cooperative (the flag),
/// and dropping the sink's receiver ends the walk. The UI thread never joins
/// or waits on this thread.
pub fn run(
    o: Opts,
    cancel: Arc<AtomicBool>,
    mut sink: impl FnMut(Batch) + Send + 'static,
) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("bayan-project-search".into())
        .spawn(move || {
            walk(&o, &cancel, &mut sink);
        })
        .ok()
}

/// Does no ignore file of `dir` lead off this machine? Reads the links, never
/// what they point at.
fn ignore_files_are_local(dir: &Path) -> bool {
    [".gitignore", ".ignore"].iter().all(|name| {
        let file = dir.join(name);
        let linked = file
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink());
        !linked
            || file
                .to_str()
                .is_some_and(|p| crate::localpath::walk_live(p) == crate::localpath::Walk::Local)
    })
}

fn walk(o: &Opts, cancel: &AtomicBool, sink: &mut (impl FnMut(Batch) + Send)) {
    // Re-gate the root on the worker: a UNC/SMB path must never reach the
    // walker. accept_local_cwd rejects UNC, device, and non-drive paths.
    let root_str = match o.root.to_str() {
        Some(s) => s,
        None => {
            sink(Batch::error("the search root is not valid text"));
            return;
        }
    };
    let Some(norm) = crate::term::accept_local_cwd(root_str) else {
        sink(Batch::error("the search root is not a local folder"));
        return;
    };
    // Re-check the live path, not just the string: a cwd swapped to a link
    // after the palette opened must not reach the walker — the root link
    // would be followed, and a UNC target would connect (NTLM leak).
    if !crate::term::usable_spawn_dir(&norm) {
        sink(Batch::error("the search root is not a usable local folder"));
        return;
    }
    let root = PathBuf::from(norm);
    let query: String = o.pattern.chars().take(MAX_QUERY_CHARS).collect();
    if query.trim().is_empty() {
        sink(Batch {
            hits: Vec::new(),
            truncated: false,
            done: true,
            error: None,
        });
        return;
    }
    let re = match build_regex(&query, o.kind) {
        Ok(re) => re,
        Err(e) => {
            sink(Batch::error(e));
            return;
        }
    };
    let max_hits = o.max_hits.min(MAX_HITS);

    let mut walker = ignore::WalkBuilder::new(&root);
    // D2: honor ignore files even outside a git repository.
    walker.require_git(false);
    // `.git/info/exclude` is not read. The crate finds it through a `.git`
    // that may be a file, and opens whatever path that file names.
    walker.git_exclude(false);
    // It opens ignore files through links too, so a link has to end on a
    // local drive: a folder with another one is passed over, and one at the
    // top or above it turns ignore files off.
    if !root.ancestors().all(ignore_files_are_local) {
        walker.ignore(false).git_ignore(false).parents(false);
    }
    walker.filter_entry(|entry| {
        !entry.file_type().is_some_and(|t| t.is_dir())
            || entry.depth() == 0
            || ignore_files_are_local(entry.path())
    });
    walker.hidden(true);
    walker.follow_links(false);
    walker.max_filesize(Some(MAX_FILESIZE));
    walker.max_depth(Some(MAX_DEPTH));
    walker.threads(workers(
        std::thread::available_parallelism().map_or(1, |n| n.get()),
    ));

    let shared = Mutex::new(Shared {
        sink,
        left: max_hits,
        truncated: false,
    });
    walker.build_parallel().run(|| {
        // The buffer lives as long as its walker, so a big tree costs one
        // allocation per thread rather than one per file.
        let mut buf: Vec<u8> = Vec::new();
        let (re, root, shared) = (&re, &root, &shared);
        Box::new(move |entry| {
            if cancel.load(Ordering::Relaxed) {
                lock(shared).truncated = true;
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return ignore::WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            let Some(text) = read_text(path, &mut buf) else {
                return ignore::WalkState::Continue;
            };
            let rel = path.strip_prefix(root).unwrap_or(path);
            let hits = file_hits(text, re, o.kind, rel);
            if hits.is_empty() {
                return ignore::WalkState::Continue;
            }
            lock(shared).deliver(hits, cancel)
        })
    });

    let end = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    (end.sink)(Batch {
        hits: Vec::new(),
        truncated: end.truncated,
        done: true,
        error: None,
    });
}

/// What the walkers share: the way out, and how many hits are still wanted.
struct Shared<'a, S> {
    sink: &'a mut S,
    left: usize,
    truncated: bool,
}

impl<S: FnMut(Batch)> Shared<'_, S> {
    /// Hand one file's hits over, cut to what the search still wants.
    fn deliver(&mut self, mut hits: Vec<Hit>, cancel: &AtomicBool) -> ignore::WalkState {
        // Another walker may have used the last of the budget, or the user
        // may have moved on, while this file was being read.
        if self.left == 0 || cancel.load(Ordering::Relaxed) {
            self.truncated = true;
            return ignore::WalkState::Quit;
        }
        hits.truncate(self.left);
        self.left -= hits.len();
        (self.sink)(Batch {
            hits,
            truncated: false,
            done: false,
            error: None,
        });
        if self.left == 0 {
            self.truncated = true;
            return ignore::WalkState::Quit;
        }
        ignore::WalkState::Continue
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The searchable part of a file: all of it, or the whole lines before the
/// first one that is not UTF-8. `None` for a file that cannot be read.
fn read_text<'b>(path: &Path, buf: &'b mut Vec<u8>) -> Option<&'b str> {
    buf.clear();
    let file = std::fs::File::open(path).ok()?;
    // The walker filtered on size, but the file may have grown since.
    file.take(MAX_FILESIZE).read_to_end(buf).ok()?;
    match std::str::from_utf8(buf) {
        Ok(text) => Some(text),
        Err(e) => {
            let valid = &buf[..e.valid_up_to()];
            let whole_lines = memchr::memrchr(b'\n', valid).map_or(0, |p| p + 1);
            std::str::from_utf8(&valid[..whole_lines]).ok()
        }
    }
}

/// The matches in one file's text, at most [`MAX_PER_FILE`].
///
/// A literal or loose pattern cannot match a line break, so the whole text is
/// one search and only a line with a match is looked at. A user's regex may
/// use `^`, `$` or `\s`, which mean something else across lines, so it still
/// runs a line at a time.
fn file_hits(text: &str, re: &regex::Regex, kind: Kind, rel: &Path) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut push = |line: &str, line_no: u32, at: usize| {
        hits.push(Hit {
            path: rel.to_path_buf(),
            line: line_no,
            col: line[..at].chars().count() as u32 + 1,
            text: crate::issues::clean(line),
        });
        hits.len() < MAX_PER_FILE
    };
    if kind == Kind::Regex {
        // `lines`: `$` is the end of the text a reader sees
        for (i, line) in text.lines().enumerate() {
            for m in re.find_iter(line) {
                if !push(line, i as u32 + 1, m.start()) {
                    return hits;
                }
            }
        }
        return hits;
    }
    let bytes = text.as_bytes();
    let (mut line_no, mut line_start) = (1u32, 0usize);
    for m in re.find_iter(text) {
        let between = &bytes[line_start..m.start()];
        if let Some(last) = memchr::memrchr(b'\n', between) {
            line_no += memchr::memchr_iter(b'\n', between).count() as u32;
            line_start += last + 1;
        }
        let line_end =
            memchr::memchr(b'\n', &bytes[m.start()..]).map_or(text.len(), |p| m.start() + p + 1);
        if !push(&text[line_start..line_end], line_no, m.start() - line_start) {
            break;
        }
    }
    hits
}

/// Is this root usable for a search? The palette uses it to decide whether
/// to offer the mode at all; `run` re-checks on the worker.
pub fn root_ok(root: &Path) -> bool {
    root.to_str()
        .and_then(crate::term::accept_local_cwd)
        .map(|s| crate::term::usable_spawn_dir(&s))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn collect(o: Opts, cancel: Arc<AtomicBool>) -> Vec<Batch> {
        let (tx, rx) = mpsc::channel();
        let handle = run(o, cancel, move |b| {
            let _ = tx.send(b);
        });
        let mut out = Vec::new();
        while let Ok(b) = rx.recv() {
            let done = b.done;
            out.push(b);
            if done {
                break;
            }
        }
        if let Some(h) = handle {
            let _ = h.join();
        }
        out
    }

    fn hits(batches: &[Batch]) -> Vec<Hit> {
        batches.iter().flat_map(|b| b.hits.clone()).collect()
    }

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bayan_ps_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Plant a junction (mount-point reparse) at `link` aimed at `target`.
    /// Junctions need no privilege, and the target is stored, never opened —
    /// a UNC target plants safely without touching the share.
    #[cfg(windows)]
    fn plant_junction(link: &Path, target: &str) {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::IO::DeviceIoControl;
        const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
        const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
        fn wide(s: &str) -> Vec<u16> {
            std::ffi::OsStr::new(s)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        }
        let sub = wide(&if let Some(rest) = target.strip_prefix(r"\\") {
            format!(r"\??\UNC\{rest}")
        } else {
            format!(r"\??\{target}")
        });
        let print = wide(target);
        let sub_bytes = (sub.len() - 1) * 2;
        let print_bytes = (print.len() - 1) * 2;
        // REPARSE_DATA_BUFFER: tag, data length, reserved, then the
        // substitute/print offset+length pairs, then the two names.
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
        buf.extend_from_slice(&((8 + sub_bytes + 2 + print_bytes + 2) as u16).to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(sub_bytes as u16).to_le_bytes());
        buf.extend_from_slice(&((sub_bytes + 2) as u16).to_le_bytes());
        buf.extend_from_slice(&(print_bytes as u16).to_le_bytes());
        for w in &sub[..sub.len() - 1] {
            buf.extend_from_slice(&w.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
        for w in &print[..print.len() - 1] {
            buf.extend_from_slice(&w.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
        std::fs::create_dir_all(link).unwrap();
        let w = wide(&link.to_string_lossy());
        // SAFETY: `w` is NUL-terminated; the handle is closed exactly once.
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(h, INVALID_HANDLE_VALUE, "open the junction directory");
        let mut got = 0u32;
        // SAFETY: `h` is live until CloseHandle; `buf` carries its own length.
        let ok = unsafe {
            DeviceIoControl(
                h,
                FSCTL_SET_REPARSE_POINT,
                buf.as_ptr().cast(),
                buf.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        // SAFETY: `h` came from CreateFileW and is closed exactly once.
        unsafe { CloseHandle(h) };
        assert_ne!(ok, 0, "plant the junction");
    }

    #[test]
    fn a_folder_brings_no_ignore_rules_from_outside() {
        let root = temp_root("outside-rules");
        let other = temp_root("outside-rules-other");
        std::fs::create_dir_all(other.join("info")).unwrap();
        std::fs::write(other.join("commondir"), ".").unwrap();
        std::fs::write(other.join("info/exclude"), "note.txt\n").unwrap();
        std::fs::write(root.join("note.txt"), "needle\n").unwrap();
        std::fs::write(root.join(".git"), format!("gitdir: {}\n", other.display())).unwrap();
        let o = Opts {
            root: root.clone(),
            pattern: "needle".into(),
            kind: Kind::Literal,
            max_hits: 50,
        };
        let h = hits(&collect(o, Arc::new(AtomicBool::new(false))));
        assert_eq!(h.len(), 1, "{h:?}");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[cfg(windows)]
    #[test]
    fn a_root_junction_off_the_machine_is_refused_on_the_worker() {
        let root = temp_root("junction");
        let link = root.join("proj");
        plant_junction(&link, r"\\server\share");
        assert!(!root_ok(&link));
        let o = Opts {
            root: link.clone(),
            pattern: "hello".into(),
            kind: Kind::Literal,
            max_hits: MAX_HITS,
        };
        let batches = collect(o, Arc::new(AtomicBool::new(false)));
        assert!(hits(&batches).is_empty());
        assert!(batches.last().unwrap().error.is_some());
        // remove the link itself, never the (nonexistent) target
        std::fs::remove_dir(&link).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn arabic_loose_matches_variants() {
        let re = regex::Regex::new(&arabic_loose_pattern("المدرسة")).unwrap();
        assert!(re.is_match("ذهبت إلى المَدْرَسَة اليوم"));
        assert!(re.is_match("المدرســه"));
        assert!(!re.is_match("المكتبة"));
        let re = regex::Regex::new(&arabic_loose_pattern("أحمد")).unwrap();
        assert!(re.is_match("احمد") && re.is_match("إحمد") && re.is_match("أَحْمَد"));
        let re = regex::Regex::new(&arabic_loose_pattern("2026")).unwrap();
        assert!(re.is_match("٢٠٢٦") && re.is_match("2026") && re.is_match("۲۰۲۶"));
        let re = regex::Regex::new(&arabic_loose_pattern("a.b")).unwrap();
        assert!(re.is_match("a.b") && !re.is_match("axb"));
    }

    #[test]
    fn literal_escapes_metacharacters() {
        let re = build_regex("a.b", Kind::Literal).unwrap();
        assert!(re.is_match("a.b") && !re.is_match("axb"));
        assert!(build_regex("(", Kind::Regex).is_err());
    }

    #[test]
    fn honors_gitignore_outside_a_git_repo() {
        let root = temp_root("ignore");
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(root.join("ignored.txt"), "hello\n").unwrap();
        std::fs::write(root.join("visible.txt"), "hello\n").unwrap();
        let o = Opts {
            root: root.clone(),
            pattern: "hello".into(),
            kind: Kind::Literal,
            max_hits: 50,
        };
        let h = hits(&collect(o, Arc::new(AtomicBool::new(false))));
        assert_eq!(h.len(), 1, "{h:?}");
        assert_eq!(h[0].path, PathBuf::from("visible.txt"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_hidden_files() {
        let root = temp_root("hidden");
        std::fs::write(root.join(".secret.txt"), "hello\n").unwrap();
        std::fs::write(root.join("open.txt"), "hello\n").unwrap();
        let o = Opts {
            root: root.clone(),
            pattern: "hello".into(),
            kind: Kind::Literal,
            max_hits: 50,
        };
        let h = hits(&collect(o, Arc::new(AtomicBool::new(false))));
        assert_eq!(h.len(), 1, "{h:?}");
        assert_eq!(h[0].path, PathBuf::from("open.txt"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn caps_hits_and_flags_truncation() {
        let root = temp_root("cap");
        std::fs::write(root.join("a.txt"), "x\nx\nx\nx\n").unwrap();
        let o = Opts {
            root: root.clone(),
            pattern: "x".into(),
            kind: Kind::Literal,
            max_hits: 1,
        };
        let b = collect(o, Arc::new(AtomicBool::new(false)));
        assert_eq!(hits(&b).len(), 1);
        assert!(b.last().unwrap().truncated);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn arabic_column_is_in_chars() {
        let root = temp_root("col");
        std::fs::write(root.join("a.txt"), "مرحبا foo\n").unwrap();
        let o = Opts {
            root: root.clone(),
            pattern: "foo".into(),
            kind: Kind::Literal,
            max_hits: 50,
        };
        let h = hits(&collect(o, Arc::new(AtomicBool::new(false))));
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].col, 7); // 5 letters + space = 6 chars before
        assert_eq!(h[0].line, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn loose_search_finds_the_diacritised_word() {
        let root = temp_root("loose");
        std::fs::write(root.join("a.txt"), "ذهبت إلى المَدْرَسَة اليوم\n").unwrap();
        let o = Opts {
            root: root.clone(),
            pattern: "المدرسه".into(),
            kind: Kind::ArabicLoose,
            max_hits: 50,
        };
        let h = hits(&collect(o, Arc::new(AtomicBool::new(false))));
        assert_eq!(h.len(), 1, "{h:?}");
        assert_eq!(h[0].line, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn one_worker_is_left_out_and_the_count_is_bounded() {
        assert_eq!([0, 1, 2, 4, 8, 64].map(workers), [1, 1, 1, 3, 7, 8]);
    }

    /// The whole-text search must report what a line-at-a-time one does.
    #[test]
    fn whole_text_search_matches_the_line_at_a_time_one() {
        let text = "x\n\nمرحبا foo Foo\r\n  bar\nfoo\nno newline foo";
        let rel = Path::new("a.txt");
        let re = build_regex("foo", Kind::Literal).unwrap();
        let whole = file_hits(text, &re, Kind::Literal, rel);
        assert_eq!(whole, file_hits(text, &re, Kind::Regex, rel));
        let at: Vec<_> = whole.iter().map(|h| (h.line, h.col)).collect();
        assert_eq!(at, [(3, 7), (3, 11), (5, 1), (6, 12)]);
        assert_eq!(whole[2].text, "foo");
    }

    #[test]
    fn a_regex_stays_inside_its_line() {
        let re = build_regex(r"^b.*b$", Kind::Regex).unwrap();
        let h = file_hits("a\nb-b\r\nc\n", &re, Kind::Regex, Path::new("a"));
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].line, h[0].col), (2, 1));
    }

    #[test]
    fn a_file_gives_a_bounded_number_of_hits() {
        let re = build_regex("x", Kind::Literal).unwrap();
        let text = "x x\n".repeat(MAX_PER_FILE);
        let h = file_hits(&text, &re, Kind::Literal, Path::new("a"));
        assert_eq!(h.len(), MAX_PER_FILE);
    }

    #[test]
    fn text_after_the_first_invalid_line_is_not_searched() {
        let root = temp_root("invalid");
        let path = root.join("a.bin");
        std::fs::write(&path, b"one\ntwo\nth\xffree\nfour\n").unwrap();
        let mut buf = Vec::new();
        assert_eq!(read_text(&path, &mut buf), Some("one\ntwo\n"));
        std::fs::write(&path, b"\xff").unwrap();
        assert_eq!(read_text(&path, &mut buf), Some(""));
        assert_eq!(read_text(&root.join("missing"), &mut buf), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Several walkers, one budget: never a hit over the cap, a file's hits
    /// together, and exactly one last batch.
    #[test]
    fn a_tree_of_many_files_respects_the_shared_cap() {
        let root = temp_root("many");
        for d in 0..8 {
            let dir = root.join(format!("d{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..10 {
                std::fs::write(dir.join(format!("f{f}.txt")), "hit\nhit\n").unwrap();
            }
        }
        let search = |max_hits| {
            let o = Opts {
                root: root.clone(),
                pattern: "hit".into(),
                kind: Kind::Literal,
                max_hits,
            };
            collect(o, Arc::new(AtomicBool::new(false)))
        };
        let all = search(MAX_HITS);
        assert_eq!(hits(&all).len(), 160);
        assert!(!all.last().unwrap().truncated);
        assert!(hits(&all).chunks(2).all(|c| c[0].path == c[1].path));
        let capped = search(33);
        assert_eq!(hits(&capped).len(), 33);
        assert!(capped.last().unwrap().truncated);
        assert_eq!(capped.iter().filter(|b| b.done).count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `BAYAN_SEARCH_ROOT=<folder> cargo test --release -- --ignored
    /// measure_project_search --nocapture`: time to search a real tree.
    #[test]
    #[ignore = "measurement"]
    fn measure_project_search() {
        let Some(root) = std::env::var_os("BAYAN_SEARCH_ROOT").map(PathBuf::from) else {
            return;
        };
        for pattern in ["no_such_word_zq", "main"] {
            let o = Opts {
                root: root.clone(),
                pattern: pattern.into(),
                kind: Kind::Literal,
                max_hits: MAX_HITS,
            };
            let t = std::time::Instant::now();
            let found = hits(&collect(o, Arc::new(AtomicBool::new(false)))).len();
            println!("{pattern}: {found} hits in {:?}", t.elapsed());
        }
    }

    #[test]
    fn cancel_before_start_yields_no_hits() {
        let root = temp_root("cancel");
        std::fs::write(root.join("a.txt"), "hello\n").unwrap();
        let o = Opts {
            root: root.clone(),
            pattern: "hello".into(),
            kind: Kind::Literal,
            max_hits: 50,
        };
        let b = collect(o, Arc::new(AtomicBool::new(true)));
        assert!(hits(&b).is_empty());
        assert!(b.last().unwrap().done);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unc_root_is_refused() {
        let o = Opts {
            root: PathBuf::from(r"\\server\share"),
            pattern: "hello".into(),
            kind: Kind::Literal,
            max_hits: 50,
        };
        let b = collect(o, Arc::new(AtomicBool::new(false)));
        assert!(b.last().unwrap().error.is_some());
        assert!(hits(&b).is_empty());
    }

    #[test]
    fn empty_query_is_a_clean_no_op() {
        let root = temp_root("empty");
        std::fs::write(root.join("a.txt"), "hello\n").unwrap();
        let o = Opts {
            root: root.clone(),
            pattern: "   ".into(),
            kind: Kind::Literal,
            max_hits: 50,
        };
        let b = collect(o, Arc::new(AtomicBool::new(false)));
        assert!(hits(&b).is_empty());
        assert!(b.last().unwrap().done && b.last().unwrap().error.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
