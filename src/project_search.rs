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
//! Threading: the walk runs on a background thread and delivers bounded
//! batches through a sink; the UI thread never blocks on it. A cancel flag
//! stops the walk promptly. M9 (shaped-run cache) and M14 (idle redraw skip)
//! are untouched: the UI redraws only when a batch arrives.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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
/// Hits delivered per batch before the sink is called.
const FLUSH: usize = 16;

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
            'ا' | 'أ' | 'إ' | 'آ' | 'ٱ' => out.push_str("[اأإآٱ]"),
            'ي' | 'ى' => out.push_str("[يى]"),
            'ه' | 'ة' => out.push_str("[هة]"),
            '0'..='9' => {
                let i = c as u32 - '0' as u32;
                let arabic_indic = char::from_u32(0x0660 + i).unwrap();
                let persian = char::from_u32(0x06F0 + i).unwrap();
                out.push_str(&format!("[{}{}{}]", c, arabic_indic, persian));
            }
            _ => push_literal(&mut out, c),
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

fn walk(o: &Opts, cancel: &AtomicBool, sink: &mut impl FnMut(Batch)) {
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
    walker.hidden(true);
    walker.follow_links(false);
    walker.max_filesize(Some(MAX_FILESIZE));
    walker.max_depth(Some(MAX_DEPTH));

    let mut pending: Vec<Hit> = Vec::new();
    let mut total = 0usize;
    let mut truncated = false;
    let mut line = String::new();

    'entries: for entry in walker.build() {
        if cancel.load(Ordering::Relaxed) {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let rel = path.strip_prefix(&root).unwrap_or(path).to_path_buf();
        let mut reader = std::io::BufReader::new(file);
        let mut line_no: u32 = 0;
        let mut in_file = 0usize;
        loop {
            if cancel.load(Ordering::Relaxed) {
                truncated = true;
                break 'entries;
            }
            line.clear();
            match std::io::BufRead::read_line(&mut reader, &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            line_no = line_no.saturating_add(1);
            for m in re.find_iter(&line) {
                let col = line
                    .get(..m.start())
                    .map(|p| p.chars().count())
                    .unwrap_or(0) as u32
                    + 1;
                pending.push(Hit {
                    path: rel.clone(),
                    line: line_no,
                    col,
                    text: crate::issues::clean(&line),
                });
                total += 1;
                in_file += 1;
                if pending.len() >= FLUSH {
                    sink(Batch {
                        hits: std::mem::take(&mut pending),
                        truncated: false,
                        done: false,
                        error: None,
                    });
                }
                if total >= max_hits {
                    truncated = true;
                    break 'entries;
                }
                if in_file >= MAX_PER_FILE {
                    break;
                }
            }
        }
    }

    sink(Batch {
        hits: pending,
        truncated,
        done: true,
        error: None,
    });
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
