//! The portable copy: a folder named `bayan-data` beside `bayan.exe` holds
//! everything Bayan would keep in `~/.bayan`, so the two travel together on a
//! USB stick or in a synced folder. A Git for Windows unpacked into
//! `bayan-data\git` travels too: it is offered as Git Bash, and every shell
//! finds its programs after the ones the PC already has.
//!
//! Making the folder is the whole switch. The font index stays in
//! `%LOCALAPPDATA%`, because it describes the PC and not the user.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const DATA_DIR: &str = "bayan-data";

/// The data folder of a portable copy, looked for once.
pub fn data_dir() -> Option<&'static Path> {
    static DIR: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        // a test never reads settings from beside its own binary
        if cfg!(test) {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        beside(exe.parent()?)
    });
    DIR.as_deref()
}

fn beside(folder: &Path) -> Option<PathBuf> {
    let dir = folder.join(DATA_DIR);
    // a link is refused: the copy would not hold what it shows
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    meta.is_dir().then_some(dir)
}

/// The real bash of the Git that travels along, not its launcher
/// (`shells::GIT_BASH_CANDIDATES` says why). Never for an administrator: any
/// program of the user can write this folder.
pub fn bash() -> Option<PathBuf> {
    if crate::elevate::process_is_elevated() {
        return None;
    }
    let bash = data_dir()?.join(r"git\usr\bin\bash.exe");
    bash.is_file().then_some(bash)
}

/// `path`, the one the new shell would have had, with that Git's programs at
/// its end.
pub fn path_with_tools(path: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    let git = bash()?.ancestors().nth(3)?.to_path_buf();
    let tools = [git.join("cmd"), git.join(r"usr\bin")];
    std::env::join_paths(std::env::split_paths(path).chain(tools)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_folder_beside_the_program_counts() {
        let root = std::env::temp_dir().join(format!("bayan-portable-{}", std::process::id()));
        let data = root.join(DATA_DIR);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(beside(&root), None);
        std::fs::write(&data, "a file").unwrap();
        assert_eq!(beside(&root), None);
        std::fs::remove_file(&data).unwrap();
        std::fs::create_dir(&data).unwrap();
        assert_eq!(beside(&root), Some(data.clone()));
        std::fs::remove_dir(&data).unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert_eq!(data_dir(), None, "a test never finds one");
    }
}
