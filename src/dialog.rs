//! The message window Bayan shows before it has a window of its own: the
//! command line help, and an error at the start.
//!
//! It is Windows' task dialog, laid out from the right in a right-to-left
//! language. That needs the newer common controls, which Bayan asks for only
//! while such a window is open (`assets/dialog.manifest`, resource 3), so an
//! ordinary start loads nothing for it. Without them it is a plain message box.

use crate::lang;

/// The page the help's link opens. The window opens nothing else.
pub const GUIDE_URL: &str = "https://github.com/jaqop/bayan/blob/main/docs/GUIDE.md#every-option";

/// The heading and the body of `text` as written for a console.
///
/// A console has columns, `  bayan -M   What it does`. A dialog's font has
/// none, so what the command does comes first and the command goes under it,
/// held left to right whatever the language. The address becomes a link.
fn layout(text: &str, rtl: bool) -> (String, String) {
    let (heading, rest) = text.split_once('\n').unwrap_or((text, ""));
    let mut body = String::new();
    for line in rest.trim().lines() {
        let line = line.trim();
        let row = line
            .split_once("  ")
            .filter(|(command, _)| command.starts_with("bayan "));
        if let Some((command, what)) = row {
            let command = if rtl {
                format!("\u{202A}{command}\u{202C}")
            } else {
                command.to_string()
            };
            body += &format!("{}\n{command}\n\n", what.trim());
        } else if let Some(label) = line.strip_suffix(GUIDE_URL) {
            let label = label.trim().trim_end_matches(':');
            body += &format!("<a href=\"{GUIDE_URL}\">{label}</a>\n");
        } else if !line.is_empty() {
            body += &format!("{line}\n");
        } else if !body.ends_with("\n\n") {
            body.push('\n');
        }
    }
    (heading.to_string(), body.trim_end().to_string())
}

/// Show `text`, whose first line is the heading.
#[cfg(windows)]
pub fn show(owner: Option<windows_sys::Win32::Foundation::HWND>, text: &str, error: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_RIGHT, MB_RTLREADING,
    };
    let owner = owner.unwrap_or(std::ptr::null_mut());
    let (heading, body) = layout(text, lang::rtl());
    if task_dialog(owner, &heading, &body, error).is_some() {
        return;
    }
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    let side = if lang::rtl() {
        MB_RTLREADING | MB_RIGHT
    } else {
        0
    };
    let title = crate::win32::wide("Bayan");
    let text = crate::win32::wide(text);
    // SAFETY: both buffers are NUL-terminated and live for the call.
    unsafe {
        MessageBoxW(owner, text.as_ptr(), title.as_ptr(), MB_OK | icon | side);
    }
}

/// `None` when Windows would not show it.
#[cfg(windows)]
fn task_dialog(
    owner: windows_sys::Win32::Foundation::HWND,
    heading: &str,
    body: &str,
    error: bool,
) -> Option<()> {
    use crate::win32::wide;
    use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
        ActivateActCtx, CreateActCtxW, DeactivateActCtx, ReleaseActCtx, ACTCTXW,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };
    use windows_sys::Win32::UI::Controls::{
        TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TDCBF_CLOSE_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION,
        TDF_ENABLE_HYPERLINKS, TDF_POSITION_RELATIVE_TO_WINDOW, TDF_RTL_LAYOUT,
        TDF_SIZE_TO_CONTENT, TD_ERROR_ICON,
    };
    use windows_sys::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    // winbase.h's names; windows-sys has neither.
    const ACTCTX_FLAG_RESOURCE_NAME_VALID: u32 = 0x8;
    const ACTCTX_FLAG_HMODULE_VALID: u32 = 0x80;
    type Show =
        unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut i32) -> i32;

    let (title, heading, body_w) = (wide("Bayan"), wide(heading), wide(body));
    // The icon in the exe that belongs to the language: `build.rs` numbers
    // them from 1.
    let icon = crate::icon::Letter::of(lang::get()).index() as usize + 1;
    // SAFETY: every pointer handed over is to a buffer above that outlives
    // the dialog, or a resource number. The context is taken off and released
    // on every path after it was made. The export has the declared signature.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let request = ACTCTXW {
            cbSize: size_of::<ACTCTXW>() as u32,
            dwFlags: ACTCTX_FLAG_HMODULE_VALID | ACTCTX_FLAG_RESOURCE_NAME_VALID,
            lpResourceName: 3 as _,
            hModule: module,
            ..Default::default()
        };
        let context = CreateActCtxW(&request);
        if context == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return None;
        }
        let mut cookie = 0;
        if ActivateActCtx(context, &mut cookie) == 0 {
            ReleaseActCtx(context);
            return None;
        }
        // The bare name is what the context redirects to the newer copy.
        // `harden_dll_search` has already kept the exe's folder out of it.
        let library = LoadLibraryW(wide("comctl32.dll").as_ptr());
        let export = if library.is_null() {
            None
        } else {
            GetProcAddress(library, c"TaskDialogIndirect".as_ptr().cast())
        };
        let shown = export.map(|export| {
            let show = std::mem::transmute::<unsafe extern "system" fn() -> isize, Show>(export);
            let mut flags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
            if lang::rtl() {
                flags |= TDF_RTL_LAYOUT;
            }
            if body.contains(GUIDE_URL) {
                flags |= TDF_ENABLE_HYPERLINKS;
            }
            if !owner.is_null() {
                flags |= TDF_POSITION_RELATIVE_TO_WINDOW;
            }
            let config = TASKDIALOGCONFIG {
                cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
                hwndParent: owner,
                hInstance: if error { std::ptr::null_mut() } else { module },
                dwFlags: flags,
                dwCommonButtons: TDCBF_CLOSE_BUTTON,
                pszWindowTitle: title.as_ptr(),
                Anonymous1: TASKDIALOGCONFIG_0 {
                    pszMainIcon: if error { TD_ERROR_ICON } else { icon as _ },
                },
                pszMainInstruction: heading.as_ptr(),
                pszContent: body_w.as_ptr(),
                pfCallback: Some(on_event),
                ..Default::default()
            };
            // Sharp text on a scaled screen: nothing has made the process
            // aware of the scale this early.
            let before = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let none = std::ptr::null_mut;
            let result = show(&config, none(), none(), none());
            if !before.is_null() {
                SetThreadDpiAwarenessContext(before);
            }
            result
        });
        DeactivateActCtx(0, cookie);
        ReleaseActCtx(context);
        shown.filter(|result| *result >= 0).map(|_| ())
    }
}

/// A click on the link. It opens Bayan's own page, never what the message
/// says, because an error can carry text from outside.
#[cfg(windows)]
unsafe extern "system" fn on_event(
    window: windows_sys::Win32::Foundation::HWND,
    event: u32,
    _: windows_sys::Win32::Foundation::WPARAM,
    _: windows_sys::Win32::Foundation::LPARAM,
    _: isize,
) -> i32 {
    use windows_sys::Win32::UI::Controls::TDN_HYPERLINK_CLICKED;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    if event == TDN_HYPERLINK_CLICKED as u32 {
        let (verb, url) = (crate::win32::wide("open"), crate::win32::wide(GUIDE_URL));
        let none = std::ptr::null;
        // SAFETY: both strings are NUL-terminated and live for the call.
        unsafe {
            ShellExecuteW(
                window,
                verb.as_ptr(),
                url.as_ptr(),
                none(),
                none(),
                SW_SHOWNORMAL,
            )
        };
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_goes_under_what_it_does_and_stays_left_to_right() {
        let text = format!(
            "Bayan 1.0\n\n  bayan -M        تكبير\n  bayan -- a b  تشغيل\n\nالمزيد: {GUIDE_URL}"
        );
        let (heading, body) = layout(&text, true);
        assert_eq!(heading, "Bayan 1.0");
        assert_eq!(
            body,
            format!("تكبير\n\u{202A}bayan -M\u{202C}\n\nتشغيل\n\u{202A}bayan -- a b\u{202C}\n\n<a href=\"{GUIDE_URL}\">المزيد</a>")
        );
        assert!(!layout(&text, false).1.contains('\u{202A}'));
        assert_eq!(layout("one line", true), ("one line".into(), "".into()));
        // names under an error keep their lines
        assert_eq!(layout("no\nwhy\n\na\nb", true).1, "why\n\na\nb");
        // a path in an error is not a command
        assert_eq!(layout("no\nC:\\a  b", false).1, "C:\\a  b");
    }
}
