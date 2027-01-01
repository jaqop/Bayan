//! Small Win32 helpers more than one module needs.

use std::path::PathBuf;

/// `text` as the NUL-terminated UTF-16 a `W` function takes.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The same for a path, whose name need not be valid Unicode.
#[cfg(windows)]
pub fn wide_path(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// `C:\Windows\System32` from the system, never from an environment variable.
/// `None` when the call fails, so a caller goes without the program it wanted
/// there instead of starting one by its bare name.
#[cfg(windows)]
pub fn system32_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: the length passed is `buf`'s own, so the write stays inside it.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_wide(
        &buf[..n as usize],
    )))
}

#[cfg(not(windows))]
pub fn system32_dir() -> Option<PathBuf> {
    None
}

/// Let Ctrl+C reach the programs in the panes. Windows starts a program that
/// another account or a job runner launched with Ctrl+C ignored, and every
/// program it starts inherits that: nothing in any pane could be stopped.
pub fn take_ctrl_c() {
    #[cfg(windows)]
    // SAFETY: a null handler with `add` zero only clears this process's own
    // "ignore Ctrl+C" flag; no pointer is kept.
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0);
    }
}
