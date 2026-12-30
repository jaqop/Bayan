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

/// Whether this Windows puts the words of an alert in order itself. Seen on
/// 26200.10251 in December 2026, and not on the same PC in July. Both 26100
/// and 26200 get the same updates; for any other version nothing was seen, so
/// it gets [`word_by_word`], which reads right either way.
#[cfg(any(windows, test))]
fn orders_words(build: u32, update: u32) -> bool {
    matches!(build, 26100 | 26200) && update >= 10251
}

/// `s` with its words where the eye should find them, left to right, for a
/// Windows that lays them down as they come. A left-to-right mark before each
/// keeps one that does order them from moving any, and the other ignores it.
/// A text of several lines would start at its last one, which is why a Windows
/// that orders words gets the text as written.
#[cfg(any(windows, test))]
fn word_by_word(s: &str) -> String {
    let words: Vec<&str> = s.split(' ').collect();
    // each word's direction: right to left, left to right, or neither
    let own = |w: &str| match w {
        w if w.chars().any(crate::render::is_rtl) => Some(true),
        w if w.chars().any(char::is_alphanumeric) => Some(false),
        _ => None,
    };
    let own: Vec<Option<bool>> = words.iter().map(|w| own(w)).collect();
    if !own.contains(&Some(true)) {
        return s.to_string();
    }
    let base = own.iter().flatten().next().copied().unwrap_or(false);
    // a dash or `&&` between two words of one direction goes with them
    let side = |i: usize| {
        let before = own[..i].iter().rev().flatten().next().copied();
        let after = own[i..].iter().flatten().next().copied();
        own[i].unwrap_or(if before == after {
            before.unwrap_or(base)
        } else {
            base
        })
    };
    let words: Vec<(bool, &str)> = (0..words.len()).map(|i| (side(i), words[i])).collect();
    let runs = words.chunk_by(|a, b| a.0 == b.0);
    let runs: Box<dyn Iterator<Item = &[(bool, &str)]>> = if base {
        Box::new(runs.rev())
    } else {
        Box::new(runs)
    };
    let mut out = Vec::new();
    for run in runs {
        let marked = run.iter().map(|(_, w)| format!("\u{200E}{w}"));
        if run[0].0 {
            out.extend(marked.rev());
        } else {
            out.extend(marked);
        }
    }
    out.join(" ")
}

/// As much of `s` as fits `room` UTF-16 units once every word has its mark,
/// cut at the end of a word: after the reorder a cut would take the beginning.
#[cfg(any(windows, test))]
fn fitting(s: &str, room: usize) -> &str {
    let (mut used, mut end) = (0, 0);
    for word in s.split_inclusive(' ') {
        used += word.trim_end_matches(' ').encode_utf16().count() + 1;
        if used > room {
            return if end == 0 { s } else { s[..end].trim_end() };
        }
        used += 1; // the space after it
        end += word.len();
    }
    s
}

/// `text` as this Windows has to be given it, for a buffer of `size`.
#[cfg(windows)]
fn for_windows(text: &str, size: usize) -> std::borrow::Cow<'_, str> {
    static ORDERS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let orders = *ORDERS.get_or_init(|| {
        windows_version().is_some_and(|(build, update)| orders_words(build, update))
    });
    if orders {
        text.into()
    } else {
        word_by_word(fitting(text, size - 1)).into()
    }
}

/// The build and its update, as `winver` shows them: 26200 and 10251.
#[cfg(windows)]
fn windows_version() -> Option<(u32, u32)> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };
    let read = |name: &str, kind: u32, data: &mut [u16]| {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let key = wide("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
        let name = wide(name);
        let mut size = size_of_val(data) as u32;
        // SAFETY: a predefined key, and two NUL-terminated names that outlive
        // the call. `size` is the length of `data` in bytes, and no more than
        // that is written.
        let err = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                kind,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        (err == 0).then_some(())
    };
    let mut build = [0u16; 16];
    read("CurrentBuildNumber", RRF_RT_REG_SZ, &mut build)?;
    let end = build.iter().position(|&c| c == 0)?;
    let build = String::from_utf16(&build[..end]).ok()?.parse().ok()?;
    let mut update = [0u16; 2];
    read("UBR", RRF_RT_REG_DWORD, &mut update)?;
    Some((build, u32::from(update[0]) | u32::from(update[1]) << 16))
}

/// The (title, body) for a toast a PROGRAM asked for (OSC 9 / 777 / 99).
/// The title is always Bayan's own — "بيان · <tab>" — so output can never
/// pose as Windows Security or another app; whatever title the program
/// sent is folded into the body. Both inputs are expected to be sanitized
/// already (`term::notify_text`); the tab label is sanitized here.
pub fn pty_toast(tab_label: &str, prog_title: &str, prog_body: &str) -> (String, String) {
    let tab = crate::term::notify_text(tab_label.as_bytes(), 32);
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

/// Windows takes an empty body as "remove the balloon" and shows nothing, so
/// a title with no body goes in its place.
#[cfg(any(windows, test))]
fn with_body<'a>(title: &'a str, body: &'a str) -> (&'a str, &'a str) {
    if body.trim().is_empty() {
        ("", title)
    } else {
        (title, body)
    }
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
    let (title, body) = with_body(title, body);
    d.szInfoTitle = wstr(&for_windows(title, d.szInfoTitle.len()));
    d.szInfo = wstr(&for_windows(body, d.szInfo.len()));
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
    fn words_are_put_in_order_where_windows_does_not() {
        let plain = |s: &str| word_by_word(s).replace('\u{200E}', "");
        assert_eq!(plain("اكتمل الأمر"), "الأمر اكتمل");
        assert_eq!(plain("بيان · my api"), "my api · بيان");
        assert_eq!(plain("واحد cargo build اثنان"), "اثنان cargo build واحد");
        assert_eq!(plain("Bayan · عمل اليوم"), "Bayan · اليوم عمل");
        assert_eq!(plain("הפקודה הסתיימה"), "הסתיימה הפקודה");
        assert_eq!(word_by_word("cargo build"), "cargo build");
        assert_eq!(word_by_word("ا ب"), "\u{200E}ب \u{200E}ا");
        assert_eq!(word_by_word(""), "");
        // what is neither goes with the words around it
        let cmd = "انتهى: git add x && git push";
        assert_eq!(plain(cmd), "git add x && git push انتهى:");
        assert_eq!(plain("Bayan: اكتمل — الأمر"), "Bayan: الأمر — اكتمل");
        assert_eq!(plain("بيان · a — b"), "a — b · بيان");
    }

    /// Cut after the reorder, a long alert lost its first words.
    #[test]
    fn a_long_alert_keeps_its_beginning() {
        let long = format!("بداية {}", "كلمة ".repeat(60));
        let sent = word_by_word(fitting(&long, 255));
        assert!(sent.ends_with("بداية"), "{sent}");
        assert!((245..=255).contains(&sent.encode_utf16().count()));
        assert_eq!(fitting("ا ب", 255), "ا ب");
        assert_eq!(fitting("كلمة طويلة", 6), "كلمة");
        assert_eq!(fitting("طويلة", 3), "طويلة");
    }

    #[test]
    fn only_a_windows_that_was_seen_gets_text_as_written() {
        assert!(orders_words(26200, 10251) && orders_words(26100, 10300));
        for (build, update) in [(26200, 9000), (22631, 20000), (19045, 6000)] {
            assert!(!orders_words(build, update), "{build}.{update}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_version_is_read() {
        let (build, _) = windows_version().expect("every Windows has it");
        assert!(build >= 10240, "{build}");
    }

    #[test]
    fn a_toast_is_never_sent_without_a_body() {
        assert_eq!(with_body("Bayan", ""), ("", "Bayan"));
        assert_eq!(with_body("Bayan", "tab"), ("Bayan", "tab"));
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
        assert_eq!(t, "بيان · a b");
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
