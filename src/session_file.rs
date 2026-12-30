//! `session.json` when more than one window is open. The file holds one entry
//! per window: the last to save on top, where a file from before this had its
//! only one, and the others under `others`. A window writes its own entry and
//! keeps the rest, so the last to close no longer wipes the tabs of the one
//! closed before it. A start takes the entries whose window has ended.
use crate::{SavedState, SavedTab};
use std::path::Path;

/// Entries of other windows the file keeps, newest first.
const MAX_OTHERS: usize = 32;

/// This window's place in the file.
pub struct Window {
    id: String,
    /// entries that are not carried on: taken by this window at its start, or
    /// left from an earlier run while restoring tabs is off
    done_with: Vec<Option<String>>,
    /// says "still open" to other windows for as long as it is held
    mark: Option<os::Mutex>,
}

impl Window {
    pub fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Self {
            id: format!("{:x}-{nanos:x}", std::process::id()),
            done_with: Vec::new(),
            mark: None,
        }
    }

    fn hold_mark(&mut self) {
        if self.mark.is_none() {
            self.mark = os::Mutex::new(&mark_name(&self.id));
        }
    }

    /// The window is closing: a start right after this may take its tabs,
    /// even while the process is still ending.
    pub fn let_go(&mut self) {
        self.mark = None;
    }

    /// Write this window's tabs, and keep those of the others.
    pub fn save(&mut self, path: &Path, mine: SavedState) -> std::io::Result<()> {
        self.hold_mark();
        let _turn = os::turn();
        self.write(path, mine, is_open)
    }

    fn write(
        &self,
        path: &Path,
        mut mine: SavedState,
        open: impl Fn(&str) -> bool,
    ) -> std::io::Result<()> {
        mine.window_id = Some(self.id.clone());
        let others = read(path)
            .into_iter()
            .filter(|e| e.window_id != mine.window_id && !self.done_with.contains(&e.window_id))
            .collect();
        mine.others = without_repeats(&mine.tabs, others, open);
        let json = serde_json::to_vec_pretty(&mine).map_err(std::io::Error::other)?;
        crate::persist::write(path, &json)
    }

    /// Is there a tab to bring back that no open window has?
    pub fn has_waiting(path: &Path) -> bool {
        read(path).iter().any(|e| !is_open_entry(e, is_open))
    }

    /// The tabs of every window that has ended, as one window. The file says
    /// at once that they are this window's, so another start leaves them.
    pub fn take(&mut self, path: &Path) -> Option<SavedState> {
        self.hold_mark();
        let _turn = os::turn();
        self.take_with(path, is_open)
    }

    fn take_with(&mut self, path: &Path, open: impl Fn(&str) -> bool) -> Option<SavedState> {
        let mut ended = read(path).into_iter().filter(|e| !is_open_entry(e, &open));
        let mut all = ended.next()?;
        self.done_with.push(all.window_id.take());
        for entry in ended {
            self.done_with.push(entry.window_id.clone());
            join(&mut all, entry);
        }
        if all.tabs.len() > crate::MAX_RESTORED_TABS {
            // the next save writes only the tabs that came back
            let _ = std::fs::copy(path, path.with_extension("json.bak"));
        }
        // a failure here costs nothing: the file still has every entry
        let _ = self.write(path, all.clone(), &open);
        Some(all)
    }

    /// Restoring tabs is off: what an earlier run left goes with the next
    /// save, as it did when the file had one entry.
    pub fn drop_ended(&mut self, path: &Path) {
        self.done_with.extend(
            read(path)
                .into_iter()
                .filter(|e| !is_open_entry(e, is_open))
                .map(|e| e.window_id),
        );
    }
}

/// Every entry that has tabs, the last saved first.
fn read(path: &Path) -> Vec<SavedState> {
    let Some(mut first) = crate::read_state(path) else {
        return Vec::new();
    };
    let others = std::mem::take(&mut first.others);
    std::iter::once(first)
        .chain(others)
        .filter(|e| !e.tabs.is_empty())
        .collect()
}

fn is_open_entry(entry: &SavedState, open: impl Fn(&str) -> bool) -> bool {
    entry.window_id.as_deref().is_some_and(open)
}

/// The others as the file keeps them. A window opened for a moment leaves one
/// plain tab in the usual folder: of those that have ended, a tab like one
/// already kept is dropped, so ten such windows do not come back as ten tabs.
fn without_repeats(
    mine: &[SavedTab],
    others: Vec<SavedState>,
    open: impl Fn(&str) -> bool,
) -> Vec<SavedState> {
    let mut seen: Vec<SavedTab> = mine.to_vec();
    let mut kept = Vec::new();
    for mut entry in others.into_iter().take(MAX_OTHERS) {
        entry.others = Vec::new();
        if !is_open_entry(&entry, &open) {
            entry.tabs.retain(|t| {
                let plain = t.cwds.len() <= 1 && t.name.is_none() && t.color.is_none();
                !(plain
                    && seen
                        .iter()
                        .any(|s| s.cwds == t.cwds && s.shells == t.shells))
            });
        }
        if !entry.tabs.is_empty() {
            seen.extend(entry.tabs.iter().cloned());
            kept.push(entry);
        }
    }
    kept
}

/// Put another window's tabs after these. Its unnamed only group joins the
/// first one, and a group of the same name joins that; the rest are added.
fn join(all: &mut SavedState, other: SavedState) {
    if all.groups.is_empty() {
        all.groups.push(None);
    }
    let one = other.groups.len() <= 1;
    let mut places = Vec::new();
    for name in &other.groups {
        let same = match name {
            Some(_) => all.groups.iter().position(|g| g == name),
            None => one.then_some(0),
        };
        places.push(same.unwrap_or_else(|| {
            all.groups.push(name.clone());
            all.groups.len() - 1
        }));
    }
    all.tabs.extend(other.tabs.into_iter().map(|mut t| {
        t.group = places.get(t.group).or(places.first()).copied().unwrap_or(0);
        t
    }));
}

fn mark_name(id: &str) -> String {
    format!("Local\\Bayan.window.{id}")
}

/// Is the window that wrote this entry still running? Asked of a named object
/// that ends with its process, not of a process id, which Windows gives again.
fn is_open(id: &str) -> bool {
    id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && os::exists(&mark_name(id))
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, OpenMutexW, ReleaseMutex, WaitForSingleObject, SYNCHRONIZATION_SYNCHRONIZE,
    };

    fn wide(name: &str) -> Vec<u16> {
        name.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A named mutex, closed when dropped.
    pub struct Mutex(HANDLE);

    impl Mutex {
        pub fn new(name: &str) -> Option<Self> {
            let name = wide(name);
            // SAFETY: `name` is zero-terminated and outlives the call; null
            // attributes mean the default security of this user.
            let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            (!handle.is_null()).then_some(Self(handle))
        }
    }

    impl Drop for Mutex {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateMutexW and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn exists(name: &str) -> bool {
        let name = wide(name);
        // SAFETY: zero-terminated name; the handle is closed at once.
        unsafe {
            let handle = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
            if handle.is_null() {
                return false;
            }
            CloseHandle(handle);
            true
        }
    }

    pub struct Turn(Mutex);

    impl Drop for Turn {
        fn drop(&mut self) {
            // SAFETY: this thread owns the mutex: `turn` waited for it.
            unsafe { ReleaseMutex(self.0 .0) };
        }
    }

    /// One window at a time reads the file and writes it back. A window that
    /// hangs must not hang this one: after a second it goes on without.
    pub fn turn() -> Option<Turn> {
        let mutex = Mutex::new("Local\\Bayan.session.json")?;
        // SAFETY: a live mutex handle.
        let got = unsafe { WaitForSingleObject(mutex.0, 1000) };
        matches!(got, WAIT_OBJECT_0 | WAIT_ABANDONED).then_some(Turn(mutex))
    }
}

#[cfg(not(windows))]
mod os {
    pub struct Mutex;

    impl Mutex {
        pub fn new(_name: &str) -> Option<Self> {
            None
        }
    }

    pub fn exists(_name: &str) -> bool {
        false
    }

    pub fn turn() -> Option<Mutex> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(folders: &[&str], groups: &[Option<&str>]) -> SavedState {
        let tabs: Vec<_> = folders
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let group = i.min(groups.len().saturating_sub(1));
                format!(r#"{{"cwds":["{f}"],"group":{group}}}"#)
            })
            .collect();
        let json = format!(
            r#"{{"tabs":[{}],"active":0,"groups":{}}}"#,
            tabs.join(","),
            serde_json::to_string(groups).unwrap()
        );
        crate::parse_state(&json).unwrap()
    }

    fn folders(s: &SavedState) -> Vec<&str> {
        s.tabs
            .iter()
            .map(|t| t.cwds[0].as_deref().unwrap())
            .collect()
    }

    fn file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bayan-session-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("session.json")
    }

    #[test]
    fn the_last_window_to_close_keeps_the_tabs_of_the_other() {
        let path = file("both");
        let (mut a, mut b) = (Window::new(), Window::new());
        assert_ne!(a.id, b.id);
        a.save(&path, state(&["a1", "a2"], &[])).unwrap();
        a.let_go();
        b.save(&path, state(&["b1"], &[])).unwrap();
        // the top entry reads as the whole file did before
        assert_eq!(folders(&crate::read_state(&path).unwrap()), ["b1"]);
        b.save(&path, state(&["b1", "b2"], &[])).unwrap();
        b.let_go();

        let mut next = Window::new();
        assert_eq!(
            folders(&next.take(&path).unwrap()),
            ["b1", "b2", "a1", "a2"]
        );
        // taken once: they are this window's now, and one that closes tabs
        // does not get them back from the old entries
        next.save(&path, state(&["b2"], &[])).unwrap();
        next.let_go();
        assert_eq!(folders(&Window::new().take(&path).unwrap()), ["b2"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn a_start_leaves_the_tabs_of_an_open_window() {
        let path = file("open");
        let mut a = Window::new();
        a.save(&path, state(&["a"], &[])).unwrap();
        assert!(!Window::has_waiting(&path));
        assert!(Window::new().take(&path).is_none());
        a.let_go();
        assert!(Window::has_waiting(&path));
        assert!(Window::new().take(&path).is_some());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn with_restoring_off_an_earlier_run_does_not_pile_up() {
        let path = file("off");
        std::fs::write(&path, r#"{"tabs":[{"cwds":["old"]}],"active":0}"#).unwrap();
        let mut w = Window::new();
        w.drop_ended(&path);
        w.save(&path, state(&["new"], &[])).unwrap();
        w.let_go();
        assert_eq!(folders(&Window::new().take(&path).unwrap()), ["new"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_window_opened_for_a_moment_leaves_no_second_plain_tab() {
        let ended = |_: &str| false;
        let kept = without_repeats(
            &state(&["home"], &[]).tabs,
            vec![
                state(&["home"], &[]),
                state(&["home", "work"], &[]),
                state(&["work"], &[]),
            ],
            ended,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(folders(&kept[0]), ["work"]);
        // an open window's entry is its own to change
        let mut open = state(&["home"], &[]);
        open.window_id = Some("x".into());
        assert_eq!(
            without_repeats(&state(&["home"], &[]).tabs, vec![open], |_| true).len(),
            1
        );
    }

    #[test]
    fn groups_of_two_windows_meet_by_name() {
        let mut all = state(&["a", "b"], &[None, Some("docs")]);
        join(&mut all, state(&["c"], &[]));
        join(&mut all, state(&["d"], &[Some("docs")]));
        join(&mut all, state(&["e", "f"], &[None, Some("new")]));
        let groups: Vec<_> = all.tabs.iter().map(|t| t.group).collect();
        assert_eq!(groups, [0, 1, 0, 1, 2, 3]);
        assert_eq!(all.groups.len(), 4);
        assert_eq!(all.groups[3].as_deref(), Some("new"));
    }
}
