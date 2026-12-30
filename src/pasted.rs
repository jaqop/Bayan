//! A picture on the clipboard, pasted as the path of a PNG file.
//!
//! A terminal has no way to hand a program a picture, but agents such as
//! Claude Code take the path of one. So a paste that finds a picture and no
//! text saves it under `pasted` in Bayan's folder and types the path. Claude
//! Code's own key for pictures on Windows (Alt+V) is not touched: it reaches
//! the program like any other key.
//!
//! The files are Bayan's own and go after [`KEPT`].

use crate::shellint::{self, ShellKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How long a pasted picture stays on the disk.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Is there a picture on the clipboard, and no text? Asks for the formats
/// only: the picture itself is tens of megabytes. Excel offers its cells as
/// both, and there the text is what was copied, even while another program
/// holds the clipboard and it cannot be read.
#[cfg(windows)]
pub fn on_clipboard() -> bool {
    use windows_sys::Win32::System::DataExchange::IsClipboardFormatAvailable;
    // Windows makes each of the two from the other, and from a bitmap
    const CF_DIB: u32 = 8;
    const CF_DIBV5: u32 = 17;
    const CF_UNICODETEXT: u32 = 13;
    // SAFETY: takes a format number, needs no open clipboard.
    let has = |format| unsafe { IsClipboardFormatAvailable(format) } != 0;
    (has(CF_DIBV5) || has(CF_DIB)) && !has(CF_UNICODETEXT)
}

/// Tells one copy from the next, for a clipboard without text.
#[cfg(windows)]
pub fn clipboard_key() -> u64 {
    // SAFETY: takes nothing, needs no open clipboard.
    unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }.into()
}

#[cfg(not(windows))]
pub fn clipboard_key() -> u64 {
    0
}

#[cfg(not(windows))]
pub fn on_clipboard() -> bool {
    false
}

/// The most a picture may have: eight 4K screens.
const MAX_PIXELS: u64 = 8 * 3840 * 2160;

/// Bytes of a PNG or of a bitmap header that hold its size.
const HEADER: usize = 24;

/// Is the picture that starts with `head` of a size to decode?
fn fits(png: bool, head: &[u8]) -> bool {
    let word = |at: usize| Some(*head.get(at..)?.first_chunk::<4>()?);
    let size = if png {
        // the size is in the first chunk, and that has to be IHDR
        (word(12) == Some(*b"IHDR"))
            .then(|| Some((word(16)?, word(20)?)))
            .flatten()
            .map(|(w, h)| (u32::from_be_bytes(w), u32::from_be_bytes(h)))
    } else {
        // the height of a bitmap stored from the top is negative
        let side = |at| word(at).map(|side| i32::from_le_bytes(side).unsigned_abs());
        side(4).zip(side(8))
    };
    size.is_some_and(|(w, h)| (1..=MAX_PIXELS).contains(&(u64::from(w) * u64::from(h))))
}

/// The start of the picture arboard is going to read, and whether that is the
/// clipboard's PNG or its bitmap: it takes the PNG when there is one.
#[cfg(windows)]
fn header() -> Option<(bool, Vec<u8>)> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    const CF_DIBV5: u32 = 17;
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: the name ends in a zero. The clipboard is open from the first
    // successful OpenClipboard to CloseClipboard, and the handle it gives is
    // read only in between, locked, and not past the size Windows reports.
    unsafe {
        let mut tries = 0;
        while OpenClipboard(std::ptr::null_mut()) == 0 {
            tries += 1;
            if tries == 10 {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let png = RegisterClipboardFormatW(name.as_ptr());
        let is_png = png != 0 && IsClipboardFormatAvailable(png) != 0;
        let data = GetClipboardData(if is_png { png } else { CF_DIBV5 });
        let mut head = None;
        if !data.is_null() {
            let bytes = GlobalLock(data).cast::<u8>();
            if !bytes.is_null() {
                let len = GlobalSize(data).min(HEADER);
                head = Some(std::slice::from_raw_parts(bytes, len).to_vec());
                GlobalUnlock(data);
            }
        }
        CloseClipboard();
        head.map(|head| (is_png, head))
    }
}

pub fn folder() -> PathBuf {
    crate::config::bayan_dir().join("pasted")
}

/// Write the clipboard's picture into `dir`. Slow for a large one: not for
/// the window's thread.
pub fn save(dir: &Path) -> Result<PathBuf, String> {
    // Decoding takes the memory its header asks for, and memory that is not
    // there ends the process, not this thread.
    #[cfg(windows)]
    if !header().is_some_and(|(png, bytes)| fits(png, &bytes)) {
        return Err("the picture is damaged or too large".to_string());
    }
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
    // two can fall in one millisecond
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = dir.join(format!("picture-{stamp}-{}-{n}.png", std::process::id()));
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

/// The shell and the running command for [`argument`]. A shell started at
/// cmd's prompt (`cmd_runs`) is the one that reads, and `running` is then what
/// was typed in it.
pub fn reader(shell: String, cmd_runs: String, running: String) -> (String, String) {
    if opens_shell(&cmd_runs) {
        let own = running == cmd_runs;
        return (cmd_runs, if own { String::new() } else { running });
    }
    let running = if running.is_empty() {
        cmd_runs
    } else {
        running
    };
    (shell, running)
}

/// What to type for `path` in a pane that was started with `shell` and now
/// runs `running` ("" = its prompt). A shell gets it quoted by its own rules.
/// A program gets what a file dropped on Windows Terminal gives it: the bare
/// path, in double quotes when it has a space.
pub fn argument(path: &Path, shell: &str, running: &str, full_screen: bool) -> Option<String> {
    let nested = opens_shell(running);
    let program = full_screen || !(running.is_empty() || nested);
    let is_wsl = |line| shellint::shell_kind(line) == ShellKind::Wsl;
    let linux = (is_wsl(shell) || is_wsl(running))
        .then(|| linux_path(path))
        .flatten();
    if !program {
        return match linux {
            Some(p) => Some(format!("'{}' ", p.replace('\'', r"'\''"))),
            None => crate::term::dropped_path_arg(path, if nested { running } else { shell }),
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

/// Is this command a shell to type in, as `wsl` or `cmd` is, and not a shell
/// that runs one thing, as `wsl claude`?
fn opens_shell(command: &str) -> bool {
    let (_, args) = crate::term::split_command(command);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match shellint::shell_kind(command) {
        ShellKind::Unknown => false,
        ShellKind::Wsl => matches!(
            args[..],
            [] | ["~"] | ["-d" | "--distribution", _] | ["-d" | "--distribution", _, "~"]
        ),
        _ => args.is_empty(),
    }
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
    fn a_picture_too_large_to_decode_is_refused_by_its_header() {
        let png = |w: u32, h: u32| {
            let mut head = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            head.extend(w.to_be_bytes());
            head.extend(h.to_be_bytes());
            head
        };
        assert!(fits(true, &png(3840 * 3, 2160)));
        assert!(!fits(true, &png(1_000_000_000, 1_000_000_000)));
        assert!(!fits(true, &png(0, 5)));
        assert!(!fits(true, &png(5, 5)[..20]), "cut short");
        let mut other = png(5, 5);
        other[12..16].copy_from_slice(b"tEXt");
        assert!(!fits(true, &other));

        let dib = |w: i32, h: i32| {
            let mut head = 124u32.to_le_bytes().to_vec();
            head.extend(w.to_le_bytes());
            head.extend(h.to_le_bytes());
            head
        };
        assert!(fits(false, &dib(1920, 1080)) && fits(false, &dib(1920, -1080)));
        assert!(!fits(false, &dib(65535, 65535)) && !fits(false, &dib(9, i32::MIN)));
        assert!(!fits(false, &[]));
    }

    /// Puts a picture on the clipboard of whoever runs it.
    #[cfg(windows)]
    #[test]
    #[ignore = "overwrites the clipboard"]
    fn a_picture_on_the_real_clipboard_is_saved() {
        let dir = std::env::temp_dir().join(format!("bayan-clip-{}", std::process::id()));
        let picture = arboard::ImageData {
            width: 2,
            height: 1,
            bytes: vec![1, 2, 3, 255, 4, 5, 6, 255].into(),
        };
        arboard::Clipboard::new()
            .unwrap()
            .set_image(picture)
            .unwrap();
        assert!(header().is_some_and(|(png, head)| png && fits(png, &head)));
        assert!(save(&dir).unwrap().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_path_fits_who_reads_it() {
        let plain = Path::new("C:\\Users\\me\\.bayan\\pasted\\picture-1-2.png");
        let spaced = Path::new("C:\\Users\\Me Too\\p.png");
        let typed = |path, shell, running| argument(path, shell, running, false).unwrap();
        let bare = "C:\\Users\\me\\.bayan\\pasted\\picture-1-2.png ";
        assert_eq!(typed(plain, "powershell.exe", "claude"), bare);
        assert_eq!(argument(plain, "cmd.exe", "", true).unwrap(), bare);
        let double = "\"C:\\Users\\Me Too\\p.png\" ";
        assert_eq!(typed(spaced, "cmd.exe", "claude"), double);
        assert_eq!(typed(spaced, "cmd.exe", ""), double);
        assert_eq!(typed(spaced, "powershell.exe", "cmd"), double);
        let ps = "'C:\\Users\\Me Too\\p.png' ";
        assert_eq!(typed(spaced, "powershell.exe", ""), ps);
        let linux = "'/mnt/c/Users/Me Too/p.png' ";
        let quoted = "\"C:\\Program Files\\WSL\\wsl.exe\" -d Ubuntu";
        for wsl in ["wsl.exe -d Ubuntu", quoted] {
            assert_eq!(typed(spaced, wsl, ""), linux);
            assert_eq!(typed(spaced, wsl, "bash"), linux);
        }
        for wsl in ["wsl", "wsl ~", "wsl -d Ubuntu"] {
            assert_eq!(typed(spaced, "powershell.exe", wsl), linux);
        }
        let program = "\"/mnt/c/Users/Me Too/p.png\" ";
        // started in cmd, whose prompt marks the shell inside has ended
        for (cmd_runs, running, want) in [
            ("wsl", "", linux),
            ("wsl", "wsl", linux),
            ("wsl", "claude", program),
            ("claude", "", double),
            ("", "", double),
        ] {
            let (shell, running) = reader("cmd.exe".into(), cmd_runs.into(), running.into());
            let typed = argument(spaced, &shell, &running, false).unwrap();
            assert_eq!(typed, want, "{cmd_runs}");
        }
        assert_eq!(typed(spaced, "wsl.exe -d Ubuntu", "claude"), program);
        assert_eq!(typed(spaced, "powershell.exe", "wsl claude"), program);
        assert_eq!(linux_path(Path::new("\\\\server\\share\\p.png")), None);
    }
}
