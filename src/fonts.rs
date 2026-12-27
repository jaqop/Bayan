//! The font database at startup: read once, early, and remembered on disk.
//!
//! `FontSystem::new` opens and parses every installed font file. Until it
//! returns there is no renderer, and the window is an empty background with
//! no cursor. Two things shorten that wait. The scan starts at the top of
//! `run`, beside window creation and GPU start instead of after them, and
//! its result is kept in an index, so the next start checks file times
//! instead of parsing the files again.
//!
//! An elevated process never reads or writes the index: a standard-user
//! process can write that file, and it names the font files to open.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use cosmic_text::FontSystem;

/// Where the index lives. Unset until `prewarm`, so a unit test that builds
/// a renderer never touches the user's files. `None` inside means no index.
static INDEX: OnceLock<Option<PathBuf>> = OnceLock::new();
static WARM: Mutex<Option<JoinHandle<FontSystem>>> = Mutex::new(None);

/// Start loading the fonts now, on their own thread. [`take`] collects them.
pub fn prewarm(elevated: bool) {
    let index = index_path(
        elevated,
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
    );
    let _ = INDEX.set(index);
    let handle = std::thread::spawn(|| {
        let fonts = load();
        crate::prof::mark("fonts ready");
        fonts
    });
    if let Ok(mut slot) = WARM.lock() {
        *slot = Some(handle);
    }
}

/// The prewarmed fonts for the first renderer; a fresh load for each rebuild
/// after it, and whenever nothing was prewarmed.
pub fn take() -> FontSystem {
    let warm = WARM.lock().ok().and_then(|mut slot| slot.take());
    warm.and_then(|handle| handle.join().ok())
        .unwrap_or_else(load)
}

fn index_path(elevated: bool, local_app_data: Option<PathBuf>) -> Option<PathBuf> {
    if elevated {
        return None;
    }
    local_app_data
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("Bayan").join("fonts.cache"))
}

fn load() -> FontSystem {
    let Some(index) = INDEX.get().and_then(Option::as_ref) else {
        return FontSystem::new();
    };
    if font_dir_is_newer(index, &font_dirs()) {
        let _ = std::fs::remove_file(index);
    }
    FontSystem::new_with_fonts_and_cache_path(std::iter::empty(), index.clone())
}

/// The folders fontdb scans on Windows.
fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(root) = std::env::var_os("SYSTEMROOT") {
        dirs.push(Path::new(&root).join("Fonts"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        for data in ["Local", "Roaming"] {
            dirs.push(
                Path::new(&home)
                    .join("AppData")
                    .join(data)
                    .join("Microsoft\\Windows\\Fonts"),
            );
        }
    }
    dirs
}

/// The index records only folders that held a font when it was written, so
/// on its own it never notices the first font a user installs into a folder
/// that was empty or missing. Any font folder changed since the index was
/// written makes it stale. A missing index is not stale, only absent.
fn font_dir_is_newer(index: &Path, dirs: &[PathBuf]) -> bool {
    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let Some(written) = modified(index) else {
        return false;
    };
    dirs.iter()
        .filter_map(|dir| modified(dir))
        .any(|changed| changed >= written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bayan-fonts-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_elevated_start_has_no_index() {
        let data = std::env::temp_dir();
        assert_eq!(index_path(true, Some(data.clone())), None);
        assert_eq!(
            index_path(false, Some(data.clone())),
            Some(data.join("Bayan").join("fonts.cache"))
        );
        assert_eq!(index_path(false, None), None);
        assert_eq!(index_path(false, Some(PathBuf::from("relative"))), None);
    }

    #[test]
    fn a_folder_changed_after_the_index_makes_it_stale() {
        let root = temp("stale");
        let fonts = root.join("Fonts");
        std::fs::create_dir_all(&fonts).unwrap();
        let index = root.join("fonts.cache");
        assert!(!font_dir_is_newer(&index, std::slice::from_ref(&fonts)));

        std::fs::write(&index, b"index").unwrap();
        let file = std::fs::File::options().write(true).open(&index).unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        assert!(!font_dir_is_newer(&index, std::slice::from_ref(&fonts)));
        assert!(!font_dir_is_newer(&index, &[root.join("missing")]));

        file.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        assert!(font_dir_is_newer(&index, std::slice::from_ref(&fonts)));
        drop(file);
        let _ = std::fs::remove_file(&index);
        let _ = std::fs::remove_dir(&fonts);
        let _ = std::fs::remove_dir(&root);
    }

    /// Families, styles and the monospace flag choose the font, so the index
    /// has to give back what the scan found.
    #[test]
    fn the_index_gives_back_the_scanned_faces() {
        let root = temp("roundtrip");
        let index = root.join("fonts.cache");
        let faces = || {
            let fs = FontSystem::new_with_fonts_and_cache_path(std::iter::empty(), index.clone());
            let mut out: Vec<_> = fs
                .db()
                .faces()
                .map(|f| {
                    let names: Vec<String> = f.families.iter().map(|(n, _)| n.clone()).collect();
                    let style = format!("{:?} {:?} {:?}", f.style, f.weight, f.stretch);
                    (
                        names,
                        f.post_script_name.clone(),
                        f.index,
                        style,
                        f.monospaced,
                    )
                })
                .collect();
            out.sort();
            out
        };
        let scanned = faces();
        assert!(index.exists(), "the first load writes the index");
        assert_eq!(faces(), scanned);
        let _ = std::fs::remove_file(&index);
        let _ = std::fs::remove_dir(&root);
    }
}
