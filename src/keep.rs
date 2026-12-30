//! Programs outlive the window: closing hides it, and opening Bayan again
//! brings it back.
//!
//! The process that owns the shells stays, without a window on screen, so
//! nothing is handed over: the programs, the whole scrollback, the splits and
//! the tabs are the ones that were there. (`mux.rs` is the other way, a
//! server that owns the shells. It costs every key and every line a pipe,
//! and brings back 256 KB of output.)
//!
//! What it does not survive is whatever ends the process: signing out,
//! a restart, an update of Bayan, a crash.
//!
//! A kept window carries the window property [`PROP`]. `bayan` with no
//! arguments looks for such windows whose process runs from the same folder,
//! posts them [`show_message`] and leaves; if none of them comes up it starts
//! a window as usual. There is no file and no pipe to go stale, and the
//! message can only show a window its user already owns.
//!
//! An administrator window is never kept: a hidden elevated shell that any
//! program of the user could bring to the front is not worth having.

/// What closing the window does to programs that still run (`on_close`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnClose {
    Ask,
    Keep,
    Stop,
}

impl OnClose {
    /// The order of the settings segments.
    pub const ALL: [OnClose; 3] = [OnClose::Ask, OnClose::Keep, OnClose::Stop];

    /// Anything but the two answers asks.
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "keep" => OnClose::Keep,
            "stop" => OnClose::Stop,
            _ => OnClose::Ask,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OnClose::Ask => "ask",
            OnClose::Keep => "keep",
            OnClose::Stop => "stop",
        }
    }
}

/// What a request to close the window leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseStep {
    /// End everything and leave.
    Quit,
    /// Raise the card; `Close::Window` in the app says which buttons it has.
    Ask,
    /// Hide the window and keep the programs.
    Keep,
}

/// `confirm` is the older "confirm close" switch. Off, it means "never ask
/// me", so only an explicit `keep` keeps anything. With nothing running there
/// is nothing to keep: an idle shell is not worth a hidden process.
/// `asked`: the card is up already, and only its own buttons answer it.
pub fn close_step(
    asked: bool,
    on_close: OnClose,
    confirm: bool,
    running: usize,
    elevated: bool,
    kept: bool,
) -> CloseStep {
    if asked {
        return CloseStep::Ask;
    }
    // Whoever closes a window nobody can see (Windows, a task manager, an
    // installer) wants the program gone.
    if kept || running == 0 {
        return CloseStep::Quit;
    }
    match on_close {
        OnClose::Keep if !elevated => CloseStep::Keep,
        _ if confirm => CloseStep::Ask,
        _ => CloseStep::Quit,
    }
}

/// What closing a pane would end: the command that runs at its prompt
/// (`ends`), or the program the pane itself was opened on, SSH among them.
/// Closing a pane, a tab, several tabs and the window all ask by this.
pub fn running(ended: bool, ends: String, command: &str) -> Option<String> {
    if ended {
        None
    } else if !ends.is_empty() {
        Some(ends)
    } else {
        is_program(command).then(|| command.to_string())
    }
}

/// Whether a pane's own command is a program rather than a shell: a tab
/// opened on `npm run dev` or `claude` is busy for as long as it is open, and
/// has no prompt that would say so. So is a shell that was given a command to
/// run. A shell not on the list only means one question too many.
pub fn is_program(command: &str) -> bool {
    const SHELLS: [&str; 21] = [
        "bash",
        "busybox",
        "clink",
        "cmd",
        "dash",
        "elvish",
        "fish",
        "git-bash",
        "git-cmd",
        "ksh",
        "nu",
        "powershell",
        "powershell_ise",
        "pwsh",
        "sh",
        "tcc",
        "tcsh",
        "wsl",
        "xonsh",
        "yash",
        "zsh",
    ];
    let command = command.trim();
    let lower = command.to_ascii_lowercase();
    let program = match lower.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or_default(),
        // an unquoted path may hold spaces: it ends at ".exe"
        None => match lower.find(".exe") {
            Some(at) => &lower[..at],
            None => lower.split_whitespace().next().unwrap_or_default(),
        },
    };
    let name = program.rsplit(['\\', '/']).next().unwrap_or_default();
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if name.is_empty() || !SHELLS.contains(&name) {
        return !name.is_empty();
    }
    let (_, args) = crate::term::split_command(command);
    runs_a_command(name, &args)
}

/// Whether these arguments give the shell something to run instead of a
/// prompt. `cmd /k` and `-NoExit` end at a prompt, which then speaks for
/// itself.
fn runs_a_command(shell: &str, args: &[String]) -> bool {
    let nested = |rest: &[String]| {
        rest.split_first().is_some_and(|(program, args)| {
            is_program(&crate::ssh::command_line(
                std::path::Path::new(program),
                args,
            ))
        })
    };
    let is = |arg: &str, names: &[&str]| names.iter().any(|n| arg.eq_ignore_ascii_case(n));
    match shell {
        "cmd" | "tcc" => args
            .iter()
            .take_while(|a| !is(a, &["/k"]))
            .any(|a| is(a, &["/c", "/r"])),
        "powershell" | "pwsh" => {
            let option = |arg: &String, least: &str, name: &str| {
                let arg = arg.to_ascii_lowercase();
                arg.strip_prefix(['-', '/'])
                    .is_some_and(|a| a.starts_with(least) && name.starts_with(a))
            };
            !args.iter().any(|a| option(a, "noe", "noexit"))
                && args.iter().any(|a| {
                    option(a, "c", "command")
                        || option(a, "f", "file")
                        || option(a, "e", "encodedcommand")
                })
        }
        "wsl" | "busybox" => {
            let mut at = 0;
            while let Some(arg) = args.get(at) {
                match arg.as_str() {
                    "-e" | "--exec" | "--" => return nested(&args[at + 1..]),
                    "-d" | "--distribution" | "-u" | "--user" | "--cd" | "--shell-type" => at += 2,
                    "~" => at += 1,
                    arg if arg.starts_with('-') => at += 1,
                    _ => return nested(&args[at..]),
                }
            }
            false
        }
        "clink" | "git-bash" | "git-cmd" | "powershell_ise" => false,
        // bash and its like: `-c`, also in `-lc`, or the name of a script
        _ => {
            let mut at = 0;
            while let Some(arg) = args.get(at) {
                match arg.as_str() {
                    "--rcfile" | "--init-file" | "-o" | "-O" | "+o" | "+O" => at += 2,
                    arg if arg.starts_with("--") => at += 1,
                    arg if arg.starts_with('-') && arg.contains('c') => return true,
                    arg if arg.starts_with(['-', '+']) => at += 1,
                    _ => return true,
                }
            }
            false
        }
    }
}

/// The answer to the close card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Hide the window, the programs go on.
    Keep,
    /// Close, and end what runs.
    Stop,
    /// Do not close.
    Cancel,
}

/// The card's keys. Enter takes the first button: with a third button that is
/// the one that loses nothing, and ending the programs has its own key.
pub fn card_key(key: &winit::keyboard::Key, can_keep: bool) -> Option<Answer> {
    use winit::keyboard::{Key, NamedKey};
    match key {
        Key::Named(NamedKey::Enter) if can_keep => Some(Answer::Keep),
        Key::Named(NamedKey::Enter) => Some(Answer::Stop),
        Key::Named(NamedKey::Delete) if can_keep => Some(Answer::Stop),
        Key::Named(NamedKey::Escape) => Some(Answer::Cancel),
        _ => None,
    }
}

/// The tray icon's hover text: what still runs, by name.
pub fn tray_tip(commands: &[String]) -> String {
    const EACH: usize = 40;
    if commands.is_empty() {
        return "Bayan — بيان".into();
    }
    let short = |c: &String| match c.char_indices().nth(EACH) {
        Some((at, _)) => format!("{}…", &c[..at]),
        None => c.clone(),
    };
    let names: Vec<String> = commands.iter().map(short).collect();
    format!("Bayan: {}", names.join(", "))
}

/// What the kept window's tray menu was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayPick {
    Show,
    Stop,
}

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use super::TrayPick;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_SHARING_VIOLATION, HWND, LPARAM, POINT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    /// The mark of a kept window.
    const PROP: &str = "Bayan.Kept";
    /// How long a launch waits for a kept window before it opens a new one.
    const SHOW_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

    /// How long the uninstaller waits for hidden windows to end.
    const END_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

    /// Set by the message hook, taken by the event loop.
    pub static TRAY_MENU_HIT: AtomicBool = AtomicBool::new(false);
    pub static TRAY_HOVER_HIT: AtomicBool = AtomicBool::new(false);
    pub static SESSION_END_HIT: AtomicBool = AtomicBool::new(false);
    /// Explorer started again, and its new taskbar has none of the old icons.
    pub static TASKBAR_MADE_HIT: AtomicBool = AtomicBool::new(false);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// "Show yourself", the same number in every process of this session.
    /// Zero (registration failed) matches no message.
    pub fn show_message() -> u32 {
        static ID: OnceLock<u32> = OnceLock::new();
        *ID.get_or_init(|| {
            let name = wide("Bayan.ShowKept");
            // SAFETY: `name` is NUL-terminated and lives for the call.
            unsafe { RegisterWindowMessageW(name.as_ptr()) }
        })
    }

    /// What Explorer tells every window once its taskbar is up.
    fn taskbar_message() -> u32 {
        static ID: OnceLock<u32> = OnceLock::new();
        *ID.get_or_init(|| {
            let name = wide("TaskbarCreated");
            // SAFETY: `name` is NUL-terminated and lives for the call.
            unsafe { RegisterWindowMessageW(name.as_ptr()) }
        })
    }

    /// Put the mark on our own window, or take it off.
    pub fn mark(hwnd: HWND, kept: bool) {
        let name = wide(PROP);
        // SAFETY: hwnd is this process's live window and `name` is
        // NUL-terminated. The value is an integer in a handle's place, never
        // dereferenced; Windows only stores it.
        unsafe {
            if kept {
                SetPropW(hwnd, name.as_ptr(), std::ptr::without_provenance_mut(1));
            } else {
                RemovePropW(hwnd, name.as_ptr());
            }
        }
    }

    /// `WM_ENDSESSION` is sent, so the queue hook never sees it. A sign-out
    /// or an installer that said yes to "close the applications" ends here;
    /// the posted null message wakes the loop to act on the flag.
    pub fn note_message(hwnd: HWND, msg: u32, wparam: usize) {
        if msg == WM_ENDSESSION && wparam != 0 {
            SESSION_END_HIT.store(true, Ordering::Relaxed);
            // SAFETY: posting a null message has no pointers in it.
            unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) };
        }
        if msg != 0 && msg == taskbar_message() {
            TASKBAR_MADE_HIT.store(true, Ordering::Relaxed);
            // SAFETY: as above.
            unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) };
        }
    }

    struct Found {
        folder: PathBuf,
        windows: Vec<(HWND, u32)>,
    }

    /// The folder the process runs from. A renamed exe (an update does that to
    /// a running one) is still in it.
    fn process_folder(pid: u32) -> Option<PathBuf> {
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        // SAFETY: the handle is checked, used for one query and closed. `buf`
        // holds `len` units and outlives the call.
        let ok = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(process);
            ok
        };
        if ok == 0 {
            return None;
        }
        let path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]).to_lowercase());
        path.parent().map(PathBuf::from)
    }

    unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> BOOL {
        // SAFETY: EnumWindows hands back the pointer `kept_windows` gave it,
        // whose target outlives the enumeration and has no other user.
        let found = unsafe { &mut *(found as *mut Found) };
        let name = wide(PROP);
        let mut pid = 0;
        // SAFETY: hwnd comes from the enumeration (a window gone since makes
        // these calls fail), `name` is NUL-terminated, `pid` is writable.
        let marked = unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            !GetPropW(hwnd, name.as_ptr()).is_null()
        };
        if marked && process_folder(pid).as_ref() == Some(&found.folder) {
            found.windows.push((hwnd, pid));
        }
        1
    }

    fn kept_windows() -> Vec<(HWND, u32)> {
        let Some(folder) = process_folder(std::process::id()) else {
            return Vec::new();
        };
        let mut found = Found {
            folder,
            windows: Vec::new(),
        };
        // SAFETY: `found` outlives this synchronous call, and only `collect`
        // touches it meanwhile.
        unsafe { EnumWindows(Some(collect), &mut found as *mut Found as LPARAM) };
        found.windows
    }

    /// Bring back every kept window. True when one came up, so this launch
    /// has nothing left to do.
    pub fn show_kept() -> bool {
        let windows = kept_windows();
        let msg = show_message();
        if windows.is_empty() || msg == 0 {
            return false;
        }
        for &(hwnd, pid) in &windows {
            // SAFETY: integers and a window handle that may be stale, in
            // which case both calls fail and the wait below runs out.
            unsafe {
                // this process was started by the user and may take the
                // foreground; the kept one needs that passed on
                AllowSetForegroundWindow(pid);
                PostMessageW(hwnd, msg, 0, 0);
            }
        }
        let started = std::time::Instant::now();
        while started.elapsed() < SHOW_WAIT {
            // SAFETY: a stale handle makes IsWindowVisible return 0.
            let visible = |hwnd| unsafe { IsWindowVisible(hwnd) } != 0;
            if windows.iter().any(|&(hwnd, _)| visible(hwnd)) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    /// `--end-kept`, which the uninstaller runs: a hidden Bayan would keep
    /// its own files from being removed, and nobody would see why. Closing a
    /// hidden window ends it. Returns once the files are free, not when the
    /// window is gone: the process and its console hosts outlive that a little.
    pub fn end_kept() {
        let windows = kept_windows();
        if windows.is_empty() {
            return;
        }
        let started = std::time::Instant::now();
        let left = || END_WAIT.saturating_sub(started.elapsed());
        // opened before the close, so that no pid can be another's by then
        let processes: Vec<_> = windows
            .iter()
            // SAFETY: integers in; a null handle is a failure and is skipped below.
            .map(|&(_, pid)| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) })
            .collect();
        for &(hwnd, _) in &windows {
            // SAFETY: integers and a handle; a stale one makes the call fail.
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        }
        for process in processes.into_iter().filter(|p| !p.is_null()) {
            // SAFETY: a live handle opened above, waited on and closed once.
            unsafe {
                WaitForSingleObject(process, left().as_millis() as u32);
                CloseHandle(process);
            }
        }
        let Some(host) = process_folder(std::process::id()).map(|f| f.join("OpenConsole.exe"))
        else {
            return;
        };
        while !left().is_zero() && in_use(&host) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// Does a running program hold this file? Opens it for writing and writes
    /// nothing.
    fn in_use(file: &std::path::Path) -> bool {
        let opened = std::fs::OpenOptions::new().write(true).open(file);
        opened.is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32))
    }

    /// The menu of a kept window's tray icon, at the pointer. Blocks until it
    /// is answered; `None` when it was dismissed.
    pub fn tray_menu(hwnd: HWND, show: &str, stop: &str, rtl: bool) -> Option<TrayPick> {
        let (show, stop) = (wide(show), wide(stop));
        let mut at = POINT { x: 0, y: 0 };
        let mut flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        if rtl {
            flags |= TPM_LAYOUTRTL | TPM_RIGHTALIGN;
        }
        // SAFETY: the menu is checked, used and destroyed here; both labels
        // are NUL-terminated and AppendMenuW copies them; hwnd is our live
        // window. Taking the foreground first and posting a null message
        // after is what makes a click elsewhere dismiss a tray menu.
        let picked = unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            AppendMenuW(menu, MF_STRING, 1, show.as_ptr());
            AppendMenuW(menu, MF_STRING, 2, stop.as_ptr());
            SetMenuDefaultItem(menu, 1, 0);
            GetCursorPos(&mut at);
            SetForegroundWindow(hwnd);
            let picked = TrackPopupMenu(menu, flags, at.x, at.y, 0, hwnd, std::ptr::null());
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            picked
        };
        match picked {
            1 => Some(TrayPick::Show),
            2 => Some(TrayPick::Stop),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::{Key, NamedKey};

    #[test]
    fn closing_asks_unless_told_otherwise() {
        use CloseStep::*;
        let step = |on, confirm, running| close_step(false, on, confirm, running, false, false);
        assert_eq!(step(OnClose::Ask, true, 2), Ask);
        assert_eq!(step(OnClose::Keep, true, 2), Keep);
        assert_eq!(step(OnClose::Keep, false, 2), Keep);
        assert_eq!(step(OnClose::Stop, true, 2), Ask, "ending work still asks");
        // the old switch, off: no card, and nothing kept behind the user
        assert_eq!(step(OnClose::Ask, false, 2), Quit);
        assert_eq!(step(OnClose::Stop, false, 2), Quit);
        for on in OnClose::ALL {
            assert_eq!(step(on, true, 0), Quit, "nothing runs");
            // a second press on X does not answer the card
            assert_eq!(close_step(true, on, true, 2, false, false), Ask);
        }
    }

    #[test]
    fn an_administrator_window_is_never_kept() {
        for on in OnClose::ALL {
            for confirm in [true, false] {
                let step = close_step(false, on, confirm, 3, true, false);
                assert_ne!(step, CloseStep::Keep, "{on:?}");
            }
        }
    }

    #[test]
    fn closing_a_hidden_window_ends_it() {
        for on in OnClose::ALL {
            assert_eq!(close_step(false, on, true, 3, false, true), CloseStep::Quit);
        }
    }

    #[test]
    fn enter_never_ends_programs_that_could_be_kept() {
        let named = |k| Key::Named(k);
        assert_eq!(card_key(&named(NamedKey::Enter), true), Some(Answer::Keep));
        assert_eq!(card_key(&named(NamedKey::Delete), true), Some(Answer::Stop));
        // the two-button card keeps the keys it always had
        assert_eq!(card_key(&named(NamedKey::Enter), false), Some(Answer::Stop));
        assert_eq!(card_key(&named(NamedKey::Delete), false), None);
        for three in [true, false] {
            assert_eq!(
                card_key(&named(NamedKey::Escape), three),
                Some(Answer::Cancel)
            );
            assert_eq!(card_key(&named(NamedKey::Space), three), None);
        }
    }

    #[test]
    fn what_a_close_would_end_is_the_same_question_everywhere() {
        let ask = |ended, ends: &str, command| running(ended, ends.to_string(), command);
        assert_eq!(ask(false, "npm test", "cmd.exe"), Some("npm test".into()));
        assert_eq!(ask(false, "", "cmd.exe"), None);
        assert_eq!(ask(false, "", "ssh.exe host"), Some("ssh.exe host".into()));
        assert_eq!(ask(true, "", "ssh.exe host"), None, "it has ended");
    }

    #[test]
    fn a_tab_opened_on_a_program_is_busy_and_a_shell_is_not() {
        for shell in [
            "",
            "cmd.exe",
            "powershell.exe -NoLogo",
            r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoLogo"#,
            r"C:\Program Files\Git\bin\bash.exe -i -l",
            "wsl.exe -d Ubuntu",
            "WSL -d Ubuntu",
        ] {
            assert!(!is_program(shell), "{shell}");
        }
        for shell in [
            "cmd.exe /k init.bat",
            "powershell.exe -NoExit -Command cls",
            "powershell.exe -ExecutionPolicy Bypass",
            "wsl.exe -d Ubuntu --cd ~",
            "wsl.exe -d Ubuntu -- zsh -l",
            "bash.exe --login -i",
            "bash.exe --rcfile x -i",
        ] {
            assert!(!is_program(shell), "{shell}");
        }
        for program in [
            "cmd /c build.bat",
            "wsl.exe -e npm run dev",
            "wsl.exe -d Ubuntu npm run dev",
            "powershell -File serve.ps1",
            "pwsh.exe -NoProfile -c npm start",
            "bash.exe -lc \"npm run dev\"",
            "bash build.sh",
            "npm run dev",
            "claude",
            r#""C:\Windows\System32\OpenSSH\ssh.exe" host"#,
            r"C:\Windows\System32\PING.EXE -t 127.0.0.1",
        ] {
            assert!(is_program(program), "{program}");
        }
    }

    #[test]
    fn the_setting_reads_back_and_a_typo_asks() {
        for on in OnClose::ALL {
            assert_eq!(OnClose::parse(on.as_str()), on);
        }
        assert_eq!(OnClose::parse("always"), OnClose::Ask);
        assert_eq!(OnClose::parse(" KEEP "), OnClose::Keep);
    }

    #[test]
    fn the_tray_names_what_runs() {
        assert_eq!(tray_tip(&[]), "Bayan — بيان");
        assert_eq!(
            tray_tip(&["npm run dev".into(), "claude".into()]),
            "Bayan: npm run dev, claude"
        );
        let long = tray_tip(&["م".repeat(200)]);
        assert_eq!(long.chars().count(), "Bayan: ".len() + 41);
    }
}
