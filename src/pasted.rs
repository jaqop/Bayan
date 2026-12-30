//! A picture on the clipboard, pasted as the path of a PNG file.
//!
//! A terminal has no way to hand a program a picture, but agents such as
//! Claude Code take the path of one. So a paste that finds a picture and no
//! text saves it under `pasted` in Bayan's folder and types the path. Claude
//! Code's own key for pictures on Windows (Alt+V) is not touched: it reaches
//! the program like any other key.
//!
//! The files are Bayan's own and go after [`KEPT`].

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How long a pasted picture stays on the disk.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Is there a picture on the clipboard? Asks for the format only: the
/// picture itself is tens of megabytes.
#[cfg(windows)]
pub fn on_clipboard() -> bool {
    use windows_sys::Win32::System::DataExchange::IsClipboardFormatAvailable;
    // Windows makes each of the two from the other, and from a bitmap
    const CF_DIB: u32 = 8;
    const CF_DIBV5: u32 = 17;
    [CF_DIBV5, CF_DIB]
        .iter()
        // SAFETY: takes a format number, needs no open clipboard.
        .any(|&format| unsafe { IsClipboardFormatAvailable(format) } != 0)
}

#[cfg(not(windows))]
pub fn on_clipboard() -> bool {
    false
}

pub fn folder() -> PathBuf {
    crate::config::bayan_dir().join("pasted")
}

/// Write the clipboard's picture into `dir`. Slow for a large one: not for
/// the window's thread.
pub fn save(dir: &Path) -> Result<PathBuf, String> {
    let picture = arboard::Clipboard::new()
        .and_then(|mut c| c.get_image())
        .map_err(|e| e.to_string())?;
    let (w, h) = (picture.width as u32, picture.height as u32);
    let path = write(dir, w, h, picture.bytes.into_owned()).map_err(|e| e.to_string())?;
    sweep(dir, SystemTime::now());
    Ok(path)
}

fn write(dir: &Path, w: u32, h: u32, mut rgba: Vec<u8>) -> std::io::Result<PathBuf> {
    // A bitmap without transparency can arrive with the fourth byte unset,
    // which would save a picture nobody can see.
    if rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    let mut png = Vec::new();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut png),
        &rgba,
        w,
        h,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(std::io::Error::other)?;
    std::fs::create_dir_all(dir)?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let stamp = now.unwrap_or_default().as_millis();
    let path = dir.join(format!("picture-{stamp}-{}.png", std::process::id()));
    let mut file = std::fs::File::create_new(&path)?;
    std::io::Write::write_all(&mut file, &png)?;
    Ok(path)
}

/// Delete the pictures older than [`KEPT`], and nothing that Bayan did not
/// name.
pub fn sweep(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let ours = name
            .to_str()
            .is_some_and(|n| n.starts_with("picture-") && n.ends_with(".png"));
        // of the entry itself, never of what a link points to
        let old = entry.metadata().is_ok_and(|m| {
            let age = m.modified().ok().and_then(|t| now.duration_since(t).ok());
            m.is_file() && age.is_some_and(|age| age > KEPT)
        });
        if ours && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What to type for `path` in a pane whose shell is `shell`. At a prompt it
/// is quoted for that shell. A program gets what a file dropped on Windows
/// Terminal gives it: the bare path, in double quotes when it has a space.
pub fn argument(path: &Path, shell: &str, program: bool) -> Option<String> {
    let linux = is_wsl(shell).then(|| linux_path(path)).flatten();
    if !program {
        return match linux {
            Some(p) => Some(format!("'{}' ", p.replace('\'', r"'\''"))),
            None => crate::term::dropped_path_arg(path, shell),
        };
    }
    let p = linux.unwrap_or_else(|| path.to_string_lossy().into_owned());
    if p.chars().any(|c| c.is_control() || c == '"') {
        return None;
    }
    Some(if p.contains(char::is_whitespace) {
        format!("\"{p}\" ")
    } else {
        format!("{p} ")
    })
}

fn is_wsl(shell: &str) -> bool {
    let program = shell.split_whitespace().next().unwrap_or_default();
    let name = program.rsplit(['\\', '/']).next().unwrap_or_default();
    name.eq_ignore_ascii_case("wsl.exe") || name.eq_ignore_ascii_case("wsl")
}

/// `C:\a\b` as WSL mounts it, `/mnt/c/a/b`.
fn linux_path(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    let (drive, rest) = path.split_once(":\\")?;
    let letter = drive.chars().next().filter(char::is_ascii_alphabetic)?;
    (drive.len() == 1).then(|| {
        let rest = rest.replace('\\', "/");
        format!("/mnt/{}/{rest}", letter.to_ascii_lowercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_saved_whole_and_old_ones_go() {
        let dir = std::env::temp_dir().join(format!("bayan-pasted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // no pixel has its alpha set: the picture is opaque, not invisible
        let path = write(&dir, 2, 1, vec![255, 0, 0, 0, 0, 255, 0, 0]).unwrap();
        let back = image::load_from_memory(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(back.to_rgba8().into_raw(), [255, 0, 0, 255, 0, 255, 0, 255]);
        let clear = write(&dir, 2, 1, vec![9, 9, 9, 0, 8, 8, 8, 7]).unwrap();
        let back = image::load_from_memory(&std::fs::read(&clear).unwrap()).unwrap();
        assert_eq!(back.to_rgba8().into_raw(), [9, 9, 9, 0, 8, 8, 8, 7]);

        let mine = dir.join("holiday.png");
        std::fs::write(&mine, "x").unwrap();
        sweep(&dir, SystemTime::now());
        assert!(path.exists() && clear.exists());
        sweep(&dir, SystemTime::now() + KEPT + Duration::from_secs(60));
        assert!(!path.exists() && !clear.exists());
        assert!(mine.exists(), "not a name Bayan gives");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_path_fits_who_reads_it() {
        let plain = Path::new("C:\\Users\\me\\.bayan\\pasted\\picture-1-2.png");
        let spaced = Path::new("C:\\Users\\Me Too\\p.png");
        let typed = |path, shell, program| argument(path, shell, program).unwrap();
        assert_eq!(
            typed(plain, "powershell.exe", true),
            "C:\\Users\\me\\.bayan\\pasted\\picture-1-2.png "
        );
        assert_eq!(
            typed(spaced, "cmd.exe", true),
            "\"C:\\Users\\Me Too\\p.png\" "
        );
        assert_eq!(
            typed(spaced, "powershell.exe", false),
            "'C:\\Users\\Me Too\\p.png' "
        );
        assert_eq!(
            typed(spaced, "cmd.exe", false),
            "\"C:\\Users\\Me Too\\p.png\" "
        );
        let wsl = "wsl.exe -d Ubuntu";
        assert_eq!(typed(spaced, wsl, false), "'/mnt/c/Users/Me Too/p.png' ");
        assert_eq!(typed(spaced, wsl, true), "\"/mnt/c/Users/Me Too/p.png\" ");
        assert_eq!(linux_path(Path::new("\\\\server\\share\\p.png")), None);
    }
}
