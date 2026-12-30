//! Native notifications without WinRT: a Shell_NotifyIcon tray icon whose
//! NIF_INFO balloons render as real Windows 10/11 toast notifications
//! (Action Center included, quiet-hours respected). Zero COM machinery —
//! everything stays on windows-sys, which Bayan already carries for the
//! quake hotkey and window alpha. The tray icon doubles as a summon
//! target: clicking it (or a toast) raises the window.

#[cfg(windows)]
use windows_sys::Win32::Foundation::HWND;
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO,
    NIIF_RESPECT_QUIET_TIME, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW,
    NOTIFYICON_VERSION_4,
};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, LoadIconW, IDI_APPLICATION};

/// The tray callback message (WM_APP+2); the msg hook watches it so a
/// toast/tray click can summon the window.
#[cfg(windows)]
pub const TRAY_MSG: u32 = 0x8000 + 2;
/// Callback events that mean "the user clicked us".
#[cfg(windows)]
pub const NIN_BALLOONUSERCLICK: u32 = 0x0405;
#[cfg(windows)]
pub const WM_LBUTTONUP: u32 = 0x0202;
/// The pointer is over the icon, and a right-click asks for its menu.
#[cfg(windows)]
pub const WM_MOUSEMOVE: u32 = 0x0200;
#[cfg(windows)]
pub const WM_CONTEXTMENU: u32 = 0x007B;
const TRAY_UID: u32 = 1;

fn has_arabic(s: &str) -> bool {
    s.chars().any(crate::render::is_rtl)
}

/// The balloon/toast text renderer lays runs out in LOGICAL order,
/// left-to-right — no BiDi run reordering, and it ignores RLM/RLO
/// direction marks (verified empirically on Windows 11: word order came
/// out reversed while letter shaping stayed correct, with or without a
/// U+200F prefix). So for Arabic-bearing strings we hand it the VISUAL
/// word order — reverse the token sequence — and it comes out readable.
/// The same visual-order philosophy as Claude mode, aimed the other way.
fn visual_order(s: &str) -> String {
    if !has_arabic(s) {
        return s.to_string();
    }
    s.split(' ').rev().collect::<Vec<_>>().join(" ")
}

/// The (title, body) for a toast a PROGRAM asked for (OSC 9 / 777 / 99).
/// The title is always Bayan's own — "بيان · <tab>" — so output can never
/// pose as Windows Security or another app; whatever title the program
/// sent is folded into the body. Both inputs are expected to be sanitized
/// already (`term::notify_text`); the tab label is sanitized here.
pub fn pty_toast(tab_label: &str, prog_title: &str, prog_body: &str) -> (String, String) {
    let tab = crate::term::notify_text(tab_label.as_bytes(), 32);
    // The title holds Arabic, so `show` hands the balloon its words in
    // reverse (`visual_order`). A Latin tab name must survive that as ONE
    // word, or "my api" would read "api my": join its words with NBSP.
    let tab = if has_arabic(&tab) {
        tab
    } else {
        tab.replace(' ', "\u{00A0}")
    };
    let title = if tab.is_empty() {
        crate::lang::tr("بيان", "Bayan").to_string()
    } else {
        format!("{} · {tab}", crate::lang::tr("بيان", "Bayan"))
    };
    let body = match (prog_title.is_empty(), prog_body.is_empty()) {
        (false, false) => format!("{prog_title}: {prog_body}"),
        (false, true) => prog_title.to_string(),
        (true, false) => prog_body.to_string(),
        (true, true) => crate::lang::tr("تنبيه من البرنامج", "Alert from the program").to_string(),
    };
    (title, body)
}

/// &str -> fixed UTF-16 buffer, truncated with a NUL guaranteed.
#[cfg(windows)]
fn wstr<const N: usize>(s: &str) -> [u16; N] {
    let mut out = [0u16; N];
    for (slot, ch) in out.iter_mut().zip(s.encode_utf16().take(N - 1)) {
        *slot = ch;
    }
    out
}

#[cfg(windows)]
fn base(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW is plain C data (integers, handles, fixed u16
    // arrays), for which all-zero is a valid value.
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = TRAY_UID;
    d
}

/// Add the tray icon once at startup (idempotent enough: a second NIM_ADD
/// for the same (hwnd, uid) just fails quietly). True when the shell
/// accepted the icon.
#[cfg(windows)]
pub fn init(hwnd: HWND, letter: crate::icon::Letter) -> bool {
    let mut d = base(hwnd);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    d.uCallbackMessage = TRAY_MSG;
    let own = letter.hicon(crate::icon::sizes().0);
    // SAFETY: a null module with a predefined IDI_* id loads a stock icon,
    // which is shared and never destroyed. A blank tray slot is worse.
    d.hIcon = own.unwrap_or_else(|| unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) });
    d.szTip = wstr("Bayan — بيان");
    // SAFETY: `d` is a fully initialized NOTIFYICONDATAW with `cbSize` set,
    // and its strings are NUL-terminated by `wstr`.
    unsafe {
        let ok = Shell_NotifyIconW(NIM_ADD, &d) != 0;
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &d);
        // the shell keeps its own copy
        if let Some(icon) = own {
            DestroyIcon(icon);
        }
        ok
    }
}

/// Change the tray icon's picture, when the interface language changed.
#[cfg(windows)]
pub fn set_icon(hwnd: HWND, letter: crate::icon::Letter) {
    let Some(icon) = letter.hicon(crate::icon::sizes().0) else {
        return;
    };
    let mut d = base(hwnd);
    d.uFlags = NIF_ICON;
    d.hIcon = icon;
    // SAFETY: `d` comes from `base` with `cbSize` set. The shell copies the
    // icon during the call, so it can be destroyed after.
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &d);
        DestroyIcon(icon);
    }
}

/// Change the tray icon's hover text.
#[cfg(windows)]
pub fn set_tip(hwnd: HWND, tip: &str) {
    let mut d = base(hwnd);
    d.uFlags = NIF_TIP | NIF_SHOWTIP;
    d.szTip = wstr(tip);
    // SAFETY: `d` comes from `base` with `cbSize` set, and the tip is
    // NUL-terminated by `wstr`.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

/// Show a toast. NIIF_RESPECT_QUIET_TIME defers to focus assist — a
/// notification that interrupts a presentation is worse than none. True
/// when the shell accepted it (do-not-disturb can still hold the banner
/// and file it in the notification center instead).
#[cfg(windows)]
pub fn show(hwnd: HWND, title: &str, body: &str) -> bool {
    let mut d = base(hwnd);
    d.uFlags = NIF_INFO;
    d.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
    d.szInfoTitle = wstr(&visual_order(title));
    d.szInfo = wstr(&visual_order(body));
    // SAFETY: `d` comes from `base` with `cbSize` set, and its strings are
    // NUL-terminated by `wstr`.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) != 0 }
}

/// Remove the tray icon before exit — orphaned icons ghost in the tray
/// until the next hover sweeps them.
#[cfg(windows)]
pub fn remove(hwnd: HWND) {
    let d = base(hwnd);
    // SAFETY: `d` comes from `base` with `cbSize` set.
    unsafe { Shell_NotifyIconW(NIM_DELETE, &d) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balloon_text_gets_visual_word_order() {
        // Arabic: token sequence reverses (the renderer lays them LTR)
        assert_eq!(visual_order("اكتمل الأمر"), "الأمر اكتمل");
        // mixed: the LTR token rides along, its inside untouched
        assert_eq!(visual_order("إشعار تجريبي (M19)"), "(M19) تجريبي إشعار");
        // pure LTR passes through — reversing "cargo build" would wrong it
        assert_eq!(visual_order("cargo build"), "cargo build");
        // Hebrew reads the same way
        assert_eq!(visual_order("הפקודה הסתיימה"), "הסתיימה הפקודה");
        // and the reversal is an involution on the Arabic strings we send
        assert_eq!(visual_order(&visual_order("اكتمل الأمر")), "اكتمل الأمر");
    }

    #[test]
    fn program_toasts_carry_bayans_title() {
        // NEW-01: the program's title can never be the toast title
        let (t, b) = pty_toast("pwsh", "Windows Security", "verify your password");
        assert_eq!(t, "بيان · pwsh");
        assert_eq!(b, "Windows Security: verify your password");
        let (t, b) = pty_toast("", "", "Build done");
        assert_eq!((t.as_str(), b.as_str()), ("بيان", "Build done"));
        let (_, b) = pty_toast("x", "", "");
        assert_eq!(b, "تنبيه من البرنامج");
        // a hostile tab label is cleaned too
        let (t, _) = pty_toast("a\u{202E}b", "", "x");
        assert_eq!(t, "بيان · a\u{00A0}b");
        // a multi-word Latin tab name keeps its order through visual_order
        let (t, _) = pty_toast("my api", "", "x");
        assert_eq!(visual_order(&t), "my\u{00A0}api · بيان");
    }

    #[cfg(windows)]
    #[test]
    fn wstr_truncates_and_terminates() {
        let w: [u16; 8] = wstr("hello");
        assert_eq!(&w[..6], &[104, 101, 108, 108, 111, 0]);
        // longer than the buffer: truncated, last slot stays NUL
        let w: [u16; 4] = wstr("abcdefgh");
        assert_eq!(w, [97, 98, 99, 0]);
        // Arabic survives the UTF-16 trip
        let w: [u16; 8] = wstr("بيان");
        assert_eq!(&w[..5], &[0x628, 0x64a, 0x627, 0x646, 0]);
    }
}
